//! The mobile core's code surfaces against a real host in process (the
//! engine and its WebSocket server on an ephemeral port): the composer and
//! its queue, attachments, the pickers, and the other surfaces as they land.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crossfire::mpsc;
use orbit_core::provider::{AgentEvent, EventSender, SessionHandle, SessionInput};
use orbit_core::{EngineHandle, EngineOptions};
use orbit_mobile::*;
use orbit_proto::*;

#[cfg(unix)]
#[path = "support/fake_gh.rs"]
mod fake_gh;
#[cfg(unix)]
use fake_gh::fake_gh;

const WAIT: Duration = Duration::from_secs(15);

type Sessions = Arc<Mutex<Vec<(ThreadId, EventSender, crossfire::Rx<mpsc::Array<SessionInput>>)>>>;

/// An engine whose agent sessions the test drives.
fn engine(dir: &std::path::Path) -> (EngineHandle, Sessions) {
    let sessions: Sessions = Arc::default();
    let keep = sessions.clone();
    let engine = EngineHandle::start_with(
        EngineOptions { data_dir: dir.to_owned(), probe_providers: false },
        Box::new(move |_, spec, events| {
            let (input, rx) = mpsc::bounded_blocking(16);
            keep.lock().unwrap().push((spec.thread, events, rx));
            SessionHandle { input }
        }),
    )
    .unwrap();
    (engine, sessions)
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

fn call(engine: &EngineHandle, command: Command) -> Reply {
    block_on(engine.call(command)).unwrap().unwrap_or_else(|e| panic!("{e}"))
}

fn session(sessions: &Sessions, thread: ThreadId) -> EventSender {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some((_, events, _)) = sessions.lock().unwrap().iter().find(|(t, _, _)| *t == thread) {
            return events.clone();
        }
        assert!(Instant::now() < deadline, "no session started");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A host on an ephemeral port with a fixed token.
fn token_host(engine: EngineHandle, token: &str) -> String {
    let token = token.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            orbit_net::server::serve_on(engine, listener, token).await.unwrap();
        })
    });
    format!("ws://{}/", rx.recv().unwrap())
}

/// What the code stream said, kept for waiting on.
#[derive(Default)]
struct Heard {
    updates: Mutex<Vec<CodeUpdate>>,
    notices: Mutex<Vec<String>>,
    changed: Condvar,
}

impl Heard {
    fn wait(&self, what: &str, done: impl Fn(&[CodeUpdate]) -> bool) {
        let deadline = Instant::now() + WAIT;
        let mut guard = self.updates.lock().unwrap();
        while !done(&guard) {
            let left = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| panic!("timed out waiting for {what}; heard {:#?}; notices {:?}", guard, self.notices.lock().unwrap()));
            guard = self.changed.wait_timeout(guard, left).unwrap().0;
        }
    }

    /// The newest composer heard for `thread`.
    fn composer(updates: &[CodeUpdate], thread: ThreadId) -> Option<&ComposerState> {
        updates.iter().rev().find_map(|u| match u {
            CodeUpdate::Composer(c) if c.thread == thread.0 => Some(c),
            _ => None,
        })
    }
}

/// A phone connected to a fresh host, reading the code stream.
struct Phone {
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    engine: EngineHandle,
    sessions: Sessions,
    core: Arc<OrbitCore>,
    heard: Arc<Heard>,
}

impl Phone {
    fn start() -> Phone {
        let host_dir = tempfile::tempdir().unwrap();
        let phone_dir = tempfile::tempdir().unwrap();
        let (engine, sessions) = engine(host_dir.path());
        let address = token_host(engine.clone(), "secret");
        let core = Arc::new(OrbitCore::new(phone_dir.path().to_string_lossy().into_owned(), new_cache_key()).unwrap());
        let heard = Arc::new(Heard::default());
        {
            let (updates, heard) = (core.code_updates(), heard.clone());
            std::thread::spawn(move || {
                block_on(async {
                    while let Some(update) = updates.next().await {
                        heard.updates.lock().unwrap().push(update);
                        heard.changed.notify_all();
                    }
                })
            });
        }
        {
            let (notices, heard) = (core.notices(), heard.clone());
            std::thread::spawn(move || {
                block_on(async {
                    while let Some(notice) = notices.next().await {
                        heard.notices.lock().unwrap().push(notice.message);
                    }
                })
            });
        }
        let host = core.add_host(address, "secret".into(), "Desk".into()).unwrap();
        core.connect(host.id).unwrap();
        let deadline = Instant::now() + WAIT;
        while core.connection().phase != ConnectionPhase::Connected {
            assert!(Instant::now() < deadline, "never connected");
            std::thread::sleep(Duration::from_millis(20));
        }
        Phone { _dirs: (host_dir, phone_dir), engine, sessions, core, heard }
    }

