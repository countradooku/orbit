//! What a checkpoint knows beyond its tree: where HEAD was, when it was
//! taken, and the nested repositories snapshotted with it.
//!
//! * **Nested repositories as their own scopes.** A git repository inside
//!   the workspace (a vendored checkout, an initialized submodule) is
//!   snapshotted into its own repository at every checkpoint, under the
//!   same thread, and left out of the outer snapshot. A turn's diff, a
//!   revert and a restore then reach into it like into the workspace's own
//!   repository; a restore covers them all or none.
//! * **What a turn wrote, not what it pulled.** Each checkpoint also
//!   records HEAD and the time, in a commit pinned at
//!   `refs/orbit/meta/<thread>/<n>` whose tree is the checkpoint's and
//!   whose parent is HEAD. When HEAD moved during a turn (a pull, merge or
//!   rebase), files that only commits older than the turn touched are
//!   left out of its diff: the agent didn't write them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use orbit_proto::ThreadId;

use super::cmd::{Opts, first_line, nul_fields};
use super::{Git, GitError, RepoInfo, Restored, Result, TreeId};

pub(crate) const META: &str = "refs/orbit/meta";

/// A checkpoint with what was recorded beside its tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointMeta {
    pub n: u32,
    pub tree: TreeId,
    /// HEAD's commit when it was taken; `None` on an unborn branch or in a
    /// folder without git.
    pub head: Option<String>,
    /// When it was taken, Unix seconds.
    pub at: u64,
    /// Nested repositories snapshotted with it: path relative to the top
    /// level (`/`-separated) and its tree there.
    pub nested: Vec<(String, TreeId)>,
}

impl CheckpointMeta {
    pub fn nested_tree(&self, repo: &str) -> Option<&TreeId> {
        self.nested.iter().find(|(p, _)| p == repo).map(|(_, t)| t)
    }
}

pub(crate) fn meta_ref(thread: ThreadId, n: u32) -> String {
    format!("{META}/{thread}/{n}")
}

/// The meta commit's message: a title, then one `nested <tree> <path>` line
/// per nested repository.
pub(crate) fn meta_message(nested: &[(String, TreeId)]) -> String {
    let mut message = String::from("Orbit checkpoint\n");
    if !nested.is_empty() {
        message.push('\n');
        for (path, tree) in nested {
            message.push_str(&format!("nested {tree} {path}\n"));
        }
    }
    message
}

fn parse_nested(message: &str) -> Vec<(String, TreeId)> {
    message
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("nested ")?;
            let (tree, path) = rest.split_once(' ')?;
            Some((path.to_owned(), TreeId::new(tree)))
        })
        .collect()
}

/// Parses `for-each-ref` output written with [`META_FORMAT`].
fn parse_metas(out: &[u8], prefix: &str) -> Vec<CheckpointMeta> {
    let text = String::from_utf8_lossy(out);
    let mut list: Vec<CheckpointMeta> = text
        .split("\0\n")
        .filter_map(|record| {
            let mut fields = record.trim_start_matches('\n').splitn(5, '\0');
            let name = fields.next()?;
            let n = name.strip_prefix(prefix)?.parse().ok()?;
            let tree = TreeId::new(fields.next()?.trim());
            let head = fields.next()?.split_whitespace().next().map(str::to_owned);
            let at = fields.next()?.trim().parse().unwrap_or(0);
            let nested = parse_nested(fields.next().unwrap_or_default());
            Some(CheckpointMeta { n, tree, head, at, nested })
        })
        .collect();
    list.sort_by_key(|m| m.n);
    list
}

const META_FORMAT: &str = "--format=%(refname)%00%(tree)%00%(parent)%00%(committerdate:unix)%00%(contents)%00";

/// Who Orbit's own bookkeeping commits are by, whatever the repository's
/// configuration says (it may name nobody).
pub(crate) const COMMIT_ENV: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Orbit"),
    ("GIT_AUTHOR_EMAIL", "orbit@localhost"),
    ("GIT_COMMITTER_NAME", "Orbit"),
    ("GIT_COMMITTER_EMAIL", "orbit@localhost"),
];

