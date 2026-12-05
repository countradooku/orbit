//! The Inbox, as a Needs-you deck: one decision card per thread that waits
//! on the user, answered from the keyboard without opening the thread.
//!
//! * **Order is triage order.** Approvals, then questions, then failures,
//!   quota waits and finished results; newest first within each lane.
//! * **Cards never move under the pointer.** While the pointer is over the
//!   deck, cards that leave are removed but nothing reorders and new cards
//!   wait behind an "N new" pill; they slide in when the pointer leaves or
//!   the pill is clicked.
//! * **One key per decision.** `j`/`k` move, `1`–`9` pick an option, `a`
//!   takes the outlined (recommended) option, `A` approves every visible
//!   request of the same kind, `d` denies, `r` replies inline, `s` snoozes
//!   for an hour, `e` settles, Enter opens the thread. Snooze and settle can
//!   be undone from their toast.
//!
//! Selection follows the card, not its position, so a card arriving above
//! the selected one never changes what the next key acts on.
//!
//! A side chat's approval or question gets a card too, titled "Side chat ·
//! <its thread>": answered here like any other, it opens as its thread with
//! the side panel on that chat. Its other news (a result, a failure) stays
//! in the panel.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::state::ClientState;
use orbit_proto::*;

use crate::actions::*;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::shell::{Route, Workspace};
use crate::thread::display_title;
use crate::ui::{self, Attention, Glyph, RequestClass, StatusGlyph};
use crate::{format, thread_menu};

/// What a card asks of the user, in triage order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lane {
    Approval,
    Question,
    Failed,
    Quota,
    Unread,
}

impl Lane {
    fn of(thread: &Thread) -> Option<Lane> {
        if thread.archived || thread.snoozed_until.is_some() {
            return None;
        }
        // A side chat only asks here; its results show in its panel.
        if thread.side && Attention::of(thread) != Attention::Waiting {
            return None;
        }
        match Attention::of(thread) {
            Attention::Waiting => Some(match thread.pending.first().map(|p| RequestClass::of(&p.request.kind)) {
                Some(RequestClass::Question) | None => Lane::Question,
                Some(_) => Lane::Approval,
            }),
            // A failure is news until the thread is opened.
            Attention::Failed if thread.unread => Some(Lane::Failed),
            Attention::Failed => None,
            Attention::RateLimited => Some(Lane::Quota),
            Attention::Unread => Some(Lane::Unread),
            Attention::Working | Attention::Idle => None,
        }
    }
}

/// The deck's cards in triage order, and the settled threads that would
/// have a card (shown only as a count).
pub(crate) fn triage(state: &ClientState) -> (Vec<ThreadId>, Vec<ThreadId>) {
    let mut cards: Vec<(Lane, u64, ThreadId)> = Vec::new();
    let mut settled = Vec::new();
    for thread in state.threads.values() {
        let Some(lane) = Lane::of(thread) else { continue };
        if thread.settled_ms.is_some() {
            settled.push(thread.id);
            continue;
        }
        let since = thread.pending.first().map(|p| p.created_ms).unwrap_or(thread.updated_ms);
        cards.push((lane, since, thread.id));
    }
    cards.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.0.cmp(&b.2.0)));
    (cards.into_iter().map(|(_, _, id)| id).collect(), settled)
}

/// Merges a fresh triage into what is on screen. Unfrozen, the fresh order
/// wins. Frozen (pointer over the deck), cards keep their places, cards that
/// left are dropped, and new cards are held back.
pub(crate) fn merge_order(shown: &[ThreadId], fresh: &[ThreadId], frozen: bool) -> (Vec<ThreadId>, Vec<ThreadId>) {
    if !frozen {
        return (fresh.to_vec(), Vec::new());
    }
    let fresh_set: HashSet<ThreadId> = fresh.iter().copied().collect();
    let kept: Vec<ThreadId> = shown.iter().copied().filter(|id| fresh_set.contains(id)).collect();
    let kept_set: HashSet<ThreadId> = kept.iter().copied().collect();
    let held = fresh.iter().copied().filter(|id| !kept_set.contains(id)).collect();
    (kept, held)
}

/// Where a card opens: its thread, or for a side chat its parent, with the
/// side chat to show in the parent's panel.
pub(crate) fn destination(state: &ClientState, id: ThreadId) -> (ThreadId, Option<ThreadId>) {
    match state.threads.get(&id).filter(|t| t.side).and_then(|t| t.parent) {
        Some(parent) => (parent, Some(id)),
        None => (id, None),
    }
}

/// A card's title: a side chat names the thread it belongs to.
pub(crate) fn card_title(state: &ClientState, thread: &Thread) -> (Option<&'static str>, String) {
    match thread.parent.filter(|_| thread.side) {
        Some(parent) => {
            let parent = state.threads.get(&parent).map_or("its thread", display_title);
            (Some("Side chat"), parent.to_owned())
        }
        None => (None, display_title(thread).to_owned()),
    }
}

/// The card to select after `gone` left: the one that followed it, else the
/// one before.
pub(crate) fn next_after(before: &[ThreadId], gone: ThreadId, now: &[ThreadId]) -> Option<ThreadId> {
    let at = before.iter().position(|id| *id == gone)?;
    before[at + 1..].iter().chain(before[..at].iter().rev()).find(|id| now.contains(id)).copied()
}

/// What picking an option does.
#[derive(Clone, Debug, PartialEq)]
enum Choice {
    Decide(Decision),
    /// Toggle one answer of a multi-select question.
    Toggle(usize),
    /// Send the multi-select answers picked so far.
    SendPicked,
    Reply,
    Open,
    MarkRead,
    Settle,
    SnoozeUntil(u64),
}

#[derive(Clone, Debug)]
struct Opt {
    label: SharedString,
    choice: Choice,
    recommended: bool,
}

