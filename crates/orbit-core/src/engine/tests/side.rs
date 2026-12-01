//! Threads started in one step, side chats and regenerated titles.

use std::time::Duration;

use orbit_proto::*;

use super::{Harness, scripted_launcher, titles};

fn begin(text: &str, attachments: Vec<Attachment>) -> Command {
    Command::BeginThread(Box::new(ThreadBegin {
        project: None,
        config: ThreadConfig::default(),
        place: ThreadPlace::Checkout,
        text: text.into(),
        attachments,
    }))
}

#[test]
fn a_thread_begins_with_its_first_message_or_not_at_all() {
    let mut h = Harness::new();
    let Reply::Thread(id) = h.call(begin("hello from home", vec![])) else { panic!() };
    h.wait("the first turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    assert_eq!(h.texts(1), vec!["user: hello from home", "agent: echo: hello from home"]);

    // A message that can't be sent leaves no thread behind.
    let before = h.threads.len();
    let empty = h.engine.call(begin("   ", vec![])).recv().unwrap();
    assert!(empty.is_err());
    let too_many: Vec<Attachment> =
        (0..=MAX_ATTACHMENTS).map(|n| Attachment { name: format!("{n}.txt"), mime: "text/plain".into(), hash: String::new(), size: 1 }).collect();
    assert!(h.engine.call(begin("files", too_many)).recv().unwrap().is_err());
    assert!(h.engine.call(begin("/btw what is this?", vec![])).recv().unwrap().is_err(), "no side chat of an empty thread");
    std::thread::sleep(Duration::from_millis(50));
    h.wait("events", |_| true);
    while let Ok(env) = h.events.try_recv() {
        h.apply(env.event);
    }
    assert_eq!(h.threads.len(), before, "nothing was created");
}

#[test]
fn a_side_chat_inherits_the_parents_access_and_stays_out_of_lists() {
    let mut h = Harness::new();
    // A parent at a level other than the default, so inheriting is visible.
    let config = ThreadConfig { access: Access::Readonly, ..Default::default() };
    let Reply::Thread(parent) = h.call(Command::CreateThread { project: None, config, worktree: false }) else { panic!() };
    h.send(parent, "the parent's question");
    h.wait("the parent's turn", |h| h.thread(parent).turns == 1 && h.thread(parent).status == ThreadStatus::Idle);

    // `/btw` sent to the thread opens a side chat instead.
    h.send(parent, "/btw what does this crate do?");
    h.wait("a side chat", |h| h.threads.values().any(|t| t.side));
    let side = h.threads.values().find(|t| t.side).unwrap().id;
    h.wait("its first turn", |h| h.thread(side).turns == 1 && h.thread(side).status == ThreadStatus::Idle);
    let record = h.thread(side);
    assert_eq!(record.parent, Some(parent));
    assert_eq!(record.config.access, Access::Readonly, "never more access than its parent (T3 #28110)");
    assert_eq!(record.config, h.thread(parent).config);
    assert_eq!(record.workspace, h.thread(parent).workspace);
    assert_eq!(h.texts(1).iter().filter(|t| t.contains("what does this crate do?")).count(), 2, "{:?}", h.texts(1));
    // The parent's own conversation is untouched.
    assert_eq!(h.thread(parent).turns, 1);
    assert!(!h.texts(2).iter().any(|t| t.contains("btw")));

    // Raising the parent's access later does not reach back, and a side
    // chat started then gets the new level.
    let full = ThreadConfig { access: Access::Full, ..h.thread(parent).config };
    h.call(Command::UpdateThread { id: parent, patch: ThreadPatch { config: Some(full), ..Default::default() } });
    h.wait("the new level", |h| h.thread(parent).config.access == Access::Full);
    let Reply::Thread(second) = h.call(Command::StartSideChat { parent, text: "and now?".into(), attachments: vec![] }) else {
        panic!()
    };
    h.wait("the second side chat", |h| h.thread(second).side);
    assert_eq!(h.thread(second).config.access, Access::Full);
    assert_eq!(h.thread(side).config.access, Access::Readonly);

    // Not a search result of its own.
    let Reply::SearchHits(hits) = h.call(Command::Search { query: "crate do".into(), limit: 20 }) else { panic!() };
    assert!(hits.iter().all(|hit| hit.thread != side), "{hits:?}");
    // No side chats of side chats.
    assert!(h.engine.call(Command::StartSideChat { parent: side, text: "x".into(), attachments: vec![] }).recv().unwrap().is_err());

    // They go with their parent.
    h.call(Command::DeleteThread { id: parent });
    h.wait("the parent and its side chats gone", |h| {
        !h.threads.contains_key(&parent) && !h.threads.contains_key(&side) && !h.threads.contains_key(&second)
    });
}

#[test]
fn a_title_is_written_again_on_request() {
    let specs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::open_with(dir.path().to_owned(), scripted_launcher(titles, specs));
    let id = h.new_thread();
    h.send(id, "the login form throws on submit");
    h.wait("a generated title", |h| h.thread(id).title == "Fix the login bug");
    h.call(Command::UpdateThread { id, patch: ThreadPatch { title: Some("Mine".into()), ..Default::default() } });
    h.wait("the rename", |h| h.thread(id).title == "Mine");
    assert_eq!(h.call(Command::RegenerateTitle { thread: id }), Reply::Done);
    h.wait("the regenerated title", |h| h.thread(id).title == "Fix the login bug");
    let empty = h.new_thread();
    assert!(h.engine.call(Command::RegenerateTitle { thread: empty }).recv().unwrap().is_err(), "nothing to title yet");
}

#[test]
fn removing_a_project_removes_each_side_chat_once() {
    let folder = tempfile::tempdir().unwrap();
    let mut h = Harness::new();
    let Reply::Project(project) = h.call(Command::AddProject { path: folder.path().display().to_string() }) else { panic!() };
    let Reply::Thread(parent) =
        h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    h.send(parent, "the question");
    h.wait("the parent's turn", |h| h.thread(parent).turns == 1 && h.thread(parent).status == ThreadStatus::Idle);
    let Reply::Thread(side) = h.call(Command::StartSideChat { parent, text: "beside".into(), attachments: vec![] }) else {
        panic!()
    };
    h.wait("the side chat", |h| h.threads.contains_key(&side));
    h.call(Command::RemoveProject { id: project });
    let mut removed = 0;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for the project's removal");
        let Ok(env) = h.events.try_recv() else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        match env.event {
            Event::ThreadRemoved(id) if id == side => removed += 1,
            Event::ProjectRemoved(id) if id == project => break,
            _ => {}
        }
    }
    assert_eq!(removed, 1, "with its parent, not again on its own");
}

