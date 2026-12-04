//! What a restart does to work in progress: turns it cut off continue (or
//! say why not), their queues follow, and the computer is kept awake while
//! agents work.

use super::*;
use crate::engine::resume::{CONTINUE_PROMPT, CONTINUE_WITHIN_MS, STOPPED};
use crate::store::Store;

/// The fake agent, except that a continuation runs until shut down, as a
/// turn that a second restart cuts off would.
fn continuation_hangs() -> Launcher {
    let mut inner = fake_launcher();
    Box::new(move |kind, spec, events| {
        let session = inner(kind, spec, events);
        let (input, rx) = mpsc::bounded_blocking_async::<SessionInput>(64);
        tokio::spawn(async move {
            while let Ok(mut msg) = rx.recv().await {
                if let SessionInput::Prompt { text, .. } = &mut msg
                    && text == CONTINUE_PROMPT
                {
                    *text = "stuck".into();
                }
                if !session.send(msg) {
                    return;
                }
            }
        });
        SessionHandle { input }
    })
}

fn timeline(h: &Harness, id: ThreadId) -> Vec<Item> {
    match h.call(Command::OpenThread { id }) {
        Reply::Timeline { items, .. } => items,
        other => panic!("{other:?}"),
    }
}

fn notices(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::Notice { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// A thread whose turn is running when the engine stops.
fn cut_off(dir: &std::path::Path, launcher: Launcher, settings: Option<Settings>) -> ThreadId {
    cut_off_with_queue(dir, launcher, settings, None)
}

/// [`cut_off`], with `queued` waiting behind the running turn.
fn cut_off_with_queue(dir: &std::path::Path, launcher: Launcher, settings: Option<Settings>, queued: Option<&str>) -> ThreadId {
    let mut h = Harness::open_with(dir.to_owned(), launcher);
    if let Some(settings) = settings {
        h.call(Command::UpdateSettings { settings: Box::new(settings) });
    }
    let id = h.new_thread();
    h.send(id, "slow");
    h.wait("the turn to run", |h| h.thread(id).status == ThreadStatus::Running);
    if let Some(text) = queued {
        h.send(id, text);
        h.wait("queued", |h| h.thread(id).queued == 1);
    }
    h.engine.shutdown();
    id
}

/// Opens an engine on `dir` directly, recovering as if the time were `now`.
/// Its agents' events go nowhere: for what recovery decides, not what runs.
fn recover_at(dir: &std::path::Path, now: u64) -> Orchestrator {
    let store = Store::open(dir).unwrap();
    let (agent_tx, _agent_rx) = mpsc::unbounded_async();
    let (internal_tx, _internal_rx) = mpsc::unbounded_async();
    let (term_tx, _term_rx) = mpsc::bounded_blocking_async(crate::terminal::OUTPUT_CAPACITY);
    let (exit_tx, _exit_rx) = mpsc::unbounded_async();
    let mut o = Orchestrator::new(store, agent_tx, internal_tx, fake_launcher(), term_tx, exit_tx);
    o.restart_clock = Some(now);
    o.recover();
    o
}

fn assistant_said(items: &[Item], said: &str) -> bool {
    items.iter().any(|i| matches!(&i.body, ItemBody::Assistant { text } if text == said))
}

#[test]
fn a_turn_a_restart_cut_off_continues_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let id = cut_off(dir.path(), fake_launcher(), None);
    let mut h = Harness::open(dir.path().to_owned());
    h.wait("the continued turn", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    let items = timeline(&h, id);
    assert_eq!(notices(&items), ["Orbit restarted; this turn stopped. Continuing it."]);
    let continued: Vec<&Item> = items.iter().filter(|i| i.turn == 2).collect();
    assert!(continued.iter().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == CONTINUE_PROMPT)));
    assert!(continued.iter().any(|i| matches!(&i.body, ItemBody::Assistant { text } if text.starts_with("echo: Orbit restarted"))));
}