fn opt(label: impl Into<SharedString>, choice: Choice, recommended: bool) -> Opt {
    Opt { label: label.into(), choice, recommended }
}

/// The options a card offers, numbered 1–9 in this order.
fn options(thread: &Thread, picked: Option<&BTreeSet<usize>>) -> Vec<Opt> {
    if let Some(pending) = thread.pending.first() {
        return match &pending.request.kind {
            RequestKind::Command { .. } | RequestKind::FileChange { .. } | RequestKind::Tool { .. } => vec![
                opt("Allow", Choice::Decide(Decision::Allow), true),
                opt("Allow for this session", Choice::Decide(Decision::AllowForSession), false),
                opt("Deny", Choice::Decide(Decision::Deny { feedback: String::new() }), false),
            ],
            // The value or the machine is given in the thread itself.
            RequestKind::Secret { .. } | RequestKind::Link { .. } => vec![
                opt("Open thread", Choice::Open, true),
                opt("Decline", Choice::Decide(Decision::Deny { feedback: String::new() }), false),
            ],
            RequestKind::Plan { .. } => vec![
                opt("Approve plan", Choice::Decide(Decision::Allow), true),
                opt("Keep planning", Choice::Decide(Decision::Deny { feedback: String::new() }), false),
            ],
            RequestKind::Question { options, multi_select, .. } => {
                let recommended = options
                    .iter()
                    .position(|o| format!("{} {}", o.label, o.description).to_lowercase().contains("recommended"))
                    .unwrap_or(0);
                let mut out: Vec<Opt> = options
                    .iter()
                    .take(8)
                    .enumerate()
                    .map(|(ix, option)| {
                        let choice = if *multi_select {
                            Choice::Toggle(ix)
                        } else {
                            Choice::Decide(Decision::Answer { text: option.label.clone() })
                        };
                        opt(option.label.clone(), choice, !*multi_select && ix == recommended)
                    })
                    .collect();
                if *multi_select {
                    let count = picked.map_or(0, BTreeSet::len);
                    out.push(opt(
                        if count == 0 { "Send".to_owned() } else { format!("Send {count} picked") },
                        Choice::SendPicked,
                        count > 0,
                    ));
                } else if out.is_empty() {
                    out.push(opt("Answer…", Choice::Reply, true));
                }
                out
            }
        };
    }
    match &thread.status {
        ThreadStatus::Failed { .. } => {
            vec![opt("Open thread", Choice::Open, true), opt("Settle", Choice::Settle, false)]
        }
        ThreadStatus::RateLimited { resets_ms } if *resets_ms > now_ms() => vec![
            opt("Open thread", Choice::Open, true),
            opt("Snooze until it resets", Choice::SnoozeUntil(*resets_ms), false),
        ],
        ThreadStatus::RateLimited { .. } => vec![opt("Open thread", Choice::Open, true)],
        _ => vec![
            opt("Open thread", Choice::Open, true),
            opt("Mark read", Choice::MarkRead, false),
            opt("Settle", Choice::Settle, false),
        ],
    }
}

const ENTER: Duration = Duration::from_millis(160);
const SNOOZE: Duration = Duration::from_secs(3600);


pub struct InboxView {
    app: Entity<AppState>,
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// Cards in the order shown.
    order: Vec<ThreadId>,
    /// New cards waiting for the pointer to leave.
    held: Vec<ThreadId>,
    settled: Vec<ThreadId>,
    show_settled: bool,
    selected: Option<ThreadId>,
    hovered: bool,
    /// Cards that just arrived, for their entrance.
    arrived: HashMap<ThreadId, (u32, Instant)>,
    arrivals: u32,
    reply: Entity<InputState>,
    replying: Option<ThreadId>,
    /// Answers picked so far on multi-select questions.
    picked: HashMap<RequestId, BTreeSet<usize>>,
    _subscriptions: Vec<Subscription>,
}

