//! The right panel: one tab strip for everything shown beside a thread.
//! Its surfaces are the thread's details card, a linked thread (a side
//! chat, a fork, the parent, a thread the agent started), a subagent's
//! transcript, the files, the preview, the terminal dock, the changes, a
//! pull request (any address: the project's own, or another repository's
//! read through this machine's sign-in), the project's pull request list,
//! an issue, and a workflow run.
//!
//! * A pull request opens on the part its address points at: its changes
//!   on the Code tab, a comment scrolled to in the conversation. A row of
//!   the docked list opens its pull request in a tab of its own, and a
//!   "Workflow runs" row its run.
//!
//! * A surface opens once: opening it again shows its tab; Duplicate makes
//!   a second tab of it.
//! * A tab's menu (right-click, or its ⋯) renames it, duplicates it, opens
//!   it in the main view, and closes it, the others, the ones to its right
//!   or all.
//! * Mod+Alt+B hides the panel and brings it back; Mod+T (in the panel)
//!   opens a new tab from a menu, Mod+W closes the tab shown.
//! * The files, the preview and the dock keep their own state: closing
//!   their tab closes them, and opening the files or the preview (their own
//!   keys) adds their tab. The terminal stays in its drawer under the
//!   thread unless its tab is opened from the + menu.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::{ThreadView, ThreadViewEvent};
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

gpui_kit::actions!(
    thread,
    [
        /// Opens a new tab in the right panel, from a menu of surfaces.
        NewRightTab,
        /// Closes the right panel's tab shown.
        CloseRightTab,
        /// Opens or closes the thread details card in the right panel.
        ToggleThreadDetails,
    ]
);

/// The right panel's key context.
pub const KEY_CONTEXT: &str = "RightPanel";

/// What a tab of the right panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Surface {
    Details,
    /// The thread's subagents and background commands.
    Tasks,
    /// Another thread: a side chat, a fork, the parent, a thread the agent
    /// started.
    Thread(ThreadId),
    /// The transcript of the subagent a task call started.
    Subagent(ItemId),
    Files,
    Browser,
    Terminal,
    Changes,
    /// A pull request, by its address (without the part it points at).
    PullRequest(String),
    /// The project's pull requests.
    PullRequests,
    Issue(String),
    WorkflowRun(WorkflowRunId),
}

impl Surface {
    fn icon(&self) -> Icon {
        Icon::new(match self {
            Surface::Details => Lucide::Info,
            Surface::Tasks => Lucide::ListTodo,
            Surface::Thread(_) => Lucide::MessagesSquare,
            Surface::Subagent(_) => Lucide::Bot,
            Surface::Files => Lucide::FolderTree,
            Surface::Browser => Lucide::AppWindow,
            Surface::Terminal => Lucide::SquareTerminal,
            Surface::Changes => Lucide::FileDiff,
            Surface::PullRequest(_) | Surface::PullRequests => Lucide::GitPullRequest,
            Surface::Issue(_) => Lucide::CircleDot,
            Surface::WorkflowRun(_) => Lucide::ListChecks,
        })
    }

    /// Whether it can also be shown in place of the thread.
    fn has_main_view(&self) -> bool {
        !matches!(self, Surface::Details | Surface::Tasks | Surface::Files | Surface::Terminal)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub key: u64,
    pub surface: Surface,
    /// A name the user gave it.
    pub name: Option<String>,
}

/// The tabs and which one shows. Pure state, so its rules are tested
/// without a window.
#[derive(Clone, Debug, Default)]
pub struct Tabs {
    tabs: Vec<Tab>,
    active: Option<u64>,
    /// The panel is hidden (its tabs are kept).
    pub hidden: bool,
    next: u64,
}

impl Tabs {
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active(&self) -> Option<&Tab> {
        self.active.and_then(|k| self.tabs.iter().find(|t| t.key == k))
    }

    pub fn is_active(&self, surface: &Surface) -> bool {
        self.active().is_some_and(|t| t.surface == *surface)
    }

    /// The panel shows a tab now.
    pub fn shown(&self) -> bool {
        !self.hidden && self.active.is_some()
    }

    /// `surface` is shown now.
    pub fn showing(&self, surface: &Surface) -> bool {
        !self.hidden && self.is_active(surface)
    }

    pub fn has(&self, surface: &Surface) -> bool {
        self.tabs.iter().any(|t| t.surface == *surface)
    }

