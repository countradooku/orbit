//! Forks: copying a conversation into a new thread, also while its source
//! still runs, carried natively (the provider's own history) or as a
//! portable handoff (a written summary for providers that can't fork), and
//! merging what a fork did back into its parent.
//!
//! [`ThreadsCommand::Fork`] and [`ThreadsCommand::MergeBack`]; the older
//! [`Command::ForkThread`] is a native fork at an item.

use orbit_proto::*;

use super::orchestrator::{CommandResult, Orchestrator, display_title};
use super::sessions::{HANDOFF_TOKENS, build_handoff};

/// Whether a provider resumes its own history at a point (Claude Code's
/// `--resume-session-at`, Codex's thread fork).
pub(crate) fn forks_natively(kind: ProviderKind) -> bool {
    matches!(kind, ProviderKind::Claude | ProviderKind::Codex)
}

/// The items a fork copies: up to and including `at` (the newest when
/// `None`), leaving out a turn still running (`running`), whose items
/// are not finished.
pub(crate) fn fork_items(items: &[Item], at: Option<ItemId>, running: Option<u32>) -> Result<Vec<Item>, String> {
    let settled = |i: &Item| running.is_none_or(|turn| i.turn < turn) && i.status != ItemStatus::Queued;
    let end = match at {
        Some(at) => {
            let ix = items.iter().position(|i| i.id == at).ok_or("That message no longer exists.")?;
            if !settled(&items[ix]) {
                // A point inside the running turn: the fork takes what
                // finished before it.
                items.iter().rposition(settled)
            } else {
                Some(ix)
            }
        }
        None => items.iter().rposition(settled),
    };
    Ok(end.map(|end| items[..=end].iter().filter(|i| settled(i)).cloned().collect()).unwrap_or_default())
}

/// The items a fork added since it was forked: everything after its
/// "Forked from" divider, queued messages left out.
pub(crate) fn fork_delta(items: &[Item]) -> Vec<Item> {
    let start = items
        .iter()
        .rposition(|i| matches!(i.body, ItemBody::Lifecycle(Lifecycle::ForkedFrom { .. })))
        .map_or(0, |ix| ix + 1);
    items[start..].iter().filter(|i| i.status != ItemStatus::Queued).cloned().collect()
}

impl Orchestrator {
    /// `ThreadsCommand::Fork`.
    pub(crate) fn fork_with(&mut self, id: ThreadId, at: Option<ItemId>, strategy: ForkStrategy) -> CommandResult {
        let source = self.store.thread(id).cloned().ok_or("That thread no longer exists.")?;
        if source.side {
            return Err("A side chat can’t be forked. Fork its thread instead.".into());
        }
        let running = self.runtimes.get(&id).and_then(|r| r.turn.as_ref()).map(|t| t.number);
        let items = {
            let timeline = self.store.load_timeline(id).map_err(|e| e.to_string())?;
            fork_items(timeline.items(), at, running)?
        };
        if !items.iter().any(|i| matches!(i.body, ItemBody::User(_))) {
            return Err("Nothing has finished in this thread yet to fork.".into());
        }
        let native = match strategy {
            ForkStrategy::Native => {
                if !forks_natively(source.config.provider) {
                    return Err(format!("{} can’t fork a conversation itself. Fork with a summary instead.", source.config.provider.label()));
                }
                true
            }
            ForkStrategy::Handoff => false,
            ForkStrategy::Auto => forks_natively(source.config.provider) && source.session.is_some(),
        };
        let cursor = items.iter().rev().find_map(|i| match &i.body {
            ItemBody::TurnEnd(summary) => summary.provider_cursor.clone(),
            _ => None,
        });
        let now = now_ms();
        let fork = Thread {
            id: ThreadId::new(),
            project: source.project,
            title: format!("{} (fork)", display_title(&source)),
            config: source.config.clone(),
            workspace: Workspace { port_base: self.new_port_block(source.project), ..Default::default() },
            created_ms: now,
            updated_ms: now,
            parent: Some(id),
            turns: items.iter().map(|i| i.turn).max().unwrap_or(0),
            ..Default::default()
        };
        let (fork_id, fork_title, fork_turn) = (fork.id, fork.title.clone(), fork.turns);
        self.emit(Event::ThreadUpserted(Box::new(fork)));
        for item in &items {
            self.put_item(fork_id, Item { id: ItemId::new(), ..item.clone() });
        }
        let from = Lifecycle::ForkedFrom { thread: id, title: display_title(&source).to_owned() };
        self.put_item(fork_id, Item { id: ItemId::new(), turn: fork_turn, status: ItemStatus::Done, body: ItemBody::Lifecycle(from) });
        self.lifecycle(id, Lifecycle::ForkedInto { thread: fork_id, title: fork_title });
        if native {
            self.runtimes.entry(fork_id).or_default().resume_at = cursor;
            if let Some(session) = source.session {
                self.update_thread(fork_id, |t| t.session = Some(session));
            }
        } else {
            let name = self.display_name(&self.instance_of(&source.config));
            let handoff = build_handoff(&items, &name, &name, HANDOFF_TOKENS);
            self.runtimes.entry(fork_id).or_default().handoff = Some(handoff.context.clone());
            self.put_item(fork_id, Item { id: ItemId::new(), turn: fork_turn, status: ItemStatus::Done, body: ItemBody::Handoff(handoff) });
        }
        if running.is_some() {
            self.notice(fork_id, NoticeLevel::Info, "Forked while the source was still working: its running turn isn’t included.".into());
        }
        Ok(Reply::Thread(fork_id))
    }

