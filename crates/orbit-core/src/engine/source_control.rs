//! Settings › Source control: [`SourceControlSettings`] and the automatic
//! `git fetch` they drive.
//!
//! The settings live in `<data>/source-control.bin` (one version byte, then
//! the record in Orbit's wire format), readable by the user only because
//! they hold a text generation API key. They are not part of the logged
//! settings record, which every client replays.
//!
//! **Automatic fetch.** One loop fetches, every interval, the repositories
//! of projects that have open threads and a remote. Fetches only move
//! remote-tracking refs, so they never touch a checkout; the repository
//! watchers see the refs move and refresh ahead/behind counts. While
//! nothing changes, the wait doubles up to eight intervals (at most ten
//! minutes), and a repository that fails to fetch is skipped for longer
//! each time, so an offline laptop or a dead remote costs nothing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Orchestrator};

pub(crate) const FILE: &str = "source-control.bin";
const V1: u8 = 1;
/// Version 2 adds named generators, per-project overrides, merge methods
/// and saved views; version 1 reads through `legacy::forge_files_v1`.
const V2: u8 = 2;

/// The longest wait between fetch rounds.
const FETCH_MAX: Duration = Duration::from_secs(600);
/// How far an idle loop backs off: this many intervals.
const IDLE_FACTOR: u32 = 8;

pub(crate) fn load(path: &Path) -> SourceControlSettings {
    let Ok(bytes) = std::fs::read(path) else { return SourceControlSettings::default() };
    match bytes.split_first() {
        Some((&V1, rest)) => decode::<orbit_proto::legacy::forge_files_v1::SourceControlSettings>(rest).map(Into::into).unwrap_or_else(|e| {
            log::warn!("{}: unreadable ({e}); using the defaults", path.display());
            SourceControlSettings::default()
        }),
        Some((&V2, rest)) => decode::<SourceControlSettings>(rest).unwrap_or_else(|e| {
            log::warn!("{}: unreadable ({e}); using the defaults", path.display());
            SourceControlSettings::default()
        }),
        _ => SourceControlSettings::default(),
    }
}

pub(crate) fn save(path: &Path, settings: &SourceControlSettings) -> std::io::Result<()> {
    let mut bytes = vec![V2];
    encode_into(settings, &mut bytes);
    super::integrations::write_private(path, &bytes)
}

impl Orchestrator {
    pub(crate) fn source_control(&mut self) -> &SourceControlSettings {
        if self.forge.source_control.is_none() {
            self.forge.source_control = Some(load(&self.store.dir().join(FILE)));
        }
        self.forge.source_control.as_ref().expect("loaded above")
    }

    pub(crate) fn set_source_control(&mut self, settings: SourceControlSettings) -> CommandResult {
        let settings = settings.sanitized();
        if *self.source_control() == settings {
            return Ok(Reply::Done);
        }
        save(&self.store.dir().join(FILE), &settings).map_err(|e| format!("Couldn’t save the source control settings: {e}"))?;
        self.forge.source_control = Some(settings);
        self.ensure_fetch_loop();
        Ok(Reply::Done)
    }

