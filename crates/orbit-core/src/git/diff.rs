//! Diffs between snapshots: one git process for all files, cached by tree id.

use std::path::Path;
use std::sync::Arc;

use orbit_proto::diff::{self, FileDiff};
use orbit_proto::{DiffScope, FileChange, ThreadId};

use super::cmd::{Opts, first_line, nul_fields};
use super::{Git, GitError, Result, TreeId};

/// Flags that make `git diff` output independent of user configuration
/// (external diff tools, textconv filters, colors, custom prefixes).
const DIFF_FLAGS: &[&str] = &[
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-relative",
    "-M",
    "--full-index",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// A parsed diff between two trees.
#[derive(Debug, PartialEq, Eq)]
pub struct DiffResult {
    pub from: TreeId,
    pub to: TreeId,
    pub files: Vec<FileDiff>,
}

impl DiffResult {
    /// Per-file summary (path, kind, additions, deletions).
    pub fn changes(&self) -> Vec<FileChange> {
        self.files.iter().map(FileDiff::to_change).collect()
    }

    pub fn additions(&self) -> u32 {
        self.files.iter().map(|f| f.additions).sum()
    }

    pub fn deletions(&self) -> u32 {
        self.files.iter().map(|f| f.deletions).sum()
    }

    /// The full patch text.
    pub fn patch(&self) -> String {
        self.files.iter().map(|f| f.raw.as_str()).collect()
    }

    pub fn file(&self, path: &str) -> Option<&FileDiff> {
        self.files.iter().find(|f| f.path() == path)
    }
}

impl Git {
    /// The diff from `from` to `to`, or to the current working tree
    /// (untracked files included) when `to` is `None`. One `git diff` for
    /// all files; repeated and concurrent requests for the same trees share
    /// one result.
    pub async fn diff(&self, repo: &Path, from: &TreeId, to: Option<&TreeId>) -> Result<Arc<DiffResult>> {
        self.diff_with(repo, from, to, false).await
    }

    /// [`Git::diff`], leaving whitespace-only changes out when
    /// `ignore_whitespace` (`git diff -w`).
    pub async fn diff_with(&self, repo: &Path, from: &TreeId, to: Option<&TreeId>, ignore_whitespace: bool) -> Result<Arc<DiffResult>> {
        let to = match to {
            Some(t) => t.clone(),
            None => self.snapshot(repo).await?,
        };
        let key = (from.clone(), to.clone());
        let repo = repo.to_owned();
        let memo = if ignore_whitespace { &self.inner.diffs_ws } else { &self.inner.diffs };
        memo
            .get_or_try_init(key, || async move {
                let info = self.checkpoint_repo(&repo).await?;
                let mut argv: Vec<&str> = vec!["diff"];
                argv.extend_from_slice(DIFF_FLAGS);
                if ignore_whitespace {
                    argv.push("-w");
                }
                argv.extend([from.as_str(), to.as_str(), "--"]);
                let out = self.git(&info.root, &argv).await?;
                let files = tokio::task::spawn_blocking(move || diff::parse_bytes(&out))
                    .await
                    .map_err(|e| GitError::Invalid(e.to_string()))?;
                Ok(Arc::new(DiffResult { from: from.clone(), to, files }))
            })
            .await
    }

    /// One file's diff from `from` to `to` (the working tree when `None`)
    /// with `context` unchanged lines around each change, for showing more
    /// of the file than the review's patch carries. Not cached: it is asked
    /// for one file at a time, when the reader expands it.
    pub async fn diff_file(&self, repo: &Path, from: &TreeId, to: Option<&TreeId>, path: &str, context: u32) -> Result<String> {
        self.diff_file_with(repo, from, to, path, context, false).await
    }

    /// [`Git::diff_file`] with the whitespace option of [`Git::diff_with`].
    pub async fn diff_file_with(
        &self,
        repo: &Path,
        from: &TreeId,
        to: Option<&TreeId>,
        path: &str,
        context: u32,
        ignore_whitespace: bool,
    ) -> Result<String> {
        let to = match to {
            Some(t) => t.clone(),
            None => self.snapshot(repo).await?,
        };
        let info = self.checkpoint_repo(repo).await?;
        let unified = format!("-U{}", context.min(1_000_000));
        let mut argv: Vec<&str> = vec!["diff", unified.as_str()];
        argv.extend_from_slice(DIFF_FLAGS);
        if ignore_whitespace {
            argv.push("-w");
        }
        argv.extend([from.as_str(), to.as_str(), "--", path]);
        let out = self.git(&info.root, &argv).await?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// The diff a review scope shows; see [`Git::scope_range`].
    pub async fn diff_scope(&self, repo: &Path, thread: ThreadId, scope: &DiffScope) -> Result<Arc<DiffResult>> {
        let (from, to) = self.scope_range(repo, thread, scope).await?;
        self.diff(repo, &from, to.as_ref()).await
    }

    /// The (from, to) trees of a review scope; `to == None` is the working
    /// tree.
    ///
    /// * `Turn(n)`: checkpoint `n-1` → checkpoint `n` (→ working tree while
    ///   turn `n` has no checkpoint yet, i.e. is still running).
    /// * `Thread`: the thread's first checkpoint → working tree.
    /// * `Base(rev)`: merge-base of `rev` and HEAD → working tree.
    /// * `Uncommitted`: HEAD → working tree.
    /// * `SinceTurn(n)`: checkpoint `n-1` → working tree (what a restore to
    ///   before turn `n` would undo).
    /// * `Commit(rev)`: its first parent (the empty tree for a root commit)
    ///   → the commit.
    pub async fn scope_range(&self, repo: &Path, thread: ThreadId, scope: &DiffScope) -> Result<(TreeId, Option<TreeId>)> {
        match scope {
            DiffScope::Turn(n) => {
                let n = *n;
                if n == 0 {
                    return Err(GitError::Invalid("turns are numbered from 1".into()));
                }
                let list = self.checkpoints(repo, thread).await?;
                let find = |m: u32| list.iter().find(|c| c.n == m).map(|c| c.tree.clone());
                let from = find(n - 1).ok_or(GitError::NoCheckpoint { thread, n: n - 1 })?;
                Ok((from, find(n)))
            }
            DiffScope::Thread => {
                let list = self.checkpoints(repo, thread).await?;
                let first = list.first().ok_or(GitError::NoCheckpoint { thread, n: 0 })?;
                Ok((first.tree.clone(), None))
            }
            DiffScope::Base(rev) => {
                let base = self
                    .merge_base(repo, rev, "HEAD")
                    .await?
                    .ok_or_else(|| GitError::Invalid(format!("{rev} and HEAD have no common ancestor")))?;
                Ok((TreeId::new(base), None))
            }
            DiffScope::Uncommitted => Ok((self.head_tree(repo).await?, None)),
            DiffScope::SinceTurn(n) => {
                if *n == 0 {
                    return Err(GitError::Invalid("turns are numbered from 1".into()));
                }
                let from = self.checkpoint_tree(repo, thread, n - 1).await?;
                Ok((from, None))
            }
            DiffScope::Commit(rev) => {
                let (commit, parent) = self.commit_and_parent(repo, rev).await?;
                let from = match parent {
                    Some(parent) => TreeId::new(parent),
                    None => self.empty_tree(repo).await?,
                };
                Ok((from, Some(TreeId::new(commit))))
            }
        }
    }

    /// A commit's full id and its first parent's (none for a root commit).
    pub async fn commit_and_parent(&self, repo: &Path, rev: &str) -> Result<(String, Option<String>)> {
        let rev = rev.trim();
        if rev.is_empty() || rev.starts_with('-') {
            return Err(GitError::Invalid(format!("“{rev}” is not a commit")));
        }
        let info = self.repo(repo).await?;
        let spec = format!("{rev}^{{commit}}");
        let out = self.git_output(&info.root, ["rev-list", "--parents", "-n", "1", spec.as_str(), "--"], Opts::default()).await?;
        if !out.ok() {
            return Err(GitError::Invalid(format!("“{rev}” is not a commit in this repository")));
        }
        let line = first_line(&out.stdout);
        let mut ids = line.split_whitespace();
        let commit = ids.next().ok_or_else(|| GitError::Invalid(format!("“{rev}” is not a commit")))?.to_owned();
        Ok((commit, ids.next().map(str::to_owned)))
    }

    /// The empty tree's id in this repository's hash.
    pub async fn empty_tree(&self, repo: &Path) -> Result<TreeId> {
        let info = self.checkpoint_repo(repo).await?;
        let empty = self
            .git_with(&info.root, ["hash-object", "-t", "tree", "-w", "--stdin"], Opts { stdin: Some(b""), ..Opts::default() })
            .await?;
        Ok(TreeId::new(first_line(&empty)))
    }

    /// The commits HEAD has that `base` does not (the newest `limit`, newest
    /// first), or HEAD's newest `limit` when `base` is `None`, and whether
    /// there are more.
    pub async fn branch_commits(&self, repo: &Path, base: Option<&str>, limit: usize) -> Result<(Vec<orbit_proto::CommitInfo>, bool)> {
        let info = self.repo(repo).await?;
        let count = format!("-n{}", limit + 1);
        let range = match base {
            Some(base) => format!("{base}..HEAD"),
            None => "HEAD".to_owned(),
        };
        let out = self
            .git_output(
                &info.root,
                ["-c", "log.showSignature=false", "log", count.as_str(), "--format=%H%x00%ct%x00%P%x00%s", range.as_str(), "--"],
                Opts::default(),
            )
            .await?;
        if !out.ok() {
            // An unborn branch, or a base that doesn't exist.
            return Ok((Vec::new(), false));
        }
        let mut commits: Vec<orbit_proto::CommitInfo> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\0');
                let sha = f.next()?.trim().to_owned();
                let time: u64 = f.next()?.trim().parse().unwrap_or(0);
                let parents = f.next()?.split_whitespace().count();
                let subject = f.next().unwrap_or_default().to_owned();
                (!sha.is_empty()).then_some(orbit_proto::CommitInfo { sha, subject, time_ms: time * 1000, merge: parents > 1 })
            })
            .collect();
        let more = commits.len() > limit;
        commits.truncate(limit);
        Ok((commits, more))
    }

    /// HEAD's tree, or the empty tree on an unborn branch.
    pub async fn head_tree(&self, repo: &Path) -> Result<TreeId> {
        let info = self.repo(repo).await?;
        let out = self.git_output(&info.root, ["rev-parse", "--verify", "-q", "HEAD^{tree}"], Opts::default()).await?;
        if out.ok() {
            return Ok(TreeId::new(first_line(&out.stdout)));
        }
        let empty = self
            .git_with(&info.root, ["hash-object", "-t", "tree", "-w", "--stdin"], Opts { stdin: Some(b""), ..Opts::default() })
            .await?;
        Ok(TreeId::new(first_line(&empty)))
    }

    /// Paths changed between two tree-ish ids (no rename pairing), cached.
    pub async fn changed_paths(&self, repo: &Path, from: &TreeId, to: &TreeId) -> Result<Arc<Vec<String>>> {
        let key = (from.clone(), to.clone());
        let repo = repo.to_owned();
        self.inner
            .names
            .get_or_try_init(key, || async move {
                let info = self.checkpoint_repo(&repo).await?;
                let out = self
                    .git(
                        &info.root,
                        ["diff", "--no-ext-diff", "--no-relative", "--no-renames", "--name-only", "-z", from.as_str(), to.as_str(), "--"],
                    )
                    .await?;
                Ok(Arc::new(nul_fields(&out).collect()))
            })
            .await
    }
}
