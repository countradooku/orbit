//! The pull request list and the master–detail split around it.

use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::{ForgeView, glyph, order};
use crate::assets::Lucide;
use crate::{format, ui};
use crate::ui::NamedTooltip as _;

/// Rows of placeholder text while a list loads for the first time.
pub fn skeleton(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex().p_3().gap_3().children((0..6).map(|i| {
        h_flex()
            .gap_2()
            .child(Skeleton::new().size_4().rounded_full())
            .child(
                v_flex()
                    .flex_1()
                    .gap_1p5()
                    .child(Skeleton::new().h_3p5().w(relative(if i % 2 == 0 { 0.8 } else { 0.6 })))
                    .child(Skeleton::new().h_3().w(relative(0.4)).bg(theme.muted)),
            )
    }))
}

/// The master–detail layout shared by both pages.
pub fn split(view: &ForgeView, id: &'static str, list: impl IntoElement, detail: impl IntoElement, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div().flex_1().min_h_0().child(
        h_resizable(id)
            .with_state(&view.split)
            .child(
                resizable_panel()
                    .size(px(380.))
                    .size_range(px(280.)..px(620.))
                    .child(v_flex().size_full().border_r_1().border_color(theme.border).child(list)),
            )
            .child(resizable_panel().child(div().size_full().min_w_0().child(detail))),
    )
}

/// Narrows the fetched list on the client: drafts, review, checks, labels
/// and authors. The host does state and involvement (see [`PrFilter`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refine {
    /// `Some(true)`: drafts only; `Some(false)`: no drafts.
    pub drafts: Option<bool>,
    pub review: Option<ReviewDecision>,
    pub checks: Option<CheckState>,
    pub labels: BTreeSet<String>,
    pub authors: BTreeSet<String>,
}

impl Refine {
    pub fn is_empty(&self) -> bool {
        *self == Refine::default()
    }

    /// How many conditions are set, for the button's badge.
    pub fn count(&self) -> usize {
        usize::from(self.drafts.is_some())
            + usize::from(self.review.is_some())
            + usize::from(self.checks.is_some())
            + usize::from(!self.labels.is_empty())
            + usize::from(!self.authors.is_empty())
    }

    /// Every condition holds; labels and authors match any of those chosen.
    pub fn matches(&self, pr: &PullRequest) -> bool {
        self.drafts.is_none_or(|d| d == (pr.state == PrState::Draft))
            && self.review.is_none_or(|r| r == pr.review)
            && self.checks.is_none_or(|c| pr.checks.overall() == Some(c))
            && (self.labels.is_empty() || pr.labels.iter().any(|l| self.labels.contains(l)))
            && (self.authors.is_empty() || self.authors.contains(&pr.author))
    }
}

/// The state tabs above the list; involvement is a menu beside them.
const STATES: [PrFilter; 3] = [PrFilter::Open, PrFilter::Merged, PrFilter::Closed];
/// Who the open list is about.
const INVOLVEMENT: [PrFilter; 5] = [PrFilter::Open, PrFilter::Mine, PrFilter::ReviewRequested, PrFilter::Authored, PrFilter::Assigned];

fn involvement_label(filter: PrFilter) -> &'static str {
    if filter == PrFilter::Open { "Everyone" } else { filter.label() }
}

