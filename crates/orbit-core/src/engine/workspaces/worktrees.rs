//! Worktrees through a thread's life: where a new thread works, the setup
//! script in a terminal, a folder that went missing, and letting go.
//!
//! * **Where a thread starts** ([`Command::CreateThreadAt`]): the project's
//!   checkout, a new worktree from a chosen base, or a worktree another
//!   thread works in (shared, with its ports).
//! * **Setup** runs in an engine-owned terminal once the worktree exists,
//!   as the run [`SETUP_TARGET`]: the thread's dock shows its output and
//!   exit code, and the thread's messages wait until it ends (or the user
//!   skips it). "Run again" runs it again.
//! * **Missing folders.** A message to a thread whose worktree folder is
//!   gone (a cleanup policy, a merge tool, the user) makes it again on the
//!   thread's branch and runs setup first (T3 Code #19124).
//! * **Letting go.** The cleanup policies in
//!   `Settings::maintenance.worktrees` are checked when a thread is settled
//!   or archived, on the maintenance sweep and on request. A worktree is
//!   never removed while it has uncommitted changes, while a thread in it
//!   runs, or while another thread the policies keep works in it. Deleting a
//!   thread removes its worktree (`with_thread`), unless another thread
//!   works in it or it has uncommitted changes; only the delete dialog's
//!   explicit choice (`DeleteThreadWith`) takes those.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use orbit_proto::*;

use super::super::orchestrator::{CommandResult, Deferred, Internal, Orchestrator, Outcome, worktree_branch};
use crate::git::{BranchCleanup, RemoveWorktree, WorktreeState};
use crate::provider::SessionInput;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The worktree side of the workspaces engine's state.
#[derive(Default)]
pub(crate) struct WorktreesState {
    /// Threads whose worktree is being made by [`Orchestrator::spawn_worktree`]:
    /// setup runs in a terminal once it is ready.
    pub(super) setup_pending: HashSet<ThreadId>,
    /// Threads told to work in the checkout while their worktree was made
    /// (by any path that ends in `Internal::WorktreeReady`).
    local: HashSet<ThreadId>,
    /// Folders being removed or made again, with the threads waiting on
    /// them to send their messages.
    busy: HashMap<PathBuf, Vec<ThreadId>>,
}

/// What a fate-choosing delete does with the worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorktreeFate {
    /// `Settings::maintenance.worktrees.with_thread`.
    Policy,
    Remove,
    Keep,
}

/// A thread working in a worktree, as the cleanup policies see it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UserFacts {
    pub(crate) archived: bool,
    pub(crate) settled: bool,
    pub(crate) updated_ms: u64,
    /// A turn runs, it is being set up, or it waits on a request.
    pub(crate) busy: bool,
    /// A client shows it.
    pub(crate) open: bool,
    /// When it was settled (Unix ms).
    pub(crate) settled_ms: Option<u64>,
}

/// Whether the policies let a worktree go, and why. `users` are every
/// thread working in it; all of them must agree.
#[cfg(test)]
pub(crate) fn decide(policy: &WorktreeCleanup, users: &[UserFacts], state: &WorktreeState, now_ms: u64) -> Option<CleanupReason> {
    decide_after(policy, 0, users, state, now_ms)
}

/// [`decide`], where "Remove when settled" waits `after_days` days after
/// the settle (0: the next run).
pub(crate) fn decide_after(policy: &WorktreeCleanup, after_days: u16, users: &[UserFacts], state: &WorktreeState, now_ms: u64) -> Option<CleanupReason> {
    if users.is_empty() || state.changed > 0 || users.iter().any(|u| u.busy) {
        return None;
    }
    let reason = |u: &UserFacts| -> Option<CleanupReason> {
        if u.archived && policy.with_thread {
            return Some(CleanupReason::Archived);
        }
        let settled_long_enough = u.settled_ms.is_none_or(|at| now_ms.saturating_sub(at) >= u64::from(after_days) * DAY_MS);
        if u.settled && policy.after_settle && settled_long_enough {
            return Some(CleanupReason::Settled);
        }
        if u.settled && policy.unchanged_settled && state.unchanged() {
            return Some(CleanupReason::Unchanged);
        }
        // Never from under a thread on screen.
        if u.open {
            return None;
        }
        if policy.after_merge && state.merged() {
            return Some(CleanupReason::Merged);
        }
        let days = policy.inactive_days;
        if days > 0 && now_ms.saturating_sub(u.updated_ms) >= u64::from(days) * DAY_MS {
            return Some(CleanupReason::Inactive { days });
        }
        None
    };
    let reasons: Vec<CleanupReason> = users.iter().map(reason).collect::<Option<_>>()?;
    let newest = users.iter().enumerate().max_by_key(|(_, u)| u.updated_ms).map_or(0, |(ix, _)| ix);
    Some(reasons[newest])
}

