//! The window: title bar, sidebar, and the routed main area.
//!
//! Every command is an Action handled here, so a button, a menu item, the
//! palette and a key binding all run the same code.
//!
//! The workspace also owns what spans views: tiles (several threads side by
//! side), attention (calm notifications, the window title, the taskbar or
//! dock asking for attention), hand-offs from a second launch, and the
//! user's key bindings.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, TitleBar, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::actions::*;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::automations::{AutomationsView, NewAutomation};
use crate::fleet::FleetView;
use crate::forge::{ForgeView, GoPullRequests};
use crate::home::HomeView;
use crate::inbox::InboxView;
use crate::instance::{Intent, Launch};
use crate::notify::{self, Note, NoteKind};
use crate::sidebar::{NewThreadIn, Sidebar};
use crate::thread::{ThreadView, ThreadViewEvent};
use crate::tiles::{self, Direction, MAX_TILES};
use crate::ui::{Attention, Glyph, StatusGlyph};
use crate::{keymap, palette, prefs, settings, shortcuts, thread_menu};
use crate::ui::NamedTooltip as _;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Home,
    Thread(ThreadId),
    Inbox,
    Fleet,
    /// Pull requests and issues.
    Forge,
    /// Scheduled and triggered agent runs.
    Automations,
    /// Full-window settings, with their own navigation in place of the
    /// sidebar.
    Settings,
    /// Agent teams and races: their overview, a team, a race's compare
    /// view, the constellation (`crate::teams::TeamsPage`).
    Teams,
    /// Limits, tokens and cost (`crate::usage::page`).
    Usage,
    /// Durable multi-step runs (`crate::workflows`).
    Workflows,
}

/// Where a host's window was: kept while the window shows another host,
/// and restored when it comes back.
#[derive(Clone, Debug)]
pub struct WindowMemory {
    route: Route,
    history: Vec<ThreadId>,
}

/// Threads whose views stay alive for instant switching (tiles always do).
/// Older views are dropped and their timelines released; their terminals
/// keep running in the engine and come back, with their scrollback and
/// layout, when the thread is shown again (`thread::terminal`).
const LIVE_VIEWS: usize = 6;

/// Marks a thread's toast, so opening the thread closes it.
struct ThreadNote;
/// Marks a burst's toast.
struct BurstNote;
/// Marks the key bindings report.
struct KeymapNote;