pub fn render_pull_requests(view: &mut ForgeView, window: &mut Window, cx: &mut Context<ForgeView>) -> AnyElement {
    let theme = cx.theme().clone();
    let open = view.filter.open_only();
    let state_ix = if open { 0 } else { STATES.iter().position(|f| *f == view.filter).unwrap_or(0) };
    let noun = view.forge_kind().review_noun();
    let handle = cx.weak_entity();
    let involvement = {
        let (handle, current, counts) = (handle.clone(), view.involvement, view.counts.clone());
        Button::new("forge-involvement")
            .ghost()
            .xsmall()
            .label(involvement_label(view.involvement))
            .dropdown_caret(true)
            .disabled(!open)
            .tooltip(if open { format!("Whose {noun}s") } else { format!("Only open {noun}s narrow by who’s involved") })
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.min_w(px(220.));
                for f in INVOLVEMENT {
                    let handle = handle.clone();
                    // The count sits in its own trailing lane, muted, so the
                    // labels keep one leading edge.
                    let count = counts.iter().find(|(c, _)| *c == f).map(|(_, n)| n.to_string());
                    let item = PopupMenuItem::element(move |_, cx| {
                        h_flex()
                            .w_full()
                            .gap_4()
                            .child(div().flex_1().child(involvement_label(f)))
                            .children(count.clone().map(|n| div().text_color(cx.theme().muted_foreground).child(n)))
                    });
                    menu = menu.item(item.checked(f == current).on_click(move |_, _, cx| {
                        let _ = handle.update(cx, |this, cx| {
                            this.involvement = f;
                            this.set_filter(f, cx);
                        });
                    }));
                }
                menu
            })
    };
    let refine_button = {
        let count = view.refine.count();
        let (refine, options) = (view.refine.clone(), view.prs.value.as_ref().map(refine_options).unwrap_or_default());
        let handle = handle.clone();
        Button::new("forge-refine")
            .ghost()
            .xsmall()
            .icon(Icon::new(Lucide::ListFilter))
            .when(count > 0, |b| b.label(count.to_string()).selected(true))
            .tooltip("Filter by draft, review, checks, labels or author")
            .dropdown_menu(move |menu, window, cx| refine_menu(menu, &refine, &options, handle.clone(), window, cx))
    };
    let filters = h_flex()
        .flex_none()
        .px_3()
        .py_2()
        .gap_1()
        .child(
            TabBar::new("forge-filter")
                .segmented()
                .xsmall()
                .selected_index(state_ix)
                .on_click(cx.listener(|this, ix: &usize, _, cx| {
                    let filter = if *ix == 0 { this.involvement } else { STATES[*ix] };
                    this.set_filter(filter, cx)
                }))
                .children(STATES.iter().map(|f| Tab::new().label(f.label()))),
        )
        .child(div().flex_1())
        .child(involvement)
        .child(refine_button)
        .child(views_button(view, cx));
    let search = h_flex()
        .flex_none()
        .px_3()
        .pb_2()
        .gap_1()
        .child(div().flex_1().min_w_0().child(Input::new(&view.pr_query).xsmall().cleanable(true).prefix(Icon::new(IconName::Search).xsmall())))
        .child(arrange_button(view, cx));
    let shown = view.visible_prs();
    let sigil = view.forge_kind().review_sigil();
    let searching = !view.pr_search.is_empty();
    let body = match (&view.prs.value, &view.prs.error) {
        (None, Some(error)) => ui::empty_state(
            Icon::new(IconName::CircleAlert),
            format!("Couldn’t load the {noun}s"),
            error.clone(),
            Some(
                Button::new("forge-prs-retry")
                    .outline()
                    .icon(IconName::RefreshCw)
                    .label("Try again")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(true, cx)))
                    .into_any_element(),
            ),
            cx,
        )
        .into_any_element(),
        (None, None) => skeleton(cx).into_any_element(),
        (Some(list), _) if list.items.is_empty() => {
            let (what, help) = empty_list_copy(view.filter, noun);
            // A new thread is how a pull request comes to exist; offer it
            // only where an open one would show up.
            let action = matches!(view.filter, PrFilter::Open | PrFilter::Mine | PrFilter::Authored).then(|| {
                crate::onboarding::teach::action("forge-new-thread", Lucide::SquarePen, "New thread", Box::new(crate::actions::NewThread), cx)
            });
            ui::empty_state(Icon::new(Lucide::GitPullRequest), what, help, action, cx).into_any_element()
        }
        (Some(_), _) if shown.is_empty() && view.url_target.is_some() => ui::empty_state(
            Icon::new(Lucide::GitPullRequest),
            format!("{sigil}{} isn’t in this list", view.url_target.unwrap_or_default()),
            "It’s open on the right. Clear the search to see the list again.",
            Some(
                Button::new("forge-url-target-clear")
                    .outline()
                    .label("Clear search")
                    .on_click(cx.listener(|this, _, window, cx| this.clear_pr_filters(window, cx)))
                    .into_any_element(),
            ),
            cx,
        )
        .into_any_element(),
        (Some(list), _) if shown.is_empty() && let Some(number) = view.pr_search.number() => ui::empty_state(
            Icon::new(Lucide::ListFilter),
            format!("{sigil}{number} isn’t loaded"),
            format!("It isn’t among the {} {noun}s loaded here. It may be further down, or in another state.", list.items.len()),
            Some(
                Button::new("forge-open-number")
                    .outline()
                    .label(format!("Open {sigil}{number}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.url_target = Some(number);
                        this.select_pr(number, cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            ),
            cx,
        )
        .into_any_element(),
        (Some(list), _) if shown.is_empty() => ui::empty_state(
            Icon::new(Lucide::ListFilter),
            "No matches",
            no_match_help(list.items.len(), noun, searching, !view.refine.is_empty()),
            Some(
                Button::new("forge-refine-clear-empty")
                    .outline()
                    .label(clear_label(searching, !view.refine.is_empty()))
                    .on_click(cx.listener(|this, _, window, cx| this.clear_pr_filters(window, cx)))
                    .into_any_element(),
            ),
            cx,
        )
        .into_any_element(),
        (Some(_), _) => uniform_list("forge-pr-rows", view.rows().len(), cx.processor(ForgeView::render_pr_rows))
            .track_scroll(&view.scroll)
            .flex_1()
            .into_any_element(),
    };
    let total = view.prs.value.as_ref().map_or(0, |l| l.items.len());
    let narrowed = !view.refine.is_empty() || !view.pr_search.is_empty() || view.url_target.is_some();
    let summary = (narrowed && !shown.is_empty() && view.checked.is_empty()).then(|| {
        h_flex()
            .flex_none()
            .px_3()
            .pb_1()
            .gap_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!("{} of {total} shown", shown.len()))
            .child(
                Button::new("forge-refine-clear")
                    .xsmall()
                    .ghost()
                    .label("Clear")
                    .on_click(cx.listener(|this, _, window, cx| this.clear_pr_filters(window, cx))),
            )
    });
    let more = view.prs.value.as_ref().is_some_and(|l| l.more).then(|| {
        h_flex().flex_none().px_3().py_1().justify_center().child(
            Button::new("forge-load-more")
                .xsmall()
                .ghost()
                .label(format!("Load more {noun}s"))
                .loading(view.prs.loading)
                .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
        )
    });
    // Dropping a row here closes it.
    let close_zone = cx.has_active_drag().then(|| {
        h_flex()
            .id("forge-close-zone")
            .flex_none()
            .m_2()
            .h_10()
            .justify_center()
            .gap_2()
            .rounded(theme.radius)
            .border_1()
            .border_dashed()
            .border_color(theme.border)
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(Icon::new(IconName::CircleX).small())
            .child(format!("Drop to close the {noun}"))
            .drag_over::<DraggedPr>(|style, _, _, cx| style.border_color(cx.theme().danger).text_color(cx.theme().danger))
            .on_drop(cx.listener(|this, dragged: &DraggedPr, window, cx| this.close_dropped(dragged, window, cx)))
    });
    let batch = (!view.checked.is_empty()).then(|| batch_bar(view, cx));
    let list = v_flex()
        .size_full()
        .on_modifiers_changed(cx.listener(|this, e: &ModifiersChangedEvent, _, cx| {
            if this.shift != e.modifiers.shift {
                this.shift = e.modifiers.shift;
                cx.notify();
            }
        }))
        .child(filters)
        .child(search)
        .children(summary)
        .children(batch)
        .child(body)
        .children(more)
        .children(close_zone);
    // Beside a thread the list stands alone: a row opens its own tab.
    if view.docked.is_some() {
        return list.into_any_element();
    }
    let detail = super::detail::render(view, window, cx);
    split(view, "forge-prs", list, detail, cx).into_any_element()
}