/// A parent with one finished turn, so side chats have something to
/// continue from.
fn parent_with_a_turn(h: &mut Harness) -> ThreadId {
    let parent = h.new_thread();
    h.send(parent, "the parent's question");
    h.wait("the parent's turn", |h| h.thread(parent).turns == 1 && h.thread(parent).status == ThreadStatus::Idle);
    parent
}

#[test]
fn an_empty_side_chat_is_deleted_on_close_and_one_with_a_message_is_kept() {
    let mut h = Harness::new();
    let parent = parent_with_a_turn(&mut h);

    // `/side` with no question opens an empty side chat.
    let Reply::Thread(empty) = h.call(Command::Send { thread: parent, text: "/side".into(), attachments: vec![], steer: false })
    else {
        panic!()
    };
    h.wait("the empty side chat", |h| h.threads.contains_key(&empty));
    assert!(h.thread(empty).side);
    assert_eq!(h.thread(empty).turns, 0);
    assert_eq!(h.thread(parent).turns, 1, "the parent heard nothing");
    h.call(Command::CloseSideChat { thread: empty });
    h.wait("the unused side chat gone", |h| !h.threads.contains_key(&empty));

    // One asked in its panel continues the parent's conversation and stays.
    let Reply::Thread(used) = h.call(Command::OpenSideChat { parent }) else { panic!() };
    h.wait("the second side chat", |h| h.threads.contains_key(&used));
    h.send(used, "what did I ask?");
    h.wait("its first turn", |h| h.thread(used).turns == 1 && h.thread(used).status == ThreadStatus::Idle);
    h.call(Command::CloseSideChat { thread: used });
    std::thread::sleep(Duration::from_millis(50));
    h.wait("events", |_| true);
    while let Ok(env) = h.events.try_recv() {
        h.apply(env.event);
    }
    assert!(h.threads.contains_key(&used), "a side chat with a message is kept");
    assert!(h.engine.call(Command::CloseSideChat { thread: parent }).recv().unwrap().is_err(), "only side chats close");
}

#[test]
fn an_unused_side_chat_left_by_a_crash_goes_at_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let (parent, empty, used) = {
        let mut h = Harness::open(dir.path().to_owned());
        let parent = parent_with_a_turn(&mut h);
        let Reply::Thread(empty) = h.call(Command::OpenSideChat { parent }) else { panic!() };
        let Reply::Thread(used) = h.call(Command::StartSideChat { parent, text: "beside".into(), attachments: vec![] }) else {
            panic!()
        };
        h.wait("its turn", |h| h.threads.get(&used).is_some_and(|t| t.turns == 1 && t.status == ThreadStatus::Idle));
        h.engine.shutdown();
        (parent, empty, used)
    };
    let mut h = Harness::open(dir.path().to_owned());
    h.wait("the unused side chat gone", |h| !h.threads.contains_key(&empty));
    assert!(h.threads.contains_key(&parent));
    assert!(h.threads.contains_key(&used), "a side chat with a message stays");
}

