//! Fleet: every thread at a glance, as a status board, not a kanban.
//!
//! A title with what the board holds, then one row per thread with fixed
//! columns (status, title, project, agent, context, cost, last update),
//! virtualized, sorted by what needs attention. The status a row shows is
//! the status it is sorted by, so the order never contradicts the labels.
//!
//! From the keyboard: down and up (or j and k) move a selected row, Enter
//! opens its thread. The selection follows its thread when the board
//! re-sorts.

use std::ops::Range;

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::state::ClientState;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::format;
use crate::shell::{Route, Workspace};
use crate::thread::display_title;
use crate::ui::{self, Glyph};

gpui_kit::actions!(
    orbit,
    [
        /// Selects the next row of the Fleet board.
        FleetNext,
        /// Selects the previous row of the Fleet board.
        FleetPrevious,
        /// Opens the thread of the selected row.
        FleetOpen,
    ]
);

/// The board's key context.
pub const CONTEXT: &str = "Fleet";

/// The board's keys, as the inbox moves: down and up, or j and k.
pub fn bindings() -> Vec<KeyBinding> {
    const ON_BOARD: Option<&str> = Some("Fleet && !Input");
    vec![
        KeyBinding::new("down", FleetNext, ON_BOARD),
        KeyBinding::new("j", FleetNext, ON_BOARD),
        KeyBinding::new("up", FleetPrevious, ON_BOARD),
        KeyBinding::new("k", FleetPrevious, ON_BOARD),
        KeyBinding::new("enter", FleetOpen, ON_BOARD),
    ]
}

/// The row `delta` rows from `selected`, held at the ends; with nothing
/// selected, a step down picks the first row and a step up the last.
fn step(rows: &[ThreadId], selected: Option<ThreadId>, delta: isize) -> Option<ThreadId> {
    let last = rows.len().checked_sub(1)?;
    let ix = match selected.and_then(|id| rows.iter().position(|r| *r == id)) {
        Some(ix) => ix.saturating_add_signed(delta).min(last),
        None if delta < 0 => last,
        None => 0,
    };
    rows.get(ix).copied()
}

/// The selection after a re-sort: its thread wherever it moved; if that
/// thread left the board, the row now at its old place (or the last row).
fn reselect(before: &[ThreadId], after: &[ThreadId], selected: Option<ThreadId>) -> Option<ThreadId> {
    let id = selected?;
    if after.contains(&id) {
        return Some(id);
    }
    let old = before.iter().position(|r| *r == id)?;
    after.get(old.min(after.len().checked_sub(1)?)).copied()
}

/// The width of each fixed column, in rems; the title takes the rest.
const STATUS_W: f32 = 8.;
const PROJECT_W: f32 = 9.;
const AGENT_W: f32 = 10.;
const CONTEXT_W: f32 = 4.5;
const COST_W: f32 = 4.;
const UPDATED_W: f32 = 3.5;

/// What a row says about its thread: the live glyph, and the words for it.
/// A failure the user has seen is ready again, the failure still named, as
/// the sidebar says it.
fn status(thread: &Thread, state: &ClientState) -> (Glyph, &'static str) {
    let glyph = Glyph::live(thread, state);
    match (&thread.status, glyph) {
        (ThreadStatus::Failed { .. }, Glyph::Idle) => (glyph, "Last turn failed"),
        _ => (glyph, glyph.label()),
    }
}

/// Where a status sorts: what needs the user first, then what is moving,
/// then what is new, then the rest.
fn rank(glyph: Glyph) -> u8 {
    match glyph {
        Glyph::Approval | Glyph::Question => 0,
        Glyph::Failed => 1,
        Glyph::RateLimited => 2,
        Glyph::SettingUp | Glyph::Working | Glyph::Quiet | Glyph::Unverified => 3,
        Glyph::Unread => 4,
        Glyph::Idle => 5,
        Glyph::Settled => 6,
    }
}

/// The board's summary line: how many threads, and the ones that are not
/// at rest, in the words their rows use.
fn summary(glyphs: &[Glyph]) -> String {
    let count = |want: &[Glyph]| glyphs.iter().filter(|g| want.contains(g)).count();
    let plural = |n: usize, one: &str, many: &str| if n == 1 { one.to_owned() } else { many.to_owned() };
    let total = glyphs.len();
    let mut parts = vec![format!("{total} {}", plural(total, "thread", "threads"))];
    let needs = count(&[Glyph::Approval, Glyph::Question]);
    if needs > 0 {
        parts.push(format!("{needs} {}", plural(needs, "needs you", "need you")));
    }
    let failed = count(&[Glyph::Failed]);
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    let quota = count(&[Glyph::RateLimited]);
    if quota > 0 {
        parts.push(format!("{quota} waiting for quota"));
    }
    let working = count(&[Glyph::SettingUp, Glyph::Working, Glyph::Quiet, Glyph::Unverified]);
    if working > 0 {
        parts.push(format!("{working} working"));
    }
    let unread = count(&[Glyph::Unread]);
    if unread > 0 {
        parts.push(format!("{unread} {}", plural(unread, "new result", "new results")));
    }
    parts.join(" · ")
}