    /// A thread the phone knows, with one message sent.
    fn thread(&self, title: &str) -> ThreadId {
        let Reply::Thread(id) = call(&self.engine, Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false })
        else {
            panic!("no thread")
        };
        call(&self.engine, Command::UpdateThread { id, patch: ThreadPatch { title: Some(title.into()), ..Default::default() } });
        call(&self.engine, Command::Send { thread: id, text: format!("Hello from {title}"), attachments: vec![], steer: false });
        let deadline = Instant::now() + WAIT;
        while self.core.composer(id.0).is_none() {
            assert!(Instant::now() < deadline, "the phone never heard of the thread");
            std::thread::sleep(Duration::from_millis(20));
        }
        id
    }
}

#[test]
fn the_composer_queues_reorders_edits_and_stops() {
    use crossfire::BlockingTxTrait as _;
    let phone = Phone::start();
    let thread = phone.thread("Busy");
    let agent = session(&phone.sessions, thread);
    agent.send((thread, AgentEvent::TurnStarted { prompt: None })).unwrap();
    phone.core.open_timeline(thread.0);
    phone.heard.wait("a running composer", |u| Heard::composer(u, thread).is_some_and(|c| c.running));

    // While the turn runs, messages queue, in order.
    phone.core.send(thread.0, "first".into(), vec![]);
    phone.core.send(thread.0, "second".into(), vec![]);
    let queued = |u: &[CodeUpdate]| Heard::composer(u, thread).map(|c| c.queue.iter().map(|q| q.text.clone()).collect::<Vec<_>>());
    phone.heard.wait("two queued", |u| queued(u) == Some(vec!["first".into(), "second".into()]));

    // Reorder: the second goes first.
    let second = Heard::composer(&phone.heard.updates.lock().unwrap(), thread).unwrap().queue[1].id;
    phone.core.move_queued(thread.0, second, 0);
    phone.heard.wait("reordered", |u| queued(u) == Some(vec!["second".into(), "first".into()]));

    // Edit one, remove the other.
    let queue = Heard::composer(&phone.heard.updates.lock().unwrap(), thread).unwrap().queue.clone();
    phone.core.edit_queued(thread.0, queue[0].id, "second, edited".into());
    phone.core.remove_queued(thread.0, queue[1].id);
    phone.heard.wait("edited and removed", |u| queued(u) == Some(vec!["second, edited".into()]));

    // Stop asks the agent; Force stop ends the turn.
    phone.core.stop(thread.0);
    phone.core.force_stop(thread.0);
    phone.heard.wait("stopped", |u| Heard::composer(u, thread).is_some_and(|c| !c.running));
}