    /// Shows `surface`: its tab when it has one, else a new tab after the
    /// one shown. The panel unhides.
    pub fn open(&mut self, surface: Surface) -> u64 {
        self.hidden = false;
        if let Some(tab) = self.tabs.iter().find(|t| t.surface == surface) {
            self.active = Some(tab.key);
            return tab.key;
        }
        self.add(surface, None)
    }

    fn add(&mut self, surface: Surface, name: Option<String>) -> u64 {
        self.next += 1;
        let key = self.next;
        let at = self.active.and_then(|k| self.tabs.iter().position(|t| t.key == k)).map_or(self.tabs.len(), |ix| ix + 1);
        self.tabs.insert(at, Tab { key, surface, name });
        self.active = Some(key);
        key
    }

    pub fn activate(&mut self, key: u64) {
        if self.tabs.iter().any(|t| t.key == key) {
            self.active = Some(key);
            self.hidden = false;
        }
    }

    /// Closes tab `key`; the next tab (else the previous) shows. Returns
    /// the surfaces no tab shows any more.
    pub fn close(&mut self, key: u64) -> Vec<Surface> {
        self.close_where(|t| t.key == key)
    }

    pub fn close_others(&mut self, key: u64) -> Vec<Surface> {
        self.close_where(|t| t.key != key)
    }

    pub fn close_right(&mut self, key: u64) -> Vec<Surface> {
        let Some(at) = self.tabs.iter().position(|t| t.key == key) else { return Vec::new() };
        let right: Vec<u64> = self.tabs[at + 1..].iter().map(|t| t.key).collect();
        self.close_where(|t| right.contains(&t.key))
    }

    pub fn close_all(&mut self) -> Vec<Surface> {
        self.close_where(|_| true)
    }

    /// Closes every tab of `surface` (its panel closed by itself).
    pub fn close_surface(&mut self, surface: &Surface) -> Vec<Surface> {
        self.close_where(|t| t.surface == *surface)
    }

    fn close_where(&mut self, closes: impl Fn(&Tab) -> bool) -> Vec<Surface> {
        let active_at = self.active.and_then(|k| self.tabs.iter().position(|t| t.key == k));
        let mut gone: Vec<Surface> = Vec::new();
        let mut kept = Vec::with_capacity(self.tabs.len());
        let mut kept_before_active = 0;
        for (ix, tab) in std::mem::take(&mut self.tabs).into_iter().enumerate() {
            if closes(&tab) {
                gone.push(tab.surface);
            } else {
                if active_at.is_some_and(|a| ix < a) {
                    kept_before_active += 1;
                }
                kept.push(tab);
            }
        }
        self.tabs = kept;
        if !self.active.is_some_and(|k| self.tabs.iter().any(|t| t.key == k)) {
            // The tab that took the closed one's place, else the one before.
            self.active = self.tabs.get(kept_before_active).or_else(|| self.tabs.last()).map(|t| t.key);
        }
        gone.retain(|s| !self.has(s));
        gone.dedup();
        gone
    }

    /// A second tab of `key`'s surface, shown.
    pub fn duplicate(&mut self, key: u64) -> Option<u64> {
        let tab = self.tabs.iter().find(|t| t.key == key)?.clone();
        self.active = Some(key);
        Some(self.add(tab.surface, tab.name.map(|n| format!("{n} (copy)"))))
    }

    pub fn rename(&mut self, key: u64, name: &str) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.key == key) {
            tab.name = Some(name.trim().to_owned()).filter(|n| !n.is_empty());
        }
    }

    /// Hides the panel, or shows it again; a panel without tabs opens the
    /// details card.
    pub fn toggle(&mut self) {
        if self.tabs.is_empty() {
            self.open(Surface::Details);
        } else {
            self.hidden = !self.hidden;
        }
    }
}

/// The views behind the pull request, list, issue and workflow run tabs,
/// by surface (a duplicated tab shares its view).
#[derive(Default)]
pub struct Docks {
    forge: Vec<(Surface, Entity<crate::forge::ForgeView>, Subscription)>,
    runs: Vec<(WorkflowRunId, Entity<crate::workflows::WorkflowsView>)>,
}

impl Docks {
    /// Lets go of the views no tab shows any more.
    fn drop_gone(&mut self, gone: &[Surface]) {
        self.forge.retain(|(s, ..)| !gone.contains(s));
        self.runs.retain(|(id, _)| !gone.contains(&Surface::WorkflowRun(*id)));
    }
}

