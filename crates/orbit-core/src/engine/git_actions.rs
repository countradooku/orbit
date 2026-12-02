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
            GitCommand::Pull { thread } | GitCommand::Sync { thread } | GitCommand::Publish { thread } => {
                let repo = self.repo_for(thread)?;
                let service = self.forge.service.clone();
                let (pull, push, rebase) = match command {
                    GitCommand::Pull { .. } => (true, false, false),
                    GitCommand::Sync { .. } => (true, true, true),
                    _ => (false, true, false),
                };
                activity.start(thread, if pull { GitStep::Pull } else { GitStep::Push });
                Ok(deferred(async move {
                    let result = remote_action(&git, &activity, thread, &repo, pull, push, rebase).await;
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
            GitCommand::Commit { thread, message, paths, branch, push } => {
                let repo = self.repo_for(thread)?;
                let (tx, service) = (self.internal_tx.clone(), self.forge.service.clone());
                activity.start(thread, if branch.is_some() { GitStep::Branch } else { GitStep::Commit });
                Ok(deferred(async move {
                    let result = commit_action(&git, &activity, thread, &repo, &message, &paths, branch.as_deref(), push).await;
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

async fn remote_action(
    git: &Git,
    activity: &GitActivity,
    thread: ThreadId,
    repo: &Path,
    pull: bool,
    push: bool,
    rebase: bool,
) -> CommandResult {
    let mut sink = activity.sink(thread);
    if pull {
        git.pull(repo, rebase, &mut sink).await.map_err(|e| e.to_string())?;
    }
    if !push {
        return Ok(Reply::Done);
    }
    activity.step(thread, GitStep::Push);
    let pushed = git.push_with(repo, &mut sink).await.map_err(|e| e.to_string())?;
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
) -> CommandResult {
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
    let pushed = git.push_with(repo, &mut sink).await.map_err(|e| e.to_string())?;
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
