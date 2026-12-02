//! The UI-shaped values the app sees: a few coarse records, not the
//! protocol's hundred types. Everything here is built from `orbit-proto`
//! values by the core; the app never decodes the wire format.
//!
//! Ids cross the boundary as `u64` (the protocol's raw ids), so they are
//! stable across snapshots and the app can key lists by them.

use orbit_proto::{
    Item, ItemBody, ItemStatus, Lifecycle, LiveStatus, NoticeLevel, Project, ProviderKind, StepState, Thread, ThreadLive,
    ToolKind,
};
use serde::{Deserialize, Serialize};

/// What kind of failure a [`MobileError`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileErrorKind {
    /// The address, code or link can't be used.
    Invalid,
    /// No host by that id.
    UnknownHost,
    /// Not connected, or the host refused or failed the request.
    Host,
    /// The on-device cache.
    Storage,
    /// A blocking method was called from the core's own thread.
    WrongThread,
}

/// Why a core call failed: its kind and the words the app shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileError {
    pub kind: MobileErrorKind,
    pub message: String,
}

impl std::fmt::Display for MobileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MobileError {}

impl MobileError {
    pub(crate) fn new(kind: MobileErrorKind, message: impl Into<String>) -> Self {
        MobileError { kind, message: message.into() }
    }

    pub(crate) fn host(message: impl Into<String>) -> Self {
        Self::new(MobileErrorKind::Host, message)
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(MobileErrorKind::Invalid, message)
    }

    pub(crate) fn storage(message: impl Into<String>) -> Self {
        Self::new(MobileErrorKind::Storage, message)
    }

    pub(crate) fn unknown_host() -> Self {
        Self::new(MobileErrorKind::UnknownHost, "No paired host has that id.")
    }

    pub(crate) fn wrong_thread() -> Self {
        Self::new(MobileErrorKind::WrongThread, "Call this from the app’s own threads, not from the core’s.")
    }
}

impl From<crate::cache::CacheError> for MobileError {
    fn from(err: crate::cache::CacheError) -> Self {
        Self::storage(err.to_string())
    }
}

/// A host this device is paired with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    /// Local id, random, stable while paired.
    pub id: String,
    /// What the user calls it (defaults to the address).
    pub name: String,
    /// `ws://ip:port/`.
    pub address: String,
    pub paired_ms: u64,
    /// The last time a connection to it was welcomed.
    pub last_connected_ms: u64,
}

/// The saved record: the info plus the device token, sealed in the cache.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HostRecord {
    pub info: HostInfo,
    pub token: String,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionPhase {
    /// No host selected, or suspended (the app is in the background).
    Offline,
    Connecting,
    Connected,
    /// Lost; the core retries with back-off. `reason` says why.
    Disconnected,
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionState {
    pub host_id: Option<String>,
    pub phase: ConnectionPhase,
    /// Why it is disconnected; empty otherwise.
    pub reason: String,
    /// What the reason amounts to.
    pub problem: crate::hosts::ConnectionProblem,
    /// What to do about it, in words; empty when nothing is wrong.
    pub fix: String,
}

/// Where a thread sits in the list, most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ThreadSection {
    /// An approval, a question or a failure the user has not seen.
    NeedsYou,
    /// A turn is running.
    Working,
    Pinned,
    Active,
    /// Snoozed until later; it wakes early when it needs the user.
    Snoozed,
    /// Done for now.
    Settled,
}

/// The status glyph, the same vocabulary as the desktop sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThreadGlyph {
    Permission,
    NeedsYou,
    Failed,
    RateLimited,
    SettingUp,
    Working,
    Quiet,
    Unverified,
    DoneUnread,
    Idle,
}