/// What a new worktree's thread is told about the files copied in from the
/// checkout (`.worktreeinclude` and the project's shared files): the first
/// few by name; `None` when there were none.
pub(crate) fn copied_notice(copied: &[String]) -> Option<String> {
    const NAMED: usize = 4;
    let (first, rest) = (copied.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>(), copied.len().saturating_sub(NAMED));
    match (copied.len(), rest) {
        (0, _) => None,
        (1, _) => Some(format!("Copied {} from the project folder (.worktreeinclude).", first[0])),
        (n, 0) => Some(format!("Copied {n} files from the project folder (.worktreeinclude): {}.", first.join(", "))),
        (n, more) => Some(format!("Copied {n} files from the project folder (.worktreeinclude): {} and {more} more.", first.join(", "))),
    }
}

/// Any policy that removes worktrees by itself is on.
pub(crate) fn policies_on(policy: &WorktreeCleanup) -> bool {
    policy.inactive_days > 0 || policy.after_settle || policy.after_merge || policy.unchanged_settled || policy.with_thread
}

/// Whether a scratch folder may go: its thread (a thread without a project)
/// is not busy or on screen, and is settled long enough under "Remove when
/// settled" or inactive long enough.
pub(crate) fn scratch_may_go(policy: &WorktreeCleanup, after_days: u16, user: &UserFacts, now_ms: u64) -> bool {
    if user.busy || user.open {
        return false;
    }
    let settled = user.settled && policy.after_settle && user.settled_ms.is_none_or(|at| now_ms.saturating_sub(at) >= u64::from(after_days) * DAY_MS);
    let inactive = policy.inactive_days > 0 && now_ms.saturating_sub(user.updated_ms) >= u64::from(policy.inactive_days) * DAY_MS;
    settled || inactive
}

/// One worktree a cleanup looks at.
struct Job {
    path: PathBuf,
    project: Option<ProjectId>,
    branch: Option<String>,
    base: Option<String>,
    users: Vec<ThreadId>,
    teardown: Option<String>,
    env: Vec<(String, String)>,
    state: Option<WorktreeState>,
}

impl Orchestrator {
    // ── Where a thread starts ────────────────────────────────────────────

    /// `Command::CreateThreadAt`.
    pub(crate) fn create_thread_at(&mut self, project: ProjectId, config: ThreadConfig, place: ThreadPlace) -> CommandResult {
        let record = self.store.project(project).cloned().ok_or("That project no longer exists.")?;
        match place {
            ThreadPlace::Checkout => self.create_thread(Some(project), config, false),
            ThreadPlace::NewWorktree { base } => {
                self.check_layout(&record, false)?;
                let reply = self.create_thread(Some(project), config, false)?;
                let Reply::Thread(id) = reply else { return Ok(reply) };
                // The worktree brings its own ports.
                self.update_thread(id, |t| {
                    t.status = ThreadStatus::Starting;
                    t.workspace.port_base = None;
                });
                let base = base.filter(|b| !b.trim().is_empty()).or_else(|| record.base_branch.clone());
                self.create_worktree_from(id, record, base);
                Ok(Reply::Thread(id))
            }
            ThreadPlace::Worktree { path } => {
                let workspace = self.shared_workspace(&record, &path).ok_or("No thread of this project works in that worktree any more.")?;
                let reply = self.create_thread(Some(project), config, false)?;
                if let Reply::Thread(id) = reply {
                    self.update_thread(id, |t| t.workspace = workspace);
                }
                Ok(reply)
            }
        }
    }

    /// The workspace of a worktree a thread of `project` works in (or one
    /// Orbit made for the project and kept).
    fn shared_workspace(&self, project: &Project, path: &str) -> Option<Workspace> {
        let from_thread = self
            .store
            .threads()
            .filter(|t| t.project == Some(project.id) && t.workspace.worktree.as_deref() == Some(path))
            .max_by_key(|t| t.updated_ms)
            .map(|t| t.workspace.clone());
        from_thread.or_else(|| {
            let record = self.git.worktrees().ok()?.into_iter().find(|r| r.path == Path::new(path))?;
            (record.project_root == Path::new(&project.path)).then(|| Workspace {
                branch: Some(record.branch),
                worktree: Some(path.to_owned()),
                port_base: Some(record.port_base),
            })
        })
    }

