//! Projects' setup end to end: host-kept settings and defaults, the folder
//! scan (identity, repositories, checked-in file) driven by a file watcher,
//! auto-pull, cloning, and importing other tools' conversations with a
//! native fork of Claude Code sessions.

use std::path::Path;
use std::time::{Duration, Instant};

use orbit_proto::*;

use super::{Harness, Launcher, fake_launcher, git};
use crate::provider::SessionSpec;

fn wait_event(h: &mut Harness, secs: u64, what: &str, mut want: impl FnMut(&Event) -> bool) -> Event {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        match h.events.try_recv() {
            Ok(env) => {
                if want(&env.event) {
                    return env.event;
                }
                h.apply(env.event);
            }
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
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

fn add_project(h: &Harness, dir: &Path) -> ProjectId {
    let Reply::Project(id) = h.call(Command::AddProject { path: dir.display().to_string() }) else { panic!() };
    id
}

fn workspace(h: &Harness, command: WorkspaceCommand) -> Result<Reply, String> {
    h.engine.call(Command::Workspace(command)).recv().unwrap()
}

fn setup_of(event: &Event, project: ProjectId) -> Option<ProjectSetup> {
    match event {
        Event::ProjectSetup { project: p, setup } if *p == project => Some((**setup).clone()),
        _ => None,
    }
}

#[test]
fn a_projects_setup_is_kept_scanned_and_rescanned_when_its_folder_changes() {
    let data = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    init_repo(folder.path());
    git(folder.path(), &["remote", "add", "origin", "git@github.com:acme/shop.git"]);
    std::fs::create_dir_all(folder.path().join("services/api/.git")).unwrap();
    let project = {
        let mut h = Harness::open(data.path().to_owned());
        let project = add_project(&h, folder.path());
        let event = wait_event(&mut h, 10, "the first scan", |e| setup_of(e, project).is_some_and(|s| s.scan.identity.is_some()));
        let scan = setup_of(&event, project).unwrap().scan;
        assert_eq!(scan.identity.as_ref().map(|i| i.key.as_str()), Some("github.com/acme/shop"));
        assert_eq!(scan.repositories.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["services/api"]);
        assert_eq!(scan.file, None);

        // A checked-in file appears: the watcher rescans, no timer.
        std::fs::write(folder.path().join("t3.json"), r#"{"worktreeSubmodules": "none", "scripts": ["#).unwrap();
        let event = wait_event(&mut h, 10, "the broken file", |e| setup_of(e, project).is_some_and(|s| s.scan.file.is_some()));
        let file = setup_of(&event, project).unwrap().scan.file.unwrap();
        assert!(file.error.is_some(), "a broken file is reported");
        std::fs::write(folder.path().join("t3.json"), r#"{"worktreeSubmodules": "none"}"#).unwrap();
        let event = wait_event(&mut h, 10, "the fixed file", |e| setup_of(e, project).is_some_and(|s| s.scan.file.as_ref().is_some_and(|f| f.error.is_none())));
        let setup = setup_of(&event, project).unwrap();
        assert_eq!(setup.submodules(&ProjectDefaults::default()), Resolved { value: Submodules::Skip, layer: SettingLayer::File });

        // The project's own settings and the environment's defaults.
        let tracked = tempfile::tempdir().unwrap();
        let settings = ProjectSettings {
            grouping: Some(ProjectGrouping::Separate),
            auto_pull: Some(true),
            tracked_folders: vec![tracked.path().display().to_string()],
            ..Default::default()
        };
        workspace(&h, WorkspaceCommand::SetSetup { project, settings: Box::new(settings.clone()) }).unwrap();
        let event = wait_event(&mut h, 10, "the tracked folder", |e| setup_of(e, project).is_some_and(|s| s.scan.repositories.iter().any(|r| r.tracked)));
        let setup = setup_of(&event, project).unwrap();
        assert_eq!(setup.settings, settings);
        assert_eq!(setup.scan.repositories.iter().find(|r| r.tracked).unwrap().state, RepositoryState::Folder);
        let defaults = ProjectDefaults { submodules: Some(Submodules::TopLevel), ghq_layout: true, ..Default::default() };
        workspace(&h, WorkspaceCommand::SetDefaults { defaults: Box::new(defaults.clone()) }).unwrap();
        assert_eq!(wait_event(&mut h, 5, "the defaults", |e| matches!(e, Event::ProjectDefaults(_))), Event::ProjectDefaults(Box::new(defaults)));
        assert!(workspace(&h, WorkspaceCommand::SetSetup { project: ProjectId(1), settings: Box::default() }).is_err());
        h.engine.shutdown();
        project
    };
    // Kept on the host across a restart, in the snapshot.
    let mut h = Harness::open(data.path().to_owned());
    let snapshot = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap();
    assert!(snapshot.project_defaults.ghq_layout);
    let setup = snapshot.project_setup.iter().find(|(p, _)| *p == project).map(|(_, s)| s.clone()).unwrap();
    assert_eq!(setup.settings.grouping, Some(ProjectGrouping::Separate));
    // The environment's value beats the checked-in file's.
    wait_event(&mut h, 10, "the scan after the restart", |e| setup_of(e, project).is_some_and(|s| s.scan.file.is_some()));
    let snapshot = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap();
    let setup = snapshot.project_setup.iter().find(|(p, _)| *p == project).map(|(_, s)| s.clone()).unwrap();
    assert_eq!(setup.submodules(&snapshot.project_defaults).layer, SettingLayer::Environment);
    // Removing the project takes its settings.
    h.call(Command::RemoveProject { id: project });
    h.engine.shutdown();
    let h = Harness::open(data.path().to_owned());
    assert!(h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap().project_setup.is_empty());
}

#[test]
fn a_clean_default_branch_behind_its_upstream_is_pulled_when_asked() {
    let remote = tempfile::tempdir().unwrap();
    let seed = tempfile::tempdir().unwrap();
    init_repo(seed.path());
    git(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
    git(seed.path(), &["remote", "add", "origin", &remote.path().display().to_string()]);
    git(seed.path(), &["push", "-q", "origin", "main"]);
    let work = tempfile::tempdir().unwrap();
    let checkout = work.path().join("shop");
    git(work.path(), &["clone", "-q", &remote.path().display().to_string(), "shop"]);
    let mut h = Harness::new();
    let project = add_project(&h, &checkout);
    workspace(&h, WorkspaceCommand::SetDefaults { defaults: Box::new(ProjectDefaults { auto_pull: Some(true), ..Default::default() }) }).unwrap();
    wait_event(&mut h, 5, "the defaults", |e| matches!(e, Event::ProjectDefaults(_)));
    // Someone else pushes; a fetch brings it in.
    std::fs::write(seed.path().join("NEW.md"), "new\n").unwrap();
    git(seed.path(), &["add", "."]);
    git(seed.path(), &["commit", "-q", "-m", "more"]);
    git(seed.path(), &["push", "-q", "origin", "main"]);
    git(&checkout, &["fetch", "-q"]);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !checkout.join("NEW.md").exists() {
        assert!(Instant::now() < deadline, "the checkout was fast-forwarded");
        while let Ok(env) = h.events.try_recv() {
            h.apply(env.event);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = project;
}

#[test]
fn new_worktrees_start_from_the_remote_when_asked() {
    let remote = tempfile::tempdir().unwrap();
    let seed = tempfile::tempdir().unwrap();
    init_repo(seed.path());
    git(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
    git(seed.path(), &["remote", "add", "origin", &remote.path().display().to_string()]);
    git(seed.path(), &["push", "-q", "origin", "main"]);
    let work = tempfile::tempdir().unwrap();
    let checkout = work.path().join("shop");
    git(work.path(), &["clone", "-q", &remote.path().display().to_string(), "shop"]);
    std::fs::write(seed.path().join("NEW.md"), "new\n").unwrap();
    git(seed.path(), &["add", "."]);
    git(seed.path(), &["commit", "-q", "-m", "more"]);
    git(seed.path(), &["push", "-q", "origin", "main"]);
    git(&checkout, &["fetch", "-q"]);
    let mut h = Harness::new();
    let project = add_project(&h, &checkout);
    wait_event(&mut h, 10, "the scan", |e| setup_of(e, project).is_some_and(|s| s.scan.identity.is_some()));
    let settings = ProjectSettings { start_from_origin: Some(true), ..Default::default() };
    workspace(&h, WorkspaceCommand::SetSetup { project, settings: Box::new(settings) }).unwrap();
    wait_event(&mut h, 5, "the setting", |e| setup_of(e, project).is_some_and(|s| s.settings.start_from_origin == Some(true)));
    let Reply::Thread(thread) = h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: true }) else { panic!() };
    h.wait_for("the worktree", Duration::from_secs(20), |h| h.thread(thread).workspace.worktree.is_some() && h.thread(thread).status == ThreadStatus::Idle);
    let worktree = std::path::PathBuf::from(h.thread(thread).workspace.worktree.unwrap());
    assert!(worktree.join("NEW.md").exists(), "branched from origin/main, which has the new commit");
    assert!(!checkout.join("NEW.md").exists(), "the local main is behind");
}

#[test]
fn source_controls_old_switch_folds_into_start_worktrees_from_origin() {
    use crate::engine::source_control::{FILE, tests::v2_file};
    // Workspace & Git's switch, Source control's, and the one switch after.
    for (global, from_remote, merged) in [(false, false, false), (false, true, true), (true, false, true), (true, true, true)] {
        let data = tempfile::tempdir().unwrap();
        {
            let h = Harness::open(data.path().to_owned());
            let mut settings = h.settings.clone();
            settings.new_projects.start_from_origin = global;
            h.call(Command::UpdateSettings { settings: Box::new(settings) });
            h.engine.shutdown();
        }
        std::fs::write(data.path().join(FILE), v2_file(from_remote, 45)).unwrap();
        let h = Harness::open(data.path().to_owned());
        let case = format!("Workspace & Git {global}, Source control {from_remote}");
        assert_eq!(h.settings.new_projects.start_from_origin, merged, "{case}");
        let file = std::fs::read(data.path().join(FILE)).unwrap();
        assert_eq!(file[0], 3, "{case}: rewritten without the old switch");
        let Reply::Forge(ForgeReply::SourceControl(kept)) = h.call(Command::Forge(ForgeCommand::SourceControl)) else { panic!() };
        assert_eq!(kept.fetch_interval_secs, 45, "{case}: the rest is kept");
        // Folded once: turned off, it stays off across a restart.
        let mut settings = h.settings.clone();
        settings.new_projects.start_from_origin = false;
        h.call(Command::UpdateSettings { settings: Box::new(settings) });
        h.engine.shutdown();
        drop(h);
        let h = Harness::open(data.path().to_owned());
        assert!(!h.settings.new_projects.start_from_origin, "{case}");
        h.engine.shutdown();
    }
}

#[test]
fn a_projects_old_worktree_override_moves_to_its_setup() {
    let data = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    init_repo(folder.path());
    let project;
    {
        let h = Harness::open(data.path().to_owned());
        project = add_project(&h, folder.path());
        let overrides = ProjectWorktrees { start_from_origin: Some(false), branch_prefix: Some("team".into()), ..Default::default() };
        h.call(Command::Threads(ThreadsCommand::SetProjectWorktrees { project, overrides: Box::new(overrides) }));
        h.engine.shutdown();
    }
    let sub = Harness::open(data.path().to_owned()).engine.subscribe(0, 0).recv().unwrap();
    let snapshot = sub.snapshot.unwrap();
    let setup = snapshot.project_setup.iter().find(|(p, _)| *p == project).map(|(_, s)| s.settings.clone()).unwrap_or_default();
    assert_eq!(setup.start_from_origin, Some(false), "the project's own choice, now in Settings › Projects");
    let own = snapshot.threads_state.prefs.worktrees.project(Some(project));
    assert_eq!((own.start_from_origin, own.branch_prefix.as_deref()), (None, Some("team/")), "the rest of the overrides stay");
}

#[test]
fn a_clone_becomes_a_project_with_the_files_copied_from_another_machine() {
    let source = tempfile::tempdir().unwrap();
    init_repo(source.path());
    std::fs::write(source.path().join(".gitignore"), ".env\nnode_modules/\n").unwrap();
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "ignore"]);
    std::fs::write(source.path().join(".env"), "TOKEN=1\n").unwrap();
    std::fs::create_dir_all(source.path().join("node_modules/x")).unwrap();
    std::fs::write(source.path().join("node_modules/x/index.js"), "x").unwrap();
    let mut h = Harness::new();
    let origin = add_project(&h, source.path());
    // What goes along: the ignored files, not whole ignored folders.
    let Ok(Reply::Workspace(WorkspaceReply::IgnoredFiles(files))) = workspace(&h, WorkspaceCommand::IgnoredFiles { project: origin }) else { panic!() };
    assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec![".env"]);

    let parent = tempfile::tempdir().unwrap();
    let start = |h: &Harness, name: &str, source: String, files: Vec<CopiedFile>| {
        workspace(h, WorkspaceCommand::Clone { source, parent: parent.path().display().to_string(), name: name.into(), files })
    };
    let source_folder = source.path().display().to_string();
    let Ok(Reply::Workspace(WorkspaceReply::CloneStarted(clone))) = start(&h, "copy", source_folder.clone(), files) else { panic!("started") };
    let ended = |h: &mut Harness, clone: u64| -> CloneState {
        match wait_event(h, 30, "the clone", |e| matches!(e, Event::CloneProgress(s) if s.id == clone && s.phase.is_over())) {
            Event::CloneProgress(state) => *state,
            _ => unreachable!(),
        }
    };
    let ClonePhase::Done(id) = ended(&mut h, clone).phase else { panic!("cloned") };
    assert_ne!(id, origin);
    let dest = parent.path().join("copy");
    assert!(dest.join("README.md").is_file());
    assert_eq!(std::fs::read_to_string(dest.join(".env")).unwrap(), "TOKEN=1\n");
    assert!(start(&h, "copy", source_folder, Vec::new()).unwrap_err().contains("already"));
    assert!(workspace(&h, WorkspaceCommand::Clone { source: "  ".into(), parent: "/".into(), name: String::new(), files: Vec::new() }).is_err());
    // A clone that fails leaves nothing behind.
    let missing = parent.path().join("missing");
    std::fs::create_dir(&missing).unwrap();
    let Ok(Reply::Workspace(WorkspaceReply::CloneStarted(failing))) = start(&h, "nothing", missing.display().to_string(), Vec::new()) else { panic!("started") };
    let ClonePhase::Failed(err) = ended(&mut h, failing).phase else { panic!("failed") };
    assert!(err.starts_with("git clone failed"), "{err}");
    assert!(!parent.path().join("nothing").exists());
}

#[test]
fn an_imported_claude_session_is_forked_once_and_other_agents_get_a_handoff() {
    let (specs, launched) = std::sync::mpsc::channel::<SessionSpec>();
    let mut inner = fake_launcher();
    let launcher: Launcher = Box::new(move |kind, spec, events| {
        let _ = specs.send(spec.clone());
        inner(kind, spec, events)
    });
    let data = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let cwd = repo.path().display().to_string().replace('\\', "\\\\");
    let transcript = data.path().join("claude-session.jsonl");
    std::fs::write(
        &transcript,
        format!(
            "{{\"type\":\"user\",\"cwd\":\"{cwd}\",\"sessionId\":\"claude-1\",\"message\":{{\"role\":\"user\",\"content\":\"Add a dark mode\"}}}}\n\
             {{\"type\":\"assistant\",\"message\":{{\"model\":\"claude-opus-4\",\"content\":[{{\"type\":\"text\",\"text\":\"Added it.\"}}]}}}}\n"
        ),
    )
    .unwrap();
    let codex = data.path().join("rollout.jsonl");
    std::fs::write(
        &codex,
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-1\",\"cwd\":\"{cwd}\"}}}}\n\
             {{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"Write the docs\"}}]}}}}\n"
        ),
    )
    .unwrap();
    let mut h = Harness::open_with(data.path().to_owned(), launcher);
    let found = |source, file: &Path, id: &str| FoundSession {
        source,
        id: id.into(),
        file: file.display().to_string(),
        cwd: repo.path().display().to_string(),
        repo: repo.path().display().to_string(),
        title: "t".into(),
        ..Default::default()
    };
    let sessions = vec![found(SessionSource::Claude, &transcript, "claude-1"), found(SessionSource::Codex, &codex, "codex-1")];
    let Ok(Reply::Workspace(WorkspaceReply::ImportedThreads(threads))) = workspace(&h, WorkspaceCommand::ImportSessions { sessions: sessions.clone() }) else {
        panic!("imported")
    };
    assert_eq!(threads.len(), 2);
    // Importing again finds the same threads.
    let Ok(Reply::Workspace(WorkspaceReply::ImportedThreads(again))) = workspace(&h, WorkspaceCommand::ImportSessions { sessions }) else { panic!() };
    assert_eq!(again, threads);
    let (claude, codex) = (threads[0], threads[1]);
    h.wait("the threads", |h| h.thread(claude).turns == 1 && h.thread(codex).turns == 1);
    let snapshot = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap();
    assert_eq!(snapshot.projects.len(), 1, "the repository became a project");
    assert_eq!(h.thread(claude).project, Some(snapshot.projects[0].id));
    assert_eq!(h.thread(claude).session.as_deref(), Some("claude-1"));
    assert_eq!(h.thread(claude).config.model, "claude-opus-4");
    assert_eq!(h.thread(codex).config.provider, ProviderKind::Codex);
    assert_eq!(h.thread(codex).session, None);

    // The first turn forks the original session…
    h.send(claude, "Make it the default");
    let spec = launched.recv_timeout(Duration::from_secs(5)).expect("a session starts");
    assert_eq!(spec.resume.as_deref(), Some("claude-1"));
    assert!(spec.args.iter().any(|a| a == "--fork-session"), "{:?}", spec.args);
    h.wait("the turn", |h| h.thread(claude).turns == 2 && h.thread(claude).status == ThreadStatus::Idle);
    assert_eq!(h.thread(claude).session.as_deref(), Some("fake-session"), "the fork has its own id");
    // …and later sessions resume the fork as usual.
    h.call(Command::RestartSession { thread: claude });
    h.send(claude, "Again");
    let spec = launched.recv_timeout(Duration::from_secs(5)).expect("a session starts again");
    assert!(!spec.args.iter().any(|a| a == "--fork-session"), "{:?}", spec.args);
    h.wait("the second turn", |h| h.thread(claude).turns == 3 && h.thread(claude).status == ThreadStatus::Idle);

    // Codex's conversation is handed off in the first prompt.
    h.send(codex, "Continue");
    let spec = launched.recv_timeout(Duration::from_secs(5)).expect("codex starts");
    assert_eq!(spec.resume, None);
    h.wait("the codex turn", |h| h.thread(codex).turns == 2 && h.thread(codex).status == ThreadStatus::Idle);
    let echoed = h.texts(2).join("\n");
    assert!(echoed.contains("Write the docs"), "the handoff carries the conversation: {echoed}");
}

/// `gh` stood in for by a script: `repo create` records its arguments,
/// `repo clone` clones a local repository, `repo list` answers JSON.
#[cfg(unix)]
#[test]
fn create_and_clone_and_the_repository_picker_go_through_the_users_gh() {
    use std::os::unix::fs::PermissionsExt as _;
    let tools = tempfile::tempdir().unwrap();
    let upstream = tempfile::tempdir().unwrap();
    init_repo(upstream.path());
    let log = tools.path().join("calls.log");
    let gh = tools.path().join("gh");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> '{log}'\ncase \"$1 $2\" in\n  'repo create') echo \"https://github.com/$3\" ;;\n  'repo clone') git clone -q '{up}' \"$4\" ;;\n  'repo list') echo '[{{\"nameWithOwner\":\"me/shop\",\"description\":\"Store\",\"isPrivate\":true,\"url\":\"https://github.com/me/shop\",\"updatedAt\":\"2026-11-01T00:00:00Z\"}}]' ;;\n  *) echo \"unexpected $*\" >&2; exit 1 ;;\nesac\n",
        log = log.display(),
        up = upstream.path().display()
    );
    std::fs::write(&gh, script).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let h = Harness::new();
    let mut settings = Settings::default();
    settings.advanced.gh_binary = gh.display().to_string();
    h.call(Command::UpdateSettings { settings: Box::new(settings) });

    let listed = workspace(&h, WorkspaceCommand::RemoteRepos { forge: ForgeKind::GitHub, query: "sto".into() });
    let Ok(Reply::Workspace(WorkspaceReply::RemoteRepos(repos))) = listed else { panic!("{listed:?}") };
    assert_eq!(repos.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["me/shop"]);

    let parent = tempfile::tempdir().unwrap();
    let made = workspace(&h, WorkspaceCommand::CreateRepo {
        forge: ForgeKind::GitHub,
        name: "me/fresh".into(),
        public: false,
        parent: parent.path().display().to_string(),
    });
    let Ok(Reply::Project(_)) = made else { panic!("{made:?}") };
    assert!(parent.path().join("fresh/README.md").is_file(), "cloned through gh");
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(calls.contains("repo create me/fresh --private"), "private unless asked: {calls}");
    assert!(calls.contains(&format!("repo clone me/fresh {}", parent.path().join("fresh").display())), "{calls}");
}

#[test]
fn an_automations_runs_start_their_worktrees_from_its_base_branch() {
    let folder = tempfile::tempdir().unwrap();
    init_repo(folder.path());
    git(folder.path(), &["checkout", "-q", "-b", "release"]);
    std::fs::write(folder.path().join("RELEASE.md"), "only on release\n").unwrap();
    git(folder.path(), &["add", "."]);
    git(folder.path(), &["commit", "-q", "-m", "release"]);
    git(folder.path(), &["checkout", "-q", "main"]);
    let mut h = Harness::new();
    let project = add_project(&h, folder.path());
    let automation = |base: &str, target: RunTarget| AutomationSpec {
        name: "Release notes".into(),
        project: Some(project),
        target,
        prompt: "Write the release notes".into(),
        triggers: vec![Trigger::Interval { minutes: 60 }],
        base_branch: base.into(),
        ..Default::default()
    };
    let save = |h: &Harness, spec: AutomationSpec| h.engine.call(Command::Automation(AutomationCommand::Save { id: None, spec: Box::new(spec) })).recv().unwrap();
    // A base branch is for runs in a new worktree, and must be a branch name.
    assert!(save(&h, automation("release", RunTarget::Project)).unwrap_err().contains("new worktree"));
    assert!(save(&h, automation("bad name", RunTarget::Worktree)).unwrap_err().contains("isn't a branch name"));
    let Ok(Reply::Automation(AutomationReply::Saved(id))) = save(&h, automation(" release ", RunTarget::Worktree)) else { panic!() };
    let Reply::Automation(AutomationReply::Run(_)) = h.call(Command::Automation(AutomationCommand::RunNow { id })) else { panic!() };
    h.wait_for("the run's worktree", Duration::from_secs(20), |h| {
        h.threads.values().any(|t| t.title.starts_with("Release notes") && t.workspace.worktree.is_some() && t.status != ThreadStatus::Starting)
    });
    let thread = h.threads.values().find(|t| t.title.starts_with("Release notes")).unwrap().clone();
    let worktree = std::path::PathBuf::from(thread.workspace.worktree.unwrap());
    assert!(worktree.join("RELEASE.md").exists(), "made from release, not main");
    assert!(!folder.path().join("RELEASE.md").exists(), "the checkout stays on main");
}
