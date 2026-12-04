//! Fleet: every thread at a glance, as a status board, not a kanban.
//!
//! A title with what the board holds, then one row per thread with fixed
//! columns (status, title, project, agent, context, cost, last update),
//! virtualized, sorted by what needs attention. The status a row shows is
//! the status it is sorted by, so the order never contradicts the labels.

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
    summary: String,
    scroll: UniformListScrollHandle,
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
            summary: String::new(),
            scroll: UniformListScrollHandle::new(),
            _subscription: sub,
        };
        view.sort(cx);
        view
    }

    fn sort(&mut self, cx: &App) {
        let state = self.app.read(cx).state();
        let mut threads: Vec<(Glyph, &Thread)> =
            state.threads.values().filter(|t| !t.archived && !t.side).map(|t| (status(t, state).0, t)).collect();
        threads.sort_by(|(ga, a), (gb, b)| rank(*ga).cmp(&rank(*gb)).then(b.updated_ms.cmp(&a.updated_ms)));
        self.summary = summary(&threads.iter().map(|(g, _)| *g).collect::<Vec<_>>());
        self.rows = threads.iter().map(|(_, t)| t.id).collect();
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
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let _ = this.workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(id), window, cx));
                    }))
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

impl Render for FleetView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if self.rows.is_empty() {
            return v_flex().size_full().child(ui::empty_state(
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
        v_flex()
            .size_full()
            .child(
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
    use super::{Glyph, rank, summary};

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
