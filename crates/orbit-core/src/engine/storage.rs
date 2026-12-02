//! Storage cleanup by age (`Settings::storage`) and the record of each
//! maintenance task's last run.
//!
//! * **Logs.** Files in `<data>/logs` and crash reports in `<data>/crashes`
//!   not written for `logs_days`. The log being written is always newer.
//! * **Preview browser caches.** Files under the preview's Chrome profile
//!   (`<data>/chrome-preview`) in its cache folders, not touched for
//!   `browser_artifacts_days`. Skipped while Chrome runs on the profile
//!   (its `SingletonLock` exists): the cache index must not change under
//!   it. Cookies, storage and the rest of the profile are never touched.
//!
//! The sweep in `maintenance.rs` runs this every few hours, and
//! `MaintenanceCommand::CleanStorage` on request. Each task's last run
//! (checkpoints, worktrees, storage) is kept in `<data>/maintenance-runs.bin`
//! for Settings › Maintenance.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Deferred, Internal, Orchestrator};

const RUNS_FILE: &str = "maintenance-runs.bin";
/// The preview browser's profile folder in the data folder.
pub(crate) const BROWSER_PROFILE: &str = "chrome-preview";
/// Folders of a Chrome profile that hold only caches.
const CACHE_DIRS: [&str; 6] = ["Cache", "Code Cache", "GPUCache", "DawnCache", "GrShaderCache", "ShaderCache"];
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A file the cleanup deletes.
#[derive(Debug, PartialEq)]
pub(crate) struct Doomed {
    pub(crate) path: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) log: bool,
}

/// The files of `data_dir` that `policy` lets go at `now`.
pub(crate) fn plan(data_dir: &Path, policy: &StorageCleanup, now: SystemTime) -> Vec<Doomed> {
    let mut out = Vec::new();
    if policy.logs_days > 0 {
        let cutoff = now.checked_sub(DAY * u32::from(policy.logs_days));
        for dir in ["logs", "crashes"] {
            collect(&data_dir.join(dir), cutoff, true, &mut out);
        }
    }
    if policy.browser_artifacts_days > 0 {
        let profile = data_dir.join(BROWSER_PROFILE);
        let running = std::fs::symlink_metadata(profile.join("SingletonLock")).is_ok();
        if !running {
            let cutoff = now.checked_sub(DAY * u32::from(policy.browser_artifacts_days));
            for dir in cache_dirs(&profile) {
                collect(&dir, cutoff, false, &mut out);
            }
        }
    }
    out
}