    /// `Internal::WorktreeReady`: the worktree exists (or failed to). Setup
    /// starts in a terminal; without one, queued messages go out.
    pub(crate) fn worktree_ready(&mut self, thread: ThreadId, result: Result<Workspace, String>, setup_log: Option<String>, copied: Vec<String>) {
        let in_terminal = self.workspaces.worktrees.setup_pending.remove(&thread);
        if self.workspaces.worktrees.local.remove(&thread) {
            // The thread moved to the checkout meanwhile: this one goes.
            if let Ok(Workspace { worktree: Some(path), .. }) = result {
                self.remove_worktree_now(PathBuf::from(path), thread, true);
            }
            return;
        }
        if self.store.thread(thread).is_none() {
            return; // deleted while it was being set up
        }
        let path = result.as_ref().ok().and_then(|w| w.worktree.clone()).map(PathBuf::from);
        let (notes, copied): (Vec<String>, Vec<String>) = copied.into_iter().partition(|c| c.starts_with(super::layout::NOTE));
        match result {
            Ok(workspace) => {
                self.update_thread(thread, |t| t.workspace = workspace.clone());
                self.continuation_ready(thread, workspace.worktree.clone());
                if let Some(line) = copied_notice(&copied) {
                    self.notice(thread, NoticeLevel::Info, line);
                }
                for note in notes {
                    self.notice(thread, NoticeLevel::Warning, note.trim_start_matches(super::layout::NOTE).to_owned());
                }
                let setup = self.setup_script(thread);
                if setup.is_some() && self.scripts_refused(thread) {
                    self.notice(
                        thread,
                        NoticeLevel::Info,
                        "The setup script didn’t run: an agent below Full access asked for this worktree.".into(),
                    );
                }
                let setup = setup.filter(|_| !self.scripts_refused(thread));
                if in_terminal && setup.is_some() {
                    if let Err(message) = self.start_setup(thread) {
                        self.notice(thread, NoticeLevel::Warning, message);
                        self.setup_finished(thread);
                    }
                } else {
                    if let Some(log) = setup_log {
                        self.notice(thread, NoticeLevel::Warning, format!("The setup script failed:\n{log}"));
                    }
                    self.setup_finished(thread);
                }
                if self.open.contains(&thread) {
                    self.watch_workspace(thread);
                }
                // Threads that waited for this folder to come back.
                if let Some(path) = path
                    && let Some(waiting) = self.workspaces.worktrees.busy.remove(&path)
                {
                    for other in waiting.into_iter().filter(|t| *t != thread) {
                        self.update_thread(other, |t| t.workspace = workspace.clone());
                        self.setup_finished(other);
                    }
                }
            }
            Err(message) => {
                // Threads waiting for a folder to come back fail with it.
                let mut failed = vec![thread];
                self.workspaces.worktrees.busy.retain(|_, waiting| {
                    let mine = waiting.contains(&thread);
                    if mine {
                        failed.extend(waiting.iter().copied().filter(|t| *t != thread));
                    }
                    !mine
                });
                for id in failed {
                    self.notice(id, NoticeLevel::Error, message.clone());
                    self.update_thread(id, |t| t.status = ThreadStatus::Failed { message: message.clone() });
                }
            }
        }
    }

    fn setup_script(&self, thread: ThreadId) -> Option<String> {
        let project = self.store.thread(thread)?.project?;
        self.store.project(project)?.scripts.setup.clone().filter(|s| !s.trim().is_empty())
    }

    /// Runs the project's setup script in the thread's worktree, in a
    /// terminal, as the run [`SETUP_TARGET`].
    pub(crate) fn start_setup(&mut self, thread: ThreadId) -> Result<TargetRun, String> {
        let script = self.setup_script(thread).ok_or("This project has no setup script.")?;
        self.open_run(thread, SETUP_TARGET.to_owned(), script, None)
    }

    /// The thread is ready to work: setup ended, was skipped or there was
    /// none. Queued messages go out.
    pub(crate) fn setup_finished(&mut self, thread: ThreadId) {
        let Some(record) = self.store.thread(thread) else { return };
        if record.status != ThreadStatus::Starting {
            return;
        }
        self.update_thread(thread, |t| t.status = ThreadStatus::Idle);
        self.start_next_queued(thread);
    }

