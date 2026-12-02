//! Git actions on a thread's checkout: [`Command::Git`].
//!
//! Branch switches, commits of chosen files (optionally on a new branch),
//! pull, sync, publish and init. Each runs as a deferred future so the
//! engine thread never waits on git, and records its step and the last
//! line git printed in [`GitActivity`], which the control that started it
//! reads with [`GitCommand::Progress`]: progress without a stream of
//! events, and none at all when nothing runs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Internal, Orchestrator, Outcome};
use crate::git::Git;

/// A finished action's progress stays readable this long, so the control
/// can show how it ended.
const KEEP_FINISHED_MS: u64 = 60_000;

/// The git action running (or just finished) per thread. Cheap to clone;
/// clones share the map.
#[derive(Clone, Default)]
pub(crate) struct GitActivity(Arc<Mutex<HashMap<ThreadId, GitProgress>>>);

impl GitActivity {
    /// Starts tracking an action at `step`.
    pub fn start(&self, thread: ThreadId, step: GitStep) {
        let progress = GitProgress { step, started_ms: now_ms(), ..Default::default() };
        self.0.lock().unwrap().insert(thread, progress);
    }

    /// The action moved on to `step`.
    pub fn step(&self, thread: ThreadId, step: GitStep) {
        if let Some(p) = self.0.lock().unwrap().get_mut(&thread) {
            p.step = step;
            p.line.clear();
        }
    }

    pub fn line(&self, thread: ThreadId, line: &str) {
        if let Some(p) = self.0.lock().unwrap().get_mut(&thread) {
            p.line = line.chars().take(200).collect();
        }
    }

    pub fn finish<T>(&self, thread: ThreadId, result: &Result<T, String>) {
        if let Some(p) = self.0.lock().unwrap().get_mut(&thread) {
            p.finished_ms = now_ms().max(p.started_ms + 1);
            p.error = result.as_ref().err().cloned();
        }
    }

    /// What runs now, or what finished in the last minute.
    pub fn get(&self, thread: ThreadId) -> Option<GitProgress> {
        let map = self.0.lock().unwrap();
        map.get(&thread).filter(|p| p.running() || now_ms().saturating_sub(p.finished_ms) < KEEP_FINISHED_MS).cloned()
    }

    /// A line sink for `thread`'s action.
    pub fn sink(&self, thread: ThreadId) -> impl FnMut(&str) + Send + 'static {
        let activity = self.clone();
        move |line: &str| activity.line(thread, line)
    }
}

impl Orchestrator {
    pub(crate) fn git_action(&mut self, command: GitCommand) -> Outcome {
        match self.git_action_inner(command) {
            Ok(outcome) => outcome,
            Err(message) => Outcome::Ready(Err(message)),
        }
    }

