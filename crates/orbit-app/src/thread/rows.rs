//! Timeline rows: how a thread is laid out, and how each row reads.
//!
//! Layout ([`build`]) is pure and tested:
//! * items are read turn by turn, so a message that waited in the queue
//!   appears after the turn it waited for, not in the middle of it;
//! * a finished turn folds its work (thinking, steps, notes in between)
//!   behind one line, and its answer is always visible: folding never hides
//!   the reply, only the way there;
//! * a retried turn keeps its earlier attempts, folded under "Attempt 1
//!   failed", with the message shown once;
//! * your own steering messages are never folded away;
//! * a thread that spans days gets a divider at each new day.
//!
//! Rendering:
//! * your messages sit in a quiet bubble at the trailing edge; long ones
//!   collapse;
//! * replies are full-width Markdown with copy, reply, fork and the time;
//! * consecutive tool calls form a work log; a subagent gets its own card
//!   with its live progress;
//! * a request is a card with the exact command or change and buttons that
//!   name the result.

use std::collections::{HashMap, HashSet};
use std::ops::Range;


use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use super::find::Part;
use crate::prefs::ToolVisibility;
use crate::assets::Lucide;
use crate::format;
use crate::ui::NamedTooltip as _;

/// A message longer than this many lines (as wrapped in the bubble, about
/// `WRAP_CHARS` to a line) is clipped to `CLIPPED_HEIGHT`, about 176px,
/// until opened.
const CLIPPED_LINES: usize = 8;
const WRAP_CHARS: usize = 90;
const CLIPPED_HEIGHT: Rems = Rems(11.);

/// A code line longer than this many characters may not fit the reading
/// column: below it, a code block offers no wrap toggle.
const WRAP_MATTERS: usize = 60;

/// Tool output shown inline: the end of it. The inspector has all of it.
const INLINE_LINES: usize = 60;
const INLINE_BYTES: usize = 6 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// A day divider, when the thread spans more than one day. Holds a time
    /// in that day.
    Day(u64),
    User(ItemId),
    Assistant(ItemId),
    Reasoning(ItemId),
    /// Consecutive tool calls. Work inside an opened fold (`nested`) shows
    /// its steps without a header of its own: the fold is the header.
    Work { items: Vec<ItemId>, nested: bool },
    /// A subagent the agent started.
    Task(ItemId),
    Plan(ItemId),
    Request(ItemId),
    Notice(ItemId),
    TurnEnd(ItemId),
    Fold(Fold),
    /// The live "working" line at the end while a turn runs.
    Working,
    /// At the head, while earlier turns are still on the host: drawn, it
    /// pages them in (`history.rs`).
    Earlier,
    /// A turning point (new session, fork, compaction), as a divider.
    Lifecycle(ItemId),
    /// A finished turn that said nothing: "(empty response)". Holds the
    /// turn's end, which follows it.
    EmptyReply(ItemId),
    /// Where activity since the reader's last visit starts; holds that
    /// visit's time.
    NewSince(u64),
    /// At the head of the whole thread: when it was created.
    Created(u64),
    /// A message, files or a page the agent sent with Orbit's tools.
    Delivery(ItemId),
}

/// A run of rows shown as one line until the reader opens it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fold {
    pub kind: FoldKind,
    /// The first item inside; the fold's identity.
    pub key: ItemId,
    pub open: bool,
    pub items: Vec<ItemId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoldKind {
    /// A finished turn's work before its answer.
    Work,
    /// An attempt that a retry replaced (1-based).
    Attempt(u32),
}

impl Row {
    /// The items this row shows; updates to them remeasure the row.
    pub fn items(&self) -> Vec<ItemId> {
        match self {
            Row::Work { items, .. } => items.clone(),
            Row::Fold(fold) => fold.items.clone(),
            Row::Day(_) | Row::Working | Row::Earlier | Row::EmptyReply(_) | Row::NewSince(_) | Row::Created(_) => Vec::new(),
            Row::User(id)
            | Row::Assistant(id)
            | Row::Reasoning(id)
            | Row::Task(id)
            | Row::Plan(id)
            | Row::Request(id)
            | Row::Notice(id)
            | Row::TurnEnd(id)
            | Row::Lifecycle(id)
            | Row::Delivery(id) => vec![*id],
        }
    }
}

/// The rows of a timeline and where folded items went.
#[derive(Default, Debug)]
pub struct Layout {
    pub rows: Vec<Row>,
    /// Items inside a closed fold → the fold's key.
    pub folded: HashMap<ItemId, ItemId>,
}

/// Whether an item gets a row at all.
fn shown(item: &Item) -> bool {
    if item.status == ItemStatus::Queued {
        return false; // shown above the composer instead
    }
    match &item.body {
        ItemBody::Assistant { text } => !text.is_empty() || item.status == ItemStatus::Streaming,
        ItemBody::Reasoning { text } => !text.trim().is_empty() || item.status == ItemStatus::Streaming,
        // Questions and plan approvals are shown as request cards.
        ItemBody::Tool(call) => !matches!(call.name.as_str(), "AskUserQuestion" | "ExitPlanMode"),
        // A badge on the message it sent instead (`steer_badges`).
        ItemBody::Lifecycle(Lifecycle::FromQueue) => false,
        _ => true,
    }
}

/// What the layout leaves out or marks besides the items themselves.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// How much of the agent's work shows (Settings › Chat).
    pub tools: ToolVisibility,
    /// Items drawn as part of another row rather than on their own (a
    /// bot's "Sent via" notice, shown as its message's author).
    pub absorbed: HashSet<ItemId>,
    /// The reader's last visit and when this one began (Unix ms): a
    /// divider marks where what happened in between starts.
    pub watermark: Option<(u64, u64)>,
}

/// Whether a step ended well: done, and with no failing exit code.
fn succeeded(item: &Item) -> bool {
    match &item.body {
        ItemBody::Tool(call) => item.status == ItemStatus::Done && call.exit_code.is_none_or(|c| c == 0),
        _ => false,
    }
}

/// The items Settings › Chat › Tool calls leaves in. Zen keeps your
/// messages, each turn's last reply, and what needs you or went wrong.
fn visible<'a>(ordered: Vec<&'a Item>, opts: &Options) -> Vec<&'a Item> {
    let tools = opts.tools;
    let last_reply: HashSet<ItemId> = if tools == ToolVisibility::Zen {
        let mut last: HashMap<u32, ItemId> = HashMap::new();
        for item in &ordered {
            if matches!(item.body, ItemBody::Assistant { .. }) {
                last.insert(item.turn, item.id);
            }
        }
        last.into_values().collect()
    } else {
        HashSet::new()
    };
    ordered
        .into_iter()
        .filter(|item| !opts.absorbed.contains(&item.id))
        .filter(|item| match (&item.body, tools) {
            (_, ToolVisibility::ShowAll) => true,
            (ItemBody::Tool(call), ToolVisibility::HideSuccessful) => call.kind == ToolKind::Task || !succeeded(item),
            (ItemBody::Tool(call), ToolVisibility::HideAll) => call.kind == ToolKind::Task,
            (ItemBody::Tool(_) | ItemBody::Reasoning { .. } | ItemBody::Plan { .. }, ToolVisibility::Zen) => false,
            (ItemBody::Assistant { .. }, ToolVisibility::Zen) => last_reply.contains(&item.id),
            _ => true,
        })
        .collect()
}

/// The items in reading order: turn by turn, each turn in arrival order.
pub fn display_order(items: &[Item]) -> Vec<&Item> {
    let mut ordered: Vec<&Item> = items.iter().filter(|i| shown(i)).collect();
    ordered.sort_by_key(|i| i.turn); // stable: arrival order within a turn
    ordered
}

/// Drops a notice that says exactly what the one right before it said (two
/// restarts in a row each report the same cut-off turn): one line says it.
fn without_repeats(ordered: Vec<&Item>) -> Vec<&Item> {
    let mut out: Vec<&Item> = Vec::with_capacity(ordered.len());
    for item in ordered {
        if let (ItemBody::Notice { level, text }, Some(prev)) = (&item.body, out.last())
            && matches!(&prev.body, ItemBody::Notice { level: l, text: t } if l == level && t == text)
        {
            continue;
        }
        out.push(item);
    }
    out
}

fn is_message(item: &Item, steer: bool) -> bool {
    matches!(&item.body, ItemBody::User(m) if m.steer == steer)
}

/// Lays out the timeline. `open` holds the keys of folds the reader opened;
/// `day` gives the local calendar day of a Unix time.
#[cfg(test)]
pub fn build(items: &[Item], busy: bool, open: &HashSet<ItemId>, day: impl Fn(u64) -> i32) -> Layout {
    build_with(items, busy, open, day, &Options::default())
}

/// [`build`] with what Settings and the reader's visits change.
pub fn build_with(items: &[Item], busy: bool, open: &HashSet<ItemId>, day: impl Fn(u64) -> i32, opts: &Options) -> Layout {
    let ordered = without_repeats(visible(display_order(items), opts));
    let turns: Vec<&[&Item]> = ordered.chunk_by(|a, b| a.turn == b.turn).collect();
    let days: Vec<i32> = turns.iter().map(|t| day(t[0].id.created_ms())).collect();
    let several_days = days.windows(2).any(|w| w[0] != w[1]);
    let mut layout = Layout { rows: Vec::with_capacity(ordered.len() + 4), folded: HashMap::new() };
    for (ix, turn) in turns.iter().enumerate() {
        if several_days && (ix == 0 || days[ix] != days[ix - 1]) {
            layout.rows.push(Row::Day(turn[0].id.created_ms()));
        }
        let live = busy && ix + 1 == turns.len();
        layout_turn(turn, live, open, &mut layout);
    }
    if busy {
        layout.rows.push(Row::Working);
    }
    if let Some((last, opened)) = opts.watermark {
        mark_new(&mut layout.rows, items, last, opened);
    }
    layout
}

/// Puts a "New" divider before the first row with something that happened
/// between the reader's last visit and this one; none when that is the
/// first row (all of it is new) or nothing is.
fn mark_new(rows: &mut Vec<Row>, items: &[Item], last: u64, opened: u64) {
    let created: HashMap<ItemId, u64> = items.iter().map(|i| (i.id, i.id.created_ms())).collect();
    let fresh = |id: &ItemId| created.get(id).is_some_and(|ms| *ms > last && *ms <= opened);
    let Some(at) = rows.iter().position(|row| row.items().iter().any(fresh)) else { return };
    let before = rows[..at].iter().any(|r| !matches!(r, Row::Day(_) | Row::Earlier | Row::Created(_)));
    if before {
        rows.insert(at, Row::NewSince(last));
    }
}

fn layout_turn(items: &[&Item], live: bool, open: &HashSet<ItemId>, out: &mut Layout) {
    // The message that opened the turn leads it, once, above every attempt.
    let rest = match items.first() {
        Some(first) if is_message(first, false) => {
            out.rows.push(Row::User(first.id));
            &items[1..]
        }
        _ => items,
    };
    let attempts = split_attempts(rest);
    let last = attempts.len().saturating_sub(1);
    for (ix, attempt) in attempts.iter().enumerate() {
        if ix < last {
            let key = attempt[0].id;
            let is_open = open.contains(&key);
            out.rows.push(Row::Fold(Fold {
                kind: FoldKind::Attempt(ix as u32 + 1),
                key,
                open: is_open,
                items: attempt.iter().map(|i| i.id).collect(),
            }));
            if is_open {
                out.rows.extend(flat_rows(attempt, true));
            } else {
                out.folded.extend(attempt.iter().map(|i| (i.id, key)));
            }
        } else if live || !attempt.iter().any(|i| matches!(i.body, ItemBody::TurnEnd(_))) {
            out.rows.extend(flat_rows(attempt, false));
        } else {
            fold_work(attempt, open, out);
        }
    }
}