    /// The repositories the fetch loop keeps current: the folders of
    /// projects with an open thread.
    fn fetch_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self
            .store
            .threads()
            .filter(|t| !t.archived)
            .filter_map(|t| t.project)
            .filter_map(|p| self.store.project(p))
            .map(|p| PathBuf::from(&p.path))
            .collect();
        roots.sort();
        roots.dedup();
        roots
    }

    /// "Start new worktrees from the remote": fetches the project's base
    /// branch (or the remote's default branch) first and starts the
    /// thread's branch from the remote's commit, without tracking it. Falls
    /// back to the local base when the remote can't be reached.
    pub(crate) fn create_worktree_from_remote(&mut self, thread: ThreadId, project: Project) {
        let (git, tx) = (self.git.clone(), self.internal_tx.clone());
        tokio::spawn(async move {
            let root = PathBuf::from(&project.path);
            let remote = match git.fetched_base(&root, project.base_branch.as_deref()).await {
                Ok(found) => found,
                Err(e) => {
                    log::info!("starting the worktree from the local branch: {e}");
                    None
                }
            };
            let base = remote.or_else(|| project.base_branch.clone());
            let _ = crossfire::BlockingTxTrait::send(
                &tx,
                super::orchestrator::Internal::Run(Box::new(move |o: &mut Orchestrator| {
                    if o.store.thread(thread).is_some() {
                        let branch = o.new_branch_name(thread);
                        o.spawn_worktree(thread, project, branch, base, None);
                    }
                })),
            );
        });
    }

    /// Starts the fetch loop unless it runs or automatic fetch is off.
    pub(crate) fn ensure_fetch_loop(&mut self) {
        // Without a runtime (an orchestrator driven by hand in tests) there
        // is nothing to run the loop on.
        if self.forge.fetching || !self.source_control().auto_fetch || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        self.forge.fetching = true;
        let (tx, git, service) = (self.internal_tx.clone(), self.git.clone(), self.forge.service.clone());
        tokio::spawn(async move {
            let mut idle_rounds = 0u32;
            let mut failures: HashMap<PathBuf, (u32, Instant)> = HashMap::new();
            loop {
                let Some((enabled, interval, roots)) = super::links::ask(&tx, |o| {
                    let s = o.source_control();
                    let (enabled, secs) = (s.auto_fetch, s.fetch_interval_secs);
                    if !enabled {
                        o.forge.fetching = false;
                    }
                    // Paused for power: nothing is fetched this round.
                    let roots = if o.background_paused() { Vec::new() } else { o.fetch_roots() };
                    (enabled, fetch_interval(secs), roots)
                })
                .await
                else {
                    return;
                };
                if !enabled {
                    return;
                }
                let mut changed = false;
                for root in roots {
                    if let Some((strikes, at)) = failures.get(&root)
                        && at.elapsed() < backoff(interval, *strikes)
                    {
                        continue;
                    }
                    match git.fetch_remotes(&root).await {
                        Ok(moved) => {
                            failures.remove(&root);
                            if moved {
                                changed = true;
                                service.invalidate_path(&root);
                            }
                        }
                        Err(e) => {
                            log::debug!("fetching {}: {e}", root.display());
                            let strikes = failures.get(&root).map_or(1, |(s, _)| s + 1);
                            failures.insert(root, (strikes, Instant::now()));
                        }
                    }
                }
                idle_rounds = if changed { 0 } else { (idle_rounds + 1).min(IDLE_FACTOR) };
                tokio::time::sleep(idle_wait(interval, idle_rounds)).await;
            }
        });
    }
}

/// The interval setting as a duration. Debug builds read
/// `ORBIT_FETCH_MS`, so tests need not wait.
fn fetch_interval(secs: u32) -> Duration {
    if cfg!(debug_assertions)
        && let Some(ms) = std::env::var("ORBIT_FETCH_MS").ok().and_then(|v| v.parse::<u64>().ok())
    {
        return Duration::from_millis(ms.max(10));
    }
    Duration::from_secs(u64::from(secs.max(MIN_FETCH_SECS)))
}

/// The wait after `rounds` rounds in a row with nothing new: one interval,
/// then doubling up to [`IDLE_FACTOR`] intervals and [`FETCH_MAX`].
pub(crate) fn idle_wait(interval: Duration, rounds: u32) -> Duration {
    let factor = 1u32 << rounds.min(3);
    interval.saturating_mul(factor.min(IDLE_FACTOR)).min(FETCH_MAX.max(interval))
}

/// How long a repository that failed `strikes` times in a row is skipped.
pub(crate) fn backoff(interval: Duration, strikes: u32) -> Duration {
    interval.saturating_mul(1 << strikes.min(5)).min(FETCH_MAX.max(interval))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_round_trips_and_unknown_versions_read_as_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert_eq!(load(&path), SourceControlSettings::default());
        let mut s = SourceControlSettings { remove_agent_credits: true, fetch_interval_secs: 60, ..Default::default() };
        s.text.backend = TextBackend::Compatible;
        s.text.api_key = "sk-secret".into();
        s.text.set_own_model(TextTaskKind::BranchName, "qwen2.5");
        save(&path, &s).unwrap();
        assert_eq!(load(&path), s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Version 1, before generators and project overrides, still reads.
        let old = orbit_proto::legacy::forge_files_v1::SourceControlSettings {
            auto_fetch: false,
            fetch_interval_secs: 45,
            worktrees_from_remote: true,
            remove_agent_credits: true,
            text: Default::default(),
        };
        let mut v1 = vec![V1];
        encode_into(&old, &mut v1);
        std::fs::write(&path, v1).unwrap();
        let read = load(&path);
        assert!(!read.auto_fetch && read.fetch_interval_secs == 45 && read.remove_agent_credits && read.pr_views.is_empty());
        std::fs::write(&path, [9, 1, 2]).unwrap();
        assert_eq!(load(&path), SourceControlSettings::default());
    }

    #[test]
    fn idle_and_failing_repositories_are_asked_less_often() {
        let i = Duration::from_secs(30);
        assert_eq!(idle_wait(i, 0), i);
        assert_eq!(idle_wait(i, 1), i * 2);
        assert_eq!(idle_wait(i, 3), i * 8);
        assert_eq!(idle_wait(i, 9), i * 8);
        assert_eq!(idle_wait(Duration::from_secs(300), 3), FETCH_MAX);
        assert_eq!(backoff(i, 1), i * 2);
        assert_eq!(backoff(i, 30), FETCH_MAX);
    }
}
