//! What a restart does to work in progress: turns it cut off continue (or
//! say how to), and the computer is kept awake while agents work.

use super::*;
use crate::engine::resume::CONTINUE_PROMPT;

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
    let mut h = Harness::open_with(dir.to_owned(), launcher);
    if let Some(settings) = settings {
        h.call(Command::UpdateSettings { settings: Box::new(settings) });
    }
    let id = h.new_thread();
    h.send(id, "slow");
    h.wait("the turn to run", |h| h.thread(id).status == ThreadStatus::Running);
    h.engine.shutdown();
    id
}

#[test]
fn a_turn_a_restart_cut_off_continues_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let id = cut_off(dir.path(), fake_launcher(), None);
    let mut h = Harness::open(dir.path().to_owned());
    h.wait("the continued turn", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    let items = timeline(&h, id);
    assert!(notices(&items).iter().any(|n| n.ends_with("Continuing it.")), "{:?}", notices(&items));
    let continued: Vec<&Item> = items.iter().filter(|i| i.turn == 2).collect();
    assert!(continued.iter().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == CONTINUE_PROMPT)));
    assert!(continued.iter().any(|i| matches!(&i.body, ItemBody::Assistant { text } if text.starts_with("echo: Orbit restarted"))));
}

#[test]
fn nothing_continues_when_the_setting_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::default();
    settings.sessions.resume_after_restart = false;
    let id = cut_off(dir.path(), fake_launcher(), Some(settings));
    let h = Harness::open(dir.path().to_owned());
    assert!(!h.settings.sessions.resume_after_restart);
    std::thread::sleep(Duration::from_millis(300));
    let items = timeline(&h, id);
    assert!(notices(&items).iter().any(|n| n.ends_with("Send a message to continue.")), "{:?}", notices(&items));
    assert!(items.iter().all(|i| i.turn <= 1), "nothing was sent");
    assert_eq!(h.thread(id).status, ThreadStatus::Idle);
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
    assert!(notices(&items).iter().any(|n| n.contains("isn’t continued a second time")), "{:?}", notices(&items));
    assert!(items.iter().all(|i| i.turn <= 2), "no third turn");
    assert_eq!(h.thread(id).status, ThreadStatus::Idle);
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