/// Splits a turn's items into attempts: each ends with its turn-end record
/// and the notices right after it (why it ended).
fn split_attempts<'a>(items: &'a [&'a Item]) -> Vec<&'a [&'a Item]> {
    let mut attempts = Vec::new();
    let mut start = 0;
    let mut ended = false;
    for (ix, item) in items.iter().enumerate() {
        match &item.body {
            ItemBody::TurnEnd(_) => ended = true,
            ItemBody::Notice { .. } | ItemBody::Lifecycle(_) => {}
            _ if ended => {
                attempts.push(&items[start..ix]);
                start = ix;
                ended = false;
            }
            _ => {}
        }
    }
    if start < items.len() {
        attempts.push(&items[start..]);
    }
    attempts
}

/// Rows a fold never hides: your steering messages and lifecycle dividers.
fn stays(item: &Item) -> bool {
    is_message(item, true) || matches!(item.body, ItemBody::Lifecycle(_))
}

/// A finished attempt: the work before the answer folds, the answer and the
/// turn's footer stay. Your steering messages split the fold and stay. A
/// turn that ended well but said nothing says "(empty response)".
fn fold_work(items: &[&Item], open: &HashSet<ItemId>, out: &mut Layout) {
    let end = items.iter().position(|i| matches!(i.body, ItemBody::TurnEnd(_))).unwrap_or(items.len());
    let answer = items[..end].iter().rposition(|i| matches!(i.body, ItemBody::Assistant { .. }));
    let work_end = answer.unwrap_or(end);
    let mut start = 0;
    for ix in 0..=work_end {
        if ix == work_end || stays(items[ix]) {
            fold_chunk(&items[start..ix], open, out);
            if ix < work_end {
                out.rows.extend(flat_rows(&items[ix..=ix], false));
            }
            start = ix + 1;
        }
    }
    if answer.is_none() && end < items.len() && said_nothing(items, end) {
        out.rows.push(Row::EmptyReply(items[end].id));
    }
    out.rows.extend(flat_rows(&items[work_end..], false));
}

/// A turn with no reply that ended on its own, with no error and nothing
/// else to show for it (a compaction, a request).
fn said_nothing(items: &[&Item], end: usize) -> bool {
    let ItemBody::TurnEnd(summary) = &items[end].body else { return false };
    !summary.interrupted
        && !items.iter().any(|i| {
            matches!(
                i.body,
                ItemBody::Notice { level: NoticeLevel::Error, .. } | ItemBody::Lifecycle(_) | ItemBody::Request(_)
            )
        })
}

fn fold_chunk(items: &[&Item], open: &HashSet<ItemId>, out: &mut Layout) {
    if items.is_empty() {
        return;
    }
    let rows = flat_rows(items, true);
    if rows.len() < 2 {
        // One row folds itself (a work log or a thought); a fold adds nothing.
        out.rows.extend(flat_rows(items, false));
        return;
    }
    let key = items[0].id;
    let is_open = open.contains(&key);
    out.rows.push(Row::Fold(Fold { kind: FoldKind::Work, key, open: is_open, items: items.iter().map(|i| i.id).collect() }));
    if is_open {
        out.rows.extend(rows);
    } else {
        out.folded.extend(items.iter().map(|i| (i.id, key)));
    }
}

fn flat_rows(items: &[&Item], nested: bool) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::with_capacity(items.len());
    for item in items {
        let row = match &item.body {
            ItemBody::User(_) => Row::User(item.id),
            ItemBody::Assistant { .. } => Row::Assistant(item.id),
            ItemBody::Reasoning { .. } => Row::Reasoning(item.id),
            ItemBody::Tool(call) if call.kind == ToolKind::Task => Row::Task(item.id),
            ItemBody::Tool(_) => {
                if let Some(Row::Work { items, .. }) = rows.last_mut() {
                    items.push(item.id);
                    continue;
                }
                Row::Work { items: vec![item.id], nested }
            }
            ItemBody::Plan { .. } => Row::Plan(item.id),
            ItemBody::Request(_) => Row::Request(item.id),
            ItemBody::Notice { .. } | ItemBody::Handoff(_) => Row::Notice(item.id),
            ItemBody::TurnEnd(_) => Row::TurnEnd(item.id),
            ItemBody::Lifecycle(_) => Row::Lifecycle(item.id),
            ItemBody::Delivery(_) => Row::Delivery(item.id),
        };
        rows.push(row);
    }
    rows
}

/// The smallest change from `old` to `new` rows: the range of old rows to
/// replace and how many new rows take their place. Rows outside it are
/// kept, with their measured heights, so the reader's position holds.
pub fn splice(old: &[Row], new: &[Row]) -> Option<(Range<usize>, usize)> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix == old.len() && prefix == new.len() {
        return None;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old.iter().rev().zip(new.iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    Some((prefix..old.len() - suffix, new.len() - prefix - suffix))
}

// ── Rendering ─────────────────────────────────────────────────────────────

/// The timeline's side gutter: room at the trailing edge for the turn
/// navigator (`minimap.rs`), mirrored at the leading edge so the column
/// stays centered. The rows, the find bar, the loading bars and the
/// composer under them share it, so their edges line up at any width.
pub(crate) fn gutter<E: Styled>(el: E) -> E {
    el.px_10()
}

/// A row centered in the reading column, `width` wide at most (Settings ›
/// Appearance › Chat width).
fn column(content: impl IntoElement, width: Length) -> Div {
    gutter(h_flex().w_full().justify_center()).child(div().w_full().max_w(width).child(content))
}

/// `text` with find matches painted behind it; the current one stronger.
pub(crate) fn marked(text: SharedString, hits: &[(Range<usize>, bool)], theme: &gpui_kit::component::Theme) -> StyledText {
    let runs: Vec<(Range<usize>, HighlightStyle)> = hits
        .iter()
        .filter(|(r, _)| r.end <= text.len() && text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
        .map(|(r, current)| {
            let background = if *current { theme.warning.opacity(0.55) } else { theme.warning.opacity(0.22) };
            (r.clone(), HighlightStyle { background_color: Some(background), ..Default::default() })
        })
        .collect();
    StyledText::new(text).with_highlights(runs)
}

/// A muted time that shows the full date on hover.
pub(super) fn time_label(id: impl Into<ElementId>, ms: u64, now: u64, theme: &gpui_kit::component::Theme) -> impl IntoElement {
    let full: SharedString = format::full_timestamp(ms).into();
    div()
        .id(id)
        .px_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(format::timestamp(ms, now))
        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
}

/// Enter and Space on a focused row: what its click does.
pub(super) fn toggle(weak: &WeakEntity<ThreadView>, key: ItemId) -> impl Fn(&mut Window, &mut App) + 'static {
    let weak = weak.clone();
    move |_, cx| {
        let _ = weak.update(cx, |this, cx| this.toggle_expanded(key, cx));
    }
}


pub fn render_row(view: &Entity<ThreadView>, row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    let this = view.read(cx);
    let state = this.app.read(cx).state();
    let Some(timeline) = state.timeline(this.id) else { return div().into_any_element() };
    let thread = state.threads.get(&this.id);
    let busy = thread.is_some_and(|t| t.status.is_busy());
    let theme = cx.theme().clone();
    let item = |id: ItemId| timeline.get(id);
    let weak = view.downgrade();
    let now = now_ms();
    let empty = || div().into_any_element();

    let content: AnyElement = match row {
        Row::Day(ms) => h_flex()
            .pt_6()
            .pb_1()
            .gap_3()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .child(div().h_px().flex_1().bg(theme.border))
            .child(format::day_label(*ms, now))
            .child(div().h_px().flex_1().bg(theme.border))
            .into_any_element(),
        Row::User(id) => {
            let Some(item) = item(*id) else { return empty() };
            let ItemBody::User(message) = &item.body else { return empty() };
            // Team mail Orbit delivered between turns: show who wrote what,
            // not the envelope the agent reads.
            match team_mail(&message.text) {
                Some(mail) => render_team_mail(item.id, &mail, &theme),
                None => match this.editing.as_ref().filter(|e| e.item == item.id) {
                    Some(edit) => v_flex().pt_5().child(super::message_edit::render(edit, &weak, busy, cx)).into_any_element(),
                    None => {
                        let archived = thread.is_some_and(|t| t.archived);
                        // The agent's commands and skills the message names.
                        let commands: Vec<&str> = thread
                            .and_then(|t| state.providers.iter().find(|p| p.serves(&t.config)))
                            .map(|p| p.slash_commands.iter().map(|c| c.name.as_str()).collect())
                            .unwrap_or_default();
                        let skills = skill_spans(&message.text, &commands);
                        render_user(this, &weak, item, message, &skills, busy, archived, now, &theme).into_any_element()
                    }
                },
            }
        }
        Row::Assistant(id) => {
            let Some(item) = item(*id) else { return empty() };
            let Some(md) = this.markdown.get(id).cloned() else { return empty() };
            let ItemBody::Assistant { text } = &item.body else { return empty() };
            let meta = this.replies.get(id).copied().unwrap_or_default();
            let wrap = this.wraps_code(item.id);
            let math = crate::settings::get(cx).chat.math;
            render_assistant(&weak, item, text, md, meta, wrap, math, now, &theme).into_any_element()
        }
        Row::Reasoning(id) => {
            let Some(item) = item(*id) else { return empty() };
            super::worklog::render_reasoning(this, &weak, item, &theme, window, cx)
        }
        Row::Work { items, nested } => {
            let calls: Vec<&Item> = items.iter().filter_map(|id| item(*id)).collect();
            if calls.is_empty() {
                return empty();
            }
            super::worklog::render_work(this, &weak, items, *nested, &calls, &theme, window, cx)
        }
        Row::Task(id) => {
            let Some(item) = item(*id) else { return empty() };
            render_task(this, &weak, item, &theme, window, cx)
        }
        Row::Plan(id) => {
            let Some(item) = item(*id) else { return empty() };
            let ItemBody::Plan { steps } = &item.body else { return empty() };
            // The timeline's one card: a hairline and the large radius on the
            // page's own background (subagents, team mail and plans alike).
            v_flex()
                .mt_3()
                .p_3()
                .gap_1p5()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::ListChecks).xsmall())
                        .child(format!(
                            "Plan · {} of {} done",
                            steps.iter().filter(|s| s.state == StepState::Done).count(),
                            steps.len()
                        )),
                )
                .children(steps.iter().enumerate().map(|(ix, step)| {
                    let (icon, color) = match step.state {
                        StepState::Done => (Icon::new(IconName::CircleCheck), theme.success),
                        StepState::Active => (Icon::new(Lucide::CircleDot), theme.primary),
                        StepState::Pending => (Icon::new(Lucide::CircleDot), theme.muted_foreground),
                    };
                    let hits = this.hits(item.id, Part::Step(ix));
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .when(step.state == StepState::Done, |el| el.text_color(theme.muted_foreground).line_through())
                        .child(icon.xsmall().text_color(color))
                        .child(marked(step.text.clone().into(), &hits, &theme))
                }))
                .into_any_element()
        }
        Row::Request(id) => {
            let Some(item) = item(*id) else { return empty() };
            let ItemBody::Request(request) = &item.body else { return empty() };
            let hits = this.hits(item.id, Part::Body);
            // A change waiting for approval shows its diff, not patch text.
            let diff = match &request.kind {
                RequestKind::FileChange { path, diff } if request.resolution.is_none() || this.debug_pending => {
                    super::edits::from_patch(path, diff, this.root.as_deref()).map(|d| {
                        let (key, toggle) = (item.id, weak.clone());
                        super::edits::render(
                            ("request-diff", key),
                            &d,
                            this.diffs_open.contains(&key),
                            move |_, cx| {
                                let _ = toggle.update(cx, |this, cx| this.toggle_diff(key, cx));
                            },
                            &theme,
                        )
                    })
                }
                _ => None,
            };
            let always = super::approvals::offers_always(thread.map(|t| t.config.provider));
            let full_access = thread.and_then(|t| {
                let agent = state.provider_for(&t.config).map(|p| p.display_name().to_owned()).unwrap_or_else(|| t.config.provider.label().to_owned());
                super::approvals::full_access_note(&t.config, &agent)
            });
            let from = state.live.get(&this.id).and_then(|l| l.request_origins.iter().find(|o| o.request == request.id)).map(|o| o.from.clone());
            super::approvals::render(this, &weak, item.id, request, always, diff, &hits, full_access, from, &theme)
        }
        Row::Notice(id) => {
            let Some(item) = item(*id) else { return empty() };
            let (level, text) = match &item.body {
                ItemBody::Notice { level, text } => (level, text),
                ItemBody::Handoff(h) => {
                    let pending = handoff_pending(timeline.items(), item);
                    return column(render_handoff(this, &weak, item.id, h, pending, &theme), crate::settings::chat_column(cx))
                        .into_any_element();
                }
                _ => return empty(),
            };
            let (icon, color) = match level {
                NoticeLevel::Info => (Icon::new(IconName::Info), theme.muted_foreground),
                NoticeLevel::Warning => (Icon::new(IconName::TriangleAlert), theme.warning),
                NoticeLevel::Error => (Icon::new(IconName::CircleAlert), theme.danger),
            };
            let hits = this.hits(item.id, Part::Body);
            // Only an error gets a fill, and with it an inset; the others
            // keep their icon on the column's edge like the activity rows.
            h_flex()
                .mt_2()
                .gap_1p5()
                .py_1()
                .items_start()
                .rounded(theme.radius)
                .when(*level == NoticeLevel::Error, |el| el.px_3().py_2().bg(theme.danger.opacity(0.08)))
                .text_sm()
                .text_color(color)
                .child(div().h(rems(1.25)).flex().items_center().child(icon.xsmall()))
                .child(div().flex_1().min_w_0().child(marked(text.clone().into(), &hits, &theme)))
                .into_any_element()
        }
        Row::Fold(fold) => render_fold(this, &weak, fold, timeline, &theme, window, cx).into_any_element(),
        Row::Earlier => super::history::render(view, window, cx),
        // A worktree still being made or set up: its card instead.
        Row::Working if super::setup::shows(this, cx) => super::setup::card(view, cx),
        Row::Working => {
            let waiting = thread.is_some_and(|t| t.status == ThreadStatus::Waiting);
            let since = this.turn_started.unwrap_or_else(std::time::Instant::now);
            let elapsed = format::duration(since.elapsed().as_millis() as u64 / 1000 * 1000);
            // While the agent waits on its subagents, say so: the count is
            // what the reader wants to know.
            let subagents = timeline
                .items()
                .iter()
                .rev()
                .take(400)
                .filter(|i| {
                    i.status == ItemStatus::Streaming && matches!(&i.body, ItemBody::Tool(c) if c.kind == ToolKind::Task)
                })
                .count();
            let compacting = state.live.get(&this.id).is_some_and(|l| l.compacting);
            let label: SharedString = working_label(waiting, compacting, subagents).into();
            h_flex()
                .pt_3()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(crate::ui::StatusGlyph::attention(
                    "working-glyph",
                    if waiting { crate::ui::Attention::Waiting } else { crate::ui::Attention::Working },
                ))
                .child(if waiting {
                    div().child(label).into_any_element()
                } else {
                    ShimmerText::new(label).id("working-shimmer").into_any_element()
                })
                .child(elapsed)
                .into_any_element()
        }
        Row::TurnEnd(id) => {
            let Some(item) = item(*id) else { return empty() };
            let ItemBody::TurnEnd(summary) = &item.body else { return empty() };
            render_turn_end(this, item, summary, busy, &theme).into_any_element()
        }
        Row::Lifecycle(id) => {
            let Some(item) = item(*id) else { return empty() };
            let ItemBody::Lifecycle(lifecycle) = &item.body else { return empty() };
            render_lifecycle(&weak, item.id, lifecycle, &theme)
        }
        Row::EmptyReply(id) => div()
            .id(("empty-reply", id.0))
            .pt_3()
            .text_sm()
            .italic()
            .text_color(theme.muted_foreground)
            .child("(empty response)")
            .tooltip(|window, cx| Tooltip::new("The agent finished this turn without writing a reply.").build(window, cx))
            .into_any_element(),
        Row::NewSince(ms) => {
            let since: SharedString = format!("New since your last visit, {}", format::timestamp(*ms, now)).into();
            h_flex()
                .id("new-since")
                .pt_4()
                .pb_1()
                .gap_3()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.primary)
                .child(div().h_px().flex_1().bg(theme.primary.opacity(0.5)))
                .child("New")
                .child(div().h_px().flex_1().bg(theme.primary.opacity(0.5)))
                .tooltip(move |window, cx| Tooltip::new(since.clone()).build(window, cx))
                .into_any_element()
        }
        Row::Delivery(id) => {
            let Some(item) = item(*id) else { return empty() };
            let ItemBody::Delivery(delivery) = &item.body else { return empty() };
            super::delivery::render(this, &weak, item, delivery, &theme)
        }
        Row::Created(ms) => h_flex()
            .pt_4()
            .justify_center()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(time_label("thread-created", *ms, now, &theme))
            .child(div().child("· thread created"))
            .into_any_element(),
    };
    column(content, crate::settings::chat_column(cx)).into_any_element()
}