impl InboxView {
    pub fn new(app: Entity<AppState>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reply = cx.new(|cx| InputState::new(window, cx).placeholder("Answer…"));
        crate::voice::register_field(crate::voice::Field::input(&reply), cx);
        let subscriptions = vec![
            cx.observe(&app, |this, _, cx| {
                this.sync(cx);
                cx.notify();
            }),
            cx.subscribe_in(&reply, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.send_reply(window, cx);
                }
            }),
        ];
        let mut view = Self {
            app,
            workspace,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            order: Vec::new(),
            held: Vec::new(),
            settled: Vec::new(),
            show_settled: false,
            selected: None,
            hovered: false,
            arrived: HashMap::new(),
            arrivals: 0,
            reply,
            replying: None,
            picked: HashMap::new(),
            _subscriptions: subscriptions,
        };
        view.sync(cx);
        view
    }

    /// Focuses the deck so its keys work (the Inbox route calls this).
    pub fn focus(view: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let handle = view.read(cx).focus.clone();
        handle.focus(window, cx);
    }

    /// How many threads wait on the user: requests only, not results.
    pub fn waiting(state: &ClientState) -> usize {
        state
            .threads
            .values()
            .filter(|t| !t.archived && t.snoozed_until.is_none() && Attention::of(t) == Attention::Waiting)
            .count()
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let state = self.app.read(cx).state();
        let (fresh, settled) = triage(state);
        self.settled = settled;
        let before = self.order.clone();
        let (order, held) = merge_order(&self.order, &fresh, self.hovered);
        let now = Instant::now();
        if !before.is_empty() {
            let known: HashSet<ThreadId> = before.iter().copied().collect();
            for id in order.iter().filter(|id| !known.contains(id)) {
                self.arrivals += 1;
                self.arrived.insert(*id, (self.arrivals, now));
            }
        }
        self.arrived.retain(|_, (_, at)| now.duration_since(*at) < ENTER * 3);
        // Selection follows its card; if the card left, take its neighbour.
        if let Some(selected) = self.selected
            && !order.contains(&selected)
        {
            self.selected = next_after(&before, selected, &order).or_else(|| order.first().copied());
        }
        if self.replying.is_some_and(|id| !order.contains(&id)) {
            self.replying = None;
        }
        let live: HashSet<RequestId> =
            state.threads.values().flat_map(|t| t.pending.iter().map(|p| p.request.id)).collect();
        self.picked.retain(|id, _| live.contains(id));
        self.order = order;
        self.held = held;
    }

    fn set_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.hovered == hovered {
            return;
        }
        self.hovered = hovered;
        if !hovered {
            self.sync(cx);
            cx.notify();
        }
    }

    fn show_held(&mut self, cx: &mut Context<Self>) {
        let hovered = std::mem::replace(&mut self.hovered, false);
        self.sync(cx);
        self.hovered = hovered;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn selected_ix(&self) -> Option<usize> {
        self.selected.and_then(|id| self.order.iter().position(|t| *t == id))
    }

    fn select_ix(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(id) = self.order.get(ix).copied() {
            self.selected = Some(id);
            // The header sits above the cards.
            self.scroll.scroll_to_item(ix + 1);
            cx.notify();
        }
    }

    fn thread(&self, id: ThreadId, cx: &App) -> Option<Thread> {
        self.app.read(cx).state().threads.get(&id).cloned()
    }

    /// The card the keys act on: the selected one, else the first.
    fn current(&self, cx: &App) -> Option<Thread> {
        self.selected
            .filter(|id| self.order.contains(id))
            .or_else(|| self.order.first().copied())
            .and_then(|id| self.thread(id, cx))
    }

    fn open(&self, id: ThreadId, window: &mut Window, cx: &mut App) {
        let (thread, side) = destination(self.app.read(cx).state(), id);
        if let Some(side) = side {
            crate::thread::side::show_chat(thread, side, cx);
        }
        let _ = self.workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(thread), window, cx));
    }

    fn patch(&self, id: ThreadId, patch: ThreadPatch, window: &mut Window, cx: &mut App) {
        self.app.update(cx, |app, cx| app.run(Command::UpdateThread { id, patch }, window, cx));
    }

    fn resolve(&self, thread: ThreadId, request: RequestId, decision: Decision, window: &mut Window, cx: &mut App) {
        self.app.update(cx, |app, cx| app.run(Command::Resolve { thread, request, decision }, window, cx));
    }

    /// Runs option `index` of the card for `id`.
    fn pick(&mut self, id: ThreadId, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.thread(id, cx) else { return };
        let request = thread.pending.first().map(|p| p.request.id);
        let picked = request.and_then(|r| self.picked.get(&r));
        let Some(option) = options(&thread, picked).into_iter().nth(index) else { return };
        self.selected = Some(id);
        self.run(&thread, option.choice, window, cx);
    }

    fn run(&mut self, thread: &Thread, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let id = thread.id;
        let request = thread.pending.first().map(|p| (p.request.id, &p.request.kind));
        match choice {
            Choice::Decide(decision) => {
                if let Some((request, _)) = request {
                    self.resolve(id, request, decision, window, cx);
                }
            }
            Choice::Toggle(ix) => {
                if let Some((request, _)) = request {
                    let set = self.picked.entry(request).or_default();
                    if !set.remove(&ix) {
                        set.insert(ix);
                    }
                    cx.notify();
                }
            }
            Choice::SendPicked => {
                if let Some((request, RequestKind::Question { options, .. })) = request {
                    let picked = self.picked.remove(&request).unwrap_or_default();
                    if picked.is_empty() {
                        self.start_reply(id, window, cx);
                        return;
                    }
                    let text = picked.iter().filter_map(|ix| options.get(*ix).map(|o| o.label.clone())).collect::<Vec<_>>().join("\n");
                    self.resolve(id, request, Decision::Answer { text }, window, cx);
                }
            }
            Choice::Reply => self.start_reply(id, window, cx),
            Choice::Open => self.open(id, window, cx),
            Choice::MarkRead => self.patch(id, ThreadPatch { unread: Some(false), ..Default::default() }, window, cx),
            Choice::Settle => self.settle(thread, window, cx),
            Choice::SnoozeUntil(until) => self.snooze(thread, until, window, cx),
        }
    }

    /// Settles with an undo notice (`crate::undo`, also `mod-z`).
    fn settle(&mut self, thread: &Thread, window: &mut Window, cx: &mut Context<Self>) {
        let patch = ThreadPatch { settled: Some(true), ..Default::default() };
        crate::undo::patch_with_undo(&self.app, std::slice::from_ref(thread), patch, "Settled", None, window, cx);
    }

    /// Snoozes with an undo notice.
    fn snooze(&mut self, thread: &Thread, until: u64, window: &mut Window, cx: &mut Context<Self>) {
        crate::thread_menu::snooze(&self.app, std::slice::from_ref(thread), until, window, cx);
    }

    fn start_reply(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.thread(id, cx) else { return };
        let placeholder = match thread.pending.first().map(|p| RequestClass::of(&p.request.kind)) {
            Some(RequestClass::Question) => "Answer in your own words…",
            Some(_) => "Tell the agent what to do instead…",
            None => "Reply to the agent…",
        };
        self.selected = Some(id);
        self.replying = Some(id);
        self.reply.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_placeholder(placeholder, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn cancel_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.replying.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn send_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.replying else { return };
        let text = self.reply.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let Some(thread) = self.thread(id, cx) else { return };
        match thread.pending.first() {
            Some(pending) => {
                let decision = match &pending.request.kind {
                    RequestKind::Question { .. } => Decision::Answer { text },
                    _ => Decision::Deny { feedback: text },
                };
                self.resolve(id, pending.request.id, decision, window, cx);
            }
            None => self.app.update(cx, |app, cx| {
                app.run(Command::Send { thread: id, text, attachments: Vec::new(), steer: false }, window, cx)
            }),
        }
        self.reply.update(cx, |input, cx| input.set_value("", window, cx));
        self.cancel_reply(window, cx);
    }

    /// The requests "allow all of this kind" would resolve for the current
    /// card: the same kind, on cards the user can see.
    fn same_kind(&self, cx: &App) -> Option<(RequestClass, Vec<(ThreadId, RequestId)>)> {
        let thread = self.current(cx)?;
        let class = RequestClass::of(&thread.pending.first()?.request.kind);
        if !class.is_approval() {
            return None;
        }
        let state = self.app.read(cx).state();
        let all = self
            .order
            .iter()
            .filter_map(|id| state.threads.get(id))
            .flat_map(|t| t.pending.iter().map(move |p| (t.id, p)))
            .filter(|(_, p)| RequestClass::of(&p.request.kind) == class)
            .map(|(t, p)| (t, p.request.id))
            .collect();
        Some((class, all))
    }

    // ── Actions ──────────────────────────────────────────────────────────

    fn next(&mut self, _: &DeckNext, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.selected_ix().map_or(0, |ix| (ix + 1).min(self.order.len().saturating_sub(1)));
        self.select_ix(ix, cx);
    }

    fn previous(&mut self, _: &DeckPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.selected_ix().map_or(0, |ix| ix.saturating_sub(1));
        self.select_ix(ix, cx);
    }

    fn pick_action(&mut self, action: &DeckPick, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.current(cx) {
            self.pick(thread.id, action.index, window, cx);
        }
    }

    fn approve(&mut self, _: &DeckApprove, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.current(cx) else { return };
        let picked = thread.pending.first().and_then(|p| self.picked.get(&p.request.id));
        if let Some(ix) = options(&thread, picked).iter().position(|o| o.recommended) {
            self.pick(thread.id, ix, window, cx);
        }
    }

    fn approve_all(&mut self, _: &DeckApproveAllOfKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some((class, requests)) = self.same_kind(cx) else { return };
        for (thread, request) in &requests {
            self.resolve(*thread, *request, Decision::Allow, window, cx);
        }
        let n = requests.len();
        let message = if n == 1 { "Allowed the request".to_owned() } else { format!("Allowed {n} {}", class.plural()) };
        window.push_notification(Notification::success(message), cx);
    }

    fn deny(&mut self, _: &DeckDeny, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.current(cx) else { return };
        if let Some(pending) = thread.pending.first() {
            self.resolve(thread.id, pending.request.id, Decision::Deny { feedback: String::new() }, window, cx);
        }
    }

    fn reply_action(&mut self, _: &DeckReply, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.current(cx) {
            self.start_reply(thread.id, window, cx);
        }
    }

    fn snooze_action(&mut self, _: &DeckSnooze, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.current(cx) {
            let until = now_ms() + SNOOZE.as_millis() as u64;
            self.snooze(&thread, until, window, cx);
        }
    }

    fn settle_action(&mut self, _: &DeckSettle, window: &mut Window, cx: &mut Context<Self>) {
        // A side chat has no life of its own to settle: answer or open it.
        if let Some(thread) = self.current(cx).filter(|t| !t.side) {
            self.settle(&thread, window, cx);
        }
    }

    fn open_action(&mut self, _: &DeckOpen, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.current(cx) {
            self.open(thread.id, window, cx);
        }
    }

    // ── Rendering ────────────────────────────────────────────────────────

    fn render_card(&self, thread: &Thread, selected: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let id = thread.id;
        let focused = self.focus.contains_focused(window, cx);
        let project = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p));
        let pending = thread.pending.first();
        let picked = pending.and_then(|p| self.picked.get(&p.request.id));
        let opts = options(thread, picked);
        let since = pending.map(|p| p.created_ms).unwrap_or(thread.updated_ms);

        let (kind, title) = card_title(state, thread);
        let header = h_flex()
            .gap_2()
            .child(StatusGlyph::new(("deck-glyph", id.0), thread, state))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .text_sm()
                    .when_some(kind, |el, kind| {
                        el.child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(Lucide::MessagesSquare).xsmall())
                                .child(kind)
                                .child("·"),
                        )
                    })
                    .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(title)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when_some(project, |el, p| el.child(ui::Monogram::new(p.name.clone(), p.id.0)).child(p.name.clone()))
                    .when_some(thread.workspace.branch.clone(), |el, branch| {
                        el.child("·").child(div().max_w(rems(12.)).truncate().font_family(theme.mono_font_family.clone()).child(branch))
                    })
                    .child("·")
                    .child(format::relative_time(since, now_ms())),
            );

        let body = self.render_body(thread, &theme);
        let more = thread.pending.len().saturating_sub(1);

        let replying = self.replying == Some(id);
        let buttons = h_flex().flex_1().flex_wrap().gap_1p5().children(opts.iter().enumerate().map(|(n, option)| {
            let choice = option.choice.clone();
            let checked = matches!(option.choice, Choice::Toggle(ix) if picked.is_some_and(|p| p.contains(&ix)));
            // While a reply is open, Enter sends it: no option is the default.
            let strong = option.recommended && selected && !replying;
            // The keys act on the selected card only, so only it shows them.
            let button = Button::new(("deck-opt", id.0 ^ ((n as u64 + 1) << 56)))
                .small()
                .accessibility_label(option.label.clone())
                .child(
                    h_flex()
                        .gap_1p5()
                        .when(selected, |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(if strong { theme.primary_foreground.opacity(0.75) } else { theme.muted_foreground })
                                    .child((n + 1).to_string()),
                            )
                        })
                        .when(checked, |el| el.child(Icon::new(IconName::Check).xsmall()))
                        .child(option.label.clone()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let Some(thread) = this.thread(id, cx) else { return };
                    this.selected = Some(id);
                    this.run(&thread, choice.clone(), window, cx);
                }));
            match (option.recommended, strong) {
                (true, true) => button.primary(),
                (true, false) => button.outline(),
                _ => button.selected(checked),
            }
            .into_any_element()
        }));

        let arrival = self.arrived.get(&id).copied();
        let app = self.app.clone();
        // A side chat's card offers its thread's menu: that is what it names.
        let menu_thread = match thread.parent.filter(|_| thread.side).and_then(|p| state.threads.get(&p)) {
            Some(parent) => parent.clone(),
            None => thread.clone(),
        };
        let menu_path = project.map(|p| p.path.clone());

        let card = v_flex()
            .id(("deck-card", id.0))
            .w_full()
            .p_3()
            .gap_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(if selected && focused { theme.ring } else { theme.border })
            .bg(if selected { theme.list_active } else { theme.group_box })
            .cursor_default()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = Some(id);
                this.focus.focus(window, cx);
                cx.notify();
            }))
            .context_menu(move |menu, _, cx| thread_menu::build(menu, &app, &menu_thread, menu_path.clone(), cx))
            .child(header)
            .children(body)
            .child(h_flex().gap_2().child(buttons).when(more > 0, |el| {
                el.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{more} more request{} after this", if more == 1 { "" } else { "s" })),
                )
            }))
            .when(replying, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.reply).small()))
                        .child(
                            Button::new(("deck-send", id.0))
                                .small()
                                .primary()
                                .icon(Icon::new(Lucide::Send))
                                .label("Send")
                                .on_click(cx.listener(|this, _, window, cx| this.send_reply(window, cx))),
                        )
                        .child(
                            Button::new(("deck-cancel", id.0))
                                .small()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| this.cancel_reply(window, cx))),
                        ),
                )
            });
        match arrival {
            Some((generation, _)) => ui::animate(
                card,
                ElementId::NamedInteger("deck-enter".into(), id.0 ^ ((generation as u64) << 48)),
                Animation::new(ENTER).with_easing(ease_out_quint()),
                1.,
                |el, t| el.opacity(t).mt(rems(-0.5 * (1.0 - t))),
                cx,
            ),
            None => card.into_any_element(),
        }
    }

    /// The question or request, with what the user needs to decide.
    fn render_body(&self, thread: &Thread, theme: &gpui_kit::component::Theme) -> Option<AnyElement> {
        let code = |text: String, lines: usize| {
            div()
                .w_full()
                .px_2p5()
                .py_1p5()
                .rounded(theme.radius)
                .bg(theme.background)
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .line_clamp(lines)
                .child(text)
        };
        let caption = |text: String| div().text_sm().line_clamp(3).child(text);
        let muted = |text: String| div().text_xs().text_color(theme.muted_foreground).truncate().child(text);
        if let Some(pending) = thread.pending.first() {
            let el = match &pending.request.kind {
                RequestKind::Command { command, cwd, reason } => v_flex()
                    .gap_1p5()
                    .child(caption(if reason.is_empty() { "Wants to run a command".into() } else { clip(reason, 140) }))
                    .child(code(command.clone(), 4))
                    .when(!cwd.is_empty(), |el| el.child(muted(format!("in {cwd}")))),
                RequestKind::FileChange { path, diff } => v_flex()
                    .gap_1p5()
                    .child(caption(format!("Wants to change {path}")))
                    .when(!diff.trim().is_empty(), |el| el.child(code(diff_excerpt(diff, 6), 6))),
                RequestKind::Tool { name, input } => v_flex()
                    .gap_1p5()
                    .child(caption(format!("Wants to use {name}")))
                    .when(!input.trim().is_empty() && input.trim() != "{}", |el| el.child(code(clip(input, 400), 3))),
                RequestKind::Question { header, question, options, .. } => {
                    // The question's header, and the first option's preview.
                    let preview = options.iter().find(|o| !o.preview.trim().is_empty());
                    v_flex()
                        .gap_1p5()
                        .when(!header.is_empty(), |el| el.child(caption(header.clone())))
                        .child(div().text_sm().line_clamp(4).child(clip(question, 280)))
                        .when_some(preview, |el, o| el.child(muted(format!("Preview · {}", o.label))).child(code(clip(&o.preview, 400), 6)))
                }
                RequestKind::Secret { name, prompt } => v_flex()
                    .gap_1p5()
                    .child(caption(format!("Asks for the secret {name}")))
                    .when(!prompt.is_empty(), |el| el.child(muted(clip(prompt, 200)))),
                RequestKind::Link { machine, reason } => v_flex()
                    .gap_1p5()
                    .child(caption(if machine.is_empty() { "Asks to link a machine".into() } else { format!("Asks to link {machine}") }))
                    .when(!reason.is_empty(), |el| el.child(muted(clip(reason, 200)))),
                RequestKind::Plan { plan } => v_flex()
                    .gap_1p5()
                    .child(caption("Has a plan for you to approve".into()))
                    .child(div().text_xs().text_color(theme.muted_foreground).line_clamp(5).child(clip(plan, 600))),
            };
            return Some(el.into_any_element());
        }
        match &thread.status {
            ThreadStatus::Failed { message } => {
                // The octagon glyph already says it failed; the message reads as text.
                Some(div().text_sm().line_clamp(3).child(clip(message, 280)).into_any_element())
            }
            ThreadStatus::RateLimited { resets_ms } => Some(
                div().text_sm().text_color(theme.muted_foreground).child(format::resets_at(*resets_ms, now_ms())).into_any_element(),
            ),
            _ => None,
        }
    }

    fn render_legend(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let thread = self.current(cx);
        let kind = self.same_kind(cx);
        let approval = thread
            .as_ref()
            .and_then(|t| t.pending.first())
            .is_some_and(|p| RequestClass::of(&p.request.kind).is_approval());
        let opts = thread.as_ref().map_or_else(Vec::new, |t| {
            let picked = t.pending.first().and_then(|p| self.picked.get(&p.request.id));
            options(t, picked)
        });
        let item = |keys: AnyElement, label: SharedString| {
            h_flex().gap_1().child(keys).child(div().text_xs().text_color(theme.muted_foreground).child(label))
        };
        let caps = |action: &dyn Action, fallback: &'static str, cx: &App| ui::keycaps(action, cx).unwrap_or_else(|| ui::keycap(fallback));
        let mut legend = h_flex()
            .flex_wrap()
            .gap_x_3()
            .gap_y_1()
            .child(item(h_flex().gap_0p5().child(caps(&DeckNext, "j", cx)).child(caps(&DeckPrevious, "k", cx)).into_any_element(), "Move".into()));
        // The digits the selected card has, not always 1–9.
        if let Some(keys) = pick_keys(opts.len()) {
            legend = legend.child(item(keys, "Pick".into()));
        }
        if approval {
            legend = legend.child(item(caps(&DeckApprove, "a", cx), "Allow".into()));
            if let Some((class, all)) = kind.filter(|(_, all)| all.len() > 1) {
                legend = legend.child(item(
                    caps(&DeckApproveAllOfKind, "shift-a", cx),
                    format!("Allow all {} {}", all.len(), class.plural()).into(),
                ));
            }
            legend = legend.child(item(caps(&DeckDeny, "d", cx), "Deny".into()));
        } else if let Some(label) = recommended_hint(&opts) {
            // `a` takes the outlined option: name it.
            legend = legend.child(item(caps(&DeckApprove, "a", cx), label));
        }
        let side = thread.as_ref().is_some_and(|t| t.side);
        legend
            .child(item(caps(&DeckReply, "r", cx), "Reply".into()))
            .child(item(caps(&DeckSnooze, "s", cx), "Snooze 1 hour".into()))
            .when(!side, |el| el.child(item(caps(&DeckSettle, "e", cx), "Settle".into())))
            .child(item(caps(&DeckOpen, "enter", cx), "Open".into()))
    }

    /// The settled threads that would have a card: a toggle with their
    /// count, then (open) one row each.
    fn render_settled(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let n = self.settled.len();
        if n == 0 {
            return Vec::new();
        }
        let theme = cx.theme().clone();
        let open = self.show_settled;
        let mut out = vec![
            h_flex()
                .py_1()
                .child(
                    Button::new("deck-settled")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }))
                        .label(format!("{n} settled"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_settled = !this.show_settled;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        ];
        if !open {
            return out;
        }
        for id in self.settled.clone() {
            let Some(thread) = self.thread(id, cx) else { continue };
            out.push(
                h_flex()
                    .id(("deck-settled-row", id.0))
                    .h_8()
                    .px_2()
                    .gap_2()
                    .rounded(theme.radius)
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .cursor_default()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(cx.listener(move |this, _, window, cx| this.open(id, window, cx)))
                    .child(StatusGlyph::glyph(("deck-settled-glyph", id.0), Glyph::of(&thread)))
                    .child(div().flex_1().min_w_0().truncate().child(display_title(&thread).to_owned()))
                    .into_any_element(),
            );
        }
        out
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let row = |keys: AnyElement, text: &'static str| {
            h_flex()
                .gap_3()
                .child(h_flex().w(rems(6.)).justify_end().child(keys))
                .child(div().text_sm().text_color(theme.muted_foreground).child(text))
        };
        let caps = |action: &dyn Action, fallback: &'static str, cx: &App| ui::keycaps(action, cx).unwrap_or_else(|| ui::keycap(fallback));
        let lesson = v_flex()
            .mt_4()
            .gap_1p5()
            .child(row(
                h_flex().gap_0p5().child(caps(&DeckNext, "j", cx)).child(caps(&DeckPrevious, "k", cx)).into_any_element(),
                "Move between cards",
            ))
            .child(row(
                h_flex().gap_0p5().text_xs().child(ui::keycap("1")).child("–").child(ui::keycap("9")).into_any_element(),
                "Pick an answer",
            ))
            .child(row(caps(&DeckApprove, "a", cx), "Allow, or take the recommended answer"))
            .child(row(caps(&DeckApproveAllOfKind, "shift-a", cx), "Allow every request of the same kind"))
            .child(row(caps(&DeckSnooze, "s", cx), "Snooze for an hour"))
            .child(row(caps(&DeckSettle, "e", cx), "Settle: done for now"))
            .child(row(caps(&GoInbox, "mod-i", cx), "Come back here from anywhere"));
        ui::empty_state(
            Icon::new(Lucide::CheckCheck),
            "Nothing needs you",
            "When an agent asks for approval, has a question, fails or finishes, it lands here as a card you can answer without opening the thread.",
            Some(lesson.into_any_element()),
            cx,
        )
        .into_any_element()
    }
}


