//! Forks (native, handoff, while running, merged back), moving a thread to
//! another project, a missing folder, an indefinite snooze, what targets do
//! on settle, the environment's default targets, repository hooks and git
//! actions per repository.

use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_proto::*;

use super::{Harness, git};

const SLOW: Duration = Duration::from_secs(30);

fn threads(h: &Harness, command: ThreadsCommand) -> Result<Reply, String> {
    h.engine.call(Command::Threads(command)).recv().unwrap()
}

fn add_project(h: &Harness, dir: &Path) -> ProjectId {
    let Reply::Project(id) = h.call(Command::AddProject { path: dir.display().to_string() }) else { panic!() };
    id
}

fn new_thread_in(h: &Harness, project: ProjectId) -> ThreadId {
    match h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false }) {
        Reply::Thread(id) => id,
        other => panic!("{other:?}"),
    }
}

fn turn(h: &mut Harness, id: ThreadId, text: &str) {
    let before = h.thread(id).turns;
    h.send(id, text);
    h.wait_for("the turn", SLOW, |h| h.thread(id).turns == before + 1 && h.thread(id).status == ThreadStatus::Idle);
}

fn agent_said(h: &Harness, thread: ThreadId, needle: &str) -> bool {
    let _ = thread;
    h.items.values().any(|i| matches!(&i.body, ItemBody::Assistant { text } if text.contains(needle)))
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "t@t"]);
    git(dir, &["config", "user.name", "t"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("README.md"), "hi\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

fn set_prefs(h: &Harness, edit: impl FnOnce(&mut ThreadPrefs)) -> ThreadPrefs {
    let Ok(Reply::Threads(state)) = threads(h, ThreadsCommand::State) else { panic!() };
    let mut prefs = state.prefs;
    edit(&mut prefs);
    let Ok(Reply::Threads(state)) = threads(h, ThreadsCommand::SetPrefs(Box::new(prefs))) else { panic!() };
    state.prefs
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + SLOW;
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_handoff_fork_carries_a_summary_and_a_native_one_resumes_the_session() {
    let mut h = Harness::new();
    let id = h.new_thread();
    turn(&mut h, id, "remember the blue door");

    let Ok(Reply::Thread(native)) = threads(&h, ThreadsCommand::Fork { thread: id, at: None, strategy: ForkStrategy::Native }) else { panic!() };
    h.wait("the native fork", |h| h.thread(native).session.as_deref() == Some("fake-session"));
    assert_eq!(h.thread(native).parent, Some(id));

    let Ok(Reply::Thread(fork)) = threads(&h, ThreadsCommand::Fork { thread: id, at: None, strategy: ForkStrategy::Handoff }) else { panic!() };
    h.wait("the handoff fork", |h| h.threads.contains_key(&fork));
    assert_eq!(h.thread(fork).session, None, "a handoff starts a fresh session");
    h.wait("the handoff item", |h| h.items.values().any(|i| matches!(&i.body, ItemBody::Handoff(x) if x.context.contains("remember the blue door"))));
    turn(&mut h, fork, "what door?");
    assert!(agent_said(&h, fork, "remember the blue door"), "the summary reaches the fork's agent");
}

#[test]
fn a_running_thread_forks_without_its_running_turn() {
    let mut h = Harness::new();
    let id = h.new_thread();
    turn(&mut h, id, "first part");
    h.send(id, "slow");
    h.wait("running", |h| h.thread(id).status == ThreadStatus::Running);
    let Ok(Reply::Thread(fork)) = threads(&h, ThreadsCommand::Fork { thread: id, at: None, strategy: ForkStrategy::Auto }) else { panic!() };
    h.wait("the fork", |h| h.threads.contains_key(&fork));
    assert_eq!(h.thread(fork).turns, 1, "only the finished turn is copied");
    assert_eq!(h.thread(id).status, ThreadStatus::Running, "the source keeps working");
    h.call(Command::Interrupt { thread: id });
}

#[test]
fn a_fork_merges_back_into_its_parent_as_context() {
    let mut h = Harness::new();
    let parent = h.new_thread();
    turn(&mut h, parent, "start here");
    let Ok(Reply::Thread(fork)) = threads(&h, ThreadsCommand::Fork { thread: parent, at: None, strategy: ForkStrategy::Handoff }) else { panic!() };
    h.wait("the fork", |h| h.threads.contains_key(&fork));
    assert!(threads(&h, ThreadsCommand::MergeBack { fork }).is_err(), "nothing happened in the fork yet");
    turn(&mut h, fork, "the fork found the bug in parser.rs");
    assert!(threads(&h, ThreadsCommand::MergeBack { fork: parent }).is_err(), "only a fork merges back");
    let Ok(Reply::Thread(into)) = threads(&h, ThreadsCommand::MergeBack { fork }) else { panic!() };
    assert_eq!(into, parent);
    h.wait("the merge divider", |h| {
        h.items.values().any(|i| matches!(&i.body, ItemBody::Lifecycle(Lifecycle::MergedFrom { thread, .. }) if *thread == fork))
    });
    turn(&mut h, parent, "what did the fork find?");
    assert!(agent_said(&h, parent, "Merged back from the fork"), "the parent's agent gets the fork's work");
    assert!(agent_said(&h, parent, "parser.rs"));
}

#[test]
fn an_idle_thread_moves_to_another_project_and_works_there() {
    let mut h = Harness::new();
    let dirs = tempfile::tempdir().unwrap();
    let (a, b) = (dirs.path().join("a"), dirs.path().join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let (pa, pb) = (add_project(&h, &a), add_project(&h, &b));
    let id = new_thread_in(&h, pa);
    turn(&mut h, id, "hello there");
    assert!(threads(&h, ThreadsCommand::MoveToProject { thread: id, project: pa }).is_err(), "already there");
    h.send(id, "slow");
    h.wait("running", |h| h.thread(id).status == ThreadStatus::Running);
    assert!(threads(&h, ThreadsCommand::MoveToProject { thread: id, project: pb }).is_err(), "only idle threads move");
    h.call(Command::Interrupt { thread: id });
    h.wait("stopped", |h| !h.thread(id).status.is_busy());
    // The stopped turn's snapshot finishes first.
    let deadline = std::time::Instant::now() + SLOW;
    while let Err(e) = threads(&h, ThreadsCommand::MoveToProject { thread: id, project: pb }) {
        assert!(std::time::Instant::now() < deadline, "{e}");
        std::thread::sleep(Duration::from_millis(20));
    }
    h.wait("moved", |h| h.thread(id).project == Some(pb));
    // The first turn there carries the conversation over.
    turn(&mut h, id, "carry on");
    assert!(agent_said(&h, id, "The thread moved to another folder"));
    let turns = h.thread(id).turns;
    h.send(id, "write");
    h.wait_for("the turn there", SLOW, |h| h.thread(id).turns == turns + 1 && h.thread(id).status == ThreadStatus::Idle);
    assert!(b.join("written-by-agent.txt").exists(), "the next turn runs in the new project's folder");
    assert!(!a.join("written-by-agent.txt").exists());
}

#[test]
fn a_missing_project_folder_holds_messages_until_relocated() {
    let mut h = Harness::new();
    let dirs = tempfile::tempdir().unwrap();
    let old = dirs.path().join("old");
    std::fs::create_dir_all(&old).unwrap();
    let project = add_project(&h, &old);
    let id = new_thread_in(&h, project);
    turn(&mut h, id, "one");
    std::fs::remove_dir_all(&old).unwrap();

    h.send(id, "two");
    h.wait("the hold", |h| h.live.get(&id).is_some_and(|l| l.missing_folder.is_some()));
    h.wait("the message waits", |h| h.thread(id).queued == 1);
    assert!(threads(&h, ThreadsCommand::Relocate { thread: id, to: Relocation::CheckAgain }).is_err());
    assert!(threads(&h, ThreadsCommand::Relocate { thread: id, to: Relocation::ProjectFolder("relative".into()) }).is_err());

    let moved = dirs.path().join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    threads(&h, ThreadsCommand::Relocate { thread: id, to: Relocation::ProjectFolder(moved.display().to_string()) }).unwrap();
    h.wait_for("the held message", SLOW, |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    assert!(h.live.get(&id).is_none_or(|l| l.missing_folder.is_none()));

    // Going on without a project.
    std::fs::remove_dir_all(&moved).unwrap();
    h.send(id, "three");
    h.wait("held again", |h| h.live.get(&id).is_some_and(|l| l.missing_folder.is_some()));
    threads(&h, ThreadsCommand::Relocate { thread: id, to: Relocation::Scratch }).unwrap();
    h.wait_for("the scratch turn", SLOW, |h| h.thread(id).turns == 3 && h.thread(id).project.is_none());
}

#[test]
fn an_indefinite_snooze_lasts_until_woken() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.call(Command::UpdateThread { id, patch: ThreadPatch { snooze_until: Some(Some(SNOOZE_INDEFINITELY)), ..Default::default() } });
    h.wait("snoozed", |h| h.thread(id).snoozed_until == Some(SNOOZE_INDEFINITELY));
    std::thread::sleep(Duration::from_millis(100));
    h.wait("still snoozed", |h| h.thread(id).snoozed_until == Some(SNOOZE_INDEFINITELY));
    h.call(Command::UpdateThread { id, patch: ThreadPatch { snooze_until: Some(None), ..Default::default() } });
    h.wait("woken", |h| h.thread(id).snoozed_until.is_none());
}

#[test]
fn a_project_without_targets_runs_the_defaults_until_it_has_its_own() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let project = add_project(&h, dir.path());
    let id = new_thread_in(&h, project);
    let target = |name: &str| ProjectTarget { name: name.into(), command: format!("echo {name}"), kind: TargetKind::Other, url: String::new() };
    set_prefs(&h, |p| p.scripts.defaults = vec![target("Lint")]);
    let run = |h: &Harness, name: &str| h.engine.call(Command::Workspace(WorkspaceCommand::Run { thread: id, target: name.into(), cols: 80, rows: 24 })).recv().unwrap();
    assert!(run(&h, "Lint").is_ok(), "the default runs");
    let config = ProjectConfig { targets: vec![target("Test")], ..Default::default() };
    h.call(Command::Workspace(WorkspaceCommand::SetConfig { project, config: Box::new(config) }));
    h.wait("the config", |_| true);
    std::thread::sleep(Duration::from_millis(50));
    assert!(run(&h, "Lint").is_err(), "its own list replaces the defaults");
    assert!(run(&h, "Test").is_ok());
}

#[test]
fn settling_stops_and_runs_the_targets_marked_for_it() {
    let mut h = Harness::new();
    // The worktree stays after settling, to look into.
    let mut settings = h.settings.clone();
    settings.maintenance.worktrees = WorktreeCleanup { inactive_days: 0, after_settle: false, after_merge: false, unchanged_settled: false, with_thread: false };
    h.call(Command::UpdateSettings { settings: Box::new(settings) });
    h.wait("settings", |h| !h.settings.maintenance.worktrees.unchanged_settled);
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let project = add_project(&h, repo.path());
    let id = match h.call(Command::CreateThreadAt { project, config: ThreadConfig::default(), place: ThreadPlace::NewWorktree { base: None } }) {
        Reply::Thread(id) => id,
        other => panic!("{other:?}"),
    };
    h.wait_for("the worktree", SLOW, |h| h.thread(id).workspace.worktree.is_some() && h.thread(id).status == ThreadStatus::Idle);
    let worktree = PathBuf::from(h.thread(id).workspace.worktree.clone().unwrap());
    let dev = ProjectTarget { name: "Dev".into(), command: "sleep 30".into(), kind: TargetKind::Dev, url: String::new() };
    let clean = ProjectTarget { name: "Clean".into(), command: "echo done > settled.txt".into(), kind: TargetKind::Other, url: String::new() };
    set_prefs(&h, |p| {
        p.scripts.defaults = vec![dev, clean];
        p.scripts.set_flags(TargetFlags { project: None, target: "Dev".into(), stop_on_settle: true, ..Default::default() });
        p.scripts.set_flags(TargetFlags { project: None, target: "Clean".into(), run_on_settle: true, ..Default::default() });
    });
    let Reply::Workspace(WorkspaceReply::Run(run)) =
        h.call(Command::Workspace(WorkspaceCommand::Run { thread: id, target: "Dev".into(), cols: 80, rows: 24 }))
    else {
        panic!()
    };
    assert!(run.status.is_running());
    h.call(Command::UpdateThread { id, patch: ThreadPatch { settled: Some(true), ..Default::default() } });
    let marker = worktree.join("settled.txt");
    wait_until("the settle run", || marker.exists());
    let runs = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap().runs;
    let dev = runs.iter().find(|r| r.thread == id && r.target == "Dev").unwrap();
    assert_eq!(dev.status, TargetStatus::Stopped, "stopped on settle");
}

#[cfg(unix)]
#[test]
fn repository_hooks_run_only_when_approved() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut h = Harness::new();
    let dirs = tempfile::tempdir().unwrap();
    let (repo, remote) = (dirs.path().join("repo"), dirs.path().join("remote.git"));
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    git(dirs.path(), &["init", "-q", "--bare", "remote.git"]);
    git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    let hook = |name: &str, body: &str| {
        let path = repo.join(".git/hooks").join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let ran = dirs.path().join("pre-push-ran");
    hook("pre-commit", "#!/bin/sh\nexit 1\n");
    hook("pre-push", &format!("#!/bin/sh\ntouch '{}'\n", ran.display()));
    let project = add_project(&h, &repo);
    let id = new_thread_in(&h, project);
    std::fs::write(repo.join("new.txt"), "x\n").unwrap();
    let git_call = |h: &Harness, command: GitCommand| h.engine.call(Command::Git(command)).recv().unwrap();

    // A failing pre-commit hook doesn't stop Orbit's commit: it never runs.
    let commit = GitCommand::Commit { thread: id, message: "add".into(), paths: vec![], branch: None, push: false, expected: None };
    git_call(&h, commit).unwrap();

    let refused = git_call(&h, GitCommand::Publish { thread: id, expected: None }).unwrap_err();
    assert!(is_hook_refusal(&refused), "{refused}");
    assert!(!ran.exists());
    let Ok(Reply::Git(GitReply::Hooks(hooks))) = git_call(&h, GitCommand::Hooks { thread: id }) else { panic!() };
    assert_eq!(hooks.len(), 1);
    assert!(!hooks[0].approved && hooks[0].contents.contains("touch"));
    threads(&h, ThreadsCommand::ApproveHook { thread: id, hook: "pre-push".into(), digest: hooks[0].digest.clone(), approve: true }).unwrap();
    git_call(&h, GitCommand::Publish { thread: id, expected: None }).unwrap();
    assert!(ran.exists(), "the approved hook ran");

    // A changed hook asks again.
    hook("pre-push", "#!/bin/sh\necho changed\n");
    std::fs::write(repo.join("more.txt"), "y\n").unwrap();
    git_call(&h, GitCommand::Commit { thread: id, message: "more".into(), paths: vec![], branch: None, push: false, expected: None }).unwrap();
    assert!(is_hook_refusal(&git_call(&h, GitCommand::Sync { thread: id, expected: None }).unwrap_err()));
    h.wait("idle", |_| true);
}

#[test]
fn each_repository_of_a_workspace_has_its_own_git_actions() {
    let h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    for name in ["api", "web"] {
        let repo = dir.path().join(name);
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
    }
    let project = add_project(&h, dir.path());
    let id = new_thread_in(&h, project);
    std::fs::write(dir.path().join("api/change.txt"), "x\n").unwrap();
    let git_call = |command: GitCommand| h.engine.call(Command::Git(command)).recv().unwrap();
    let repos = |reply: Result<Reply, String>| match reply {
        Ok(Reply::Git(GitReply::Repos(list))) => list,
        other => panic!("{other:?}"),
    };
    let list = repos(git_call(GitCommand::Repos { thread: id }));
    let summary: Vec<(&str, u32)> = list.iter().map(|r| (r.path.as_str(), r.changed)).collect();
    assert_eq!(summary, vec![("api", 1), ("web", 0)]);
    let action = RepoAction::Commit { message: "in api".into(), paths: vec![], branch: None, push: false };
    git_call(GitCommand::InRepo { thread: id, repo: "api".into(), action }).unwrap();
    let list = repos(git_call(GitCommand::Repos { thread: id }));
    assert!(list.iter().all(|r| r.changed == 0), "{list:?}");
    assert!(git_call(GitCommand::InRepo { thread: id, repo: "../x".into(), action: RepoAction::Status }).is_err());
    std::fs::write(dir.path().join("orbit.toml"), "ignore_repositories = [\"web\"]\n[worktree_layout]\nremove = \"make clean\"\n").unwrap();
    let Ok(Reply::Git(GitReply::ProjectWorktree(info))) = git_call(GitCommand::ProjectWorktree { project }) else { panic!() };
    assert!(!info.repo);
    assert_eq!(info.repos.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), vec!["api", "web"]);
    assert_eq!((info.create.as_deref(), info.remove.as_deref()), (None, Some("make clean")));
    assert_eq!(info.ignored, vec!["web".to_owned()]);
}