/// Nested repositories in an untracked listing (`ls-files -o`, which shows
/// a repository inside the working tree as `path/`), and the submodules
/// `.gitmodules` names, that have their own repository: a `.git` folder, or
/// a `.git` file pointing outside this repository (a linked worktree of the
/// same repository shares its refs and is not a scope of its own).
pub(crate) fn nested_repos(info: &RepoInfo, untracked: &[u8]) -> (Vec<String>, Vec<String>) {
    let mut untracked_repos = Vec::new();
    for entry in nested_entries(untracked) {
        let rel = entry.trim_end_matches('/');
        if is_own_repo(info, &info.root.join(rel)) {
            untracked_repos.push(rel.to_owned());
        }
    }
    let mut submodules = Vec::new();
    if let Ok(text) = std::fs::read_to_string(info.root.join(".gitmodules")) {
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            if key.trim() != "path" {
                continue;
            }
            let rel = value.trim().trim_end_matches('/').to_owned();
            if !rel.is_empty() && !untracked_repos.contains(&rel) && info.root.join(&rel).join(".git").exists() {
                submodules.push(rel);
            }
        }
    }
    (untracked_repos, submodules)
}

fn nested_entries(untracked: &[u8]) -> impl Iterator<Item = String> + '_ {
    untracked
        .split(|&b| b == 0)
        .filter(|p| p.last() == Some(&b'/'))
        .map(|p| String::from_utf8_lossy(p).into_owned())
}

fn is_own_repo(info: &RepoInfo, dir: &Path) -> bool {
    let dot_git = dir.join(".git");
    let Ok(meta) = std::fs::symlink_metadata(&dot_git) else { return false };
    if meta.is_dir() {
        return dot_git.join("HEAD").exists();
    }
    // `gitdir: <path>`: a submodule's (under `.git/modules`, its own
    // repository) or a linked worktree's (under `<common>/worktrees`).
    let Ok(text) = std::fs::read_to_string(&dot_git) else { return false };
    let Some(target) = text.trim().strip_prefix("gitdir:") else { return false };
    let target = PathBuf::from(target.trim());
    let target = if target.is_absolute() { target } else { dir.join(target) };
    let target = std::fs::canonicalize(&target).unwrap_or(target);
    let common = std::fs::canonicalize(&info.common_dir).unwrap_or_else(|_| info.common_dir.clone());
    let worktrees = common.join("worktrees");
    !target.starts_with(&worktrees) && target != common
}

impl Git {
    /// Writes the meta commit of checkpoint `tree` (parent HEAD, none when
    /// there is no HEAD: an unborn branch, a folder without git) and returns
    /// its id. One process when HEAD exists.
    pub(crate) async fn write_meta(&self, info: &RepoInfo, tree: &TreeId, nested: &[(String, TreeId)]) -> Result<String> {
        let message = meta_message(nested);
        let env: Vec<(&str, &std::ffi::OsStr)> = COMMIT_ENV.iter().map(|(k, v)| (*k, std::ffi::OsStr::new(*v))).collect();
        let opts = Opts { env: &env, stdin: Some(message.as_bytes()), ..Opts::default() };
        let out = self.git_output(&info.root, ["commit-tree", tree.as_str(), "-p", "HEAD"], opts).await?;
        if out.ok() {
            return Ok(first_line(&out.stdout));
        }
        let out = self.git_with(&info.root, ["commit-tree", tree.as_str()], opts).await?;
        Ok(first_line(&out))
    }

    /// The thread's checkpoints with what was recorded beside them, oldest
    /// first. Checkpoints taken before Orbit recorded these are missing.
    pub async fn checkpoint_metas(&self, repo: &Path, thread: ThreadId) -> Result<Vec<CheckpointMeta>> {
        let info = self.checkpoint_repo(repo).await?;
        self.load_metas(&info, thread).await
    }