pub struct FleetView {
    app: Entity<AppState>,
    workspace: WeakEntity<Workspace>,
    rows: Vec<ThreadId>,
    /// The row the keys act on, by thread, so a re-sort keeps it.
    selected: Option<ThreadId>,
    summary: String,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl FleetView {
    pub fn new(app: Entity<AppState>, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&app, |this, _, cx| {
            this.sort(cx);
            cx.notify();
        });
        let mut view = Self {
            app,
            workspace,
            rows: Vec::new(),
            selected: None,
            summary: String::new(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscription: sub,
        };
        view.sort(cx);
        view
    }

    /// Gives the board the keys (the workspace calls it when Fleet opens).
    pub fn focus(view: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let handle = view.read(cx).focus.clone();
        handle.focus(window, cx);
    }

    fn sort(&mut self, cx: &App) {
        let state = self.app.read(cx).state();
        let mut threads: Vec<(Glyph, &Thread)> =
            state.threads.values().filter(|t| !t.archived && !t.side).map(|t| (status(t, state).0, t)).collect();
        threads.sort_by(|(ga, a), (gb, b)| rank(*ga).cmp(&rank(*gb)).then(b.updated_ms.cmp(&a.updated_ms)));
        self.summary = summary(&threads.iter().map(|(g, _)| *g).collect::<Vec<_>>());
        let rows: Vec<ThreadId> = threads.iter().map(|(_, t)| t.id).collect();
        self.selected = reselect(&self.rows, &rows, self.selected);
        self.rows = rows;
    }

    fn select_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.selected = step(&self.rows, self.selected, delta);
        if let Some(ix) = self.selected.and_then(|id| self.rows.iter().position(|r| *r == id)) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn open(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id);
        let _ = self.workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(id), window, cx));
    }

    fn render_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let now = now_ms();
        range
            .filter_map(|ix| self.rows.get(ix).copied())
            .filter_map(|id| state.threads.get(&id).map(|t| (id, t)))
            .map(|(id, thread)| {
                let usage = state.usage(id);
                let project = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.name.clone());
                let (_, label) = status(thread, state);
                let metadata = |w: f32| div().flex_none().w(rems(w)).truncate().text_xs().text_color(theme.muted_foreground);
                let selected = self.selected == Some(id);
                h_flex()
                    .id(("fleet-row", id.0))
                    .w_full()
                    .h_9()
                    .px_4()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_sm()
                    .cursor_default()
                    // The selection is the row's own fill, as in the other lists.
                    .when(selected, |el| el.bg(theme.list_active))
                    .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
                    .on_click(cx.listener(move |this, _, window, cx| this.open(id, window, cx)))
                    // The glyph and its words share one status lane.
                    .child(
                        h_flex()
                            .flex_none()
                            .w(rems(STATUS_W))
                            .gap_2()
                            .child(h_flex().size_4().flex_none().justify_center().child(ui::StatusGlyph::new(("fleet-glyph", id.0), thread, state)))
                            .child(div().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(label)),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(display_title(thread).to_owned()))
                    .child(metadata(PROJECT_W).children(project))
                    .child(metadata(AGENT_W).child(ui::model_label(&thread.config, &state.providers)))
                    // No meter until the first reply says how full it is.
                    .child(div().flex_none().w(rems(CONTEXT_W)).when(usage.context_fill().is_some(), |el| {
                        el.child(ui::ContextMeter::new(("fleet-meter", id.0), usage))
                    }))
                    .child(metadata(COST_W).text_right().child(format::cost(usage.cost_micros)))
                    .child(metadata(UPDATED_W).text_right().child(format::relative_time(thread.updated_ms, now)))
                    .into_any_element()
            })
            .collect()
    }
}

