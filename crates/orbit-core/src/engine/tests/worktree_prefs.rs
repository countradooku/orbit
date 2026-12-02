//! Worktree preferences against real repositories: per-project overrides
//! (branch naming, cleanup), what keeps a worktree from cleanup, sparse
//! checkouts and submodules, checked-in layout commands and their approval,
//! multi-repo thread folders, agents below Full access, inactivity and
//! pull requests, and branch switches in a shared checkout.

use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_proto::*;

use super::{Harness, git, scripted_launcher, titles};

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

fn threads(h: &Harness, command: ThreadsCommand) -> Result<Reply, String> {
    h.engine.call(Command::Threads(command)).recv().unwrap()
}

fn set_prefs(h: &Harness, edit: impl FnOnce(&mut ThreadPrefs)) {
    let Ok(Reply::Threads(state)) = threads(h, ThreadsCommand::State) else { panic!() };
    let mut prefs = state.prefs;
    edit(&mut prefs);
    threads(h, ThreadsCommand::SetPrefs(Box::new(prefs))).unwrap();
}

fn new_worktree(h: &mut Harness, project: ProjectId) -> (ThreadId, PathBuf) {
    let id = match h.call(Command::CreateThreadAt { project, config: ThreadConfig::default(), place: ThreadPlace::NewWorktree { base: None } }) {
        Reply::Thread(id) => id,
        other => panic!("{other:?}"),
    };
    h.wait_for("the worktree", SLOW, |h| h.thread(id).workspace.worktree.is_some() && h.thread(id).status == ThreadStatus::Idle);
    (id, PathBuf::from(h.thread(id).workspace.worktree.clone().unwrap()))
}

fn policies(h: &mut Harness, policy: WorktreeCleanup) {
    let mut settings = h.settings.clone();
    settings.maintenance.worktrees = policy.clone();
    h.call(Command::UpdateSettings { settings: Box::new(settings) });
    h.wait("settings", |h| h.settings.maintenance.worktrees == policy);
}

fn off() -> WorktreeCleanup {
    WorktreeCleanup { inactive_days: 0, after_settle: false, after_merge: false, unchanged_settled: false, with_thread: false }
}

fn cleanup(h: &Harness) -> WorktreeCleanupReport {
    match h.call(Command::Maintenance(MaintenanceCommand::CleanWorktrees { dry_run: true })) {
        Reply::WorktreeCleanup(report) => *report,
        other => panic!("{other:?}"),
    }
}

fn settle(h: &mut Harness, id: ThreadId) {
    h.call(Command::UpdateThread { id, patch: ThreadPatch { settled: Some(true), ..Default::default() } });
    h.wait("settled", |h| h.thread(id).settled_ms.is_some());
}

#[test]
fn a_model_named_branch_takes_the_projects_prefix_in_a_real_worktree() {
    let specs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::open_with(dir.path().join("data"), scripted_launcher(titles, specs));
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let project = add_project(&h, &repo);
    let overrides = ProjectWorktrees { branch_naming: Some(BranchNaming::Model), branch_prefix: Some("team".into()), ..Default::default() };
    threads(&h, ThreadsCommand::SetProjectWorktrees { project, overrides: Box::new(overrides) }).unwrap();
    let (id, worktree) = new_worktree(&mut h, project);
    assert!(h.thread(id).workspace.branch.as_deref().is_some_and(|b| b.starts_with("team/")), "{:?}", h.thread(id).workspace.branch);
    h.send(id, "the login form throws on submit");
    h.wait_for("the branch named for the task", SLOW, |h| h.thread(id).workspace.branch.as_deref() == Some("team/fix-the-login-bug"));
    let head = std::fs::read_to_string(worktree.join(".git")).unwrap();
    assert!(head.contains("gitdir"));
    let out = std::process::Command::new("git").args(["branch", "--show-current"]).current_dir(&worktree).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "team/fix-the-login-bug");
}

