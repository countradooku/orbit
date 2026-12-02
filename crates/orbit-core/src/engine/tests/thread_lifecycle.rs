//! Thread lifecycle: preferences, tags, the arranged order, auto-settle and
//! what settling does.

use super::*;
use crate::store::Store;

const DAY: u64 = 86_400_000;

fn threads(h: &Harness, command: ThreadsCommand) -> ThreadsState {
    match h.call(Command::Threads(command)) {
        Reply::Threads(state) => *state,
        other => panic!("{other:?}"),
    }
}

/// Opens an engine on `dir` directly, for what a sweep decides at a given
/// time.
fn engine_at(dir: &std::path::Path) -> Orchestrator {
    let store = Store::open(dir).unwrap();
    let (agent_tx, _agent_rx) = mpsc::unbounded_async();
    let (internal_tx, _internal_rx) = mpsc::unbounded_async();
    let (term_tx, _term_rx) = mpsc::bounded_blocking_async(crate::terminal::OUTPUT_CAPACITY);
    let (exit_tx, _exit_rx) = mpsc::unbounded_async();
    Orchestrator::new(store, agent_tx, internal_tx, fake_launcher(), term_tx, exit_tx)
}

#[test]
fn preferences_tags_and_order_persist_and_go_out_as_events() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b, c);
    {
        let h = Harness::open(dir.path().to_owned());
        a = h.new_thread();
        b = h.new_thread();
        c = h.new_thread();
        let prefs = ThreadPrefs { auto_settle_days: 120, confirm_archive: true, ..Default::default() };
        let state = threads(&h, ThreadsCommand::SetPrefs(Box::new(prefs)));
        assert_eq!(state.prefs.auto_settle_days, AUTO_SETTLE_MAX_DAYS, "sanitized");
        let mut seen = None;
        let deadline = Instant::now() + Duration::from_secs(2);
        while seen.is_none() && Instant::now() < deadline {
            if let Ok(env) = h.events.try_recv()
                && let Event::Threads(state) = env.event
            {
                seen = Some(*state);
            }
        }
        assert!(seen.is_some_and(|s| s.prefs.confirm_archive), "Event::Threads carries the new state");

        let state = threads(&h, ThreadsCommand::SetTags { thread: a, tags: vec![" Later ".into(), "later".into(), "#Bug".into()] });
        assert_eq!(state.tags(a), ["bug".to_owned(), "later".to_owned()]);
        threads(&h, ThreadsCommand::SetAutoSettle { thread: b, auto_settle: AutoSettle::Never });
        let state = threads(&h, ThreadsCommand::Reorder { list: ThreadList::Pinned, order: vec![c, a] });
        assert_eq!(state.pinned_order, vec![c, a]);
        let state = threads(&h, ThreadsCommand::Reorder { list: ThreadList::Pinned, order: vec![b] });
        assert_eq!(state.pinned_order, vec![b, c, a], "the rest keep their place after it");
        assert!(h.engine.call(Command::Threads(ThreadsCommand::SetTags { thread: ThreadId(1), tags: vec![] })).recv().unwrap().is_err());
        h.engine.shutdown();
    }
    let h = Harness::open(dir.path().to_owned());
    let snapshot = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap();
    let state = *snapshot.threads_state;
    assert_eq!(state.prefs.auto_settle_days, AUTO_SETTLE_MAX_DAYS);
    assert_eq!(state.tags(a), ["bug".to_owned(), "later".to_owned()]);
    assert_eq!(state.meta(b).map(|m| m.auto_settle), Some(AutoSettle::Never));
    assert_eq!(state.pinned_order, vec![b, c, a]);

    // A deleted thread's tags and places go with it.
    h.call(Command::DeleteThread { id: a });
    let state = threads(&h, ThreadsCommand::State);
    assert!(state.meta(a).is_none());
    assert_eq!(state.pinned_order, vec![b, c]);
}

