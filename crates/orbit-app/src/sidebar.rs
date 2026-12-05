//! The sidebar: what needs you, what is working, and everything else.
//!
//! Threads live in sections by what they need from you, in this order:
//! Pinned, Needs you, Working, Recent, then the Snoozed and Settled shelves.
//! When the list changes, every row whose place changed glides from where it
//! was to where it now is, section headers included, so the eye can follow a
//! thread that starts working, asks a question or finishes; the row that
//! changed section also fades in. Rows that kept their place never animate. While the
//! pointer is over the list nothing moves at all: rows keep their places
//! (their content stays live) and the list settles once the pointer leaves.
//! An alternative layout groups threads by project, each project row
//! carrying an activity strip: how many of its threads need you, failed,
//! work or have news.
//!
//! * Click opens a thread; Cmd/Ctrl-click opens it beside the open one as a
//!   tile; Shift-click selects a range and Cmd/Ctrl-Shift-click adds or
//!   removes one row. A selection gets a bar of bulk actions.
//! * Hovering a row a moment peeks into it: the latest reply, the pending
//!   question with its answers, and a field to reply without opening it.
//!
//! * Rows, section and project headers are tab stops with the shared focus
//!   ring; Enter or Space opens a thread or toggles a group, Up and Down
//!   move between rows, Shift+F10 or the Menu key opens a row's menu and F2
//!   renames it in place (so does a double-click on the title). F6 enters
//!   the sidebar on the open thread's row (see `crate::regions`).
//! * New threads land on top and stay where they are: rows are ordered by
//!   when they were made, so activity never shuffles them. They still move
//!   between sections as what they need changes.
//! * Hovering a row swaps its age for Settle (or Wake, or Bring back);
//!   holding the jump modifier shows the 1–9 keycaps of `mod-1`…`mod-9`.
//! * Search matches titles, branches, pull requests, issues and projects,
//!   fuzzily; a filter keeps the list to chosen projects (remembered).
//! * Settle, snooze, archive and unpin leave an undo notice (`crate::undo`).
//!
//! Rows are virtualized (a uniform list), so a thousand threads cost what is
//! visible. A thread row is a small card of three lines on one leading
//! spine: the project and age, the title with the status glyph in a fixed
//! trailing slot, and the agent with what the thread needs. Grouped by
//! project, the project line is the group's header instead.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use chrono::TimeZone as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::hover_card::HoverCard;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::component::{VirtualListScrollHandle, v_virtual_list};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::actions::*;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::shell::{Route, Workspace};
use crate::row_layout::{RowForm, RowItem};
use crate::ui::{self, Attention, Glyph, StatusGlyph};
use crate::{format, i18n, prefs, t, thread::display_title, thread_menu, tn, undo};
use crate::ui::NamedTooltip as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Section {
    Pinned,
    NeedsYou,
    Working,
    Recent,
    Snoozed,
    Settled,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Section::Pinned => t!("sidebar.section.pinned"),
            Section::NeedsYou => t!("sidebar.section.needs_you"),
            Section::Working => t!("sidebar.section.working"),
            Section::Recent => t!("sidebar.section.recent"),
            Section::Snoozed => t!("sidebar.section.snoozed"),
            Section::Settled => t!("sidebar.section.settled"),
        }
    }

    /// The section a thread is listed in; with the Working section off
    /// (`working` false), threads at work stay in Recent. One with a
    /// watched pull request counts as working while nothing else needs the
    /// user.
    fn of(thread: &Thread, working: bool, watched: &std::collections::HashSet<ThreadId>) -> Section {
        let section = Self::of_thread(thread, working);
        if working && section == Section::Recent && watched.contains(&thread.id) { Section::Working } else { section }
    }

    fn of_thread(thread: &Thread, working: bool) -> Section {
        if thread.settled_ms.is_some() {
            return Section::Settled;
        }
        if thread.snoozed_until.is_some() {
            return Section::Snoozed;
        }
        match Attention::of(thread) {
            // A failure is news until the thread is opened (`LiveStatus`).
            Attention::Failed if !thread.unread => {
                if thread.pinned { Section::Pinned } else { Section::Recent }
            }
            Attention::Waiting | Attention::Failed | Attention::RateLimited => Section::NeedsYou,
            _ if thread.pinned => Section::Pinned,
            Attention::Working if working => Section::Working,
            Attention::Working | Attention::Unread | Attention::Idle => Section::Recent,
        }
    }

    /// Shelves start closed; they are reference, not work.
    fn open_by_default(self) -> bool {
        !matches!(self, Section::Snoozed | Section::Settled)
    }
}

/// Whether a thread is listed in Needs you: a request, a usage limit, or a
/// failure the user has not seen yet (a seen one is ready again). The
/// palette and anything else that says "needs you" asks here, so they agree
/// with the sidebar.
pub(crate) fn needs_you(thread: &Thread) -> bool {
    Section::of_thread(thread, false) == Section::NeedsYou
}

#[derive(Clone, Debug)]
enum Entry {
    Section { section: Section, count: usize, open: bool },
    Project { id: Option<ProjectId>, name: String, count: usize, open: bool },
    /// A thread row; `compact` rows are one line (shelves). `project` rows
    /// show their project (not under a project header); `lines` is how
    /// many lines the card's layout draws (`crate::row_layout`); `tall`
    /// rows give the title two lines.
    Thread { id: ThreadId, compact: bool, project: bool, lines: u8, tall: bool },
    /// The new-thread composer's unsent message.
    Draft,
}

impl Entry {
    /// Row height in rems, with the gap that sets rows apart; the virtual
    /// list needs every height up front.
    fn height(&self) -> f32 {
        match self {
            Entry::Section { .. } | Entry::Project { .. } => 2.0,
            Entry::Draft | Entry::Thread { compact: true, .. } => ONE_LINE_ROW + CARD_GAP,
            Entry::Thread { compact: false, lines, tall, .. } => card_height(*lines, *tall),
        }
    }

    /// Rows drawn as cards: each keeps [`CARD_GAP`] from its neighbours.
    fn is_card(&self) -> bool {
        matches!(self, Entry::Thread { .. } | Entry::Draft)
    }
}

/// A line of a card in rems (`text_sm`'s line height), and the gap between
/// a card's lines (`gap_1`).
const CARD_LINE: f32 = 1.25;
const CARD_LINE_GAP: f32 = 0.25;
/// A card's padding above and below its lines (`py_1`).
const CARD_PAD: f32 = 0.25;
/// A one-line row (a shelf's compact row, the unsent draft), without its gap.
const ONE_LINE_ROW: f32 = 1.75;

/// A thread card's height in rems, its gap included: every card of a layout
/// is as tall as its lines, whatever they hold, so the list keeps one
/// rhythm. A wrapping title takes one more line.
fn card_height(lines: u8, tall: bool) -> f32 {
    let lines = f32::from(lines.max(1)) + if tall { 1.0 } else { 0.0 };
    2.0 * CARD_PAD + CARD_LINE * lines + CARD_LINE_GAP * (lines - 1.0) + CARD_GAP
}

/// Where a thread sorts in the sidebar: pinned threads as arranged, then
/// every thread by the order Settings › Threads chose. Arranged by hand,
/// threads not yet arranged come first, newest first, so a new thread
/// lands on top.
fn thread_sort_key(thread: &Thread, sort: ThreadSort, lifecycle: &ThreadsState) -> (usize, usize, std::cmp::Reverse<u64>, ThreadId) {
    let pinned = if thread.pinned { lifecycle.rank(ThreadList::Pinned, thread.id).unwrap_or(usize::MAX - 1) } else { usize::MAX };
    let (arranged, time) = match sort {
        ThreadSort::Updated => (0, thread.updated_ms),
        ThreadSort::Created => (0, thread.created_ms),
        ThreadSort::Manual => (lifecycle.rank(ThreadList::Active, thread.id).map_or(0, |r| r + 1), thread.created_ms),
    };
    (pinned, arranged, std::cmp::Reverse(time), thread.id)
}

/// When a thread last came back to the list: its latest return, or when it
/// was made. With the Working section on, Recent lists the latest first.
fn returned_at(thread: &Thread, lifecycle: &ThreadsState) -> u64 {
    lifecycle.returned_ms(thread.id).unwrap_or(0).max(thread.created_ms)
}

/// What dropping a dragged thread on another section does to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DropVerb {
    Pin,
    Unpin,
    Settle,
    BringBack,
    Wake,
}

impl DropVerb {
    fn label(self) -> &'static str {
        match self {
            DropVerb::Pin => t!("sidebar.drop.pin"),
            DropVerb::Unpin => t!("thread_menu.unpin"),
            DropVerb::Settle => t!("thread_menu.settle"),
            DropVerb::BringBack => t!("sidebar.drop.bring_back"),
            DropVerb::Wake => t!("sidebar.drop.wake"),
        }
    }

    fn icon(self) -> Lucide {
        match self {
            DropVerb::Pin => Lucide::Pin,
            DropVerb::Unpin => Lucide::PinOff,
            DropVerb::Settle => Lucide::ListChecks,
            DropVerb::BringBack => Lucide::Undo2,
            DropVerb::Wake => Lucide::Clock,
        }
    }

    /// Triage (settle, bring back, wake) is allowed on a read-only
    /// connection; pinning is not.
    fn is_triage(self) -> bool {
        matches!(self, DropVerb::Settle | DropVerb::BringBack | DropVerb::Wake)
    }

    /// What dropping `thread` in `to` does, when it changes more than its
    /// place.
    fn of(thread: &Thread, to: Section) -> Option<DropVerb> {
        match to {
            Section::Pinned if !thread.pinned => Some(DropVerb::Pin),
            Section::Recent if thread.pinned => Some(DropVerb::Unpin),
            Section::Recent if thread.settled_ms.is_some() => Some(DropVerb::BringBack),
            Section::Recent if thread.snoozed_until.is_some() => Some(DropVerb::Wake),
            Section::Settled if thread.settled_ms.is_none() => Some(DropVerb::Settle),
            _ => None,
        }
    }

    /// The change that puts `thread` in `to`.
    fn patch(thread: &Thread, to: Section) -> ThreadPatch {
        let mut patch = ThreadPatch::default();
        match to {
            Section::Settled => patch.settled = Some(true),
            Section::Pinned | Section::Recent => {
                let pin = to == Section::Pinned;
                if thread.pinned != pin {
                    patch.pinned = Some(pin);
                }
                if thread.settled_ms.is_some() {
                    patch.settled = Some(false);
                }
                if thread.snoozed_until.is_some() {
                    patch.snooze_until = Some(None);
                }
            }
            _ => {}
        }
        patch
    }
}

/// Where a dragged thread would land: before the row at `slot`, in
/// `section`, which then lists `order`.
#[derive(Clone, Debug, PartialEq)]
struct DropTarget {
    slot: usize,
    section: Section,
    order: Vec<ThreadId>,
    verb: Option<DropVerb>,
}

/// A thread dragged through the list.
struct ThreadDrag {
    id: ThreadId,
    target: Option<DropTarget>,
}

/// Dropping `dragged` before the row at `slot`: the section it lands in
/// (the nearest header above the slot) and that section's threads in their
/// new order. `None` above the first header.
fn drop_plan(entries: &[Entry], dragged: ThreadId, slot: usize) -> Option<(Section, Vec<ThreadId>)> {
    let from = entries.iter().position(|e| matches!(e, Entry::Thread { id, .. } if *id == dragged));
    let mut moved: Vec<&Entry> = entries.iter().collect();
    let mut slot = slot.min(entries.len());
    if let Some(from) = from {
        moved.remove(from);
        if slot > from {
            slot -= 1;
        }
    }
    let header = moved[..slot].iter().rposition(|e| matches!(e, Entry::Section { .. }))?;
    let Entry::Section { section, .. } = moved[header] else { return None };
    let end = moved[header + 1..].iter().position(|e| matches!(e, Entry::Section { .. })).map_or(moved.len(), |n| header + 1 + n);
    let mut order: Vec<ThreadId> = Vec::new();
    for (ix, entry) in moved.iter().enumerate().take(end).skip(header + 1) {
        if ix == slot {
            order.push(dragged);
        }
        if let Entry::Thread { id, .. } = entry {
            order.push(*id);
        }
    }
    if !order.contains(&dragged) {
        order.push(dragged);
    }
    Some((*section, order))
}

/// A quick action (Settle, Bring back, Wake) swept over a range of rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SweepAction {
    Settle,
    BringBack,
    Wake,
}

impl SweepAction {
    fn verb(self) -> DropVerb {
        match self {
            SweepAction::Settle => DropVerb::Settle,
            SweepAction::BringBack => DropVerb::BringBack,
            SweepAction::Wake => DropVerb::Wake,
        }
    }

    /// Whether the action does something to `thread`.
    fn applies(self, thread: &Thread) -> bool {
        match self {
            SweepAction::Settle => thread.settled_ms.is_none() && thread.snoozed_until.is_none(),
            SweepAction::BringBack => thread.settled_ms.is_some(),
            SweepAction::Wake => thread.snoozed_until.is_some() && thread.settled_ms.is_none(),
        }
    }
}

/// The payload of a sweep: dragged from a row's quick action.
#[derive(Clone)]
pub(crate) struct SweepDrag {
    origin: ThreadId,
    action: SweepAction,
}

/// What follows the pointer during a sweep: nothing (the rows show it).
struct SweepPreview;

impl Render for SweepPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A sweep under way: from the row it started on to the row under the
/// pointer.
#[derive(Clone, Copy, Debug)]
struct Sweep {
    origin: ThreadId,
    to: ThreadId,
    action: SweepAction,
}

/// The rows a sweep covers: those between `origin` and `to` in list order
/// that the action applies to.
fn sweep_rows(order: &[ThreadId], origin: ThreadId, to: ThreadId, applies: impl Fn(ThreadId) -> bool) -> Vec<ThreadId> {
    let (Some(a), Some(b)) = (order.iter().position(|t| *t == origin), order.iter().position(|t| *t == to)) else {
        return Vec::new();
    };
    order[a.min(b)..=a.max(b)].iter().copied().filter(|t| applies(*t)).collect()
}

