//! Commit, push, pull and pull requests (through the user's own `gh`),
//! branch switches and `git init`: the git actions a thread's checkout
//! offers. The long ones report every line git prints, so the control that
//! started them can show progress.

use std::path::{Path, PathBuf};

use super::cmd::{Opts, args, failed, first_line};
use super::{Git, GitError, Result};

/// Where a long git action reports each line it prints.
pub type OnLine<'a> = &'a mut (dyn FnMut(&str) + Send);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitResult {
    pub commit: String,
    pub pushed: Option<PushResult>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushResult {
    pub remote: String,
    pub branch: String,
    /// The branch had no upstream and `-u` set one.
    pub set_upstream: bool,
}

impl Git {
    /// Stages everything (`git add -A`) and commits it with `message`,
    /// optionally pushing. Fails with [`GitError::NothingToCommit`] when the
    /// working tree is clean.
    pub async fn commit(&self, repo: &Path, message: &str, push: bool) -> Result<CommitResult> {
        let info = self.repo(repo).await?;
        let root = &info.root;
        if message.trim().is_empty() {
            return Err(GitError::Invalid("commit message is empty".into()));
        }
        self.git(root, ["-c", "core.safecrlf=false", "add", "-A"]).await?;
        let argv = ["commit", "-q", "--no-edit", "-F", "-"];
        let out = self.git_output(root, argv, Opts { stdin: Some(message.as_bytes()), ..Opts::default() }).await?;
        if !out.ok() {
            let text = format!("{}{}", out.stdout_text(), out.stderr_text());
            if text.contains("nothing to commit") || text.contains("nothing added to commit") {
                return Err(GitError::NothingToCommit);
            }
            return Err(failed("git", &args(argv), &out));
        }
        let commit = first_line(&self.git(root, ["rev-parse", "HEAD"]).await?);
        let pushed = if push { Some(self.push(repo).await?) } else { None };
        Ok(CommitResult { commit, pushed })
    }

    /// Pushes the current branch, setting its upstream on first push.
    pub async fn push(&self, repo: &Path) -> Result<PushResult> {
        self.push_with(repo, &mut |_| {}).await
    }

    /// [`Self::push`], handing each line git prints to `on_line`.
    pub async fn push_with(&self, repo: &Path, on_line: OnLine<'_>) -> Result<PushResult> {
        self.push_branch_with(repo, None, on_line).await
    }

    /// Pushes `branch` by name (the current branch when `None`), setting
    /// its upstream on first push. A named branch is pushed to where its
    /// own upstream says, never with a plain `git push`, which would send
    /// whatever is checked out by then.
    pub async fn push_branch_with(&self, repo: &Path, branch: Option<&str>, on_line: OnLine<'_>) -> Result<PushResult> {
        let info = self.repo(repo).await?;
        let root = &info.root;
        let named = branch.is_some();
        let branch = match branch {
            Some(name) => name.to_owned(),
            None => self.current_branch(repo).await?.ok_or(GitError::DetachedHead)?,
        };
        // A pre-push hook runs only once approved; without one, none runs.
        let hooks = self.push_hooks_allowed(root).await?;
        let opts = Opts { hooks, ..Opts::default() };
        if named {
            if let Some((remote, dest)) = self.push_target(root, &branch).await? {
                let refspec = format!("refs/heads/{branch}:{dest}");
                self.run_lines_with(root, &["push", "--progress", "--porcelain", &remote, &refspec], opts, on_line).await?;
                return Ok(PushResult { remote, branch, set_upstream: false });
            }
        } else if let Some(up) = self.upstream(root).await? {
            let remote = up.split('/').next().unwrap_or("origin").to_owned();
            self.run_lines_with(root, &["push", "--progress", "--porcelain"], opts, on_line).await?;
            return Ok(PushResult { remote, branch, set_upstream: false });
        }
        let remotes = String::from_utf8_lossy(&self.git(root, ["remote"]).await?).into_owned();
        let remotes: Vec<&str> = remotes.lines().map(str::trim).filter(|r| !r.is_empty()).collect();
        let remote = if remotes.contains(&"origin") {
            "origin".to_owned()
        } else {
            remotes.first().ok_or(GitError::NoRemote)?.to_string()
        };
        self.run_lines_with(root, &["push", "--progress", "--porcelain", "-u", &remote, &branch], opts, on_line).await?;
        Ok(PushResult { remote, branch, set_upstream: true })
    }

    /// Fetches every remote of the repository at `root` (pruning deleted
    /// branches) without touching the working tree. Returns whether any
    /// ref moved; `Ok(false)` when there is no remote at all.
    pub async fn fetch_remotes(&self, root: &Path) -> Result<bool> {
        let remotes = self.git(root, ["remote"]).await?;
        if remotes.iter().all(u8::is_ascii_whitespace) {
            return Ok(false);
        }
        let argv = ["fetch", "--all", "--prune", "--no-recurse-submodules", "--no-write-fetch-head"];
        let out = self.git_output(root, argv, Opts::default()).await?;
        if !out.ok() {
            return Err(failed("git", &args(argv), &out));
        }
        // Git reports updated refs on stderr and prints nothing else when
        // nothing moved, apart from "Fetching <remote>" with `--all`.
        let text = out.stderr_text();
        Ok(text.lines().any(|l| !l.trim().is_empty() && !l.starts_with("Fetching ")))
    }

    /// Fetches `base` (or, when `None`, the remote's default branch) from
    /// the repository's main remote and returns the commit it points at
    /// there, so a new branch can start from it without tracking it.
    /// `Ok(None)` when there is no remote or the remote has no such branch.
    pub async fn fetched_base(&self, root: &Path, base: Option<&str>) -> Result<Option<String>> {
        let remotes = String::from_utf8_lossy(&self.git(root, ["remote"]).await?).into_owned();
        let remotes: Vec<&str> = remotes.lines().map(str::trim).filter(|r| !r.is_empty()).collect();
        let Some(remote) = remotes.iter().find(|r| **r == "origin").or(remotes.first()).map(|r| r.to_string()) else {
            return Ok(None);
        };
        let branch = match base {
            Some(base) => base.strip_prefix(&format!("{remote}/")).unwrap_or(base).to_owned(),
            None => {
                // The remote's HEAD, as `git remote set-head` recorded it.
                let head = format!("refs/remotes/{remote}/HEAD");
                let out = self.git_output(root, ["symbolic-ref", "--short", head.as_str()], Opts::default()).await?;
                match out.ok().then(|| out.stdout_text()) {
                    Some(name) if !name.is_empty() => name.strip_prefix(&format!("{remote}/")).unwrap_or(&name).to_owned(),
                    _ => return Ok(None),
                }
            }
        };
        let refspec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        let fetch = self.git_output(root, ["fetch", "--no-tags", "--no-write-fetch-head", remote.as_str(), refspec.as_str()], Opts::default()).await?;
        if !fetch.ok() {
            let text = fetch.stderr_text();
            if text.contains("couldn't find remote ref") {
                return Ok(None);
            }
            return Err(failed("git", &args(["fetch", remote.as_str(), refspec.as_str()]), &fetch));
        }
        let commit = format!("refs/remotes/{remote}/{branch}^{{commit}}");
        let out = self.git_output(root, ["rev-parse", "--verify", "--quiet", commit.as_str()], Opts::default()).await?;
        Ok(out.ok().then(|| out.stdout_text()).filter(|sha| !sha.is_empty()))
    }

    /// Where a plain `git push` would send `branch` if it were checked
    /// out: its push remote (`branch.<b>.pushRemote`, else
    /// `remote.pushDefault`, else its upstream's remote) and the ref there
    /// (its upstream's, or its own name on a separate push remote).
    /// `None` when the branch has no upstream. A local upstream (`.`) is
    /// refused rather than guessed.
    pub async fn push_target(&self, root: &Path, branch: &str) -> Result<Option<(String, String)>> {
        let config = |key: String| async move {
            let out = self.git_output(root, ["config", "--get", key.as_str()], Opts::default()).await?;
            Ok::<_, GitError>(out.ok().then(|| first_line(&out.stdout)).filter(|v| !v.is_empty()))
        };
        let (Some(remote), Some(merge)) = (config(format!("branch.{branch}.remote")).await?, config(format!("branch.{branch}.merge")).await?) else {
            return Ok(None);
        };
        let push_remote = match config(format!("branch.{branch}.pushRemote")).await? {
            Some(r) => Some(r),
            None => config("remote.pushDefault".to_owned()).await?,
        };
        if let Some(push_remote) = push_remote.filter(|r| *r != remote && r != ".") {
            return Ok(Some((push_remote, format!("refs/heads/{branch}"))));
        }
        if remote == "." {
            return Err(GitError::Invalid(format!("{branch} tracks a local branch; there is no remote to push it to")));
        }
        Ok(Some((remote, merge)))
    }

    /// The branch's upstream (`origin/topic`), if it has one.
    pub async fn upstream(&self, root: &Path) -> Result<Option<String>> {
        let out = self.git_output(root, ["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"], Opts::default()).await?;
        Ok(out.ok().then(|| first_line(&out.stdout)).filter(|u| !u.is_empty()))
    }

    /// Brings the upstream's commits in: fast-forward only, or with
    /// `rebase`, replaying local commits on top (uncommitted work is set
    /// aside and restored).
    pub async fn pull(&self, repo: &Path, rebase: bool, on_line: OnLine<'_>) -> Result<()> {
        let info = self.repo(repo).await?;
        let root = &info.root;
        self.current_branch(repo).await?.ok_or(GitError::DetachedHead)?;
        if self.upstream(root).await?.is_none() {
            return Err(GitError::Invalid("This branch isn’t on the remote yet; publish it first.".into()));
        }
        let argv: &[&str] =
            if rebase { &["pull", "--progress", "--rebase", "--autostash"] } else { &["pull", "--progress", "--ff-only"] };
        let result = self.run_lines(root, argv, on_line).await;
        // A rebase stopped by conflicts would leave the checkout mid-rebase:
        // undo it (the autostash comes back too), so nothing changed.
        if result.is_err() && rebase && (info.git_dir.join("rebase-merge").exists() || info.git_dir.join("rebase-apply").exists()) {
            self.git(root, ["rebase", "--abort"]).await?;
            return Err(GitError::Invalid(
                "Your commits conflict with the remote’s, so nothing changed. Pull with a merge, or rebase and resolve the conflicts in a terminal."
                    .into(),
            ));
        }
        result
    }

    /// Commits `paths` (every change when empty) with `message`, on a new
    /// branch `branch` when given (created from the current commit). Paths
    /// outside the list stay uncommitted, staged or not.
    pub async fn commit_paths(&self, repo: &Path, message: &str, paths: &[String], branch: Option<&str>) -> Result<CommitResult> {
        if paths.is_empty() && branch.is_none() {
            return self.commit(repo, message, false).await;
        }
        let info = self.repo(repo).await?;
        let root = &info.root;
        if message.trim().is_empty() {
            return Err(GitError::Invalid("commit message is empty".into()));
        }
        let Some(branch) = branch else { return self.commit_chosen(repo, root, message, paths).await };
        self.check_branch_name(root, branch).await?;
        // Where to go back to if the commit fails: the branch, or the commit
        // of a detached HEAD.
        let before = match self.current_branch(repo).await? {
            Some(name) => vec!["switch".to_owned(), "-q".into(), name],
            None => vec!["switch".to_owned(), "-q".into(), "--detach".into(), first_line(&self.git(root, ["rev-parse", "HEAD"]).await?)],
        };
        self.git(root, ["switch", "-q", "-c", branch]).await?;
        let result = self.commit_chosen(repo, root, message, paths).await;
        if result.is_err() {
            // The new branch has nothing on it yet: leave the checkout as it was.
            let _ = self.git(root, &before).await;
            let _ = self.git(root, ["branch", "-q", "-D", branch]).await;
        }
        result
    }

    /// Commits `paths` (every change when empty) on the current branch.
    async fn commit_chosen(&self, repo: &Path, root: &Path, message: &str, paths: &[String]) -> Result<CommitResult> {
        if paths.is_empty() {
            return self.commit(repo, message, false).await;
        }
        let mut add: Vec<&str> = vec!["-c", "core.safecrlf=false", "add", "-A", "--"];
        add.extend(paths.iter().map(String::as_str));
        self.git(root, &add).await?;
        let mut argv: Vec<&str> = vec!["commit", "-q", "--no-edit", "-F", "-", "--"];
        argv.extend(paths.iter().map(String::as_str));
        let out = self.git_output(root, &argv, Opts { stdin: Some(message.as_bytes()), ..Opts::default() }).await?;
        if !out.ok() {
            let text = format!("{}{}", out.stdout_text(), out.stderr_text());
            if text.contains("nothing to commit") || text.contains("nothing added to commit") || text.contains("did not match any file") {
                return Err(GitError::NothingToCommit);
            }
            return Err(failed("git", &args(argv), &out));
        }
        let commit = first_line(&self.git(root, ["rev-parse", "HEAD"]).await?);
        Ok(CommitResult { commit, pushed: None })
    }

    /// Switches the checkout to `branch`. With `create` the branch is new,
    /// starting at `from` (or HEAD). A remote branch (`origin/topic`) with
    /// no local branch of that name becomes a local branch tracking it.
    /// Returns the branch checked out afterwards.
    pub async fn switch_branch(&self, repo: &Path, branch: &str, create: bool, from: Option<&str>) -> Result<String> {
        let info = self.repo(repo).await?;
        let root = &info.root;
        if create {
            self.check_branch_name(root, branch).await?;
            let mut argv = vec!["switch", "-q", "-c", branch];
            if let Some(from) = from.filter(|f| !f.is_empty()) {
                argv.push(from);
            }
            self.git(root, &argv).await?;
            return Ok(branch.to_owned());
        }
        let local = format!("refs/heads/{branch}");
        let remote = format!("refs/remotes/{branch}");
        let exists = |r: String| async move { self.git_output(root, ["rev-parse", "--verify", "-q", r.as_str()], Opts::default()).await.is_ok_and(|o| o.ok()) };
        if exists(local).await {
            self.git(root, ["switch", "-q", branch]).await?;
            return Ok(branch.to_owned());
        }
        if exists(remote).await
            && let Some((_, short)) = branch.split_once('/')
        {
            if exists(format!("refs/heads/{short}")).await {
                self.git(root, ["switch", "-q", short]).await?;
            } else {
                self.git(root, ["switch", "-q", "--track", branch]).await?;
            }
            return Ok(short.to_owned());
        }
        Err(GitError::Invalid(format!("There is no branch named {branch}.")))
    }

    /// Makes `path` a git repository with a first commit of what is in it
    /// (ignored files aside). Orbit's shadow store for the folder, if any,
    /// is dropped: from now on its checkpoints live in the new repository.
    pub async fn init_repo(&self, path: &Path) -> Result<()> {
        if self.repo(path).await.is_ok() {
            return Err(GitError::Invalid(format!("{} is already a git repository.", path.display())));
        }
        self.forget_shadow(path);
        self.git(path, ["init", "-q"]).await?;
        self.git(path, ["-c", "core.safecrlf=false", "add", "-A"]).await?;
        self.git(path, ["commit", "-q", "--allow-empty", "-m", "Initial commit"]).await?;
        Ok(())
    }

    async fn check_branch_name(&self, root: &Path, branch: &str) -> Result<()> {
        let out = self.git_output(root, ["check-ref-format", "--branch", branch], Opts::default()).await?;
        if out.ok() && !branch.starts_with('-') {
            Ok(())
        } else {
            Err(GitError::Invalid(format!("“{branch}” isn’t a valid branch name.")))
        }
    }

    /// Runs git, streaming its lines, and fails with its last words.
    async fn run_lines(&self, root: &Path, argv: &[&str], on_line: OnLine<'_>) -> Result<()> {
        self.run_lines_with(root, argv, Opts::default(), on_line).await
    }

    async fn run_lines_with(&self, root: &Path, argv: &[&str], opts: Opts<'_>, on_line: OnLine<'_>) -> Result<()> {
        let out = self.git_lines_with(root, argv, opts, on_line).await?;
        if out.ok() { Ok(()) } else { Err(failed("git", &args(argv), &out)) }
    }

    /// Pushes the branch and opens a pull request with the GitHub CLI.
    /// Returns the PR's URL.
    pub async fn create_pull_request(&self, repo: &Path, title: &str, body: &str, base: Option<&str>) -> Result<String> {
        let gh = self.gh()?;
        let info = self.repo(repo).await?;
        let pushed = self.push(repo).await?;
        let mut argv = vec!["pr", "create", "--title", title, "--body-file", "-", "--head", pushed.branch.as_str()];
        if let Some(base) = base {
            argv.extend(["--base", base]);
        }
        let argv = args(argv);
        let out = self.exec("gh", &gh, &info.root, argv.clone(), Opts { stdin: Some(body.as_bytes()), ..Opts::default() }).await?;
        if !out.ok() {
            return Err(failed("gh", &argv, &out));
        }
        parse_pr_url(&String::from_utf8_lossy(&out.stdout))
            .ok_or_else(|| GitError::Invalid(format!("gh did not print a pull request URL: {}", out.stdout_text())))
    }

    fn gh(&self) -> Result<PathBuf> {
        crate::provider::process::resolve_binary("gh", self.inner.cfg.gh.as_deref(), &[]).ok_or(GitError::NotInstalled("gh"))
    }
}

/// The last URL `gh pr create` printed (it may print warnings first).
pub fn parse_pr_url(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with("https://") || l.starts_with("http://"))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_url_is_the_last_url_line() {
        let out = "Warning: 1 uncommitted change\nhttps://github.com/o/r/pull/12\n";
        assert_eq!(parse_pr_url(out).as_deref(), Some("https://github.com/o/r/pull/12"));
        assert_eq!(parse_pr_url("no url"), None);
    }
}