/// The live line's words: what the agent is doing, and while it waits on
/// its subagents, how many run (the count replaces "Working").
pub fn working_label(waiting: bool, compacting: bool, subagents: usize) -> String {
    match (waiting, subagents) {
        (true, _) => "Waiting for you".into(),
        _ if compacting => "Compacting the conversation…".into(),
        (false, 0) => "Working".into(),
        (false, 1) => "Working · 1 subagent running".into(),
        (false, n) => format!("Working · {n} subagents running"),
    }
}

/// One letter in a delivery of team mail.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TeamMail {
    pub from: String,
    pub kind: String,
    pub urgent: bool,
    pub text: String,
}

/// The letters in an `<orbit-team-mail>` delivery, or `None` when `text` is
/// an ordinary message.
pub(crate) fn team_mail(text: &str) -> Option<Vec<TeamMail>> {
    let body = text.strip_prefix("<orbit-team-mail")?;
    let body = &body[..body.find("</orbit-team-mail>")?];
    let attr = |tag: &str, name: &str| -> Option<String> {
        let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
        let end = start + tag[start..].find('"')?;
        Some(tag[start..end].replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
    };
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find("<mail ") {
        let after = &rest[open..];
        let tag_end = after.find('>')?;
        let tag = &after[..tag_end];
        let content = &after[tag_end + 1..];
        let close = content.find("</mail>")?;
        out.push(TeamMail {
            from: attr(tag, "from").unwrap_or_default(),
            kind: attr(tag, "kind").unwrap_or_default(),
            urgent: attr(tag, "urgent").is_some_and(|v| v == "true"),
            text: content[..close].trim().to_owned(),
        });
        rest = &content[close + "</mail>".len()..];
    }
    Some(out)
}

fn render_team_mail(id: ItemId, mail: &[TeamMail], theme: &gpui_kit::component::Theme) -> AnyElement {
    v_flex()
        .id(("team-mail", id.0))
        .mt_3()
        .p_3()
        .gap_1p5()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Mail).xsmall())
                .child(if mail.len() == 1 { "Team mail".to_owned() } else { format!("Team mail · {}", mail.len()) }),
        )
        .children(mail.iter().map(|m| {
            v_flex()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_xs()
                        .child(div().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(m.from.clone()))
                        .when(!m.kind.is_empty(), |el| el.child(div().text_color(theme.muted_foreground).child(m.kind.clone())))
                        .when(m.urgent, |el| el.child(div().text_color(theme.warning).child("urgent"))),
                )
                .child(div().text_sm().text_color(theme.foreground).child(m.text.clone()))
        }))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_user(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    item: &Item,
    message: &UserMessage,
    skills: &[Range<usize>],
    busy: bool,
    archived: bool,
    now: u64,
    theme: &gpui_kit::component::Theme,
) -> impl IntoElement {
    let id = item.id;
    let text = message.text.clone();
    let long = clipped(&text);
    let expanded = this.expanded.contains(&id);
    let hits = this.hits(id, Part::Body);
    // Find's marks win over the skills' while it is open; Markdown (code
    // blocks, lists, links) shows formatted, as the composer showed it.
    let body = if hits.is_empty() && looks_like_markdown(&text) {
        let reply = super::markdown::Reply { weak: weak.clone(), item: id, streaming: false, math: false, nested: true };
        let shown = orbit_markdown::prepare(&text, &orbit_markdown::Options::sent_message());
        div()
            .child(
                TextView::markdown(("user-md", id.0), shown)
                    .selectable(true)
                    .markdown_extensions(super::markdown::extensions(&reply).raw_html(false)),
            )
    } else {
        div()
            .child(if hits.is_empty() && !skills.is_empty() {
                let style = HighlightStyle { color: Some(theme.primary), font_weight: Some(FontWeight::MEDIUM), ..Default::default() };
                StyledText::new(SharedString::from(text.clone())).with_highlights(skills.iter().map(|r| (r.clone(), style)))
            } else {
                marked(text.clone().into(), &hits, theme)
            })
    };
    let author = this.authors.get(&id).cloned();
    let badge = this.steer_badges.get(&id).copied();
    v_flex()
        .items_end()
        .gap_1()
        .pt_5()
        .group("user-msg")
        .when_some(author, |el, author| {
            let sent_by = matches!(author, Author::Automation(_));
            el.child(
                h_flex()
                    .mr_1()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when(sent_by, |el| el.child(div().child("Sent by Orbit ·")))
                    .child(div().font_weight(FontWeight::MEDIUM).child(author.label())),
            )
        })
        .when_some(badge, |el, badge| {
            el.child(
                h_flex()
                    .id(("steer-badge", id.0))
                    .mr_1()
                    .gap_1()
                    .text_xs()
                    .text_color(if badge == SteerBadge::Waiting { theme.warning } else { theme.muted_foreground })
                    .child(Icon::new(Lucide::CornerUpRight).xsmall())
                    .child(badge.label())
                    .tooltip(move |window, cx| Tooltip::new(badge.tooltip()).build(window, cx)),
            )
        })
        .when(!text.is_empty(), |el| {
            el.child(
                v_flex()
                    .max_w(relative(0.85))
                    .px_4()
                    .py_2p5()
                    .rounded(theme.radius_lg)
                    .bg(theme.secondary)
                    .text_color(theme.secondary_foreground)
                    .text_sm()
                    .when(message.steer, |el| el.border_1().border_color(theme.ring))
                    .child(if long && !expanded {
                        // About 176px of the message, fading out above
                        // "Show full message".
                        div()
                            .relative()
                            .max_h(CLIPPED_HEIGHT)
                            .overflow_hidden()
                            .child(body)
                            .child(
                                div().absolute().left_0().right_0().bottom_0().h_10().bg(linear_gradient(
                                    180.,
                                    linear_color_stop(theme.secondary.opacity(0.), 0.),
                                    linear_color_stop(theme.secondary, 1.),
                                )),
                            )
                    } else {
                        body
                    })
                    .when(long, |el| {
                        let weak = weak.clone();
                        el.child(
                            div().pt_1().child(
                                Button::new(("long-msg", id.0))
                                    .ghost()
                                    .xsmall()
                                    .label(if expanded { "Show less" } else { "Show full message" })
                                    .on_click(move |_, _, cx| {
                                        let _ = weak.update(cx, |this, cx| this.toggle_expanded(id, cx));
                                    }),
                            ),
                        )
                    }),
            )
        })
        .children(super::attachments::render(this, weak, id, &message.attachments, theme))
        .child(
            h_flex()
                .gap_0p5()
                .opacity(0.)
                .group_hover("user-msg", |s| s.opacity(1.))
                .when(!this.authors.contains_key(&id), |el| {
                    el.child(div().text_xs().text_color(theme.muted_foreground).mr_0p5().child("You"))
                })
                .child(time_label(("user-time", id.0), id.created_ms(), now, theme))
                .child(Clipboard::new(("copy-user", id.0)).value(text.clone()))
                .child({
                    let weak = weak.clone();
                    Button::new(("link-user", id.0)).ghost().xsmall().icon(Lucide::Link).named_tooltip("Copy prompt link").dropdown_menu(
                        move |menu, _, _| {
                            let (plain, full) = (weak.clone(), weak.clone());
                            menu.item(PopupMenuItem::new("Copy prompt link").on_click(move |_, window, cx| {
                                let _ = plain.update(cx, |this, cx| this.copy_prompt_link(id, false, window, cx));
                            }))
                            .item(PopupMenuItem::new("Copy prompt link with project and model").on_click(move |_, window, cx| {
                                let _ = full.update(cx, |this, cx| this.copy_prompt_link(id, true, window, cx));
                            }))
                        },
                    )
                })
                .when(!busy && !archived, |el| {
                    let weak = weak.clone();
                    el.child(
                        Button::new(("edit-user", id.0))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Pencil)
                            .named_tooltip("Edit and resend from here")
                            .on_click(move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| this.start_edit(id, window, cx));
                            }),
                    )
                }),
        )
}