/// What a thread needs, in a few words, and the color that carries it:
/// the sidebar's foreground when it calls for the user, muted otherwise.
/// The words carry no hue: the status glyph beside the title carries the
/// color, so a list of failures and limits does not turn red and orange
/// line by line. `now` is Unix ms: a working thread counts its time.
fn status_line(thread: &Thread, state: &orbit_net::state::ClientState, theme: &gpui_kit::component::Theme, now: u64) -> (String, Hsla) {
    let muted = theme.muted_foreground;
    let strong = theme.sidebar_foreground;
    // Settled, snoozed or pinned while the host was unreachable.
    if state.is_waiting_to_sync(thread.id) {
        return (t!("sidebar.status.pending_sync").into(), muted);
    }
    if let Some(pending) = thread.pending.first() {
        let text = match &pending.request.kind {
            RequestKind::Question { .. } => t!("sidebar.status.question").to_owned(),
            kind => ui::request_line(kind),
        };
        return (text, strong);
    }
    let live = state.live.get(&thread.id);
    match &thread.status {
        // Its own state: messages wait until the folder is ready.
        ThreadStatus::Starting if thread.workspace.worktree.is_none() => (t!("sidebar.status.making_worktree").into(), muted),
        ThreadStatus::Starting => (t!("sidebar.status.setup_script").into(), muted),
        ThreadStatus::Running => {
            let started = live.map_or(0, |l| l.turn_started_ms);
            match started {
                0 => (t!("sidebar.status.working").into(), muted),
                started => (i18n::fill(t!("sidebar.status.working_for"), &[("time", &working_time(now.saturating_sub(started)))]), muted),
            }
        }
        // A message that already says it failed reads alone, not
        // "Failed · Failed to authenticate".
        ThreadStatus::Failed { message } if thread.unread && says_failed(message) => (message.clone(), strong),
        ThreadStatus::Failed { message } if thread.unread => (i18n::fill(t!("sidebar.status.failed"), &[("message", message)]), strong),
        // Seen: ready again, the failure still named.
        ThreadStatus::Failed { .. } => (t!("sidebar.status.last_turn_failed").into(), muted),
        ThreadStatus::RateLimited { resets_ms } => (format::resets_at(*resets_ms, now_ms()), strong),
        _ if thread.snoozed_until == Some(SNOOZE_INDEFINITELY) => (t!("sidebar.status.snoozed_until_woken").into(), muted),
        _ if thread.snoozed_until.is_some() => {
            let until = thread.snoozed_until.unwrap_or_default();
            let local = chrono::Local
                .timestamp_millis_opt(until as i64)
                .single()
                .map(|t| t.format("%a %H:%M").to_string())
                .unwrap_or_default();
            (i18n::fill(t!("sidebar.status.snoozed_until"), &[("time", &local)]), muted)
        }
        _ if live.is_some_and(|l| l.background > 0) => {
            let n = live.map_or(0, |l| l.background);
            (tn!("sidebar.status.background_agents", n), muted)
        }
        _ if thread.unread => (t!("sidebar.status.new_result").into(), strong),
        // At rest there is nothing to say: the model is named in the
        // thread's header, not repeated on every idle row.
        _ => (String::new(), muted),
    }
}

/// A working time that ticks: "12s", "4m 05s", "1h 02m".
fn working_time(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m {:02}s", s / 60, s % 60),
        s => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// How well `query` finds a thread by its title, branch, pull requests,
/// issues and project: every term must match one of them (fuzzily); a
/// title match counts most. `None` when a term matches nothing.
fn search_score(query: &str, thread: &Thread, project: Option<&str>) -> Option<i32> {
    let links: Vec<String> = thread.links.iter().map(|l| format!("{} {}", l.key, l.title)).collect();
    let mut fields: Vec<(&str, i32)> = vec![(display_title(thread), 3)];
    if let Some(branch) = &thread.workspace.branch {
        fields.push((branch, 2));
    }
    fields.extend(links.iter().map(|l| (l.as_str(), 2)));
    if let Some(project) = project {
        fields.push((project, 1));
    }
    let mut total = 0;
    for term in query.split_whitespace() {
        total += fields.iter().filter_map(|(text, weight)| orbit_core::fuzzy::score(term, text).map(|s| s * weight)).max()?;
    }
    Some(total)
}

/// A row's identity across rebuilds, for following it when it moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RowKey {
    Section(Section),
    Project(Option<ProjectId>),
    Thread(ThreadId),
    Draft,
}

impl Entry {
    fn key(&self) -> RowKey {
        match self {
            Entry::Section { section, .. } => RowKey::Section(*section),
            Entry::Project { id, .. } => RowKey::Project(*id),
            Entry::Thread { id, .. } => RowKey::Thread(*id),
            Entry::Draft => RowKey::Draft,
        }
    }
}

/// A row whose place changed: it glides from where it was.
#[derive(Clone, Copy)]
struct Move {
    generation: u32,
    /// Where it was relative to where it is now, in rems.
    from: f32,
    /// It changed section or is new to the list, so it also fades in.
    arrived: bool,
    at: Instant,
}

const MOVE_DURATION: Duration = Duration::from_millis(220);

/// How long a worktree's measured size is shown before the peek measures
/// it again.
const SIZE_FRESH: Duration = Duration::from_secs(60);
/// The farthest a row travels: a jump across the whole list reads as a
/// short glide in the right direction instead of a streak.
const MAX_TRAVEL: f32 = 6.0;
/// How far a row that was not on the list before (its section was closed)
/// travels as it fades in.
const ARRIVAL_TRAVEL: f32 = 0.75;

/// A stable number for a row's animation id.
fn row_key_hash(key: RowKey) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish() >> 8
}

/// Space between thread cards, in rems (`gap_2`, taken half above and half
/// below each card's slot): wide enough that a card's lines read as one
/// unit and not as the footer of the card above.
const CARD_GAP: f32 = 0.5;

/// Rows chosen for a bulk action.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Selection {
    pub ids: Vec<ThreadId>,
    /// Where a Shift-click range starts.
    pub anchor: Option<ThreadId>,
}

impl Selection {
    /// Shift-click: everything between the anchor (or `from`, the open
    /// thread) and `to`, in list order.
    pub fn select_range(&mut self, order: &[ThreadId], from: Option<ThreadId>, to: ThreadId) {
        let anchor = self.anchor.or(from).unwrap_or(to);
        let (Some(a), Some(b)) = (order.iter().position(|t| *t == anchor), order.iter().position(|t| *t == to)) else {
            return;
        };
        let (lo, hi) = (a.min(b), a.max(b));
        self.ids = order[lo..=hi].to_vec();
        self.anchor = Some(anchor);
    }

    /// Cmd/Ctrl-Shift-click: one row in or out. Taking the anchor out moves
    /// the anchor to the nearest row still selected, so the next range
    /// starts from something the user can see is selected.
    pub fn toggle(&mut self, order: &[ThreadId], id: ThreadId) {
        if let Some(ix) = self.ids.iter().position(|t| *t == id) {
            self.ids.remove(ix);
            if self.anchor == Some(id) {
                let at = order.iter().position(|t| *t == id).unwrap_or(0);
                self.anchor = order
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| self.ids.contains(t))
                    .min_by_key(|(ix, _)| ix.abs_diff(at))
                    .map(|(_, t)| *t);
            }
        } else {
            self.ids.push(id);
            self.anchor = Some(id);
        }
    }

    /// Drops rows that are no longer listed.
    pub fn retain(&mut self, live: &HashSet<ThreadId>) {
        self.ids.retain(|t| live.contains(t));
        if self.anchor.is_some_and(|a| !live.contains(&a)) {
            self.anchor = self.ids.first().copied();
        }
    }
}

pub struct Sidebar {
    app: Entity<AppState>,
    workspace: WeakEntity<Workspace>,
    /// The live-agent mini-map above the footer.
    constellation: Entity<crate::teams::Constellation>,
    by_project: bool,
    closed_sections: HashSet<Section>,
    opened_shelves: HashSet<Section>,
    closed_projects: HashSet<Option<ProjectId>>,
    scroll: VirtualListScrollHandle,
    entries: Vec<Entry>,
    search: Entity<InputState>,
    query: String,
    sections: HashMap<ThreadId, Section>,
    moves: HashMap<RowKey, Move>,
    /// Each row's top at the last rebuild, in rems.
    places: HashMap<RowKey, f32>,
    /// The pointer is over the list: rows keep their places.
    hovered: bool,
    /// A rebuild waits for the pointer to leave.
    stale: bool,
    selection: Selection,
    /// The thread whose peek is open, with its timeline held.
    peeking: Option<ThreadId>,
    /// Worktree sizes on disk the peek measured, by folder, with when; a
    /// folder is measured again after [`SIZE_FRESH`].
    worktree_sizes: HashMap<String, (u64, Instant)>,
    reply: Entity<InputState>,
    /// The sidebar as an F6 region.
    focus: FocusHandle,
    /// Each row's focus handle, kept across frames so F6 can land on a row.
    row_focus: HashMap<RowKey, FocusHandle>,
    /// The jump modifier is held: rows show their `mod-1`…`mod-9` keycaps.
    jump_held: bool,
    /// The thread being renamed in place, with its field.
    renaming: Option<(ThreadId, Entity<InputState>, Subscription)>,
    /// A row's menu opened from the keyboard (Shift+F10), on its row.
    key_menu: Option<(ThreadId, Entity<PopupMenu>, Subscription)>,
    /// The project filter's search field.
    filter_search: Entity<InputState>,
    /// A thread dragged through the list, with where it would land.
    drag: Option<ThreadDrag>,
    /// A quick action swept over rows.
    sweep: Option<Sweep>,
    /// After a drop the list follows changes at once, though the pointer is
    /// still over it, so the dropped row shows where it went.
    follow_until: Option<Instant>,
    /// When the last drag or sweep ended: the click its release makes on a
    /// row or a button is not a click.
    drag_ended: Option<Instant>,
    /// Ticks every second while a listed thread works (its working time).
    _ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    _clock: Task<()>,
}