    pub(crate) async fn load_metas(&self, info: &RepoInfo, thread: ThreadId) -> Result<Vec<CheckpointMeta>> {
        let key = (info.common_dir.clone(), thread);
        if let Some(list) = self.inner.metas.lock().unwrap().get(&key) {
            return Ok(list.clone());
        }
        let prefix = format!("{META}/{thread}/");
        let out = self.git(&info.root, ["for-each-ref", META_FORMAT, prefix.as_str()]).await?;
        let list = parse_metas(&out, &prefix);
        self.inner.metas.lock().unwrap().insert(key, list.clone());
        Ok(list)
    }

    pub(crate) fn forget_metas(&self, info: &RepoInfo, thread: Option<ThreadId>) {
        let mut metas = self.inner.metas.lock().unwrap();
        metas.retain(|(dir, t), _| dir != &info.common_dir || thread.is_some_and(|thread| *t != thread));
    }

    /// The checkpoints whose trees are `from` and `to` (`to` absent: the
    /// working tree). A tree that comes back (a turn that changed only a
    /// nested repository, or nothing) names more than one checkpoint:
    /// `hint` is the number `from` is expected to have (turn `n` starts
    /// from checkpoint `n - 1`), and `to` is the first match after `from`.
    pub async fn turn_metas(
        &self,
        repo: &Path,
        thread: ThreadId,
        from: &TreeId,
        to: Option<&TreeId>,
        hint: Option<u32>,
    ) -> Result<(Option<CheckpointMeta>, Option<CheckpointMeta>)> {
        let metas = self.checkpoint_metas(repo, thread).await?;
        Ok(pick_pair(&metas, from, to, hint))
    }

    /// The nested repositories the thread's checkpoints track, by relative
    /// path, as the newest checkpoint recorded them.
    pub async fn nested_scopes(&self, repo: &Path, thread: ThreadId) -> Vec<String> {
        let Ok(metas) = self.checkpoint_metas(repo, thread).await else { return Vec::new() };
        metas.last().map(|m| m.nested.iter().map(|(p, _)| p.clone()).collect()).unwrap_or_default()
    }

    /// Paths a pull, merge or rebase between two checkpoints brought in:
    /// changed only by commits that are older than the first checkpoint,
    /// not by a commit made since, and not left uncommitted at the end.
    /// Empty when HEAD did not move (or either end is unknown).
    pub async fn imported_paths(&self, repo: &Path, from: &CheckpointMeta, to: &CheckpointMeta) -> Result<HashSet<String>> {
        let (Some(start), Some(end)) = (from.head.as_deref(), to.head.as_deref()) else { return Ok(HashSet::new()) };
        if start == end {
            return Ok(HashSet::new());
        }
        let info = self.checkpoint_repo(repo).await?;
        let range = format!("{start}..{end}");
        let out = self
            .git(&info.root, ["-c", "log.showSignature=false", "log", "--no-merges", "--format=%H %ct", range.as_str(), "--"])
            .await?;
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for line in String::from_utf8_lossy(&out).lines() {
            let Some((sha, time)) = line.split_once(' ') else { continue };
            let time: u64 = time.trim().parse().unwrap_or(u64::MAX);
            if time < from.at { old.push(sha.to_owned()) } else { new.push(sha.to_owned()) }
        }
        if old.is_empty() {
            return Ok(HashSet::new());
        }
        let mut imported = self.paths_of_commits(&info, &old).await?;
        for path in self.paths_of_commits(&info, &new).await? {
            imported.remove(&path);
        }
        // Work left uncommitted at the end is the turn's, even on a pulled file.
        let out = self
            .git(&info.root, ["diff", "--no-ext-diff", "--no-relative", "--no-renames", "--name-only", "-z", end, to.tree.as_str(), "--"])
            .await?;
        for path in nul_fields(&out) {
            imported.remove(&path);
        }
        Ok(imported)
    }

