//! The app headless (NSH's driver, the real engine without a window)
//! against a real host in process: the engine, its sharing listener and
//! WebSocket server on an ephemeral port. Nothing is mocked between the
//! screens, the core and the wire.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossfire::mpsc;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use orbit_core::provider::SessionHandle;
use orbit_core::{EngineHandle, EngineOptions};
use orbit_net::host::HostControl;
use orbit_net::share::Share;
use orbit_proto::*;

const WAIT: Duration = Duration::from_secs(20);

type Sessions = Arc<Mutex<Vec<(ThreadId, orbit_core::provider::EventSender, crossfire::Rx<mpsc::Array<orbit_core::provider::SessionInput>>)>>>;

/// An engine whose agents the test plays: each session's event sender and
/// input, by thread.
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

/// A thread titled `title`, with one message sent.
fn thread(engine: &EngineHandle, title: &str) -> ThreadId {
    let Reply::Thread(id) = call(engine, Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false })
    else {
        panic!("no thread")
    };
    call(engine, Command::UpdateThread { id, patch: ThreadPatch { title: Some(title.into()), ..Default::default() } });
    call(engine, Command::Send { thread: id, text: format!("Hello from {title}"), attachments: vec![], steer: false });
    id
}

/// A host sharing itself on an ephemeral port: its share, address, the
/// key to pin and a fresh pairing code.
struct Host {
    _dir: tempfile::TempDir,
    engine: EngineHandle,
    sessions: Sessions,
    share: Arc<Share>,
    address: String,
    key: String,
}

