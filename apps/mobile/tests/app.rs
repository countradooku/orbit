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
    app.press("More").unwrap();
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
