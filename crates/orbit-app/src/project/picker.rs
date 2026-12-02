//! Where a new thread works, chosen under Home's composer: the project's
//! checkout, a new worktree (from a base branch picked in a searchable list,
//! loaded only when a worktree is chosen), or a worktree another thread
//! already works in ("Previous worktree ▸", with each one's branch, age and
//! uncommitted changes).
//!
//! The thread menu and the palette start the same choice from a thread:
//! "New thread in this worktree" and "New thread on {branch}"
//! ([`NewThreadFrom`]).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;

/// Starts a new thread from `thread`: in its worktree (`same_worktree`), or
/// in a new worktree whose branch starts from the thread's branch.
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = orbit, no_json)]
pub struct NewThreadFrom {
    pub thread: u64,
    pub same_worktree: bool,
}

/// Previous worktrees the menu lists at most.
const PREVIOUS: usize = 12;

/// Where the next thread works.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Checkout,
    NewWorktree,
    Existing { path: String, branch: Option<String> },
}

pub enum PickerEvent {
    /// The place changed; the composer's context line follows.
    Changed,
}

type BranchSelect = SelectState<SearchableVec<SharedString>>;

pub struct WorkspacePicker {
    app: Entity<AppState>,
    project: Option<ProjectId>,
    place: Place,
    /// Picked by the user; Settings and the project no longer decide.
    touched: bool,
    /// The project's worktrees, newest first.
    previous: Vec<WorktreeEntry>,
    /// The worktree folders of the project's threads when `previous` was
    /// read, so it is read again when they change.
    previous_key: Option<(ProjectId, Vec<String>)>,
    /// The base-branch list, made once a worktree is chosen for a project.
    branches: Option<(ProjectId, Entity<BranchSelect>)>,
    loading_branches: bool,
    /// The base the new worktree starts from; `None`: the project's.
    base: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PickerEvent> for WorkspacePicker {}

impl WorkspacePicker {
    pub fn new(app: Entity<AppState>, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self {
            app,
            project: None,
            place: Place::Checkout,
            touched: false,
            previous: Vec::new(),
            previous_key: None,
            branches: None,
            loading_branches: false,
            base: None,
            _subscriptions: Vec::new(),
        }
    }

    pub fn place(&self) -> &Place {
        &self.place
    }

    /// The engine's form of the choice.
    pub fn thread_place(&self) -> ThreadPlace {
        match &self.place {
            Place::Checkout => ThreadPlace::Checkout,
            Place::NewWorktree => ThreadPlace::NewWorktree { base: self.base.clone() },
            Place::Existing { path, .. } => ThreadPlace::Worktree { path: path.clone() },
        }
    }

    /// The branch the composer's context line shows for this choice, when
    /// the picker doesn't show it itself.
    pub fn shows_branch(&self) -> bool {
        !matches!(self.place, Place::Checkout)
    }

    /// Follows the project Home works in. Until the user picks, a new
    /// worktree or the checkout follows `default_worktree`.
    pub fn set_project(&mut self, project: Option<ProjectId>, default_worktree: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project;
            // Another project's worktree or base means nothing here.
            if matches!(self.place, Place::Existing { .. }) {
                self.place = Place::Checkout;
                self.touched = false;
            }
            self.base = None;
        }
        if !self.touched {
            let place = if default_worktree { Place::NewWorktree } else { Place::Checkout };
            if self.place != place {
                self.place = place;
                cx.emit(PickerEvent::Changed);
            }
        }
        self.refresh_previous(cx);
        if self.place == Place::NewWorktree {
            self.load_branches(window, cx);
        }
        cx.notify();
    }

    /// Picks a place (the menu, or a thread's "New thread…" commands);
    /// `base` sets a new worktree's starting branch.
    pub fn choose(&mut self, place: Place, base: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.touched = true;
        self.place = place;
        if base.is_some() {
            self.base = base;
        }
        if self.place == Place::NewWorktree {
            self.load_branches(window, cx);
            self.select_base(window, cx);
        }
        cx.emit(PickerEvent::Changed);
        cx.notify();
    }

