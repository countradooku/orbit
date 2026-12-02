//! Git actions on a thread's checkout against real repositories: commit of
//! chosen files on a new branch with push, branch switches, pull and sync,
//! init, file context, progress, and pull requests the agent opens.

use std::path::Path;
use std::process::Command as Process;
use std::time::Duration;

use orbit_proto::*;

use super::Harness;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Process::new("git").args(["-c", "safe.bareRepository=all"]).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn configure(dir: &Path) {
    git(dir, &["config", "user.email", "t@t"]);
    git(dir, &["config", "user.name", "t"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "core.autocrlf", "false"]);
}

/// A repository with `main` pushed to a bare `origin`.
fn repo_with_remote(root: &Path) -> std::path::PathBuf {
    let bare = root.join("origin.git");
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
    git(&work, &["init", "-q", "-b", "main"]);
    configure(&work);
    std::fs::write(work.join("README.md"), "one\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "init"]);
    git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);
    work
}

fn project_thread(h: &Harness, dir: &Path) -> (ProjectId, ThreadId) {
    let Reply::Project(project) = h.call(Command::AddProject { path: dir.display().to_string() }) else { panic!() };
    let Reply::Thread(id) = h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    (project, id)
}

fn git_call(h: &Harness, command: GitCommand) -> Result<Reply, String> {
    h.engine.call(Command::Git(command)).recv().unwrap()
}

#[test]
fn chosen_files_commit_on_a_new_branch_and_push_with_progress() {
    let tmp = tempfile::tempdir().unwrap();
    let work = repo_with_remote(tmp.path());
    let mut h = Harness::new();
    let (_, thread) = project_thread(&h, &work);
    std::fs::write(work.join("keep.txt"), "kept\n").unwrap();
    std::fs::write(work.join("later.txt"), "not yet\n").unwrap();
    std::fs::write(work.join("README.md"), "one\ntwo\n").unwrap();

    let Ok(Reply::Git(GitReply::Status(status))) = git_call(&h, GitCommand::Status { thread }) else { panic!() };
    assert_eq!(status.branch.as_deref(), Some("main"));
    let paths: Vec<&str> = status.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["README.md", "keep.txt", "later.txt"]);

    let commit = GitCommand::Commit {
        thread,
        message: "Keep the file".into(),
        paths: vec!["keep.txt".into(), "README.md".into()],
        branch: Some("orbit/keep".into()),
        push: true,
        expected: None,
    };
    assert_eq!(git_call(&h, commit), Ok(Reply::Text("origin/orbit/keep".into())));
    assert_eq!(git(&work, &["branch", "--show-current"]), "orbit/keep");
    assert_eq!(git(&work, &["show", "--name-only", "--format=%s", "HEAD"]), "Keep the file\n\nREADME.md\nkeep.txt");
    assert_eq!(git(&work, &["status", "--porcelain"]), "?? later.txt", "the unchosen file stays uncommitted");
    let bare = tmp.path().join("origin.git");
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/orbit/keep"]), git(&work, &["rev-parse", "HEAD"]));
    h.wait_for("the thread's branch", Duration::from_secs(5), |h| h.thread(thread).workspace.branch.as_deref() == Some("orbit/keep"));

    let Ok(Reply::Git(GitReply::Progress(Some(progress)))) = git_call(&h, GitCommand::Progress { thread }) else { panic!() };
    assert_eq!(progress.step, GitStep::Push);
    assert!(!progress.running() && progress.error.is_none(), "{progress:?}");
    assert!(progress.finished_ms >= progress.started_ms);

    // A bad branch name fails before anything changes, and says so.
    let bad = GitCommand::Commit { thread, message: "x".into(), paths: vec!["later.txt".into()], branch: Some("no..dots".into()), push: false, expected: None };
    let err = git_call(&h, bad).unwrap_err();
    assert!(err.contains("isn’t a valid branch name"), "{err}");
    let Ok(Reply::Git(GitReply::Progress(Some(progress)))) = git_call(&h, GitCommand::Progress { thread }) else { panic!() };
    assert_eq!(progress.error.as_deref(), Some(err.as_str()));
}

