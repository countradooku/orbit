//! The Settings screen: navigation grouped by what the pages are about,
//! search over every row, and the page.
//!
//! Search: `/` or mod+F focuses the box. Typing lists matching rows with
//! their page; ↑ and ↓ move through them, Enter opens one, Escape clears
//! the box (and a second Escape leaves Settings). Opening a row selects its
//! page, unfolds its Advanced area if it is in one, scrolls it into view
//! and rings it twice ([`super::anatomy::pulse_ring`]).

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::anatomy::{self, FRAME_REMS, Frame, PULSE, STACK_REMS};
use super::nav::{self, GROUPS};
use super::search::{self, Entry, Kind};
use crate::app_state::AppState;
use crate::ui;

/// Results listed at most.
const MAX_RESULTS: usize = 50;

pub(super) struct SettingsView {
    page: SharedString,
    search: Entity<InputState>,
    /// The result ↑ and ↓ are on.
    highlighted: usize,
    /// What the list shows now, for the keys to act on.
    results: Vec<Entry>,
    expanded: HashSet<SharedString>,
    scroll: ScrollHandle,
    /// Where to scroll once it has been laid out.
    jump: Option<SharedString>,
    jump_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Frames the jump has waited for its row to be laid out.
    jump_frames: u8,
    pulse: Option<(SharedString, usize)>,
    pulses: usize,
    _clear_pulse: Option<Task<()>>,
    _search: Subscription,
}

impl SettingsView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        crate::voice::register_field(crate::voice::Field::input(&search), cx);
        let _search = cx.subscribe(&search, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.highlighted = 0;
                cx.notify();
            }
        });
        Self {
            page: super::last_page(cx),
            search,
            highlighted: 0,
            results: Vec::new(),
            expanded: HashSet::new(),
            scroll: ScrollHandle::new(),
            jump: None,
            jump_bounds: Rc::default(),
            jump_frames: 0,
            pulse: None,
            pulses: 0,
            _clear_pulse: None,
            _search,
        }
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    fn select_page(&mut self, page: SharedString, cx: &mut Context<Self>) {
        if self.page != page {
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        super::remember_page(&page, cx);
        self.page = page;
        self.jump = None;
        cx.notify();
    }

    /// Goes to a page, section or row: the page, its Advanced area when the
    /// row is folded in one, and a scroll to it on the next frames.
    fn open(&mut self, target: SharedString, advanced: bool, cx: &mut Context<Self>) {
        super::keyboard::reveal(&target, cx);
        self.select_page(search::page_of(&target).to_owned().into(), cx);
        if advanced && let Some(section) = search::section_of(&target) {
            self.expanded.insert(section);
        }
        if target.contains('/') {
            self.jump_bounds.set(None);
            self.jump_frames = 0;
            self.jump = Some(target);
        }
        cx.notify();
    }

    fn open_result(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.results.get(ix).cloned() else { return };
        self.search.update(cx, |search, cx| search.set_value("", window, cx));
        self.open(entry.target, entry.advanced, cx);
    }

    fn toggle_section(&mut self, section: SharedString, cx: &mut Context<Self>) {
        if !self.expanded.remove(&section) {
            self.expanded.insert(section);
        }
        cx.notify();
    }

    /// Scrolls to the pending jump if it has been laid out, then rings it.
    fn settle_jump(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(target) = self.jump.clone() else { return };
        let Some(bounds) = self.jump_bounds.get() else {
            // Not laid out yet: look again on the next frame, a few times
            // (a row a filter hides never will be).
            self.jump_frames += 1;
            if self.jump_frames > 8 {
                self.jump = None;
            } else {
                window.request_animation_frame();
            }
            return;
        };
        let area = self.scroll.bounds();
        let offset = self.scroll.offset();
        let max = self.scroll.max_offset();
        // A little room above, so the section heading shows too.
        let margin = window.rem_size() * 1.5;
        let y = (offset.y - (bounds.top() - area.top() - margin)).clamp(-max.y, px(0.));
        self.scroll.set_offset(point(offset.x, y));
        self.jump = None;
        // Rows ring; a section is only scrolled to.
        if target.matches('/').count() >= 2 {
            self.pulses += 1;
            self.pulse = Some((target, self.pulses));
            self._clear_pulse = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PULSE).await;
                let _ = this.update(cx, |this, cx| {
                    this.pulse = None;
                    cx.notify();
                });
            }));
        }
        window.request_animation_frame();
    }
}

/// The search box of the Settings screen on show, for `/` and mod+F,
/// which the screen's container handles (it has the focus, above the
/// page's own elements).
struct SearchBox(WeakEntity<InputState>);

impl Global for SearchBox {}

pub(super) fn focus_search(window: &mut Window, cx: &mut App) {
    let Some(search) = cx.try_global::<SearchBox>().and_then(|b| b.0.upgrade()) else { return };
    let focus = search.read(cx).presentation().focus_handle().clone();
    focus.focus(window, cx);
}