#[test]
fn a_project_can_turn_cleanup_off_or_use_its_own_rules() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let project = add_project(&h, dir.path());
    policies(&mut h, WorktreeCleanup { after_settle: true, ..off() });
    let (id, path) = new_worktree(&mut h, project);
    // Its project keeps every worktree: settling takes nothing.
    threads(&h, ThreadsCommand::SetProjectWorktrees { project, overrides: Box::new(ProjectWorktrees { cleanup: CleanupOverride::Off, ..Default::default() }) }).unwrap();
    settle(&mut h, id);
    assert!(cleanup(&h).worktrees.is_empty(), "Off keeps it");
    // Its own rules: archived threads only.
    let custom = CleanupOverride::Custom(WorktreeCleanup { with_thread: true, ..off() });
    threads(&h, ThreadsCommand::SetProjectWorktrees { project, overrides: Box::new(ProjectWorktrees { cleanup: custom, ..Default::default() }) }).unwrap();
    assert!(cleanup(&h).worktrees.is_empty(), "settled is not one of its rules");
    h.call(Command::UpdateThread { id, patch: ThreadPatch { archived: Some(true), ..Default::default() } });
    h.wait("archived", |h| h.thread(id).archived);
    // Archiving lets it go under the project's own rule.
    let deadline = std::time::Instant::now() + SLOW;
    while path.exists() {
        assert!(std::time::Instant::now() < deadline, "the archived thread's worktree stayed");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn what_counts_as_local_changes_and_how_long_settled_worktrees_wait() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    std::fs::write(dir.path().join(".gitignore"), ".env\nnode_modules/\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "ignore"]);
    let project = add_project(&h, dir.path());
    // Settled while nothing cleans up; the rule is switched on to look.
    policies(&mut h, off());
    let (id, worktree) = new_worktree(&mut h, project);
    settle(&mut h, id);
    std::fs::write(worktree.join(".env"), "SECRET=1\n").unwrap();
    std::fs::create_dir_all(worktree.join("node_modules/x")).unwrap();
    std::fs::write(worktree.join("node_modules/x/i.js"), "").unwrap();
    policies(&mut h, WorktreeCleanup { after_settle: true, ..off() });
    // Uncommitted changes: an ignored .env doesn't count.
    assert_eq!(cleanup(&h).worktrees.len(), 1);
    set_prefs(&h, |p| p.worktrees.keep = KeepWorktrees::AnyLocalFiles);
    assert!(cleanup(&h).worktrees.is_empty(), "Any local files keeps a worktree with a .env");
    std::fs::remove_file(worktree.join(".env")).unwrap();
    assert_eq!(cleanup(&h).worktrees.len(), 1, "node_modules alone never keeps one");
    // An untracked file is a local change, but not an edited tracked one.
    std::fs::write(worktree.join("draft.txt"), "x").unwrap();
    assert!(cleanup(&h).worktrees.is_empty());
    set_prefs(&h, |p| p.worktrees.keep = KeepWorktrees::EditedTracked);
    assert_eq!(cleanup(&h).worktrees.len(), 1);
    std::fs::write(worktree.join("README.md"), "edited\n").unwrap();
    assert!(cleanup(&h).worktrees.is_empty(), "an edited tracked file keeps it");
    std::fs::write(worktree.join("README.md"), "hi\n").unwrap();
    // Days after settlement.
    set_prefs(&h, |p| p.worktrees.settled_after_days = 3);
    assert!(cleanup(&h).worktrees.is_empty(), "settled today, three days to go");
}

#[test]
fn sparse_patterns_and_submodules_shape_a_new_worktree() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let (repo, sub) = (dir.path().join("repo"), dir.path().join("sub"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&sub).unwrap();
    init_repo(&sub);
    init_repo(&repo);
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("docs/a.md"), "a\n").unwrap();
    std::fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
    git(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", sub.to_str().unwrap(), "lib"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "more"]);
    let project = add_project(&h, &repo);

    let (_, full) = new_worktree(&mut h, project);
    assert!(full.join("lib/README.md").exists(), "submodules check out recursively by default");
    assert!(full.join("src/main.rs").exists());

    let overrides = ProjectWorktrees {
        submodules: Some(Submodules::Skip),
        sparse: vec!["/docs/".into(), "/README.md".into()],
        ..Default::default()
    };
    threads(&h, ThreadsCommand::SetProjectWorktrees { project, overrides: Box::new(overrides) }).unwrap();
    let (_, sparse) = new_worktree(&mut h, project);
    assert!(sparse.join("docs/a.md").exists());
    assert!(sparse.join("README.md").exists());
    assert!(!sparse.join("src").exists(), "outside the sparse patterns");
    assert!(!sparse.join("lib/README.md").exists(), "submodules skipped");
}

#[test]
fn a_checked_in_layout_command_runs_only_once_approved() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let command = r#"git worktree add -b "$ORBIT_WORKTREE_BRANCH" "$ORBIT_WORKTREE_PROJECT_PATH" HEAD && touch "$ORBIT_WORKTREE_ROOT/made-by-layout""#;
    std::fs::write(dir.path().join("orbit.toml"), format!("[worktree_layout]\ncreate = '{command}'\n")).unwrap();
    let project = add_project(&h, dir.path());
    let refused = h
        .engine
        .call(Command::CreateThreadAt { project, config: ThreadConfig::default(), place: ThreadPlace::NewWorktree { base: None } })
        .recv()
        .unwrap()
        .unwrap_err();
    assert!(refused.contains(LAYOUT_NOT_APPROVED), "{refused}");
    // Approving other text approves nothing.
    threads(&h, ThreadsCommand::ApproveLayout { project, kind: LayoutKind::Create, command: "echo hi".into(), approve: true }).unwrap();
    assert!(h.engine.call(Command::CreateThreadAt { project, config: ThreadConfig::default(), place: ThreadPlace::NewWorktree { base: None } }).recv().unwrap().is_err());
    threads(&h, ThreadsCommand::ApproveLayout { project, kind: LayoutKind::Create, command: command.into(), approve: true }).unwrap();
    let (_, worktree) = new_worktree(&mut h, project);
    assert!(worktree.join("README.md").exists());
    assert!(worktree.parent().unwrap().join("made-by-layout").exists(), "the command made it");
    // Revoked: asked again.
    threads(&h, ThreadsCommand::ApproveLayout { project, kind: LayoutKind::Create, command: command.into(), approve: false }).unwrap();
    assert!(h.engine.call(Command::CreateThreadAt { project, config: ThreadConfig::default(), place: ThreadPlace::NewWorktree { base: None } }).recv().unwrap().is_err());
}

