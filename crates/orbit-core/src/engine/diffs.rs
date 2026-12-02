//! The review's diffs: scopes, options and the workspace's nested
//! repositories (`Command::Review`, and `Command::Diff` on top of it).
//!
//! * A turn's diff leaves out what a pull, merge or rebase during the turn
//!   brought in ([`crate::git::Git::imported_paths`]), and says which files
//!   it left out.
//! * Every reply is cut at [`DIFF_LIMIT_BYTES`] on a file boundary, with
//!   [`DIFF_TRUNCATED`] at the end, so no diff can outgrow a frame.
//! * A nested repository's turn and thread diffs read the trees its own
//!   checkpoints recorded beside the workspace's.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use orbit_proto::*;

use super::orchestrator::{Orchestrator, Outcome};
use crate::git::{Git, TreeId};

/// How many commits the commit scope lists unless asked otherwise.
const COMMITS: usize = 200;

/// Where a scope's diff is read: the repository and its two trees (`to`
/// absent: the working tree).
struct Range {
    root: PathBuf,
    from: TreeId,
    to: Option<TreeId>,
    /// The workspace's own checkpoints of a turn, to find what it imported.
    turn: Option<(TreeId, Option<TreeId>)>,
}

impl Orchestrator {
    /// Commands of [`ReviewCommand`].
    pub(crate) fn review_request(&mut self, command: ReviewCommand) -> Outcome {
        match command {
            ReviewCommand::Diff(request) => self.review_diff(request, false),
            ReviewCommand::Commits { thread, base, limit } => {
                let repo = match self.repo_for(thread) {
                    Ok(repo) => repo,
                    Err(e) => return Outcome::Ready(Err(e)),
                };
                let base = base.filter(|b| !b.trim().is_empty()).or_else(|| self.default_branch(thread));
                let limit = if limit == 0 { COMMITS } else { limit as usize };
                let git = self.git.clone();
                Outcome::Deferred(Box::pin(async move {
                    let (commits, truncated) = git.branch_commits(&repo, base.as_deref(), limit).await.map_err(|e| e.to_string())?;
                    Ok(Reply::Review(Box::new(ReviewReply::Commits(CommitList { commits, truncated }))))
                }))
            }
            ReviewCommand::RevertPatch { thread, repo, patch } => {
                let root = match self.repo_for(thread).and_then(|root| nested_root(&root, &repo)) {
                    Ok(root) => root,
                    Err(e) => return Outcome::Ready(Err(e)),
                };
                let git = self.git.clone();
                Outcome::Deferred(Box::pin(async move {
                    git.revert_patch(&root, &patch).await.map(|_| Reply::Done).map_err(|e| e.to_string())
                }))
            }
            ReviewCommand::FileContext { thread, scope, repo, path, context, ignore_whitespace } => {
                let workspace = match self.repo_for(thread) {
                    Ok(root) => root,
                    Err(e) => return Outcome::Ready(Err(e)),
                };
                let trees = self.checkpointed_range(thread, &scope);
                let git = self.git.clone();
                Outcome::Deferred(Box::pin(async move {
                    let range = resolve(&git, &workspace, thread, &scope, &repo, trees).await?;
                    let patch = git
                        .diff_file_with(&range.root, &range.from, range.to.as_ref(), &path, context, ignore_whitespace)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(Reply::Diff(patch))
                }))
            }
        }
    }

    /// The trees a checkpointed scope compares in the workspace's own
    /// repository, read from the timeline; `None` for the other scopes (and
    /// turns without checkpoints).
    fn checkpointed_range(&mut self, thread: ThreadId, scope: &DiffScope) -> Option<(String, Option<String>)> {
        match scope {
            DiffScope::Turn(n) => self.turn_range(thread, *n),
            DiffScope::Thread => self.thread_base(thread).map(|base| (base, None)),
            DiffScope::SinceTurn(n) => self.since_turn_range(thread, *n),
            DiffScope::Base(_) | DiffScope::Uncommitted | DiffScope::Commit(_) => None,
        }
    }

    /// A scope's diff. `legacy` replies `Reply::Diff` with the patch alone
    /// (`Command::Diff`); otherwise [`ReviewReply::Diff`].
    pub(crate) fn review_diff(&mut self, request: DiffRequest, legacy: bool) -> Outcome {
        let DiffRequest { thread, scope, ignore_whitespace, repo } = request;
        let workspace = match self.repo_for(thread) {
            Ok(root) => root,
            // Outside a project (a chat in its scratch folder) nothing is
            // checkpointed; the agent's own edits still say what changed.
            Err(e) => {
                let scratch = self.store.dir().join("scratch").join(thread.to_string());
                let outcome = match scope {
                    DiffScope::Turn(n) => self.edits_diff(thread, &scratch, move |turn| turn == n),
                    DiffScope::Thread => self.edits_diff(thread, &scratch, |_| true),
                    DiffScope::SinceTurn(n) => self.edits_diff(thread, &scratch, move |turn| turn >= n),
                    _ => Outcome::Ready(Err(e)),
                };
                return patch_reply(outcome, legacy);
            }
        };
        let trees = self.checkpointed_range(thread, &scope);
        // Without checkpoints (turns from before Orbit could snapshot this
        // folder), the diff is what the agent's own edits describe.
        if trees.is_none() && repo.is_empty() {
            let outcome = match scope {
                DiffScope::Turn(n) => Some(self.edits_diff(thread, &workspace, move |turn| turn == n)),
                DiffScope::Thread => Some(self.edits_diff(thread, &workspace, |_| true)),
                DiffScope::SinceTurn(n) => Some(self.edits_diff(thread, &workspace, move |turn| turn >= n)),
                _ => None,
            };
            if let Some(outcome) = outcome {
                return patch_reply(outcome, legacy);
            }
        }
        let is_turn = matches!(scope, DiffScope::Turn(_));
        let git = self.git.clone();
        Outcome::Deferred(Box::pin(async move {
            let range = resolve(&git, &workspace, thread, &scope, &repo, trees).await?;
            let diff = git
                .diff_with(&range.root, &range.from, range.to.as_ref(), ignore_whitespace)
                .await
                .map_err(|e| e.to_string())?;
            let imported = match (&range.turn, is_turn && repo.is_empty()) {
                (Some((from, to)), true) => imported(&git, &workspace, thread, from, to.as_ref(), start_hint(&scope)).await,
                _ => HashSet::new(),
            };
            let mut left_out = Vec::new();
            let files: Vec<&str> = diff
                .files
                .iter()
                .filter(|f| {
                    let out = crate::git::is_imported(&imported, f);
                    if out {
                        left_out.push(f.path().to_owned());
                    }
                    !out
                })
                .map(|f| f.raw.as_str())
                .collect();
            let (patch, truncated) = limit_patch(&files, DIFF_LIMIT_BYTES);
            if legacy {
                return Ok(Reply::Diff(patch));
            }
            let repos = git.nested_scopes(&workspace, thread).await;
            Ok(Reply::Review(Box::new(ReviewReply::Diff(ReviewDiff { patch, repos, truncated, left_out }))))
        }))
    }
}

