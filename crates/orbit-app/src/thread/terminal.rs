//! A thread's terminals: shells in the thread's folder, at the bottom.
//!
//! * **Several per thread.** The panel holds tabs; a tab holds one terminal
//!   or several split side by side or stacked (a split in the other
//!   direction re-arranges the tab). With more than one terminal a list at
//!   the side names them. Keys while a terminal is focused: split right
//!   (Cmd+D, Ctrl+Alt+R elsewhere), split down (Cmd+Shift+D, Ctrl+Alt+D),
//!   new terminal (Cmd+T, Ctrl+Shift+T), close it (Cmd+W, Ctrl+Shift+W),
//!   the next and previous one (Cmd+Alt+] / [, Ctrl+Alt+] / [), find
//!   (Cmd+F, Ctrl+Shift+F). Every other key goes to the shell
//!   ([`bind_keys`]).
//! * **They keep running.** The PTYs live in the engine (so they also work
//!   against a remote host); a pane only draws one. Hiding the panel
//!   (Ctrl+`) or leaving the thread keeps them running: when the thread's
//!   view is dropped (only a few stay live) the layout is remembered, and
//!   the view that comes back re-attaches every terminal with its
//!   scrollback. A terminal closes when the user closes it or deletes the
//!   thread.
//! * **Opening.** A shell is started on its pane's first real size, so it
//!   never begins at a wrong width; keystrokes typed before it exists are
//!   kept. The background host keeps terminals when the window closes; a
//!   window that comes back restores them. A terminal the host put to sleep
//!   shows "Sleeping" and wakes when it is focused or typed into.
//! * **Output.** File paths with a position (`src/a.rs:12:5`) and URLs are
//!   links: Ctrl+click (Cmd+click) opens a path in the file viewer, or in
//!   the editor when it is outside the thread's folder. Find searches the
//!   scrollback. Scrolled back, "Jump to latest" returns to the live screen.
//!   Selected output goes to the composer as a chip: right-click › "Add
//!   selection to composer", or Ctrl+Shift+L (Cmd+Shift+L on macOS).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;
use orbit_terminal::{FindStatus, TerminalEvent, TerminalView};

use super::ThreadView;
use crate::app_state::{AppEvent, AppState};
use crate::assets::Lucide;
use crate::composer::Composer;
use crate::ui::NamedTooltip as _;

gpui_kit::actions!(
    terminal,
    [
        /// A new shell beside the focused terminal.
        SplitRight,
        /// A new shell below the focused terminal.
        SplitDown,
        /// A new terminal in a tab of its own.
        NewTerminal,
        /// Closes the focused terminal; its shell stops.
        CloseTerminal,
        /// Focuses the next terminal.
        NextTerminal,
        /// Focuses the previous terminal.
        PreviousTerminal,
        /// Finds text in the focused terminal's scrollback.
        FindInTerminal,
    ]
);

const CONTEXT: Option<&str> = Some(orbit_terminal::KEY_CONTEXT);

/// A pane narrower than this many columns (or lower than this many rows)
/// is not split again.
const MIN_SPLIT_COLS: u16 = 40;
const MIN_SPLIT_ROWS: u16 = 10;
/// Why a read-only device's panel opens no shell of its own.
const OBSERVER_ONLY: &str = "This device can only watch the terminals on that computer. Ask there for full access to open one.";

/// Gives a focused terminal its keys back from the app's context-free
/// bindings (see [`orbit_terminal::bind_shell_keys`]), then binds the
/// panel's own keys. Call once, after every other default binding and
/// before the user's `keybindings.json` is read.
pub fn bind_keys(cx: &mut App) {
    use crate::actions::platform;
    orbit_terminal::bind_shell_keys(cx);
    cx.bind_keys([
        KeyBinding::new(platform("cmd-d", "ctrl-alt-r"), SplitRight, CONTEXT),
        KeyBinding::new(platform("cmd-shift-d", "ctrl-alt-d"), SplitDown, CONTEXT),
        KeyBinding::new(platform("cmd-t", "ctrl-shift-t"), NewTerminal, CONTEXT),
        KeyBinding::new(platform("cmd-w", "ctrl-shift-w"), CloseTerminal, CONTEXT),
        KeyBinding::new(platform("cmd-alt-]", "ctrl-alt-]"), NextTerminal, CONTEXT),
        KeyBinding::new(platform("cmd-alt-[", "ctrl-alt-["), PreviousTerminal, CONTEXT),
        KeyBinding::new(platform("cmd-f", "ctrl-shift-f"), FindInTerminal, CONTEXT),
    ]);
}

// ── Layout memory ────────────────────────────────────────────────────────

/// How a tab arranges its terminals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arrange {
    SideBySide,
    Stacked,
}

/// What a thread's panel showed, kept while its view is dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Layout {
    tabs: Vec<(Arrange, Vec<TermId>)>,
    active: Option<TermId>,
    open: bool,
}

impl Layout {
    fn contains(&self, term: TermId) -> bool {
        self.tabs.iter().any(|(_, terms)| terms.contains(&term))
    }
}

/// Layouts of dropped thread views, per host and thread.
#[derive(Default)]
struct Memory(HashMap<(String, ThreadId), Layout>);

impl Global for Memory {}

fn remember(host: String, thread: ThreadId, layout: Layout, cx: &mut App) {
    cx.default_global::<Memory>().0.insert((host, thread), layout);
}

fn forget(host: &str, thread: ThreadId, cx: &mut App) {
    cx.default_global::<Memory>().0.remove(&(host.to_owned(), thread));
}

fn recall(host: &str, thread: ThreadId, cx: &mut App) -> Option<Layout> {
    cx.default_global::<Memory>().0.remove(&(host.to_owned(), thread))
}

// ── One terminal ─────────────────────────────────────────────────────────

pub(crate) enum PaneEvent {
    Urls(Vec<orbit_browser::Url>),
    AddToComposer { text: String, cwd: String },
    OpenPath { path: String, line: Option<u32>, column: Option<u32> },
    /// The pane was focused.
    Focused,
    /// Its label, state or find status changed.
    Changed,
    /// The user closed it.
    Close,
    /// Its terminal was closed elsewhere (re-attaching found none).
    Gone,
}

/// How a pane gets its terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    New,
    Existing { term: TermId, wake: bool },
}

pub(crate) struct TerminalPane {
    app: Entity<AppState>,
    /// The thread its terminal belongs to: agents started in it count
    /// toward that thread's status.
    thread: ThreadId,
    view: Entity<TerminalView>,
    cwd: String,
    source: Source,
    term: Option<TermId>,
    opening: bool,
    /// Attaching again after the connection came back: if the host lost
    /// the terminal (it restarted), a fresh shell takes its place.
    reconnecting: bool,
    /// Closed while its terminal was being opened: close that one too.
    closed: bool,
    pending: Vec<u8>,
    size: (u16, u16),
    exited: Option<Option<i32>>,
    /// The host stopped the shell to save resources; focus wakes it.
    sleeping: bool,
    title: Option<String>,
    /// The program in the foreground, as the host reports it, and the
    /// first one it reported (the shell itself, at its prompt).
    process: Option<String>,
    shell: Option<String>,
    error: Option<String>,
    /// Numbers the panel's terminals in the order they were opened.
    ordinal: usize,
    following: bool,
    urls: super::browser::OutputScanner,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PaneEvent> for TerminalPane {}

impl TerminalPane {
    fn new(
        app: Entity<AppState>,
        thread: ThreadId,
        cwd: String,
        source: Source,
        ordinal: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let read_only = app.read(cx).read_only();
        let view = cx.new(|cx| {
            let mut view = TerminalView::new(window, cx);
            view.set_read_only(read_only, cx);
            view
        });
        let mut pane = Self {
            app: app.clone(),
            thread,
            view,
            cwd,
            source,
            term: None,
            opening: false,
            reconnecting: false,
            closed: false,
            pending: Vec::new(),
            size: (0, 0),
            exited: None,
            sleeping: false,
            title: None,
            process: None,
            shell: None,
            error: None,
            ordinal,
            following: true,
            urls: Default::default(),
            _subscriptions: Vec::new(),
        };
        pane._subscriptions.push(cx.subscribe_in(&app, window, |this, _, event: &AppEvent, window, cx| match event {
            AppEvent::TerminalOutput { term, data } if Some(*term) == this.term => {
                this.view.update(cx, |view, cx| view.feed(data, cx));
                let urls = this.urls.feed(data);
                if !urls.is_empty() {
                    cx.emit(PaneEvent::Urls(urls));
                }
            }
            AppEvent::TerminalExited { term, code } if Some(*term) == this.term => {
                this.exited = Some(*code);
                this.term = None;
                this.sleeping = false;
                cx.emit(PaneEvent::Changed);
                cx.notify();
            }
            AppEvent::TerminalSleep { term, sleeping } if Some(*term) == this.term => {
                this.sleeping = *sleeping;
                // A new shell starts on waking; it is learned again.
                this.shell = None;
                this.process = None;
                cx.emit(PaneEvent::Changed);
                cx.notify();
            }
            AppEvent::TerminalProcess { term, name } if Some(*term) == this.term => {
                this.set_process(name.clone());
                cx.emit(PaneEvent::Changed);
                cx.notify();
            }
            // The host may have restarted: attach again, to a fresh
            // screen (the scrollback is replayed).
            AppEvent::Reconnected if this.term.is_some() || this.opening => this.reattach(window, cx),
            _ => {}
        }));
        pane.watch_view(window, cx);
        pane
    }