#[test]
fn attachments_upload_and_pickers_change_the_thread() {
    let phone = Phone::start();
    let thread = phone.thread("Quiet");
    phone.core.open_timeline(thread.0);
    phone.heard.wait("the composer", |u| Heard::composer(u, thread).is_some());

    let attachment = block_on(phone.core.upload(Upload { name: "shot.png".into(), mime: "image/png".into(), data: vec![1, 2, 3] })).unwrap();
    assert_eq!((attachment.name.as_str(), attachment.size), ("shot.png", 3));
    let too_big = Upload { name: "huge.bin".into(), mime: "application/octet-stream".into(), data: vec![0; MAX_UPLOAD_BYTES + 1] };
    assert!(block_on(phone.core.upload(too_big)).unwrap_err().message.contains("huge.bin"));
    phone.core.send(thread.0, "Look at this".into(), vec![attachment]);
    let deadline = Instant::now() + WAIT;
    loop {
        let rows = phone.core.timeline_rows(thread.0, 0, 100);
        if rows.iter().any(|r| r.text == "Look at this" && r.title == "1 attachment") {
            break;
        }
        assert!(Instant::now() < deadline, "the message never arrived: {rows:#?}");
        std::thread::sleep(Duration::from_millis(20));
    }

    phone.core.set_config(thread.0, ConfigChange::Access("full".into()));
    phone.core.set_config(thread.0, ConfigChange::Mode("plan".into()));
    phone.heard.wait("the new access and mode", |u| {
        Heard::composer(u, thread).is_some_and(|c| c.access_label() == "Full access" && c.mode_label() == "Plan")
    });
    phone.core.set_config(thread.0, ConfigChange::Access("root".into()));
    let deadline = Instant::now() + WAIT;
    while !phone.heard.notices.lock().unwrap().iter().any(|n| n.contains("isn’t offered")) {
        assert!(Instant::now() < deadline, "no notice for an unknown choice");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git").args(args).current_dir(dir).status().unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A git repository with two committed files, as a project on the phone's
/// host, and a thread in it.
fn project_thread(phone: &Phone, repo: &std::path::Path) -> ThreadId {
    git(repo, &["init", "-q", "-b", "main"]);
    git(repo, &["config", "user.email", "t@t"]);
    git(repo, &["config", "user.name", "t"]);
    git(repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("a.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n").unwrap();
    std::fs::write(repo.join("b.txt"), "bee\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "init"]);
    let Reply::Project(project) = call(&phone.engine, Command::AddProject { path: repo.display().to_string() }) else { panic!() };
    let Reply::Thread(id) = call(&phone.engine, Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    let deadline = Instant::now() + WAIT;
    while phone.core.composer(id.0).is_none() {
        assert!(Instant::now() < deadline, "the phone never heard of the thread");
        std::thread::sleep(Duration::from_millis(20));
    }
    id
}

fn host_items(phone: &Phone, thread: ThreadId) -> Vec<Item> {
    match call(&phone.engine, Command::ReadTimeline { id: thread, after: None, limit: 0 }) {
        Reply::Timeline { items, .. } => items,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_diff_reads_by_window_reverts_a_hunk_and_a_file_and_sends_comments() {
    let phone = Phone::start();
    let repo = tempfile::tempdir().unwrap();
    let thread = project_thread(&phone, repo.path());
    std::fs::write(repo.path().join("a.txt"), "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nTEN\n").unwrap();
    std::fs::write(repo.path().join("b.txt"), "bee\nbuzz\n").unwrap();

    let summary = block_on(phone.core.load_diff(thread.0, ReviewScope::Uncommitted)).unwrap();
    assert_eq!(summary.files.iter().map(|f| (f.path.as_str(), f.hunks)).collect::<Vec<_>>(), vec![("a.txt", 2), ("b.txt", 1)]);
    assert_eq!((summary.additions, summary.deletions), (3, 2));
    let rows = phone.core.diff_rows(thread.0, 0, summary.rows);
    assert_eq!(rows.len() as u32, summary.rows);
    assert!(rows.iter().any(|r| r.kind == DiffRowKind::Added && r.text == "ONE" && r.new_no == Some(1)));
    // A window past the end is empty.
    assert!(phone.core.diff_rows(thread.0, summary.rows, 10).is_empty());

    // A comment quotes the lines it is about and goes to the agent.
    let removed = rows.iter().position(|r| r.kind == DiffRowKind::Removed && r.text == "one").unwrap() as u32;
    let comment = phone.core.comment_at(thread.0, removed, removed + 1, "Why uppercase?".into()).unwrap();
    assert_eq!((comment.path.as_str(), comment.line, comment.before), ("a.txt", Some(1), true));
    assert_eq!(comment.excerpt, "@@ -1,1 +1,1 @@\n-one\n+ONE\n");
    phone.core.send_comments(thread.0, &[comment]);
    let deadline = Instant::now() + WAIT;
    while !host_items(&phone, thread)
        .iter()
        .any(|i| matches!(&i.body, ItemBody::User(m) if m.text.contains("Why uppercase?") && m.text.contains("```diff\n@@ -1,1 +1,1 @@\n-one\n+ONE\n```")))
    {
        assert!(Instant::now() < deadline, "the comments never reached the agent");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Revert the first change of a.txt, then the whole of b.txt.
    let summary = block_on(phone.core.revert_hunk(thread.0, 0, 0)).unwrap();
    assert_eq!(summary.files.iter().map(|f| (f.path.as_str(), f.hunks)).collect::<Vec<_>>(), vec![("a.txt", 1), ("b.txt", 1)]);
    assert!(std::fs::read_to_string(repo.path().join("a.txt")).unwrap().starts_with("one\n"));
    let summary = block_on(phone.core.revert_file(thread.0, 1)).unwrap();
    assert_eq!(summary.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["a.txt"]);
    assert_eq!(std::fs::read_to_string(repo.path().join("b.txt")).unwrap(), "bee\n");
}

/// Everything a terminal printed so far, from the code stream.
#[cfg(unix)]
fn terminal_output(updates: &[CodeUpdate], term: u64) -> Vec<u8> {
    updates
        .iter()
        .filter_map(|u| match u {
            CodeUpdate::TerminalOutput { term: t, data } if *t == term => Some(data.as_slice()),
            _ => None,
        })
        .flatten()
        .copied()
        .collect()
}

#[test]
fn files_list_read_and_search_in_the_threads_folder() {
    let phone = Phone::start();
    let repo = tempfile::tempdir().unwrap();
    let thread = project_thread(&phone, repo.path());
    std::fs::create_dir(repo.path().join("src")).unwrap();
    std::fs::write(repo.path().join("src/main.rs"), "fn main() {}\n").unwrap();

    let top = block_on(phone.core.list_dir(thread.0, String::new())).unwrap();
    assert_eq!(top.iter().map(|e| (e.path.as_str(), e.is_dir)).collect::<Vec<_>>(), vec![("src", true), ("a.txt", false), ("b.txt", false)]);
    let src = block_on(phone.core.list_dir(thread.0, "src".into())).unwrap();
    assert_eq!(src.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), vec!["src/main.rs"]);
    let file = block_on(phone.core.read_file(thread.0, "src/main.rs".into())).unwrap();
    assert_eq!(file.view, FileView::Text { text: "fn main() {}\n".into(), language: "rust".into(), truncated: false });
    let found = block_on(phone.core.find_files(thread.0, "main".into(), 20)).unwrap();
    assert!(found.iter().any(|f| f.path == "src/main.rs" && f.name == "main.rs"), "{found:?}");
    // Paths that leave the folder are refused.
    assert!(block_on(phone.core.read_file(thread.0, "../outside".into())).is_err());
}

/// Waits until `done` holds of what the core says now.
fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
const SLOW: &str = "[[step]]\nid = \"wait\"\nrun = \"sleep 30\"\n";

#[cfg(unix)]
const GATE: &str = "title = \"Gate\"\n\n[[step]]\nid = \"ask\"\nask = \"Go on?\"\nchoices = [\"Go\", \"Stop\"]\n\n[[step]]\nid = \"after\"\nrun = \"echo went\"\n";

#[cfg(unix)]
#[test]
fn workflow_runs_need_you_first_and_are_answered_paused_resumed_and_cancelled() {
    let phone = Phone::start();
    call(&phone.engine, Command::Workflow(WorkflowCommand::Save { name: "gate".into(), source: GATE.into() }));
    block_on(phone.core.refresh_workflows()).unwrap();
    assert!(phone.core.workflows().iter().any(|w| w.name == "gate" && w.title == "Gate" && w.error.is_empty()), "{:?}", phone.core.workflows());

    // A run waits on its question: the feed shows it first, with its choices.
    let first = block_on(phone.core.start_workflow("gate".into(), String::new())).unwrap();
    phone.heard.wait("the workflow changed", |u| u.contains(&CodeUpdate::Workflows));
    eventually("the question", || {
        phone.core.workflow_runs().first().is_some_and(|r| r.id == first && r.needs_you && r.question.as_ref().is_some_and(|q| q.choices == ["Go", "Stop"]))
    });
    phone.core.answer_workflow(first, "Go".into());
    eventually("the run to finish", || phone.core.workflow_runs().iter().any(|r| r.id == first && r.status == "succeeded"));

    // A running one is paused, resumed, then cancelled.
    call(&phone.engine, Command::Workflow(WorkflowCommand::Save { name: "slow".into(), source: SLOW.into() }));
    let second = block_on(phone.core.start_workflow("slow".into(), String::new())).unwrap();
    eventually("the slow run", || phone.core.workflow_runs().iter().any(|r| r.id == second && r.status == "running"));
    phone.core.pause_workflow(second);
    eventually("paused", || phone.core.workflow_runs().iter().any(|r| r.id == second && r.paused));
    phone.core.resume_workflow(second);
    eventually("resumed", || phone.core.workflow_runs().iter().any(|r| r.id == second && !r.paused && r.open));
    phone.core.cancel_workflow(second);
    eventually("cancelled", || phone.core.workflow_runs().iter().any(|r| r.id == second && r.status == "cancelled" && !r.open));
}

#[test]
fn usage_sums_the_turns_tokens_and_cost() {
    use crossfire::BlockingTxTrait as _;
    use orbit_core::provider::TurnOutcome;
    let phone = Phone::start();
    let thread = phone.thread("Spender");
    let agent = session(&phone.sessions, thread);
    agent.send((thread, AgentEvent::TurnStarted { prompt: None })).unwrap();
    let usage = Usage { input_tokens: 1200, output_tokens: 300, cost_micros: 25_000, ..Default::default() };
    agent.send((thread, AgentEvent::TurnFinished { outcome: TurnOutcome::Completed, usage, duration_ms: 5 })).unwrap();
    eventually("the turn's usage", || {
        block_on(phone.core.usage_summary(7)).is_ok_and(|s| s.total.tokens == 1500 && s.total.cost_micros == 25_000 && s.total.turns == 1)
    });
    let summary = block_on(phone.core.usage_summary(7)).unwrap();
    assert!(summary.days.iter().any(|d| d.tokens == 1500), "{summary:?}");
    // No account reports limits on this host; the board is empty, not an error.
    assert!(phone.core.usage_accounts().is_empty());
    phone.core.refresh_usage();
}

#[cfg(unix)]
#[test]
fn pull_requests_and_issues_list_open_review_merge_and_triage() {
    let phone = Phone::start();
    let root = tempfile::tempdir().unwrap();
    let gh = fake_gh(&root.path().join("bin"));
    let mut settings = phone.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap().settings;
    settings.advanced.gh_binary = gh.display().to_string();
    call(&phone.engine, Command::UpdateSettings { settings });
    let repo = root.path().join("widgets");
    std::fs::create_dir_all(&repo).unwrap();
    project_thread(&phone, &repo);
    git(&repo, &["remote", "add", "origin", "https://github.com/acme/widgets.git"]);
    let project = eventually_project(&phone);
    let calls = || std::fs::read_to_string(root.path().join("bin/calls")).unwrap_or_default();

    let (prs, stale) = block_on(phone.core.pull_requests(project, PrList::Open, true)).unwrap();
    assert_eq!(stale, None);
    assert_eq!(prs.iter().map(|p| (p.number, p.checks.as_str(), p.review.as_str())).collect::<Vec<_>>(), vec![(7, "1 failing", "Approved")]);
    let detail = block_on(phone.core.pull_request(project, 7)).unwrap();
    assert_eq!((detail.head_sha.as_str(), detail.can_merge), ("HEADSHA", true));
    assert_eq!(detail.checks.iter().map(|c| (c.name.as_str(), c.failed)).collect::<Vec<_>>(), vec![("test", true)]);
    assert_eq!(detail.conversation.iter().map(|c| (c.author.as_str(), c.what.as_str())).collect::<Vec<_>>(), vec![("bob", "approved"), ("carol", "commented")]);
    assert_eq!(detail.merge_methods, vec!["squash", "merge"]);

    block_on(phone.core.change_pull_request(project, 7, detail.head_sha.clone(), PrChange::Comment("Looks good from the phone".into()))).unwrap();
    block_on(phone.core.change_pull_request(project, 7, detail.head_sha.clone(), PrChange::Approve("LGTM".into()))).unwrap();
    assert!(block_on(phone.core.change_pull_request(project, 7, detail.head_sha.clone(), PrChange::RequestChanges(" ".into()))).is_err());
    block_on(phone.core.change_pull_request(project, 7, detail.head_sha.clone(), PrChange::Merge { method: "squash".into(), auto: false, delete_branch: false })).unwrap();
    let diff = block_on(phone.core.load_pr_diff(project, 7)).unwrap();
    assert_eq!(diff.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["search.rs"]);
    assert!(phone.core.diff_rows(diff.thread, 0, diff.rows).iter().any(|r| r.text == "fn search() {}"));
    let log = calls();
    assert!(log.contains("Looks good from the phone"), "{log}");
    assert!(log.contains("pulls/7/reviews") && log.contains("APPROVE"), "{log}");
    assert!(log.contains("pr merge 7 --squash"), "{log}");

    // Issues: the list, one read whole, and triage.
    let (issues, _) = block_on(phone.core.issues(Some(project), "github".into(), String::new(), true)).unwrap();
    assert_eq!(issues.len(), 2);
    let key = issues[0].key.clone();
    let issue = block_on(phone.core.issue(Some(project), "github".into(), key.clone())).unwrap();
    assert!(issue.body.contains("Describe the bug"));
    assert_eq!(issue.comments.len(), 2);
    block_on(phone.core.change_issue(Some(project), "github".into(), key.clone(), IssueChange::Comment("Seen on my phone".into()))).unwrap();
    block_on(phone.core.change_issue(Some(project), "github".into(), key.clone(), IssueChange::Close)).unwrap();
    let log = calls();
    assert!(log.contains("Seen on my phone") && log.contains("issue close"), "{log}");
}

/// The project the phone knows of (there is one).
#[cfg(unix)]
fn eventually_project(phone: &Phone) -> u64 {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(project) = phone.core.thread_list().projects.first() {
            return project.id;
        }
        assert!(Instant::now() < deadline, "the phone never heard of the project");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn a_terminal_opens_on_the_host_takes_input_and_shows_its_output_on_the_grid() {
    let phone = Phone::start();
    let folder = tempfile::tempdir().unwrap();
    let term = block_on(phone.core.open_terminal(folder.path().display().to_string(), 60, 10)).unwrap();
    assert!(block_on(phone.core.terminals()).unwrap().iter().any(|t| t.id == term && t.running));
    phone.core.terminal_input(term, b"echo hi-$((40+2))\r".to_vec());
    phone.heard.wait("the echo", |u| String::from_utf8_lossy(&terminal_output(u, term)).contains("hi-42"));
    let mut grid = VtGrid::new(60, 10, 1000);
    grid.feed(&terminal_output(&phone.heard.updates.lock().unwrap(), term));
    assert!((0..grid.line_count()).any(|i| grid.line_text(i) == "hi-42"), "{:?}", (0..grid.line_count()).map(|i| grid.line_text(i)).collect::<Vec<_>>());
    phone.core.resize_terminal(term, 80, 20);
    phone.core.close_terminal(term);
    phone.heard.wait("the terminal's end", |u| u.iter().any(|u| matches!(u, CodeUpdate::TerminalExited { term: t, .. } if *t == term)));
}

#[test]
fn dictation_on_the_computer_reaches_the_host_and_says_what_it_lacks() {
    let phone = Phone::start();
    // Refused on the phone: nothing is sent for an empty recording.
    let empty = block_on(phone.core.transcribe_on_host(DEFAULT_HOST_MODEL.into(), vec![], None)).unwrap_err();
    assert_eq!(empty.message, "Nothing was recorded.");
    // A second of audio reaches the host, which says what it can't do. Built
    // alone, this test host has no speech recognition; under
    // `cargo test --workspace` feature unification gives orbit-core orbitd's
    // speech recognition, and the host says the model isn't installed.
    let second = to_host_audio(&vec![0.0; 48_000], 48_000);
    let answer = block_on(phone.core.transcribe_on_host(DEFAULT_HOST_MODEL.into(), second, Some("en".into())));
    let error = answer.unwrap_err();
    assert_eq!(error.kind, MobileErrorKind::Host);
    let without_speech = error.message.contains("no speech recognition");
    assert!(without_speech || error.message.contains("installed on this host"), "{error:?}");
    let models = block_on(phone.core.host_speech_models());
    if without_speech {
        let models = models.unwrap_err();
        assert!(models.message.contains("no speech recognition"), "{models:?}");
    }
}
