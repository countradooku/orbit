//! The mobile budgets, measured headless against a real host in process
//! (docs/BENCHMARKS.md, "Mobile"). Ignored in normal runs; run with
//!
//! ```sh
//! cd apps/mobile && cargo test --release --test bench -- --ignored --nocapture
//! ```
//!
//! * cold start to a cached thread list: the app opened again on its data
//!   folder (1,000 threads cached) until the list shows;
//! * a 3,000-item thread: opening it until its last row shows, then
//!   scrolling through it a screen at a time (the cost of each step: rows
//!   coming into view are made, those leaving are dropped);
//! * the memory the process holds with that thread open.
//!
//! Frame rates and memory on a device come from `nsh test --fps` on a
//! simulator or emulator; this measures the app's own work per step, which
//! is what the frame budget has to fit.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossfire::mpsc;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use orbit_core::provider::{AgentEvent, BlockKind, SessionHandle, TurnOutcome};
use orbit_core::{EngineHandle, EngineOptions};
use orbit_net::host::HostControl;
use orbit_net::share::Share;
use orbit_proto::*;

const WAIT: Duration = Duration::from_secs(60);
const THREADS: usize = 1_000;
const ITEMS: usize = 3_000;

type Sessions = Arc<Mutex<Vec<(ThreadId, orbit_core::provider::EventSender)>>>;

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

fn call(engine: &EngineHandle, command: Command) -> Reply {
    block_on(engine.call(command)).unwrap().unwrap_or_else(|e| panic!("{e}"))
}

fn new_thread(engine: &EngineHandle, title: &str, message: bool) -> ThreadId {
    let Reply::Thread(id) = call(engine, Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false })
    else {
        panic!("no thread")
    };
    call(engine, Command::UpdateThread { id, patch: ThreadPatch { title: Some(title.into()), ..Default::default() } });
    if message {
        call(engine, Command::Send { thread: id, text: format!("Hello from {title}"), attachments: vec![], steer: false });
    }
    id
}

fn rss_mb() -> f64 {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output();
    out.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f64>().ok()).map_or(0.0, |kb| kb / 1024.0)
}

fn app(data: &std::path::Path) -> Headless {
    let mut config = EngineConfig::new(Root::of::<orbit_mobile_app::App>());
    config.data_dir = Some(data.to_owned());
    config.environment.os = nsh_core::platform::Os::Linux;
    Headless::start(config).unwrap()
}