#[test]
fn side_chats_are_archived_with_their_thread_and_come_back_with_it() {
    let mut h = Harness::new();
    let parent = parent_with_a_turn(&mut h);
    let Reply::Thread(side) = h.call(Command::StartSideChat { parent, text: "beside".into(), attachments: vec![] }) else {
        panic!()
    };
    h.wait("the side chat's turn", |h| h.threads.get(&side).is_some_and(|t| t.turns == 1 && t.status == ThreadStatus::Idle));
    h.call(Command::UpdateThread { id: parent, patch: ThreadPatch { archived: Some(true), ..Default::default() } });
    h.wait("both archived", |h| h.thread(parent).archived && h.thread(side).archived);
    assert!(h.engine.call(Command::OpenSideChat { parent }).recv().unwrap().is_err(), "no new side chat of an archived thread");
    h.call(Command::UpdateThread { id: parent, patch: ThreadPatch { archived: Some(false), ..Default::default() } });
    h.wait("both back", |h| !h.thread(parent).archived && !h.thread(side).archived);
}

#[test]
fn deleting_a_thread_removes_the_automations_that_continue_it() {
    let mut h = Harness::new();
    let parent = parent_with_a_turn(&mut h);
    let other = h.new_thread();
    let spec = |thread| AutomationSpec {
        name: "Nightly".into(),
        target: RunTarget::Thread(thread),
        prompt: "check the logs".into(),
        triggers: vec![Trigger::Interval { minutes: 600 }],
        ..Default::default()
    };
    let saved = |h: &Harness, thread| match h.call(Command::Automation(AutomationCommand::Save { id: None, spec: Box::new(spec(thread)) })) {
        Reply::Automation(AutomationReply::Saved(id)) => id,
        other => panic!("{other:?}"),
    };
    let (continues, elsewhere) = (saved(&h, parent), saved(&h, other));
    let exists = |h: &Harness, id| h.engine.call(Command::Automation(AutomationCommand::History { id, limit: 1 })).recv().unwrap().is_ok();
    assert!(exists(&h, continues));
    h.call(Command::DeleteThread { id: parent });
    h.wait("the thread gone", |h| !h.threads.contains_key(&parent));
    assert!(!exists(&h, continues), "it would only skip from now on");
    assert!(exists(&h, elsewhere), "another thread's automation stays");
}

#[test]
fn side_chats_follow_their_parents_restrictions_but_not_its_grants() {
    let mut h = Harness::new();
    let parent = parent_with_a_turn(&mut h);
    assert_eq!(h.thread(parent).config.access, Access::Ask);
    let Reply::Thread(side) = h.call(Command::OpenSideChat { parent }) else { panic!() };
    h.wait("the side chat", |h| h.threads.contains_key(&side));
    assert_eq!(h.thread(side).config, h.thread(parent).config, "it starts as its parent is");

    let patch = |h: &Harness, config: ThreadConfig| {
        h.call(Command::UpdateThread { id: parent, patch: ThreadPatch { config: Some(config), ..Default::default() } });
    };
    // Lowered: the side chat follows.
    patch(&h, ThreadConfig { access: Access::Readonly, ..h.thread(parent).config });
    h.wait("the lower level", |h| h.thread(side).config.access == Access::Readonly);
    // Raised: it does not.
    patch(&h, ThreadConfig { access: Access::AutoEdit, ..h.thread(parent).config });
    h.wait("the parent's new level", |h| h.thread(parent).config.access == Access::AutoEdit);
    assert_eq!(h.thread(side).config.access, Access::Readonly);
    // Plan mode reaches it too.
    patch(&h, ThreadConfig { mode: Mode::Plan, ..h.thread(parent).config });
    h.wait("plan mode", |h| h.thread(side).config.mode == Mode::Plan);
    assert_eq!(h.thread(side).config.access, Access::Readonly);
}

#[test]
fn turn_prompts_read_every_turn_of_the_log() {
    let mut h = Harness::new();
    let id = h.new_thread();
    for (n, text) in ["fix the parser\nand its tests", "  \nnow the docs", "ship it"].into_iter().enumerate() {
        h.send(id, text);
        let turn = n as u32 + 1;
        h.wait("the turn", |h| h.thread(id).turns == turn && h.thread(id).status == ThreadStatus::Idle);
    }
    let Reply::TurnPrompts(prompts) = h.call(Command::TurnPrompts { thread: id }) else { panic!() };
    let texts: Vec<(u32, &str)> = prompts.iter().map(|p| (p.turn, p.text.as_str())).collect();
    assert_eq!(texts, vec![(1, "fix the parser"), (2, "now the docs"), (3, "ship it")]);
}