impl From<LiveStatus> for ThreadGlyph {
    fn from(status: LiveStatus) -> Self {
        match status {
            LiveStatus::Permission => ThreadGlyph::Permission,
            LiveStatus::NeedsYou => ThreadGlyph::NeedsYou,
            LiveStatus::Failed => ThreadGlyph::Failed,
            LiveStatus::RateLimited => ThreadGlyph::RateLimited,
            LiveStatus::SettingUp => ThreadGlyph::SettingUp,
            LiveStatus::Working => ThreadGlyph::Working,
            LiveStatus::Quiet => ThreadGlyph::Quiet,
            LiveStatus::Unverified => ThreadGlyph::Unverified,
            LiveStatus::DoneUnread => ThreadGlyph::DoneUnread,
            LiveStatus::Idle => ThreadGlyph::Idle,
        }
    }
}


#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRow {
    pub id: u64,
    pub name: String,
    pub path: String,
}

impl From<&Project> for ProjectRow {
    fn from(p: &Project) -> Self {
        ProjectRow { id: p.id.0, name: p.name.clone(), path: p.path.clone() }
    }
}


#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRow {
    pub id: u64,
    pub project: Option<u64>,
    pub title: String,
    pub section: ThreadSection,
    pub glyph: ThreadGlyph,
    /// "Needs your approval", "Working", …
    pub status_label: String,
    pub unread: bool,
    pub pinned: bool,
    /// Unanswered approvals and questions.
    pub pending: u32,
    /// Messages queued after the running turn.
    pub queued: u32,
    pub updated_ms: u64,
    /// The thread it was forked from, or a subagent's parent.
    pub parent: Option<u64>,
    /// Snoozed until this time (Unix ms).
    #[serde(default)]
    pub snoozed_until: Option<u64>,
}

impl ThreadRow {
    /// The row a thread shows as, or `None` when it is left out of lists
    /// (archived threads and side chats).
    pub fn of(thread: &Thread, live: Option<&ThreadLive>, now_ms: u64) -> Option<ThreadRow> {
        if thread.archived || thread.side {
            return None;
        }
        let status = LiveStatus::of(thread, live);
        let snoozed = thread.snoozed_until.is_some_and(|until| until > now_ms) && !thread.woke;
        let section = match status {
            LiveStatus::Permission | LiveStatus::NeedsYou | LiveStatus::Failed => ThreadSection::NeedsYou,
            LiveStatus::Working
            | LiveStatus::Quiet
            | LiveStatus::SettingUp
            | LiveStatus::Unverified
            | LiveStatus::RateLimited => ThreadSection::Working,
            _ if snoozed => ThreadSection::Snoozed,
            _ if thread.settled_ms.is_some() => ThreadSection::Settled,
            _ if thread.pinned => ThreadSection::Pinned,
            _ => ThreadSection::Active,
        };
        Some(ThreadRow {
            id: thread.id.0,
            project: thread.project.map(|p| p.0),
            title: if thread.title.trim().is_empty() { "New thread".into() } else { thread.title.clone() },
            section,
            glyph: status.into(),
            status_label: status.label().into(),
            unread: thread.unread,
            pinned: thread.pinned,
            pending: thread.pending.len() as u32,
            queued: thread.queued,
            updated_ms: thread.updated_ms,
            parent: thread.parent.map(|p| p.0),
            snoozed_until: if snoozed { thread.snoozed_until } else { None },
        })
    }
}

