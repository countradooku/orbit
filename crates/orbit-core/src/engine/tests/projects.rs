//! Projects end to end: the manual order, a checked-in `t3.json`, cloning
//! (progress, failure, a stall and Cancel), completing a typed path, and
//! the teardown script when a worktree goes.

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

fn workspace(h: &Harness, command: WorkspaceCommand) -> Result<WorkspaceReply, String> {
    match h.engine.call(Command::Workspace(command)).recv().unwrap() {
        Ok(Reply::Workspace(reply)) => Ok(reply),
        Ok(other) => panic!("{other:?}"),
        Err(e) => Err(e),
    }
}

fn projects(h: &Harness) -> Vec<Project> {
    h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap().projects
}

/// Every clone event until the clone `id` ends; the last is its end.
fn clone_events(h: &mut Harness, id: u64, limit: Duration) -> Vec<CloneState> {
    let deadline = Instant::now() + limit;
    let mut seen = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "the clone never ended: {seen:?}");
        match h.events.try_recv() {
            Ok(env) => match env.event {
                Event::CloneProgress(state) if state.id == id => {
                    let over = state.phase.is_over();
                    seen.push(*state);
                    if over {
                        return seen;
                    }
                }
                other => h.apply(other),
            },
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn start_clone(h: &Harness, source: &str, parent: &Path, name: &str) -> u64 {
    let command = WorkspaceCommand::Clone { source: source.into(), parent: parent.display().to_string(), name: name.into(), files: Vec::new() };
    match workspace(h, command) {
        Ok(WorkspaceReply::CloneStarted(id)) => id,
        other => panic!("{other:?}"),
    }
}

fn file_url(path: &Path) -> String {
    let path = path.display().to_string().replace('\\', "/");
    if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") }
}

#[test]
fn the_manual_order_is_kept_on_the_host_and_survives_a_restart() {
    let data = tempfile::tempdir().unwrap();
    let folders: Vec<tempfile::TempDir> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let ids: Vec<ProjectId> = {
        let h = Harness::open(data.path().to_owned());
        let ids: Vec<ProjectId> = folders.iter().map(|f| add_project(&h, f.path())).collect();
        assert_eq!(projects(&h).iter().map(|p| p.id).collect::<Vec<_>>(), ids, "added last, listed last");
        // The third to the top; the others keep their order after it.
        h.call(Command::ReorderProjects { order: vec![ids[2]] });
        assert_eq!(projects(&h).iter().map(|p| p.id).collect::<Vec<_>>(), vec![ids[2], ids[0], ids[1]]);
        // A whole order, with an id that is gone ignored.
        h.call(Command::ReorderProjects { order: vec![ids[1], ProjectId::new(), ids[2], ids[0]] });
        h.engine.shutdown();
        ids
    };
    let h = Harness::open(data.path().to_owned());
    let listed = projects(&h);
    assert_eq!(listed.iter().map(|p| p.id).collect::<Vec<_>>(), vec![ids[1], ids[2], ids[0]]);
    assert_eq!(listed.iter().map(|p| p.order).collect::<Vec<_>>(), vec![1, 2, 3]);
}

#[test]
fn a_project_added_with_a_t3_json_takes_its_scripts() {
    let folder = tempfile::tempdir().unwrap();
    let t3 = r#"{"defaultThreadEnvMode": "worktree", "scripts": [
        {"name": "Install", "command": "pnpm i", "runOnWorktreeCreate": true},
        {"name": "Dev", "command": "pnpm dev", "icon": "play", "previewUrl": "http://localhost:5173"}
    ]}"#;
    std::fs::write(folder.path().join("t3.json"), t3).unwrap();
    let mut h = Harness::new();
    let project = add_project(&h, folder.path());
    let deadline = Instant::now() + SLOW;
    let config = loop {
        assert!(Instant::now() < deadline, "no configuration came from t3.json");
        match h.events.try_recv() {
            Ok(env) => match env.event {
                Event::ProjectConfigChanged { project: id, config } if id == project => break *config,
                other => h.apply(other),
            },
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert_eq!(config.imported_from, vec!["t3.json"]);
    assert_eq!(config.worktree_by_default, Some(true));
    assert_eq!(config.targets[0].url, "http://localhost:5173");
    h.wait("the setup script", |h| projects(h).iter().any(|p| p.id == project && p.scripts.setup.as_deref() == Some("pnpm i")));
}

#[test]
fn a_clone_reports_progress_and_becomes_a_project() {
    let origin = tempfile::tempdir().unwrap();
    init_repo(origin.path());
    std::fs::write(origin.path().join("orbit.toml"), "icon = \"🧬\"\n").unwrap();
    git(origin.path(), &["add", "."]);
    git(origin.path(), &["commit", "-q", "-m", "config"]);
    let parent = tempfile::tempdir().unwrap();
    let mut h = Harness::new();

    let id = start_clone(&h, &file_url(origin.path()), parent.path(), "copy");
    let events = clone_events(&mut h, id, SLOW);
    assert_eq!(events[0].phase, ClonePhase::Running);
    assert_eq!(events[0].folder, parent.path().join("copy").display().to_string());
    let ClonePhase::Done(project) = events.last().unwrap().phase.clone() else { panic!("{events:?}") };
    let added = projects(&h).into_iter().find(|p| p.id == project).expect("the project");
    assert_eq!(added.name, "copy");
    assert!(PathBuf::from(&added.path).join("README.md").is_file());
    assert!(workspace(&h, WorkspaceCommand::CancelClone { clone: id }).is_err(), "nothing left to cancel");

    // The same folder again: refused before anything runs.
    let again = WorkspaceCommand::Clone { source: file_url(origin.path()), parent: parent.path().display().to_string(), name: "copy".into(), files: Vec::new() };
    assert!(workspace(&h, again).unwrap_err().contains("already"));
    // Not something git can clone.
    let bad = WorkspaceCommand::Clone { source: "not a repo".into(), parent: parent.path().display().to_string(), name: String::new(), files: Vec::new() };
    assert!(workspace(&h, bad).is_err());
}

#[test]
fn a_failed_clone_says_why_and_leaves_nothing_behind() {
    let (elsewhere, parent) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let missing = elsewhere.path().join("no-such-repo");
    let mut h = Harness::new();
    let id = start_clone(&h, &file_url(&missing), parent.path(), "");
    let events = clone_events(&mut h, id, SLOW);
    let ClonePhase::Failed(message) = &events.last().unwrap().phase else { panic!("{events:?}") };
    assert!(message.starts_with("git clone failed"), "{message}");
    assert!(!parent.path().join("no-such-repo").exists());
    assert!(projects(&h).is_empty());
}

/// A server that takes connections and never answers: a clone from it
/// waits forever, as one stuck on a network would.
fn silent_server() -> (std::net::TcpListener, u16) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accept = listener.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        while let Ok((stream, _)) = accept.accept() {
            held.push(stream);
        }
    });
    (listener, port)
}