    /// `mod+shift+x`: the checkout, then a new worktree, in turn.
    pub fn cycle_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = next_place(&self.place);
        self.choose(next, None, window, cx);
    }

    /// `mod+shift+l`: the worktree another thread used last. False when
    /// there is none.
    pub fn use_previous(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(entry) = self.previous.first().cloned() else { return false };
        self.choose(Place::Existing { path: entry.path, branch: entry.branch }, None, window, cx);
        true
    }

    /// `mod+shift+g`: a new worktree, with its base branch list focused
    /// once it has loaded.
    pub fn pick_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.place != Place::NewWorktree {
            self.choose(Place::NewWorktree, None, window, cx);
        }
        if let Some((_, select)) = &self.branches {
            let focus = select.read(cx).focus_handle(cx);
            focus.focus(window, cx);
        }
    }

    /// The next thread follows the defaults again (after it started).
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.touched = false;
        self.base = None;
        self.previous_key = None;
        cx.notify();
    }

    /// Reads the project's worktrees again when its threads' folders changed.
    fn refresh_previous(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project else {
            self.previous.clear();
            self.previous_key = None;
            return;
        };
        let mut paths: Vec<String> = self
            .app
            .read(cx)
            .state()
            .threads
            .values()
            .filter(|t| t.project == Some(project))
            .filter_map(|t| t.workspace.worktree.clone())
            .collect();
        paths.sort();
        paths.dedup();
        let key = Some((project, paths));
        if self.previous_key == key {
            return;
        }
        self.previous_key = key;
        let task = self.app.update(cx, |app, cx| {
            app.call(Command::Workspace(WorkspaceCommand::Worktrees { project: Some(project) }), cx)
        });
        cx.spawn(async move |this, cx| {
            let Ok(Reply::Workspace(WorkspaceReply::Worktrees(entries))) = task.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.project != Some(project) {
                    return;
                }
                this.previous = previous_worktrees(entries);
                cx.notify();
            });
        })
        .detach();
    }

    /// Lazily: the branches load the first time a worktree is chosen for
    /// the project, not before.
    fn load_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project else { return };
        if self.loading_branches || self.branches.as_ref().is_some_and(|(p, _)| *p == project) {
            return;
        }
        self.loading_branches = true;
        let task = self.app.update(cx, |app, cx| app.call(Command::Branches { project }, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading_branches = false;
                if this.project != Some(project) {
                    return;
                }
                let Ok(Reply::Branches { all, .. }) = result else {
                    this.branches = None;
                    cx.notify();
                    return;
                };
                let names = sort_branches(all);
                let select = cx.new(|cx| SelectState::new(SearchableVec::new(names), None, window, cx).searchable(true));
                this._subscriptions.push(cx.subscribe(&select, |this, _, event: &SelectEvent<SearchableVec<SharedString>>, cx| {
                    let SelectEvent::Confirm(value) = event;
                    this.base = value.as_ref().map(|v| v.to_string());
                    this.touched = true;
                    cx.notify();
                }));
                this.branches = Some((project, select));
                this.select_base(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows the chosen base (or the project's) as the list's value.
    fn select_base(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, select)) = self.branches.clone() else { return };
        let base = self.base.clone().or_else(|| self.project_base(cx));
        let Some(base) = base else { return };
        select.update(cx, |select, cx| {
            let value = SharedString::from(base);
            select.set_selected_value(&value, window, cx);
        });
    }

    fn project_base(&self, cx: &App) -> Option<String> {
        let project = self.project?;
        self.app.read(cx).state().projects.iter().find(|p| p.id == project)?.base_branch.clone()
    }

    fn render_menu_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let (icon, label): (Icon, SharedString) = match &self.place {
            Place::Checkout => (Icon::new(IconName::Folder), "Current checkout".into()),
            Place::NewWorktree => (Icon::new(Lucide::GitFork), "New worktree".into()),
            Place::Existing { path, branch } => (Icon::new(Lucide::FolderClock), worktree_label(path, branch.as_deref()).into()),
        };
        let place = self.place.clone();
        let previous = self.previous.clone();
        Button::new("workspace-choice").ghost().xsmall().icon(icon).label(label).dropdown_menu(move |menu, window, cx| {
            let choose = |place: Place| {
                let this = this.clone();
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let place = place.clone();
                    let _ = this.update(cx, |this, cx| this.choose(place, None, window, cx));
                }
            };
            let menu = menu
                .item(
                    PopupMenuItem::new("Current checkout — work in the project folder")
                        .checked(place == Place::Checkout)
                        .on_click(choose(Place::Checkout)),
                )
                .item(
                    PopupMenuItem::new("New worktree — an isolated branch and folder")
                        .checked(place == Place::NewWorktree)
                        .on_click(choose(Place::NewWorktree)),
                );
            if previous.is_empty() {
                return menu.item(PopupMenuItem::new("No previous worktrees").disabled(true));
            }
            let (entries, current, this) = (previous.clone(), place.clone(), this.clone());
            // The rows above use the check column alone; an icon here would sit in it.
            menu.submenu("Previous worktree", window, cx, move |mut menu, _, _| {
                let now = now_ms();
                for entry in &entries {
                    let target = Place::Existing { path: entry.path.clone(), branch: entry.branch.clone() };
                    let checked = matches!(&current, Place::Existing { path, .. } if *path == entry.path);
                    let (title, detail) = (worktree_label(&entry.path, entry.branch.as_deref()), worktree_detail(entry, now));
                    let this = this.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            let muted = cx.theme().muted_foreground;
                            v_flex()
                                .py_0p5()
                                .child(div().text_sm().child(title.clone()))
                                .child(div().text_xs().text_color(muted).child(detail.clone()))
                        })
                        .checked(checked)
                        .on_click(move |_, window, cx| {
                            let target = target.clone();
                            let _ = this.update(cx, |this, cx| this.choose(target, None, window, cx));
                        }),
                    );
                }
                menu
            })
        })
    }
}