/// At most `max` characters, cut at a character boundary with an ellipsis.
pub(crate) fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_owned(),
    }
}

/// The digit keys of a card with `count` options: `1`, or `1`–`n`.
fn pick_keys(count: usize) -> Option<AnyElement> {
    const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
    match count.min(DIGITS.len()) {
        0 => None,
        1 => Some(ui::keycap(DIGITS[0])),
        n => Some(h_flex().gap_0p5().text_xs().child(ui::keycap(DIGITS[0])).child("–").child(ui::keycap(DIGITS[n - 1])).into_any_element()),
    }
}

/// What `a` does on a card that is not an approval: the outlined option,
/// by its label. `None` when that option opens the thread, which Enter
/// already says.
fn recommended_hint(opts: &[Opt]) -> Option<SharedString> {
    let option = opts.iter().find(|o| o.recommended)?;
    (option.choice != Choice::Open).then(|| clip(&option.label, 28).into())
}

/// The deck's summary line: what the cards ask, by lane, in triage order.
fn summary(lanes: &[Lane]) -> String {
    let count = |want: &[Lane]| lanes.iter().filter(|l| want.contains(l)).count();
    let plural = |n: usize, one: &str, many: &str| if n == 1 { one.to_owned() } else { many.to_owned() };
    let mut parts = Vec::new();
    let needs = count(&[Lane::Approval, Lane::Question]);
    if needs > 0 {
        parts.push(format!("{needs} {}", plural(needs, "needs you", "need you")));
    }
    let failed = count(&[Lane::Failed]);
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    let quota = count(&[Lane::Quota]);
    if quota > 0 {
        parts.push(format!("{quota} waiting for quota"));
    }
    let unread = count(&[Lane::Unread]);
    if unread > 0 {
        parts.push(format!("{unread} {}", plural(unread, "new result", "new results")));
    }
    parts.join(" · ")
}