impl Sidebar {
    pub fn new(app: Entity<AppState>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&app, |this, _, cx| {
            if this.hovered && !this.follow_until.is_some_and(|t| Instant::now() < t) {
                this.stale = true;
            } else {
                this.rebuild(cx);
            }
            cx.notify();
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("sidebar.search_threads")).clean_on_escape());
        let search_sub = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = input.read(cx).value().trim().to_lowercase();
                this.rebuild(cx);
                cx.notify();
            }
        });
        let reply = cx.new(|cx| InputState::new(window, cx).placeholder(t!("sidebar.reply")));
        let filter_search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("sidebar.find_a_project")));
        let filter_sub = cx.subscribe(&filter_search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        // The project filter (and the thread menu's "Show only this
        // project") live in the shell preferences.
        let prefs_sub = cx.observe_global::<prefs::Prefs>(|this, cx| {
            this.rebuild(cx);
            cx.notify();
        });
        let reply_sub = cx.subscribe_in(&reply, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.send_reply(window, cx);
            }
        });
        // Relative ages ("4m") stay honest with one cheap render a minute.
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(60)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let prefs = prefs::get(cx).clone();
        let toggled = |s: Section| prefs.toggled_sections.iter().any(|name| name == s.label());
        let all = [Section::Pinned, Section::NeedsYou, Section::Working, Section::Recent, Section::Snoozed, Section::Settled];
        let constellation = {
            let (app, workspace) = (app.clone(), workspace.clone());
            cx.new(|cx| crate::teams::Constellation::new(app, workspace, crate::teams::ConstellationMode::Mini, cx))
        };
        let mut sidebar = Self {
            app,
            workspace,
            constellation,
            by_project: prefs.group_by_project,
            closed_sections: all.into_iter().filter(|s| s.open_by_default() && toggled(*s)).collect(),
            opened_shelves: all.into_iter().filter(|s| !s.open_by_default() && toggled(*s)).collect(),
            closed_projects: HashSet::new(),
            scroll: VirtualListScrollHandle::new(),
            entries: Vec::new(),
            search,
            query: String::new(),
            sections: HashMap::new(),
            moves: HashMap::new(),
            places: HashMap::new(),
            hovered: false,
            stale: false,
            selection: Selection::default(),
            peeking: None,
            worktree_sizes: HashMap::new(),
            reply,
            focus: cx.focus_handle(),
            row_focus: HashMap::new(),
            jump_held: false,
            renaming: None,
            key_menu: None,
            filter_search,
            drag: None,
            sweep: None,
            follow_until: None,
            drag_ended: None,
            _ticker: None,
            _subscriptions: vec![sub, search_sub, reply_sub, filter_sub, prefs_sub],
            _clock: clock,
        };
        sidebar.rebuild(cx);
        sidebar
    }

    fn is_open(&self, section: Section) -> bool {
        if section.open_by_default() {
            !self.closed_sections.contains(&section)
        } else {
            self.opened_shelves.contains(&section)
        }
    }

    /// Thread rows in the order the list shows them: what next and previous
    /// thread, Cmd/Ctrl-1–9 and Shift-click ranges walk.
    pub fn thread_order(&self, _: &App) -> Vec<ThreadId> {
        self.entries
            .iter()
            .filter_map(|e| match e {
                Entry::Thread { id, .. } => Some(*id),
                _ => None,
            })
            .collect()
    }

    /// Clears a multi-selection; false when there was none.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.selection.ids.is_empty() {
            return false;
        }
        self.selection = Selection::default();
        cx.notify();
        true
    }

    /// The modifiers changed anywhere in the window (the shell passes them
    /// on): the keycaps of `mod-1`…`mod-9` show while the jump modifier
    /// alone is held.
    pub fn modifiers_changed(&mut self, m: Modifiers, cx: &mut Context<Self>) {
        let jump = if cfg!(target_os = "macos") { m.platform } else { m.control };
        let held = jump && !m.shift && !m.alt && !(m.platform && m.control);
        if held != self.jump_held {
            self.jump_held = held;
            cx.notify();
        }
    }

    /// Debug builds: selects the first `n` rows, for screenshots.
    #[cfg(debug_assertions)]
    pub fn debug_select(&mut self, n: usize, cx: &mut Context<Self>) {
        let order = self.thread_order(cx);
        self.selection = Selection { ids: order.iter().take(n).copied().collect(), anchor: order.first().copied() };
        cx.notify();
    }

    fn set_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.hovered = hovered;
        if !hovered && self.stale {
            self.stale = false;
            self.rebuild(cx);
            cx.notify();
        }
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let state = self.app.read(cx).state();
        let shown = prefs::get(cx).sidebar_projects.clone();
        let working_on = prefs::get(cx).working_section;
        let layout = crate::row_layout::RowLayout::resolve(&prefs::get(cx).row_layout);
        let (lines_flat, lines_grouped) = (layout.visible_lines(true).len() as u8, layout.visible_lines(false).len() as u8);
        // Side chats belong to their thread's panel; the filter keeps the
        // chosen projects (0: threads without one).
        let lifecycle = &state.threads_state;
        let watched = &state.watched;
        let prefs = &lifecycle.prefs;
        // Threads with a hidden tag stay out (Settings › Threads).
        let mut threads: Vec<&Thread> = state
            .threads
            .values()
            .filter(|t| !t.archived && !t.side && !lifecycle.hidden(t.id))
            .filter(|t| shown.is_empty() || shown.contains(&t.project.map_or(0, |p| p.0)))
            .collect();
        // New threads on top unless Settings › Threads says otherwise;
        // pinned threads in the order arranged.
        threads.sort_by_key(|t| thread_sort_key(t, prefs.thread_sort, lifecycle));
        let tall = prefs.multiline_rows || layout.title_wraps();

        // Section changes: those rows fade in as they arrive.
        let now = Instant::now();
        let first_build = self.sections.is_empty();
        let mut arrived: HashMap<ThreadId, bool> = HashMap::new();
        for thread in &threads {
            let section = Section::of(thread, working_on, watched);
            match self.sections.insert(thread.id, section) {
                Some(previous) if previous != section && !first_build => {
                    arrived.insert(thread.id, previous < section);
                }
                _ => {}
            }
        }
        let live: HashSet<ThreadId> = threads.iter().map(|t| t.id).collect();
        self.sections.retain(|id, _| live.contains(id));
        self.moves.retain(|_, m| now.duration_since(m.at) < MOVE_DURATION * 2);
        self.selection.retain(&live);

        let mut entries = Vec::new();
        if !self.query.is_empty() {
            let query = &self.query;
            let scored = threads.iter().filter_map(|t| {
                let project = t.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.name.as_str());
                search_score(query, t, project).map(|score| (score, t.id))
            });
            let hits = orbit_core::fuzzy::top(scored, 500);
            entries.extend(hits.into_iter().map(|id| Entry::Thread { id, compact: false, project: true, lines: lines_flat, tall }));
        } else if self.by_project {
            // Archived projects stay out of the sidebar (Settings › Projects).
            // Checkouts of one repository fold under its representative.
            let folded = state.project_groups();
            let group_of = |project: Option<ProjectId>| {
                project.map(|p| folded.iter().find(|(_, members)| members.contains(&p)).map_or(p, |(rep, _)| *rep))
            };
            let mut groups: Vec<(Option<ProjectId>, String)> = folded
                .iter()
                .filter(|(_, members)| shown.is_empty() || members.iter().any(|m| shown.contains(&m.0)))
                .filter_map(|(rep, _)| state.projects.iter().find(|p| p.id == *rep))
                .map(|p| (Some(p.id), p.name.clone()))
                .collect();
            // Pinned projects first (a stable sort keeps the rest in order).
            let shell = prefs::get(cx);
            let latest = |project: Option<ProjectId>| {
                threads.iter().filter(|t| t.project == project).map(|t| t.updated_ms).max().unwrap_or(0)
            };
            match prefs.project_sort {
                ProjectSort::Added => {}
                ProjectSort::Updated => groups.sort_by_key(|(id, _)| std::cmp::Reverse(latest(*id))),
                ProjectSort::Name => groups.sort_by_key(|(_, name)| name.to_lowercase()),
            }
            groups.sort_by_key(|(id, _)| id.map_or(usize::MAX, |p| shell.pin_rank(p.0)));
            groups.push((None, t!("sidebar.no_project").into()));
            for (project, name) in groups {
                let in_group: Vec<&&Thread> =
                    threads.iter().filter(|t| group_of(t.project) == project && t.settled_ms.is_none()).collect();
                if in_group.is_empty() && project.is_none() {
                    continue;
                }
                let open = !self.closed_projects.contains(&project);
                entries.push(Entry::Project { id: project, name, count: in_group.len(), open });
                if open {
                    // Pinned first; the rest keep the order sorted above.
                    let mut in_group = in_group;
                    in_group.sort_by_key(|t| !t.pinned);
                    entries.extend(
                        in_group.iter().map(|t| Entry::Thread { id: t.id, compact: false, project: false, lines: lines_grouped, tall }),
                    );
                }
            }
        } else {
            for section in [Section::Pinned, Section::NeedsYou, Section::Working, Section::Recent, Section::Snoozed, Section::Settled] {
                let mut in_section: Vec<&&Thread> = threads.iter().filter(|t| Section::of(t, working_on, watched) == section).collect();
                // While a thread is dragged, the sections it can go to show
                // even when empty, so it can be pinned, unpinned or settled.
                let drop_zone = self.drag.is_some() && matches!(section, Section::Pinned | Section::Recent | Section::Settled);
                if in_section.is_empty() && !drop_zone {
                    continue;
                }
                // With the Working section on, a thread that comes back from
                // work (or from Settled, or wakes) goes to the top of Recent.
                if section == Section::Recent && working_on {
                    in_section.sort_by_key(|t| (std::cmp::Reverse(returned_at(t, lifecycle)), t.id));
                }
                let open = self.is_open(section);
                entries.push(Entry::Section { section, count: in_section.len(), open });
                if open {
                    let compact = matches!(section, Section::Snoozed | Section::Settled);
                    entries.extend(in_section.iter().map(|t| Entry::Thread {
                        id: t.id,
                        compact,
                        project: true,
                        lines: if compact { 1 } else { lines_flat },
                        tall: tall && !compact,
                    }));
                }
            }
        }
        // The new-thread composer's unsent message heads the list.
        if self.query.is_empty() && state.drafts.get(&DraftTarget::Home).is_some_and(|d| !d.is_empty()) {
            entries.insert(0, Entry::Draft);
        }
        self.track_moves(&entries, &arrived, first_build, now);
        self.row_focus.retain(|key, _| self.places.contains_key(key));
        let working = threads.iter().any(|t| t.status == ThreadStatus::Running);
        self.entries = entries;
        self.tick_while(working, cx);
    }

    /// Working times tick each second, only while something works.
    fn tick_while(&mut self, working: bool, cx: &mut Context<Self>) {
        if !working {
            self._ticker = None;
            return;
        }
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    /// Compares each row's new place with its old one and starts a glide
    /// for every row that moved (FLIP: it is laid out at its new place and
    /// drawn offset back to the old one, the offset easing to zero).
    fn track_moves(&mut self, entries: &[Entry], arrived: &HashMap<ThreadId, bool>, first_build: bool, now: Instant) {
        let mut top = 0.0;
        let mut places = HashMap::with_capacity(entries.len());
        for entry in entries {
            places.insert(entry.key(), top);
            top += entry.height();
        }
        let old = std::mem::replace(&mut self.places, places);
        if first_build {
            return;
        }
        for entry in entries {
            let key = entry.key();
            let new = self.places[&key];
            let changed_section = match key {
                RowKey::Thread(id) => arrived.get(&id).copied(),
                _ => None,
            };
            let (from, arrived) = match (old.get(&key), changed_section) {
                (Some(old), changed) => ((old - new).clamp(-MAX_TRAVEL, MAX_TRAVEL), changed.is_some()),
                // Not on the list before, from a section that was closed:
                // arrive from the direction it came.
                (None, Some(from_above)) => (if from_above { -ARRIVAL_TRAVEL } else { ARRIVAL_TRAVEL }, true),
                // New to the list (a new thread or section header, a section
                // just opened): fade in where it is.
                (None, None) => (0.0, true),
            };
            if from.abs() < 0.01 && !arrived {
                continue;
            }
            let generation = self.moves.get(&key).map_or(0, |m| m.generation + 1);
            self.moves.insert(key, Move { generation, from, arrived, at: now });
        }
    }

    /// The sidebar as an F6 region: entered on the open thread's row, else
    /// the first thread.
    pub fn region(sidebar: &Entity<Self>, cx: &App) -> crate::regions::Target {
        let container = sidebar.read(cx).focus.clone();
        let sidebar = sidebar.downgrade();
        crate::regions::Target::new(crate::regions::Region::Sidebar, container, move |window, cx| {
            let _ = sidebar.update(cx, |this, cx| this.focus_row(window, cx));
        })
    }

    fn focus_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.current(cx);
        let open = |e: &Entry| matches!((e, &current), (Entry::Thread { id, .. }, Some(Route::Thread(c))) if id == c);
        let ix = self
            .entries
            .iter()
            .position(open)
            .or_else(|| self.entries.iter().position(|e| matches!(e, Entry::Thread { .. })))
            .or_else(|| (!self.entries.is_empty()).then_some(0));
        let Some(ix) = ix else {
            self.focus.focus(window, cx);
            return;
        };
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        self.row_handle(self.entries[ix].key(), cx).focus(window, cx);
        cx.notify();
    }

    /// The row that has keyboard focus, by its place in the list.
    fn focused_row(&self, window: &Window) -> Option<usize> {
        self.entries.iter().position(|e| self.row_focus.get(&e.key()).is_some_and(|h| h.is_focused(window)))
    }

    /// Up and Down: focus moves to the next or previous row.
    fn step_row(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.focused_row(window) else { return };
        let next = (ix as isize + by).clamp(0, self.entries.len() as isize - 1) as usize;
        if next == ix {
            return;
        }
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        self.row_handle(self.entries[next].key(), cx).focus(window, cx);
        cx.notify();
    }

    /// The thread of the focused row, if it is a thread row.
    fn focused_thread(&self, window: &Window) -> Option<ThreadId> {
        match self.focused_row(window).and_then(|ix| self.entries.get(ix)) {
            Some(Entry::Thread { id, .. }) => Some(*id),
            _ => None,
        }
    }

    /// Shift+F10 or the Menu key: the focused row's menu, under the row.
    fn show_row_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.focused_thread(window) else { return };
        let state = self.app.read(cx).state();
        let Some(thread) = state.threads.get(&id).cloned() else { return };
        let path = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.path.clone());
        let app = self.app.clone();
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| thread_menu::build(menu, &app, &thread, path.clone(), cx));
        menu.read(cx).focus_handle(cx).focus(window, cx);
        let row = self.row_handle(RowKey::Thread(id), cx);
        let sub = cx.subscribe_in(&menu, window, move |this, _, _: &DismissEvent, window, cx| {
            this.key_menu = None;
            // Back to the row it opened on.
            row.focus(window, cx);
            cx.notify();
        });
        self.key_menu = Some((id, menu, sub));
        cx.notify();
    }

    /// F2 or a double-click on the title: the title becomes a field.
    fn start_rename(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if self.app.read(cx).read_only() {
            return;
        }
        let Some(title) = self.app.read(cx).state().threads.get(&id).map(|t| t.title.clone()) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let sub = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                let title = input.read(cx).value().trim().to_owned();
                if !title.is_empty() {
                    this.app.update(cx, |app, cx| {
                        app.run(Command::UpdateThread { id, patch: ThreadPatch { title: Some(title), ..Default::default() } }, window, cx)
                    });
                }
                this.end_rename(true, window, cx);
            }
            InputEvent::Blur => this.end_rename(false, window, cx),
            _ => {}
        });
        let focus = input.clone();
        window.defer(cx, move |window, cx| {
            focus.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            })
        });
        self.renaming = Some((id, input, sub));
        cx.notify();
    }

    /// Ends renaming; `refocus` puts the keyboard back on the row (Enter,
    /// Escape), not after a click elsewhere took it.
    fn end_rename(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((id, _, _)) = self.renaming.take() {
            if refocus && let Some(handle) = self.row_focus.get(&RowKey::Thread(id)) {
                handle.focus(window, cx);
            }
            cx.notify();
        }
    }

    /// The focus handle of the row `key`: a tab stop, kept while the row is
    /// on the list.
    fn row_handle(&mut self, key: RowKey, cx: &mut App) -> FocusHandle {
        self.row_focus.entry(key).or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true)).clone()
    }

    fn save_layout(&self, cx: &mut App) {
        let toggled: Vec<String> = self
            .closed_sections
            .iter()
            .chain(self.opened_shelves.iter())
            .map(|s| s.label().to_owned())
            .collect();
        let by_project = self.by_project;
        prefs::update(cx, |p| {
            p.toggled_sections = toggled;
            p.toggled_sections.sort();
            p.group_by_project = by_project;
        });
    }

    fn toggle_section(&mut self, section: Section, cx: &mut Context<Self>) {
        let set = if section.open_by_default() { &mut self.closed_sections } else { &mut self.opened_shelves };
        if !set.remove(&section) {
            set.insert(section);
        }
        self.rebuild(cx);
        self.save_layout(cx);
        cx.notify();
    }

    fn toggle_project(&mut self, project: Option<ProjectId>, cx: &mut Context<Self>) {
        if !self.closed_projects.remove(&project) {
            self.closed_projects.insert(project);
        }
        self.rebuild(cx);
        cx.notify();
    }

    fn navigate(&self, route: Route, window: &mut Window, cx: &mut App) {
        let _ = self.workspace.update(cx, |ws, cx| ws.navigate(route, window, cx));
    }

    fn current(&self, cx: &App) -> Option<Route> {
        self.workspace.upgrade().map(|ws| ws.read(cx).route().clone())
    }

    /// A click on a thread row, by its modifiers.
    fn click_thread(&mut self, id: ThreadId, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.just_dragged() {
            return;
        }
        let m = event.modifiers();
        let command = if cfg!(target_os = "macos") { m.platform } else { m.control };
        let order = self.thread_order(cx);
        match (command, m.shift) {
            (true, true) => {
                self.selection.toggle(&order, id);
                cx.notify();
            }
            (false, true) => {
                let from = match self.current(cx) {
                    Some(Route::Thread(current)) => Some(current),
                    _ => None,
                };
                self.selection.select_range(&order, from, id);
                cx.notify();
            }
            (true, false) => {
                self.selection = Selection::default();
                let _ = self.workspace.update(cx, |ws, cx| ws.open_beside(id, window, cx));
            }
            (false, false) => {
                self.selection = Selection::default();
                self.navigate(Route::Thread(id), window, cx);
            }
        }
    }

    // ── Drag and drop ────────────────────────────────────────────────────

    /// Rows can be arranged by dragging: grouped by status, not searching.
    fn can_arrange(&self) -> bool {
        !self.by_project && self.query.is_empty()
    }

    /// A thread row started moving with the pointer: the sections it can
    /// go to show (even empty), and Escape cancels.
    fn start_drag(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_arrange() {
            return;
        }
        self.drag = Some(ThreadDrag { id, target: None });
        self.rebuild(cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// The dragged thread is over the row at `ix`; `below` when over its
    /// lower half. A header takes it into its section, at the top.
    fn drag_over_row(&mut self, ix: usize, below: bool, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.as_ref() else { return };
        let slot = match self.entries.get(ix) {
            Some(Entry::Section { .. }) => ix + 1,
            Some(Entry::Thread { .. }) => ix + usize::from(below),
            _ => return,
        };
        let target = self.drop_target(drag.id, slot, cx);
        if let Some(drag) = self.drag.as_mut()
            && drag.target != target
        {
            drag.target = target;
            cx.notify();
        }
    }

    /// Where dropping `id` before the row at `slot` lands, if anywhere: a
    /// section it can go to, where it changes something (its section or,
    /// where the order is kept by hand, its place).
    fn drop_target(&self, id: ThreadId, slot: usize, cx: &App) -> Option<DropTarget> {
        let state = self.app.read(cx).state();
        let thread = state.threads.get(&id)?;
        let (section, order) = drop_plan(&self.entries, id, slot)?;
        if !matches!(section, Section::Pinned | Section::Recent | Section::Settled) {
            return None;
        }
        let verb = DropVerb::of(thread, section);
        let read_only = self.app.read(cx).read_only();
        if read_only && !verb.is_some_and(DropVerb::is_triage) {
            return None;
        }
        // Pinned threads keep the order they are given; Recent does while
        // the Working section is off (with it on, Recent lists returns).
        let arranges = match section {
            Section::Pinned => !read_only,
            Section::Recent => !read_only && !prefs::get(cx).working_section,
            _ => false,
        };
        let here = self.entries.iter().position(|e| e.key() == RowKey::Thread(id));
        let current: Vec<ThreadId> = here
            .and_then(|ix| drop_plan(&self.entries, id, ix))
            .filter(|(s, _)| *s == section)
            .map(|(_, o)| o)
            .unwrap_or_default();
        let moves = arranges && order != current;
        (verb.is_some() || moves).then_some(DropTarget { slot, section, order, verb })
    }

    /// The thread was let go over the list: it takes its new section and
    /// place.
    fn drop_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ThreadDrag { id, target: Some(target) }) = self.drag.take() else {
            self.end_drag(cx);
            return;
        };
        let Some(thread) = self.app.read(cx).state().threads.get(&id).cloned() else {
            self.end_drag(cx);
            return;
        };
        let patch = DropVerb::patch(&thread, target.section);
        match target.verb {
            // Unpinning and settling leave an undo notice, as from the menu.
            Some(verb @ (DropVerb::Unpin | DropVerb::Settle)) => {
                let past = if verb == DropVerb::Unpin { "Unpinned" } else { "Settled" };
                undo::patch_with_undo(&self.app, std::slice::from_ref(&thread), patch, past, None, window, cx);
            }
            Some(_) => self.app.update(cx, |app, cx| app.run(Command::UpdateThread { id, patch }, window, cx)),
            None => {}
        }
        let read_only = self.app.read(cx).read_only();
        let list = match target.section {
            Section::Pinned if !read_only => Some(ThreadList::Pinned),
            Section::Recent if !read_only && !prefs::get(cx).working_section => Some(ThreadList::Active),
            _ => None,
        };
        if let Some(list) = list {
            let command = Command::Threads(ThreadsCommand::Reorder { list, order: target.order });
            self.app.update(cx, |app, cx| app.run(command, window, cx));
            // Recent keeps the order it is given from now on.
            let prefs = self.app.read(cx).state().threads_state.prefs.clone();
            if list == ThreadList::Active && prefs.thread_sort != ThreadSort::Manual {
                let next = ThreadPrefs { thread_sort: ThreadSort::Manual, ..prefs };
                let command = Command::Threads(ThreadsCommand::SetPrefs(Box::new(next)));
                self.app.update(cx, |app, cx| app.run(command, window, cx));
            }
        }
        self.follow_until = Some(Instant::now() + Duration::from_secs(2));
        self.end_drag(cx);
    }

    /// The drag ended or was cancelled: the empty sections go again.
    fn end_drag(&mut self, cx: &mut Context<Self>) {
        self.drag_ended = Some(Instant::now());
        self.drag = None;
        self.sweep = None;
        self.rebuild(cx);
        cx.notify();
    }

    /// A drag or sweep just ended: its release is not a click.
    fn just_dragged(&self) -> bool {
        self.drag_ended.is_some_and(|t| t.elapsed() < Duration::from_millis(250))
    }

    /// Escape during a drag or a sweep: nothing happens.
    fn cancel_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.drag.is_none() && self.sweep.is_none() {
            return false;
        }
        cx.stop_active_drag(window);
        self.end_drag(cx);
        true
    }

    /// A row's quick action was dragged: the sweep starts on its row.
    fn start_sweep(&mut self, origin: ThreadId, action: SweepAction, window: &mut Window, cx: &mut Context<Self>) {
        self.sweep = Some(Sweep { origin, to: origin, action });
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn sweep_over(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if let Some(sweep) = self.sweep.as_mut()
            && sweep.to != id
        {
            sweep.to = id;
            cx.notify();
        }
    }

    /// The rows the sweep under way covers.
    fn swept(&self, cx: &App) -> Vec<ThreadId> {
        let Some(sweep) = self.sweep else { return Vec::new() };
        let state = self.app.read(cx).state();
        let order = self.thread_order(cx);
        sweep_rows(&order, sweep.origin, sweep.to, |id| state.threads.get(&id).is_some_and(|t| sweep.action.applies(t)))
    }

    /// The sweep was let go over the list: its action applies to every row
    /// it covers, with one undo notice for settling.
    fn finish_sweep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.swept(cx);
        let Some(sweep) = self.sweep.take() else { return };
        let state = self.app.read(cx).state();
        let threads: Vec<Thread> = rows.iter().filter_map(|id| state.threads.get(id).cloned()).collect();
        match sweep.action {
            SweepAction::Settle => {
                let patch = ThreadPatch { settled: Some(true), ..Default::default() };
                undo::patch_with_undo(&self.app, &threads, patch, "Settled", None, window, cx)
            }
            action => {
                let patch = match action {
                    SweepAction::BringBack => ThreadPatch { settled: Some(false), ..Default::default() },
                    _ => ThreadPatch { snooze_until: Some(None), ..Default::default() },
                };
                for thread in &threads {
                    let patch = patch.clone();
                    self.app.update(cx, |app, cx| app.run(Command::UpdateThread { id: thread.id, patch }, window, cx));
                }
            }
        }
        self.follow_until = Some(Instant::now() + Duration::from_secs(2));
        self.end_drag(cx);
    }

    /// Files from the computer dropped on a thread's row: the thread opens
    /// and they attach to its composer.
    fn drop_files(&mut self, id: ThreadId, paths: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.selection = Selection::default();
        let _ = self.workspace.update(cx, |ws, cx| {
            ws.navigate(Route::Thread(id), window, cx);
            if let Some(view) = ws.current_thread_view().cloned() {
                let composer = view.read(cx).composer().clone();
                window.defer(cx, move |window, cx| composer.update(cx, |composer, cx| composer.drop_paths(paths, window, cx)));
            }
        });
    }

    /// Shows the thread `id` in the list: opens its closed section or
    /// project and scrolls its row into view (opened from the palette, a
    /// link, a notification). Search results are left as they are.
    pub fn reveal(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if !self.query.is_empty() {
            return;
        }
        let Some(thread) = self.app.read(cx).state().threads.get(&id).cloned() else { return };
        if thread.archived || thread.side {
            return;
        }
        let mut changed = false;
        if self.by_project {
            changed |= self.closed_projects.remove(&thread.project);
        } else {
            let section = Section::of(&thread, prefs::get(cx).working_section, &self.app.read(cx).state().watched);
            if !self.is_open(section) {
                if section.open_by_default() {
                    self.closed_sections.remove(&section);
                } else {
                    self.opened_shelves.insert(section);
                }
                changed = true;
            }
        }
        if changed {
            self.rebuild(cx);
            self.save_layout(cx);
        }
        if let Some(ix) = self.entries.iter().position(|e| e.key() == RowKey::Thread(id)) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    // ── Bulk actions ─────────────────────────────────────────────────────

    fn selected_threads(&self, cx: &App) -> Vec<Thread> {
        let state = self.app.read(cx).state();
        self.selection.ids.iter().filter_map(|id| state.threads.get(id).cloned()).collect()
    }

    fn bulk_patch(&mut self, patch: ThreadPatch, window: &mut Window, cx: &mut Context<Self>) {
        for thread in self.selected_threads(cx) {
            let patch = patch.clone();
            self.app.update(cx, |app, cx| app.run(Command::UpdateThread { id: thread.id, patch }, window, cx));
        }
        self.selection = Selection::default();
        cx.notify();
    }

    /// A bulk change that takes threads out of the list, with an undo notice.
    fn bulk_undoable(&mut self, patch: ThreadPatch, verb: &str, window: &mut Window, cx: &mut Context<Self>) {
        let threads = self.selected_threads(cx);
        undo::patch_with_undo(&self.app, &threads, patch, verb, None, window, cx);
        self.selection = Selection::default();
        cx.notify();
    }

    fn bulk_regenerate_titles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for thread in self.selected_threads(cx).into_iter().filter(|t| t.turns > 0) {
            thread_menu::regenerate_title(&self.app, thread.id, window, cx);
        }
        self.selection = Selection::default();
        cx.notify();
    }

    fn bulk_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<ThreadId> = self.selection.ids.clone();
        let n = ids.len();
        let app = self.app.clone();
        let this = cx.weak_entity();
        let mut description =
            "Their messages, attachments and checkpoints are removed from this computer. Files in your projects are not touched.".to_owned();
        if let Some(extras) = crate::project::worktrees::delete_extras(self.app.read(cx).state(), &ids).summary() {
            description.push_str(&format!(" Their {extras} go too."));
        }
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, ids, this) = (app.clone(), ids.clone(), this.clone());
            alert
                .title(format!("Delete {n} thread{}?", if n == 1 { "" } else { "s" }))
                .description(description.clone())
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    for id in &ids {
                        app.update(cx, |app, cx| app.run(Command::DeleteThread { id: *id }, window, cx));
                    }
                    let _ = this.update(cx, |this, cx| {
                        this.selection = Selection::default();
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn open_selection_as_tiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<ThreadId> = self.selection.ids.iter().take(crate::tiles::MAX_TILES).copied().collect();
        self.selection = Selection::default();
        let Some(first) = ids.first().copied() else { return };
        let _ = self.workspace.update(cx, |ws, cx| {
            ws.navigate(Route::Thread(first), window, cx);
            for id in ids.iter().skip(1) {
                ws.open_beside(*id, window, cx);
            }
        });
        cx.notify();
    }

    fn render_selection_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let n = self.selection.ids.len();
        let selected = self.selected_threads(cx);
        let any_unread = selected.iter().any(|t| t.unread);
        let any_read = selected.iter().any(|t| !t.unread && t.turns > 0);
        let any_pinned = selected.iter().any(|t| t.pinned);
        let any_titled = selected.iter().any(|t| t.turns > 0);
        // Read only on this host: triage stays (settle, snooze, read marks).
        let read_only = self.app.read(cx).read_only();
        let action = |id: &'static str, icon: Icon, label: &'static str| Button::new(id).ghost().xsmall().icon(icon).named_tooltip(label);
        v_flex()
            .flex_none()
            .mx_2()
            .mb_2()
            .p_1()
            .gap_1()
            .map(|el| ui::floating(el, cx))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .child(
                h_flex()
                    .px_1()
                    .gap_2()
                    .text_xs()
                    .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(format!("{n} selected")))
                    .child(
                        Button::new("bulk-clear")
                            .ghost()
                            .xsmall()
                            .label(t!("sidebar.bulk.clear"))
                            .tooltip_with_action(t!("sidebar.bulk.clear_selection"), &ClearSelection, None)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_selection(cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_0p5()
                    .child(
                        action("bulk-tiles", Icon::new(Lucide::LayoutGrid), t!("sidebar.bulk.open_side_by_side"))
                            .disabled(n < 2)
                            .on_click(cx.listener(|this, _, window, cx| this.open_selection_as_tiles(window, cx))),
                    )
                    .child(action("bulk-settle", Icon::new(Lucide::ListChecks), t!("thread_menu.settle")).on_click(cx.listener(|this, _, window, cx| {
                        this.bulk_undoable(ThreadPatch { settled: Some(true), ..Default::default() }, "Settled", window, cx)
                    })))
                    .child({
                        let this = cx.weak_entity();
                        action("bulk-snooze", Icon::new(Lucide::Clock), t!("sidebar.bulk.snooze")).dropdown_menu(move |mut menu, _, cx| {
                            let presets = this
                                .upgrade()
                                .map(|s| s.read(cx).app.read(cx).state().threads_state.prefs.snooze_presets.clone())
                                .unwrap_or_default();
                            for (label, until) in thread_menu::snooze_presets(&presets) {
                                let this = this.clone();
                                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                    let _ = this.update(cx, |this, cx| {
                                        let threads = this.selected_threads(cx);
                                        thread_menu::snooze(&this.app, &threads, until, window, cx);
                                        this.selection = Selection::default();
                                        cx.notify();
                                    });
                                }));
                            }
                            let this = this.clone();
                            menu.item(PopupMenuItem::new(t!("thread_menu.custom")).on_click(move |_, window, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    let threads = this.selected_threads(cx);
                                    thread_menu::custom_snooze(this.app.clone(), threads, window, cx);
                                    this.selection = Selection::default();
                                    cx.notify();
                                });
                            }))
                        })
                    })
                    .child(action("bulk-archive", Icon::new(Lucide::Archive), t!("sidebar.bulk.archive")).disabled(read_only).on_click(cx.listener(|this, _, window, cx| {
                        let threads = this.selected_threads(cx);
                        thread_menu::archive(&this.app, threads, window, cx);
                        this.selection = Selection::default();
                        cx.notify();
                    })))
                    // Rarer commands, named, behind one visible trigger.
                    .child({
                        let this = cx.weak_entity();
                        action("bulk-more", Icon::new(IconName::Ellipsis), "More").dropdown_menu(move |menu, _, _| {
                            let item = |label: &'static str, icon: Lucide, enabled: bool, run: fn(&mut Sidebar, &mut Window, &mut Context<Sidebar>)| {
                                let this = this.clone();
                                PopupMenuItem::new(label).icon(icon).disabled(!enabled).on_click(move |_, window, cx| {
                                    let _ = this.update(cx, |this, cx| run(this, window, cx));
                                })
                            };
                            menu.item(item(t!("sidebar.bulk.mark_read"), Lucide::CheckCheck, any_unread, |this, window, cx| {
                                this.bulk_patch(ThreadPatch { unread: Some(false), ..Default::default() }, window, cx)
                            }))
                            .item(item(t!("thread_menu.mark_unread"), Lucide::Mail, any_read, |this, window, cx| {
                                this.bulk_patch(ThreadPatch { unread: Some(true), ..Default::default() }, window, cx)
                            }))
                            .item(item(t!("thread_menu.unpin"), Lucide::PinOff, any_pinned && !read_only, |this, window, cx| {
                                this.bulk_undoable(ThreadPatch { pinned: Some(false), ..Default::default() }, "Unpinned", window, cx)
                            }))
                            .item(item(t!("sidebar.bulk.regenerate_titles"), Lucide::Sparkles, any_titled && !read_only, |this, window, cx| {
                                this.bulk_regenerate_titles(window, cx)
                            }))
                        })
                    })
                    .child(div().flex_1())
                    .child(
                        action("bulk-delete", Icon::new(Lucide::Trash), t!("sidebar.bulk.delete"))
                            .disabled(read_only)
                            .on_click(cx.listener(|this, _, window, cx| this.bulk_delete(window, cx))),
                    ),
            )
    }

    // ── Peek ─────────────────────────────────────────────────────────────

    /// A peek opened or closed: hold the thread's timeline while it shows.
    fn peek(&mut self, id: ThreadId, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if open {
            if self.peeking == Some(id) {
                return;
            }
            if let Some(old) = self.peeking.replace(id) {
                self.app.update(cx, |app, _| app.release_timeline(old));
            }
            self.app.update(cx, |app, cx| app.retain_timeline(id, cx));
            self.measure_worktree(id, cx);
            let placeholder = match self.app.read(cx).state().threads.get(&id) {
                Some(t) => match t.pending.first().map(|p| &p.request.kind) {
                    Some(RequestKind::Question { .. }) => t!("sidebar.answer"),
                    Some(_) => t!("sidebar.instead"),
                    None if t.status.is_busy() => t!("sidebar.queue_a_message"),
                    None => t!("sidebar.reply"),
                },
                None => t!("sidebar.reply"),
            };
            self.reply.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.set_placeholder(placeholder, window, cx);
            });
        } else if self.peeking == Some(id) {
            self.peeking = None;
            self.app.update(cx, |app, _| app.release_timeline(id));
        }
        cx.notify();
    }

    /// Measures the peeked thread's worktree on disk, off the engine thread,
    /// unless it was measured a moment ago.
    fn measure_worktree(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(path) = self.app.read(cx).state().threads.get(&id).and_then(|t| t.workspace.worktree.clone()) else { return };
        if self.worktree_sizes.get(&path).is_some_and(|(_, at)| at.elapsed() < SIZE_FRESH) {
            return;
        }
        let task = self.app.update(cx, |app, cx| app.call(Command::Workspace(WorkspaceCommand::WorktreeSize { path: path.clone() }), cx));
        cx.spawn(async move |this, cx| {
            let Ok(Reply::Workspace(WorkspaceReply::Size(bytes))) = task.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.worktree_sizes.insert(path, (bytes, Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }

    fn send_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.peeking else { return };
        let text = self.reply.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let Some(thread) = self.app.read(cx).state().threads.get(&id).cloned() else { return };
        let command = match thread.pending.first() {
            Some(p) if matches!(p.request.kind, RequestKind::Question { .. }) => {
                Command::Resolve { thread: id, request: p.request.id, decision: Decision::Answer { text } }
            }
            Some(p) => Command::Resolve { thread: id, request: p.request.id, decision: Decision::Deny { feedback: text } },
            None => Command::Send { thread: id, text, attachments: Vec::new(), steer: false },
        };
        self.app.update(cx, |app, cx| app.run(command, window, cx));
        self.reply.update(cx, |input, cx| input.set_value("", window, cx));
        window.push_notification(gpui_kit::component::notification::Notification::success(t!("sidebar.sent_to_agent")), cx);
    }

    fn render_peek(&self, id: ThreadId, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let state = self.app.read(cx).state();
        let Some(thread) = state.threads.get(&id) else { return div().into_any_element() };
        let (status, color) = status_line(thread, state, theme, now_ms());
        // The details name the model; a status that says the same is left out
        // of them (at rest there is no status, so the model shows there).
        let size = thread.workspace.worktree.as_ref().and_then(|p| self.worktree_sizes.get(p)).map(|(bytes, _)| *bytes);
        let details: Vec<_> = peek_details(thread, state, size).into_iter().filter(|(_, text, _)| *text != status).collect();
        let latest = state.timeline(id).and_then(|timeline| {
            timeline.items().iter().rev().find_map(|item| match &item.body {
                ItemBody::Assistant { text } if !text.trim().is_empty() => Some(tail(text, 6, 480)),
                _ => None,
            })
        });
        let pending = thread.pending.first();
        let app = self.app.clone();
        let answers: Vec<(String, Decision)> = match pending.map(|p| &p.request.kind) {
            Some(RequestKind::Question { options, multi_select: false, .. }) => {
                options.iter().take(6).map(|o| (o.label.clone(), Decision::Answer { text: o.label.clone() })).collect()
            }
            Some(RequestKind::Question { .. }) => Vec::new(),
            Some(RequestKind::Plan { .. }) => vec![
                ("Approve plan".into(), Decision::Allow),
                ("Keep planning".into(), Decision::Deny { feedback: String::new() }),
            ],
            Some(_) => vec![
                ("Allow".into(), Decision::Allow),
                ("Allow for this session".into(), Decision::AllowForSession),
                ("Deny".into(), Decision::Deny { feedback: String::new() }),
            ],
            None => Vec::new(),
        };
        let request = pending.map(|p| p.request.id);
        // The status line already names the request; this is its substance.
        let question = pending.map(|p| match &p.request.kind {
            RequestKind::Question { question, .. } => crate::inbox::clip(question, 240),
            RequestKind::Command { command, .. } => crate::inbox::clip(command, 200),
            RequestKind::Plan { plan } => crate::inbox::clip(plan, 240),
            RequestKind::FileChange { path, .. } => path.clone(),
            RequestKind::Tool { input, .. } => crate::inbox::clip(input, 200),
            RequestKind::Secret { name, prompt } => crate::inbox::clip(&format!("The secret {name}: {prompt}"), 200),
            RequestKind::Link { reason, .. } => crate::inbox::clip(reason, 200),
        });
        v_flex()
            .w(rems(22.))
            .gap_2()
            .p_1()
            // The whole title (the row truncates it), wrapping to a second
            // line, its glyph on the first.
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(div().flex().h_5().items_center().child(StatusGlyph::new(("peek-glyph", id.0), thread, state)))
                    .child(div().flex_1().min_w_0().line_clamp(2).text_sm().font_weight(FontWeight::SEMIBOLD).child(display_title(thread).to_owned())),
            )
            // On the peek's surface the strong color is the popover's.
            .when(!status.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(if color == theme.muted_foreground { color } else { theme.foreground })
                        .line_clamp(2)
                        .child(status),
                )
            })
            // Where it works and what it is linked to.
            .when(!details.is_empty(), |el| {
                el.child(v_flex().gap_0p5().text_xs().text_color(theme.muted_foreground).children(details.into_iter().map(
                    |(icon, text, danger)| {
                        h_flex()
                            .gap_1p5()
                            .when(danger, |el| el.text_color(theme.danger))
                            .child(Icon::new(icon).xsmall().flex_none())
                            .child(div().min_w_0().truncate().child(text))
                    },
                )))
            })
            .when_some(latest, |el, text| {
                el.child(
                    div()
                        .px_2p5()
                        .py_2()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .text_xs()
                        .text_color(theme.foreground)
                        .line_clamp(6)
                        .child(text),
                )
            })
            .when_some(question, |el, q| el.child(div().text_sm().line_clamp(4).child(q)))
            .when(!answers.is_empty(), |el| {
                el.child(h_flex().flex_wrap().gap_1().children(answers.into_iter().enumerate().map(|(n, (label, decision))| {
                    let app = app.clone();
                    let button = Button::new(("peek-answer", id.0 ^ ((n as u64 + 1) << 56))).xsmall().label(label).on_click(
                        move |_, window, cx| {
                            if let Some(request) = request {
                                let decision = decision.clone();
                                app.update(cx, |app, cx| app.run(Command::Resolve { thread: id, request, decision }, window, cx));
                            }
                        },
                    );
                    if n == 0 { button.primary() } else { button.outline() }
                })))
            })
            .child(Input::new(&self.reply).small())
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Enter sends · click the row to open"),
            )
            .into_any_element()
    }

    // ── Rows ─────────────────────────────────────────────────────────────

    /// The new-thread composer's unsent message: opens Home, where it
    /// waits; its menu discards it, with an undo.
    fn render_draft_row(&self, key: &RowKey, theme: &gpui_kit::component::Theme, this: WeakEntity<Self>, cx: &App) -> AnyElement {
        let state = self.app.read(cx).state();
        let draft = state.drafts.get(&DraftTarget::Home).cloned().unwrap_or_default();
        let first = draft.text.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_owned);
        let text = first.unwrap_or_else(|| match draft.attachments.len() {
            1 => "1 attachment".to_owned(),
            n => format!("{n} attachments"),
        });
        let open = move |window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.navigate(Route::Home, window, cx));
        };
        let handle = self.row_focus[key].clone();
        let app = self.app.clone();
        ui::focusable_row(h_flex().id("home-draft"), &handle, open.clone(), theme)
            .h(rems(ONE_LINE_ROW))
            .px_2()
            .gap_2()
            .rounded(theme.radius)
            .text_sm()
            .cursor_default()
            .hover(|s| s.bg(crate::theme::sidebar_hover(theme)))
            .on_click(move |_, window, cx| open(window, cx))
            .child(Icon::new(Lucide::Pencil).xsmall().text_color(theme.muted_foreground))
            .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(t!("sidebar.unsent_draft")))
            .child(div().flex_1().min_w_0().truncate().child(text))
            .context_menu({
                let workspace = self.workspace.clone();
                move |mut menu, _, cx| {
                    // The project Home's composer will start the thread in.
                    let project = workspace.upgrade().and_then(|ws| ws.read(cx).home().read(cx).project(cx));
                    let state = app.read(cx).state();
                    let path = project.and_then(|p| state.projects.iter().find(|r| r.id == p)).map(|p| p.path.clone());
                    let branch = project.and_then(|p| state.git.get(&WorkspaceRoot::Project(p))).and_then(|g| g.branch.clone());
                    if let Some(path) = path {
                        menu = menu.item(PopupMenuItem::new(t!("thread_menu.copy_path")).on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))
                        }));
                    }
                    if let Some(branch) = branch {
                        menu = menu.item(PopupMenuItem::new(t!("thread_menu.copy_branch")).on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(branch.clone()))
                        }));
                    }
                    if let Some(project) = project {
                        menu = menu.item(
                            PopupMenuItem::new(t!("thread_menu.project_settings"))
                                .icon(gpui_kit::component::IconName::Settings2)
                                .on_click(move |_, window, cx| crate::project::settings::open(Some(project), window, cx)),
                        );
                    }
                    let app = app.clone();
                    menu.separator().item(PopupMenuItem::new(t!("thread_menu.discard_draft")).icon(Lucide::Trash).on_click(move |_, window, cx| {
                        thread_menu::discard_home_draft(&app, window, cx)
                    }))
                }
            })
            .into_any_element()
    }

    /// A project row's activity strip: how many of its threads need you,
    /// failed, work or have news, as glyphs with counts.
    fn activity_strip(&self, project: Option<ProjectId>, cx: &App) -> Div {
        let theme = cx.theme();
        let state = self.app.read(cx).state();
        let mut counts: Vec<(Glyph, usize)> = Vec::new();
        // Side chats have no row of their own, so no count either.
        for thread in state.threads.values().filter(|t| t.project == project && !t.archived && !t.side && t.settled_ms.is_none()) {
            let glyph = match Glyph::live(thread, state) {
                Glyph::Approval => Glyph::Question,
                Glyph::Idle | Glyph::Settled => continue,
                glyph => glyph,
            };
            match counts.iter_mut().find(|(g, _)| *g == glyph) {
                Some((_, n)) => *n += 1,
                None => counts.push((glyph, 1)),
            }
        }
        let rank = |g: &Glyph| match g {
            Glyph::Question => 0,
            Glyph::Failed => 1,
            Glyph::RateLimited => 2,
            Glyph::Working | Glyph::Quiet | Glyph::Unverified => 3,
            _ => 4,
        };
        counts.sort_by_key(|(g, _)| rank(g));
        let key = project.map_or(0, |p| p.0);
        h_flex().gap_1p5().children(counts.into_iter().map(|(glyph, n)| {
            h_flex()
                .gap_0p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(StatusGlyph::glyph(ElementId::NamedInteger(format!("strip-{glyph:?}").into(), key), glyph))
                .child(n.to_string())
        }))
    }

    fn render_entries(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        // Rows keep their focus handles across frames (F6 lands on them).
        for ix in range.clone() {
            if let Some(key) = self.entries.get(ix).map(Entry::key) {
                self.row_handle(key, cx);
            }
        }
        let theme = cx.theme().clone();
        let weak = cx.weak_entity();
        let state = self.app.read(cx).state();
        let current = self.current(cx);
        let tiles: Vec<ThreadId> = self.workspace.upgrade().map(|ws| ws.read(cx).tiles().to_vec()).unwrap_or_default();
        let now = now_ms();
        let order = if self.jump_held { self.thread_order(cx) } else { Vec::new() };
        let swept = self.swept(cx);
        let layout = crate::row_layout::RowLayout::resolve(&prefs::get(cx).row_layout);
        let drop_section = self.drag.as_ref().and_then(|d| d.target.as_ref()).map(|t| (t.section, t.verb));
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let Some(entry) = self.entries.get(ix).cloned() else { continue };
            let card = entry.is_card();
            let key = entry.key();
            let el: AnyElement = match entry {
                Entry::Section { section, count, open } => {
                    let this = cx.weak_entity();
                    let toggle = move |_: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |this, cx| this.toggle_section(section, cx));
                    };
                    let handle = self.row_focus[&key].clone();
                    ui::focusable_row(h_flex().id(("section", section as usize)), &handle, toggle, &theme)
                        .rounded(theme.radius)
                        .h_8()
                        .px_2()
                        .gap_1p5()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .cursor_default()
                        .hover(|s| s.text_color(theme.sidebar_foreground))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_section(section, cx)))
                        // A dragged thread over a header goes to the top of
                        // its section (into a closed shelf too).
                        .on_drag_move::<crate::composer::DraggedThread>(cx.listener(move |this, event: &DragMoveEvent<crate::composer::DraggedThread>, _, cx| {
                            if event.bounds.contains(&event.event.position) {
                                this.drag_over_row(ix, false, cx);
                            }
                        }))
                        .when(drop_section.is_some_and(|(s, _)| s == section), |el| el.bg(theme.drop_target).text_color(theme.sidebar_foreground))
                        .child(div().flex_1().child(section.label()))
                        .child(count.to_string())
                        .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall())
                        .into_any_element()
                }
                Entry::Project { id, name, count, open } => {
                    let new_in = id;
                    let local = self.app.read(cx).active_entry().is_local();
                    // A checked-in project file that can't be read says so here too.
                    let broken = id.and_then(|p| {
                        let setup = state.project_setup(p);
                        let file = setup.scan.file.as_ref()?;
                        file.error.as_ref().map(|e| format!("{} can’t be read: {e}. {}", file.source, PROJECT_FILE_HINT))
                    });
                    let seed = id.map(|p| p.0).unwrap_or_default();
                    let menu_project = id.and_then(|p| state.projects.iter().find(|x| x.id == p)).cloned();
                    let this = cx.weak_entity();
                    let toggle = move |_: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |this, cx| this.toggle_project(id, cx));
                    };
                    let handle = self.row_focus[&key].clone();
                    let group = SharedString::from(format!("project-row-{seed}"));
                    let row = ui::focusable_row(h_flex().id(("project", seed)), &handle, toggle, &theme)
                        .group(group.clone())
                        .h_8()
                        .px_2()
                        .gap_2()
                        .rounded(theme.radius)
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.sidebar_foreground)
                        .cursor_default()
                        .hover(|s| s.bg(crate::theme::sidebar_hover(&theme)))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(id, cx)))
                        .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(theme.muted_foreground))
                        .child(match id.and_then(|p| state.projects.iter().find(|x| x.id == p)) {
                            Some(project) => crate::project::mark(project, state, local),
                            None => ui::Monogram::new(name.clone(), seed).into_any_element(),
                        })
                        // The name and what its threads need. (Its branch is
                        // in each thread's header: a badge here could not
                        // shrink, and ran into the activity strip.)
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .when_some(broken.zip(id), |el, (problem, project)| {
                            el.child(
                                div()
                                    .id(("project-file-error", project.0))
                                    .flex_none()
                                    .text_color(theme.warning)
                                    .child(Icon::new(IconName::TriangleAlert).xsmall())
                                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(problem.clone()).build(window, cx))
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        crate::project::settings::open(Some(project), window, cx)
                                    }),
                            )
                        })
                        .child(self.activity_strip(id, cx).flex_none())
                        // Open, the rows below are the count; closed, it says what is inside.
                        .when(!open && count > 0, |el| el.child(div().text_color(theme.muted_foreground).child(count.to_string())))
                        // The row's last slot: a pinned project's pin at rest,
                        // and on hover New thread (the project's menu,
                        // mod-shift-n and the palette reach it too), so the pin
                        // takes no width from the name.
                        .when_some(new_in, |el, project| {
                            let pinned = prefs::get(cx).is_pinned(project.0);
                            el.child(
                                h_flex()
                                    .flex_none()
                                    .relative()
                                    .justify_center()
                                    .when(pinned, |slot| {
                                        slot.child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .group_hover(group.clone(), |s| s.invisible())
                                                .child(Icon::new(Lucide::Pin).xsmall().text_color(theme.muted_foreground)),
                                        )
                                    })
                                    .child(div().invisible().group_hover(group.clone(), |s| s.visible()).child(
                                        Button::new(("new-in", project.0))
                                            .ghost()
                                            .xsmall()
                                            .icon(Lucide::SquarePen)
                                            .named_tooltip(t!("sidebar.new_thread_in_project"))
                                            .on_click(move |_, window, cx| {
                                                window.dispatch_action(Box::new(NewThreadIn { project: project.0 }), cx)
                                            }),
                                    )),
                            )
                        })
                        ;
                    match menu_project {
                        Some(project) => {
                            use crate::project::order::{DraggedProject, DraggedProjectPreview};
                            let (pid, menu_app, drop_app) = (project.id, self.app.clone(), self.app.clone());
                            let drag = DraggedProject { id: pid, name: project.name.clone().into() };
                            // Dragged onto another project's row, it takes that place.
                            row.on_drag(drag, |drag: &DraggedProject, _, _, cx| cx.new(|_| DraggedProjectPreview(drag.name.clone())))
                                .drag_over::<DraggedProject>(|style, _, _, cx| style.bg(cx.theme().drop_target))
                                .on_drop(move |drag: &DraggedProject, window, cx| {
                                    crate::project::order::drop_on(&drop_app, drag.id, pid, window, cx)
                                })
                                .context_menu(move |menu, _, cx| {
                                    let menu = crate::project::project_menu(menu, &project, cx);
                                    crate::project::order::with_moves(menu, &menu_app, pid, cx)
                                })
                                .into_any_element()
                        }
                        None => row.into_any_element(),
                    }
                }
                Entry::Draft => self.render_draft_row(&key, &theme, weak.clone(), cx),
                Entry::Thread { id, compact, project: project_line, tall, .. } => {
                    let Some(thread) = state.threads.get(&id) else {
                        out.push(div().h(rems(entry.height())).into_any_element());
                        continue;
                    };
                    let open = current == Some(Route::Thread(id));
                    let picked = self.selection.ids.contains(&id);
                    let tiled = tiles.contains(&id);
                    let attention = Attention::of(thread);
                    let title = display_title(thread).to_owned();
                    let drag_title = SharedString::from(title.clone());
                    let project = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p));
                    let project_path = project.map(|p| p.path.clone());
                    let (mark_name, mark_seed) = match project {
                        Some(p) => (p.name.clone(), p.id.0),
                        None => (t!("sidebar.no_project").to_owned(), 0),
                    };
                    let settled = thread.settled_ms.is_some();
                    let has_draft = state.drafts.get(&DraftTarget::Thread(id)).is_some_and(|d| !d.text.trim().is_empty() || !d.attachments.is_empty());
                    let app = self.app.clone();
                    let menu_thread = thread.clone();
                    let age = format::relative_time(thread.updated_ms, now);
                    let group = SharedString::from(format!("thread-row-{}", id.0));
                    // Seen and idle (or busy without needing you), the row
                    // steps back; hover and focus bring it forward.
                    let recedes = !open && !picked && !thread.woke && matches!(attention, Attention::Idle | Attention::Working);
                    // Covered by a sweep: the row shows what will happen to it.
                    let swept_verb = swept.contains(&id).then(|| self.sweep.map(|s| s.action.verb())).flatten();
                    let dragged = self.drag.as_ref().is_some_and(|d| d.id == id);
                    // While the jump modifier is held, the first nine rows
                    // show the keys that open them.
                    let keycap = self
                        .jump_held
                        .then(|| order.iter().position(|t| *t == id))
                        .flatten()
                        .filter(|ix| *ix < 9)
                        .and_then(|index| Kbd::binding_for_action(&JumpToThread { index }, Some("Workspace"), window));
                    // On hover the age gives way to the one-click way out of
                    // the list: Wake a snoozed thread, bring back a settled
                    // one, settle the rest (also in the menu and mod-shift-s).
                    // Dragged up or down, it sweeps over a range of rows.
                    let (quick_label, quick_icon, quick_patch, quick_verb, sweep_action) = if thread.snoozed_until.is_some() {
                        (t!("thread_menu.wake_now"), Icon::new(Lucide::Clock), ThreadPatch { snooze_until: Some(None), ..Default::default() }, None, SweepAction::Wake)
                    } else if settled {
                        (t!("sidebar.drop.bring_back"), Icon::new(Lucide::Undo2), ThreadPatch { settled: Some(false), ..Default::default() }, None, SweepAction::BringBack)
                    } else {
                        (
                            t!("thread_menu.settle"),
                            Icon::new(Lucide::ListChecks),
                            ThreadPatch { settled: Some(true), ..Default::default() },
                            Some("Settled"),
                            SweepAction::Settle,
                        )
                    };
                    let quick = {
                        let (app, thread, this) = (self.app.clone(), thread.clone(), cx.weak_entity());
                        let button = Button::new(("quick", id.0))
                            .ghost()
                            .xsmall()
                            .icon(quick_icon)
                            // VoiceOver reads the verb; the drag is the tooltip's hint.
                            .accessibility_label(quick_label)
                            .tooltip(format!("{quick_label} (drag over rows for several)"))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                if this.upgrade().is_some_and(|s| s.read(cx).just_dragged()) {
                                    return;
                                }
                                match quick_verb {
                                    Some(verb) => {
                                        undo::patch_with_undo(&app, std::slice::from_ref(&thread), quick_patch.clone(), verb, None, window, cx)
                                    }
                                    None => {
                                        let patch = quick_patch.clone();
                                        app.update(cx, |app, cx| app.run(Command::UpdateThread { id, patch }, window, cx));
                                    }
                                }
                            });
                        let this = cx.weak_entity();
                        div().id(("quick-sweep", id.0)).child(button).on_drag(
                            SweepDrag { origin: id, action: sweep_action },
                            move |drag: &SweepDrag, _, window, cx| {
                                let (origin, action) = (drag.origin, drag.action);
                                let _ = this.update(cx, |this, cx| this.start_sweep(origin, action, window, cx));
                                cx.new(|_| SweepPreview)
                            },
                        )
                    };
                    let verb_badge = |verb: DropVerb| {
                        h_flex()
                            .flex_none()
                            .h_5()
                            .px_1p5()
                            .gap_1()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(theme.primary.opacity(0.4))
                            .bg(theme.primary.opacity(0.1))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                            .child(Icon::new(verb.icon()).xsmall())
                            .child(verb.label())
                    };
                    let trailing = {
                        let at_rest = match keycap {
                            Some(kbd) => kbd.into_any_element(),
                            None => div().text_xs().text_color(theme.muted_foreground).child(age.clone()).into_any_element(),
                        };
                        match swept_verb {
                            Some(verb) => h_flex().flex_none().h_5().justify_end().child(verb_badge(verb)),
                            None => h_flex()
                                .flex_none()
                                .relative()
                                .h_5()
                                .justify_end()
                                .child(div().group_hover(group.clone(), |s| s.invisible()).child(at_rest))
                                .child(div().absolute().right(rems(-0.25)).top_0().invisible().group_hover(group.clone(), |s| s.visible()).child(quick)),
                        }
                    };
                    let open_row = {
                        let this = cx.weak_entity();
                        move |window: &mut Window, cx: &mut App| {
                            let _ = this.update(cx, |this, cx| {
                                this.selection = Selection::default();
                                this.navigate(Route::Thread(id), window, cx);
                            });
                        }
                    };
                    // The title, or the field that renames it in place.
                    let title_el = match self.renaming.as_ref().filter(|(r, _, _)| *r == id) {
                        Some((_, input, _)) => div()
                            .flex_1()
                            .min_w_0()
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                if event.keystroke.key == "escape" {
                                    this.end_rename(true, window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(Input::new(input).xsmall())
                            .into_any_element(),
                        None => div()
                            .id(("title", id.0))
                            .flex_1()
                            .min_w_0()
                            .when(tall, |el| el.line_clamp(2))
                            .when(!tall, |el| el.truncate())
                            .when(!compact, |el| {
                                let strong = attention == Attention::Unread || attention == Attention::Waiting;
                                let weight = match (strong, recedes) {
                                    (true, _) => FontWeight::SEMIBOLD,
                                    (false, true) => FontWeight::NORMAL,
                                    (false, false) => FontWeight::MEDIUM,
                                };
                                el.text_sm().font_weight(weight)
                            })
                            .when(settled && !open, |el| el.text_color(theme.muted_foreground))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                if event.click_count() >= 2 {
                                    this.start_rename(id, window, cx);
                                }
                            }))
                            .child(title)
                            .into_any_element(),
                    };
                    let handle = self.row_focus[&key].clone();
                    // Selection shows on the row's own surface (a fill), with
                    // no outline: the list aligns on its text, not on boxes.
                    let base = ui::focusable_row(h_flex().id(("thread-row", id.0)), &handle, open_row, &theme)
                        .group(group.clone())
                        .relative()
                        .h(rems(entry.height() - CARD_GAP))
                        .px_2()
                        .gap_2()
                        .rounded(theme.radius)
                        .cursor_default()
                        .when(open, |el| el.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground))
                        .when(picked && !open, |el| el.bg(theme.primary.opacity(0.12)))
                        .when(swept_verb.is_some() && !open, |el| el.bg(theme.primary.opacity(0.08)))
                        // One hover style: a second `hover` replaces the first
                        // (and trips GPUI's debug check).
                        .when(recedes, |el| el.opacity(0.72))
                        .when((!open && !picked) || recedes, |el| {
                            let lift = (!open && !picked).then_some(crate::theme::sidebar_hover(&theme));
                            el.hover(move |s| {
                                let s = match lift {
                                    Some(fill) => s.bg(fill),
                                    None => s,
                                };
                                if recedes { s.opacity(1.) } else { s }
                            })
                        })
                        .when(dragged, |el| el.opacity(0.45))
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| this.click_thread(id, event, window, cx)))
                        // Dragged within the list it moves (and pins, unpins,
                        // settles or wakes across sections); dropped on a
                        // composer, the thread comes along as context.
                        .on_drag(crate::composer::DraggedThread { id, title: drag_title }, {
                            let this = cx.weak_entity();
                            move |dragged: &crate::composer::DraggedThread, _, window, cx| {
                                let _ = this.update(cx, |this, cx| this.start_drag(id, window, cx));
                                dragged.preview(cx)
                            }
                        })
                        .on_drag_move::<crate::composer::DraggedThread>(cx.listener(move |this, event: &DragMoveEvent<crate::composer::DraggedThread>, _, cx| {
                            if event.bounds.contains(&event.event.position) {
                                let below = event.event.position.y > event.bounds.center().y;
                                this.drag_over_row(ix, below, cx);
                            }
                        }))
                        .on_drag_move::<SweepDrag>(cx.listener(move |this, event: &DragMoveEvent<SweepDrag>, _, cx| {
                            if event.bounds.contains(&event.event.position) {
                                this.sweep_over(id, cx);
                            }
                        }))
                        // Files from the computer attach to this thread's
                        // composer, which opens.
                        .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().drop_target).border_color(cx.theme().drag_border))
                        .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                            this.drop_files(id, paths.paths().to_vec(), window, cx)
                        }))
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(move |this, _, window, cx| {
                                let _ = this.workspace.update(cx, |ws, cx| ws.open_beside(id, window, cx));
                            }),
                        )
                        // The menu opened from the keyboard, under its row.
                        .when_some(self.key_menu.as_ref().filter(|(m, _, _)| *m == id).map(|(_, menu, _)| menu.clone()), |el, menu| {
                            el.child(div().absolute().left_2().top_full().child(deferred(anchored().snap_to_window().child(menu)).with_priority(1)))
                        })
                        .context_menu(move |menu, _, cx| thread_menu::build(menu, &app, &menu_thread, project_path.clone(), cx));
                    let row = if compact {
                        base.text_sm()
                            .when(!open, |el| el.text_color(theme.muted_foreground))
                            .child(ui::Monogram::new(mark_name, mark_seed))
                            .child(title_el)
                            .child(trailing)
                    } else {
                        let (status, status_color) = status_line(thread, state, &theme, now);
                        let live = state.live.get(&id);
                        let pr = thread.links.iter().find(|l| l.kind == LinkKind::PullRequest).map(|l| l.key.clone());
                        let issues: Vec<String> = thread.links.iter().filter(|l| l.kind == LinkKind::Issue).map(|l| l.key.clone()).collect();
                        let tags = state.threads_state.tags(id).to_vec();
                        let terminal_agents = live.map_or(0, |l| l.terminals.len());
                        let background = live.map_or(0, |l| l.background);
                        let mark = |icon: Lucide, text: Option<String>| {
                            h_flex()
                                .flex_none()
                                .gap_0p5()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(icon).xsmall())
                                .children(text)
                                .into_any_element()
                        };
                        // A mark with its name, or only its icon and the
                        // name in a tooltip (the compact form).
                        let named = |icon: Lucide, name: String, compact: bool, key: &'static str| {
                            if compact {
                                div()
                                    .id((key, id.0))
                                    .flex_none()
                                    .text_color(theme.muted_foreground)
                                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx))
                                    .child(Icon::new(icon).xsmall())
                                    .into_any_element()
                            } else {
                                h_flex()
                                    .min_w_0()
                                    .flex_shrink(1.)
                                    .gap_0p5()
                                    .text_color(theme.muted_foreground)
                                    .child(Icon::new(icon).xsmall().flex_none())
                                    .child(div().min_w_0().truncate().child(name))
                                    .into_any_element()
                            }
                        };
                        let host = self.app.read(cx).active_entry().label();
                        let mut title_el = Some(title_el);
                        let mut trailing = Some(trailing.into_any_element());
                        let lines = layout.visible_lines(project_line);
                        let has_time = lines.iter().flatten().any(|t| t.item == RowItem::Time);
                        let mut drawn = Vec::with_capacity(lines.len());
                        for line in lines {
                            let has_title = line.iter().any(|t| t.item == RowItem::Title);
                            // Every line keeps its height when what it holds
                            // is empty (an idle thread's status), so titles
                            // sit at the same place on every card.
                            let mut row_line = h_flex().gap_1p5().min_w_0().flex_none();
                            row_line = if has_title {
                                row_line.min_h(rems(CARD_LINE))
                            } else {
                                row_line.h(rems(CARD_LINE)).text_xs().text_color(theme.muted_foreground)
                            };
                            for token in line {
                                let compact_form = token.form == Some(RowForm::Compact);
                                let el: Option<AnyElement> = match token.item {
                                    RowItem::Title => {
                                        let marks = h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_1p5()
                                            .children(title_el.take())
                                            .when(tiled, |el| el.child(Icon::new(Lucide::LayoutGrid).xsmall().text_color(theme.muted_foreground)))
                                            .when(has_draft, |el| {
                                                el.child(
                                                    div()
                                                        .id(("draft", id.0))
                                                        .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t!("sidebar.unsent_draft")).build(window, cx))
                                                        .child(Icon::new(Lucide::Pencil).xsmall().text_color(theme.muted_foreground)),
                                                )
                                            })
                                            .when(thread.pinned, |el| el.child(Icon::new(Lucide::Pin).xsmall().text_color(theme.muted_foreground)));
                                        Some(marks.into_any_element())
                                    }
                                    RowItem::ProjectIcon => Some(ui::Monogram::new(mark_name.clone(), mark_seed).small().into_any_element()),
                                    RowItem::ProjectName => {
                                        Some(div().min_w_0().flex_shrink(1.).truncate().text_xs().text_color(theme.muted_foreground).child(mark_name.clone()).into_any_element())
                                    }
                                    RowItem::Host => Some(named(Lucide::Monitor, host.clone(), compact_form, "row-host")),
                                    RowItem::Branch => thread.workspace.branch.clone().map(|branch| {
                                        let icon = if thread.workspace.worktree.is_some() { Lucide::FolderTree } else { Lucide::GitBranch };
                                        named(icon, branch, compact_form, "row-branch")
                                    }),
                                    RowItem::Terminals => (terminal_agents > 0).then(|| mark(Lucide::SquareTerminal, None)),
                                    RowItem::PullRequest => pr.clone().map(|key| mark(Lucide::GitPullRequest, Some(key))),
                                    RowItem::Issues => (!issues.is_empty()).then(|| {
                                        let text = if issues.len() == 1 { issues[0].clone() } else { issues.len().to_string() };
                                        mark(Lucide::CircleDot, Some(text))
                                    }),
                                    RowItem::Provider => Some(
                                        h_flex().flex_none().size_4().justify_center().child(ui::provider_icon(thread.config.provider, cx).xsmall()).into_any_element(),
                                    ),
                                    RowItem::Subagents => (background > 0).then(|| mark(Lucide::Bot, Some(background.to_string()))),
                                    RowItem::Time => trailing.take(),
                                    RowItem::Status => Some(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_1p5()
                                            .text_xs()
                                            .child(div().flex_1().min_w_0().truncate().text_color(status_color).child(status.clone()))
                                            .when(thread.woke, |el| {
                                                el.child(
                                                    div()
                                                        .flex_none()
                                                        .px_1()
                                                        .rounded(theme.radius * 0.5)
                                                        .bg(theme.primary.opacity(0.15))
                                                        .text_color(theme.primary)
                                                        .child(t!("sidebar.status.woken")),
                                                )
                                            })
                                            .into_any_element(),
                                    ),
                                    RowItem::Tags => (!tags.is_empty()).then(|| {
                                        h_flex()
                                            .flex_none()
                                            .gap_1()
                                            .text_color(theme.muted_foreground)
                                            .children(tags.iter().take(2).map(|tag| format!("#{tag}")))
                                            .into_any_element()
                                    }),
                                    // The title already takes the line's free width;
                                    // a spacer beside it would halve the title.
                                    RowItem::Spacer if has_title => None,
                                    RowItem::Spacer => Some(div().flex_1().into_any_element()),
                                };
                                row_line = row_line.children(el);
                            }
                            if has_title {
                                // Hidden time: the quick action still shows on hover.
                                if !has_time && let Some(trailing) = trailing.take() {
                                    row_line = row_line.child(trailing);
                                }
                                row_line = row_line.child(StatusGlyph::new(("glyph", id.0), thread, state));
                            }
                            drawn.push(row_line);
                        }
                        base.py(rems(CARD_PAD)).items_start().child(v_flex().flex_1().min_w_0().gap_1().children(drawn))
                    };
                    let row = row.into_any_element();
                    if compact || self.drag.is_some() || self.sweep.is_some() {
                        row
                    } else {
                        let this = cx.weak_entity();
                        HoverCard::new(("peek", id.0))
                            .anchor(Anchor::LeftCenter)
                            .open_delay(Duration::from_millis(550))
                            .close_delay(Duration::from_millis(200))
                            .trigger_style(StyleRefinement::default().w_full())
                            .trigger(row)
                            .on_open_change(move |open, window, cx| {
                                let open = *open;
                                let _ = this.update(cx, |this, cx| this.peek(id, open, window, cx));
                            })
                            .content({
                                let this = cx.weak_entity();
                                move |_, _, cx| match this.upgrade() {
                                    Some(sidebar) => sidebar.read(cx).render_peek(id, cx),
                                    None => div().into_any_element(),
                                }
                            })
                            .into_any_element()
                    }
                }
            };
            // Where a dragged thread would land: a line between rows, with
            // what the drop does.
            let target = self.drag.as_ref().and_then(|d| d.target.as_ref());
            let line_here = target.filter(|t| t.slot == ix || (t.slot == ix + 1 && ix + 1 == self.entries.len()));
            let slot = div()
                .px_2()
                .when(card, |el| el.py(rems(CARD_GAP / 2.)))
                .child(el)
                .when_some(line_here, |el, target| {
                    let at_end = target.slot != ix;
                    let line = div()
                        .absolute()
                        .left_2()
                        .right_2()
                        .h(px(2.))
                        .rounded_full()
                        .bg(theme.primary)
                        .map(|l| if at_end { l.bottom(px(-1.)) } else { l.top(px(-1.)) });
                    el.relative().child(line).when_some(target.verb, |el, verb| {
                        let badge = h_flex()
                            .absolute()
                            .right_3()
                            .map(|b| if at_end { b.bottom(px(-10.)) } else { b.top(px(-10.)) })
                            .h_5()
                            .px_1p5()
                            .gap_1()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(theme.primary.opacity(0.4))
                            .bg(theme.popover)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                            .child(Icon::new(verb.icon()).xsmall())
                            .child(verb.label());
                        el.child(badge)
                    })
                });
            out.push(match self.moves.get(&key).copied().filter(|m| m.at.elapsed() < MOVE_DURATION) {
                // With motion reduced, `animate` draws the row where it is.
                Some(mv) => {
                    let id = ElementId::NamedInteger("moved".into(), row_key_hash(key) ^ ((mv.generation as u64) << 56));
                    ui::animate(
                        slot.relative(),
                        id,
                        Animation::new(MOVE_DURATION).with_easing(ease_out_quint()),
                        1.,
                        move |el, t| el.top(rems(mv.from * (1.0 - t))).when(mv.arrived, |el| el.opacity(t)),
                        cx,
                    )
                }
                None => slot.into_any_element(),
            });
        }
        out
    }
}