/// Whether a sent message uses Markdown worth drawing: code (fenced or
/// inline), a list, a heading, a quote, a link, emphasis or a table. Plain
/// prose stays plain text, with its skill names coloured.
pub fn looks_like_markdown(text: &str) -> bool {
    if text.contains("```") || text.contains("~~~") || text.contains("](") || text.contains("**") {
        return true;
    }
    if text.matches('`').count() >= 2 {
        return true;
    }
    text.lines().any(|l| {
        let t = l.trim_start();
        let numbered = t.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.len() <= 3 && n.chars().all(|c| c.is_ascii_digit()));
        t.starts_with("- ")
            || t.starts_with("* ")
            || t.starts_with("+ ")
            || t.starts_with("> ")
            || t.starts_with("# ")
            || t.starts_with("## ")
            || t.starts_with("### ")
            || (t.starts_with('|') && t.ends_with('|'))
            || numbered
    })
}

/// Where a message names one of the agent's commands or skills (`/review`,
/// `$deploy`): a `/` or `$` at the start or after a space, then a name the
/// agent offers. Byte ranges, in order.
pub fn skill_spans(text: &str, commands: &[&str]) -> Vec<Range<usize>> {
    if commands.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (at, c) in text.char_indices() {
        if !(c == '/' || c == '$') || !(at == 0 || text[..at].ends_with(char::is_whitespace)) {
            continue;
        }
        let rest = &text[at + 1..];
        let len = rest.find(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '-' | '_' | ':' | '.'))).unwrap_or(rest.len());
        let name = rest[..len].trim_end_matches('.');
        if !name.is_empty() && commands.iter().any(|c| c.trim_start_matches('/') == name) {
            out.push(at..at + 1 + name.len());
        }
    }
    out
}

/// Whether a message is long enough to clip: more than about eight lines
/// of the bubble, counting long lines as the lines they wrap to.
pub fn clipped(text: &str) -> bool {
    let lines: usize = text.lines().map(|l| l.chars().count().div_ceil(WRAP_CHARS).max(1)).sum();
    lines > CLIPPED_LINES
}

/// What a reply's row shows beyond its text: the action bar only on the
/// turn's last reply, and a badge when the reply did not finish.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplyMeta {
    pub last: bool,
    pub status: ReplyStatus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReplyStatus {
    #[default]
    Done,
    Interrupted,
    Failed,
    /// Cut short because you steered the turn while it was being written.
    CutBySteer,
}

impl ReplyStatus {
    /// The badge under the reply. A stopped reply has none: the turn's end,
    /// right below it, already says "Stopped".
    fn label(self) -> Option<&'static str> {
        match self {
            ReplyStatus::Done | ReplyStatus::Interrupted => None,
            ReplyStatus::Failed => Some("Failed"),
            ReplyStatus::CutBySteer => Some("Cut off by a steer"),
        }
    }
}

/// A badge over one of your steering messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SteerBadge {
    /// In the running turn, and the agent hasn't taken a step since: it
    /// reads steers between steps.
    Waiting,
    /// Steered the active turn.
    Steered,
    /// Waited in the queue, then was sent into the running turn.
    FromQueue,
}

impl SteerBadge {
    pub fn label(self) -> &'static str {
        match self {
            SteerBadge::Waiting => "Steer · waiting to be read",
            SteerBadge::Steered => "Steered the active turn",
            SteerBadge::FromQueue => "Promoted from the queue",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            SteerBadge::Waiting => "The agent reads steers between steps, after the step it is on finishes.",
            SteerBadge::Steered => "Sent into the running turn instead of after it.",
            SteerBadge::FromQueue => "Waited in the queue, then was sent into the running turn.",
        }
    }
}

/// Each steering message's badge. `busy`: the last turn is running.
pub fn steer_badges(items: &[Item], busy: bool) -> HashMap<ItemId, SteerBadge> {
    let last_turn = items.iter().map(|i| i.turn).max().unwrap_or(0);
    let mut out = HashMap::new();
    for (ix, item) in items.iter().enumerate() {
        if !is_message(item, true) || item.status == ItemStatus::Queued {
            continue;
        }
        let from_queue = ix > 0 && matches!(items[ix - 1].body, ItemBody::Lifecycle(Lifecycle::FromQueue));
        let moved_on = items[ix + 1..].iter().any(|i| {
            i.turn == item.turn && matches!(i.body, ItemBody::Assistant { .. } | ItemBody::Reasoning { .. } | ItemBody::Tool(_))
        });
        let badge = match () {
            _ if busy && item.turn == last_turn && !moved_on => SteerBadge::Waiting,
            _ if from_queue => SteerBadge::FromQueue,
            _ => SteerBadge::Steered,
        };
        out.insert(item.id, badge);
    }
    out
}

/// Who sent a message, when it wasn't you.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Author {
    /// An automation's run (its name).
    Automation(String),
    /// Someone on a chat bot's channel.
    Via { user: String, channel: String },
}

impl Author {
    pub fn label(&self) -> String {
        match self {
            Author::Automation(name) => format!("Automation · {name}"),
            Author::Via { user, channel } => format!("{user} via {channel}"),
        }
    }
}

/// Messages someone other than you sent, and the notices that said so
/// (drawn as the message's author instead). `automation_turns` maps the
/// turn an automation's run began with to the automation's name.
pub fn authors(items: &[Item], automation_turns: &HashMap<u32, String>) -> (HashMap<ItemId, Author>, HashSet<ItemId>) {
    let mut out = HashMap::new();
    let mut absorbed = HashSet::new();
    let mut turns_seen = HashSet::new();
    for (ix, item) in items.iter().enumerate() {
        let ItemBody::User(message) = &item.body else { continue };
        let opens = !message.steer && turns_seen.insert(item.turn);
        let via = ix.checked_sub(1).and_then(|p| match &items[p].body {
            ItemBody::Notice { level: NoticeLevel::Info, text } => via_notice(text).map(|v| (items[p].id, v)),
            _ => None,
        });
        if let Some((notice, (user, channel))) = via {
            absorbed.insert(notice);
            out.insert(item.id, Author::Via { user, channel });
        } else if opens && let Some(name) = automation_turns.get(&item.turn) {
            out.insert(item.id, Author::Automation(name.clone()));
        }
    }
    (out, absorbed)
}

/// `(user, channel)` from the notice the engine writes before a message
/// sent from a chat bot ("Sent via Slack by ana").
fn via_notice(text: &str) -> Option<(String, String)> {
    let rest = text.strip_prefix("Sent via ").or_else(|| text.strip_prefix("Steered via "))?;
    let (channel, user) = rest.split_once(" by ")?;
    Some((user.to_owned(), channel.to_owned()))
}

/// Each reply's [`ReplyMeta`]: which reply is its turn's last (per attempt
/// of the turn), and whether it was cut short (stopped, failed).
pub fn reply_meta(items: &[Item]) -> std::collections::HashMap<ItemId, ReplyMeta> {
    let mut out = std::collections::HashMap::new();
    let mut last_in_turn: std::collections::HashMap<u32, ItemId> = std::collections::HashMap::new();
    let mut stopped: HashSet<u32> = HashSet::new();
    for item in display_order(items) {
        match &item.body {
            ItemBody::Assistant { .. } => {
                let status = match item.status {
                    ItemStatus::Cancelled => ReplyStatus::Interrupted,
                    ItemStatus::Failed => ReplyStatus::Failed,
                    _ => ReplyStatus::Done,
                };
                out.insert(item.id, ReplyMeta { last: false, status });
                last_in_turn.insert(item.turn, item.id);
            }
            ItemBody::TurnEnd(summary) if summary.interrupted => {
                stopped.insert(item.turn);
            }
            _ => {}
        }
    }
    for (turn, id) in last_in_turn {
        if let Some(meta) = out.get_mut(&id) {
            meta.last = true;
            if stopped.contains(&turn) && meta.status == ReplyStatus::Done {
                meta.status = ReplyStatus::Interrupted;
            }
        }
    }
    // A reply that stopped short just before your steer was cut off by it.
    let ordered = display_order(items);
    for pair in ordered.windows(2) {
        let (reply, next) = (pair[0], pair[1]);
        if matches!(reply.body, ItemBody::Assistant { .. })
            && reply.turn == next.turn
            && is_message(next, true)
            && matches!(reply.status, ItemStatus::Cancelled | ItemStatus::Failed)
            && let Some(meta) = out.get_mut(&reply.id)
        {
            meta.status = ReplyStatus::CutBySteer;
        }
    }
    out
}

fn status_badge(label: &'static str, theme: &gpui_kit::component::Theme) -> impl IntoElement {
    div()
        .flex_none()
        .px_1p5()
        .rounded_full()
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn render_assistant(
    weak: &WeakEntity<ThreadView>,
    item: &Item,
    text: &str,
    md: Entity<gpui_kit::component::text::TextViewState>,
    meta: ReplyMeta,
    wrap: bool,
    math: bool,
    now: u64,
    theme: &gpui_kit::component::Theme,
) -> impl IntoElement {
    let id = item.id;
    let streaming = item.status == ItemStatus::Streaming;
    let text: SharedString = text.to_owned().into();
    let (links, code, tasks) = (weak.clone(), weak.clone(), weak.clone());
    let reply = super::markdown::Reply { weak: weak.clone(), item: id, streaming, math, nested: false };
    let copied: SharedString = orbit_markdown::directives::for_copy(&text).into();
    let body = div()
        .id(("agent-body", id.0))
        .child(
            TextView::new(&md)
                .when(!wrap, |view| view.style(unwrapped_code()))
                .selectable(true)
                .stream_fade(streaming)
                .markdown_extensions(super::markdown::extensions(&reply))
                .on_link_click(move |url, event, window, cx| {
                    let url = url.to_string();
                    let right = matches!(event, ClickEvent::Mouse(click) if click.up.button == MouseButton::Right);
                    let _ = links.update(cx, |this, cx| {
                        if right {
                            this.open_link_menu(&url, event.position(), window, cx);
                        } else if url.starts_with('#') {
                            this.jump_to_anchor(id, &url, cx);
                        } else {
                            this.open_link(&url, window, cx);
                        }
                    });
                })
                .on_task_toggle(move |event, _, cx| {
                    let _ = tasks.update(cx, |this, cx| this.toggle_task(id, event.marker_range(), event.checked(), cx));
                })
                .table_actions(|table, _, cx| super::markdown::table_actions(table, cx))
                .code_block_actions(move |block, window, cx| {
                    let (top, right) = code_actions_offset(cx.theme().mono_font_size, window.rem_size());
                    div().mt(top).mr(right).child(code_block_actions(&code, id, wrap, block.lang(), block.meta(), block.code(), cx))
                }),
        )
        // The reply's menu on a right click away from its links (a link's
        // own menu takes that click).
        .on_mouse_up(MouseButton::Right, {
            let (weak, text) = (weak.clone(), copied.clone());
            let links = super::file_links::reply_links(&text);
            move |event, window, cx| {
                let (quote, copy, fork, view, cite) = (weak.clone(), text.clone(), weak.clone(), weak.clone(), weak.clone());
                let (links, weak) = (links.clone(), weak.clone());
                let Some(this) = view.upgrade() else { return };
                let menu = gpui_kit::component::menu::PopupMenu::build(window, cx, move |menu, _, cx| {
                    let menu = menu
                        .item(PopupMenuItem::new("Copy as Markdown").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.to_string()));
                        }))
                        .item(PopupMenuItem::new("Quote in reply").on_click(move |_, window, cx| {
                            let _ = quote.update(cx, |this, cx| this.quote_reply(id, window, cx));
                        }))
                        .item(PopupMenuItem::new("Cite with a comment…").on_click(move |_, window, cx| {
                            let _ = cite.update(cx, |this, cx| this.cite_reply(id, window, cx));
                        }))
                        .separator()
                        .item(PopupMenuItem::new("Fork from here").on_click(move |_, window, cx| {
                            let _ = fork.update(cx, |this, cx| this.fork_at(id, window, cx));
                        }))
                        .item(PopupMenuItem::new("Fork from here with a summary").on_click({
                            let fork = weak.clone();
                            move |_, window, cx| {
                                let _ = fork.update(cx, |this, cx| this.fork_with(Some(id), ForkStrategy::Handoff, window, cx));
                            }
                        }));
                    link_items(menu, &weak, &links, cx)
                });
                this.update(cx, |this, cx| this.show_menu(menu, event.position, window, cx));
            }
        });
    let badge = meta.status.label();
    v_flex()
        .pt_3()
        .gap_1()
        .group("agent-msg")
        .text_sm()
        .child(body)
        // Pull requests and issues it mentions, previewed on hover.
        .when(!streaming, |el| {
            let links: Vec<String> =
                super::file_links::reply_links(&text).into_iter().filter(|l| crate::forge::preview::parse(l).is_some()).collect();
            el.when(!links.is_empty(), |el| el.child(LinkChips { view: weak.clone(), links }))
        })
        // A reply that did not finish says so even without the bar.
        .when(!meta.last && !streaming, |el| el.when_some(badge, |el, label| el.child(h_flex().child(status_badge(label, theme)))))
        .when(meta.last && !streaming, |el| {
            let (quote, fork, cite) = (weak.clone(), weak.clone(), weak.clone());
            el.child(
                h_flex()
                    .h_6()
                    .gap_0p5()
                    .when(badge.is_none(), |el| el.opacity(0.).group_hover("agent-msg", |s| s.opacity(1.)))
                    .when_some(badge, |el, label| el.child(div().mr_1().child(status_badge(label, theme))))
                    .child(Clipboard::new(("copy-agent", id.0)).value(copied))
                    .child(
                        Button::new(("quote", id.0))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Reply)
                            .named_tooltip("Reply: quotes your selection, or the whole reply")
                            .on_click(move |_, window, cx| {
                                let _ = quote.update(cx, |this, cx| this.quote_reply(id, window, cx));
                            }),
                    )
                    .child(
                        Button::new(("cite", id.0))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::TextQuote)
                            .named_tooltip("Cite: your selection (or the whole reply) as a quote chip with a comment")
                            .on_click(move |_, window, cx| {
                                let _ = cite.update(cx, |this, cx| this.cite_reply(id, window, cx));
                            }),
                    )
                    .child(
                        Button::new(("fork", id.0))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::GitFork)
                            .named_tooltip("Fork from here: a new thread with the history up to this reply")
                            .on_click(move |_, window, cx| {
                                let _ = fork.update(cx, |this, cx| this.fork_at(id, window, cx));
                            }),
                    )
                    .child(time_label(("agent-time", id.0), id.created_ms(), now, theme)),
            )
        })
}