/// What the ticked pull requests can do together: close them all.
fn batch_bar(view: &ForgeView, cx: &mut Context<ForgeView>) -> Div {
    let theme = cx.theme();
    let count = view.checked.len();
    let items = view.prs.value.as_ref().map(|l| l.items.as_slice()).unwrap_or(&[]);
    // Only open ones close; one that is already closed or merged holds the button.
    let all_open = view.checked.iter().all(|n| items.iter().any(|p| p.number == *n && p.state.is_open()));
    h_flex()
        .flex_none()
        .mx_3()
        .mb_1()
        .px_2()
        .py_1()
        .gap_1()
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_xs()
        .child(div().flex_1().child(format!("{count} selected")))
        .child(
            Button::new("forge-batch-close")
                .xsmall()
                .outline()
                .icon(Icon::new(IconName::CircleX))
                .label("Close…")
                .loading(view.busy == Some("batch"))
                .disabled(!all_open || view.busy.is_some())
                .tooltip(if all_open { "Close every selected one without merging" } else { "Only open ones can be closed" })
                .on_click(cx.listener(|this, _, window, cx| this.close_checked(window, cx))),
        )
        .child(
            Button::new("forge-batch-clear")
                .xsmall()
                .ghost()
                .label("Clear")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.checked.clear();
                    cx.notify();
                })),
        )
}