/// The peek's facts about a thread: its model, branch and worktree (with
/// its size on disk, once measured), its ports, pull requests and issues,
/// agents in its terminals and in the background, and the last error
/// (marked `true`).
fn peek_details(thread: &Thread, state: &orbit_net::state::ClientState, worktree_bytes: Option<u64>) -> Vec<(Lucide, String, bool)> {
    let mut out = vec![(Lucide::Sparkle, ui::model_label(&thread.config, &state.providers), false)];
    let size = worktree_bytes.map(|b| format!(" · {}", crate::format::bytes(b))).unwrap_or_default();
    if let Some(branch) = &thread.workspace.branch {
        let project = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p));
        let line = match (&thread.workspace.worktree, project) {
            (Some(path), _) => format!("{branch} · worktree {}{size}", short_path(path)),
            (None, Some(_)) => format!("{branch} · project folder"),
            (None, None) => branch.clone(),
        };
        out.push((Lucide::GitBranch, line, false));
    } else if let Some(path) = &thread.workspace.worktree {
        out.push((Lucide::FolderTree, format!("{}{size}", short_path(path)), false));
    }
    if let Some(port) = thread.workspace.port_base {
        out.push((Lucide::Plug, format!("Port {port}"), false));
    }
    for link in &thread.links {
        let icon = match link.kind {
            LinkKind::PullRequest => Lucide::GitPullRequest,
            LinkKind::Issue => Lucide::CircleDot,
        };
        let text = if link.title.is_empty() { link.key.clone() } else { format!("{} {}", link.key, link.title) };
        out.push((icon, text, false));
    }
    if let Some(live) = state.live.get(&thread.id) {
        out.extend(live.terminals.iter().map(|a| (Lucide::SquareTerminal, orbit_proto::agent_line(a), false)));
        if live.background > 0 {
            let n = live.background;
            out.push((Lucide::Bot, format!("{n} background agent{} at work", if n == 1 { "" } else { "s" }), false));
        }
    }
    if let ThreadStatus::Failed { message } = &thread.status {
        out.push((Lucide::OctagonAlert, format!("Last error: {}", crate::inbox::clip(message, 160)), true));
    }
    out
}

