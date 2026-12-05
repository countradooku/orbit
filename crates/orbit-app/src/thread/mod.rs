//! One thread: its timeline, its header and its composer.
//!
//! Rendering cost follows what changes:
//! * the timeline is a virtualized `MessageScroller` (only visible rows
//!   exist), following the tail while the reader sits at the live edge;
//! * each assistant message owns a `TextViewState`, so a streamed token
//!   re-parses only the last Markdown block, on a background task;
//! * a token re-measures one row; a new or removed item re-lays out the
//!   rows and splices only the ones that changed, so measured heights and
//!   the reader's position are kept (opening a fold above the reader does
//!   not move what they are reading);
//! * the turn navigator is its own view, so scrolling re-renders the rail,
//!   not the thread.
//!
//! Keys (context `Thread`): Ctrl+F find, Enter / Shift+Enter or F3 /
//! Shift+F3 next and previous match, Esc closes it; Alt+Up / Alt+Down step
//! between your messages.

mod approvals;
mod cite;
mod attachments;
pub(crate) use attachments::save_as as save_attachment_as;
mod banners;
pub(crate) mod browser;
pub(crate) mod preview_window;
pub(crate) mod automation;
pub(crate) mod edits;
mod file_links;
mod find;
mod focus;
mod header;
mod history;
mod inspector;
mod inspector_results;
mod jump;
mod mcp_sign_in;
mod message_edit;
mod mcp_apps;
mod missing;
mod minimap;
pub(crate) mod panels;
mod plan_menu;
mod questions;
pub(crate) mod rows;
mod subagent;
mod tail;
mod worklog;
mod setup;
pub(crate) mod side;
pub(crate) mod terminal;
mod transcript;
mod parent_bar;
mod background;
mod markdown;
mod media;
mod audio;
mod agent_requests;
pub(crate) mod view_prefs;
pub(crate) mod right_panel;
mod details;
mod linked;
mod viewed;
mod announcer;
pub(crate) mod delivery;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::text::{RangeHighlight, TextViewState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;
use orbit_net::state::ItemChange;
use orbit_proto::*;

use crate::app_state::{AppEvent, AppState};
use crate::assets::Lucide;
use crate::composer::{Composer, ComposerEvent};
use gpui_kit::component::resizable::ResizableState;
use orbit_browser::{BrowserEvent, BrowserTabs, Url};
use minimap::{Mark, Minimap};
use questions::Questions;
use terminal::TerminalPanel;
use crate::actions::ToggleBrowser;
use crate::forge::ShipAction;
use crate::{format, ui};
use crate::ui::NamedTooltip as _;

pub use rows::Row;

gpui_kit::actions!(
    thread,
    [
        FindInThread,
        FindNext,
        FindPrevious,
        PreviousMessage,
        NextMessage,
        /// Puts the terminal's selected output in the thread's composer.
        AddSelectionToComposer,
    ]
);

/// Binds the thread's keys.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-f", FindInThread, Some("Thread")),
        KeyBinding::new("f3", FindNext, Some("Thread")),
        KeyBinding::new("shift-f3", FindPrevious, Some("Thread")),
        KeyBinding::new("alt-up", PreviousMessage, Some("Thread")),
        KeyBinding::new("alt-down", NextMessage, Some("Thread")),
        KeyBinding::new(crate::actions::platform("cmd-shift-l", "ctrl-shift-l"), AddSelectionToComposer, Some(orbit_terminal::KEY_CONTEXT)),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-f", FindInThread, Some("Thread")),
        KeyBinding::new("cmd-g", FindNext, Some("Thread")),
        KeyBinding::new("cmd-shift-g", FindPrevious, Some("Thread")),
    ]);
}

/// The thread's key context: `Thread`, plus `turnRunning`, `terminalOpen`,
/// `previewOpen` and `filesOpen` while they hold.
pub(crate) fn thread_context(running: bool, terminal: bool, preview: bool, files: bool) -> KeyContext {
    let mut context = KeyContext::default();
    context.add("Thread");
    for (on, key) in [(running, "turnRunning"), (terminal, "terminalOpen"), (preview, "previewOpen"), (files, "filesOpen")] {
        if on {
            context.add(key);
        }
    }
    context
}

/// The open find bar.
struct Find {
    input: Entity<InputState>,
    hits: Vec<find::Hit>,
    current: Option<usize>,
    /// Indices into `hits`, per item.
    by_item: HashMap<ItemId, Vec<usize>>,
    /// Replies whose text view carries highlights, to clear later.
    painted: HashSet<ItemId>,
    _subscription: Subscription,
}

/// An edit step's diff with the input length and status it was made for.
type CachedDiff = (usize, ItemStatus, Option<Rc<edits::EditDiff>>);