#[test]
fn a_failed_commit_on_a_new_branch_leaves_the_checkout_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let work = repo_with_remote(tmp.path());
    std::fs::write(work.join("new.txt"), "new\n").unwrap();
    let h = Harness::new();
    let (_, thread) = project_thread(&h, &work);
    // README.md hasn't changed, so there is nothing of it to commit.
    let commit =
        GitCommand::Commit { thread, message: "Nothing".into(), paths: vec!["README.md".into()], branch: Some("orbit/empty".into()), push: false, expected: None };
    assert!(git_call(&h, commit).is_err());
    assert_eq!(git(&work, &["branch", "--show-current"]), "main", "back on the branch it was on");
    assert_eq!(git(&work, &["branch", "--list", "orbit/empty"]), "", "the empty branch is gone");
    assert_eq!(git(&work, &["status", "--porcelain"]), "?? new.txt", "the changes stay");
}

#[test]
fn branches_switch_create_and_track_remote_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let work = repo_with_remote(tmp.path());
    // A branch that only exists on the remote.
    git(&work, &["switch", "-q", "-c", "remote-only"]);
    std::fs::write(work.join("r.txt"), "r\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "remote work"]);
    git(&work, &["push", "-q", "origin", "remote-only"]);
    git(&work, &["switch", "-q", "main"]);
    git(&work, &["branch", "-q", "-D", "remote-only"]);
    let mut h = Harness::new();
    let (_, thread) = project_thread(&h, &work);
    // A thread in the project folder remembers the branch it began on.
    h.wait("the starting branch", |h| h.thread(thread).workspace.branch.as_deref() == Some("main"));

    let Ok(Reply::Git(GitReply::Branches(list))) = git_call(&h, GitCommand::Branches { thread }) else { panic!() };
    assert_eq!(list[0].name, "main");
    assert!(list[0].current);
    assert!(list.iter().any(|b| b.name == "origin/remote-only" && b.remote));

    git_call(&h, GitCommand::Switch { thread, branch: "topic".into(), create: true, from: None }).unwrap();
    assert_eq!(git(&work, &["branch", "--show-current"]), "topic");
    h.wait_for("the thread's branch", Duration::from_secs(5), |h| h.thread(thread).workspace.branch.as_deref() == Some("topic"));

    git_call(&h, GitCommand::Switch { thread, branch: "origin/remote-only".into(), create: false, from: None }).unwrap();
    assert_eq!(git(&work, &["branch", "--show-current"]), "remote-only");
    assert_eq!(git(&work, &["rev-parse", "--abbrev-ref", "@{upstream}"]), "origin/remote-only");
    assert!(work.join("r.txt").exists());

    git_call(&h, GitCommand::Switch { thread, branch: "main".into(), create: false, from: None }).unwrap();
    assert_eq!(git(&work, &["branch", "--show-current"]), "main");
    let err = git_call(&h, GitCommand::Switch { thread, branch: "nope".into(), create: false, from: None }).unwrap_err();
    assert!(err.contains("no branch named nope"), "{err}");
}