/// A folder for a one-line hint: under the home folder as `~/…`, and only
/// its last three parts when deeper.
fn short_path(path: &str) -> String {
    let home = std::env::var("HOME").ok().filter(|h| !h.is_empty());
    let path = match home.as_deref().and_then(|h| path.strip_prefix(h)) {
        Some(rest) => format!("~{rest}"),
        None => path.to_owned(),
    };
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() > 4 { format!("…/{}", parts[parts.len() - 3..].join("/")) } else { path }
}

/// The last `lines` lines of `text`, at most `max` characters.
fn tail(text: &str, lines: usize, max: usize) -> String {
    let all: Vec<&str> = text.trim().lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = all[all.len().saturating_sub(lines)..].join("\n");
    match tail.char_indices().rev().nth(max) {
        Some((at, _)) => format!("…{}", &tail[at..]),
        None => tail,
    }
}

impl Sidebar {
    /// The project filter's list: every active project (and threads with
    /// none), checked when shown; an empty choice shows them all.
    fn render_project_filter(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let state = self.app.read(cx).state();
        let shown = prefs::get(cx).sidebar_projects.clone();
        let query = self.filter_search.read(cx).value().trim().to_owned();
        let mut options: Vec<(u64, String)> = state.active_projects().map(|p| (p.id.0, p.name.clone())).collect();
        if state.threads.values().any(|t| t.project.is_none() && !t.side) {
            options.push((0, t!("sidebar.no_project").into()));
        }
        let options: Vec<(u64, String)> = if query.is_empty() {
            options
        } else {
            orbit_core::fuzzy::top(options.into_iter().filter_map(|(id, name)| orbit_core::fuzzy::score(&query, &name).map(|s| (s, (id, name)))), 100)
        };
        let all: Vec<u64> = state.active_projects().map(|p| p.id.0).collect();
        v_flex()
            .w(rems(16.))
            .gap_1()
            .child(Input::new(&self.filter_search).small().prefix(Icon::new(IconName::Search).xsmall().text_color(theme.muted_foreground)))
            .child(
                v_flex().max_h(rems(18.)).id("project-filter-list").overflow_y_scroll().py_1().gap_0p5().children(options.into_iter().map(
                    |(id, name)| {
                        let checked = shown.is_empty() || shown.contains(&id);
                        let all = all.clone();
                        Checkbox::new(("filter-project", id)).checked(checked).label(name).on_click(move |on: &bool, _, cx| {
                            let on = *on;
                            let all = all.clone();
                            prefs::update(cx, move |p| {
                                // From "all", unchecking one keeps the rest.
                                if p.sidebar_projects.is_empty() {
                                    p.sidebar_projects = all.iter().copied().chain(std::iter::once(0)).collect();
                                }
                                p.sidebar_projects.retain(|x| *x != id);
                                if on {
                                    p.sidebar_projects.push(id);
                                }
                                // Everything checked is the same as no filter.
                                if all.iter().all(|x| p.sidebar_projects.contains(x)) && p.sidebar_projects.contains(&0) {
                                    p.sidebar_projects.clear();
                                }
                                p.sidebar_projects.sort_unstable();
                            });
                        })
                    },
                )),
            )
            .child(
                h_flex()
                    .pt_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .justify_between()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if shown.is_empty() { t!("sidebar.all_projects").to_owned() } else { tn!("sidebar.projects_shown", shown.len()) })
                    .child(
                        Button::new("filter-all")
                            .ghost()
                            .xsmall()
                            .label(t!("sidebar.show_all"))
                            .disabled(shown.is_empty())
                            .on_click(|_, _, cx| prefs::update(cx, |p| p.sidebar_projects.clear())),
                    ),
            )
            .into_any_element()
    }
}