#[test]
fn a_folder_of_repositories_gets_a_thread_folder_with_the_chosen_ones() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    for name in ["api", "web"] {
        let repo = dir.path().join(name);
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
    }
    std::fs::write(dir.path().join("NOTES.md"), "shared\n").unwrap();
    let project = add_project(&h, dir.path());
    threads(&h, ThreadsCommand::SetProjectWorktrees { project, overrides: Box::new(ProjectWorktrees { repos: Some(vec!["api".into()]), ..Default::default() }) }).unwrap();
    let (id, folder) = new_worktree(&mut h, project);
    let branch = h.thread(id).workspace.branch.clone().unwrap();
    assert!(folder.join("api/.git").is_file(), "api is a worktree of its own");
    let out = std::process::Command::new("git").args(["branch", "--show-current"]).current_dir(folder.join("api")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), branch);
    #[cfg(unix)]
    {
        assert!(folder.join("web").is_symlink(), "an unchosen repository is shared");
        assert!(folder.join("NOTES.md").is_symlink());
    }
    // Deleting the thread with its worktree removes the folder and the
    // repository's worktree, never the shared files.
    h.call(Command::DeleteThreadWith { id, worktree: true });
    let deadline = std::time::Instant::now() + SLOW;
    while folder.exists() {
        assert!(std::time::Instant::now() < deadline, "the thread folder stayed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(dir.path().join("NOTES.md").exists() && dir.path().join("web/README.md").exists());
}

#[test]
fn a_repository_with_no_commits_is_left_out_of_a_thread_folder() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let api = dir.path().join("api");
    std::fs::create_dir_all(&api).unwrap();
    init_repo(&api);
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    git(&empty, &["init", "-q", "-b", "main"]);
    let project = add_project(&h, dir.path());
    let Ok(Reply::Git(GitReply::ProjectWorktree(info))) = h.engine.call(Command::Git(GitCommand::ProjectWorktree { project })).recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(info.repos.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), vec!["api"], "the checklist leaves it out");
    // Chosen by default all the same: the others still get their worktree.
    let (_, folder) = new_worktree(&mut h, project);
    assert!(folder.join("api/.git").is_file(), "api is a worktree of its own");
    assert!(!folder.join("empty/.git").is_file(), "the empty repository is not");
}

