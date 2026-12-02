use super::*;

fn thread(id: u64, status: ThreadStatus) -> Thread {
    Thread { id: ThreadId(id), title: "Fix login".into(), status, updated_ms: 1, ..Thread::default() }
}

fn request(id: u64, kind: RequestKind) -> PendingRequest {
    PendingRequest {
        item: ItemId(id),
        request: AgentRequest { id: RequestId(id), provider_ref: String::new(), kind, resolution: None, choices: Vec::new() },
        created_ms: 1,
    }
}

fn command(cmd: &str) -> RequestKind {
    RequestKind::Command { command: cmd.into(), cwd: "/repo".into(), reason: String::new() }
}

fn upsert(t: &Thread) -> Update {
    Update::Events(vec![Envelope { seq: 0, event: Event::ThreadUpserted(Box::new(t.clone())) }])
}

fn item(thread: u64, id: u64, status: ItemStatus, body: ItemBody) -> Update {
    Update::Events(vec![Envelope {
        seq: 0,
        event: Event::ItemUpserted { thread: ThreadId(thread), item: Box::new(Item { id: ItemId(id), turn: 1, status, body }) },
    }])
}

fn tool(kind: ToolKind, title: &str) -> ItemBody {
    ItemBody::Tool(ToolCall {
        call_id: "c".into(),
        kind,
        name: "t".into(),
        title: title.into(),
        input: String::new(),
        output: String::new(),
        output_blob: None,
        exit_code: None,
        files: Vec::new(),
    })
}

fn turn_end(interrupted: bool, files: usize) -> ItemBody {
    ItemBody::TurnEnd(TurnSummary {
        usage: Usage::default(),
        provider_cursor: None,
        duration_ms: 10,
        checkpoint: None,
        base_checkpoint: None,
        files: (0..files)
            .map(|i| FileChange { path: format!("f{i}.rs"), kind: ChangeKind::Modified, additions: 1, deletions: 0 })
            .collect(),
        interrupted,
    })
}

fn alerts(notices: &[Notice]) -> Vec<&Alert> {
    notices
        .iter()
        .filter_map(|n| match n {
            Notice::Alert(a) => Some(a),
            _ => None,
        })
        .collect()
}

fn lives(notices: &[Notice]) -> Vec<&LiveState> {
    notices
        .iter()
        .filter_map(|n| match n {
            Notice::Live(l) => Some(l),
            _ => None,
        })
        .collect()
}

#[test]
fn a_turn_makes_a_live_activity_and_a_finished_alert() {
    let mut w = Watcher::new("studio");
    let out = w.apply(vec![upsert(&thread(1, ThreadStatus::Running))], 1_000);
    let live = lives(&out);
    assert_eq!(live.len(), 1);
    assert_eq!((live[0].phase, live[0].started_ms), (LivePhase::Working, 1_000));
    assert!(alerts(&out).is_empty());

    // A step a moment later is held back, then sent by the tick.
    let out = w.apply(vec![item(1, 10, ItemStatus::Streaming, tool(ToolKind::Edit, "src/main.rs"))], 2_000);
    assert!(lives(&out).is_empty());
    assert!(w.busy());
    assert!(lives(&w.tick(5_000)).is_empty());
    let out = w.tick(1_000 + LIVE_EVERY_MS);
    assert_eq!(lives(&out)[0].step, "Editing src/main.rs");
    // Nothing new: nothing sent.
    assert!(lives(&w.tick(100_000)).is_empty());

    let out = w.apply(
        vec![
            item(1, 11, ItemStatus::Done, ItemBody::Assistant { text: "**Fixed** the `login` bug.\n\nDetails follow.".into() }),
            item(1, 12, ItemStatus::Done, turn_end(false, 2)),
        ],
        200_000,
    );
    let done = alerts(&out);
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].kind, AlertKind::Finished);
    assert_eq!(done[0].body, "Fixed the login bug.\nChanged 2 files");
    assert_eq!(done[0].headline(), "Finished · Fix login");
    let end = lives(&out);
    assert_eq!((end[0].phase, end[0].ended_ms, end[0].step.as_str()), (LivePhase::Finished, Some(200_000), ""));
    // A second TurnEnd (the checkpoint landing) says nothing more.
    assert!(alerts(&w.apply(vec![item(1, 12, ItemStatus::Done, turn_end(false, 2))], 200_001)).is_empty());
}