    /// Follows the current screen: its input and size, and focus (which
    /// wakes a sleeping terminal).
    fn watch_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.view.clone();
        let focus = view.read(cx).focus_handle(cx);
        self._subscriptions.push(cx.subscribe(&view, |this, _, event: &TerminalEvent, cx| this.on_view_event(event, cx)));
        self._subscriptions.push(cx.on_focus(&focus, window, |this, _, cx| {
            this.wake(cx);
            cx.emit(PaneEvent::Focused);
        }));
    }

    pub(crate) fn term(&self) -> Option<TermId> {
        self.term.or(match self.source {
            Source::Existing { term, .. } => Some(term),
            Source::New => None,
        })
    }

    /// The shell has ended or could not start.
    pub(crate) fn ended(&self) -> bool {
        self.exited.is_some() || self.error.is_some()
    }

    /// What the list and header call it; see [`pane_label`].
    pub(crate) fn label(&self) -> String {
        pane_label(self.title.as_deref(), self.process.as_deref(), self.shell.as_deref(), self.ordinal)
    }

    /// The host says which program is in the foreground; the first one
    /// after the shell started is the shell itself.
    fn set_process(&mut self, name: String) {
        if self.shell.is_none() {
            self.shell = Some(name.clone());
        }
        self.process = Some(name);
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.view.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    }

    /// This device may only watch the host's terminals (a read-only
    /// device): nothing is typed, pasted, resized, woken or closed there.
    fn observer(&self, cx: &App) -> bool {
        self.app.read(cx).read_only()
    }

    /// Sends `text` as if typed (held until the terminal is open).
    pub(crate) fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.observer(cx) {
            return;
        }
        match self.term {
            Some(term) => self.app.update(cx, |app, _| app.send(Command::TerminalInput { term, data: text.as_bytes().to_vec() })),
            None => self.pending.extend_from_slice(text.as_bytes()),
        }
    }

    fn on_view_event(&mut self, event: &TerminalEvent, cx: &mut Context<Self>) {
        match event {
            TerminalEvent::Input(data) => match self.term {
                Some(term) => self.app.update(cx, |app, _| app.send(Command::TerminalInput { term, data: data.clone() })),
                None => self.pending.extend_from_slice(data),
            },
            TerminalEvent::Resize { cols, rows } => {
                self.size = (*cols, *rows);
                match self.term {
                    // An observer's screen never resizes the owner's terminal.
                    Some(_) if self.observer(cx) => {}
                    Some(term) => self.app.update(cx, |app, _| {
                        app.send(Command::ResizeTerminal { term, cols: *cols, rows: *rows })
                    }),
                    None if !self.opening && self.exited.is_none() && self.error.is_none() => self.open(cx),
                    None => {}
                }
            }
            TerminalEvent::TitleChanged(title) => {
                self.title = title.clone();
                cx.emit(PaneEvent::Changed);
                cx.notify();
            }
            TerminalEvent::Following(following) => {
                self.following = *following;
                cx.notify();
            }
            TerminalEvent::FindChanged => cx.emit(PaneEvent::Changed),
            TerminalEvent::OpenPath { path, line, column } => {
                cx.emit(PaneEvent::OpenPath { path: path.clone(), line: *line, column: *column })
            }
            TerminalEvent::Bell => {}
        }
    }

    /// Opens a new terminal for the thread, or attaches to this pane's, and
    /// draws what it showed.
    fn open(&mut self, cx: &mut Context<Self>) {
        let (cols, rows) = self.size;
        if cols == 0 || rows == 0 {
            return;
        }
        self.opening = true;
        self.exited = None;
        self.error = None;
        let command = match (self.source, self.observer(cx)) {
            (Source::Existing { term, .. }, true) => HostCommand::ObserveTerminal { term },
            (Source::New, true) => {
                self.opening = false;
                self.error = Some(OBSERVER_ONLY.into());
                cx.emit(PaneEvent::Changed);
                cx.notify();
                return;
            }
            (Source::New, false) => HostCommand::NewTerminal { thread: self.thread, cwd: self.cwd.clone(), cols, rows },
            (Source::Existing { term, wake }, false) => HostCommand::ReattachTerminal { term, cols, rows, wake },
        };
        let task = self.app.update(cx, |app, cx| app.call(Command::Host(command), cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.opening = false;
                let reconnecting = std::mem::take(&mut this.reconnecting);
                match result {
                    Ok(Reply::Host(HostReply::Terminal { session, scrollback })) => {
                        let term = session.term;
                        if this.closed {
                            this.app.update(cx, |app, _| app.send(Command::CloseTerminal { term }));
                            return;
                        }
                        this.term = Some(term);
                        // From now on the pane wakes what it attaches to.
                        this.source = Source::Existing { term, wake: true };
                        this.sleeping = session.sleeping;
                        // A busy terminal's foreground is a command, not its shell.
                        if !session.process.is_empty() {
                            if session.busy {
                                this.process = Some(session.process.clone());
                            } else {
                                this.set_process(session.process.clone());
                            }
                        }
                        if !scrollback.is_empty() {
                            this.view.update(cx, |view, cx| view.feed(&scrollback, cx));
                        }
                        // Output after the reply was held for this screen.
                        this.app.update(cx, |app, _| app.send(Command::Host(HostCommand::TerminalReady { term })));
                        if this.observer(cx) {
                            this.pending.clear();
                        } else if !this.pending.is_empty() {
                            let data = std::mem::take(&mut this.pending);
                            this.app.update(cx, |app, _| app.send(Command::TerminalInput { term, data }));
                        }
                    }
                    Ok(_) => {}
                    // The host restarted without it: a fresh shell, as
                    // before the connection was lost.
                    Err(_) if reconnecting && !this.closed && matches!(this.source, Source::Existing { .. }) => {
                        this.source = Source::New;
                        this.open(cx);
                    }
                    // It was closed while no screen showed it.
                    Err(_) if matches!(this.source, Source::Existing { .. }) => cx.emit(PaneEvent::Gone),
                    Err(message) => this.error = Some(message),
                }
                cx.emit(PaneEvent::Changed);
                cx.notify();
            });
        })
        .detach();
    }

    /// A sleeping terminal starts a fresh shell when the pane is focused.
    fn wake(&mut self, cx: &mut Context<Self>) {
        let (Some(term), true) = (self.term, self.sleeping) else { return };
        if self.observer(cx) {
            return;
        }
        let (cols, rows) = self.size;
        self.app.update(cx, |app, _| {
            app.send(Command::Host(HostCommand::WakeTerminal { term }));
            if cols > 0 && rows > 0 {
                app.send(Command::ResizeTerminal { term, cols, rows });
            }
        });
    }

    /// Attaches again on a fresh screen, after the connection came back: the
    /// scrollback is drawn anew, so nothing shows twice. A sleeping terminal
    /// stays asleep.
    fn reattach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(term) = self.term.take() {
            self.source = Source::Existing { term, wake: !self.sleeping };
        }
        self.opening = false;
        self.reconnecting = true;
        self.new_screen(window, cx);
        self.open(cx);
        cx.notify();
    }

    fn new_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.view.read(cx).focus_handle(cx).is_focused(window);
        let read_only = self.observer(cx);
        self.view = cx.new(|cx| {
            let mut view = TerminalView::new(window, cx);
            view.set_read_only(read_only, cx);
            view
        });
        self.following = true;
        self.watch_view(window, cx);
        if focused {
            self.focus(window, cx);
        }
    }

    /// A fresh shell in the same folder, on a fresh screen.
    pub(crate) fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.observer(cx) {
            return;
        }
        if let Some(term) = self.term.take() {
            self.app.update(cx, |app, _| app.send(Command::CloseTerminal { term }));
        }
        self.source = Source::New;
        self.new_screen(window, cx);
        self.sleeping = false;
        self.exited = None;
        self.error = None;
        self.pending.clear();
        self.open(cx);
        cx.emit(PaneEvent::Changed);
        cx.notify();
    }

    /// Stops its shell (the user closed it).
    fn close(&mut self, cx: &mut Context<Self>) {
        self.closed = true;
        if self.observer(cx) {
            // Stops watching; the terminal is the owner's.
            self.term = None;
            return;
        }
        if let Some(term) = self.term.take() {
            self.app.update(cx, |app, _| app.send(Command::CloseTerminal { term }));
        } else if let (Source::Existing { term, .. }, false) = (self.source, self.opening) {
            // Never attached here (its pane was not drawn yet).
            self.app.update(cx, |app, _| app.send(Command::CloseTerminal { term }));
        }
    }

    /// Hands the selected output to the composer; nothing when none is selected.
    fn add_selection(&mut self, _: &super::AddSelectionToComposer, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.view.read(cx).selected_text().filter(|t| !t.trim().is_empty()) else { return };
        cx.emit(PaneEvent::AddToComposer { text, cwd: self.cwd.clone() });
    }
}