/// Starts a thread in a given project (from a project row or the palette).
#[derive(Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = orbit, no_json)]
pub struct NewThreadIn {
    pub project: u64,
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A drag let go outside the list (or cancelled) leaves nothing behind.
        if (self.drag.is_some() || self.sweep.is_some()) && !cx.has_active_drag() {
            self.end_drag(cx);
        }
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let waiting = crate::inbox::InboxView::waiting(state);
        let current = self.current(cx);
        let has_projects = !state.projects.is_empty();
        // Another computer not reached yet: nothing to add projects to.
        let unreached = crate::hosts::panel::shows(&self.app, cx);
        // Destinations are tab stops like the rows below them (Enter or
        // Space opens one), selected by their own fill.
        let this = cx.weak_entity();
        let (inbox_focus, fleet_focus) = (ui::row_focus("nav-inbox", window, cx), ui::row_focus("nav-fleet", window, cx));
        let nav_item = |id: &'static str, handle: FocusHandle, icon: Icon, label: &'static str, route: Route, badge: Option<usize>, action: &dyn Action| {
            let action = action.boxed_clone();
            let selected = current.as_ref() == Some(&route);
            let open = {
                let (this, route) = (this.clone(), route.clone());
                move |window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| this.navigate(route.clone(), window, cx));
                }
            };
            ui::focusable_row(h_flex().id(id), &handle, open, &theme)
                .h_8()
                .px_2()
                .gap_2()
                .rounded(theme.radius)
                .text_sm()
                .cursor_default()
                .when(selected, |el| {
                    el.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground).font_weight(FontWeight::MEDIUM)
                })
                .when(!selected, |el| el.hover(|s| s.bg(crate::theme::sidebar_hover(&theme))))
                .on_click(cx.listener(move |this, _, window, cx| this.navigate(route.clone(), window, cx)))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(label).action(action.as_ref(), None).build(window, cx)
                })
                .child(icon.small().text_color(if selected { theme.sidebar_accent_foreground } else { theme.muted_foreground }))
                .child(div().flex_1().child(label))
                // A count, like the sections' counts: the Inbox's own
                // glyphs carry the color.
                .when_some(badge.filter(|n| *n > 0), |el, n| {
                    el.child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.sidebar_foreground).child(n.to_string()))
                })
        };
        let count = self.entries.len();
        let by_project = self.by_project;
        let selecting = !self.selection.ids.is_empty();
        let (can_back, can_forward) = self.workspace.upgrade().map_or((false, false), |ws| ws.read(cx).can_travel());
        let filtered = !prefs::get(cx).sidebar_projects.is_empty();
        let filter = {
            let this = cx.weak_entity();
            Popover::new("project-filter")
                .anchor(Anchor::TopLeft)
                .rounded(crate::theme::radius_float(cx))
                .trigger(
                    Button::new("project-filter-button")
                        .ghost()
                        .xsmall()
                        .icon(Lucide::ListFilter)
                        .selected(filtered)
                        .named_tooltip(if filtered { t!("sidebar.showing_some_projects") } else { t!("sidebar.show_only_some_projects") }),
                )
                .content(move |_, _, cx| match this.upgrade() {
                    Some(sidebar) => sidebar.read(cx).render_project_filter(cx),
                    None => div().into_any_element(),
                })
        };
        v_flex()
            .size_full()
            .key_context("Sidebar")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NextRow, window, cx| this.step_row(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousRow, window, cx| this.step_row(-1, window, cx)))
            .on_action(cx.listener(|this, _: &ShowRowMenu, window, cx| this.show_row_menu(window, cx)))
            // Escape cancels a drag or a sweep.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.cancel_drag(window, cx) {
                    cx.stop_propagation();
                }
            }))
            // F2 on a row renames it in place; elsewhere the shell's dialog.
            .on_action(cx.listener(|this, _: &RenameThread, window, cx| match this.focused_thread(window) {
                Some(id) => this.start_rename(id, window, cx),
                None => cx.propagate(),
            }))

            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            // A folder dropped here becomes a project.
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().drop_target))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                crate::project::add_dropped_folders(&this.app, &this.workspace, paths.paths(), window, cx)
            }))
            // Back and forward, search, and the two commands that start
            // things beside it.
            .child(
                h_flex()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .gap_0p5()
                    .child(
                        Button::new("go-back")
                            .ghost()
                            .small()
                            .icon(Lucide::ArrowLeft)
                            .disabled(!can_back)
                            .named_tooltip_with_action(t!("sidebar.back"), &GoBack, None)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(GoBack), cx)),
                    )
                    .child(
                        Button::new("go-forward")
                            .ghost()
                            .small()
                            .icon(Lucide::ArrowRight)
                            .disabled(!can_forward)
                            .named_tooltip_with_action(t!("sidebar.forward"), &GoForward, None)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(GoForward), cx)),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search)
                                .small()
                                .prefix(Icon::new(IconName::Search).xsmall().text_color(theme.muted_foreground))
                                .cleanable(true),
                        ),
                    )
                    .child(
                        Button::new("palette")
                            .ghost()
                            .small()
                            .icon(Lucide::Command)
                            .named_tooltip_with_action(t!("sidebar.search_and_commands"), &OpenPalette, None)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenPalette), cx)),
                    )
                    .child(
                        Button::new("new-thread")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::SquarePen))
                            .named_tooltip_with_action(t!("sidebar.new_thread"), &NewThread, None)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewThread), cx)),
                    ),
            )
            .child(
                v_flex()
                    .px_2()
                    .gap_0p5()
                    .child(nav_item("nav-inbox", inbox_focus, Icon::new(IconName::Inbox), t!("sidebar.inbox"), Route::Inbox, Some(waiting), &GoInbox))
                    .child(nav_item("nav-fleet", fleet_focus, Icon::new(IconName::LayoutDashboard), t!("sidebar.fleet"), Route::Fleet, None, &GoFleet)),
            )
            .child(
                h_flex()
                    .px_2()
                    .pt_3()
                    .pb_1()
                    .child(ui::section_label(t!("sidebar.threads"), cx).px_2().pt_0().pb_0().flex_1())
                    .child(filter)
                    // A toggle that shows its state: pressed while grouped
                    // by project. (Searching files is not a thread command:
                    // it is in the palette, as Search project contents, and
                    // on its own shortcut.)
                    .child(
                        Button::new("group-toggle")
                            .ghost()
                            .xsmall()
                            .icon(Lucide::FolderTree)
                            .selected(by_project)
                            .named_tooltip(t!("sidebar.group_by_project"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.by_project = !this.by_project;
                                this.rebuild(cx);
                                this.save_layout(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("add-project")
                            .ghost()
                            .xsmall()
                            .icon(Lucide::FolderPlus)
                            .named_tooltip_with_action(t!("sidebar.add_project"), &AddProject, None)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(AddProject), cx)),
                    ),
            )
            .child(if count == 0 {
                v_flex()
                    .flex_1()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if !self.query.is_empty() {
                        t!("sidebar.empty.no_match")
                    } else if filtered {
                        t!("sidebar.empty.filtered")
                    } else if unreached {
                        t!("sidebar.empty.unreached")
                    } else if has_projects {
                        t!("sidebar.empty.no_threads")
                    } else {
                        t!("sidebar.empty.no_projects")
                    })
                    .when(!has_projects && !unreached, |el| {
                        el.child(
                            Button::new("add-first-project")
                                .small()
                                .outline()
                                .icon(Lucide::FolderPlus)
                                .label(t!("sidebar.add_project"))
                                .on_click(|_, window, cx| window.dispatch_action(Box::new(AddProject), cx)),
                        )
                    })
                    .into_any_element()
            } else {
                let rem = window.rem_size();
                let sizes: Rc<Vec<Size<Pixels>>> = Rc::new(self.entries.iter().map(|e| size(px(0.), rem * e.height())).collect());
                div()
                    .id("sidebar-list")
                    .flex_1()
                    .min_h_0()
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.set_hovered(*hovered, cx)))
                    .on_drop(cx.listener(|this, _: &crate::composer::DraggedThread, window, cx| this.drop_thread(window, cx)))
                    .on_drop(cx.listener(|this, _: &SweepDrag, window, cx| this.finish_sweep(window, cx)))
                    .child(
                        v_virtual_list(cx.entity(), "sidebar-entries", sizes, |this, range, window, cx| {
                            this.render_entries(range, window, cx)
                        })
                        .track_scroll(&self.scroll)
                        .size_full(),
                    )
                    .into_any_element()
            })
            .when(selecting, |el| el.child(self.render_selection_bar(cx)))
            // The live map on the rows' outer edge, its words on their text.
            .child(div().px_2().py_1p5().border_t_1().border_color(theme.sidebar_border).child(self.constellation.clone()))
            .child(
                h_flex()
                    .h_10()
                    .px_2()
                    .gap_1()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(crate::hosts::switcher::footer(&self.app, cx))
                    .child(div().flex_1())
                    .child(
                        Button::new("shortcuts")
                            .ghost()
                            .small()
                            .icon(Lucide::Keyboard)
                            .named_tooltip_with_action(t!("sidebar.keyboard_shortcuts"), &ShowShortcuts, None)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowShortcuts), cx)),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .small()
                            .icon(IconName::Settings)
                            .named_tooltip_with_action(t!("sidebar.settings"), &OpenSettings, None)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx)),
                    ),
            )
    }
}

