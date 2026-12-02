//! Worktrees through a thread's life, against real repositories: where a
//! thread starts, setup in a terminal, a missing folder made again, deletes
//! that spare shared worktrees, and the cleanup policies.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use orbit_proto::*;

use super::{Harness, git};

const SLOW: Duration = Duration::from_secs(30);

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "t@t"]);
    git(dir, &["config", "user.name", "t"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("README.md"), "hi\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

fn add_project(h: &Harness, dir: &Path) -> ProjectId {
    let Reply::Project(id) = h.call(Command::AddProject { path: dir.display().to_string() }) else { panic!() };
    id
}

/// No policy removes anything unless a test turns it on.
fn policies(h: &mut Harness, policy: WorktreeCleanup) {
    let mut settings = h.settings.clone();
    settings.maintenance.worktrees = policy.clone();
    h.call(Command::UpdateSettings { settings: Box::new(settings) });
    h.wait("settings", |h| h.settings.maintenance.worktrees == policy);
}

fn off() -> WorktreeCleanup {
    WorktreeCleanup { inactive_days: 0, after_settle: false, after_merge: false, unchanged_settled: false, with_thread: false }
}

fn create_at(h: &Harness, project: ProjectId, place: ThreadPlace) -> ThreadId {
    match h.call(Command::CreateThreadAt { project, config: ThreadConfig::default(), place }) {
        Reply::Thread(id) => id,
        other => panic!("{other:?}"),
    }
}

/// Waits until the thread works in its own, ready worktree.
fn ready_worktree(h: &mut Harness, id: ThreadId) -> PathBuf {
    h.wait_for("the worktree", SLOW, |h| h.thread(id).workspace.worktree.is_some() && h.thread(id).status == ThreadStatus::Idle);
    PathBuf::from(h.thread(id).workspace.worktree.clone().unwrap())
}

fn turn(h: &mut Harness, id: ThreadId, text: &str) {
    let before = h.thread(id).turns;
    h.send(id, text);
    h.wait_for("the turn", SLOW, |h| h.thread(id).turns == before + 1 && h.thread(id).status == ThreadStatus::Idle);
}

fn wait_gone(path: &Path) {
    let deadline = Instant::now() + SLOW;
    while path.exists() {
        assert!(Instant::now() < deadline, "{} was not removed", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn cleanup(h: &Harness, dry_run: bool) -> WorktreeCleanupReport {
    match h.call(Command::Maintenance(MaintenanceCommand::CleanWorktrees { dry_run })) {
        Reply::WorktreeCleanup(report) => *report,
        other => panic!("{other:?}"),
    }
}

fn worktrees(h: &Harness, project: ProjectId) -> Vec<WorktreeEntry> {
    match h.engine.call(Command::Workspace(WorkspaceCommand::Worktrees { project: Some(project) })).recv().unwrap() {
        Ok(Reply::Workspace(WorkspaceReply::Worktrees(entries))) => entries,
        other => panic!("{other:?}"),
    }
}

#[test]
fn threads_start_from_a_chosen_base_or_in_another_threads_worktree() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    git(repo.path(), &["checkout", "-q", "-b", "feature"]);
    std::fs::write(repo.path().join("feature.txt"), "f\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "feature"]);
    git(repo.path(), &["checkout", "-q", "main"]);
    let mut h = Harness::new();
    policies(&mut h, WorktreeCleanup { with_thread: true, ..off() });
    let project = add_project(&h, repo.path());

    let first = create_at(&h, project, ThreadPlace::NewWorktree { base: Some("feature".into()) });
    let tree = ready_worktree(&mut h, first);
    assert!(tree.join("feature.txt").exists(), "the worktree starts from the chosen base");

    // A second thread in the same worktree shares its folder, branch and ports.
    let second = create_at(&h, project, ThreadPlace::Worktree { path: tree.display().to_string() });
    h.wait("the shared workspace", |h| h.thread(second).workspace.worktree.is_some());
    assert_eq!(h.thread(second).workspace, h.thread(first).workspace);
    turn(&mut h, second, "write");
    assert!(tree.join("written-by-agent.txt").exists(), "the second thread works in the shared worktree");

    let entries = worktrees(&h, project);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].threads.len(), 2);
    assert_eq!(entries[0].changed, Some(1));
    assert!(entries[0].exists);

    // Another thread works in it: deleting one leaves it.
    h.call(Command::DeleteThread { id: first });
    std::thread::sleep(Duration::from_millis(300));
    assert!(tree.exists(), "a worktree another thread uses stays");
    // Kept on request, even with nobody left in it.
    h.call(Command::DeleteThreadWith { id: second, worktree: false });
    std::thread::sleep(Duration::from_millis(300));
    assert!(tree.exists());
    let kept = worktrees(&h, project);
    assert_eq!((kept.len(), kept[0].threads.len()), (1, 0), "a kept worktree is still listed: {kept:?}");

    let unknown = h.engine.call(Command::CreateThreadAt {
        project,
        config: ThreadConfig::default(),
        place: ThreadPlace::Worktree { path: "/no/such/worktree".into() },
    });
    assert!(unknown.recv().unwrap().is_err());
}

#[test]
fn setup_runs_in_a_terminal_and_messages_wait_for_it() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    let project = add_project(&h, repo.path());
    // Windows runs it in pwsh (cmd when there is none): no `>NUL`, which
    // only cmd knows.
    let script = if cfg!(windows) { "echo setting up && ping -n 2 127.0.0.1 && exit 3" } else { "echo setting up; sleep 0.5; exit 3" };
    let Some(mut record) = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap().projects.into_iter().find(|p| p.id == project) else {
        panic!()
    };
    record.scripts.setup = Some(script.into());
    h.call(Command::UpdateProject { project: record });

    let id = create_at(&h, project, ThreadPlace::NewWorktree { base: None });
    h.send(id, "write");
    // The worktree exists while setup still runs: the message waits.
    let deadline = Instant::now() + SLOW;
    let setup: TargetRun = loop {
        assert!(Instant::now() < deadline, "setup never ended");
        match h.events.try_recv() {
            Ok(env) => {
                if let Event::RunChanged(run) = &env.event
                    && run.target == SETUP_TARGET
                {
                    if run.status.is_running() {
                        assert_eq!(h.thread(id).status, ThreadStatus::Starting);
                        assert_eq!(h.thread(id).turns, 0, "the message waits for setup");
                    } else {
                        break (**run).clone();
                    }
                }
                h.apply(env.event);
            }
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert_eq!(setup.status, TargetStatus::Exited { code: Some(3) });
    let Reply::TerminalTail { data, .. } = h.call(Command::ReadTerminal { term: setup.term.unwrap(), max_bytes: 0 }) else { panic!() };
    assert!(String::from_utf8_lossy(&data).contains("setting up"));
    h.wait_for("the queued turn", SLOW, |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let tree = PathBuf::from(h.thread(id).workspace.worktree.clone().unwrap());
    assert!(tree.join("written-by-agent.txt").exists());
    assert!(
        h.items.values().any(|i| matches!(&i.body, ItemBody::Notice { text, .. } if text.contains("exit code 3"))),
        "the failed setup is noted with its exit code"
    );

    // Run again from its tab: the thread doesn't wait this time.
    let again = h.engine.call(Command::Workspace(WorkspaceCommand::Run { thread: id, target: SETUP_TARGET.into(), cols: 0, rows: 0 }));
    assert!(matches!(again.recv().unwrap(), Ok(Reply::Workspace(WorkspaceReply::Run(_)))));
    assert_eq!(h.thread(id).status, ThreadStatus::Idle);
}

#[test]
fn a_missing_worktree_is_made_again_on_the_next_message() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    let project = add_project(&h, repo.path());
    let id = create_at(&h, project, ThreadPlace::NewWorktree { base: None });
    let tree = ready_worktree(&mut h, id);
    let branch = h.thread(id).workspace.branch.clone().unwrap();
    turn(&mut h, id, "hello");

    // Gone behind Orbit's back (a merge tool, the user).
    std::fs::remove_dir_all(&tree).unwrap();
    turn(&mut h, id, "write");
    assert!(tree.join("written-by-agent.txt").exists(), "made again at the same place, and the agent works in it");
    assert_eq!(h.thread(id).workspace.branch.as_deref(), Some(branch.as_str()));
    assert!(h.items.values().any(|i| matches!(&i.body, ItemBody::Notice { text, .. } if text.contains("making it again"))));
}

#[test]
fn a_thread_whose_worktree_failed_can_work_in_the_checkout() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    let project = add_project(&h, repo.path());
    let id = create_at(&h, project, ThreadPlace::NewWorktree { base: Some("no-such-branch".into()) });
    h.send(id, "write");
    h.wait_for("the failure", SLOW, |h| matches!(h.thread(id).status, ThreadStatus::Failed { .. }));
    h.call(Command::Workspace(WorkspaceCommand::WorkLocally { thread: id }));
    h.wait_for("the queued turn", SLOW, |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    assert!(repo.path().join("written-by-agent.txt").exists(), "it works in the project folder");
    assert_eq!(h.thread(id).workspace.worktree, None);
}

#[test]
fn cleanup_policies_preview_then_remove_only_what_they_allow() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    policies(&mut h, off());
    let project = add_project(&h, repo.path());
    let threads: Vec<ThreadId> = (0..3).map(|_| create_at(&h, project, ThreadPlace::NewWorktree { base: None })).collect();
    let trees: Vec<PathBuf> = threads.iter().map(|id| ready_worktree(&mut h, *id)).collect();
    let (clean, dirty, active) = (threads[0], threads[1], threads[2]);
    std::fs::write(trees[1].join("notes.txt"), "uncommitted\n").unwrap();
    for id in [clean, dirty] {
        h.call(Command::UpdateThread { id, patch: ThreadPatch { settled: Some(true), ..Default::default() } });
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(trees.iter().all(|t| t.exists()), "nothing goes while the policies are off");
    assert!(cleanup(&h, true).worktrees.is_empty());

    policies(&mut h, WorktreeCleanup { after_settle: true, ..off() });
    let preview = cleanup(&h, true);
    assert_eq!(preview.worktrees.len(), 1, "{preview:?}");
    assert_eq!((preview.worktrees[0].reason, &preview.worktrees[0].threads), (CleanupReason::Settled, &vec![clean]));
    assert!(preview.bytes > 0 && preview.removed == 0);
    assert!(trees[0].exists(), "a preview removes nothing");

    let done = cleanup(&h, false);
    assert_eq!(done.removed, 1);
    wait_gone(&trees[0]);
    assert!(trees[1].exists(), "uncommitted changes keep a worktree");
    assert!(trees[2].exists(), "an active thread keeps its worktree");
    assert_eq!(h.thread(active).settled_ms, None);
    // Its thread can come back to it: the folder is made again.
    turn(&mut h, clean, "write");
    assert!(trees[0].join("written-by-agent.txt").exists());
}

#[test]
fn archiving_lets_a_clean_worktree_go_with_its_thread() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    policies(&mut h, WorktreeCleanup { with_thread: true, ..off() });
    let project = add_project(&h, repo.path());
    let clean = create_at(&h, project, ThreadPlace::NewWorktree { base: None });
    let dirty = create_at(&h, project, ThreadPlace::NewWorktree { base: None });
    let (clean_tree, dirty_tree) = (ready_worktree(&mut h, clean), ready_worktree(&mut h, dirty));
    std::fs::write(dirty_tree.join("notes.txt"), "uncommitted\n").unwrap();
    for id in [clean, dirty] {
        h.call(Command::UpdateThread { id, patch: ThreadPatch { archived: Some(true), ..Default::default() } });
    }
    wait_gone(&clean_tree);
    std::thread::sleep(Duration::from_millis(300));
    assert!(dirty_tree.exists(), "archiving never takes uncommitted changes");
}

#[test]
fn a_side_chat_never_keeps_its_parents_worktree_alive() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    policies(&mut h, WorktreeCleanup { with_thread: true, ..off() });
    let project = add_project(&h, repo.path());
    let parent = create_at(&h, project, ThreadPlace::NewWorktree { base: None });
    let tree = ready_worktree(&mut h, parent);
    turn(&mut h, parent, "hello");
    let Reply::Thread(side) = h.call(Command::StartSideChat { parent, text: "and this?".into(), attachments: vec![] }) else {
        panic!()
    };
    h.wait_for("the side chat's turn", SLOW, |h| h.thread(side).turns == 1 && h.thread(side).status == ThreadStatus::Idle);
    assert_eq!(h.thread(side).workspace, h.thread(parent).workspace, "it works in the parent's worktree");
    // The side chat is never archived itself: the parent's archive decides.
    h.call(Command::UpdateThread { id: parent, patch: ThreadPatch { archived: Some(true), ..Default::default() } });
    // Archiving checks once; under load a turn's checkpoint may still be
    // running then, so ask again until the policy has had its say.
    let deadline = Instant::now() + SLOW;
    while tree.exists() {
        assert!(Instant::now() < deadline, "the side chat kept {}", tree.display());
        cleanup(&h, false);
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn deleting_by_the_policy_spares_uncommitted_changes_and_the_dialog_can_take_them() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    policies(&mut h, WorktreeCleanup { with_thread: true, ..off() });
    let project = add_project(&h, repo.path());
    let threads: Vec<ThreadId> = (0..3).map(|_| create_at(&h, project, ThreadPlace::NewWorktree { base: None })).collect();
    let trees: Vec<PathBuf> = threads.iter().map(|id| ready_worktree(&mut h, *id)).collect();
    for tree in &trees[1..] {
        std::fs::write(tree.join("notes.txt"), "uncommitted\n").unwrap();
    }

    // `DeleteThread` (bulk delete, no confirmation): the policy, which never
    // takes uncommitted changes.
    h.call(Command::DeleteThread { id: threads[0] });
    h.call(Command::DeleteThread { id: threads[1] });
    wait_gone(&trees[0]);
    std::thread::sleep(Duration::from_millis(300));
    assert!(trees[1].join("notes.txt").exists(), "a policy delete keeps uncommitted changes");
    // The delete dialog's checkbox, ticked: the user chose to lose them.
    h.call(Command::DeleteThreadWith { id: threads[2], worktree: true });
    wait_gone(&trees[2]);
}

#[cfg(unix)]
#[test]
fn a_tested_command_runs_once_in_the_project_folder_with_its_environment() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let h = Harness::new();
    let project = add_project(&h, repo.path());
    let config = ProjectConfig { env: vec![EnvVar { name: "GREETING".into(), value: "hello".into() }], ..Default::default() };
    h.call(Command::Workspace(WorkspaceCommand::SetConfig { project, config: Box::new(config) }));

    let tried = |command: &str| match h.call(Command::Workspace(WorkspaceCommand::TryCommand { project, command: command.into() })) {
        Reply::Workspace(WorkspaceReply::Tried(tried)) => *tried,
        other => panic!("{other:?}"),
    };
    let done = tried("ls; echo \"$GREETING on $PORT\"; exit 4");
    assert_eq!(done.code, Some(4));
    assert!(!done.still_running);
    assert!(done.output.contains("README.md"), "runs in the project folder: {:?}", done.output);
    assert!(done.output.contains("hello on "), "{:?}", done.output);
    let port: u16 = done.output.lines().last().unwrap().rsplit(' ').next().unwrap().parse().expect("a PORT");
    assert!(port > 0);

    // Success, and an empty command is refused.
    let ok = tried("true");
    assert_eq!(ok.code, Some(0));
    assert_eq!(h.engine.call(Command::Workspace(WorkspaceCommand::TryCommand { project, command: "  ".into() })).recv().unwrap(), Err("Enter a command to test.".into()));
}

/// The agent's environment from an `env` turn (see the fake agent).
fn agent_env(h: &mut Harness, id: ThreadId, dir: &Path) -> Vec<(String, String)> {
    let _ = std::fs::remove_file(dir.join("agent-env.txt"));
    turn(h, id, "env");
    std::fs::read_to_string(dir.join("agent-env.txt"))
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
        .collect()
}

fn env_var<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
    env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn no_overlap(blocks: &[(u16, u16)]) {
    for (i, x) in blocks.iter().enumerate() {
        for y in &blocks[i + 1..] {
            assert!(x.0 + x.1 <= y.0 || y.0 + y.1 <= x.0, "port blocks overlap: {blocks:?}");
        }
    }
}

#[test]
fn every_thread_has_its_own_port_block_not_only_worktrees() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    let project = add_project(&h, repo.path());
    h.call(Command::Workspace(WorkspaceCommand::SetConfig { project, config: Box::new(ProjectConfig { ports: 4, ..Default::default() }) }));

    // Two threads in the project's checkout, and one with no project.
    let a = create_at(&h, project, ThreadPlace::Checkout);
    let b = create_at(&h, project, ThreadPlace::Checkout);
    let loose = h.new_thread();
    h.wait("ports", |h| [a, b, loose].iter().all(|id| h.thread(*id).workspace.port_base.is_some()));
    let port = |h: &Harness, id: ThreadId| h.thread(id).workspace.port_base.unwrap();
    let (pa, pb, pl) = (port(&h, a), port(&h, b), port(&h, loose));
    no_overlap(&[(pa, 4), (pb, 4), (pl, 10)]);

    // The agent gets them.
    let env = agent_env(&mut h, a, repo.path());
    assert_eq!(env_var(&env, "PORT"), Some(pa.to_string().as_str()));
    assert_eq!(env_var(&env, "ORBIT_PORT_BASE"), Some(pa.to_string().as_str()));
    assert_eq!(env_var(&env, "ORBIT_PORT_COUNT"), Some("4"));

    // A worktree's block avoids the checkout threads' blocks.
    let w = create_at(&h, project, ThreadPlace::NewWorktree { base: None });
    let tree = ready_worktree(&mut h, w);
    let pw = port(&h, w);
    no_overlap(&[(pa, 4), (pb, 4), (pl, 10), (pw, 4)]);
    let env = agent_env(&mut h, w, &tree);
    assert_eq!(env_var(&env, "PORT"), Some(pw.to_string().as_str()));

    // A fork gets a block of its own.
    turn(&mut h, b, "hello");
    let Reply::Timeline { items, .. } = h.call(Command::OpenThread { id: b }) else { panic!() };
    let Reply::Thread(fork) = h.call(Command::ForkThread { id: b, at: items[0].id }) else { panic!() };
    h.wait("the fork", |h| h.threads.contains_key(&fork));
    let pf = port(&h, fork);
    no_overlap(&[(pa, 4), (pb, 4), (pl, 10), (pw, 4), (pf, 4)]);
}

#[test]
fn a_thread_that_leaves_its_worktree_gets_ports_of_its_own() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    let project = add_project(&h, repo.path());
    let id = create_at(&h, project, ThreadPlace::NewWorktree { base: Some("no-such-branch".into()) });
    h.wait_for("the failure", SLOW, |h| matches!(h.thread(id).status, ThreadStatus::Failed { .. }));
    assert_eq!(h.thread(id).workspace.port_base, None, "no block while the worktree was being made");
    h.call(Command::Workspace(WorkspaceCommand::WorkLocally { thread: id }));
    h.wait("ports", |h| h.thread(id).workspace.port_base.is_some());
    let env = agent_env(&mut h, id, repo.path());
    assert_eq!(env_var(&env, "PORT").map(str::to_owned), h.thread(id).workspace.port_base.map(|p| p.to_string()));
}

