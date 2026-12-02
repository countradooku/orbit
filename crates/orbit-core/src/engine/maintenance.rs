//! Upkeep the engine does by itself, under `Settings::sessions` and
//! `Settings::maintenance`:
//!
//! * **Idle sessions.** An agent process idle for `idle_minutes` is stopped;
//!   the thread keeps its session id, so the next message resumes it. A
//!   thread is never idle while a turn runs, Orbit's own baseline snapshot
//!   runs, a prompt waits for it, a request waits for the user, or a
//!   background subagent still works.
//! * **Checkpoint pruning.** Threads settled or archived `prune_checkpoints_days`
//!   ago keep their baseline and newest `keep_checkpoints` checkpoints
//!   ([`crate::git::Git::prune`]). The sweep runs a few minutes after start
//!   and then every few hours, off the engine thread, and on request
//!   (`Command::Maintenance`). Only the request also drops checkpoints of
//!   threads this engine doesn't know ([`crate::git::Git::prune_orphans`]):
//!   another Orbit data folder may work in the same repository, and its
//!   threads look like orphans from here.
//! * **Worktrees.** The same sweep, and settling or archiving a thread,
//!   apply the cleanup policies in `maintenance.worktrees` (see
//!   `workspaces/worktrees.rs`); `Command::Maintenance` previews and runs
//!   them on request.
//! * **Storage.** The same sweep deletes old logs and preview caches under
//!   `Settings::storage` (see `storage.rs`), which also keeps each task's
//!   last run.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use orbit_proto::*;

use super::orchestrator::{Deferred, Orchestrator, Outcome};
use crate::provider::SessionInput;

/// The first sweep waits this long after start, out of the way of startup.
const FIRST_SWEEP: Duration = Duration::from_secs(5 * 60);
/// Then sweeps run this often.
const SWEEP_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

pub(crate) struct MaintenanceState {
    /// When the next automatic sweep is due.
    next_sweep: Instant,
    /// Threads already pruned at their current turn count, so a sweep only
    /// touches threads that changed since.
    pruned: HashSet<(ThreadId, u32)>,
    /// Each task's last run, read from disk on first use (`storage.rs`).
    pub(crate) runs: Option<Vec<MaintenanceRun>>,
}

impl Default for MaintenanceState {
    fn default() -> Self {
        Self { next_sweep: Instant::now() + FIRST_SWEEP, pruned: HashSet::new(), runs: None }
    }
}

/// What one sweep does: the threads to prune, and, when orphans go too,
/// the project folders to clean and every thread this engine knows.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct PrunePlan {
    pub(crate) threads: Vec<(PathBuf, ThreadId, u32)>,
    pub(crate) orphans_in: BTreeSet<PathBuf>,
    pub(crate) live: Vec<ThreadId>,
    pub(crate) keep: usize,
}

impl Orchestrator {
    /// Called from [`Orchestrator::tick`].
    pub(crate) fn maintenance_tick(&mut self, now: Instant) {
        self.release_idle_sessions(now);
        if now >= self.maintenance.next_sweep {
            self.maintenance.next_sweep = now + SWEEP_EVERY;
            if self.store.settings().maintenance.prune_checkpoints_days > 0 {
                let plan = self.prune_plan(false, false, now_ms());
                let future = self.run_prune(plan);
                let future = self.recorded(future, true);
                tokio::spawn(async move {
                    if let Err(err) = future.await {
                        log::debug!("checkpoint pruning: {err}");
                    }
                });
            }
            if self.thread_prefs().worktrees.scratch {
                let future = self.clean_scratch_folders();
                tokio::spawn(async move {
                    if let Err(err) = future.await {
                        log::debug!("scratch folder cleanup: {err}");
                    }
                });
            }
            if self.any_cleanup_on() {
                let future = self.clean_worktrees(false, None);
                let future = self.recorded(future, true);
                tokio::spawn(async move {
                    if let Err(err) = future.await {
                        log::debug!("worktree cleanup: {err}");
                    }
                });
            }
            self.usage_retention();
            let storage = &self.store.settings().storage;
            if storage.logs_days > 0 || storage.browser_artifacts_days > 0 {
                let future = self.clean_storage(false, true);
                tokio::spawn(async move {
                    if let Err(err) = future.await {
                        log::debug!("storage cleanup: {err}");
                    }
                });
            }
        }
    }