impl Render for TerminalPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let view = self.view.clone();
        let ordinal = self.ordinal;
        let observer = self.observer(cx);
        let body = match &self.error {
            Some(error) => crate::ui::empty_state(
                Icon::new(Lucide::Terminal),
                if observer { "Nothing to watch" } else { "The terminal didn’t start" },
                error.clone(),
                (!observer).then(|| {
                    Button::new(("terminal-try-again", ordinal))
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label("Try again")
                        .on_click(cx.listener(|this, _, window, cx| this.restart(window, cx)))
                        .into_any_element()
                }),
                cx,
            )
            .into_any_element(),
            None => div()
                .id(("terminal-body", ordinal))
                .flex_1()
                .min_h_0()
                .px_2()
                .pt_1()
                .child(self.view.clone())
                .context_menu(move |menu, _, cx| {
                    let terminal = view.read(cx);
                    let selected = terminal.has_selection();
                    let following = terminal.is_following();
                    // An observer's paste would be refused at the host:
                    // it is disabled, and so is what opens or stops a shell.
                    let read_only = terminal.is_read_only();
                    menu.action_context(terminal.focus_handle(cx))
                        .menu_with_disabled("Copy", Box::new(orbit_terminal::Copy), !selected)
                        .menu_with_disabled("Paste", Box::new(orbit_terminal::Paste), read_only)
                        .menu_with_disabled("Add selection to composer", Box::new(super::AddSelectionToComposer), !selected)
                        .separator()
                        .menu("Select all", Box::new(orbit_terminal::SelectAll))
                        .menu("Find…", Box::new(FindInTerminal))
                        .menu_with_disabled("Jump to latest", Box::new(orbit_terminal::ScrollToBottom), following)
                        .menu("Clear", Box::new(orbit_terminal::Clear))
                        .separator()
                        .menu_with_disabled("Split right", Box::new(SplitRight), read_only)
                        .menu_with_disabled("Split down", Box::new(SplitDown), read_only)
                        .menu(if read_only { "Stop watching" } else { "Close terminal" }, Box::new(CloseTerminal))
                })
                .into_any_element(),
        };
        let ended = self.exited.map(|code| match code {
            Some(0) | None => "The shell exited".to_string(),
            Some(code) => format!("The shell exited with {code}"),
        });
        v_flex()
            .size_full()
            .relative()
            .bg(theme.background)
            .on_action(cx.listener(Self::add_selection))
            .child(body)
            .when_some(ended, |el, text| {
                el.child(
                    h_flex()
                        .flex_none()
                        .h_8()
                        .px_3()
                        .gap_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(div().flex_1().min_w_0().truncate().child(text))
                        .when(!observer, |el| {
                            el.child(
                                Button::new(("terminal-restart", ordinal))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .label("Restart")
                                    .on_click(cx.listener(|this, _, window, cx| this.restart(window, cx))),
                            )
                        })
                        .child(
                            Button::new(("terminal-dismiss", ordinal))
                                .ghost()
                                .xsmall()
                                .label("Close")
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(PaneEvent::Close))),
                        ),
                )
            })
            .when(!self.following && self.error.is_none(), |el| {
                el.child(
                    div().absolute().bottom_3().right_4().rounded(theme.radius).bg(theme.background).shadow_md().child(
                        Button::new(("terminal-jump-latest", ordinal))
                            .outline()
                            .small()
                            .icon(Icon::new(Lucide::ArrowDownToLine))
                            .label("Jump to latest")
                            .tooltip_with_action("Jump to latest", &orbit_terminal::ScrollToBottom, CONTEXT)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.view.update(cx, |view, cx| view.scroll_to_bottom(cx));
                                this.focus(window, cx);
                            })),
                    ),
                )
            })
    }
}

// ── The panel ────────────────────────────────────────────────────────────

pub enum TerminalPanelEvent {
    /// Hide the panel (its terminals keep running).
    Hide,
    /// Put this selected output in the thread's composer.
    AddToComposer { text: String, cwd: String },
    /// The shell printed dev-server addresses (each once).
    Urls(Vec<orbit_browser::Url>),
    /// Open a file path printed in a terminal whose shell started in `cwd`.
    OpenPath { path: String, line: Option<u32>, column: Option<u32>, cwd: String },
    /// The last terminal closed.
    Emptied,
}

/// A tab: one terminal, or several split.
struct Tab {
    arrange: Arrange,
    panes: Vec<Entity<TerminalPane>>,
    sizes: Entity<ResizableState>,
}

