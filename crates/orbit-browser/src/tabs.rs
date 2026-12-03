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

/// What a developer tools tab's address field shows.
const DEVTOOLS_URL: &str = "devtools://devtools/bundled/devtools_app.html";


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
    recent: Vec<Url>,
    offer_x11: bool,
    /// Shown as a mini player: the shown tab only, compact, no strip.
    compact: bool,
    /// Whether the strip offers a window of its own (not in that window).
    pops_out: bool,
    /// The remote host whose own browser the strip offers, by name.
    host_browser: Option<SharedString>,
    /// Where every tab's loopback addresses really open (a remote host's
    /// forwards); see [`BrowserView::set_loopback_route`].
    loopback_route: Option<crate::LoopbackRoute>,
}

struct Tab {
    view: Entity<BrowserView>,
    _events: Subscription,
    /// Releases the page while the tab is in the background.
    release: Task<()>,
    /// For a developer tools tab (Chrome), the tab it inspects.
    inspects: Option<EntityId>,
    /// The tab an agent drives (`orbit browser …`).
    agent: bool,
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
            recent: Vec::new(),
            offer_x11: false,
            compact: false,
            pops_out: true,
            host_browser: None,
            loopback_route: None,
        };
        let tab = this.make_tab(window, cx);
        this.tabs.push(tab);
        this
    }

    fn make_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Tab {
        let view = cx.new(|cx| BrowserView::new(window, cx));
        view.update(cx, |view, cx| {
            view.offer_x11_switch(self.offer_x11, cx);
            view.set_loopback_route(self.loopback_route.clone());
            view.set_suggested_urls(self.suggestions.clone(), cx);
            view.set_local_servers(self.servers.clone(), cx);
            view.set_recent_urls(self.recent.clone(), cx);
            view.set_visible(false, cx);
        });
        let events = cx.subscribe_in(&view, window, |this, view, event: &BrowserEvent, window, cx| {
            let shown = this.active() == view;
            match event {
                BrowserEvent::DevToolsOpened => this.open_devtools_tab(view, window, cx),
                BrowserEvent::DevToolsClosed => {
                    let id = view.entity_id();
                    if let Some(ix) = this.tabs.iter().position(|t| t.inspects == Some(id)) {
                        this.close_tab(ix, window, cx);
                    }
                }
                // What the tab strip shows changed.
                BrowserEvent::TitleChanged(_) | BrowserEvent::LoadingChanged(_) | BrowserEvent::AudioChanged
                    if !shown =>
                {
                    cx.notify()
                }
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
        Tab { view, _events: events, release: Task::ready(()), inspects: None, agent: false }
    }

    /// Shows the developer tools Chrome opened for `inspected` in a tab
    /// after it (closing tools it had open), or says why not when every tab
    /// is taken.
    fn open_devtools_tab(&mut self, inspected: &Entity<BrowserView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = inspected.update(cx, |view, _| view.take_devtools_page()) else { return };
        let id = inspected.entity_id();
        if let Some(ix) = self.tabs.iter().position(|t| t.inspects == Some(id)) {
            self.close_tab(ix, window, cx);
        }
        let Some(at) = self.tabs.iter().position(|t| t.view.entity_id() == id) else { return };
        if self.tabs.len() >= MAX_TABS {
            inspected.update(cx, |view, cx| view.set_devtools_open(false, cx));
            use gpui_kit::component::{WindowExt as _, notification::Notification};
            window.push_notification(
                Notification::warning(format!("Close a tab to open the developer tools: {MAX_TABS} tabs are open.")),
                cx,
            );
            return;
        }
        let mut tab = self.make_tab(window, cx);
        tab.inspects = Some(id);
        let url = Url::parse(DEVTOOLS_URL).expect("a valid address");
        tab.view.update(cx, |view, cx| view.attach_page(page, url, cx));
        self.tabs.insert(at + 1, tab);
        self.activate(at + 1, window, cx);
        cx.emit(BrowserEvent::TabsChanged);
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

    /// Each tab's address, in order; developer tools tabs have none to
    /// reopen.
    pub fn urls(&self, cx: &App) -> Vec<Option<Url>> {
        self.tabs.iter().map(|t| if t.inspects.is_some() { None } else { t.view.read(cx).url().cloned() }).collect()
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
        // A page's developer tools close with it.
        let id = self.tabs[index].view.entity_id();
        if let Some(tools) = self.tabs.iter().position(|t| t.inspects == Some(id)) {
            self.close_tab(tools, window, cx);
            if let Some(index) = self.tabs.iter().position(|t| t.view.entity_id() == id) {
                self.close_tab(index, window, cx);
            }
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
        if let Some(inspected) = closed.inspects
            && let Some(tab) = self.tabs.iter().find(|t| t.view.entity_id() == inspected)
        {
            tab.view.update(cx, |view, cx| view.set_devtools_open(false, cx));
        }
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
            if shown || tab.inspects.is_some() {
                // Developer tools can't be reopened once released: they stay.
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
        // Developer tools can't be reopened once released: their tabs close.
        let tools: Vec<usize> = (0..self.tabs.len()).rev().filter(|&ix| self.tabs[ix].inspects.is_some()).collect();
        for ix in tools {
            let tab = self.tabs.remove(ix);
            tab.view.update(cx, |view, cx| view.suspend(cx));
            if ix < self.active || self.active >= self.tabs.len() {
                self.active = self.active.saturating_sub(1);
            }
        }
        for tab in &mut self.tabs {
            tab.view.update(cx, |view, cx| view.set_devtools_open(false, cx));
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

    /// Routes every tab's loopback addresses, also tabs opened later; see
    /// [`BrowserView::set_loopback_route`].
    pub fn set_loopback_route(&mut self, route: Option<crate::LoopbackRoute>, cx: &mut Context<Self>) {
        self.loopback_route = route.clone();
        for tab in &self.tabs {
            tab.view.update(cx, |view, _| view.set_loopback_route(route.clone()));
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

    /// Shows the tabs as a mini player: the shown tab compact, without the
    /// strip (see [`BrowserView::set_compact`]).
    pub fn set_compact(&mut self, compact: bool, cx: &mut Context<Self>) {
        self.compact = compact;
        for tab in &self.tabs {
            tab.view.update(cx, |view, cx| view.set_compact(compact, cx));
        }
        cx.notify();
    }

    /// The tab an agent drives: the one marked as the agent's, else a new
    /// one after the shown tab (a blank shown tab is taken instead), shown.
    /// `None` when every tab is taken.
    pub fn agent_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<BrowserView>> {
        if let Some(ix) = self.tabs.iter().position(|t| t.agent) {
            self.activate(ix, window, cx);
            return Some(self.tabs[ix].view.clone());
        }
        let blank = self.active().read(cx).url().is_none() && self.tabs[self.active].inspects.is_none();
        if !blank {
            if self.tabs.len() >= MAX_TABS {
                return None;
            }
            let tab = self.make_tab(window, cx);
            self.tabs.insert(self.active + 1, tab);
            self.activate(self.active + 1, window, cx);
        }
        let active = self.active;
        self.tabs[active].agent = true;
        cx.emit(BrowserEvent::TabsChanged);
        cx.notify();
        Some(self.tabs[active].view.clone())
    }

    /// Every tab: its address, title and whether an agent drives it.
    pub fn tab_list(&self, cx: &App) -> Vec<(Option<Url>, Option<SharedString>, bool)> {
        self.tabs
            .iter()
            .map(|t| {
                let view = t.view.read(cx);
                (view.url().cloned(), view.title().cloned(), t.agent)
            })
            .collect()
    }

    /// Offers (or not) opening the shown address in the browser of the
    /// remote host named `host`, where its `localhost` is.
    pub fn set_host_browser(&mut self, host: Option<SharedString>, cx: &mut Context<Self>) {
        if self.host_browser != host {
            self.host_browser = host;
            cx.notify();
        }
    }

    /// Offers (or not) Open in a window and Picture in picture.
    pub fn set_pops_out(&mut self, pops_out: bool, cx: &mut Context<Self>) {
        self.pops_out = pops_out;
        cx.notify();
    }

    /// The shown tab's title, or its address.
    pub fn label(&self, cx: &App) -> SharedString {
        let view = self.active().read(cx);
        match (view.title(), view.url()) {
            (Some(title), _) => title.clone(),
            (None, Some(url)) => host_label(url).into(),
            (None, None) => "Preview".into(),
        }
    }

    /// Every tab's annotation note field, for an owner that adds dictation to them.
    pub fn annotation_notes(&self, cx: &App) -> Vec<Entity<gpui_kit::component::input::InputState>> {
        self.tabs.iter().map(|t| t.view.read(cx).annotation_note().clone()).collect()
    }

    /// Offers addresses opened lately on every tab's empty page.
    pub fn set_recent_urls(&mut self, urls: Vec<Url>, cx: &mut Context<Self>) {
        self.recent = urls.clone();
        for tab in &self.tabs {
            tab.view.update(cx, |view, cx| view.set_recent_urls(urls.clone(), cx));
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
                .child(match (view.is_loading(), view.favicon()) {
                    (true, _) => gpui_kit::component::Icon::new(IconName::LoaderCircle).xsmall().into_any_element(),
                    (false, Some(icon)) => {
                        img(ImageSource::Image(icon.clone())).size_3p5().flex_none().into_any_element()
                    }
                    (false, None) => gpui_kit::component::Icon::new(if tab.inspects.is_some() {
                        IconName::Inspector
                    } else {
                        IconName::Globe
                    })
                    .xsmall()
                    .text_color(theme.muted_foreground)
                    .into_any_element(),
                })
                .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                .when(tab.agent, |this| {
                    this.child(
                        div()
                            .id(ElementId::Name(format!("browser-tab-agent-{id}").into()))
                            .child(gpui_kit::component::Icon::new(IconName::Bot).xsmall().text_color(theme.primary))
                            .tooltip(|window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("The agent’s tab: it opens pages and clicks here").build(window, cx)
                            }),
                    )
                })
                .when(view.is_audible() || view.is_muted(), |tab| {
                    let muted = view.is_muted();
                    let target = self.tabs[ix].view.clone();
                    tab.child(
                        Button::new(ElementId::Name(format!("browser-tab-mute-{id}").into()))
                            .ghost()
                            .xsmall()
                            .icon(if muted { IconName::VolumeX } else { IconName::Volume2 })
                            .tooltip(if muted { "Unmute tab" } else { "Mute tab" })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                target.update(cx, |view, cx| view.set_muted(!muted, cx));
                            })),
                    )
                })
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
            .child(div().flex_1())
            .when_some(self.host_browser.clone().filter(|_| self.pops_out), |strip, host| {
                strip.child(
                    Button::new("browser-on-host")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Network)
                        .tooltip(format!("Open on {host}: its own browser, where its localhost is"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let url = this.active().read(cx).url().cloned();
                            cx.emit(BrowserEvent::OpenOnHost(url));
                        })),
                )
            })
            .when(self.pops_out, |strip| {
                strip.child(
                    Button::new("browser-devices")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Smartphone)
                        .tooltip("Devices: the running iOS Simulators and Android Emulators")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(BrowserEvent::OpenDevices))),
                )
            })
            .when(self.pops_out, |strip| strip.child(
                Button::new("browser-pop-out")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ExternalLink)
                    .tooltip("Open the preview in its own window")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(BrowserEvent::PopOut { floating: false }))),
            ))
            .when(self.pops_out, |strip| strip.child(
                Button::new("browser-picture-in-picture")
                    .ghost()
                    .xsmall()
                    .icon(IconName::PictureInPicture2)
                    .tooltip("Picture in picture: a small window above the others")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(BrowserEvent::PopOut { floating: true }))),
            ))
    }
}

impl Render for BrowserTabs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("browser-tabs")
            .size_full()
            .bg(cx.theme().background)
            .when(!self.compact, |tabs| tabs.child(self.render_strip(cx)))
            .child(div().flex_1().min_h_0().w_full().child(self.active().clone()))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};

    use super::{BrowserTabs, MAX_TABS};

    #[gpui_kit::test]
    fn a_mini_player_shows_the_tab_compact_and_a_freeform_size_comes_back(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |window, cx| cx.new(|cx| BrowserTabs::new(window, cx))).unwrap()
        });
        window
            .update(cx, |tabs, _, cx| {
                assert_eq!(tabs.label(cx).as_ref(), "Preview");
                let view = tabs.active().clone();
                view.update(cx, |view, cx| view.set_viewport(crate::Viewport::custom(800, 600), cx));
                tabs.set_compact(true, cx);
                assert!(view.read(cx).is_compact());
                // A page laid out at a set size keeps it, scaled down.
                assert_eq!(view.read(cx).viewport(), crate::Viewport::custom(800, 600));
                tabs.set_compact(false, cx);
                assert!(!view.read(cx).is_compact());
                assert_eq!(view.read(cx).viewport(), crate::Viewport::custom(800, 600));
            })
            .unwrap();
    }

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