/// Whether an engine failure message already opens with the failure
/// ("Failed to authenticate…", "Couldn’t start…").
fn says_failed(message: &str) -> bool {
    let lower = message.trim_start().to_lowercase();
    ["failed", "couldn’t", "couldn't", "could not"].iter().any(|w| lower.starts_with(w))
}

#[cfg(test)]
mod tests {
    use super::{Selection, search_score, tail, working_time};
    use orbit_proto::{LinkKind, Thread, ThreadId, ThreadLink, Workspace};

    #[test]
    fn search_finds_threads_by_title_branch_links_and_project() {
        let thread = Thread {
            title: "Add Playwright tests".into(),
            workspace: Workspace { branch: Some("orbit/checkout-tests".into()), ..Default::default() },
            links: vec![ThreadLink { kind: LinkKind::PullRequest, key: "#482".into(), title: "Checkout e2e".into(), ..Default::default() }],
            ..Default::default()
        };
        let score = |q: &str| search_score(q, &thread, Some("storefront-web"));
        assert!(score("plwrt").is_some(), "fuzzy on the title");
        assert!(score("checkout-tests").is_some(), "the branch");
        assert!(score("#482").is_some(), "the pull request");
        assert!(score("storefront playwright").is_some(), "terms across fields");
        assert!(score("billing").is_none());
        assert!(score("playwright") > score("storefront"), "a title match counts most");
    }