struct FindBar {
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// The thread's terminals: tabs of split panes, a list of them, and find.
pub struct TerminalPanel {
    app: Entity<AppState>,
    thread: ThreadId,
    /// The host the terminals run on, for the layout memory.
    host: String,
    cwd: String,
    tabs: Vec<Tab>,
    active: Option<EntityId>,
    open: bool,
    next_ordinal: usize,
    find: Option<FindBar>,
    /// Draws its own header; off inside the dock's tab bar.
    chrome: bool,
    panes_subscriptions: HashMap<EntityId, Subscription>,
    /// Its layout is remembered: the view showing it is being dropped.
    detached: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TerminalPanelEvent> for TerminalPanel {}

impl TerminalPanel {
    pub fn new(app: Entity<AppState>, thread: ThreadId, cwd: String, cx: &mut Context<Self>) -> Self {
        let host = app.read(cx).active_entry().id.clone();
        // Dropped without being detached first (the window closes): the
        // terminals keep running all the same.
        let release = cx.on_release(|this, cx| this.detach(cx));
        Self {
            app,
            thread,
            host,
            cwd,
            tabs: Vec::new(),
            active: None,
            open: false,
            next_ordinal: 1,
            find: None,
            chrome: true,
            panes_subscriptions: HashMap::new(),
            detached: false,
            _subscriptions: vec![release],
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// The view showing the panel is going away; its terminals keep
    /// running. Remembers how they were shown, for the view that shows the
    /// thread next (once: later changes are not remembered).
    pub(crate) fn detach(&mut self, cx: &mut App) {
        if std::mem::replace(&mut self.detached, true) {
            return;
        }
        let layout = self.layout(cx);
        if layout.tabs.is_empty() {
            forget(&self.host, self.thread, cx);
        } else {
            remember(self.host.clone(), self.thread, layout, cx);
        }
    }

    pub(crate) fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.open != open {
            self.open = open;
            cx.notify();
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    fn panes(&self) -> impl Iterator<Item = &Entity<TerminalPane>> {
        self.tabs.iter().flat_map(|t| t.panes.iter())
    }

    fn pane_count(&self) -> usize {
        self.tabs.iter().map(|t| t.panes.len()).sum()
    }

    pub(crate) fn active_pane(&self) -> Option<&Entity<TerminalPane>> {
        self.panes().find(|p| Some(p.entity_id()) == self.active).or_else(|| self.panes().next())
    }

    fn active_tab(&self) -> Option<usize> {
        let active = self.active_pane()?.entity_id();
        self.tabs.iter().position(|t| t.panes.iter().any(|p| p.entity_id() == active))
    }

    /// What the panel shows now, to show it again later.
    pub(crate) fn layout(&self, cx: &App) -> Layout {
        let tabs = self
            .tabs
            .iter()
            .map(|t| (t.arrange, t.panes.iter().filter_map(|p| p.read(cx).term()).collect::<Vec<_>>()))
            .filter(|(_, terms)| !terms.is_empty())
            .collect();
        Layout { tabs, active: self.active_pane().and_then(|p| p.read(cx).term()), open: self.open }
    }

    /// Re-attaches the terminals of a remembered layout, and the ones the
    /// host kept that it does not show yet (each in a tab of its own).
    /// Returns how many terminals it added.
    pub(crate) fn restore(&mut self, layout: Layout, kept: Vec<TermSession>, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let before = self.pane_count();
        let mut tabs = layout.tabs.clone();
        let known: Vec<TermId> = self.panes().filter_map(|p| p.read(cx).term()).collect();
        for session in kept {
            if !layout.contains(session.term) && !known.contains(&session.term) {
                tabs.push((Arrange::SideBySide, vec![session.term]));
            }
        }
        for (arrange, terms) in tabs {
            let terms: Vec<TermId> = terms.into_iter().filter(|t| !known.contains(t)).collect();
            if terms.is_empty() {
                continue;
            }
            let panes = terms
                .into_iter()
                .map(|term| self.new_pane(Source::Existing { term, wake: false }, window, cx))
                .collect();
            self.tabs.push(Tab { arrange, panes, sizes: cx.new(|_| ResizableState::default()) });
        }
        let active = layout.active.and_then(|term| self.panes().find(|p| p.read(cx).term() == Some(term)).map(|p| p.entity_id()));
        if active.is_some() {
            self.active = active;
        }
        cx.notify();
        self.pane_count() - before
    }

    fn new_pane(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) -> Entity<TerminalPane> {
        let ordinal = self.next_ordinal;
        self.next_ordinal += 1;
        let (app, thread, cwd) = (self.app.clone(), self.thread, self.cwd.clone());
        let pane = cx.new(|cx| TerminalPane::new(app, thread, cwd, source, ordinal, window, cx));
        let subscription = cx.subscribe_in(&pane, window, |this, pane, event: &PaneEvent, window, cx| match event {
            PaneEvent::Urls(urls) => cx.emit(TerminalPanelEvent::Urls(urls.clone())),
            PaneEvent::AddToComposer { text, cwd } => {
                cx.emit(TerminalPanelEvent::AddToComposer { text: text.clone(), cwd: cwd.clone() })
            }
            PaneEvent::OpenPath { path, line, column } => {
                let cwd = pane.read(cx).cwd.clone();
                cx.emit(TerminalPanelEvent::OpenPath { path: path.clone(), line: *line, column: *column, cwd })
            }
            PaneEvent::Focused => {
                if this.active != Some(pane.entity_id()) {
                    this.active = Some(pane.entity_id());
                    this.refind(window, cx);
                    cx.notify();
                }
            }
            PaneEvent::Changed => cx.notify(),
            PaneEvent::Close => this.close_pane(pane.clone(), window, cx),
            PaneEvent::Gone => this.remove_pane(pane.entity_id(), window, cx),
        });
        self.panes_subscriptions.insert(pane.entity_id(), subscription);
        pane
    }

    /// This device may only watch the host's terminals.
    fn observer(&self, cx: &App) -> bool {
        self.app.read(cx).read_only()
    }

    /// Focuses the active terminal (opening one when there is none; an
    /// observer watches the thread's terminals instead).
    pub(crate) fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() && self.observer(cx) {
            self.watch_thread_terminals(window, cx);
            return;
        }
        if self.tabs.is_empty() {
            self.new_terminal(&NewTerminal, window, cx);
            return;
        }
        if let Some(pane) = self.active_pane().cloned() {
            self.active = Some(pane.entity_id());
            let handle = pane.read(cx).view.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| handle.focus(window, cx));
        }
    }

    /// A read-only device's panel: the host's terminals of this thread,
    /// each watched in a tab of its own, or a pane that says there is none
    /// (an observer opens no shell).
    fn watch_thread_terminals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Terminals), cx));
        let thread = self.thread;
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.tabs.is_empty() {
                    return;
                }
                let kept = match result {
                    Ok(Reply::Host(HostReply::Terminals(list))) => watched_terminals(list, thread),
                    _ => Vec::new(),
                };
                if kept.is_empty() {
                    // Says why, in the pane (its open fails with OBSERVER_ONLY).
                    let pane = this.new_pane(Source::New, window, cx);
                    let sizes = cx.new(|_| ResizableState::default());
                    this.tabs.push(Tab { arrange: Arrange::SideBySide, panes: vec![pane.clone()], sizes });
                    this.activate(&pane, window, cx);
                    return;
                }
                this.restore(Layout::default(), kept, window, cx);
                if let Some(pane) = this.active_pane().cloned() {
                    this.activate(&pane, window, cx);
                }
            });
        })
        .detach();
    }

    /// Types `text` into the active terminal (opening one first).
    pub(crate) fn type_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.observer(cx) {
            return;
        }
        if self.tabs.is_empty() {
            self.new_terminal(&NewTerminal, window, cx);
        }
        if let Some(pane) = self.active_pane().cloned() {
            pane.update(cx, |p, cx| p.type_text(text, cx));
        }
    }

    /// Whether the panel draws its own header (the dock draws one for it
    /// when it shows run targets beside the shell).
    pub(crate) fn set_chrome(&mut self, chrome: bool, cx: &mut Context<Self>) {
        if self.chrome != chrome {
            self.chrome = chrome;
            cx.notify();
        }
    }

    // ── Commands ─────────────────────────────────────────────────────────

    /// Whether the active terminal has room for a split that way.
    fn can_split(&self, arrange: Arrange, cx: &App) -> bool {
        let Some(pane) = self.active_pane() else { return true };
        let (cols, rows) = pane.read(cx).size;
        match arrange {
            Arrange::SideBySide => cols == 0 || cols >= MIN_SPLIT_COLS,
            Arrange::Stacked => rows == 0 || rows >= MIN_SPLIT_ROWS,
        }
    }

    fn split(&mut self, arrange: Arrange, window: &mut Window, cx: &mut Context<Self>) {
        if self.observer(cx) {
            return;
        }
        let Some(ix) = self.active_tab() else {
            self.new_terminal(&NewTerminal, window, cx);
            return;
        };
        if !self.can_split(arrange, cx) {
            return;
        }
        let at = self.active_pane().and_then(|a| self.tabs[ix].panes.iter().position(|p| p.entity_id() == a.entity_id()));
        let pane = self.new_pane(Source::New, window, cx);
        let tab = &mut self.tabs[ix];
        // One direction per tab: splitting the other way re-arranges it.
        tab.arrange = arrange;
        tab.panes.insert(at.map_or(tab.panes.len(), |i| i + 1), pane.clone());
        tab.sizes = cx.new(|_| ResizableState::default());
        self.activate(&pane, window, cx);
    }

    fn split_right(&mut self, _: &SplitRight, window: &mut Window, cx: &mut Context<Self>) {
        self.split(Arrange::SideBySide, window, cx);
    }

    fn split_down(&mut self, _: &SplitDown, window: &mut Window, cx: &mut Context<Self>) {
        self.split(Arrange::Stacked, window, cx);
    }

    pub(crate) fn new_terminal(&mut self, _: &NewTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if self.observer(cx) {
            return;
        }
        let pane = self.new_pane(Source::New, window, cx);
        let at = self.active_tab().map_or(self.tabs.len(), |ix| ix + 1);
        self.tabs.insert(at, Tab { arrange: Arrange::SideBySide, panes: vec![pane.clone()], sizes: cx.new(|_| ResizableState::default()) });
        self.activate(&pane, window, cx);
    }

    fn close_active(&mut self, _: &CloseTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.active_pane().cloned() {
            self.close_pane(pane, window, cx);
        }
    }

    fn close_pane(&mut self, pane: Entity<TerminalPane>, window: &mut Window, cx: &mut Context<Self>) {
        // Settings › General › Confirmations: a shell that still runs asks
        // (not an observer's: it only stops watching).
        let live = pane.read(cx).term.is_some() && pane.read(cx).exited.is_none() && !self.observer(cx);
        if live && crate::settings::get(cx).general.confirm_terminal_close {
            use gpui_kit::component::WindowExt as _;
            let this = cx.weak_entity();
            window.open_alert_dialog(cx, move |alert, _, _| {
                let (this, pane) = (this.clone(), pane.clone());
                alert
                    .title("Close this terminal?")
                    .description("Its shell, and whatever it is running, is stopped.")
                    .confirm()
                    .ok_text("Close")
                    .on_ok(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.force_close_pane(pane.clone(), window, cx));
                        true
                    })
            });
            return;
        }
        self.force_close_pane(pane, window, cx);
    }

    fn force_close_pane(&mut self, pane: Entity<TerminalPane>, window: &mut Window, cx: &mut Context<Self>) {
        pane.update(cx, |p, cx| p.close(cx));
        self.remove_pane(pane.entity_id(), window, cx);
    }

    /// Takes a pane out; its neighbour (or the next tab) becomes active.
    fn remove_pane(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab_ix) = self.tabs.iter().position(|t| t.panes.iter().any(|p| p.entity_id() == id)) else { return };
        let was_active = self.active_pane().is_some_and(|p| p.entity_id() == id);
        let tab = &mut self.tabs[tab_ix];
        let ix = tab.panes.iter().position(|p| p.entity_id() == id).unwrap_or_default();
        tab.panes.remove(ix);
        tab.sizes = cx.new(|_| ResizableState::default());
        self.panes_subscriptions.remove(&id);
        let next = if tab.panes.is_empty() {
            self.tabs.remove(tab_ix);
            self.tabs.get(tab_ix.min(self.tabs.len().saturating_sub(1))).and_then(|t| t.panes.first().cloned())
        } else {
            tab.panes.get(ix.min(tab.panes.len() - 1)).cloned()
        };
        if self.tabs.is_empty() {
            self.active = None;
            self.find = None;
            cx.emit(TerminalPanelEvent::Emptied);
        } else if was_active && let Some(next) = next {
            self.activate(&next, window, cx);
        }
        cx.notify();
    }

    fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let panes: Vec<Entity<TerminalPane>> = self.panes().cloned().collect();
        if panes.len() < 2 {
            return;
        }
        let at = self.active_pane().and_then(|a| panes.iter().position(|p| p.entity_id() == a.entity_id())).unwrap_or(0);
        let next = if forward { (at + 1) % panes.len() } else { (at + panes.len() - 1) % panes.len() };
        self.activate(&panes[next].clone(), window, cx);
    }

    fn next_terminal(&mut self, _: &NextTerminal, window: &mut Window, cx: &mut Context<Self>) {
        self.step(true, window, cx);
    }

    fn previous_terminal(&mut self, _: &PreviousTerminal, window: &mut Window, cx: &mut Context<Self>) {
        self.step(false, window, cx);
    }

    fn activate(&mut self, pane: &Entity<TerminalPane>, window: &mut Window, cx: &mut Context<Self>) {
        self.active = Some(pane.entity_id());
        self.refind(window, cx);
        let handle = pane.read(cx).view.read(cx).focus_handle(cx);
        window.defer(cx, move |window, cx| handle.focus(window, cx));
        cx.notify();
    }

    // ── Find ─────────────────────────────────────────────────────────────

    fn open_find(&mut self, _: &FindInTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| {
                input.select_all(window, cx);
                input.focus(window, cx);
            });
            return;
        }
        // The selection is a good first query.
        let selected = self.active_pane().and_then(|p| p.read(cx).view.read(cx).selected_text()).filter(|t| !t.contains('\n'));
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in terminal"));
        if let Some(text) = selected {
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.refind(window, cx),
            InputEvent::PressEnter { shift, .. } => this.step_find(!*shift, cx),
            _ => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.find = Some(FindBar { input, _subscription: subscription });
        self.refind(window, cx);
        cx.notify();
    }

    /// Runs the query in the active terminal (and clears it elsewhere).
    fn refind(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let query = self.find.as_ref().map(|f| f.input.read(cx).value().to_string()).unwrap_or_default();
        let active = self.active_pane().map(|p| p.entity_id());
        for pane in self.panes().cloned().collect::<Vec<_>>() {
            let view = pane.read(cx).view.clone();
            if Some(pane.entity_id()) == active && !query.is_empty() {
                view.update(cx, |v, cx| v.find(&query, cx));
            } else {
                view.update(cx, |v, cx| v.clear_find(cx));
            }
        }
        cx.notify();
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(pane) = self.active_pane().cloned() {
            let view = pane.read(cx).view.clone();
            view.update(cx, |v, cx| v.find_step(forward, cx));
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.refind(window, cx);
        self.focus(window, cx);
    }

    fn find_status(&self, cx: &App) -> Option<FindStatus> {
        self.active_pane()?.read(cx).view.read(cx).find_status()
    }

    // ── Rendering ────────────────────────────────────────────────────────

    /// The terminal commands: split right and down, a new terminal, close
    /// the active one. Drawn in the panel's header, or in the dock's when it
    /// shows run targets beside the terminals.
    pub(crate) fn toolbar(panel: &Entity<Self>, cx: &App) -> AnyElement {
        panel.read(cx).toolbar_buttons(panel.downgrade(), cx)
    }

    fn toolbar_buttons(&self, panel: WeakEntity<Self>, cx: &App) -> AnyElement {
        let (right, down) = (self.can_split(Arrange::SideBySide, cx), self.can_split(Arrange::Stacked, cx));
        let button = |id: &'static str, icon: Icon, tip: &'static str, action: Box<dyn Action>, enabled: bool| {
            let panel = panel.clone();
            let tip = if enabled { tip } else { "Not enough room to split" };
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon)
                .disabled(!enabled)
                .named_tooltip_with_action(tip, action.as_ref(), CONTEXT)
                .on_click(move |_, window, cx| {
                    let _ = panel.update(cx, |panel, cx| panel.run(action.as_ref(), window, cx));
                })
        };
        if self.observer(cx) {
            // Watching only: no shells to open; closing stops watching.
            return h_flex()
                .gap_0p5()
                .when(!self.tabs.is_empty(), |el| {
                    el.child(button("terminal-close", Icon::new(IconName::Close), "Stop watching", Box::new(CloseTerminal), true))
                })
                .into_any_element();
        }
        h_flex()
            .gap_0p5()
            .child(button("terminal-split-right", Icon::new(Lucide::SquareSplitHorizontal), "Split right", Box::new(SplitRight), right))
            .child(button("terminal-split-down", Icon::new(Lucide::SquareSplitVertical), "Split down", Box::new(SplitDown), down))
            .child(button("terminal-new", Icon::new(IconName::Plus), "New terminal", Box::new(NewTerminal), true))
            .when(!self.tabs.is_empty(), |el| {
                el.child(button("terminal-close", Icon::new(Lucide::Trash), "Close terminal", Box::new(CloseTerminal), true))
            })
            .into_any_element()
    }

    /// Runs a toolbar command as its key would.
    fn run(&mut self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        if action.partial_eq(&SplitRight) {
            self.split(Arrange::SideBySide, window, cx);
        } else if action.partial_eq(&SplitDown) {
            self.split(Arrange::Stacked, window, cx);
        } else if action.partial_eq(&NewTerminal) {
            self.new_terminal(&NewTerminal, window, cx);
        } else if action.partial_eq(&CloseTerminal) {
            self.close_active(&CloseTerminal, window, cx);
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let active = self.active_pane().cloned();
        let label = match &active {
            // One terminal and no title: where it is says more.
            Some(pane) if self.pane_count() == 1 && pane.read(cx).title.is_none() => self.cwd.clone(),
            Some(pane) => pane.read(cx).label(),
            None => self.cwd.clone(),
        };
        let sleeping = active.as_ref().is_some_and(|p| p.read(cx).sleeping && !p.read(cx).ended());
        h_flex()
            .h_8()
            .flex_none()
            .pl_3()
            .pr_2()
            .gap_2()
            .border_t_1()
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(Lucide::Terminal).xsmall())
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when_some(active.filter(|_| sleeping), |el, pane| {
                el.child(
                    Button::new("terminal-sleeping")
                        .ghost()
                        .xsmall()
                        .label("Sleeping")
                        .tooltip("Its shell stopped while idle. Click or type to start a new one in this folder.")
                        .on_click(move |_, window, cx| {
                            pane.update(cx, |p, cx| {
                                p.wake(cx);
                                p.focus(window, cx);
                            })
                        }),
                )
            })
            .child(self.toolbar_buttons(cx.entity().downgrade(), cx))
            .child(div().w_px().h_4().bg(theme.border))
            .child(
                Button::new("terminal-hide")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(Lucide::PanelBottomClose))
                    .named_tooltip_with_action("Hide terminal", &crate::actions::ToggleTerminal, None)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalPanelEvent::Hide))),
            )
            .into_any_element()
    }

    fn render_find(&self, find: &FindBar, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let status = self.find_status(cx);
        let has_query = !find.input.read(cx).value().is_empty();
        let count = match status {
            _ if !has_query => String::new(),
            None | Some(FindStatus { total: 0, .. }) => "No matches".to_owned(),
            Some(FindStatus { current: Some(ix), total }) => {
                let total = if total >= orbit_terminal::MAX_FIND_MATCHES { format!("{total}+") } else { total.to_string() };
                format!("{} of {total}", ix + 1)
            }
            Some(FindStatus { total, .. }) => total.to_string(),
        };
        let none = has_query && status.is_none_or(|s| s.total == 0);
        let any = status.is_some_and(|s| s.total > 0);
        h_flex().flex_none().w_full().justify_end().px_2().pt_1().child(
            h_flex()
                .id("terminal-find")
                .w(rems(22.))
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
                    Button::new("terminal-find-previous")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ChevronUp)
                        .named_tooltip("Previous match (Shift+Enter)")
                        .disabled(!any)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                )
                .child(
                    Button::new("terminal-find-next")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ChevronDown)
                        .named_tooltip("Next match (Enter)")
                        .disabled(!any)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                )
                .child(
                    Button::new("terminal-find-close")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .named_tooltip("Close (Esc)")
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                ),
        )
        .into_any_element()
    }

    /// The list of terminals beside them, when there is more than one.
    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let active = self.active_pane().map(|p| p.entity_id());
        let mut list = v_flex().id("terminal-list").w(rems(11.)).flex_none().h_full().overflow_y_scroll().p_1().gap_1().border_l_1().border_color(theme.border);
        for (tab_ix, tab) in self.tabs.iter().enumerate() {
            let mut group = v_flex().gap_px();
            if tab.panes.len() > 1 {
                let (icon, text) = match tab.arrange {
                    Arrange::SideBySide => (Lucide::SquareSplitHorizontal, "Side by side"),
                    Arrange::Stacked => (Lucide::SquareSplitVertical, "Stacked"),
                };
                group = group.child(
                    h_flex()
                        .h_5()
                        .px_1p5()
                        .gap_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(icon).xsmall())
                        .child(div().flex_1().truncate().child(text)),
                );
            }
            for pane in &tab.panes {
                let id = pane.entity_id();
                let selected = Some(id) == active;
                let (label, ordinal, ended) = {
                    let p = pane.read(cx);
                    (p.label(), p.ordinal, p.ended())
                };
                let (select, close) = (pane.clone(), pane.clone());
                group = group.child(
                    h_flex()
                        .id(("terminal-row", ordinal))
                        .group("terminal-row")
                        .h_6()
                        .pl_1p5()
                        .pr_0p5()
                        .gap_1p5()
                        .rounded(theme.radius)
                        .text_xs()
                        .when(tab.panes.len() > 1, |el| el.ml_2())
                        .map(|el| {
                            if selected {
                                el.bg(theme.accent).text_color(theme.accent_foreground)
                            } else {
                                el.text_color(theme.muted_foreground).hover(|s| s.bg(theme.accent.opacity(0.6)).text_color(theme.foreground))
                            }
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| this.activate(&select, window, cx)))
                        .child(Icon::new(Lucide::Terminal).xsmall().when(ended, |i| i.text_color(theme.muted_foreground)))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .child(
                            div().when(!selected, |el| el.opacity(0.)).group_hover("terminal-row", |s| s.opacity(1.)).child(
                                Button::new(("terminal-row-close", ordinal))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .named_tooltip("Close terminal")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_pane(close.clone(), window, cx);
                                    })),
                            ),
                        ),
                );
            }
            list = list.child(div().id(("terminal-tab", tab_ix)).child(group));
        }
        list.into_any_element()
    }

    fn render_tab(&self, tab: &Tab, cx: &mut Context<Self>) -> AnyElement {
        if tab.panes.len() == 1 {
            return tab.panes[0].clone().into_any_element();
        }
        let id = ElementId::from(("terminal-split", tab.panes[0].entity_id().as_u64() as usize));
        let group = match tab.arrange {
            Arrange::SideBySide => h_resizable(id),
            Arrange::Stacked => v_resizable(id),
        };
        let min = match tab.arrange {
            Arrange::SideBySide => px(160.),
            Arrange::Stacked => px(60.),
        };
        let _ = cx;
        group
            .with_state(&tab.sizes)
            .children(tab.panes.iter().map(|pane| resizable_panel().size_range(min..Pixels::MAX).child(pane.clone())))
            .into_any_element()
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let tab = self.active_tab().map(|ix| self.render_tab(&self.tabs[ix], cx));
        let list = if self.pane_count() > 1 { Some(self.render_list(cx)) } else { None };
        let find = self.find.as_ref().map(|find| self.render_find(find, cx));
        let header = if self.chrome { Some(self.render_header(cx)) } else { None };
        v_flex()
            .size_full()
            .bg(theme.background)
            .on_action(cx.listener(Self::split_right))
            .on_action(cx.listener(Self::split_down))
            .on_action(cx.listener(Self::new_terminal))
            .on_action(cx.listener(Self::close_active))
            .on_action(cx.listener(Self::next_terminal))
            .on_action(cx.listener(Self::previous_terminal))
            .on_action(cx.listener(Self::open_find))
            .children(header)
            .children(find)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().flex_1().min_w_0().h_full().children(tab))
                    .children(list),
            )
    }
}