    /// The setup run ended on its own (`code`) or was stopped (`None`).
    pub(crate) fn setup_ended(&mut self, thread: ThreadId, code: Option<i32>, stopped: bool) {
        if self.store.thread(thread).is_none_or(|t| t.status != ThreadStatus::Starting) {
            return; // run again later, by hand: the thread doesn't wait for it
        }
        if stopped {
            self.notice(thread, NoticeLevel::Info, "Setup was skipped.".into());
        } else if code != Some(0) {
            let how = code.map_or_else(|| "ended without an exit code".to_owned(), |c| format!("failed with exit code {c}"));
            self.notice(thread, NoticeLevel::Warning, format!("The setup script {how}. Its output is in the {SETUP_TARGET} tab."));
        }
        self.setup_finished(thread);
    }

    /// `WorkspaceCommand::WorkLocally`.
    pub(crate) fn work_locally(&mut self, thread: ThreadId) -> CommandResult {
        let record = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
        if record.workspace.worktree.is_some() {
            return Err("This thread already works in its worktree.".into());
        }
        let making = record.status == ThreadStatus::Starting;
        if !making && !matches!(record.status, ThreadStatus::Failed { .. }) {
            return Err("This thread already works in the project folder.".into());
        }
        // Every worktree being made reports back (here, from a pull
        // request's checkout, a team's): that report must not move the
        // thread back into it.
        if making {
            self.workspaces.worktrees.local.insert(thread);
        }
        self.update_thread(thread, |t| {
            t.workspace = Workspace::default();
            t.status = ThreadStatus::Starting;
        });
        self.notice(thread, NoticeLevel::Info, "Working in the project folder instead of a worktree.".into());
        if self.open.contains(&thread) {
            self.watch_workspace(thread);
        }
        self.setup_finished(thread);
        // Out of the worktree, out of its ports: a block of its own.
        self.ensure_ports(thread);
        Ok(Reply::Done)
    }

    // ── Missing folders ──────────────────────────────────────────────────

    /// Before a message: a thread whose worktree folder is gone (or is being
    /// removed) gets it back first. Returns whether the message must wait.
    pub(crate) fn restore_worktree_if_missing(&mut self, thread: &Thread) -> bool {
        if thread.status == ThreadStatus::Starting {
            return false; // already waiting for it
        }
        self.restore_worktree(thread)
    }

    fn restore_worktree(&mut self, thread: &Thread) -> bool {
        let Some(path) = thread.workspace.worktree.as_deref().map(PathBuf::from) else { return false };
        if let Some(waiting) = self.workspaces.worktrees.busy.get_mut(&path) {
            // Being removed or made: wait for it, then come back.
            if !waiting.contains(&thread.id) {
                waiting.push(thread.id);
            }
            self.update_thread(thread.id, |t| t.status = ThreadStatus::Starting);
            return true;
        }
        if path.exists() {
            return false;
        }
        let Some(project) = thread.project.and_then(|p| self.store.project(p)).cloned() else { return false };
        let branch = thread.workspace.branch.clone().unwrap_or_else(|| worktree_branch(thread.id));
        // Its agent worked in the folder that went away: the next session
        // resumes the conversation in the new one.
        if let Some(session) = self.runtimes.get_mut(&thread.id).and_then(|r| r.session.take()) {
            session.send(SessionInput::Shutdown);
        }
        self.workspaces.worktrees.busy.insert(path.clone(), vec![thread.id]);
        self.update_thread(thread.id, |t| t.status = ThreadStatus::Starting);
        self.notice(
            thread.id,
            NoticeLevel::Info,
            format!("The worktree folder was gone, so Orbit is making it again on {branch}."),
        );
        let base = project.base_branch.clone();
        self.spawn_worktree(thread.id, project, branch, base, Some(path));
        true
    }

    // ── Letting go ───────────────────────────────────────────────────────

    /// A thread is being deleted: what happens to its worktree. Only the
    /// user's explicit choice ([`WorktreeFate::Remove`], the delete dialog's
    /// checkbox) takes uncommitted changes; the policy, like every policy,
    /// leaves a worktree that has them.
    pub(crate) fn dispose_worktree(&mut self, thread: &Thread, fate: WorktreeFate) {
        let Some(path) = thread.workspace.worktree.clone() else { return };
        let global = &self.store.settings().maintenance.worktrees;
        let policy = self.thread_prefs().worktrees.cleanup_for(thread.project, global);
        let (remove, force) = match fate {
            WorktreeFate::Policy => (policy.is_some_and(|p| p.with_thread), false),
            WorktreeFate::Remove => (true, true),
            WorktreeFate::Keep => (false, false),
        };
        let shared = self.store.threads().any(|t| t.id != thread.id && t.workspace.worktree.as_deref() == Some(path.as_str()));
        if remove && !shared {
            self.remove_worktree_now(PathBuf::from(path), thread.id, force);
        }
    }