/// The cache folders anywhere in a Chrome profile (each profile inside it
/// has its own), not following links.
fn cache_dirs(profile: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![(profile.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if !kind.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if CACHE_DIRS.iter().any(|c| name == *c) {
                found.push(entry.path());
            } else if depth < 3 {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    found
}

/// Files under `dir` (recursively, not following links) last modified
/// before `cutoff`.
fn collect(dir: &Path, cutoff: Option<SystemTime>, log: bool, out: &mut Vec<Doomed>) {
    let Some(cutoff) = cutoff else { return };
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            collect(&entry.path(), Some(cutoff), log, out);
        } else if kind.is_file() && meta.modified().is_ok_and(|m| m < cutoff) {
            out.push(Doomed { path: entry.path(), bytes: meta.len(), log });
        }
    }
}

/// Deletes the planned files (unless `dry_run`) and says how much they were.
pub(crate) fn run(doomed: &[Doomed], dry_run: bool) -> StorageCleanupReport {
    let mut report = StorageCleanupReport { removed: !dry_run, ..Default::default() };
    for file in doomed {
        if !dry_run && let Err(err) = std::fs::remove_file(&file.path) {
            log::debug!("couldn’t delete {}: {err}", file.path.display());
            continue;
        }
        report.bytes += file.bytes;
        if file.log {
            report.logs += 1;
        } else {
            report.artifacts += 1;
        }
    }
    report
}

fn load_runs(dir: &Path) -> Vec<MaintenanceRun> {
    std::fs::read(dir.join(RUNS_FILE)).ok().and_then(|bytes| decode(&bytes).ok()).unwrap_or_default()
}

impl Orchestrator {
    /// The storage cleanup, off the engine thread.
    pub(crate) fn clean_storage(&mut self, dry_run: bool, automatic: bool) -> Deferred {
        let dir = self.store.dir().to_path_buf();
        let policy = self.store.settings().storage.clone();
        let tx = self.internal_tx.clone();
        Box::pin(async move {
            let report = tokio::task::spawn_blocking(move || run(&plan(&dir, &policy, SystemTime::now()), dry_run))
                .await
                .unwrap_or_default();
            if !dry_run {
                let items = report.logs + report.artifacts;
                let bytes = report.bytes;
                let _ = tx.send(Internal::Run(Box::new(move |o: &mut Orchestrator| {
                    o.record_run(MaintenanceTask::Storage, automatic, items, bytes)
                })));
            }
            Ok(Reply::StorageCleanup(report))
        })
    }

    /// Wraps a checkpoint prune or worktree cleanup so its result is kept
    /// as the task's last run.
    pub(crate) fn recorded(&self, work: Deferred, automatic: bool) -> Deferred {
        let tx = self.internal_tx.clone();
        Box::pin(async move {
            let result: CommandResult = work.await;
            let run = match &result {
                Ok(Reply::Maintenance(r)) => Some((MaintenanceTask::Checkpoints, r.checkpoints, 0)),
                Ok(Reply::WorktreeCleanup(r)) if r.removed > 0 || r.worktrees.is_empty() => {
                    Some((MaintenanceTask::Worktrees, r.removed, if r.removed > 0 { r.bytes } else { 0 }))
                }
                _ => None,
            };
            if let Some((task, items, bytes)) = run {
                let _ = tx.send(Internal::Run(Box::new(move |o: &mut Orchestrator| o.record_run(task, automatic, items, bytes))));
            }
            result
        })
    }

    /// Keeps `task`'s run as its last one, on disk too.
    pub(crate) fn record_run(&mut self, task: MaintenanceTask, automatic: bool, items: u32, bytes: u64) {
        let dir = self.store.dir().to_path_buf();
        let runs = self.maintenance.runs.get_or_insert_with(|| load_runs(&dir));
        runs.retain(|r| r.task != task);
        runs.push(MaintenanceRun { task, ended_ms: now_ms(), automatic, items, bytes });
        if let Err(err) = std::fs::write(dir.join(RUNS_FILE), encode(&*runs)) {
            log::warn!("couldn’t save the maintenance runs: {err}");
        }
    }

    /// `MaintenanceCommand::LastRuns`.
    pub(crate) fn last_runs(&mut self) -> Vec<MaintenanceRun> {
        let dir = self.store.dir().to_path_buf();
        self.maintenance.runs.get_or_insert_with(|| load_runs(&dir)).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path, bytes: usize, age_days: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
        let when = SystemTime::now() - DAY * age_days as u32;
        std::fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
    }

    #[test]
    fn old_logs_and_caches_go_and_the_rest_stays() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        touch(&d.join("logs/orbit-desktop.log"), 10, 0);
        touch(&d.join("logs/orbit-desktop.1.log"), 100, 40);
        touch(&d.join("crashes/crash-1.txt"), 5, 31);
        touch(&d.join("chrome-preview/Default/Cache/Cache_Data/f_0001"), 1000, 20);
        touch(&d.join("chrome-preview/Default/Cache/Cache_Data/f_0002"), 1000, 1);
        touch(&d.join("chrome-preview/Default/Cookies"), 7, 400);
        let policy = StorageCleanup::default();
        let doomed = plan(d, &policy, SystemTime::now());
        let mut names: Vec<_> = doomed.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["crash-1.txt", "f_0001", "orbit-desktop.1.log"]);

        let report = run(&doomed, true);
        assert_eq!((report.logs, report.artifacts, report.bytes, report.removed), (2, 1, 1105, false));
        assert!(d.join("logs/orbit-desktop.1.log").exists(), "a dry run deletes nothing");
        let report = run(&doomed, false);
        assert!(report.removed);
        assert!(!d.join("logs/orbit-desktop.1.log").exists());
        assert!(d.join("chrome-preview/Default/Cookies").exists(), "only caches are touched");

        // Off, nothing goes; a running preview's caches are left alone.
        touch(&d.join("logs/old.log"), 1, 90);
        assert!(plan(d, &StorageCleanup { logs_days: 0, browser_artifacts_days: 0 }, SystemTime::now()).is_empty());
        touch(&d.join("chrome-preview/Default/Cache/Cache_Data/f_0003"), 1, 90);
        touch(&d.join("chrome-preview/SingletonLock"), 1, 0);
        let doomed = plan(d, &policy, SystemTime::now());
        assert_eq!(doomed.len(), 1);
        assert!(doomed[0].log);
    }
}