#[test]
fn a_continued_turn_sends_the_queue_after_it_without_a_hold() {
    let dir = tempfile::tempdir().unwrap();
    let id = cut_off_with_queue(dir.path(), fake_launcher(), None, Some("after the restart"));
    let mut h = Harness::open(dir.path().to_owned());
    // The continued turn, then the queued message, with nothing to resume.
    h.wait("the continued turn and the queue", |h| {
        h.thread(id).turns == 3 && h.thread(id).queued == 0 && h.thread(id).status == ThreadStatus::Idle
    });
    assert!(!h.queue_held(id));
    let items = timeline(&h, id);
    assert_eq!(notices(&items), [format!("{STOPPED} Continuing it.")]);
    let turn_of = |said: &str| items.iter().find(|i| matches!(&i.body, ItemBody::User(m) if m.text == said)).map(|i| i.turn);
    assert_eq!((turn_of(CONTINUE_PROMPT), turn_of("after the restart")), (Some(2), Some(3)), "the continued turn goes first");
    assert!(assistant_said(&items, "echo: after the restart"));
}

#[test]
fn nothing_continues_when_the_setting_is_off_and_the_queue_waits() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::default();
    settings.sessions.resume_after_restart = false;
    let id = cut_off_with_queue(dir.path(), fake_launcher(), Some(settings), Some("after the restart"));
    let mut h = Harness::open(dir.path().to_owned());
    assert!(!h.settings.sessions.resume_after_restart);
    h.wait("queue held after the restart", |h| h.queue_held(id));
    std::thread::sleep(Duration::from_millis(300));
    let items = timeline(&h, id);
    // One notice: the stopped turn and the queue it holds.
    assert_eq!(notices(&items), ["Orbit restarted; this turn stopped. 1 queued message waits until you resume the queue."]);
    assert!(items.iter().all(|i| i.turn <= 2), "nothing was sent");
    assert!(!items.iter().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == CONTINUE_PROMPT)));
    assert_eq!(h.thread(id).status, ThreadStatus::Idle);
    assert_eq!(h.thread(id).queued, 1);
    // Resume sends it.
    h.call(Command::ResumeQueue { thread: id });
    h.wait("queued message ran", |h| h.thread(id).queued == 0 && h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    assert!(assistant_said(&timeline(&h, id), "echo: after the restart"));
}

#[test]
fn a_turn_cut_off_over_an_hour_ago_is_not_continued_and_the_queue_waits() {
    let dir = tempfile::tempdir().unwrap();
    let id = cut_off_with_queue(dir.path(), fake_launcher(), None, Some("after the restart"));
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        // Five hours on (and a little: the turn's last activity was a moment
        // before now).
        let mut o = recover_at(dir.path(), now_ms() + 5 * 60 * 60 * 1000 + 1);
        assert!(o.store.settings().sessions.resume_after_restart);
        assert!(o.runtimes.get(&id).is_some_and(|r| r.queue_held && r.queue.len() == 1 && r.turn.is_none()));
        let items = o.store.load_timeline(id).unwrap().items().to_vec();
        assert_eq!(
            notices(&items),
            ["Orbit restarted 5 hours after this turn stopped. 1 queued message waits until you resume the queue."]
        );
        assert!(!items.iter().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == CONTINUE_PROMPT)));
        assert_eq!(o.store.thread(id).unwrap().turns, 1);
        o.shutdown();
    });
}

#[test]
fn a_turn_cut_off_within_the_hour_is_continued() {
    let dir = tempfile::tempdir().unwrap();
    let id = cut_off(dir.path(), fake_launcher(), None);
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        // Just inside the limit.
        let mut o = recover_at(dir.path(), now_ms() + CONTINUE_WITHIN_MS - 60_000);
        assert!(o.runtimes.get(&id).is_some_and(|r| r.turn.is_some() && !r.queue_held));
        let items = o.store.load_timeline(id).unwrap().items().to_vec();
        assert!(items.iter().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == CONTINUE_PROMPT)));
        o.shutdown();
    });
}

#[test]
fn a_continued_turn_cut_off_again_is_not_continued_twice() {
    let dir = tempfile::tempdir().unwrap();
    let id = cut_off(dir.path(), fake_launcher(), None);
    {
        let mut h = Harness::open_with(dir.path().to_owned(), continuation_hangs());
        h.wait("the continuation to run", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Running);
        h.engine.shutdown();
    }
    let h = Harness::open(dir.path().to_owned());
    std::thread::sleep(Duration::from_millis(300));
    let items = timeline(&h, id);
    assert_eq!(
        notices(&items),
        [format!("{STOPPED} Continuing it."), "Orbit restarted again; this turn stopped. Send a message to continue.".to_owned()]
    );
    assert!(items.iter().all(|i| i.turn <= 2), "no third turn");
    assert_eq!(h.thread(id).status, ThreadStatus::Idle);
}