fn wait(app: &mut Headless, text: &str) {
    app.wait_for_within(text, WAIT).unwrap_or_else(|e| panic!("{e}"));
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

#[test]
#[ignore = "a benchmark: run with --ignored --nocapture, in release"]
fn mobile_budgets() {
    let dir = tempfile::tempdir().unwrap();
    let sessions: Sessions = Arc::default();
    let keep = sessions.clone();
    let engine = EngineHandle::start_with(
        EngineOptions { data_dir: dir.path().to_owned(), probe_providers: false },
        Box::new(move |_, spec, events| {
            let (input, _rx) = mpsc::bounded_blocking(16);
            keep.lock().unwrap().push((spec.thread, events));
            SessionHandle { input }
        }),
    )
    .unwrap();

    // 1,000 threads, and one with 3,000 items.
    for n in 0..THREADS - 1 {
        new_thread(&engine, &format!("Thread {n:04}"), false);
    }
    let long = new_thread(&engine, "Long one", true);
    let deadline = Instant::now() + WAIT;
    let events = loop {
        if let Some((_, events)) = sessions.lock().unwrap().iter().find(|(t, _)| *t == long) {
            break events.clone();
        }
        assert!(Instant::now() < deadline, "no session");
        std::thread::sleep(Duration::from_millis(20));
    };
    {
        use crossfire::BlockingTxTrait as _;
        events.send((long, AgentEvent::TurnStarted { prompt: None })).unwrap();
        for n in 0..ITEMS - 1 {
            let text = format!("Block {n:04} of the answer.");
            events.send((long, AgentEvent::BlockDone { block: format!("b{n}"), kind: BlockKind::Text, text })).unwrap();
        }
        events
            .send((long, AgentEvent::TurnFinished { outcome: TurnOutcome::Completed, usage: Usage::default(), duration_ms: 5 }))
            .unwrap();
    }

    let share = Share::start(engine.clone(), Arc::new(HostControl::default()), dir.path());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let status = share.command(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") }).unwrap();
    let address = format!("ws://127.0.0.1:{port}/");
    let code = share.command(ShareCommand::NewCode).unwrap().code.unwrap().code;
    let link = orbit_net::share::pair_link(&address, &code, &status.key);

    // Pair once and let the list reach the cache.
    let data = tempfile::tempdir().unwrap();
    let mut first = app(data.path());
    wait(&mut first, "Pair with a computer");
    first.type_text("id:pair-address", &link).unwrap();
    first.press("Pair").unwrap();
    let deadline = Instant::now() + WAIT;
    let request = loop {
        if let Some(request) = share.status().pending.first().cloned() {
            break request;
        }
        assert!(Instant::now() < deadline, "no pairing request");
        std::thread::sleep(Duration::from_millis(20));
    };
    share.command(ShareCommand::Confirm { request: request.id, accept: true }).unwrap();
    wait(&mut first, "Inbox");
    first.press("Threads").unwrap();
    wait(&mut first, "Long one");
    // The cache is written every 2 s and on going to the background.
    first.set_environment("background", |e| e.lifecycle = nsh_core::platform::Lifecycle::Background).unwrap();
    drop(first);

    // Cold start: a new engine on the same folder, until the cached list shows.
    let started = Instant::now();
    let mut app = app(data.path());
    wait(&mut app, "Inbox");
    let to_home = started.elapsed();
    app.press("Threads").unwrap();
    wait(&mut app, "Long one");
    let to_list = started.elapsed();

    // The long thread: open it until its newest row shows.
    let rss_before = rss_mb();
    let opened = Instant::now();
    app.press("label:Long one").unwrap();
    wait(&mut app, "Block 0000 of the answer.");
    let to_open = opened.elapsed();

    // Scroll down through it a screen at a time (the window the core sent
    // opens at its oldest row headless; a device opens at the newest).
    let rows = app.screen().texts().iter().filter(|t| t.starts_with("Block ")).count();
    // One display frame per step (the driver moves 10 points a frame).
    let steps = 2_400;
    let scrolled = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut frames = Vec::with_capacity(steps as usize);
    for _ in 0..steps {
        let step = Instant::now();
        app.scroll("id:timeline", nsh_core::prelude::px(10.0)).unwrap();
        let took = step.elapsed();
        frames.push(took);
        slowest = slowest.max(took);
    }
    let per_step = scrolled.elapsed() / steps;
    let rss_after = rss_mb();
    let last_seen = app.screen().texts().iter().filter(|t| t.starts_with("Block ")).max().cloned().unwrap_or_default();

    println!("mobile bench: {THREADS} threads, a {ITEMS}-item thread");
    println!("  cold start to the Inbox:          {}", ms(to_home));
    println!("  cold start to the cached list:    {}", ms(to_list));
    println!("  open the {ITEMS}-item thread:       {}", ms(to_open));
    let mut sorted = frames.clone();
    sorted.sort();
    let p95 = sorted[sorted.len() * 95 / 100];
    let over = frames.iter().filter(|f| **f > Duration::from_micros(16_667)).count();
    println!("  scroll frame, mean / p95 / worst: {} / {} / {} ({steps} frames of 10 pt, {over} over 16.7 ms, to {last_seen:?})", ms(per_step), ms(p95), ms(slowest));
    println!("  rows made on opening:             {rows} (virtualized)");
    println!("  process memory, list / thread:    {rss_before:.0} MB / {rss_after:.0} MB (host and test included)");
    engine.shutdown();
}