#[test]
fn an_agent_below_full_access_gets_a_worktree_without_the_projects_scripts() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let project = add_project(&h, dir.path());
    let mut record = h_project(&h, project);
    record.scripts.setup = Some("touch setup-ran".into());
    h.call(Command::UpdateProject { project: record });
    check_refused(&mut h, project);
}

fn h_project(h: &Harness, project: ProjectId) -> Project {
    let snapshot = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap();
    snapshot.projects.into_iter().find(|p| p.id == project).unwrap()
}

fn check_refused(h: &mut Harness, project: ProjectId) {
    let parent = h.new_thread();
    let start = ThreadStart { project: Some(project), config: ThreadConfig::default(), worktree: true, parent: Some(parent), title: "child".into(), prompt: None };
    let Reply::Thread(child) = h.call(Command::StartThread(start)) else { panic!() };
    h.wait_for("the child's worktree", SLOW, |h| h.thread(child).workspace.worktree.is_some() && h.thread(child).status == ThreadStatus::Idle);
    let worktree = PathBuf::from(h.thread(child).workspace.worktree.clone().unwrap());
    std::thread::sleep(Duration::from_millis(300));
    assert!(!worktree.join("setup-ran").exists(), "no setup for an agent below Full access");
    let Ok(Reply::Threads(state)) = threads(h, ThreadsCommand::State) else { panic!() };
    assert!(state.meta(child).is_some_and(|m| m.scripts_refused));
}

#[test]
fn a_shared_checkout_keeps_its_branch_while_another_thread_works_in_it() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    git(dir.path(), &["branch", "other"]);
    let project = add_project(&h, dir.path());
    let new = |h: &Harness| match h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false }) {
        Reply::Thread(id) => id,
        other => panic!("{other:?}"),
    };
    let (busy, idle) = (new(&h), new(&h));
    h.send(busy, "slow");
    h.wait("running", |h| h.thread(busy).status == ThreadStatus::Running);
    let switch = |h: &Harness| h.engine.call(Command::Git(GitCommand::Switch { thread: idle, branch: "other".into(), create: false, from: None })).recv().unwrap();
    let refused = switch(&h).unwrap_err();
    assert!(refused.contains("is working in this checkout"), "{refused}");
    h.call(Command::Interrupt { thread: busy });
    h.wait("stopped", |h| !h.thread(busy).status.is_busy());
    std::thread::sleep(Duration::from_millis(100));
    switch(&h).unwrap();
}

#[test]
fn inactivity_leaves_a_thread_with_a_pull_request_until_it_merges() {
    let dir = tempfile::tempdir().unwrap();
    let id;
    {
        let h = Harness::open(dir.path().to_owned());
        id = h.new_thread();
        h.engine.shutdown();
    }
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let store = crate::store::Store::open(dir.path()).unwrap();
        let (agent_tx, _a) = crossfire::mpsc::unbounded_async();
        let (internal_tx, _i) = crossfire::mpsc::unbounded_async();
        let (term_tx, _t) = crossfire::mpsc::bounded_blocking_async(crate::terminal::OUTPUT_CAPACITY);
        let (exit_tx, _e) = crossfire::mpsc::unbounded_async();
        let mut o = crate::engine::orchestrator::Orchestrator::new(store, agent_tx, internal_tx, super::fake_launcher(), term_tx, exit_tx);
        o.update_thread(id, |t| {
            t.links.push(ThreadLink { kind: LinkKind::PullRequest, url: "https://github.com/o/r/pull/1".into(), key: "#1".into(), title: "PR".into(), manual: true })
        });
        let later = now_ms() + 30 * 86_400_000;
        assert!(o.auto_settle_sweep(later).is_empty(), "kept while it has a pull request");
        o.settle_after_pull_request(id, true);
        assert!(o.store.thread(id).unwrap().settled_ms.is_some(), "its merge still settles it");
        // Off: inactivity settles it like any other.
        o.patch_thread(id, ThreadPatch { settled: Some(false), ..Default::default() }).unwrap();
        let prefs = ThreadPrefs { keep_with_pull_request: false, ..Default::default() };
        o.threads_command(ThreadsCommand::SetPrefs(Box::new(prefs))).unwrap();
        assert_eq!(o.auto_settle_sweep(later), vec![id]);
    });
}
