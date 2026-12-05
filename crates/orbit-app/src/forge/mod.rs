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
pub(crate) use detail::section;
pub mod drafts;
mod edit;
mod glyph;
pub mod hosts;
pub mod integrations;
mod issues;
mod link_thread;
pub mod links;
pub mod repo_actions;
mod list;
mod order;
pub mod project_prefs;
mod talk;
pub mod triage;
pub mod preview;
pub(crate) mod media;
mod query;
pub mod ship_pill;
pub mod source_control;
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
use crate::ui::NamedTooltip as _;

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
    integrations::init(app.clone(), cx);
    source_control::init(app, cx);
    cx.bind_keys([
        // In the workspace: Home's draft composer takes mod+shift+g for its branch.
        KeyBinding::new(crate::actions::platform("cmd-shift-g", "ctrl-shift-g"), GoPullRequests, crate::actions::IN_WORKSPACE),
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

/// What a view opened beside a thread shows (a tab of the thread's right
/// panel) in place of the whole page: one pull request, the pull request
/// list, or one issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Docked {
    PullRequest { number: u64 },
    PullRequests,
    Issue { tracker: TrackerKind, key: String },
}

/// What a docked view asks of the thread it sits beside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DockEvent {
    /// A row of the docked list was picked: open that pull request in a tab
    /// of its own.
    OpenPullRequest(String),
    /// A workflow run of the pull request or issue: open it beside the
    /// thread too.
    OpenWorkflowRun(WorkflowRunId),
}

impl EventEmitter<DockEvent> for ForgeView {}

/// Whether a view opened from an address reads that address's repository
/// through `Command::ForgeOnRepo` rather than through the project: the
/// project has no hosted repository, or the address is in another one.
pub fn reads_through_link(project_repo: Option<&ForgeRepo>, link: &ForgeRepo) -> bool {
    project_repo.is_none_or(|r| !(r.host.eq_ignore_ascii_case(&link.host) && r.path.eq_ignore_ascii_case(&link.path)))
}

/// What a pull request address opens on: the Code tab for its changes
/// (with the file its anchor names), and the comment a conversation anchor
/// names.
pub fn landing(url: &str) -> (PrTab, Option<String>) {
    use orbit_core::forge::links::{PrAnchor, pr_anchor};
    match pr_anchor(url) {
        Some(PrAnchor::Changes(anchor)) => (PrTab::Code, Some(anchor).filter(|a| !a.is_empty())),
        Some(PrAnchor::Timeline(anchor)) => (PrTab::Overview, Some(anchor)),
        _ => (PrTab::Overview, None),
    }
}

/// A pull request's or issue's address without the part it points at
/// (`/files`, `#issuecomment-…`): how its tab beside a thread is named, so
/// every link to it shows one tab.
pub fn item_address(url: &str) -> String {
    if let Some(pr) = orbit_core::forge::links::parse_pr_url(url) {
        return pr.url;
    }
    let clean = url.trim().split(['#', '?']).next().unwrap_or("").trim_end_matches('/');
    // Forgejo's and Bitbucket's `…/pulls/4/files`: up to the number.
    let parts: Vec<&str> = clean.split('/').collect();
    match parts.iter().rposition(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        Some(ix) => parts[..=ix].join("/"),
        None => clean.to_owned(),
    }
}

/// What a pull request address opens beside a thread: its number, when
/// it is one (`…/pull/12/files`, `…/-/merge_requests/7`, `…/pulls/4`).
pub fn docked_pull_request(url: &str) -> Option<u64> {
    match preview::parse(&item_address(url))? {
        (_, LinkKind::PullRequest, number) => number.parse().ok(),
        _ => None,
    }
}