/// The reply's links in its menu: a pull request or issue to link to the
/// thread (or unlink), another thread to open, any address to copy.
/// The pull request and issue chips under a reply.
#[derive(IntoElement)]
struct LinkChips {
    view: WeakEntity<ThreadView>,
    links: Vec<String>,
}

impl RenderOnce for LinkChips {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(view) = self.view.upgrade() else { return div().into_any_element() };
        let app = view.read(cx).app.clone();
        let weak = self.view.clone();
        let open = move |url: &str, window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.open_link(url, window, cx));
        };
        crate::forge::preview::chips(&app, &self.links, open, cx).unwrap_or_else(|| div().into_any_element())
    }
}

fn link_items(
    mut menu: gpui_kit::component::menu::PopupMenu,
    weak: &WeakEntity<ThreadView>,
    links: &[String],
    cx: &App,
) -> gpui_kit::component::menu::PopupMenu {
    if links.is_empty() {
        return menu;
    }
    let Some(view) = weak.upgrade() else { return menu };
    let (app, thread) = (view.read(cx).app.clone(), view.read(cx).id);
    let linked: Vec<String> = app.read(cx).state().threads.get(&thread).map(|t| t.links.iter().map(|l| l.url.clone()).collect()).unwrap_or_default();
    menu = menu.separator();
    for url in links.iter().take(8) {
        let short: String = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest).chars().take(48).collect();
        if let Some((kind, key)) = super::file_links::forge_key(url) {
            let noun = if kind == LinkKind::Issue { "issue" } else { "pull request" };
            let (app, url) = (app.clone(), url.clone());
            menu = if linked.contains(&url) {
                menu.item(PopupMenuItem::new(format!("Unlink {noun} {key} from this thread")).on_click(move |_, _, cx| {
                    app.read(cx).send(Command::Forge(ForgeCommand::Unlink { thread, url: url.clone() }));
                }))
            } else {
                menu.item(PopupMenuItem::new(format!("Link {noun} {key} to this thread")).on_click(move |_, _, cx| {
                    app.read(cx).send(Command::Forge(ForgeCommand::Link { thread, target: url.clone() }));
                }))
            };
        } else if let super::file_links::Target::Thread(other) = super::file_links::target(url, None) {
            let weak = weak.clone();
            let title = app.read(cx).state().threads.get(&other).map(|t| super::display_title(t).to_owned()).unwrap_or_else(|| short.clone());
            menu = menu.item(PopupMenuItem::new(format!("Open thread “{title}”")).on_click(move |_, _, cx| {
                let _ = weak.update(cx, |_, cx| cx.emit(super::ThreadViewEvent::Open(other)));
            }));
        }
        let copy = url.clone();
        menu = menu.item(PopupMenuItem::new(format!("Copy link {short}")).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
        }));
    }
    menu
}

/// Languages whose code blocks offer "Paste in terminal".
fn is_shell(lang: &str) -> bool {
    matches!(lang.to_ascii_lowercase().as_str(), "bash" | "sh" | "shell" | "zsh" | "fish" | "console" | "terminal" | "powershell" | "pwsh" | "ps1" | "cmd" | "bat")
}

/// A shell block as it is put at the terminal's prompt, for the user to read
/// and run with Enter: prompts (`$ `, `> `) and comments dropped, one command
/// per line, and no Enter anywhere. Several lines go as one bracketed paste
/// (`ESC[200~ … ESC[201~`), so the shell takes them in as text instead of
/// running each line as it arrives. Escape characters in the block are
/// dropped, so it can't end the paste early or send a control sequence.
/// Empty when there is no command.
pub fn shell_input(code: &str) -> String {
    let lines: Vec<String> = code
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|l| l.strip_prefix("$ ").or_else(|| l.strip_prefix("> ")).unwrap_or(l))
        .map(|l| l.chars().filter(|&c| c != '\x1b').collect())
        .collect();
    match lines.len() {
        0 | 1 => lines.concat(),
        _ => format!("\x1b[200~{}\x1b[201~", lines.join("\n")),
    }
}

/// Code blocks that keep each line whole and scroll sideways (a trackpad,
/// or Shift with the wheel), instead of wrapping long lines.
fn unwrapped_code() -> gpui_kit::component::text::TextViewStyle {
    // A flex row lets the code be as wide as its longest line (a block
    // would hold it to the width of the reply), so there is something to
    // scroll to.
    let mut block = StyleRefinement::default().flex().whitespace_nowrap();
    block.overflow.x = Some(Overflow::Scroll);
    // With `overflow.y` scrolling too (and no height cap, so nothing moves
    // that way) GPUI Kit draws the block's actions beside the scrolled code
    // rather than in it: they hold their corner while the code moves.
    block.overflow.y = Some(Overflow::Scroll);
    gpui_kit::component::text::TextViewStyle::default().code_block(block)
}

impl ThreadView {
    /// Whether reply `item`'s code blocks wrap long lines: Settings › Chat,
    /// unless the reply's own toggle said otherwise.
    pub(crate) fn wraps_code(&self, item: ItemId) -> bool {
        self.wrap_code != self.code_wrap.contains(&item)
    }

    /// Flips how reply `item`'s code blocks treat long lines.
    fn toggle_code_wrap(&mut self, item: ItemId, cx: &mut Context<Self>) {
        if !self.code_wrap.remove(&item) {
            self.code_wrap.insert(item);
        }
        if let Some(&row) = self.item_row.get(&item) {
            self.scroller.update(cx, |s, cx| {
                s.remeasure_items(row..row + 1, cx);
            });
        }
        cx.notify();
    }
}

/// Where a code block's action row sits inside the corner GPUI Kit gives
/// it (`top_2`/`right_2` of the block, on the code's own background), as
/// `(top, right)` margins: its middle on the middle of the code's first
/// line (the block's 14 px top padding plus half a 1.6 line of `code_size`
/// text), and its last glyph on the code's trailing inset (`px_4`), well
/// clear of the turn navigator in the gutter beside the column. The row is
/// an extra-small button high (1.25 rem).
pub(super) fn code_actions_offset(code_size: Pixels, rem: Pixels) -> (Pixels, Pixels) {
    let first_line_middle = px(14.) + code_size * 0.8;
    let row_middle = rem * 0.5 + rem * 0.625;
    ((first_line_middle - row_middle).max(px(0.)), rem * 0.25)
}

/// The corner of a fenced code block: its language, Paste in terminal for
/// shell code, the wrap toggle (for every code block of the reply; shown
/// where a line is long enough to wrap), and copy.
fn code_block_actions(
    weak: &WeakEntity<ThreadView>,
    item: ItemId,
    wrap: bool,
    lang: Option<SharedString>,
    meta: Option<SharedString>,
    code: SharedString,
    cx: &App,
) -> AnyElement {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    code.hash(&mut hasher);
    let hash = hasher.finish();
    let shell = lang.as_ref().is_some_and(|l| is_shell(l)) && !shell_input(&code).is_empty();
    let toggle = weak.clone();
    let weak = weak.clone();
    let run = code.clone();
    // The file the block shows, from its fence (```ts title="a.ts"``).
    let title = meta.and_then(|m| orbit_markdown::fence::title(&m));
    h_flex()
        .gap_1()
        .items_center()
        .when_some(title, |el, title| {
            el.child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.theme().foreground)
                    .child(Icon::new(Lucide::FileCode).xsmall().text_color(cx.theme().muted_foreground))
                    .child(title),
            )
        })
        .when_some(lang.filter(|l| !l.is_empty()), |el, lang| {
            el.child(div().text_xs().text_color(cx.theme().muted_foreground).child(lang))
        })
        .when(shell, |el| {
            el.child(
                Button::new(ElementId::Name(format!("paste-{hash:x}").into()))
                    .ghost()
                    .xsmall()
                    .icon(Lucide::SquareTerminal)
                    .named_tooltip("Paste in terminal: the commands wait at the prompt for Enter")
                    .on_click(move |_, window, cx| {
                        let input = shell_input(&run);
                        let _ = weak.update(cx, |this, cx| this.paste_in_terminal(&input, window, cx));
                    }),
            )
        })
        // Only where a line is long enough for wrapping to change anything.
        .when(code.lines().any(|l| l.chars().count() > WRAP_MATTERS), |el| {
            el.child(
                Button::new(ElementId::Name(format!("wrap-{hash:x}").into()))
                    .ghost()
                    .xsmall()
                    .icon(Lucide::TextWrap)
                    .selected(wrap)
                    .named_tooltip(match wrap {
                        true => "Don’t wrap long lines: scroll sideways (this reply’s code)",
                        false => "Wrap long lines (this reply’s code)",
                    })
                    .on_click(move |_, _, cx| {
                        let _ = toggle.update(cx, |this, cx| this.toggle_code_wrap(item, cx));
                    }),
            )
        })
        .child(Clipboard::new(ElementId::Name(format!("code-{hash:x}").into())).value(code))
        .into_any_element()
}

/// The end of a tool's output, for the inline peek, and whether earlier
/// output was left out.
pub fn output_peek(call: &ToolCall) -> (&str, bool) {
    let tail = output_tail(&call.output, INLINE_BYTES);
    let lines: Vec<usize> = tail.match_indices('\n').map(|(at, _)| at).collect();
    let tail = if lines.len() > INLINE_LINES { &tail[lines[lines.len() - INLINE_LINES - 1] + 1..] } else { tail };
    let cut = tail.len() < call.output.len() || call.output_blob.is_some();
    (tail, cut)
}

/// Steps a running subagent has reported (one per line while it works).
pub fn subagent_steps(call: &ToolCall) -> Vec<&str> {
    call.output.lines().filter(|l| !l.trim().is_empty()).collect()
}