    #[test]
    fn working_time_ticks_in_seconds_then_minutes() {
        assert_eq!(working_time(12_400), "12s");
        assert_eq!(working_time(245_000), "4m 05s");
        assert_eq!(working_time(3_720_000), "1h 02m");
    }

    #[test]
    fn shift_click_selects_a_range_from_the_anchor() {
        let ids: Vec<ThreadId> = (0..6).map(|_| ThreadId::new()).collect();
        let mut sel = Selection::default();
        // No anchor yet: the range starts at the open thread.
        sel.select_range(&ids, Some(ids[1]), ids[3]);
        assert_eq!(sel.ids, ids[1..=3].to_vec());
        // Upward from the same anchor.
        sel.select_range(&ids, Some(ids[5]), ids[0]);
        assert_eq!(sel.ids, ids[0..=1].to_vec());
    }

    #[test]
    fn deselecting_the_anchor_moves_it_to_a_selected_row() {
        let ids: Vec<ThreadId> = (0..5).map(|_| ThreadId::new()).collect();
        let mut sel = Selection::default();
        sel.toggle(&ids, ids[1]);
        sel.toggle(&ids, ids[3]);
        assert_eq!(sel.anchor, Some(ids[3]));
        sel.toggle(&ids, ids[3]);
        assert_eq!(sel.anchor, Some(ids[1]), "T3's bug left the anchor on the unselected row");
        sel.select_range(&ids, None, ids[2]);
        assert_eq!(sel.ids, ids[1..=2].to_vec());
    }

    fn row(id: ThreadId) -> super::Entry {
        super::Entry::Thread { id, compact: false, project: true, lines: 3, tall: false }
    }

    fn header(section: super::Section) -> super::Entry {
        super::Entry::Section { section, count: 0, open: true }
    }

    #[test]
    fn a_drop_lands_in_the_section_above_it_in_its_new_place() {
        use super::{Section, drop_plan};
        let ids: Vec<ThreadId> = (0..4).map(|_| ThreadId::new()).collect();
        // Pinned: a, b · Recent: c, d
        let entries = vec![header(Section::Pinned), row(ids[0]), row(ids[1]), header(Section::Recent), row(ids[2]), row(ids[3])];
        // d to the top of Pinned (before a).
        assert_eq!(drop_plan(&entries, ids[3], 1), Some((Section::Pinned, vec![ids[3], ids[0], ids[1]])));
        // a below b: still Pinned, now second.
        assert_eq!(drop_plan(&entries, ids[0], 3), Some((Section::Pinned, vec![ids[1], ids[0]])));
        // a to the end of the list: last in Recent.
        assert_eq!(drop_plan(&entries, ids[0], 6), Some((Section::Recent, vec![ids[2], ids[3], ids[0]])));
        // Onto the Recent header's slot (right after it): first in Recent.
        assert_eq!(drop_plan(&entries, ids[1], 4), Some((Section::Recent, vec![ids[1], ids[2], ids[3]])));
        // Above every header: nowhere.
        assert_eq!(drop_plan(&entries, ids[2], 0), None);
        // An empty section shown while dragging takes it alone.
        let entries = vec![header(Section::Recent), row(ids[2]), header(Section::Settled)];
        assert_eq!(drop_plan(&entries, ids[2], 3), Some((Section::Settled, vec![ids[2]])));
    }

    #[test]
    fn crossing_sections_names_its_verb_and_patch() {
        use super::{DropVerb, Section};
        let pinned_settled = Thread { pinned: true, settled_ms: Some(1), ..Default::default() };
        assert_eq!(DropVerb::of(&pinned_settled, Section::Recent), Some(DropVerb::Unpin));
        let patch = DropVerb::patch(&pinned_settled, Section::Recent);
        assert_eq!((patch.pinned, patch.settled), (Some(false), Some(false)), "out of Settled and unpinned in one change");
        let snoozed = Thread { snoozed_until: Some(9), ..Default::default() };
        assert_eq!(DropVerb::of(&snoozed, Section::Recent), Some(DropVerb::Wake));
        assert_eq!(DropVerb::of(&snoozed, Section::Pinned), Some(DropVerb::Pin));
        assert_eq!(DropVerb::patch(&snoozed, Section::Pinned).snooze_until, Some(None), "pinning wakes it");
        let settled = Thread { settled_ms: Some(1), ..Default::default() };
        assert_eq!(DropVerb::of(&settled, Section::Recent), Some(DropVerb::BringBack));
        assert_eq!(DropVerb::of(&Thread::default(), Section::Settled), Some(DropVerb::Settle));
        assert_eq!(DropVerb::of(&Thread::default(), Section::Recent), None, "only its place changes");
        assert!(DropVerb::Settle.is_triage() && !DropVerb::Pin.is_triage() && !DropVerb::Unpin.is_triage());
    }

    #[test]
    fn a_sweep_covers_the_rows_its_action_applies_to_in_either_direction() {
        use super::sweep_rows;
        let ids: Vec<ThreadId> = (0..5).map(|_| ThreadId::new()).collect();
        let skip = ids[2];
        assert_eq!(sweep_rows(&ids, ids[1], ids[3], |t| t != skip), vec![ids[1], ids[3]]);
        assert_eq!(sweep_rows(&ids, ids[4], ids[3], |_| true), vec![ids[3], ids[4]], "upwards too");
        assert!(sweep_rows(&ids, ids[0], ThreadId::new(), |_| true).is_empty());
        let action = super::SweepAction::Wake;
        assert!(action.applies(&Thread { snoozed_until: Some(1), ..Default::default() }));
        assert!(!action.applies(&Thread::default()));
    }

    #[test]
    fn with_the_working_section_off_working_threads_stay_in_recent() {
        use super::Section;
        let working = Thread { status: orbit_proto::ThreadStatus::Running, ..Default::default() };
        assert_eq!(Section::of_thread(&working, true), Section::Working);
        assert_eq!(Section::of_thread(&working, false), Section::Recent);
    }

    #[test]
    fn arranged_by_hand_new_threads_come_first_and_returns_order_recent() {
        use orbit_proto::{ThreadSort, ThreadsState};
        let (a, b, c) = (ThreadId(1), ThreadId(2), ThreadId(3));
        let lifecycle = ThreadsState { active_order: vec![b, a], ..Default::default() };
        let thread = |id, created_ms| Thread { id, created_ms, ..Default::default() };
        let mut threads = [thread(a, 10), thread(b, 20), thread(c, 5)];
        threads.sort_by_key(|t| super::thread_sort_key(t, ThreadSort::Manual, &lifecycle));
        assert_eq!(threads.iter().map(|t| t.id).collect::<Vec<_>>(), vec![c, b, a], "unarranged first, then as arranged");
        let mut lifecycle = ThreadsState::default();
        lifecycle.note_return(a, 50);
        assert_eq!(super::returned_at(&thread(a, 10), &lifecycle), 50);
        assert_eq!(super::returned_at(&thread(b, 20), &lifecycle), 20, "never back: when it was made");
        // Two lines: 4px padding above and below, 2 × 20px, a 4px gap, and
        // 8px to the next card; a wrapping title adds a line.
        assert_eq!(super::card_height(2, false), 3.75);
        assert_eq!(super::card_height(2, true), 5.25);
        assert_eq!(super::card_height(3, false), 5.25);
    }

    #[test]
    fn peeks_show_the_end_of_a_reply() {
        assert_eq!(tail("a\n\nb\nc\nd", 2, 100), "c\nd");
        assert_eq!(tail("abcdef", 1, 3), "…cdef");
    }

    #[test]
    fn peeks_name_a_worktrees_size_once_measured_and_every_threads_port() {
        let state = orbit_net::state::ClientState::default();
        let thread = Thread {
            workspace: Workspace { branch: Some("orbit/x".into()), worktree: Some("/w/x".into()), port_base: Some(41_010) },
            ..Default::default()
        };
        let texts = |bytes| super::peek_details(&thread, &state, bytes).into_iter().map(|(_, t, _)| t).collect::<Vec<_>>();
        assert!(texts(None).contains(&"orbit/x · worktree /w/x".to_owned()), "{:?}", texts(None));
        assert!(texts(Some(2_500_000)).contains(&"orbit/x · worktree /w/x · 2.5 MB".to_owned()), "{:?}", texts(Some(2_500_000)));
        assert!(texts(None).contains(&"Port 41010".to_owned()));
        // A thread in the project's checkout has its own ports too.
        let local = Thread { workspace: Workspace { port_base: Some(41_020), ..Default::default() }, ..Default::default() };
        assert!(super::peek_details(&local, &state, None).iter().any(|(_, t, _)| t == "Port 41020"));
    }

    #[test]
    fn a_failure_that_names_itself_is_not_prefixed_again() {
        assert!(super::says_failed("Failed to authenticate: OAuth token revoked."));
        assert!(super::says_failed("Couldn’t start Codex"));
        assert!(!super::says_failed("The agent exited unexpectedly: out of memory"));
    }
}