pub struct ThreadView {
    id: ThreadId,
    app: Entity<AppState>,
    workspace: WeakEntity<crate::shell::Workspace>,
    /// The crew of the team this thread leads, made the first time it leads
    /// one.
    crew: Option<Entity<crate::teams::CrewStrip>>,
    scroller: Entity<MessageScrollerState>,
    rows: Rc<Vec<Row>>,
    item_row: HashMap<ItemId, usize>,
    markdown: HashMap<ItemId, Entity<TextViewState>>,
    /// Rows the reader expanded (work logs, reasoning, tool output, long
    /// messages) by key.
    expanded: HashSet<ItemId>,
    /// Edit diffs the reader opened past their preview.
    diffs_open: HashSet<ItemId>,
    /// Diffs computed from edit steps, by item, with the input length and
    /// status they were computed for (a streaming edit is recomputed).
    edit_diffs: std::cell::RefCell<HashMap<ItemId, CachedDiff>>,
    /// The thread's folder (worktree or project), for relative paths.
    root: Option<std::path::PathBuf>,
    /// Folds (a turn's work, an earlier attempt) the reader opened.
    folds: HashSet<ItemId>,
    /// Items inside a closed fold → its key.
    folded: HashMap<ItemId, ItemId>,
    composer: Entity<Composer>,
    minimap: Entity<Minimap>,
    find: Option<Find>,
    /// Your message being edited in place.
    editing: Option<message_edit::MessageEdit>,
    /// Attachments read from the host (thumbnails, previews), by hash.
    blobs: HashMap<String, attachments::Blob>,
    /// Each reply's action bar and badge (see [`rows::reply_meta`]).
    replies: HashMap<ItemId, rows::ReplyMeta>,
    /// Badges over steering messages (see [`rows::steer_badges`]).
    steer_badges: HashMap<ItemId, rows::SteerBadge>,
    /// Messages someone other than you sent (see [`rows::authors`]).
    authors: HashMap<ItemId, rows::Author>,
    /// The last visit before this one and when this one began, for the
    /// "New" divider; set each time the thread is shown.
    watermark: Option<(u64, u64)>,
    /// Settings › Chat › Tool calls, as last laid out.
    tool_calls: crate::prefs::ToolVisibility,
    /// The background work strip is open (`background.rs`).
    background_open: bool,
    /// Turns that ended: a subagent still running in one works in the
    /// background.
    ended_turns: HashSet<u32>,
    /// Tasks Stop was pressed on, until they end.
    stopping_tasks: HashSet<ItemId>,
    /// Turns large enough to open the review by itself
    /// (`crate::review::scopes::proactive_turn`) that were seen with their
    /// final files, and whether the first load has been seen.
    big_turns: HashSet<u32>,
    big_turns_seen: bool,
    /// A turn whose review opens at the next frame (Settings › Diffs ›
    /// "Open the review after big turns").
    pending_review: Option<u32>,
    /// When rows were last opened or closed, for their chevrons.
    toggled: HashMap<ItemId, Instant>,
    /// Opened tool output and thinking, kept at their end while there.
    output_scroll: std::cell::RefCell<HashMap<ItemId, ScrollHandle>>,
    /// How far the live edge is, for the "Scroll to end" pill.
    tail: Rc<tail::TailProbe>,
    /// The reading position remembered from an earlier view was restored.
    position_restored: bool,
    /// Requests whose answer is on its way: their buttons are disabled.
    sending: HashSet<RequestId>,
    /// A card's open "Deny with feedback" field.
    feedback: Option<approvals::Feedback>,
    /// Debug builds: request cards drawn as if unanswered (`pending` step),
    /// for screenshots of cards a restart closed.
    debug_pending: bool,
    /// Debug builds: stopped subagent cards drawn as running (`revive`).
    debug_revive: bool,
    questions: Option<Questions>,
    focus: FocusHandle,
    /// The timeline's and the composer's F6 regions (`focus.rs`).
    regions: focus::RegionFocus,
    loaded: bool,
    /// Settings that change rows (heights, clock times); rows are
    /// re-measured when they do.
    layout: (ChatWidth, u16, u16, ClockFormat),
    terminal: Option<Entity<TerminalPanel>>,
    split: Entity<ResizableState>,
    /// The preview browser and its tabs, created the first time it opens.
    browser: Option<Entity<BrowserTabs>>,
    browser_open: bool,
    /// Dev-server addresses seen in the thread and its terminal.
    urls: browser::Suggestions,
    /// Whether the shell shows this thread (it keeps a few views alive).
    shown: bool,
    /// Files, the file viewer and the run targets' dock (`panels.rs`).
    panels: panels::Panels,
    /// The side chat beside the thread (`side.rs`).
    side: Entity<side::SidePanel>,
    /// Releases a hidden page after a while.
    browser_suspend: Task<()>,
    /// The preview shows as the shell's mini player while this thread is
    /// off screen.
    browser_mini: bool,
    /// Preview windows popped out of this thread.
    preview_windows: Vec<WeakEntity<preview_window::PreviewWindow>>,
    /// The local servers the preview last found, and the task looking.
    servers: Vec<LocalServer>,
    servers_poll: Task<()>,
    /// Where the thread's work stands for shipping (the header's pill).
    ship: Option<ShipState>,
    /// A ship step (push) is running.
    ship_busy: bool,
    ship_fetch: Task<()>,
    /// When the running turn started (as seen here), for the elapsed time.
    turn_started: Option<Instant>,
    /// When the reader pressed Stop on the running turn.
    stop_requested: Option<Instant>,
    /// The banner the reader dismissed (by key), until it changes.
    dismissed: Option<String>,
    /// Runs whose preview opened by itself (target, start), so each start
    /// opens it once.
    auto_previewed: std::collections::HashSet<(String, u64)>,
    /// The field for the address an MCP sign-in ended on (`mcp_sign_in.rs`).
    mcp_paste: Option<mcp_sign_in::PasteField>,
    /// Debug builds: steps to run once the timeline loads, from
    /// `ORBIT_DEBUG_THREAD` (for screenshots), e.g. `find:token;inspect`.
    debug_steps: Option<String>,
    /// Debug builds: the question panel shows demo questions; keep it.
    debug_questions: bool,
    /// The header's rename field and width (`header.rs`).
    header: header::HeaderState,
    /// A palette hit to show once the timeline loads (`jump.rs`).
    pending_jump: Option<(ItemId, String)>,
    /// Replies whose code blocks wrap differently from Settings › Chat
    /// (their code blocks' wrap toggle), and the setting they were read
    /// against: a change of the setting clears them.
    code_wrap: HashSet<ItemId>,
    wrap_code: bool,
    /// Task boxes clicked in replies, by item: where each marker is in the
    /// prepared text and whether it is now checked (`markdown.rs`).
    task_marks: HashMap<ItemId, std::collections::BTreeMap<usize, bool>>,
    /// A right-clicked link's or reply's menu, where it opened.
    link_menu: Option<(Point<Pixels>, Entity<gpui_kit::component::menu::PopupMenu>, Subscription)>,
    /// Paging earlier turns in (`history.rs`), the page on its way, and
    /// what waits for turns back to a reach.
    history: history::History,
    history_task: Task<()>,
    after_earlier: Vec<(Reach, history::AfterEarlier)>,
    /// The remembered reading position asked for its page already.
    restore_paged: bool,
    /// When the view was made, for `ORBIT_TIMELINE_PERF`.
    created: Instant,
    busy: bool,
    /// The right panel's tabs (`right_panel.rs`), its split and its focus.
    right: right_panel::Tabs,
    right_split: Entity<ResizableState>,
    right_focus: FocusHandle,
    /// The panels that were open at the last look, to add or drop their tab.
    seen_open: Vec<right_panel::Surface>,
    /// Pull requests, the pull request list, issues and workflow runs
    /// opened in the right panel, made when their tab first shows.
    docks: right_panel::Docks,
    /// The host's load for the details card, and the task reading it.
    machine_load: Option<HostResources>,
    load_polling: bool,
    /// Details card sections folded to their header.
    details_folded: HashSet<view_prefs::DetailItem>,
    _load_poll: Task<()>,
    /// What the screen reader was last told (`announcer.rs`).
    announcer: announcer::Announcer,
    /// MCP Apps of finished MCP tool calls, by call id (`mcp_apps.rs`).
    mcp_apps: HashMap<String, mcp_apps::AppSlot>,
    /// The window this view is in, for frames made when an answer arrives.
    window: AnyWindowHandle,
    _ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

pub enum ThreadViewEvent {
    /// The reader asked to review this thread's changes.
    Review,
    /// Open another thread (a fork just created from this one).
    Open(ThreadId),
}

impl EventEmitter<ThreadViewEvent> for ThreadView {}

impl ThreadView {
    pub fn new(
        id: ThreadId,
        app: Entity<AppState>,
        workspace: WeakEntity<crate::shell::Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = app.read(cx).state().threads.get(&id).map(|t| t.config.clone()).unwrap_or_default();
        let composer = cx.new(|cx| Composer::for_thread(id, app.clone(), config, window, cx));
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let minimap = cx.new(|cx| Minimap::new(scroller.clone(), cx));
        let mut subscriptions = vec![
            cx.subscribe(&app, |this, _, event: &AppEvent, cx| this.on_app_event(event, cx)),
            cx.observe_in(&app, window, |this, _, window, cx| this.sync_thread_record(window, cx)),
            cx.subscribe_in(&composer, window, |this, _, event: &ComposerEvent, window, cx| {
                this.on_composer(event, window, cx)
            }),
        ];
        subscriptions.push(cx.observe_global::<crate::settings::SettingsModel>(|this, cx| {
            let layout = Self::layout_key(cx);
            if layout != this.layout {
                this.layout = layout;
                this.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
                cx.notify();
            }
        }));
        subscriptions.push(cx.observe_global::<crate::prefs::Prefs>(|this, cx| {
            let tool_calls = crate::prefs::get(cx).tool_calls;
            if tool_calls != this.tool_calls {
                this.tool_calls = tool_calls;
                this.rebuild(false, cx);
            }
            let wrap = crate::prefs::get(cx).wrap_code;
            if wrap != this.wrap_code {
                this.wrap_code = wrap;
                this.code_wrap.clear();
                this.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
                cx.notify();
            }
        }));
        subscriptions.push(cx.on_release(|this, cx| {
            let id = this.id;
            if this.shown {
                crate::prefs::update(cx, |p| p.set_visit(id.0, now_ms()));
            }
            if this.position_restored {
                let position = this.reading_position(cx);
                tail::remember(id, position, cx);
            }
            this.app.update(cx, |app, _| app.release_timeline(id));
            let memory = this.browser_memory(cx);
            browser::remember(id, memory, cx);
        }));
        app.update(cx, |app, cx| app.retain_timeline(id, cx));
        let panels = panels::Panels::new(&app, id, window, cx);
        subscriptions.extend(panels.subscribe(window, cx));
        let side = cx.new(|cx| side::SidePanel::new(id, app.clone(), window, cx));
        // A side chat opening by itself (the Inbox, Show side chat) adds its tab.
        subscriptions.push(cx.observe(&side, |_, _, cx| cx.notify()));
        // "Add to chat": the side chat's conversation becomes context here.
        subscriptions.push(cx.subscribe_in(&side, window, |this, _, event: &side::SideEvent, window, cx| match event {
            side::SideEvent::AddToChat { chat, title } => {
                let chip = crate::composer::ContextChip::Thread { id: *chat, title: title.clone() };
                let composer = this.composer.clone();
                composer.update(cx, |composer, cx| composer.add_context(chip, window, cx));
                Composer::focus(&composer, window, cx);
            }
        }));
        let mut view = Self {
            id,
            app,
            workspace,
            crew: None,
            scroller,
            rows: Rc::new(Vec::new()),
            item_row: HashMap::new(),
            markdown: HashMap::new(),
            expanded: HashSet::new(),
            diffs_open: HashSet::new(),
            edit_diffs: Default::default(),
            root: None,
            folds: HashSet::new(),
            folded: HashMap::new(),
            composer,
            minimap,
            find: None,
            editing: None,
            blobs: HashMap::new(),
            replies: HashMap::new(),
            steer_badges: HashMap::new(),
            authors: HashMap::new(),
            watermark: crate::prefs::get(cx).visit(id.0).map(|last| (last, now_ms())),
            tool_calls: crate::prefs::get(cx).tool_calls,
            background_open: false,
            ended_turns: HashSet::new(),
            stopping_tasks: HashSet::new(),
            big_turns: HashSet::new(),
            big_turns_seen: false,
            pending_review: None,
            toggled: HashMap::new(),
            output_scroll: Default::default(),
            tail: Rc::default(),
            position_restored: false,
            sending: HashSet::new(),
            feedback: None,
            debug_pending: false,
            debug_revive: false,
            questions: None,
            focus: cx.focus_handle(),
            regions: focus::RegionFocus::new(cx),
            loaded: false,
            layout: Self::layout_key(cx),
            terminal: None,
            split: cx.new(|_| ResizableState::default()),
            browser: None,
            browser_open: false,
            urls: browser::Suggestions::default(),
            shown: true,
            panels,
            side,
            browser_suspend: Task::ready(()),
            browser_mini: false,
            preview_windows: Vec::new(),
            servers: Vec::new(),
            servers_poll: Task::ready(()),
            ship: None,
            ship_busy: false,
            ship_fetch: Task::ready(()),
            turn_started: None,
            stop_requested: None,
            dismissed: None,
            auto_previewed: Default::default(),
            mcp_paste: None,
            debug_steps: if cfg!(debug_assertions) { std::env::var("ORBIT_DEBUG_THREAD").ok() } else { None },
            debug_questions: false,
            header: Default::default(),
            pending_jump: None,
            code_wrap: HashSet::new(),
            task_marks: HashMap::new(),
            link_menu: None,
            wrap_code: crate::prefs::get(cx).wrap_code,
            history: Default::default(),
            history_task: Task::ready(()),
            after_earlier: Vec::new(),
            restore_paged: false,
            created: Instant::now(),
            busy: false,
            right: Default::default(),
            right_split: cx.new(|_| ResizableState::default()),
            right_focus: cx.focus_handle(),
            seen_open: Vec::new(),
            docks: Default::default(),
            machine_load: None,
            load_polling: false,
            details_folded: HashSet::new(),
            _load_poll: Task::ready(()),
            announcer: Default::default(),
            mcp_apps: HashMap::new(),
            window: window.window_handle(),
            _ticker: None,
            _subscriptions: subscriptions,
        };
        view.rebuild(true, cx);
        view.sync_thread_record(window, cx);
        automation::register(id, cx.entity().downgrade(), window.window_handle(), cx);
        if browser::remembered(id, cx).open {
            view.set_browser_open(true, window, cx);
        }
        // The ship pill reads git and the host again when the user comes back
        // to the window (they may have pushed or merged elsewhere).
        view._subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && this.shown {
                this.refresh_ship(true, Duration::ZERO, cx);
            }
        }));
        view.refresh_ship(false, Duration::ZERO, cx);
        // The thread's terminals: the ones shown before this view was
        // dropped, and the ones the background host kept while Orbit was
        // closed.
        let app = view.app.clone();
        view._subscriptions.push(cx.subscribe_in(&app, window, |this, _, event: &AppEvent, window, cx| {
            match event {
                AppEvent::HostTerminals => this.restore_terminals(window, cx),
                AppEvent::Earlier(thread) if *thread == this.id => this.on_earlier(window, cx),
                _ => {}
            }
        }));
        view.restore_terminals(window, cx);
        view
    }

    fn layout_key(cx: &App) -> (ChatWidth, u16, u16, ClockFormat) {
        let a = &crate::settings::get(cx).appearance;
        (a.chat_width, a.ui_scale, a.code_font_size, a.clock)
    }

    pub fn id(&self) -> ThreadId {
        self.id
    }

    pub fn app(&self) -> &Entity<AppState> {
        &self.app
    }

    pub fn composer(&self) -> &Entity<Composer> {
        &self.composer
    }

    pub fn focus_composer(view: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let composer = view.read(cx).composer.clone();
        Composer::focus(&composer, window, cx);
    }

    // ── Ship pill ────────────────────────────────────────────────────────

    /// Reads where the work stands, after `delay` (file changes come in
    /// bursts; a newer request replaces a waiting one). `refresh` asks the
    /// host again instead of its cache.
    fn refresh_ship(&mut self, refresh: bool, delay: Duration, cx: &mut Context<Self>) {
        let (app, thread) = (self.app.clone(), self.id);
        self.ship_fetch = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let task = cx.update(|cx| crate::forge::ship_pill::fetch(&app, thread, refresh, cx));
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.ship_busy = false;
                match result {
                    Ok(state) => this.ship = Some(state),
                    Err(err) => log::debug!("ship state: {err}"),
                }
                cx.notify();
            });
        });
    }

    /// The pill's next step: the host's steps run in the forge module; commit,
    /// push and the pull request use the review's dialogs.
    fn ship_action(&mut self, action: ShipAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.ship.clone() else { return };
        let (app, thread) = (self.app.clone(), self.id);
        if crate::forge::ship_pill::perform(&app, thread, &state, action, window, cx) {
            self.refresh_ship(true, Duration::from_secs(2), cx);
            return;
        }
        let view = cx.weak_entity();
        let after: crate::review::AfterGit = Rc::new(move |_, cx| {
            let _ = view.update(cx, |this, cx| this.refresh_ship(true, Duration::ZERO, cx));
        });
        match action {
            ShipAction::Commit => crate::review::commit_changes(app, thread, after, window, cx),
            ShipAction::Push => {
                self.ship_busy = true;
                cx.notify();
                crate::review::push(app, thread, after, window, cx);
            }
            ShipAction::CreatePullRequest => crate::review::create_pull_request(app, thread, after, window, cx),
            _ => {}
        }
    }

    // ── Preview browser ──────────────────────────────────────────────────

    /// `mod+alt+b`: hides the files and the preview together, or brings
    /// back what it hid (the files when nothing was).
    /// Opens the preview browser beside the conversation, or closes it.
    pub fn toggle_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = !self.browser_open;
        self.set_browser_open(open, window, cx);
        let Some(browser) = self.browser.clone() else { return };
        if open {
            // Nothing to show yet: the address field takes the keyboard.
            if browser.read(cx).url(cx).is_none() {
                window.defer(cx, move |window, cx| browser.update(cx, |b, cx| b.focus_address(window, cx)));
            }
        } else if browser.read(cx).focus_handle(cx).contains_focused(window, cx) {
            Composer::focus(&self.composer.clone(), window, cx);
        }
    }

    /// Opens `url` in a new tab of the preview (a page handed to Orbit as
    /// the default browser); in the shown tab when it is blank.
    pub fn open_preview_tab(&mut self, url: Url, window: &mut Window, cx: &mut Context<Self>) {
        let had_page = self.browser_open && self.browser.as_ref().is_some_and(|b| b.read(cx).url(cx).is_some());
        self.set_browser_open(true, window, cx);
        let Some(browser) = self.browser.clone() else { return };
        browser.update(cx, |b, cx| {
            if !had_page || !b.new_tab(Some(url.clone()), window, cx) {
                b.navigate(url, window, cx);
            }
        });
    }

    /// Opens the preview on `url` (an address the agent or the terminal
    /// printed); in the system browser where pages can't be embedded
    /// (Wayland without Chrome).
    pub(crate) fn open_preview(&mut self, url: Url, window: &mut Window, cx: &mut Context<Self>) {
        if !orbit_browser::embeds_pages(cx) {
            // Another computer's `localhost` opens through its tunnel.
            let url = match self.app.read(cx).forwards().cloned() {
                Some(forwards) if orbit_browser::is_loopback(&url) => browser::loopback_route(forwards)(&url).unwrap_or(url),
                _ => url,
            };
            cx.open_url(url.as_str());
            return;
        }
        self.set_browser_open(true, window, cx);
        if let Some(browser) = &self.browser {
            browser.update(cx, |b, cx| b.navigate(url, window, cx));
        }
    }

    fn set_browser_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if open && self.browser.is_none() {
            let browser = cx.new(|cx| BrowserTabs::new(window, cx));
            // Wayland without Chrome: the panel explains, and can switch Orbit to X11.
            browser.update(cx, |b, cx| b.offer_x11_switch(cfg!(target_os = "linux"), cx));
            // A remote host's localhost is its own: offer its browser.
            let entry = self.app.read(cx).active_entry();
            let host = (!entry.is_local()).then(|| SharedString::from(entry.label()));
            browser.update(cx, |b, cx| b.set_host_browser(host, cx));
            // Another computer's thread: its `localhost` opens through that
            // host's tunnel.
            if let Some(forwards) = self.app.read(cx).forwards().cloned() {
                browser.update(cx, |b, cx| b.set_loopback_route(Some(browser::loopback_route(forwards)), cx));
            }
            let memory = browser::remembered(self.id, cx);
            let recent = crate::prefs::get(cx).preview.recent();
            browser.update(cx, |b, cx| b.set_recent_urls(recent, cx));
            for note in browser.read(cx).annotation_notes(cx) {
                crate::voice::register_field(crate::voice::Field::input(&note), cx);
            }
            browser.update(cx, |b, cx| b.restore(memory.tab_urls(), memory.active_tab(), window, cx));
            self._subscriptions.push(cx.subscribe_in(&browser, window, |this, tabs, event: &BrowserEvent, window, cx| match event {
                BrowserEvent::UrlChanged(url) => {
                    let memory = this.browser_memory(cx);
                    browser::remember(this.id, memory, cx);
                    if let Some(url) = url
                        && let Some(recent) = browser::record_visit(url, cx)
                    {
                        tabs.update(cx, |b, cx| b.set_recent_urls(recent, cx));
                    }
                }
                BrowserEvent::TabsChanged | BrowserEvent::ActiveTabChanged => {
                    let memory = this.browser_memory(cx);
                    browser::remember(this.id, memory, cx);
                    // An annotation's note takes dictation (Ctrl+M).
                    for note in tabs.read(cx).annotation_notes(cx) {
                        crate::voice::register_field(crate::voice::Field::input(&note), cx);
                    }
                }
                BrowserEvent::ForgetRecent(url) => {
                    let recent = browser::forget_visit(url, cx);
                    tabs.update(cx, |b, cx| b.set_recent_urls(recent, cx));
                }
                BrowserEvent::PopOut { floating } => this.pop_out_browser(*floating, window, cx),
                BrowserEvent::OpenDevices => crate::devices::open(this.app.clone(), cx),
                BrowserEvent::OpenOnHost(url) => {
                    crate::host_browser::open(this.app.clone(), url.as_ref().map(ToString::to_string), cx);
                }
                BrowserEvent::SwitchToX11 => crate::display::switch_to_x11(window, cx),
                // A picked element or a screenshot: context for the next message.
                BrowserEvent::Captured(capture) => {
                    let chip = browser::capture_chip(capture);
                    let composer = this.composer.clone();
                    composer.update(cx, |composer, cx| composer.add_context(chip, window, cx));
                    Composer::focus(&composer, window, cx);
                }
                BrowserEvent::StopServer(url) => this.stop_server(url, window, cx),
                _ => {}
            }));
            self.browser = Some(browser);
            self.push_suggestions(cx);
            self.poll_servers(cx);
        }
        self.browser_open = open;
        let memory = self.browser_memory(cx);
        browser::remember(self.id, memory, cx);
        self.sync_browser_visibility(cx);
        cx.notify();
    }

    /// What to keep of the preview when this view goes: its tabs' addresses,
    /// the one shown, and whether it is open.
    fn browser_memory(&self, cx: &App) -> browser::Memory {
        let Some(browser) = &self.browser else { return browser::Memory { open: self.browser_open, ..Default::default() } };
        let tabs = browser.read(cx);
        browser::Memory {
            url: tabs.url(cx).cloned(),
            open: self.browser_open,
            tabs: tabs.urls(cx),
            active: tabs.active_index(),
        }
    }

    /// The shell shows this thread (`true`) or another view (`false`). The
    /// page is a native surface: it must be hidden explicitly.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            self.sync_browser_visibility(cx);
            // Leaving remembers the visit; coming back marks what's new
            // since then.
            let id = self.id.0;
            if shown {
                self.watermark = crate::prefs::get(cx).visit(id).map(|last| (last, now_ms()));
                self.rebuild(false, cx);
            } else {
                crate::prefs::update(cx, |p| p.set_visit(id, now_ms()));
            }
        }
    }

    /// Moves the preview's tabs to a window of their own (`floating`: a
    /// small picture-in-picture window above the others) and closes the panel.
    pub fn pop_out_browser(&mut self, floating: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tabs) = self.browser.clone() else { return };
        let (urls, active) = {
            let tabs = tabs.read(cx);
            let all = tabs.urls(cx);
            let active = all.iter().take(tabs.active_index()).filter(|u| u.is_some()).count();
            (all.into_iter().flatten().collect::<Vec<_>>(), active)
        };
        if urls.is_empty() {
            return;
        }
        let title = self.app.read(cx).state().threads.get(&self.id).map(|t| t.title.clone()).unwrap_or_default();
        let opened = preview_window::open(Some(self.id), &title, urls, active, floating, window.window_handle(), cx);
        if let Some(view) = opened {
            self.preview_windows.retain(|w| w.upgrade().is_some());
            self.preview_windows.push(view.downgrade());
            self.set_browser_open(false, window, cx);
            tabs.update(cx, |b, cx| b.suspend(cx));
        }
    }

    /// The preview's tabs, once the preview has been opened.
    pub fn browser_tabs(&self) -> Option<&Entity<BrowserTabs>> {
        self.browser.as_ref()
    }

    /// The tab an agent drives (`orbit browser …`): the preview opens, and
    /// the agent's tab is made and shown if needed.
    pub fn agent_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<orbit_browser::BrowserView>> {
        if !self.browser_open {
            self.set_browser_open(true, window, cx);
        }
        let browser = self.browser.clone()?;
        browser.update(cx, |b, cx| b.agent_tab(window, cx))
    }

    /// Whether the preview would play on as a mini player once this thread
    /// leaves the screen: its panel is open on a page.
    pub fn wants_mini_player(&self, cx: &App) -> bool {
        self.browser_open && self.browser.as_ref().is_some_and(|b| b.read(cx).url(cx).is_some())
    }

    /// Shows the preview as the shell's mini player (small, no toolbar)
    /// while this thread is off screen, or stops.
    pub fn set_mini_player(&mut self, mini: bool, cx: &mut Context<Self>) {
        if self.browser_mini == mini {
            return;
        }
        self.browser_mini = mini;
        if let Some(browser) = &self.browser {
            browser.update(cx, |b, cx| b.set_compact(mini, cx));
        }
        self.sync_browser_visibility(cx);
        cx.notify();
    }

    /// The preview's tabs while they are the mini player.
    pub fn mini_player(&self) -> Option<&Entity<BrowserTabs>> {
        self.browser.as_ref().filter(|_| self.browser_mini)
    }

    /// Shows the page while the panel is open on screen; a hidden page is
    /// released after [`browser::SUSPEND_AFTER`].
    fn sync_browser_visibility(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = self.browser.clone() else { return };
        let visible = (self.shown && self.browser_open && self.right.showing(&right_panel::Surface::Browser)) || self.browser_mini;
        browser.update(cx, |b, cx| b.set_visible(visible, cx));
        self.browser_suspend = if visible || browser.read(cx).is_suspended(cx) {
            Task::ready(())
        } else {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(browser::SUSPEND_AFTER).await;
                let _ = this.update(cx, |this, cx| {
                    if !(this.shown && this.browser_open && this.right.showing(&right_panel::Surface::Browser) || this.browser_mini)
                        && let Some(browser) = &this.browser
                    {
                        browser.update(cx, |b, cx| b.suspend(cx));
                    }
                });
            })
        };
    }

    /// Looks for local servers every few seconds while the preview offers
    /// them (no page, or nothing at its address) on this computer's host.
    fn poll_servers(&mut self, cx: &mut Context<Self>) {
        self.servers_poll = cx.spawn(async move |this, cx| {
            loop {
                let call = this
                    .update(cx, |this, cx| {
                        let offering = this.shown
                            && this.browser_open
                            && this.browser.as_ref().is_some_and(|b| b.read(cx).shows_servers(cx))
                            && this.app.read(cx).active_entry().is_local();
                        offering.then(|| this.app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Servers), cx)))
                    })
                    .ok();
                let Some(call) = call else { return };
                if let Some(call) = call
                    && let Ok(Reply::Host(HostReply::Servers(servers))) = call.await
                    && this.update(cx, |this, cx| this.set_servers(servers, cx)).is_err()
                {
                    return;
                }
                cx.background_executor().timer(browser::SERVERS_EVERY).await;
            }
        });
    }

    fn set_servers(&mut self, servers: Vec<LocalServer>, cx: &mut Context<Self>) {
        if self.servers == servers {
            return;
        }
        let offers = {
            let state = self.app.read(cx).state();
            browser::server_offers(&servers, self.id, |t| state.threads.get(&t).map(|t| t.title.clone()))
        };
        self.servers = servers;
        if let Some(browser) = &self.browser {
            browser.update(cx, |b, cx| b.set_local_servers(offers, cx));
        }
    }

    /// Stops the server the preview offered at `url`, then looks again.
    fn stop_server(&mut self, url: &Url, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.servers.iter().find(|s| Some(s.port) == url.port() && s.orbit).cloned() else { return };
        let call = self.app.update(cx, |app, cx| {
            app.call(Command::Host(HostCommand::StopServer { port: server.port, pid: server.pid }), cx)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(_) => window.push_notification(
                        gpui_kit::component::notification::Notification::success(format!("Stopped {} on port {}.", server.process, server.port)),
                        cx,
                    ),
                    Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t stop the server"), cx),
                }
                this.poll_servers(cx);
            });
        })
        .detach();
    }

    /// Remembers dev-server addresses seen in the thread or its terminal.
    fn offer_urls(&mut self, urls: Vec<Url>, cx: &mut Context<Self>) {
        if self.urls.add(urls) {
            self.push_suggestions(cx);
            cx.notify();
        }
    }

    fn push_suggestions(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = self.browser.clone() else { return };
        let port = self.thread(cx).and_then(|t| t.workspace.port_base);
        let offered = self.urls.offered(port);
        browser.update(cx, |b, cx| b.set_suggested_urls(offered, cx));
    }

    /// Asks the agent to stop; if it has not stopped after a few seconds,
    /// the banner offers Force stop.
    pub fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.busy {
            return;
        }
        self.app.update(cx, |app, cx| app.run(Command::Interrupt { thread: self.id }, window, cx));
        // Stop says "Stopping…" until the turn ends.
        self.composer.update(cx, |composer, cx| composer.set_stopping(true, cx));
        if self.stop_requested.is_none() {
            self.stop_requested = Some(Instant::now());
        }
    }

    fn force_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.app.update(cx, |app, cx| app.run(Command::ForceStop { thread: self.id }, window, cx));
    }

    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismissed = None;
        self.app.update(cx, |app, cx| app.run(Command::Retry { thread: self.id }, window, cx));
        self.scroll_to_end(cx);
    }

    fn snooze_until(&mut self, until: u64, window: &mut Window, cx: &mut Context<Self>) {
        let patch = ThreadPatch { snooze_until: Some(Some(until)), ..Default::default() };
        self.app.update(cx, |app, cx| app.run(Command::UpdateThread { id: self.id, patch }, window, cx));
    }

    /// The thread stops waiting for its usage limit.
    fn cancel_auto_resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.app.update(cx, |app, cx| app.run(Command::CancelAutoResume { thread: self.id }, window, cx));
    }

    /// Ends the thread's snooze now.
    fn wake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let patch = ThreadPatch { snooze_until: Some(None), ..Default::default() };
        self.app.update(cx, |app, cx| app.run(Command::UpdateThread { id: self.id, patch }, window, cx));
    }

    fn dismiss_banner(&mut self, cx: &mut Context<Self>) {
        let status = self.thread(cx).map(|t| t.status.clone()).unwrap_or_default();
        self.dismissed = banners::banner(&status, None).map(|b| b.key());
        cx.notify();
    }

    /// `Thread`, with the context keys a `when` clause can test: the turn
    /// runs, and which panels are open ([`crate::keymap::STATE_KEYS`]).
    fn key_context(&self, cx: &App) -> KeyContext {
        let running = self.thread(cx).is_some_and(|t| t.status.is_busy());
        thread_context(running, self.panels.dock.read(cx).visible(), self.browser_open, self.panels.files.read(cx).is_open())
    }

    fn thread<'a>(&self, cx: &'a App) -> Option<&'a Thread> {
        self.app.read(cx).state().threads.get(&self.id)
    }

    fn on_app_event(&mut self, event: &AppEvent, cx: &mut Context<Self>) {
        match event {
            AppEvent::Timeline { thread, changes } if *thread == self.id => match changes {
                None => {
                    // Loaded again (a reconnect): a page that was on its way
                    // is gone with the old timeline.
                    if self.history == history::History::Loading
                        && !self.app.read(cx).state().paging_earlier(self.id)
                    {
                        self.history = history::History::Idle;
                    }
                    let started = Instant::now();
                    self.rebuild(true, cx);
                    self.log_layout("opened", started, cx);
                }
                Some(changes) => self.apply_changes(changes, cx),
            },
            AppEvent::Workspace(thread) if *thread == self.id => self.refresh_ship(false, Duration::from_millis(800), cx),
            AppEvent::Usage(thread) if *thread == self.id => {
                let usage = self.app.read(cx).state().usage(self.id);
                self.composer.update(cx, |composer, cx| composer.set_usage(Some(usage), cx));
            }
            _ => {}
        }
    }

    /// Keeps the composer, the question panel and the live state in step
    /// with the thread record.
    /// A target set to open the preview when it starts did: the preview
    /// browser opens at its address, once per start.
    fn auto_open_previews(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.app.read(cx).state();
        let Some(project) = state.threads.get(&self.id).and_then(|t| t.project) else { return };
        let config = state.project_configs.get(&project);
        let scripts = &state.threads_state.prefs.scripts;
        let due: Vec<(String, u64, String)> = state
            .targets_of(self.id)
            .into_iter()
            .filter_map(|(target, run)| {
                let run = run.filter(|r| r.status.is_running())?;
                let url = run.url.clone()?;
                scripts.flags(project, config, &target.name).open_preview.then_some((target.name, run.started_ms, url))
            })
            // Only a start just seen: reopening a thread whose server runs
            // opens nothing.
            .filter(|(name, started, _)| now_ms().saturating_sub(*started) < 15_000 && !self.auto_previewed.contains(&(name.clone(), *started)))
            .collect();
        for (name, started, url) in due {
            self.auto_previewed.insert((name, started));
            if let Ok(url) = Url::parse(&url) {
                self.open_preview(url, window, cx);
            }
        }
    }

    fn sync_thread_record(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auto_open_previews(window, cx);
        let Some(thread) = self.thread(cx).cloned() else { return };
        self.announce(cx);
        let state = self.app.read(cx).state();
        let usage = state.usage(self.id);
        let project = thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p));
        self.root = thread.workspace.worktree.clone().or_else(|| project.map(|p| p.path.clone())).map(Into::into);
        let context = Some(match (&thread.workspace.worktree, project) {
            (Some(_), _) => "Own worktree".to_owned(),
            (None, Some(p)) => p.name.clone(),
            (None, None) => "Scratch folder".to_owned(),
        });
        // A folder without git has no branch to name under the box.
        let no_git = state.git.get(&orbit_proto::WorkspaceRoot::Thread(self.id)).is_some_and(|g| !g.repo);
        let branch = thread.workspace.branch.clone().or_else(|| project.and_then(|p| p.base_branch.clone())).filter(|_| !no_git);
        let busy = thread.status.is_busy();
        if busy != self.busy {
            self.busy = busy;
            self.turn_started = busy.then(Instant::now);
            self.stop_requested = None;
            // A once-a-second tick only while a turn runs, for the elapsed
            // time and the Stop banner; idle threads cost nothing.
            self._ticker = busy.then(|| {
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let alive = this.update(cx, |this, cx| {
                            let last = this.rows.len().saturating_sub(1);
                            this.scroller.update(cx, |s, cx| {
                                let _ = s.remeasure_items(last..last + 1, cx);
                            });
                            cx.notify();
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                })
            });
            self.rebuild(false, cx);
        }
        let pending = questions::pending(&thread);
        if !self.debug_questions && self.questions.as_ref().map(|q| &q.questions) != Some(&pending) {
            let had = self.questions.is_some();
            self.questions = if pending.is_empty() { None } else { Questions::new(pending, window, cx) };
            if !had && let Some(questions) = &self.questions {
                questions.focus(window, cx);
            }
        }
        self.composer.update(cx, |composer, cx| {
            composer.set_running(thread.status.is_busy(), cx);
            composer.set_config(thread.config.clone(), cx);
            composer.set_usage(Some(usage), cx);
            composer.set_context(context, branch, cx);
        });
        cx.notify();
    }

    fn apply_changes(&mut self, changes: &[ItemChange], cx: &mut Context<Self>) {
        self.announce(cx);
        let found: Vec<Url> = self
            .app
            .read(cx)
            .state()
            .timeline(self.id)
            .map(|t| {
                changes
                    .iter()
                    .filter_map(|c| match c {
                        ItemChange::Inserted(ix) | ItemChange::Updated(ix) => t.items().get(*ix),
                        ItemChange::Removed(_) => None,
                    })
                    .flat_map(browser::item_urls)
                    .collect()
            })
            .unwrap_or_default();
        if !found.is_empty() {
            self.offer_urls(found, cx);
        }
        let structural = changes.iter().any(|c| matches!(c, ItemChange::Inserted(_) | ItemChange::Removed(_)));
        if structural {
            // Positions shift in a structural batch; the re-layout also
            // brings streaming text views up to date.
            self.rebuild(false, cx);
            return;
        }
        // What changed, without copying the items (a step's output can be
        // 64 KiB; a token must not clone it).
        let mut touched: Vec<(ItemId, Option<String>)> = Vec::new();
        if let Some(timeline) = self.app.read(cx).state().timeline(self.id) {
            for change in changes {
                if let ItemChange::Updated(ix) = change
                    && let Some(item) = timeline.items().get(*ix)
                    && !touched.iter().any(|(id, _)| *id == item.id)
                {
                    let text = match &item.body {
                        ItemBody::Assistant { text } => Some(shown_reply(item, text, self.task_marks.get(&item.id), cx)),
                        ItemBody::Reasoning { text } => Some(text.clone()),
                        _ => None,
                    };
                    touched.push((item.id, text));
                }
            }
        }
        let mut remeasure = HashSet::new();
        for (id, text) in &touched {
            if let Some(text) = text {
                self.sync_markdown(*id, text, cx);
            }
            if let Some(&row) = self.item_row.get(id) {
                remeasure.insert(row);
            }
        }
        if self.find.is_some() && !touched.is_empty() {
            self.search(false, cx);
        }
        if !remeasure.is_empty() {
            self.scroller.update(cx, |scroller, cx| {
                for row in remeasure {
                    let _ = scroller.remeasure_items(row..row + 1, cx);
                }
            });
        }
        self.request_mcp_apps(cx);
        cx.notify();
    }

    /// Brings a reply's (or thought's) text view up to date, creating it on
    /// first use. A longer text with the old text as its prefix is parsed
    /// incrementally (only the last block).
    fn sync_markdown(&mut self, id: ItemId, text: &str, cx: &mut Context<Self>) {
        match self.markdown.get(&id) {
            Some(state) => state.update(cx, |state, cx| state.set_text(text, cx)),
            None => {
                let state = cx.new(|cx| TextViewState::markdown(text, cx));
                self.markdown.insert(id, state);
            }
        }
    }

    /// Lays the rows out again. The first load resets the list; after that
    /// only the rows that changed are spliced, so heights already measured
    /// and the reader's position are kept.
    fn rebuild(&mut self, full: bool, cx: &mut Context<Self>) {
        // Read the timeline in place (no copy of every item per new step);
        // collect only what needs a mutable context afterwards.
        let (layout, item_row, marks, texts, live, urls, sent, viewed, replies, ended_turns, steer_badges, authors, big_turns) = {
            let state = self.app.read(cx).state();
            let Some(timeline) = state.timeline(self.id) else { return };
            let items = timeline.items();
            let busy = state.threads.get(&self.id).is_some_and(|t| t.status.is_busy());
            // The turns automations' runs began with in this thread.
            let automation_turns: HashMap<u32, String> = state
                .automations
                .iter()
                .flat_map(|a| state.runs(a.id).iter().map(move |r| (a, r)))
                .filter(|(_, r)| r.thread == Some(self.id))
                .map(|(a, r)| (r.turn + 1, a.spec.name.clone()))
                .collect();
            let (authors, absorbed) = rows::authors(items, &automation_turns);
            let opts = rows::Options { tools: self.tool_calls, absorbed, watermark: self.watermark };
            let mut layout = rows::build_with(items, busy, &self.folds, format::local_day, &opts);
            if timeline.earlier().is_some() {
                layout.rows.insert(0, Row::Earlier);
            } else if !layout.rows.is_empty()
                && let Some(thread) = state.threads.get(&self.id)
            {
                layout.rows.insert(0, Row::Created(thread.created_ms));
            }
            let steer_badges = rows::steer_badges(items, busy);
            let mut item_row = HashMap::with_capacity(items.len());
            let mut marks = Vec::new();
            for (ix, row) in layout.rows.iter().enumerate() {
                for id in row.items() {
                    item_row.insert(id, ix);
                }
                if let Row::User(id) = row
                    && let Some(Item { body: ItemBody::User(m), .. }) = timeline.get(*id)
                    && !m.steer
                {
                    marks.push(Mark { row: ix, item: *id, preview: minimap::preview(&m.text) });
                }
            }
            // Text views to create, or (after a reload) to bring up to date;
            // streamed updates reach them through `apply_changes`.
            let texts: Vec<(ItemId, String)> = items
                .iter()
                .filter_map(|i| match &i.body {
                    ItemBody::Assistant { text }
                        if full || i.status == ItemStatus::Streaming || !self.markdown.contains_key(&i.id) =>
                    {
                        Some((i.id, shown_reply(i, text, self.task_marks.get(&i.id), cx)))
                    }
                    ItemBody::Reasoning { text }
                        if full || i.status == ItemStatus::Streaming || !self.markdown.contains_key(&i.id) =>
                    {
                        Some((i.id, text.clone()))
                    }
                    _ => None,
                })
                .collect();
            let live: HashSet<ItemId> = items.iter().map(|i| i.id).collect();
            let sent: Vec<Attachment> = items
                .iter()
                .filter_map(|i| match &i.body {
                    ItemBody::User(m) if !m.attachments.is_empty() => Some(&m.attachments),
                    // Pictures the agent sent show as thumbnails too.
                    ItemBody::Delivery(d) if d.kind == DeliveryKind::Files => Some(&d.attachments),
                    _ => None,
                })
                .flatten()
                .filter(|a| !self.blobs.contains_key(&a.hash))
                .cloned()
                .collect();
            // Pictures the agent looked at, for their thumbnails.
            let viewed: Vec<String> = items
                .iter()
                .filter_map(|i| match &i.body {
                    ItemBody::Tool(call) => viewed::viewed_image_path(call),
                    _ => None,
                })
                .collect();
            let urls: Vec<Url> = if full { items.iter().flat_map(browser::item_urls).collect() } else { Vec::new() };
            let replies = rows::reply_meta(items);
            let ended_turns: HashSet<u32> = items.iter().filter(|i| matches!(i.body, ItemBody::TurnEnd(_))).map(|i| i.turn).collect();
            let big_turns: Vec<u32> = items
                .iter()
                .filter_map(|i| match &i.body {
                    ItemBody::TurnEnd(s) if s.checkpoint.is_some() && crate::review::scopes::proactive_turn(&s.files) => Some(i.turn),
                    _ => None,
                })
                .collect();
            (layout, item_row, marks, texts, live, urls, sent, viewed, replies, ended_turns, steer_badges, authors, big_turns)
        };
        self.replies = replies;
        self.steer_badges = steer_badges;
        self.authors = authors;
        self.ended_turns = ended_turns;
        // A task that ended is no longer stopping.
        if !self.stopping_tasks.is_empty()
            && let Some(timeline) = self.app.read(cx).state().timeline(self.id)
        {
            let items = timeline.items();
            self.stopping_tasks.retain(|id| items.iter().any(|i| i.id == *id && i.status == ItemStatus::Streaming));
        }
        // A big turn that just got its final files opens the review, when
        // the setting is on; turns already there when the thread opened don't.
        let proactive = crate::prefs::get(cx).review.proactive;
        for turn in big_turns {
            if self.big_turns.insert(turn) && self.big_turns_seen && proactive {
                self.pending_review = Some(turn);
            }
        }
        self.big_turns_seen = true;
        self.read_thumbnails(&sent, cx);
        self.read_viewed(viewed, cx);
        if !urls.is_empty() {
            self.offer_urls(urls, cx);
        }
        self.loaded = true;
        for (id, text) in texts {
            self.sync_markdown(id, &text, cx);
        }
        let rows = layout.rows;
        self.markdown.retain(|id, _| live.contains(id));
        self.folds.retain(|id| live.contains(id));

        let old = self.rows.clone();
        let reset = full || old.is_empty();
        let change = rows::splice(&old, &rows);
        self.rows = Rc::new(rows);
        self.item_row = item_row;
        self.folded = layout.folded;
        let new_len = self.rows.len();
        self.scroller.update(cx, |scroller, cx| {
            if reset {
                scroller.reset(new_len, cx);
            } else if let Some((range, count)) = change {
                let _ = scroller.splice(range, count, cx);
            }
        });
        if reset {
            self.tail.reset();
        }
        // The first time the rows are there, go back to where the reader
        // was when this thread's view was last dropped.
        if !self.position_restored && new_len > 0 {
            self.position_restored = true;
            self.restore_position(cx);
        }
        self.minimap.update(cx, |minimap, cx| minimap.set_marks(marks, cx));
        if self.find.is_some() {
            self.search(false, cx);
        }
        self.request_mcp_apps(cx);
        cx.notify();
    }

    fn on_composer(&mut self, event: &ComposerEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Typing while an approval waits is turned into a denial with those
        // words by the composer itself (`Composer::deny_with_feedback`),
        // before it ever submits; the alternate send key still sends.
        let command = match event {
            ComposerEvent::Submit { text, attachments, steer, .. } => Command::Send {
                thread: self.id,
                text: text.clone(),
                attachments: attachments.clone(),
                steer: *steer,
            },
            ComposerEvent::Stop => {
                self.stop(window, cx);
                return;
            }
            ComposerEvent::RevealItem(item) => {
                self.reveal_item(*item, cx);
                return;
            }
            ComposerEvent::ConfigChanged(config) => Command::UpdateThread {
                id: self.id,
                patch: ThreadPatch { config: Some(config.clone()), ..Default::default() },
            },
        };
        if matches!(event, ComposerEvent::Submit { .. }) {
            self.dismissed = None;
            self.scroll_to_end(cx);
        }
        self.app.update(cx, |app, cx| app.run(command, window, cx));
    }

    pub(crate) fn toggle_expanded(&mut self, key: ItemId, cx: &mut Context<Self>) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        self.note_toggle(key);
        if let Some(&row) = self.item_row.get(&key) {
            self.scroller.update(cx, |s, cx| {
                let _ = s.remeasure_items(row..row + 1, cx);
            });
        }
        cx.notify();
    }

    /// Opens or closes an edit diff past its preview.
    pub(crate) fn toggle_diff(&mut self, key: ItemId, cx: &mut Context<Self>) {
        if !self.diffs_open.remove(&key) {
            self.diffs_open.insert(key);
        }
        if let Some(&row) = self.item_row.get(&key) {
            self.scroller.update(cx, |s, cx| {
                let _ = s.remeasure_items(row..row + 1, cx);
            });
        }
        cx.notify();
    }

    /// The diff an edit step made, computed once per input and status.
    pub(crate) fn edit_diff(&self, item: &Item) -> Option<Rc<edits::EditDiff>> {
        let ItemBody::Tool(call) = &item.body else { return None };
        if call.kind != ToolKind::Edit {
            return None;
        }
        let key = (call.input.len(), item.status);
        let mut cache = self.edit_diffs.borrow_mut();
        if let Some((len, status, diff)) = cache.get(&item.id)
            && (*len, *status) == key
        {
            return diff.clone();
        }
        let diff = edits::from_call(call, self.root.as_deref()).map(Rc::new);
        cache.insert(item.id, (key.0, key.1, diff.clone()));
        diff
    }

    pub(crate) fn toggle_fold(&mut self, key: ItemId, cx: &mut Context<Self>) {
        if !self.folds.remove(&key) {
            self.folds.insert(key);
        }
        self.toggled.insert(key, Instant::now());
        self.rebuild(false, cx);
    }

    /// Opens a step in the inspector; `diff` opens it on its changes.
    pub(crate) fn inspect(&mut self, item: ItemId, diff: bool, window: &mut Window, cx: &mut Context<Self>) {
        inspector::open(self.app.clone(), self.id, item, diff, window, cx);
    }

    /// Quotes the selected part of a reply (or all of it) into the composer.
    pub(crate) fn quote_reply(&mut self, item: ItemId, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.markdown.get(&item).map(|md| md.read(cx).selected_text()).unwrap_or_default();
        let text = if selected.trim().is_empty() {
            match self.app.read(cx).state().timeline(self.id).and_then(|t| t.get(item)).map(|i| &i.body) {
                Some(ItemBody::Assistant { text }) => text.clone(),
                _ => return,
            }
        } else {
            selected
        };
        Composer::append_to_draft(&self.composer, &transcript::quote(&text), window, cx);
    }

    /// Cites the selected part of a reply (or all of it) into the composer
    /// as a quote chip, with a comment the user writes first; the chip
    /// leads back here.
    pub(crate) fn cite_reply(&mut self, item: ItemId, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.markdown.get(&item).map(|md| md.read(cx).selected_text()).unwrap_or_default();
        let quote = if selected.trim().is_empty() {
            match self.app.read(cx).state().timeline(self.id).and_then(|t| t.get(item)).map(|i| &i.body) {
                Some(ItemBody::Assistant { text }) => text.clone(),
                _ => return,
            }
        } else {
            selected
        };
        cite::open(self.id, item, quote, self.composer.clone(), window, cx);
    }

    /// A sent message's Copy prompt link (with this thread's project, agent
    /// and model when `with_context`).
    pub(crate) fn copy_prompt_link(&mut self, item: ItemId, with_context: bool, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.app.read(cx).state();
        let Some(ItemBody::User(message)) = state.timeline(self.id).and_then(|t| t.get(item)).map(|i| &i.body) else { return };
        let Some(thread) = state.threads.get(&self.id) else { return };
        let (text, thread, projects) = (message.text.clone(), thread.clone(), state.projects.clone());
        crate::project::prompt_link::copy_message(&text, &thread, &projects, with_context, window, cx);
    }

    /// Scrolls the timeline to `item` (a citation's reply), opening the
    /// fold it is hidden in.
    pub(crate) fn reveal_item(&mut self, item: ItemId, cx: &mut Context<Self>) {
        if let Some(key) = self.folded.get(&item).copied() {
            self.folds.insert(key);
            self.rebuild(false, cx);
        }
        let Some(&row) = self.item_row.get(&item) else { return };
        self.scroller.update(cx, |s, cx| s.scroll_to_item(row, cx));
        cx.notify();
    }

    /// A new thread with the history up to `item`, opened when ready: the
    /// provider's own fork when it has one, else a summary. A running thread
    /// forks too, without its running turn.
    pub(crate) fn fork_at(&mut self, item: ItemId, window: &mut Window, cx: &mut Context<Self>) {
        self.fork_with(Some(item), ForkStrategy::Auto, window, cx);
    }

    /// [`Self::fork_at`] with a chosen strategy (`at`: `None` is the newest
    /// finished point).
    pub(crate) fn fork_with(&mut self, at: Option<ItemId>, strategy: ForkStrategy, window: &mut Window, cx: &mut Context<Self>) {
        let command = Command::Threads(ThreadsCommand::Fork { thread: self.id, at, strategy });
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn_in(window, async move |this, cx| match task.await {
            Ok(Reply::Thread(fork)) => {
                let _ = this.update(cx, |_, cx| cx.emit(ThreadViewEvent::Open(fork)));
            }
            Err(message) => {
                let _ = this.update_in(cx, |_, window, cx| {
                    window.push_notification(
                        crate::notify::error(message).title("Couldn’t fork"),
                        cx,
                    )
                });
            }
            Ok(_) => {}
        })
        .detach();
    }

    /// The whole conversation as Markdown, on the clipboard (its earlier
    /// turns read from the host first, when they are not here).
    fn copy_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_earlier(cx) {
            self.with_earlier(Reach::All, Box::new(|this, window, cx| this.copy_markdown(window, cx)), window, cx);
            return;
        }
        let state = self.app.read(cx).state();
        let Some(timeline) = state.timeline(self.id) else { return };
        let Some(thread) = state.threads.get(&self.id) else { return };
        let items = rows::display_order(timeline.items());
        let text = transcript::thread_markdown(display_title(thread), thread.config.provider.label(), &items);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.push_notification("Copied the thread as Markdown", cx);
    }

    fn answer_questions(
        &mut self,
        submission: &gpui_kit::component::questionnaire::QuestionnaireSubmission,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(questions) = &self.questions else { return };
        for (request, text) in questions.answers(submission) {
            let decision = questions::decision(text, questions.files.get(&request));
            self.app.update(cx, |app, cx| app.run(Command::Resolve { thread: self.id, request, decision }, window, cx));
        }
        Composer::focus(&self.composer.clone(), window, cx);
    }

    fn skip_questions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(questions) = &self.questions else { return };
        let requests: Vec<RequestId> = questions.questions.iter().map(|q| q.request).collect();
        for request in requests {
            let decision = Decision::Deny { feedback: "The user chose not to answer.".into() };
            self.app.update(cx, |app, cx| app.run(Command::Resolve { thread: self.id, request, decision }, window, cx));
        }
        Composer::focus(&self.composer.clone(), window, cx);
    }

    /// Runs `ORBIT_DEBUG_THREAD` steps: `find:<query>`, `next`, `open-folds`,
    /// `inspect` (the first step with output), `quote` (the last reply),
    /// `top` (scroll to the top), `questions` (the question panel),
    /// `browser` or `browser:<address>`, `pick:x,y`, `pick-click:x,y`
    /// and `screenshot` (`browser::debug_pick`), `review`, `terminal` (and
    /// `terminal:<step>`, see `terminal_debug_step`), `edit`, `settings`.
    fn run_debug_steps(&mut self, steps: &str, window: &mut Window, cx: &mut Context<Self>) {
        for step in steps.split(';') {
            let items: Vec<Item> = self.app.read(cx).state().timeline(self.id).map(|t| t.items().to_vec()).unwrap_or_default();
            match step.split_once(':') {
                // `files`, `open:<path>[:line]`, `run:<target>`, `quickopen`, `project`.
                _ if self.panels_debug_step(step, window, cx) => {}
                Some(("find", query)) => {
                    self.open_find(window, cx);
                    if let Some(find) = &self.find {
                        find.input.update(cx, |input, cx| input.set_value(query, window, cx));
                    }
                    self.search(true, cx);
                }
                _ if step == "next" => self.step_find(true, cx),
                // Subagent cards a restart stopped, drawn as still running
                // (in the background once their turn ended).
                _ if step == "revive" => {
                    self.debug_revive = true;
                    self.scroller.update(cx, |s, cx| s.remeasure(cx));
                }
                // The loading skeleton, until the next change arrives.
                _ if step == "loading" => {
                    self.loaded = false;
                    cx.notify();
                }
                // The first subagent's transcript.
                _ if step == "subagent" => {
                    if let Some(item) = items.iter().find(|i| matches!(&i.body, ItemBody::Tool(c) if c.kind == ToolKind::Task)) {
                        self.open_subagent(item.id, window, cx);
                    }
                }
                // The first attachment you sent, opened.
                _ if step == "attachment" => {
                    let first = items.iter().find_map(|i| match &i.body {
                        ItemBody::User(m) => m.attachments.first().cloned(),
                        _ => None,
                    });
                    if let Some(attachment) = first {
                        self.open_attachment(attachment, window, cx);
                    }
                }
                // Request cards as if still waiting (a restart answered them).
                _ if step == "pending" => {
                    self.debug_pending = true;
                    self.scroller.update(cx, |s, cx| s.remeasure(cx));
                }
                Some(("feedback", _)) | None if step == "feedback" || step.starts_with("feedback") => {
                    self.debug_pending = true;
                    let request = items.iter().find_map(|i| match &i.body {
                        ItemBody::Request(r) if !matches!(r.kind, RequestKind::Question { .. }) => Some(r.id),
                        _ => None,
                    });
                    if let Some(request) = request {
                        self.open_feedback(request, window, cx);
                    }
                }
                _ if step == "top" => self.scroller.update(cx, |s, cx| {
                    s.scroll_to_item(0, cx);
                }),
                // The "Load earlier" row while a page loads, and after one
                // failed to.
                _ if step == "earlier-loading" || step == "earlier-failed" => {
                    self.history = match step {
                        "earlier-loading" => history::History::Loading,
                        _ => history::History::Failed("The host stopped answering.".into()),
                    };
                    self.scroller.update(cx, |s, cx| {
                        s.scroll_to_item(0, cx);
                    });
                }
                _ if step == "open-folds" => {
                    self.folds.extend(self.folded.values().copied());
                    self.rebuild(false, cx);
                }
                // Every work log open, as if each were clicked.
                _ if step == "open-work" => {
                    let logs = self.rows.iter().filter_map(|row| match row {
                        rows::Row::Work { items, .. } => items.first().copied(),
                        _ => None,
                    });
                    self.expanded.extend(logs.collect::<Vec<_>>());
                    self.rebuild(false, cx);
                }
                _ if step == "inspect" => {
                    if let Some(item) = items.iter().find(|i| matches!(&i.body, ItemBody::Tool(c) if c.output.len() > 200)) {
                        self.inspect(item.id, false, window, cx);
                    }
                }
                // The question panel for the thread's questions, answered or
                // not (a restart closes pending ones), to look at it.
                _ if step == "questions" => {
                    let questions: Vec<questions::Question> = items
                        .iter()
                        .filter_map(|i| match &i.body {
                            ItemBody::Request(AgentRequest { id, kind: RequestKind::Question { header, question, options, multi_select }, .. }) => {
                                Some(questions::Question {
                                    request: *id,
                                    header: header.clone(),
                                    text: question.clone(),
                                    options: options.clone(),
                                    multi: *multi_select,
                                })
                            }
                            _ => None,
                        })
                        .collect();
                    self.questions = Questions::new(questions, window, cx);
                    self.debug_questions = true;
                    if let Some(q) = &self.questions {
                        q.focus(window, cx);
                    }
                }
                // The preview browser: `browser` opens it, `browser:<address>`
                // opens it on an address.
                _ if step == "browser" => self.toggle_browser(window, cx),
                Some(("browser", address)) => {
                    // The panel itself, on Wayland too (where links go to the
                    // system browser), to look at what it says there.
                    if let Ok(url) = orbit_browser::parse_address(address) {
                        self.set_browser_open(true, window, cx);
                        if let Some(browser) = &self.browser {
                            browser.update(cx, |b, cx| b.navigate(url, window, cx));
                        }
                    }
                }
                // Picking an element once the page has loaded: `pick:x,y`
                // hovers x,y (window pixels), `pick-click:x,y` picks it.
                Some(("pick", at)) | Some(("pick-click", at)) => {
                    let at = at.split_once(',').and_then(|(x, y)| Some(point(px(x.trim().parse().ok()?), px(y.trim().parse().ok()?))));
                    if let (Some(at), Some(browser)) = (at, self.browser.as_ref().map(|b| b.read(cx).active().clone())) {
                        browser::debug_pick(browser, at, step.starts_with("pick-click"), window, cx);
                    }
                }
                _ if step == "screenshot" => {
                    if let Some(browser) = self.browser.as_ref().map(|b| b.read(cx).active().clone()) {
                        browser::debug_screenshot(browser, window, cx);
                    }
                }
                // Another tab on an address.
                Some(("tab", address)) => {
                    if let (Ok(url), Some(browser)) = (orbit_browser::parse_address(address), self.browser.clone()) {
                        browser.update(cx, |b, cx| b.new_tab(Some(url), window, cx));
                    }
                }
                _ if step == "review" => crate::review::open(self.app.clone(), self.id, window, cx),
                Some(("git", what)) => crate::forge::debug_git(&self.app, self.id, what, window, cx),
                _ if step == "terminal" => self.toggle_terminal(window, cx),
                Some(("terminal", rest)) => self.terminal_debug_step(rest, window, cx),
                _ if step == "settings" => window.dispatch_action(Box::new(crate::actions::OpenSettings), cx),
                // Edit the first message in place (not sent).
                _ if step == "edit" => {
                    if let Some(item) = items.iter().find(|i| matches!(i.body, ItemBody::User(_))) {
                        self.start_edit(item.id, window, cx);
                    }
                }
                _ if step == "quote" => {
                    if let Some(item) = items.iter().rev().find(|i| matches!(i.body, ItemBody::Assistant { .. })) {
                        self.quote_reply(item.id, window, cx);
                    }
                }
                _ => {}
            }
        }
    }

    // ── Find ─────────────────────────────────────────────────────────────

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| {
                input.select_all(window, cx);
                input.focus(window, cx);
            });
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in thread"));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
            InputEvent::Change => this.search(true, cx),
            InputEvent::PressEnter { shift, .. } => this.step_find(!*shift, cx),
            _ => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.find = Some(Find {
            input,
            hits: Vec::new(),
            current: None,
            by_item: HashMap::new(),
            painted: HashSet::new(),
            _subscription: subscription,
        });
        // Find searches the whole thread: its earlier turns come in behind
        // the bar, and the matches are counted again when they land.
        self.load_earlier(Reach::All, cx);
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = self.find.take() {
            for id in find.painted {
                if let Some(md) = self.markdown.get(&id) {
                    md.update(cx, |md, cx| md.clear_range_highlights(cx));
                }
            }
        }
        Composer::focus(&self.composer.clone(), window, cx);
        cx.notify();
    }

    /// Runs the query over the thread. `fresh` (the query changed) picks the
    /// match nearest to where the reader is and shows it; otherwise the
    /// current match is kept by position.
    fn search(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        let query = find.input.read(cx).value().to_string();
        let mut hits = Vec::new();
        if let Some(needle) = find::Needle::new(&query)
            && let Some(timeline) = self.app.read(cx).state().timeline(self.id)
        {
            for item in rows::display_order(timeline.items()) {
                let rendered = match &item.body {
                    ItemBody::Assistant { .. } => self.markdown.get(&item.id).map(|md| md.read(cx).rendered_text()),
                    _ => None,
                };
                hits.extend(find::search_item(&needle, item, rendered.as_ref().map(|r| r.as_str())));
            }
        }
        let top = self.scroller.read(cx).logical_scroll_top().item_ix;
        let current = if fresh {
            find::nearest(&hits, |id| self.row_of(id), top)
        } else {
            find.current.filter(|&ix| ix < hits.len()).or(if hits.is_empty() { None } else { Some(0) })
        };
        let find = self.find.as_mut().expect("checked above");
        find.by_item.clear();
        for (ix, hit) in hits.iter().enumerate() {
            find.by_item.entry(hit.item).or_default().push(ix);
        }
        find.hits = hits;
        find.current = current;
        self.paint_replies(cx);
        if fresh && let Some(ix) = current {
            self.reveal(ix, cx);
        }
        cx.notify();
    }

    /// The row an item is drawn in, or its fold's row while folded.
    fn row_of(&self, item: ItemId) -> usize {
        self.item_row
            .get(&item)
            .or_else(|| self.folded.get(&item).and_then(|key| self.item_row.get(key)))
            .copied()
            .unwrap_or(0)
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else { return };
        find.current = find::step(find.current, find.hits.len(), forward);
        let Some(ix) = find.current else { return };
        self.paint_replies(cx);
        self.reveal(ix, cx);
        cx.notify();
    }

    /// Paints the matches inside replies (their text views draw them).
    fn paint_replies(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else { return };
        let theme = cx.theme().clone();
        let mut painted = HashSet::new();
        for (item, ixs) in &find.by_item {
            let Some(md) = self.markdown.get(item) else { continue };
            let highlights: Vec<RangeHighlight> = ixs
                .iter()
                .filter(|&&ix| find.hits[ix].part == find::Part::Body)
                .map(|&ix| {
                    let current = Some(ix) == find.current;
                    RangeHighlight::new(find.hits[ix].range.clone(), theme.warning.opacity(if current { 0.55 } else { 0.22 }))
                })
                .collect();
            if highlights.is_empty() {
                continue;
            }
            if md.update(cx, |md, cx| md.set_range_highlights(highlights, cx)).is_ok() {
                painted.insert(*item);
            }
        }
        for stale in find.painted.difference(&painted) {
            if let Some(md) = self.markdown.get(stale) {
                md.update(cx, |md, cx| md.clear_range_highlights(cx));
            }
        }
        find.painted = painted;
    }

    /// Brings a match into view: opens the fold, work log or long message
    /// it is hidden in, scrolls to its row and, inside a reply, to its line.
    fn reveal(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(hit) = self.find.as_ref().and_then(|f| f.hits.get(ix)).cloned() else { return };
        if let Some(key) = self.folded.get(&hit.item).copied() {
            self.folds.insert(key);
            self.rebuild(false, cx);
        }
        let Some(&row) = self.item_row.get(&hit.item) else { return };
        let remeasure = match self.rows.get(row) {
            // Open the log (inside an opened fold it is always open).
            Some(Row::Work { items, nested }) => {
                let key = items[0];
                !*nested && self.expanded.insert(key)
            }
            Some(Row::User(_)) => self.expanded.insert(hit.item),
            _ => false,
        };
        if remeasure {
            self.scroller.update(cx, |s, cx| {
                let _ = s.remeasure_items(row..row + 1, cx);
            });
        }
        // Inside a laid-out reply, place the match's line near the top: its
        // height is known, and the match sits about as far down as it is
        // into the text. Elsewhere the row comes to the top.
        let within = self
            .markdown
            .get(&hit.item)
            .filter(|_| matches!(self.rows.get(row), Some(Row::Assistant(_))))
            .and_then(|md| {
                let md = md.read(cx);
                let height = md.bounds().size.height;
                let len = md.rendered_text().len().max(1);
                (height > px(0.)).then(|| height * (hit.range.start as f32 / len as f32))
            });
        let top = self.scroller.read(cx).logical_scroll_top();
        let offset = within.map(|y| (y - px(72.)).max(px(0.))).unwrap_or(px(0.));
        // Already in view (same row, within the first screenful below the
        // top edge): leave the page still.
        let visible = top.item_ix == row
            && within.is_some_and(|y| y >= top.offset_in_item && y < top.offset_in_item + px(360.));
        if !visible {
            self.scroller.update(cx, |s, cx| {
                s.scroll_to_offset(ListOffset { item_ix: row, offset_in_item: offset }, cx);
            });
        }
    }

    /// Find matches inside one part of an item, with the current one marked.
    pub(crate) fn hits(&self, item: ItemId, part: find::Part) -> Vec<(std::ops::Range<usize>, bool)> {
        let Some(find) = &self.find else { return Vec::new() };
        let Some(ixs) = find.by_item.get(&item) else { return Vec::new() };
        ixs.iter()
            .filter(|&&ix| find.hits[ix].part == part)
            .map(|&ix| (find.hits[ix].range.clone(), Some(ix) == find.current))
            .collect()
    }

    fn render_find(&self, find: &Find, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let has_query = !find.input.read(cx).value().trim().is_empty();
        let count = match (has_query, find.hits.len(), find.current) {
            (false, _, _) => String::new(),
            (true, 0, _) => "No matches".to_owned(),
            (true, n, Some(ix)) => format!("{} of {n}", ix + 1),
            (true, n, None) => format!("{n}"),
        };
        let none = has_query && find.hits.is_empty();
        let bar = h_flex()
            .id("find-bar")
            .w(rems(24.))
            .p_1()
            .gap_1()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close_find(window, cx);
                }
            }))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&find.input)
                        .small()
                        .appearance(false)
                        .prefix(Icon::new(IconName::Search).xsmall().text_color(theme.muted_foreground)),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(if none { theme.danger } else { theme.muted_foreground })
                    .child(count),
            )
            .child(
                Button::new("find-previous")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronUp)
                    .named_tooltip("Previous match (Shift+Enter)")
                    .disabled(find.hits.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
            )
            .child(
                Button::new("find-next")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronDown)
                    .named_tooltip("Next match (Enter)")
                    .disabled(find.hits.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
            )
            .child(
                Button::new("find-close")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .named_tooltip("Close (Esc)")
                    .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
            );
        // In the flow above the timeline, not over it: a match is never
        // hidden under the bar.
        rows::gutter(h_flex().flex_none().w_full().justify_end()).pt_2().pb_1().child(bar).into_any_element()
    }

    /// The crew strip above the composer while this thread leads a team.
    fn crew_strip(&mut self, cx: &mut Context<Self>) -> Option<Entity<crate::teams::CrewStrip>> {
        if self.crew.is_none() && crate::teams::team_led_by(self.app.read(cx).state(), self.id).is_some() {
            let (app, workspace, id) = (self.app.clone(), self.workspace.clone(), self.id);
            self.crew = Some(cx.new(|cx| crate::teams::CrewStrip::new(app, workspace, id, cx)));
        }
        self.crew.clone()
    }

    fn render_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.thread(cx)?.clone();
        // A folder that is gone comes first: nothing runs until it's sorted.
        let missing = self.app.read(cx).state().live.get(&self.id).and_then(|l| l.missing_folder.clone());
        if let Some(folder) = missing {
            let app = self.app.clone();
            return Some(missing::render(&thread, &folder, &app, cx));
        }
        let Some(banner) = banners::banner(&thread.status, self.stop_requested.map(|at| at.elapsed())) else {
            return self.render_cache_chip(&thread, cx);
        };
        if self.dismissed.as_deref() == Some(banner.key().as_str()) {
            return None;
        }
        let offer = matches!(banner, banners::Banner::Limit(_)).then(|| crate::usage::failover::offer(&thread, &self.app, cx)).flatten();
        let snoozed = thread.snoozed_until.is_some_and(|until| until > now_ms());
        Some(banners::render(&banner, offer, snoozed, cx))
    }
}