#[test]
fn pull_fast_forwards_and_sync_rebases_then_pushes() {
    let tmp = tempfile::tempdir().unwrap();
    let work = repo_with_remote(tmp.path());
    let bare = tmp.path().join("origin.git");
    let other = tmp.path().join("other");
    git(tmp.path(), &["clone", "-q", bare.to_str().unwrap(), other.to_str().unwrap()]);
    configure(&other);
    std::fs::write(other.join("theirs.txt"), "theirs\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "theirs"]);
    git(&other, &["push", "-q"]);

    let h = Harness::new();
    let (_, thread) = project_thread(&h, &work);
    git_call(&h, GitCommand::Pull { thread }).unwrap();
    assert!(work.join("theirs.txt").exists(), "pulled");

    // Both sides move on: sync replays ours on theirs and pushes.
    std::fs::write(other.join("theirs2.txt"), "more\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "theirs 2"]);
    git(&other, &["push", "-q"]);
    std::fs::write(work.join("ours.txt"), "ours\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "ours"]);
    let pull = git_call(&h, GitCommand::Pull { thread }).unwrap_err();
    assert!(pull.contains("pull"), "a fast-forward-only pull refuses diverged branches: {pull}");
    assert_eq!(git_call(&h, GitCommand::Sync { thread, expected: None }), Ok(Reply::Text("origin/main".into())));
    assert_eq!(git(&bare, &["log", "--format=%s", "-3", "main"]), "ours\ntheirs 2\ntheirs");

    // Sync onto conflicting commits changes nothing, instead of stopping
    // mid-rebase.
    git(&other, &["pull", "-q", "--rebase"]);
    std::fs::write(other.join("README.md"), "theirs\n").unwrap();
    git(&other, &["commit", "-q", "-am", "their readme"]);
    git(&other, &["push", "-q"]);
    std::fs::write(work.join("README.md"), "ours\n").unwrap();
    git(&work, &["commit", "-q", "-am", "our readme"]);
    let head = git(&work, &["rev-parse", "HEAD"]);
    let err = git_call(&h, GitCommand::Sync { thread, expected: None }).unwrap_err();
    assert!(err.contains("conflict"), "{err}");
    assert_eq!(git(&work, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&work, &["branch", "--show-current"]), "main", "not left mid-rebase");
    assert_eq!(git(&work, &["status", "--porcelain"]), "");
    git(&work, &["reset", "-q", "--hard", "origin/main"]);

    // Publish a branch the remote doesn't have yet.
    git(&work, &["switch", "-q", "-c", "fresh"]);
    assert!(git_call(&h, GitCommand::Pull { thread }).unwrap_err().contains("publish it first"));
    assert_eq!(git_call(&h, GitCommand::Publish { thread, expected: None }), Ok(Reply::Text("origin/fresh".into())));
    assert_eq!(git(&work, &["rev-parse", "--abbrev-ref", "@{upstream}"]), "origin/fresh");
}

#[test]
fn init_turns_a_folder_into_a_repository() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("notes.txt"), "hello\n").unwrap();
    let h = Harness::new();
    let (project, thread) = project_thread(&h, folder.path());
    // Commits need an identity; the test machine may have none.
    let env = [("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@t"), ("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@t")];
    for (k, v) in env {
        // SAFETY: set before the engine runs git; these tests only add.
        unsafe { std::env::set_var(k, v) };
    }
    git_call(&h, GitCommand::Init { project }).unwrap();
    assert!(folder.path().join(".git").is_dir());
    assert_eq!(git(folder.path(), &["log", "--format=%s"]), "Initial commit");
    assert_eq!(git(folder.path(), &["ls-files"]), "notes.txt");
    // The project folder's thread shows how it went on its pill.
    let Ok(Reply::Git(GitReply::Progress(Some(progress)))) = git_call(&h, GitCommand::Progress { thread }) else { panic!() };
    assert_eq!((progress.step, progress.running(), progress.error.as_deref()), (GitStep::Init, false, None));
    let err = git_call(&h, GitCommand::Init { project }).unwrap_err();
    assert!(err.contains("already a git repository"), "{err}");
}

#[test]
fn file_context_shows_the_whole_file_around_a_change() {
    let tmp = tempfile::tempdir().unwrap();
    let work = repo_with_remote(tmp.path());
    let lines: String = (1..=40).map(|n| format!("line {n}\n")).collect();
    std::fs::write(work.join("long.txt"), &lines).unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "long"]);
    std::fs::write(work.join("long.txt"), lines.replace("line 20\n", "line twenty\n")).unwrap();
    let h = Harness::new();
    let (_, thread) = project_thread(&h, &work);
    let Reply::Diff(short) = h.call(Command::Diff { thread, scope: DiffScope::Uncommitted }) else { panic!() };
    assert!(!short.contains("line 1\n"), "the review's patch has three lines of context");
    let full = GitCommand::FileContext { thread, scope: DiffScope::Uncommitted, path: "long.txt".into(), context: 100_000 };
    let Ok(Reply::Diff(patch)) = git_call(&h, full) else { panic!() };
    let files = diff::parse(&patch);
    assert_eq!(files.len(), 1);
    assert!(patch.contains(" line 1\n") && patch.contains(" line 40\n"), "{patch}");
    assert_eq!((files[0].additions, files[0].deletions), (1, 1));
}

#[test]
fn a_pull_request_the_agent_opens_is_linked_to_its_thread() {
    let mut h = Harness::new();
    let thread = h.new_thread();
    h.send(thread, "open-pr https://github.com/acme/widgets/pull/12");
    h.wait_for("the link", Duration::from_secs(5), |h| !h.thread(thread).links.is_empty());
    let links = h.thread(thread).links;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].url, "https://github.com/acme/widgets/pull/12");
    assert_eq!((links[0].key.as_str(), links[0].kind, links[0].manual), ("#12", LinkKind::PullRequest, false));

    // Unlinking by hand removes it.
    let Reply::Forge(ForgeReply::Links(states)) =
        h.call(Command::Forge(ForgeCommand::Unlink { thread, url: links[0].url.clone() }))
    else {
        panic!()
    };
    assert!(states.is_empty());
    h.wait("the unlink", |h| h.thread(thread).links.is_empty());
}