#[test]
fn a_stalled_clone_is_reported_and_cancel_takes_its_folder_away() {
    let (_server, port) = silent_server();
    let parent = tempfile::tempdir().unwrap();
    let mut h = Harness::new();
    let id = start_clone(&h, &format!("http://127.0.0.1:{port}/team/app.git"), parent.path(), "");
    let deadline = Instant::now() + SLOW;
    loop {
        assert!(Instant::now() < deadline, "the stall was never reported");
        match h.events.try_recv() {
            Ok(env) => match env.event {
                Event::CloneProgress(state) if state.id == id && state.stalled => break,
                Event::CloneProgress(state) if state.id == id => assert!(!state.phase.is_over(), "{state:?}"),
                other => h.apply(other),
            },
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    h.call(Command::Workspace(WorkspaceCommand::CancelClone { clone: id }));
    let events = clone_events(&mut h, id, SLOW);
    assert_eq!(events.last().unwrap().phase, ClonePhase::Cancelled);
    assert!(!parent.path().join("app").exists(), "a cancelled clone leaves no folder");
    assert!(projects(&h).is_empty());
}

#[test]
fn typed_paths_complete_on_the_host_relative_to_the_project() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join("packages/web/.git")).unwrap();
    std::fs::create_dir_all(folder.path().join("packages/worker")).unwrap();
    let h = Harness::new();
    let project = add_project(&h, folder.path());
    let Ok(WorkspaceReply::Paths(found)) = workspace(&h, WorkspaceCommand::CompletePath { input: "packages/w".into(), project: Some(project) })
    else {
        panic!()
    };
    let names: Vec<(&str, bool)> = found.folders.iter().map(|f| (f.name.as_str(), f.repo)).collect();
    assert_eq!(names, vec![("web", true), ("worker", false)]);
    assert!(Path::new(&found.folders[0].path).is_absolute());
}

#[test]
fn a_new_project_starts_on_the_users_default_branch_else_main() {
    let h = Harness::new();
    let parent = tempfile::tempdir().unwrap();
    let command = WorkspaceCommand::NewProject { parent: parent.path().display().to_string(), name: "fresh".into() };
    let Ok(Reply::Project(_)) = h.engine.call(Command::Workspace(command)).recv().unwrap() else { panic!() };
    let configured = std::process::Command::new("git")
        .args(["config", "--get", "init.defaultBranch"])
        .current_dir(parent.path())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    let expected = if configured.is_empty() { "main".to_owned() } else { configured };
    let head = std::fs::read_to_string(parent.path().join("fresh/.git/HEAD")).unwrap();
    assert_eq!(head.trim(), format!("ref: refs/heads/{expected}"));
}

#[test]
fn removing_a_worktree_runs_the_projects_teardown_script() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let mut h = Harness::new();
    let project = add_project(&h, repo.path());
    let Some(mut record) = projects(&h).into_iter().find(|p| p.id == project) else { panic!() };
    let teardown = if cfg!(windows) {
        "echo bye> \"%ORBIT_ROOT_PATH%/teardown.txt\""
    } else {
        "echo bye > \"$ORBIT_ROOT_PATH/teardown.txt\""
    };
    record.scripts.teardown = Some(teardown.into());
    h.call(Command::UpdateProject { project: record });

    let Reply::Thread(id) = h.call(Command::CreateThreadAt { project, config: ThreadConfig::default(), place: ThreadPlace::NewWorktree { base: None } })
    else {
        panic!()
    };
    h.wait_for("the worktree", SLOW, |h| h.thread(id).workspace.worktree.is_some() && h.thread(id).status == ThreadStatus::Idle);
    let tree = PathBuf::from(h.thread(id).workspace.worktree.clone().unwrap());
    h.call(Command::DeleteThreadWith { id, worktree: true });
    let deadline = Instant::now() + SLOW;
    while tree.exists() || !repo.path().join("teardown.txt").exists() {
        assert!(Instant::now() < deadline, "the worktree went without its teardown");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(repo.path().join("teardown.txt")).unwrap().trim(), "bye");
}