#[test]
fn a_stopped_turn_is_reported_once_however_often_orbit_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::default();
    settings.sessions.resume_after_restart = false;
    let id = cut_off(dir.path(), fake_launcher(), Some(settings));
    for _ in 0..3 {
        let mut h = Harness::open(dir.path().to_owned());
        h.wait("recovered", |h| !timeline(h, id).is_empty() && h.thread(id).status == ThreadStatus::Idle);
        std::thread::sleep(Duration::from_millis(100));
        h.engine.shutdown();
    }
    let h = Harness::open(dir.path().to_owned());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(notices(&timeline(&h, id)), [format!("{STOPPED} Send a message to continue.")]);
}

#[test]
fn a_request_a_restart_left_unanswered_closes_with_its_reason_and_one_notice() {
    let dir = tempfile::tempdir().unwrap();
    let id;
    {
        let mut h = Harness::open(dir.path().to_owned());
        id = h.new_thread();
        h.send(id, "ask");
        h.wait("the request", |h| h.thread(id).status == ThreadStatus::Waiting);
        h.engine.shutdown();
    }
    let h = Harness::open(dir.path().to_owned());
    std::thread::sleep(Duration::from_millis(300));
    let items = timeline(&h, id);
    let resolution = items.iter().find_map(|i| match &i.body {
        ItemBody::Request(r) => r.resolution.clone(),
        _ => None,
    });
    assert_eq!(resolution.and_then(|d| d.unanswered_reason()), Some(UnansweredReason::Restarted));
    assert_eq!(notices(&items), [format!("{STOPPED} Send a message to continue.")]);
    assert!(h.thread(id).pending.is_empty());
}

#[test]
fn archived_threads_are_not_continued() {
    let dir = tempfile::tempdir().unwrap();
    let id;
    {
        let mut h = Harness::open(dir.path().to_owned());
        id = h.new_thread();
        h.send(id, "slow");
        h.wait("the turn to run", |h| h.thread(id).status == ThreadStatus::Running);
        h.call(Command::UpdateThread { id, patch: ThreadPatch { archived: Some(true), ..Default::default() } });
        h.wait("archived", |h| h.thread(id).archived);
        h.engine.shutdown();
    }
    let h = Harness::open(dir.path().to_owned());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.thread(id).turns, 1);
}

fn keeping_awake(h: &Harness) -> bool {
    match h.call(Command::Host(HostCommand::Activity)) {
        Reply::Host(HostReply::Activity(a)) => a.keeping_awake,
        other => panic!("{other:?}"),
    }
}

/// Polls until the engine's tick (every half second) brings `want`.
fn wait_awake(h: &Harness, want: bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while keeping_awake(h) != want {
        assert!(Instant::now() < deadline, "keeping awake never became {want}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_computer_is_kept_awake_while_a_turn_runs_and_the_setting_says_so() {
    let mut h = Harness::new();
    assert!(h.settings.sessions.keep_awake, "on by default");
    assert!(!keeping_awake(&h));
    let id = h.new_thread();
    h.send(id, "slow");
    h.wait("the turn to run", |h| h.thread(id).status == ThreadStatus::Running);
    wait_awake(&h, true);
    // Turning it off releases at once, even mid-turn.
    let mut settings = h.settings.clone();
    settings.sessions.keep_awake = false;
    h.call(Command::UpdateSettings { settings: Box::new(settings.clone()) });
    wait_awake(&h, false);
    settings.sessions.keep_awake = true;
    h.call(Command::UpdateSettings { settings: Box::new(settings) });
    wait_awake(&h, true);
    // The turn ends: the hold stays through the grace minute.
    h.call(Command::Interrupt { thread: id });
    h.wait("the turn to end", |h| h.thread(id).status == ThreadStatus::Idle);
    std::thread::sleep(Duration::from_millis(700));
    assert!(keeping_awake(&h));
}
