//! [`BrowserTabs`]: several pages in one preview, with a tab strip.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use url::Url;

use crate::address::host_label;
use crate::{BrowserEvent, BrowserView, ServerOffer};

/// Tabs open at most.
pub const MAX_TABS: usize = 8;

/// A tab in the background is released (its browser process with it, its
/// address kept) after this.
pub const RELEASE_HIDDEN_TAB: Duration = Duration::from_secs(5 * 60);

/// Several [`BrowserView`]s, one shown at a time, under a tab strip.
///
/// It reports what the shown tab reports, as a [`BrowserEvent`], and
/// [`ActiveTabChanged`](BrowserEvent::ActiveTabChanged) when another tab
/// shows. Only the shown tab is visible; one left in the background is
/// released after [`RELEASE_HIDDEN_TAB`] and loads again when shown.
pub struct BrowserTabs {
    tabs: Vec<Tab>,
    active: usize,
    visible: bool,
    suggestions: Vec<Url>,
    servers: Vec<ServerOffer>,
    offer_x11: bool,
}

struct Tab {
    view: Entity<BrowserView>,
    _events: Subscription,
    /// Releases the page while the tab is in the background.
    release: Task<()>,
}

impl EventEmitter<BrowserEvent> for BrowserTabs {}

impl Focusable for BrowserTabs {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.active().read(cx).focus_handle(cx)
    }
}