#[test]
fn requests_alert_once_with_their_buttons() {
    let mut w = Watcher::new("studio");
    // Pending before we looked: not news.
    let mut old = thread(1, ThreadStatus::Waiting);
    old.pending = vec![request(5, command("ls"))];
    let snapshot = Snapshot { threads: vec![old.clone()], ..Snapshot::default() };
    assert!(alerts(&w.apply(vec![Update::Reset(Box::new(snapshot))], 10)).is_empty());

    let mut t = thread(2, ThreadStatus::Running);
    w.apply(vec![upsert(&t)], 20);
    t.status = ThreadStatus::Waiting;
    t.pending = vec![request(6, command("cargo test"))];
    let out = w.apply(vec![upsert(&t)], 30);
    let a = alerts(&out);
    assert_eq!(a.len(), 1);
    assert_eq!((a[0].kind, a[0].request, a[0].body.as_str()), (AlertKind::Approval, Some(6), "Run cargo test"));
    assert_eq!(a[0].actions.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["allow", "deny"]);
    // The Live Activity says it needs you, at once.
    assert_eq!(lives(&out)[0].phase, LivePhase::NeedsYou);
    // The same thread again: no second alert.
    assert!(alerts(&w.apply(vec![upsert(&t)], 40)).is_empty());

    // Answered: back to working.
    let mut answered = t.pending[0].request.clone();
    answered.resolution = Some(Decision::Allow);
    t.pending.clear();
    t.status = ThreadStatus::Running;
    let out = w.apply(vec![upsert(&t), item(2, 6, ItemStatus::Done, ItemBody::Request(answered))], 50);
    assert_eq!(lives(&out).last().unwrap().phase, LivePhase::Working);
}

#[test]
fn questions_offer_their_options_or_a_reply() {
    let host = "h";
    let t = thread(3, ThreadStatus::Waiting);
    let question = |multi: bool, options: Vec<QuestionOption>| AgentRequest {
        id: RequestId(9),
        provider_ref: String::new(),
        kind: RequestKind::Question { header: String::new(), question: "Which database?".into(), options, multi_select: multi },
        resolution: None,
        choices: Vec::new(),
    };
    let a = request_alert(host, &t, &question(false, vec!["Postgres".into(), "SQLite".into()]), 1);
    assert_eq!(a.kind, AlertKind::Question);
    assert_eq!(a.actions.iter().map(|x| (x.id.as_str(), x.label.as_str())).collect::<Vec<_>>(), [("option:0", "Postgres"), ("option:1", "SQLite")]);
    assert_eq!(request_alert(host, &t, &question(true, vec!["a".into()]), 1).kind, AlertKind::Input);
    assert_eq!(request_alert(host, &t, &question(false, vec![]), 1).kind, AlertKind::Input);
    let plan = AgentRequest { kind: RequestKind::Plan { plan: "1. Do it\n\n2. More".into() }, ..question(false, vec![]) };
    let a = request_alert(host, &t, &plan, 1);
    assert_eq!(a.body, "Plan ready: 1. Do it");
    assert_eq!(a.actions[0].label, "Start");

    // Answers map back to decisions.
    let q = question(false, vec!["Postgres".into(), "SQLite".into()]);
    assert_eq!(decision_for(&q, &AnswerReply::Option { index: 1 }), Ok(Decision::Answer { text: "SQLite".into() }));
    assert!(decision_for(&q, &AnswerReply::Option { index: 7 }).is_err());
    assert_eq!(decision_for(&q, &AnswerReply::Text { text: " MySQL ".into() }), Ok(Decision::Answer { text: "MySQL".into() }));
    assert!(decision_for(&q, &AnswerReply::Allow).is_err());
    let run = AgentRequest { kind: command("rm -rf build"), ..q.clone() };
    assert_eq!(decision_for(&run, &AnswerReply::Allow), Ok(Decision::Allow));
    assert_eq!(decision_for(&run, &AnswerReply::Deny), Ok(Decision::Deny { feedback: String::new() }));
    assert!(decision_for(&run, &AnswerReply::Option { index: 0 }).is_err());
}

#[test]
fn failures_and_stops_say_so() {
    let mut w = Watcher::new("studio");
    w.apply(vec![upsert(&thread(4, ThreadStatus::Running))], 1);
    let out = w.apply(vec![upsert(&thread(4, ThreadStatus::Failed { message: "provider exited".into() }))], 2);
    assert_eq!((alerts(&out)[0].kind, alerts(&out)[0].body.as_str()), (AlertKind::Failed, "provider exited"));
    assert_eq!(lives(&out)[0].phase, LivePhase::Failed);

    w.apply(vec![upsert(&thread(5, ThreadStatus::Running))], 3);
    let out = w.apply(vec![item(5, 1, ItemStatus::Done, turn_end(true, 0))], 4);
    assert_eq!(alerts(&out)[0].body, "Stopped.");
    assert_eq!(lives(&out)[0].phase, LivePhase::Stopped);
}