/// The labels and authors in the list, for the filter menu.
#[derive(Clone, Default)]
struct RefineOptions {
    labels: Vec<String>,
    authors: Vec<String>,
}

fn refine_options(list: &PullRequestList) -> RefineOptions {
    let labels: BTreeSet<String> = list.items.iter().flat_map(|p| p.labels.iter().cloned()).collect();
    let authors: BTreeSet<String> = list.items.iter().map(|p| p.author.clone()).filter(|a| !a.is_empty()).collect();
    RefineOptions { labels: labels.into_iter().collect(), authors: authors.into_iter().collect() }
}

fn refine_menu(
    menu: PopupMenu,
    refine: &Refine,
    options: &RefineOptions,
    view: WeakEntity<ForgeView>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    // Each item changes one condition (clicking a chosen one clears it).
    let item = |label: &str, checked: bool, change: Rc<dyn Fn(&mut Refine)>| {
        let (view, refine) = (view.clone(), refine.clone());
        PopupMenuItem::new(label.to_owned()).checked(checked).on_click(move |_, _, cx| {
            let mut next = refine.clone();
            change(&mut next);
            let _ = view.update(cx, |this, cx| this.set_refine(next, cx));
        })
    };
    let mut menu = menu.min_w(px(220.)).label("Draft");
    for (label, value) in [("Drafts only", true), ("Hide drafts", false)] {
        let on = refine.drafts == Some(value);
        menu = menu.item(item(label, on, Rc::new(move |r| r.drafts = (!on).then_some(value))));
    }
    menu = menu.separator().label("Review");
    for (label, value) in
        [("Approved", ReviewDecision::Approved), ("Changes requested", ReviewDecision::ChangesRequested), ("Review required", ReviewDecision::ReviewRequired)]
    {
        let on = refine.review == Some(value);
        menu = menu.item(item(label, on, Rc::new(move |r| r.review = (!on).then_some(value))));
    }
    menu = menu.separator().label("Checks");
    for (label, value) in [("Failing", CheckState::Failed), ("Running", CheckState::Running), ("Passing", CheckState::Passed)] {
        let on = refine.checks == Some(value);
        menu = menu.item(item(label, on, Rc::new(move |r| r.checks = (!on).then_some(value))));
    }
    menu = menu.separator();
    let sub = |title: &'static str, names: Vec<String>, chosen: BTreeSet<String>, pick: fn(&mut Refine) -> &mut BTreeSet<String>| {
        let (view, refine) = (view.clone(), refine.clone());
        move |mut sub: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            sub = sub.max_h(px(320.)).scrollable(true);
            if names.is_empty() {
                return sub.item(PopupMenuItem::new(format!("No {title} in this list")).disabled(true));
            }
            for name in &names {
                let (view, refine, name) = (view.clone(), refine.clone(), name.clone());
                sub = sub.item(PopupMenuItem::new(name.clone()).checked(chosen.contains(&name)).on_click(move |_, _, cx| {
                    let mut next = refine.clone();
                    let set = pick(&mut next);
                    if !set.remove(&name) {
                        set.insert(name.clone());
                    }
                    let _ = view.update(cx, |this, cx| this.set_refine(next, cx));
                }));
            }
            sub
        }
    };
    let labels_title = if refine.labels.is_empty() { "Labels".to_owned() } else { format!("Labels ({})", refine.labels.len()) };
    let authors_title = if refine.authors.is_empty() { "Authors".to_owned() } else { format!("Authors ({})", refine.authors.len()) };
    menu = menu.submenu(labels_title, window, cx, sub("labels", options.labels.clone(), refine.labels.clone(), |r| &mut r.labels));
    menu = menu.submenu(authors_title, window, cx, sub("authors", options.authors.clone(), refine.authors.clone(), |r| &mut r.authors));
    let view = view.clone();
    menu.separator().item(PopupMenuItem::new("Clear filters").disabled(refine.is_empty()).on_click(move |_, _, cx| {
        let _ = view.update(cx, |this, cx| this.set_refine(Refine::default(), cx));
    }))
}