/// The tracker and key an issue address names, to open it beside a
/// thread: a GitHub, GitLab or Forgejo issue (`…/issues/3` is `#3`), a
/// Linear one (`linear.app/<team>/issue/ENG-7/…`) or a Jira one
/// (`…/browse/ENG-7`). `key` is the thread link's own key, for a Linear or
/// Jira address that doesn't say it.
pub fn docked_issue(url: &str, key: &str) -> Option<(TrackerKind, String)> {
    if let Some((repo, LinkKind::Issue, number)) = preview::parse(url) {
        return Some((TrackerKind::of_host(repo.kind).unwrap_or(TrackerKind::GitHub), format!("#{number}")));
    }
    let rest = url.trim().strip_prefix("https://").or_else(|| url.trim().strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let segments: Vec<&str> = path.split(['/', '?', '#']).filter(|s| !s.is_empty()).collect();
    let after = |marker: &str| segments.iter().position(|s| *s == marker).and_then(|ix| segments.get(ix + 1)).map(|s| s.to_ascii_uppercase());
    let tracker = if host.eq_ignore_ascii_case("linear.app") {
        TrackerKind::Linear
    } else if host.to_ascii_lowercase().ends_with(".atlassian.net") || segments.first() == Some(&"browse") {
        TrackerKind::Jira
    } else {
        return None;
    };
    let named = if tracker == TrackerKind::Linear { after("issue") } else { after("browse") };
    let key = named.or_else(|| (!key.trim().is_empty()).then(|| key.trim().to_owned()))?;
    Some((tracker, key))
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
    pub(crate) workspace: WeakEntity<Workspace>,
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
    /// The checks that passed or were skipped show as rows too, not only
    /// as a count (a long list of them hid the description).
    pub(crate) all_checks: bool,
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
    pub(crate) sort: PrSort,
    /// Sections: review requested, created by me, others.
    pub(crate) grouped: bool,
    /// Every project's pull requests, not only the one picked.
    pub(crate) all_projects: bool,
    /// How many pull requests to ask for ("Load more" raises it).
    pub(crate) limit: u32,
    /// Open pull requests per involvement list, for the menu.
    pub(crate) counts: Vec<(PrFilter, u32)>,
    /// The project each listed pull request belongs to (by address), when
    /// every project is listed.
    pub(crate) sources: HashMap<String, ProjectId>,
    /// Shift is held: rows show their quick actions.
    pub(crate) shift: bool,
    /// The issue list's state, labels and people, and how many to show.
    pub(crate) issue_query: IssueQuery,
    /// Older comments of the issue on show, loaded a page at a time.
    pub(crate) older_comments: Vec<Comment>,
    pub(crate) comment_page: u32,
    /// The pull request the merge method was last chosen for.
    method_for: Option<u64>,
    /// Another machine that reads (or acts on) the project's host for
    /// this one, which can't (pull request routing).
    pub(crate) route: Option<RouteVia>,
    /// The project picker once there are more projects than a menu shows
    /// well: a list with a search field, by the projects it was made for.
    project_select: Option<ProjectSelect>,
    /// Shown beside a thread instead of as the page.
    pub(crate) docked: Option<Docked>,
    /// The address a docked view was opened from (its "Open on the host").
    pub(crate) docked_url: String,
    /// The repository the address names, when it is read through
    /// `Command::ForgeOnRepo` (not the project's own).
    via_link: Option<ForgeRepo>,
    /// The repository the address names, kept to compare with the
    /// project's once its host is known.
    link_repo: Option<ForgeRepo>,
    /// The conversation entry an address named, to scroll to once the pull
    /// request shows; then the one it scrolled to, marked.
    pub(crate) reveal: Option<String>,
    pub(crate) revealed: Option<String>,
    /// The pull request overview's scroll.
    pub(crate) detail_scroll: ScrollHandle,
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
                // The project may have been removed. (A view beside a thread
                // may stand on no project: it reads the address's repository.)
                if this.docked.is_none()
                    && let Some(id) = this.project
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
            all_checks: false,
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
            sort: PrSort::Updated,
            grouped: false,
            all_projects: false,
            limit: 0,
            counts: Vec::new(),
            sources: HashMap::new(),
            shift: false,
            issue_query: IssueQuery::default(),
            older_comments: Vec::new(),
            comment_page: 0,
            method_for: None,
            route: None,
            project_select: None,
            docked: None,
            docked_url: String::new(),
            via_link: None,
            link_repo: None,
            reveal: None,
            revealed: None,
            detail_scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    /// A view beside a thread: `docked` of `project` (the thread's), opened
    /// from `url`. An address in another repository (or a thread without a
    /// hosted project) is read through this machine's sign-in for that
    /// repository; a pull request address opens on the part it points at.
    pub fn docked(
        app: Entity<AppState>,
        workspace: WeakEntity<Workspace>,
        project: Option<ProjectId>,
        docked: Docked,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(app, workspace, window, cx);
        let link = preview::parse(&item_address(url)).map(|(repo, ..)| repo);
        this.via_link = if project.is_none() { link.clone() } else { None };
        this.link_repo = link;
        this.project = project.or(Some(ProjectId(0)));
        this.docked_url = url.to_owned();
        this.selected_pr = None;
        this.pr_tab = PrTab::Overview;
        this.refine = list::Refine::default();
        this.filter = PrFilter::Open;
        match &docked {
            Docked::PullRequest { number } => {
                this.page = Page::PullRequests;
                this.selected_pr = Some(*number);
                let (tab, reveal) = landing(url);
                this.pr_tab = tab;
                this.reveal = reveal;
            }
            Docked::PullRequests => this.page = Page::PullRequests,
            Docked::Issue { tracker, key } => {
                this.page = Page::Issues;
                this.tracker = *tracker;
                this.selected_issue = Some(key.clone());
            }
        }
        this.docked = Some(docked);
        this.load_info(cx);
        this
    }

    /// What a "Workflow runs" row does: beside a thread it opens the run in
    /// a tab there, on the page it opens the Workflows page.
    pub(crate) fn run_opener(&self, cx: &Context<Self>) -> impl Fn(WorkflowRunId, &mut Window, &mut App) + Clone + 'static {
        let (docked, weak, workspace) = (self.docked.is_some(), cx.weak_entity(), self.workspace.clone());
        move |id, window, cx| {
            if docked {
                let _ = weak.update(cx, |_, cx| cx.emit(DockEvent::OpenWorkflowRun(id)));
            } else {
                let _ = workspace.update(cx, |w, cx| w.open_workflow_run(id, window, cx));
            }
        }
    }

    /// Opens a docked pull request on the part `url` points at (a link to
    /// it clicked again, to another comment).
    pub fn reveal_at(&mut self, url: &str, cx: &mut Context<Self>) {
        let (tab, reveal) = landing(url);
        self.revealed = None;
        match (tab, reveal, &self.code) {
            // The Code tab is open already: it scrolls to the file.
            (PrTab::Code, Some(anchor), Some(code)) => code.update(cx, |code, cx| code.reveal(anchor, cx)),
            (_, reveal, _) => self.reveal = reveal,
        }
        self.set_pr_tab(tab, cx);
    }

    /// Loads what a docked view shows once its host is known.
    fn load_docked(&mut self, cx: &mut Context<Self>) {
        match self.docked {
            Some(Docked::PullRequest { .. }) => self.load_pr(false, cx),
            Some(Docked::PullRequests) => self.load_prs(false, cx),
            Some(Docked::Issue { .. }) => self.load_issue(false, cx),
            None => {}
        }
    }

    fn is_shown(&self, cx: &App) -> bool {
        self.docked.is_some() || self.workspace.upgrade().is_some_and(|w| *w.read(cx).route() == Route::Forge)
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

    /// Asks the machines this device routes pull requests through, in
    /// turn, whether they can reach `repo`'s host; the first that can
    /// serves the page.
    fn try_route(&mut self, repo: ForgeRepo, cx: &mut Context<Self>) {
        let machines: Vec<(String, String, hosts::Routing)> = self
            .app
            .read(cx)
            .connected_hosts()
            .into_iter()
            .skip(1)
            .map(|(id, name, _)| (id.clone(), name, hosts::routing(&id, cx)))
            .filter(|(_, _, r)| *r != hosts::Routing::Off)
            .collect();
        if machines.is_empty() {
            return;
        }
        let asks: Vec<RouteAsk> = machines
            .into_iter()
            .map(|(id, name, r)| {
                let command = Command::ForgeOnRepo { repo: Box::new(repo.clone()), command: Box::new(ForgeCommand::Info { project: ProjectId(0) }) };
                let task = self.app.update(cx, |app, cx| app.call_on(&id, command, cx));
                (id, name, r == hosts::Routing::ReadWrite, task)
            })
            .collect();
        cx.spawn(async move |this, cx| {
            for (id, name, write, task) in asks {
                if let Ok(Reply::Forge(ForgeReply::Info(info))) = task.await
                    && let ForgeAuth::Ready { account } = info.auth
                {
                    let _ = this.update(cx, |this, cx| {
                        this.route = Some(RouteVia { host: id, label: name.clone(), repo: repo.clone(), write });
                        if let Some(i) = this.info.value.as_mut() {
                            i.auth = ForgeAuth::Ready { account: if account.is_empty() { format!("via {name}") } else { format!("{account} via {name}") } };
                        }
                        match this.page {
                            Page::PullRequests => this.load_prs(true, cx),
                            Page::Issues => this.load_issues(true, cx),
                        }
                        cx.notify();
                    });
                    return;
                }
            }
        })
        .detach();
    }

    /// Clears everything and loads the project's host from scratch.
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.route = None;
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
        if self.docked.is_some() {
            match self.docked {
                Some(Docked::PullRequest { .. }) => self.load_pr(true, cx),
                Some(Docked::PullRequests) => self.load_prs(true, cx),
                Some(Docked::Issue { .. }) => self.load_issue(true, cx),
                None => {}
            }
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
        if let Some(repo) = &self.via_link {
            let command = Command::ForgeOnRepo { repo: Box::new(repo.clone()), command: Box::new(command) };
            return self.app.update(cx, |app, cx| app.call(command, cx));
        }
        if let Some(route) = &self.route
            && !matches!(command, ForgeCommand::Info { .. } | ForgeCommand::Issues { .. } | ForgeCommand::ListIssues { .. } | ForgeCommand::Issue { .. })
        {
            if !route.write && changes_host(&command) {
                return Task::ready(Err(format!("{} lets this machine read pull requests only (Settings › Source control › Pull request routing).", route.label)));
            }
            let (id, repo) = (route.host.clone(), route.repo.clone());
            return self.app.update(cx, |app, cx| app.call_on(&id, Command::ForgeOnRepo { repo: Box::new(repo), command: Box::new(command) }, cx));
        }
        self.app.update(cx, |app, cx| app.call(Command::Forge(command), cx))
    }

    /// Where the description's uploads download from, asked of the forge
    /// with the host's sign-in (through the same route as everything else
    /// here).
    pub(crate) fn media_resolver(&self, cx: &mut Context<Self>) -> Option<media::Resolve> {
        let project = self.project?;
        let view = cx.entity().downgrade();
        Some(std::rc::Rc::new(move |url: String, cx: &mut App| {
            let Some(view) = view.upgrade() else { return Task::ready(Err("The pull request closed.".to_owned())) };
            let reply = view.update(cx, |view, cx| view.call(ForgeCommand::MediaAddress { project, url }, cx));
            cx.spawn(async move |_| match reply.await? {
                Reply::Text(address) => Ok(address),
                _ => Err("Unexpected reply.".to_owned()),
            })
        }))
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
                    if this.docked.is_some() {
                        // An address in another repository than the
                        // project's: read that one instead.
                        let project_repo = this.info.value.as_ref().and_then(|i| i.repo.as_ref());
                        if this.via_link.is_none()
                            && let Some(link) = this.link_repo.clone()
                            && reads_through_link(project_repo, &link)
                        {
                            this.via_link = Some(link);
                            this.load_info(cx);
                            return;
                        }
                        this.load_docked(cx);
                        cx.notify();
                        return;
                    }
                    // This machine can't reach the host: try the machines it
                    // routes pull requests through.
                    if let Some(info) = &this.info.value
                        && !matches!(info.auth, ForgeAuth::Ready { .. })
                        && let Some(repo) = info.repo.clone()
                    {
                        this.try_route(repo, cx);
                    }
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

    /// The projects the list reads: the one picked, or one per repository
    /// folder when every project is listed.
    fn list_projects(&self, cx: &App) -> Vec<ProjectId> {
        let Some(project) = self.project else { return Vec::new() };
        if !self.all_projects {
            return vec![project];
        }
        let mut seen = std::collections::HashSet::new();
        let state = self.app.read(cx).state();
        let mut projects: Vec<ProjectId> = vec![project];
        seen.insert(state.projects.iter().find(|p| p.id == project).map(|p| p.path.clone()).unwrap_or_default());
        projects.extend(state.projects.iter().filter(|p| seen.insert(p.path.clone())).map(|p| p.id));
        projects
    }

    fn load_prs(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let projects = self.list_projects(cx);
        if projects.is_empty() {
            return;
        }
        let generation = self.prs.begin();
        let (filter, limit) = (self.filter, self.limit);
        let tasks: Vec<(ProjectId, Task<Result<Reply, String>>)> = projects
            .iter()
            .map(|p| (*p, self.call(ForgeCommand::ListPullRequests { project: *p, filter, limit, refresh }, cx)))
            .collect();
        if let (Some(project), true) = (self.project, filter.open_only()) {
            let counts = self.call(ForgeCommand::PullRequestCounts { project, refresh }, cx);
            cx.spawn(async move |this, cx| {
                if let Ok(Reply::Forge(ForgeReply::Counts(counts))) = counts.await {
                    let _ = this.update(cx, |this, cx| {
                        this.counts = counts;
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            let single = tasks.len() == 1;
            let mut merged = PullRequestList::default();
            let mut sources = HashMap::new();
            let (mut failed, mut any) = (None, false);
            for (project, task) in tasks {
                match task.await {
                    Ok(Reply::Forge(ForgeReply::PullRequests(list))) => {
                        any = true;
                        sources.extend(list.items.iter().map(|p| (p.url.clone(), project)));
                        merged.more |= list.more;
                        merged.fetched_ms = merged.fetched_ms.max(list.fetched_ms);
                        merged.stale = merged.stale.or(list.stale);
                        merged.items.extend(list.items);
                    }
                    Ok(_) => failed = failed.or(Some("Unexpected reply.".to_owned())),
                    // Other projects without a host don't spoil the list.
                    Err(e) if single || failed.is_none() => failed = Some(e),
                    Err(_) => {}
                }
            }
            let result = match failed {
                Some(e) if !any => Err(e),
                _ => Ok(merged),
            };
            let _ = this.update(cx, |this, cx| {
                this.sources = sources;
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
        if self.docked == Some(Docked::PullRequests) {
            return; // A docked list opens pull requests in tabs of their own.
        }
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
                    // A new pull request starts at the preferred method: the
                    // project's, the global one, or the last used in its repository.
                    if let Some(d) = &this.pr.value
                        && this.method_for != Some(d.pr.number)
                    {
                        this.method_for = Some(d.pr.number);
                        let repo = this.info.value.as_ref().and_then(|i| i.repo.as_ref()).map(|r| format!("{}/{}", r.host, r.path)).unwrap_or_default();
                        this.method = source_control::get(cx).merge_method_for(this.project, &repo);
                    }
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
        let mut query = self.issue_query.clone();
        query.text = self.query.read(cx).value().to_string();
        let generation = self.issues.begin();
        let task = self.call(ForgeCommand::ListIssues { project: self.project, tracker, query, refresh }, cx);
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
        self.older_comments.clear();
        self.comment_page = 0;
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

    /// The fetched pull requests the Filters menu and the search keep (or
    /// the one a pasted address names), in the order chosen (grouped ones
    /// by section).
    pub(crate) fn visible_prs(&self) -> Vec<&PullRequest> {
        let me = self.me();
        let keep = |p: &&PullRequest| match self.url_target {
            Some(number) => p.number == number,
            None => self.pr_search.shows(&self.refine, p),
        };
        let mut shown: Vec<&PullRequest> = self.prs.value.as_ref().map(|l| l.items.iter().filter(keep).collect()).unwrap_or_default();
        order::sort(&mut shown, self.sort, &me);
        if self.grouped {
            let rows = order::grouped(&shown, &me);
            return rows
                .into_iter()
                .filter_map(|r| match r {
                    order::Row::Pr(ix) => Some(shown[ix]),
                    order::Row::Header(..) => None,
                })
                .collect();
        }
        shown
    }

    /// The signed-in account on the project's host.
    pub(crate) fn me(&self) -> String {
        match self.info.value.as_ref().map(|i| &i.auth) {
            Some(ForgeAuth::Ready { account }) => account.clone(),
            _ => String::new(),
        }
    }

    /// Lists every project's pull requests, or the picked one's.
    pub(crate) fn set_all_projects(&mut self, all: bool, cx: &mut Context<Self>) {
        if self.all_projects != all {
            self.all_projects = all;
            // Ticks close in the picked project; another scope drops them.
            self.checked.clear();
            self.prs.clear();
            self.load_prs(false, cx);
        }
    }

    /// Asks for another page of pull requests.
    pub(crate) fn load_more(&mut self, cx: &mut Context<Self>) {
        let shown = self.prs.value.as_ref().map_or(0, |l| l.items.len() as u32);
        self.limit = shown.max(50) + 50;
        self.load_prs(false, cx);
    }

    /// Picks a pull request of another project (every project listed).
    pub(crate) fn select_listed(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        if self.docked == Some(Docked::PullRequests) {
            self.selected_pr = Some(pr.number);
            cx.emit(DockEvent::OpenPullRequest(pr.url.clone()));
            cx.notify();
            return;
        }
        if let Some(project) = self.sources.get(&pr.url).copied()
            && self.project != Some(project)
        {
            self.project = Some(project);
            self.on_worktree = crate::project::worktree_by_default(&self.app, self.project, cx);
            self.selected_pr = None;
            self.info.clear();
            self.load_info(cx);
        }
        self.select_pr(pr.number, cx);
    }

    /// Applies a saved view.
    pub(crate) fn apply_view(&mut self, view: &PrView, window: &mut Window, cx: &mut Context<Self>) {
        self.refine = list::Refine {
            drafts: view.drafts,
            review: view.review,
            checks: view.checks,
            labels: view.labels.iter().cloned().collect(),
            authors: view.authors.iter().cloned().collect(),
        };
        self.sort = view.sort;
        self.grouped = view.grouped;
        self.pr_query.update(cx, |q, cx| q.set_value(view.query.clone(), window, cx));
        if view.filter.open_only() {
            self.involvement = view.filter;
        }
        let reload = self.filter != view.filter || self.all_projects != view.all_projects;
        self.filter = view.filter;
        self.all_projects = view.all_projects;
        if reload {
            self.prs.clear();
            self.load_prs(false, cx);
        }
        self.on_pr_query(cx);
        self.keep_selection_visible(cx);
        cx.notify();
    }

    /// The search changed: a pull request address of this repository opens
    /// it on the part the address points at (its changes open the Code
    /// tab); anything else narrows the list.
    fn on_pr_query(&mut self, cx: &mut Context<Self>) {
        let raw = self.pr_query.read(cx).value().to_string();
        let me = self.me();
        let info = self.info.value.as_ref();
        let repo = info.and_then(|i| i.repo.as_ref());
        let target = orbit_core::forge::links::parse_pr_url(&raw).filter(|u| repo.is_some_and(|r| u.is_in(r)));
        self.url_target = target.as_ref().map(|u| u.number);
        self.pr_search = if target.is_some() { query::PrQuery::default() } else { query::PrQuery::parse(&raw, &me) };
        if let Some(target) = target {
            self.select_pr(target.number, cx);
            let (tab, reveal) = landing(&raw);
            self.reveal = reveal;
            self.revealed = None;
            self.set_pr_tab(tab, cx);
        }
        self.keep_selection_visible(cx);
        cx.notify();
    }

    /// The list as it is now, as a view called `name`.
    pub(crate) fn current_view(&self, name: String, cx: &App) -> PrView {
        PrView {
            name,
            filter: self.filter,
            query: self.pr_query.read(cx).value().trim().to_owned(),
            sort: self.sort,
            grouped: self.grouped,
            all_projects: self.all_projects,
            drafts: self.refine.drafts,
            review: self.refine.review,
            checks: self.refine.checks,
            labels: self.refine.labels.iter().cloned().collect(),
            authors: self.refine.authors.iter().cloned().collect(),
        }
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
        if self.docked.is_some() {
            return;
        }
        let shown: Vec<u64> = self.visible_prs().iter().map(|p| p.number).collect();
        let keep = self.selected_pr.filter(|n| shown.contains(n));
        let next = self.url_target.or(keep).or(shown.first().copied());
        if next != self.selected_pr || (next.is_some() && self.pr.value.is_none() && !self.pr.loading) {
            self.selected_pr = next;
            self.pr.clear();
            self.code = None;
            self.logs.clear();
            self.all_checks = false;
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
            let (via, reveal) = (self.via_link.clone(), self.reveal.take());
            let code = cx.new(|cx| code::PrCode::new(app, project, &detail, via, reveal, cx));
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
            self.revealed = None;
            self.pr.clear();
            self.code = None;
            self.logs.clear();
            self.all_checks = false;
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
    pub(crate) fn run_to_thread(&mut self, label: &'static str, command: ForgeCommand, window: &mut Window, cx: &mut Context<Self>) {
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
    pub(crate) fn config(&self, cx: &App) -> ThreadConfig {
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
    pub(crate) fn write(&mut self, label: &'static str, command: ForgeCommand, window: &mut Window, cx: &mut Context<Self>) {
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
                    // The merge was pinned to the commit on screen and the
                    // branch moved: the reload below brings the new commits in.
                    let moved = label == "merge" && is_head_moved(&message);
                    let message = if moved { "New commits arrived since this page loaded. They are shown now: review them, then merge again.".to_owned() } else { message };
                    let title = match label {
                        "merge" if moved => "The branch changed",
                        "merge" => "Couldn’t merge",
                        "rerun" | "rerun-all" => "Couldn’t rerun the checks",
                        "ready" | "draft" => "Couldn’t change the draft state",
                        "close" => "Couldn’t close it",
                        "reopen" => "Couldn’t reopen it",
                        "delete-branch" => "Couldn’t delete the branch",
                        "update-branch" | "rebase-branch" => "Couldn’t update the branch",
                        "merge-stack" => "The stack didn’t merge",
                        "rebase-stack" => "The stack didn’t rebase",
                        "approve-runs" => "Couldn’t approve the workflow runs",
                        "maintainer-edits" => "Couldn’t change maintainer edits",
                        _ => "Couldn’t change auto-merge",
                    };
                    window.push_notification(crate::notify::error(message).title(title), cx);
                } else if let Ok(Reply::Text(text)) = &result {
                    window.push_notification(gpui_kit::component::notification::Notification::success(text.clone()), cx);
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
            let projects = crate::format::project_choices(&state.projects);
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
        // In a box of its own: the kit's select fills its parent's height
        // (after any style given to it) and draws at the top, so the toolbar
        // centers the box instead.
        div()
            .flex_none()
            .w(rems(14.))
            .child(
                Select::new(&picker.state)
                    .small()
                    .menu_width(rems(20.))
                    .placeholder("Pick a project")
                    .search_placeholder("Search projects"),
            )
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
                    .named_tooltip_with_action("Refresh", &RefreshForge, Some("Forge"))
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
                let retry = Button::new("forge-info-retry")
                    .outline()
                    .icon(IconName::RefreshCw)
                    .label("Try again")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(true, cx)));
                return Some(
                    ui::empty_state(Icon::new(IconName::CircleAlert), "Couldn’t read the project’s host", error.clone(), Some(retry.into_any_element()), cx)
                        .into_any_element(),
                );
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
                            .when(repo.kind == ForgeKind::GitHub, |el| {
                                let host = repo.host.clone();
                                el.child(
                                    Button::new("forge-sign-in-code")
                                        .small()
                                        .outline()
                                        .label("Sign in with a code…")
                                        .on_click(move |_, window, cx| hosts::sign_in(&host, window, cx)),
                                )
                            })
                            .child(check_again())
                            .into_any_element(),
                    ),
                    cx,
                )
            }
            ForgeAuth::Disabled | ForgeAuth::NeedsToken => {
                let disabled = matches!(info.auth, ForgeAuth::Disabled);
                ui::empty_state(
                    Icon::new(IconName::Settings),
                    if disabled { format!("{} on {} is turned off", repo.kind.label(), repo.host) } else { format!("{} needs a token", repo.host) },
                    if disabled {
                        "Turn it back on in Settings › Source control › Hosts to see its pull requests.".to_owned()
                    } else {
                        format!("Orbit reads {} through its API. Add a token for {} in Settings › Source control › Hosts.", repo.kind.label(), repo.host)
                    },
                    Some(
                        Button::new("forge-open-hosts")
                            .small()
                            .outline()
                            .label("Host settings…")
                            .on_click(|_, window, cx| crate::settings::open_at(source_control::PAGE_TITLE, window, cx))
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

/// A machine asked whether it reaches the host: its id, its name, whether
/// it may act, and its answer.
type RouteAsk = (String, String, bool, Task<Result<Reply, String>>);

/// A machine that reaches the project's host for this one.
#[derive(Clone, Debug)]
pub(crate) struct RouteVia {
    pub host: String,
    pub label: String,
    pub repo: ForgeRepo,
    /// It may act (merge, comment, review), not only read.
    pub write: bool,
}

/// Commands that change something on the host.
pub(crate) fn changes_host(command: &ForgeCommand) -> bool {
    !matches!(
        command,
        ForgeCommand::Info { .. }
            | ForgeCommand::PullRequests { .. }
            | ForgeCommand::ListPullRequests { .. }
            | ForgeCommand::PullRequestCounts { .. }
            | ForgeCommand::PullRequest { .. }
            | ForgeCommand::PullRequestDiff { .. }
            | ForgeCommand::CommitDiff { .. }
            | ForgeCommand::CheckLog { .. }
            | ForgeCommand::Candidates { .. }
            | ForgeCommand::Issues { .. }
            | ForgeCommand::ListIssues { .. }
            | ForgeCommand::Issue { .. }
            | ForgeCommand::IssueComments { .. }
            | ForgeCommand::ReviewGuide { .. }
            | ForgeCommand::MediaAddress { .. }
    )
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
        PrAction::RebaseBranch => "rebase-branch",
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

impl ForgeView {
    /// A docked view's bar: what it is, Refresh, and Open on the host.
    fn render_dock_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let loading = self.info.loading || self.pr.loading || self.prs.loading || self.issue.loading;
        let noun = self.forge_kind().review_noun();
        let what = match &self.docked {
            Some(Docked::PullRequest { number }) => format!("{}{number}", self.forge_kind().review_sigil()),
            Some(Docked::PullRequests) => {
                let repo = self.info.value.as_ref().and_then(|i| i.repo.as_ref()).map(|r| r.path.clone());
                repo.map(|r| format!("{} · {r}", capitalized(noun))).unwrap_or_else(|| format!("{}s", capitalized(noun)))
            }
            Some(Docked::Issue { key, .. }) => key.clone(),
            None => String::new(),
        };
        let url = if self.docked == Some(Docked::PullRequests) {
            self.info.value.as_ref().and_then(|i| i.repo.as_ref()).map(|r| r.web_url.clone()).unwrap_or_default()
        } else {
            self.docked_url.clone()
        };
        h_flex()
            .flex_none()
            .h_8()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(what))
            .when(self.via_link.is_some(), |el| {
                el.child(div().text_xs().text_color(theme.muted_foreground).child("another repository"))
            })
            .child(
                Button::new("forge-dock-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .loading(loading)
                    .named_tooltip_with_action("Refresh", &RefreshForge, Some("Forge"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(true, cx))),
            )
            .when(!url.is_empty(), |el| {
                el.child(
                    Button::new("forge-dock-host")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ExternalLink)
                        .named_tooltip("Open on the host")
                        .on_click(move |_, _, cx| Self::open_url(&url, cx)),
                )
            })
    }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

impl Render for ForgeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if let Some(docked) = self.docked.clone() {
            let body = match self.render_blocked(cx) {
                Some(blocked) => blocked,
                None => match docked {
                    Docked::PullRequest { .. } => detail::render(self, window, cx),
                    Docked::PullRequests => list::render_pull_requests(self, window, cx),
                    Docked::Issue { .. } => issues::render_detail(self, window, cx),
                },
            };
            return v_flex()
                .size_full()
                .key_context("Forge")
                .track_focus(&self.focus)
                .bg(theme.background)
                .on_action(cx.listener(|this, _: &RefreshForge, _, cx| this.refresh(true, cx)))
                .on_action(cx.listener(|this, _: &SelectNextItem, _, cx| this.step(1, cx)))
                .on_action(cx.listener(|this, _: &SelectPreviousItem, _, cx| this.step(-1, cx)))
                .child(self.render_dock_bar(cx))
                .child(div().flex_1().min_h_0().child(body));
        }
        let body = match self.render_blocked(cx) {
            Some(blocked) => v_flex().flex_1().min_h_0().child(blocked).into_any_element(),
            None => match self.page {
                Page::PullRequests => list::render_pull_requests(self, window, cx),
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

/// Whether a merge failed because its pinned head commit is no longer the
/// branch's (gh's `--match-head-commit`, GitLab's `sha`).
pub(crate) fn is_head_moved(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("head branch was modified") || lower.contains("sha does not match") || lower.contains("expected head")
}

#[cfg(test)]
mod tests {
    use orbit_proto::ProjectId;

    use super::{PROJECT_SEARCH_THRESHOLD, project_labels};

    #[test]
    fn an_address_opens_the_right_item_beside_a_thread() {
        use orbit_proto::{ForgeKind, ForgeRepo, TrackerKind};

        use super::{PrTab, docked_issue, docked_pull_request, landing, reads_through_link};
        assert_eq!(docked_pull_request("https://github.com/acme/widgets/pull/42/files#diff-1"), Some(42));
        assert_eq!(docked_pull_request("https://gitlab.com/g/app/-/merge_requests/7"), Some(7));
        assert_eq!(docked_pull_request("https://github.com/acme/widgets/issues/3"), None);
        assert_eq!(docked_issue("https://github.com/acme/widgets/issues/3", "#3"), Some((TrackerKind::GitHub, "#3".into())));
        assert_eq!(docked_issue("https://gitlab.com/g/app/-/issues/9", ""), Some((TrackerKind::GitLab, "#9".into())));
        assert_eq!(docked_issue("https://linear.app/acme/issue/eng-7/fix-the-header", ""), Some((TrackerKind::Linear, "ENG-7".into())));
        assert_eq!(docked_issue("https://acme.atlassian.net/browse/OPS-12", ""), Some((TrackerKind::Jira, "OPS-12".into())));
        assert_eq!(docked_issue("https://linear.app/acme/view/123", "ENG-8"), Some((TrackerKind::Linear, "ENG-8".into())), "the link's own key");
        assert_eq!(docked_issue("https://example.com/somewhere", "X-1"), None);
        // A pull request address lands on the part it points at.
        assert_eq!(landing("https://github.com/acme/widgets/pull/42#issuecomment-5"), (PrTab::Overview, Some("issuecomment-5".into())));
        assert_eq!(landing("https://github.com/acme/widgets/pull/42/files"), (PrTab::Code, None));
        assert_eq!(landing("https://github.com/acme/widgets/pull/42/files#diff-AB12"), (PrTab::Code, Some("diff-ab12".into())));
        assert_eq!(landing("https://github.com/acme/widgets/pull/42#how-to-test"), (PrTab::Overview, None));
        // The project's own repository is read through the project; another
        // one through this machine's sign-in for it.
        let repo = |path: &str| ForgeRepo { kind: ForgeKind::GitHub, host: "github.com".into(), path: path.into(), web_url: String::new(), remote: "origin".into() };
        assert!(!reads_through_link(Some(&repo("acme/widgets")), &repo("Acme/Widgets")));
        assert!(reads_through_link(Some(&repo("acme/widgets")), &repo("acme/other")));
        assert!(reads_through_link(None, &repo("acme/widgets")), "a project without a hosted repository");
    }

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
