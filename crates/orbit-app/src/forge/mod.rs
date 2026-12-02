//! Pull requests and issues: the project's host and the user's trackers in
//! one place, next to the threads that work on them.
//!
//! A master–detail page. The list on the leading side (pull requests by
//! filter, or issues by tracker and search) stays scannable; the detail
//! takes the rest: checks with their durations, the description, reviews
//! and comments as Markdown, and the actions that move the work on (merge,
//! auto-merge, check out into a thread, fix failing checks, start a thread
//! from an issue).
//!
//! Data comes from the engine's forge cache: switching back to the page or
//! to the window asks for a refresh, which the engine turns into a request
//! only when its data is more than a few seconds old.

pub mod activity;
pub mod branches;
mod code;
mod detail;
mod glyph;
pub mod integrations;
mod issues;
mod link_thread;
pub mod links;
mod list;
mod media;
mod query;
pub mod ship_pill;
pub mod viewed;

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::shell::{Route, Workspace};
use crate::ui;

pub use ship_pill::{ShipAction, ShipPill};

/// Debug builds: `ORBIT_DEBUG_THREAD=git:<what>` opens a git surface of
/// the thread for screenshots: `commit`, `branches` or `links`, or runs
/// `pull` so the ship pill shows its progress.
pub fn debug_git(app: &Entity<AppState>, thread: ThreadId, what: &str, window: &mut Window, cx: &mut App) {
    if !cfg!(debug_assertions) {
        return;
    }
    match what {
        "commit" => crate::review::commit_changes(app.clone(), thread, std::rc::Rc::new(|_, _| {}), window, cx),
        "branches" => branches::open(app, thread, window, cx),
        "links" => links::open(app, thread, window, cx),
        "pull" => ship_pill::run_git(app, thread, GitCommand::Pull { thread }, window, cx),
        _ => {}
    }
}

gpui_kit::actions!(orbit_forge, [GoPullRequests, RefreshForge, SelectNextItem, SelectPreviousItem]);

/// Installs the integration settings model and the page's key bindings.
pub fn init(app: Entity<AppState>, cx: &mut App) {
    integrations::init(app, cx);
    cx.bind_keys([
        KeyBinding::new(crate::actions::platform("cmd-shift-g", "ctrl-shift-g"), GoPullRequests, None),
        KeyBinding::new("f5", RefreshForge, Some("Forge")),
        KeyBinding::new("down", SelectNextItem, Some("Forge")),
        KeyBinding::new("up", SelectPreviousItem, Some("Forge")),
    ]);
}

/// The pull request detail's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrTab {
    #[default]
    Overview,
    Code,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    PullRequests,
    Issues,
}

/// A value the page loads: the last good value stays on screen while a
/// refresh runs, and a failure keeps it too when there is one.
pub struct Slot<T> {
    pub value: Option<T>,
    pub loading: bool,
    pub error: Option<String>,
    /// Bumped per request; a reply for an older request is dropped.
    generation: u64,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self { value: None, loading: false, error: None, generation: 0 }
    }
}

impl<T> Slot<T> {
    fn begin(&mut self) -> u64 {
        self.loading = true;
        self.generation += 1;
        self.generation
    }

    fn clear(&mut self) {
        self.value = None;
        self.error = None;
        self.loading = false;
        self.generation += 1;
    }

    /// Applies a reply; false when it was for an older request.
    fn finish(&mut self, generation: u64, result: Result<T, String>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.loading = false;
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        true
    }
}

pub struct ForgeView {
    app: Entity<AppState>,
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    pub(crate) page: Page,
    pub(crate) project: Option<ProjectId>,
    pub(crate) info: Slot<ForgeInfo>,
    pub(crate) filter: PrFilter,
    /// The last "who is involved" choice, kept while another state shows.
    pub(crate) involvement: PrFilter,
    /// The client-side narrowing of the list.
    pub(crate) refine: list::Refine,
    /// The search above the pull request list, and what it parsed to.
    pub(crate) pr_query: Entity<InputState>,
    pub(crate) pr_search: query::PrQuery,
    /// A pull request address of this repository typed in the search: the
    /// list shows it alone and it stays selected.
    pub(crate) url_target: Option<u64>,
    /// Pull requests ticked for a change to all of them at once.
    pub(crate) checked: BTreeSet<u64>,
    pub(crate) prs: Slot<PullRequestList>,
    pub(crate) selected_pr: Option<u64>,
    pub(crate) pr: Slot<PullRequestDetail>,
    pub(crate) pr_tab: PrTab,
    /// The Code tab of the selected pull request, made when it opens.
    pub(crate) code: Option<Entity<code::PrCode>>,
    code_subscription: Option<Subscription>,
    /// Check logs shown under their rows, by [`check_key`].
    pub(crate) logs: HashMap<String, Slot<String>>,
    pub(crate) tracker: TrackerKind,
    pub(crate) query: Entity<InputState>,
    pub(crate) issues: Slot<IssueList>,
    pub(crate) selected_issue: Option<String>,
    pub(crate) issue: Slot<IssueDetail>,
    /// The issue page's "Link to thread" button, which focus returns to
    /// when its picker closes.
    pub(crate) link_trigger: FocusHandle,
    /// The action running now (`merge`, `checkout`…), for its spinner.
    pub(crate) busy: Option<&'static str>,
    pub(crate) method: MergeMethod,
    pub(crate) on_worktree: bool,
    pub(crate) split: Entity<ResizableState>,
    pub(crate) scroll: UniformListScrollHandle,
    search: Option<Task<()>>,
    /// The project picker once there are more projects than a menu shows
    /// well: a list with a search field, by the projects it was made for.
    project_select: Option<ProjectSelect>,
    _subscriptions: Vec<Subscription>,
}

