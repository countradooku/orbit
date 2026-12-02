//! The offline queue: what the user did while the computer couldn't be
//! reached, sent in order when the connection is back.
//!
//! A command the user asked for (pin a thread, answer a request, send a
//! message, answer a workflow, …) that finds no connection is kept here
//! instead of failing. Each one shows in the app with what it is ("Pin the
//! thread"), so the user sees what is still waiting; they can drop one. The
//! queue is written to the encrypted cache for its host, so it lives
//! through the app being closed. When the connection to that host comes
//! back, [`crate::OrbitCore`] sends the commands one by one, in the order
//! they were made, and each leaves the queue when the host has it. A
//! command the host refuses is dropped with a notice that says why.
//!
//! Only what keeps its meaning later is queued: stopping a turn, typing
//! in a terminal or steering a running turn would arrive too late to mean
//! what the user meant, so those still fail at once.

use orbit_proto::{AutomationCommand, Command, WorkflowCommand};
use serde::{Deserialize, Serialize};

/// How many commands one host's queue keeps; the oldest go first.
pub const MAX_QUEUED: usize = 200;

/// The cache's kind for a host's queue.
pub(crate) const CACHE_KIND: &str = "outbox";

/// The error a call gets when the client has no connection: the command
/// never left the phone, so it can wait in the queue and go later.
pub(crate) const NOT_CONNECTED: &str = "Not connected to the host.";

/// One change waiting to be sent, as the app shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedChange {
    /// Its id in this host's queue (to drop it).
    pub id: u64,
    /// What it does, in the app's words: "Pin the thread".
    pub label: String,
    /// The thread it is about, if one.
    pub thread: Option<u64>,
    /// When the user made it (Unix ms).
    pub queued_ms: u64,
}

/// The selected host's queue: now, then whenever it changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutboxUpdate {
    pub host_id: Option<String>,
    pub items: Vec<QueuedChange>,
    /// Sending them now (the connection is back).
    pub sending: bool,
    /// The threads with changes waiting, to mark in the list.
    pub threads: Vec<u64>,
}

/// A queued command with what it needs to be sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Queued {
    pub(crate) change: QueuedChange,
    /// What a failure says first ("Couldn’t pin the thread").
    pub(crate) failed: String,
    /// The command, in the wire format.
    pub(crate) command: Vec<u8>,
}

impl Queued {
    pub(crate) fn command(&self) -> Option<Command> {
        orbit_proto::codec::decode::<Command>(&self.command).ok()
    }
}

/// A host's queue.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Outbox {
    pub(crate) items: Vec<Queued>,
    next_id: u64,
    /// Being sent now (not saved: a restart sends them again).
    #[serde(skip)]
    pub(crate) sending: bool,
}

impl Outbox {
    /// Adds `command`; returns its change. The oldest is dropped past
    /// [`MAX_QUEUED`].
    pub(crate) fn push(&mut self, command: &Command, failed: &str, now_ms: u64) -> QueuedChange {
        self.next_id += 1;
        let change = QueuedChange { id: self.next_id, label: label(failed), thread: thread_of(command), queued_ms: now_ms };
        self.items.push(Queued { change: change.clone(), failed: failed.to_owned(), command: orbit_proto::codec::encode(command) });
        if self.items.len() > MAX_QUEUED {
            self.items.remove(0);
        }
        change
    }

    /// Drops the change `id`; whether it was there.
    pub(crate) fn remove(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|q| q.change.id != id);
        self.items.len() != before
    }

    pub(crate) fn changes(&self) -> Vec<QueuedChange> {
        self.items.iter().map(|q| q.change.clone()).collect()
    }

    /// The threads with changes waiting.
    pub(crate) fn threads(&self) -> Vec<u64> {
        let mut threads: Vec<u64> = self.items.iter().filter_map(|q| q.change.thread).collect();
        threads.sort_unstable();
        threads.dedup();
        threads
    }
}

