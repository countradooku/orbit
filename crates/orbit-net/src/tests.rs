//! Loopback tests: a real orbitd server and remote client over TCP.

use std::time::{Duration, Instant};

use crossfire::mpsc;
use orbit_core::provider::SessionHandle;
use orbit_core::{EngineHandle, EngineOptions};
use orbit_proto::*;

use crate::{Backend, ConnectionStatus, RemoteClient, Update};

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

/// Starts a server on an ephemeral port and returns its URL.
fn server(engine: EngineHandle, token: &str) -> String {
    let token = token.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            crate::server::serve_on(engine, listener, token).await.unwrap();
        });
    });
    format!("ws://{}/", rx.recv().unwrap())
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

/// Collects updates until `done` holds.
fn collect(feed: &mut crate::Feed, done: impl Fn(&[Update]) -> bool) -> Vec<Update> {
    block_on(async {
        let mut all = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&all) {
            assert!(Instant::now() < deadline, "timed out; got {all:?}");
            match tokio::time::timeout(Duration::from_secs(5), feed.next_batch()).await {
                Ok(Some(batch)) => all.extend(batch),
                _ => panic!("feed ended; got {all:?}"),
            }
        }
        all
    })
}

fn has_thread(updates: &[Update], title: &str) -> bool {
    updates.iter().any(|u| match u {
        Update::Events(envs) => envs.iter().any(|e| matches!(&e.event, Event::ThreadUpserted(t) if t.title == title)),
        Update::Reset(s) => s.threads.iter().any(|t| t.title == title),
        _ => false,
    })
}

#[test]
fn remote_client_sees_snapshot_events_and_replies() {
    let dir = tempfile::tempdir().unwrap();
    let url = server(engine(dir.path()), "secret");
    let backend = Backend::Remote(RemoteClient::connect(url, "secret".into()).unwrap());
    let mut feed = backend.feed();
    collect(&mut feed, |u| u.iter().any(|u| matches!(u, Update::Status(ConnectionStatus::Connected))));

    let reply = block_on(backend.call(Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false }))
        .unwrap()
        .unwrap();
    let Reply::Thread(id) = reply else { panic!("{reply:?}") };
    block_on(backend.call(Command::UpdateThread {
        id,
        patch: ThreadPatch { title: Some("Over the wire".into()), ..Default::default() },
    }))
    .unwrap()
    .unwrap();
    collect(&mut feed, |u| has_thread(u, "Over the wire"));
}

#[test]
fn wrong_token_is_refused_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let url = server(engine(dir.path()), "secret");
    let backend = Backend::Remote(RemoteClient::connect(url, "guess".into()).unwrap());
    let mut feed = backend.feed();
    let updates = collect(&mut feed, |u| {
        u.iter().any(|u| matches!(u, Update::Status(ConnectionStatus::Disconnected { .. })))
    });
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::Status(ConnectionStatus::Disconnected { reason }) if reason == "The access token is wrong."
    )));
    assert!(!updates.iter().any(|u| matches!(u, Update::Reset(_))), "no data before authentication");
}

#[test]
fn local_backend_feed_starts_with_a_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::Local(engine(dir.path()));
    let mut feed = backend.feed();
    collect(&mut feed, |u| u.iter().any(|u| matches!(u, Update::Reset(_))));
    let Reply::Thread(id) = block_on(backend.call(Command::CreateThread {
        project: None,
        config: ThreadConfig::default(),
        worktree: false,
    }))
    .unwrap()
    .unwrap() else {
        panic!()
    };
    block_on(backend.call(Command::UpdateThread { id, patch: ThreadPatch { title: Some("Local".into()), ..Default::default() } }))
        .unwrap()
        .unwrap();
    collect(&mut feed, |u| has_thread(u, "Local"));
}