#[test]
fn worktreeinclude_files_are_copied_into_a_new_worktree_and_named() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    std::fs::write(repo.path().join(".gitignore"), ".env*\nlocal/\n").unwrap();
    std::fs::write(repo.path().join(".worktreeinclude"), ".env*\n!.env.example\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "ignore"]);
    std::fs::write(repo.path().join(".env"), "SECRET=1\n").unwrap();
    std::fs::write(repo.path().join(".env.example"), "SECRET=\n").unwrap();
    std::fs::create_dir_all(repo.path().join("local")).unwrap();
    std::fs::write(repo.path().join("local/config.json"), "{}").unwrap();
    let mut h = Harness::new();
    let project = add_project(&h, repo.path());
    // The project's own shared files add to the repository's list.
    let config = ProjectConfig { include: vec!["local/".into()], ..Default::default() };
    h.call(Command::Workspace(WorkspaceCommand::SetConfig { project, config: Box::new(config) }));

    let id = create_at(&h, project, ThreadPlace::NewWorktree { base: None });
    let tree = ready_worktree(&mut h, id);
    assert_eq!(std::fs::read_to_string(tree.join(".env")).unwrap(), "SECRET=1\n");
    assert!(tree.join("local/config.json").exists());
    assert!(!tree.join(".env.example").exists(), "negated patterns stay out");
    h.wait("the notice", |h| {
        h.items.values().any(|i| matches!(&i.body, ItemBody::Notice { text, .. } if text.starts_with("Copied 2 files") && text.contains(".env")))
    });
}

#[test]
fn a_worktrees_size_is_measured_and_other_folders_are_refused() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    let project = add_project(&h, repo.path());
    let id = create_at(&h, project, ThreadPlace::NewWorktree { base: None });
    let tree = ready_worktree(&mut h, id);
    std::fs::write(tree.join("big.bin"), vec![0u8; 64 * 1024]).unwrap();
    let size = |path: String| h.engine.call(Command::Workspace(WorkspaceCommand::WorktreeSize { path })).recv().unwrap();
    match size(tree.display().to_string()) {
        Ok(Reply::Workspace(WorkspaceReply::Size(bytes))) => assert!(bytes >= 64 * 1024, "{bytes}"),
        other => panic!("{other:?}"),
    }
    assert!(size(repo.path().display().to_string()).is_err(), "the project folder is no worktree");
    assert!(size("/".into()).is_err());
}
