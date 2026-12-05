//! The forge through the engine, against a fake `gh` that answers from
//! fixtures and records every call. Nothing here touches the network: the
//! repository's GitHub remote is rewritten (`insteadOf`) to a local bare
//! repository, so pull request checkouts fetch real refs from disk.

#[path = "support/exe.rs"]
mod exe;

use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossfire::{BlockingTxTrait, mpsc};
use orbit_core::provider::{AgentEvent, BlockKind, SessionHandle, SessionInput, TurnOutcome};
use orbit_core::engine::Launcher;
use orbit_core::{EngineHandle, EngineOptions};
use orbit_proto::*;

const FAKE: &str = env!("CARGO_BIN_EXE_orbit-fake-forge");
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/forge");

fn git(dir: &Path, args: &[&str]) -> String {
    // The tests push to a bare repository; machines with
    // `safe.bareRepository=explicit` would refuse to use it.
    let out = Process::new("git")
        .args(["-c", "safe.bareRepository=all"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Prompts the fake agent received, by thread.
type Prompts = Arc<Mutex<Vec<(ThreadId, String)>>>;

fn launcher(prompts: Prompts) -> Launcher {
    Box::new(move |_kind, spec, events| {
        let (input, rx) = mpsc::bounded_blocking_async::<SessionInput>(64);
        let (thread, prompts) = (spec.thread, prompts.clone());
        tokio::spawn(async move {
            let emit = |e: AgentEvent| {
                let _ = events.send((thread, e));
            };
            emit(AgentEvent::Ready { session_id: "s".into(), model: None });
            while let Ok(msg) = rx.recv().await {
                match msg {
                    SessionInput::Prompt { text, .. } => {
                        prompts.lock().unwrap().push((thread, text));
                        emit(AgentEvent::TurnStarted { prompt: None });
                        emit(AgentEvent::BlockDone { block: "b".into(), kind: BlockKind::Text, text: "on it".into() });
                        emit(AgentEvent::TurnFinished { outcome: TurnOutcome::Completed, usage: Usage::default(), duration_ms: 1 });
                    }
                    SessionInput::Shutdown => return,
                    _ => {}
                }
            }
        });
        SessionHandle { input }
    })
}

struct World {
    _tmp: tempfile::TempDir,
    engine: EngineHandle,
    events: orbit_core::engine::EventRx,
    threads: std::collections::HashMap<ThreadId, Thread>,
    prompts: Prompts,
    bin: PathBuf,
    work: PathBuf,
    project: ProjectId,
}

const PR_VIEW: &str = r#"{"number":7,"title":"Make search fast","author":{"login":"alice"},"state":"OPEN","isDraft":false,
 "headRefName":"feature","baseRefName":"main","url":"https://github.com/acme/widgets/pull/7",
 "createdAt":"2026-11-20T10:00:00Z","updatedAt":"2026-11-21T10:00:00Z","reviewDecision":"APPROVED",
 "additions":10,"deletions":2,"labels":[],"isCrossRepository":false,"body":"Speeds up **search**.",
 "headRefOid":"HEADSHA","mergeable":"MERGEABLE","mergeStateStatus":"UNSTABLE","autoMergeRequest":null,"changedFiles":3,
 "reviews":[{"author":{"login":"bob"},"state":"APPROVED","body":"Nice","submittedAt":"2026-11-21T09:00:00Z"}],
 "comments":[{"author":{"login":"carol"},"body":"Ship it","createdAt":"2026-11-21T09:30:00Z"}],
 "statusCheckRollup":[
  {"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS","workflowName":"CI",
   "detailsUrl":"https://github.com/acme/widgets/actions/runs/1/job/21","startedAt":"2026-11-21T10:00:00Z","completedAt":"2026-11-21T10:01:00Z"},
  {"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","workflowName":"CI",
   "detailsUrl":"https://github.com/acme/widgets/actions/runs/1/job/22","startedAt":"2026-11-21T10:00:00Z","completedAt":"2026-11-21T10:03:00Z"}]}"#;

const PR_LIST: &str = r#"[{"number":7,"title":"Make search fast","author":{"login":"alice"},"state":"OPEN","isDraft":false,
 "headRefName":"feature","baseRefName":"main","url":"https://github.com/acme/widgets/pull/7","updatedAt":"2026-11-21T10:00:00Z",
 "statusCheckRollup":[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE"}],
 "reviewDecision":"APPROVED","additions":10,"deletions":2,"labels":[{"name":"perf"}],"isCrossRepository":false},
 {"number":8,"title":"Docs","author":{"login":"bob"},"state":"OPEN","isDraft":true,"headRefName":"docs","baseRefName":"main",
 "url":"https://github.com/acme/widgets/pull/8","updatedAt":"2026-11-20T10:00:00Z","statusCheckRollup":[],"reviewDecision":"",
 "additions":1,"deletions":0,"labels":[],"isCrossRepository":true}]"#;

const LOG: &str = "test\tRun tests\t2026-11-21T10:02:00.0000000Z running 12 tests\n\
test\tRun tests\t2026-11-21T10:02:01.0000000Z thread 'search::finds_prefix' panicked: assertion failed\n\
test\tRun tests\t2026-11-21T10:02:02.0000000Z ##[error]Process completed with exit code 101.\n";

impl World {
    /// A repository on "github.com/acme/widgets" (really a local bare repo)
    /// with `main` and a `feature` branch whose PR is #7, and a fake `gh`
    /// answering `rules`.
    fn new(rules: &str) -> World {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let bare = root.join("remote.git");
        let work = root.join("widgets");
        std::fs::create_dir_all(&work).unwrap();
        git(root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["config", "user.email", "t@example.com"]);
        git(&work, &["config", "user.name", "T"]);
        git(&work, &["config", "commit.gpgsign", "false"]);
        std::fs::write(work.join("README.md"), "widgets\n").unwrap();
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-q", "-m", "init"]);
        git(&work, &["remote", "add", "origin", "https://github.com/acme/widgets.git"]);
        let bare_url = format!("file:///{}", bare.display().to_string().replace('\\', "/").trim_start_matches('/'));
        git(&work, &["config", &format!("url.{bare_url}.insteadOf"), "https://github.com/acme/widgets.git"]);
        git(&work, &["push", "-q", "origin", "main"]);
        git(&work, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(work.join("search.rs"), "fn search() {}\n").unwrap();
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-q", "-m", "Make search fast"]);
        git(&work, &["push", "-q", "origin", "feature", "feature:refs/pull/7/head"]);
        git(&work, &["checkout", "-q", "main"]);
        git(&work, &["branch", "-q", "-D", "feature"]);

        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let gh = bin.join(if cfg!(windows) { "gh.exe" } else { "gh" });
        exe::install(FAKE.as_ref(), &gh);
        std::fs::write(bin.join("fake-forge.json"), rules).unwrap();
        std::fs::write(bin.join("pr_view_7.json"), PR_VIEW).unwrap();
        std::fs::write(bin.join("pr_list.json"), PR_LIST).unwrap();
        std::fs::write(bin.join("log_22.txt"), LOG).unwrap();
        std::fs::copy(Path::new(FIXTURES).join("gh_issue_list.json"), bin.join("issue_list.json")).unwrap();

        let prompts: Prompts = Arc::default();
        let data = root.join("data");
        let engine = EngineHandle::start_with(EngineOptions { data_dir: data, probe_providers: false }, launcher(prompts.clone())).unwrap();
        let sub = engine.subscribe(0, 0).recv().unwrap();
        let mut settings = *sub.snapshot.unwrap().settings;
        settings.advanced.gh_binary = gh.display().to_string();
        settings.workspace.worktree_root = root.join("worktrees").display().to_string();
        call(&engine, Command::UpdateSettings { settings: Box::new(settings) });
        let Reply::Project(project) = call(&engine, Command::AddProject { path: work.display().to_string() }) else { panic!() };
        World { _tmp: tmp, engine, events: sub.events, threads: Default::default(), prompts, bin, work, project }
    }

    fn forge(&self, command: ForgeCommand) -> Result<Reply, String> {
        self.engine.call(Command::Forge(command)).recv().unwrap()
    }

    /// Command lines the fake `gh` saw.
    fn calls(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.bin.join("fake-forge.calls"))
            .unwrap_or_default()
            .lines()
            .map(|l| sonic_rs::from_str(l).unwrap())
            .collect()
    }

    fn count(&self, words: &[&str]) -> usize {
        self.calls().iter().filter(|c| words.iter().all(|w| c.iter().any(|a| a == w))).count()
    }

    fn wait(&mut self, what: &str, done: impl Fn(&World) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            match self.events.try_recv() {
                Ok(env) => {
                    if let Event::ThreadUpserted(t) = env.event {
                        self.threads.insert(t.id, *t);
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
}

fn call(engine: &EngineHandle, command: Command) -> Reply {
    engine.call(command).recv().unwrap().unwrap()
}

const RULES: &str = r#"{"rules":[
  {"args":["auth","status"],"stdout":"github.com\n  ✓ Logged in to github.com account octo (keyring)\n  - Active account: true\n"},
  {"args":["pr","view","7"],"stdout_file":"pr_view_7.json"},
  {"args":["pr","view","9"],"stderr":"GraphQL: Could not resolve to a PullRequest with the number of 9. (repository.pullRequest)","exit":1},
  {"args":["pr","list","--head","feature"],"stdout":"[]"},
  {"args":["pr","list"],"stdout_file":"pr_list.json"},
  {"args":["repo","view"],"stdout":"{\"mergeCommitAllowed\":false,\"squashMergeAllowed\":true,\"rebaseMergeAllowed\":true}"},
  {"args":["pr","merge","7"],"stdout":""},
  {"args":["api","DELETE"],"stdout":""},
  {"args":["run","view","--job","22","--log-failed"],"stdout_file":"log_22.txt"},
  {"args":["issue","list"],"stdout_file":"issue_list.json"}
]}"#;

#[test]
fn info_lists_and_details_come_from_gh_and_are_cached() {
    let w = World::new(RULES);
    let Ok(Reply::Forge(ForgeReply::Info(info))) = w.forge(ForgeCommand::Info { project: w.project }) else { panic!() };
    let info = *info;
    let repo = info.repo.expect("a GitHub repo");
    assert_eq!((repo.kind, repo.path.as_str()), (ForgeKind::GitHub, "acme/widgets"));
    assert_eq!(info.auth, ForgeAuth::Ready { account: "octo".into() });
    assert_eq!(info.branch.as_deref(), Some("main"));

    let list = |refresh| match w.forge(ForgeCommand::PullRequests { project: w.project, filter: PrFilter::Open, refresh }) {
        Ok(Reply::Forge(ForgeReply::PullRequests(list))) => list,
        other => panic!("{other:?}"),
    };
    let first = list(false);
    assert_eq!(first.items.len(), 2);
    assert_eq!(first.items[0].checks.overall(), Some(CheckState::Failed));
    assert_eq!(first.items[1].state, PrState::Draft);
    assert!(first.stale.is_none());
    // Served from the cache, even when a refresh is asked for seconds later.
    list(false);
    list(true);
    assert_eq!(w.count(&["pr", "list"]), 1, "{:?}", w.calls());
    let args = w.calls().into_iter().find(|c| c.contains(&"list".to_owned())).unwrap();
    assert!(args.windows(2).any(|p| p == ["--repo", "acme/widgets"]), "{args:?}");

    let Ok(Reply::Forge(ForgeReply::PullRequest(detail))) =
        w.forge(ForgeCommand::PullRequest { project: w.project, number: 7, refresh: false })
    else {
        panic!()
    };
    assert_eq!(detail.mergeable, Mergeability::Unstable);
    assert_eq!(detail.merge_methods, vec![MergeMethod::Squash, MergeMethod::Rebase]);
    assert_eq!(detail.checks[0].name, "test");
    assert_eq!(detail.checks[0].state, CheckState::Failed);
    assert_eq!(detail.checks[0].finished_ms - detail.checks[0].started_ms, 180_000);
    assert_eq!(detail.reviews[0].state, ReviewState::Approved);
    assert_eq!(detail.comments[0].body, "Ship it");

    let Ok(Reply::Forge(ForgeReply::Issues(issues))) =
        w.forge(ForgeCommand::Issues { project: Some(w.project), tracker: TrackerKind::GitHub, query: String::new(), refresh: false })
    else {
        panic!()
    };
    assert_eq!(issues.items.len(), 2);
}

#[test]
fn merging_pins_the_head_and_never_touches_the_local_branch() {
    let w = World::new(RULES);
    let merge = ForgeCommand::Merge {
        project: w.project,
        number: 7,
        method: MergeMethod::Squash,
        auto: false,
        delete_branch: true,
        head_sha: "HEADSHA".into(),
    };
    assert_eq!(w.forge(merge), Ok(Reply::Done));
    let calls = w.calls();
    let merge = calls.iter().find(|c| c.starts_with(&["pr".into(), "merge".into()])).unwrap();
    assert!(merge.contains(&"--squash".to_owned()));
    assert!(merge.windows(2).any(|p| p == ["--match-head-commit", "HEADSHA"]), "{merge:?}");
    assert!(!merge.contains(&"--delete-branch".to_owned()), "gh would switch the local checkout");
    let delete = calls.iter().find(|c| c.contains(&"DELETE".to_owned())).expect("the remote branch is deleted");
    assert!(delete.contains(&"repos/acme/widgets/git/refs/heads/feature".to_owned()), "{delete:?}");

    let auto = ForgeCommand::Merge { project: w.project, number: 7, method: MergeMethod::Rebase, auto: true, delete_branch: false, head_sha: String::new() };
    assert_eq!(w.forge(auto), Ok(Reply::Done));
    assert!(w.calls().iter().any(|c| c.contains(&"--auto".to_owned()) && c.contains(&"--rebase".to_owned())));
    // A merge drops the cached list.
    w.forge(ForgeCommand::PullRequests { project: w.project, filter: PrFilter::Open, refresh: false }).unwrap();
    w.forge(ForgeCommand::Merge { project: w.project, number: 7, method: MergeMethod::Squash, auto: false, delete_branch: false, head_sha: String::new() })
        .unwrap();
    w.forge(ForgeCommand::PullRequests { project: w.project, filter: PrFilter::Open, refresh: false }).unwrap();
    assert_eq!(w.count(&["pr", "list"]) - w.count(&["--head"]), 2);
}

#[test]
fn failures_say_what_happened_and_how_to_fix_it() {
    let w = World::new(RULES);
    let err = w.forge(ForgeCommand::PullRequest { project: w.project, number: 9, refresh: false }).unwrap_err();
    assert!(err.contains("Could not resolve to a PullRequest"), "{err}");

    let signed_out = r#"{"rules":[
      {"args":["auth","status"],"stderr":"You are not logged into any GitHub hosts. To log in, run: gh auth login","exit":1},
      {"args":["pr","list"],"stderr":"To get started with GitHub CLI, please run:  gh auth login","exit":4}
    ]}"#;
    let w = World::new(signed_out);
    let Ok(Reply::Forge(ForgeReply::Info(info))) = w.forge(ForgeCommand::Info { project: w.project }) else { panic!() };
    let info = *info;
    assert_eq!(info.auth, ForgeAuth::SignedOut { program: "gh".into(), fix: "gh auth login --hostname github.com".into() });
    let err = w.forge(ForgeCommand::PullRequests { project: w.project, filter: PrFilter::Open, refresh: false }).unwrap_err();
    assert!(err.contains("gh auth login --hostname github.com"), "{err}");

    let limited = r#"{"rules":[{"args":["pr","list"],"stderr":"GraphQL: API rate limit exceeded for user ID 1.","exit":1}]}"#;
    let w = World::new(limited);
    let err = w.forge(ForgeCommand::PullRequests { project: w.project, filter: PrFilter::Open, refresh: false }).unwrap_err();
    assert!(err.contains("rate limit"), "{err}");
    // While limited, Orbit doesn't ask again.
    let _ = w.forge(ForgeCommand::PullRequests { project: w.project, filter: PrFilter::Open, refresh: true });
    assert_eq!(w.count(&["pr", "list"]), 1);
}

#[test]
fn checkout_opens_the_branch_in_a_worktree_and_fix_checks_sends_the_logs() {
    let mut w = World::new(RULES);
    let config = ThreadConfig::default();
    let Ok(Reply::Thread(thread)) = w.forge(ForgeCommand::Checkout { project: w.project, number: 7, config: config.clone() }) else {
        panic!()
    };
    w.wait("the worktree", |w| w.threads.get(&thread).is_some_and(|t| t.workspace.worktree.is_some()));
    let t = w.threads[&thread].clone();
    assert_eq!(t.workspace.branch.as_deref(), Some("feature"));
    assert_eq!(t.title, "#7 Make search fast");
    let tree = PathBuf::from(t.workspace.worktree.unwrap());
    assert!(tree.join("search.rs").exists(), "the PR's files are checked out");
    assert_eq!(git(&tree, &["rev-parse", "--abbrev-ref", "@{upstream}"]), "origin/feature");
    // Checking out again reuses the thread (T3 Code #42402).
    assert_eq!(w.forge(ForgeCommand::Checkout { project: w.project, number: 7, config: config.clone() }), Ok(Reply::Thread(thread)));

    let fix = ForgeCommand::FixChecks { project: w.project, number: 7, thread: None, config };
    assert_eq!(w.forge(fix), Ok(Reply::Thread(thread)), "the thread on the branch gets the fix");
    w.wait("the fix prompt", |w| !w.prompts.lock().unwrap().is_empty());
    let (to, text) = w.prompts.lock().unwrap()[0].clone();
    assert_eq!(to, thread);
    assert!(text.contains("pull request #7"), "{text}");
    assert!(text.contains("Failing: CI / test"), "{text}");
    assert!(text.contains("panicked: assertion failed"), "{text}");
    assert!(text.contains("error: Process completed with exit code 101."), "{text}");
    assert!(!text.contains("2026-11-21T10:02"), "timestamps are dropped");
    let _ = &w.work;
}

#[test]
fn push_sets_the_upstream_on_the_first_push_then_follows_it() {
    let w = World::new(RULES);
    let Reply::Thread(thread) =
        call(&w.engine, Command::CreateThread { project: Some(w.project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    git(&w.work, &["checkout", "-q", "-b", "topic"]);
    std::fs::write(w.work.join("topic.rs"), "fn topic() {}\n").unwrap();
    git(&w.work, &["add", "-A"]);
    git(&w.work, &["commit", "-q", "-m", "Topic"]);
    let bare = w.work.parent().unwrap().join("remote.git");

    // First push: no upstream yet, so it pushes to origin and sets one.
    assert_eq!(call(&w.engine, Command::Push { thread }), Reply::Text("origin/topic".into()));
    assert_eq!(git(&w.work, &["rev-parse", "--abbrev-ref", "@{upstream}"]).trim(), "origin/topic");
    let head = git(&w.work, &["rev-parse", "HEAD"]);
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/topic"]), head);

    // Later pushes follow the upstream.
    std::fs::write(w.work.join("topic.rs"), "fn topic() { /* more */ }\n").unwrap();
    git(&w.work, &["commit", "-q", "-am", "More topic"]);
    assert_eq!(call(&w.engine, Command::Push { thread }), Reply::Text("origin/topic".into()));
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/topic"]), git(&w.work, &["rev-parse", "HEAD"]));

    // Nothing to push to: the error says so.
    git(&w.work, &["checkout", "-q", "--detach"]);
    assert!(w.engine.call(Command::Push { thread }).recv().unwrap().is_err());
}

fn links(w: &World, command: ForgeCommand) -> Vec<LinkState> {
    match w.forge(command) {
        Ok(Reply::Forge(ForgeReply::Links(states))) => states,
        other => panic!("{other:?}"),
    }
}

fn local_thread(w: &World) -> ThreadId {
    let Reply::Thread(thread) =
        call(&w.engine, Command::CreateThread { project: Some(w.project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    thread
}

/// The branch's pull request: `pr list --head feature` answers #7.
const BRANCH_RULES: &str = r#"{"rules":[
  {"args":["auth","status"],"stdout":"github.com\n  ✓ Logged in to github.com account octo (keyring)\n"},
  {"args":["pr","view","7"],"stdout_file":"pr_view_7.json"},
  {"args":["pr","view","8"],"stdout_file":"pr_view_8.json"},
  {"args":["pr","list","--head","feature"],"stdout_file":"pr_list_head.json"},
  {"args":["pr","list","--head","reused"],"stdout_file":"pr_list_reused.json"},
  {"args":["repo","view"],"stdout":"{\"squashMergeAllowed\":true}"},
  {"args":["pr","ready","7","--undo"],"stdout":""},
  {"args":["pr","ready","7"],"stdout":""},
  {"args":["pr","close","7"],"stdout":""},
  {"args":["api","PUT"],"stdout":"{}"},
  {"args":["api","POST"],"stdout":"{}"},
  {"args":["run","rerun","1"],"stdout":""},
  {"args":["pr","diff","7"],"stdout":"diff --git a/search.rs b/search.rs\nnew file mode 100644\n--- /dev/null\n+++ b/search.rs\n@@ -0,0 +1 @@\n+fn search() {}\n"},
  {"args":["run","view","--job","22","--log-failed"],"stdout_file":"log_22.txt"}
]}"#;

#[test]
fn links_follow_the_branch_and_can_be_made_and_removed_by_hand() {
    let mut w = World::new(BRANCH_RULES);
    std::fs::write(w.bin.join("pr_list_head.json"), format!("[{}]", PR_VIEW)).unwrap();
    std::fs::write(w.bin.join("pr_view_8.json"), PR_VIEW.replace("\"number\":7", "\"number\":8").replace("pull/7", "pull/8").replace("Make search fast", "Docs")).unwrap();
    git(&w.work, &["checkout", "-q", "-b", "feature"]);
    let thread = local_thread(&w);

    // The branch's pull request is found and linked, with its state.
    let states = links(&w, ForgeCommand::Links { thread, refresh: false });
    assert_eq!(states.len(), 1, "{states:?}");
    assert_eq!(states[0].link.url, "https://github.com/acme/widgets/pull/7");
    assert_eq!((states[0].link.key.as_str(), states[0].link.title.as_str()), ("#7", "Make search fast"));
    assert!(!states[0].link.manual && !states[0].watched);
    assert_eq!(states[0].pr.as_ref().map(|p| p.state), Some(PrState::Open));
    w.wait("the link on the thread", |w| w.threads.get(&thread).is_some_and(|t| t.links.len() == 1));

    // By hand: a number on the project's host, and another repository's address.
    let states = links(&w, ForgeCommand::Link { thread, target: "#8".into() });
    let docs = states.iter().find(|s| s.link.key == "#8").expect("#8 linked");
    assert!(docs.link.manual);
    assert_eq!(docs.link.title, "Docs");
    let states = links(&w, ForgeCommand::Link { thread, target: "https://github.com/other/repo/pull/3".into() });
    assert!(states.iter().any(|s| s.link.url == "https://github.com/other/repo/pull/3" && s.pr.is_none()));
    assert!(w.forge(ForgeCommand::Link { thread, target: "fix it".into() }).unwrap_err().contains("pull request number"));

    // The checkout moves to a branch with another pull request: it replaces
    // the one found before; the hand-made ones stay (T3 Code #4970).
    let newer = PR_VIEW.replace("\"number\":7", "\"number\":9").replace("pull/7", "pull/9");
    std::fs::write(w.bin.join("pr_list_reused.json"), format!("[{newer}]")).unwrap();
    git(&w.work, &["checkout", "-q", "-b", "reused"]);
    let states = links(&w, ForgeCommand::Links { thread, refresh: false });
    let urls: Vec<&str> = states.iter().map(|s| s.link.url.as_str()).collect();
    assert!(urls.contains(&"https://github.com/acme/widgets/pull/9"), "{urls:?}");
    assert!(!urls.contains(&"https://github.com/acme/widgets/pull/7"), "{urls:?}");
    assert!(urls.contains(&"https://github.com/acme/widgets/pull/8"), "{urls:?}");

    let states = links(&w, ForgeCommand::Unlink { thread, url: "https://github.com/acme/widgets/pull/8".into() });
    assert!(!states.iter().any(|s| s.link.key == "#8"));
}

#[test]
fn a_watched_pull_request_wakes_the_agent_when_it_needs_it() {
    // SAFETY: read once when the watch loop starts; only these tests watch.
    unsafe { std::env::set_var("ORBIT_PR_WATCH_MS", "150") };
    let mut w = World::new(BRANCH_RULES);
    std::fs::write(w.bin.join("pr_list_head.json"), "[]").unwrap();
    let thread = local_thread(&w);
    links(&w, ForgeCommand::Link { thread, target: "7".into() });
    let url = "https://github.com/acme/widgets/pull/7".to_owned();
    let states = links(&w, ForgeCommand::Watch { thread, url: url.clone(), watch: true });
    assert!(states[0].watched);
    assert!(w.forge(ForgeCommand::Watch { thread, url: "https://github.com/acme/widgets/pull/99".into(), watch: true }).is_err());

    // Nothing changes at first: the first read is the baseline.
    std::thread::sleep(Duration::from_millis(600));
    assert!(w.prompts.lock().unwrap().is_empty());

    // A reviewer comments and the branch conflicts.
    let changed = PR_VIEW
        .replace(r#""mergeable":"MERGEABLE""#, r#""mergeable":"CONFLICTING""#)
        .replace(
            r#"{"author":{"login":"carol"},"body":"Ship it","createdAt":"2026-11-21T09:30:00Z"}]"#,
            r#"{"author":{"login":"carol"},"body":"Ship it","createdAt":"2026-11-21T09:30:00Z"},{"author":{"login":"erin"},"body":"Please rename `search`.","createdAt":"2026-11-22T09:30:00Z"}]"#,
        );
    assert_ne!(changed, PR_VIEW);
    std::fs::write(w.bin.join("pr_view_7.json"), changed).unwrap();
    w.wait("the agent to hear about it", |w| !w.prompts.lock().unwrap().is_empty());
    let (to, text) = w.prompts.lock().unwrap()[0].clone();
    assert_eq!(to, thread);
    assert!(text.contains("**erin** commented") && text.contains("Please rename"), "{text}");
    assert!(text.contains("no longer merges cleanly into main"), "{text}");

    // Unwatching survives a restart: the list is in the data folder.
    let states = links(&w, ForgeCommand::Watch { thread, url, watch: false });
    assert!(!states[0].watched);
}

#[test]
fn pull_request_state_checks_reviews_and_local_checkout() {
    let w = World::new(BRANCH_RULES);
    let p = w.project;
    let Ok(Reply::Diff(patch)) = w.forge(ForgeCommand::PullRequestDiff { project: p, number: 7 }) else { panic!() };
    assert!(patch.contains("+fn search() {}"));

    for (action, words) in [
        (PrAction::MarkDraft, vec!["ready", "7", "--undo"]),
        (PrAction::MarkReady, vec!["ready", "7"]),
        (PrAction::Close, vec!["close", "7"]),
        (PrAction::UpdateBranch, vec!["PUT", "repos/acme/widgets/pulls/7/update-branch"]),
    ] {
        assert_eq!(w.forge(ForgeCommand::Update { project: p, number: 7, action }), Ok(Reply::Done), "{action:?}");
        assert!(w.count(&words) > 0, "{action:?}: {:?}", w.calls());
    }

    assert_eq!(w.forge(ForgeCommand::RerunChecks { project: p, number: 7, failed_only: true }), Ok(Reply::Done));
    let rerun = w.calls().into_iter().find(|c| c.contains(&"rerun".to_owned())).unwrap();
    assert!(rerun.contains(&"--failed".to_owned()) && rerun.contains(&"1".to_owned()), "{rerun:?}");

    let check = Check { name: "test".into(), state: CheckState::Failed, job: "22".into(), ..Default::default() };
    let Ok(Reply::Text(log)) = w.forge(ForgeCommand::CheckLog { project: p, check }) else { panic!() };
    assert!(log.contains("panicked: assertion failed"), "{log}");

    let review = ForgeCommand::SubmitReview {
        project: p,
        number: 7,
        event: ReviewEvent::RequestChanges,
        body: "Almost".into(),
        comments: vec![ReviewDraft { path: "search.rs".into(), line: 1, body: "Name it find".into(), ..Default::default() }],
        head_sha: "HEADSHA".into(),
    };
    assert_eq!(w.forge(review), Ok(Reply::Done));
    assert!(w.count(&["POST", "repos/acme/widgets/pulls/7/reviews"]) == 1, "{:?}", w.calls());
    let sent = std::fs::read_to_string(w.bin.join("fake-forge.stdin")).unwrap();
    assert!(sent.contains(r#""event":"REQUEST_CHANGES""#) && sent.contains(r#""commit_id":"HEADSHA""#), "{sent}");
    assert!(sent.contains(r#""path":"search.rs""#) && sent.contains("Name it find"), "{sent}");
    let empty = ForgeCommand::SubmitReview { project: p, number: 7, event: ReviewEvent::Comment, body: " ".into(), comments: vec![], head_sha: String::new() };
    assert!(w.forge(empty).is_err());

    // Check out in the project folder: refused with uncommitted changes, then done.
    std::fs::write(w.work.join("dirty.txt"), "x\n").unwrap();
    let here = ForgeCommand::CheckoutHere { project: p, number: 7, config: ThreadConfig::default() };
    assert!(w.forge(here.clone()).unwrap_err().contains("uncommitted"));
    std::fs::remove_file(w.work.join("dirty.txt")).unwrap();
    let Ok(Reply::Thread(thread)) = w.forge(here.clone()) else { panic!() };
    assert_eq!(git(&w.work, &["branch", "--show-current"]), "feature");
    assert!(w.work.join("search.rs").exists());
    assert_eq!(w.forge(here), Ok(Reply::Thread(thread)), "the thread on the branch is reused");
}

/// What Settings › Source control holds now.
fn source_control(w: &World) -> SourceControlSettings {
    match w.forge(ForgeCommand::SourceControl) {
        Ok(Reply::Forge(ForgeReply::SourceControl(s))) => *s,
        other => panic!("{other:?}"),
    }
}

const EDIT_RULES: &str = r#"{"rules":[
  {"args":["auth","status"],"stdout":"github.com\n  ✓ Logged in to github.com account octo (keyring)\n"},
  {"args":["pr","view","7"],"stdout_file":"pr_view_7.json"},
  {"args":["repo","view"],"stdout":"{\"squashMergeAllowed\":true}"},
  {"args":["api","graphql"],"stdout":"{\"data\":{\"repository\":{\"pullRequest\":{\"headRefOid\":\"HEADSHA\",\"viewerMergeBodyText\":\"* Speed up search\\n\\nCo-Authored-By: Claude <noreply@anthropic.com>\\n\"}}}}"},
  {"args":["pr","merge","7"],"stdout":""},
  {"args":["pr","revert","7"],"stdout":"https://github.com/acme/widgets/pull/12\n"},
  {"args":["pr","edit","7"],"stdout":""},
  {"args":["pr","comment","7"],"stdout":""},
  {"args":["issue","close","5"],"stdout":""},
  {"args":["issue","comment","5"],"stdout":""},
  {"args":["issue","edit","5"],"stdout":""},
  {"args":["api","POST"],"stdout":"{}"},
  {"args":["api","DELETE"],"stdout":""}
]}"#;

#[test]
fn pull_requests_and_issues_are_edited_through_gh() {
    let w = World::new(EDIT_RULES);
    let p = w.project;
    let edit = |edit: PrEdit| w.forge(ForgeCommand::EditPullRequest { project: p, number: 7, edit });

    assert_eq!(edit(PrEdit::Describe { title: "Faster search".into(), body: "- [x] Benchmarks".into() }), Ok(Reply::Done));
    let call = w.calls().into_iter().find(|c| c.contains(&"edit".to_owned())).unwrap();
    assert!(call.windows(2).any(|p| p == ["--title", "Faster search"]) && call.contains(&"--body-file".to_owned()), "{call:?}");
    assert!(std::fs::read_to_string(w.bin.join("fake-forge.stdin")).unwrap().contains("- [x] Benchmarks"));
    assert!(edit(PrEdit::Describe { title: " ".into(), body: String::new() }).unwrap_err().contains("title"));

    assert_eq!(edit(PrEdit::Comment { body: "Looks good".into() }), Ok(Reply::Done));
    assert_eq!(w.count(&["pr", "comment", "7", "--body-file"]), 1);
    assert!(edit(PrEdit::Comment { body: "  ".into() }).is_err());

    assert_eq!(edit(PrEdit::Labels { add: vec!["perf".into(), "ui".into()], remove: vec!["wip".into()] }), Ok(Reply::Done));
    assert_eq!(w.count(&["--add-label", "perf,ui", "--remove-label", "wip"]), 1, "{:?}", w.calls());
    assert_eq!(edit(PrEdit::RequestReviewers { reviewers: vec!["bob".into()] }), Ok(Reply::Done));
    assert_eq!(w.count(&["--add-reviewer", "bob"]), 1);
    assert_eq!(edit(PrEdit::React { reaction: Reaction::Rocket }), Ok(Reply::Done));
    assert_eq!(w.count(&["POST", "repos/acme/widgets/issues/7/reactions"]), 1);
    assert_eq!(edit(PrEdit::Revert), Ok(Reply::Text("https://github.com/acme/widgets/pull/12".into())));

    let issue = |edit: IssueEdit| w.forge(ForgeCommand::EditIssue { project: Some(p), tracker: TrackerKind::GitHub, key: "#5".into(), edit });
    assert_eq!(issue(IssueEdit::Close), Ok(Reply::Done));
    assert_eq!(issue(IssueEdit::Comment { body: "Fixed in #7".into() }), Ok(Reply::Done));
    assert_eq!(issue(IssueEdit::Assignees { add: vec!["@me".into()], remove: vec!["bob".into()] }), Ok(Reply::Done));
    assert_eq!(w.count(&["issue", "edit", "5", "--add-assignee", "@me", "--remove-assignee", "bob"]), 1, "{:?}", w.calls());
    assert_eq!(issue(IssueEdit::Labels { add: vec!["bug".into()], remove: vec![] }), Ok(Reply::Done));
    assert_eq!(w.count(&["issue", "edit", "5", "--add-label", "bug"]), 1);
    assert_eq!(issue(IssueEdit::React { reaction: Reaction::ThumbsUp }), Ok(Reply::Done));
    assert_eq!(w.count(&["POST", "repos/acme/widgets/issues/5/reactions"]), 1);
    let stdin = std::fs::read_to_string(w.bin.join("fake-forge.stdin")).unwrap();
    assert!(stdin.contains("Fixed in #7") && stdin.contains(r#"{"content":"+1"}"#), "{stdin}");
}

#[test]
fn merges_can_drop_agent_credits() {
    let w = World::new(EDIT_RULES);
    let merge = || ForgeCommand::Merge {
        project: w.project,
        number: 7,
        method: MergeMethod::Squash,
        auto: false,
        delete_branch: false,
        head_sha: String::new(),
    };
    // Off by default: GitHub writes its own message.
    assert!(!source_control(&w).remove_agent_credits);
    assert_eq!(w.forge(merge()), Ok(Reply::Done));
    let message_reads = |w: &World| w.calls().iter().filter(|c| c.iter().any(|a| a.contains("viewerMergeBodyText"))).count();
    assert_eq!(message_reads(&w), 0);

    let mut settings = source_control(&w);
    settings.remove_agent_credits = true;
    assert_eq!(w.forge(ForgeCommand::SetSourceControl { settings: Box::new(settings.clone()) }), Ok(Reply::Done));
    assert_eq!(source_control(&w), settings.clone().sanitized());
    assert_eq!(w.forge(merge()), Ok(Reply::Done));
    let merges: Vec<Vec<String>> = w.calls().into_iter().filter(|c| c.starts_with(&["pr".into(), "merge".into()])).collect();
    let last = merges.last().unwrap();
    assert!(last.windows(2).any(|p| p == ["--body", "* Speed up search"]), "{last:?}");
    assert!(last.windows(2).any(|p| p == ["--match-head-commit", "HEADSHA"]), "pinned to the head the message was read at: {last:?}");
}

#[test]
fn ship_state_says_why_git_actions_are_off_and_hosts_can_be_rescanned() {
    let w = World::new(RULES);
    let thread = local_thread(&w);
    let ship = |w: &World| match w.forge(ForgeCommand::Ship { thread, refresh: true }) {
        Ok(Reply::Forge(ForgeReply::Ship(s))) => *s,
        other => panic!("{other:?}"),
    };
    git(&w.work, &["checkout", "-q", "-b", "local-only"]);
    let s = ship(&w);
    assert!(s.has_remote && !s.upstream && !s.detached, "{s:?}");
    git(&w.work, &["checkout", "-q", "--detach"]);
    assert!(ship(&w).detached);
    git(&w.work, &["checkout", "-q", "main"]);
    git(&w.work, &["branch", "-q", "--set-upstream-to", "origin/main"]);
    assert!(ship(&w).upstream);

    let Ok(Reply::Forge(ForgeReply::Hosts(hosts))) = w.forge(ForgeCommand::RescanHosts) else { panic!() };
    assert_eq!(hosts.len(), 1, "{hosts:?}");
    assert_eq!((hosts[0].kind, hosts[0].host.as_str(), hosts[0].program.as_str()), (ForgeKind::GitHub, "github.com", "gh"));
    assert_eq!(hosts[0].repos, ["acme/widgets"]);
    assert_eq!(hosts[0].auth, ForgeAuth::Ready { account: "octo".into() });
    assert_eq!(hosts[0].accounts, ["octo"]);
    // A rescan asks the CLI again rather than trusting the cache: the
    // sign-in, and every account signed in.
    let before = w.count(&["auth", "status"]);
    w.forge(ForgeCommand::RescanHosts).unwrap();
    assert_eq!(w.count(&["auth", "status"]), before + 2, "{:?}", w.calls());
}

#[test]
fn repositories_are_fetched_in_the_background_and_worktrees_can_start_from_the_remote() {
    // SAFETY: read by the fetch loop only; the other tests don't depend on it.
    unsafe { std::env::set_var("ORBIT_FETCH_MS", "100") };
    let mut w = World::new(RULES);
    local_thread(&w);
    // Someone else pushes to main.
    let root = w.work.parent().unwrap().to_owned();
    let bare = root.join("remote.git");
    let other = root.join("other");
    git(&root, &["clone", "-q", bare.to_str().unwrap(), other.to_str().unwrap()]);
    git(&other, &["config", "user.email", "o@example.com"]);
    git(&other, &["config", "user.name", "O"]);
    git(&other, &["config", "commit.gpgsign", "false"]);
    std::fs::write(other.join("NEWS.md"), "news\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "News"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let remote_head = git(&other, &["rev-parse", "HEAD"]);

    // The fetch loop brings it in without anyone asking.
    let mut settings = source_control(&w);
    assert!(settings.auto_fetch, "on by default");
    settings.fetch_interval_secs = 10;
    w.forge(ForgeCommand::SetSourceControl { settings: Box::new(settings.clone()) }).unwrap();
    w.wait("the background fetch", |w| {
        Process::new("git")
            .args(["rev-parse", "refs/remotes/origin/main"])
            .current_dir(&w.work)
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == remote_head)
    });
    assert_ne!(git(&w.work, &["rev-parse", "main"]), remote_head, "the local branch is untouched");

    // New worktrees start from the remote's main once asked to
    // (Settings › Workspace & Git).
    settings.auto_fetch = false;
    w.forge(ForgeCommand::SetSourceControl { settings: Box::new(settings) }).unwrap();
    let mut general = *w.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap().settings;
    general.new_projects.start_from_origin = true;
    call(&w.engine, Command::UpdateSettings { settings: Box::new(general) });
    git(&w.work, &["update-ref", "-d", "refs/remotes/origin/main"]);
    let Reply::Thread(thread) =
        call(&w.engine, Command::CreateThread { project: Some(w.project), config: ThreadConfig::default(), worktree: true })
    else {
        panic!()
    };
    w.wait("the worktree", |w| w.threads.get(&thread).is_some_and(|t| t.workspace.worktree.is_some()));
    let tree = PathBuf::from(w.threads[&thread].workspace.worktree.clone().unwrap());
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), remote_head);
    assert!(tree.join("NEWS.md").exists());
    let upstream = Process::new("git").args(["rev-parse", "--abbrev-ref", "@{upstream}"]).current_dir(&tree).output().unwrap();
    assert!(!upstream.status.success(), "the thread's branch doesn't track main");
}

const STACK_LIST: &str = r#"[{"number":7,"title":"Base","author":{"login":"alice"},"state":"OPEN","isDraft":false,"headRefName":"feature","baseRefName":"main",
 "url":"https://github.com/acme/widgets/pull/7","statusCheckRollup":[],"labels":[],"isCrossRepository":false,"reviewRequests":[{"login":"octo"}],"assignees":[]},
 {"number":8,"title":"On top","author":{"login":"octo"},"state":"OPEN","isDraft":false,"headRefName":"docs","baseRefName":"feature",
 "url":"https://github.com/acme/widgets/pull/8","statusCheckRollup":[],"labels":[],"isCrossRepository":false,"reviewRequests":[],"assignees":[]}]"#;

const MORE_RULES: &str = r#"{"rules":[
  {"args":["auth","status"],"stdout":"github.com\n  ✓ Logged in to github.com account octo (keyring)\n  - Active account: true\n  ✓ Logged in to github.com account work (keyring)\n  - Active account: false\n"},
  {"args":["auth","token","--user","work"],"stdout":"gho_WORK\n"},
  {"args":["pr","view","7"],"stdout_file":"pr_view_7.json"},
  {"args":["pr","list"],"stdout_file":"stack.json"},
  {"args":["repo","view"],"stdout":"{\"squashMergeAllowed\":true}"},
  {"args":["api","graphql"],"stdout":"{\"data\":{\"addReaction\":{},\"c0\":{\"issueCount\":12},\"c1\":{\"issueCount\":3},\"c2\":{\"issueCount\":1},\"c3\":{\"issueCount\":2},\"c4\":{\"issueCount\":0}}}"},
  {"args":["pr","edit","8","--base","main"],"stdout":""},
  {"args":["pr","merge"],"stdout":""},
  {"args":["pr","update-branch"],"stdout":""},
  {"args":["pr","create"],"stdout":"https://github.com/acme/widgets/pull/9\n"},
  {"args":["issue","create"],"stdout":"https://github.com/acme/widgets/issues/31\n"},
  {"args":["issue","list"],"stdout":"[]"},
  {"args":["issue","view","5"],"stdout_file":"issue_5.json"},
  {"args":["api","GET","repos/acme/widgets/issues/5/timeline?per_page=100"],"stdout":"[{\"event\":\"labeled\",\"actor\":{\"login\":\"bob\"},\"label\":{\"name\":\"bug\"},\"created_at\":\"2026-11-20T10:00:00Z\"},{\"event\":\"cross-referenced\",\"source\":{\"issue\":{\"number\":7,\"title\":\"Make search fast\",\"state\":\"open\",\"html_url\":\"https://github.com/acme/widgets/pull/7\",\"pull_request\":{}}}}]"},
  {"args":["api","GET"],"stdout":"[]"},
  {"args":["api","PATCH"],"stdout":"{}"},
  {"args":["api","POST"],"stdout":"{}"}
]}"#;

fn more_world() -> World {
    let w = World::new(MORE_RULES);
    std::fs::write(w.bin.join("stack.json"), STACK_LIST).unwrap();
    let comments: Vec<String> = (0..35)
        .map(|i| format!(r#"{{"id":"IC_{i}","author":{{"login":"bob"}},"body":"note {i}","createdAt":"2026-11-20T10:{:02}:00Z"}}"#, i))
        .collect();
    let issue = format!(
        r#"{{"number":5,"title":"Crash","state":"OPEN","author":{{"login":"bob"}},"assignees":[],"labels":[],"url":"https://github.com/acme/widgets/issues/5",
        "updatedAt":"2026-11-21T10:00:00Z","body":"Steps","comments":[{}]}}"#,
        comments.join(",")
    );
    std::fs::write(w.bin.join("issue_5.json"), issue).unwrap();
    w
}

fn integrations(w: &World) -> IntegrationSettings {
    match w.forge(ForgeCommand::Integrations) {
        Ok(Reply::Forge(ForgeReply::Integrations(i))) => *i,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_chosen_account_runs_gh_with_its_token_and_a_host_can_be_turned_off() {
    let w = more_world();
    let mut settings = integrations(&w);
    settings.host_mut(ForgeKind::GitHub, "github.com").account = "work".into();
    assert_eq!(w.forge(ForgeCommand::SetIntegrations { settings: Box::new(settings.clone()) }), Ok(Reply::Done));
    let Ok(Reply::Forge(ForgeReply::Info(info))) = w.forge(ForgeCommand::Info { project: w.project }) else { panic!() };
    assert_eq!(info.auth, ForgeAuth::Ready { account: "work".into() });
    w.forge(ForgeCommand::PullRequests { project: w.project, filter: PrFilter::Open, refresh: false }).unwrap();
    let env = std::fs::read_to_string(w.bin.join("fake-forge.env")).unwrap_or_default();
    assert!(env.lines().any(|l| l == "gho_WORK"), "gh ran with the chosen account's token: {env:?}");
    let Ok(Reply::Forge(ForgeReply::Hosts(hosts))) = w.forge(ForgeCommand::RescanHosts) else { panic!() };
    assert_eq!(hosts[0].accounts, ["work", "octo"], "the chosen account first");

    // A saved token wins over gh's sign-in.
    settings.host_mut(ForgeKind::GitHub, "github.com").token = "ghp_SAVED".into();
    w.forge(ForgeCommand::SetIntegrations { settings: Box::new(settings.clone()) }).unwrap();
    w.forge(ForgeCommand::PullRequests { project: w.project, filter: PrFilter::Merged, refresh: false }).unwrap();
    let env = std::fs::read_to_string(w.bin.join("fake-forge.env")).unwrap();
    assert_eq!(env.lines().last(), Some("ghp_SAVED"));
    assert!(!format!("{settings:?}").contains("ghp_SAVED"), "tokens never reach debug output");

    settings.host_mut(ForgeKind::GitHub, "github.com").disabled = true;
    w.forge(ForgeCommand::SetIntegrations { settings: Box::new(settings) }).unwrap();
    let Ok(Reply::Forge(ForgeReply::Info(info))) = w.forge(ForgeCommand::Info { project: w.project }) else { panic!() };
    assert_eq!(info.auth, ForgeAuth::Disabled);
    let err = w.forge(ForgeCommand::PullRequests { project: w.project, filter: PrFilter::Closed, refresh: false }).unwrap_err();
    assert!(err.contains("turned off"), "{err}");
}

#[test]
fn lists_page_count_and_stacks_merge_bottom_first() {
    let w = more_world();
    let Ok(Reply::Forge(ForgeReply::PullRequests(list))) =
        w.forge(ForgeCommand::ListPullRequests { project: w.project, filter: PrFilter::Open, limit: 100, refresh: false })
    else {
        panic!()
    };
    assert!(!list.more, "two of a hundred: nothing more");
    assert_eq!(list.items[0].requested, ["octo"]);
    assert_eq!(w.count(&["pr", "list", "--limit", "100"]), 1, "{:?}", w.calls());
    let Ok(Reply::Forge(ForgeReply::Counts(counts))) = w.forge(ForgeCommand::PullRequestCounts { project: w.project, refresh: false }) else {
        panic!()
    };
    assert!(counts.contains(&(PrFilter::Open, 12)) && counts.contains(&(PrFilter::ReviewRequested, 1)), "{counts:?}");

    let Ok(Reply::Text(text)) = w.forge(ForgeCommand::MergeStack { project: w.project, number: 8, method: MergeMethod::Squash }) else {
        panic!()
    };
    assert_eq!(text, "Merged #7 and #8 into main.");
    let order: Vec<String> = w
        .calls()
        .into_iter()
        .filter(|c| c.starts_with(&["pr".into(), "merge".into()]) || c.starts_with(&["pr".into(), "edit".into()]))
        .map(|c| format!("{} {}", c[1], c[2]))
        .collect();
    assert_eq!(order, ["merge 7", "edit 8", "merge 8"], "bottom first, the next retargeted onto main");
    let Ok(Reply::Text(text)) = w.forge(ForgeCommand::RebaseStack { project: w.project, number: 8 }) else { panic!() };
    assert_eq!(text, "Rebased #7 and #8.");
    assert_eq!(w.count(&["pr", "update-branch", "--rebase"]), 2);
    assert!(w.forge(ForgeCommand::MergeStack { project: w.project, number: 7, method: MergeMethod::Squash }).unwrap_err().contains("isn’t stacked"));
}

#[test]
fn review_threads_comments_and_maintainer_edits_go_through_the_api() {
    let w = more_world();
    let edit = |edit: PrEdit| w.forge(ForgeCommand::EditPullRequest { project: w.project, number: 7, edit });
    assert_eq!(edit(PrEdit::Reply { thread: "PRRT_1".into(), body: "Fixed".into() }), Ok(Reply::Done));
    assert_eq!(edit(PrEdit::Resolve { thread: "PRRT_1".into(), resolved: true }), Ok(Reply::Done));
    assert_eq!(edit(PrEdit::EditComment { id: "PRRC_9".into(), body: "Better".into() }), Ok(Reply::Done));
    assert_eq!(edit(PrEdit::EditComment { id: "IC_9".into(), body: "Better".into() }), Ok(Reply::Done));
    assert_eq!(edit(PrEdit::ReactComment { id: "IC_9".into(), reaction: Reaction::Heart }), Ok(Reply::Done));
    assert_eq!(edit(PrEdit::MaintainerEdits { allow: true }), Ok(Reply::Done));
    let queries: Vec<String> = w.calls().into_iter().flat_map(|c| c.into_iter().filter(|a| a.starts_with("query=mutation"))).collect();
    for name in ["addPullRequestReviewThreadReply", "resolveReviewThread", "updatePullRequestReviewComment", "updateIssueComment", "addReaction"] {
        assert!(queries.iter().any(|q| q.contains(name)), "{name} in {queries:?}");
    }
    assert!(w.count(&["content=HEART"]) == 1);
    assert_eq!(w.count(&["PATCH", "repos/acme/widgets/pulls/7"]), 1);
    assert!(std::fs::read_to_string(w.bin.join("fake-forge.stdin")).unwrap().contains(r#"{"maintainer_can_modify":true}"#));
    assert!(edit(PrEdit::Reply { thread: "PRRT_1".into(), body: " ".into() }).unwrap_err().contains("Write a comment"));
}

#[test]
fn issues_are_created_filtered_paged_and_show_their_timeline() {
    let w = more_world();
    let new = NewIssue { title: "Flaky test".into(), body: "It fails".into(), labels: vec!["ci".into()], assignees: vec!["@me".into()], team: String::new() };
    let created = w.forge(ForgeCommand::CreateIssue { project: Some(w.project), tracker: TrackerKind::GitHub, issue: new });
    assert_eq!(created, Ok(Reply::Forge(ForgeReply::Created { key: "#31".into(), url: "https://github.com/acme/widgets/issues/31".into() })));
    assert_eq!(w.count(&["issue", "create", "--title", "Flaky test", "--label", "ci", "--assignee", "@me"]), 1, "{:?}", w.calls());
    assert!(w.forge(ForgeCommand::CreateIssue { project: Some(w.project), tracker: TrackerKind::GitHub, issue: NewIssue::default() }).is_err());

    let query = IssueQuery { state: IssueStateFilter::Closed, labels: vec!["bug".into()], author: "bob".into(), limit: 100, ..Default::default() };
    w.forge(ForgeCommand::ListIssues { project: Some(w.project), tracker: TrackerKind::GitHub, query, refresh: false }).unwrap();
    assert_eq!(w.count(&["issue", "list", "--limit", "100", "--state", "closed", "--label", "bug", "--author", "bob"]), 1, "{:?}", w.calls());

    let Ok(Reply::Forge(ForgeReply::Issue(detail))) =
        w.forge(ForgeCommand::Issue { project: Some(w.project), tracker: TrackerKind::GitHub, key: "#5".into(), refresh: false })
    else {
        panic!()
    };
    assert_eq!((detail.comments.len(), detail.more_comments), (30, true));
    assert_eq!(detail.comments[0].body, "note 5");
    assert!(detail.comments[0].id == "IC_5");
    assert_eq!(detail.events[0].kind, IssueEventKind::Labeled);
    assert_eq!((detail.linked[0].number, detail.linked[0].state), (7, PrState::Open));
    let Ok(Reply::Forge(ForgeReply::Comments { comments, more })) =
        w.forge(ForgeCommand::IssueComments { project: Some(w.project), tracker: TrackerKind::GitHub, key: "#5".into(), page: 1 })
    else {
        panic!()
    };
    assert_eq!((comments.len(), more, comments[0].body.as_str()), (5, false, "note 0"));
}

#[test]
fn another_machine_reads_pull_requests_through_this_ones_sign_in() {
    let w = more_world();
    let repo = ForgeRepo {
        kind: ForgeKind::GitHub,
        host: "github.com".into(),
        path: "acme/widgets".into(),
        web_url: "https://github.com/acme/widgets".into(),
        remote: "origin".into(),
    };
    let routed = |command: ForgeCommand| w.engine.call(Command::ForgeOnRepo { repo: Box::new(repo.clone()), command: Box::new(command) }).recv().unwrap();
    // The other machine's project id means nothing here: the repository does.
    let Ok(Reply::Forge(ForgeReply::PullRequests(list))) = routed(ForgeCommand::PullRequests { project: ProjectId(999), filter: PrFilter::Open, refresh: false })
    else {
        panic!()
    };
    assert_eq!(list.items.len(), 2);
    let config = ThreadConfig::default();
    let refused = routed(ForgeCommand::Checkout { project: ProjectId(999), number: 7, config }).unwrap_err();
    assert!(refused.contains("can’t be routed"), "{refused}");
}

#[test]
fn a_pull_request_opens_as_a_draft_and_links_to_its_thread() {
    let mut w = more_world();
    let thread = local_thread(&w);
    git(&w.work, &["checkout", "-q", "-b", "draft-work"]);
    std::fs::write(w.work.join("draft.txt"), "x").unwrap();
    git(&w.work, &["add", "-A"]);
    git(&w.work, &["commit", "-q", "-m", "Draft"]);
    let opened = w.forge(ForgeCommand::OpenPullRequest { thread, title: "Try it".into(), body: "Body".into(), draft: true, base: String::new() });
    assert_eq!(opened, Ok(Reply::Text("https://github.com/acme/widgets/pull/9".into())));
    assert_eq!(w.count(&["pr", "create", "--title", "Try it", "--head", "draft-work", "--draft"]), 1, "{:?}", w.calls());
    w.wait("the link", |w| w.threads.get(&thread).is_some_and(|t| t.links.iter().any(|l| l.url.ends_with("/pull/9"))));
}

#[test]
fn a_review_guide_is_read_from_its_checkout() {
    let w = more_world();
    let Ok(Reply::Forge(ForgeReply::Guide(stops))) = w.forge(ForgeCommand::ReviewGuide { project: w.project, number: 7 }) else { panic!() };
    assert!(stops.is_empty(), "none written yet");
    let dir = w._tmp.path().join("data").join("review-guides").join(format!("{}-7", w.project));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".orbit-review-guide.json"), r#"{"stops":[{"path":"search.rs","line":1,"title":"Start here","note":"The fast path."}]}"#).unwrap();
    let Ok(Reply::Forge(ForgeReply::Guide(stops))) = w.forge(ForgeCommand::ReviewGuide { project: w.project, number: 7 }) else { panic!() };
    assert_eq!((stops[0].path.as_str(), stops[0].title.as_str()), ("search.rs", "Start here"));
}

#[test]
fn triage_starts_a_project_less_thread_with_logs_source_and_a_playbook() {
    let mut w = more_world();
    // Orbit's source comes from this repository instead of the network.
    let source = w._tmp.path().join("remote.git");
    // SAFETY: the only test in this binary reading the variable.
    unsafe { std::env::set_var("ORBIT_TRIAGE_SOURCE", &source) };
    let logs = w._tmp.path().join("data").join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("orbit-desktop.log"), "ERROR forge: the list failed\n").unwrap();
    assert!(w.forge(ForgeCommand::Triage { report: "  ".into(), config: ThreadConfig::default() }).is_err());
    let Ok(Reply::Thread(id)) = w.forge(ForgeCommand::Triage { report: "The PR list is empty".into(), config: ThreadConfig::default() }) else {
        panic!()
    };
    w.wait("the triage thread", |w| w.threads.get(&id).is_some_and(|t| t.workspace.worktree.is_some()));
    let thread = w.threads[&id].clone();
    assert_eq!(thread.project, None);
    let dir = std::path::PathBuf::from(thread.workspace.worktree.unwrap());
    assert!(dir.join("PLAYBOOK.md").exists());
    assert!(std::fs::read_to_string(dir.join("logs").join("orbit-desktop.log")).unwrap().contains("the list failed"));
    assert!(dir.join("source").join("README.md").exists(), "the source was cloned");
}

#[test]
fn closing_several_pull_requests_reports_each_one() {
    let rules = r#"{"rules":[
      {"args":["auth","status"],"stdout":"github.com\n  ✓ Logged in to github.com account octo (keyring)\n"},
      {"args":["pr","close","7"],"stdout":""},
      {"args":["pr","close","8"],"stderr":"GraphQL: octo does not have the correct permissions to execute `ClosePullRequest`","exit":1},
      {"args":["pr","close","9"],"stdout":""}
    ]}"#;
    let w = World::new(rules);
    let p = w.project;
    let batch = |numbers: Vec<u64>| match w.forge(ForgeCommand::UpdateMany { project: p, numbers, action: PrAction::Close }) {
        Ok(Reply::Forge(ForgeReply::Batch(outcome))) => outcome,
        other => panic!("{other:?}"),
    };
    // A refusal in the middle doesn't stop the rest; a repeat is closed once.
    let outcome = batch(vec![7, 8, 9, 7]);
    assert_eq!(outcome.done, [7, 9]);
    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(outcome.failed[0].0, 8);
    assert!(outcome.failed[0].1.contains("permissions"), "{:?}", outcome.failed);
    assert_eq!(outcome.title("pull request"), "Closed 2 of 3 pull requests");
    assert_eq!(w.count(&["pr", "close", "7"]), 1, "{:?}", w.calls());

    // A batch of one that fails says so in the singular.
    let one = batch(vec![8]);
    assert_eq!(one.title("pull request"), "Closed 0 of 1 pull request");
    assert!(w.forge(ForgeCommand::UpdateMany { project: p, numbers: vec![], action: PrAction::Close }).is_err());
}

#[test]
fn an_issue_links_to_an_existing_thread() {
    let rules = r#"{"rules":[
      {"args":["auth","status"],"stdout":"github.com\n  ✓ Logged in to github.com account octo (keyring)\n"},
      {"args":["pr","list","--head"],"stdout":"[]"},
      {"args":["issue","view","42"],"stdout":"{\"number\":42,\"title\":\"Search is slow\",\"state\":\"OPEN\",\"author\":{\"login\":\"dana\"},\"assignees\":[],\"labels\":[],\"url\":\"https://github.com/acme/widgets/issues/42\",\"updatedAt\":\"2026-11-21T10:00:00Z\",\"body\":\"It is.\",\"comments\":[]}"},
      {"args":["issue","view","43"],"stderr":"GraphQL: Could not resolve to an issue or pull request with the number of 43.","exit":1}
    ]}"#;
    let mut w = World::new(rules);
    let thread = local_thread(&w);
    let project = w.project;
    let link = |key: &str| ForgeCommand::LinkIssue { thread, project: Some(project), tracker: TrackerKind::GitHub, key: key.into() };
    let states = links(&w, link("#42"));
    let issue = states.iter().find(|s| s.link.kind == LinkKind::Issue).expect("the issue is linked");
    assert_eq!((issue.link.key.as_str(), issue.link.title.as_str()), ("#42", "Search is slow"));
    assert_eq!(issue.link.url, "https://github.com/acme/widgets/issues/42");
    assert!(issue.link.manual);
    w.wait("the link on the thread", |w| w.threads.get(&thread).is_some_and(|t| t.links.iter().any(|l| l.key == "#42")));
    // Linking it again changes nothing; an unknown issue says why.
    assert_eq!(links(&w, link("42")).iter().filter(|s| s.link.kind == LinkKind::Issue).count(), 1);
    assert!(w.forge(link("43")).unwrap_err().contains("43"));
}