/// A pull request dragged toward the close target.
#[derive(Clone)]
struct DraggedPr {
    number: u64,
    url: String,
    title: SharedString,
}

struct DraggedPrPreview(SharedString);

impl Render for DraggedPrPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .max_w(rems(28.))
            .px_3()
            .py_1p5()
            .gap_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.drag_border)
            .bg(theme.popover)
            .shadow_md()
            .text_sm()
            .child(Icon::new(Lucide::GitPullRequest).xsmall().text_color(theme.muted_foreground))
            .child(div().truncate().child(self.0.clone()))
    }
}

/// Row height in `rem`, the same for section headers so the list stays
/// uniform. It holds a title line and a metadata line with an even inset
/// above and below, and zooms with the text.
const ROW_HEIGHT: f32 = 3.5;

impl ForgeView {
    /// The rows on show: section headers when grouped, else pull requests.
    fn rows(&self) -> Vec<order::Row> {
        let shown = self.visible_prs();
        if self.grouped { order::grouped(&shown, &self.me()) } else { (0..shown.len()).map(order::Row::Pr).collect() }
    }

    fn render_pr_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let now = now_ms();
        let sigil = self.forge_kind().review_sigil();
        let rows = self.rows();
        let shown: Vec<PullRequest> = self.visible_prs().into_iter().cloned().collect();
        let all: Vec<PullRequest> = self.prs.value.as_ref().map(|l| l.items.clone()).unwrap_or_default();
        let (shift, busy) = (self.shift, self.busy.is_some());
        let ticking = !self.checked.is_empty();
        rows[range.start.min(rows.len())..range.end.min(rows.len())]
            .iter()
            .map(|row| match row {
                order::Row::Header(group, count) => h_flex()
                    .id(SharedString::from(format!("forge-group-{group:?}")))
                    .h(rems(ROW_HEIGHT))
                    .px_3()
                    .pb_1()
                    .items_end()
                    .gap_1()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(group.label())
                    .child(format!("· {count}"))
                    .into_any_element(),
                order::Row::Pr(ix) => {
                    let pr = shown[*ix].clone();
                    let number = pr.number;
                    let selected = self.selected_pr == Some(number);
                    let ticked = self.checked.contains(&number);
                    let stacked = orbit_core::forge::stack::parent(&all, &pr).map(|p| p.number);
                    let project = if self.all_projects {
                        self.sources.get(&pr.url).and_then(|p| self.app.read(cx).state().projects.iter().find(|x| x.id == *p).map(|x| x.name.clone()))
                    } else {
                        None
                    };
                    let meta = format!(
                        "{}{sigil}{} · {} · {}{}",
                        project.map(|p| format!("{p} · ")).unwrap_or_default(),
                        pr.number,
                        pr.author,
                        format::relative_time(pr.updated_ms, now),
                        stacked.map(|below| format!(" · stacked on {sigil}{below}")).unwrap_or_default(),
                    );
                    let quick = (shift && pr.state.is_open()).then(|| quick_actions(&pr, busy, cx));
                    let drag = DraggedPr { number, url: pr.url.clone(), title: pr.title.clone().into() };
                    // The outer inset and the row's own padding add up to
                    // the list's 12-pixel spine (px_3), shared with the
                    // filters, the search and the section headers above.
                    div()
                        .h(rems(ROW_HEIGHT))
                        .px_1()
                        .py_0p5()
                        .child(
                            h_flex()
                                .id(("forge-pr-row", number))
                                .size_full()
                                .px_2()
                                .py_1()
                                .gap_2()
                                .items_start()
                                .rounded(theme.radius)
                                .cursor_default()
                                .when(selected, |el| el.bg(theme.list_active))
                                .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
                                .when(pr.state.is_open(), |el| {
                                    el.on_drag(drag, |d: &DraggedPr, _, _, cx| cx.new(|_| DraggedPrPreview(d.title.clone())))
                                })
                                // Cmd-click (Ctrl elsewhere) ticks it for a
                                // change to several (one project's only);
                                // while any is ticked, a click ticks.
                                .on_click(cx.listener({
                                    let pr = pr.clone();
                                    move |this, event: &ClickEvent, _, cx| {
                                        let tick = !this.checked.is_empty() || event.modifiers().secondary(cx);
                                        if tick && !this.all_projects {
                                            this.toggle_checked(number, cx);
                                        } else {
                                            this.select_listed(&pr, cx);
                                        }
                                    }
                                }))
                                .when(ticking, |el| {
                                    // Shows the state; the row's click ticks it.
                                    el.child(div().pt_0p5().child(Checkbox::new(("forge-pr-tick", number)).accessibility_label(format!("Select #{number}")).checked(ticked)))
                                })
                                .child(div().pt_0p5().child(glyph::pull_request(("forge-pr-glyph", number), &pr, cx)))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_sm()
                                                .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                                                .child(pr.title.clone()),
                                        )
                                        .child(div().truncate().text_xs().text_color(theme.muted_foreground).child(meta)),
                                )
                                .children(quick)
                                .child(review_mark(pr.review, &theme)),
                        )
                        .into_any_element()
                }
            })
            .collect()
    }

    /// Names the list as it is and keeps it as a saved view.
    pub(crate) fn open_save_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Needs my review"));
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, input) = (view.clone(), input.clone());
            dialog
                .title("Save view")
                .w(px(420.))
                .child(Input::new(&input))
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("save-view").primary().label("Save view"))),
                )
                .on_ok(move |_, _, cx| {
                    let name = input.read(cx).value().trim().to_owned();
                    if name.is_empty() {
                        return false;
                    }
                    let Some(current) = view.upgrade().map(|v| v.read(cx).current_view(name.clone(), cx)) else { return true };
                    super::source_control::update(cx, |s| {
                        s.pr_views.retain(|v| v.name != name);
                        s.pr_views.push(current);
                    });
                    true
                })
        });
    }

    /// Closes a pull request dropped on the close target.
    fn close_dropped(&mut self, dragged: &DraggedPr, window: &mut Window, cx: &mut Context<Self>) {
        let pr = self.prs.value.as_ref().and_then(|l| l.items.iter().find(|p| p.url == dragged.url).cloned());
        let Some(pr) = pr else { return };
        self.select_listed(&pr, cx);
        let _ = dragged.number;
        self.update_pr(PrAction::Close, window, cx);
    }

    /// A quick action from a row (Shift held): merge with the method on
    /// show, approve, or close.
    fn quick(&mut self, pr: &PullRequest, what: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.select_listed(pr, cx);
        let Some(project) = self.project else { return };
        let number = pr.number;
        let command = match what {
            "merge" => ForgeCommand::Merge { project, number, method: self.method, auto: false, delete_branch: false, head_sha: String::new() },
            "approve" => ForgeCommand::SubmitReview {
                project,
                number,
                event: ReviewEvent::Approve,
                body: String::new(),
                comments: Vec::new(),
                head_sha: String::new(),
            },
            _ => ForgeCommand::Update { project, number, action: PrAction::Close },
        };
        self.busy = Some(what);
        let task = self.call(command, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                if let Err(message) = result {
                    window.push_notification(crate::notify::error(message), cx);
                }
                this.load_prs(true, cx);
                this.load_pr(true, cx);
            });
        })
        .detach();
        cx.notify();
    }
}

