//! The mobile core against a real host in process: the engine, its
//! WebSocket server and the sharing listener `orbitd` runs, on ephemeral
//! ports and temporary folders. Nothing is mocked between the core and the
//! wire.
//!
//! * a phone pairs with a code and the matching digits, connects with its
//!   token, sees the thread list and a timeline, and measures its ping;
//! * the next launch starts on the cached list and timeline with the host
//!   gone, and a cache opened with another key holds nothing;
//! * switching hosts replaces the list; suspending closes the connection
//!   and resuming brings it back.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crossfire::mpsc;
use orbit_core::provider::SessionHandle;
use orbit_core::{EngineHandle, EngineOptions};
use orbit_mobile::*;
use orbit_net::host::HostControl;
use orbit_net::share::Share;
use orbit_proto::*;

const WAIT: Duration = Duration::from_secs(15);

fn engine(dir: &std::path::Path) -> EngineHandle {
    EngineHandle::start_with(
        EngineOptions { data_dir: dir.to_owned(), probe_providers: false },
        Box::new(|_, _, _| {
            let (input, _rx) = mpsc::bounded_blocking(1);
            SessionHandle { input }
        }),
    )
    .unwrap()
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

fn call(engine: &EngineHandle, command: Command) -> Reply {
    block_on(engine.call(command)).unwrap().unwrap_or_else(|e| panic!("{e}"))
}

/// A thread titled `title` on `engine`, with one message sent.
fn thread(engine: &EngineHandle, title: &str) -> ThreadId {
    let Reply::Thread(id) = call(engine, Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false })
    else {
        panic!("no thread")
    };
    call(engine, Command::UpdateThread { id, patch: ThreadPatch { title: Some(title.into()), ..Default::default() } });
    call(engine, Command::Send { thread: id, text: format!("Hello from {title}"), attachments: vec![], steer: false });
    id
}

/// A plain host on an ephemeral port with a fixed token (what a paired
/// device's token gives access to).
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

#[derive(Debug, Clone)]
enum Heard {
    Connection(ConnectionState),
    Threads(ThreadListDiff),
    Timeline(TimelineDiff),
    Inbox(Vec<InboxItem>),
    Notice(String),
}

/// Reads one of the core's streams on its own thread, as an app's task
/// would, until the stream ends (the core is dropped).
fn read<T: Send + 'static>(subscription: Arc<Subscription<T>>, recorder: Arc<Recorder>, heard: fn(T) -> Heard) {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(async {
            while let Some(event) = subscription.next().await {
                recorder.push(heard(event));
            }
        });
    });
}

/// A core on `dir` whose streams `recorder` hears.
fn open(dir: &std::path::Path, key: Vec<u8>, recorder: &Arc<Recorder>) -> Arc<OrbitCore> {
    let core = Arc::new(OrbitCore::new(dir.to_string_lossy().into_owned(), key).unwrap());
    read(core.connection_updates(), recorder.clone(), Heard::Connection);
    read(core.thread_updates(), recorder.clone(), Heard::Threads);
    read(core.timeline_updates(), recorder.clone(), Heard::Timeline);
    read(core.inbox_updates(), recorder.clone(), |update| Heard::Inbox(update.items));
    read(core.notices(), recorder.clone(), |notice| Heard::Notice(notice.message));
    core
}

/// Records what the core says and keeps a copy of the thread list, applied
/// from the diffs exactly as an app would.
#[derive(Default)]
struct Recorder {
    heard: Mutex<(Vec<Heard>, Vec<ThreadRow>)>,
    changed: Condvar,
}

impl Recorder {
    fn push(&self, heard: Heard) {
        let mut guard = self.heard.lock().unwrap();
        if let Heard::Threads(diff) = &heard {
            let list = &mut guard.1;
            if diff.reset {
                list.clear();
            }
            list.retain(|r| !diff.removed.contains(&r.id) && !diff.upserted.iter().any(|u| u.id == r.id));
            list.extend(diff.upserted.iter().cloned());
        }
        guard.0.push(heard);
        self.changed.notify_all();
    }

