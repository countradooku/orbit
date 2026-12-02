//! Checkpoint pruning against a real repository.

use std::path::Path;
use std::time::Duration;

use orbit_proto::*;

use super::{Harness, git};

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "t@t"]);
    git(dir, &["config", "user.name", "t"]);
    std::fs::write(dir.join("README.md"), "hi\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

/// The checkpoint numbers a thread has, sorted.
fn checkpoints(repo: &Path, thread: ThreadId) -> Vec<u32> {
    let out = std::process::Command::new("git")
        .current_dir(repo)
        .args(["for-each-ref", "--format=%(refname)", &format!("refs/orbit/checkpoints/{thread}/")])
        .output()
        .unwrap();
    let mut list: Vec<u32> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|r| r.rsplit('/').next()?.parse().ok())
        .collect();
    list.sort();
    list
}

/// A project thread with `turns` finished turns (so `turns + 1` checkpoints).
fn thread_with_turns(h: &mut Harness, repo: &Path, turns: u32) -> ThreadId {
    let Reply::Project(project) = h.call(Command::AddProject { path: repo.display().to_string() }) else { panic!() };
    let Reply::Thread(id) =
        h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    for n in 1..=turns {
        h.send(id, &format!("turn {n}"));
        h.wait_for("turn", Duration::from_secs(10), |h| h.thread(id).turns == n && h.thread(id).status == ThreadStatus::Idle);
    }
    // The checkpoint after the last turn lands just after it ends.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while checkpoints(repo, id).len() < turns as usize + 1 {
        assert!(std::time::Instant::now() < deadline, "checkpoints never landed: {:?}", checkpoints(repo, id));
        std::thread::sleep(Duration::from_millis(20));
    }
    id
}

fn prune(h: &Harness, all: bool) -> MaintenanceReport {
    match h.call(Command::Maintenance(MaintenanceCommand::PruneCheckpoints { all })) {
        Reply::Maintenance(report) => report,
        other => panic!("{other:?}"),
    }
}

#[test]
fn settled_threads_keep_their_baseline_and_newest_checkpoints() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    let mut settings = h.settings.clone();
    settings.maintenance.keep_checkpoints = 1;
    h.call(Command::UpdateSettings { settings: Box::new(settings) });
    let id = thread_with_turns(&mut h, repo.path(), 4);
    assert_eq!(checkpoints(repo.path(), id), vec![0, 1, 2, 3, 4]);

    // An active thread is never pruned, even on request.
    assert_eq!(prune(&h, true), MaintenanceReport::default());
    assert_eq!(checkpoints(repo.path(), id), vec![0, 1, 2, 3, 4]);

    // Settled today: too recent for the 30-day policy...
    h.call(Command::UpdateThread { id, patch: ThreadPatch { settled: Some(true), ..Default::default() } });
    assert_eq!(prune(&h, false), MaintenanceReport::default());
    // ...but a request for all of them prunes it now.
    assert_eq!(prune(&h, true), MaintenanceReport { threads: 1, checkpoints: 3 });
    assert_eq!(checkpoints(repo.path(), id), vec![0, 4], "the baseline and the newest stay");

    // The whole-thread diff still works from the baseline.
    let Reply::Diff(diff) = h.call(Command::Diff { thread: id, scope: DiffScope::Thread }) else { panic!() };
    assert!(diff.is_empty() || diff.contains("diff --git"), "{diff}");
}

#[test]
fn a_request_also_drops_checkpoints_of_threads_that_no_longer_exist() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    let id = thread_with_turns(&mut h, repo.path(), 1);
    // Left behind by a crash between deleting a thread and its refs.
    let ghost = ThreadId(0xdead_beef);
    let tree = String::from_utf8(
        std::process::Command::new("git").current_dir(repo.path()).args(["write-tree"]).output().unwrap().stdout,
    )
    .unwrap();
    git(repo.path(), &["update-ref", &format!("refs/orbit/checkpoints/{ghost}/0"), tree.trim()]);
    assert_eq!(checkpoints(repo.path(), ghost), vec![0]);

    let report = prune(&h, false);
    assert_eq!(report, MaintenanceReport { threads: 0, checkpoints: 1 });
    assert!(checkpoints(repo.path(), ghost).is_empty());
    assert_eq!(checkpoints(repo.path(), id), vec![0, 1], "live threads keep theirs");
}

#[test]
fn new_engines_start_with_the_maintenance_defaults() {
    let h = Harness::new();
    assert_eq!(h.settings.maintenance, MaintenanceSettings::default());
    assert_eq!(h.settings.sessions, SessionSettings::default());
    assert_eq!(h.settings.sessions.idle_minutes, 15);
}

#[test]
fn storage_cleanup_deletes_old_logs_on_request_and_keeps_its_last_run() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("logs/orbit-desktop.1.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, vec![b'x'; 300]).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(60 * 24 * 60 * 60);
    std::fs::File::options().write(true).open(&log).unwrap().set_modified(old).unwrap();
    let h = Harness::open(dir.path().to_owned());
    assert_eq!(h.call(Command::Maintenance(MaintenanceCommand::LastRuns)), Reply::MaintenanceRuns(vec![]));

    let Reply::StorageCleanup(preview) = h.call(Command::Maintenance(MaintenanceCommand::CleanStorage { dry_run: true }))
    else {
        panic!()
    };
    assert_eq!((preview.logs, preview.bytes, preview.removed), (1, 300, false));
    assert!(log.exists());
    let Reply::StorageCleanup(done) = h.call(Command::Maintenance(MaintenanceCommand::CleanStorage { dry_run: false }))
    else {
        panic!()
    };
    assert!(done.removed && !log.exists());

    // The run is recorded once the engine applies it, and survives a restart.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let runs = loop {
        if let Reply::MaintenanceRuns(runs) = h.call(Command::Maintenance(MaintenanceCommand::LastRuns))
            && !runs.is_empty()
        {
            break runs;
        }
        assert!(std::time::Instant::now() < deadline, "the run was never recorded");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!((runs[0].task, runs[0].items, runs[0].bytes, runs[0].automatic), (MaintenanceTask::Storage, 1, 300, false));
    h.engine.shutdown();
    drop(h);
    let h = Harness::open(dir.path().to_owned());
    let Reply::MaintenanceRuns(again) = h.call(Command::Maintenance(MaintenanceCommand::LastRuns)) else { panic!() };
    assert_eq!(again, runs);
}