    /// What a turn changed, from checkpoint `from` to checkpoint `to`,
    /// without the files a pull, merge or rebase during it brought in.
    pub async fn turn_changes(
        &self,
        repo: &Path,
        thread: ThreadId,
        turn: u32,
        from: &TreeId,
        to: &TreeId,
    ) -> Result<Vec<orbit_proto::FileChange>> {
        let diff = self.diff(repo, from, Some(to)).await?;
        let imported = match self.turn_metas(repo, thread, from, Some(to), turn.checked_sub(1)).await {
            Ok((Some(start), Some(end))) => self.imported_paths(repo, &start, &end).await.unwrap_or_default(),
            _ => HashSet::new(),
        };
        Ok(diff.files.iter().filter(|f| !is_imported(&imported, f)).map(|f| f.to_change()).collect())
    }

    async fn paths_of_commits(&self, info: &RepoInfo, commits: &[String]) -> Result<HashSet<String>> {
        if commits.is_empty() {
            return Ok(HashSet::new());
        }
        let stdin = commits.join("\n") + "\n";
        let out = self
            .git_with(
                &info.root,
                ["diff-tree", "--stdin", "--no-commit-id", "-r", "--root", "--name-only", "-z", "--no-renames", "--no-ext-diff"],
                Opts { stdin: Some(stdin.as_bytes()), ..Opts::default() },
            )
            .await?;
        Ok(nul_fields(&out).filter(|p| !p.is_empty()).collect())
    }

    /// [`Git::restore`] of the workspace and of every nested repository the
    /// checkpoint with `tree` recorded, all or none: when one fails, those
    /// already restored are put back as they were.
    /// `hint` is the checkpoint's expected number, as for [`Git::turn_metas`].
    pub async fn restore_scopes(&self, repo: &Path, thread: ThreadId, tree: &TreeId, hint: Option<u32>) -> Result<Restored> {
        let info = self.checkpoint_repo(repo).await?;
        let metas = self.load_metas(&info, thread).await.unwrap_or_default();
        let nested = pick_pair(&metas, tree, None, hint).0.map(|m| m.nested).unwrap_or_default();
        let mut done: Vec<(PathBuf, Restored)> = Vec::new();
        for (rel, nested_tree) in &nested {
            let path = info.root.join(rel);
            if !path.join(".git").exists() {
                log::debug!("nested {rel} is gone; not restored");
                continue;
            }
            match self.restore(&path, thread, nested_tree).await {
                Ok(restored) => done.push((path, restored)),
                Err(err) => {
                    self.put_back(thread, done).await;
                    return Err(GitError::Invalid(format!("Nothing was restored: {rel} could not be ({err}).")));
                }
            }
        }
        match self.restore(&info.root, thread, tree).await {
            Ok(restored) => Ok(restored),
            Err(err) => {
                self.put_back(thread, done).await;
                Err(err)
            }
        }
    }

    async fn put_back(&self, thread: ThreadId, done: Vec<(PathBuf, Restored)>) {
        for (path, restored) in done.into_iter().rev() {
            if let Err(err) = self.restore(&path, thread, &restored.undo).await {
                log::warn!("could not put {} back: {err}", path.display());
            }
        }
    }

    /// [`Git::undo_restore`] of the workspace, then of the nested
    /// repositories that were restored with it.
    pub async fn undo_restore_scopes(&self, repo: &Path, thread: ThreadId) -> Result<Restored> {
        let info = self.checkpoint_repo(repo).await?;
        let undone = self.undo_restore(&info.root, thread).await?;
        let nested: HashSet<String> = self
            .load_metas(&info, thread)
            .await
            .unwrap_or_default()
            .iter()
            .flat_map(|m| m.nested.iter().map(|(p, _)| p.clone()))
            .collect();
        for rel in nested {
            let path = info.root.join(&rel);
            if !path.join(".git").exists() {
                continue;
            }
            match self.undo_restore(&path, thread).await {
                Ok(_) | Err(GitError::Invalid(_)) => {}
                Err(err) => log::warn!("could not undo the restore of {rel}: {err}"),
            }
        }
        Ok(undone)
    }
}

/// Whether a pull, merge or rebase brought `file` in: every path it has
/// (new and old) is in `imported`.
pub fn is_imported(imported: &HashSet<String>, file: &orbit_proto::FileDiff) -> bool {
    !imported.is_empty() && [file.new_path.as_deref(), file.old_path.as_deref()].into_iter().flatten().all(|p| imported.contains(p))
}