/// A one-time debug start, for screenshots: `ORBIT_DEBUG_SETTINGS_PAGE` is
/// a page title, `page/section` or `page/section/row` (any case), and
/// `ORBIT_DEBUG_SETTINGS_SEARCH` a query typed into the search box.
fn debug_start() -> (Option<String>, Option<String>) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if !cfg!(debug_assertions) || DONE.swap(true, Ordering::Relaxed) {
        return (None, None);
    }
    (std::env::var("ORBIT_DEBUG_SETTINGS_PAGE").ok(), std::env::var("ORBIT_DEBUG_SETTINGS_SEARCH").ok())
}

pub(super) fn render(app: &Entity<AppState>, window: &mut Window, cx: &mut App) -> AnyElement {
    let view = window.use_keyed_state("orbit-settings", cx, SettingsView::new);
    // Every page only when something needs the index: a debug start, a
    // place to open, a query. Otherwise just the page on show.
    let debug = debug_start();
    let request = super::take_request(cx);
    let searching = !view.read(cx).query(cx).is_empty();
    let index =
        if debug.0.is_some() || request.is_some() || searching { search::index(&super::build_pages(app, cx)) } else { Vec::new() };
    if let Some(query) = debug.1 {
        let search = view.read(cx).search.clone();
        search.update(cx, |search, cx| search.set_value(query, window, cx));
    }
    // Opened at a place: from the palette, a project's menu, a debug start.
    let target = request.or_else(|| {
        let wanted = debug.0?;
        index.iter().find(|e| e.target.eq_ignore_ascii_case(&wanted)).map(|e| e.target.clone())
    });
    if let Some(target) = target {
        let advanced = index.iter().find(|e| e.target == target).is_some_and(|e| e.advanced);
        view.update(cx, |view, cx| view.open(target, advanced, cx));
    }
    if !nav::PAGES.iter().any(|p| p.title == view.read(cx).page.as_ref()) {
        view.update(cx, |view, _| view.page = nav::PAGES[0].title.into());
    }
    view.update(cx, |view, cx| view.settle_jump(window, cx));

    let theme = cx.theme().clone();
    let query = view.read(cx).query(cx);
    let results: Vec<Entry> =
        if query.is_empty() { Vec::new() } else { search::search(&query, &index).into_iter().take(MAX_RESULTS).cloned().collect() };
    view.update(cx, |view, _| {
        view.highlighted = view.highlighted.min(results.len().saturating_sub(1));
        view.results = results.clone();
    });

    let scroll = view.read(cx).scroll.clone();
    // Rows stack under their text when the page is narrow (last frame's
    // width; the first frame lays out wide).
    let area = scroll.bounds().size.width;
    let rem = window.rem_size();
    let row_width = area.min(rem * FRAME_REMS) - rem * 6.;
    let stacked = area > px(0.) && row_width < rem * STACK_REMS;
    let main = if query.is_empty() {
        let title = view.read(cx).page.clone();
        let page = super::build_page(&title, app, cx);
        let state = view.read(cx);
        let toggle_view = view.clone();
        let frame = Frame {
            stacked,
            expanded: state.expanded.clone(),
            toggle: Rc::new(move |section, cx| toggle_view.update(cx, |view, cx| view.toggle_section(section, cx))),
            target: state.jump.clone().map(|t| (t, state.jump_bounds.clone())),
            pulse: state.pulse.clone(),
        };
        anatomy::page(&page, &frame, window, cx)
    } else {
        results_list(&view, &query, &results, cx)
    };

    let nav = navigation(&view, window, cx);
    let search = view.read(cx).search.downgrade();
    cx.set_global(SearchBox(search));
    h_flex()
        .size_full()
        .child(nav)
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(theme.background)
                .child(div().id("settings-page").size_full().overflow_y_scroll().track_scroll(&scroll).child(main))
                .vertical_scrollbar(&scroll),
        )
        .into_any_element()
}