    /// Removes a worktree in the background: teardown, `git worktree
    /// remove`, its branch if merged. `force` takes uncommitted changes with
    /// it; without, a worktree that has some stays (its teardown doesn't
    /// run). Threads that send meanwhile wait and get it back.
    fn remove_worktree_now(&mut self, path: PathBuf, thread: ThreadId, force: bool) {
        let job = self.job(path, thread);
        self.workspaces.worktrees.busy.entry(job.path.clone()).or_default();
        let (git, tx) = (self.git.clone(), self.internal_tx.clone());
        tokio::spawn(async move {
            let path = job.path.clone();
            let changed = !force && path.is_dir() && git.status(&path).await.map_or(true, |s| !s.files.is_empty());
            if changed {
                log::info!("keeping worktree {}: it has uncommitted changes", path.display());
            } else {
                remove(&git, job, force).await;
            }
            let _ = tx.send(Internal::Run(Box::new(move |this: &mut Orchestrator| this.worktree_removed(&path))));
        });
    }

    /// A removal finished: threads that sent a message meanwhile get the
    /// folder back (the first one makes it; the others wait on it).
    fn worktree_removed(&mut self, path: &Path) {
        let waiting = self.workspaces.worktrees.busy.remove(path).unwrap_or_default();
        for id in waiting {
            let Some(thread) = self.store.thread(id).cloned() else { continue };
            if !self.restore_worktree(&thread) {
                // Still there (git refused to remove it): carry on in it.
                self.setup_finished(id);
            }
        }
    }

    /// What a cleanup needs to know about the worktree at `path`.
    fn job(&self, path: PathBuf, thread: ThreadId) -> Job {
        let record = self.store.thread(thread);
        let project = record.and_then(|t| t.project);
        let project_record = project.and_then(|p| self.store.project(p));
        let path_str = path.display().to_string();
        let users: Vec<ThreadId> =
            self.store.threads().filter(|t| t.workspace.worktree.as_deref() == Some(path_str.as_str())).map(|t| t.id).collect();
        // The checked-in remove command (approved) runs before the teardown.
        let teardown = [self.approved_layout_remove(project), project_record.and_then(|p| p.scripts.teardown.clone())]
            .into_iter()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>();
        Job {
            branch: record.and_then(|t| t.workspace.branch.clone()),
            base: project_record.and_then(|p| p.base_branch.clone()),
            teardown: (!teardown.is_empty()).then(|| teardown.join(" && ")),
            env: project.map(|p| self.project_config(p).env.into_iter().map(|v| (v.name, v.value)).collect()).unwrap_or_default(),
            project,
            users,
            path,
            state: None,
        }
    }

    /// The worktrees threads work in, one job each (`only`: just that one).
    fn jobs(&self, only: Option<&Path>) -> Vec<Job> {
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut jobs = Vec::new();
        let mut threads: Vec<&Thread> = self.store.threads().filter(|t| t.workspace.worktree.is_some()).collect();
        threads.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        for thread in threads {
            let path = PathBuf::from(thread.workspace.worktree.as_deref().unwrap_or_default());
            if only.is_some_and(|o| o != path) || !seen.insert(path.clone()) {
                continue;
            }
            jobs.push(self.job(path, thread.id));
        }
        jobs
    }

    fn user_facts(&self, id: ThreadId) -> Option<UserFacts> {
        let thread = self.store.thread(id)?;
        let runtime = self.runtimes.get(&id);
        // A side chat lives and goes with its parent (it is never archived
        // or settled itself): the parent's state decides, and only the side
        // chat's own work or activity holds the folder.
        let owner = thread.parent.filter(|_| thread.side).and_then(|p| self.store.thread(p)).unwrap_or(thread);
        Some(UserFacts {
            archived: owner.archived,
            settled: owner.settled_ms.is_some(),
            updated_ms: thread.updated_ms.max(owner.updated_ms),
            busy: thread.status.is_busy() || runtime.is_some_and(|r| r.turn.is_some() || r.checkpointing || !r.background.is_empty()),
            open: self.open.contains(&id) || self.open.contains(&owner.id),
            settled_ms: owner.settled_ms,
        })
    }