pub struct Workspace {
    app: Entity<AppState>,
    route: Route,
    /// The project of the thread on show, as last seen: where to go when
    /// it is deleted.
    route_project: Option<Option<ProjectId>>,
    history: Vec<ThreadId>,
    /// Back and forward (`crate::nav_history`).
    nav: crate::nav_history::NavHistory<Route>,
    sidebar: Entity<Sidebar>,
    sidebar_open: bool,
    /// The sidebar's width when a drag on its edge began: dragged past its
    /// minimum, it hides and keeps this width for when it comes back.
    resize_from: Option<f32>,
    split: Entity<ResizableState>,
    home: Entity<HomeView>,
    inbox: Entity<InboxView>,
    fleet: Entity<FleetView>,
    forge: Entity<ForgeView>,
    automations: Entity<AutomationsView>,
    workflows: Entity<crate::workflows::WorkflowsView>,
    teams: Entity<crate::teams::TeamsPage>,
    usage: Entity<crate::usage::page::UsageView>,
    /// Plugins' panels, as tabs beside the work area.
    plugin_dock: Entity<crate::plugins::dock::PluginDock>,
    plugin_split: Entity<ResizableState>,
    threads: Vec<(ThreadId, Entity<ThreadView>)>,
    /// Threads shown side by side, in grid order; empty or two or more.
    tiles: Vec<ThreadId>,
    /// The threads last told they are on screen ([`Self::sync_shown_threads`]).
    shown_threads: Vec<ThreadId>,
    /// The thread whose preview plays on in the corner (the mini player)
    /// since it left the screen with its preview open.
    mini_player: Option<ThreadId>,
    /// Tiles from least to most recently focused, to pick one to replace.
    tile_recency: Vec<ThreadId>,
    /// Tiles closed, for Reopen closed view.
    closed_views: tiles::ClosedViews,
    maximized: bool,
    tile_focus: HashMap<ThreadId, Subscription>,
    focus: FocusHandle,
    /// Debug builds: a screen to open once data arrives
    /// (`ORBIT_DEBUG_ROUTE` = `latest`, `inbox`, `fleet`, `terminal`,
    /// `plugin-panel:<plugin>:<panel>`, `plugin-review:<plugin>`,
    /// `plugin-log:<plugin>`, `plugin-settings:<plugin>`,
    /// `tiles`, `shortcuts`, `palette`, `quit`, `delete`), for screenshots
    /// and visual checks.
    debug_route: Option<String>,
    tracker: notify::Tracker,
    burst: Vec<Note>,
    burst_since: Option<Instant>,
    _flush: Option<Task<()>>,
    /// Threads waiting on the user, as the window title last said.
    title_count: usize,
    /// Where closing settings returns to.
    before_settings: Route,
    settings_focus: FocusHandle,
    /// Where focus last was in each F6 region.
    region_memory: crate::regions::Memory,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        let sidebar = cx.new(|cx| Sidebar::new(app.clone(), weak.clone(), window, cx));
        let home = cx.new(|cx| HomeView::new(app.clone(), weak.clone(), window, cx));
        let inbox = cx.new(|cx| InboxView::new(app.clone(), weak.clone(), window, cx));
        let fleet = cx.new(|cx| FleetView::new(app.clone(), weak.clone(), cx));
        let forge = cx.new(|cx| ForgeView::new(app.clone(), weak.clone(), window, cx));
        let automations = cx.new(|cx| AutomationsView::new(app.clone(), weak.clone(), cx));
        let workflows = cx.new(|cx| crate::workflows::WorkflowsView::new(app.clone(), weak.clone(), window, cx));
        let teams = cx.new(|cx| crate::teams::TeamsPage::new(app.clone(), weak.clone(), window, cx));
        let usage = cx.new(|cx| crate::usage::page::UsageView::new(app.clone(), weak.clone(), cx));
        let split = cx.new(|_| ResizableState::default());
        // The sidebar's width is kept as it is dragged (Reset sidebar width
        // in the palette puts the default back).
        let width_sub = cx.subscribe(&split, |this: &mut Self, split, _: &gpui_kit::component::resizable::ResizablePanelEvent, cx| {
            if !this.sidebar_open {
                return;
            }
            let Some(width) = split.read(cx).sizes().first().map(|w| f32::from(*w)) else { return };
            let width = width.clamp(prefs::SIDEBAR_MIN, prefs::SIDEBAR_MAX).round();
            if prefs::get(cx).sidebar_width != Some(width) {
                prefs::update(cx, |p| p.sidebar_width = Some(width));
            }
        });
        let plugin_dock = cx.new(|_| crate::plugins::dock::PluginDock::new(app.clone()));
        let plugin_split = cx.new(|_| ResizableState::default());
        let subs = vec![
            width_sub,
            cx.observe_window_appearance(window, |_, window, cx| {
                if settings::get(cx).appearance.mode == ColorMode::System {
                    settings::reapply_appearance(window, cx);
                }
            }),
            // Field values, chat width and the page itself follow the model.
            cx.observe_global::<settings::SettingsModel>(|_, cx| cx.notify()),
            // Back in front: the user may have edited the key bindings.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    // Limits are read while a window is in front.
                    crate::usage::front(&this.app, cx);
                }
                let waiting = if window.is_window_active() { 0 } else { InboxView::waiting(this.app.read(cx).state()) };
                crate::badge::show(waiting, window);
                if window.is_window_active()
                    && let Some(report) = keymap::reload_if_changed(cx)
                {
                    this.show_keymap_report(&report, true, window, cx);
                }
                // ...and their own theme files.
                if window.is_window_active() {
                    crate::theme::reload_custom_if_changed(cx);
                }
            }),
            // Follow deletions: never leave the user on a thread that is gone.
            cx.observe_in(&app, window, |this, app, window, cx| {
                this.run_debug_route(window, cx);
                let connected = app.read(cx).connection().is_none_or(|c| *c == orbit_net::ConnectionStatus::Connected);
                if connected {
                    let state = app.read(cx).state();
                    let gone: Vec<ThreadId> =
                        this.tiles.iter().copied().filter(|id| !state.threads.contains_key(id)).collect();
                    for id in gone {
                        this.remove_tile(id, window, cx);
                    }
                    if let Route::Thread(id) = this.route {
                        let state = app.read(cx).state();
                        match state.threads.get(&id) {
                            Some(thread) => this.route_project = Some(thread.project),
                            None => {
                                // A deleted thread gives way to the newest
                                // active one of its project, else Home.
                                let next = this.route_project.and_then(|project| successor(state, project));
                                this.threads.retain(|(t, _)| *t != id);
                                this.route = Route::Home;
                                if let Some(next) = next {
                                    this.navigate(Route::Thread(next), window, cx);
                                }
                            }
                        }
                    }
                }
                this.observe_attention(window, cx);
                cx.notify();
            }),
        ];
        // Toasts sit top right below the view headers (a thread's title row
        // and its buttons), clear of the composer at the bottom; at most
        // three at once.
        {
            let below_headers = gpui_kit::component::TITLE_BAR_HEIGHT + window.rem_size() * 3.5;
            let notification = &mut gpui_kit::component::Theme::global_mut(cx).notification;
            notification.placement = Anchor::TopRight;
            notification.margins.top = below_headers;
            notification.max_items = 3;
        }
        // Views bind their own keys as they are built (the composer above), so
        // the user's rules are put back after them, to win; problems in the
        // file are shown once the window is up.
        let report = keymap::reload(cx);
        cx.defer_in(window, move |this, window, cx| this.show_keymap_report(&report, false, window, cx));
        // Saved in another editor: applied at once, with the same report.
        if let Some(mut changes) = keymap::watch(cx) {
            cx.spawn_in(window, async move |this, cx| {
                use futures::StreamExt as _;
                while changes.next().await.is_some() {
                    // An editor's save is a burst of events: read once it settles.
                    cx.background_executor().timer(std::time::Duration::from_millis(120)).await;
                    while changes.try_recv().is_ok() {}
                    let shown = this.update_in(cx, |this, window, cx| {
                        if let Some(report) = keymap::reload_if_changed(cx) {
                            this.show_keymap_report(&report, true, window, cx);
                        }
                    });
                    if shown.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        // A window that opens with nothing focused (the home page) still
        // takes the workspace's keys, F6 among them.
        let focus = cx.focus_handle();
        let initial = focus.clone();
        window.defer(cx, move |window, cx| {
            if window.focused(cx).is_none() {
                initial.focus(window, cx);
            }
        });
        Self {
            app,
            route: Route::Home,
            route_project: None,
            history: Vec::new(),
            nav: Default::default(),
            sidebar,
            sidebar_open: !prefs::get(cx).sidebar_hidden,
            resize_from: None,
            split,
            home,
            inbox,
            fleet,
            forge,
            automations,
            workflows,
            teams,
            usage,
            plugin_dock,
            plugin_split,
            threads: Vec::new(),
            tiles: Vec::new(),
            shown_threads: Vec::new(),
            mini_player: None,
            tile_recency: Vec::new(),
            closed_views: Default::default(),
            maximized: false,
            tile_focus: HashMap::new(),
            focus,
            debug_route: if cfg!(debug_assertions) { std::env::var("ORBIT_DEBUG_ROUTE").ok() } else { None },
            tracker: notify::Tracker::default(),
            burst: Vec::new(),
            burst_since: None,
            _flush: None,
            title_count: 0,
            before_settings: Route::Home,
            settings_focus: cx.focus_handle(),
            region_memory: Default::default(),
            _subscriptions: subs,
        }
    }

    fn run_debug_route(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(route) = self.debug_route.take() else { return };
        match route.as_str() {
            "add-host" => {
                window.defer(cx, crate::hosts::add::open);
                return;
            }
            "install-host" if self.app.read(cx).link().is_some_and(|l| l.phase().waits_on_user()) => {
                let app = self.app.clone();
                window.defer(cx, move |window, cx| crate::hosts::install::open(&app, window, cx));
                return;
            }
            "install-host" => {
                self.debug_route = Some(route);
                return;
            }
            // Plugins, once the host has said which are installed:
            // `plugin-panel:<plugin>:<panel>` opens a panel in the dock,
            // `plugin-review:<plugin>` the consent dialog.
            plugin if ["plugin-panel:", "plugin-review:", "plugin-log:", "plugin-settings:"].iter().any(|p| plugin.starts_with(p)) => {
                let mut parts = plugin.splitn(3, ':').skip(1);
                let id = parts.next().unwrap_or_default().to_owned();
                let Some(info) = crate::plugins::state(cx).plugin(&id).cloned() else {
                    self.debug_route = Some(route);
                    return;
                };
                let app = self.app.clone();
                if plugin.starts_with("plugin-panel:") {
                    let panel = parts.next().unwrap_or_default().to_owned();
                    self.plugin_dock.update(cx, |dock, cx| dock.open(&id, &panel, cx));
                } else if plugin.starts_with("plugin-log:") {
                    window.defer(cx, move |window, cx| crate::plugins::consent::show_logs(&app, &info, window, cx));
                } else if plugin.starts_with("plugin-settings:") {
                    window.defer(cx, move |window, cx| crate::plugins::settings::open(&app, &info, window, cx));
                } else {
                    window.defer(cx, move |window, cx| crate::plugins::consent::review(&app, &info, window, cx));
                }
                return;
            }
            // Shows another host once this one has its threads.
            switch if switch.starts_with("switch:") => {
                if self.app.read(cx).has_snapshot() || self.app.read(cx).active_entry().id == switch["switch:".len()..] {
                    let id = SharedString::from(switch["switch:".len()..].to_owned());
                    window.defer(cx, move |window, cx| crate::hosts::switch_to(id, window, cx));
                } else {
                    self.debug_route = Some(route);
                }
                return;
            }
            _ => {}
        }
        let state = self.app.read(cx).state();
        if state.threads.is_empty() && route != "settings" {
            self.debug_route = Some(route);
            return;
        }
        // After a moment, so the requests arrive the way live ones do (and
        // notify).
        #[cfg(debug_assertions)]
        if std::env::var("ORBIT_DEBUG_DEMO").is_ok_and(|v| v == "teams") {
            let app = self.app.clone();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(800)).await;
                cx.update(|cx| crate::teams::demo::apply(&app, cx));
            })
            .detach();
        }
        #[cfg(debug_assertions)]
        if std::env::var("ORBIT_DEBUG_DEMO").is_ok_and(|v| v == "attention") {
            let app = self.app.clone();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                app.update(cx, |app, cx| app.debug_edit_threads(crate::demo::apply, cx));
            })
            .detach();
        }
        let state = self.app.read(cx).state();
        let mut recent: Vec<&Thread> = state.threads.values().filter(|t| !t.archived && t.settled_ms.is_none()).collect();
        recent.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        let recent: Vec<ThreadId> = recent.iter().map(|t| t.id).collect();
        match route.as_str() {
            "inbox" => self.navigate(Route::Inbox, window, cx),
            "fleet" => self.navigate(Route::Fleet, window, cx),
            "forge" => self.navigate(Route::Forge, window, cx),
            "automations" => self.navigate(Route::Automations, window, cx),
            "workflows" => self.navigate(Route::Workflows, window, cx),
            "automation-editor" | "automation-new" => {
                self.navigate(Route::Automations, window, cx);
                let (view, editing) = (self.automations.clone(), route == "automation-editor");
                window.defer(cx, move |window, cx| view.update(cx, |view, cx| view.debug_open_editor(editing, window, cx)));
            }
            // A thread by part of its title, archived and settled included.
            route if route.starts_with("title:") => {
                let needle = route["title:".len()..].to_lowercase();
                let found = state.threads.values().find(|t| t.title.to_lowercase().contains(&needle)).map(|t| t.id);
                if let Some(id) = found {
                    self.navigate(Route::Thread(id), window, cx);
                }
            }
            // A team architect's thread: crew strip, Team button.
            "architect" => {
                let lead = state.teams.values().max_by_key(|t| t.workers.len()).map(|t| t.architect);
                if let Some(id) = lead {
                    self.navigate(Route::Thread(id), window, cx);
                }
            }
            "teams" | "team" | "compare" | "galaxy" | "race" => {
                self.teams.update(cx, |page, cx| page.debug_show(&route, cx));
                self.navigate(Route::Teams, window, cx);
            }
            "latest" | "terminal" => {
                if let Some(id) = recent.first() {
                    self.navigate(Route::Thread(*id), window, cx);
                }
                if route == "terminal" {
                    self.toggle_terminal(&ToggleTerminal, window, cx);
                }
            }
            // The latest thread (its ORBIT_DEBUG_THREAD steps open
            // terminals), then every other thread, so its view is dropped,
            // then the latest again: its terminals come back.
            "evict" => {
                let Some(first) = recent.first().copied() else { return };
                let others: Vec<ThreadId> = state.threads.keys().copied().filter(|t| *t != first).collect();
                self.navigate(Route::Thread(first), window, cx);
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        for id in &others {
                            this.navigate(Route::Thread(*id), window, cx);
                        }
                        let dropped = this.view(first).is_none();
                        log::info!("debug evict: the first thread's view was dropped: {dropped}");
                        // Steps would open more terminals in the views to come.
                        crate::thread::terminal::DEBUG_STEPS_OFF.store(true, std::sync::atomic::Ordering::Relaxed);
                        this.navigate(Route::Thread(first), window, cx);
                    });
                })
                .detach();
            }
            "tiles" => {
                if let Some(first) = recent.first() {
                    self.navigate(Route::Thread(*first), window, cx);
                }
                for id in recent.iter().skip(1).take(2) {
                    self.open_beside(*id, window, cx);
                }
            }
            "shortcuts" => window.defer(cx, shortcuts::open),
            "settings" => self.navigate(Route::Settings, window, cx),
            // An error toast with details, and the quit confirmation.
            "error-toast" => {
                if let Some(id) = recent.first() {
                    self.navigate(Route::Thread(*id), window, cx);
                }
                let message = "git push was rejected: the remote has commits this branch doesn’t.\n\
                    To github.com:acme/storefront-web.git\n ! [rejected]        topic -> topic (fetch first)\n\
                    error: failed to push some refs to 'github.com:acme/storefront-web.git'\n\
                    hint: Updates were rejected because the remote contains work that you do not have locally.";
                window.push_notification(crate::notify::error(message).title("Couldn’t push"), cx);
            }
            // The delete confirmation, on the thread with the most side
            // chats (and automations), else the latest.
            "delete" => {
                let extras = |id: &ThreadId| {
                    let e = crate::project::worktrees::delete_extras(state, &[*id]);
                    e.side_chats.len() + e.automations.len()
                };
                let target = recent.iter().rev().max_by_key(|id| extras(id)).and_then(|id| state.threads.get(id)).cloned();
                if let Some(thread) = target {
                    let app = self.app.clone();
                    window.defer(cx, move |window, cx| crate::project::worktrees::confirm_delete(app, &thread, window, cx));
                }
            }
            // The confirmation as it reads with a running turn and one
            // waiting for an answer (seeded threads are idle after a start).
            "quit" => {
                let stopping = match agents_quitting_stops(cx) {
                    real if !real.is_empty() => real,
                    _ => recent
                        .iter()
                        .take(2)
                        .zip([Stops::Running, Stops::Waiting])
                        .filter_map(|(id, state)| {
                            let thread = thread_title_of(&self.app, *id, cx)?;
                            Some(Stopping { title: thread, state })
                        })
                        .collect(),
                };
                window.defer(cx, move |window, cx| {
                    allow_quit_reset(cx);
                    ask_quit(window, cx, stopping);
                })
            }
            "usage" | "usage-spend" => self.navigate(Route::Usage, window, cx),
            // A thread waiting for its usage limit: the banner and its offer.
            "limited" => {
                let limited = state.threads.values().find(|t| matches!(t.status, ThreadStatus::RateLimited { .. })).map(|t| t.id);
                if let Some(id) = limited {
                    self.navigate(Route::Thread(id), window, cx);
                }
            }
            #[cfg(debug_assertions)]
            "selection" => {
                if let Some(id) = recent.first() {
                    self.navigate(Route::Thread(*id), window, cx);
                }
                self.sidebar.update(cx, |sidebar, cx| sidebar.debug_select(3, cx));
            }
            "palette" => {
                let this = cx.entity();
                window.defer(cx, move |window, cx| palette::open(this, "", window, cx));
            }
            // A thread in a new worktree of the first project, with a
            // message waiting: the setup card and the setup tab.
            "new-worktree" => {
                let Some(project) = state.projects.first().map(|p| p.id) else { return };
                let config = state.defaults.clone();
                let place = ThreadPlace::NewWorktree { base: None };
                let task = self.app.update(cx, |app, cx| app.call(Command::CreateThreadAt { project, config, place }, cx));
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Reply::Thread(id)) = task.await else { return };
                    let _ = this.update_in(cx, |this, window, cx| {
                        let text = "Add a health check endpoint".to_owned();
                        this.app.update(cx, |app, cx| app.run(Command::Send { thread: id, text, attachments: Vec::new(), steer: false }, window, cx));
                        this.navigate(Route::Thread(id), window, cx);
                    });
                })
                .detach();
            }
            _ => {}
        }
        // Debug builds: keys to press once the screen is up, a moment
        // apart (`ORBIT_DEBUG_KEYS="f6 f6 tab"`), for focus screenshots.
        #[cfg(debug_assertions)]
        if let Ok(keys) = std::env::var("ORBIT_DEBUG_KEYS") {
            // `Keystroke::parse` wants static text; a debug run leaks a few bytes.
            let keys: Vec<&'static str> = keys.split_whitespace().map(|k| &*Box::leak(k.to_owned().into_boxed_str())).collect();
            cx.spawn_in(window, async move |_, cx| {
                for key in keys {
                    cx.background_executor().timer(std::time::Duration::from_millis(700)).await;
                    let Ok(stroke) = Keystroke::parse(key) else { continue };
                    let _ = cx.update(|window, cx| window.dispatch_keystroke(stroke, cx));
                }
            })
            .detach();
        }
    }

    // ── Attention ────────────────────────────────────────────────────────

    /// Threads on screen: the open one, or every visible tile.
    pub fn visible_threads(&self) -> Vec<ThreadId> {
        match self.route {
            Route::Thread(id) if self.tiles.contains(&id) && !self.maximized => self.tiles.clone(),
            Route::Thread(id) => vec![id],
            _ => Vec::new(),
        }
    }

    /// The teams page, to show a team, a race or the constellation before
    /// navigating to [`Route::Teams`].
    pub fn teams_page(&self) -> &Entity<crate::teams::TeamsPage> {
        &self.teams
    }

    pub fn tiles(&self) -> &[ThreadId] {
        &self.tiles
    }

    /// Threads opened in this window, least recent first.
    pub fn history(&self) -> &[ThreadId] {
        &self.history
    }

    /// Notes what changed since the last look; a burst is shown once it
    /// goes quiet. Also keeps the window title's count current.
    fn observe_attention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Quota alerts (80 % and 95 % of a window) follow the same rules.
        crate::usage::alerts::check(window, cx);
        let prefs = settings::get(cx).notifications.clone();
        let active = window.is_window_active();
        let visible = self.visible_threads();
        let state = self.app.read(cx).state();
        // A side chat is on screen when its thread is; only its requests
        // notify (its answers show in the thread's panel).
        // Threads with a hidden tag (Settings › Threads) are muted too.
        let notes = self.tracker.observe(state.threads.values(), &prefs, |id| {
            state.threads_state.hidden(id) || (active && visible.contains(&crate::inbox::destination(state, id).0))
        });
        let notes = side_chat_notes(notes, state);
        let waiting = InboxView::waiting(state);
        // The dock or taskbar shows the count while the window is behind.
        crate::badge::show(if active { 0 } else { waiting }, window);
        if waiting != self.title_count {
            self.title_count = waiting;
            window.set_window_title(&match waiting {
                0 => "Orbit".to_owned(),
                1 => "Orbit · 1 needs you".to_owned(),
                n => format!("Orbit · {n} need you"),
            });
        }
        if notes.is_empty() {
            return;
        }
        let since = *self.burst_since.get_or_insert_with(Instant::now);
        self.burst.extend(notes);
        let delay = notify::QUIET.min(notify::MAX_WAIT.saturating_sub(since.elapsed()));
        self._flush = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update_in(cx, |this, window, cx| this.flush_notes(window, cx));
        }));
    }

    /// Shows the burst as one notification: a toast when the window is in
    /// front; otherwise a system notification, a request for attention and,
    /// if allowed, one short sound.
    fn flush_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.burst_since = None;
        let active = window.is_window_active();
        let visible = self.visible_threads();
        let state = self.app.read(cx).state();
        let notes: Vec<Note> = std::mem::take(&mut self.burst)
            .into_iter()
            .filter(|n| !(active && visible.contains(&crate::inbox::destination(state, n.thread).0)))
            .collect();
        let Some(summary) = notify::summarize(&notes) else { return };
        // A side chat's note opens its thread with the side panel on it.
        let open = summary.open.map(|id| crate::inbox::destination(state, id));
        let note = match summary.kind {
            NoteKind::NeedsYou => Notification::warning(summary.body.clone()),
            NoteKind::Failed => crate::notify::error(summary.body.clone()),
            // Not an error: the turn goes on by itself after the reset.
            NoteKind::Quota => Notification::info(summary.body.clone()),
            NoteKind::Finished => Notification::success(summary.body.clone()),
        }
        .title(summary.title.clone());
        let note = match open {
            Some((id, _)) => note.id1::<ThreadNote>(("thread-note", id.0)),
            None => note.id::<BurstNote>(),
        };
        let weak = cx.weak_entity();
        let note = note.on_click(move |_, window, cx| {
            window.activate_window();
            if let Some((id, Some(side))) = open {
                crate::thread::side::show_chat(id, side, cx);
            }
            let route = open.map_or(Route::Inbox, |(id, _)| Route::Thread(id));
            let _ = weak.update(cx, |ws, cx| ws.navigate(route, window, cx));
        });
        if active {
            window.push_notification(note, cx);
        } else {
            window.push_notification(note.system(), cx);
            // Only what the user has to act on asks for attention.
            if matches!(summary.kind, NoteKind::NeedsYou | NoteKind::Failed) {
                window.request_attention();
            }
            // Each kind its own tone (Settings › Notifications › Sounds).
            let tone = match summary.kind {
                NoteKind::NeedsYou => crate::sounds::Tone::NeedsYou,
                // Settings › Notifications counts a usage limit with failures.
                NoteKind::Failed | NoteKind::Quota => crate::sounds::Tone::Failed,
                NoteKind::Finished => crate::sounds::Tone::Finished,
            };
            let p = prefs::get(cx);
            if p.sounds && p.sound_kinds.plays(tone) && !crate::sounds::play(tone) {
                window.play_system_bell();
            }
        }
    }

    fn show_keymap_report(&self, report: &keymap::Report, reloaded: bool, window: &mut Window, cx: &mut App) {
        if report.problems.is_empty() {
            if reloaded {
                let rules = report.applied;
                window.push_notification(
                    Notification::success(format!("{rules} rule{} in effect.", if rules == 1 { "" } else { "s" }))
                        .title("Key bindings reloaded")
                        .id::<KeymapNote>(),
                    cx,
                );
            }
            return;
        }
        let mut body: Vec<String> = report.problems.iter().take(3).cloned().collect();
        if report.problems.len() > 3 {
            body.push(format!("And {} more.", report.problems.len() - 3));
        }
        let note = Notification::warning(body.join("\n"))
            .title(format!("Some key bindings in {} were not applied", keymap::FILE_NAME))
            .id::<KeymapNote>()
            .action(|_, _, cx| {
                Button::new("edit-keybindings").small().label("Edit…").on_click(cx.listener(|note, _, window, cx| {
                    window.dispatch_action(Box::new(OpenKeybindings), cx);
                    note.dismiss(window, cx);
                }))
            });
        window.push_notification(note, cx);
    }

    // ── Navigation ───────────────────────────────────────────────────────

    pub fn route(&self) -> &Route {
        &self.route
    }

    pub fn app(&self) -> &Entity<AppState> {
        &self.app
    }

    pub fn home(&self) -> &Entity<HomeView> {
        &self.home
    }

    /// Where this window is, to come back to after showing another host.
    pub fn memory(&self) -> WindowMemory {
        // Settings are left for the host switched to; come back to where
        // they were opened from.
        let route = if self.route == Route::Settings { self.before_settings.clone() } else { self.route.clone() };
        WindowMemory { route, history: self.history.clone() }
    }

    /// Goes back to where this host's window was.
    pub fn restore(&mut self, memory: Option<WindowMemory>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(memory) = memory else {
            self.navigate(Route::Home, window, cx);
            return;
        };
        let state = self.app.read(cx).state();
        self.history = memory.history.into_iter().filter(|id| state.threads.contains_key(id)).collect();
        let route = match memory.route {
            Route::Thread(id) if !state.threads.contains_key(&id) => Route::Home,
            route => route,
        };
        self.navigate(route, window, cx);
    }

    /// Shows pull request `number` of `project` (the one the page shows
    /// when `None`) on the pull requests page: a link in a reply, with
    /// Settings › Diffs › "Open pull requests in Orbit" on.
    pub fn open_pull_request(&mut self, project: Option<ProjectId>, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.forge.update(cx, |forge, cx| {
            if let Some(project) = project {
                forge.select_project(project, cx);
            }
            forge.set_page(crate::forge::Page::PullRequests, cx);
            forge.select_pr(number, cx);
        });
        self.navigate(Route::Forge, window, cx);
    }

    /// The Pull requests page on `project`'s list.
    pub fn open_pull_requests(&mut self, project: Option<ProjectId>, window: &mut Window, cx: &mut Context<Self>) {
        self.forge.update(cx, |forge, cx| {
            if let Some(project) = project {
                forge.select_project(project, cx);
            }
            forge.set_page(crate::forge::Page::PullRequests, cx);
        });
        self.navigate(Route::Forge, window, cx);
    }

    /// The Workflows page on one run (from an issue or pull request page).
    pub fn open_workflow_run(&mut self, run: WorkflowRunId, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Route::Workflows, window, cx);
        self.workflows.update(cx, |view, cx| view.select_run(run, cx));
    }

    pub fn navigate(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        self.nav.visit(&self.route, &route);
        // A theme previewed in Settings never outlives it.
        if self.route == Route::Settings && route != Route::Settings {
            settings::themes::forget_pointer(cx);
            crate::theme::end_preview(cx);
        }
        if let Route::Thread(id) = route {
            // In tiles, a thread already tiled takes focus; another one takes
            // the focused tile's place.
            if self.tiles.len() >= 2 && !self.tiles.contains(&id) {
                let focused = match self.route {
                    Route::Thread(current) => self.tiles.iter().position(|t| *t == current),
                    _ => None,
                }
                .or_else(|| self.tiles.iter().position(|t| Some(t) == self.tile_recency.last()))
                .unwrap_or(0);
                let old = std::mem::replace(&mut self.tiles[focused], id);
                self.tile_focus.remove(&old);
                self.tile_recency.retain(|t| *t != old);
            }
            self.ensure_thread_view(id, window, cx);
            self.history.retain(|t| *t != id);
            self.history.push(id);
            if self.tiles.contains(&id) {
                self.tile_recency.retain(|t| *t != id);
                self.tile_recency.push(id);
            }
            window.remove_notification1::<ThreadNote>(("thread-note", id.0), cx);
            // The sidebar shows where the thread is: its closed section or
            // project opens and its row scrolls into view.
            let sidebar = self.sidebar.clone();
            window.defer(cx, move |_, cx| sidebar.update(cx, |sidebar, cx| sidebar.reveal(id, cx)));
            if let Some(view) = self.view(id).cloned() {
                window.defer(cx, move |window, cx| ThreadView::focus_composer(&view, window, cx));
            }
        }
        if route == Route::Settings && self.route != Route::Settings {
            self.before_settings = self.route.clone();
            settings::measure_storage(cx);
            crate::project::worktrees::refresh_preview(cx);
            self.settings_focus.focus(window, cx);
        } else if route != Route::Settings && self.route == Route::Settings {
            self.focus.focus(window, cx);
        }
        if route == Route::Forge {
            self.forge.update(cx, |forge, cx| forge.shown(window, cx));
        }
        if route == Route::Usage && self.route != Route::Usage {
            self.usage.update(cx, |view, cx| view.shown(cx));
            let view = self.usage.clone();
            window.defer(cx, move |window, cx| crate::usage::page::UsageView::focus(&view, window, cx));
        }
        if route == Route::Workflows {
            self.workflows.update(cx, |view, cx| view.shown(cx));
            let view = self.workflows.clone();
            window.defer(cx, move |window, cx| crate::workflows::WorkflowsView::focus(&view, window, cx));
        }
        if route == Route::Automations {
            self.automations.update(cx, |view, cx| view.shown(cx));
            let view = self.automations.clone();
            window.defer(cx, move |window, cx| AutomationsView::focus(&view, window, cx));
        }
        match route {
            Route::Home => {
                let home = self.home.clone();
                window.defer(cx, move |window, cx| HomeView::focus_composer(&home, window, cx));
            }
            Route::Inbox => {
                let inbox = self.inbox.clone();
                window.defer(cx, move |window, cx| InboxView::focus(&inbox, window, cx));
            }
            Route::Fleet => {
                // The board takes the keys (up/down, j/k, enter) without a click first.
                let fleet = self.fleet.clone();
                window.defer(cx, move |window, cx| {
                    let handle = fleet.focus_handle(cx);
                    handle.focus(window, cx);
                });
            }
            _ => {}
        }
        self.route = route;
        cx.notify();
    }

    /// Tells thread views whether they are on screen (the open thread or a
    /// visible tile): a thread's preview page is a native surface that must
    /// be hidden with its thread. Runs when what is visible changed.
    fn sync_shown_threads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let visible = self.visible_threads();
        if visible == self.shown_threads {
            return;
        }
        let left: Vec<ThreadId> = self.shown_threads.iter().filter(|t| !visible.contains(t)).copied().collect();
        self.shown_threads = visible.clone();
        crate::snapshot::set_target(visible.first().copied(), cx);
        // A thread that leaves the screen with its preview open plays on in
        // the corner (one at a time); coming back ends that.
        let before = self.mini_player;
        if self.mini_player.is_some_and(|t| visible.contains(&t)) {
            self.mini_player = None;
        }
        if prefs::get(cx).preview.mini_player
            && let Some(id) = left.into_iter().find(|t| self.view(*t).is_some_and(|v| v.read(cx).wants_mini_player(cx)))
        {
            self.mini_player = Some(id);
        }
        let mini = self.mini_player;
        let changed = before != mini;
        let views: Vec<(ThreadId, Entity<ThreadView>)> = self.threads.clone();
        window.defer(cx, move |_, cx| {
            for (id, view) in views {
                view.update(cx, |view, cx| {
                    if changed {
                        view.set_mini_player(mini == Some(id), cx);
                    }
                    view.set_shown(visible.contains(&id), cx);
                });
            }
        });
    }

    /// A page the system handed Orbit as the default browser: a new tab in
    /// the open thread's preview, or a preview window when no thread is open.
    fn open_web_page(&mut self, url: orbit_browser::Url, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.current_thread_view().cloned() {
            view.update(cx, |view, cx| view.open_preview_tab(url, window, cx));
        } else {
            crate::thread::preview_window::open(None, "", vec![url], 0, false, window.window_handle(), cx);
        }
    }

    /// Closes the mini player; the thread's preview is hidden as usual.
    fn close_mini_player(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.mini_player.take()
            && let Some(view) = self.view(id).cloned()
        {
            view.update(cx, |view, cx| view.set_mini_player(false, cx));
        }
        cx.notify();
    }

    /// The mini player: the preview of a thread that left the screen, small
    /// in the corner, with its title, Back to the thread, Pop out and Close.
    fn render_mini_player(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = self.mini_player?;
        let view = self.view(id)?.clone();
        let tabs = view.read(cx).mini_player()?.clone();
        let theme = cx.theme();
        let title = tabs.read(cx).label(cx);
        let header = h_flex()
            .flex_none()
            .w_full()
            .gap_1()
            .pl_2()
            .pr_1()
            .py_0p5()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(IconName::Globe).xsmall().text_color(theme.muted_foreground))
            .child(div().flex_1().min_w_0().text_xs().truncate().child(title))
            .child(
                Button::new("mini-player-back")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::assets::IconName::Maximize2)
                    .named_tooltip("Back to the thread")
                    .on_click(cx.listener(move |this, _, window, cx| this.navigate(Route::Thread(id), window, cx))),
            )
            .child(
                Button::new("mini-player-pop-out")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::assets::IconName::PictureInPicture2)
                    .named_tooltip("Picture in picture")
                    .on_click(cx.listener({
                        let view = view.clone();
                        move |this, _, window, cx| {
                            this.close_mini_player(cx);
                            view.update(cx, |view, cx| view.pop_out_browser(true, window, cx));
                        }
                    })),
            )
            .child(
                Button::new("mini-player-close")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .named_tooltip("Close the mini player")
                    .on_click(cx.listener(|this, _, _, cx| this.close_mini_player(cx))),
            );
        Some(
            div()
                .absolute()
                .right_4()
                .bottom_4()
                .w(px(MINI_PLAYER.0))
                .h(px(MINI_PLAYER.1))
                .child(
                    v_flex()
                        .id("mini-player")
                        .size_full()
                        .overflow_hidden()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .shadow_lg()
                        .child(header)
                        .child(div().flex_1().min_h_0().child(tabs)),
                )
                .into_any_element(),
        )
    }

    fn view(&self, id: ThreadId) -> Option<&Entity<ThreadView>> {
        self.threads.iter().find(|(t, _)| *t == id).map(|(_, v)| v)
    }

    fn ensure_thread_view(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.threads.iter().position(|(t, _)| *t == id) {
            let entry = self.threads.remove(ix);
            self.threads.push(entry);
        } else {
            let (app, workspace) = (self.app.clone(), cx.entity().downgrade());
            let view = cx.new(|cx| ThreadView::new(id, app, workspace, window, cx));
            let sub = cx.subscribe_in(&view, window, |this, _, event: &ThreadViewEvent, window, cx| match event {
                ThreadViewEvent::Review => this.toggle_review(&ToggleReview, window, cx),
                ThreadViewEvent::Open(id) => this.navigate(Route::Thread(*id), window, cx),
            });
            self._subscriptions.push(sub);
            self.threads.push((id, view));
        }
        // Drop the least recently used views, never a tile's.
        let keep = LIVE_VIEWS.max(self.tiles.len() + 1);
        while self.threads.len() > keep {
            match self.threads.iter().position(|(t, _)| !self.tiles.contains(t) && *t != id) {
                Some(ix) => {
                    let (_, view) = self.threads.remove(ix);
                    // Now, so a view made for it before this one is released
                    // (in this same update) finds its terminals.
                    view.update(cx, |v, cx| v.detach_terminals(cx));
                }
                None => break,
            }
        }
        if self.tiles.contains(&id) && !self.tile_focus.contains_key(&id) {
            self.watch_tile_focus(id, window, cx);
        }
    }

    /// Clicking or typing into a tile makes it the focused one.
    fn watch_tile_focus(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view(id).cloned() else { return };
        let handle = view.read(cx).focus_handle(cx);
        let sub = cx.on_focus_in(&handle, window, move |this, _, cx| {
            if this.tiles.contains(&id) && this.route != Route::Thread(id) {
                this.route = Route::Thread(id);
                this.tile_recency.retain(|t| *t != id);
                this.tile_recency.push(id);
                cx.notify();
            }
        });
        self.tile_focus.insert(id, sub);
    }

    /// The composer the user is looking at: the thread's, else Home's.
    fn active_composer(&self, cx: &App) -> Entity<crate::composer::Composer> {
        match self.current_thread_view() {
            Some(view) => view.read(cx).composer().clone(),
            None => self.home.read(cx).composer().clone(),
        }
    }

    // ── Plugins ──────────────────────────────────────────────────────────

    fn open_plugin_panel(&mut self, action: &crate::plugins::OpenPluginPanel, _: &mut Window, cx: &mut Context<Self>) {
        self.plugin_dock.update(cx, |dock, cx| dock.open(&action.plugin, &action.panel, cx));
        cx.notify();
    }

    fn insert_snippet(&mut self, action: &crate::plugins::InsertSnippet, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = crate::plugins::snippet(&action.plugin, &action.name, cx) else { return };
        let composer = self.active_composer(cx);
        crate::composer::Composer::append_to_draft(&composer, &text, window, cx);
    }

    fn apply_template(&mut self, action: &crate::plugins::ApplyTemplate, window: &mut Window, cx: &mut Context<Self>) {
        let project = match self.current_thread(cx) {
            Some(thread) => thread.project,
            None => self.home.read(cx).project(cx),
        };
        let Some(project) = project else {
            window.push_notification(Notification::warning("Pick a project first: the template becomes its orbit.toml."), cx);
            return;
        };
        let request = PluginCommand::ApplyTemplate { id: action.plugin.clone(), template: action.template.clone(), project };
        let task = self.app.update(cx, |app, cx| app.call(Command::Plugin(Box::new(request)), cx));
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                Ok(Reply::Plugin(reply)) => {
                    if let PluginReply::Message(message) = *reply {
                        window.push_notification(Notification::success(message), cx);
                    }
                }
                Ok(_) => {}
                Err(message) => window.push_notification(crate::notify::error(message), cx),
            });
        })
        .detach();
    }

    fn manage_plugins(&mut self, _: &crate::plugins::ManagePlugins, window: &mut Window, cx: &mut Context<Self>) {
        crate::plugins::page::open(window, cx);
    }

    fn run_plugin_command(&mut self, action: &crate::plugins::RunPluginCommand, window: &mut Window, cx: &mut Context<Self>) {
        let Some((plugin, command)) = crate::plugins::command(&action.plugin, &action.command, cx) else { return };
        if !plugin.status.is_active() {
            return;
        }
        match command.kind.clone() {
            PluginCommandKind::Prompt(text) => {
                let composer = self.active_composer(cx);
                crate::composer::Composer::append_to_draft(&composer, &text, window, cx);
            }
            PluginCommandKind::Panel(panel) => {
                let plugin = plugin.id.clone();
                self.plugin_dock.update(cx, |dock, cx| dock.open(&plugin, &panel, cx));
                cx.notify();
            }
            PluginCommandKind::Terminal(_) | PluginCommandKind::Wasm => {
                let thread_view = self.current_thread_view().cloned();
                let terminal = matches!(command.kind, PluginCommandKind::Terminal(_));
                if terminal && thread_view.is_none() {
                    window.push_notification(Notification::warning("Open a thread first: terminal agents run in its terminal."), cx);
                    return;
                }
                let request = PluginCommand::RunCommand { id: action.plugin.clone(), command: action.command.clone() };
                let task = self.app.update(cx, |app, cx| app.call(Command::Plugin(Box::new(request)), cx));
                cx.spawn_in(window, async move |_, cx| {
                    let result = task.await;
                    let _ = cx.update(|window, cx| match result {
                        Ok(Reply::Plugin(reply)) => match *reply {
                            PluginReply::Terminal { command } => {
                                if let Some(view) = &thread_view {
                                    view.update(cx, |view, cx| view.run_in_terminal(&format!("{command}\r"), window, cx));
                                }
                            }
                            PluginReply::Message(message) if !message.trim().is_empty() => {
                                window.push_notification(Notification::info(message), cx);
                            }
                            _ => {}
                        },
                        Ok(_) => {}
                        Err(message) => window.push_notification(crate::notify::error(message), cx),
                    });
                })
                .detach();
            }
        }
    }

    pub(crate) fn current_thread_view(&self) -> Option<&Entity<ThreadView>> {
        match self.route {
            Route::Thread(id) => self.view(id),
            _ => None,
        }
    }

    fn current_thread(&self, cx: &App) -> Option<Thread> {
        match self.route {
            Route::Thread(id) => self.app.read(cx).state().threads.get(&id).cloned(),
            _ => None,
        }
    }

    // ── Tiles ────────────────────────────────────────────────────────────

    /// Shows `id` beside what is on screen. The first time, the open thread
    /// becomes the first tile; past six, the least recently used tile makes
    /// room.
    pub fn open_beside(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if self.tiles.is_empty()
            && let Route::Thread(current) = self.route
            && current != id
        {
            self.tiles.push(current);
            self.tile_recency.push(current);
        }
        if !self.tiles.contains(&id) {
            if self.tiles.len() >= MAX_TILES {
                let current = match self.route {
                    Route::Thread(current) => Some(current),
                    _ => None,
                };
                let victim = self.tile_recency.iter().copied().find(|t| Some(*t) != current).unwrap_or(self.tiles[0]);
                self.remove_tile_quietly(victim);
                window.push_notification(
                    Notification::info(format!("Tiles hold {MAX_TILES} threads; the one you used least was closed.")),
                    cx,
                );
            }
            self.tiles.push(id);
        }
        if self.tiles.len() < 2 {
            self.tiles.clear();
            self.tile_recency.clear();
        } else {
            self.maximized = false;
            for tile in self.tiles.clone() {
                self.ensure_thread_view(tile, window, cx);
            }
        }
        self.navigate(Route::Thread(id), window, cx);
    }

    fn remove_tile_quietly(&mut self, id: ThreadId) {
        self.tiles.retain(|t| *t != id);
        self.tile_recency.retain(|t| *t != id);
        self.tile_focus.remove(&id);
    }

    /// Closes a tile; the neighbour takes focus. One tile left is just the
    /// thread again.
    fn remove_tile(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.tiles.iter().position(|t| *t == id) else { return };
        let was_focused = self.route == Route::Thread(id);
        self.remove_tile_quietly(id);
        let next = self.tiles.get(ix.min(self.tiles.len().saturating_sub(1))).copied();
        if self.tiles.len() < 2 {
            self.tiles.clear();
            self.tile_recency.clear();
            self.tile_focus.clear();
            self.maximized = false;
        }
        if was_focused && let Some(next) = next {
            self.navigate(Route::Thread(next), window, cx);
        }
        cx.notify();
    }

    fn tiled(&self) -> bool {
        matches!(self.route, Route::Thread(id) if self.tiles.contains(&id))
    }

    fn close_tile(&mut self, _: &CloseTile, window: &mut Window, cx: &mut Context<Self>) {
        if let Route::Thread(id) = self.route
            && self.tiles.contains(&id)
        {
            self.closed_views.push(id);
            self.remove_tile(id, window, cx);
        }
    }

    /// The newest closed tile that still exists, beside the thread on show.
    fn reopen_closed_view(&mut self, _: &ReopenClosedView, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.app.read(cx).state();
        let Some(id) = self.closed_views.pop(|id| state.threads.get(&id).is_some_and(|t| !t.archived)) else { return };
        match self.route {
            Route::Thread(current) if current != id => self.open_beside(id, window, cx),
            _ => self.navigate(Route::Thread(id), window, cx),
        }
    }

    fn close_other_tiles(&mut self, _: &CloseOtherTiles, _: &mut Window, cx: &mut Context<Self>) {
        let current = match self.route {
            Route::Thread(id) => Some(id),
            _ => None,
        };
        for id in self.tiles.clone() {
            if Some(id) != current {
                self.closed_views.push(id);
            }
        }
        self.tiles.clear();
        self.tile_recency.clear();
        self.tile_focus.clear();
        self.maximized = false;
        cx.notify();
    }

    fn maximize_tile(&mut self, _: &MaximizeTile, _: &mut Window, cx: &mut Context<Self>) {
        if self.tiled() {
            self.maximized = !self.maximized;
            cx.notify();
        }
    }

    fn focus_tile_toward(&mut self, dir: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let Route::Thread(current) = self.route else { return };
        let Some(ix) = self.tiles.iter().position(|t| *t == current) else { return };
        let grid = tiles::rows(self.tiles.len(), tiles::is_wide(window));
        if let Some(next) = tiles::neighbor(&grid, ix, dir).and_then(|n| self.tiles.get(n).copied()) {
            self.navigate(Route::Thread(next), window, cx);
        }
    }

    fn open_thread_action(&mut self, action: &crate::actions::OpenThread, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Route::Thread(ThreadId(action.thread)), window, cx);
    }

    fn open_thread_beside(&mut self, action: &OpenThreadBeside, window: &mut Window, cx: &mut Context<Self>) {
        self.open_beside(ThreadId(action.thread), window, cx);
    }

    fn open_beside_action(&mut self, _: &OpenBeside, window: &mut Window, cx: &mut Context<Self>) {
        // From the keyboard: the next thread in the sidebar that is not
        // tiled yet opens beside the current one.
        let Route::Thread(current) = self.route else { return };
        let order = self.sidebar.read(cx).thread_order(cx);
        let after = order.iter().position(|t| *t == current).map_or(0, |ix| ix + 1);
        let next = order[after.min(order.len())..]
            .iter()
            .chain(order.iter())
            .find(|t| !self.tiles.contains(t) && **t != current)
            .copied();
        if let Some(next) = next {
            self.open_beside(next, window, cx);
        }
    }

    // ── Hand-offs from a second launch ────────────────────────────────────

    /// A later launch handed over its arguments: come to the front and do
    /// what they ask.
    pub fn handle_launch(&mut self, launch: Launch, window: &mut Window, cx: &mut Context<Self>) {
        let intents = crate::instance::intents(&launch);
        // A capture is of the window in front: Orbit stays where it is.
        if !intents.is_empty() && intents.iter().all(|i| *i == Intent::Snapshot) {
            crate::snapshot::take(cx);
            return;
        }
        crate::instance::restore_window(window);
        window.activate_window();
        for intent in intents {
            match intent {
                Intent::Snapshot => crate::snapshot::take(cx),
                Intent::OpenUrl(url) => self.open_web_page(url, window, cx),
                Intent::Thread(text) => {
                    let id = text.parse::<ThreadId>().ok().filter(|id| self.app.read(cx).state().threads.contains_key(id));
                    match id {
                        Some(id) => self.navigate(Route::Thread(id), window, cx),
                        None => window.push_notification(crate::notify::error(format!("There is no thread “{text}”.")), cx),
                    }
                }
                Intent::Folder(path) => self.add_project_path(path.display().to_string(), window, cx),
                Intent::Pair { url, code } => crate::hosts::add::open_pairing(url, code, window, cx),
                Intent::NewThread(link) => crate::project::prompt_link::open(self, link, window, cx),
                Intent::ThreadPrompt { thread, prompt } => {
                    let id = thread.parse::<ThreadId>().ok().filter(|id| self.app.read(cx).state().threads.contains_key(id));
                    match id {
                        Some(id) => crate::project::prompt_link::fill_thread(self, id, prompt, window, cx),
                        None => window.push_notification(crate::notify::error(format!("There is no thread “{thread}”.")), cx),
                    }
                }
            }
        }
    }

    // ── Actions ──────────────────────────────────────────────────────────

    fn new_thread(&mut self, _: &NewThread, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Route::Home, window, cx);
    }

    fn new_thread_in(&mut self, action: &NewThreadIn, window: &mut Window, cx: &mut Context<Self>) {
        let project = ProjectId(action.project);
        self.home.update(cx, |home, cx| home.select_project(Some(project), window, cx));
        self.navigate(Route::Home, window, cx);
    }

    /// Back (`back`) or forward through the places visited.
    fn travel(&mut self, _: &dyn Action, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.app.read(cx).state();
        let exists = |route: &Route| match route {
            Route::Thread(id) => state.threads.get(id).is_some_and(|t| !t.archived),
            _ => true,
        };
        let current = self.route.clone();
        let to = if back { self.nav.back(&current, exists) } else { self.nav.forward(&current, exists) };
        if let Some(route) = to {
            self.navigate(route, window, cx);
        }
    }

    /// Whether there is somewhere to go back and forward to.
    pub fn can_travel(&self) -> (bool, bool) {
        (self.nav.can_go_back(), self.nav.can_go_forward())
    }

    fn new_thread_from(&mut self, action: &crate::project::picker::NewThreadFrom, window: &mut Window, cx: &mut Context<Self>) {
        self.home.update(cx, |home, cx| home.start_from(action, window, cx));
        self.navigate(Route::Home, window, cx);
    }

    fn go_inbox(&mut self, _: &GoInbox, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Route::Inbox, window, cx);
    }

    fn go_pull_requests(&mut self, _: &GoPullRequests, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Route::Forge, window, cx);
    }

    fn go_automations(&mut self, _: &GoAutomations, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Route::Automations, window, cx);
    }

    fn new_automation(&mut self, _: &NewAutomation, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != Route::Automations {
            self.navigate(Route::Automations, window, cx);
        }
        self.automations.update(cx, |view, cx| view.open_new(window, cx));
    }

    fn go_fleet(&mut self, _: &GoFleet, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Route::Fleet, window, cx);
    }

    fn go_home(&mut self, _: &GoHome, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Route::Home, window, cx);
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.set_sidebar_open(!self.sidebar_open, cx);
    }

    /// Shows or hides the sidebar, remembered for the next window.
    fn set_sidebar_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.sidebar_open = open;
        prefs::update(cx, |p| p.sidebar_hidden = !open);
        cx.notify();
    }

    /// The pointer moved while the sidebar's edge is dragged: past its
    /// minimum width, the sidebar hides (keeping the width it had).
    fn edge_dragged(&mut self, x: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sidebar_open || !self.split.read(cx).is_resizing() {
            self.resize_from = None;
            return;
        }
        let from = *self.resize_from.get_or_insert(prefs::get(cx).sidebar_width());
        if f32::from(x) < prefs::SIDEBAR_MIN - HIDE_PAST {
            cx.stop_active_drag(window);
            self.resize_from = None;
            prefs::update(cx, |p| p.sidebar_width = Some(from));
            self.set_sidebar_open(false, cx);
        }
    }

    fn toggle_review(&mut self, _: &ToggleReview, window: &mut Window, cx: &mut Context<Self>) {
        let Route::Thread(id) = self.route else { return };
        crate::onboarding::mark(crate::onboarding::Milestone::ReviewedDiff, cx);
        crate::review::open(self.app.clone(), id, window, cx);
    }

    fn open_palette(&mut self, _: &OpenPalette, window: &mut Window, cx: &mut Context<Self>) {
        crate::onboarding::mark(crate::onboarding::Milestone::UsedPalette, cx);
        palette::open(cx.entity(), "", window, cx);
    }

    fn run_command(&mut self, _: &RunCommand, window: &mut Window, cx: &mut Context<Self>) {
        palette::open(cx.entity(), ">", window, cx);
    }

    fn change_theme(&mut self, _: &ChangeTheme, window: &mut Window, cx: &mut Context<Self>) {
        palette::open_themes(cx.entity(), window, cx);
    }

    fn cycle_appearance(&mut self, _: &CycleAppearance, window: &mut Window, cx: &mut Context<Self>) {
        palette::cycle_appearance(window, cx);
    }

    fn toggle_theme_editor(&mut self, _: &ToggleThemeEditor, window: &mut Window, cx: &mut Context<Self>) {
        settings::themes::toggle_editor(window, cx);
    }

    fn search_messages(&mut self, _: &SearchMessages, window: &mut Window, cx: &mut Context<Self>) {
        palette::open(cx.entity(), "#", window, cx);
    }

    fn search_contents(&mut self, _: &SearchContents, window: &mut Window, cx: &mut Context<Self>) {
        palette::open(cx.entity(), "%", window, cx);
    }

    fn show_shortcuts(&mut self, _: &ShowShortcuts, window: &mut Window, cx: &mut Context<Self>) {
        shortcuts::open(window, cx);
    }

    fn reload_keybindings(&mut self, _: &ReloadKeybindings, window: &mut Window, cx: &mut Context<Self>) {
        let report = keymap::reload(cx);
        self.show_keymap_report(&report, true, window, cx);
    }

    fn open_keybindings(&mut self, _: &OpenKeybindings, window: &mut Window, cx: &mut Context<Self>) {
        let path = keymap::path(cx);
        match keymap::ensure_file(&path) {
            Ok(()) => cx.open_with_system(&path),
            Err(err) => window.push_notification(
                crate::notify::error(format!("Couldn’t create {}: {err}", path.display())).title("Key bindings"),
                cx,
            ),
        }
    }

    fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Route::Settings, window, cx);
    }

    fn close_settings(&mut self, _: &CloseSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.route == Route::Settings {
            // Escape while the pointer previews a theme card puts the
            // stored theme back and stays.
            if settings::themes::escape_preview(cx) {
                return;
            }
            let back = self.before_settings.clone();
            self.navigate(back, window, cx);
        } else {
            cx.propagate();
        }
    }

    fn clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        let cleared = self.sidebar.update(cx, |sidebar, cx| sidebar.clear_selection(cx));
        if !cleared {
            cx.propagate();
        }
    }

    fn zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        settings::zoom(1, cx);
    }

    fn zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        settings::zoom(-1, cx);
    }

    fn reset_zoom(&mut self, _: &ResetZoom, _: &mut Window, cx: &mut Context<Self>) {
        settings::zoom(0, cx);
    }

    pub fn add_project(&mut self, _: &AddProject, window: &mut Window, cx: &mut Context<Self>) {
        // Another computer's folders: browsed through its engine.
        if !self.app.read(cx).active_entry().is_local() {
            let this = cx.entity().downgrade();
            crate::hosts::browse::open(self.app.clone(), move |path, window, cx| {
                let _ = this.update(cx, |this, cx| this.add_project_path(path, window, cx));
            }, window, cx);
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add project".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| this.add_project_path(path.display().to_string(), window, cx));
        })
        .detach();
    }

    /// Adds a folder as a project (or finds it, if it is one) and starts a
    /// thread there.
    pub(crate) fn add_project_path(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.app.update(cx, |app, cx| app.call(Command::AddProject { path }, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Reply::Project(id)) => {
                    this.home.update(cx, |home, cx| home.select_project(Some(id), window, cx));
                    this.navigate(Route::Home, window, cx);
                }
                Ok(_) => {}
                Err(message) => {
                    window.push_notification(crate::notify::error(message).title("Couldn’t add the project"), cx)
                }
            });
        })
        .detach();
    }

    fn stop_turn(&mut self, _: &StopTurn, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.current_thread_view().cloned() {
            view.update(cx, |view, cx| view.stop(window, cx));
        }
    }

    fn toggle_terminal(&mut self, _: &ToggleTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.current_thread_view().cloned() {
            view.update(cx, |view, cx| view.toggle_terminal(window, cx));
        }
    }

    fn focus_composer(&mut self, _: &FocusComposer, window: &mut Window, cx: &mut Context<Self>) {
        match self.current_thread_view() {
            Some(view) => ThreadView::focus_composer(&view.clone(), window, cx),
            None => HomeView::focus_composer(&self.home.clone(), window, cx),
        }
    }

    /// F6 and Shift+F6: the next or previous region on screen.
    fn cycle_region(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.region_targets(cx);
        crate::regions::cycle(&targets, forward, &mut self.region_memory, window, cx);
    }

    /// Moves focus into `region` (the palette's focus commands), showing the
    /// sidebar first when it is hidden. A region not on screen is ignored.
    pub(crate) fn focus_region(&mut self, region: crate::regions::Region, window: &mut Window, cx: &mut Context<Self>) {
        if region == crate::regions::Region::Sidebar && !self.sidebar_open {
            self.toggle_sidebar(&ToggleSidebar, window, cx);
        }
        if let Some(target) = self.region_targets(cx).into_iter().find(|t| t.region == region) {
            let enter = target.enter.clone();
            window.defer(cx, move |window, cx| enter(window, cx));
        }
    }

    /// The pull requests and issues page.
    pub(crate) fn forge(&self) -> &Entity<ForgeView> {
        &self.forge
    }

    /// The regions on screen, in F6 order.
    fn region_targets(&self, cx: &App) -> Vec<crate::regions::Target> {
        use crate::regions::{Region, Target};
        let mut targets = Vec::new();
        if self.sidebar_open && self.route != Route::Settings {
            targets.push(Sidebar::region(&self.sidebar, cx));
        }
        match (&self.route, self.current_thread_view()) {
            (Route::Thread(_), Some(view)) => targets.extend(ThreadView::regions(view, cx)),
            (Route::Home, _) => {
                // The home page is one region around its composer: focus
                // anywhere outside the sidebar (listed first) is in it.
                let home = self.home.clone();
                targets.push(Target::new(Region::Composer, self.focus.clone(), move |window, cx| {
                    HomeView::focus_composer(&home, window, cx)
                }));
            }
            (Route::Inbox, _) => targets.push(Target::container(Region::Main, self.inbox.focus_handle(cx))),
            (Route::Forge, _) => targets.push(Target::container(Region::Main, self.forge.focus_handle(cx))),
            (Route::Usage, _) => targets.push(Target::container(Region::Main, self.usage.focus_handle(cx))),
            (Route::Fleet, _) => targets.push(Target::container(Region::Main, self.fleet.focus_handle(cx))),
            _ => {}
        }
        targets
    }

    fn patch_current(&mut self, patch: impl FnOnce(&Thread) -> ThreadPatch, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.current_thread(cx) else { return };
        let patch = patch(&thread);
        self.app.update(cx, |app, cx| app.run(Command::UpdateThread { id: thread.id, patch }, window, cx));
    }

    fn rename_thread(&mut self, _: &RenameThread, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.current_thread(cx) {
            thread_menu::rename(self.app.clone(), &thread, window, cx);
        }
    }

    fn settle_thread(&mut self, _: &SettleThread, window: &mut Window, cx: &mut Context<Self>) {
        self.patch_current(|t| ThreadPatch { settled: Some(t.settled_ms.is_none()), ..Default::default() }, window, cx);
    }

    fn pin_thread(&mut self, _: &PinThread, window: &mut Window, cx: &mut Context<Self>) {
        match self.current_thread(cx) {
            // Unpinning can ask first (Settings › General › Confirmations).
            Some(t) if t.pinned => {
                let patch = ThreadPatch { pinned: Some(false), ..Default::default() };
                crate::undo::patch_with_undo(&self.app, &[t], patch, "Unpinned", None, window, cx);
            }
            _ => self.patch_current(|t| ThreadPatch { pinned: Some(!t.pinned), ..Default::default() }, window, cx),
        }
    }

    /// The pull request open on the Pull requests page, when it is in front.
    fn front_pull_request(&self, cx: &App) -> Option<(u64, Option<PullRequest>)> {
        if self.route != Route::Forge {
            return None;
        }
        let forge = self.forge.read(cx);
        let number = forge.selected_pr?;
        let detail = forge.pr.value.as_ref().map(|d| d.pr.clone()).filter(|pr| pr.number == number);
        Some((number, detail))
    }

    fn copy_reference(&mut self, _: &CopyReference, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.front_pull_request(cx).and_then(|(_, pr)| pr);
        let thread = self.current_thread(cx);
        self.copy(crate::copy_keys::reference(open.as_ref(), thread.as_ref()), window, cx);
    }

    fn copy_pr_number(&mut self, _: &CopyPullRequestNumber, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.front_pull_request(cx).map(|(number, _)| number);
        let thread = self.current_thread(cx);
        self.copy(crate::copy_keys::pr_number(open, thread.as_ref()), window, cx);
    }

    /// Puts `copied` on the clipboard with its notice; with nothing to
    /// copy the key goes on (a text field's own binding, say).
    fn copy(&mut self, copied: Option<crate::copy_keys::Copied>, window: &mut Window, cx: &mut Context<Self>) {
        match copied {
            Some(copied) => {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.text));
                window.push_notification(Notification::info(copied.notice), cx);
            }
            None => cx.propagate(),
        }
    }

    fn archive_thread(&mut self, _: &ArchiveThread, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.current_thread(cx) else { return };
        if thread.archived {
            self.patch_current(|_| ThreadPatch { archived: Some(false), ..Default::default() }, window, cx);
        } else {
            thread_menu::archive(&self.app, vec![thread], window, cx);
        }
    }

    fn reset_sidebar_width(&mut self, _: &ResetSidebarWidth, window: &mut Window, cx: &mut Context<Self>) {
        prefs::update(cx, |p| p.sidebar_width = None);
        if self.sidebar_open {
            self.split.update(cx, |split, cx| split.resize_panel(0, px(prefs::SIDEBAR_WIDTH), window, cx));
        }
    }

    fn copy_thread_reference(&mut self, _: &CopyThreadReference, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.current_thread(cx) else { return };
        let text = thread_menu::reference(&thread);
        let note = if text.starts_with("orbit://") { "Copied the thread’s link." } else { "Copied the pull request’s link." };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        use gpui_kit::component::WindowExt as _;
        window.push_notification(gpui_kit::component::notification::Notification::info(note), cx);
    }

    /// Next or previous in the sidebar's own order, so the keys walk the
    /// list the user sees.
    fn cycle_thread(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let ordered = self.sidebar.read(cx).thread_order(cx);
        if ordered.is_empty() {
            return;
        }
        let current = match self.route {
            Route::Thread(id) => ordered.iter().position(|t| *t == id),
            _ => None,
        };
        let next = match current {
            Some(ix) => (ix as isize + step).rem_euclid(ordered.len() as isize) as usize,
            None if step < 0 => ordered.len() - 1,
            None => 0,
        };
        self.navigate(Route::Thread(ordered[next]), window, cx);
    }

    fn next_thread(&mut self, _: &NextThread, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_thread(1, window, cx);
    }

    fn previous_thread(&mut self, _: &PreviousThread, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_thread(-1, window, cx);
    }

    fn jump_to_thread(&mut self, action: &JumpToThread, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.sidebar.read(cx).thread_order(cx);
        if let Some(id) = order.get(action.index).copied() {
            self.navigate(Route::Thread(id), window, cx);
        }
    }

    /// The next thread that needs the user, in triage order after the one
    /// on screen.
    fn next_attention(&mut self, _: &NextAttention, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.app.read(cx).state();
        let (cards, _) = crate::inbox::triage(state);
        // A side chat's request opens as its thread, with the side panel on it.
        let needs: Vec<(ThreadId, Option<ThreadId>)> = cards
            .into_iter()
            .filter(|id| state.threads.get(id).is_some_and(|t| Attention::of(t) == Attention::Waiting))
            .map(|id| crate::inbox::destination(state, id))
            .collect();
        // A thread on screen with its side chat both waiting counts as the
        // later one, so the next press moves on.
        let current = match self.route {
            Route::Thread(id) => needs.iter().rposition(|(t, _)| *t == id),
            _ => None,
        };
        let next = match current {
            Some(ix) => needs.get((ix + 1) % needs.len()).copied(),
            None => needs.first().copied(),
        };
        match next {
            Some((id, side)) => {
                if let Some(side) = side {
                    crate::thread::side::show_chat(id, side, cx);
                }
                self.navigate(Route::Thread(id), window, cx)
            }
            None => window.push_notification(Notification::info("Nothing needs you right now.").id::<BurstNote>(), cx),
        }
    }

    fn quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        quit(window, cx);
    }

    /// Opens the thread's folder (its worktree, or its project) in the
    /// preferred editor.
    fn open_in_editor(&mut self, _: &OpenInEditor, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.app.read(cx).state();
        let folder = self.current_thread(cx).and_then(|thread| {
            thread
                .workspace
                .worktree
                .clone()
                .or_else(|| thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.path.clone()))
        });
        match folder {
            Some(folder) => crate::files::editor::open_folder(std::path::Path::new(&folder), cx),
            None => window.push_notification(
                Notification::info("Open a thread in a project to open its folder in your editor.").id::<BurstNote>(),
                cx,
            ),
        }
    }

    // ── Rendering ────────────────────────────────────────────────────────

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let in_settings = self.route == Route::Settings;
        let in_guide = crate::onboarding::active_view(cx).is_some();
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        // With the sidebar open its Inbox count and Working section say
        // this already; the title bar says it only while the sidebar is
        // hidden, so the count is never shown twice.
        let sidebar_shown = self.sidebar_open && !in_settings && !in_guide;
        let (needs_you, working) = if sidebar_shown {
            (0, 0)
        } else {
            // Counted as Fleet and the live agents map count "working": from
            // live evidence, side chats left to their thread.
            let working = state.threads.values().filter(|t| !t.archived && !t.side && Glyph::live(t, state).is_working()).count();
            (InboxView::waiting(state), working)
        };
        let rings = crate::usage::rings::title_bar(&self.app, cx);
        // Where Orbit draws the window controls (client-side decorations, as
        // on Wayland) its close button quits through the same question.
        TitleBar::new().on_close_window(|_, window, cx| close_window(window, cx)).child(
            h_flex()
                .w_full()
                .pr_2()
                .gap_3()
                // The app's name and mark, quiet: Home carries the one
                // colored mark on screen.
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(Icon::new(Lucide::Orbit).small().text_color(theme.muted_foreground))
                        .child("Orbit")
                        // Which host this window shows, when not this computer.
                        .children(crate::host_mark::title_item(&self.app, cx)),
                )
                .when(!in_guide, |el| el.child(div().h_4().w(px(1.)).bg(theme.title_bar_border)))
                // The title bar's buttons call the shell itself: an action
                // dispatched from the focus is lost while the focused view
                // hasn't drawn yet (a thread just opened).
                .when(!in_settings && !in_guide, |el| {
                    el.child(
                        Button::new("title-forge")
                            .ghost()
                            .small()
                            .icon(Lucide::GitPullRequest)
                            .label("Pull requests")
                            .selected(self.route == Route::Forge)
                            .tooltip_with_action("Pull requests and issues", &GoPullRequests, None)
                            .on_click(cx.listener(|this, _, window, cx| this.go_pull_requests(&GoPullRequests, window, cx))),
                    )
                    .child(
                        Button::new("title-automations")
                            .ghost()
                            .small()
                            .icon(Lucide::CalendarClock)
                            .label("Automations")
                            .selected(self.route == Route::Automations)
                            .tooltip_with_action("Scheduled and triggered runs", &GoAutomations, None)
                            .on_click(cx.listener(|this, _, window, cx| this.go_automations(&GoAutomations, window, cx))),
                    )
                    // Workflows are a Labs feature: shown once switched on,
                    // or while the host has workflows.
                    .when(workflows_shown(&self.app, cx), |el| el.child({
                        let needs = self.app.read(cx).state().workflows_needing_you();
                        Button::new("title-workflows")
                            .ghost()
                            .small()
                            .icon(Lucide::ListChecks)
                            .label(if needs > 0 { format!("Workflows · {needs}") } else { "Workflows".to_owned() })
                            .selected(self.route == Route::Workflows)
                            .tooltip_with_action("Durable multi-step runs", &crate::workflows::GoWorkflows, None)
                            .on_click(cx.listener(|this, _, window, cx| this.navigate(Route::Workflows, window, cx)))
                    }))
                })
                .when(in_settings && !in_guide, |el| {
                    el.child(
                        Button::new("close-settings")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .label("Back")
                            .tooltip_with_action("Close settings", &CloseSettings, None)
                            .on_click(cx.listener(|this, _, window, cx| this.close_settings(&CloseSettings, window, cx))),
                    )
                })
                .child(div().flex_1())
                .children(crate::update::title_bar_item(cx))
                .when(working > 0, |el| {
                    el.child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(StatusGlyph::glyph("title-working-glyph", Glyph::Working))
                            .child(format!("{working} working")),
                    )
                })
                // A destination, so a Button; its glyph carries the color.
                .when(needs_you > 0, |el| {
                    let text = format!("{needs_you} need{} you", if needs_you == 1 { "s" } else { "" });
                    el.child(
                        Button::new("title-needs-you")
                            .ghost()
                            .small()
                            .accessibility_label(text.clone())
                            .tooltip_with_action("Open the Inbox", &GoInbox, None)
                            .on_click(cx.listener(|this, _, window, cx| this.go_inbox(&GoInbox, window, cx)))
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .text_xs()
                                    .child(StatusGlyph::glyph("title-needs-glyph", Glyph::Question))
                                    .child(text),
                            ),
                    )
                })
                .children(rings),
        )
    }

    fn render_tiles(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.app.read(cx).state();
        let focused = match self.route {
            Route::Thread(id) => id,
            _ => self.tiles[0],
        };
        let tile = |number: usize, id: ThreadId, cx: &App| -> Option<AnyElement> {
            let view = self.view(id)?.clone();
            let focus_view = view.clone();
            Some(
                tiles::tile(
                    number,
                    state.threads.get(&id),
                    &view,
                    id == focused,
                    self.maximized,
                    move |window, cx| ThreadView::focus_composer(&focus_view, window, cx),
                    cx,
                )
                .into_any_element(),
            )
        };
        let grid = v_flex().key_context("Tiles").size_full().p_1p5().gap_1p5();
        if self.maximized {
            let number = self.tiles.iter().position(|t| *t == focused).unwrap_or(0) + 1;
            return grid.children(tile(number, focused, cx)).into_any_element();
        }
        let shape = tiles::rows(self.tiles.len(), tiles::is_wide(window));
        let mut next = 0;
        let mut rows = Vec::new();
        for len in shape {
            let mut row = h_flex().flex_1().min_h_0().gap_1p5().items_stretch();
            for _ in 0..len {
                if let Some(id) = self.tiles.get(next).copied() {
                    row = row.children(tile(next + 1, id, cx));
                }
                next += 1;
            }
            rows.push(row);
        }
        grid.children(rows).into_any_element()
    }

    fn render_main(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // A host this window has not reached yet: how it stands, and what
        // to do about it, in place of its (empty) views.
        if crate::hosts::panel::shows(&self.app, cx) {
            return crate::hosts::panel::render(&self.app, window, cx);
        }
        match &self.route {
            Route::Home => self.home.clone().into_any_element(),
            Route::Inbox => self.inbox.clone().into_any_element(),
            Route::Fleet => self.fleet.clone().into_any_element(),
            Route::Forge => self.forge.clone().into_any_element(),
            Route::Automations => self.automations.clone().into_any_element(),
            Route::Teams => self.teams.clone().into_any_element(),
            Route::Usage => self.usage.clone().into_any_element(),
            Route::Workflows => self.workflows.clone().into_any_element(),
            Route::Settings => div().into_any_element(),
            Route::Thread(_) if self.tiled() => self.render_tiles(window, cx),
            Route::Thread(_) => match self.current_thread_view() {
                Some(view) => view.clone().into_any_element(),
                None => crate::ui::empty_state(
                    Icon::new(IconName::Inbox),
                    "That thread is gone",
                    "It was deleted, perhaps from another window.",
                    None,
                    cx,
                )
                .into_any_element(),
            },
        }
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The work area as one rounded panel floating on the shell's color, set off
/// from the title bar and sidebar around it by a gutter and its own hairline.
/// `leading` adds the gutter on the leading edge, for when nothing sits there.
/// How far past its minimum width the sidebar's edge is dragged before the
/// sidebar hides, in pixels.
const HIDE_PAST: f32 = 64.;

/// Dragged from the window's left edge while the sidebar is hidden: past
/// this, it comes back.
#[derive(Clone)]
struct SidebarEdge;

impl Render for SidebarEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn work_panel(content: impl IntoElement, leading: bool, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .size_full()
        .min_w_0()
        .pr_1p5()
        .pb_1p5()
        .when(leading, |el| el.pl_1p5())
        .bg(theme.sidebar)
        .child(
            div()
                .size_full()
                .min_w_0()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .overflow_hidden()
                .child(content),
        )
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_shown_threads(window, cx);
        let theme = cx.theme().clone();
        let body = if let Some(guide) = crate::onboarding::active_view(cx) {
            // First run: the guide has the whole window below the title bar.
            div().flex_1().min_h_0().child(guide).into_any_element()
        } else if self.route == Route::Settings {
            div()
                .flex_1()
                .min_h_0()
                .key_context("SettingsPage")
                .track_focus(&self.settings_focus)
                // The search field hands back an Escape it has no use for.
                .on_action(|_: &gpui_kit::component::input::Escape, window, cx| {
                    window.dispatch_action(Box::new(CloseSettings), cx)
                })
                // `/` and mod+F: the focus is here, above the page's own elements.
                .on_action(|_: &crate::actions::FocusSettingsSearch, window, cx| settings::focus_search(window, cx))
                .child({
                    let page = settings::page(self.app.clone(), window, cx).into_any_element();
                    work_panel(page, true, cx)
                })
                .into_any_element()
        } else {
            let main = self.render_main(window, cx);
            self.plugin_dock.update(cx, |dock, cx| dock.prune(cx));
            let main = if self.plugin_dock.read(cx).is_open() {
                h_resizable("plugin-dock")
                    .with_state(&self.plugin_split)
                    .child(resizable_panel().size_range(px(360.)..Pixels::MAX).child(div().size_full().min_w_0().child(main)))
                    .child(resizable_panel().size(px(340.)).size_range(px(260.)..px(720.)).child(self.plugin_dock.clone()))
                    .into_any_element()
            } else {
                main
            };
            let panel = work_panel(main, !self.sidebar_open, cx);
            // Hidden, the sidebar comes back from a handle on the window's
            // left edge: click it, or drag it out.
            let edge = (!self.sidebar_open).then(|| {
                div()
                    .id("sidebar-edge")
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(10.))
                    .group("sidebar-edge")
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_drag(SidebarEdge, |_, _, _, cx| cx.new(|_| SidebarEdge))
                    .child(
                        div().invisible().group_hover("sidebar-edge", |s| s.visible()).child(
                            Button::new("show-sidebar")
                                .ghost()
                                .xsmall()
                                .icon(Lucide::PanelLeftOpen)
                                .named_tooltip_with_action("Show sidebar", &ToggleSidebar, None)
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(&ToggleSidebar, window, cx))),
                        ),
                    )
            });
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .bg(theme.sidebar)
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| this.edge_dragged(event.position.x, window, cx)))
                .on_drag_move::<SidebarEdge>(cx.listener(|this, event: &DragMoveEvent<SidebarEdge>, window, cx| {
                    if !this.sidebar_open && f32::from(event.event.position.x) > prefs::SIDEBAR_MIN / 2. {
                        cx.stop_active_drag(window);
                        this.set_sidebar_open(true, cx);
                    }
                }))
                .children(edge)
                .child(
                    h_resizable("shell")
                        .with_state(&self.split)
                        // The panel's gap and hairline already mark this edge;
                        // the divider shows only while it is being used.
                        .with_handle_appearance({
                            let divider = gpui_kit::component::resize_handle_appearance();
                            std::rc::Rc::new(move |handle, window, cx| match handle.state() {
                                gpui_kit::base::ResizeHandleState::Idle => None,
                                _ => divider(handle, window, cx),
                            })
                        })
                        .child(
                            resizable_panel()
                                .size(px(prefs::get(cx).sidebar_width()))
                                .size_range(px(prefs::SIDEBAR_MIN)..px(prefs::SIDEBAR_MAX))
                                .visible(self.sidebar_open)
                                .child(self.sidebar.clone()),
                        )
                        .child(resizable_panel().child(panel)),
                )
                .into_any_element()
        };
        v_flex()
            .size_full()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(cx.listener(Self::new_thread))
            .on_action(cx.listener(Self::new_thread_in))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                this.sidebar.update(cx, |sidebar, cx| sidebar.modifiers_changed(event.modifiers, cx))
            }))
            .on_action(cx.listener(|this, action: &GoBack, window, cx| this.travel(action, true, window, cx)))
            .on_action(cx.listener(|this, action: &GoForward, window, cx| this.travel(action, false, window, cx)))
            .on_action(cx.listener(|this, _: &UndoLast, window, cx| {
                if !crate::undo::undo_last(&this.app, window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NewThreadHere, window, cx| match this.current_thread(cx).and_then(|t| t.project) {
                Some(project) => this.new_thread_in(&NewThreadIn { project: project.0 }, window, cx),
                None => this.navigate(Route::Home, window, cx),
            }))
            .on_action(cx.listener(|this, _: &NewThreadWithoutProject, window, cx| {
                this.home.update(cx, |home, cx| home.select_project(None, window, cx));
                this.navigate(Route::Home, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SearchInFiles, window, cx| {
                let thread = this.current_thread(cx);
                let view = this.current_thread_view().cloned();
                let app = this.app.clone();
                // In the open thread's viewer; otherwise in the editor.
                let open: crate::search_files::OpenMatch = Rc::new(move |path, line, window, cx| match &view {
                    Some(view) => view.update(cx, |view, cx| view.open_file(path, Some(line), window, cx)),
                    None => {
                        let state = app.read(cx).state();
                        let root = state.threads.values().filter(|t| !t.side).max_by_key(|t| t.updated_ms).and_then(|t| t.project);
                        let root = root.or_else(|| state.projects.first().map(|p| p.id));
                        if let Some(project) = root.and_then(|p| state.projects.iter().find(|x| x.id == p)) {
                            let file = std::path::Path::new(&project.path).join(path);
                            crate::files::editor::open_file(&file, Some(line), cx);
                        }
                    }
                });
                crate::search_files::open(this.app.clone(), thread, open, window, cx);
            }))
            .on_action(cx.listener(Self::new_thread_from))
            .on_action(cx.listener(Self::go_inbox))
            .on_action(cx.listener(Self::go_fleet))
            .on_action(cx.listener(Self::go_pull_requests))
            .on_action(cx.listener(Self::go_automations))
            .on_action(cx.listener(Self::new_automation))
            .on_action(cx.listener(Self::go_home))
            .on_action(cx.listener(|this, _: &crate::usage::GoUsage, window, cx| this.navigate(Route::Usage, window, cx)))
            .on_action(cx.listener(|this, _: &crate::workflows::GoWorkflows, window, cx| this.navigate(Route::Workflows, window, cx)))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_review))
            .on_action(cx.listener(Self::open_palette))
            .on_action(cx.listener(Self::run_command))
            .on_action(cx.listener(Self::search_messages))
            .on_action(cx.listener(Self::change_theme))
            .on_action(cx.listener(Self::cycle_appearance))
            .on_action(cx.listener(Self::toggle_theme_editor))
            .on_action(cx.listener(Self::search_contents))
            .on_action(cx.listener(Self::show_shortcuts))
            .on_action(cx.listener(Self::reload_keybindings))
            .on_action(cx.listener(Self::open_keybindings))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::close_settings))
            .on_action(cx.listener(Self::clear_selection))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::reset_zoom))
            .on_action(cx.listener(Self::add_project))
            .on_action(cx.listener(Self::stop_turn))
            .on_action(cx.listener(Self::focus_composer))
            .on_action(cx.listener(|this, _: &FocusNextRegion, window, cx| this.cycle_region(true, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPreviousRegion, window, cx| this.cycle_region(false, window, cx)))
            .on_action(cx.listener(Self::toggle_terminal))
            .on_action(cx.listener(Self::next_thread))
            .on_action(cx.listener(Self::previous_thread))
            .on_action(cx.listener(Self::jump_to_thread))
            .on_action(cx.listener(Self::next_attention))
            .on_action(cx.listener(Self::rename_thread))
            .on_action(cx.listener(Self::settle_thread))
            .on_action(cx.listener(Self::copy_thread_reference))
            .on_action(cx.listener(Self::reset_sidebar_width))
            .on_action(cx.listener(Self::pin_thread))
            .on_action(cx.listener(Self::copy_reference))
            .on_action(cx.listener(Self::copy_pr_number))
            .on_action(cx.listener(Self::archive_thread))
            .on_action(cx.listener(Self::open_beside_action))
            .on_action(cx.listener(Self::open_thread_beside))
            .on_action(cx.listener(Self::open_thread_action))
            .on_action(cx.listener(Self::close_tile))
            .on_action(cx.listener(Self::close_other_tiles))
            .on_action(cx.listener(Self::reopen_closed_view))
            .on_action(cx.listener(Self::maximize_tile))
            .on_action(cx.listener(|this, _: &FocusTileLeft, window, cx| this.focus_tile_toward(Direction::Left, window, cx)))
            .on_action(cx.listener(|this, _: &FocusTileRight, window, cx| this.focus_tile_toward(Direction::Right, window, cx)))
            .on_action(cx.listener(|this, _: &FocusTileUp, window, cx| this.focus_tile_toward(Direction::Up, window, cx)))
            .on_action(cx.listener(|this, _: &FocusTileDown, window, cx| this.focus_tile_toward(Direction::Down, window, cx)))
            .on_action(cx.listener(Self::quit))
            .on_action(cx.listener(Self::open_in_editor))
            .on_action(cx.listener(Self::run_plugin_command))
            .on_action(cx.listener(Self::open_plugin_panel))
            .on_action(cx.listener(Self::insert_snippet))
            .on_action(cx.listener(Self::manage_plugins))
            .on_action(cx.listener(Self::apply_template))
            .map(crate::update::register_actions)
            .map(crate::diagnostics::register_actions)
            .on_action(cx.listener(|this, _: &crate::forge::triage::TriageProblem, window, cx| {
                crate::forge::triage::open(this.app.clone(), cx.weak_entity(), window, cx)
            }))
            .map(crate::onboarding::register_actions)
            // Push-to-talk ends on release wherever focus is, and Escape
            // cancels dictation into any field.
            .capture_key_up(crate::voice::key_up)
            // Letting go of the quit shortcut before it is held long enough.
            .capture_key_up(crate::quit_key::key_up)
            .capture_key_down(|event, _, cx| {
                if event.keystroke.key == "escape" && crate::voice::active(cx).is_some_and(|d| d.read(cx).is_running(cx)) {
                    crate::voice::cancel(cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &crate::voice::OpenVoiceSettings, window, cx| crate::voice::settings::open(window, cx))
            .relative()
            .child(self.render_title_bar(cx))
            .child(body)
            .children(crate::theme::background_layer(cx))
            .children(self.render_mini_player(cx))
            .children(crate::snapshot::overlay(cx))
            .children(crate::voice::floating_pill(cx))
            .children(crate::quit_key::overlay(cx))
    }
}

/// The mini player's size.
const MINI_PLAYER: (f32, f32) = (360., 240.);

/// Whether the title bar offers Workflows: Settings › General › Labs ›
/// Workflows, or the host has workflow files or runs already.
fn workflows_shown(app: &Entity<AppState>, cx: &App) -> bool {
    let state = app.read(cx).state();
    settings::get(cx).labs.workflows || !state.workflows.is_empty() || !state.workflow_runs.is_empty()
}

// ── Quitting ─────────────────────────────────────────────────────────────

/// A quit the user confirmed (or a restart): the next one goes through.
#[derive(Default)]
struct QuitAllowed(bool);

impl Global for QuitAllowed {}

/// Lets the next quit through without asking.
pub fn allow_quit(cx: &mut App) {
    cx.set_global(QuitAllowed(true));
}

/// Notes about side chats, as the Inbox shows them: only a request
/// notifies, titled "Side chat · <its thread>"; an answer or a failure
/// stays in the thread's side panel.
fn side_chat_notes(notes: Vec<Note>, state: &orbit_net::state::ClientState) -> Vec<Note> {
    notes
        .into_iter()
        .filter_map(|mut note| {
            let Some(thread) = state.threads.get(&note.thread).filter(|t| t.side) else { return Some(note) };
            if note.kind != NoteKind::NeedsYou {
                return None;
            }
            let (kind, title) = crate::inbox::card_title(state, thread);
            note.title = format!("{} · {title}", kind.unwrap_or("Side chat"));
            Some(note)
        })
        .collect()
}

/// What an agent that quitting stops is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stops {
    /// A turn runs: a restart may continue it (Settings › General ›
    /// Sessions).
    Running,
    /// It waits for the user's answer, which the restart drops.
    Waiting,
    /// Its worktree is being made; its message stays queued.
    SettingUp,
}

/// An agent quitting would stop: its thread's title and what it does.
#[derive(Clone, Debug, PartialEq)]
struct Stopping {
    title: String,
    state: Stops,
}

impl Stopping {
    fn of(thread: &Thread, state: &orbit_net::state::ClientState) -> Option<Self> {
        let stops = match thread.status {
            ThreadStatus::Running => Stops::Running,
            ThreadStatus::Waiting => Stops::Waiting,
            ThreadStatus::Starting => Stops::SettingUp,
            _ => return None,
        };
        let (kind, title) = crate::inbox::card_title(state, thread);
        let title = match kind {
            Some(kind) => format!("{kind} · {title}"),
            None => title,
        };
        Some(Self { title, state: stops })
    }
}

/// The agents quitting would stop, most recently active first: those in
/// this window's own engine, or in a background host set to stop with the
/// window. Agents on another computer, or in a host that keeps them
/// running, carry on.
fn agents_quitting_stops(cx: &App) -> Vec<Stopping> {
    let Some(app) = cx.try_global::<settings::SettingsModel>().map(|m| m.app().clone()) else { return Vec::new() };
    let app = app.read(cx);
    if !app.active_entry().is_local() {
        return Vec::new();
    }
    let stops = app.runs_in_process() || crate::host::policy(cx) == KeepRunning::Never;
    if !stops {
        return Vec::new();
    }
    let state = app.state();
    let mut threads: Vec<&Thread> = state.threads.values().filter(|t| t.status.is_busy()).collect();
    threads.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
    threads.into_iter().filter_map(|t| Stopping::of(t, state)).collect()
}

/// Whether quitting now would ask first (Settings › General ›
/// Confirmations).
pub fn quit_needs_asking(cx: &App) -> bool {
    prefs::get(cx).confirm_quit
        && !cx.try_global::<QuitAllowed>().is_some_and(|q| q.0)
        && !agents_quitting_stops(cx).is_empty()
}

/// Quits, asking first while agents would stop.
pub fn quit(window: &mut Window, cx: &mut App) {
    if !quit_needs_asking(cx) {
        cx.quit();
        return;
    }
    let stopping = agents_quitting_stops(cx);
    ask_quit(window, cx, stopping);
}

/// The close button of the title bar Orbit draws (client-side
/// decorations, as on Wayland). gpui-kit's default removes the window
/// without asking the platform, which skips `on_window_should_close`:
/// closing quits, so it asks first the same way.
pub fn close_window(window: &mut Window, cx: &mut App) {
    if quit_needs_asking(cx) {
        quit(window, cx);
    } else {
        window.remove_window();
    }
}

/// A thread's title, for the debug confirmation.
fn thread_title_of(app: &Entity<AppState>, id: ThreadId, cx: &App) -> Option<String> {
    app.read(cx).state().threads.get(&id).map(|t| crate::thread::display_title(t).to_owned())
}

/// Debug builds: a screen shows the confirmation whatever runs.
fn allow_quit_reset(cx: &mut App) {
    cx.set_global(QuitAllowed(false));
}

/// Agents the quit confirmation names; the rest are counted.
const QUIT_LISTED: usize = 4;

/// The confirmation's title and what happens to each kind of work: only a
/// running turn may continue after the restart, and only when Settings ›
/// General › Sessions says so. Nothing is promised to a thread that waits
/// for an answer: the restart drops the request.
fn quit_wording(stopping: &[Stopping], resumes: bool) -> (String, Vec<String>) {
    let title = match stopping.len() {
        1 => "Quit while an agent works?".to_owned(),
        n => format!("Quit while {n} agents work?"),
    };
    let count = |state: Stops| stopping.iter().filter(|s| s.state == state).count();
    let mut lines = Vec::new();
    match (count(Stops::Running), resumes) {
        (0, _) => {}
        (1, true) => lines.push(
            "The running turn stops. It continues if Orbit starts again within an hour, as Settings › General › Sessions allows."
                .to_owned(),
        ),
        (_, true) => lines.push(
            "Running turns stop. They continue if Orbit starts again within an hour, as Settings › General › Sessions allows."
                .to_owned(),
        ),
        (1, false) => lines.push(
            "The running turn stops and isn’t continued after the restart: Settings › General › Sessions has that off."
                .to_owned(),
        ),
        (_, false) => lines.push(
            "Running turns stop and aren’t continued after the restart: Settings › General › Sessions has that off."
                .to_owned(),
        ),
    }
    match count(Stops::Waiting) {
        0 => {}
        1 => lines.push("The question or approval waiting for you is dropped. Send that thread a message to continue.".to_owned()),
        _ => lines.push("Questions and approvals waiting for you are dropped. Send each thread a message to continue.".to_owned()),
    }
    match count(Stops::SettingUp) {
        0 => {}
        1 => lines.push("The thread still setting up keeps its message queued until you resume it.".to_owned()),
        _ => lines.push("Threads still setting up keep their messages queued until you resume them.".to_owned()),
    }
    (title, lines)
}

/// The confirmation, naming the agents that would stop.
fn ask_quit(window: &mut Window, cx: &mut App, stopping: Vec<Stopping>) {
    let resumes = settings::get(cx).sessions.resume_after_restart;
    let (title, lines) = quit_wording(&stopping, resumes);
    let more = stopping.len().saturating_sub(QUIT_LISTED);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let rows = stopping.iter().take(QUIT_LISTED).map(|s| {
            let state = match s.state {
                Stops::Running => "working",
                Stops::Waiting => "waiting for you",
                Stops::SettingUp => "setting up",
            };
            h_flex()
                .gap_3()
                .child(div().flex_1().min_w_0().truncate().text_color(theme.foreground).child(s.title.clone()))
                .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(state))
        });
        let body = v_flex()
            .gap_3()
            .child(
                // The threads as a plain list: their titles carry it, with
                // no edge bar beside them.
                v_flex()
                    .gap_1()
                    .text_sm()
                    .children(rows)
                    .when(more > 0, |el| {
                        el.child(div().text_xs().text_color(theme.muted_foreground).child(format!("and {more} more")))
                    }),
            )
            .children(lines.iter().map(|line| div().child(line.clone())));
        alert.title(title.clone()).description(body).footer(
            gpui_kit::component::dialog::DialogFooter::new()
                .child(Button::new("quit-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                .child(Button::new("quit-confirm").danger().label("Quit").on_click(|_, window, cx| {
                    window.close_dialog(cx);
                    allow_quit(cx);
                    cx.quit();
                })),
        )
    });
}