impl ThreadView {
    /// Opens the pull request `link` names beside the thread, on the part
    /// it points at (a link clicked in a reply, a chip under one).
    pub(crate) fn open_pull_request_beside(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        let surface = Surface::PullRequest(crate::forge::item_address(link));
        match self.docks.forge.iter().find(|(s, ..)| *s == surface).map(|(_, view, _)| view.clone()) {
            Some(view) => view.update(cx, |view, cx| view.reveal_at(link, cx)),
            None => {
                self.forge_dock(&surface, Some(link), window, cx);
            }
        }
        self.open_surface(surface, window, cx);
    }

    /// The view behind a pull request, list or issue tab, made the first
    /// time it shows; `link` is the address it opens on (the tab's own
    /// address when `None`).
    fn forge_dock(&mut self, surface: &Surface, link: Option<&str>, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<crate::forge::ForgeView>> {
        use crate::forge::{DockEvent, Docked, ForgeView};
        if let Some((_, view, _)) = self.docks.forge.iter().find(|(s, ..)| s == surface) {
            return Some(view.clone());
        }
        let (docked, url) = match surface {
            Surface::PullRequest(url) => {
                let url = link.unwrap_or(url).to_owned();
                (Docked::PullRequest { number: crate::forge::docked_pull_request(&url)? }, url)
            }
            Surface::PullRequests => (Docked::PullRequests, String::new()),
            Surface::Issue(url) => {
                let key = self.thread(cx).and_then(|t| t.links.iter().find(|l| l.url == *url)).map(|l| l.key.clone()).unwrap_or_default();
                let (tracker, key) = crate::forge::docked_issue(url, &key)?;
                (Docked::Issue { tracker, key }, url.clone())
            }
            _ => return None,
        };
        let project = self.thread(cx).and_then(|t| t.project);
        let (app, workspace) = (self.app.clone(), self.workspace.clone());
        let view = cx.new(|cx| ForgeView::docked(app, workspace, project, docked, &url, window, cx));
        let events = cx.subscribe_in(&view, window, |this, _, event: &DockEvent, window, cx| match event {
            DockEvent::OpenPullRequest(url) => this.open_pull_request_beside(url, window, cx),
            DockEvent::OpenWorkflowRun(run) => this.open_surface(Surface::WorkflowRun(*run), window, cx),
        });
        self.docks.forge.push((surface.clone(), view.clone(), events));
        Some(view)
    }

    /// The view behind a workflow run tab, made the first time it shows.
    fn run_dock(&mut self, run: WorkflowRunId, window: &mut Window, cx: &mut Context<Self>) -> Entity<crate::workflows::WorkflowsView> {
        if let Some((_, view)) = self.docks.runs.iter().find(|(id, _)| *id == run) {
            return view.clone();
        }
        let (app, workspace) = (self.app.clone(), self.workspace.clone());
        let view = cx.new(|cx| crate::workflows::WorkflowsView::docked(app, workspace, run, window, cx));
        self.docks.runs.push((run, view.clone()));
        view
    }

    /// Shows `surface` in the right panel, starting what it needs.
    pub(crate) fn open_surface(&mut self, surface: Surface, window: &mut Window, cx: &mut Context<Self>) {
        match &surface {
            Surface::Files if !self.panels.files.read(cx).is_open() => {
                self.panels.files.update(cx, |f, cx| f.set_open(true, window, cx));
            }
            Surface::Browser if !self.browser_open => self.set_browser_open(true, window, cx),
            Surface::Terminal if !self.terminal_open(cx) => self.toggle_terminal(window, cx),
            Surface::Thread(id) => self.side.update(cx, |side, cx| side.show_thread(*id, window, cx)),
            _ => {}
        }
        self.right.open(surface);
        self.sync_browser_visibility(cx);
        cx.notify();
    }

    /// Ends what closed tabs showed.
    pub(super) fn closed_surfaces(&mut self, gone: Vec<Surface>, window: &mut Window, cx: &mut Context<Self>) {
        self.docks.drop_gone(&gone);
        for surface in gone {
            match surface {
                Surface::Files => self.panels.files.update(cx, |f, cx| f.set_open(false, window, cx)),
                Surface::Browser => self.set_browser_open(false, window, cx),
                Surface::Terminal => self.hide_terminal(window, cx),
                Surface::Thread(id) => self.side.update(cx, |side, cx| side.let_go(id, cx)),
                _ => {}
            }
        }
        self.show_active(window, cx);
        self.sync_browser_visibility(cx);
        cx.notify();
    }

    /// Brings the shown tab's surface up to date (a side panel shows one
    /// thread at a time).
    fn show_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Surface::Thread(id)) = self.right.active().map(|t| t.surface.clone()) {
            self.side.update(cx, |side, cx| side.show_thread(id, window, cx));
        }
    }

    pub(crate) fn activate_tab(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.right.activate(key);
        self.show_active(window, cx);
        self.sync_browser_visibility(cx);
        cx.notify();
    }

    pub(crate) fn close_tab(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let gone = self.right.close(key);
        self.closed_surfaces(gone, window, cx);
    }

    /// Mod+Alt+B: hides the panel or shows it again.
    pub(super) fn toggle_right_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.right.toggle();
        if self.right.hidden {
            super::Composer::focus(&self.composer.clone(), window, cx);
        } else {
            self.show_active(window, cx);
        }
        self.sync_browser_visibility(cx);
        cx.notify();
    }

    pub(super) fn toggle_details(&mut self, _: &ToggleThreadDetails, window: &mut Window, cx: &mut Context<Self>) {
        if self.right.showing(&Surface::Details) {
            let gone = self.right.close_surface(&Surface::Details);
            self.closed_surfaces(gone, window, cx);
        } else {
            self.open_surface(Surface::Details, window, cx);
        }
    }

    pub(super) fn close_right_tab(&mut self, _: &CloseRightTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.right.active().filter(|_| !self.right.hidden).map(|t| t.key) {
            self.close_tab(key, window, cx);
        }
    }

    /// Mod+T in the panel: the + menu's surfaces, from the keyboard.
    pub(super) fn new_right_tab(&mut self, _: &NewRightTab, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.new_tab_items(cx);
        let view = cx.weak_entity();
        crate::ui::open_dialog(window, cx, move |dialog, _, _| {
            dialog.title("New tab").w(px(360.)).child(v_flex().gap_1().children(items.iter().enumerate().map(|(ix, (label, surface))| {
                let (view, surface) = (view.clone(), surface.clone());
                Button::new(("new-tab-item", ix)).ghost().w_full().justify_start().icon(surface.icon()).label(label.clone()).on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let surface = surface.clone();
                    let _ = view.update(cx, |this, cx| this.open_surface(surface, window, cx));
                })
            })))
        });
    }

    /// Adds tabs for panels that opened by themselves (the files' and
    /// preview's own keys, a side chat starting) and drops tabs of panels
    /// that closed by themselves.
    pub(super) fn sync_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files = self.panels.files.read(cx).is_open();
        let terminal = self.terminal_open(cx);
        let side = self.side.read(cx).shown();
        let mut gone = Vec::new();
        for (open, surface) in [(files, Surface::Files), (self.browser_open, Surface::Browser), (terminal, Surface::Terminal)] {
            let had = self.seen_open.contains(&surface);
            if open && !had {
                // The terminal opens in its drawer under the thread; it
                // moves here only when its tab is chosen.
                if surface != Surface::Terminal {
                    self.right.open(surface.clone());
                }
                self.seen_open.push(surface);
            } else if !open && had {
                self.seen_open.retain(|s| *s != surface);
                gone.extend(self.right.close_surface(&surface));
            }
        }
        if let Some(id) = side
            && !self.right.has(&Surface::Thread(id))
        {
            self.right.open(Surface::Thread(id));
        }
        // A thread tab whose thread was deleted.
        let threads = &self.app.read(cx).state().threads;
        let missing: Vec<Surface> =
            self.right.tabs().iter().filter_map(|t| match t.surface { Surface::Thread(id) if !threads.contains_key(&id) => Some(t.surface.clone()), _ => None }).collect();
        for surface in missing {
            self.right.close_surface(&surface);
        }
        if !gone.is_empty() {
            self.show_active(window, cx);
        }
    }

    fn tab_label(&self, tab: &Tab, cx: &App) -> String {
        if let Some(name) = &tab.name {
            return name.clone();
        }
        let state = self.app.read(cx).state();
        let link_title = |url: &str| {
            self.thread(cx)
                .and_then(|t| t.links.iter().find(|l| l.url == url))
                .map(|l| if l.title.is_empty() { l.key.clone() } else { format!("{} {}", l.key, l.title) })
                .or_else(|| crate::forge::docked_pull_request(url).map(|n| format!("{}{n}", if url.contains("/-/merge_requests/") { "!" } else { "#" })))
                .unwrap_or_else(|| url.rsplit('/').next().unwrap_or(url).to_owned())
        };
        match &tab.surface {
            Surface::Details => "Details".into(),
            Surface::Tasks => "Tasks".into(),
            Surface::Thread(id) => match state.threads.get(id) {
                Some(t) if t.side && t.title.trim().is_empty() => "Side chat".into(),
                Some(t) => super::display_title(t).to_owned(),
                None => "Thread".into(),
            },
            Surface::Subagent(item) => self.subagent_title(*item, cx),
            Surface::Files => "Files".into(),
            Surface::Browser => self.browser.as_ref().and_then(|b| b.read(cx).url(cx).map(|u| u.host_str().unwrap_or("Preview").to_owned())).unwrap_or_else(|| "Preview".into()),
            Surface::Terminal => "Terminal".into(),
            Surface::Changes => "Changes".into(),
            Surface::PullRequest(url) | Surface::Issue(url) => link_title(url),
            Surface::PullRequests => "Pull requests".into(),
            Surface::WorkflowRun(id) => state.workflow_run(*id).map(|r| r.title.clone()).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "Workflow run".into()),
        }
    }

    /// The surfaces the + menu offers: those not open yet first.
    fn new_tab_items(&self, cx: &App) -> Vec<(String, Surface)> {
        let mut out = vec![
            ("Details".to_owned(), Surface::Details),
            ("Tasks".to_owned(), Surface::Tasks),
            ("Files".to_owned(), Surface::Files),
            ("Preview".to_owned(), Surface::Browser),
            ("Terminal".to_owned(), Surface::Terminal),
            ("Changes".to_owned(), Surface::Changes),
        ];
        if let Some(thread) = self.thread(cx) {
            if thread.project.is_some() {
                out.push(("Pull requests".to_owned(), Surface::PullRequests));
            }
            for link in &thread.links {
                let label = if link.title.is_empty() { link.key.clone() } else { format!("{} {}", link.key, link.title) };
                out.push((label, if link.kind == LinkKind::Issue { Surface::Issue(link.url.clone()) } else { Surface::PullRequest(link.url.clone()) }));
            }
            let links: Vec<String> = thread.links.iter().map(|l| l.url.clone()).collect();
            let state = self.app.read(cx).state();
            for run in crate::workflows::runs_for_thread(&state.workflow_runs, self.id, &links).into_iter().take(8) {
                let title = if run.title.trim().is_empty() { run.workflow.clone() } else { run.title.clone() };
                out.push((format!("Run: {title}"), Surface::WorkflowRun(run.id)));
            }
        }
        for (title, id) in super::linked::related(self, cx).into_iter().map(|r| (r.label, r.thread)) {
            out.push((title, Surface::Thread(id)));
        }
        out
    }

    /// Shows a tab's surface in place of the thread.
    fn open_in_main(&mut self, surface: &Surface, window: &mut Window, cx: &mut Context<Self>) {
        match surface {
            Surface::Thread(id) => cx.emit(ThreadViewEvent::Open(*id)),
            Surface::Subagent(item) => {
                let item = *item;
                let target = crate::prefs::get(cx).side_thread_target;
                crate::prefs::update(cx, |p| p.side_thread_target = super::view_prefs::SideThreadTarget::MainView);
                self.open_subagent(item, window, cx);
                crate::prefs::update(cx, |p| p.side_thread_target = target);
            }
            Surface::Changes => {
                let (app, id) = (self.app.clone(), self.id);
                crate::review::open_at(app, id, None, window, cx);
            }
            Surface::Browser => {
                if let Some(url) = self.browser.as_ref().and_then(|b| b.read(cx).url(cx).cloned()) {
                    cx.open_url(url.as_str());
                }
            }
            Surface::PullRequest(url) => {
                let number = self.thread(cx).and_then(|t| t.links.iter().find(|l| l.url == *url)).and_then(|l| l.key.trim_start_matches(['#', '!']).parse().ok());
                let project = self.thread(cx).and_then(|t| t.project);
                match (number, self.workspace.upgrade()) {
                    (Some(number), Some(workspace)) => workspace.update(cx, |w, cx| w.open_pull_request(project, number, window, cx)),
                    _ => cx.open_url(url),
                }
            }
            Surface::Issue(url) => cx.open_url(url),
            Surface::PullRequests => {
                let project = self.thread(cx).and_then(|t| t.project);
                if let Some(workspace) = self.workspace.upgrade() {
                    workspace.update(cx, |w, cx| w.open_pull_requests(project, window, cx));
                }
            }
            Surface::WorkflowRun(run) => {
                let run = *run;
                if let Some(workspace) = self.workspace.upgrade() {
                    workspace.update(cx, |w, cx| w.open_workflow_run(run, window, cx));
                }
            }
            Surface::Details | Surface::Tasks | Surface::Files | Surface::Terminal => {}
        }
    }

    fn rename_tab(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.right.tabs().iter().find(|t| t.key == key).map(|t| self.tab_label(t, cx)).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let view = cx.weak_entity();
        let save = {
            let (view, input) = (view.clone(), input.clone());
            move |window: &mut Window, cx: &mut App| {
                let name = input.read(cx).value().to_string();
                let _ = view.update(cx, |this, cx| {
                    this.right.rename(key, &name);
                    cx.notify();
                });
                window.close_dialog(cx);
            }
        };
        let subscription = {
            let save = save.clone();
            window.subscribe(&input, cx, move |_, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    save(window, cx);
                }
            })
        };
        let focus = input.read(cx).focus_handle(cx);
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
        crate::ui::open_dialog(window, cx, move |dialog, _, _| {
            let _keep = &subscription;
            let save = save.clone();
            dialog.title("Rename tab").w(px(360.)).child(Input::new(&input)).footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("rename-tab-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("rename-tab-save").primary().label("Rename").on_click(move |_, window, cx| save(window, cx))),
            )
        });
    }

    fn tab_menu(menu: PopupMenu, view: WeakEntity<ThreadView>, key: u64, surface: Surface) -> PopupMenu {
        let act = |f: fn(&mut ThreadView, u64, &mut Window, &mut Context<ThreadView>)| {
            let view = view.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |this, cx| f(this, key, window, cx));
            }
        };
        let main = surface.has_main_view().then(|| {
            PopupMenuItem::new("Open in main view").icon(Lucide::Maximize2).on_click(act(|this, key, window, cx| {
                if let Some(surface) = this.right.tabs().iter().find(|t| t.key == key).map(|t| t.surface.clone()) {
                    this.open_in_main(&surface, window, cx);
                }
            }))
        });
        menu.item(PopupMenuItem::new("Rename…").icon(Lucide::Pencil).on_click(act(|this, key, window, cx| this.rename_tab(key, window, cx))))
            .item(PopupMenuItem::new("Duplicate").icon(Lucide::Copy).on_click(act(|this, key, window, cx| {
                this.right.duplicate(key);
                this.show_active(window, cx);
                cx.notify();
            })))
            .when_some(main, |menu, item| menu.item(item))
            .separator()
            .item(PopupMenuItem::new("Close").on_click(act(|this, key, window, cx| this.close_tab(key, window, cx))))
            .item(PopupMenuItem::new("Close others").on_click(act(|this, key, window, cx| {
                let gone = this.right.close_others(key);
                this.closed_surfaces(gone, window, cx);
            })))
            .item(PopupMenuItem::new("Close to the right").on_click(act(|this, key, window, cx| {
                let gone = this.right.close_right(key);
                this.closed_surfaces(gone, window, cx);
            })))
            .item(PopupMenuItem::new("Close all").on_click(act(|this, _, window, cx| {
                let gone = this.right.close_all();
                this.closed_surfaces(gone, window, cx);
            })))
    }

    fn render_tab_strip(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let view = cx.weak_entity();
        let active = self.right.active().map(|t| t.key);
        let tabs: Vec<(Tab, String)> = self.right.tabs().iter().map(|t| (t.clone(), self.tab_label(t, cx))).collect();
        let items = self.new_tab_items(cx);
        let strip = h_flex().id("right-tabs").flex_1().min_w_0().overflow_x_scroll().gap_0p5().children(tabs.into_iter().map(|(tab, label)| {
            let key = tab.key;
            let selected = active == Some(key);
            let (activate, close, menu_view) = (view.clone(), view.clone(), view.clone());
            let surface = tab.surface.clone();
            h_flex()
                .id(("right-tab", key))
                .group("right-tab")
                .flex_none()
                .max_w(rems(14.))
                .h_7()
                .pl_2()
                .pr_0p5()
                .gap_1()
                .rounded(theme.radius)
                .text_xs()
                .cursor_pointer()
                .when(selected, |el| el.bg(theme.muted).text_color(theme.foreground))
                .when(!selected, |el| el.text_color(theme.muted_foreground).hover(|s| s.bg(theme.muted.opacity(0.5))))
                .on_click(move |_, window, cx| {
                    let _ = activate.update(cx, |this, cx| this.activate_tab(key, window, cx));
                })
                .on_mouse_up(MouseButton::Middle, move |_, window, cx| {
                    let _ = close.update(cx, |this, cx| this.close_tab(key, window, cx));
                })
                .context_menu(move |menu, _, _| Self::tab_menu(menu, menu_view.clone(), key, surface.clone()))
                .child(tab.surface.icon().xsmall())
                .child(div().min_w_0().truncate().child(label))
                .child({
                    let close = view.clone();
                    Button::new(("right-tab-close", key)).ghost().xsmall().icon(IconName::Close).named_tooltip("Close tab").on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = close.update(cx, |this, cx| this.close_tab(key, window, cx));
                    })
                })
        }));
        let new_tab = {
            let view = view.clone();
            Button::new("right-tab-new").ghost().xsmall().icon(IconName::Plus).named_tooltip("New tab").dropdown_menu(move |menu, _, _| {
                let mut menu = menu;
                for (label, surface) in &items {
                    let (view, surface) = (view.clone(), surface.clone());
                    menu = menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, window, cx| {
                        let surface = surface.clone();
                        let _ = view.update(cx, |this, cx| this.open_surface(surface, window, cx));
                    }));
                }
                menu
            })
        };
        let hide = {
            let view = view.clone();
            Button::new("right-panel-hide").ghost().xsmall().icon(Lucide::PanelRight).named_tooltip("Hide the panel (Mod+Alt+B)").on_click(move |_, window, cx| {
                let _ = view.update(cx, |this, cx| this.toggle_right_panel(window, cx));
            })
        };
        h_flex()
            .flex_none()
            .h_9()
            .px_1()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(strip)
            .child(new_tab)
            .child(hide)
            .into_any_element()
    }

    fn render_surface(&mut self, surface: &Surface, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let padded = |el: AnyElement| div().id("right-surface").size_full().overflow_y_scroll().p_3().child(el).into_any_element();
        match surface {
            Surface::Details => padded(super::details::render(self, window, cx)),
            Surface::Tasks => padded(self.render_tasks(window, cx)),
            Surface::Thread(_) => self.side.clone().into_any_element(),
            Surface::Subagent(item) => {
                let item = *item;
                padded(self.subagent_transcript(item, window, cx))
            }
            Surface::Files => self.panels.files.clone().into_any_element(),
            Surface::Browser => match &self.browser {
                Some(browser) => browser.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Surface::Terminal => self.panels.dock.clone().into_any_element(),
            Surface::Changes => padded(super::details::changes(self, cx)),
            Surface::PullRequest(_) | Surface::Issue(_) | Surface::PullRequests if let Some(view) = self.forge_dock(surface, None, window, cx) => {
                view.into_any_element()
            }
            Surface::WorkflowRun(run) => self.run_dock(*run, window, cx).into_any_element(),
            Surface::PullRequests => div().into_any_element(),
            Surface::PullRequest(url) | Surface::Issue(url) => {
                // An address Orbit can't read: what it is, and where it opens.
                let link = self.thread(cx).and_then(|t| t.links.iter().find(|l| l.url == *url)).cloned();
                let (view, url_owned, surface) = (cx.weak_entity(), url.clone(), surface.clone());
                padded(
                    v_flex()
                        .gap_2()
                        .child(div().text_xs().text_color(theme.muted_foreground).child(if matches!(surface, Surface::Issue(_)) { "Issue" } else { "Pull request" }))
                        .child(div().text_base().font_weight(FontWeight::MEDIUM).child(link.as_ref().map(|l| format!("{} {}", l.key, l.title)).unwrap_or_else(|| url.clone())))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(url.clone()))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(Button::new("link-main").small().outline().icon(Lucide::Maximize2).label("Open in main view").on_click(move |_, window, cx| {
                                    let surface = surface.clone();
                                    let _ = view.update(cx, |this, cx| this.open_in_main(&surface, window, cx));
                                }))
                                .child(Button::new("link-host").small().ghost().icon(Lucide::ExternalLink).label("Open on its host").on_click(move |_, _, cx| cx.open_url(&url_owned))),
                        )
                        .into_any_element(),
                )
            }
        }
    }

    /// The thread's main column, with the right panel beside it when it
    /// shows a tab.
    pub(super) fn render_right(&mut self, main: AnyElement, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.right.shown() {
            return main;
        }
        let Some(surface) = self.right.active().map(|t| t.surface.clone()) else { return main };
        let theme = cx.theme().clone();
        let strip = self.render_tab_strip(cx);
        let content = self.render_surface(&surface, window, cx);
        // The preview starts at Settings › Chat › Preview width; the rest
        // at a reading width.
        let settings = crate::settings::get(cx);
        let width = match (&surface, settings.chat.preview_width.rems(settings.appearance.chat_width)) {
            (Surface::Browser, Some(rems)) => (window.rem_size() * rems).clamp(px(320.), px(1600.)),
            (Surface::Browser, None) => px(1100.),
            (Surface::Files, _) if self.panels.files.read(cx).has_viewer() => px(760.),
            (Surface::PullRequest(_) | Surface::Issue(_) | Surface::WorkflowRun(_), _) => px(640.),
            _ => px(420.),
        };
        let column = v_flex()
            .size_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.right_focus)
            .on_action(cx.listener(Self::close_right_tab))
            .on_action(cx.listener(Self::new_right_tab))
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(strip)
            .child(div().flex_1().min_h_0().child(content));
        h_resizable("thread-right-split")
            .with_state(&self.right_split)
            .child(resizable_panel().size_range(px(360.)..Pixels::MAX).child(main))
            .child(resizable_panel().size(width).size_range(px(260.)..px(1600.)).child(column))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Surface, Tabs};
    use crate::forge::item_address as pull_request_key;

    #[test]
    fn every_link_to_a_pull_request_shows_one_tab() {
        let pr = "https://github.com/acme/widgets/pull/42";
        for link in [pr.to_owned(), format!("{pr}/files#diff-1"), format!("{pr}#issuecomment-7"), format!("{pr}/")] {
            assert_eq!(pull_request_key(&link), pr, "{link}");
        }
        assert_eq!(pull_request_key("https://gitlab.com/g/app/-/merge_requests/7/diffs#note_3"), "https://gitlab.com/g/app/-/merge_requests/7");
        assert_eq!(pull_request_key("https://codeberg.org/o/r/pulls/4/files"), "https://codeberg.org/o/r/pulls/4", "Forgejo, up to the number");
        let mut tabs = Tabs::default();
        let first = tabs.open(Surface::PullRequest(pull_request_key(&format!("{pr}#issuecomment-7"))));
        assert_eq!(tabs.open(Surface::PullRequest(pull_request_key(&format!("{pr}/files")))), first, "the same tab, shown again");
        tabs.open(Surface::PullRequests);
        tabs.open(Surface::WorkflowRun(orbit_proto::WorkflowRunId::new()));
        assert_eq!(tabs.tabs().len(), 3);
        assert_eq!(tabs.close_all().len(), 3, "each one's view is let go");
    }

    fn surfaces(tabs: &Tabs) -> Vec<Surface> {
        tabs.tabs().iter().map(|t| t.surface.clone()).collect()
    }

    #[test]
    fn a_surface_opens_once_after_the_tab_shown() {
        let mut tabs = Tabs::default();
        let details = tabs.open(Surface::Details);
        tabs.open(Surface::Files);
        tabs.activate(details);
        tabs.open(Surface::Browser);
        assert_eq!(surfaces(&tabs), [Surface::Details, Surface::Browser, Surface::Files], "after the one shown");
        let again = tabs.open(Surface::Files);
        assert_eq!(tabs.tabs().len(), 3);
        assert_eq!(tabs.active().unwrap().key, again);
        let copy = tabs.duplicate(again).unwrap();
        assert_eq!(tabs.tabs().len(), 4);
        assert_eq!(tabs.active().unwrap().key, copy);
    }

    #[test]
    fn closing_shows_a_neighbour_and_names_what_no_tab_shows() {
        let mut tabs = Tabs::default();
        let a = tabs.open(Surface::Details);
        let b = tabs.open(Surface::Files);
        let c = tabs.open(Surface::Changes);
        tabs.activate(b);
        assert_eq!(tabs.close(b), [Surface::Files]);
        assert_eq!(tabs.active().unwrap().key, c, "the next tab");
        let copy = tabs.duplicate(c).unwrap();
        assert!(tabs.close(copy).is_empty(), "the other copy still shows the changes");
        assert_eq!(tabs.close_right(a), [Surface::Changes]);
        assert_eq!(tabs.tabs().len(), 1);
        tabs.open(Surface::Browser);
        assert_eq!(tabs.close_others(a), [Surface::Browser]);
        assert_eq!(tabs.close_all(), [Surface::Details]);
        assert!(!tabs.shown());
    }

    #[test]
    fn the_panel_hides_and_comes_back_with_its_tabs() {
        let mut tabs = Tabs::default();
        tabs.toggle();
        assert!(tabs.showing(&Surface::Details), "an empty panel opens the details");
        tabs.open(Surface::Files);
        tabs.toggle();
        assert!(!tabs.shown());
        assert_eq!(tabs.tabs().len(), 2, "hidden, not closed");
        tabs.toggle();
        assert!(tabs.showing(&Surface::Files));
        tabs.rename(tabs.active().unwrap().key, "  Tree ");
        assert_eq!(tabs.active().unwrap().name.as_deref(), Some("Tree"));
    }
}