impl Host {
    fn start() -> Host {
        let dir = tempfile::tempdir().unwrap();
        let (engine, sessions) = engine(dir.path());
        let share = Share::start(engine.clone(), Arc::new(HostControl::default()), dir.path());
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let status = share.command(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") }).unwrap();
        assert!(status.error.is_none(), "{status:?}");
        Host { _dir: dir, engine, sessions, share, address: format!("ws://127.0.0.1:{port}/"), key: status.key }
    }

    fn code(&self) -> String {
        self.share.command(ShareCommand::NewCode).unwrap().code.unwrap().code
    }

    fn link(&self) -> String {
        orbit_net::share::pair_link(&self.address, &self.code(), &self.key)
    }

    /// Waits for a device to ask to pair, and returns its request.
    fn pairing_request(&self) -> PairRequest {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(request) = self.share.status().pending.first().cloned() {
                return request;
            }
            assert!(Instant::now() < deadline, "no pairing request");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn allow(&self, request: &PairRequest) {
        self.share.command(ShareCommand::Confirm { request: request.id, accept: true }).unwrap();
    }

    /// The agent session of `thread`, once the engine started it.
    fn session(&self, thread: ThreadId) -> orbit_core::provider::EventSender {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some((_, events, _)) = self.sessions.lock().unwrap().iter().find(|(t, _, _)| *t == thread) {
                return events.clone();
            }
            assert!(Instant::now() < deadline, "no session started");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The agent in `thread` finishes its turn: the thread goes quiet.
    fn finish(&self, thread: ThreadId) {
        use crossfire::BlockingTxTrait as _;
        use orbit_core::provider::{AgentEvent, TurnOutcome};
        let events = self.session(thread);
        events.send((thread, AgentEvent::TurnStarted { prompt: None })).unwrap();
        events.send((thread, AgentEvent::TurnFinished { outcome: TurnOutcome::Completed, usage: Usage::default(), duration_ms: 5 })).unwrap();
    }

    /// The agent in `thread` asks to run `command`.
    fn ask_to_run(&self, thread: ThreadId, command: &str) {
        use crossfire::BlockingTxTrait as _;
        use orbit_core::provider::AgentEvent;
        let events = self.session(thread);
        events.send((thread, AgentEvent::TurnStarted { prompt: None })).unwrap();
        events
            .send((
                thread,
                AgentEvent::Request {
                    provider_ref: "r1".into(),
                    kind: RequestKind::Command { command: command.into(), cwd: "/work".into(), reason: String::new() },
                    choices: vec![],
                },
            ))
            .unwrap();
    }

    /// The answer the agent in `thread` got.
    fn answer(&self, thread: ThreadId) -> Decision {
        use orbit_core::provider::SessionInput;
        let deadline = Instant::now() + WAIT;
        loop {
            let got = {
                let sessions = self.sessions.lock().unwrap();
                let (_, _, input) = sessions.iter().find(|(t, _, _)| *t == thread).unwrap();
                input.recv_timeout(Duration::from_millis(100))
            };
            if let Ok(SessionInput::Resolve { decision, .. }) = got {
                return decision;
            }
            assert!(Instant::now() < deadline, "the agent never got the answer");
        }
    }
}

/// The app paired with `host` through its link, on the Inbox.
fn paired_app(host: &Host, data: &std::path::Path) -> Headless {
    let mut app = app(data);
    wait(&mut app, "Pair with a computer");
    app.type_text("id:pair-address", &host.link()).unwrap();
    app.press("Pair").unwrap();
    let request = host.pairing_request();
    host.allow(&request);
    wait(&mut app, "Inbox");
    app
}

/// The app on a fresh data folder.
fn app(data: &std::path::Path) -> Headless {
    let mut config = EngineConfig::new(Root::of::<orbit_mobile_app::App>());
    config.data_dir = Some(data.to_owned());
    // The phone layout but the tab row the desktops draw: the system tab
    // bar is a native view the headless driver cannot press.
    config.environment.os = nsh_core::platform::Os::Linux;
    Headless::start(config).unwrap()
}

/// Waits for `text` with the generous timeout the network needs.
fn wait(app: &mut Headless, text: &str) {
    app.wait_for_within(text, WAIT).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn a_link_pairs_with_the_digits_to_compare_and_shows_the_hosts_threads() {
    let host = Host::start();
    thread(&host.engine, "Fix the parser");
    let data = tempfile::tempdir().unwrap();
    let mut app = app(data.path());
    wait(&mut app, "Pair with a computer");

    app.type_text("id:pair-address", &host.link()).unwrap();
    app.press("Pair").unwrap();
    let request = host.pairing_request();
    // The phone shows the same digits as the host, to compare.
    wait(&mut app, "id:pair-digits");
    let digits = orbit_mobile_app::pair::spaced(&request.verify);
    wait(&mut app, &digits);
    host.allow(&request);

    // Home is the Inbox; the threads are a tab away.
    wait(&mut app, "Nothing needs you");
    app.press("Threads").unwrap();
    wait(&mut app, "Fix the parser");
    // The computer, how it is reached and what waits there.
    app.press("Computers").unwrap();
    wait(&mut app, "This device");
    wait(&mut app, "1 working");
}

#[test]
fn the_inbox_answers_a_request_in_place() {
    let host = Host::start();
    let asking = thread(&host.engine, "Needs a yes");
    host.ask_to_run(asking, "npm test");
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    wait(&mut app, "Run this command?");
    wait(&mut app, "npm test");
    app.press("Allow").unwrap();
    assert_eq!(host.answer(asking), Decision::Allow);
    wait(&mut app, "Nothing needs you");
}

#[test]
fn a_thread_action_offers_undo_and_a_thread_opens_its_timeline() {
    let host = Host::start();
    let quiet = thread(&host.engine, "Quiet one");
    host.finish(quiet);
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    app.press("Threads").unwrap();
    wait(&mut app, "Quiet one");
    app.press("label:More for Quiet one").unwrap();
    app.press("Pin").unwrap();
    wait(&mut app, "Pinned “Quiet one”");
    wait(&mut app, "Pinned · 1");
    app.press("Undo").unwrap();
    wait(&mut app, "Active · 1");

    // The timeline: the message the thread started with.
    app.press("label:Quiet one").unwrap();
    wait(&mut app, "Hello from Quiet one");
    app.press("Back").unwrap();
    wait(&mut app, "Active · 1");
}

#[test]
fn search_narrows_the_thread_list() {
    let host = Host::start();
    thread(&host.engine, "Fix the parser");
    thread(&host.engine, "Write the docs");
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    app.press("Threads").unwrap();
    wait(&mut app, "Write the docs");
    app.type_text("id:thread-search", "parser").unwrap();
    app.wait_until("the docs thread hidden", WAIT, |s| !s.shows("Write the docs")).unwrap();
    assert!(app.shows("Fix the parser"));
}

#[test]
fn forgetting_the_only_computer_goes_back_to_pairing() {
    let host = Host::start();
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    app.press("Computers").unwrap();
    wait(&mut app, "Forget on this phone");
    app.press("Forget on this phone").unwrap();
    wait(&mut app, "Pair with a computer");
}

#[test]
fn a_wrong_code_says_what_a_code_looks_like() {
    let data = tempfile::tempdir().unwrap();
    let mut app = app(data.path());
    wait(&mut app, "Pair with a computer");
    app.type_text("id:pair-address", "127.0.0.1:9").unwrap();
    app.type_text("id:pair-code", "nope").unwrap();
    app.press("Pair").unwrap();
    wait(&mut app, "id:pair-error");
    assert!(app.screen().texts().iter().any(|t| t.contains("eight letters and digits")), "{:?}", app.screen().texts());
}

#[test]
fn an_orbit_pair_link_that_opens_the_app_fills_the_form() {
    let data = tempfile::tempdir().unwrap();
    let mut app = app(data.path());
    wait(&mut app, "Pair with a computer");
    app.send_url_scheme("orbit://pair?host=127.0.0.1:7841&code=ABCD-EFGH");
    wait(&mut app, "ABCD-EFGH");
}

/// The agent in `thread` starts a turn and keeps it running.
fn start_turn(host: &Host, thread: ThreadId) {
    use crossfire::BlockingTxTrait as _;
    use orbit_core::provider::AgentEvent;
    host.session(thread).send((thread, AgentEvent::TurnStarted { prompt: None })).unwrap();
}

/// `thread`'s items on the host.
fn host_items(host: &Host, thread: ThreadId) -> Vec<Item> {
    match call(&host.engine, Command::ReadTimeline { id: thread, after: None, limit: 0 }) {
        Reply::Timeline { items, .. } => items,
        other => panic!("{other:?}"),
    }
}

fn wait_on_host(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Opens `title` from the Threads tab.
fn open_thread(app: &mut Headless, title: &str) {
    app.press("Threads").unwrap();
    wait(app, title);
    app.press(&format!("label:{title}")).unwrap();
}

#[test]
fn the_composer_continues_lists_queues_stops_and_changes_settings() {
    let host = Host::start();
    let busy = thread(&host.engine, "Busy one");
    start_turn(&host, busy);
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    open_thread(&mut app, "Busy one");
    wait(&mut app, "Hello from Busy one");

    // A new line in a list starts the next item, as on the desktop.
    app.type_text("id:composer-input", "- first\n").unwrap();
    app.type_text("id:composer-input", "second").unwrap();
    app.press("Send").unwrap();
    // The turn runs: the message waits in the queue.
    wait(&mut app, "Queued · 1");
    wait_on_host("the queued message", || {
        host_items(&host, busy)
            .iter()
            .any(|i| i.status == ItemStatus::Queued && matches!(&i.body, ItemBody::User(m) if m.text == "- first\n- second"))
    });
    app.press("Remove").unwrap();
    app.wait_for_gone("Queued · 1", WAIT).unwrap_or_else(|e| panic!("{e}"));

    // A photo from the system's picker goes with the next message.
    app.on_pick(|_| vec![nsh_core::picker::PickedFile::new("shot.png", "image/png", nsh_core::ImageData::new(vec![137u8, 80, 78, 71]))]);
    app.press("Photo").unwrap();
    wait(&mut app, "shot.png");
    app.type_text("id:composer-input", "See this").unwrap();
    app.press("Send").unwrap();
    wait_on_host("the message with its photo", || {
        host_items(&host, busy).iter().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == "See this" && m.attachments.len() == 1))
    });

    // Stop, then Force stop once the agent hasn't stopped for a while.
    app.press("Stop").unwrap();
    wait(&mut app, "Force stop");
    app.press("Force stop").unwrap();
    app.wait_for_gone("Stop", WAIT).unwrap_or_else(|e| panic!("{e}"));

    // The chips open the thread's settings; the host takes the change.
    app.press("label:Thread settings").unwrap();
    wait(&mut app, "Full access");
    app.press("label:Full access").unwrap();
    wait(&mut app, "label:Full access, selected");
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git").args(args).current_dir(dir).status().unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A committed git repository as a project on `host`, and a thread titled
/// `title` in it with one message sent.
fn project_thread(host: &Host, repo: &std::path::Path, title: &str) -> ThreadId {
    git(repo, &["init", "-q", "-b", "main"]);
    git(repo, &["config", "user.email", "t@t"]);
    git(repo, &["config", "user.name", "t"]);
    git(repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "init"]);
    let Reply::Project(project) = call(&host.engine, Command::AddProject { path: repo.display().to_string() }) else { panic!() };
    let Reply::Thread(id) = call(&host.engine, Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    call(&host.engine, Command::UpdateThread { id, patch: ThreadPatch { title: Some(title.into()), ..Default::default() } });
    call(&host.engine, Command::Send { thread: id, text: format!("Hello from {title}"), attachments: vec![], steer: false });
    id
}

#[test]
fn changes_show_the_diff_take_comments_and_revert_a_file() {
    let host = Host::start();
    let repo = tempfile::tempdir().unwrap();
    let id = project_thread(&host, repo.path(), "Edits");
    host.finish(id);
    std::fs::write(repo.path().join("a.txt"), "ONE\ntwo\nthree\n").unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    open_thread(&mut app, "Edits");
    app.press("Changes").unwrap();
    wait(&mut app, "This thread");
    // The agent changed nothing; the working tree did.
    app.press("Uncommitted").unwrap();
    wait(&mut app, "1 file · +1 −1");
    wait(&mut app, "+ONE");

    // A comment on the changed line goes to the agent with its quote.
    app.press("label:1 +ONE").unwrap();
    wait(&mut app, "Comment on line 1");
    app.type_text("id:review-comment", "Keep it lowercase.").unwrap();
    app.press("Add comment").unwrap();
    app.press("Send 1 comment").unwrap();
    wait_on_host("the comment", || {
        host_items(&host, id).iter().any(|i| matches!(&i.body, ItemBody::User(m) if m.text.contains("Keep it lowercase.") && m.text.contains("+ONE")))
    });

    // Revert asks for a second tap, then the file is as it was.
    app.press("Revert file").unwrap();
    app.press("Confirm revert").unwrap();
    wait(&mut app, "No changes.");
    assert_eq!(std::fs::read_to_string(repo.path().join("a.txt")).unwrap(), "one\ntwo\nthree\n");
}

#[test]
fn files_browse_folders_find_by_name_and_show_highlighted_text() {
    let host = Host::start();
    let repo = tempfile::tempdir().unwrap();
    let id = project_thread(&host, repo.path(), "Browsing");
    host.finish(id);
    std::fs::create_dir(repo.path().join("src")).unwrap();
    std::fs::write(repo.path().join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    open_thread(&mut app, "Browsing");
    app.press("Files").unwrap();
    wait(&mut app, "src/");
    wait(&mut app, "a.txt");
    app.press("label:src/").unwrap();
    wait(&mut app, "lib.rs");
    app.press("label:src/lib.rs").unwrap();
    app.wait_until("the file's text", WAIT, |s| s.texts().iter().any(|t| t.contains("pub fn answer() -> u32 { 42 }")))
        .unwrap_or_else(|e| panic!("{e}"));
    app.press("Back").unwrap();
    app.press("Back").unwrap();
    app.type_text("id:file-search", "lib").unwrap();
    wait(&mut app, "label:src/lib.rs");
}

#[cfg(unix)]
#[test]
fn the_more_tab_answers_a_workflow_and_shows_usage() {
    use crossfire::BlockingTxTrait as _;
    use orbit_core::provider::{AgentEvent, TurnOutcome};
    let host = Host::start();
    let spender = thread(&host.engine, "Spender");
    let events = host.session(spender);
    events.send((spender, AgentEvent::TurnStarted { prompt: None })).unwrap();
    let usage = Usage { input_tokens: 2000, output_tokens: 500, cost_micros: 120_000, ..Default::default() };
    events.send((spender, AgentEvent::TurnFinished { outcome: TurnOutcome::Completed, usage, duration_ms: 5 })).unwrap();
    let gate = "title = \"Gate\"\n\n[[step]]\nid = \"ask\"\nask = \"Ship it?\"\nchoices = [\"Ship\", \"Hold\"]\n";
    call(&host.engine, Command::Workflow(WorkflowCommand::Save { name: "gate".into(), source: gate.into() }));
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    let Reply::Workflow(WorkflowReply::Started(run)) =
        call(&host.engine, Command::Workflow(WorkflowCommand::Start { workflow: "gate".into(), input: String::new(), key: String::new() }))
    else {
        panic!()
    };

    app.press("More").unwrap();
    wait(&mut app, "1 need you");
    app.press("Workflows").unwrap();
    wait(&mut app, "Ship it?");
    app.press("Ship").unwrap();
    wait_on_host("the answer", || {
        let Reply::Workflow(WorkflowReply::Runs(runs)) = call(&host.engine, Command::Workflow(WorkflowCommand::Runs { workflow: "gate".into(), limit: 5 }))
        else {
            return false;
        };
        runs.iter().any(|r| r.id == run && r.status == WorkflowStatus::Succeeded)
    });
    wait(&mut app, "succeeded");
    app.press("Back").unwrap();

    app.press("Usage").unwrap();
    wait(&mut app, "2.5k tokens · $0.12");
}

#[cfg(unix)]
#[path = "../../../crates/orbit-mobile/tests/support/fake_gh.rs"]
mod fake_gh;

#[cfg(unix)]
#[test]
fn pull_requests_merge_and_issues_are_triaged_from_the_phone() {
    let host = Host::start();
    let root = tempfile::tempdir().unwrap();
    let gh = fake_gh::fake_gh(&root.path().join("bin"));
    let mut settings = host.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap().settings;
    settings.advanced.gh_binary = gh.display().to_string();
    call(&host.engine, Command::UpdateSettings { settings });
    let repo = root.path().join("widgets");
    std::fs::create_dir_all(&repo).unwrap();
    project_thread(&host, &repo, "Widgets");
    git(&repo, &["remote", "add", "origin", "https://github.com/acme/widgets.git"]);
    let calls = || std::fs::read_to_string(root.path().join("bin/calls")).unwrap_or_default();
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());

    app.press("More").unwrap();
    app.press("Pull requests").unwrap();
    wait(&mut app, "Make search fast");
    app.press("label:Make search fast").unwrap();
    wait(&mut app, "Ready to merge");
    wait(&mut app, "test · failed");
    // Its changed files, read only.
    app.press("Changed files (3)").unwrap();
    wait(&mut app, "+fn search() {}");
    app.press("Back").unwrap();
    app.type_text("id:pr-reply", "Lovely").unwrap();
    app.press("Comment").unwrap();
    wait(&mut app, "Commented");
    // The notice goes after a few seconds; it covers the buttons meanwhile.
    app.wait_for_gone("Commented", WAIT).unwrap_or_else(|e| panic!("{e}"));
    app.press("label:Merge").unwrap();
    wait_on_host("the merge", || calls().contains("pr merge 7 --squash"));
    assert!(calls().contains("Lovely"));
    app.press("Back").unwrap();
    app.press("Back").unwrap();

    app.press("Issues").unwrap();
    wait(&mut app, "gh skill writes namespaced lock keys for flat installations, breaking skills update");
    app.press("label:gh skill writes namespaced lock keys for flat installations, breaking skills update").unwrap();
    wait(&mut app, "Triage");
    app.press("Close issue").unwrap();
    wait_on_host("the issue closed", || calls().contains("issue close"));
}

#[cfg(unix)]
#[test]
fn a_terminal_opens_in_the_threads_folder_and_runs_what_is_typed() {
    let host = Host::start();
    let repo = tempfile::tempdir().unwrap();
    let id = project_thread(&host, repo.path(), "Shell work");
    host.finish(id);
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    open_thread(&mut app, "Shell work");
    app.press("Terminal").unwrap();
    wait(&mut app, "No terminals are open.");
    app.press("New terminal").unwrap();
    wait(&mut app, "Watch only");
    app.type_text("label:Terminal", "echo hi-$((40+2)) && pwd\n").unwrap();
    wait(&mut app, "hi-42");
    // The key bar sends what a phone's keyboard can't.
    app.press("^C").unwrap();
    // Back on the list, it is there.
    app.press("Back").unwrap();
    wait(&mut app, "New terminal");
    app.wait_until("the terminal listed", WAIT, |s| s.texts().iter().any(|t| t.contains(" · /") || t.contains("Shell ·") || t.contains("sh ·")))
        .unwrap_or_else(|e| panic!("{e}"));
}

/// Whether `thread` is pinned on the host.
fn pinned_on_host(host: &Host, thread: ThreadId) -> bool {
    let subscribed = block_on(host.engine.subscribe(0, 0)).unwrap();
    subscribed.snapshot.is_some_and(|s| s.threads.iter().any(|t| t.id == thread && t.pinned))
}

#[test]
fn in_the_background_the_connection_closes_and_changes_wait_to_be_sent() {
    use nsh_core::platform::Lifecycle;
    let host = Host::start();
    let quiet = thread(&host.engine, "Quiet one");
    host.finish(quiet);
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    app.press("Threads").unwrap();
    wait(&mut app, "Active · 1");

    // The app goes to the background: no connection while away.
    app.set_environment("background", |e| e.lifecycle = Lifecycle::Background).unwrap();
    wait(&mut app, "Offline");

    // Pinning while away shows at once and waits, marked on its row.
    app.press("label:More for Quiet one").unwrap();
    app.press("Pin").unwrap();
    wait(&mut app, "Pinned · 1");
    wait(&mut app, "1 change waiting to send");
    assert!(app.screen().texts().iter().any(|t| t.ends_with("· waiting to send")), "{:?}", app.screen().texts());
    assert!(!pinned_on_host(&host, quiet));
    app.press("id:outbox-strip").unwrap();
    wait(&mut app, "Pin the thread");
    app.press("Back").unwrap();

    // In front again: it reconnects at once, sends, and the strip goes.
    app.set_environment("foreground", |e| e.lifecycle = Lifecycle::Active).unwrap();
    app.wait_until("the queue sent", WAIT, |s| !s.shows("1 change waiting to send")).unwrap();
    wait_on_host("the pin", || pinned_on_host(&host, quiet));
}

#[test]
fn diagnostics_copy_what_the_phone_knows_and_nothing_secret() {
    let host = Host::start();
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    app.press("More").unwrap();
    app.press("Diagnostics").unwrap();
    wait(&mut app, "No crashes. Good.");
    app.press("Copy diagnostics").unwrap();
    wait(&mut app, "Copied");
    let copied = app.screen().clipboard().unwrap_or_default().to_owned();
    assert!(copied.starts_with("Orbit mobile diagnostics"), "{copied}");
    assert!(copied.contains("Computers (1)") && copied.contains("This device"), "{copied}");
    assert!(copied.contains("Changes waiting to be sent: 0"), "{copied}");
    let port = host.address.trim_end_matches('/').rsplit(':').next().unwrap().to_owned();
    assert!(!copied.contains(&format!("127.0.0.1:{port}")), "no address: {copied}");
}

#[test]
fn a_tablet_splits_the_thread_beside_the_list_and_keeps_it_open_through_resizes() {
    use nsh_core::prelude::{Size, px};
    let host = Host::start();
    let quiet = thread(&host.engine, "Quiet one");
    host.finish(quiet);
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());

    // A tablet in landscape: the list is a sidebar, the thread opens beside it.
    app.set_viewport(Size::new(px(1024.0), px(768.0))).unwrap();
    wait(&mut app, "id:sidebar");
    wait(&mut app, "Choose a thread, or answer what needs you in the Inbox.");
    app.press("Threads").unwrap();
    wait(&mut app, "Active · 1");
    app.press("label:Quiet one").unwrap();
    wait(&mut app, "Hello from Quiet one");
    assert!(app.shows("Active · 1"), "the list stays beside the thread");
    assert!(!app.shows("Back"), "nothing was pushed");

    // Wider: the thread's Changes sit beside its timeline.
    app.set_viewport(Size::new(px(1366.0), px(1024.0))).unwrap();
    wait(&mut app, "id:detail");
    app.press("Changes").unwrap();
    wait(&mut app, "id:side-panel");
    assert!(app.shows("Hello from Quiet one"));

    // A phone's width again (Slide Over, a folded phone): the thread is
    // the page on top, with Back.
    app.set_viewport(Size::new(px(390.0), px(844.0))).unwrap();
    wait(&mut app, "Back");
    wait(&mut app, "Hello from Quiet one");
    assert!(!app.shows("id:sidebar"));
    app.press("Back").unwrap();
    wait(&mut app, "Active · 1");

    // And back to the split: the stack's top thread moves beside the list.
    app.press("label:Quiet one").unwrap();
    wait(&mut app, "Back");
    app.set_viewport(Size::new(px(1024.0), px(768.0))).unwrap();
    wait(&mut app, "id:detail");
    wait(&mut app, "Hello from Quiet one");
    assert!(!app.shows("Back"));
}

#[test]
fn a_hardware_keyboard_drives_the_app_with_the_desktop_keys_and_lists_them() {
    let host = Host::start();
    let quiet = thread(&host.engine, "Quiet one");
    host.finish(quiet);
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());

    // ⌘2 (Ctrl+2 here): the Threads tab.
    app.press_key("mod+2").unwrap();
    wait(&mut app, "Active · 1");
    // ⇧⌘]: the next thread opens.
    app.press_key("shift+mod+]").unwrap();
    wait(&mut app, "Hello from Quiet one");
    // ⌥⌘P pins the open thread, with its Undo.
    app.press_key("alt+mod+p").unwrap();
    wait(&mut app, "Pinned “Quiet one”");
    // ⌘[ goes back.
    app.press_key("mod+[").unwrap();
    wait(&mut app, "Pinned · 1");
    // ⌘1 / ⌘I: the Inbox.
    app.press_key("mod+i").unwrap();
    wait(&mut app, "Nothing needs you");

    // ⌘/ lists them, as this keyboard prints them; Escape closes the list.
    app.press_key("mod+/").unwrap();
    wait(&mut app, "id:shortcuts");
    wait(&mut app, "Ctrl+Shift+]");
    assert!(app.shows("Next thread that needs you"));
    app.press_key("escape").unwrap();
    app.wait_until("the list closed", WAIT, |s| !s.shows("id:shortcuts")).unwrap();

    // Also from More, for those who don't know ⌘/.
    app.press("More").unwrap();
    app.press("Keyboard shortcuts").unwrap();
    wait(&mut app, "id:shortcuts");
    app.press("Done").unwrap();
    app.wait_until("the list closed", WAIT, |s| !s.shows("id:shortcuts")).unwrap();
}

/// Every node of the accessibility tree (its type is the driver's own).
macro_rules! accessibility_nodes {
    ($app:expr) => {{
        let mut nodes = Vec::new();
        let mut stack: Vec<_> = $app.screen().accessibility(None).unwrap().into_iter().collect();
        while let Some(node) = stack.pop() {
            stack.extend(node.children.iter().cloned());
            nodes.push(node);
        }
        nodes
    }};
}

#[test]
fn screen_readers_hear_named_buttons_and_large_text_and_dark_mode_keep_working() {
    use nsh_core::AccessibilityRole;
    let host = Host::start();
    let quiet = thread(&host.engine, "Quiet one");
    host.finish(quiet);
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app(&host, data.path());
    for tab in ["Threads", "Computers", "More", "Inbox"] {
        app.press(tab).unwrap();
        if tab == "Threads" {
            wait(&mut app, "Active · 1");
        }
        let unnamed: Vec<_> = accessibility_nodes!(app)
            .into_iter()
            .filter(|n| n.role == Some(AccessibilityRole::Button) && n.name.trim().is_empty())
            .collect();
        assert!(unnamed.is_empty(), "{tab}: buttons without a name: {unnamed:#?}");
    }

    // The thread's row reads its title, then its state.
    app.press("Threads").unwrap();
    wait(&mut app, "Active · 1");
    let row = accessibility_nodes!(app).into_iter().find(|n| n.label.as_deref() == Some("Quiet one")).expect("the row");
    assert_eq!(row.role, Some(AccessibilityRole::Button));
    assert!(row.description.as_deref().is_some_and(|d| !d.is_empty()), "{row:#?}");

    // The largest accessibility text size and dark mode: the same screens.
    app.set_environment("largest text, dark", |e| {
        e.font_scale = 3.1;
        e.color_scheme = nsh_core::platform::ColorScheme::Dark;
    })
    .unwrap();
    wait(&mut app, "Active · 1");
    app.press("label:Quiet one").unwrap();
    wait(&mut app, "Hello from Quiet one");
}

/// The app paired with `host`, with the dictation modules' fakes: nsh-extra's
/// recognizer (the test speaks into it) and the app's recorder.
fn paired_app_that_listens(host: &Host, data: &std::path::Path) -> Headless {
    let mut config = EngineConfig::new(Root::of::<orbit_mobile_app::App>());
    config.data_dir = Some(data.to_owned());
    config.environment.os = nsh_core::platform::Os::Linux;
    config.ui_sets = vec![nsh_extra::registry(), orbit_mobile_voice::registry()];
    let mut app = Headless::start(config).unwrap();
    wait(&mut app, "Pair with a computer");
    app.type_text("id:pair-address", &host.link()).unwrap();
    app.press("Pair").unwrap();
    let request = host.pairing_request();
    host.allow(&request);
    wait(&mut app, "Inbox");
    app
}

fn composer_text(app: &Headless) -> String {
    app.screen().input_text("id:composer-input").unwrap().unwrap_or_default().to_owned()
}

#[test]
fn dictation_fills_the_draft_on_the_phone_and_sends_the_recording_to_the_computer_when_picked() {
    let host = Host::start();
    let quiet = thread(&host.engine, "Talk to me");
    host.finish(quiet);
    let data = tempfile::tempdir().unwrap();
    let mut app = paired_app_that_listens(&host, data.path());
    open_thread(&mut app, "Talk to me");
    wait(&mut app, "Hello from Talk to me");

    // On the phone (the default): the words show as they come, Done puts
    // them into the draft, capitalised.
    app.press("Dictate").unwrap();
    wait(&mut app, "Listening…");
    app.call_fake("nsh-extra/speech", "hear", &["fix the parser".into()]).unwrap();
    wait(&mut app, "fix the parser");
    app.press("Done").unwrap();
    app.wait_for_gone("id:dictation", WAIT).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(composer_text(&app), "Fix the parser");

    // More words continue the draft; Cancel drops them.
    app.press("Dictate").unwrap();
    app.call_fake("nsh-extra/speech", "hear", &["and the tests".into()]).unwrap();
    wait(&mut app, "and the tests");
    app.press("Done").unwrap();
    app.wait_for_gone("id:dictation", WAIT).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(composer_text(&app), "Fix the parser and the tests");
    app.press("Dictate").unwrap();
    app.call_fake("nsh-extra/speech", "hear", &["never mind".into()]).unwrap();
    wait(&mut app, "never mind");
    app.press("Cancel dictation").unwrap();
    app.wait_for_gone("id:dictation", WAIT).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(composer_text(&app), "Fix the parser and the tests");

    // A refusal says where to allow it, and the draft stays.
    app.press("Dictate").unwrap();
    wait(&mut app, "Listening…");
    app.call_fake("nsh-extra/speech", "end", &["not-allowed".into()]).unwrap();
    wait(&mut app, "text:/Allow it in Settings/");
    // The notice goes after a while.
    app.wait(Duration::from_secs(5)).unwrap();
    assert_eq!(composer_text(&app), "Fix the parser and the tests");
    // The session asked for interim results in the user's language.
    let requests = app.call_fake("nsh-extra/speech", "requests", &[]).unwrap();
    assert!(requests.as_array().is_some_and(|r| r.len() == 4 && r.iter().all(|r| r["interim"] == true)), "{requests}");

    // Picking the computer: its models are asked for, and this test host
    // says it has no speech recognition.
    app.press("Back").unwrap();
    app.press("More").unwrap();
    app.press("label:Dictation").unwrap();
    wait(&mut app, "On this phone");
    app.press("label:On the computer").unwrap();
    wait(&mut app, "label:On the computer, selected");
    wait(&mut app, "text:/no speech recognition/");

    // Dictating now records for the computer and sends it there.
    app.press("Back").unwrap();
    open_thread(&mut app, "Talk to me");
    app.press("Dictate").unwrap();
    wait(&mut app, "Recording for the computer…");
    app.call_fake("orbit-mobile-voice/recorder", "hear", &[1.0.into()]).unwrap();
    app.press("Done").unwrap();
    wait(&mut app, "text:/no speech recognition/");
    // The notice goes after a while.
    app.wait(Duration::from_secs(5)).unwrap();
    app.wait_for_gone("id:dictation", WAIT).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(app.call_fake("orbit-mobile-voice/recorder", "recordings", &[]).unwrap(), 1);
    // No speech session ran for it: the recording went only to the host.
    let requests = app.call_fake("nsh-extra/speech", "requests", &[]).unwrap();
    assert_eq!(requests.as_array().map(Vec::len), Some(4));

    // A refused microphone ends the recording with the reason.
    app.press("Dictate").unwrap();
    wait(&mut app, "Recording for the computer…");
    app.call_fake("orbit-mobile-voice/recorder", "fail", &["not-allowed".into()]).unwrap();
    wait(&mut app, "text:/Allow it in Settings/");
    app.wait_for_gone("id:dictation", WAIT).unwrap_or_else(|e| panic!("{e}"));
}