    /// Stops agent processes idle longer than the setting allows.
    pub(crate) fn release_idle_sessions(&mut self, now: Instant) {
        let minutes = self.store.settings().sessions.idle_minutes;
        if minutes == 0 {
            return;
        }
        let limit = Duration::from_secs(u64::from(minutes) * 60);
        let store = &self.store;
        for (id, runtime) in &mut self.runtimes {
            let idle = runtime.session.is_some()
                && runtime.turn.is_none()
                && !runtime.checkpointing
                && runtime.held_prompt.is_none()
                && runtime.background.is_empty()
                && store.thread(*id).is_none_or(|t| t.pending.is_empty())
                && runtime.last_active.is_some_and(|t| now.saturating_duration_since(t) > limit);
            if idle && let Some(session) = runtime.session.take() {
                // The thread keeps its session id; the next message resumes it.
                log::debug!("releasing the idle agent process of {id}");
                session.send(SessionInput::Shutdown);
            }
        }
    }

    /// The threads a sweep prunes at `now_ms`: settled or archived at least
    /// the configured number of days ago (any age with `all`), not running,
    /// and changed since they were last pruned. With `orphans`, every
    /// project folder is cleaned of checkpoints of unknown threads too.
    pub(crate) fn prune_plan(&self, all: bool, orphans: bool, now_ms: u64) -> PrunePlan {
        let settings = &self.store.settings().maintenance;
        let min_age = u64::from(settings.prune_checkpoints_days) * DAY_MS;
        let mut plan = PrunePlan { keep: usize::from(settings.keep_checkpoints), ..Default::default() };
        if orphans {
            // Worktrees share their project's refs (one common git dir).
            plan.orphans_in = self.store.projects().iter().map(|p| PathBuf::from(&p.path)).collect();
            plan.live = self.store.threads().map(|t| t.id).collect();
        }
        for thread in self.store.threads() {
            let Some(repo) = self.repo_of(thread) else { continue };
            let since = match (thread.settled_ms, thread.archived) {
                (Some(settled), _) => settled,
                (None, true) => thread.updated_ms,
                (None, false) => continue,
            };
            let busy = self.runtimes.get(&thread.id).is_some_and(|r| r.turn.is_some() || !r.background.is_empty());
            let old_enough = all || now_ms.saturating_sub(since) >= min_age;
            if busy || !old_enough || self.maintenance.pruned.contains(&(thread.id, thread.turns)) {
                continue;
            }
            plan.threads.push((repo, thread.id, thread.turns));
        }
        plan
    }

    /// Carries out a plan off the engine thread.
    pub(crate) fn run_prune(&mut self, plan: PrunePlan) -> Deferred {
        // Marked before the work: a thread that fails to prune (a folder
        // gone) is not retried every sweep; a new turn makes it eligible again.
        for (_, id, turns) in &plan.threads {
            self.maintenance.pruned.insert((*id, *turns));
        }
        let git = self.git.clone();
        Box::pin(async move {
            let mut report = MaintenanceReport::default();
            for (repo, id, _) in &plan.threads {
                match git.prune(repo, *id, plan.keep).await {
                    Ok(0) => {}
                    Ok(n) => {
                        report.threads += 1;
                        report.checkpoints += n as u32;
                    }
                    Err(err) => log::debug!("pruning checkpoints of {id}: {err}"),
                }
            }
            for repo in &plan.orphans_in {
                match git.prune_orphans(repo, &plan.live).await {
                    Ok(n) => report.checkpoints += n as u32,
                    Err(err) => log::debug!("pruning orphaned checkpoints in {}: {err}", repo.display()),
                }
            }
            Ok(Reply::Maintenance(report))
        })
    }

    /// `Command::Maintenance`.
    pub(crate) fn maintenance_command(&mut self, command: MaintenanceCommand) -> Outcome {
        match command {
            MaintenanceCommand::PruneCheckpoints { all } => {
                let plan = self.prune_plan(all, true, now_ms());
                let work = self.run_prune(plan);
                Outcome::Deferred(self.recorded(work, false))
            }
            MaintenanceCommand::CleanWorktrees { dry_run } => {
                // "Delete now" also takes the scratch folders the rules let go.
                if !dry_run && self.thread_prefs().worktrees.scratch {
                    let future = self.clean_scratch_folders();
                    tokio::spawn(async move {
                        if let Err(err) = future.await {
                            log::debug!("scratch folder cleanup: {err}");
                        }
                    });
                }
                let work = self.clean_worktrees(dry_run, None);
                Outcome::Deferred(if dry_run { work } else { self.recorded(work, false) })
            }
            MaintenanceCommand::ScratchFolders { clean } => Outcome::Deferred(self.scratch_folders(clean)),
            MaintenanceCommand::CleanStorage { dry_run } => Outcome::Deferred(self.clean_storage(dry_run, false)),
            MaintenanceCommand::LastRuns => Outcome::Ready(Ok(Reply::MaintenanceRuns(self.last_runs()))),
        }
    }
}