#[test]
fn auto_settle_takes_only_idle_threads_past_their_days() {
    let dir = tempfile::tempdir().unwrap();
    let (idle, never, pinned, waiting, snoozed);
    {
        let mut h = Harness::open(dir.path().to_owned());
        idle = h.new_thread();
        never = h.new_thread();
        pinned = h.new_thread();
        waiting = h.new_thread();
        snoozed = h.new_thread();
        threads(&h, ThreadsCommand::SetAutoSettle { thread: never, auto_settle: AutoSettle::Never });
        h.call(Command::UpdateThread { id: pinned, patch: ThreadPatch { pinned: Some(true), ..Default::default() } });
        h.send(waiting, "ask");
        h.wait("the question", |h| h.thread(waiting).status == ThreadStatus::Waiting);
        let far = now_ms() + 30 * DAY;
        h.call(Command::UpdateThread { id: snoozed, patch: ThreadPatch { snooze_until: Some(Some(far)), ..Default::default() } });
        h.wait("snoozed", |h| h.thread(snoozed).snoozed_until == Some(far));
        h.engine.shutdown();
    }
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut o = engine_at(dir.path());
        // Too soon: a week has not passed.
        assert!(o.auto_settle_sweep(now_ms() + 6 * DAY).is_empty());
        let settled = o.auto_settle_sweep(now_ms() + 8 * DAY);
        assert_eq!(settled, vec![idle]);
        // A question waits for an answer, however long.
        for kept in [never, pinned, snoozed, waiting] {
            assert!(!settled.contains(&kept), "{kept} settled");
            assert!(o.store.thread(kept).unwrap().settled_ms.is_none());
        }
        assert!(o.store.thread(idle).unwrap().settled_ms.is_some());
        // Off: nothing settles.
        o.threads_command(ThreadsCommand::SetPrefs(Box::new(ThreadPrefs { auto_settle_days: 0, ..Default::default() }))).unwrap();
        o.patch_thread(idle, ThreadPatch { settled: Some(false), ..Default::default() }).unwrap();
        assert!(o.auto_settle_sweep(now_ms() + 365 * DAY).is_empty());
    });
}

#[test]
fn settle_inactive_settles_now_what_auto_settle_may() {
    let mut h = Harness::new();
    let idle = h.new_thread();
    let never = h.new_thread();
    threads(&h, ThreadsCommand::SetAutoSettle { thread: never, auto_settle: AutoSettle::Never });
    threads(&h, ThreadsCommand::SettleInactive);
    h.wait("settled", |h| h.thread(idle).settled_ms.is_some());
    assert!(h.thread(never).settled_ms.is_none());
}

#[test]
fn a_snooze_in_the_past_is_refused_with_a_reason() {
    let h = Harness::new();
    let id = h.new_thread();
    let patch = ThreadPatch { snooze_until: Some(Some(now_ms() - 1_000)), ..Default::default() };
    let err = h.engine.call(Command::UpdateThread { id, patch }).recv().unwrap().unwrap_err();
    assert!(err.contains("already passed"), "{err}");
}

#[test]
fn settling_runs_the_projects_settle_script_and_closes_idle_terminals() {
    let folder = tempfile::tempdir().unwrap();
    let mut h = Harness::new();
    let Reply::Project(project) = h.call(Command::AddProject { path: folder.path().display().to_string() }) else { panic!() };
    let Reply::Thread(id) =
        h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    let prefs = ThreadPrefs { settle_scripts: vec![(project, "echo settled> settled.txt".into())], ..Default::default() };
    threads(&h, ThreadsCommand::SetPrefs(Box::new(prefs)));
    let Reply::Terminal(term) =
        h.call(Command::OpenTerminal { cwd: folder.path().display().to_string(), cols: 80, rows: 24 })
    else {
        panic!()
    };
    h.call(Command::BindTerminal { term, thread: Some(id) });
    h.call(Command::UpdateThread { id, patch: ThreadPatch { settled: Some(true), ..Default::default() } });
    h.wait_for("the settle script", Duration::from_secs(10), |_| folder.path().join("settled.txt").exists());
    // The shell at its prompt was closed with it.
    let closed = h.engine.call(Command::BindTerminal { term, thread: Some(id) }).recv().unwrap();
    assert!(closed.is_err(), "{closed:?}");
}

#[test]
fn a_message_of_attachments_only_is_titled_by_what_was_attached() {
    let mut h = Harness::new();
    let image = Attachment { name: "shot.png".into(), mime: "image/png".into(), hash: "a".repeat(64), size: 1 };
    let file = Attachment { name: "notes.md".into(), mime: "text/markdown".into(), hash: "b".repeat(64), size: 1 };
    let one = h.new_thread();
    h.call(Command::Send { thread: one, text: " ".into(), attachments: vec![image.clone()], steer: false });
    h.wait("titled", |h| !h.thread(one).title.is_empty());
    assert_eq!(h.thread(one).title, "Attached image");
    let two = h.new_thread();
    h.call(Command::Send { thread: two, text: String::new(), attachments: vec![file], steer: false });
    h.wait("titled", |h| !h.thread(two).title.is_empty());
    assert_eq!(h.thread(two).title, "File: notes.md");
}

#[test]
fn new_worktree_branches_take_the_prefix_from_the_preferences() {
    let dir = tempfile::tempdir().unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut o = engine_at(dir.path());
        let id = ThreadId(0x1234);
        assert!(o.new_branch_name(id).starts_with("orbit/"));
        let prefs = ThreadPrefs { branch_prefix: "team".into(), ..Default::default() };
        o.threads_command(ThreadsCommand::SetPrefs(Box::new(prefs))).unwrap();
        let name = o.new_branch_name(id);
        assert!(name.starts_with("team/") && name.len() > "team/".len(), "{name}");
        o.threads_command(ThreadsCommand::SetPrefs(Box::new(ThreadPrefs { branch_prefix: String::new(), ..Default::default() })))
            .unwrap();
        assert!(!o.new_branch_name(id).contains('/'), "no hard-coded prefix");
    });
}