/// A diff from the agent's own edits, as either reply.
fn patch_reply(outcome: Outcome, legacy: bool) -> Outcome {
    let wrap = move |reply: Reply| match reply {
        Reply::Diff(patch) if !legacy => {
            let parts = [patch.as_str()];
            let (patch, truncated) = limit_patch(&parts, DIFF_LIMIT_BYTES);
            Reply::Review(Box::new(ReviewReply::Diff(ReviewDiff { patch, truncated, ..Default::default() })))
        }
        other => other,
    };
    match outcome {
        Outcome::Ready(result) => Outcome::Ready(result.map(wrap)),
        Outcome::Deferred(future) => Outcome::Deferred(Box::pin(async move { future.await.map(wrap) })),
    }
}

/// Paths a turn imported (none when unknown).
async fn imported(git: &Git, workspace: &Path, thread: ThreadId, from: &TreeId, to: Option<&TreeId>, hint: Option<u32>) -> HashSet<String> {
    let Ok((Some(start), Some(end))) = git.turn_metas(workspace, thread, from, to, hint).await else { return HashSet::new() };
    git.imported_paths(workspace, &start, &end).await.unwrap_or_else(|err| {
        log::debug!("imported paths of {thread}: {err}");
        HashSet::new()
    })
}

/// The number of the checkpoint a scope starts from: turn `n` starts from
/// checkpoint `n - 1`, the thread from the baseline.
fn start_hint(scope: &DiffScope) -> Option<u32> {
    match scope {
        DiffScope::Turn(n) | DiffScope::SinceTurn(n) => n.checked_sub(1),
        DiffScope::Thread => Some(0),
        _ => None,
    }
}

/// The folder of the nested repository `repo` (relative to the workspace's
/// top level; `""` is the workspace itself). Refuses paths that leave it.
pub(crate) fn nested_root(workspace: &Path, repo: &str) -> Result<PathBuf, String> {
    let rel = Path::new(repo.trim());
    if rel.as_os_str().is_empty() {
        return Ok(workspace.to_owned());
    }
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("“{repo}” is not a folder in this workspace."));
    }
    let root = workspace.join(rel);
    if !root.join(".git").exists() {
        return Err(format!("“{repo}” is not a repository in this workspace."));
    }
    Ok(root)
}

/// Where a scope's diff is read. `trees` is the workspace's checkpointed
/// range, when the scope has one.
async fn resolve(
    git: &Git,
    workspace: &Path,
    thread: ThreadId,
    scope: &DiffScope,
    repo: &str,
    trees: Option<(String, Option<String>)>,
) -> Result<Range, String> {
    let root = nested_root(workspace, repo)?;
    let trees = trees.map(|(from, to)| (TreeId::new(from), to.map(TreeId::new)));
    let Some((from, to)) = trees else {
        let (from, to) = git.scope_range(&root, thread, scope).await.map_err(|e| e.to_string())?;
        return Ok(Range { root, from, to, turn: None });
    };
    if repo.trim().is_empty() {
        return Ok(Range { root, from: from.clone(), to: to.clone(), turn: Some((from, to)) });
    }
    // A nested repository: the trees its checkpoints recorded beside the
    // workspace's. One that appeared later starts from nothing.
    let (start, end) = git.turn_metas(workspace, thread, &from, to.as_ref(), start_hint(scope)).await.map_err(|e| e.to_string())?;
    let nested_from = match start.as_ref().and_then(|m| m.nested_tree(repo)) {
        Some(tree) => tree.clone(),
        None => git.empty_tree(&root).await.map_err(|e| e.to_string())?,
    };
    let nested_to = match to {
        Some(_) => end.as_ref().and_then(|m| m.nested_tree(repo)).cloned(),
        None => None,
    };
    Ok(Range { root, from: nested_from, to: nested_to, turn: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_roots_stay_inside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("libs/inner/.git")).unwrap();
        assert_eq!(nested_root(dir.path(), "").unwrap(), dir.path());
        assert_eq!(nested_root(dir.path(), "libs/inner").unwrap(), dir.path().join("libs/inner"));
        assert!(nested_root(dir.path(), "../x").is_err());
        assert!(nested_root(dir.path(), "/etc").is_err());
        assert!(nested_root(dir.path(), "libs").is_err(), "not a repository");
    }
}