/// With ordered replies, a command's events are applied by the time its
/// reply resolves: a client reading its state after `await` sees them.
#[test]
fn ordered_replies_follow_the_events_they_caused() {
    use std::sync::{Arc, Mutex};

    use crate::state::ClientState;

    let dir = tempfile::tempdir().unwrap();
    let url = server(engine(dir.path()), "secret");
    let client = RemoteClient::connect(url, "secret".into()).unwrap();
    client.order_replies(true);
    let backend = Backend::Remote(client);
    let mut feed = backend.feed();
    let state = Arc::new(Mutex::new(ClientState::default()));
    // Apply every update on its own thread, as the app's pump does, and
    // slowly, like a busy UI: an unordered reply would overtake its events.
    let pump_state = state.clone();
    std::thread::spawn(move || {
        block_on(async move {
            while let Some(batch) = feed.next_batch().await {
                std::thread::sleep(Duration::from_millis(3));
                pump_state.lock().unwrap().apply(batch);
            }
        })
    });
    let connected = Instant::now();
    while !matches!(state.lock().unwrap().connection, Some(ConnectionStatus::Connected)) {
        assert!(connected.elapsed() < Duration::from_secs(5), "never connected");
        std::thread::sleep(Duration::from_millis(5));
    }
    let Ok(Ok(Reply::Thread(id))) =
        block_on(backend.call(Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false }))
    else {
        panic!("thread")
    };
    assert!(state.lock().unwrap().threads.contains_key(&id), "the new thread is there when the reply is");
    for i in 0..50 {
        let title = format!("Title {i}");
        block_on(backend.call(Command::UpdateThread {
            id,
            patch: ThreadPatch { title: Some(title.clone()), ..Default::default() },
        }))
        .unwrap()
        .unwrap();
        assert_eq!(state.lock().unwrap().threads[&id].title, title, "round {i}");
    }
}

/// The background host stops serving as soon as a restart is due (orbitd's
/// lifetime loop returns and it closes its endpoint first thing). The
/// client that asked still gets its answer, over a control request and over
/// the binary protocol alike.
#[test]
fn a_restart_is_answered_before_the_host_stops() {
    use std::sync::Arc;

    use crate::endpoint::{EndpointOptions, start_with};
    use crate::host::HostControl;

    let root = tempfile::tempdir().unwrap();
    for round in 0..12 {
        let dir = root.path().join(round.to_string());
        let engine = engine(&dir);
        let control = Arc::new(HostControl::default());
        let options = EndpointOptions { control: Some(control.clone()), local: true };
        let endpoint = start_with(engine.clone(), &dir, "host", options).unwrap();
        let info = endpoint.info().clone();
        // What orbitd does once a restart is requested.
        let closer = {
            let control = control.clone();
            std::thread::spawn(move || {
                block_on(async {
                    while control.restart().is_none() {
                        control.changed().await;
                    }
                });
                endpoint.close();
            })
        };
        let when = if round % 4 < 2 { RestartWhen::Now } else { RestartWhen::WhenIdle };
        if round % 2 == 0 {
            let status = crate::host::control(&info, "restart", Some(when)).unwrap_or_else(|e| panic!("round {round}: {e}"));
            assert!(status.restart_pending, "round {round}");
        } else {
            let backend = Backend::Remote(RemoteClient::connect(info.client_url().to_owned(), info.token.clone()).unwrap());
            let mut feed = backend.feed();
            collect(&mut feed, |all| all.iter().any(|u| matches!(u, Update::Status(ConnectionStatus::Connected))));
            let reply = block_on(async { tokio::time::timeout(Duration::from_secs(10), backend.call(Command::Host(HostCommand::Restart { when }))).await });
            assert!(matches!(reply, Ok(Ok(Ok(Reply::Done)))), "round {round}: {reply:?}");
            backend.shutdown();
        }
        closer.join().unwrap();
        assert_eq!(control.restart(), Some(when));
        engine.shutdown();
    }
}