fn render_task(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    item: &Item,
    theme: &gpui_kit::component::Theme,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let ItemBody::Tool(call) = &item.body else { return div().into_any_element() };
    let key = item.id;
    let status = if this.debug_revive && item.status == ItemStatus::Cancelled { ItemStatus::Streaming } else { item.status };
    let running = status == ItemStatus::Streaming;
    let failed = status == ItemStatus::Failed;
    // Still running after its turn ended: it went on in the background.
    let background = running && this.ended_turns.contains(&item.turn);
    let title = if call.title.is_empty() { "Subagent".to_owned() } else { call.title.clone() };
    let (status, color) = match status {
        ItemStatus::Streaming if background => ("Running · in background".to_owned(), theme.muted_foreground),
        ItemStatus::Streaming => ("Running".to_owned(), theme.muted_foreground),
        ItemStatus::Failed => ("Failed".to_owned(), theme.danger),
        ItemStatus::Cancelled => ("Stopped".to_owned(), theme.muted_foreground),
        _ => ("Done".to_owned(), theme.success),
    };
    let steps = subagent_steps(call);
    let detail: Vec<String> = if running {
        steps.iter().rev().take(3).rev().map(|s| s.to_string()).collect()
    } else {
        call.output.lines().map(str::trim).filter(|l| !l.is_empty()).take(3).map(str::to_owned).collect()
    };
    let open = {
        let weak = weak.clone();
        move |window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.open_subagent(key, window, cx));
        }
    };
    let weak = weak.clone();
    crate::ui::focusable_row(v_flex().id(("task", key.0)), &crate::ui::row_focus(("task-focus", key.0), window, cx), open, theme)
        .mt_2()
        .p_3()
        .gap_1p5()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(if failed { theme.danger.opacity(0.5) } else { theme.border })
        .cursor_default()
        .hover(|s| s.bg(theme.muted.opacity(0.5)))
        .tooltip(|window, cx| Tooltip::new("Open the subagent’s transcript").build(window, cx))
        .on_click(move |_, window, cx| {
            let _ = weak.update(cx, |this, cx| this.open_subagent(key, window, cx));
        })
        .child(
            h_flex()
                .gap_2()
                .text_sm()
                .child(Icon::new(IconName::Bot).small().text_color(theme.muted_foreground))
                .child(div().text_xs().text_color(theme.muted_foreground).child("Subagent"))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(title))
                .when(running, |el| el.child(super::worklog::spinner(("task-spin", key.0), theme)))
                .child(div().flex_none().text_xs().text_color(color).child(status)),
        )
        // A workflow the subagent runs: its name and phases.
        .when_some(super::subagent::workflow_opening(&call.input), |el, opening| {
            let name = opening.name.clone().or(opening.description.clone()).unwrap_or_else(|| "Workflow".into());
            let phases = if opening.phases.is_empty() { String::new() } else { format!(" · {}", opening.phases.join(" → ")) };
            el.child(
                h_flex()
                    .pl_6()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::Workflow).xsmall())
                    .child(div().min_w_0().truncate().child(format!("Workflow started: {name}{phases}"))),
            )
        })
        .when(running && !steps.is_empty(), |el| {
            el.child(div().pl_6().text_xs().text_color(theme.muted_foreground).child(format!(
                "{} step{} so far",
                steps.len(),
                if steps.len() == 1 { "" } else { "s" }
            )))
        })
        .when(!detail.is_empty(), |el| {
            el.child(
                v_flex()
                    .pl_6()
                    .gap_0p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when(running, |el| el.font_family(theme.mono_font_family.clone()))
                    .children(detail.into_iter().map(|line| div().truncate().child(line))),
            )
        })
        .into_any_element()
}

fn render_fold(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    fold: &Fold,
    timeline: &orbit_net::state::Timeline,
    theme: &gpui_kit::component::Theme,
    window: &mut Window,
    cx: &App,
) -> impl IntoElement {
    let items: Vec<&Item> = fold.items.iter().filter_map(|id| timeline.get(*id)).collect();
    let steps = items.iter().filter(|i| matches!(i.body, ItemBody::Tool(_))).count();
    let failed = items.iter().filter(|i| matches!(i.body, ItemBody::Tool(_)) && i.status == ItemStatus::Failed).count();
    let subagents = items.iter().filter(|i| matches!(&i.body, ItemBody::Tool(c) if c.kind == ToolKind::Task)).count();
    let mut parts = Vec::new();
    let (icon, lead) = match fold.kind {
        FoldKind::Work => (Icon::new(Lucide::Wrench), "Worked".to_owned()),
        FoldKind::Attempt(number) => {
            let error = items.iter().find_map(|i| match &i.body {
                ItemBody::Notice { level: NoticeLevel::Error, text } => Some(text.lines().next().unwrap_or("").to_owned()),
                _ => None,
            });
            let stopped = items.iter().any(|i| matches!(&i.body, ItemBody::TurnEnd(s) if s.interrupted));
            let outcome = match (error, stopped) {
                (Some(error), _) => format!("failed: {error}"),
                (None, true) => "stopped".to_owned(),
                (None, false) => "ended early".to_owned(),
            };
            (Icon::new(Lucide::RotateCcw), format!("Attempt {number} {outcome}"))
        }
    };
    if steps > 0 {
        parts.push(format!("{steps} step{}", if steps == 1 { "" } else { "s" }));
    }
    if fold.kind == FoldKind::Work {
        let thoughts = items.iter().filter(|i| matches!(i.body, ItemBody::Reasoning { .. })).count();
        let notes = items.iter().filter(|i| matches!(i.body, ItemBody::Assistant { .. })).count();
        if thoughts > 0 {
            parts.push(format!("{thoughts} thought{}", if thoughts == 1 { "" } else { "s" }));
        }
        if notes > 0 {
            parts.push(format!("{notes} note{}", if notes == 1 { "" } else { "s" }));
        }
    }
    if subagents > 0 {
        parts.push(format!("{subagents} subagent{}", if subagents == 1 { "" } else { "s" }));
    }
    let key = fold.key;
    let open = fold.open;
    let weak = weak.clone();
    let fold_toggle = {
        let weak = weak.clone();
        move |_: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.toggle_fold(key, cx));
        }
    };
    crate::ui::focusable_row(h_flex().id(("fold", key.0)), &crate::ui::row_focus(("fold-focus", key.0), window, cx), fold_toggle, theme)
        .mt_2()
        .gap_1p5()
        .py_1()
        .px_1()
        // The text stays on the column's edge; the ring and hover reach past it.
        .mx_neg_1()
        .rounded(theme.radius)
        .text_sm()
        .text_color(theme.muted_foreground)
        .cursor_default()
        .hover(|s| s.text_color(theme.foreground))
        .on_click(move |_, _, cx| {
            let _ = weak.update(cx, |this, cx| this.toggle_fold(key, cx));
        })
        .child(icon.xsmall())
        .child(div().min_w_0().truncate().child(lead))
        .when(!parts.is_empty(), |el| el.child(format!("· {}", parts.join(" · "))))
        .when(failed > 0, |el| el.child(div().text_color(theme.danger).child(format!("· {failed} failed"))))
        .child(super::worklog::chevron(this, key, open, cx))
}

/// A handoff's one line: who to whom, and how the history was carried
/// (the strategy: turns in full, turns condensed).
pub fn handoff_line(h: &Handoff, pending: bool) -> String {
    let turns = format!("{} turn{} in full", h.turns, if h.turns == 1 { "" } else { "s" });
    let condensed = if h.condensed > 0 { format!(", {} condensed", h.condensed) } else { String::new() };
    let when = if pending { "goes with your next message" } else { "handed over" };
    format!("Context from {} to {} · {turns}{condensed}, about {} tokens · {when}", h.from, h.to, format::tokens(h.tokens as u64))
}

/// Whether a handoff still waits for the message it goes with: no message
/// was sent after it.
pub fn handoff_pending(items: &[Item], handoff: &Item) -> bool {
    !items.iter().any(|i| {
        i.id > handoff.id && i.status != ItemStatus::Queued && matches!(i.body, ItemBody::User(_))
    })
}

/// A handoff: the line, and the summary the new agent receives, on demand.
fn render_handoff(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    id: ItemId,
    h: &Handoff,
    pending: bool,
    theme: &gpui_kit::component::Theme,
) -> AnyElement {
    let open = this.expanded.contains(&id);
    let toggle = weak.clone();
    v_flex()
        .mt_2()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .px_3()
                .py_1p5()
                .text_sm()
                .text_color(if pending { theme.foreground } else { theme.muted_foreground })
                .child(Icon::new(Lucide::ArrowLeftRight).small())
                .child(div().flex_1().min_w_0().child(handoff_line(h, pending)))
                .child(
                    Button::new(("handoff-summary", id.0))
                        .ghost()
                        .xsmall()
                        .label(if open { "Hide summary" } else { "Show summary" })
                        .tooltip("Exactly what the new agent receives")
                        .on_click(move |_, _, cx| {
                            let _ = toggle.update(cx, |this, cx| this.toggle_expanded(id, cx));
                        }),
                ),
        )
        .when(open, |el| {
            el.child(
                div()
                    .mx_3()
                    .p_3()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.35))
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(h.context.clone()),
            )
        })
        .into_any_element()
}

/// A lifecycle divider: what happened, with a way to the other thread of
/// a fork.
fn render_lifecycle(weak: &WeakEntity<ThreadView>, id: ItemId, lifecycle: &Lifecycle, theme: &gpui_kit::component::Theme) -> AnyElement {
    let (icon, label, target): (Icon, SharedString, Option<ThreadId>) = match lifecycle {
        Lifecycle::NewSession => (Icon::new(Lucide::RotateCcw), "New session · the agent no longer sees the messages above".into(), None),
        Lifecycle::ForkedFrom { thread, .. } => (Icon::new(Lucide::GitFork), lifecycle.label().into(), Some(*thread)),
        Lifecycle::ForkedInto { thread, .. } => (Icon::new(Lucide::GitFork), lifecycle.label().into(), Some(*thread)),
        Lifecycle::Compacted { .. } => (Icon::new(Lucide::ListCollapse), lifecycle.label().into(), None),
        Lifecycle::FromQueue => return div().into_any_element(),
        Lifecycle::MergedFrom { thread, .. } | Lifecycle::MergedInto { thread, .. } => {
            (Icon::new(Lucide::GitMerge), lifecycle.label().into(), Some(*thread))
        }
        Lifecycle::MovedProject { .. } => (Icon::new(Lucide::FolderInput), lifecycle.label().into(), None),
    };
    h_flex()
        .pt_4()
        .pb_1()
        .gap_2()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(div().h_px().flex_1().bg(theme.border))
        .child(icon.xsmall())
        .child(div().min_w_0().truncate().child(label))
        .when_some(target, |el, thread| {
            let weak = weak.clone();
            el.child(
                Button::new(("lifecycle-open", id.0))
                    .ghost()
                    .xsmall()
                    .label("Open")
                    .tooltip("Open that thread")
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |_, cx| cx.emit(super::ThreadViewEvent::Open(thread)));
                    }),
            )
        })
        .child(div().h_px().flex_1().bg(theme.border))
        .into_any_element()
}

fn render_turn_end(
    this: &ThreadView,
    item: &Item,
    summary: &TurnSummary,
    busy: bool,
    theme: &gpui_kit::component::Theme,
) -> impl IntoElement {
    let id = item.id;
    let mut parts = vec![format::duration(summary.duration_ms)];
    let tokens = summary.usage.input_tokens + summary.usage.output_tokens;
    if tokens > 0 {
        parts.push(format!("{} tokens", format::tokens(tokens)));
    }
    let cost = format::cost(summary.usage.cost_micros);
    if !cost.is_empty() {
        parts.push(cost);
    }
    if summary.interrupted {
        parts.insert(0, "Stopped".into());
    }
    let files = summary.files.len();
    let (adds, dels) = summary.files.iter().fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
    let restorable = summary.base_checkpoint.is_some() && files > 0 && !busy;
    let (app, thread_id, turn) = (this.app.clone(), this.id, item.turn);
    let review_app = app.clone();
    v_flex()
        .mt_1()
        .gap_1()
        .group("turn-end")
        .child(
            h_flex()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(div().h_px().flex_1().bg(theme.border))
                // One run of facts, one separator: the files continue it.
                .child(
                    h_flex()
                        .gap_1()
                        .child(parts.join(" · "))
                        .when(files > 0, |el| {
                            el.child("·")
                                .child(format!("{files} file{}", if files == 1 { "" } else { "s" }))
                                .child(div().text_color(theme.success).child(format!("+{adds}")))
                                .child(div().text_color(theme.danger).child(format!("−{dels}")))
                        }),
                )
                .child(div().h_px().flex_1().bg(theme.border)),
        )
        .child(
            h_flex()
                .justify_center()
                .gap_1()
                .opacity(0.)
                .group_hover("turn-end", |s| s.opacity(1.))
                .when(files > 0, |el| {
                    el.child(
                        Button::new(("turn-review", id.0))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::FileDiff)
                            .label("Review changes")
                            .tooltip("This turn’s changes, file by file")
                            .on_click(move |_, window, cx| {
                                crate::review::open_at(review_app.clone(), thread_id, Some(DiffScope::Turn(turn)), window, cx)
                            }),
                    )
                })
                .when(restorable, |el| {
                    el.child(
                        Button::new(("turn-undo", id.0))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::RotateCcw)
                            .label("Undo turn…")
                            .tooltip("Put the files back the way they were before this turn. You can undo this too.")
                            .on_click(move |_, window, cx| crate::review::confirm_restore(app.clone(), thread_id, turn, window, cx)),
                    )
                })
                .child(
                    // The turn's span in the user's own telemetry receiver
                    // (Settings › Data & Privacy › Telemetry export).
                    Button::new(("turn-trace", id.0))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Copy)
                        .named_tooltip("Copy trace ID")
                        .on_click(move |_, window, cx| {
                            use gpui_kit::component::WindowExt as _;
                            let trace = orbit_core::telemetry::turn_trace_id(thread_id, turn);
                            cx.write_to_clipboard(ClipboardItem::new_string(trace));
                            window.push_notification("Trace ID copied", cx);
                        }),
                ),
        )
}