/// Merge (when it can), approve and close, shown on a row while Shift is
/// held.
fn quick_actions(pr: &PullRequest, busy: bool, cx: &mut Context<ForgeView>) -> Div {
    let number = pr.number;
    let button = |name: &'static str, icon: Icon, tip: &'static str| {
        let pr = pr.clone();
        Button::new(SharedString::from(format!("forge-quick-{name}-{number}")))
            .xsmall()
            .ghost()
            .icon(icon)
            .named_tooltip(tip)
            .disabled(busy)
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.quick(&pr, name, window, cx)
            }))
    };
    h_flex()
        .flex_none()
        .gap_0p5()
        .when(pr.mergeable.can_merge() || pr.mergeable == Mergeability::Unknown, |row| {
            row.child(button("merge", Icon::new(Lucide::GitMerge), "Merge"))
        })
        .child(button("approve", Icon::new(IconName::Check), "Approve"))
        .child(button("close", Icon::new(IconName::CircleX), "Close"))
}

/// The empty list's title and help, by what the host was asked for.
fn empty_list_copy(filter: PrFilter, noun: &str) -> (String, String) {
    let what = match filter {
        PrFilter::Open => format!("No open {noun}s"),
        PrFilter::Mine => format!("No open {noun}s involve you"),
        PrFilter::Merged => format!("No merged {noun}s"),
        PrFilter::Closed => format!("No closed {noun}s"),
        PrFilter::ReviewRequested => format!("No open {noun}s wait on your review"),
        PrFilter::Authored => format!("You have no open {noun}s"),
        PrFilter::Assigned => format!("No open {noun}s are assigned to you"),
    };
    let help = match filter {
        PrFilter::Open | PrFilter::Mine | PrFilter::Authored => {
            "A thread’s review opens one once an agent has changes to ship.".to_owned()
        }
        _ => "Switch the state or who’s involved to see others.".to_owned(),
    };
    (what, help)
}

