//! The app headless (NSH's driver, the real engine without a window)
//! against a real host in process: the engine, its sharing listener and
//! WebSocket server on an ephemeral port. Nothing is mocked between the
//! screens, the core and the wire.

use std::sync::Arc;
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
    share: Arc<Share>,
    address: String,
    key: String,
}

impl Host {
    fn start() -> Host {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path());
        let share = Share::start(engine.clone(), Arc::new(HostControl::default()), dir.path());
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let status = share.command(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") }).unwrap();
        assert!(status.error.is_none(), "{status:?}");
        Host { _dir: dir, engine, share, address: format!("ws://127.0.0.1:{port}/"), key: status.key }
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
}

/// The app on a fresh data folder.
fn app(data: &std::path::Path) -> Headless {
    let mut config = EngineConfig::new(Root::of::<orbit_mobile_app::App>());
    config.data_dir = Some(data.to_owned());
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

    wait(&mut app, "Fix the parser");
    wait(&mut app, "Connected to 127.0.0.1");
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