impl Focusable for FleetView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FleetView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = v_flex()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.focus.focus(window, cx)))
            .on_action(cx.listener(|this, _: &FleetNext, _, cx| this.select_step(1, cx)))
            .on_action(cx.listener(|this, _: &FleetPrevious, _, cx| this.select_step(-1, cx)))
            .on_action(cx.listener(|this, _: &FleetOpen, window, cx| {
                if let Some(id) = this.selected {
                    this.open(id, window, cx);
                }
            }));
        if self.rows.is_empty() {
            return root.child(ui::empty_state(
                Icon::new(IconName::LayoutDashboard),
                "No threads yet",
                "Every thread shows here as a row with its status, agent, context and cost, so you can watch many at once.",
                Some(crate::onboarding::teach::action("fleet-new-thread", crate::assets::Lucide::SquarePen, "New thread", Box::new(crate::actions::NewThread), cx)),
                cx,
            ));
        }
        let head = |w: Option<f32>, label: &'static str, right: bool| {
            let el = div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(label);
            let el = match w {
                Some(w) => el.flex_none().w(rems(w)),
                None => el.flex_1().min_w_0(),
            };
            if right { el.text_right() } else { el }
        };
        root.child(
                // The page title, on the rows' leading spine.
                h_flex()
                    .flex_none()
                    .px_4()
                    .pt_6()
                    .pb_3()
                    .gap_2()
                    .items_baseline()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Fleet"))
                    .child(div().min_w_0().truncate().text_sm().text_color(theme.muted_foreground).child(self.summary.clone())),
            )
            .child(
                h_flex()
                    .flex_none()
                    .h_8()
                    .px_4()
                    .gap_3()
                    .border_y_1()
                    .border_color(theme.border)
                    .bg(theme.list_head)
                    .child(head(Some(STATUS_W), "Status", false))
                    .child(head(None, "Thread", false))
                    .child(head(Some(PROJECT_W), "Project", false))
                    .child(head(Some(AGENT_W), "Agent", false))
                    .child(head(Some(CONTEXT_W), "Context", false))
                    .child(head(Some(COST_W), "Cost", true))
                    .child(head(Some(UPDATED_W), "Updated", true)),
            )
            .child(
                uniform_list("fleet-rows", self.rows.len(), cx.processor(Self::render_rows))
                    .track_scroll(&self.scroll)
                    .flex_1(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Glyph, rank, reselect, step, summary};
    use orbit_proto::ThreadId;

    #[test]
    fn keys_move_the_selection_and_hold_at_the_ends() {
        let rows = [ThreadId(1), ThreadId(2), ThreadId(3)];
        // Nothing selected: down picks the first row, up the last.
        assert_eq!(step(&rows, None, 1), Some(ThreadId(1)));
        assert_eq!(step(&rows, None, -1), Some(ThreadId(3)));
        assert_eq!(step(&rows, Some(ThreadId(1)), 1), Some(ThreadId(2)));
        assert_eq!(step(&rows, Some(ThreadId(3)), 1), Some(ThreadId(3)));
        assert_eq!(step(&rows, Some(ThreadId(1)), -1), Some(ThreadId(1)));
        assert_eq!(step(&[], None, 1), None);
    }

    #[test]
    fn the_selection_follows_its_thread_through_a_re_sort() {
        let before = [ThreadId(1), ThreadId(2), ThreadId(3)];
        // Its thread moved: the selection moves with it.
        assert_eq!(reselect(&before, &[ThreadId(2), ThreadId(3), ThreadId(1)], Some(ThreadId(2))), Some(ThreadId(2)));
        // Its thread left (archived): the row now in its place.
        assert_eq!(reselect(&before, &[ThreadId(1), ThreadId(3)], Some(ThreadId(2))), Some(ThreadId(3)));
        assert_eq!(reselect(&before, &[ThreadId(1), ThreadId(2)], Some(ThreadId(3))), Some(ThreadId(2)));
        assert_eq!(reselect(&before, &[], Some(ThreadId(1))), None);
        assert_eq!(reselect(&before, &before, None), None);
    }

    #[test]
    fn the_summary_counts_in_the_rows_words() {
        let glyphs = [Glyph::RateLimited, Glyph::RateLimited, Glyph::Unread, Glyph::Unread, Glyph::Idle, Glyph::Idle];
        assert_eq!(summary(&glyphs), "6 threads · 2 waiting for quota · 2 new results");
        assert_eq!(summary(&[Glyph::Question, Glyph::Working]), "2 threads · 1 needs you · 1 working");
        assert_eq!(summary(&[Glyph::Idle]), "1 thread");
    }

    #[test]
    fn rows_at_rest_sort_after_rows_that_move() {
        // A seen failure shows as Idle and sorts with the idle rows.
        assert!(rank(Glyph::RateLimited) < rank(Glyph::Working));
        assert!(rank(Glyph::Working) < rank(Glyph::Unread));
        assert!(rank(Glyph::Unread) < rank(Glyph::Idle));
    }
}