impl ThreadView {
    /// Compact or Keep, when a big Claude conversation's prompt cache went
    /// cold (see [`banners::cache_expired`]).
    fn render_cache_chip(&self, thread: &Thread, cx: &mut Context<Self>) -> Option<AnyElement> {
        let last_end = {
            let state = self.app.read(cx).state();
            let timeline = state.timeline(self.id)?;
            timeline.items().iter().rev().find(|i| matches!(i.body, ItemBody::TurnEnd(_))).map(|i| i.id)
        };
        let idle = !thread.status.is_busy() && thread.queued == 0;
        let tokens =
            banners::cache_expired(thread.config.provider, idle, last_end.map(|id| id.created_ms()), now_ms(), thread.usage.context_tokens)?;
        let key = format!("cache-{}", last_end?.0);
        if self.dismissed.as_deref() == Some(key.as_str()) {
            return None;
        }
        Some(banners::render_cache_chip(key, tokens, cx))
    }

    /// Whether the banner over the composer reports a failed turn or a
    /// usage limit (and wasn't dismissed).
    fn shows_failure(&self, cx: &App) -> bool {
        let Some(thread) = self.thread(cx) else { return false };
        banners::banner(&thread.status, None)
            .filter(|b| matches!(b, banners::Banner::Failed(_) | banners::Banner::Limit(_)))
            .is_some_and(|b| self.dismissed.as_deref() != Some(b.key().as_str()))
    }