    /// Waits until `done` holds for what was heard and the applied list.
    fn wait(&self, what: &str, done: impl Fn(&[Heard], &[ThreadRow]) -> bool) {
        let deadline = Instant::now() + WAIT;
        let mut guard = self.heard.lock().unwrap();
        while !done(&guard.0, &guard.1) {
            let left = deadline.checked_duration_since(Instant::now()).unwrap_or_else(|| panic!("timed out waiting for {what}; heard {:#?}", guard.0));
            guard = self.changed.wait_timeout(guard, left).unwrap().0;
        }
    }

    fn titles(&self) -> Vec<String> {
        let mut titles: Vec<String> = self.heard.lock().unwrap().1.iter().map(|r| r.title.clone()).collect();
        titles.sort();
        titles
    }

    fn clear(&self) {
        let mut guard = self.heard.lock().unwrap();
        guard.0.clear();
    }
}

/// The Inbox as last heard.
fn last_inbox(heard: &[Heard]) -> Option<&Vec<InboxItem>> {
    heard.iter().rev().find_map(|h| match h {
        Heard::Inbox(items) => Some(items),
        _ => None,
    })
}

/// The row of thread `id` in the applied list.
fn row(list: &[ThreadRow], id: ThreadId) -> Option<&ThreadRow> {
    list.iter().find(|r| r.id == id.0)
}

/// An engine whose agent sessions are driven by the test: each session's
/// event sender and input are handed over as the engine starts it.
type Sessions = Arc<Mutex<Vec<(ThreadId, orbit_core::provider::EventSender, crossfire::Rx<mpsc::Array<orbit_core::provider::SessionInput>>)>>>;