/// Whether `command` keeps its meaning when sent later, so it waits in the
/// queue while the host can't be reached.
pub fn queueable(command: &Command) -> bool {
    match command {
        Command::UpdateThread { .. }
        | Command::Resolve { .. }
        | Command::Send { steer: false, .. }
        | Command::EditQueued { .. }
        | Command::MoveQueued { .. } => true,
        Command::Workflow(workflow) => matches!(
            workflow,
            WorkflowCommand::Answer { .. }
                | WorkflowCommand::Pause { .. }
                | WorkflowCommand::Resume { .. }
                | WorkflowCommand::Cancel { .. }
        ),
        Command::Automation(AutomationCommand::SetPaused { .. }) => true,
        _ => false,
    }
}

/// The thread a command is about.
fn thread_of(command: &Command) -> Option<u64> {
    match command {
        Command::UpdateThread { id, .. } => Some(id.0),
        Command::Resolve { thread, .. }
        | Command::Send { thread, .. }
        | Command::EditQueued { thread, .. }
        | Command::MoveQueued { thread, .. } => Some(thread.0),
        _ => None,
    }
}

/// "Couldn’t pin the thread" → "Pin the thread": what the change does,
/// from what its failure says.
fn label(failed: &str) -> String {
    let rest = failed.strip_prefix("Couldn’t ").or_else(|| failed.strip_prefix("Couldn't ")).unwrap_or(failed).trim();
    if rest.is_empty() {
        return "A change".to_owned();
    }
    let mut chars = rest.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_proto::{ThreadId, ThreadPatch};

    fn pin(thread: u64) -> Command {
        Command::UpdateThread { id: ThreadId(thread), patch: ThreadPatch { pinned: Some(true), ..Default::default() } }
    }

    #[test]
    fn changes_keep_their_order_label_and_command() {
        let mut outbox = Outbox::default();
        let first = outbox.push(&pin(4), "Couldn’t pin the thread", 10);
        let second = outbox.push(
            &Command::Send { thread: ThreadId(4), text: "hi".into(), attachments: vec![], steer: false },
            "Couldn’t send the message",
            11,
        );
        assert_eq!(first.label, "Pin the thread");
        assert_eq!(second.label, "Send the message");
        assert_eq!(outbox.changes().iter().map(|c| c.id).collect::<Vec<_>>(), vec![first.id, second.id]);
        assert_eq!(outbox.items[0].command(), Some(pin(4)));
        assert_eq!(outbox.threads(), vec![4]);
        assert!(outbox.remove(first.id));
        assert!(!outbox.remove(first.id));
        assert_eq!(outbox.changes(), vec![second]);
    }

    #[test]
    fn the_queue_survives_a_round_trip_and_stays_bounded() {
        let mut outbox = Outbox::default();
        for n in 0..(MAX_QUEUED as u64 + 5) {
            outbox.push(&pin(n), "", n);
        }
        assert_eq!(outbox.items.len(), MAX_QUEUED);
        assert_eq!(outbox.items[0].change.thread, Some(5));
        assert_eq!(outbox.items[0].change.label, "A change");
        let json = serde_json::to_string(&outbox).unwrap();
        let back: Outbox = serde_json::from_str(&json).unwrap();
        assert_eq!(back.changes(), outbox.changes());
        assert_eq!(back.items.last().unwrap().command(), Some(pin(MAX_QUEUED as u64 + 4)));
    }

    #[test]
    fn only_what_keeps_its_meaning_waits() {
        assert!(queueable(&pin(1)));
        assert!(queueable(&Command::Send { thread: ThreadId(1), text: "x".into(), attachments: vec![], steer: false }));
        assert!(!queueable(&Command::Send { thread: ThreadId(1), text: "x".into(), attachments: vec![], steer: true }));
        assert!(!queueable(&Command::Interrupt { thread: ThreadId(1) }));
        assert!(!queueable(&Command::ForceStop { thread: ThreadId(1) }));
    }
}
