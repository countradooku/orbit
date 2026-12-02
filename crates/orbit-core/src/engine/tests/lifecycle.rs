//! Lifecycle rows: the turning points a timeline marks (forks, new
//! sessions, compactions, messages sent from the queue).

use orbit_proto::*;

use super::Harness;

#[test]
fn a_fork_is_marked_on_both_sides_with_a_link_to_the_other() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "hi there");
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let reply = h.items.values().find(|i| matches!(i.body, ItemBody::Assistant { .. })).unwrap().id;
    let Reply::Thread(fork) = h.call(Command::ForkThread { id, at: reply }) else { panic!() };
    h.wait("both rows", |h| h.items.values().filter(|i| matches!(i.body, ItemBody::Lifecycle(_))).count() == 2);
    let rows: Vec<Lifecycle> = h
        .items
        .values()
        .filter_map(|i| match &i.body {
            ItemBody::Lifecycle(l) => Some(l.clone()),
            _ => None,
        })
        .collect();
    let title = h.thread(fork).title;
    assert!(rows.contains(&Lifecycle::ForkedFrom { thread: id, title: "hi there".into() }), "{rows:?}");
    assert!(rows.contains(&Lifecycle::ForkedInto { thread: fork, title }), "{rows:?}");
    // The fork's row ends its copy, in its last turn.
    let from = h.items.values().find(|i| matches!(i.body, ItemBody::Lifecycle(Lifecycle::ForkedFrom { .. }))).unwrap();
    assert_eq!(from.turn, 1);
    assert_eq!(Lifecycle::ForkedFrom { thread: id, title: "hi there".into() }.label(), "Forked from “hi there”");
    assert_eq!(Lifecycle::ForkedInto { thread: fork, title: "x".into() }.label(), "Conversation forked into “x”");
}

#[test]
fn compaction_labels_say_what_the_provider_reported() {
    let label = |before, after, auto| Lifecycle::Compacted { before, after, auto }.label();
    assert_eq!(label(0, 0, false), "Conversation compacted");
    assert_eq!(label(0, 0, true), "Conversation compacted automatically");
    assert_eq!(label(120_000, 0, false), "Conversation compacted (120K tokens before)");
    assert_eq!(label(27_445, 1_192, true), "Conversation compacted automatically: 27.4K → 1.2K tokens");
}