/// Why a loaded list shows nothing, naming what hides it.
fn no_match_help(loaded: usize, noun: &str, searching: bool, filtering: bool) -> String {
    let what = match (searching, filtering) {
        (true, true) => "the search and filters",
        (true, false) => "the search",
        _ => "the filters",
    };
    format!("None of the {loaded} {noun}s loaded match {what}.")
}

/// The button that empties what hides the list.
fn clear_label(searching: bool, filtering: bool) -> &'static str {
    match (searching, filtering) {
        (true, true) => "Clear search and filters",
        (true, false) => "Clear search",
        _ => "Clear filters",
    }
}

/// How the list is arranged: its order, its sections and which projects
/// it covers. Selected while any differs from the default, so a changed
/// arrangement is visible without opening the menu.
fn arrange_button(view: &ForgeView, cx: &mut Context<ForgeView>) -> impl IntoElement {
    let (handle, current, grouped, all) = (cx.weak_entity(), view.sort, view.grouped, view.all_projects);
    let changed = current != PrSort::default() || grouped || all;
    Button::new("forge-arrange")
        .ghost()
        .xsmall()
        .icon(Icon::new(Lucide::SlidersHorizontal))
        .selected(changed)
        .tooltip(format!("Sort and group · {}", current.label()))
        .dropdown_menu(move |mut menu, _, _| {
            menu = menu.min_w(px(220.)).label("Sort by");
            for sort in PrSort::ALL {
                let handle = handle.clone();
                menu = menu.item(PopupMenuItem::new(sort.label()).checked(sort == current).on_click(move |_, _, cx| {
                    let _ = handle.update(cx, |this, cx| {
                        this.sort = sort;
                        cx.notify();
                    });
                }));
            }
            let (group, scope) = (handle.clone(), handle.clone());
            menu.separator()
                .item(PopupMenuItem::new("Group by involvement").checked(grouped).on_click(move |_, _, cx| {
                    let _ = group.update(cx, |this, cx| {
                        this.grouped = !this.grouped;
                        cx.notify();
                    });
                }))
                .item(PopupMenuItem::new("Every project").checked(all).on_click(move |_, _, cx| {
                    let _ = scope.update(cx, |this, cx| {
                        let all = !this.all_projects;
                        this.set_all_projects(all, cx)
                    });
                }))
        })
}