#[test]
fn glances_count_and_are_throttled() {
    let mut w = Watcher::new("studio");
    let out = w.apply(vec![upsert(&thread(1, ThreadStatus::Running))], 1_000);
    let glance = out.iter().find_map(|n| if let Notice::Glance(g) = n { Some(g.clone()) } else { None }).unwrap();
    assert_eq!((glance.waiting, glance.running), (0, 1));
    // Another running thread soon after: held for the tick.
    let out = w.apply(vec![upsert(&thread(2, ThreadStatus::Running))], 2_000);
    assert!(!out.iter().any(|n| matches!(n, Notice::Glance(_))));
    // But more waiting requests go at once.
    let mut t = thread(3, ThreadStatus::Waiting);
    t.pending = vec![request(1, command("ls"))];
    let out = w.apply(vec![upsert(&t)], 3_000);
    let glance = out.iter().find_map(|n| if let Notice::Glance(g) = n { Some(g.clone()) } else { None }).unwrap();
    assert_eq!((glance.waiting, glance.running), (1, 3));
    assert_eq!(glance.threads[0].thread, 3, "the one that needs you first");
    assert_eq!(glance.threads[0].phase, LivePhase::NeedsYou);

    // Usage limits ride along, in steps of ten percent.
    let window = |used: f32| QuotaWindowState {
        window: QuotaWindow { window: "five_hour".into(), utilization: Some(used), resets_ms: 99_000, rejected: false },
        label: "5-hour".into(),
        span_ms: 0,
        burn_per_hour: None,
        runs_out_ms: None,
    };
    let mut board = QuotaBoard::default();
    board.accounts.push(AccountQuota { name: "Claude".into(), windows: vec![window(0.42)], ..AccountQuota::default() });
    let quota = |board: &QuotaBoard| Update::Events(vec![Envelope { seq: 0, event: Event::Quota(Box::new(board.clone())) }]);
    let out = w.apply(vec![quota(&board)], 100_000);
    let glance = out.iter().find_map(|n| if let Notice::Glance(g) = n { Some(g.clone()) } else { None }).unwrap();
    assert_eq!(glance.limits, vec![GlanceLimit { label: "Claude · 5-hour".into(), used_percent: 40, resets_ms: Some(99_000) }]);
    // A small move inside the step sends nothing.
    board.accounts[0].windows = vec![window(0.44)];
    assert!(!w.apply(vec![quota(&board)], 300_000).iter().any(|n| matches!(n, Notice::Glance(_))));
}

fn target(to: Target) -> PushTarget {
    PushTarget {
        device: "dev1".into(),
        name: "Phone".into(),
        to,
        key: PushKey::generate().unwrap().to_base64(),
        alerts: push_alerts::ALL,
        live: true,
        live_start_token: String::new(),
        live_tokens: HashMap::new(),
        glance: true,
        mailbox: String::new(),
        registered_ms: 0,
        last_push_ms: 0,
        error: String::new(),
    }
}

fn live(phase: LivePhase) -> Notice {
    Notice::Live(LiveState { thread: 7, title: "t".into(), phase, started_ms: 1, step: String::new(), queued: 0, ended_ms: None })
}