#[test]
fn a_merged_pull_request_settles_its_thread_and_a_closed_one_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let (merged, closed, pinned);
    {
        let h = Harness::open(dir.path().to_owned());
        merged = h.new_thread();
        closed = h.new_thread();
        pinned = h.new_thread();
        h.call(Command::UpdateThread { id: pinned, patch: ThreadPatch { pinned: Some(true), ..Default::default() } });
        h.engine.shutdown();
    }
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut o = engine_at(dir.path());
        o.settle_after_pull_request(merged, true);
        o.settle_after_pull_request(closed, false);
        o.settle_after_pull_request(pinned, true);
        assert!(o.store.thread(merged).unwrap().settled_ms.is_some());
        assert!(o.store.thread(closed).unwrap().settled_ms.is_none(), "closing settles only when asked");
        assert!(o.store.thread(pinned).unwrap().settled_ms.is_none(), "a pin keeps it");
        let prefs = ThreadPrefs { settle_on_close: true, ..Default::default() };
        o.threads_command(ThreadsCommand::SetPrefs(Box::new(prefs))).unwrap();
        o.settle_after_pull_request(closed, false);
        assert!(o.store.thread(closed).unwrap().settled_ms.is_some());
    });
}

#[test]
fn a_scratch_thread_turns_into_a_project_with_its_files() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "write");
    h.wait("the turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let parent = tempfile::tempdir().unwrap();
    let folder = parent.path().join("notes-app");
    let command = |folder: &std::path::Path| Command::Threads(ThreadsCommand::TurnIntoProject { thread: id, folder: folder.display().to_string() });
    let reply = h.call(command(&folder));
    let Reply::Project(project) = reply else { panic!("{reply:?}") };
    h.wait("moved", |h| h.thread(id).project == Some(project));
    assert!(folder.join("written-by-agent.txt").exists(), "the agent's file came along");
    // Once only: it has a project now.
    assert!(h.engine.call(command(&parent.path().join("other"))).recv().unwrap().is_err());
    // Its next message works in the project's folder.
    h.send(id, "write");
    h.wait("the next turn", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
}

#[test]
fn scratch_folders_are_listed_and_a_deleted_threads_is_cleaned() {
    let mut h = Harness::new();
    let (kept, gone) = (h.new_thread(), h.new_thread());
    for id in [kept, gone] {
        h.send(id, "write");
        h.wait("the turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    }
    h.call(Command::DeleteThread { id: gone });
    let report = |h: &Harness, clean| match h.call(Command::Maintenance(MaintenanceCommand::ScratchFolders { clean })) {
        Reply::ScratchFolders(report) => *report,
        other => panic!("{other:?}"),
    };
    let found = report(&h, false);
    assert_eq!(found.folders.len(), 2, "{found:?}");
    assert!(found.folders.iter().any(|f| f.thread == gone && !f.live));
    let cleaned = report(&h, true);
    assert_eq!(cleaned.removed, 1);
    assert_eq!(cleaned.folders.iter().map(|f| f.thread).collect::<Vec<_>>(), vec![kept]);
}

#[test]
fn a_thread_comes_back_when_its_turn_ends_or_it_is_brought_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::open(dir.path().to_owned());
    let (a, b) = (h.new_thread(), h.new_thread());
    assert_eq!(threads(&h, ThreadsCommand::State).returned_ms(a), None, "a new thread has not come back yet");
    h.send(a, "hello");
    h.wait("the turn", |h| h.thread(a).turns == 1 && h.thread(a).status == ThreadStatus::Idle);
    let state = threads(&h, ThreadsCommand::State);
    let back = state.returned_ms(a).expect("the turn's end is a return");
    assert!(back >= h.thread(a).created_ms);
    // Settling is not a return; bringing it back is.
    h.call(Command::UpdateThread { id: b, patch: ThreadPatch { settled: Some(true), ..Default::default() } });
    assert_eq!(threads(&h, ThreadsCommand::State).returned_ms(b), None);
    h.call(Command::UpdateThread { id: b, patch: ThreadPatch { settled: Some(false), ..Default::default() } });
    let state = threads(&h, ThreadsCommand::State);
    assert!(state.returned_ms(b).is_some());
    assert_eq!(state.returned[0].0, b, "the latest return first");
    // Arranging the active list keeps the order host-side, like the pinned one.
    let state = threads(&h, ThreadsCommand::Reorder { list: ThreadList::Active, order: vec![b, a] });
    assert_eq!(state.active_order, vec![b, a]);
    h.call(Command::DeleteThread { id: b });
    let state = threads(&h, ThreadsCommand::State);
    assert_eq!(state.active_order, vec![a]);
    assert_eq!(state.returned_ms(b), None, "a deleted thread's return goes with it");
}