impl Render for WorkspacePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = (self.place == Place::NewWorktree).then(|| match &self.branches {
            Some((project, select)) if Some(*project) == self.project => Select::new(select)
                .xsmall()
                .appearance(false)
                .title_prefix("from ")
                .menu_width(px(280.))
                .search_placeholder("Find a branch")
                .placeholder("from the base branch")
                .accessibility_label("Base branch")
                .into_any_element(),
            _ if self.loading_branches => Spinner::new().xsmall().into_any_element(),
            _ => div().into_any_element(),
        });
        // A folder holding several repositories: which ones the worktree
        // checks out.
        let repos = (self.place == Place::NewWorktree)
            .then_some(self.project)
            .flatten()
            .and_then(|project| super::worktree_prefs::repo_control(&self.app, project, cx));
        h_flex().gap_1().child(self.render_menu_button(cx)).children(base).children(repos)
    }
}

/// Where [`WorkspacePicker::cycle_place`] goes from `place`.
fn next_place(place: &Place) -> Place {
    match place {
        Place::Checkout => Place::NewWorktree,
        Place::NewWorktree | Place::Existing { .. } => Place::Checkout,
    }
}

/// The host after `active` in `hosts`, round; `None` with one host or none.
pub fn next_host<'a>(hosts: &'a [String], active: &str) -> Option<&'a String> {
    if hosts.len() < 2 {
        return None;
    }
    let at = hosts.iter().position(|h| h == active).map_or(0, |ix| ix + 1);
    hosts.get(at % hosts.len())
}

/// The worktrees the menu offers: on disk, newest first, a dozen at most.
fn previous_worktrees(entries: Vec<WorktreeEntry>) -> Vec<WorktreeEntry> {
    let mut entries: Vec<WorktreeEntry> = entries.into_iter().filter(|e| e.exists).collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.active_ms));
    entries.truncate(PREVIOUS);
    entries
}

/// Local branches first, then remote ones, as the engine lists them
/// (`refs/heads` before `refs/remotes`, each by name): a name's slash
/// doesn't say which it is (`feature/login`, `origin/main`).
fn sort_branches(all: Vec<String>) -> Vec<SharedString> {
    let mut seen = std::collections::HashSet::new();
    all.into_iter().filter(|b| seen.insert(b.clone())).map(SharedString::from).collect()
}

/// A worktree by its branch, else its folder's name.
pub fn worktree_label(path: &str, branch: Option<&str>) -> String {
    match branch {
        Some(branch) => branch.to_owned(),
        None => std::path::Path::new(path).file_name().map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned()),
    }
}

/// `3h ago · 2 uncommitted`, `kept · clean`.
fn worktree_detail(entry: &WorktreeEntry, now: u64) -> String {
    let age = if entry.active_ms == 0 { "No thread".to_owned() } else { format!("{} ago", crate::format::relative_time(entry.active_ms, now)) };
    let age = if age == "now ago" { "Just now".to_owned() } else { age };
    let changes = match entry.changed {
        Some(0) => "clean".to_owned(),
        Some(1) => "1 uncommitted change".to_owned(),
        Some(n) => format!("{n} uncommitted changes"),
        None => "status unknown".to_owned(),
    };
    format!("{age} · {changes}")
}

/// Palette rows for the current thread: "New thread in this worktree" and
/// "New thread on {branch}".
pub fn palette_commands(state: &orbit_net::state::ClientState, thread: ThreadId) -> Vec<(String, Icon, Box<dyn Action>)> {
    let Some(record) = state.threads.get(&thread) else { return Vec::new() };
    new_thread_commands(record)
        .into_iter()
        .map(|(label, same_worktree)| {
            let action: Box<dyn Action> = Box::new(NewThreadFrom { thread: thread.0, same_worktree });
            (label, Icon::new(Lucide::MessageSquarePlus), action)
        })
        .collect()
}