fn scripted_engine(dir: &std::path::Path) -> (EngineHandle, Sessions) {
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

/// Pairs `core` with the sharing host through `link`, allowing it there.
fn pair_phone(core: &Arc<OrbitCore>, share: &Arc<Share>, link: String, name: &str) -> HostInfo {
    let digits = Arc::new(Digits(Mutex::new(None)));
    let pairing = {
        let (core, digits, name) = (core.clone(), digits.clone(), name.to_owned());
        std::thread::spawn(move || core.pair(link, String::new(), name, digits.verifier()))
    };
    let deadline = Instant::now() + WAIT;
    let request = loop {
        if let Some(request) = share.status().pending.first().cloned() {
            break request;
        }
        assert!(Instant::now() < deadline, "no pairing request");
        std::thread::sleep(Duration::from_millis(20));
    };
    share.command(ShareCommand::Confirm { request: request.id, accept: true }).unwrap();
    pairing.join().unwrap().unwrap()
}

/// A sharing host on an ephemeral port, and a pairing link with a fresh code.
fn sharing(engine: &EngineHandle, dir: &std::path::Path) -> (Arc<Share>, u16) {
    let share = Share::start(engine.clone(), Arc::new(HostControl::default()), dir);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let status = share.command(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") }).unwrap();
    assert!(status.error.is_none(), "{status:?}");
    (share, port)
}

fn new_link(share: &Arc<Share>, port: u16) -> String {
    let status = share.command(ShareCommand::NewCode).unwrap();
    orbit_net::share::pair_link(&format!("ws://127.0.0.1:{port}/"), &status.code.unwrap().code, &status.key)
}

fn connected(heard: &[Heard]) -> bool {
    heard.iter().any(|h| matches!(h, Heard::Connection(c) if c.phase == ConnectionPhase::Connected))
}

fn timeline_reset(heard: &[Heard], thread: u64, from_cache: bool) -> bool {
    heard.iter().any(|h| matches!(h, Heard::Timeline(d) if d.thread == thread && d.reset && d.from_cache == from_cache && d.total > 0))
}

struct Digits(Mutex<Option<String>>);

impl Digits {
    /// What `pair` calls with the digits to show.
    fn verifier(self: &Arc<Self>) -> impl Fn(String) + use<> {
        let shown = self.clone();
        move |digits| *shown.0.lock().unwrap() = Some(digits)
    }
}

#[test]
fn a_phone_pairs_connects_reads_and_starts_offline_from_its_cache() {
    let host_dir = tempfile::tempdir().unwrap();
    let phone_dir = tempfile::tempdir().unwrap();
    let engine = engine(host_dir.path());
    let fixed = thread(&engine, "Fix the parser");
    let control = Arc::new(HostControl::default());
    let share = Share::start(engine.clone(), control, host_dir.path());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let status = share.command(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") }).unwrap();
    assert!(status.error.is_none(), "{status:?}");
    let code = share.command(ShareCommand::NewCode).unwrap().code.unwrap().code;
    let link = orbit_net::share::pair_link(&format!("ws://127.0.0.1:{port}/"), &code, &status.key);

    let key = new_cache_key();
    let recorder = Arc::new(Recorder::default());
    let core = open(phone_dir.path(), key.clone(), &recorder);
    assert!(core.hosts().is_empty());
    // A bad code is refused before anything is sent.
    let digits = Arc::new(Digits(Mutex::new(None)));
    assert!(matches!(core.pair("127.0.0.1".into(), "nope".into(), "Phone".into(), digits.verifier()), Err(MobileError { kind: MobileErrorKind::Invalid, .. })));

    // Pair: the phone shows digits, the host sees the same and allows it.
    let pairing = {
        let (core, digits) = (core.clone(), digits.clone());
        std::thread::spawn(move || core.pair(link, String::new(), "Test phone".into(), digits.verifier()))
    };
    let deadline = Instant::now() + WAIT;
    let request = loop {
        if let Some(request) = share.status().pending.first().cloned() {
            break request;
        }
        assert!(Instant::now() < deadline, "no pairing request");
        std::thread::sleep(Duration::from_millis(20));
    };
    while digits.0.lock().unwrap().is_none() {
        assert!(Instant::now() < deadline, "no digits shown");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(digits.0.lock().unwrap().as_deref(), Some(request.verify.as_str()));
    assert_eq!(request.device, "Test phone");
    share.command(ShareCommand::Confirm { request: request.id, accept: true }).unwrap();
    let host = pairing.join().unwrap().unwrap();
    // The stored address pins the host's key, as the link carried it.
    assert_eq!((host.name.as_str(), host.address.clone()), ("127.0.0.1", orbit_net::noise::with_key(&format!("ws://127.0.0.1:{port}/"), &status.key)));
    assert_eq!(core.hosts(), vec![host.clone()]);

    // Connect: the host's list arrives as a reset.
    core.connect(host.id.clone()).unwrap();
    recorder.wait("connected with the thread list", |heard, list| connected(heard) && list.iter().any(|r| r.title == "Fix the parser"));
    assert!(core.ping().unwrap() < 5_000);
    assert_eq!(core.connection().phase, ConnectionPhase::Connected);
    assert!(core.hosts()[0].last_connected_ms > 0);

    // A new thread arrives as a diff of just that row.
    recorder.clear();
    let later = thread(&engine, "Write the docs");
    recorder.wait("the new row", |heard, _| {
        heard.iter().any(|h| matches!(h, Heard::Threads(d) if !d.reset && d.upserted.iter().any(|r| r.id == later.0 && r.title == "Write the docs")))
    });
    assert!(
        !recorder.heard.lock().unwrap().0.iter().any(|h| matches!(h, Heard::Threads(d) if d.reset)),
        "a change is a diff, not a reset"
    );
    assert_eq!(recorder.titles(), vec!["Fix the parser", "Write the docs"]);

    // A timeline: the newest turns, read by window.
    core.open_timeline(fixed.0);
    recorder.wait("the timeline", |heard, _| timeline_reset(heard, fixed.0, false));
    let rows = core.timeline_rows(fixed.0, 0, 100);
    assert!(rows.iter().any(|r| r.kind == RowKind::User && r.text == "Hello from Fix the parser"), "{rows:#?}");
    assert!(core.timeline_rows(fixed.0, 1000, 10).is_empty(), "a window past the end is empty");
    // New items arrive as inserts at the end.
    recorder.clear();
    call(&engine, Command::Send { thread: fixed, text: "And the tests".into(), attachments: vec![], steer: false });
    recorder.wait("an inserted row", |heard, _| {
        heard.iter().any(|h| match h {
            Heard::Timeline(d) if d.thread == fixed.0 && d.reset => true,
            Heard::Timeline(d) if d.thread == fixed.0 => d.changes.iter().any(|c| {
                c.kind == orbit_mobile::ChangeKind::Inserted && c.row.as_ref().is_some_and(|r| r.text == "And the tests")
            }),
            _ => false,
        })
    });
    assert!(core.timeline_rows(fixed.0, 0, 100).iter().any(|r| r.text == "And the tests"));

    // The next launch, with the host unreachable, starts on the cache.
    drop(core);
    share.command(ShareCommand::Disable).unwrap();
    engine.shutdown();
    let recorder = Arc::new(Recorder::default());
    let core = open(phone_dir.path(), key, &recorder);
    assert_eq!(core.hosts().len(), 1);
    core.connect(host.id.clone()).unwrap();
    let list = core.thread_list();
    assert!(list.from_cache);
    recorder.wait("the cached list", |heard, list| {
        list.len() == 2 && heard.iter().any(|h| matches!(h, Heard::Threads(d) if d.reset && d.from_cache))
    });
    assert_eq!(recorder.titles(), vec!["Fix the parser", "Write the docs"]);
    core.open_timeline(fixed.0);
    recorder.wait("the cached timeline", |heard, _| timeline_reset(heard, fixed.0, true));
    assert!(core.timeline_rows(fixed.0, 0, 100).iter().any(|r| r.text == "And the tests"));
    recorder.wait("the host to be unreachable", |heard, _| {
        heard.iter().any(|h| matches!(h, Heard::Connection(c) if c.phase == ConnectionPhase::Disconnected && !c.reason.is_empty()))
    });
    drop(core);

    // Another key (a reinstall that lost its Keychain item) holds nothing.
    let core = open(phone_dir.path(), new_cache_key(), &Arc::new(Recorder::default()));
    assert!(core.hosts().is_empty());
}

#[test]
fn switching_hosts_replaces_the_list_and_suspend_closes_the_connection() {
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let engines = [engine(dirs[0].path()), engine(dirs[1].path())];
    thread(&engines[0], "On the desk");
    thread(&engines[1], "On the server");
    let urls = [token_host(engines[0].clone(), "desk-token"), token_host(engines[1].clone(), "server-token")];

    let phone = tempfile::tempdir().unwrap();
    let recorder = Arc::new(Recorder::default());
    let core = open(phone.path(), new_cache_key(), &recorder);
    let desk = core.add_host(urls[0].clone(), "desk-token".into(), "Desk".into()).unwrap();
    let server = core.add_host(urls[1].clone(), "server-token".into(), String::new()).unwrap();
    assert_eq!(server.name, "127.0.0.1");
    core.rename_host(server.id.clone(), "Server".into()).unwrap();

    core.connect(desk.id.clone()).unwrap();
    recorder.wait("the desk's list", |heard, list| connected(heard) && list.len() == 1 && list[0].title == "On the desk");
    recorder.clear();
    core.connect(server.id.clone()).unwrap();
    recorder.wait("the server's list", |heard, list| connected(heard) && list.len() == 1 && list[0].title == "On the server");
    assert_eq!(core.connection().host_id, Some(server.id.clone()));
    let names: Vec<String> = core.hosts().into_iter().map(|h| h.name).collect();
    assert_eq!(names, vec!["Server", "Desk"], "most recently connected first");

    // Background: no connection. Foreground: back, with the list.
    core.suspend();
    assert_eq!(core.connection().phase, ConnectionPhase::Offline);
    assert!(core.ping().is_err());
    recorder.clear();
    core.resume();
    recorder.wait("the connection to come back", |heard, list| connected(heard) && list.len() == 1);

    // Removing the connected host disconnects it.
    core.remove_host(server.id.clone()).unwrap();
    assert_eq!(
        core.connection(),
        ConnectionState {
            host_id: None,
            phase: ConnectionPhase::Offline,
            reason: String::new(),
            problem: ConnectionProblem::None,
            fix: String::new()
        }
    );
    assert_eq!(core.hosts().len(), 1);
    assert!(matches!(core.connect(server.id), Err(MobileError { kind: MobileErrorKind::UnknownHost, .. })));
    for engine in engines {
        engine.shutdown();
    }
}

#[test]
fn a_wrong_token_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path());
    let url = token_host(engine.clone(), "right");
    let phone = tempfile::tempdir().unwrap();
    let recorder = Arc::new(Recorder::default());
    let core = open(phone.path(), new_cache_key(), &recorder);
    let host = core.add_host(url, "wrong".into(), String::new()).unwrap();
    core.connect(host.id).unwrap();
    recorder.wait("the refusal", |heard, _| {
        heard.iter().any(|h| matches!(h, Heard::Connection(c) if c.phase == ConnectionPhase::Disconnected && c.reason.contains("token")))
    });
    let state = core.connection();
    assert_eq!(state.problem, ConnectionProblem::Removed);
    assert!(state.fix.contains("Pair it again"), "{}", state.fix);
    engine.shutdown();
}

#[test]
fn the_inbox_answers_requests_and_swipes_change_threads() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, sessions) = scripted_engine(dir.path());
    let quiet = thread(&engine, "Quiet one");
    let asking = thread(&engine, "Needs a yes");
    // The agent asks to run a command in the second thread.
    let deadline = Instant::now() + WAIT;
    let events = loop {
        if let Some((_, events, _)) = sessions.lock().unwrap().iter().find(|(t, _, _)| *t == asking) {
            break events.clone();
        }
        assert!(Instant::now() < deadline, "no session started");
        std::thread::sleep(Duration::from_millis(20));
    };
    use crossfire::BlockingTxTrait as _;
    use orbit_core::provider::{AgentEvent, SessionInput, TurnOutcome};
    // The first thread's turn ends; it sits idle.
    events.send((quiet, AgentEvent::TurnStarted { prompt: None })).unwrap();
    events
        .send((quiet, AgentEvent::TurnFinished { outcome: TurnOutcome::Completed, usage: Usage::default(), duration_ms: 5 }))
        .unwrap();
    events.send((asking, AgentEvent::TurnStarted { prompt: None })).unwrap();
    events
        .send((
            asking,
            AgentEvent::Request {
                provider_ref: "r1".into(),
                kind: RequestKind::Command { command: "npm test".into(), cwd: "/work".into(), reason: String::new() },
                choices: vec![],
            },
        ))
        .unwrap();

    let url = token_host(engine.clone(), "t");
    let phone = tempfile::tempdir().unwrap();
    let recorder = Arc::new(Recorder::default());
    let core = open(phone.path(), new_cache_key(), &recorder);
    let host = core.add_host(url, "t".into(), "Desk".into()).unwrap();
    core.connect(host.id.clone()).unwrap();
    recorder.wait("the request in the Inbox", |heard, list| {
        last_inbox(heard).is_some_and(|items| items.len() == 1) && row(list, asking).is_some_and(|r| r.section == ThreadSection::NeedsYou)
    });
    let item = core.inbox().remove(0);
    assert_eq!((item.thread_title.as_str(), item.card.title.as_str(), item.card.detail.as_str()), ("Needs a yes", "Run this command?", "npm test"));
    assert_eq!(item.card.choices.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Deny", "Allow for this session", "Allow"]);

    // The same card inline in the timeline.
    core.open_timeline(asking.0);
    recorder.wait("the timeline", |heard, _| timeline_reset(heard, asking.0, false));
    let rows = core.timeline_rows(asking.0, 0, 100);
    let request = rows.iter().find(|r| r.kind == RowKind::Request).expect("a request row");
    assert_eq!(request.request.as_ref().map(|c| c.request), Some(item.card.request));
    assert_eq!(core.timeline_ids(asking.0), rows.iter().map(|r| r.id).collect::<Vec<_>>());

    // Answered from the Inbox: the agent gets it, the Inbox empties and the
    // card says how it was answered.
    recorder.clear();
    core.answer(item.card.thread, item.card.request, Answer::Allow);
    let deadline = Instant::now() + WAIT;
    loop {
        let got = {
            let sessions = sessions.lock().unwrap();
            let (_, _, input) = sessions.iter().find(|(t, _, _)| *t == asking).unwrap();
            input.recv_timeout(Duration::from_millis(100))
        };
        match got {
            Ok(SessionInput::Resolve { provider_ref, decision }) => {
                assert_eq!((provider_ref.as_str(), decision), ("r1", Decision::Allow));
                break;
            }
            _ => assert!(Instant::now() < deadline, "the agent never got the answer"),
        }
    }
    recorder.wait("the Inbox to empty", |heard, _| last_inbox(heard).is_some_and(|items| items.is_empty()));
    recorder.wait("the card to read as answered", |_, _| {
        core.timeline_rows(asking.0, 0, 100).iter().any(|r| r.request.as_ref().is_some_and(|c| c.resolution == "Allowed") && !r.awaiting)
    });

    // Swipes: each returns its undo, and the list follows the host.
    assert_eq!(core.act(quiet.0, ThreadAction::Pin), Some(ThreadAction::Unpin));
    recorder.wait("pinned", |_, list| row(list, quiet).is_some_and(|r| r.pinned && r.section == ThreadSection::Pinned));
    assert_eq!(core.act(quiet.0, ThreadAction::Unpin), Some(ThreadAction::Pin));
    recorder.wait("unpinned", |_, list| row(list, quiet).is_some_and(|r| !r.pinned));
    let until = orbit_proto::now_ms() + 3_600_000;
    assert_eq!(core.act(quiet.0, ThreadAction::Snooze { until_ms: until }), Some(ThreadAction::Unsnooze));
    recorder.wait("snoozed", |_, list| row(list, quiet).is_some_and(|r| r.section == ThreadSection::Snoozed && r.snoozed_until == Some(until)));
    assert_eq!(core.act(quiet.0, ThreadAction::Unsnooze), Some(ThreadAction::Snooze { until_ms: until }));
    recorder.wait("awake", |_, list| row(list, quiet).is_some_and(|r| r.section != ThreadSection::Snoozed));
    assert_eq!(core.act(quiet.0, ThreadAction::Settle), Some(ThreadAction::Unsettle));
    recorder.wait("settled", |_, list| row(list, quiet).is_some_and(|r| r.section == ThreadSection::Settled));
    assert_eq!(core.act(quiet.0, ThreadAction::Archive), Some(ThreadAction::Unarchive));
    recorder.wait("archived: out of the list", |_, list| row(list, quiet).is_none());
    // Undo brings it back.
    assert_eq!(core.act(quiet.0, ThreadAction::Unarchive), Some(ThreadAction::Archive));
    recorder.wait("back", |_, list| row(list, quiet).is_some());
    assert_eq!(core.act(999_999, ThreadAction::Pin), None, "an unknown thread");

    // Offline, an action waits to be sent (tests/offline.rs) and shows at once.
    core.suspend();
    core.act(quiet.0, ThreadAction::Pin);
    recorder.wait("pinned while offline", |_, list| row(list, quiet).is_some_and(|r| r.pinned));
    assert_eq!(core.outbox().items.len(), 1);
    recorder.wait("no failure said", |heard, _| !heard.iter().any(|h| matches!(h, Heard::Notice(n) if n.contains("Couldn’t pin"))));
    engine.shutdown();
}

#[test]
fn hosts_say_what_waits_and_removing_one_removes_the_phone_there() {
    let host_dir = tempfile::tempdir().unwrap();
    let engine = engine(host_dir.path());
    thread(&engine, "Fix the parser");
    let (share, port) = sharing(&engine, host_dir.path());
    let phone = tempfile::tempdir().unwrap();
    let recorder = Arc::new(Recorder::default());
    let core = open(phone.path(), new_cache_key(), &recorder);

    let host = pair_phone(&core, &share, new_link(&share, port), "Phone");
    // Before connecting: nothing known yet.
    let summary = core.host_summaries().remove(0);
    assert_eq!((summary.summary.as_str(), summary.route, summary.current), ("Not opened yet", HostRoute::ThisDevice, false));
    assert_eq!(summary.fingerprint, orbit_net::noise::fingerprint(&share.key().public));
    core.connect(host.id.clone()).unwrap();
    recorder.wait("connected", |heard, list| connected(heard) && !list.is_empty());
    let summary = core.host_summaries().remove(0);
    assert!(summary.current && summary.threads == 1 && summary.as_of_ms > 0, "{summary:?}");

    // Removed on the computer: the phone says so with the fix, and stops
    // retrying.
    let device = share.status().devices[0].id.clone();
    share.command(ShareCommand::Revoke { device }).unwrap();
    recorder.wait("told it was removed", |heard, _| {
        heard.iter().any(|h| matches!(h, Heard::Connection(c) if c.problem == ConnectionProblem::Removed))
    });
    let state = core.connection();
    assert_eq!((state.phase, state.problem), (ConnectionPhase::Disconnected, ConnectionProblem::Removed));
    assert!(state.fix.contains("removed on 127.0.0.1"), "{}", state.fix);
    recorder.clear();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        !recorder.heard.lock().unwrap().0.iter().any(|h| matches!(h, Heard::Connection(c) if c.phase == ConnectionPhase::Connecting)),
        "no retrying once removed"
    );
    // Cached counts stay for the Hosts screen.
    core.remove_host(host.id.clone()).unwrap();

    // Paired again, then removed from the phone: gone on the computer too.
    let again = pair_phone(&core, &share, new_link(&share, port), "Phone again");
    assert_eq!(share.status().devices.len(), 1);
    core.connect(again.id.clone()).unwrap();
    recorder.wait("connected again", |heard, _| connected(heard));
    core.unpair_host(again.id.clone()).unwrap();
    assert!(share.status().devices.is_empty(), "the computer forgot the phone");
    assert!(core.hosts().is_empty());
    assert_eq!(core.connection().phase, ConnectionPhase::Offline);

    // A host that can't be reached: nothing is forgotten, and the error
    // says what to do instead.
    let third = pair_phone(&core, &share, new_link(&share, port), "Phone");
    share.command(ShareCommand::Disable).unwrap();
    let err = core.unpair_host(third.id.clone()).unwrap_err().to_string();
    assert!(err.contains("forget it here only"), "{err}");
    assert_eq!(core.hosts().len(), 1);
    engine.shutdown();
}