/// Saved views: apply one, save the list as it is, or delete one. They
/// are kept on the host, so every client of it has them.
fn views_button(view: &ForgeView, cx: &mut Context<ForgeView>) -> impl IntoElement {
    let handle = cx.weak_entity();
    let views = super::source_control::get(cx).pr_views.clone();
    let _ = view;
    Button::new("forge-views").ghost().xsmall().icon(Icon::new(Lucide::Bookmark)).named_tooltip("Saved views").dropdown_menu(move |mut menu, window, cx| {
        menu = menu.min_w(px(220.));
        if views.is_empty() {
            menu = menu.item(PopupMenuItem::new("No saved views yet").disabled(true));
        }
        for v in &views {
            let (handle, v) = (handle.clone(), v.clone());
            menu = menu.item(PopupMenuItem::new(v.name.clone()).on_click(move |_, window, cx| {
                let _ = handle.update(cx, |this, cx| this.apply_view(&v, window, cx));
            }));
        }
        let save = handle.clone();
        menu = menu.separator().item(PopupMenuItem::new("Save current view…").on_click(move |_, window, cx| {
            let _ = save.update(cx, |this, cx| this.open_save_view(window, cx));
        }));
        if !views.is_empty() {
            let names: Vec<String> = views.iter().map(|v| v.name.clone()).collect();
            menu = menu.submenu("Delete a view", window, cx, move |mut sub, _, _| {
                for name in &names {
                    let name = name.clone();
                    sub = sub.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                        super::source_control::update(cx, |s| s.pr_views.retain(|v| v.name != name));
                    }));
                }
                sub
            });
        }
        menu
    })
}

/// A trailing mark for a decided review; nothing while it is pending.
fn review_mark(review: ReviewDecision, theme: &gpui_kit::component::Theme) -> Div {
    let slot = h_flex().flex_none().w_4().pt_0p5().justify_center();
    match review {
        ReviewDecision::Approved => slot.child(Icon::new(IconName::Check).xsmall().text_color(theme.success)),
        ReviewDecision::ChangesRequested => slot.child(Icon::new(IconName::CircleAlert).xsmall().text_color(theme.warning)),
        _ => slot,
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::Refine;

    #[test]
    fn empty_and_unmatched_lists_name_what_hides_them() {
        let (title, help) = super::empty_list_copy(PrFilter::Merged, "merge request");
        assert_eq!(title, "No merged merge requests");
        assert!(!help.contains("thread"), "a merged list doesn't come from a thread’s review: {help}");
        assert!(super::empty_list_copy(PrFilter::Open, "pull request").1.contains("review"));

        assert_eq!(super::no_match_help(50, "pull request", true, false), "None of the 50 pull requests loaded match the search.");
        assert_eq!(super::clear_label(true, true), "Clear search and filters");
        assert_eq!(super::clear_label(false, true), "Clear filters");
    }

    fn pr(author: &str, state: PrState, review: ReviewDecision, failed: u16, labels: &[&str]) -> PullRequest {
        PullRequest {
            author: author.into(),
            state,
            review,
            checks: ChecksSummary { failed, passed: 1, ..Default::default() },
            labels: labels.iter().map(|l| l.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn refining_keeps_what_every_condition_allows() {
        let a = pr("dana", PrState::Open, ReviewDecision::Approved, 0, &["perf"]);
        let b = pr("lee", PrState::Draft, ReviewDecision::None, 2, &["docs", "perf"]);
        let all = Refine::default();
        assert!(all.is_empty() && all.matches(&a) && all.matches(&b));

        let drafts = Refine { drafts: Some(true), ..Default::default() };
        assert!(!drafts.matches(&a) && drafts.matches(&b));
        let no_drafts = Refine { drafts: Some(false), ..Default::default() };
        assert!(no_drafts.matches(&a) && !no_drafts.matches(&b));

        let failing = Refine { checks: Some(CheckState::Failed), ..Default::default() };
        assert!(!failing.matches(&a) && failing.matches(&b));

        let approved = Refine { review: Some(ReviewDecision::Approved), ..Default::default() };
        assert!(approved.matches(&a) && !approved.matches(&b));

        let mut labels = Refine::default();
        labels.labels.insert("docs".into());
        labels.labels.insert("ui".into());
        assert!(!labels.matches(&a) && labels.matches(&b), "any chosen label");

        let mut both = labels.clone();
        both.authors.insert("dana".into());
        assert_eq!(both.count(), 2);
        assert!(!both.matches(&a) && !both.matches(&b), "every condition");
    }
}
