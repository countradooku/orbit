//! Opening a long thread with only its newest turns, and paging earlier
//! ones in.

use orbit_proto::*;

use super::Harness;

fn page(reply: Reply) -> TimelinePage {
    match reply {
        Reply::TimelinePage(page) => page,
        other => panic!("{other:?}"),
    }
}

fn turns(page: &TimelinePage) -> Vec<u32> {
    let mut turns: Vec<u32> = page.items.iter().map(|i| i.turn).collect();
    turns.dedup();
    turns
}

#[test]
fn a_long_thread_opens_with_its_newest_turns_and_pages_back_to_the_first() {
    let mut h = Harness::new();
    let id = h.new_thread();
    for n in 1..=12 {
        h.send(id, &format!("message {n}"));
        h.wait("the turn", |h| h.thread(id).turns == n && h.thread(id).status == ThreadStatus::Idle);
    }
    h.call(Command::CloseThread { id });
    h.call(Command::UpdateThread { id, patch: ThreadPatch { unread: Some(true), ..Default::default() } });

    let tail = page(h.call(Command::OpenThreadTail { id }));
    assert_eq!(turns(&tail), (3..=12).collect::<Vec<_>>(), "ten of your turns");
    assert!(tail.earlier && tail.first_turn == 3);
    assert!(tail.items.iter().all(|i| i.status == ItemStatus::Done));
    h.wait("the thread read", |h| !h.thread(id).unread);

    let earlier = page(h.call(Command::ReadEarlier { id, before: tail.first_turn, reach: Reach::Page }));
    assert_eq!(turns(&earlier), vec![1, 2]);
    assert!(!earlier.earlier);
    assert_ne!(earlier.mark, tail.mark, "each read has its own mark");

    // With the whole timeline, nothing is missing or twice.
    let Reply::Timeline { items: all, .. } = h.call(Command::ReadTimeline { id, after: None, limit: 0 }) else { panic!() };
    let mut paged = earlier.items.clone();
    paged.extend(tail.items.clone());
    assert_eq!(paged, all);

    // A search hit's turn, and everything.
    let hit = all.iter().find(|i| matches!(&i.body, ItemBody::User(m) if m.text == "message 2")).unwrap().id;
    let through = page(h.call(Command::ReadEarlier { id, before: tail.first_turn, reach: Reach::Item(hit) }));
    assert_eq!(turns(&through), vec![1, 2]);
    let everything = page(h.call(Command::ReadEarlier { id, before: u32::MAX, reach: Reach::All }));
    assert_eq!(everything.items, all);
}

#[test]
fn reading_earlier_turns_of_a_thread_nobody_has_open_changes_nothing() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "hello");
    h.wait("the turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    h.call(Command::CloseThread { id });
    h.call(Command::UpdateThread { id, patch: ThreadPatch { unread: Some(true), ..Default::default() } });
    h.wait("the thread unread", |h| h.thread(id).unread);
    let all = page(h.call(Command::ReadEarlier { id, before: u32::MAX, reach: Reach::Page }));
    assert_eq!(turns(&all), vec![1]);
    std::thread::sleep(std::time::Duration::from_millis(50));
    while let Ok(env) = h.events.try_recv() {
        h.apply(env.event);
    }
    assert!(h.thread(id).unread, "reading is not opening");
    let gone = h.engine.call(Command::ReadEarlier { id: ThreadId::new(), before: 1, reach: Reach::Page }).recv().unwrap();
    assert!(gone.is_err());
}