#[cfg(test)]
mod tests {
    #[test]
    fn code_block_actions_sit_on_the_first_line_inside_the_code_inset() {
        use super::code_actions_offset;
        use gpui_kit::px;
        // 13 px code: its first line's middle is 14 + 10.4 = 24.4 px down;
        // the kit's corner puts the row's middle at 8 + 10 = 18 px.
        let (top, right) = code_actions_offset(px(13.), px(16.));
        assert!((f32::from(top) - 6.4).abs() < 0.01, "{top:?}");
        assert_eq!(right, px(4.), "the last glyph on the code's 1 rem inset");
        // Big enough a rem that the corner is already lower: no lift above it.
        assert_eq!(code_actions_offset(px(13.), px(40.)).0, px(0.));
    }

    #[test]
    fn shell_blocks_are_pasted_without_enter() {
        use super::shell_input;
        // One command: as typed, prompt dropped, nothing that runs it.
        assert_eq!(shell_input("$ cargo test   \n"), "cargo test");
        // Several: one bracketed paste, comments and blank lines dropped,
        // lines joined with newlines (never carriage returns) and no Enter.
        assert_eq!(
            shell_input("# build it\n$ cargo build\n\n> cargo test -p orbit-app\nls\n"),
            "\x1b[200~cargo build\ncargo test -p orbit-app\nls\x1b[201~"
        );
        assert!(!shell_input("a\nb").contains('\r'));
        // A block can't end the paste early.
        assert_eq!(shell_input("echo a\x1b[201~\necho b"), "\x1b[200~echo a[201~\necho b\x1b[201~");
        assert_eq!(shell_input("# only a comment\n\n"), "");
    }

    #[test]
    fn team_mail_is_read_from_its_envelope() {
        let text = "<orbit-team-mail team=\"7\" count=\"2\">
<mail id=\"1\" from=\"w1 &quot;API&quot;\" kind=\"done\">
w1 finished.
</mail>
<mail id=\"2\" from=\"architect\" kind=\"message\" urgent=\"true\">
Stop editing users.rs
</mail>
</orbit-team-mail>
Team mail, delivered by Orbit.";
        let mail = super::team_mail(text).unwrap();
        assert_eq!(mail.len(), 2);
        assert_eq!((mail[0].from.as_str(), mail[0].kind.as_str(), mail[0].text.as_str()), ("w1 \"API\"", "done", "w1 finished."));
        assert!(mail[1].urgent && !mail[0].urgent);
        assert!(super::team_mail("Hello <mail>").is_none());
    }

    use std::collections::{HashMap, HashSet};

    use super::{
        Author, Fold, FoldKind, Layout, Options, ReplyStatus, Row, SteerBadge, authors, build, build_with, clipped, output_peek,
        reply_meta, splice, steer_badges, working_label, handoff_line, handoff_pending, skill_spans,
    };
    use crate::prefs::ToolVisibility;
    use orbit_proto::*;

    const EPOCH: u64 = 1_704_067_200_000;

    /// Items one minute apart; `at` jumps to a minute (1,440 a day).
    struct Builder {
        items: Vec<Item>,
        minute: u64,
    }

    impl Builder {
        fn new() -> Self {
            Self { items: Vec::new(), minute: 0 }
        }

        fn at(mut self, minute: u64) -> Self {
            self.minute = minute;
            self
        }

        fn push(mut self, turn: u32, body: ItemBody) -> Self {
            self.minute += 1;
            let id = ItemId(((self.minute * 60_000) << 20) + self.items.len() as u64);
            self.items.push(Item { id, turn, status: ItemStatus::Done, body });
            self
        }

        fn user(self, turn: u32, text: &str) -> Self {
            self.push(turn, ItemBody::User(UserMessage { text: text.into(), ..Default::default() }))
        }

        fn steer(self, turn: u32, text: &str) -> Self {
            self.push(turn, ItemBody::User(UserMessage { text: text.into(), steer: true, ..Default::default() }))
        }

        fn reply(self, turn: u32, text: &str) -> Self {
            self.push(turn, ItemBody::Assistant { text: text.into() })
        }

        fn thought(self, turn: u32) -> Self {
            self.push(turn, ItemBody::Reasoning { text: "hmm".into() })
        }

        fn tool(self, turn: u32, kind: ToolKind) -> Self {
            let call = ToolCall {
                call_id: String::new(),
                kind,
                name: "Bash".into(),
                title: "ls".into(),
                input: String::new(),
                output: String::new(),
                output_blob: None,
                exit_code: None,
                files: Vec::new(),
            };
            self.push(turn, ItemBody::Tool(call))
        }

        fn end(self, turn: u32) -> Self {
            self.push(turn, ItemBody::TurnEnd(TurnSummary::default()))
        }

        fn error(self, turn: u32) -> Self {
            self.push(turn, ItemBody::Notice { level: NoticeLevel::Error, text: "overloaded".into() })
        }

        fn ids(&self) -> Vec<ItemId> {
            self.items.iter().map(|i| i.id).collect()
        }

        fn layout(&self, busy: bool, open: &[ItemId]) -> Layout {
            let open: HashSet<ItemId> = open.iter().copied().collect();
            build(&self.items, busy, &open, |ms| ((ms - EPOCH) / 86_400_000) as i32)
        }
    }