/// The "New thread…" commands a thread offers, with whether each keeps
/// its worktree.
pub fn new_thread_commands(thread: &Thread) -> Vec<(String, bool)> {
    if thread.project.is_none() {
        return Vec::new();
    }
    let mut commands = Vec::new();
    if thread.workspace.worktree.is_some() {
        commands.push(("New thread in this worktree".to_owned(), true));
    }
    if let Some(branch) = &thread.workspace.branch {
        commands.push((format!("New thread on {branch}"), false));
    }
    commands
}

/// The place and base a "New thread…" command sets up on Home.
pub fn place_from(thread: &Thread, same_worktree: bool) -> (Place, Option<String>) {
    match (&thread.workspace.worktree, same_worktree) {
        (Some(path), true) => (Place::Existing { path: path.clone(), branch: thread.workspace.branch.clone() }, None),
        _ => (Place::NewWorktree, thread.workspace.branch.clone()),
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` attribute would shadow the built-in one.
    use super::{Place, new_thread_commands, place_from, previous_worktrees, sort_branches, worktree_detail, worktree_label};
    use gpui_kit::SharedString;
    use orbit_proto::{ProjectId, Thread, Workspace, WorktreeEntry};

    #[test]
    fn the_workspace_key_alternates_and_the_host_key_goes_round() {
        use super::{next_host, next_place};
        assert_eq!(next_place(&Place::Checkout), Place::NewWorktree);
        assert_eq!(next_place(&Place::NewWorktree), Place::Checkout);
        assert_eq!(next_place(&Place::Existing { path: "/w".into(), branch: None }), Place::Checkout);
        let hosts: Vec<String> = ["local", "box", "wsl"].map(String::from).to_vec();
        assert_eq!(next_host(&hosts, "local").map(String::as_str), Some("box"));
        assert_eq!(next_host(&hosts, "wsl").map(String::as_str), Some("local"));
        assert_eq!(next_host(&hosts, "gone").map(String::as_str), Some("local"));
        assert_eq!(next_host(&hosts[..1], "local"), None);
    }

    fn entry(path: &str, active_ms: u64, exists: bool, changed: Option<u32>) -> WorktreeEntry {
        WorktreeEntry { path: path.into(), active_ms, exists, changed, branch: Some(format!("orbit/{path}")), ..Default::default() }
    }

    #[test]
    fn previous_worktrees_are_the_ones_on_disk_newest_first() {
        let list = previous_worktrees(vec![entry("a", 1, true, Some(0)), entry("b", 3, false, None), entry("c", 2, true, Some(2))]);
        assert_eq!(list.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), vec!["c", "a"]);
        assert_eq!(worktree_detail(&list[0], 2 + 3 * 3_600_000), "3h ago · 2 uncommitted changes");
        assert_eq!(worktree_detail(&entry("k", 0, true, Some(0)), 10), "No thread · clean");
        assert_eq!(worktree_label("/x/trees/orbit-1", None), "orbit-1");
    }

    #[test]
    fn local_branches_stay_before_remote_ones() {
        // As the engine lists them: local (slashes and all), then remote.
        let sorted = sort_branches(vec!["feature/login".into(), "main".into(), "orbit/abc".into(), "origin/main".into(), "main".into()]);
        assert_eq!(sorted, vec![SharedString::from("feature/login"), "main".into(), "orbit/abc".into(), "origin/main".into()]);
    }

    #[test]
    fn a_thread_offers_its_worktree_and_its_branch() {
        let mut thread = Thread { project: Some(ProjectId(1)), ..Default::default() };
        assert!(new_thread_commands(&thread).is_empty());
        thread.workspace.branch = Some("main".into());
        assert_eq!(new_thread_commands(&thread), vec![("New thread on main".to_owned(), false)]);
        thread.workspace = Workspace { branch: Some("orbit/x".into()), worktree: Some("/w/x".into()), port_base: Some(1) };
        assert_eq!(new_thread_commands(&thread).len(), 2);
        assert_eq!(place_from(&thread, true).0, Place::Existing { path: "/w/x".into(), branch: Some("orbit/x".into()) });
        assert_eq!(place_from(&thread, false), (Place::NewWorktree, Some("orbit/x".into())));
        thread.project = None;
        assert!(new_thread_commands(&thread).is_empty(), "worktrees need a project");
    }
}