    /// The empty thread's heading names where the agent will work.
    fn empty_copy(&self, cx: &App) -> (String, &'static str) {
        let state = self.app.read(cx).state();
        let project = self.thread(cx).and_then(|t| t.project).and_then(|p| state.projects.iter().find(|x| x.id == p));
        match project {
            Some(p) => (
                format!("What should we do in {}?", p.name),
                "Describe the change you want. The agent works in this project and shows every step here.",
            ),
            None => ("What should we do?".to_owned(), "Describe what you need. The agent works in a scratch folder and shows every step here."),
        }
    }

    /// Three bars where the thread's first lines will be, while it loads.
    fn render_loading(&self, column: Length, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let bar = |width: f32| -> AnyElement {
            if ui::motion(cx) {
                gpui_kit::component::skeleton::Skeleton::new().w(relative(width)).h_4().rounded(theme.radius).into_any_element()
            } else {
                div().w(relative(width)).h_4().rounded(theme.radius).bg(theme.skeleton).into_any_element()
            }
        };
        rows::gutter(h_flex().flex_1().items_start().justify_center())
            .pt_8()
            .child(v_flex().id("timeline-loading").w_full().max_w(column).gap_3().child(bar(0.45)).child(bar(0.8)).child(bar(0.6)))
            .into_any_element()
    }
}