    fn kinds(rows: &[Row]) -> Vec<&'static str> {
        rows.iter()
            .map(|r| match r {
                Row::Day(_) => "day",
                Row::User(_) => "user",
                Row::Assistant(_) => "reply",
                Row::Reasoning(_) => "thought",
                Row::Work { nested: false, .. } => "work",
                Row::Work { nested: true, .. } => "work*",
                Row::Task(_) => "task",
                Row::Plan(_) => "plan",
                Row::Request(_) => "request",
                Row::Notice(_) => "notice",
                Row::TurnEnd(_) => "end",
                Row::Fold(Fold { kind: FoldKind::Work, open: false, .. }) => "fold",
                Row::Fold(Fold { kind: FoldKind::Work, open: true, .. }) => "fold-open",
                Row::Fold(Fold { kind: FoldKind::Attempt(_), .. }) => "attempt",
                Row::Working => "working",
                Row::Earlier => "earlier",
                Row::Lifecycle(_) => "lifecycle",
                Row::Delivery(_) => "delivery",
                Row::EmptyReply(_) => "empty",
                Row::NewSince(_) => "new",
                Row::Created(_) => "created",
            })
            .collect()
    }

    impl Builder {
        fn status(mut self, status: ItemStatus) -> Self {
            self.items.last_mut().unwrap().status = status;
            self
        }

        fn lifecycle(self, turn: u32, l: Lifecycle) -> Self {
            self.push(turn, ItemBody::Lifecycle(l))
        }

        fn notice(self, turn: u32, text: &str) -> Self {
            self.push(turn, ItemBody::Notice { level: NoticeLevel::Info, text: text.into() })
        }

        fn layout_with(&self, busy: bool, opts: &Options) -> Layout {
            build_with(&self.items, busy, &HashSet::new(), |ms| ((ms - EPOCH) / 86_400_000) as i32, opts)
        }
    }

    #[test]
    fn a_notice_said_twice_in_a_row_shows_once() {
        let restart = "Orbit restarted while this thread was working.";
        let b = Builder::new().user(1, "go").tool(1, ToolKind::Command).notice(1, restart).notice(1, restart);
        assert_eq!(kinds(&b.layout(false, &[]).rows), vec!["user", "work", "notice"]);
        // Different words, or something between them, keep both.
        let other = Builder::new().user(1, "go").notice(1, restart).notice(1, "Continuing it.");
        assert_eq!(kinds(&other.layout(false, &[]).rows), vec!["user", "notice", "notice"]);
        let apart = Builder::new().user(1, "go").notice(1, restart).tool(1, ToolKind::Command).notice(1, restart);
        assert_eq!(kinds(&apart.layout(false, &[]).rows), vec!["user", "notice", "work", "notice"]);
    }

    #[test]
    fn a_turn_that_said_nothing_says_so() {
        let silent = Builder::new().user(1, "go").tool(1, ToolKind::Command).end(1);
        assert_eq!(kinds(&silent.layout(false, &[]).rows), vec!["user", "work", "empty", "end"]);
        let bare = Builder::new().user(1, "go").end(1);
        assert_eq!(kinds(&bare.layout(false, &[]).rows), vec!["user", "empty", "end"]);
        // Not while it runs, not when it failed, not for a compaction.
        assert!(!kinds(&Builder::new().user(1, "go").tool(1, ToolKind::Command).layout(true, &[]).rows).contains(&"empty"));
        assert!(!kinds(&Builder::new().user(1, "go").error(1).end(1).layout(false, &[]).rows).contains(&"empty"));
        let compacted = Builder::new().user(1, "/compact").lifecycle(1, Lifecycle::Compacted { before: 9, after: 1, auto: false }).end(1);
        assert_eq!(kinds(&compacted.layout(false, &[]).rows), vec!["user", "lifecycle", "end"]);
        // An answer is never "empty".
        assert!(!kinds(&turn().layout(false, &[]).rows).contains(&"empty"));
    }

    #[test]
    fn lifecycle_rows_stay_out_of_folds_and_never_start_an_attempt() {
        let b = Builder::new()
            .user(1, "go")
            .tool(1, ToolKind::Command)
            .lifecycle(1, Lifecycle::Compacted { before: 9, after: 1, auto: true })
            .tool(1, ToolKind::Read)
            .thought(1)
            .reply(1, "done")
            .end(1)
            .lifecycle(1, Lifecycle::ForkedInto { thread: ThreadId(9), title: "fork".into() });
        assert_eq!(kinds(&b.layout(false, &[]).rows), vec!["user", "work", "lifecycle", "fold", "reply", "end", "lifecycle"]);
        // A message sent from the queue is a badge, not a row.
        let q = Builder::new().user(1, "go").lifecycle(1, Lifecycle::FromQueue).steer(1, "also").reply(1, "ok").end(1);
        assert_eq!(kinds(&q.layout(false, &[]).rows), vec!["user", "user", "reply", "end"]);
    }

    #[test]
    fn tool_call_visibility_hides_steps_by_setting() {
        let b = Builder::new()
            .user(1, "go")
            .thought(1)
            .tool(1, ToolKind::Command)
            .tool(1, ToolKind::Read)
            .status(ItemStatus::Failed)
            .tool(1, ToolKind::Task)
            .reply(1, "halfway")
            .tool(1, ToolKind::Edit)
            .reply(1, "Done.");
        let rows = |tools| {
            let layout = b.layout_with(true, &Options { tools, ..Default::default() });
            let work: usize = layout.rows.iter().map(|r| if let Row::Work { items, .. } = r { items.len() } else { 0 }).sum();
            (kinds(&layout.rows), work)
        };
        assert_eq!(rows(ToolVisibility::ShowAll).1, 3);
        let (hide_ok, steps) = rows(ToolVisibility::HideSuccessful);
        assert_eq!(steps, 1, "only the failed step: {hide_ok:?}");
        assert!(hide_ok.contains(&"task"), "subagents stay");
        let (none, steps) = rows(ToolVisibility::HideAll);
        assert_eq!(steps, 0);
        assert!(none.contains(&"task") && none.contains(&"thought"));
        assert_eq!(rows(ToolVisibility::Zen).0, vec!["user", "reply", "working"], "your message and the answer so far");
    }

    #[test]
    fn the_new_divider_marks_what_happened_since_the_last_visit() {
        let b = Builder::new().user(1, "a").reply(1, "b").end(1).user(2, "c").reply(2, "d").end(2);
        let at = |ix: usize| b.items[ix].id.created_ms();
        let opts = |last, opened| Options { watermark: Some((last, opened)), ..Default::default() };
        // Left after turn 1; turn 2 happened since.
        let rows = b.layout_with(false, &opts(at(2), at(5) + 1)).rows;
        assert_eq!(kinds(&rows), vec!["user", "reply", "end", "new", "user", "reply", "end"]);
        // Nothing new: no divider. All of it new: no divider either.
        assert!(!kinds(&b.layout_with(false, &opts(at(5), at(5) + 1)).rows).contains(&"new"));
        assert!(!kinds(&b.layout_with(false, &opts(0, at(5) + 1)).rows).contains(&"new"));
        // What arrives while the reader is here is not "new since the last visit".
        assert!(!kinds(&b.layout_with(false, &opts(at(2), at(2) + 1)).rows).contains(&"new"));
    }

    #[test]
    fn steering_messages_say_how_they_reached_the_turn() {
        let b = Builder::new()
            .user(1, "go")
            .tool(1, ToolKind::Command)
            .steer(1, "also this")
            .reply(1, "on it")
            .lifecycle(1, Lifecycle::FromQueue)
            .steer(1, "and that");
        let ids = b.ids();
        let live = steer_badges(&b.items, true);
        assert_eq!(live[&ids[2]], SteerBadge::Steered, "the agent moved on since");
        assert_eq!(live[&ids[5]], SteerBadge::Waiting, "nothing since: not read yet");
        let settled = steer_badges(&b.items, false);
        assert_eq!(settled[&ids[5]], SteerBadge::FromQueue);
        assert!(!settled.contains_key(&ids[0]), "only steers get a badge");
    }

    #[test]
    fn a_reply_stopped_by_a_steer_says_it_was_cut_off() {
        let b = Builder::new().user(1, "go").reply(1, "I will now").status(ItemStatus::Cancelled).steer(1, "wait").reply(1, "ok").end(1);
        let meta = reply_meta(&b.items);
        assert_eq!(meta[&b.ids()[1]].status, ReplyStatus::CutBySteer);
        assert_eq!(meta[&b.ids()[3]].status, ReplyStatus::Done);
        // Finished before the steer: not cut off.
        let whole = Builder::new().user(1, "go").reply(1, "done").steer(1, "wait").reply(1, "ok").end(1);
        assert_eq!(reply_meta(&whole.items)[&whole.ids()[1]].status, ReplyStatus::Done);
    }

    #[test]
    fn messages_from_bots_and_automations_name_who_sent_them() {
        let b = Builder::new()
            .user(1, "nightly check")
            .reply(1, "ok")
            .end(1)
            .notice(1, "Sent via Slack by ana")
            .user(2, "can you look")
            .reply(2, "yes")
            .end(2)
            .user(3, "thanks");
        let ids = b.ids();
        let turns: HashMap<u32, String> = [(1, "Nightly".to_owned())].into();
        let (authors, absorbed) = authors(&b.items, &turns);
        assert_eq!(authors[&ids[0]], Author::Automation("Nightly".into()));
        assert_eq!(authors[&ids[4]], Author::Via { user: "ana".into(), channel: "Slack".into() });
        assert!(!authors.contains_key(&ids[7]), "you");
        assert_eq!(absorbed, [ids[3]].into());
        assert_eq!(authors[&ids[4]].label(), "ana via Slack");
        // The notice is the label now, not a row.
        let layout = b.layout_with(false, &Options { absorbed, ..Default::default() });
        assert!(!kinds(&layout.rows).contains(&"notice"));
    }

    #[test]
    fn the_live_line_counts_subagents_instead_of_working() {
        assert_eq!(working_label(false, false, 0), "Working");
        assert_eq!(working_label(false, false, 1), "Working · 1 subagent running");
        assert_eq!(working_label(false, false, 3), "Working · 3 subagents running");
        assert_eq!(working_label(false, true, 2), "Compacting the conversation…");
        assert_eq!(working_label(true, false, 2), "Waiting for you");
    }

    #[test]
    fn a_handoff_says_how_it_carried_the_history_and_whether_it_went() {
        let h = Handoff { from: "Claude Code".into(), to: "Codex".into(), turns: 3, condensed: 2, tokens: 4_200, context: "…".into() };
        let b = Builder::new().user(1, "a").reply(1, "b").end(1).push(1, ItemBody::Handoff(h.clone()));
        let item = b.items.last().unwrap().clone();
        assert!(handoff_pending(&b.items, &item));
        assert_eq!(handoff_line(&h, true), "Context from Claude Code to Codex · 3 turns in full, 2 condensed, about 4.2K tokens · goes with your next message");
        let sent = b.user(2, "go on");
        assert!(!handoff_pending(&sent.items, &item));
    }

    #[test]
    fn sent_messages_with_markdown_are_drawn_formatted() {
        use super::looks_like_markdown;
        for md in ["```rust\nfn a() {}\n```", "use `cargo test`", "- one\n- two", "1. first", "see [docs](https://x)", "**bold**", "# Title", "| a | b |"] {
            assert!(looks_like_markdown(md), "{md}");
        }
        for plain in ["fix the bug", "costs $5 - $10", "/review the PR", "it's 3.5 now", "a*b*c"] {
            assert!(!looks_like_markdown(plain), "{plain}");
        }
    }

    #[test]
    fn skill_names_are_found_where_the_agent_offers_them() {
        let commands = ["review", "/deploy", "pr-comments"];
        let text = "/review this, then $deploy. a/review and /unknown stay; /pr-comments.";
        let spans: Vec<&str> = skill_spans(text, &commands).into_iter().map(|r| &text[r]).collect();
        assert_eq!(spans, vec!["/review", "$deploy", "/pr-comments"]);
        assert!(skill_spans("/review", &[]).is_empty());
    }

    #[test]
    fn long_messages_clip_by_wrapped_lines() {
        assert!(!clipped("short"));
        assert!(!clipped(&"line\n".repeat(8)));
        assert!(clipped(&"line\n".repeat(9)));
        assert!(clipped(&"x".repeat(90 * 9)), "one long line wraps to nine");
    }

    fn turn() -> Builder {
        Builder::new()
            .user(1, "go")
            .thought(1)
            .tool(1, ToolKind::Command)
            .tool(1, ToolKind::Read)
            .reply(1, "looking")
            .tool(1, ToolKind::Edit)
            .reply(1, "Done: fixed it.")
            .end(1)
    }

    #[test]
    fn a_finished_turn_folds_its_work_and_never_its_answer() {
        let b = turn();
        let layout = b.layout(false, &[]);
        assert_eq!(kinds(&layout.rows), vec!["user", "fold", "reply", "end"]);
        assert_eq!(layout.rows[2], Row::Assistant(b.ids()[6]), "the last reply is the answer");
        // Everything before the answer is in the fold, for find to open.
        let key = b.ids()[1];
        assert!(b.ids()[1..6].iter().all(|id| layout.folded.get(id) == Some(&key)));

        let opened = b.layout(false, &[key]);
        assert_eq!(kinds(&opened.rows), vec!["user", "fold-open", "thought", "work*", "reply", "work*", "reply", "end"]);
        assert!(opened.folded.is_empty());
    }

    #[test]
    fn a_live_turn_shows_everything() {
        let b = Builder::new().user(1, "go").thought(1).tool(1, ToolKind::Command).reply(1, "so far");
        assert_eq!(kinds(&b.layout(true, &[]).rows), vec!["user", "thought", "work", "reply", "working"]);
    }

    #[test]
    fn a_single_work_log_folds_itself() {
        let b = Builder::new().user(1, "go").tool(1, ToolKind::Command).tool(1, ToolKind::Read).reply(1, "ok").end(1);
        assert_eq!(kinds(&b.layout(false, &[]).rows), vec!["user", "work", "reply", "end"]);
    }

    #[test]
    fn a_retry_folds_the_failed_attempt_and_shows_the_message_once() {
        let b = Builder::new()
            .user(1, "go")
            .tool(1, ToolKind::Command)
            .end(1)
            .error(1)
            .thought(1)
            .tool(1, ToolKind::Command)
            .reply(1, "worked this time")
            .end(1);
        let layout = b.layout(false, &[]);
        assert_eq!(kinds(&layout.rows), vec!["user", "attempt", "fold", "reply", "end"]);
        let Row::Fold(attempt) = &layout.rows[1] else { panic!() };
        assert_eq!(attempt.kind, FoldKind::Attempt(1));
        assert_eq!(attempt.items, b.ids()[1..4].to_vec(), "the attempt keeps its end and its error");
        let opened = b.layout(false, &[attempt.key]);
        assert_eq!(kinds(&opened.rows)[..5], ["user", "attempt", "work*", "end", "notice"]);
    }

    #[test]
    fn steering_messages_split_the_fold_and_stay_visible() {
        let b = Builder::new()
            .user(1, "go")
            .thought(1)
            .tool(1, ToolKind::Command)
            .steer(1, "use the other file")
            .thought(1)
            .tool(1, ToolKind::Edit)
            .reply(1, "done")
            .end(1);
        assert_eq!(kinds(&b.layout(false, &[]).rows), vec!["user", "fold", "user", "fold", "reply", "end"]);
    }

    #[test]
    fn a_queued_message_follows_the_turn_it_waited_for() {
        // "next" was sent (and got its id) while turn 1 was still running.
        let b = Builder::new().user(1, "first").user(2, "next").reply(1, "answer one").end(1).reply(2, "answer two").end(2);
        let rows = b.layout(false, &[]).rows;
        let ids = b.ids();
        assert_eq!(
            rows,
            vec![
                Row::User(ids[0]),
                Row::Assistant(ids[2]),
                Row::TurnEnd(ids[3]),
                Row::User(ids[1]),
                Row::Assistant(ids[4]),
                Row::TurnEnd(ids[5])
            ]
        );
    }

    #[test]
    fn subagents_get_their_own_row() {
        let b = Builder::new().user(1, "go").tool(1, ToolKind::Command).tool(1, ToolKind::Task).tool(1, ToolKind::Read);
        assert_eq!(kinds(&b.layout(true, &[]).rows), vec!["user", "work", "task", "work", "working"]);
    }

    #[test]
    fn days_are_marked_only_when_the_thread_spans_several() {
        let one_day = Builder::new().user(1, "a").reply(1, "b").end(1).user(2, "c");
        assert!(!kinds(&one_day.layout(false, &[]).rows).contains(&"day"));
        let two_days = Builder::new().user(1, "a").reply(1, "b").end(1).at(1_440 * 3).user(2, "c").reply(2, "d").end(2);
        assert_eq!(kinds(&two_days.layout(false, &[]).rows), vec!["day", "user", "reply", "end", "day", "user", "reply", "end"]);
    }

    #[test]
    fn a_splice_replaces_only_what_changed() {
        let r = |n: u64| Row::User(ItemId(n));
        assert_eq!(splice(&[r(1), r(2)], &[r(1), r(2)]), None);
        assert_eq!(splice(&[r(1), r(2)], &[r(1), r(2), r(3)]), Some((2..2, 1)));
        assert_eq!(splice(&[r(1), r(2), r(3)], &[r(1), r(3)]), Some((1..2, 0)));
        assert_eq!(splice(&[r(1), r(2), r(3)], &[r(1), r(7), r(8), r(3)]), Some((1..2, 2)));
        // Opening a fold above the reader inserts rows without touching the rest.
        assert_eq!(splice(&[r(1), r(5)], &[r(1), r(2), r(3), r(5)]), Some((1..1, 2)));
        assert_eq!(splice(&[r(1), r(1)], &[r(1)]), Some((1..2, 0)));
    }

    #[test]
    fn the_inline_peek_shows_the_end_of_long_output() {
        let call = ToolCall {
            call_id: String::new(),
            kind: ToolKind::Command,
            name: "Bash".into(),
            title: "build".into(),
            input: String::new(),
            output: (0..500).map(|i| format!("line {i}\n")).collect(),
            output_blob: None,
            exit_code: Some(1),
            files: Vec::new(),
        };
        let (peek, cut) = output_peek(&call);
        assert!(cut);
        assert!(peek.starts_with("line 440\n") && peek.ends_with("line 499\n"), "{}", &peek[..20]);
    }
}