#[test]
fn a_confirmed_branch_that_is_no_longer_checked_out_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let work = repo_with_remote(tmp.path());
    let bare = tmp.path().join("origin.git");
    let h = Harness::new();
    let (_, thread) = project_thread(&h, &work);
    // The dialog showed `main`; the checkout moved to `other` since.
    git(&work, &["switch", "-q", "-c", "other"]);
    git(&work, &["push", "-q", "-u", "origin", "other"]);
    std::fs::write(work.join("new.txt"), "new\n").unwrap();
    let commit = GitCommand::Commit {
        thread,
        message: "On main".into(),
        paths: vec![],
        branch: None,
        push: true,
        expected: Some("main".into()),
    };
    let err = git_call(&h, commit).unwrap_err();
    assert!(err.contains("main is no longer checked out"), "{err}");
    assert_eq!(git(&work, &["log", "--format=%s", "-1"]), "init", "nothing committed");
    assert_eq!(git(&work, &["status", "--porcelain"]), "?? new.txt");
    let err = git_call(&h, GitCommand::Sync { thread, expected: Some("main".into()) }).unwrap_err();
    assert!(err.contains("nothing was changed"), "{err}");
    let err = git_call(&h, GitCommand::Publish { thread, expected: Some("main".into()) }).unwrap_err();
    assert!(err.contains("nothing was changed"), "{err}");
    assert_eq!(git(&bare, &["log", "--format=%s", "-1", "other"]), "init");
    // On the branch it expects, the same commit goes through.
    let commit = GitCommand::Commit {
        thread,
        message: "On other".into(),
        paths: vec![],
        branch: None,
        push: true,
        expected: Some("other".into()),
    };
    assert_eq!(git_call(&h, commit), Ok(Reply::Text("origin/other".into())));
    assert_eq!(git(&bare, &["log", "--format=%s", "-1", "other"]), "On other");
}

#[test]
fn a_named_branch_is_pushed_by_name_not_whatever_is_checked_out() {
    let tmp = tempfile::tempdir().unwrap();
    let work = repo_with_remote(tmp.path());
    let bare = tmp.path().join("origin.git");
    std::fs::write(work.join("main.txt"), "main\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "on main"]);
    // The checkout moves to `other`, with a commit of its own.
    git(&work, &["switch", "-q", "-c", "other"]);
    git(&work, &["push", "-q", "-u", "origin", "other"]);
    std::fs::write(work.join("other.txt"), "other\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "on other"]);

    let client = crate::git::Git::new(crate::git::GitConfig::new(tmp.path().join("data")));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let pushed = runtime.block_on(client.push_branch_with(&work, Some("main"), &mut |_| {})).unwrap();
    assert_eq!((pushed.remote.as_str(), pushed.branch.as_str()), ("origin", "main"));
    assert_eq!(git(&bare, &["log", "--format=%s", "-1", "main"]), "on main");
    assert_eq!(git(&bare, &["log", "--format=%s", "-1", "other"]), "on main", "the checked-out branch stays unpushed");
}

#[test]
fn committing_on_a_new_branch_waits_for_a_thread_working_in_the_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let work = repo_with_remote(tmp.path());
    let mut h = Harness::new();
    let (project, thread) = project_thread(&h, &work);
    let Reply::Thread(busy) = h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    h.send(busy, "slow");
    h.wait("running", |h| h.thread(busy).status == ThreadStatus::Running);
    std::fs::write(work.join("new.txt"), "new\n").unwrap();
    let commit = GitCommand::Commit {
        thread,
        message: "Branch it".into(),
        paths: vec![],
        branch: Some("orbit/new".into()),
        push: false,
        expected: Some("main".into()),
    };
    let err = git_call(&h, commit.clone()).unwrap_err();
    assert!(err.contains("is working in this checkout"), "{err}");
    assert_eq!(git(&work, &["branch", "--show-current"]), "main");
    h.call(Command::Interrupt { thread: busy });
    h.wait("stopped", |h| !h.thread(busy).status.is_busy());
    std::thread::sleep(Duration::from_millis(100));
    git_call(&h, commit).unwrap();
    assert_eq!(git(&work, &["branch", "--show-current"]), "orbit/new");
}
