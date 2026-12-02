//! The offline queue against a real host in process: what the user does
//! while the computer can't be reached waits on the phone, shows in the
//! list at once, lives through the app being closed, and reaches the host
//! in order when the connection is back.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crossfire::mpsc;
use orbit_core::provider::SessionHandle;
use orbit_core::{EngineHandle, EngineOptions};
use orbit_mobile::*;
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

fn thread(engine: &EngineHandle, title: &str) -> ThreadId {
    let Reply::Thread(id) = call(engine, Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false })
    else {
        panic!("no thread")
    };
    call(engine, Command::UpdateThread { id, patch: ThreadPatch { title: Some(title.into()), ..Default::default() } });
    id
}

/// A plain host on an ephemeral port with a fixed token.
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

/// What the streams said: the applied thread list, the last queue, the
/// connection, and the notices.
#[derive(Default)]
struct Heard {
    rows: Vec<ThreadRow>,
    outbox: OutboxUpdate,
    phase: Option<ConnectionPhase>,
    notices: Vec<String>,
}

#[derive(Default)]
struct Recorder {
    heard: Mutex<Heard>,
    changed: Condvar,
}

impl Recorder {
    fn update(&self, change: impl FnOnce(&mut Heard)) {
        change(&mut self.heard.lock().unwrap());
        self.changed.notify_all();
    }

    fn wait(&self, what: &str, done: impl Fn(&Heard) -> bool) {
        let deadline = Instant::now() + WAIT;
        let mut guard = self.heard.lock().unwrap();
        while !done(&guard) {
            let left = deadline.checked_duration_since(Instant::now()).unwrap_or_else(|| {
                panic!("timed out waiting for {what}; rows {:?}, outbox {:?}, notices {:?}", guard.rows, guard.outbox, guard.notices)
            });
            guard = self.changed.wait_timeout(guard, left).unwrap().0;
        }
    }

    fn row(&self, id: ThreadId) -> Option<ThreadRow> {
        self.heard.lock().unwrap().rows.iter().find(|r| r.id == id.0).cloned()
    }
}

fn read<T: Send + 'static>(subscription: Arc<Subscription<T>>, recorder: Arc<Recorder>, apply: fn(&mut Heard, T)) {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(async {
            while let Some(event) = subscription.next().await {
                recorder.update(|heard| apply(heard, event));
            }
        });
    });
}

fn open(dir: &std::path::Path, key: Vec<u8>, recorder: &Arc<Recorder>) -> Arc<OrbitCore> {
    let core = Arc::new(OrbitCore::new(dir.to_string_lossy().into_owned(), key).unwrap());
    read(core.connection_updates(), recorder.clone(), |heard, state| heard.phase = Some(state.phase));
    read(core.thread_updates(), recorder.clone(), |heard, diff| {
        if diff.reset {
            heard.rows.clear();
        }
        heard.rows.retain(|r| !diff.removed.contains(&r.id) && !diff.upserted.iter().any(|u| u.id == r.id));
        heard.rows.extend(diff.upserted);
    });
    read(core.outbox_updates(), recorder.clone(), |heard, update| heard.outbox = update);
    read(core.notices(), recorder.clone(), |heard, notice| heard.notices.push(notice.message));
    core
}

fn connected(heard: &Heard) -> bool {
    heard.phase == Some(ConnectionPhase::Connected)
}

#[test]
fn changes_made_offline_wait_show_at_once_survive_a_restart_and_reach_the_host() {
    let host_dir = tempfile::tempdir().unwrap();
    let engine = engine(host_dir.path());
    let quiet = thread(&engine, "Quiet one");
    let url = token_host(engine.clone(), "token");

    let phone = tempfile::tempdir().unwrap();
    let key = new_cache_key();
    let recorder = Arc::new(Recorder::default());
    let core = open(phone.path(), key.clone(), &recorder);
    let desk = core.add_host(url, "token".into(), "Desk".into()).unwrap();
    core.connect(desk.id.clone()).unwrap();
    recorder.wait("the list", |heard| connected(heard) && heard.rows.len() == 1);

    // Out of reach (the app went to the background here; a dead network
    // looks the same to the queue).
    core.suspend();
    assert_eq!(core.connection().phase, ConnectionPhase::Offline);

    // Pinning shows at once and waits; its Undo is still offered.
    assert_eq!(core.act(quiet.0, ThreadAction::Pin), Some(ThreadAction::Unpin));
    recorder.wait("the pin shown", |heard| heard.rows.iter().any(|r| r.id == quiet.0 && r.pinned && r.section == ThreadSection::Pinned));
    core.send(quiet.0, "Sent from the train".into(), vec![]);
    // An answer to a request the host no longer has: refused later.
    core.answer(quiet.0, 999, Answer::Allow);
    // Changed their mind about this one.
    core.act(quiet.0, ThreadAction::MarkUnread);
    let waiting = core.outbox();
    assert_eq!(
        waiting.items.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
        vec!["Pin the thread", "Send the message", "Send the answer", "Mark the thread"]
    );
    assert_eq!(waiting.threads, vec![quiet.0]);
    assert!(!waiting.sending);
    core.discard_queued(waiting.items[3].id);
    recorder.wait("three waiting", |heard| heard.outbox.items.len() == 3);
    assert!(recorder.row(quiet).is_some_and(|r| r.pinned));

    // The app is closed and opened again: the queue is still there and
    // goes out once the connection is back, in order.
    drop(core);
    let recorder = Arc::new(Recorder::default());
    let core = open(phone.path(), key, &recorder);
    core.connect(desk.id.clone()).unwrap();
    recorder.wait("the queue sent", |heard| connected(heard) && heard.outbox.items.is_empty() && !heard.outbox.sending);
    recorder.wait("the host's pin", |heard| heard.rows.iter().any(|r| r.id == quiet.0 && r.pinned));
    recorder.wait("the refused answer said", |heard| heard.notices.iter().any(|n| n.starts_with("Couldn’t send the answer")));
    let Reply::Timeline { items, .. } = call(&engine, Command::ReadTimeline { id: quiet, after: None, limit: 0 }) else {
        panic!("no timeline")
    };
    assert!(format!("{items:?}").contains("Sent from the train"), "{items:?}");
    assert!(core.outbox().items.is_empty());
}

#[test]
fn what_cannot_wait_still_fails_at_once() {
    let host_dir = tempfile::tempdir().unwrap();
    let engine = engine(host_dir.path());
    let quiet = thread(&engine, "Quiet one");
    let url = token_host(engine, "token");
    let phone = tempfile::tempdir().unwrap();
    let recorder = Arc::new(Recorder::default());
    let core = open(phone.path(), new_cache_key(), &recorder);
    let desk = core.add_host(url, "token".into(), String::new()).unwrap();
    core.connect(desk.id).unwrap();
    recorder.wait("the list", |heard| connected(heard) && heard.rows.len() == 1);
    core.suspend();

    // Stopping a turn later would stop another one: it fails now.
    core.stop(quiet.0);
    recorder.wait("the refusal", |heard| heard.notices.iter().any(|n| n.starts_with("Couldn’t stop the agent")));
    assert!(core.outbox().items.is_empty());

    // Online, nothing waits.
    core.resume();
    recorder.wait("back", connected);
    core.act(quiet.0, ThreadAction::Pin);
    recorder.wait("the host's pin", |heard| heard.rows.iter().any(|r| r.id == quiet.0 && r.pinned));
    assert!(core.outbox().items.is_empty());
}