impl BrowserTabs {
    /// One blank tab; no page exists until it is shown with an address.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            tabs: Vec::new(),
            active: 0,
            visible: true,
            suggestions: Vec::new(),
            servers: Vec::new(),
            offer_x11: false,
        };
        let tab = this.make_tab(window, cx);
        this.tabs.push(tab);
        this
    }

    fn make_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Tab {
        let view = cx.new(|cx| BrowserView::new(window, cx));
        view.update(cx, |view, cx| {
            view.offer_x11_switch(self.offer_x11, cx);
            view.set_suggested_urls(self.suggestions.clone(), cx);
            view.set_local_servers(self.servers.clone(), cx);
            view.set_visible(false, cx);
        });
        let events = cx.subscribe(&view, |this, view, event: &BrowserEvent, cx| {
            let shown = this.active() == &view;
            match event {
                // What the tab strip shows changed.
                BrowserEvent::TitleChanged(_) | BrowserEvent::LoadingChanged(_) if !shown => cx.notify(),
                BrowserEvent::UrlChanged(_) if !shown => {
                    cx.notify();
                    cx.emit(BrowserEvent::TabsChanged);
                }
                _ if shown => {
                    cx.notify();
                    cx.emit(event.clone());
                }
                _ => {}
            }
        });
        Tab { view, _events: events, release: Task::ready(()) }
    }

    /// The tab shown.
    pub fn active(&self) -> &Entity<BrowserView> {
        &self.tabs[self.active].view
    }

    /// Which tab is shown.
    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Each tab's address, in order.
    pub fn urls(&self, cx: &App) -> Vec<Option<Url>> {
        self.tabs.iter().map(|t| t.view.read(cx).url().cloned()).collect()
    }

    /// Opens a tab after the shown one and shows it: on `url`, or blank
    /// with the address field focused. Refused past [`MAX_TABS`].
    pub fn new_tab(&mut self, url: Option<Url>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tabs.len() >= MAX_TABS {
            return false;
        }
        let tab = self.make_tab(window, cx);
        let at = self.active + 1;
        self.tabs.insert(at, tab);
        self.activate(at, window, cx);
        let view = self.active().clone();
        match url {
            Some(url) => view.update(cx, |view, cx| view.navigate(url, window, cx)),
            None => view.update(cx, |view, cx| view.focus_address(window, cx)),
        }
        cx.emit(BrowserEvent::TabsChanged);
        true
    }

    /// Closes a tab, releasing its page. The last tab is not closed: it is
    /// left blank instead.
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            let tab = self.make_tab(window, cx);
            let old = std::mem::replace(&mut self.tabs[0], tab);
            old.view.update(cx, |view, cx| view.suspend(cx));
            self.active = 0;
            self.sync_visibility(cx);
            cx.emit(BrowserEvent::UrlChanged(None));
            cx.emit(BrowserEvent::ActiveTabChanged);
            cx.emit(BrowserEvent::TabsChanged);
            cx.notify();
            return;
        }
        let closed = self.tabs.remove(index);
        closed.view.update(cx, |view, cx| view.suspend(cx));
        let was_active = index == self.active;
        if index < self.active || (was_active && self.active == self.tabs.len()) {
            self.active -= 1;
        }
        self.sync_visibility(cx);
        if was_active {
            self.announce_active(cx);
        }
        cx.emit(BrowserEvent::TabsChanged);
        cx.notify();
    }

    /// Shows the tab at `index`.
    pub fn activate(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() || index == self.active && self.active().read(cx).is_visible() == self.visible {
            return;
        }
        let changed = index != self.active;
        self.active = index;
        self.sync_visibility(cx);
        if changed {
            self.announce_active(cx);
        }
        cx.notify();
    }

    /// Shows the next tab (or the previous one), wrapping around.
    pub fn cycle(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len();
        let next = if forward { (self.active + 1) % n } else { (self.active + n - 1) % n };
        self.activate(next, window, cx);
    }

    /// Reopens tabs on these addresses, showing `active`.
    pub fn restore(&mut self, urls: Vec<Url>, active: usize, window: &mut Window, cx: &mut Context<Self>) {
        for (ix, url) in urls.into_iter().take(MAX_TABS).enumerate() {
            if ix > 0 {
                let tab = self.make_tab(window, cx);
                self.tabs.push(tab);
            }
            let view = self.tabs[ix].view.clone();
            view.update(cx, |view, cx| view.navigate(url, window, cx));
        }
        self.active = active.min(self.tabs.len() - 1);
        self.sync_visibility(cx);
        self.announce_active(cx);
    }

    fn announce_active(&mut self, cx: &mut Context<Self>) {
        let view = self.active().read(cx);
        let (url, title, loading) = (view.url().cloned(), view.title().cloned(), view.is_loading());
        cx.emit(BrowserEvent::UrlChanged(url));
        cx.emit(BrowserEvent::TitleChanged(title));
        cx.emit(BrowserEvent::LoadingChanged(loading));
        cx.emit(BrowserEvent::ActiveTabChanged);
    }

    /// The shown tab is visible while the tabs are; the others are hidden,
    /// and released after a while.
    fn sync_visibility(&mut self, cx: &mut Context<Self>) {
        let (active, visible) = (self.active, self.visible);
        for (ix, tab) in self.tabs.iter_mut().enumerate() {
            let shown = ix == active && visible;
            let view = tab.view.clone();
            let was = view.read(cx).is_visible();
            view.update(cx, |view, cx| view.set_visible(shown, cx));
            if shown {
                tab.release = Task::ready(());
            } else if ix != active && (was || !view.read(cx).is_suspended()) {
                let weak = view.downgrade();
                tab.release = cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(RELEASE_HIDDEN_TAB).await;
                    let _ = weak.update(cx, |view, cx| {
                        if !view.is_visible() {
                            view.suspend(cx);
                        }
                    });
                });
            }
        }
    }

    // ── What the owner hands every tab ─────────────────────────────────

    /// Loads `url` in the shown tab.
    pub fn navigate(&mut self, url: Url, window: &mut Window, cx: &mut Context<Self>) {
        self.active().clone().update(cx, |view, cx| view.navigate(url, window, cx));
    }

    /// The shown tab's address.
    pub fn url<'a>(&self, cx: &'a App) -> Option<&'a Url> {
        self.active().read(cx).url()
    }

    /// Shows or hides the shown tab (see [`BrowserView::set_visible`]).
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible != visible || self.active().read(cx).is_visible() != visible {
            self.visible = visible;
            self.sync_visibility(cx);
        }
    }

    /// Releases every tab's page (see [`BrowserView::suspend`]).
    pub fn suspend(&mut self, cx: &mut Context<Self>) {
        self.visible = false;
        for tab in &mut self.tabs {
            tab.release = Task::ready(());
            tab.view.update(cx, |view, cx| view.suspend(cx));
        }
    }

    /// Whether the shown tab's page is released.
    pub fn is_suspended(&self, cx: &App) -> bool {
        self.active().read(cx).is_suspended()
    }

    pub fn offer_x11_switch(&mut self, offer: bool, cx: &mut Context<Self>) {
        self.offer_x11 = offer;
        for tab in &self.tabs {
            tab.view.update(cx, |view, cx| view.offer_x11_switch(offer, cx));
        }
    }

    pub fn set_suggested_urls(&mut self, urls: Vec<Url>, cx: &mut Context<Self>) {
        self.suggestions = urls.clone();
        for tab in &self.tabs {
            tab.view.update(cx, |view, cx| view.set_suggested_urls(urls.clone(), cx));
        }
    }

    pub fn set_local_servers(&mut self, servers: Vec<ServerOffer>, cx: &mut Context<Self>) {
        self.servers = servers.clone();
        for tab in &self.tabs {
            tab.view.update(cx, |view, cx| view.set_local_servers(servers.clone(), cx));
        }
    }

    /// Whether the shown tab offers the local servers now.
    pub fn shows_servers(&self, cx: &App) -> bool {
        self.active().read(cx).shows_servers()
    }

    pub fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active().clone().update(cx, |view, cx| view.focus_address(window, cx));
    }

    // ── Rendering ──────────────────────────────────────────────────────

    fn render_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let closable = self.tabs.len() > 1 || self.active().read(cx).url().is_some();
        let tabs = self.tabs.iter().enumerate().map(|(ix, tab)| {
            let view = tab.view.read(cx);
            let label: SharedString = match (view.title(), view.url()) {
                (Some(title), _) => title.clone(),
                (None, Some(url)) => host_label(url).into(),
                (None, None) => "New tab".into(),
            };
            let selected = ix == self.active;
            let id = tab.view.entity_id();
            h_flex()
                .id(ElementId::Name(format!("browser-tab-{id}").into()))
                .flex_1()
                .min_w_16()
                .max_w_48()
                .h_7()
                .gap_1()
                .pl_2()
                .pr_0p5()
                .rounded(theme.radius)
                .text_xs()
                .cursor_pointer()
                .when(selected, |tab| tab.bg(theme.secondary).text_color(theme.secondary_foreground))
                .when(!selected, |tab| tab.text_color(theme.muted_foreground).hover(|tab| tab.bg(theme.list_hover)))
                .when(view.is_loading(), |tab| {
                    tab.child(gpui_kit::component::Icon::new(IconName::LoaderCircle).xsmall())
                })
                .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| this.close_tab(ix, window, cx)),
                )
                .when(closable, |tab| {
                    tab.child(
                        Button::new(ElementId::Name(format!("browser-tab-close-{id}").into()))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Close tab")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, window, cx);
                            })),
                    )
                })
        });
        h_flex()
            .flex_none()
            .w_full()
            .gap_1()
            .px_2()
            .pt_1()
            .children(tabs)
            .child(
                Button::new("browser-new-tab")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .disabled(self.tabs.len() >= MAX_TABS)
                    .tooltip("New tab")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.new_tab(None, window, cx);
                    })),
            )
    }
}