#[test]
fn plans_follow_what_each_device_wants() {
    let apns = Target::Apns { token: "ab".repeat(32), topic: "dev.orbit.mobile".into(), sandbox: false };
    let mut t = target(apns);
    let alert = |kind| {
        Notice::Alert(Alert { kind, host: "h".into(), thread: 7, title: "t".into(), body: "b".into(), request: None, actions: vec![], at_ms: 1 })
    };
    let req = plan(&t, &alert(AlertKind::Approval), false).unwrap();
    assert!(req.urgent);
    assert_eq!(req.kind, PushKind::Alert);
    // The blob opens for this device only.
    let key = PushKey::from_base64(&t.key).unwrap();
    assert_eq!(Notice::open(&key, "dev1", &req.blob).unwrap(), alert(AlertKind::Approval));
    assert!(!plan(&t, &alert(AlertKind::Finished), false).unwrap().urgent);
    t.alerts = push_alerts::APPROVAL;
    assert!(plan(&t, &alert(AlertKind::Finished), false).is_none());

    // iOS Live Activities: nothing without a token; started once by the
    // push-to-start token; then updated through the activity's own token.
    assert!(plan(&t, &live(LivePhase::Working), false).is_none());
    t.live_start_token = "start".into();
    let start = plan(&t, &live(LivePhase::Working), false).unwrap();
    assert_eq!(start.kind, PushKind::LiveStart);
    assert!(matches!(&start.to, Target::Apns { token, .. } if token == "start"));
    assert!(plan(&t, &live(LivePhase::Working), true).is_none());
    t.live_tokens.insert(7, "activity".into());
    let update = plan(&t, &live(LivePhase::Working), true).unwrap();
    assert!(matches!(&update.to, Target::Apns { token, .. } if token == "activity"));
    assert_eq!(plan(&t, &live(LivePhase::Finished), true).unwrap().kind, PushKind::LiveEnd);
    t.live = false;
    assert!(plan(&t, &live(LivePhase::Working), true).is_none());

    // Android: a data message to the same token.
    let fcm = target(Target::Fcm { token: "f".into() });
    assert_eq!(plan(&fcm, &live(LivePhase::Working), false).unwrap().kind, PushKind::Live);
    let glance = Notice::Glance(Glance::default());
    assert_eq!(plan(&fcm, &glance, false).unwrap().kind, PushKind::Background);
    let quiet = PushTarget { glance: false, ..fcm };
    assert!(plan(&quiet, &glance, false).is_none());
}

#[test]
fn registrations_are_checked_and_kept_owner_only() {
    assert!(target_of(&PushService::Apns { token: String::new(), topic: "x".into(), sandbox: false }).is_err());
    assert!(target_of(&PushService::Fcm { token: String::new() }).is_err());
    assert!(target_of(&PushService::UnifiedPush { endpoint: "http://ntfy.example.com/up".into() }).is_err());
    assert!(target_of(&PushService::UnifiedPush { endpoint: "https://ntfy.sh/upX?up=1".into() }).is_ok());

    let dir = tempfile::tempdir().unwrap();
    let mut file = PushFile { enabled: true, relay_url: "https://relay.example.com".into(), relay_token: "secret".into(), devices: vec![] };
    let mut t = target(Target::Fcm { token: "f".into() });
    t.mailbox = "box123".into();
    file.devices.push(t);
    file.save(dir.path()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "owner-only");
    }
    let back = PushFile::load(dir.path());
    assert_eq!(back, file);
    let status = back.status(None, Some("dev1"));
    assert!(status.has_token);
    assert_eq!(status.mailbox, "https://relay.example.com/v1/drop/box123");
    assert_eq!(status.devices[0].service, "FCM");
    assert!(back.status(None, Some("other")).mailbox.is_empty());
    assert!(back.status(None, None).mailbox.is_empty());
    // An old file without the newer fields still reads.
    std::fs::write(dir.path().join(FILE), r#"{"enabled":true,"devices":[{"device":"d","to":{"service":"fcm","token":"t"},"key":"k"}]}"#).unwrap();
    assert_eq!(PushFile::load(dir.path()).devices[0].alerts, push_alerts::ALL);
}

/// The publisher end to end: a real engine, a real relay in-process, and a
/// UnifiedPush endpoint on loopback standing in for the phone.
#[cfg(feature = "engine")]
mod live_relay {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use orbit_core::{EngineHandle, EngineOptions};
    use orbit_relay::payload::Answer;
    use orbit_relay::seal::sha256_hex;
    use orbit_relay::server::config::HostEntry;
    use orbit_relay::server::{Config, Relay};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    const TOKEN: &str = "push-test-host-token-0123456789";