/// The newest active thread of `project` (`None`: threads without one):
/// where the view goes after the thread on show is deleted.
fn successor(state: &orbit_net::state::ClientState, project: Option<ProjectId>) -> Option<ThreadId> {
    state
        .threads
        .values()
        .filter(|t| t.project == project && !t.archived && !t.side && t.settled_ms.is_none())
        .max_by_key(|t| (t.updated_ms, t.id))
        .map(|t| t.id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_deleted_thread_gives_way_to_the_newest_active_one_of_its_project() {
        use orbit_proto::*;
        let mut state = orbit_net::state::ClientState::default();
        let thread = |id: u64, project: Option<u64>, updated_ms: u64| Thread {
            id: ThreadId(id),
            project: project.map(ProjectId),
            updated_ms,
            ..Default::default()
        };
        for t in [
            thread(1, Some(7), 10),
            thread(2, Some(7), 30),
            Thread { settled_ms: Some(1), ..thread(3, Some(7), 50) },
            Thread { archived: true, ..thread(4, Some(7), 60) },
            thread(5, Some(8), 90),
            thread(6, None, 5),
        ] {
            state.threads.insert(t.id, t);
        }
        assert_eq!(super::successor(&state, Some(ProjectId(7))), Some(ThreadId(2)));
        assert_eq!(super::successor(&state, None), Some(ThreadId(6)));
        assert_eq!(super::successor(&state, Some(ProjectId(9))), None);
    }

    use orbit_net::state::ClientState;
    use orbit_proto::{Thread, ThreadId};

    use super::{Note, NoteKind, Stopping, Stops, quit_wording, side_chat_notes};

    #[test]
    fn a_side_chat_notifies_only_its_requests_as_its_threads_side_chat() {
        let mut state = ClientState::default();
        let parent = Thread { id: ThreadId::new(), title: "Fix the parser".into(), ..Default::default() };
        let side = Thread { id: ThreadId::new(), title: "Why so slow?".into(), side: true, parent: Some(parent.id), ..Default::default() };
        for t in [&parent, &side] {
            state.threads.insert(t.id, t.clone());
        }
        let note = |thread: &Thread, kind| Note { thread: thread.id, kind, title: thread.title.clone(), detail: String::new() };
        let notes = side_chat_notes(
            vec![
                note(&side, NoteKind::NeedsYou),
                note(&side, NoteKind::Finished),
                note(&side, NoteKind::Failed),
                note(&parent, NoteKind::Finished),
            ],
            &state,
        );
        let kept: Vec<(ThreadId, NoteKind, &str)> = notes.iter().map(|n| (n.thread, n.kind, n.title.as_str())).collect();
        assert_eq!(
            kept,
            vec![(side.id, NoteKind::NeedsYou, "Side chat · Fix the parser"), (parent.id, NoteKind::Finished, "Fix the parser")]
        );
    }

    fn agent(state: Stops) -> Stopping {
        Stopping { title: "A thread".into(), state }
    }

    #[test]
    fn the_quit_confirmation_promises_only_what_a_restart_does() {
        let (title, lines) = quit_wording(&[agent(Stops::Running)], true);
        assert_eq!(title, "Quit while an agent works?");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("continues if Orbit starts again within an hour"), "{lines:?}");
        assert!(lines[0].contains("Settings › General › Sessions"));

        let (_, off) = quit_wording(&[agent(Stops::Running)], false);
        assert!(off[0].contains("isn’t continued"), "{off:?}");

        // A thread waiting for an answer is never told it continues.
        let (title, waiting) = quit_wording(&[agent(Stops::Waiting), agent(Stops::Waiting)], true);
        assert_eq!(title, "Quit while 2 agents work?");
        assert_eq!(waiting.len(), 1);
        assert!(waiting[0].contains("dropped") && !waiting[0].contains("continues if"), "{waiting:?}");

        let (_, mixed) = quit_wording(&[agent(Stops::Running), agent(Stops::Waiting), agent(Stops::SettingUp)], true);
        assert_eq!(mixed.len(), 3, "{mixed:?}");
    }
}