    /// `ThreadsCommand::MergeBack`.
    pub(crate) fn merge_back(&mut self, fork: ThreadId) -> CommandResult {
        let record = self.store.thread(fork).cloned().ok_or("That thread no longer exists.")?;
        let parent = record.parent.filter(|_| !record.side).ok_or("Only a fork can be merged back into the thread it came from.")?;
        let parent_record = self.store.thread(parent).cloned().ok_or("The thread it was forked from no longer exists.")?;
        if parent_record.archived {
            return Err("The thread it was forked from is archived. Unarchive it first.".into());
        }
        if self.runtimes.get(&fork).is_some_and(|r| r.turn.is_some()) {
            return Err("The fork is still working. Merge it back once it stops.".into());
        }
        let delta = {
            let timeline = self.store.load_timeline(fork).map_err(|e| e.to_string())?;
            if !timeline.items().iter().any(|i| matches!(&i.body, ItemBody::Lifecycle(Lifecycle::ForkedFrom { thread, .. }) if *thread == parent)) {
                return Err("Only a fork can be merged back into the thread it came from.".into());
            }
            fork_delta(timeline.items())
        };
        if !delta.iter().any(|i| matches!(i.body, ItemBody::User(_))) {
            return Err("Nothing happened in the fork since it was forked.".into());
        }
        let fork_title = display_title(&record).to_owned();
        let to = self.display_name(&self.instance_of(&parent_record.config));
        let mut handoff = build_handoff(&delta, &format!("the fork “{fork_title}”"), &to, HANDOFF_TOKENS);
        handoff.context = format!(
            "[Merged back from the fork “{fork_title}”]\n\
             The user worked on a fork of this conversation and brought what it did back here. \
             Its changes to files are in its own folder unless it shared this one.\n\n{}",
            handoff.context
        );
        self.store.load_timeline(parent).map_err(|e| e.to_string())?;
        let runtime = self.runtimes.entry(parent).or_default();
        runtime.handoff = Some(match runtime.handoff.take() {
            Some(earlier) => format!("{earlier}\n\n{}", handoff.context),
            None => handoff.context.clone(),
        });
        let turn = parent_record.turns;
        self.put_item(parent, Item { id: ItemId::new(), turn, status: ItemStatus::Done, body: ItemBody::Handoff(handoff) });
        self.lifecycle(parent, Lifecycle::MergedFrom { thread: fork, title: fork_title });
        self.lifecycle(fork, Lifecycle::MergedInto { thread: parent, title: display_title(&parent_record).to_owned() });
        self.release_idle_timeline(parent);
        Ok(Reply::Thread(parent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(turn: u32, body: ItemBody) -> Item {
        Item { id: ItemId::new(), turn, status: ItemStatus::Done, body }
    }

    fn user(turn: u32, text: &str) -> Item {
        item(turn, ItemBody::User(UserMessage { text: text.into(), attachments: vec![], steer: false }))
    }

    #[test]
    fn a_running_turn_stays_out_of_a_fork() {
        let items = vec![user(1, "one"), item(1, ItemBody::Assistant { text: "a".into() }), user(2, "two"), item(2, ItemBody::Assistant { text: "b…".into() })];
        let all = fork_items(&items, None, None).unwrap();
        assert_eq!(all.len(), 4);
        let finished = fork_items(&items, None, Some(2)).unwrap();
        assert_eq!(finished.len(), 2, "turn 2 still runs");
        // A point inside the running turn falls back to what finished.
        let inside = fork_items(&items, Some(items[3].id), Some(2)).unwrap();
        assert_eq!(inside.iter().map(|i| i.id).collect::<Vec<_>>(), vec![items[0].id, items[1].id]);
        assert!(fork_items(&items, Some(ItemId::new()), None).is_err());
    }

    #[test]
    fn the_delta_starts_after_the_fork_divider() {
        let parent = ThreadId::new();
        let items = vec![
            user(1, "before"),
            item(1, ItemBody::Lifecycle(Lifecycle::ForkedFrom { thread: parent, title: "P".into() })),
            user(2, "after"),
        ];
        let delta = fork_delta(&items);
        assert_eq!(delta.len(), 1);
        assert!(matches!(&delta[0].body, ItemBody::User(m) if m.text == "after"));
    }
}