/// The changed lines of a diff, without its file headers.
fn diff_excerpt(diff: &str, lines: usize) -> String {
    diff.lines()
        .filter(|l| !(l.starts_with("+++") || l.starts_with("---")))
        .filter(|l| l.starts_with('+') || l.starts_with('-') || l.starts_with("@@"))
        .take(lines)
        .collect::<Vec<_>>()
        .join("\n")
}

impl Focusable for InboxView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for InboxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = v_flex()
            .size_full()
            .key_context("Deck")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::next))
            .on_action(cx.listener(Self::previous))
            .on_action(cx.listener(Self::pick_action))
            .on_action(cx.listener(Self::approve))
            .on_action(cx.listener(Self::approve_all))
            .on_action(cx.listener(Self::deny))
            .on_action(cx.listener(Self::reply_action))
            .on_action(cx.listener(Self::snooze_action))
            .on_action(cx.listener(Self::settle_action))
            .on_action(cx.listener(Self::open_action))
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| this.cancel_reply(window, cx)));
        let column = |el: AnyElement, cx: &App| div().w_full().max_w(crate::settings::chat_column(cx)).px_4().child(el);
        if self.order.is_empty() && self.held.is_empty() {
            // Settled threads stay reachable from the empty deck too.
            let settled = self.render_settled(cx);
            return root.child(self.render_empty(cx)).when(!settled.is_empty(), |el| {
                el.child(
                    v_flex()
                        .id("deck-settled-list")
                        .flex_none()
                        .max_h(rems(16.))
                        .w_full()
                        .items_center()
                        .pb_6()
                        .overflow_y_scroll()
                        .children(settled.into_iter().map(|row| column(row, cx))),
                )
            });
        }

        let state = self.app.read(cx).state();
        let threads: Vec<Thread> = self.order.iter().filter_map(|id| state.threads.get(id).cloned()).collect();
        let lanes: Vec<Lane> = threads.iter().filter_map(Lane::of).collect();
        let counts = summary(&lanes);
        let held = self.held.len();

        let header = v_flex()
            .w_full()
            .gap_2()
            .pt_6()
            .pb_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_baseline()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Inbox"))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(counts)),
            )
            .when(held > 0, |el| {
                el.child(
                    h_flex().justify_center().child(
                        Button::new("deck-held")
                            .small()
                            .icon(Icon::new(IconName::ArrowUp))
                            .label(format!("Show {held} new card{}", if held == 1 { "" } else { "s" }))
                            .on_click(cx.listener(|this, _, _, cx| this.show_held(cx))),
                    ),
                )
            });

        let selected = self.current(cx).map(|t| t.id);
        let mut list = v_flex()
            .id("deck-list")
            .flex_1()
            .min_h_0()
            .w_full()
            .items_center()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.set_hovered(*hovered, cx)))
            .child(column(header.into_any_element(), cx));
        for thread in &threads {
            let card = self.render_card(thread, selected == Some(thread.id), window, cx);
            list = list.child(column(div().pb_2().child(card).into_any_element(), cx));
        }
        for row in self.render_settled(cx) {
            list = list.child(column(row, cx));
        }
        list = list.child(div().h_6());

        root.child(list).child(
            h_flex()
                .flex_none()
                .w_full()
                .justify_center()
                .py_2()
                .border_t_1()
                .border_color(theme.border)
                .child(column(self.render_legend(cx).into_any_element(), cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BTreeSet, Choice, Lane, card_title, clip, destination, diff_excerpt, merge_order, next_after, options, recommended_hint, summary,
        triage,
    };
    use orbit_net::state::ClientState;
    use orbit_proto::*;

    fn id() -> ThreadId {
        ThreadId::new()
    }

    #[test]
    fn frozen_decks_keep_places_and_hold_new_cards() {
        let (a, b, c, d) = (id(), id(), id(), id());
        // Unfrozen: the fresh order wins.
        assert_eq!(merge_order(&[a, b, c], &[c, a, d], false), (vec![c, a, d], vec![]));
        // Frozen: b left, a and c keep their places, d waits.
        assert_eq!(merge_order(&[a, b, c], &[c, a, d], true), (vec![a, c], vec![d]));
    }

    #[test]
    fn selection_moves_to_the_neighbour_of_a_card_that_left() {
        let (a, b, c) = (id(), id(), id());
        assert_eq!(next_after(&[a, b, c], b, &[a, c]), Some(c));
        assert_eq!(next_after(&[a, b, c], c, &[a, b]), Some(b));
        assert_eq!(next_after(&[a], a, &[]), None);
    }

    fn pending(kind: RequestKind, created_ms: u64) -> PendingRequest {
        PendingRequest {
            item: ItemId::new(),
            request: AgentRequest { id: RequestId::new(), provider_ref: String::new(), kind, resolution: None, choices: Vec::new() },
            created_ms,
        }
    }

    #[test]
    fn triage_puts_approvals_first_and_skips_what_is_hidden() {
        let mut state = ClientState::default();
        let mut add = |f: &dyn Fn(&mut Thread)| {
            let mut t = Thread { id: ThreadId::new(), ..Default::default() };
            f(&mut t);
            let id = t.id;
            state.threads.insert(id, t);
            id
        };
        let unread = add(&|t| t.unread = true);
        let question = add(&|t| {
            t.status = ThreadStatus::Waiting;
            t.pending = vec![pending(RequestKind::Question { header: String::new(), question: "Which?".into(), options: vec![], multi_select: false }, 50)];
        });
        let old_cmd = add(&|t| {
            t.status = ThreadStatus::Waiting;
            t.pending = vec![pending(RequestKind::Command { command: "ls".into(), cwd: String::new(), reason: String::new() }, 10)];
        });
        let new_cmd = add(&|t| {
            t.status = ThreadStatus::Waiting;
            t.pending = vec![pending(RequestKind::FileChange { path: "a.rs".into(), diff: String::new() }, 90)];
        });
        let failed = add(&|t| {
            t.status = ThreadStatus::Failed { message: "x".into() };
            t.unread = true;
        });
        // Opened since it failed: ready again, no card.
        let _seen_failure = add(&|t| t.status = ThreadStatus::Failed { message: "y".into() });
        // A side chat's result stays in its panel; its request is a card.
        let _side_result = add(&|t| {
            t.side = true;
            t.unread = true;
        });
        let side_request = add(&|t| {
            t.side = true;
            t.status = ThreadStatus::Waiting;
            t.pending = vec![pending(RequestKind::Command { command: "npm test".into(), cwd: String::new(), reason: String::new() }, 30)];
        });
        let _snoozed = add(&|t| {
            t.unread = true;
            t.snoozed_until = Some(u64::MAX);
        });
        let settled = add(&|t| {
            t.status = ThreadStatus::Waiting;
            t.settled_ms = Some(1);
        });
        let _idle = add(&|_| {});
        let (cards, settled_cards) = triage(&state);
        assert_eq!(cards, vec![new_cmd, side_request, old_cmd, question, failed, unread]);
        assert_eq!(settled_cards, vec![settled]);
    }

    #[test]
    fn a_side_chat_card_names_its_thread_and_opens_it() {
        let mut state = ClientState::default();
        let parent = Thread { id: ThreadId::new(), title: "Fix the parser".into(), ..Default::default() };
        let side = Thread { id: ThreadId::new(), title: "Why so slow?".into(), side: true, parent: Some(parent.id), ..Default::default() };
        let fork = Thread { id: ThreadId::new(), title: "Fix the parser (fork)".into(), parent: Some(parent.id), ..Default::default() };
        for t in [&parent, &side, &fork] {
            state.threads.insert(t.id, t.clone());
        }
        assert_eq!(card_title(&state, &side), (Some("Side chat"), "Fix the parser".into()));
        assert_eq!(card_title(&state, &fork), (None, "Fix the parser (fork)".into()), "a fork is a thread of its own");
        assert_eq!(destination(&state, side.id), (parent.id, Some(side.id)));
        assert_eq!(destination(&state, fork.id), (fork.id, None));
    }

    #[test]
    fn options_number_the_decisions() {
        let mut t = Thread { status: ThreadStatus::Waiting, ..Default::default() };
        t.pending = vec![pending(
            RequestKind::Question {
                header: String::new(),
                question: "Which database?".into(),
                options: vec!["Postgres".into(), "SQLite (Recommended)".into()],
                multi_select: false,
            },
            0,
        )];
        let opts = options(&t, None);
        assert_eq!(opts.len(), 2);
        assert!(opts[1].recommended, "the agent's recommendation is outlined");
        assert_eq!(opts[0].choice, Choice::Decide(Decision::Answer { text: "Postgres".into() }));

        t.pending = vec![pending(
            RequestKind::Question { header: String::new(), question: "Pick".into(), options: vec!["a".into(), "b".into()], multi_select: true },
            0,
        )];
        let picked: BTreeSet<usize> = [1].into_iter().collect();
        let opts = options(&t, Some(&picked));
        assert_eq!(opts.last().map(|o| o.label.to_string()), Some("Send 1 picked".into()));

        let failed = Thread { status: ThreadStatus::Failed { message: "x".into() }, ..Default::default() };
        assert_eq!(options(&failed, None)[0].choice, Choice::Open);
    }

    #[test]
    fn the_summary_names_each_lane_in_words() {
        assert_eq!(summary(&[Lane::Quota, Lane::Quota, Lane::Unread, Lane::Unread]), "2 waiting for quota · 2 new results");
        assert_eq!(summary(&[Lane::Approval, Lane::Failed, Lane::Unread]), "1 needs you · 1 failed · 1 new result");
        assert_eq!(summary(&[Lane::Question, Lane::Approval]), "2 need you");
        assert_eq!(summary(&[]), "");
    }

    #[test]
    fn the_legend_names_what_a_takes() {
        let mut t = Thread { status: ThreadStatus::Waiting, ..Default::default() };
        t.pending = vec![pending(
            RequestKind::Question {
                header: String::new(),
                question: "Which database?".into(),
                options: vec!["Postgres".into(), "SQLite (Recommended)".into()],
                multi_select: false,
            },
            0,
        )];
        assert_eq!(recommended_hint(&options(&t, None)).as_deref(), Some("SQLite (Recommended)"));
        // Opening is Enter's job: `a` says nothing more there.
        let unread = Thread { unread: true, ..Default::default() };
        assert_eq!(recommended_hint(&options(&unread, None)), None);
    }

    #[test]
    fn clipping_respects_characters() {
        assert_eq!(clip("héllo world", 5), "héllo…");
        assert_eq!(clip("short", 10), "short");
        assert_eq!(diff_excerpt("--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new\n ctx", 3), "@@ -1 +1 @@\n-old\n+new");
    }
}