    /// Runs the cleanup policies over every worktree (`only`: one), off the
    /// engine thread; with `dry_run` nothing is removed.
    pub(crate) fn clean_worktrees(&mut self, dry_run: bool, only: Option<PathBuf>) -> Deferred {
        let jobs: Vec<Job> = self.jobs(only.as_deref()).into_iter().filter(|j| !self.workspaces.worktrees.busy.contains_key(&j.path)).collect();
        let (git, tx) = (self.git.clone(), self.internal_tx.clone());
        let keep = self.thread_prefs().worktrees.keep;
        Box::pin(async move {
            let mut jobs = jobs;
            for job in &mut jobs {
                if !job.path.is_dir() {
                    continue;
                }
                match git.worktree_state_keeping(&job.path, job.base.as_deref(), keep).await {
                    Ok(state) => job.state = Some(state),
                    Err(err) => log::debug!("worktree {}: {err}", job.path.display()),
                }
            }
            // Decided on the engine thread, against the threads as they are
            // now; what goes is marked busy there, so a message waits for it.
            let (decided_tx, decided_rx) = tokio::sync::oneshot::channel();
            let decide_work = move |this: &mut Orchestrator| {
                let global = this.store.settings().maintenance.worktrees.clone();
                let prefs = this.thread_prefs().worktrees.clone();
                let now = now_ms();
                let mut chosen = Vec::new();
                for job in jobs {
                    let Some(state) = &job.state else { continue };
                    if this.workspaces.worktrees.busy.contains_key(&job.path) {
                        continue;
                    }
                    // The project's own rules (Inherit, Off or Custom).
                    let Some(policy) = prefs.cleanup_for(job.project, &global) else { continue };
                    let path_str = job.path.display().to_string();
                    let users: Vec<ThreadId> = this
                        .store
                        .threads()
                        .filter(|t| t.workspace.worktree.as_deref() == Some(path_str.as_str()))
                        .map(|t| t.id)
                        .collect();
                    let facts: Vec<UserFacts> = users.iter().filter_map(|id| this.user_facts(*id)).collect();
                    if let Some(reason) = decide_after(&policy, prefs.settled_after_days, &facts, state, now) {
                        if !dry_run {
                            this.workspaces.worktrees.busy.insert(job.path.clone(), Vec::new());
                        }
                        chosen.push((Job { users, ..job }, reason));
                    }
                }
                let _ = decided_tx.send(chosen);
            };
            tx.send(Internal::Run(Box::new(decide_work))).map_err(|_| "The engine stopped.".to_owned())?;
            let chosen = decided_rx.await.map_err(|_| "The engine stopped.".to_owned())?;
            let mut report = WorktreeCleanupReport::default();
            for (job, reason) in chosen {
                let bytes = crate::git::disk_usage(&job.path).await.unwrap_or(0);
                report.bytes += bytes;
                report.worktrees.push(CleanupCandidate {
                    path: job.path.display().to_string(),
                    project: job.project,
                    branch: job.state.as_ref().and_then(|s| s.branch.clone()).or_else(|| job.branch.clone()),
                    threads: job.users.clone(),
                    reason,
                    bytes,
                });
                if dry_run {
                    continue;
                }
                let path = job.path.clone();
                if remove(&git, job, false).await {
                    report.removed += 1;
                }
                let _ = tx.send(Internal::Run(Box::new(move |this: &mut Orchestrator| this.worktree_removed(&path))));
            }
            Ok(Reply::WorktreeCleanup(Box::new(report)))
        })
    }

    /// A thread was settled or archived: let its worktree go if the
    /// policies say so.
    pub(crate) fn worktree_policy_check(&mut self, thread: ThreadId) {
        let Some(record) = self.store.thread(thread) else { return };
        let Some(path) = record.workspace.worktree.clone() else { return };
        let global = &self.store.settings().maintenance.worktrees;
        if !self.thread_prefs().worktrees.cleanup_for(record.project, global).is_some_and(|p| policies_on(&p)) {
            return;
        }
        let future = self.clean_worktrees(false, Some(PathBuf::from(path)));
        tokio::spawn(async move {
            if let Err(err) = future.await {
                log::debug!("worktree cleanup: {err}");
            }
        });
    }

    /// Whether any automatic cleanup is on: the global rules, a project's
    /// own, or scratch folders.
    pub(crate) fn any_cleanup_on(&self) -> bool {
        let global = &self.store.settings().maintenance.worktrees;
        let prefs = &self.thread_prefs().worktrees;
        policies_on(global)
            || prefs.projects.iter().any(|(_, p)| matches!(&p.cleanup, CleanupOverride::Custom(rules) if policies_on(rules)))
    }

