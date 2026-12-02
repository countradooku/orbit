//! The review's diffs end to end: the commit scope, hiding whitespace,
//! nested repositories as their own scopes (diff, restore all-or-nothing,
//! undo) and turns that leave out what a merge brought in.

use std::path::Path;
use std::time::Duration;

use orbit_proto::*;

use super::{Harness, git};

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "t@t"]);
    git(dir, &["config", "user.name", "t"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("README.md"), "hi\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

fn commit_all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

fn project_thread(h: &mut Harness, dir: &Path) -> ThreadId {
    let Reply::Project(project) = h.call(Command::AddProject { path: dir.display().to_string() }) else { panic!() };
    let Reply::Thread(id) = h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    id
}

fn review(h: &Harness, request: DiffRequest) -> ReviewDiff {
    match h.call(Command::Review(Box::new(ReviewCommand::Diff(request)))) {
        Reply::Review(reply) => match *reply {
            ReviewReply::Diff(diff) => diff,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

fn paths(patch: &str) -> Vec<String> {
    let mut paths: Vec<String> = diff::parse(patch).iter().map(|f| f.path().to_owned()).collect();
    paths.sort();
    paths
}

/// Runs one turn and waits for its checkpoint.
fn turn(h: &mut Harness, id: ThreadId, prompt: &str, n: u32) {
    h.send(id, prompt);
    let git = Duration::from_secs(20);
    h.wait_for("turn", git, |h| h.thread(id).turns == n && h.thread(id).status == ThreadStatus::Idle);
    h.wait_for("checkpoint", git, |h| {
        h.items.values().filter(|i| matches!(&i.body, ItemBody::TurnEnd(s) if s.checkpoint.is_some())).count() == n as usize
    });
}

#[test]
fn one_commit_against_its_first_parent_and_the_branch_commits() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    git(repo.path(), &["checkout", "-qb", "topic"]);
    std::fs::write(repo.path().join("one.txt"), "one\n").unwrap();
    commit_all(repo.path(), "Add one");
    std::fs::write(repo.path().join("two.txt"), "two\n").unwrap();
    commit_all(repo.path(), "Add two");
    // A merge: its diff is against its first parent, so only what the
    // merged branch brought.
    git(repo.path(), &["checkout", "-qb", "side", "main"]);
    std::fs::write(repo.path().join("side.txt"), "side\n").unwrap();
    commit_all(repo.path(), "Side work");
    git(repo.path(), &["checkout", "-q", "topic"]);
    git(repo.path(), &["merge", "-q", "--no-ff", "-m", "Merge side", "side"]);

    let mut h = Harness::new();
    let id = project_thread(&mut h, repo.path());
    let Reply::Review(reply) =
        h.call(Command::Review(Box::new(ReviewCommand::Commits { thread: id, base: Some("main".into()), limit: 0 })))
    else {
        panic!()
    };
    let ReviewReply::Commits(list) = *reply else { panic!() };
    let subjects: Vec<&str> = list.commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects[0], "Merge side");
    let mut rest = subjects[1..].to_vec();
    rest.sort();
    assert_eq!(rest, vec!["Add one", "Add two", "Side work"]);
    assert!(list.commits[0].merge && !list.commits[1].merge && !list.truncated);

    let sha = |s: &str| list.commits.iter().find(|c| c.subject == s).unwrap().sha.clone();
    let two = review(&h, DiffRequest::new(id, DiffScope::Commit(sha("Add two"))));
    assert_eq!(paths(&two.patch), vec!["two.txt"]);
    let merge = review(&h, DiffRequest::new(id, DiffScope::Commit(sha("Merge side"))));
    assert_eq!(paths(&merge.patch), vec!["side.txt"], "a merge shows what it brought onto its first parent");
    // A short id and a root commit work too.
    let Reply::Diff(short) = h.call(Command::Diff { thread: id, scope: DiffScope::Commit(sha("Add one")[..8].to_owned()) }) else {
        panic!()
    };
    assert_eq!(paths(&short), vec!["one.txt"]);
    let root = std::process::Command::new("git").args(["rev-list", "--max-parents=0", "HEAD"]).current_dir(repo.path()).output().unwrap();
    let root = String::from_utf8_lossy(&root.stdout).trim().to_owned();
    assert_eq!(paths(&review(&h, DiffRequest::new(id, DiffScope::Commit(root))).patch), vec!["README.md"]);

    let err = h.engine.call(Command::Diff { thread: id, scope: DiffScope::Commit("no-such-commit".into()) }).recv().unwrap();
    assert!(err.unwrap_err().contains("not a commit"));
    let limited =
        h.call(Command::Review(Box::new(ReviewCommand::Commits { thread: id, base: Some("main".into()), limit: 2 })));
    let Reply::Review(reply) = limited else { panic!() };
    let ReviewReply::Commits(list) = *reply else { panic!() };
    assert_eq!((list.commits.len(), list.truncated), (2, true));
}

#[test]
fn whitespace_only_changes_can_be_hidden() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    std::fs::write(repo.path().join("code.rs"), "fn a() {\n    b();\n}\n").unwrap();
    std::fs::write(repo.path().join("real.rs"), "x\n").unwrap();
    commit_all(repo.path(), "code");
    std::fs::write(repo.path().join("code.rs"), "fn a() {\n        b();  \n}\n").unwrap();
    std::fs::write(repo.path().join("real.rs"), "y\n").unwrap();

    let mut h = Harness::new();
    let id = project_thread(&mut h, repo.path());
    let all = review(&h, DiffRequest::new(id, DiffScope::Uncommitted));
    assert_eq!(paths(&all.patch), vec!["code.rs", "real.rs"]);
    assert!(!all.truncated && all.repos.is_empty() && all.left_out.is_empty());
    let mut request = DiffRequest::new(id, DiffScope::Uncommitted);
    request.ignore_whitespace = true;
    let trimmed = review(&h, request);
    assert_eq!(paths(&trimmed.patch), vec!["real.rs"], "{}", trimmed.patch);

    // Expanding a file's context honours the option too.
    let context = |ws: bool| {
        let Reply::Diff(patch) = h.call(Command::Review(Box::new(ReviewCommand::FileContext {
            thread: id,
            scope: DiffScope::Uncommitted,
            repo: String::new(),
            path: "code.rs".into(),
            context: 100,
            ignore_whitespace: ws,
        }))) else {
            panic!()
        };
        patch
    };
    assert!(context(false).contains("+        b();"));
    assert!(context(true).is_empty());
}

#[test]
fn nested_repositories_are_their_own_scopes() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let inner = repo.path().join("libs").join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    init_repo(&inner);

    let mut h = Harness::new();
    let id = project_thread(&mut h, repo.path());
    turn(&mut h, id, "write-in libs/inner", 1);

    let outer = review(&h, DiffRequest::new(id, DiffScope::Turn(1)));
    assert!(paths(&outer.patch).is_empty(), "the nested repository is not part of the workspace's own diff: {}", outer.patch);
    assert_eq!(outer.repos, vec!["libs/inner".to_owned()]);
    let mut request = DiffRequest::new(id, DiffScope::Turn(1));
    request.repo = "libs/inner".into();
    let nested = review(&h, request.clone());
    assert_eq!(paths(&nested.patch), vec!["written-by-agent.txt"]);
    request.scope = DiffScope::Thread;
    assert_eq!(paths(&review(&h, request.clone()).patch), vec!["written-by-agent.txt"]);
    request.scope = DiffScope::Uncommitted;
    assert_eq!(paths(&review(&h, request).patch), vec!["written-by-agent.txt"]);

    // A revert in the nested repository.
    std::fs::write(inner.join("README.md"), "changed by hand\n").unwrap();
    let mut by_hand = DiffRequest::new(id, DiffScope::Uncommitted);
    by_hand.repo = "libs/inner".into();
    let patch = review(&h, by_hand.clone()).patch;
    let file = diff::parse(&patch).into_iter().find(|f| f.path() == "README.md").unwrap();
    h.call(Command::Review(Box::new(ReviewCommand::RevertPatch {
        thread: id,
        repo: "libs/inner".into(),
        patch: diff::file_patch(&file),
    })));
    assert_eq!(std::fs::read_to_string(inner.join("README.md")).unwrap(), "hi\n");

    // Restoring the turn restores the nested repository too, and undo
    // brings both back.
    std::fs::write(repo.path().join("outer.txt"), "after\n").unwrap();
    h.call(Command::RestoreCheckpoint { thread: id, turn: 1 });
    assert!(!inner.join("written-by-agent.txt").exists(), "the nested repository went back too");
    assert!(!repo.path().join("outer.txt").exists());
    h.call(Command::UndoRestore { thread: id });
    assert!(inner.join("written-by-agent.txt").exists() && repo.path().join("outer.txt").exists());

    let err = h
        .engine
        .call(Command::Review(Box::new(ReviewCommand::Diff(DiffRequest {
            thread: id,
            scope: DiffScope::Uncommitted,
            ignore_whitespace: false,
            repo: "../elsewhere".into(),
        }))))
        .recv()
        .unwrap();
    assert!(err.is_err());
}

#[test]
fn a_turn_leaves_out_what_a_merge_brought_in() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    // Work on another branch from before the thread started.
    git(repo.path(), &["checkout", "-qb", "upstream"]);
    std::fs::write(repo.path().join("pulled.txt"), "from upstream\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    let ok = std::process::Command::new("git")
        .args(["commit", "-q", "-m", "Upstream work"])
        .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
        .env("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z")
        .current_dir(repo.path())
        .status()
        .unwrap()
        .success();
    assert!(ok);
    git(repo.path(), &["checkout", "-q", "main"]);

    let mut h = Harness::new();
    let id = project_thread(&mut h, repo.path());
    turn(&mut h, id, "write", 1);
    turn(&mut h, id, "git merge -q --no-ff --no-edit upstream", 2);
    assert!(repo.path().join("pulled.txt").exists(), "the merge happened");

    let diff = review(&h, DiffRequest::new(id, DiffScope::Turn(2)));
    assert!(paths(&diff.patch).is_empty(), "{}", diff.patch);
    assert_eq!(diff.left_out, vec!["pulled.txt".to_owned()]);
    let Reply::Diff(legacy) = h.call(Command::Diff { thread: id, scope: DiffScope::Turn(2) }) else { panic!() };
    assert!(!legacy.contains("pulled.txt"));
    // The turn's summary agrees.
    let summary = h
        .items
        .values()
        .find_map(|i| match &i.body {
            ItemBody::TurnEnd(s) if i.turn == 2 => Some(s.clone()),
            _ => None,
        })
        .unwrap();
    assert!(summary.files.is_empty(), "{:?}", summary.files);
    // The whole thread still shows everything that changed.
    let thread = review(&h, DiffRequest::new(id, DiffScope::Thread));
    assert_eq!(paths(&thread.patch), vec!["pulled.txt", "written-by-agent.txt"]);
}

/// A restore covers every repository or none: when one nested repository
/// can't be restored, the ones already restored are put back.
#[cfg(unix)]
#[test]
fn a_restore_that_fails_in_one_repository_changes_none() {
    use std::os::unix::fs::PermissionsExt;
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let (a, b) = (repo.path().join("a"), repo.path().join("b"));
    for dir in [&a, &b] {
        std::fs::create_dir_all(dir).unwrap();
        init_repo(dir);
    }
    let mut h = Harness::new();
    let id = project_thread(&mut h, repo.path());
    turn(&mut h, id, "write-in a", 1);
    std::fs::write(repo.path().join("outer.txt"), "after\n").unwrap();
    std::fs::write(b.join("later.txt"), "after\n").unwrap();
    // b's private index can't be written now.
    let locked = b.join(".git").join("orbit");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = h.engine.call(Command::RestoreCheckpoint { thread: id, turn: 1 }).recv().unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    let err = result.unwrap_err();
    assert!(err.contains("Nothing was restored"), "{err}");
    assert!(a.join("written-by-agent.txt").exists(), "a was put back");
    assert!(repo.path().join("outer.txt").exists() && b.join("later.txt").exists());
}