impl Render for BrowserTabs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("browser-tabs")
            .size_full()
            .bg(cx.theme().background)
            .child(self.render_strip(cx))
            .child(div().flex_1().min_h_0().w_full().child(self.active().clone()))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};

    use super::{BrowserTabs, MAX_TABS};

    #[gpui_kit::test]
    fn tabs_open_close_and_cycle(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |window, cx| cx.new(|cx| BrowserTabs::new(window, cx))).unwrap()
        });
        let state = |cx: &mut TestAppContext| {
            window.update(cx, |tabs, _, cx| (tabs.len(), tabs.active_index(), tabs.urls(cx).len())).unwrap()
        };
        assert_eq!(state(cx), (1, 0, 1));

        // New tabs open after the shown one and show.
        window.update(cx, |tabs, window, cx| assert!(tabs.new_tab(None, window, cx))).unwrap();
        window.update(cx, |tabs, window, cx| tabs.new_tab(None, window, cx)).unwrap();
        assert_eq!(state(cx), (3, 2, 3));
        let first = window.update(cx, |tabs, _, _| tabs.tabs[0].view.clone()).unwrap();
        window.update(cx, |tabs, window, cx| tabs.activate(0, window, cx)).unwrap();
        window.update(cx, |tabs, window, cx| tabs.new_tab(None, window, cx)).unwrap();
        assert_eq!(state(cx).1, 1, "after the shown tab");
        // Only the shown tab is visible.
        let visible = window
            .update(cx, |tabs, _, cx| tabs.tabs.iter().map(|t| t.view.read(cx).is_visible()).collect::<Vec<_>>())
            .unwrap();
        assert_eq!(visible, vec![false, true, false, false]);

        // Cycling wraps around.
        window.update(cx, |tabs, window, cx| tabs.cycle(false, window, cx)).unwrap();
        window.update(cx, |tabs, window, cx| tabs.cycle(false, window, cx)).unwrap();
        assert_eq!(state(cx).1, 3);

        // Closing a tab before the shown one keeps showing the same tab.
        window.update(cx, |tabs, window, cx| tabs.activate(2, window, cx)).unwrap();
        let shown = window.update(cx, |tabs, _, _| tabs.active().clone()).unwrap();
        window.update(cx, |tabs, window, cx| tabs.close_tab(0, window, cx)).unwrap();
        assert_eq!(state(cx), (3, 1, 3));
        assert!(window.update(cx, |tabs, _, _| tabs.active() == &shown && tabs.tabs.iter().all(|t| t.view != first)).unwrap());
        // Closing the shown last tab shows the one before it.
        window.update(cx, |tabs, window, cx| tabs.activate(2, window, cx)).unwrap();
        window.update(cx, |tabs, window, cx| tabs.close_tab(2, window, cx)).unwrap();
        assert_eq!(state(cx), (2, 1, 2));
        // The last tab is never closed: it is left blank.
        window.update(cx, |tabs, window, cx| tabs.close_tab(1, window, cx)).unwrap();
        window.update(cx, |tabs, window, cx| tabs.close_tab(0, window, cx)).unwrap();
        assert_eq!(state(cx), (1, 0, 1));

        // No more than MAX_TABS.
        for _ in 1..MAX_TABS {
            window.update(cx, |tabs, window, cx| assert!(tabs.new_tab(None, window, cx))).unwrap();
        }
        assert!(!window.update(cx, |tabs, window, cx| tabs.new_tab(None, window, cx)).unwrap());
    }
}