/// Debug builds: turns `terminal:<step>` steps off (the `evict` route,
/// so a view that comes back shows only what it restored).
pub(crate) static DEBUG_STEPS_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// ── The thread's side ────────────────────────────────────────────────────

/// Where a path printed in a terminal opens: a file of the thread's folder
/// (relative, with `/`), or a file elsewhere.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PrintedPath {
    Workspace(String),
    Outside(PathBuf),
}

/// Resolves `printed` (absolute, `~/…`, or relative to the shell's folder
/// `cwd`) against the thread's folder `root`, without touching the disk.
pub(crate) fn resolve_printed_path(printed: &str, cwd: &str, root: &str, home: Option<&Path>) -> PrintedPath {
    let path = match (printed.strip_prefix("~/").or_else(|| printed.strip_prefix("~\\")), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(printed),
    };
    let absolute = if path.is_absolute() || printed.starts_with('/') { path } else { Path::new(cwd).join(path) };
    let normal = normalize(&absolute);
    match normal.strip_prefix(normalize(Path::new(root))) {
        Ok(rel) if !rel.as_os_str().is_empty() => {
            let rel: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            PrintedPath::Workspace(rel.join("/"))
        }
        _ => PrintedPath::Outside(normal),
    }
}

/// `a/./b/../c` → `a/c`, lexically.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl ThreadView {
    /// The folder the thread's terminals start in.
    fn terminal_cwd(&self, cx: &App) -> Option<String> {
        let thread = self.thread(cx)?;
        let state = self.app.read(cx).state();
        Some(
            thread
                .workspace
                .worktree
                .clone()
                .or_else(|| thread.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.path.clone()))
                .unwrap_or_else(|| orbit_core::EngineOptions::default_data_dir().display().to_string()),
        )
    }

    /// The panel, created (empty and hidden) the first time.
    fn terminal_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<TerminalPanel>> {
        if let Some(panel) = &self.terminal {
            return Some(panel.clone());
        }
        let cwd = self.terminal_cwd(cx)?;
        let panel = cx.new(|cx| TerminalPanel::new(self.app.clone(), self.id, cwd, cx));
        let sub = cx.subscribe_in(&panel, window, |this, _, event: &TerminalPanelEvent, window, cx| match event {
            TerminalPanelEvent::Hide | TerminalPanelEvent::Emptied => this.hide_terminal(window, cx),
            TerminalPanelEvent::Urls(urls) => this.offer_urls(urls.clone(), cx),
            TerminalPanelEvent::AddToComposer { text, cwd } => {
                let chip = crate::composer::ContextChip::TerminalSelection { text: text.clone(), cwd: Some(cwd.clone()) };
                let composer = this.composer.clone();
                composer.update(cx, |composer, cx| composer.add_context(chip, window, cx));
                Composer::focus(&composer, window, cx);
            }
            TerminalPanelEvent::OpenPath { path, line, column, cwd } => {
                this.open_printed_path(path, *line, *column, cwd, window, cx)
            }
        });
        self._subscriptions.push(sub);
        self.terminal = Some(panel.clone());
        Some(panel)
    }

    /// The view is being dropped (only a few stay live): its terminals
    /// keep running, and the view that shows the thread next re-attaches
    /// them as they were shown.
    pub fn detach_terminals(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = &self.terminal {
            panel.update(cx, |p, cx| p.detach(cx));
        }
    }

    pub(super) fn terminal_open(&self, cx: &App) -> bool {
        self.terminal.as_ref().is_some_and(|t| t.read(cx).is_open())
    }

    /// Types `text` into the thread's terminal, showing it first.
    pub fn run_in_terminal(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.terminal_open(cx) {
            self.show_terminal(true, window, cx);
        }
        if let Some(panel) = self.terminal.clone() {
            panel.update(cx, |p, cx| p.type_text(text, window, cx));
        }
    }

    /// Puts `text` (see `rows::shell_input`) at the prompt of the thread's
    /// terminal without running it, and focuses the terminal so Enter runs
    /// it once the user has read it.
    pub fn paste_in_terminal(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.run_in_terminal(text, window, cx);
        if let Some(panel) = self.terminal.clone() {
            panel.update(cx, |p, cx| p.focus(window, cx));
        }
    }

    /// Shows the thread's terminals (opening one in its folder when it has
    /// none), or hides them; they keep running.
    pub fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_open(cx) {
            self.hide_terminal(window, cx);
        } else {
            self.show_terminal(true, window, cx);
        }
    }

    pub(super) fn hide_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = &self.terminal {
            panel.update(cx, |p, cx| p.set_open(false, cx));
        }
        self.sync_dock_shell(cx);
        Composer::focus(&self.composer.clone(), window, cx);
        cx.notify();
    }

    fn show_terminal(&mut self, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.terminal_panel(window, cx) else { return };
        panel.update(cx, |p, cx| {
            p.set_open(true, cx);
            if focus || p.is_empty() {
                p.focus(window, cx);
            }
        });
        self.sync_dock_shell(cx);
        cx.notify();
    }

    /// Shows the terminals this thread had: the layout remembered when its
    /// view was dropped, and the ones the background host kept while Orbit
    /// was closed (not focused; a sleeping one stays asleep until it is).
    pub(super) fn restore_terminals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.id;
        let host = self.app.read(cx).active_entry().id.clone();
        let layout = recall(&host, id, cx);
        let kept = self.app.update(cx, |app, _| app.take_kept_terminals(id));
        if layout.is_none() && kept.is_empty() {
            return;
        }
        let Some(panel) = self.terminal_panel(window, cx) else { return };
        // A remembered layout opens as it was; terminals the host kept while
        // Orbit was closed open the panel (as they were shown then).
        let remembered_open = layout.as_ref().map(|l| l.open);
        let added = panel.update(cx, |p, cx| p.restore(layout.unwrap_or_default(), kept, window, cx));
        if panel.read(cx).is_empty() {
            return;
        }
        if remembered_open.unwrap_or(added > 0) {
            panel.update(cx, |p, cx| p.set_open(true, cx));
            self.sync_dock_shell(cx);
        }
        cx.notify();
    }

    /// Opens a file a terminal printed: in the file viewer when it is in
    /// the thread's folder, else in the editor.
    pub(super) fn open_printed_path(
        &mut self,
        path: &str,
        line: Option<u32>,
        column: Option<u32>,
        cwd: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.terminal_cwd(cx) else { return };
        let cwd = if cwd.is_empty() { root.as_str() } else { cwd };
        let home = if self.app.read(cx).active_entry().is_local() { std::env::home_dir() } else { None };
        match resolve_printed_path(path, cwd, &root, home.as_deref()) {
            PrintedPath::Workspace(rel) => self.panels.files.update(cx, |f, cx| f.open_file(&rel, line, window, cx)),
            PrintedPath::Outside(file) => crate::files::editor::open_file_at(&file, line, column, cx),
        }
        cx.notify();
    }

    /// Debug builds: `terminal:<step>` screenshot steps. `split`, `down`,
    /// `new`, `type:<text>` (Enter is `\n`), `find:<query>`, `scroll-up`,
    /// `focus:<n>` (the n-th terminal, from 1).
    pub(super) fn terminal_debug_step(&mut self, step: &str, window: &mut Window, cx: &mut Context<Self>) {
        if DEBUG_STEPS_OFF.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if !self.terminal_open(cx) {
            self.show_terminal(true, window, cx);
        }
        let Some(panel) = self.terminal.clone() else { return };
        match step.split_once(':') {
            _ if step == "split" => panel.update(cx, |p, cx| p.split(Arrange::SideBySide, window, cx)),
            _ if step == "down" => panel.update(cx, |p, cx| p.split(Arrange::Stacked, window, cx)),
            _ if step == "new" => panel.update(cx, |p, cx| p.new_terminal(&NewTerminal, window, cx)),
            Some(("type", text)) => {
                let text = text.replace("\\n", "\r");
                panel.update(cx, |p, cx| p.type_text(&text, window, cx));
            }
            Some(("find", query)) => panel.update(cx, |p, cx| {
                p.open_find(&FindInTerminal, window, cx);
                if let Some(find) = &p.find {
                    find.input.update(cx, |input, cx| input.set_value(query, window, cx));
                }
                p.refind(window, cx);
            }),
            // After the output typed before it has arrived.
            _ if step == "scroll-up" => {
                if let Some(pane) = panel.read(cx).active_pane().cloned() {
                    let view = pane.read(cx).view.downgrade();
                    cx.spawn(async move |_, cx| {
                        cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                        let _ = view.update(cx, |v, cx| v.scroll_page_up(cx));
                    })
                    .detach();
                }
            }
            Some(("focus", n)) => panel.update(cx, |p, cx| {
                let pane = n.parse::<usize>().ok().and_then(|n| p.panes().nth(n.saturating_sub(1)).cloned());
                if let Some(pane) = pane {
                    p.activate(&pane, window, cx);
                }
            }),
            _ => {}
        }
    }
}