    /// With "also scratch folders" on: removes the scratch folders of
    /// threads without a project that the inactive or settled rule lets go,
    /// never one holding a git repository. Off the engine thread.
    pub(crate) fn clean_scratch_folders(&mut self) -> Deferred {
        let prefs = self.thread_prefs().worktrees.clone();
        let policy = self.store.settings().maintenance.worktrees.clone();
        let root = self.store.dir().join("scratch");
        let now = now_ms();
        let doomed: Vec<PathBuf> = if prefs.scratch {
            self.store
                .threads()
                .filter(|t| t.project.is_none() && !t.side)
                .map(|t| t.id)
                .collect::<Vec<_>>()
                .into_iter()
                .filter(|id| self.user_facts(*id).is_some_and(|f| scratch_may_go(&policy, prefs.settled_after_days, &f, now)))
                .map(|id| root.join(id.to_string()))
                .collect()
        } else {
            Vec::new()
        };
        Box::pin(async move {
            let removed = tokio::task::spawn_blocking(move || {
                let mut removed = 0u32;
                for dir in doomed {
                    if !dir.is_dir() || dir.join(".git").exists() {
                        continue;
                    }
                    match std::fs::remove_dir_all(&dir) {
                        Ok(()) => removed += 1,
                        Err(e) => log::warn!("couldn’t remove {}: {e}", dir.display()),
                    }
                }
                removed
            })
            .await
            .map_err(|e| e.to_string())?;
            Ok(Reply::Text(removed.to_string()))
        })
    }

    // ── Listing ──────────────────────────────────────────────────────────

    /// `WorkspaceCommand::WorktreeSize`: only a worktree a thread works in
    /// or one Orbit made, so it can't measure any folder it is handed.
    pub(crate) fn worktree_size(&self, path: String) -> Outcome {
        let known = self.store.threads().any(|t| t.workspace.worktree.as_deref() == Some(path.as_str()))
            || self.git.worktrees().unwrap_or_default().iter().any(|r| r.path == Path::new(&path));
        if !known {
            return Outcome::Ready(Err("That folder isn’t a worktree Orbit knows.".into()));
        }
        Outcome::Deferred(Box::pin(async move {
            let bytes = crate::git::disk_usage(Path::new(&path)).await.map_err(|e| format!("Couldn’t measure the worktree: {e}"))?;
            Ok(Reply::Workspace(WorkspaceReply::Size(bytes)))
        }))
    }

    /// `WorkspaceCommand::Worktrees`.
    pub(crate) fn list_worktrees(&self, project: Option<ProjectId>) -> Deferred {
        let mut entries: Vec<WorktreeEntry> = Vec::new();
        let mut threads: Vec<&Thread> = self
            .store
            .threads()
            .filter(|t| t.workspace.worktree.is_some() && !t.side && (project.is_none() || t.project == project))
            .collect();
        threads.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        for thread in threads {
            let path = thread.workspace.worktree.clone().unwrap_or_default();
            match entries.iter_mut().find(|e| e.path == path) {
                Some(entry) => entry.threads.push(thread.id),
                None => entries.push(WorktreeEntry {
                    project: thread.project,
                    exists: Path::new(&path).is_dir(),
                    path,
                    branch: thread.workspace.branch.clone(),
                    threads: vec![thread.id],
                    active_ms: thread.updated_ms,
                    changed: None,
                }),
            }
        }
        // Worktrees Orbit made whose threads were deleted, kept.
        let roots: HashMap<PathBuf, ProjectId> = self
            .store
            .projects()
            .iter()
            .filter(|p| project.is_none_or(|id| id == p.id))
            .map(|p| (PathBuf::from(&p.path), p.id))
            .collect();
        for record in self.git.worktrees().unwrap_or_default() {
            let path = record.path.display().to_string();
            let Some(id) = roots.get(&record.project_root) else { continue };
            if entries.iter().any(|e| e.path == path) || !record.path.is_dir() {
                continue;
            }
            entries.push(WorktreeEntry {
                project: Some(*id),
                path,
                branch: Some(record.branch),
                threads: Vec::new(),
                active_ms: 0,
                changed: None,
                exists: true,
            });
        }
        let git = self.git.clone();
        Box::pin(async move {
            for entry in entries.iter_mut().filter(|e| e.exists) {
                if let Ok(status) = git.status(Path::new(&entry.path)).await {
                    entry.changed = Some(status.files.len() as u32);
                    if status.branch.is_some() {
                        entry.branch = status.branch;
                    }
                }
            }
            Ok(Reply::Workspace(WorkspaceReply::Worktrees(entries)))
        })
    }
}