/// See [`Git::turn_metas`].
fn pick_pair(
    metas: &[CheckpointMeta],
    from: &TreeId,
    to: Option<&TreeId>,
    hint: Option<u32>,
) -> (Option<CheckpointMeta>, Option<CheckpointMeta>) {
    let first = match hint {
        Some(hint) => metas.iter().filter(|m| m.tree == *from).min_by_key(|m| m.n.abs_diff(hint)).cloned(),
        None => {
            let adjacent = to.and_then(|to| metas.windows(2).rev().find(|w| w[0].tree == *from && w[1].tree == *to));
            match adjacent {
                Some(w) => Some(w[0].clone()),
                None => metas.iter().rev().find(|m| m.tree == *from).cloned(),
            }
        }
    };
    let second = to.and_then(|to| {
        let after = first.as_ref().map_or(0, |f| f.n);
        metas.iter().find(|m| m.tree == *to && m.n > after).or_else(|| metas.iter().rev().find(|m| m.tree == *to)).cloned()
    });
    (first, second)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(n: u32, tree: &str) -> CheckpointMeta {
        CheckpointMeta { n, tree: TreeId::new(tree), head: None, at: 0, nested: Vec::new() }
    }

    #[test]
    fn messages_round_trip_their_nested_repositories() {
        let nested = vec![("libs/a b".to_owned(), TreeId::new("t1")), ("vendor/x".to_owned(), TreeId::new("t2"))];
        assert_eq!(parse_nested(&meta_message(&nested)), nested);
        assert!(parse_nested(&meta_message(&[])).is_empty());
    }

    #[test]
    fn for_each_ref_records_parse() {
        let out = b"refs/orbit/meta/t/1\0tree1\0head1\x00100\0Orbit checkpoint\n\nnested sub sub/x\n\0\nrefs/orbit/meta/t/0\0tree0\0\x0090\0Orbit checkpoint\n\0\n";
        let list = parse_metas(out, "refs/orbit/meta/t/");
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].n, list[0].head.as_deref(), list[0].at), (0, None, 90));
        assert_eq!((list[1].n, list[1].head.as_deref(), list[1].at), (1, Some("head1"), 100));
        assert_eq!(list[1].nested, vec![("sub/x".to_owned(), TreeId::new("sub"))]);
    }

    #[test]
    fn the_adjacent_pair_wins_over_a_repeated_tree() {
        let metas = vec![meta(0, "a"), meta(1, "b"), meta(2, "a"), meta(3, "c")];
        let (from, to) = pick_pair(&metas, &TreeId::new("a"), Some(&TreeId::new("c")), None);
        assert_eq!((from.unwrap().n, to.unwrap().n), (2, 3));
        let (from, to) = pick_pair(&metas, &TreeId::new("a"), Some(&TreeId::new("b")), None);
        assert_eq!((from.unwrap().n, to.unwrap().n), (0, 1));
        let (from, to) = pick_pair(&metas, &TreeId::new("b"), None, None);
        assert_eq!((from.unwrap().n, to), (1, None));
        // The turn number settles which of the same trees is meant.
        let same = vec![meta(0, "a"), meta(1, "a"), meta(2, "a")];
        let (from, to) = pick_pair(&same, &TreeId::new("a"), Some(&TreeId::new("a")), Some(0));
        assert_eq!((from.unwrap().n, to.unwrap().n), (0, 1));
        let (from, to) = pick_pair(&same, &TreeId::new("a"), Some(&TreeId::new("a")), Some(1));
        assert_eq!((from.unwrap().n, to.unwrap().n), (1, 2));
        let (from, _) = pick_pair(&same, &TreeId::new("a"), None, Some(0));
        assert_eq!(from.unwrap().n, 0);
    }

    #[test]
    fn untracked_listings_name_nested_folders_only() {
        let listing = b"a.txt\0sub/inner/\0b/c.rs\0vendor/\0";
        let found: Vec<String> = nested_entries(listing).collect();
        assert_eq!(found, vec!["sub/inner/", "vendor/"]);
    }
}