/// A shared host speaks only the encrypted transport: an Orbit from before
/// it is told to update, whether it pairs or connects.
#[test]
fn a_shared_host_tells_plain_clients_to_update() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path());
    let control = std::sync::Arc::new(crate::host::HostControl::default());
    let share = crate::share::Share::start(engine.clone(), control.clone(), dir.path());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let status = share.command(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") }).unwrap();
    assert_eq!(crate::noise::parse_key(&status.key), Some(share.key().public));
    let url = format!("ws://127.0.0.1:{port}/");
    let request = crate::host::ControlRequest { op: "pair".into(), code: "ABCD-EFGH".into(), ..Default::default() };
    let answer = block_on(async {
        let deadline = Instant::now() + Duration::from_secs(5);
        let (mut link, channel) = loop {
            match crate::client::open_raw(&url, false).await {
                Ok(open) => break open,
                Err(e) => assert!(Instant::now() < deadline, "{e}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(channel.is_none(), "plain, as an older Orbit connects");
        link.send(&serde_json::to_vec(&request).unwrap()).await.unwrap();
        link.next().await.unwrap().unwrap()
    });
    let challenge: crate::share::PairChallenge = serde_json::from_slice(&answer).unwrap();
    assert_eq!(challenge.error, crate::share::UPDATE_TO_CONNECT);
    // Pairing through the encrypted transport gets as far as the code.
    let err = crate::share::pair(&url, "ABCD-EFGH", "Laptop", |_| {}).unwrap_err();
    assert!(err.contains("isn’t pairing"), "{err}");
    share.command(ShareCommand::Disable).unwrap();
    engine.shutdown();
}

#[test]
fn a_linked_machine_starts_a_thread_and_reads_it_back() {
    use orbit_core::delegate::{Delegate, DelegateTask};
    let far = tempfile::tempdir().unwrap();
    let url = server(engine(far.path()), "linked-token");
    let here = tempfile::tempdir().unwrap();
    let address = url.trim_start_matches("ws://").trim_end_matches('/');
    let record = format!(r#"[{{"name":"studio","address":"{address}","token":"linked-token","linked_ms":1}}]"#);
    std::fs::write(here.path().join("linked-machines.json"), record).unwrap();
    let linked = crate::linked::LinkedMachines::new(here.path());
    let task = DelegateTask {
        machine: "studio".into(),
        workspace: String::new(),
        title: "From the laptop".into(),
        prompt: "Run the GPU tests".into(),
        config: ThreadConfig::default(),
    };
    let started = block_on(linked.start_task(task)).unwrap();
    assert_eq!(started.machine, "studio");
    let read = block_on(linked.read_thread("studio", &started.thread)).unwrap();
    assert_eq!(read.thread.title, "From the laptop");
    assert!(read.items.iter().any(|i| matches!(&i.body, ItemBody::User(m) if m.text.contains("GPU tests"))), "{:?}", read.items);
    // An unknown machine, and a wrong token, are explained.
    assert!(block_on(linked.read_thread("nas", &started.thread)).unwrap_err().contains("No machine is linked as “nas”"));
    std::fs::write(here.path().join("linked-machines.json"), format!(r#"[{{"name":"studio","address":"{address}","token":"wrong"}}]"#)).unwrap();
    assert!(block_on(linked.read_thread("studio", &started.thread)).is_err());
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn snapshot(engine: &EngineHandle) -> Snapshot {
    engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap()
}

/// A thread moves to a linked machine with its unpushed commit, its
/// uncommitted edit and its new file, and continues there on a worktree of
/// the same repository.
#[test]
fn a_thread_continues_on_a_linked_machine_with_its_work() {
    let root = tempfile::tempdir().unwrap();
    let origin = root.path().join("origin.git");
    let seed = root.path().join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    git(&seed, &["config", "user.email", "t@example.invalid"]);
    git(&seed, &["config", "user.name", "T"]);
    std::fs::write(seed.join("README.md"), "hello\n").unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-q", "-m", "init"]);
    git(root.path(), &["clone", "-q", "--bare", seed.to_str().unwrap(), origin.to_str().unwrap()]);
    let here_repo = root.path().join("laptop");
    let there_repo = root.path().join("studio");
    for dir in [&here_repo, &there_repo] {
        git(root.path(), &["clone", "-q", origin.to_str().unwrap(), dir.to_str().unwrap()]);
        git(dir, &["config", "user.email", "t@example.invalid"]);
        git(dir, &["config", "user.name", "T"]);
    }
    // Work on the laptop: a commit nobody has, an edit, a new file.
    std::fs::write(here_repo.join("lib.rs"), "fn a() {}\n").unwrap();
    git(&here_repo, &["add", "lib.rs"]);
    git(&here_repo, &["commit", "-q", "-m", "add lib"]);
    std::fs::write(here_repo.join("README.md"), "hello, edited\n").unwrap();
    std::fs::write(here_repo.join("notes.txt"), "todo\n").unwrap();

    let there_data = tempfile::tempdir().unwrap();
    let there = engine(there_data.path());
    let url = server(there.clone(), "studio-token");
    let here_data = tempfile::tempdir().unwrap();
    let here = engine(here_data.path());
    // Linked environments are a Labs feature, on both machines.
    for engine in [&here, &there] {
        let mut settings = Settings::default();
        settings.labs.linked_environments = true;
        block_on(engine.call(Command::UpdateSettings { settings: Box::new(settings) })).unwrap().unwrap();
    }
    let address = url.trim_start_matches("ws://").trim_end_matches('/');
    std::fs::write(
        here_data.path().join("linked-machines.json"),
        format!(r#"[{{"name":"studio","address":"{address}","token":"studio-token","linked_ms":1}}]"#),
    )
    .unwrap();
    here.set_delegate(std::sync::Arc::new(crate::linked::LinkedMachines::new(here_data.path())));
    let add = |engine: &EngineHandle, path: &std::path::Path| match block_on(engine.call(Command::AddProject { path: path.display().to_string() })).unwrap() {
        Ok(Reply::Project(id)) => id,
        other => panic!("{other:?}"),
    };
    let here_project = add(&here, &here_repo);
    add(&there, &there_repo);
    let Ok(Reply::Thread(thread)) =
        block_on(here.call(Command::CreateThread { project: Some(here_project), config: ThreadConfig::default(), worktree: false })).unwrap()
    else {
        panic!()
    };
    let moved = block_on(here.call(Command::Host(HostCommand::ContinueElsewhere { thread, machine: "studio".into() }))).unwrap();
    let Ok(Reply::Text(far_id)) = moved else { panic!("{moved:?}") };
    let far_id: ThreadId = far_id.parse().unwrap();
    // The laptop's thread settles; the studio's has the work in its worktree.
    assert!(snapshot(&here).threads.iter().find(|t| t.id == thread).unwrap().settled_ms.is_some());
    let deadline = Instant::now() + Duration::from_secs(20);
    let worktree = loop {
        let snap = snapshot(&there);
        let t = snap.threads.iter().find(|t| t.id == far_id).cloned().unwrap();
        if let Some(path) = t.workspace.worktree.clone()
            && std::path::Path::new(&path).join("notes.txt").exists()
        {
            break std::path::PathBuf::from(path);
        }
        assert!(Instant::now() < deadline, "the work never came over: {t:?}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(std::fs::read_to_string(worktree.join("lib.rs")).unwrap(), "fn a() {}\n");
    assert_eq!(std::fs::read_to_string(worktree.join("README.md")).unwrap(), "hello, edited\n");
    let log = std::process::Command::new("git").args(["log", "-1", "--format=%s"]).current_dir(&worktree).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "add lib");
    here.shutdown();
    there.shutdown();
}

mod tunnel;