/// Removes a worktree; `false` when it couldn't (it changed meanwhile, or
/// git refused).
async fn remove(git: &crate::git::Git, job: Job, force: bool) -> bool {
    let opts = RemoveWorktree { teardown: job.teardown, branch: BranchCleanup::DeleteIfMerged, force, env: job.env };
    match git.remove_worktree(&job.path, opts, &mut |_, _| {}).await {
        Ok(_) => true,
        Err(err) => {
            log::warn!("removing worktree {}: {err}", job.path.display());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> WorktreeCleanup {
        WorktreeCleanup { inactive_days: 0, after_settle: false, after_merge: false, unchanged_settled: false, with_thread: false }
    }

    fn user() -> UserFacts {
        UserFacts { updated_ms: 0, ..Default::default() }
    }

    fn clean() -> WorktreeState {
        WorktreeState { branch: Some("orbit/x".into()), changed: 0, ahead: Some(2), moved: true }
    }

    const NOW: u64 = 100 * DAY_MS;

    #[test]
    fn nothing_goes_without_a_policy_or_with_uncommitted_changes() {
        let settled = UserFacts { settled: true, archived: true, ..user() };
        assert_eq!(decide(&policy(), &[settled], &clean(), NOW), None);
        let all = WorktreeCleanup { inactive_days: 1, after_settle: true, after_merge: true, unchanged_settled: true, with_thread: true };
        let dirty = WorktreeState { changed: 1, ..clean() };
        assert_eq!(decide(&all, &[settled], &dirty, NOW), None);
        assert_eq!(decide(&all, &[], &clean(), NOW), None, "a worktree no thread works in is left alone");
    }

    #[test]
    fn each_policy_names_its_reason() {
        let archived = UserFacts { archived: true, ..user() };
        assert_eq!(decide(&WorktreeCleanup { with_thread: true, ..policy() }, &[archived], &clean(), NOW), Some(CleanupReason::Archived));
        let settled = UserFacts { settled: true, updated_ms: NOW, ..user() };
        assert_eq!(decide(&WorktreeCleanup { after_settle: true, ..policy() }, &[settled], &clean(), NOW), Some(CleanupReason::Settled));
        let unchanged = WorktreeState { ahead: Some(0), moved: false, ..clean() };
        let only_unchanged = WorktreeCleanup { unchanged_settled: true, ..policy() };
        assert_eq!(decide(&only_unchanged, &[settled], &unchanged, NOW), Some(CleanupReason::Unchanged));
        assert_eq!(decide(&only_unchanged, &[settled], &clean(), NOW), None, "it holds commits of its own");
        let merged = WorktreeState { ahead: Some(0), moved: true, ..clean() };
        let idle = UserFacts { updated_ms: NOW, ..user() };
        assert_eq!(decide(&WorktreeCleanup { after_merge: true, ..policy() }, &[idle], &merged, NOW), Some(CleanupReason::Merged));
        assert_eq!(decide(&WorktreeCleanup { after_merge: true, ..policy() }, &[idle], &unchanged, NOW), None, "never committed to");
        let inactive = WorktreeCleanup { inactive_days: 30, ..policy() };
        assert_eq!(decide(&inactive, &[UserFacts { updated_ms: NOW - 31 * DAY_MS, ..user() }], &clean(), NOW), Some(CleanupReason::Inactive { days: 30 }));
        assert_eq!(decide(&inactive, &[UserFacts { updated_ms: NOW - 29 * DAY_MS, ..user() }], &clean(), NOW), None);
    }

    #[test]
    fn running_open_and_kept_threads_hold_on_to_their_worktree() {
        let all = WorktreeCleanup { inactive_days: 1, after_settle: true, after_merge: true, unchanged_settled: true, with_thread: true };
        let merged = WorktreeState { ahead: Some(0), moved: true, ..clean() };
        let busy = UserFacts { settled: true, busy: true, ..user() };
        assert_eq!(decide(&all, &[busy], &merged, NOW), None);
        // Open on screen: merge and inactivity don't take it; settling does.
        let open = UserFacts { open: true, ..user() };
        assert_eq!(decide(&all, &[open], &merged, NOW), None);
        assert_eq!(decide(&all, &[UserFacts { settled: true, ..open }], &merged, NOW), Some(CleanupReason::Settled));
        // Shared: every thread in it must agree; the newest one's reason wins.
        let settled = UserFacts { settled: true, updated_ms: NOW, ..user() };
        let active = UserFacts { updated_ms: NOW, ..user() };
        let settle_only = WorktreeCleanup { after_settle: true, ..policy() };
        assert_eq!(decide(&settle_only, &[settled, active], &clean(), NOW), None);
        let archived = UserFacts { archived: true, updated_ms: NOW - DAY_MS, ..user() };
        let both = WorktreeCleanup { after_settle: true, with_thread: true, ..policy() };
        assert_eq!(decide(&both, &[archived, settled], &clean(), NOW), Some(CleanupReason::Settled));
    }
}