fn navigation(view: &Entity<SettingsView>, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let state = view.read(cx);
    let current = state.page.clone();
    let searching = !state.query(cx).is_empty();
    let search = state.search.clone();
    let mut list = v_flex().w_full().px_2().pb_3().gap_0p5();
    for group in GROUPS {
        list = list.child(ui::section_label(group, cx));
        for entry in nav::PAGES.iter().filter(|p| p.group == group) {
            let selected = !searching && current.as_ref() == entry.title;
            let id = SharedString::from(format!("settings-nav-{}", entry.title));
            let focus = ui::row_focus(id.clone(), window, cx);
            let (select, click) = (view.clone(), view.clone());
            let title = SharedString::from(entry.title);
            let (t1, t2) = (title.clone(), title.clone());
            let row = h_flex()
                .id(id)
                .w_full()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .text_sm()
                .map(|el| {
                    if selected {
                        el.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground).font_weight(FontWeight::MEDIUM)
                    } else {
                        el.text_color(theme.sidebar_foreground).hover(|s| s.bg(theme.sidebar_accent.opacity(0.6)))
                    }
                })
                .child(entry.icon().size_4().text_color(if selected { theme.sidebar_accent_foreground } else { theme.muted_foreground }))
                .child(div().min_w_0().truncate().child(title))
                .on_click(move |_, window, cx| {
                    let search = click.read(cx).search.clone();
                    search.update(cx, |search, cx| search.set_value("", window, cx));
                    click.update(cx, |view, cx| view.select_page(t1.clone(), cx));
                });
            list = list.child(ui::focusable_row(
                row,
                &focus,
                move |window, cx| {
                    let search = select.read(cx).search.clone();
                    search.update(cx, |search, cx| search.set_value("", window, cx));
                    select.update(cx, |view, cx| view.select_page(t2.clone(), cx));
                },
                &theme,
            ));
        }
    }
    let keys = view.clone();
    let escape = view.clone();
    v_flex()
        .w(rems(15.))
        .flex_none()
        .h_full()
        .bg(theme.sidebar)
        .border_r_1()
        .border_color(theme.border)
        .child(
            div()
                .px_3()
                .pt_3()
                .pb_2()
                // ↑ ↓ and Enter act on the results while the box has focus.
                .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                    let stroke = &event.keystroke;
                    if stroke.modifiers.modified() {
                        return;
                    }
                    let count = keys.read(cx).results.len();
                    match stroke.key.as_str() {
                        "down" if count > 0 => keys.update(cx, |view, cx| {
                            view.highlighted = (view.highlighted + 1).min(count - 1);
                            cx.notify();
                        }),
                        "up" if count > 0 => keys.update(cx, |view, cx| {
                            view.highlighted = view.highlighted.saturating_sub(1);
                            cx.notify();
                        }),
                        "enter" if count > 0 => {
                            keys.update(cx, |view, cx| view.open_result(view.highlighted, window, cx));
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                })
                // Escape clears a query first; with none it leaves Settings.
                .on_action(move |_: &Escape, window, cx| {
                    let search = escape.read(cx).search.clone();
                    if search.read(cx).value().is_empty() {
                        cx.propagate();
                    } else {
                        search.update(cx, |search, cx| search.set_value("", window, cx));
                    }
                })
                .child(
                    Input::new(&search)
                        .small()
                        .aria_label("Search settings")
                        .prefix(Icon::new(IconName::Search).size_4().text_color(theme.muted_foreground))
                        .when(!searching, |input| input.suffix(ui::keycap("/")))
                        .w_full(),
                ),
        )
        .child(div().id("settings-nav").flex_1().min_h_0().overflow_y_scroll().child(list))
        .into_any_element()
}

fn results_list(view: &Entity<SettingsView>, query: &str, results: &[Entry], cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let frame = v_flex().w_full().max_w(rems(FRAME_REMS)).mx_auto().px_8().pt_6().pb_12().gap_3();
    if results.is_empty() {
        return frame
            .child(ui::empty_state(
                IconName::Search,
                "No settings found",
                format!("Nothing matches “{query}”. Try fewer words, or another name for it."),
                None,
                cx,
            ))
            .into_any_element();
    }
    let highlighted = view.read(cx).highlighted;
    let mut card = v_flex().w_full().rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.group_box).py_1();
    for (ix, entry) in results.iter().enumerate() {
        let open = view.clone();
        let hover = view.clone();
        let icon = match entry.kind {
            Kind::Page => IconName::File,
            Kind::Section => IconName::LayoutDashboard,
            Kind::Row => IconName::Settings2,
        };
        card = card.child(
            h_flex()
                .id(("settings-result", ix))
                .mx_1()
                .px_3()
                .py_2()
                .gap_3()
                .rounded(theme.radius)
                .when(ix == highlighted, |el| el.bg(theme.accent))
                .on_hover(move |hovered: &bool, _, cx| {
                    if *hovered {
                        hover.update(cx, |view, cx| {
                            view.highlighted = ix;
                            cx.notify();
                        });
                    }
                })
                .on_click(move |_, window, cx| open.update(cx, |view, cx| view.open_result(ix, window, cx)))
                .child(Icon::new(icon).size_4().flex_none().text_color(theme.muted_foreground))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).truncate().child(entry.title.clone()))
                        .when_some(entry.description.clone(), |el, d| {
                            el.child(div().text_xs().text_color(theme.muted_foreground).truncate().child(d))
                        }),
                )
                .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(entry.place())),
        );
    }
    frame
        .child(div().text_xs().text_color(theme.muted_foreground).child(match results.len() {
            1 => "1 setting".to_owned(),
            n => format!("{n} settings"),
        }))
        .child(card)
        .into_any_element()
}