/// A terminal tab's name: the program running in it (`vim`, `cargo`) while
/// one runs, else the title the shell set, else the shell (`zsh`), else
/// "Terminal N". Shells on Windows title the window with their own
/// executable's path, which says nothing.
/// The terminals a read-only device watches for `thread`: the host's
/// sessions bound to it, oldest first.
pub(crate) fn watched_terminals(mut sessions: Vec<TermSession>, thread: ThreadId) -> Vec<TermSession> {
    sessions.retain(|s| s.thread == Some(thread));
    sessions.sort_by_key(|s| s.term);
    sessions
}

pub(crate) fn pane_label(title: Option<&str>, process: Option<&str>, shell: Option<&str>, ordinal: usize) -> String {
    let running = process.filter(|p| !p.is_empty() && Some(*p) != shell);
    if let Some(program) = running {
        return program.to_owned();
    }
    let title = title.filter(|t| !t.trim().is_empty() && !t.to_ascii_lowercase().ends_with(".exe"));
    title.or(process.filter(|p| !p.is_empty())).map(str::to_owned).unwrap_or_else(|| format!("Terminal {ordinal}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn tabs_are_named_after_what_runs_in_them() {
        use super::pane_label;
        assert_eq!(pane_label(None, None, None, 2), "Terminal 2");
        assert_eq!(pane_label(Some("me@host: ~/src"), Some("zsh"), Some("zsh"), 1), "me@host: ~/src");
        assert_eq!(pane_label(None, Some("zsh"), Some("zsh"), 1), "zsh");
        assert_eq!(pane_label(Some("me@host: ~/src"), Some("vim"), Some("zsh"), 1), "vim");
        assert_eq!(pane_label(Some(r"C:\\Windows\\cmd.exe"), None, None, 3), "Terminal 3");
    }

    use std::path::{Path, PathBuf};

    use gpui_kit::{KeyContext, Keystroke, TestAppContext};
    use orbit_proto::TermId;

    use super::{Arrange, Layout, PrintedPath, bind_keys, resolve_printed_path, watched_terminals};

    #[test]
    fn printed_paths_open_in_the_thread_folder_or_outside() {
        let root = "/work/repo";
        let home = Path::new("/home/me");
        let resolve = |printed: &str, cwd: &str| resolve_printed_path(printed, cwd, root, Some(home));
        assert_eq!(resolve("src/main.rs", root), PrintedPath::Workspace("src/main.rs".into()));
        assert_eq!(resolve("./src/../lib/a.rs", root), PrintedPath::Workspace("lib/a.rs".into()));
        // The shell moved into a subfolder.
        assert_eq!(resolve("a.rs", "/work/repo/crates/x"), PrintedPath::Workspace("crates/x/a.rs".into()));
        assert_eq!(resolve("/work/repo/README.md", root), PrintedPath::Workspace("README.md".into()));
        assert_eq!(resolve("/etc/hosts", root), PrintedPath::Outside(PathBuf::from("/etc/hosts")));
        assert_eq!(resolve("../other/b.rs", root), PrintedPath::Outside(PathBuf::from("/work/other/b.rs")));
        assert_eq!(resolve("~/notes.md", root), PrintedPath::Outside(PathBuf::from("/home/me/notes.md")));
        // A sibling folder that merely starts with the same name is outside.
        assert_eq!(resolve("/work/repo2/a.rs", root), PrintedPath::Outside(PathBuf::from("/work/repo2/a.rs")));
    }

    #[test]
    fn layouts_know_their_terminals() {
        let layout = Layout { tabs: vec![(Arrange::Stacked, vec![TermId(1), TermId(2)])], active: Some(TermId(2)), open: true };
        assert!(layout.contains(TermId(2)));
        assert!(!layout.contains(TermId(3)));
    }

    /// Every key a shell needs reaches a focused terminal through Orbit's
    /// whole keymap, and the app's own terminal keys still work.
    #[gpui_kit::test]
    fn a_focused_terminal_keeps_its_keys_from_every_app_binding(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            orbit_terminal::init(cx);
            crate::keymap::install(dir.path(), cx);
            crate::thread::init(cx);
            crate::files::init(cx);
            crate::project::init(cx);
            bind_keys(cx);
            crate::keymap::reload(cx);
        });
        let stack: Vec<KeyContext> = ["Root", "Workspace", "Tiles", "Thread", orbit_terminal::KEY_CONTEXT]
            .into_iter()
            .map(|c| KeyContext::parse(c).unwrap())
            .collect();
        let resolve = |key: &'static str, cx: &mut TestAppContext| -> Vec<String> {
            let Ok(stroke) = Keystroke::parse(key) else { panic!("not a key: {key}") };
            let stack = stack.clone();
            cx.update(|cx| {
                let keymap = cx.key_bindings();
                let keymap = keymap.borrow();
                keymap.bindings_for_input(&[stroke], &stack).0.iter().map(|b| b.action().name().to_owned()).collect()
            })
        };
        use crate::actions::platform;
        // The panel's own keys (Ctrl+Alt+R and D off macOS) are the
        // terminal's, on purpose.
        let own = [platform("cmd-d", "ctrl-alt-r"), platform("cmd-shift-d", "ctrl-alt-d")];
        let mut taken = Vec::new();
        for key in orbit_terminal::shell_keys().iter().filter(|k| !own.contains(&k.as_str())) {
            let actions = resolve(key, cx);
            if !actions.is_empty() {
                taken.push(format!("{key} → {actions:?}"));
            }
        }
        assert!(taken.is_empty(), "app bindings take keys from the shell: {taken:#?}");
        let kept = [
            ("ctrl-`", "orbit::ToggleTerminal"),
            ("ctrl-tab", "orbit::NextThread"),
            (platform("cmd-1", "ctrl-1"), "orbit::JumpToThread"),
            (platform("cmd-=", "ctrl-="), "orbit::ZoomIn"),
            (platform("cmd-d", "ctrl-alt-r"), "terminal::SplitRight"),
            (platform("cmd-shift-d", "ctrl-alt-d"), "terminal::SplitDown"),
            (platform("cmd-t", "ctrl-shift-t"), "terminal::NewTerminal"),
            (platform("cmd-w", "ctrl-shift-w"), "terminal::CloseTerminal"),
            (platform("cmd-f", "ctrl-shift-f"), "terminal::FindInTerminal"),
            (platform("cmd-alt-]", "ctrl-alt-]"), "terminal::NextTerminal"),
            (platform("cmd-shift-l", "ctrl-shift-l"), "thread::AddSelectionToComposer"),
            ("shift-pageup", "terminal::ScrollPageUp"),
            ("shift-end", "terminal::ScrollToBottom"),
        ];
        for (key, action) in kept {
            assert_eq!(resolve(key, cx).first().map(String::as_str), Some(action), "{key}");
        }
    }

    #[test]
    fn an_observer_watches_the_threads_terminals_oldest_first() {
        let session = |term: u64, thread: Option<u64>| orbit_proto::TermSession {
            term: TermId(term),
            thread: thread.map(orbit_proto::ThreadId),
            cwd: String::new(),
            cols: 80,
            rows: 24,
            sleeping: false,
            busy: false,
            process: String::new(),
            restored: false,
        };
        let watched = watched_terminals(vec![session(5, Some(1)), session(2, Some(2)), session(3, Some(1)), session(4, None)], orbit_proto::ThreadId(1));
        assert_eq!(watched.iter().map(|s| s.term).collect::<Vec<_>>(), vec![TermId(3), TermId(5)]);
    }
}