/// More projects than this, and the picker gets a search field.
const PROJECT_SEARCH_THRESHOLD: usize = 8;

type ProjectSelectState = SelectState<SearchableVec<SharedString>>;

struct ProjectSelect {
    ids: Vec<ProjectId>,
    labels: Vec<SharedString>,
    state: Entity<ProjectSelectState>,
    _confirm: Subscription,
}

/// The picker's labels: a project's name, with its folder when another
/// project has the same name, so every label is one project.
fn project_labels(projects: &[(ProjectId, String, String)]) -> Vec<SharedString> {
    projects
        .iter()
        .map(|(_, name, path)| {
            let twins = projects.iter().filter(|(_, n, _)| n == name).count();
            if twins > 1 { SharedString::from(format!("{name} · {path}")) } else { SharedString::from(name.clone()) }
        })
        .collect()
}

impl ForgeView {
    pub fn new(app: Entity<AppState>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search issues"));
        crate::voice::register_field(crate::voice::Field::input(&query), cx);
        let pr_query = cx.new(|cx| InputState::new(window, cx).placeholder("Search, or label:bug author:@me is:draft"));
        crate::voice::register_field(crate::voice::Field::input(&pr_query), cx);
        let subscriptions = vec![
            cx.subscribe(&pr_query, |this, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    this.on_pr_query(cx);
                }
            }),
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => this.search_soon(cx),
                InputEvent::PressEnter { .. } => this.load_issues(true, cx),
                _ => {}
            }),
            // Back in the window: refresh what is on screen (the engine
            // serves seconds-old data without asking the host).
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && this.is_shown(cx) {
                    this.refresh(false, cx);
                }
            }),
            cx.observe(&app, |this, app, cx| {
                // The project may have been removed.
                if let Some(id) = this.project
                    && !app.read(cx).state().projects.iter().any(|p| p.id == id)
                {
                    this.project = None;
                    this.reset(cx);
                }
            }),
        ];
        let on_worktree = crate::settings::get(cx).workspace.worktree_by_default;
        // Debug builds: `ORBIT_DEBUG_FORGE` = `issues`, `pr:<number>`,
        // `code:<number>` (its Code tab), `log:<number>` (its first failing
        // check's log), `refine:<number>` (the list filtered to failing
        // checks) or `filter:<label>` opens that view, for visual checks.
        let debug = if cfg!(debug_assertions) { std::env::var("ORBIT_DEBUG_FORGE").unwrap_or_default() } else { String::new() };
        let (page, selected_pr, filter) = match debug.split_once(':') {
            Some(("pr" | "code" | "log" | "refine", n)) => (Page::PullRequests, n.parse().ok(), PrFilter::Open),
            Some(("filter", f)) => {
                (Page::PullRequests, None, PrFilter::EVERY.into_iter().find(|x| x.label().eq_ignore_ascii_case(f)).unwrap_or_default())
            }
            _ if debug == "issues" => (Page::Issues, None, PrFilter::Open),
            _ => (Page::PullRequests, None, PrFilter::Open),
        };
        let pr_tab = if debug.starts_with("code:") { PrTab::Code } else { PrTab::Overview };
        let refine = if debug.starts_with("refine:") {
            list::Refine { checks: Some(CheckState::Failed), ..Default::default() }
        } else {
            list::Refine::default()
        };
        Self {
            app,
            workspace,
            focus: cx.focus_handle(),
            page,
            project: None,
            info: Slot::default(),
            filter,
            involvement: if filter.open_only() { filter } else { PrFilter::Open },
            refine,
            pr_query,
            pr_search: query::PrQuery::default(),
            url_target: None,
            checked: BTreeSet::new(),
            prs: Slot::default(),
            selected_pr,
            pr: Slot::default(),
            pr_tab,
            code: None,
            code_subscription: None,
            logs: HashMap::new(),
            tracker: TrackerKind::GitHub,
            query,
            issues: Slot::default(),
            selected_issue: None,
            issue: Slot::default(),
            link_trigger: cx.focus_handle(),
            busy: None,
            method: MergeMethod::Squash,
            on_worktree,
            split: cx.new(|_| ResizableState::default()),
            scroll: UniformListScrollHandle::new(),
            search: None,
            project_select: None,
            _subscriptions: subscriptions,
        }
    }

    fn is_shown(&self, cx: &App) -> bool {
        self.workspace.upgrade().is_some_and(|w| *w.read(cx).route() == Route::Forge)
    }

    /// The page became visible: pick a project if none, and refresh.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            self.project = self.default_project(cx);
            self.on_worktree = crate::project::worktree_by_default(&self.app, self.project, cx);
        }
        self.focus.focus(window, cx);
        if self.info.value.is_none() && !self.info.loading {
            self.load_info(cx);
        } else {
            self.refresh(false, cx);
        }
    }

    /// The project of the most recently active thread, else the first one.
    fn default_project(&self, cx: &App) -> Option<ProjectId> {
        let state = self.app.read(cx).state();
        state
            .threads
            .values()
            .filter(|t| t.project.is_some())
            .max_by_key(|t| t.updated_ms)
            .and_then(|t| t.project)
            .or_else(|| state.projects.first().map(|p| p.id))
    }

    pub fn select_project(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if self.project != Some(project) {
            self.project = Some(project);
            // Issues start threads the way the project starts them.
            self.on_worktree = crate::project::worktree_by_default(&self.app, self.project, cx);
            self.reset(cx);
        }
    }

    /// Clears everything and loads the project's host from scratch.
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.info.clear();
        self.prs.clear();
        self.pr.clear();
        self.code = None;
        self.logs.clear();
        self.issues.clear();
        self.issue.clear();
        self.selected_pr = None;
        self.selected_issue = None;
        self.checked.clear();
        self.url_target = None;
        self.load_info(cx);
        cx.notify();
    }

    /// Refreshes what the page shows. `force` comes from the Refresh
    /// button: it also rechecks the sign-in state.
    pub fn refresh(&mut self, force: bool, cx: &mut Context<Self>) {
        if force || self.info.value.as_ref().is_none_or(|i| !matches!(i.auth, ForgeAuth::Ready { .. })) {
            self.load_info(cx);
            return;
        }
        match self.page {
            Page::PullRequests => {
                self.load_prs(true, cx);
                if self.selected_pr.is_some() {
                    self.load_pr(true, cx);
                }
            }
            Page::Issues => {
                self.load_issues(true, cx);
                if self.selected_issue.is_some() {
                    self.load_issue(true, cx);
                }
            }
        }
    }

    // ── Loading ──────────────────────────────────────────────────────────

    fn call(&self, command: ForgeCommand, cx: &mut Context<Self>) -> Task<Result<Reply, String>> {
        self.app.update(cx, |app, cx| app.call(Command::Forge(command), cx))
    }

    fn load_info(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project else { return };
        let generation = self.info.begin();
        let task = self.call(ForgeCommand::Info { project }, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|reply| match reply {
                Reply::Forge(ForgeReply::Info(info)) => Ok(*info),
                _ => Err("Unexpected reply.".into()),
            });
            let _ = this.update(cx, |this, cx| {
                if this.info.finish(generation, result) {
                    if let Some(info) = &this.info.value {
                        // Default to the project's own tracker.
                        if this.tracker.is_forge() {
                            this.tracker = match info.repo.as_ref().map(|r| r.kind) {
                                Some(ForgeKind::GitLab) => TrackerKind::GitLab,
                                _ => TrackerKind::GitHub,
                            };
                        }
                    }
                    match this.page {
                        Page::PullRequests if this.ready() => this.load_prs(true, cx),
                        Page::Issues => this.load_issues(true, cx),
                        _ => {}
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The host is reachable and signed in.
    pub(crate) fn ready(&self) -> bool {
        self.info.value.as_ref().is_some_and(|i| i.repo.is_some() && matches!(i.auth, ForgeAuth::Ready { .. }))
    }

    pub(crate) fn forge_kind(&self) -> ForgeKind {
        self.info.value.as_ref().and_then(|i| i.repo.as_ref()).map(|r| r.kind).unwrap_or(ForgeKind::GitHub)
    }

    fn load_prs(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(project) = self.project else { return };
        let generation = self.prs.begin();
        let task = self.call(ForgeCommand::PullRequests { project, filter: self.filter, refresh }, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|reply| match reply {
                Reply::Forge(ForgeReply::PullRequests(list)) => Ok(list),
                _ => Err("Unexpected reply.".into()),
            });
            let _ = this.update(cx, |this, cx| {
                if this.prs.finish(generation, result) {
                    // Keep the selection while it is in the list, else take
                    // the first one, so the detail is never blank.
                    this.keep_selection_visible(cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn load_pr(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let (Some(project), Some(number)) = (self.project, self.selected_pr) else { return };
        let generation = self.pr.begin();
        let task = self.call(ForgeCommand::PullRequest { project, number, refresh }, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|reply| match reply {
                Reply::Forge(ForgeReply::PullRequest(detail)) => Ok(*detail),
                _ => Err("Unexpected reply.".into()),
            });
            let _ = this.update(cx, |this, cx| {
                if this.pr.finish(generation, result) {
                    if let Some(d) = &this.pr.value
                        && !d.merge_methods.is_empty()
                        && !d.merge_methods.contains(&this.method)
                    {
                        this.method = d.merge_methods[0];
                    }
                    this.sync_code(cx);
                    this.debug_open_log(cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn load_issues(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let tracker = self.tracker;
        if !integrations::get(cx).configured(tracker) {
            self.issues.clear();
            cx.notify();
            return;
        }
        let query = self.query.read(cx).value().to_string();
        let generation = self.issues.begin();
        let task = self.call(ForgeCommand::Issues { project: self.project, tracker, query, refresh }, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|reply| match reply {
                Reply::Forge(ForgeReply::Issues(list)) => Ok(list),
                _ => Err("Unexpected reply.".into()),
            });
            let _ = this.update(cx, |this, cx| {
                if this.issues.finish(generation, result) {
                    let items = this.issues.value.as_ref().map(|l| l.items.as_slice()).unwrap_or(&[]);
                    let keep = this.selected_issue.clone().filter(|k| items.iter().any(|i| &i.key == k));
                    let next = keep.or(items.first().map(|i| i.key.clone()));
                    if next != this.selected_issue || (next.is_some() && this.issue.value.is_none() && !this.issue.loading) {
                        this.selected_issue = next;
                        this.issue.clear();
                        this.load_issue(false, cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn load_issue(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(key) = self.selected_issue.clone() else { return };
        let generation = self.issue.begin();
        let task = self.call(ForgeCommand::Issue { project: self.project, tracker: self.tracker, key, refresh }, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|reply| match reply {
                Reply::Forge(ForgeReply::Issue(detail)) => Ok(*detail),
                _ => Err("Unexpected reply.".into()),
            });
            let _ = this.update(cx, |this, cx| {
                if this.issue.finish(generation, result) {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Searches a moment after typing stops.
    fn search_soon(&mut self, cx: &mut Context<Self>) {
        self.search = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(350)).await;
            let _ = this.update(cx, |this, cx| this.load_issues(false, cx));
        }));
    }

    // ── Selection ────────────────────────────────────────────────────────

    pub(crate) fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page == page {
            return;
        }
        self.page = page;
        match page {
            Page::PullRequests if self.prs.value.is_none() && self.ready() => self.load_prs(false, cx),
            Page::Issues if self.issues.value.is_none() => self.load_issues(false, cx),
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn set_filter(&mut self, filter: PrFilter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            self.checked.clear();
            self.prs.clear();
            self.load_prs(false, cx);
        }
    }

    /// The fetched pull requests the client-side filters keep, in order.
    pub(crate) fn visible_prs(&self) -> Vec<&PullRequest> {
        let shown = |p: &&PullRequest| match self.url_target {
            Some(number) => p.number == number,
            None => self.pr_search.shows(&self.refine, p),
        };
        self.prs.value.as_ref().map(|l| l.items.iter().filter(shown).collect()).unwrap_or_default()
    }

    /// The search changed: a pull request address of this repository opens
    /// it on the part the address points at (its changes open the Code
    /// tab); anything else narrows the list.
    fn on_pr_query(&mut self, cx: &mut Context<Self>) {
        let raw = self.pr_query.read(cx).value().to_string();
        let info = self.info.value.as_ref();
        let me = match info.map(|i| &i.auth) {
            Some(ForgeAuth::Ready { account }) => account.clone(),
            _ => String::new(),
        };
        let repo = info.and_then(|i| i.repo.as_ref());
        let target = orbit_core::forge::links::parse_pr_url(&raw).filter(|u| repo.is_some_and(|r| u.is_in(r)));
        self.url_target = target.as_ref().map(|u| u.number);
        self.pr_search = if target.is_some() { query::PrQuery::default() } else { query::PrQuery::parse(&raw, &me) };
        if let Some(target) = target {
            self.select_pr(target.number, cx);
            let tab = match orbit_core::forge::links::pr_anchor(&raw) {
                Some(orbit_core::forge::links::PrAnchor::Changes(_)) => PrTab::Code,
                _ => PrTab::Overview,
            };
            self.set_pr_tab(tab, cx);
        }
        self.keep_selection_visible(cx);
        cx.notify();
    }

    /// Empties the search and the Filters menu.
    pub(crate) fn clear_pr_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pr_query.update(cx, |input, cx| input.set_value("", window, cx));
        self.pr_search = query::PrQuery::default();
        self.url_target = None;
        self.set_refine(list::Refine::default(), cx);
        self.keep_selection_visible(cx);
        cx.notify();
    }

    /// Ticks or unticks a pull request for a change to several at once.
    pub(crate) fn toggle_checked(&mut self, number: u64, cx: &mut Context<Self>) {
        if !self.checked.remove(&number) {
            self.checked.insert(number);
        }
        cx.notify();
    }

    /// Closes every ticked pull request after one confirmation, then says
    /// how many closed in one notification ("Closed 1 of 2 pull requests").
    pub(crate) fn close_checked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project else { return };
        let numbers: Vec<u64> = self.checked.iter().copied().collect();
        if numbers.is_empty() || self.busy.is_some() {
            return;
        }
        let (noun, sigil) = (self.forge_kind().review_noun(), self.forge_kind().review_sigil());
        let title = match numbers.as_slice() {
            [one] => format!("Close {sigil}{one}?"),
            many => format!("Close {} {noun}s?", many.len()),
        };
        let description = if numbers.len() == 1 {
            "It is closed without merging. It can be reopened later.".to_owned()
        } else {
            "They are closed without merging, one after another. Each can be reopened later.".to_owned()
        };
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, numbers) = (view.clone(), numbers.clone());
            alert.title(title.clone()).description(description.clone()).show_cancel(true).ok_text("Close").on_ok(move |_, window, cx| {
                let numbers = numbers.clone();
                let _ = view.update(cx, |this, cx| this.run_batch(project, numbers, PrAction::Close, noun, window, cx));
                true
            })
        });
    }

    fn run_batch(&mut self, project: ProjectId, numbers: Vec<u64>, action: PrAction, noun: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = Some("batch");
        let task = self.call(ForgeCommand::UpdateMany { project, numbers, action }, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(Reply::Forge(ForgeReply::Batch(outcome))) => {
                        let title = outcome.title(noun);
                        if outcome.failed.is_empty() {
                            window.push_notification(gpui_kit::component::notification::Notification::success(title), cx);
                        } else {
                            let sigil = this.forge_kind().review_sigil();
                            let lines: Vec<String> = outcome.failed.iter().map(|(n, why)| format!("{sigil}{n}: {why}")).collect();
                            window.push_notification(crate::notify::error(lines.join("\n")).title(title), cx);
                        }
                        // The ones that failed stay ticked, to try again.
                        this.checked.retain(|n| outcome.failed.iter().any(|(f, _)| f == n));
                    }
                    Ok(_) => {}
                    Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t close them"), cx),
                }
                this.load_prs(true, cx);
                this.load_pr(true, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn set_refine(&mut self, refine: list::Refine, cx: &mut Context<Self>) {
        if self.refine != refine {
            self.refine = refine;
            self.keep_selection_visible(cx);
            cx.notify();
        }
    }

    /// Keeps the selection while it is in the list, else takes the first
    /// one shown, so the detail is never blank.
    fn keep_selection_visible(&mut self, cx: &mut Context<Self>) {
        let shown: Vec<u64> = self.visible_prs().iter().map(|p| p.number).collect();
        let keep = self.selected_pr.filter(|n| shown.contains(n));
        let next = self.url_target.or(keep).or(shown.first().copied());
        if next != self.selected_pr || (next.is_some() && self.pr.value.is_none() && !self.pr.loading) {
            self.selected_pr = next;
            self.pr.clear();
            self.code = None;
            self.logs.clear();
            self.load_pr(false, cx);
        }
    }

    pub(crate) fn set_pr_tab(&mut self, tab: PrTab, cx: &mut Context<Self>) {
        self.pr_tab = tab;
        self.sync_code(cx);
        cx.notify();
    }

    /// Makes the Code tab for the selected pull request when it shows (a
    /// new head commit makes a new one).
    fn sync_code(&mut self, cx: &mut Context<Self>) {
        if self.pr_tab != PrTab::Code {
            return;
        }
        let (Some(project), Some(detail)) = (self.project, self.pr.value.as_ref()) else { return };
        let current = self.code.as_ref().is_some_and(|c| {
            let c = c.read(cx);
            c.number == detail.pr.number && c.head_sha == detail.head_sha
        });
        if !current {
            let (app, detail) = (self.app.clone(), detail.clone());
            let code = cx.new(|cx| code::PrCode::new(app, project, &detail, cx));
            // A submitted review shows in the conversation and the list.
            self.code_subscription = Some(cx.subscribe(&code, |this, _, _: &code::ReviewSubmitted, cx| {
                this.load_prs(true, cx);
                this.load_pr(true, cx);
            }));
            self.code = Some(code);
        }
    }

    pub(crate) fn set_tracker(&mut self, tracker: TrackerKind, cx: &mut Context<Self>) {
        if self.tracker != tracker {
            self.tracker = tracker;
            self.issues.clear();
            self.issue.clear();
            self.selected_issue = None;
            self.load_issues(false, cx);
        }
    }

    pub(crate) fn select_pr(&mut self, number: u64, cx: &mut Context<Self>) {
        if self.selected_pr != Some(number) {
            self.selected_pr = Some(number);
            self.pr.clear();
            self.code = None;
            self.logs.clear();
            self.load_pr(false, cx);
        }
    }

    pub(crate) fn select_issue(&mut self, key: String, cx: &mut Context<Self>) {
        if self.selected_issue.as_ref() != Some(&key) {
            self.selected_issue = Some(key);
            self.issue.clear();
            self.load_issue(false, cx);
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let at = |ix: Option<usize>, len: usize| -> Option<usize> {
            if len == 0 {
                return None;
            }
            Some(match ix {
                Some(ix) => (ix as isize + delta).clamp(0, len as isize - 1) as usize,
                None => 0,
            })
        };
        match self.page {
            Page::PullRequests => {
                let items: Vec<u64> = self.visible_prs().iter().map(|p| p.number).collect();
                let current = self.selected_pr.and_then(|n| items.iter().position(|x| *x == n));
                if let Some(ix) = at(current, items.len()) {
                    self.select_pr(items[ix], cx);
                    self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
                }
            }
            Page::Issues => {
                let items: Vec<String> =
                    self.issues.value.as_ref().map(|l| l.items.iter().map(|i| i.key.clone()).collect()).unwrap_or_default();
                let current = self.selected_issue.as_ref().and_then(|k| items.iter().position(|x| x == k));
                if let Some(ix) = at(current, items.len()) {
                    self.select_issue(items[ix].clone(), cx);
                    self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
                }
            }
        }
    }

    // ── Actions ──────────────────────────────────────────────────────────

    /// Runs an action that ends in a thread, then opens it.
    fn run_to_thread(&mut self, label: &'static str, command: ForgeCommand, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(label);
        let task = self.call(command, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(Reply::Thread(id)) => {
                        let _ = this.workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(id), window, cx));
                    }
                    Ok(_) => {}
                    Err(message) => window.push_notification(
                        crate::notify::error(message).title(match label {
                            "checkout" | "checkout-here" => "Couldn’t check out the branch",
                            "fix" => "Couldn’t send the failing checks",
                            _ => "Couldn’t start the thread",
                        }),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The project's agent and access level for new threads (Settings ›
    /// Projects), else the last used agent at the default access.
    fn config(&self, cx: &App) -> ThreadConfig {
        crate::project::new_thread_config(&self.app, self.project, cx)
    }

    pub(crate) fn checkout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(number)) = (self.project, self.selected_pr) else { return };
        let config = self.config(cx);
        self.run_to_thread("checkout", ForgeCommand::Checkout { project, number, config }, window, cx);
    }

    /// Checks the branch out in the project folder itself and opens the
    /// thread working there.
    pub(crate) fn checkout_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(number)) = (self.project, self.selected_pr) else { return };
        let config = self.config(cx);
        self.run_to_thread("checkout-here", ForgeCommand::CheckoutHere { project, number, config }, window, cx);
    }

    pub(crate) fn fix_checks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(number)) = (self.project, self.selected_pr) else { return };
        let config = self.config(cx);
        self.run_to_thread("fix", ForgeCommand::FixChecks { project, number, thread: None, config }, window, cx);
    }

    pub(crate) fn start_from_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(key)) = (self.project, self.selected_issue.clone()) else { return };
        let config = self.config(cx);
        let command = ForgeCommand::StartFromIssue { project, tracker: self.tracker, key, config, worktree: self.on_worktree };
        self.run_to_thread("start", command, window, cx);
    }

    /// Opens the picker that links the shown issue to one of the project's
    /// threads.
    pub(crate) fn link_issue_to_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.issue.value.as_ref() else { return };
        let issue = &detail.issue;
        let target = link_thread::Target {
            // Linear and Jira issues aren't the project's: any thread.
            project: if self.tracker.is_forge() { self.project } else { None },
            tracker: self.tracker,
            key: issue.key.clone(),
            url: issue.url.clone(),
        };
        // The dialog gives focus back to what had it; make that the button.
        self.link_trigger.focus(window, cx);
        link_thread::open(self.app.clone(), target, self.link_trigger.clone(), window, cx);
    }

    /// Merges after a confirmation naming the pull request and the method.
    pub(crate) fn confirm_merge(&mut self, method: MergeMethod, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(detail)) = (self.project, self.pr.value.clone()) else { return };
        let sigil = self.forge_kind().review_sigil();
        let view = cx.weak_entity();
        let title = format!("{} {sigil}{}?", method.label(), detail.pr.number);
        let description = format!(
            "“{}” goes into {} as it is now ({}). The {} branch is deleted afterwards.",
            detail.pr.title,
            detail.pr.base,
            short_sha(&detail.head_sha),
            detail.pr.head
        );
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            let head_sha = detail.head_sha.clone();
            let number = detail.pr.number;
            alert
                .title(title.clone())
                .description(description.clone())
                .show_cancel(true)
                .ok_text(method.label())
                .on_ok(move |_, window, cx| {
                    let command = ForgeCommand::Merge { project, number, method, auto: false, delete_branch: true, head_sha: head_sha.clone() };
                    let _ = view.update(cx, |this, cx| this.write("merge", command, window, cx));
                    true
                })
        });
    }

    pub(crate) fn set_auto_merge(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(number)) = (self.project, self.selected_pr) else { return };
        let command = if on {
            ForgeCommand::Merge { project, number, method: self.method, auto: true, delete_branch: true, head_sha: String::new() }
        } else {
            ForgeCommand::DisableAutoMerge { project, number }
        };
        self.write(if on { "auto" } else { "auto-off" }, command, window, cx);
    }

    /// Runs the failed checks again (or every check of their runs).
    pub(crate) fn rerun_checks(&mut self, failed_only: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(number)) = (self.project, self.selected_pr) else { return };
        self.write(if failed_only { "rerun" } else { "rerun-all" }, ForgeCommand::RerunChecks { project, number, failed_only }, window, cx);
    }

    /// Changes the pull request's state; closing and deleting the branch
    /// ask first.
    pub(crate) fn update_pr(&mut self, action: PrAction, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(detail)) = (self.project, self.pr.value.clone()) else { return };
        let number = detail.pr.number;
        let command = ForgeCommand::Update { project, number, action };
        let confirm = match action {
            PrAction::Close => Some((
                format!("Close {}{number}?", self.forge_kind().review_sigil()),
                format!("“{}” is closed without merging. It can be reopened later.", detail.pr.title),
            )),
            PrAction::DeleteBranch => Some((
                format!("Delete {}?", detail.pr.head),
                format!("The {} branch is deleted on {}. Local copies stay.", detail.pr.head, self.forge_kind().label()),
            )),
            _ => None,
        };
        let Some((title, description)) = confirm else {
            self.write(update_label(action), command, window, cx);
            return;
        };
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, command) = (view.clone(), command.clone());
            alert.title(title.clone()).description(description.clone()).show_cancel(true).ok_text(action.label()).on_ok(move |_, window, cx| {
                let command = command.clone();
                let _ = view.update(cx, |this, cx| this.write(update_label(action), command, window, cx));
                true
            })
        });
    }

    /// Shows a check's log under its row, or hides it.
    pub(crate) fn toggle_log(&mut self, check: &Check, cx: &mut Context<Self>) {
        let key = check_key(check);
        if self.logs.remove(&key).is_some() {
            cx.notify();
            return;
        }
        let Some(project) = self.project else { return };
        let slot = self.logs.entry(key.clone()).or_default();
        let generation = slot.begin();
        let task = self.call(ForgeCommand::CheckLog { project, check: check.clone() }, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|reply| match reply {
                Reply::Text(text) => Ok(text),
                _ => Err("Unexpected reply.".into()),
            });
            let _ = this.update(cx, |this, cx| {
                if let Some(slot) = this.logs.get_mut(&key) {
                    slot.finish(generation, result);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Debug builds, `ORBIT_DEBUG_FORGE=log:<n>`: opens the first failing
    /// check's log once the pull request loads.
    fn debug_open_log(&mut self, cx: &mut Context<Self>) {
        if !cfg!(debug_assertions) || !std::env::var("ORBIT_DEBUG_FORGE").is_ok_and(|v| v.starts_with("log:")) || !self.logs.is_empty() {
            return;
        }
        let failing = self.pr.value.as_ref().and_then(|d| d.checks.iter().find(|c| c.state == CheckState::Failed).cloned());
        if let Some(check) = failing {
            self.toggle_log(&check, cx);
        }
    }

    /// Runs a write to the host, then reloads the list and the detail.
    fn write(&mut self, label: &'static str, command: ForgeCommand, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(label);
        let task = self.call(command, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                if let Err(message) = result {
                    let title = match label {
                        "merge" => "Couldn’t merge",
                        "rerun" | "rerun-all" => "Couldn’t rerun the checks",
                        "ready" | "draft" => "Couldn’t change the draft state",
                        "close" => "Couldn’t close it",
                        "reopen" => "Couldn’t reopen it",
                        "delete-branch" => "Couldn’t delete the branch",
                        "update-branch" => "Couldn’t update the branch",
                        _ => "Couldn’t change auto-merge",
                    };
                    window.push_notification(crate::notify::error(message).title(title), cx);
                }
                this.load_prs(true, cx);
                this.load_pr(true, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn open_url(url: &str, cx: &mut App) {
        if url.starts_with("https://") || url.starts_with("http://") {
            cx.open_url(url);
        }
    }

    // ── Rendering ────────────────────────────────────────────────────────

    /// The project picker: a menu, or past [`PROJECT_SEARCH_THRESHOLD`]
    /// projects a list whose search field takes the keyboard as it opens
    /// (from a click or from the keyboard alike).
    fn project_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.app.read(cx).state();
        let all: Vec<(ProjectId, String, String)> = state.projects.iter().map(|p| (p.id, p.name.clone(), p.path.clone())).collect();
        if all.len() <= PROJECT_SEARCH_THRESHOLD {
            self.project_select = None;
            let projects: Vec<(ProjectId, String)> = all.into_iter().map(|(id, name, _)| (id, name)).collect();
            return self.project_menu(projects, cx).into_any_element();
        }
        let ids: Vec<ProjectId> = all.iter().map(|(id, ..)| *id).collect();
        let labels = project_labels(&all);
        let current = self.project.and_then(|id| ids.iter().position(|p| *p == id));
        let stale = self.project_select.as_ref().is_none_or(|s| s.ids != ids || s.labels != labels);
        if stale {
            let selected = current.map(|row| gpui_kit::component::IndexPath::default().row(row));
            let items = SearchableVec::new(labels.clone());
            let select = cx.new(|cx| ProjectSelectState::new(items, selected, window, cx).searchable(true));
            let (pick_ids, pick_labels) = (ids.clone(), labels.clone());
            let confirm = cx.subscribe(&select, move |this, _, event: &SelectEvent<SearchableVec<SharedString>>, cx| {
                let SelectEvent::Confirm(Some(label)) = event else { return };
                if let Some(ix) = pick_labels.iter().position(|l| l == label) {
                    this.select_project(pick_ids[ix], cx);
                }
            });
            self.project_select = Some(ProjectSelect { ids, labels, state: select, _confirm: confirm });
        } else if let (Some(picker), Some(row)) = (&self.project_select, current) {
            let label = picker.labels[row].clone();
            picker.state.update(cx, |s, cx| s.set_selected_value(&label, window, cx));
        }
        let picker = self.project_select.as_ref().expect("made above");
        Select::new(&picker.state)
            .small()
            .w(rems(14.))
            .menu_width(rems(20.))
            .placeholder("Pick a project")
            .search_placeholder("Search projects")
            .into_any_element()
    }

    fn project_menu(&self, projects: Vec<(ProjectId, String)>, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.project;
        let name = current.and_then(|id| projects.iter().find(|(p, _)| *p == id)).map(|(_, n)| n.clone()).unwrap_or_else(|| "Pick a project".into());
        let view = cx.weak_entity();
        Button::new("forge-project")
            .ghost()
            .small()
            .icon(Icon::new(IconName::Folder))
            .label(name)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                use gpui_kit::component::menu::PopupMenuItem;
                for (id, name) in &projects {
                    let (view, id) = (view.clone(), *id);
                    menu = menu.item(PopupMenuItem::new(name.clone()).checked(current == Some(id)).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| this.select_project(id, cx));
                    }));
                }
                menu
            })
    }

    fn render_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let picker = self.project_picker(window, cx);
        let (fetched, stale, loading) = match self.page {
            Page::PullRequests => (
                self.prs.value.as_ref().map(|l| l.fetched_ms),
                self.prs.value.as_ref().and_then(|l| l.stale.clone()),
                self.prs.loading || self.pr.loading || self.info.loading,
            ),
            Page::Issues => (
                self.issues.value.as_ref().map(|l| l.fetched_ms),
                self.issues.value.as_ref().and_then(|l| l.stale.clone()),
                self.issues.loading || self.issue.loading,
            ),
        };
        let repo = self.info.value.as_ref().and_then(|i| i.repo.clone());
        h_flex()
            .flex_none()
            .h_11()
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(picker)
            .child(
                TabBar::new("forge-page")
                    .segmented()
                    .small()
                    .selected_index(if self.page == Page::PullRequests { 0 } else { 1 })
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.set_page(if *ix == 0 { Page::PullRequests } else { Page::Issues }, cx)
                    }))
                    .child(Tab::new().label(if self.forge_kind() == ForgeKind::GitLab { "Merge requests" } else { "Pull requests" }))
                    .child(Tab::new().label("Issues")),
            )
            .child(div().flex_1())
            .when_some(stale, |el, note| {
                el.child(
                    h_flex()
                        .id("forge-stale")
                        .gap_1()
                        .max_w(rems(24.))
                        .text_xs()
                        .text_color(theme.warning)
                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                        .child(div().truncate().child(note.clone()))
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(note.clone()).build(window, cx)),
                )
            })
            .when_some(fetched.filter(|f| *f > 0), |el, at| {
                el.child(div().text_xs().text_color(theme.muted_foreground).child(format!("Updated {}", crate::format::relative_time(at, now_ms()))))
            })
            .when_some(repo, |el, repo| {
                let url = repo.web_url.clone();
                el.child(
                    Button::new("forge-open-repo")
                        .ghost()
                        .small()
                        .icon(IconName::ExternalLink)
                        .label(repo.path.clone())
                        .tooltip(format!("Open on {}", repo.kind.label()))
                        .on_click(move |_, _, cx| Self::open_url(&url, cx)),
                )
            })
            .child(
                Button::new("forge-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .loading(loading)
                    .tooltip_with_action("Refresh", &RefreshForge, Some("Forge"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(true, cx))),
            )
    }

    /// The page body when the host can't be used, else `None`.
    fn render_blocked(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.app.read(cx).state();
        if state.projects.is_empty() {
            return Some(
                ui::empty_state(
                    Icon::new(Lucide::GitPullRequest),
                    "No projects yet",
                    "Add a project to see its pull requests and issues.",
                    Some(
                        Button::new("forge-add-project")
                            .label("Add project…")
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::AddProject), cx))
                            .into_any_element(),
                    ),
                    cx,
                )
                .into_any_element(),
            );
        }
        if self.page == Page::Issues && !self.tracker.is_forge() {
            return None; // Linear and Jira don't need the host.
        }
        let Some(info) = &self.info.value else {
            if let Some(error) = &self.info.error {
                return Some(ui::empty_state(Icon::new(IconName::CircleAlert), "Couldn’t read the project", error.clone(), None, cx).into_any_element());
            }
            return Some(list::skeleton(cx).into_any_element());
        };
        let check_again = || {
            Button::new("forge-check-again")
                .outline()
                .small()
                .icon(IconName::RefreshCw)
                .label("Check again")
                .on_click(cx.listener(|this, _, _, cx| this.refresh(true, cx)))
        };
        let Some(repo) = &info.repo else {
            return Some(
                ui::empty_state(
                    Icon::new(Lucide::GitBranch),
                    "No hosted repository",
                    "This project’s remote isn’t on GitHub or GitLab, so it has no pull requests here. Linear and Jira issues still work.",
                    None,
                    cx,
                )
                .into_any_element(),
            );
        };
        let element = match &info.auth {
            ForgeAuth::Ready { .. } => return None,
            ForgeAuth::NotInstalled { program, fix } => ui::empty_state(
                Icon::new(IconName::SquareTerminal),
                format!("{program} isn’t installed"),
                format!("Orbit reads {} through your own {program}. {fix}", repo.kind.label()),
                Some(check_again().into_any_element()),
                cx,
            ),
            ForgeAuth::SignedOut { program, fix } => {
                let command: SharedString = fix.clone().into();
                ui::empty_state(
                    Icon::new(IconName::CircleUser),
                    format!("{program} isn’t signed in to {}", repo.host),
                    "Sign in once in a terminal; Orbit uses your own sign-in and never asks for a token.",
                    Some(
                        v_flex()
                            .items_center()
                            .gap_3()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(cx.theme().radius)
                                    .bg(cx.theme().muted)
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_sm()
                                    .child(command.clone())
                                    .child(Clipboard::new("forge-copy-login").value(command)),
                            )
                            .child(check_again())
                            .into_any_element(),
                    ),
                    cx,
                )
            }
            ForgeAuth::Unsupported => ui::empty_state(
                Icon::new(Lucide::GitPullRequest),
                format!("{} isn’t supported yet", repo.kind.label()),
                format!("Orbit reads pull requests from GitHub and GitLab today; {} support is planned.", repo.kind.label()),
                None,
                cx,
            ),
        };
        Some(element.into_any_element())
    }
}