/// The thread list in display order: by section, then newest first.
pub fn sort_rows(rows: &mut [ThreadRow]) {
    rows.sort_by(|a, b| a.section.cmp(&b.section).then(b.updated_ms.cmp(&a.updated_ms)).then(b.id.cmp(&a.id)));
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadList {
    pub projects: Vec<ProjectRow>,
    /// In display order (see [`ThreadSection`]).
    pub threads: Vec<ThreadRow>,
    /// Read from the on-device cache, not (yet) from the host.
    pub from_cache: bool,
}

/// What changed in the thread list since the last diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadListDiff {
    /// Replace the whole list with `upserted` (and `projects`).
    pub reset: bool,
    /// New or changed rows.
    pub upserted: Vec<ThreadRow>,
    pub removed: Vec<u64>,
    /// The projects, when they changed.
    pub projects: Option<Vec<ProjectRow>>,
    pub from_cache: bool,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RowKind {
    User,
    Assistant,
    Reasoning,
    Tool,
    /// A subagent's task.
    Subagent,
    Plan,
    /// An approval or a question.
    Request,
    Notice,
    /// The turn-end footer.
    TurnEnd,
    Handoff,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RowStatus {
    Streaming,
    Done,
    Failed,
    Cancelled,
    Queued,
}

impl From<ItemStatus> for RowStatus {
    fn from(status: ItemStatus) -> Self {
        match status {
            ItemStatus::Streaming => RowStatus::Streaming,
            ItemStatus::Done => RowStatus::Done,
            ItemStatus::Failed => RowStatus::Failed,
            ItemStatus::Cancelled => RowStatus::Cancelled,
            ItemStatus::Queued => RowStatus::Queued,
        }
    }
}

/// One timeline item, flattened for a list cell. `text` is the body as
/// Markdown or plain output; `title` the one-line heading (a tool's
/// command, a request's question).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineRow {
    pub id: u64,
    pub turn: u32,
    pub kind: RowKind,
    pub status: RowStatus,
    pub title: String,
    pub text: String,
    /// A command's exit code.
    pub exit_code: Option<i32>,
    /// A request still waiting for an answer.
    pub awaiting: bool,
    /// Superseded by a retry: the number of the attempt this row belongs
    /// to (1 for the first). 0 for the turn's latest attempt. The app folds
    /// a superseded attempt's rows under its first row's `fold`.
    #[serde(default)]
    pub attempt: u32,
    /// On the first row of a superseded attempt: the fold's line,
    /// "Attempt 1 failed: …". Empty otherwise.
    #[serde(default)]
    pub fold: String,
    /// Drawn elsewhere or not at all (a question's own tool call, which
    /// its request card shows; an empty reply). Kept so indexes match.
    #[serde(default)]
    pub hidden: bool,
    /// A subagent's brief: what it was asked.
    #[serde(default)]
    pub detail: String,
    /// The request card, for a request row.
    #[serde(default)]
    pub request: Option<crate::requests::RequestCard>,
}

/// Rows longer than this are cut (the full text stays on the host).
pub const ROW_TEXT_LIMIT: usize = 64 * 1024;

fn clip(mut text: String) -> String {
    if text.len() > ROW_TEXT_LIMIT {
        let mut cut = ROW_TEXT_LIMIT;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push('…');
    }
    text
}

impl From<&Item> for TimelineRow {
    fn from(item: &Item) -> Self {
        TimelineRow::of(item, 0, ProviderKind::default())
    }
}

/// What a subagent was asked: its prompt, or its description.
fn brief(input: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(input) else { return String::new() };
    value.get("prompt").or_else(|| value.get("description")).and_then(|v| v.as_str()).map(|t| t.trim().to_owned()).unwrap_or_default()
}

/// Tool calls a request card stands for.
fn shown_as_request(name: &str) -> bool {
    matches!(name, "AskUserQuestion" | "ExitPlanMode")
}

impl TimelineRow {
    /// The row for `item` in `thread`, whose provider decides a request's
    /// buttons.
    pub fn of(item: &Item, thread: u64, provider: ProviderKind) -> Self {
        let mut detail = String::new();
        let mut request_card = None;
        let mut hidden = false;
        let (kind, title, text, exit_code, awaiting) = match &item.body {
            ItemBody::User(message) => {
                let files = message.attachments.len();
                let title = if files == 0 { String::new() } else { format!("{files} attachment{}", if files == 1 { "" } else { "s" }) };
                (RowKind::User, title, message.text.clone(), None, false)
            }
            ItemBody::Assistant { text } => (RowKind::Assistant, String::new(), text.clone(), None, false),
            ItemBody::Reasoning { text } => (RowKind::Reasoning, "Thinking".into(), text.clone(), None, false),
            ItemBody::Tool(call) => {
                let kind = if call.kind == ToolKind::Task { RowKind::Subagent } else { RowKind::Tool };
                let title = if call.title.is_empty() { call.name.clone() } else { call.title.clone() };
                if kind == RowKind::Subagent {
                    detail = brief(&call.input);
                }
                hidden = shown_as_request(&call.name);
                (kind, title, call.output.clone(), call.exit_code, false)
            }
            ItemBody::Plan { steps } => {
                let text = steps
                    .iter()
                    .map(|s| {
                        let mark = match s.state {
                            StepState::Done => "[x]",
                            StepState::Active => "[~]",
                            StepState::Pending => "[ ]",
                        };
                        format!("- {mark} {}", s.text)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (RowKind::Plan, "Plan".into(), text, None, false)
            }
            ItemBody::Request(request) => {
                use orbit_proto::RequestKind;
                let (title, text) = match &request.kind {
                    RequestKind::Command { command, reason, .. } => (format!("Run {command}"), reason.clone()),
                    RequestKind::FileChange { path, diff } => (format!("Edit {path}"), diff.clone()),
                    RequestKind::Tool { name, input } => (format!("Use {name}"), input.clone()),
                    RequestKind::Question { header, question, options, .. } => {
                        let options = options.iter().map(|o| format!("- {}", o.label)).collect::<Vec<_>>().join("\n");
                        let title = if header.is_empty() { "Question".to_owned() } else { header.clone() };
                        (title, if options.is_empty() { question.clone() } else { format!("{question}\n\n{options}") })
                    }
                    RequestKind::Plan { plan } => ("Carry out this plan?".into(), plan.clone()),
                    RequestKind::Secret { name, prompt } => (format!("Provide {name}"), prompt.clone()),
                    RequestKind::Link { machine, reason } => {
                        let title = if machine.is_empty() { "Link a machine".to_owned() } else { format!("Link {machine}") };
                        (title, reason.clone())
                    }
                };
                request_card = Some(crate::requests::card(thread, item.id.0, request, provider, item.id.created_ms()));
                (RowKind::Request, title, text, None, request.resolution.is_none())
            }
            ItemBody::Notice { level, text } => {
                let title = match level {
                    NoticeLevel::Info => "",
                    NoticeLevel::Warning => "Warning",
                    NoticeLevel::Error => "Error",
                };
                (RowKind::Notice, title.into(), text.clone(), None, false)
            }
            ItemBody::TurnEnd(summary) => {
                let tokens = summary.usage.input_tokens + summary.usage.output_tokens;
                let mut parts = vec![format!("{:.1}s", summary.duration_ms as f64 / 1000.0)];
                if tokens > 0 {
                    parts.push(format!("{tokens} tokens"));
                }
                if summary.usage.cost_micros > 0 {
                    parts.push(format!("${:.2}", summary.usage.cost_micros as f64 / 1_000_000.0));
                }
                if !summary.files.is_empty() {
                    parts.push(format!("{} file{}", summary.files.len(), if summary.files.len() == 1 { "" } else { "s" }));
                }
                if summary.interrupted {
                    parts.push("stopped".into());
                }
                (RowKind::TurnEnd, String::new(), parts.join(" · "), None, false)
            }
            ItemBody::Handoff(handoff) => {
                (RowKind::Handoff, format!("Moved from {} to {}", handoff.from, handoff.to), handoff.context.clone(), None, false)
            }
            // New session, fork, compaction and queue markers: an info notice
            // with the row's own words.
            // What the agent sent through Orbit's own tools: a message reads
            // as the agent's; files and pages as a titled notice.
            ItemBody::Delivery(delivery) => {
                use orbit_proto::DeliveryKind;
                match delivery.kind {
                    DeliveryKind::Message => (RowKind::Assistant, delivery.title.clone(), delivery.text.clone(), None, false),
                    DeliveryKind::Files | DeliveryKind::Html => {
                        let files = delivery.attachments.len();
                        let title = if !delivery.title.is_empty() {
                            delivery.title.clone()
                        } else if delivery.kind == DeliveryKind::Html {
                            "Visual reply".to_owned()
                        } else {
                            format!("{files} file{}", if files == 1 { "" } else { "s" })
                        };
                        (RowKind::Notice, title, delivery.text.clone(), None, false)
                    }
                }
            }
            ItemBody::Lifecycle(lifecycle) => {
                // A badge on the message it sent, on the desktop; nothing here.
                hidden = matches!(lifecycle, Lifecycle::FromQueue);
                (RowKind::Notice, String::new(), lifecycle.label(), None, false)
            }
        };
        if matches!(kind, RowKind::Assistant | RowKind::Reasoning) && text.trim().is_empty() && item.status != ItemStatus::Streaming {
            hidden = true;
        }
        TimelineRow {
            id: item.id.0,
            turn: item.turn,
            kind,
            status: item.status.into(),
            title,
            text: clip(text),
            exit_code,
            awaiting,
            attempt: 0,
            fold: String::new(),
            hidden,
            detail: clip(detail),
            request: request_card,
        }
    }
}

/// Where each item stands among its turn's attempts: `(attempt, fold)`
/// per item, as [`TimelineRow::attempt`] and [`TimelineRow::fold`] say. A
/// turn's attempts are split as the desktop splits them: each ends with
/// its turn-end record and the notices right after it; the message that
/// opened the turn leads it once and belongs to no attempt.
pub fn attempts(items: &[Item]) -> Vec<(u32, String)> {
    let mut out = vec![(0u32, String::new()); items.len()];
    let mut by_turn: std::collections::BTreeMap<u32, Vec<usize>> = std::collections::BTreeMap::new();
    for (ix, item) in items.iter().enumerate() {
        if item.status != ItemStatus::Queued {
            by_turn.entry(item.turn).or_default().push(ix);
        }
    }
    for ixs in by_turn.values() {
        let rest = match ixs.first() {
            Some(&first) if matches!(&items[first].body, ItemBody::User(m) if !m.steer) => &ixs[1..],
            _ => &ixs[..],
        };
        let mut groups: Vec<&[usize]> = Vec::new();
        let (mut start, mut ended) = (0, false);
        for (pos, &ix) in rest.iter().enumerate() {
            match &items[ix].body {
                ItemBody::TurnEnd(_) => ended = true,
                ItemBody::Notice { .. } | ItemBody::Lifecycle(_) => {}
                _ if ended => {
                    groups.push(&rest[start..pos]);
                    start = pos;
                    ended = false;
                }
                _ => {}
            }
        }
        if start < rest.len() {
            groups.push(&rest[start..]);
        }
        let superseded = groups.len().saturating_sub(1);
        for (number, group) in groups[..superseded].iter().enumerate() {
            let number = number as u32 + 1;
            for &ix in group.iter() {
                out[ix].0 = number;
            }
            let error = group.iter().find_map(|&ix| match &items[ix].body {
                ItemBody::Notice { level: NoticeLevel::Error, text } => Some(text.lines().next().unwrap_or("").to_owned()),
                _ => None,
            });
            let stopped = group.iter().any(|&ix| matches!(&items[ix].body, ItemBody::TurnEnd(s) if s.interrupted));
            let outcome = match (error, stopped) {
                (Some(error), _) => format!("failed: {error}"),
                (None, true) => "stopped".to_owned(),
                (None, false) => "ended early".to_owned(),
            };
            let steps = match group.iter().filter(|&&ix| matches!(items[ix].body, ItemBody::Tool(_))).count() {
                0 => String::new(),
                1 => " · 1 step".to_owned(),
                n => format!(" · {n} steps"),
            };
            if let Some(&first) = group.first() {
                out[first].1 = format!("Attempt {number} {outcome}{steps}");
            }
        }
    }
    out
}

/// The rows `range` of `items`, with their attempts (`folds`, from
/// [`attempts`]).
pub fn rows_of(
    items: &[Item],
    range: std::ops::Range<usize>,
    folds: &[(u32, String)],
    thread: u64,
    provider: ProviderKind,
) -> Vec<TimelineRow> {
    range.map(|ix| row_at(items, ix, folds, thread, provider)).collect()
}

pub fn row_at(items: &[Item], ix: usize, folds: &[(u32, String)], thread: u64, provider: ProviderKind) -> TimelineRow {
    let mut row = TimelineRow::of(&items[ix], thread, provider);
    if let Some((attempt, fold)) = folds.get(ix) {
        row.attempt = *attempt;
        row.fold = fold.clone();
    }
    row
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Inserted,
    Updated,
    Removed,
}

/// One row change, applied in order. `index` is the row's position after
/// the changes before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowChange {
    pub kind: ChangeKind,
    pub index: u32,
    /// The row, for inserts and updates.
    pub row: Option<TimelineRow>,
}

/// What changed in one open timeline. A `reset` means: drop what is shown
/// and read the rows again with `timeline_rows` (only the visible window).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineDiff {
    pub thread: u64,
    pub reset: bool,
    /// Rows held now.
    pub total: u32,
    /// Older turns are still on the host (`load_earlier`).
    pub has_earlier: bool,
    pub changes: Vec<RowChange>,
    pub from_cache: bool,
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::*;

    fn thread() -> Thread {
        Thread { id: ThreadId(1), title: "Fix it".into(), ..Default::default() }
    }

    #[test]
    fn sections_follow_what_the_thread_needs() {
        let now = 1_000;
        let mut t = thread();
        assert_eq!(ThreadRow::of(&t, None, now).unwrap().section, ThreadSection::Active);
        t.pinned = true;
        assert_eq!(ThreadRow::of(&t, None, now).unwrap().section, ThreadSection::Pinned);
        t.status = ThreadStatus::Running;
        assert_eq!(ThreadRow::of(&t, None, now).unwrap().section, ThreadSection::Working);
        t.status = ThreadStatus::Waiting;
        let row = ThreadRow::of(&t, None, now).unwrap();
        assert_eq!((row.section, row.glyph), (ThreadSection::NeedsYou, ThreadGlyph::NeedsYou));
        t.status = ThreadStatus::Idle;
        t.settled_ms = Some(5);
        assert_eq!(ThreadRow::of(&t, None, now).unwrap().section, ThreadSection::Settled);
        t.snoozed_until = Some(now + 1);
        assert_eq!(ThreadRow::of(&t, None, now).unwrap().section, ThreadSection::Snoozed);
        t.archived = true;
        assert!(ThreadRow::of(&t, None, now).is_none(), "archived threads are left out");

        let mut rows = vec![
            ThreadRow { section: ThreadSection::Settled, updated_ms: 9, ..ThreadRow::of(&thread(), None, now).unwrap() },
            ThreadRow { id: 2, section: ThreadSection::NeedsYou, updated_ms: 1, ..ThreadRow::of(&thread(), None, now).unwrap() },
            ThreadRow { id: 3, section: ThreadSection::NeedsYou, updated_ms: 5, ..ThreadRow::of(&thread(), None, now).unwrap() },
        ];
        sort_rows(&mut rows);
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![3, 2, 1]);
    }

    #[test]
    fn items_flatten_to_rows() {
        let item = |body| Item { id: ItemId(5), turn: 2, status: ItemStatus::Done, body };
        let row = TimelineRow::from(&item(ItemBody::Tool(ToolCall {
            call_id: "c1".into(),
            kind: ToolKind::Command,
            name: "bash".into(),
            title: "cargo test".into(),
            input: String::new(),
            output: "ok".into(),
            output_blob: None,
            exit_code: Some(0),
            files: vec![],
        })));
        assert_eq!((row.kind, row.title.as_str(), row.text.as_str(), row.exit_code), (RowKind::Tool, "cargo test", "ok", Some(0)));
        let row = TimelineRow::from(&item(ItemBody::Plan {
            steps: vec![PlanStep { text: "Read".into(), state: StepState::Done }, PlanStep { text: "Write".into(), state: StepState::Pending }],
        }));
        assert_eq!(row.text, "- [x] Read\n- [ ] Write");
        // A question's own tool call is drawn by its request card.
        let ask = TimelineRow::from(&item(ItemBody::Tool(ToolCall {
            call_id: "q".into(),
            kind: ToolKind::Other,
            name: "AskUserQuestion".into(),
            title: String::new(),
            input: String::new(),
            output: String::new(),
            output_blob: None,
            exit_code: None,
            files: vec![],
        })));
        assert!(ask.hidden);
        let task = TimelineRow::from(&item(ItemBody::Tool(ToolCall {
            call_id: "t".into(),
            kind: ToolKind::Task,
            name: "Agent".into(),
            title: "Map the gaps".into(),
            input: r#"{"description":"Find gaps","prompt":"List every missing row"}"#.into(),
            output: "Reading PARITY.md".into(),
            output_blob: None,
            exit_code: None,
            files: vec![],
        })));
        assert_eq!((task.kind, task.detail.as_str()), (RowKind::Subagent, "List every missing row"));
        assert!(TimelineRow::from(&item(ItemBody::Assistant { text: String::new() })).hidden, "an empty reply");
        let long = "é".repeat(ROW_TEXT_LIMIT);
        let row = TimelineRow::from(&item(ItemBody::Assistant { text: long }));
        assert!(row.text.len() <= ROW_TEXT_LIMIT + '…'.len_utf8() && row.text.ends_with('…'));
    }

    #[test]
    fn a_retry_folds_the_attempts_it_replaced() {
        let mut next = 0;
        let mut item = |turn: u32, body: ItemBody| {
            next += 1;
            Item { id: ItemId(next), turn, status: ItemStatus::Done, body }
        };
        let tool = |id: &str| {
            ItemBody::Tool(ToolCall {
                call_id: id.into(),
                kind: ToolKind::Command,
                name: "bash".into(),
                title: "cargo test".into(),
                input: String::new(),
                output: String::new(),
                output_blob: None,
                exit_code: Some(1),
                files: vec![],
            })
        };
        let end = |interrupted| ItemBody::TurnEnd(TurnSummary { interrupted, ..Default::default() });
        let message = || ItemBody::User(UserMessage { text: "Fix it".into(), attachments: vec![], steer: false });
        let items = vec![
            item(1, message()),
            item(1, tool("a")),
            item(1, end(false)),
            item(1, ItemBody::Notice { level: NoticeLevel::Error, text: "Overloaded\nretry later".into() }),
            // The retry: a second attempt that is stopped, then a third.
            item(1, ItemBody::Assistant { text: "Trying again".into() }),
            item(1, end(true)),
            item(1, ItemBody::Assistant { text: "Done".into() }),
            item(1, end(false)),
            // A turn with one attempt folds nothing.
            item(2, message()),
            item(2, ItemBody::Assistant { text: "Sure".into() }),
            item(2, end(false)),
        ];
        let folds = attempts(&items);
        let numbers: Vec<u32> = folds.iter().map(|(n, _)| *n).collect();
        assert_eq!(numbers, [0, 1, 1, 1, 2, 2, 0, 0, 0, 0, 0]);
        assert_eq!(folds[1].1, "Attempt 1 failed: Overloaded · 1 step");
        assert_eq!(folds[4].1, "Attempt 2 stopped");
        assert!(folds.iter().enumerate().all(|(ix, (_, fold))| fold.is_empty() || ix == 1 || ix == 4));
        let rows = rows_of(&items, 0..items.len(), &folds, 9, ProviderKind::Claude);
        assert_eq!((rows[1].attempt, rows[1].fold.as_str()), (1, "Attempt 1 failed: Overloaded · 1 step"));
        assert_eq!(rows[6].attempt, 0);
    }
}