    fn git_action_inner(&mut self, command: GitCommand) -> Result<Outcome, String> {
        let git = self.git.clone();
        let activity = self.forge.git.clone();
        match command {
            GitCommand::Progress { thread } => Ok(Outcome::Ready(Ok(Reply::Git(GitReply::Progress(activity.get(thread)))))),
            GitCommand::Branches { thread } => {
                let repo = self.repo_for(thread)?;
                let default = self.default_branch(thread);
                Ok(deferred(async move {
                    let branches = git.branches(&repo).await.map_err(|e| e.to_string())?;
                    let own = git.current_branch(&repo).await.ok().flatten();
                    let own_tree = std::path::absolute(&repo).ok();
                    let mut list: Vec<BranchInfo> = branches
                        .into_iter()
                        .map(|b| {
                            let current = !b.remote && own.as_deref() == Some(b.name.as_str());
                            // Checked out in another working tree: it can't be switched to here.
                            let elsewhere = b.worktree.filter(|w| !current && own_tree.as_deref() != Some(Path::new(w)));
                            BranchInfo {
                                default: !b.remote && default.as_deref() == Some(b.name.as_str()),
                                current,
                                worktree: elsewhere,
                                upstream: b.upstream,
                                updated_ms: b.updated_ms,
                                remote: b.remote,
                                name: b.name,
                            }
                        })
                        .collect();
                    sort_branches(&mut list);
                    Ok(Reply::Git(GitReply::Branches(list)))
                }))
            }
            GitCommand::Switch { thread, branch, create, from } => {
                let repo = self.repo_for(thread)?;
                // Threads sharing a checkout share its branch: never switch
                // it under one that works.
                if let Some(other) = self.running_in_checkout(&repo, thread) {
                    return Err(format!(
                        "“{other}” is working in this checkout. Switching branches would change its files under it; wait for it to finish, or start this thread on a worktree."
                    ));
                }
                let (tx, service) = (self.internal_tx.clone(), self.forge.service.clone());
                activity.start(thread, GitStep::Branch);
                Ok(deferred(async move {
                    let result = git.switch_branch(&repo, branch.trim(), create, from.as_deref()).await.map_err(|e| e.to_string());
                    activity.finish(thread, &result);
                    let now = result?;
                    service.invalidate_path(&repo);
                    let _ = super::forge::on_engine(&tx, move |o| {
                        o.update_thread(thread, |t| t.workspace.branch = Some(now.clone()));
                        Ok(Reply::Done)
                    })
                    .await;
                    Ok(Reply::Done)
                }))
            }
            GitCommand::Pull { thread } | GitCommand::Sync { thread, .. } | GitCommand::Publish { thread, .. } => {
                let repo = self.repo_for(thread)?;
                let service = self.forge.service.clone();
                let expected = match &command {
                    GitCommand::Sync { expected, .. } | GitCommand::Publish { expected, .. } => expected.clone(),
                    _ => None,
                };
                let (pull, push, rebase) = match command {
                    GitCommand::Pull { .. } => (true, false, false),
                    GitCommand::Sync { .. } => (true, true, true),
                    _ => (false, true, false),
                };
                activity.start(thread, if pull { GitStep::Pull } else { GitStep::Push });
                Ok(deferred(async move {
                    let result = remote_action(&git, &activity, thread, &repo, pull, push, rebase, expected.as_deref()).await;
                    activity.finish(thread, &result);
                    service.invalidate_path(&repo);
                    result
                }))
            }
            GitCommand::Init { project } => {
                let path = self.store.project(project).map(|p| PathBuf::from(&p.path)).ok_or("That project no longer exists.")?;
                let tx = self.internal_tx.clone();
                // The project folder's threads show it on their pill.
                let threads: Vec<ThreadId> = self
                    .store
                    .threads()
                    .filter(|t| t.project == Some(project) && !t.archived && t.workspace.worktree.is_none())
                    .map(|t| t.id)
                    .collect();
                for &thread in &threads {
                    activity.start(thread, GitStep::Init);
                }
                Ok(deferred(async move {
                    let result = git.init_repo(&path).await.map_err(|e| e.to_string());
                    for &thread in &threads {
                        activity.finish(thread, &result);
                    }
                    result?;
                    let branch = git.current_branch(&path).await.ok().flatten();
                    let _ = crossfire::BlockingTxTrait::send(&tx, Internal::ProjectBranch { project, branch });
                    Ok(Reply::Done)
                }))
            }
            GitCommand::Commit { thread, message, paths, branch, push, expected } => {
                let repo = self.repo_for(thread)?;
                // A new branch switches the shared checkout: never under a
                // thread that works there, as with `Switch`.
                if branch.is_some()
                    && let Some(other) = self.running_in_checkout(&repo, thread)
                {
                    return Err(format!(
                        "“{other}” is working in this checkout. Committing on a new branch would switch its files under it; wait for it to finish, or start this thread on a worktree."
                    ));
                }
                let (tx, service) = (self.internal_tx.clone(), self.forge.service.clone());
                activity.start(thread, if branch.is_some() { GitStep::Branch } else { GitStep::Commit });
                Ok(deferred(async move {
                    let result =
                        commit_action(&git, &activity, thread, &repo, &message, &paths, branch.as_deref(), push, expected.as_deref()).await;
                    activity.finish(thread, &result);
                    service.invalidate_path(&repo);
                    if let (Ok(_), Some(branch)) = (&result, branch) {
                        let _ = super::forge::on_engine(&tx, move |o| {
                            o.update_thread(thread, |t| t.workspace.branch = Some(branch.clone()));
                            Ok(Reply::Done)
                        })
                        .await;
                    }
                    result
                }))
            }
            GitCommand::Status { thread } => {
                let repo = self.repo_for(thread)?;
                let default = self.default_branch(thread);
                Ok(deferred(async move {
                    let status = git.status(&repo).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Git(GitReply::Status(Box::new(GitStatus {
                        branch: status.branch,
                        default_branch: default,
                        upstream: status.upstream,
                        ahead: status.ahead,
                        behind: status.behind,
                        files: status.files,
                    }))))
                }))
            }
            GitCommand::Hooks { thread } => {
                let repo = self.repo_for(thread)?;
                let approvals = self.thread_prefs().worktrees.hooks.clone();
                Ok(deferred(async move {
                    let key = crate::git::common_dir(&repo).map(|d| d.display().to_string()).unwrap_or_default();
                    let hooks = git.hooks(&repo, &crate::git::PUSH_HOOKS).await.map_err(|e| e.to_string())?;
                    let list = hooks
                        .into_iter()
                        .map(|h| RepoHook {
                            approved: approvals.iter().any(|a| a.repo == key && a.hook == h.name && a.digest == h.digest),
                            name: h.name,
                            path: h.path.display().to_string(),
                            contents: h.contents,
                            digest: h.digest,
                        })
                        .collect();
                    Ok(Reply::Git(GitReply::Hooks(list)))
                }))
            }
            GitCommand::InRepo { thread, repo, action } => {
                let record = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
                let workspace = self.workspace_dir(&record);
                let root = super::diffs::nested_root(&workspace, &repo)?;
                self.repo_override = Some((thread, root));
                let outcome = self.git_action_inner(action.for_thread(thread));
                self.repo_override = None;
                outcome
            }
            GitCommand::ProjectWorktree { project } => {
                let root = self.store.project(project).map(|p| PathBuf::from(&p.path)).ok_or("That project no longer exists.")?;
                Ok(deferred(async move {
                    let (file, found) = tokio::task::spawn_blocking({
                        let root = root.clone();
                        move || (super::workspaces::layout::checked_in(&root), workspace_repos(&root))
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                    let mut repos = Vec::new();
                    for rel in found.into_iter().filter(|r| !r.is_empty()) {
                        // A repository with no commit has nothing a worktree
                        // could start from: the checklist leaves it out.
                        if !git.has_commits(&root.join(&rel)).await {
                            continue;
                        }
                        let status = git.status(&root.join(&rel)).await.ok();
                        repos.push(WorkspaceRepo {
                            branch: status.as_ref().and_then(|s| s.branch.clone()),
                            changed: status.as_ref().map_or(0, |s| s.files.len() as u32),
                            path: rel,
                            ..Default::default()
                        });
                    }
                    Ok(Reply::Git(GitReply::ProjectWorktree(Box::new(ProjectWorktreeInfo {
                        repo: root.join(".git").exists(),
                        repos,
                        create: file.create,
                        remove: file.remove,
                        submodules: file.submodules,
                        sparse_file: file.sparse_file,
                        ignored: file.ignore_repositories,
                    }))))
                }))
            }
            GitCommand::Repos { thread } => {
                let record = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
                let workspace = self.workspace_dir(&record);
                Ok(deferred(async move {
                    let found = tokio::task::spawn_blocking({
                        let workspace = workspace.clone();
                        move || workspace_repos(&workspace)
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                    let mut list = Vec::new();
                    for rel in found {
                        let root = if rel.is_empty() { workspace.clone() } else { workspace.join(&rel) };
                        let Ok(status) = git.status(&root).await else { continue };
                        let has_remote = git.git(&root, ["remote"]).await.is_ok_and(|out| out.iter().any(|b| !b.is_ascii_whitespace()));
                        list.push(WorkspaceRepo {
                            path: rel,
                            branch: status.branch,
                            upstream: status.upstream,
                            ahead: status.ahead,
                            behind: status.behind,
                            changed: status.files.len() as u32,
                            has_remote,
                        });
                    }
                    Ok(Reply::Git(GitReply::Repos(list)))
                }))
            }
            GitCommand::PublishRepo { thread, repo: spec } => {
                let repo = self.repo_for(thread)?;
                let service = self.forge.service.clone();
                activity.start(thread, GitStep::Push);
                Ok(deferred(async move {
                    let mut sink = activity.sink(thread);
                    let result = git.publish_repo(&repo, &spec, &mut sink).await.map(Reply::Text).map_err(|e| e.to_string());
                    activity.finish(thread, &result);
                    service.invalidate_path(&repo);
                    result
                }))
            }
            GitCommand::PullRequest { thread, title, body } => {
                let repo = self.repo_for(thread)?;
                let (tx, service) = (self.internal_tx.clone(), self.forge.service.clone());
                activity.start(thread, GitStep::PullRequest);
                Ok(deferred(async move {
                    let result = git
                        .create_pull_request(&repo, &title, &body, None)
                        .await
                        .map(|url| Reply::PullRequest { url })
                        .map_err(|e| e.to_string());
                    activity.finish(thread, &result);
                    service.invalidate_path(&repo);
                    if let Ok(Reply::PullRequest { url }) = &result {
                        let url = url.clone();
                        let _ = super::forge::on_engine(&tx, move |o| {
                            o.link_pr_url(thread, &url, "");
                            Ok(Reply::Done)
                        })
                        .await;
                    }
                    result
                }))
            }
            GitCommand::FileContext { thread, scope, path, context } => {
                let repo = self.repo_for(thread)?;
                let range = self.scope_trees(thread, &scope);
                Ok(deferred(async move {
                    let (from, to) = match range {
                        Some((from, to)) => (crate::git::TreeId::new(from), to.map(crate::git::TreeId::new)),
                        None => git.scope_range(&repo, thread, &scope).await.map_err(|e| e.to_string())?,
                    };
                    let patch = git.diff_file(&repo, &from, to.as_ref(), &path, context).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Diff(patch))
                }))
            }
        }
    }

    /// The trees a checkpointed scope compares, as the review's diff reads
    /// them; `None` leaves it to [`Git::scope_range`].
    fn scope_trees(&mut self, thread: ThreadId, scope: &DiffScope) -> Option<(String, Option<String>)> {
        match scope {
            DiffScope::Turn(n) => self.turn_range(thread, *n),
            DiffScope::Thread => self.thread_base(thread).map(|base| (base, None)),
            DiffScope::SinceTurn(n) => self.since_turn_range(thread, *n),
            DiffScope::Base(_) | DiffScope::Uncommitted | DiffScope::Commit(_) => None,
        }
    }

    /// What a hook approval of the thread's repository is kept by: its
    /// shared git folder.
    pub(crate) fn hook_repo_key(&self, thread: ThreadId) -> Result<String, String> {
        let repo = self.repo_for(thread)?;
        crate::git::common_dir(&repo).map(|d| d.display().to_string()).ok_or_else(|| "This thread’s folder isn’t a git repository.".into())
    }

    /// The title of a thread other than `thread` that works in the checkout
    /// at `repo` and runs, if one does.
    pub(crate) fn running_in_checkout(&self, repo: &Path, thread: ThreadId) -> Option<String> {
        self.store
            .threads()
            .filter(|t| t.id != thread && !t.archived && self.repo_of(t).as_deref() == Some(repo))
            .find(|t| t.status.is_busy() || self.runtimes.get(&t.id).is_some_and(|r| r.turn.is_some() || !r.background.is_empty()))
            .map(|t| super::orchestrator::display_title(t).to_owned())
    }

    /// The default branch of the thread's project, when known.
    pub(crate) fn default_branch(&self, thread: ThreadId) -> Option<String> {
        let t = self.store.thread(thread)?;
        self.store.project(t.project?)?.base_branch.clone()
    }

    /// Records progress for the existing `Commit`, `Push` and
    /// `CreatePullRequest` commands too, so the ship pill shows them.
    pub(crate) fn track_git(&self, thread: ThreadId, step: GitStep) -> GitActivity {
        self.forge.git.start(thread, step);
        self.forge.git.clone()
    }
}

/// Folders that are never searched for repositories.
const SKIPPED_DIRS: [&str; 6] = ["node_modules", "target", "dist", "build", "vendor", ".venv"];

/// The repositories of a workspace, relative to it: itself when it is one
/// (`""`), and those one folder down, or two down inside a folder that is
/// not a repository (`packages/api`). Hidden folders are skipped.
pub(crate) fn workspace_repos(workspace: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if workspace.join(".git").exists() {
        out.push(String::new());
    }
    let children = |dir: &Path| -> Vec<(String, PathBuf)> {
        let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
        let mut list: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|k| k.is_dir()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .filter(|(name, _)| !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_str()))
            .collect();
        list.sort();
        list
    };
    for (name, path) in children(workspace) {
        if path.join(".git").exists() {
            out.push(name);
        } else if !workspace.join(".git").exists() {
            for (inner, inner_path) in children(&path) {
                if inner_path.join(".git").exists() {
                    out.push(format!("{name}/{inner}"));
                }
            }
        }
    }
    out
}

/// The branch checked out in `folder`'s own repository, read from
/// `.git/HEAD` without a process; `None` for a detached HEAD, a linked
/// worktree or a folder without git.
pub(crate) fn head_branch(folder: &Path) -> Option<String> {
    let head = std::fs::read_to_string(folder.join(".git").join("HEAD")).ok()?;
    head.trim().strip_prefix("ref: refs/heads/").map(str::to_owned)
}

fn deferred(future: impl std::future::Future<Output = CommandResult> + Send + 'static) -> Outcome {
    Outcome::Deferred(Box::pin(future))
}

/// Current branch first, then the default branch, then local branches by
/// last commit, then remote ones.
pub(crate) fn sort_branches(list: &mut [BranchInfo]) {
    list.sort_by(|a, b| {
        (!a.current, !a.default, a.remote, std::cmp::Reverse(a.updated_ms), a.name.to_lowercase()).cmp(&(
            !b.current,
            !b.default,
            b.remote,
            std::cmp::Reverse(b.updated_ms),
            b.name.to_lowercase(),
        ))
    });
}

/// Fails, before anything changes, when the checkout at `repo` is no
/// longer on `expected`, the branch the user confirmed.
async fn check_expected(git: &Git, repo: &Path, expected: Option<&str>) -> Result<(), String> {
    let Some(expected) = expected else { return Ok(()) };
    let now = git.current_branch(repo).await.map_err(|e| e.to_string())?;
    if now.as_deref() == Some(expected) {
        return Ok(());
    }
    Err(format!("{expected} is no longer checked out here; nothing was changed."))
}

#[allow(clippy::too_many_arguments)]
async fn remote_action(
    git: &Git,
    activity: &GitActivity,
    thread: ThreadId,
    repo: &Path,
    pull: bool,
    push: bool,
    rebase: bool,
    expected: Option<&str>,
) -> CommandResult {
    check_expected(git, repo, expected).await?;
    let mut sink = activity.sink(thread);
    if pull {
        git.pull(repo, rebase, &mut sink).await.map_err(|e| e.to_string())?;
    }
    if !push {
        return Ok(Reply::Done);
    }
    activity.step(thread, GitStep::Push);
    let pushed = git.push_branch_with(repo, expected, &mut sink).await.map_err(|e| e.to_string())?;
    Ok(Reply::Text(format!("{}/{}", pushed.remote, pushed.branch)))
}

#[allow(clippy::too_many_arguments)]
async fn commit_action(
    git: &Git,
    activity: &GitActivity,
    thread: ThreadId,
    repo: &Path,
    message: &str,
    paths: &[String],
    branch: Option<&str>,
    push: bool,
    expected: Option<&str>,
) -> CommandResult {
    check_expected(git, repo, expected).await?;
    if branch.is_some() {
        activity.line(thread, &format!("git switch -c {}", branch.unwrap_or_default()));
    }
    activity.step(thread, GitStep::Commit);
    let commit = git.commit_paths(repo, message, paths, branch).await.map_err(|e| e.to_string())?;
    activity.line(thread, &format!("Committed {}", commit.commit.get(..7).unwrap_or(&commit.commit)));
    if !push {
        return Ok(Reply::Done);
    }
    activity.step(thread, GitStep::Push);
    let mut sink = activity.sink(thread);
    // The branch the commit landed on, by name: the checkout may have
    // moved since.
    let pushed = git.push_branch_with(repo, branch.or(expected), &mut sink).await.map_err(|e| e.to_string())?;
    Ok(Reply::Text(format!("{}/{}", pushed.remote, pushed.branch)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(name: &str, remote: bool, updated_ms: u64) -> BranchInfo {
        BranchInfo { name: name.into(), remote, updated_ms, ..Default::default() }
    }

    #[test]
    fn branches_sort_current_default_local_then_remote() {
        let mut list = vec![
            branch("origin/zeta", true, 9),
            branch("old", false, 1),
            BranchInfo { default: true, ..branch("main", false, 2) },
            branch("new", false, 5),
            BranchInfo { current: true, ..branch("topic", false, 0) },
        ];
        sort_branches(&mut list);
        let names: Vec<&str> = list.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["topic", "main", "new", "old", "origin/zeta"]);
    }

    #[test]
    fn repositories_are_found_one_or_two_folders_down() {
        let dir = tempfile::tempdir().unwrap();
        for repo in ["api", "packages/web", "packages/docs", ".hidden", "node_modules/x"] {
            std::fs::create_dir_all(dir.path().join(repo).join(".git")).unwrap();
        }
        std::fs::create_dir_all(dir.path().join("notes")).unwrap();
        assert_eq!(workspace_repos(dir.path()), vec!["api", "packages/docs", "packages/web"]);
        // In a repository, only repositories right under it count.
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        assert_eq!(workspace_repos(dir.path()), vec!["", "api"]);
    }

    #[test]
    fn activity_keeps_the_last_line_and_how_it_ended() {
        let activity = GitActivity::default();
        let thread = ThreadId(1);
        assert_eq!(activity.get(thread), None);
        activity.start(thread, GitStep::Commit);
        activity.line(thread, "Committed abc1234");
        activity.step(thread, GitStep::Push);
        let mut sink = activity.sink(thread);
        sink("Writing objects: 100% (3/3)");
        let p = activity.get(thread).unwrap();
        assert_eq!((p.step, p.line.as_str(), p.running()), (GitStep::Push, "Writing objects: 100% (3/3)", true));
        activity.finish(thread, &Err::<(), _>("rejected".to_owned()));
        let p = activity.get(thread).unwrap();
        assert!(!p.running());
        assert_eq!(p.error.as_deref(), Some("rejected"));
    }
}