pub fn display_title(thread: &Thread) -> &str {
    if thread.title.is_empty() { "New thread" } else { &thread.title }
}

impl Focusable for ThreadView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mcp_banners = self.render_mcp_sign_ins(window, cx);
        if self.loaded && let Some(steps) = self.debug_steps.take() {
            let view = cx.entity();
            window.defer(cx, move |window, cx| view.update(cx, |this, cx| this.run_debug_steps(&steps, window, cx)));
        }
        self.run_pending_jump(window, cx);
        if let Some(turn) = self.pending_review.take()
            && !window.has_active_sheet(cx)
        {
            let (app, id) = (self.app.clone(), self.id);
            window.defer(cx, move |window, cx| crate::review::open_at(app, id, Some(DiffScope::Turn(turn)), window, cx));
        }
        let theme = cx.theme().clone();
        let view = cx.weak_entity();
        let rows = self.rows.clone();
        let empty = self.loaded && rows.is_empty();
        let (probe, probe_rows) = tail::probe(self);
        let view_id = cx.entity_id();
        let row_probe = probe.clone();
        let timeline = MessageScroller::new("timeline", self.scroller.clone(), move |ix, window, cx| {
            let Some(view) = view.upgrade() else { return div().into_any_element() };
            let Some(row) = rows.get(ix).cloned() else { return div().into_any_element() };
            // Each drawn row reports where it is, for the pill.
            let probe = row_probe.clone();
            div()
                .w_full()
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(bounds) = bounds.first() {
                        probe.drawn(ix, *bounds);
                    }
                })
                .child(rows::render_row(&view, &row, window, cx))
                .into_any_element()
        })
        .jump_button(false)
        .with_bottom_fade(theme.background)
        .with_list_style(StyleRefinement::default().pt_4().pb_2())
        // Rows carry their own spacing (a reply sits closer to its steps
        // than to the next message), so the list adds only a hairline.
        .with_row_style(StyleRefinement::default().pb_1())
        .flex_1()
        .min_h_0();

        // The composer's width, which the rows share (and Home's composer).
        let column = crate::composer::column_max(cx);
        let find_bar = self.find.as_ref().map(|find| self.render_find(find, cx));
        // App frames are native views: each is hidden first and shows
        // itself again only if its row is drawn (`mcp_apps.rs`).
        let frames = self.mcp_app_frames(cx);
        let conceal = canvas(
            move |_, _, cx| {
                for frame in &frames {
                    frame.read(cx).conceal(cx);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0();
        let timeline_ix = 1 + usize::from(find_bar.is_some());
        let pill = self.render_pill(cx);
        let conversation = v_flex()
            .size_full()
            .child(if empty && self.shows_failure(cx) {
                // The banner over the composer says what went wrong and
                // offers Retry; an invitation to start would contradict it.
                div().flex_1().into_any_element()
            } else if empty {
                let (title, help) = self.empty_copy(cx);
                ui::empty_state(Icon::new(Lucide::MessageSquare), title, help, None, cx).into_any_element()
            } else if !self.loaded {
                self.render_loading(column, cx)
            } else {
                ui::focus_ring(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .rounded(theme.radius_lg)
                        .track_focus(&self.regions.timeline),
                    &theme,
                )
                .on_children_prepainted(move |bounds, window, _| {
                    if let Some(viewport) = bounds.get(timeline_ix)
                        && probe.settle(&probe_rows, *viewport)
                    {
                        // Drawn now; the pill comes or goes with the next
                        // frame (one redraw, not a frame loop).
                        window.on_next_frame(move |_, cx| cx.notify(view_id));
                    }
                })
                .child(conceal)
                .children(find_bar)
                .child(timeline)
                .child(self.minimap.clone())
                .children(pill)
                .into_any_element()
            })
            .child(
                rows::gutter(v_flex().flex_none().w_full())
                    .pb_4()
                    .items_center()
                    .child(panels::drop_target(
                        v_flex()
                            .track_focus(&self.regions.composer)
                            .w_full()
                            .max_w(column)
                            .children(self.crew_strip(cx))
                            .children(self.questions.as_ref().map(|q| q.render(cx)))
                            .children(self.render_background(cx))
                            .child(crate::composer::QueuePanel::new(self.id, &self.composer))
                            // Banners sit on the composer's top edge.
                            .children(mcp_banners)
                            .children(self.render_banner(cx))
                            .children(crate::review::branch_banner(&self.app, self.id, cx))
                            .child(self.composer.clone()),
                        cx,
                    )),
            );
        v_flex()
            .size_full()
            .key_context(self.key_context(cx))
            .track_focus(&self.focus)
            // Typing while no text field has focus goes to the composer.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let outside_fields = [&this.focus, &this.regions.timeline, &this.regions.composer]
                    .iter()
                    .any(|handle| handle.is_focused(window));
                if outside_fields && Composer::redirect_key(&this.composer, event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &FindInThread, window, cx| this.open_find(window, cx)))
            // Ctrl+F inside a text field without its own search (the
            // composer) arrives as the field's Search action.
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Search, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.step_find(true, cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.step_find(false, cx)))
            .on_action(cx.listener(|this, _: &PreviousMessage, _, cx| {
                this.minimap.update(cx, |m, cx| m.step(false, cx));
            }))
            .on_action(cx.listener(|this, _: &NextMessage, _, cx| {
                this.minimap.update(cx, |m, cx| m.step(true, cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleBrowser, window, cx| this.toggle_browser(window, cx)))
            .on_action(cx.listener(|this, _: &crate::actions::ToggleRightPanel, window, cx| this.toggle_right_panel(window, cx)))
            .on_action(cx.listener(Self::toggle_details))
            .on_action(cx.listener(Self::toggle_files))
            .on_action(cx.listener(Self::quick_open))
            .on_action(cx.listener(Self::run_target))
            .on_action(cx.listener(Self::run_project_target))
            .on_action(cx.listener(Self::run_script))
            .on_action(cx.listener(Self::stop_target))
            .on_action(cx.listener(Self::run_default_target))
            .on_action(cx.listener(Self::project_settings))
            // A right-clicked link's or reply's menu (`markdown.rs`).
            .children(self.link_menu.as_ref().map(|(at, menu, _)| deferred(anchored().position(*at).snap_to_window().child(menu.clone())).with_priority(1)))
            .child(self.render_header(cx))
            .child(self.render_announcer())
            .children(self.parent_bar(cx))
            .child({
                self.sync_right(window, cx);
                // The dock shows in the right panel while its tab does.
                let dock_here = !self.right.showing(&right_panel::Surface::Terminal);
                let main = self.panels.wrap(conversation.into_any_element(), &self.split, dock_here, cx);
                let body = self.render_right(main, window, cx);
                div().flex_1().min_h_0().child(body)
            })
    }
}

/// The reply as shown: while it streams, what Settings › Chat › Show
/// replies allows (word by word, finished paragraphs, or nothing until the
/// turn ends), once done all of it; prepared for the Markdown view
/// (`orbit_markdown::prepare`, math read when Render math is on), with the
/// task boxes the reader clicked.
fn shown_reply(item: &Item, text: &str, marks: Option<&std::collections::BTreeMap<usize, bool>>, cx: &App) -> String {
    let chat = &crate::settings::get(cx).chat;
    let text = if item.status == ItemStatus::Streaming { chat.streaming.visible(text) } else { text };
    let mut shown = orbit_markdown::prepare(text, &orbit_markdown::Options::reply(chat.math));
    for (&at, &checked) in marks.into_iter().flatten() {
        if matches!(shown.get(at..at + 3), Some("[ ]" | "[x]" | "[X]")) {
            shown.replace_range(at..at + 3, if checked { "[x]" } else { "[ ]" });
        }
    }
    shown
}