    /// Collects the bodies posted to it.
    async fn endpoint() -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let got: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let seen = got.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let Ok(n) = stream.read(&mut chunk).await else { return };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                        let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                        let len: usize = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            seen.lock().unwrap().push(buf[end + 4..end + 4 + len].to_vec());
                            let _ = stream.write_all(b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
                            return;
                        }
                    }
                });
            }
        });
        (format!("http://127.0.0.1:{}/up/phone", addr.port()), got)
    }

    async fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
        for _ in 0..200 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting for {what}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn alerts_go_sealed_through_the_relay_and_answers_come_back() {
        let relay_dir = tempfile::tempdir().unwrap();
        let config = Config {
            data: relay_dir.path().to_owned(),
            hosts: vec![HostEntry { name: "test".into(), token_sha256: sha256_hex(TOKEN.as_bytes()) }],
            ..Config::default()
        };
        let relay = Relay::new(&config).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(relay.serve(listener, std::future::pending()));
        let (phone, got) = endpoint().await;

        let data = tempfile::tempdir().unwrap();
        let engine = EngineHandle::start(EngineOptions { data_dir: data.path().to_owned(), probe_providers: false }).unwrap();
        let push = Push::start(engine.clone(), data.path());

        // Only the computer configures; only a device registers.
        let config = PushConfig { enabled: true, relay_url: relay_url.clone(), relay_token: TOKEN.into() };
        assert!(push.command(Some(("dev1", "Phone")), PushCommand::Configure(config.clone())).is_err());
        assert!(push.command(None, PushCommand::Configure(config)).unwrap().has_token);
        let key = PushKey::generate().unwrap();
        let registration = PushRegistration {
            service: PushService::UnifiedPush { endpoint: phone },
            key: key.to_base64(),
            alerts: push_alerts::ALL,
            live: true,
            live_start_token: String::new(),
            glance: false,
        };
        assert!(push.command(None, PushCommand::Register(registration.clone())).is_err());
        let status = push.command(Some(("dev1", "Phone")), PushCommand::Register(registration)).unwrap();
        assert_eq!(status.devices.len(), 1);
        let mailbox = status.mailbox.clone();
        assert!(mailbox.starts_with(&format!("{relay_url}/v1/drop/")), "{mailbox}");
        // The status never carries the token back.
        assert!(!format!("{status:?}").contains(TOKEN));

        // A test alert reaches the phone, sealed for it.
        push.command(None, PushCommand::Test).unwrap();
        wait_for("the test alert", || !got.lock().unwrap().is_empty()).await;
        let blob = orbit_relay::seal::b64(&got.lock().unwrap()[0]);
        let Notice::Alert(alert) = Notice::open(&key, "dev1", &blob).unwrap() else { panic!("an alert") };
        assert_eq!(alert.title, "Test");
        assert!(!String::from_utf8_lossy(&got.lock().unwrap()[0]).contains("Test"));
        wait_for("the push to be recorded", || push.status(None).devices[0].last_push_ms > 0).await;

        // The phone answers a request through its mailbox; the host opens
        // it and acts on it (here: there is no such request any more).
        let answer = Answer::new(42, 7, AnswerReply::Allow, now_ms()).unwrap();
        let sealed = answer.seal(&key, "dev1").unwrap();
        let (host_port, path) = mailbox.trim_start_matches("http://").split_once('/').unwrap();
        let drop_answer = |body: String| {
            let (host_port, path) = (host_port.to_owned(), path.to_owned());
            async move {
                let mut s = tokio::net::TcpStream::connect(&host_port).await.unwrap();
                let req = format!("POST /{path} HTTP/1.1\r\nhost: {host_port}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                s.write_all(req.as_bytes()).await.unwrap();
                let mut out = Vec::new();
                let _ = s.read_to_end(&mut out).await;
                String::from_utf8_lossy(&out).split(' ').nth(1).unwrap_or_default().to_owned()
            }
        };
        // The relay may need a moment to have the mailbox open.
        let mut status = String::new();
        for _ in 0..100 {
            status = drop_answer(sealed.clone()).await;
            if status == "202" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(status, "202");
        wait_for("the answer", || !push.answered().is_empty()).await;
        let answered = push.answered();
        assert_eq!(answered[0].0, RequestId(7));
        assert!(answered[0].1.as_ref().is_err_and(|e| e.contains("already answered")), "{answered:?}");
        // The same answer again is a replay: ignored.
        assert_eq!(drop_answer(sealed).await, "202");
        // A forged one (another key) is refused.
        let forged = Answer::new(42, 8, AnswerReply::Allow, now_ms()).unwrap().seal(&PushKey::generate().unwrap(), "dev1").unwrap();
        assert_eq!(drop_answer(forged).await, "202");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(push.answered().len(), 1);

        // Unregistering stops it.
        assert!(push.command(Some(("dev1", "Phone")), PushCommand::Unregister).unwrap().devices.is_empty());
        engine.shutdown();
    }

    /// Posts `body` to `url` (`http://127.0.0.1:port/path`) and returns the
    /// status code.
    async fn post(url: &str, body: &str, headers: &[(&str, &str)]) -> String {
        let (host_port, path) = url.trim_start_matches("http://").split_once('/').unwrap();
        let mut s = tokio::net::TcpStream::connect(host_port).await.unwrap();
        let extra: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
        let req = format!("POST /{path} HTTP/1.1\r\nhost: {host_port}\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{body}", body.len());
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out).await;
        String::from_utf8_lossy(&out).split(' ').nth(1).unwrap_or_default().to_owned()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_relay_holds_webhook_deliveries_until_the_host_hands_them_to_the_automation() {
        let relay_dir = tempfile::tempdir().unwrap();
        let config = Config {
            data: relay_dir.path().to_owned(),
            hosts: vec![HostEntry { name: "test".into(), token_sha256: sha256_hex(TOKEN.as_bytes()) }],
            ..Config::default()
        };
        let relay = Relay::new(&config).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(relay.serve(listener, std::future::pending()));

        let data = tempfile::tempdir().unwrap();
        let engine = EngineHandle::start(EngineOptions { data_dir: data.path().to_owned(), probe_providers: false }).unwrap();
        let hook_token = "relay-held-hook-0123456789abcdef";
        let spec = AutomationSpec {
            name: "On push".into(),
            target: RunTarget::Project,
            prompt: "Look at {{body.ref}}".into(),
            triggers: vec![Trigger::Webhook(Box::new(WebhookTrigger { token: hook_token.into(), ..Default::default() }))],
            ..Default::default()
        };
        let Ok(Reply::Automation(AutomationReply::Saved(id))) =
            engine.call(Command::Automation(AutomationCommand::Save { id: None, spec: Box::new(spec) })).await.unwrap()
        else {
            panic!()
        };
        let deliveries = |engine: &EngineHandle| {
            let engine = engine.clone();
            async move {
                match engine.call(Command::Automation(AutomationCommand::Deliveries { id, limit: 0 })).await.unwrap() {
                    Ok(Reply::Automation(AutomationReply::Deliveries(list))) => list,
                    other => panic!("{other:?}"),
                }
            }
        };

        // The box's address says nothing of the hook's own.
        let drop_url = webhook_drop_url(&relay_url, hook_token);
        assert!(!drop_url.contains(hook_token) && drop_url.starts_with(&format!("{relay_url}/v1/drop/")), "{drop_url}");
        // The box was opened while the host was online; now nothing polls
        // it: the relay holds what arrives.
        let open = orbit_core::forge::http::send(
            "PUT",
            &format!("{relay_url}/v1/boxes/{}", webhook_box(hook_token)),
            &[("authorization", format!("Bearer {TOKEN}")), ("content-type", "application/json".to_owned())],
            Some(br#"{"kind":"webhook","label":"automation webhook"}"#.to_vec()),
        )
        .await
        .unwrap();
        assert_eq!(open.status, 204);
        assert_eq!(post(&drop_url, r#"{"ref":"main"}"#, &[("x-github-event", "push"), ("cookie", "secret")]).await, "202");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(deliveries(&engine).await.is_empty(), "held, not delivered");

        // The host comes back with the relay set up: it takes the held
        // delivery and hands it to the automation.
        let push = Push::start(engine.clone(), data.path());
        let config = PushConfig { enabled: false, relay_url: relay_url.clone(), relay_token: TOKEN.into() };
        push.command(None, PushCommand::Configure(config)).unwrap();
        wait_for("the held delivery", || push.held_delivered() == 1).await;
        let list = deliveries(&engine).await;
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].outcome, DeliveryOutcome::Accepted, "{list:?}");
        let detail = match engine.call(Command::Automation(AutomationCommand::Delivery { id, delivery: list[0].id })).await.unwrap() {
            Ok(Reply::Automation(AutomationReply::Delivery(detail))) => detail,
            other => panic!("{other:?}"),
        };
        let headers = format!("{:?}", detail.headers);
        assert!(headers.contains("x-github-event") && headers.contains("x-orbit-relay-received-ms"), "{headers}");
        assert!(!headers.contains("cookie"), "the relay keeps only identifying headers: {headers}");

        // While it is online, a delivery through the relay arrives at once.
        assert_eq!(post(&drop_url, r#"{"ref":"dev"}"#, &[]).await, "202");
        wait_for("the live delivery", || push.held_delivered() == 2).await;
        assert_eq!(deliveries(&engine).await.len(), 2);
        engine.shutdown();
    }
}