/// The busy label of a state change, for its spinner and error title.
fn update_label(action: PrAction) -> &'static str {
    match action {
        PrAction::MarkReady => "ready",
        PrAction::MarkDraft => "draft",
        PrAction::Close => "close",
        PrAction::Reopen => "reopen",
        PrAction::DeleteBranch => "delete-branch",
        PrAction::UpdateBranch => "update-branch",
    }
}

/// What tells checks apart in the log map: the job, else the name.
pub(crate) fn check_key(check: &Check) -> String {
    format!("{}\u{1f}{}\u{1f}{}", check.group, check.name, check.job)
}

pub(crate) fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

impl Focusable for ForgeView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ForgeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body = match self.render_blocked(cx) {
            Some(blocked) => v_flex().flex_1().min_h_0().child(blocked).into_any_element(),
            None => match self.page {
                Page::PullRequests => list::render_pull_requests(self, window, cx).into_any_element(),
                Page::Issues => issues::render(self, window, cx).into_any_element(),
            },
        };
        v_flex()
            .size_full()
            .key_context("Forge")
            .track_focus(&self.focus)
            .bg(theme.background)
            .on_action(cx.listener(|this, _: &RefreshForge, _, cx| this.refresh(true, cx)))
            .on_action(cx.listener(|this, _: &SelectNextItem, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPreviousItem, _, cx| this.step(-1, cx)))
            .child(self.render_toolbar(window, cx))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::ProjectId;

    use super::{PROJECT_SEARCH_THRESHOLD, project_labels};

    #[test]
    fn every_project_label_names_one_project() {
        let (a, b, c) = (ProjectId::new(), ProjectId::new(), ProjectId::new());
        let projects =
            [(a, "api".to_owned(), "/work/api".to_owned()), (b, "web".to_owned(), "/work/web".to_owned()), (c, "api".to_owned(), "/old/api".to_owned())];
        let labels: Vec<String> = project_labels(&projects).into_iter().map(|l| l.to_string()).collect();
        assert_eq!(labels, ["api · /work/api", "web", "api · /old/api"]);
        // T3 Code's Projects filter searches past eight projects; so does the picker.
        assert_eq!(PROJECT_SEARCH_THRESHOLD, 8);
    }
}