#[test]
fn a_read_only_phone_watches_a_terminal_and_types_nothing_into_it() {
    let host_dir = tempfile::tempdir().unwrap();
    let engine = engine(host_dir.path());
    thread(&engine, "Fix the parser");
    let (share, port) = sharing(&engine, host_dir.path());
    let phone = tempfile::tempdir().unwrap();
    let recorder = Arc::new(Recorder::default());
    let core = open(phone.path(), new_cache_key(), &recorder);
    let host = pair_phone(&core, &share, new_link(&share, port), "Phone");
    let device = share.status().devices[0].id.clone();
    share.command(ShareCommand::SetReadOnly { device, read_only: true }).unwrap();
    core.connect(host.id.clone()).unwrap();
    recorder.wait("connected", |heard, _| connected(heard));
    let deadline = Instant::now() + WAIT;
    while !core.read_only() {
        assert!(Instant::now() < deadline, "never heard it is read-only");
        std::thread::sleep(Duration::from_millis(20));
    }

    // The computer's own terminal.
    let cwd = host_dir.path().display().to_string();
    let Reply::Terminal(term) = call(&engine, Command::OpenTerminal { cwd, cols: 90, rows: 25 }) else { panic!("no terminal") };
    call(&engine, Command::TerminalInput { term, data: b"echo orbit-owner\r".to_vec() });
    let written = || match call(&engine, Command::ReadTerminal { term, max_bytes: 0 }) {
        Reply::TerminalTail { data, .. } => String::from_utf8_lossy(&data).into_owned(),
        other => panic!("{other:?}"),
    };
    let deadline = Instant::now() + WAIT;
    while !written().contains("orbit-owner\r\n") {
        assert!(Instant::now() < deadline, "no output");
        std::thread::sleep(Duration::from_millis(20));
    }

    // The phone lists and reads it…
    assert!(block_on(core.terminals()).unwrap().iter().any(|t| t.id == term.0));
    let tail = block_on(core.terminal_tail(term.0)).unwrap();
    assert!(String::from_utf8_lossy(&tail).contains("orbit-owner"));
    // …but typing, pasting, resizing and closing reach nothing.
    core.terminal_input(term.0, b"echo orbit-pasted\r".to_vec());
    core.resize_terminal(term.0, 40, 10);
    core.close_terminal(term.0);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!written().contains("orbit-pasted"));
    let Reply::Terminals(list) = call(&engine, Command::ListTerminals) else { panic!() };
    assert!(list.iter().any(|t| t.id == term && t.running), "still open: {list:?}");
    call(&engine, Command::CloseTerminal { term });
    engine.shutdown();
}