#[cfg(test)]
mod observer_tests {
    //! A read-only device's terminal panel on a real engine: it watches the
    //! thread's terminal and sends nothing to it.
    use std::time::Duration;

    use gpui_kit::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, Window, WindowOptions, div};
    use orbit_core::{EngineHandle, EngineOptions};
    use orbit_net::Backend;
    use orbit_net::remote::{HostEntry, HostsFile};
    use orbit_proto::*;

    use super::{NewTerminal, SplitRight, TerminalPanel};
    use crate::app_state::{AppState, Connection};

    struct Host {
        panel: Entity<TerminalPanel>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.panel.clone())
        }
    }

    fn until(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
        for _ in 0..1000 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    fn call(cx: &mut TestAppContext, app: &Entity<AppState>, command: Command) -> Result<Reply, String> {
        let task = app.update(cx, |app, cx| app.call(command, cx));
        let got = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = got.clone();
        cx.update(|cx| cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach());
        until(cx, "the reply", |_| got.borrow().is_some());
        got.borrow_mut().take().unwrap()
    }

    fn written(cx: &mut TestAppContext, app: &Entity<AppState>, term: TermId) -> String {
        match call(cx, app, Command::ReadTerminal { term, max_bytes: 0 }) {
            Ok(Reply::TerminalTail { data, .. }) => String::from_utf8_lossy(&data).into_owned(),
            other => panic!("{other:?}"),
        }
    }

    #[gpui_kit::test]
    fn a_read_only_device_watches_without_typing_pasting_or_resizing(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            orbit_terminal::init(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let engine = EngineHandle::start(EngineOptions { data_dir: dir.path().join("engine"), probe_providers: false }).unwrap();
        let first = Connection { entry: HostEntry::local(), backend: Backend::Local(engine), host: None, link: None, fallback: None };
        let app = cx.new(|cx| AppState::new(first, HostsFile::default(), dir.path().join("client"), cx));

        // The owner's terminal, on the host.
        let Ok(Reply::Thread(thread)) = call(cx, &app, Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false }) else {
            panic!("no thread")
        };
        let cwd = dir.path().display().to_string();
        let opened = call(cx, &app, Command::Host(HostCommand::AttachTerminal { thread, cwd: cwd.clone(), cols: 90, rows: 25, wake: true }));
        let Ok(Reply::Host(HostReply::Terminal { session, .. })) = opened else { panic!("{opened:?}") };
        let term = session.term;
        call(cx, &app, Command::Host(HostCommand::TerminalReady { term })).unwrap();
        call(cx, &app, Command::TerminalInput { term, data: b"echo orbit-owner\r".to_vec() }).unwrap();
        until(cx, "the owner's output", |cx| written(cx, &app, term).contains("orbit-owner\r\n"));

        // This device may only watch.
        app.update(cx, |app, _| app.set_read_only_for_test(true));
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                let panel = cx.new(|cx| TerminalPanel::new(app.clone(), thread, cwd.clone(), cx));
                cx.new(|_| Host { panel })
            })
            .unwrap()
        });
        let panel = window.update(cx, |host, _, _| host.panel.clone()).unwrap();
        window.update(cx, |_, window, cx| panel.update(cx, |p, cx| { p.set_open(true, cx); p.focus(window, cx) })).unwrap();
        until(cx, "the owner's terminal watched", |cx| {
            panel.read_with(cx, |p, cx| p.active_pane().is_some_and(|pane| pane.read(cx).term == Some(term)))
        });
        let pane = panel.read_with(cx, |p, _| p.active_pane().cloned().unwrap());
        let view = pane.read_with(cx, |p, _| p.view.clone());
        assert!(view.read_with(cx, |v, _| v.is_read_only()));
        until(cx, "the scrollback drawn", |cx| {
            let _ = cx.update_window(window.into(), |_, window, _| window.refresh());
            view.read_with(cx, |v, _| v.visible_text().contains("orbit-owner"))
        });

        // No new shells, no splits.
        window
            .update(cx, |_, window, cx| {
                panel.update(cx, |p, cx| {
                    p.new_terminal(&NewTerminal, window, cx);
                    p.run(&SplitRight, window, cx);
                })
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(panel.read_with(cx, |p, _| p.pane_count()), 1);

        // Typing and pasting reach nothing; the owner's size stays.
        window.update(cx, |_, _, cx| view.update(cx, |v, cx| v.paste_text("echo orbit-pasted\r", cx))).unwrap();
        window.update(cx, |_, _, cx| pane.update(cx, |pane, cx| pane.type_text("echo orbit-typed\r", cx))).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let text = written(cx, &app, term);
        assert!(!text.contains("orbit-pasted") && !text.contains("orbit-typed"), "{text}");
        let Ok(Reply::Host(HostReply::Terminals(list))) = call(cx, &app, Command::Host(HostCommand::Terminals)) else { panic!() };
        assert_eq!((list[0].cols, list[0].rows), (90, 25), "the observer's screen didn't resize it");

        // Closing stops watching; the terminal keeps running.
        window.update(cx, |_, window, cx| panel.update(cx, |p, cx| p.force_close_pane(pane.clone(), window, cx))).unwrap();
        cx.run_until_parked();
        let Ok(Reply::Host(HostReply::Terminals(list))) = call(cx, &app, Command::Host(HostCommand::Terminals)) else { panic!() };
        assert_eq!(list.iter().map(|s| s.term).collect::<Vec<_>>(), vec![term]);
        call(cx, &app, Command::CloseTerminal { term }).unwrap();
    }
}
