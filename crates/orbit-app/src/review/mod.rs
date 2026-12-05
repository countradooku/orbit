//! Review: what the agent changed, file by file and hunk by hunk.
//!
//! A sheet at the trailing edge keeps the thread visible beside it. One
//! request fetches the whole patch for a scope (a turn, every turn since one,
//! the whole thread, uncommitted work, or the branch against any base), and
//! it is parsed off the UI thread. Files are listed in a filterable tree that
//! drives the diff; every hunk carries a marker to mark it reviewed, revert
//! it or comment on it; reverts can be undone; comments go back to the agent
//! as one follow-up message with file, lines and the quoted change. Scopes
//! that reach the working tree refresh live while the agent works. A thread
//! keeps its scope between sheets and restarts, and each scope where the
//! reader was; nested repositories of the workspace are picked from a
//! menu, and whitespace-only changes can be hidden.

pub mod branch;
mod commit;
mod dialogs;
mod model;
mod perf;
pub mod scopes;
mod state;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::diff::{
    Diff, DiffAnnotation, DiffDecoration, DiffFile, DiffGutterMarker, DiffHoverHighlight, DiffInlineUnit, DiffLinePosition,
    DiffLineRange, DiffMode, DiffSide, DiffSpanHighlight, DiffState,
};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::tree::{TreeEvent, TreeState, tree};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Placement, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::diff::Side;
use orbit_proto::*;

pub use branch::banner as branch_banner;
pub use dialogs::{confirm_restore, resend_edited};
pub use scopes::ReviewShellPrefs;
pub(crate) use model::breakdown_text;
use model::{Comment, ReviewData};
use state::{ReviewMarks, prefs, update_prefs};

use crate::app_state::{AppEvent, AppState};
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

gpui_kit::actions!(
    review,
    [
        NextFile, PreviousFile, NextChange, PreviousChange, ToggleViewed, ToggleWrap, ToggleFileTree, SendComments, Refresh,
        /// Finds text across every loaded file of the diff.
        FindInDiff,
        /// Closes Find in diff.
        CloseFind
    ]
);

/// Matches Find in diff marks at most.
const FIND_LIMIT: usize = 5_000;

const CONTEXT: &str = "Review";
/// Live refreshes are at most this frequent while files keep changing.
const LIVE_INTERVAL: Duration = Duration::from_millis(400);
/// A hovered line this recent is where the reader is; refreshes keep it.
const HOVER_ANCHOR: Duration = Duration::from_secs(20);

fn bind_keys(cx: &mut App) {
    struct Bound;
    impl Global for Bound {}
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    cx.bind_keys([
        KeyBinding::new("alt-down", NextFile, Some(CONTEXT)),
        KeyBinding::new("alt-up", PreviousFile, Some(CONTEXT)),
        KeyBinding::new("f7", NextChange, Some(CONTEXT)),
        KeyBinding::new("shift-f7", PreviousChange, Some(CONTEXT)),
        KeyBinding::new("alt-v", ToggleViewed, Some(CONTEXT)),
        KeyBinding::new("alt-z", ToggleWrap, Some(CONTEXT)),
        KeyBinding::new("alt-b", ToggleFileTree, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-enter", SendComments, Some(CONTEXT)),
        KeyBinding::new("f5", Refresh, Some(CONTEXT)),
        KeyBinding::new(crate::actions::platform("cmd-f", "ctrl-f"), FindInDiff, Some(CONTEXT)),
        KeyBinding::new("escape", CloseFind, Some("ReviewFind")),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([KeyBinding::new("cmd-shift-enter", SendComments, Some(CONTEXT))]);
}

/// Which part of the thread's work the sheet shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Turn,
    Thread,
    Uncommitted,
    Branch,
    /// One local commit, against its first parent.
    Commit,
}

const SCOPES: [(Scope, &str); 5] = [
    (Scope::Turn, "Turn"),
    (Scope::Thread, "All turns"),
    (Scope::Uncommitted, "Uncommitted"),
    (Scope::Branch, "Branch"),
    (Scope::Commit, "Commits"),
];

impl Scope {
    /// The scope reads git history, so a folder that isn't a repository
    /// has nothing to show for it (turns use Orbit's own checkpoints).
    fn needs_git(self) -> bool {
        matches!(self, Scope::Uncommitted | Scope::Branch | Scope::Commit)
    }
}

type BranchSelect = SelectState<SearchableVec<SharedString>>;

/// Find in diff: the query box and its matches over the loaded files.
struct Find {
    input: Entity<InputState>,
    matches: Rc<Vec<model::FindMatch>>,
    /// The match gone to, an index into `matches`.
    current: usize,
    _sub: Subscription,
}

/// A comment being written or edited, shown as an annotation with an editor.
struct Draft {
    comment: Comment,
    input: Entity<TextareaState>,
    /// The saved comment this edits, restored on cancel.
    original: Option<Comment>,
    _sub: Subscription,
}

pub struct ReviewView {
    app: Entity<AppState>,
    thread: ThreadId,
    focus: FocusHandle,

    scope: Scope,
    /// `None` follows the latest turn.
    turn: Option<u32>,
    /// With [`Scope::Turn`]: the turn and everything after it.
    through_now: bool,
    base: Option<SharedString>,
    branches: Option<Entity<BranchSelect>>,
    /// With [`Scope::Commit`]: the commit shown.
    commit: Option<SharedString>,
    /// The branch's commits, read when the commit scope is first picked.
    commits: Option<Rc<CommitList>>,
    /// The nested repository shown (relative path); empty is the
    /// workspace's own.
    repo: String,
    /// The workspace's nested repositories, from the last diff.
    repos: Vec<String>,
    /// Whitespace-only changes are left out.
    ignore_whitespace: bool,
    /// The last diff stopped at the size limit.
    truncated: bool,
    /// Files the turn's diff left out: a pull, merge or rebase brought them.
    left_out: Vec<String>,
    /// The scope (and repository) whose files are shown, and where the
    /// reader was in the one being opened.
    shown_key: Option<String>,
    pending_place: Option<scopes::Place>,

    diff: Entity<DiffState>,
    data: Rc<ReviewData>,
    error: Option<String>,
    /// `error` is the engine failing to read the changes, not a scope
    /// waiting for a pick.
    load_failed: bool,
    loading: bool,
    reload: bool,
    generation: u64,
    last_load: Option<Instant>,
    /// The next files shown are a new scope, not a refresh of the same one.
    fresh: bool,
    /// Turn count and busy state last seen, to follow a finishing turn.
    seen: (u32, bool),

    tree: Entity<TreeState>,
    filter: Entity<InputState>,
    filter_text: String,
    collapsed: HashSet<SharedString>,
    split: Entity<ResizableState>,
    /// Indexes into `data.files` shown after filtering, in order.
    visible: Vec<usize>,
    hide_tests: bool,
    /// Files the filter keeps that the hide-tests setting hides.
    hidden_tests: usize,
    /// Files shown since the scope opened; only new ones start collapsed
    /// for being large or generated, so a refresh never folds one back.
    seen_files: HashSet<SharedString>,
    /// Files shown whole (every line, with the unchanged ones folded), by
    /// path, with the fingerprint of the patch they were read for.
    whole: HashMap<SharedString, (u64, DiffFile)>,
    /// A file to select once the first files arrive, as a tool reported it
    /// (absolute or relative to the repository).
    reveal: Option<String>,
    /// The color-blind palette is in use (follows the saved setting).
    colorblind: bool,
    selected: Option<SharedString>,
    hovered: Rc<RefCell<Option<(DiffLinePosition, Instant)>>>,

    reviewed: Rc<HashSet<u64>>,
    /// Hunks reverted from this sheet: hunk id → the patch that undoes it.
    reverted: Rc<HashMap<u64, String>>,
    comments: Rc<Vec<Comment>>,
    drafts: Vec<Draft>,
    next_comment: u64,
    palette: Option<Rc<Palette>>,
    /// Each turn's opening message from the whole log, for turns the
    /// thread has not paged in (`Command::TurnPrompts`), and the turn count
    /// they were asked for.
    prompts: HashMap<u32, String>,
    prompts_asked: Option<u32>,
    _prompts: Task<()>,
    perf: Option<perf::PerfLog>,
    load_started: Option<Instant>,
    find: Option<Find>,
    _subs: Vec<Subscription>,
}

/// The color-blind palette's paint for the current files.
struct Palette {
    key: (u64, usize, bool),
    decorations: Vec<DiffDecoration>,
    spans: Vec<DiffSpanHighlight>,
}

impl ReviewView {
    pub fn new(app: Entity<AppState>, thread: ThreadId, scope: Option<DiffScope>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let p = prefs(cx);
        let split = crate::settings::get(cx).review.split;
        let diff = cx.new(|cx| {
            DiffState::new(Vec::new(), cx)
                .with_mode(if split { DiffMode::Split } else { DiffMode::Unified })
                .with_inline_unit((!p.colorblind).then_some(DiffInlineUnit::Word))
        });
        let tree = cx.new(|cx| TreeState::new(cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files").clean_on_escape());
        crate::voice::register_field(crate::voice::Field::input(&filter), cx);
        let panes = cx.new(|_| ResizableState::default());
        let mut subs = vec![
            cx.subscribe(&filter, |this, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.filter_text = input.read(cx).value().to_string();
                    this.apply_filter(cx);
                }
            }),
            cx.observe(&tree, |this, tree, cx| {
                let path = tree.read(cx).selected_entry().and_then(|e| model::item_path(&e.item().id).map(SharedString::from));
                if let Some(path) = path
                    && this.selected.as_ref() != Some(&path)
                {
                    this.selected = Some(path.clone());
                    this.diff.update(cx, |d, cx| d.scroll_to_file(&path, cx));
                    cx.notify();
                }
            }),
            cx.subscribe(&tree, |this, _, ev: &TreeEvent, _| match ev {
                TreeEvent::Collapsed(id) => {
                    this.collapsed.insert(id.clone());
                }
                TreeEvent::Expanded(id) => {
                    this.collapsed.remove(id);
                }
            }),
            cx.subscribe(&app, |this, _, ev: &AppEvent, cx| {
                if let AppEvent::Workspace(thread) = ev
                    && *thread == this.thread
                    && this.follows_working_tree(cx)
                {
                    this.refresh_live(cx);
                }
            }),
        ];
        subs.push(cx.observe(&app, |this, _, cx| this.thread_changed(cx)));
        // Settings → Review can change while the sheet is open.
        subs.push(cx.observe_global::<crate::settings::SettingsModel>(|this, cx| this.sync_saved_prefs(cx)));

        let (reviewed, comments) =
            ReviewMarks::read(cx, thread, |m| (Rc::new(m.reviewed.clone()), Rc::new(m.comments.clone())));
        let next_comment = comments.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        let t = app.read(cx).state().threads.get(&thread).cloned();
        let turns = t.as_ref().map(|t| t.turns).unwrap_or(0);
        let shell = crate::prefs::get(cx).review.clone();
        // Without a scope asked for, the one the thread showed last.
        let (scope, repo) = match scope {
            Some(scope) => (Some(scope), String::new()),
            None => scopes::recall(&shell.scopes, thread).unwrap_or_default(),
        };
        let busy = t.as_ref().is_some_and(|t| t.status.is_busy());
        let mut view = Self {
            app,
            thread,
            focus: cx.focus_handle(),
            scope: if turns > 0 { Scope::Turn } else { Scope::Uncommitted },
            turn: None,
            through_now: false,
            base: None,
            branches: None,
            commit: None,
            commits: None,
            repo,
            repos: Vec::new(),
            ignore_whitespace: shell.ignore_whitespace,
            truncated: false,
            left_out: Vec::new(),
            shown_key: None,
            pending_place: None,
            diff,
            data: Rc::new(ReviewData::empty()),
            error: None,
            load_failed: false,
            loading: false,
            reload: false,
            generation: 0,
            last_load: None,
            fresh: true,
            seen: (turns, busy),
            tree,
            filter,
            filter_text: String::new(),
            collapsed: HashSet::new(),
            split: panes,
            visible: Vec::new(),
            hide_tests: p.hide_tests,
            hidden_tests: 0,
            seen_files: HashSet::new(),
            whole: HashMap::new(),
            reveal: None,
            colorblind: p.colorblind,
            selected: None,
            hovered: Rc::default(),
            reviewed,
            reverted: Rc::default(),
            comments,
            drafts: Vec::new(),
            next_comment,
            palette: None,
            prompts: HashMap::new(),
            prompts_asked: None,
            _prompts: Task::ready(()),
            perf: perf::PerfLog::from_env(),
            load_started: None,
            find: None,
            _subs: subs,
        };
        match scope {
            Some(DiffScope::Turn(n)) => (view.scope, view.turn) = (Scope::Turn, Some(n)),
            Some(DiffScope::SinceTurn(n)) => (view.scope, view.turn, view.through_now) = (Scope::Turn, Some(n), true),
            Some(DiffScope::Thread) => view.scope = Scope::Thread,
            Some(DiffScope::Uncommitted) => view.scope = Scope::Uncommitted,
            Some(DiffScope::Base(base)) => (view.scope, view.base) = (Scope::Branch, Some(base.into())),
            Some(DiffScope::Commit(sha)) => (view.scope, view.commit) = (Scope::Commit, Some(sha.into())),
            None => {}
        }
        if view.scope.needs_git() && !view.is_repo(cx) {
            view.scope = Scope::Turn;
        }
        if view.scope == Scope::Branch {
            view.load_branches(window, cx);
        }
        if view.scope == Scope::Commit {
            view.load_commits(cx);
        }
        view.load(cx);
        view
    }

    // ── Thread facts ─────────────────────────────────────────────────────

    fn thread_record(&self, cx: &App) -> Option<Thread> {
        self.app.read(cx).state().threads.get(&self.thread).cloned()
    }

    /// The checkout is a git repository, or its status isn't known yet.
    fn is_repo(&self, cx: &App) -> bool {
        branch::live_git(self.app.read(cx), self.thread).is_none_or(|s| s.repo)
    }

    /// The scopes the sheet offers: the git ones only in a repository.
    fn scopes(&self, cx: &App) -> Vec<(Scope, &'static str)> {
        let repo = self.is_repo(cx);
        SCOPES.into_iter().filter(|(s, _)| repo || !s.needs_git()).collect()
    }

    fn turns(&self, cx: &App) -> u32 {
        self.app.read(cx).state().threads.get(&self.thread).map(|t| t.turns).unwrap_or(0)
    }

    fn turn_number(&self, cx: &App) -> u32 {
        self.turn.unwrap_or_else(|| self.turns(cx)).max(1)
    }

    fn project(&self, cx: &App) -> Option<Project> {
        let state = self.app.read(cx).state();
        let project = state.threads.get(&self.thread)?.project?;
        state.projects.iter().find(|p| p.id == project).cloned()
    }

    /// Where the thread's files are on disk.
    fn root(&self, cx: &App) -> Option<std::path::PathBuf> {
        let thread = self.thread_record(cx)?;
        if let Some(worktree) = thread.workspace.worktree {
            return Some(worktree.into());
        }
        self.project(cx).map(|p| p.path.into())
    }

    fn diff_scope(&self, cx: &App) -> Option<DiffScope> {
        Some(match self.scope {
            Scope::Turn if self.through_now => DiffScope::SinceTurn(self.turn_number(cx)),
            Scope::Turn => DiffScope::Turn(self.turn_number(cx)),
            Scope::Thread => DiffScope::Thread,
            Scope::Uncommitted => DiffScope::Uncommitted,
            Scope::Branch => DiffScope::Base(self.base.clone()?.to_string()),
            Scope::Commit => DiffScope::Commit(self.commit.clone()?.to_string()),
        })
    }

    /// The scope as the thread remembers it: following the latest turn is
    /// remembered as that, not as the turn it shows now.
    fn saved_key(&self, cx: &App) -> String {
        match self.scope {
            Scope::Turn if self.turn.is_none() && !self.through_now => scopes::scope_key(None),
            _ => scopes::scope_key(self.diff_scope(cx).as_ref()),
        }
    }

    /// Where the reader is now: the recent line under the pointer and the
    /// selected file.
    fn current_place(&self) -> scopes::Place {
        let line = self.hovered.borrow().as_ref().filter(|(_, at)| at.elapsed() < HOVER_ANCHOR).map(|(p, _)| p.clone());
        scopes::Place { line, file: self.selected.clone() }
    }

    /// A new scope (or repository) is about to show: remember where the
    /// reader was in the old one, find where they were in the new one, and
    /// save it as the thread's scope.
    fn enter_scope(&mut self, cx: &mut Context<Self>) {
        let key = format!("{}@{}", self.saved_key(cx), self.repo);
        if self.shown_key.as_ref() == Some(&key) {
            return;
        }
        if let Some(old) = self.shown_key.take() {
            scopes::ScrollMemory::save(cx, self.thread, old, self.current_place());
        }
        self.pending_place = scopes::ScrollMemory::get(cx, self.thread, &key);
        self.shown_key = Some(key);
        let live: HashSet<u64> = self.app.read(cx).state().threads.values().filter(|t| !t.archived).map(|t| t.id.0).collect();
        let (thread, saved, repo) = (self.thread, self.saved_key(cx), self.repo.clone());
        crate::prefs::update(cx, |p| scopes::remember(&mut p.review.scopes, thread, saved, repo, |t| live.contains(&t)));
    }

    /// The scope reads the working tree, so it changes as files do.
    fn follows_working_tree(&self, cx: &App) -> bool {
        match self.scope {
            Scope::Turn if !self.through_now => {
                let running = self.thread_record(cx).is_some_and(|t| t.status.is_busy());
                running && self.turn_number(cx) == self.turns(cx)
            }
            _ => true,
        }
    }

    fn thread_changed(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.thread_record(cx) else { return };
        let now = (t.turns, t.status.is_busy());
        if now == self.seen {
            return;
        }
        let was = std::mem::replace(&mut self.seen, now);
        // Following the latest turn: a new turn, or the end of one (its
        // snapshot lands a moment later), shows the latest state.
        if self.scope == Scope::Turn && self.turn.is_none() || self.scope == Scope::Thread || was.0 != now.0 {
            self.load(cx);
        }
        cx.notify();
    }

    // ── Loading ──────────────────────────────────────────────────────────

    fn load(&mut self, cx: &mut Context<Self>) {
        self.ask_prompts(cx);
        if self.loading {
            self.reload = true;
            return;
        }
        self.load_failed = false;
        let Some(scope) = self.diff_scope(cx) else {
            self.error = Some(if self.scope == Scope::Commit { "Pick a commit to show." } else { "Pick a branch to compare with." }.into());
            cx.notify();
            return;
        };
        self.enter_scope(cx);
        if matches!(scope, DiffScope::Turn(_) | DiffScope::SinceTurn(_)) && self.turns(cx) == 0 {
            self.error = Some("When the agent changes files in a turn, the changes show here.".into());
            self.set_data(Rc::new(ReviewData::empty()), cx);
            return;
        }
        self.loading = true;
        self.generation += 1;
        let generation = self.generation;
        self.last_load = Some(Instant::now());
        self.load_started = Some(Instant::now());
        let request = DiffRequest { thread: self.thread, scope, ignore_whitespace: self.ignore_whitespace, repo: self.repo.clone() };
        let task = self.app.update(cx, |app, cx| app.call(Command::Review(Box::new(ReviewCommand::Diff(request))), cx));
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(Reply::Review(reply)) => match *reply {
                    ReviewReply::Diff(diff) => {
                        let ReviewDiff { patch, repos, truncated, left_out } = diff;
                        let data = cx.background_spawn(async move { ReviewData::parse(&patch) }).await;
                        let _ = this.update(cx, |this, _| {
                            this.repos = repos;
                            this.truncated = truncated;
                            this.left_out = left_out;
                        });
                        Ok(data)
                    }
                    _ => Err("The engine sent an unexpected reply.".to_owned()),
                },
                Ok(_) => Err("The engine sent an unexpected reply.".to_owned()),
                Err(message) => Err(message),
            };
            let _ = this.update(cx, |this, cx| this.loaded(generation, result, cx));
        })
        .detach();
        cx.notify();
    }

    fn loaded(&mut self, generation: u64, result: Result<ReviewData, String>, cx: &mut Context<Self>) {
        self.loading = false;
        let fetched = self.load_started.take().map(|t| t.elapsed());
        if generation == self.generation {
            match result {
                Ok(data) => {
                    self.error = None;
                    if data.fingerprint != self.data.fingerprint || self.data.is_empty() {
                        let (files, lines) =
                            (data.len(), data.files.iter().map(|f| f.additions + f.deletions).sum::<u32>());
                        let shown = Instant::now();
                        self.set_data(Rc::new(data), cx);
                        if let (Some(perf), Some(fetched)) = (&self.perf, fetched) {
                            perf.write(&format!(
                                "load files={files} changed_lines={lines} fetch+parse={:.1}ms show={:.1}ms",
                                fetched.as_secs_f32() * 1000.,
                                shown.elapsed().as_secs_f32() * 1000.
                            ));
                        }
                    }
                }
                Err(message) => {
                    self.error = Some(message);
                    self.load_failed = true;
                    self.set_data(Rc::new(ReviewData::empty()), cx);
                }
            }
        }
        if std::mem::take(&mut self.reload) {
            self.load(cx);
        }
        cx.notify();
    }

    /// A working-tree change: reload, at most every [`LIVE_INTERVAL`].
    fn refresh_live(&mut self, cx: &mut Context<Self>) {
        let wait = self.last_load.map(|t| LIVE_INTERVAL.saturating_sub(t.elapsed())).unwrap_or_default();
        if wait.is_zero() {
            self.load(cx);
            return;
        }
        if self.reload {
            return;
        }
        self.reload = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if std::mem::take(&mut this.reload) {
                    this.load(cx);
                }
            });
        })
        .detach();
    }

    fn set_data(&mut self, data: Rc<ReviewData>, cx: &mut Context<Self>) {
        // Keep the reader where they were: the line under the pointer, or
        // the selected file.
        let mut anchor = self.hovered.borrow().as_ref().filter(|(_, at)| at.elapsed() < HOVER_ANCHOR).map(|(p, _)| p.clone());
        // A scope opened again shows where the reader left it.
        if let Some(place) = self.pending_place.take() {
            anchor = place.line;
            if place.file.is_some() {
                self.selected = place.file;
            }
        }
        self.data = data;
        self.palette = None;
        // A file shown whole stays whole while its change is the same.
        let data = self.data.clone();
        self.whole.retain(|path, (raw, _)| data.index_of(path).is_some_and(|ix| raw_key(&data.files[ix].raw) == *raw));
        self.compute_visible();
        self.rebuild_tree(cx);
        let views = self.views();
        let selected = self.selected.clone();
        self.diff.update(cx, |d, cx| {
            d.set_files(views, cx);
            match (&anchor, &selected) {
                (Some(pos), _) if d.has_line(pos) => d.scroll_to_line(pos.clone(), cx),
                (_, Some(path)) => d.scroll_to_file(path, cx),
                _ => {}
            }
        });
        // Reviewed files start collapsed, as on a code host; with the
        // "collapse files" setting, every file of a new scope does.
        let fresh = std::mem::take(&mut self.fresh);
        if fresh {
            self.seen_files.clear();
        }
        let collapse_all = fresh && crate::settings::get(cx).review.collapse_files;
        let collapsed: Vec<SharedString> = self
            .visible
            .iter()
            .filter(|&&ix| {
                let f = &self.data.files[ix];
                // Lock files, generated files and huge diffs open on a click.
                let unread = !self.seen_files.contains(&self.data.path(ix))
                    && model::starts_collapsed(f.path(), f.additions + f.deletions).is_some();
                collapse_all || unread || self.data.file_reviewed(ix, &self.reviewed)
            })
            .map(|&ix| self.data.path(ix))
            .collect();
        self.seen_files.extend(self.visible.iter().map(|&ix| self.data.path(ix)));
        if !collapsed.is_empty() {
            self.diff.update(cx, |d, cx| {
                for path in &collapsed {
                    d.set_file_collapsed(path, true, cx);
                }
            });
        }
        // New lines: matches move with them, without jumping.
        if self.find.is_some() {
            self.run_find(false, cx);
        }
        if let Some(wanted) = self.reveal.take() {
            let wanted = wanted.replace('\\', "/");
            let found = self.visible.iter().copied().find(|&ix| {
                let path = self.data.files[ix].path();
                wanted == path || wanted.ends_with(&format!("/{path}"))
            });
            if let Some(ix) = found {
                let path = self.data.path(ix);
                self.diff.update(cx, |d, cx| d.set_file_collapsed(&path, false, cx));
                self.select_file(path, cx);
            }
        }
        cx.notify();
    }

    fn compute_visible(&mut self) {
        let hide_tests = self.hide_tests;
        let query = self.filter_text.trim().to_owned();
        let matching: Vec<usize> =
            (0..self.data.len()).filter(|&ix| query.is_empty() || model::matches_filter(self.data.files[ix].path(), &query)).collect();
        self.visible = matching.iter().copied().filter(|&ix| !(hide_tests && model::is_test_file(self.data.files[ix].path()))).collect();
        self.hidden_tests = matching.len() - self.visible.len();
    }

    /// The display files for the visible ones, whole where shown whole.
    fn views(&self) -> Vec<DiffFile> {
        self.visible
            .iter()
            .map(|&ix| {
                let path = self.data.path(ix);
                self.whole.get(&path).map(|(_, view)| view.clone()).unwrap_or_else(|| self.data.views[ix].clone())
            })
            .collect()
    }

    /// Reads file `ix` again with every line, so the unchanged lines between
    /// its changes can be unfolded in place.
    fn show_whole_file(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(scope), Some(file)) = (self.diff_scope(cx), self.data.files.get(ix)) else { return };
        let (path, raw) = (self.data.path(ix), raw_key(&file.raw));
        let command = Command::Review(Box::new(ReviewCommand::FileContext {
            thread: self.thread,
            scope,
            repo: self.repo.clone(),
            path: file.path().to_owned(),
            context: 1_000_000,
            ignore_whitespace: self.ignore_whitespace,
        }));
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let view = match result {
                    Ok(Reply::Diff(patch)) => DiffFile::parse(&patch).ok().and_then(|files| files.into_iter().next()),
                    Ok(_) => None,
                    Err(message) => {
                        window.push_notification(crate::notify::error(message).title("Couldn’t read the whole file"), cx);
                        return;
                    }
                };
                let Some(view) = view else { return };
                this.whole.insert(path.clone(), (raw, view));
                this.palette = None;
                let views = this.views();
                this.diff.update(cx, |d, cx| {
                    d.set_files(views, cx);
                    d.set_file_collapsed(&path, false, cx);
                    d.scroll_to_file(&path, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn rebuild_tree(&mut self, cx: &mut Context<Self>) {
        let items = model::tree_items(self.visible.iter().map(|&ix| (ix, self.data.files[ix].path())), &self.collapsed);
        let selected = self.selected.clone();
        self.tree.update(cx, |t, cx| {
            t.set_items(items, cx);
            if let Some(path) = selected
                && let Some(ix) = t.index_of(&model::file_item_id(&path))
            {
                t.set_selected_index(Some(ix), cx);
            }
        });
    }

    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        self.compute_visible();
        self.rebuild_tree(cx);
        self.palette = None;
        let views = self.views();
        self.diff.update(cx, |d, cx| d.set_files(views, cx));
        cx.notify();
    }

    fn load_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(cx) else {
            self.error = Some("This thread isn’t in a project, so there is no branch to compare with.".into());
            return;
        };
        let task = self.app.update(cx, |app, cx| app.call(Command::Branches { project: project.id }, cx));
        let preferred = self.base.clone().or_else(|| project.base_branch.clone().map(Into::into));
        // Comparing the thread's own branch with itself shows nothing.
        let own: Option<SharedString> = self.thread_record(cx).and_then(|t| t.workspace.branch).map(Into::into);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Reply::Branches { all, .. }) = task.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let mut names: Vec<SharedString> = all.into_iter().map(SharedString::from).filter(|b| Some(b) != own.as_ref()).collect();
                // Local branches first, then remote ones.
                names.sort_by_key(|b| (b.contains('/'), b.to_lowercase()));
                let pick = preferred
                    .filter(|b| names.contains(b))
                    .or_else(|| names.iter().find(|b| ["main", "master", "trunk", "develop"].contains(&b.as_ref())).cloned())
                    .or_else(|| names.first().cloned());
                let ix = pick.as_ref().and_then(|p| names.iter().position(|b| b == p));
                let select = cx.new(|cx| {
                    SelectState::new(SearchableVec::new(names), ix.map(|row| IndexPath::default().row(row)), window, cx)
                        .searchable(true)
                });
                this._subs.push(cx.subscribe(&select, |this, _, ev: &SelectEvent<SearchableVec<SharedString>>, cx| {
                    let SelectEvent::Confirm(value) = ev;
                    if let Some(value) = value
                        && this.base.as_ref() != Some(value)
                    {
                        this.base = Some(value.clone());
                        this.fresh = true;
                        this.load(cx);
                    }
                }));
                this.branches = Some(select);
                if this.base.is_none() {
                    this.base = pick;
                }
                if this.scope == Scope::Branch {
                    this.load(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_scope(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if self.scope == scope {
            return;
        }
        self.scope = scope;
        self.fresh = true;
        self.error = None;
        if scope == Scope::Branch && self.branches.is_none() {
            self.load_branches(window, cx);
        }
        if scope == Scope::Commit && self.commits.is_none() {
            self.load_commits(cx);
        }
        self.load(cx);
        cx.notify();
    }

    /// Reads the commits the thread's branch has that its base doesn't, for
    /// the commit picker; the newest is shown when none is picked.
    fn load_commits(&mut self, cx: &mut Context<Self>) {
        let command = Command::Review(Box::new(ReviewCommand::Commits { thread: self.thread, base: None, limit: 0 }));
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn(async move |this, cx| {
            let list = match task.await {
                Ok(Reply::Review(reply)) => match *reply {
                    ReviewReply::Commits(list) => list,
                    _ => CommitList::default(),
                },
                Ok(_) => CommitList::default(),
                Err(err) => {
                    log::debug!("no commits for the review: {err}");
                    CommitList::default()
                }
            };
            let _ = this.update(cx, |this, cx| {
                let first = list.commits.first().map(|c| SharedString::from(c.sha.clone()));
                this.commits = Some(Rc::new(list));
                if this.scope == Scope::Commit && this.commit.is_none() {
                    match first {
                        Some(sha) => {
                            this.commit = Some(sha);
                            this.fresh = true;
                            this.load(cx);
                        }
                        None => this.error = Some("This branch has no commits of its own yet.".into()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows one commit.
    fn set_commit(&mut self, sha: SharedString, cx: &mut Context<Self>) {
        if self.commit.as_ref() == Some(&sha) {
            return;
        }
        self.commit = Some(sha);
        self.fresh = true;
        self.error = None;
        self.load(cx);
    }

    /// Shows a nested repository's changes, or the workspace's own (`""`).
    fn set_repo(&mut self, repo: String, cx: &mut Context<Self>) {
        if self.repo == repo {
            return;
        }
        self.repo = repo;
        self.fresh = true;
        self.whole.clear();
        self.error = None;
        self.load(cx);
    }

    /// Leaves whitespace-only changes out, or shows them again.
    fn set_ignore_whitespace(&mut self, on: bool, cx: &mut Context<Self>) {
        self.ignore_whitespace = on;
        self.whole.clear();
        self.load(cx);
        cx.notify();
    }

    // ── Review marks ─────────────────────────────────────────────────────

    fn set_reviewed(&mut self, ids: Vec<u64>, reviewed: bool, cx: &mut Context<Self>) {
        let mut set = (*self.reviewed).clone();
        for id in &ids {
            if reviewed {
                set.insert(*id);
            } else {
                set.remove(id);
            }
        }
        ReviewMarks::update(cx, self.thread, |m| m.reviewed = set.clone());
        self.reviewed = Rc::new(set);
        cx.notify();
    }

    fn toggle_hunk_reviewed(&mut self, hunk: u64, cx: &mut Context<Self>) {
        let reviewed = !self.reviewed.contains(&hunk);
        self.set_reviewed(vec![hunk], reviewed, cx);
        // Finishing a file's last hunk collapses it.
        if let Some(&(file, _)) = self.data.hunks.get(&hunk)
            && reviewed
            && self.data.file_reviewed(file, &self.reviewed)
        {
            let path = self.data.path(file);
            self.diff.update(cx, |d, cx| d.set_file_collapsed(&path, true, cx));
        }
    }

    fn set_file_reviewed(&mut self, file: usize, reviewed: bool, cx: &mut Context<Self>) {
        self.set_reviewed(self.data.file_marks(file), reviewed, cx);
        let path = self.data.path(file);
        self.diff.update(cx, |d, cx| d.set_file_collapsed(&path, reviewed, cx));
    }

    /// The change as text for writing a commit message or pull request:
    /// the thread's title, then the patch, cut at a size a model reads well.
    fn change_context(&self, cx: &App) -> String {
        change_context(self.thread_record(cx).as_ref(), &self.data.files)
    }

    /// Reloads the sheet after a commit or pull request from it.
    fn reload_after(&self, cx: &mut Context<Self>) -> AfterGit {
        let view = cx.weak_entity();
        Rc::new(move |_, cx| {
            let _ = view.update(cx, |view, cx| view.load(cx));
        })
    }

    fn reviewed_files(&self) -> usize {
        self.visible.iter().filter(|&&ix| self.data.file_reviewed(ix, &self.reviewed)).count()
    }

    // ── Revert ───────────────────────────────────────────────────────────

    fn revert_hunk(&mut self, hunk: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&(file, ix)) = self.data.hunks.get(&hunk) else { return };
        let patch = orbit_proto::hunk_patch(&self.data.files[file], ix);
        let path = self.data.files[file].path().to_owned();
        self.revert(patch, Some(hunk), format!("Reverted a change in {}", short_name(&path)), window, cx);
    }

    fn revert_file(&mut self, file: usize, window: &mut Window, cx: &mut Context<Self>) {
        let f = &self.data.files[file];
        let patch = orbit_proto::file_patch(f);
        let label = format!("Reverted {}", short_name(f.path()));
        self.revert(patch, None, label, window, cx);
    }

    /// Reverse-applies `patch` to the workspace and offers to undo it.
    fn revert(&mut self, patch: String, hunk: Option<u64>, done: String, window: &mut Window, cx: &mut Context<Self>) {
        let undo = orbit_proto::diff::invert_patch(&patch);
        let (thread, repo) = (self.thread, self.repo.clone());
        let task = self.app.update(cx, |app, cx| app.call(revert_command(thread, &repo, patch), cx));
        let app = self.app.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(_) => {
                        if let (Some(hunk), Some(undo)) = (hunk, undo.clone()) {
                            let mut reverted = (*this.reverted).clone();
                            reverted.insert(hunk, undo);
                            this.reverted = Rc::new(reverted);
                        }
                        let mut note = Notification::success(done.clone());
                        if let Some(undo) = undo {
                            let (app, view) = (app.clone(), cx.weak_entity());
                            note = note.action(move |_, _, _| {
                                let (app, view, undo, repo) = (app.clone(), view.clone(), undo.clone(), repo.clone());
                                Button::new("undo-revert").small().label("Undo").on_click(move |_, window, cx| {
                                    undo_revert(&app, thread, &repo, undo.clone(), hunk, view.clone(), window, cx);
                                })
                            });
                        }
                        window.push_notification(note, cx);
                    }
                    Err(message) => {
                        window.push_notification(crate::notify::error(message).title("Couldn’t revert"), cx);
                    }
                }
                this.load(cx);
            });
        })
        .detach();
    }

    // ── Comments ─────────────────────────────────────────────────────────

    fn start_comment(&mut self, range: Option<&DiffLineRange>, path: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.data.index_of(&path) else { return };
        let side = |s: DiffSide| if s == DiffSide::Original { Side::Old } else { Side::New };
        let (start, end) = match range {
            Some(r) => {
                let mut start = (side(r.side()), r.start() as u32);
                let mut end = (side(r.end_side()), r.end() as u32);
                if start.0 == end.0 && start.1 > end.1 {
                    std::mem::swap(&mut start, &mut end);
                }
                (Some(start), Some(end))
            }
            None => (None, None),
        };
        let excerpt = match (start, end) {
            (Some(s), Some(e)) => orbit_proto::diff::excerpt(&self.data.files[file], s, e),
            _ => String::new(),
        };
        let id = self.next_comment;
        self.next_comment += 1;
        let comment = Comment { id, path: path.to_string(), start, end, excerpt, text: String::new() };
        self.open_draft(comment, None, window, cx);
        self.diff.update(cx, |d, cx| d.set_selected_lines(None, cx));
    }

    fn open_draft(&mut self, comment: Comment, original: Option<Comment>, window: &mut Window, cx: &mut Context<Self>) {
        let id = comment.id;
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .placeholder("What should change? Ctrl+Enter saves")
                .default_value(comment.text.clone())
        });
        // Review comments take dictation too.
        crate::voice::register_field(crate::voice::Field::textarea(&input), cx);
        let sub = cx.subscribe_in(&input, window, move |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { secondary: true, .. } = ev {
                this.save_draft(id, window, cx);
            }
        });
        let handle = input.read(cx).focus_handle(cx);
        window.defer(cx, move |window, cx| handle.focus(window, cx));
        self.drafts.push(Draft { comment, input, original, _sub: sub });
        cx.notify();
    }

    fn save_draft(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.drafts.iter().position(|d| d.comment.id == id) else { return };
        let text = self.drafts[ix].input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let draft = self.drafts.remove(ix);
        let mut comments = (*self.comments).clone();
        comments.push(Comment { text, ..draft.comment });
        comments.sort_by_key(|c| c.id);
        self.store_comments(comments, cx);
        self.focus.focus(window, cx);
    }

    fn cancel_draft(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ix) = self.drafts.iter().position(|d| d.comment.id == id) else { return };
        let draft = self.drafts.remove(ix);
        if let Some(original) = draft.original {
            let mut comments = (*self.comments).clone();
            comments.push(original);
            comments.sort_by_key(|c| c.id);
            self.store_comments(comments, cx);
        }
        cx.notify();
    }

    fn edit_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(comment) = self.comments.iter().find(|c| c.id == id).cloned() else { return };
        let comments: Vec<Comment> = self.comments.iter().filter(|c| c.id != id).cloned().collect();
        self.store_comments(comments, cx);
        self.open_draft(comment.clone(), Some(comment), window, cx);
    }

    fn delete_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        let comments: Vec<Comment> = self.comments.iter().filter(|c| c.id != id).cloned().collect();
        self.store_comments(comments, cx);
    }

    fn store_comments(&mut self, comments: Vec<Comment>, cx: &mut Context<Self>) {
        ReviewMarks::update(cx, self.thread, |m| m.comments = comments.clone());
        self.comments = Rc::new(comments);
        cx.notify();
    }

    /// Sends every comment (and any draft with text) to the agent as one
    /// follow-up message. A busy thread queues it for after its turn.
    fn send_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.drafts.iter().map(|d| d.comment.id).collect();
        for id in ids {
            self.save_draft(id, window, cx);
        }
        if self.comments.is_empty() {
            return;
        }
        let text = model::comments_message(&self.comments);
        let count = self.comments.len();
        let thread = self.thread;
        let busy = self.thread_record(cx).is_some_and(|t| t.status.is_busy());
        let task = self.app.update(cx, |app, cx| app.call(Command::Send { thread, text, attachments: Vec::new(), steer: false }, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    this.store_comments(Vec::new(), cx);
                    let what = if count == 1 { "1 comment".to_owned() } else { format!("{count} comments") };
                    let message = if busy { format!("{what} queued for the agent") } else { format!("Sent {what} to the agent") };
                    window.push_notification(Notification::success(message), cx);
                }
                Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t send the comments"), cx),
            });
        })
        .detach();
    }

    /// Puts every comment (and any draft with text) in the thread's
    /// composer as chips, to send with a message of your own. They leave
    /// the review, as when sent.
    fn add_comments_to_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.drafts.iter().map(|d| d.comment.id).collect();
        for id in ids {
            self.save_draft(id, window, cx);
        }
        if self.comments.is_empty() {
            return;
        }
        let chips: Vec<crate::composer::ContextChip> = self
            .comments
            .iter()
            .map(|c| crate::composer::ContextChip::ReviewComment {
                path: c.path.clone(),
                line: c.start.map(|(_, line)| line),
                quote: c.excerpt.clone(),
                comment: c.text.clone(),
            })
            .collect();
        let count = chips.len();
        if crate::composer::Composer::add_context_to(self.thread, chips, window, cx) {
            self.store_comments(Vec::new(), cx);
            let what = if count == 1 { "1 comment".to_owned() } else { format!("{count} comments") };
            window.push_notification(Notification::success(format!("Added {what} to the composer")), cx);
        } else {
            window.push_notification(
                Notification::warning("Open the thread to add comments to its composer.").title("The composer isn’t open"),
                cx,
            );
        }
    }

    // ── Navigation ───────────────────────────────────────────────────────

    /// Opens the file in the thread's file viewer at its first change, and
    /// closes the sheet so the viewer shows.
    fn open_in_viewer(&mut self, path: &str, file: usize, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.data.hunk_anchor(file, 0).and_then(|(side, line)| (side == Side::New).then_some(line));
        // The viewer reads paths from the workspace; a nested repository's
        // diff names them from that repository.
        let path = workspace_path(&self.repo, path);
        if crate::files::open_in_viewer(self.thread, &path, line, window, cx) {
            window.close_sheet(cx);
            cx.set_global(OpenSheet(None));
        } else {
            window.push_notification(
                Notification::warning("Open the thread to see the file in its viewer.").title("The thread isn’t open"),
                cx,
            );
        }
    }

    // ── Find in diff ─────────────────────────────────────────────────────

    fn on_find(&mut self, _: &FindInDiff, window: &mut Window, cx: &mut Context<Self>) {
        let input = match &self.find {
            Some(find) => find.input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in diff"));
                let sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => this.run_find(true, cx),
                    InputEvent::PressEnter { shift, .. } => this.step_find(!*shift, cx),
                    _ => {}
                });
                self.find = Some(Find { input: input.clone(), matches: Rc::default(), current: 0, _sub: sub });
                input
            }
        };
        // Selected text in the diff becomes the query.
        let selected = self.diff.read(cx).selected_text(cx);
        if !selected.contains('\n') && !selected.trim().is_empty() {
            let text = selected;
            input.update(cx, |i, cx| i.set_value(text.trim().to_owned(), window, cx));
        }
        window.defer(cx, move |window, cx| input.update(cx, |i, cx| i.focus(window, cx)));
        cx.notify();
    }

    fn on_close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Finds the query in every loaded file; `jump` goes to the first match
    /// and unfolds the files that have one.
    fn run_find(&mut self, jump: bool, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        let query = find.input.read(cx).value().to_string();
        let matches = self.data.find(&self.visible, &query, FIND_LIMIT);
        let files: Vec<SharedString> = {
            let mut seen = Vec::new();
            for m in &matches {
                let path = self.data.path(m.file);
                if seen.last() != Some(&path) {
                    seen.push(path);
                }
            }
            seen
        };
        if let Some(find) = &mut self.find {
            find.current = if jump { 0 } else { find.current.min(matches.len().saturating_sub(1)) };
            find.matches = Rc::new(matches);
        }
        if jump {
            self.diff.update(cx, |d, cx| {
                for path in &files {
                    d.set_file_collapsed(path, false, cx);
                }
            });
            self.show_match(cx);
        }
        cx.notify();
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let count = find.matches.len();
        if count == 0 {
            return;
        }
        find.current = if forward { (find.current + 1) % count } else { (find.current + count - 1) % count };
        self.show_match(cx);
        cx.notify();
    }

    /// Scrolls to the current match, unfolding its file.
    fn show_match(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.find.as_ref().and_then(|f| f.matches.get(f.current).cloned()) else { return };
        let path = self.data.path(m.file);
        let position = DiffLinePosition::new(path.clone(), side_of(m.side), m.line as usize);
        self.diff.update(cx, |d, cx| {
            d.set_file_collapsed(&path, false, cx);
            d.scroll_to_line(position, cx);
        });
        if self.selected.as_ref() != Some(&path) {
            self.select_file(path, cx);
        }
    }

    fn find_spans(&self, cx: &App) -> Vec<DiffSpanHighlight> {
        let Some(find) = &self.find else { return Vec::new() };
        let theme = cx.theme();
        find.matches
            .iter()
            .enumerate()
            .map(|(ix, m)| {
                let position = DiffLinePosition::new(self.data.path(m.file), side_of(m.side), m.line as usize);
                let span = DiffSpanHighlight::new(position, m.range.clone());
                if ix == find.current {
                    span.with_background(theme.warning.opacity(0.85)).with_foreground(theme.background)
                } else {
                    span.with_background(theme.warning.opacity(0.3))
                }
            })
            .collect()
    }

    fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let theme = cx.theme().clone();
        let count = find.matches.len();
        let query_empty = find.input.read(cx).value().is_empty();
        let label = match (query_empty, count) {
            (true, _) => String::new(),
            (false, 0) => "No matches".to_owned(),
            (false, n) if n >= FIND_LIMIT => format!("{} of {n}+", find.current + 1),
            (false, n) => format!("{} of {n}", find.current + 1),
        };
        Some(
            h_flex()
                .key_context("ReviewFind")
                .on_action(cx.listener(Self::on_close_find))
                .flex_none()
                .gap_1()
                .px_1()
                .child(Input::new(&find.input).xsmall().w(rems(18.)).prefix(Icon::new(IconName::Search).xsmall().text_color(theme.muted_foreground)))
                .child(div().min_w(rems(5.)).text_xs().text_color(if count == 0 && !query_empty { theme.danger } else { theme.muted_foreground }).child(label))
                .child(
                    Button::new("find-previous")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ChevronUp)
                        .named_tooltip("Previous match (Shift+Enter)")
                        .disabled(count == 0)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                )
                .child(
                    Button::new("find-next")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ChevronDown)
                        .named_tooltip("Next match (Enter)")
                        .disabled(count == 0)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                )
                .child(
                    Button::new("find-close")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .named_tooltip("Close (Esc)")
                        .on_click(cx.listener(|this, _, window, cx| this.on_close_find(&CloseFind, window, cx))),
                )
                .into_any_element(),
        )
    }

    fn select_file(&mut self, path: SharedString, cx: &mut Context<Self>) {
        self.selected = Some(path.clone());
        let id = model::file_item_id(&path);
        self.tree.update(cx, |t, cx| t.reveal_item(&id, ScrollStrategy::Center, cx));
        self.tree.update(cx, |t, cx| {
            if let Some(ix) = t.index_of(&id) {
                t.set_selected_index(Some(ix), cx);
            }
        });
        self.diff.update(cx, |d, cx| d.scroll_to_file(&path, cx));
        cx.notify();
    }

    fn step_file(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let current = self.selected.as_ref().and_then(|p| self.data.index_of(p)).and_then(|ix| self.visible.iter().position(|&v| v == ix));
        let n = self.visible.len();
        let next = match (current, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        let path = self.data.path(self.visible[next]);
        self.select_file(path, cx);
    }

    fn on_next_file(&mut self, _: &NextFile, _: &mut Window, cx: &mut Context<Self>) {
        self.step_file(true, cx);
    }

    fn on_previous_file(&mut self, _: &PreviousFile, _: &mut Window, cx: &mut Context<Self>) {
        self.step_file(false, cx);
    }

    fn on_next_change(&mut self, _: &NextChange, _: &mut Window, cx: &mut Context<Self>) {
        self.diff.update(cx, |d, cx| d.next_change(cx));
    }

    fn on_previous_change(&mut self, _: &PreviousChange, _: &mut Window, cx: &mut Context<Self>) {
        self.diff.update(cx, |d, cx| d.previous_change(cx));
    }

    fn on_toggle_viewed(&mut self, _: &ToggleViewed, _: &mut Window, cx: &mut Context<Self>) {
        let file = self.selected.as_ref().and_then(|p| self.data.index_of(p)).or_else(|| self.visible.first().copied());
        if let Some(file) = file {
            let reviewed = !self.data.file_reviewed(file, &self.reviewed);
            self.set_file_reviewed(file, reviewed, cx);
            if reviewed {
                self.step_file(true, cx);
            }
        }
    }

    fn on_toggle_wrap(&mut self, _: &ToggleWrap, _: &mut Window, cx: &mut Context<Self>) {
        update_prefs(cx, |p| p.wrap = !p.wrap);
        cx.notify();
    }

    fn on_toggle_tree(&mut self, _: &ToggleFileTree, _: &mut Window, cx: &mut Context<Self>) {
        update_prefs(cx, |p| p.tree = !p.tree);
        cx.notify();
    }

    fn on_send(&mut self, _: &SendComments, window: &mut Window, cx: &mut Context<Self>) {
        self.send_comments(window, cx);
    }

    fn on_refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        self.load(cx);
    }

    /// Side by side is a saved setting: changing it here changes it for
    /// every review.
    fn set_split(&mut self, split: bool, cx: &mut Context<Self>) {
        crate::settings::update(cx, |s| s.review.split = split);
        let mode = if split { DiffMode::Split } else { DiffMode::Unified };
        self.diff.update(cx, |d, cx| d.set_mode(mode, cx));
        cx.notify();
    }

    fn set_colorblind(&mut self, on: bool, cx: &mut Context<Self>) {
        update_prefs(cx, |p| p.colorblind = on);
        self.sync_saved_prefs(cx);
    }

    fn set_hide_tests(&mut self, hide: bool, cx: &mut Context<Self>) {
        update_prefs(cx, |p| p.hide_tests = hide);
        self.sync_saved_prefs(cx);
    }

    /// Follows Settings › Diffs, whether changed here or on the settings
    /// page (or by another client of the host).
    fn sync_saved_prefs(&mut self, cx: &mut Context<Self>) {
        let saved = crate::settings::get(cx).review.clone();
        let mode = if saved.split { DiffMode::Split } else { DiffMode::Unified };
        self.diff.update(cx, |d, cx| d.set_mode(mode, cx));
        if self.colorblind != saved.colorblind {
            self.colorblind = saved.colorblind;
            self.palette = None;
            self.diff.update(cx, |d, cx| d.set_inline_unit((!saved.colorblind).then_some(DiffInlineUnit::Word), cx));
        }
        if self.hide_tests != saved.hide_tests {
            self.hide_tests = saved.hide_tests;
            self.apply_filter(cx);
        }
        cx.notify();
    }
}

/// What identifies a file's change, to tell whether a whole-file view
/// still matches it.
fn raw_key(raw: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    raw.hash(&mut h);
    h.finish()
}

fn short_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Reverse-applies `patch` in the workspace's own repository (`repo` empty)
/// or a nested one.
fn revert_command(thread: ThreadId, repo: &str, patch: String) -> Command {
    if repo.is_empty() {
        Command::RevertPatch { thread, patch }
    } else {
        Command::Review(Box::new(ReviewCommand::RevertPatch { thread, repo: repo.to_owned(), patch }))
    }
}

#[allow(clippy::too_many_arguments)]
fn undo_revert(
    app: &Entity<AppState>,
    thread: ThreadId,
    repo: &str,
    patch: String,
    hunk: Option<u64>,
    view: WeakEntity<ReviewView>,
    window: &mut Window,
    cx: &mut App,
) {
    let task = app.update(cx, |app, cx| app.call(revert_command(thread, repo, patch), cx));
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                if let Err(message) = result {
                    window.push_notification(crate::notify::error(message).title("Couldn’t undo the revert"), cx);
                }
                let _ = view.update(cx, |view, cx| {
                    if let Some(hunk) = hunk {
                        let mut reverted = (*view.reverted).clone();
                        reverted.remove(&hunk);
                        view.reverted = Rc::new(reverted);
                    }
                    view.load(cx);
                });
            });
        })
        .detach();
}

fn side_of(side: Side) -> DiffSide {
    match side {
        Side::Old => DiffSide::Original,
        Side::New => DiffSide::Modified,
    }
}

// ── Rendering ─────────────────────────────────────────────────────────────

impl ReviewView {
    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let turns = self.turns(cx);
        let scopes = self.scopes(cx);
        let scope_ix = scopes.iter().position(|(s, _)| *s == self.scope).unwrap_or(0);
        let picks: Vec<Scope> = scopes.iter().map(|(s, _)| *s).collect();
        let has_project = self.project(cx).is_some();
        let turn_picker = (self.scope == Scope::Turn && turns > 0).then(|| self.render_turn_picker(turns, cx));
        let branch_picker = (self.scope == Scope::Branch).then(|| match &self.branches {
            // In a box of its own: the kit's select fills its parent's
            // height (after any style given to it) and draws at the top, so
            // the toolbar centers the box instead.
            Some(select) => div()
                .flex_none()
                .w(px(180.))
                .child(Select::new(select).small().menu_width(px(280.)).search_placeholder("Find a branch").placeholder("Compare with…"))
                .into_any_element(),
            None => Spinner::new().small().into_any_element(),
        });
        let commit_picker = (self.scope == Scope::Commit).then(|| self.render_commit_picker(cx));
        let repo_picker = (!self.repos.is_empty()).then(|| self.render_repo_picker(cx));
        h_flex()
            .gap_2()
            .child(
                TabBar::new("review-scope")
                    .segmented()
                    .small()
                    .selected_index(scope_ix)
                    .on_click(cx.listener(move |this, ix: &usize, window, cx| {
                        if let Some(scope) = picks.get(*ix) {
                            this.set_scope(*scope, window, cx);
                        }
                    }))
                    .children(scopes.iter().map(|(_, label)| Tab::new().label(*label))),
            )
            .children(turn_picker)
            .children(branch_picker)
            .children(commit_picker)
            .children(repo_picker)
            .child(div().flex_1().min_w_0())
            .when(has_project, |el| el.child(self.render_actions(cx)))
    }

    fn render_turn_picker(&self, turns: u32, cx: &mut Context<Self>) -> AnyElement {
        let current = self.turn_number(cx);
        let labels = self.turn_labels(turns, cx);
        let view = cx.weak_entity();
        let following = self.turn.is_none();
        let through_now = self.through_now;
        let label = if through_now { format!("Turn {current} and later") } else { format!("Turn {current}") };
        Button::new("review-turn")
            .small()
            .outline()
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.scrollable(true).max_h(px(360.)).min_w(px(280.));
                let v = view.clone();
                menu = menu.item(PopupMenuItem::new("Latest turn").checked(following).on_click(move |_, _, cx| {
                    let _ = v.update(cx, |this, cx| {
                        this.turn = None;
                        this.fresh = true;
                        this.load(cx);
                    });
                }));
                menu = menu.separator();
                for (n, text) in labels.iter().rev() {
                    let (n, v) = (*n, view.clone());
                    menu = menu.item(PopupMenuItem::new(text.clone()).checked(!following && n == current).on_click(move |_, _, cx| {
                        let _ = v.update(cx, |this, cx| {
                            this.turn = Some(n);
                            this.fresh = true;
                            this.load(cx);
                        });
                    }));
                }
                let v = view.clone();
                menu.separator().item(
                    PopupMenuItem::new("Include later turns").checked(through_now).on_click(move |_, _, cx| {
                        let _ = v.update(cx, |this, cx| {
                            this.through_now = !this.through_now;
                            this.load(cx);
                        });
                    }),
                )
            })
            .into_any_element()
    }

    /// The commit shown, and a menu of the branch's commits to pick from.
    fn render_commit_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(list) = self.commits.clone() else { return Spinner::new().small().into_any_element() };
        let current = self.commit.clone();
        let label = match current.as_ref().and_then(|sha| list.commits.iter().find(|c| c.sha.starts_with(sha.as_ref()))) {
            Some(c) => format!("{} · {}", c.short(), c.subject),
            None => match &current {
                Some(sha) => sha[..sha.len().min(7)].to_owned(),
                None => "Pick a commit".to_owned(),
            },
        };
        let view = cx.weak_entity();
        Button::new("review-commit")
            .small()
            .outline()
            .label(label)
            .max_w(px(320.))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.scrollable(true).max_h(px(360.)).min_w(px(320.));
                if list.commits.is_empty() {
                    return menu.label("This branch has no commits of its own yet");
                }
                for c in &list.commits {
                    let (sha, v) = (SharedString::from(c.sha.clone()), view.clone());
                    let checked = current.as_ref().is_some_and(|cur| c.sha.starts_with(cur.as_ref()));
                    let text = if c.merge { format!("{} · {} (merge)", c.short(), c.subject) } else { format!("{} · {}", c.short(), c.subject) };
                    menu = menu.item(PopupMenuItem::new(text).checked(checked).on_click(move |_, _, cx| {
                        let _ = v.update(cx, |this, cx| this.set_commit(sha.clone(), cx));
                    }));
                }
                if list.truncated {
                    menu = menu.separator().label(format!("The newest {} commits", list.commits.len()));
                }
                menu
            })
            .into_any_element()
    }

    /// Which of the workspace's repositories the sheet shows: its own, or
    /// one nested inside it.
    fn render_repo_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let repos = self.repos.clone();
        let current = self.repo.clone();
        let label = if current.is_empty() { "This workspace".to_owned() } else { current.clone() };
        let view = cx.weak_entity();
        Button::new("review-repo")
            .small()
            .ghost()
            .icon(Lucide::FolderGit2)
            .label(label)
            .max_w(px(240.))
            .dropdown_caret(true)
            .tooltip("Repository")
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.min_w(px(220.)).label("Repository");
                for repo in std::iter::once(String::new()).chain(repos.iter().cloned()) {
                    let v = view.clone();
                    let text = if repo.is_empty() { "This workspace".to_owned() } else { repo.clone() };
                    menu = menu.item(PopupMenuItem::new(text).checked(repo == current).on_click(move |_, _, cx| {
                        let _ = v.update(cx, |this, cx| this.set_repo(repo.clone(), cx));
                    }));
                }
                menu
            })
            .into_any_element()
    }

    /// "Turn 3 · Fix the parser" for each turn: from the loaded timeline,
    /// and for turns not paged in yet, from the engine's log.
    fn turn_labels(&self, turns: u32, cx: &App) -> Vec<(u32, SharedString)> {
        turn_labels(turns, &self.loaded_prompts(cx), &self.prompts)
    }

    /// The opening message of each turn in the loaded timeline.
    fn loaded_prompts(&self, cx: &App) -> HashMap<u32, String> {
        let mut prompts: HashMap<u32, String> = HashMap::new();
        if let Some(timeline) = self.app.read(cx).state().timeline(self.thread) {
            for item in timeline.items() {
                if let ItemBody::User(message) = &item.body
                    && !message.steer
                {
                    prompts.entry(item.turn).or_insert_with(|| message.text.lines().next().unwrap_or_default().to_owned());
                }
            }
        }
        prompts
    }

    /// Asks the engine for the opening messages of turns the thread has not
    /// paged in, once per turn count, so the picker names every turn.
    fn ask_prompts(&mut self, cx: &mut Context<Self>) {
        let turns = self.turns(cx);
        if self.scope != Scope::Turn || turns < 2 || self.prompts_asked == Some(turns) {
            return;
        }
        let loaded = self.loaded_prompts(cx);
        if !missing_prompts(turns, &loaded, &self.prompts) {
            return;
        }
        self.prompts_asked = Some(turns);
        let task = self.app.update(cx, |app, cx| app.call(Command::TurnPrompts { thread: self.thread }, cx));
        self._prompts = cx.spawn(async move |this, cx| {
            match task.await {
                Ok(Reply::TurnPrompts(prompts)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.prompts = prompts.into_iter().map(|p| (p.turn, p.text)).collect();
                        cx.notify();
                    });
                }
                Ok(_) => {}
                Err(err) => log::debug!("no turn prompts for the review picker: {err}"),
            }
        });
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = self.thread_record(cx);
        let project = self.project(cx);
        let base = project.as_ref().and_then(|p| p.base_branch.clone());
        let branch = thread.as_ref().and_then(|t| t.workspace.branch.clone());
        let mergeable = thread.as_ref().is_some_and(|t| t.workspace.worktree.is_some())
            || matches!((&branch, &base), (Some(b), Some(base)) if b != base);
        let turn = (self.scope == Scope::Turn && self.turns(cx) > 0).then(|| self.turn_number(cx));
        let restored = ReviewMarks::read(cx, self.thread, |m| m.restored);
        let (app, id) = (self.app.clone(), self.thread);
        let view = cx.weak_entity();
        // Committing, pull requests and merging are git's: a folder that
        // isn't a repository has none of them (its turns still restore).
        let git = branch::live_git(self.app.read(cx), self.thread).cloned();
        let repo = git.as_ref().is_none_or(|g| g.repo);
        let clean = git.as_ref().is_some_and(|g| g.repo && g.is_clean());
        h_flex()
            .gap_1()
            .when(repo, |el| {
                el.child(
                    Button::new("commit")
                        .small()
                        .icon(Lucide::GitCommitHorizontal)
                        .label("Commit…")
                        .disabled(clean)
                        .when(clean, |b| b.tooltip("Nothing to commit: the working tree is clean"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let after = this.reload_after(cx);
                            dialogs::commit(this.app.clone(), this.thread, this.change_context(cx), after, window, cx)
                        })),
                )
                .child(
                    Button::new("pull-request")
                        .small()
                        .outline()
                        .icon(Lucide::GitPullRequest)
                        .label("Pull request…")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let files = this.data.files.iter().map(|f| f.path().to_owned()).collect();
                            let after = this.reload_after(cx);
                            dialogs::create_pr(this.app.clone(), this.thread, files, this.change_context(cx), after, window, cx)
                        })),
                )
            })
            .when(repo && mergeable, |el| {
                el.child(
                    Button::new("merge")
                        .small()
                        .outline()
                        .icon(Lucide::GitMerge)
                        .label(match &base {
                            Some(base) => format!("Merge into {base}…"),
                            None => "Merge…".to_owned(),
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            dialogs::merge(this.app.clone(), this.thread, cx.weak_entity(), window, cx);
                        })),
                )
            })
            .child(Button::new("review-more").small().ghost().icon(IconName::Ellipsis).accessibility_label("More actions").dropdown_menu(move |menu, _, _| {
                let mut menu = menu.min_w(px(260.));
                if let Some(turn) = turn {
                    let app = app.clone();
                    menu = menu.item(PopupMenuItem::new(format!("Restore to before turn {turn}…")).icon(Lucide::RotateCcw).on_click(
                        move |_, window, cx| confirm_restore(app.clone(), id, turn, window, cx),
                    ));
                }
                if let Some(turn) = restored {
                    let (app, view) = (app.clone(), view.clone());
                    menu = menu.item(PopupMenuItem::new(format!("Undo restore to turn {turn}")).icon(IconName::Undo2).on_click(
                        move |_, window, cx| {
                            dialogs::undo_restore(app.clone(), id, window, cx);
                            let _ = view.update(cx, |_, cx| cx.notify());
                        },
                    ));
                }
                if turn.is_none() && restored.is_none() {
                    menu = menu.label("Pick a turn to restore to it");
                }
                menu
            }))
    }

    fn render_summary(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let p = prefs(cx);
        let split = crate::settings::get(cx).review.split;
        let total = self.visible.len();
        let reviewed = self.reviewed_files();
        let (adds, dels) = self.visible.iter().fold((0, 0), |(a, d), &ix| (a + self.data.files[ix].additions, d + self.data.files[ix].deletions));
        let (added_color, removed_color) = if p.colorblind { (theme.info, theme.warning) } else { (theme.success, theme.danger) };
        let live = self.follows_working_tree(cx) && self.error.is_none();
        let view = cx.weak_entity();
        let ignore_whitespace = self.ignore_whitespace;
        let comparing = match (self.scope, &self.base) {
            (Scope::Branch, Some(base)) => {
                let head = self.thread_record(cx).and_then(|t| t.workspace.branch).unwrap_or_else(|| "this checkout".into());
                Some(format!("Comparing {head} with {base}"))
            }
            _ => None,
        };
        h_flex()
            .gap_3()
            .text_xs()
            .text_color(theme.muted_foreground)
            .when(total > 0, |el| {
                el.child(
                    h_flex()
                        .gap_1()
                        .child(format!("{total} file{}", if total == 1 { "" } else { "s" }))
                        .child(div().text_color(added_color).child(format!("+{adds}")))
                        .child(div().text_color(removed_color).child(format!("−{dels}"))),
                )
                .child(
                    h_flex()
                        .id("review-progress")
                        .gap_1p5()
                        .child(
                            gpui_kit::component::progress::Progress::new("reviewed-progress")
                                .w(px(64.))
                                .value(if total == 0 { 0. } else { reviewed as f32 * 100. / total as f32 }),
                        )
                        .child(format!("{reviewed} of {total} reviewed"))
                        .tooltip(|window, cx| Tooltip::new("Mark a file viewed with its checkbox or Alt+V").build(window, cx)),
                )
            })
            .children(comparing)
            .when(self.hidden_tests > 0 && total > 0, |el| {
                el.child(
                    h_flex().gap_1().child(model::hidden_tests_label(self.hidden_tests)).child(
                        Button::new("show-tests")
                            .xsmall()
                            .ghost()
                            .label("Show")
                            .on_click(cx.listener(|this, _, _, cx| this.set_hide_tests(false, cx))),
                    ),
                )
            })
            .when(self.truncated, |el| {
                el.child(
                    h_flex()
                        .id("review-truncated")
                        .gap_1()
                        .text_color(theme.warning)
                        .child(Icon::new(Lucide::TriangleAlert).xsmall())
                        .child("Cut at 32 MB")
                        .tooltip(|window, cx| {
                            Tooltip::new("This diff is too large to show whole; the files after the cut are left out.").build(window, cx)
                        }),
                )
            })
            .when(!self.left_out.is_empty(), |el| {
                let n = self.left_out.len();
                let list = self.left_out.join("\n");
                el.child(
                    h_flex()
                        .id("review-left-out")
                        .gap_1()
                        .child(Icon::new(Lucide::GitPullRequestArrow).xsmall())
                        .child(format!("{n} pulled file{} not shown", if n == 1 { "" } else { "s" }))
                        .tooltip(move |window, cx| {
                            Tooltip::new(format!("A pull, merge or rebase during this turn brought these in:\n{list}")).build(window, cx)
                        }),
                )
            })
            .when(live, |el| {
                el.child(
                    h_flex()
                        .id("review-live")
                        .gap_1()
                        .child(div().size(px(6.)).rounded_full().bg(theme.success))
                        .child("Live")
                        .tooltip(|window, cx| Tooltip::new("Updates as the files change").build(window, cx)),
                )
            })
            .when(self.loading, |el| el.child(Spinner::new().xsmall()))
            .child(div().flex_1())
            .child(
                Button::new("review-view")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Settings2)
                    .label("View")
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _, _| {
                        let item = |label: &'static str, checked: bool, f: fn(&mut ReviewView, &mut Context<ReviewView>)| {
                            let v = view.clone();
                            PopupMenuItem::new(label).checked(checked).on_click(move |_, _, cx| {
                                let _ = v.update(cx, f);
                            })
                        };
                        menu.min_w(px(240.))
                            .item(item("Side by side", split, |this, cx| this.set_split(!crate::settings::get(cx).review.split, cx)))
                            .item(item("Wrap lines", p.wrap, |this, cx| {
                                update_prefs(cx, |p| p.wrap = !p.wrap);
                                cx.notify();
                                let _ = this;
                            }))
                            .item(item("Color-blind palette", p.colorblind, |this, cx| this.set_colorblind(!prefs(cx).colorblind, cx)))
                            .item(item("Hide whitespace changes", ignore_whitespace, |this, cx| {
                                this.set_ignore_whitespace(!this.ignore_whitespace, cx)
                            }))
                            .separator()
                            .item(item("File tree", p.tree, |_, cx| {
                                update_prefs(cx, |p| p.tree = !p.tree);
                                cx.notify();
                            }))
                            .item(item("Hide test files", p.hide_tests, |this, cx| this.set_hide_tests(!prefs(cx).hide_tests, cx)))
                            .separator()
                            .item(item("Collapse all files", false, |this, cx| this.diff.update(cx, |d, cx| d.set_all_files_collapsed(true, cx))))
                            .item(item("Expand all files", false, |this, cx| this.diff.update(cx, |d, cx| d.set_all_files_collapsed(false, cx))))
                    }),
            )
            .child(
                Button::new("review-refresh")
                    .xsmall()
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .named_tooltip("Refresh (F5)")
                    .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
            )
    }

    /// Files this thread changed that other live worktrees changed too.
    fn conflicts(&self, cx: &App) -> HashMap<String, Vec<String>> {
        let state = self.app.read(cx).state();
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for conflict in state.conflicts.iter().filter(|c| c.threads.contains(&self.thread)) {
            let others = conflict
                .threads
                .iter()
                .filter(|t| **t != self.thread)
                .map(|t| state.threads.get(t).map(|t| crate::thread::display_title(t).to_owned()).unwrap_or_else(|| "another thread".into()))
                .collect();
            out.insert(conflict.path.clone(), others);
        }
        out
    }

    fn render_conflicts(&self, conflicts: &HashMap<String, Vec<String>>, cx: &App) -> Option<AnyElement> {
        if conflicts.is_empty() {
            return None;
        }
        let mut paths: Vec<&String> = conflicts.keys().collect();
        paths.sort();
        let mut threads: Vec<&str> = conflicts.values().flatten().map(String::as_str).collect();
        threads.sort();
        threads.dedup();
        let shown: Vec<&str> = paths.iter().take(3).map(|p| short_name(p)).collect();
        let more = paths.len().saturating_sub(shown.len());
        let files = if more > 0 { format!("{} and {more} more", shown.join(", ")) } else { shown.join(", ") };
        let message = format!(
            "{files} {} also changed in {}. Merging both may conflict.",
            if paths.len() == 1 { "is" } else { "are" },
            threads.join(", ")
        );
        let _ = cx;
        Some(
            gpui_kit::component::alert::Alert::warning("review-conflicts", message)
                .title("Overlapping work")
                .small()
                .into_any_element(),
        )
    }

    fn render_tree_panel(&self, conflicts: Rc<HashMap<String, Vec<String>>>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let data = self.data.clone();
        let reviewed = self.reviewed.clone();
        let p = prefs(cx);
        let (added_color, removed_color) = if p.colorblind { (theme.info, theme.warning) } else { (theme.success, theme.danger) };
        let view = cx.weak_entity();
        let empty = self.visible.is_empty() && !data.is_empty();
        let empty_message = if self.hidden_tests > 0 {
            format!("No files match. {}.", model::hidden_tests_label(self.hidden_tests))
        } else {
            "No files match the filter.".to_owned()
        };
        v_flex()
            .size_full()
            .gap_1()
            .pr_1()
            .child(Input::new(&self.filter).small().cleanable(true).prefix(Icon::new(IconName::Search).xsmall().text_color(theme.muted_foreground)))
            .child(if empty {
                v_flex()
                    .p_3()
                    .gap_2()
                    .items_start()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(empty_message)
                    .when(self.hidden_tests > 0, |el| {
                        el.child(
                            Button::new("tree-show-tests")
                                .xsmall()
                                .outline()
                                .label("Show test files")
                                .on_click(cx.listener(|this, _, _, cx| this.set_hide_tests(false, cx))),
                        )
                    })
                    .into_any_element()
            } else {
                tree(&self.tree, move |ix, entry, _selected, _, cx| {
                    let theme = cx.theme();
                    let item = entry.item();
                    let depth = entry.depth();
                    let row = ListItem::new(ix).pl(px(8.) + px(12.) * depth as f32).pr_1().py_0p5();
                    if entry.is_folder() {
                        let icon = if entry.is_expanded() { IconName::FolderOpen } else { IconName::Folder };
                        return row.child(
                            h_flex()
                                .gap_1p5()
                                .text_xs()
                                .child(Icon::new(icon).xsmall().text_color(theme.muted_foreground))
                                .child(div().truncate().child(item.label.clone())),
                        );
                    }
                    let path = model::item_path(&item.id).unwrap_or_default();
                    let Some(file) = data.index_of(path) else { return row.child(item.label.clone()) };
                    let f = &data.files[file];
                    let done = data.file_reviewed(file, &reviewed);
                    let conflict = conflicts.contains_key(path);
                    let letter_color = match f.kind {
                        orbit_proto::FileDiffKind::Added | orbit_proto::FileDiffKind::Copied => added_color,
                        orbit_proto::FileDiffKind::Deleted => removed_color,
                        _ => theme.muted_foreground,
                    };
                    let v = view.clone();
                    let path_owned = SharedString::from(path.to_owned());
                    row.on_click(move |_, _, cx| {
                        let path = path_owned.clone();
                        let _ = v.update(cx, |this, cx| {
                            this.selected = Some(path.clone());
                            this.diff.update(cx, |d, cx| d.scroll_to_file(&path, cx));
                        });
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1p5()
                            .text_xs()
                            .child(div().w(px(10.)).flex_shrink_0().text_color(letter_color).child(model::kind_letter(f.kind)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(done, |d| d.text_color(theme.muted_foreground))
                                    .when(f.kind == orbit_proto::FileDiffKind::Deleted, |d| d.line_through())
                                    .child(item.label.clone()),
                            )
                            .when(conflict, |el| el.child(Icon::new(Lucide::TriangleAlert).xsmall().text_color(theme.warning)))
                            .when(done, |el| el.child(Icon::new(IconName::Check).xsmall().text_color(theme.muted_foreground)))
                            .when(!done && (f.additions > 0 || f.deletions > 0), |el| {
                                el.child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .gap_0p5()
                                        .when(f.additions > 0, |el| el.child(div().text_color(added_color).child(format!("+{}", f.additions))))
                                        .when(f.deletions > 0, |el| el.child(div().text_color(removed_color).child(format!("−{}", f.deletions)))),
                                )
                            }),
                    )
                })
                .flex_1()
                .into_any_element()
            })
            .into_any_element()
    }

    fn palette(&mut self, cx: &App) -> Rc<Palette> {
        let theme = cx.theme();
        let key = (self.data.fingerprint, self.visible.len(), theme.mode.is_dark());
        if let Some(p) = &self.palette
            && p.key == key
        {
            return p.clone();
        }
        let (added, removed) = (theme.info, theme.warning);
        let mut decorations = Vec::new();
        let mut spans = Vec::new();
        for &ix in &self.visible {
            let path = self.data.path(ix);
            for (side, start, end) in self.data.change_runs(ix) {
                let color = if side == Side::New { added.opacity(0.16) } else { removed.opacity(0.13) };
                decorations.push(DiffDecoration::new(DiffLineRange::new(path.clone(), side_of(side), start as usize, end as usize)).with_background(color));
            }
            for (side, line, range) in self.data.word_spans(ix) {
                let color = if side == Side::New { added.opacity(0.4) } else { removed.opacity(0.35) };
                spans.push(
                    DiffSpanHighlight::new(DiffLinePosition::new(path.clone(), side_of(side), line as usize), range).with_background(color),
                );
            }
        }
        let palette = Rc::new(Palette { key, decorations, spans });
        self.palette = Some(palette.clone());
        palette
    }

    fn render_diff(&mut self, conflicts: Rc<HashMap<String, Vec<String>>>, cx: &mut Context<Self>) -> AnyElement {
        let p = prefs(cx);
        let data = self.data.clone();
        let view = cx.weak_entity();

        // One marker per hunk, at its first changed line.
        let mut markers = Vec::new();
        for &file in &self.visible {
            let path = data.path(file);
            for (h, &hid) in data.hunk_ids[file].iter().enumerate() {
                if let Some((side, line)) = data.hunk_anchor(file, h) {
                    markers.push(
                        DiffGutterMarker::new(("hunk", hid), DiffLinePosition::new(path.clone(), side_of(side), line as usize))
                            .with_label(format!("Change {} of {}", h + 1, data.hunk_ids[file].len())),
                    );
                }
            }
        }

        // Comments: saved ones, then drafts.
        let mut annotations = Vec::new();
        let anchor = |c: &Comment| -> DiffAnnotation {
            let id = ElementId::from(("comment", c.id));
            match c.end {
                Some((side, line)) => DiffAnnotation::line(id, DiffLinePosition::new(c.path.clone(), side_of(side), line as usize)),
                None => DiffAnnotation::file(id, c.path.clone()),
            }
        };
        annotations.extend(self.comments.iter().map(anchor));
        annotations.extend(self.drafts.iter().map(|d| anchor(&d.comment)));
        let comments = self.comments.clone();
        let drafts: Rc<HashMap<u64, (Comment, Entity<TextareaState>)>> =
            Rc::new(self.drafts.iter().map(|d| (d.comment.id, (d.comment.clone(), d.input.clone()))).collect());

        let reviewed = self.reviewed.clone();
        let reverted = self.reverted.clone();
        let palette = p.colorblind.then(|| self.palette(cx));
        // The palette's word spans, then Find in diff's matches over them.
        let mut spans: Vec<DiffSpanHighlight> = palette.as_ref().map(|p| p.spans.clone()).unwrap_or_default();
        spans.extend(self.find_spans(cx));

        let diff = Diff::new(&self.diff)
            .size_full()
            .soft_wrap(p.wrap)
            .hover_highlight(DiffHoverHighlight::Both)
            .change_background(!p.colorblind)
            .when_some(palette, |d, palette| d.decorations(palette.decorations.iter().cloned()))
            .when(!spans.is_empty(), |d| d.span_highlights(spans))
            .gutter_markers(markers)
            .render_gutter_marker({
                let (view, reviewed, reverted, data) = (view.clone(), reviewed.clone(), reverted.clone(), data.clone());
                move |marker, _, cx| render_hunk_marker(marker, &data, &reviewed, &reverted, view.clone(), cx)
            })
            .annotations(annotations)
            .render_annotation({
                let view = view.clone();
                move |annotation, _, cx| {
                    let ElementId::NamedInteger(_, id) = annotation.id() else { return div().into_any_element() };
                    render_comment(*id, &comments, &drafts, view.clone(), cx)
                }
            })
            .on_add_annotation({
                let view = view.clone();
                move |range, window, cx| {
                    let path = range.path().clone();
                    let range = range.clone();
                    let _ = view.update(cx, |this, cx| this.start_comment(Some(&range), path, window, cx));
                }
            })
            .on_line_hover({
                let hovered = self.hovered.clone();
                move |position, _, _| {
                    if let Some(position) = position {
                        *hovered.borrow_mut() = Some((position.clone(), Instant::now()));
                    }
                }
            })
            .on_line_click({
                let view = view.clone();
                move |position, _, _, cx| {
                    let path = position.path().clone();
                    let _ = view.update(cx, |this, cx| {
                        if this.selected.as_ref() != Some(&path) {
                            this.selected = Some(path.clone());
                            let id = model::file_item_id(&path);
                            this.tree.update(cx, |t, cx| {
                                if let Some(ix) = t.index_of(&id) {
                                    t.set_selected_index(Some(ix), cx);
                                    t.scroll_to_item(ix, ScrollStrategy::Center);
                                }
                            });
                            cx.notify();
                        }
                    });
                }
            })
            .render_header_title_suffix({
                let (conflicts, data) = (conflicts.clone(), data.clone());
                move |file, _, cx| {
                    let others = conflicts.get(file.path().as_ref());
                    let reason = data.index_of(file.path()).and_then(|ix| {
                        let f = &data.files[ix];
                        model::starts_collapsed(f.path(), f.additions + f.deletions)
                    });
                    h_flex()
                        .gap_1p5()
                        .when_some(reason, |el, reason| el.child(div().text_xs().text_color(cx.theme().muted_foreground).child(reason)))
                        .when_some(others.cloned(), |el, others| {
                        let tip = format!("Also changed in {}", others.join(", "));
                        el.child(
                            div()
                                .id(SharedString::from(format!("conflict-{}", file.path())))
                                .child(Icon::new(Lucide::TriangleAlert).xsmall().text_color(cx.theme().warning))
                                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                        )
                    })
                }
            })
            .render_header_suffix({
                let (view, data, reviewed) = (view.clone(), data.clone(), reviewed.clone());
                move |file, _, _| {
                    let path = file.path().clone();
                    let Some(ix) = data.index_of(&path) else { return h_flex().into_any_element() };
                    let done = data.file_reviewed(ix, &reviewed);
                    let id = data.file_ids[ix];
                    let deleted = data.files[ix].kind == orbit_proto::FileDiffKind::Deleted;
                    // Added and deleted files already show every line.
                    let partial = matches!(data.files[ix].kind, orbit_proto::FileDiffKind::Modified | orbit_proto::FileDiffKind::Renamed);
                    let v = view.clone();
                    h_flex()
                        .gap_1()
                        .child(
                            Checkbox::new(("viewed", id))
                                .label("Viewed")
                                .checked(done)
                                .on_click(move |checked: &bool, _, cx| {
                                    let checked = *checked;
                                    let _ = v.update(cx, |this, cx| this.set_file_reviewed(ix, checked, cx));
                                }),
                        )
                        .child(file_menu(("file-menu", id), ix, path, deleted, partial, view.clone()))
                        .into_any_element()
                }
            });
        div().size_full().min_w_0().child(diff).into_any_element()
    }

    fn render_comment_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.comments.len() + self.drafts.iter().filter(|d| !d.comment.text.is_empty()).count();
        if count == 0 && self.drafts.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let busy = self.thread_record(cx).is_some_and(|t| t.status.is_busy());
        let saved = self.comments.len();
        Some(
            h_flex()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                .child(Icon::new(Lucide::MessageSquare).small().text_color(theme.muted_foreground))
                .child(
                    v_flex()
                        .flex_1()
                        .child(div().text_sm().child(match saved {
                            0 => "Finish the comment to send it".to_owned(),
                            1 => "1 comment for the agent".to_owned(),
                            n => format!("{n} comments for the agent"),
                        }))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(if busy {
                            "They go as one message after the current turn."
                        } else {
                            "They go as one message with each file, line and change."
                        })),
                )
                .child(
                    Button::new("discard-comments")
                        .small()
                        .ghost()
                        .label("Discard")
                        .disabled(saved == 0)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.drafts.clear();
                            this.store_comments(Vec::new(), cx);
                        })),
                )
                .child(
                    Button::new("comments-to-composer")
                        .small()
                        .outline()
                        .icon(Lucide::MessageSquarePlus)
                        .label("Add to composer")
                        .disabled(saved == 0)
                        .tooltip("Put them in the message you are writing, to send with your own words")
                        .on_click(cx.listener(|this, _, window, cx| this.add_comments_to_composer(window, cx))),
                )
                .child(
                    Button::new("send-comments")
                        .small()
                        .primary()
                        .icon(Lucide::Send)
                        .label(if busy { "Queue for agent" } else { "Send to agent" })
                        .disabled(saved == 0)
                        .tooltip_with_action("Send your comments to the agent", &SendComments, Some(CONTEXT))
                        .on_click(cx.listener(|this, _, window, cx| this.send_comments(window, cx))),
                )
                .into_any_element(),
        )
    }
}

fn render_hunk_marker(
    marker: &DiffGutterMarker,
    data: &Rc<ReviewData>,
    reviewed: &Rc<HashSet<u64>>,
    reverted: &Rc<HashMap<u64, String>>,
    view: WeakEntity<ReviewView>,
    cx: &App,
) -> AnyElement {
    let ElementId::NamedInteger(_, hid) = marker.id() else { return div().into_any_element() };
    let hid = *hid;
    let done = reviewed.contains(&hid);
    let undo = reverted.get(&hid).cloned();
    let theme = cx.theme();
    let path = marker.position().path().clone();
    let position = marker.position().clone();
    let (icon, color, tip) = if undo.is_some() {
        (IconName::Undo2, theme.muted_foreground, "Reverted: open to undo")
    } else if done {
        (IconName::CircleCheck, theme.success, "Reviewed: open for actions")
    } else {
        (IconName::Ellipsis, theme.muted_foreground, "Review this change")
    };
    let _ = data;
    // The marker sits in a code row; its menu reads in the interface font.
    let font = theme.font_family.clone();
    let button = Button::new(("hunk-marker", hid))
        .ghost()
        .xsmall()
        .compact()
        .icon(Icon::new(icon).text_color(color))
        .named_tooltip(tip)
        .dropdown_menu(move |menu, _, _| {
            let mut menu = menu.min_w(px(220.));
            let v = view.clone();
            menu = menu.item(
                PopupMenuItem::new(if done { "Mark unreviewed" } else { "Mark reviewed" })
                    .icon(if done { IconName::Undo2 } else { IconName::CircleCheck })
                    .on_click(move |_, _, cx| {
                        let _ = v.update(cx, |this, cx| this.toggle_hunk_reviewed(hid, cx));
                    }),
            );
            let v = view.clone();
            let (path, position) = (path.clone(), position.clone());
            menu = menu.item(PopupMenuItem::new("Comment on this change…").icon(Lucide::MessageSquare).on_click(move |_, window, cx| {
                let range = DiffLineRange::new(path.clone(), position.side(), position.line(), position.line());
                let _ = v.update(cx, |this, cx| {
                    // Quote the whole hunk.
                    let range = this.hunk_range(hid).unwrap_or(range);
                    this.start_comment(Some(&range), path.clone(), window, cx)
                });
            }));
            menu = menu.separator();
            let v = view.clone();
            match undo.clone() {
                Some(patch) => menu.item(PopupMenuItem::new("Undo revert").icon(IconName::Undo2).on_click(move |_, window, cx| {
                    let _ = v.update(cx, |this, cx| {
                        undo_revert(&this.app, this.thread, &this.repo, patch.clone(), Some(hid), cx.weak_entity(), window, cx);
                    });
                })),
                None => menu.item(PopupMenuItem::new("Revert this change").icon(Lucide::RotateCcw).on_click(move |_, window, cx| {
                    let _ = v.update(cx, |this, cx| this.revert_hunk(hid, window, cx));
                })),
            }
        });
    div().font_family(font).child(button).into_any_element()
}

impl ReviewView {
    /// The lines a hunk changed, from its first to its last changed line.
    fn hunk_range(&self, hid: u64) -> Option<DiffLineRange> {
        let &(file, h) = self.data.hunks.get(&hid)?;
        let hunk = self.data.files[file].hunks.get(h)?;
        let changed = |l: &&orbit_proto::DiffLine| matches!(l.kind, orbit_proto::LineKind::Added | orbit_proto::LineKind::Removed);
        let pos = |l: &orbit_proto::DiffLine| match l.kind {
            orbit_proto::LineKind::Added => (DiffSide::Modified, l.new_no.unwrap_or(1) as usize),
            _ => (DiffSide::Original, l.old_no.unwrap_or(1) as usize),
        };
        let first = hunk.lines.iter().find(changed).map(pos)?;
        let last = hunk.lines.iter().rev().find(changed).map(pos)?;
        Some(DiffLineRange::new(self.data.path(file), first.0, first.1, last.1).with_end_side(last.0))
    }
}

/// A diff path of the repository `repo` (relative to the workspace, empty
/// for the workspace's own) as a path relative to the workspace.
fn workspace_path(repo: &str, path: &str) -> String {
    let repo = repo.trim_matches('/');
    if repo.is_empty() { path.to_owned() } else { format!("{repo}/{path}") }
}

fn file_menu(
    id: impl Into<ElementId>,
    file: usize,
    path: SharedString,
    deleted: bool,
    partial: bool,
    view: WeakEntity<ReviewView>,
) -> impl IntoElement {
    Button::new(id).ghost().xsmall().compact().icon(IconName::Ellipsis).named_tooltip("File actions").dropdown_menu(move |menu: PopupMenu, window, cx| {
        // Where the file is on disk, and its first changed line.
        let target = view.upgrade().and_then(|v| {
            let v = v.read(cx);
            let line = v.data.hunk_anchor(file, 0).and_then(|(side, line)| (side == Side::New).then_some(line));
            v.root(cx).map(|root| (root.join(workspace_path(&v.repo, path.as_ref())), line))
        });
        let v = view.clone();
        let p = path.clone();
        // The file as it is now, in the thread's own file viewer.
        let menu = menu.min_w(px(240.)).item(PopupMenuItem::new("Open in file viewer").icon(IconName::File).disabled(deleted).on_click({
            let (v, p) = (view.clone(), path.clone());
            move |_, window, cx| {
                let _ = v.update(cx, |this, cx| this.open_in_viewer(&p, file, window, cx));
            }
        }));
        let menu = menu.item(PopupMenuItem::new("Comment on file…").icon(Lucide::MessageSquare).on_click(move |_, window, cx| {
            let _ = v.update(cx, |this, cx| this.start_comment(None, p.clone(), window, cx));
        }));
        let v = view.clone();
        let menu = menu.item(PopupMenuItem::new("Show all lines").icon(Lucide::UnfoldVertical).disabled(!partial).on_click(move |_, window, cx| {
            let _ = v.update(cx, |this, cx| this.show_whole_file(file, window, cx));
        }));
        let p = path.clone();
        let menu = menu.separator().item(PopupMenuItem::new("Copy path").icon(IconName::Copy).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(p.to_string()));
        }));
        let open = target.clone();
        let menu = menu.item(PopupMenuItem::new(crate::files::editor::open_label(cx)).icon(IconName::ExternalLink).disabled(deleted).on_click(
            move |_, _, cx| {
                if let Some((file, line)) = &open {
                    crate::files::editor::open_file(file, *line, cx);
                }
            },
        ));
        let editors: Vec<(&'static str, &'static str)> = crate::files::editor::installed(cx).iter().map(|e| (e.id, e.label)).collect();
        let menu = if deleted {
            menu
        } else {
            let target = target.clone();
            menu.submenu("Open with", window, cx, move |mut sub, _, _| {
                for (id, label) in &editors {
                    let (id, target) = (*id, target.clone());
                    sub = sub.item(PopupMenuItem::new(*label).on_click(move |_, _, cx| {
                        if let Some((file, line)) = &target {
                            crate::files::editor::open_file_in(id, file, *line, cx);
                        }
                    }));
                }
                let target = target.clone();
                sub.separator().item(PopupMenuItem::new("Default app").on_click(move |_, _, cx| {
                    if let Some((file, line)) = &target {
                        crate::files::editor::open_file_in(crate::files::editor::SYSTEM, file, *line, cx);
                    }
                }))
            })
        };
        let reveal = target.clone();
        let menu = menu.item(PopupMenuItem::new("Show in folder").icon(IconName::FolderOpen).disabled(deleted).on_click(move |_, _, cx| {
            if let Some((file, _)) = &reveal {
                cx.reveal_path(file);
            }
        }));
        let v = view.clone();
        menu.separator().item(PopupMenuItem::new("Revert file").icon(Lucide::RotateCcw).on_click(move |_, window, cx| {
            let _ = v.update(cx, |this, cx| this.revert_file(file, window, cx));
        }))
    })
}

fn render_comment(
    id: u64,
    comments: &Rc<Vec<Comment>>,
    drafts: &Rc<HashMap<u64, (Comment, Entity<TextareaState>)>>,
    view: WeakEntity<ReviewView>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let shell = |location: String| {
        v_flex()
            .mx_2()
            .my_1()
            .p_2()
            .gap_1p5()
            .max_w(rems(44.))
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .font_family(theme.font_family.clone())
            .text_sm()
            .child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::MessageSquare).xsmall())
                    .child(format!("Comment on {location}")),
            )
    };
    if let Some((comment, input)) = drafts.get(&id) {
        let (v1, v2) = (view.clone(), view.clone());
        return shell(comment.location())
            .child(Textarea::new(input))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(Button::new(("cancel-comment", id)).small().ghost().label("Cancel").on_click(move |_, _, cx| {
                        let _ = v1.update(cx, |this, cx| this.cancel_draft(id, cx));
                    }))
                    .child(Button::new(("save-comment", id)).small().primary().label("Save comment").on_click(move |_, window, cx| {
                        let _ = v2.update(cx, |this, cx| this.save_draft(id, window, cx));
                    })),
            )
            .into_any_element();
    }
    let Some(comment) = comments.iter().find(|c| c.id == id) else { return div().into_any_element() };
    let (v1, v2) = (view.clone(), view);
    shell(comment.location())
        .child(div().whitespace_normal().child(comment.text.clone()))
        .child(
            h_flex()
                .gap_1()
                .justify_end()
                .child(Button::new(("edit-comment", id)).xsmall().ghost().label("Edit").on_click(move |_, window, cx| {
                    let _ = v1.update(cx, |this, cx| this.edit_comment(id, window, cx));
                }))
                .child(Button::new(("delete-comment", id)).xsmall().ghost().label("Delete").on_click(move |_, _, cx| {
                    let _ = v2.update(cx, |this, cx| this.delete_comment(id, cx));
                })),
        )
        .into_any_element()
}

impl Focusable for ReviewView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ReviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(perf) = &mut self.perf {
            perf.frame();
            window.request_animation_frame();
        }
        let p = prefs(cx);
        let conflicts = Rc::new(self.conflicts(cx));
        let body = if let Some(error) = &self.error {
            let (title, action) = if self.load_failed {
                let retry = Button::new("review-retry")
                    .outline()
                    .label("Try again")
                    .on_click(cx.listener(|this, _, _, cx| this.load(cx)))
                    .into_any_element();
                ("Couldn’t load the changes", Some(retry))
            } else {
                let title = match self.scope {
                    Scope::Branch => "No branch to compare with",
                    Scope::Commit => "No commit to show",
                    _ => "No turns yet",
                };
                (title, None)
            };
            crate::ui::empty_state(Icon::new(Lucide::FileDiff), title, error.clone(), action, cx).into_any_element()
        } else if self.loading && self.data.is_empty() {
            v_flex().flex_1().items_center().justify_center().child(Spinner::new()).into_any_element()
        } else if self.visible.is_empty() && self.hidden_tests > 0 && self.filter_text.trim().is_empty() {
            // Every changed file is a test and the setting hides tests.
            let show = Button::new("empty-show-tests")
                .outline()
                .label("Show test files")
                .on_click(cx.listener(|this, _, _, cx| this.set_hide_tests(false, cx)))
                .into_any_element();
            crate::ui::empty_state(
                Icon::new(Lucide::FlaskConical),
                model::hidden_tests_label(self.hidden_tests),
                "Only test files changed here, and Hide test files is on.",
                Some(show),
                cx,
            )
            .into_any_element()
        } else if self.data.is_empty() {
            let turn = self.turn_number(cx);
            let help = match self.scope {
                Scope::Uncommitted => "Everything is committed. When the agent edits files, each change shows here to keep or revert.".to_owned(),
                Scope::Branch => "This branch has nothing the other one doesn’t.".to_owned(),
                _ if self.ignore_whitespace => "Only whitespace changed here, and Hide whitespace changes is on.".to_owned(),
                _ if !self.left_out.is_empty() => "Every file this turn changed came from a pull, merge or rebase.".to_owned(),
                Scope::Commit => "This commit doesn’t change any files.".to_owned(),
                Scope::Turn if self.through_now => format!("Turn {turn} and the turns after it didn’t change any files."),
                Scope::Turn => format!("Turn {turn} didn’t change any files."),
                Scope::Thread => "No turn in this thread has changed files yet.".to_owned(),
            };
            // The one setting that can hide every change gets its way back
            // here, since the summary row and its View menu are hidden.
            let action = self.ignore_whitespace.then(|| {
                Button::new("empty-show-whitespace")
                    .outline()
                    .label("Show whitespace changes")
                    .on_click(cx.listener(|this, _, _, cx| this.set_ignore_whitespace(false, cx)))
                    .into_any_element()
            });
            crate::ui::empty_state(Icon::new(Lucide::FileDiff), "No changes", help, action, cx).into_any_element()
        } else {
            let tree_panel = self.render_tree_panel(conflicts.clone(), cx);
            let diff = self.render_diff(conflicts.clone(), cx);
            h_resizable("review-split")
                .with_state(&self.split)
                .child(resizable_panel().size(px(240.)).size_range(px(160.)..px(520.)).visible(p.tree).child(tree_panel))
                .child(resizable_panel().child(diff))
                .into_any_element()
        };
        v_flex()
            .id("review")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_next_file))
            .on_action(cx.listener(Self::on_previous_file))
            .on_action(cx.listener(Self::on_next_change))
            .on_action(cx.listener(Self::on_previous_change))
            .on_action(cx.listener(Self::on_toggle_viewed))
            .on_action(cx.listener(Self::on_toggle_wrap))
            .on_action(cx.listener(Self::on_toggle_tree))
            .on_action(cx.listener(Self::on_send))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(cx.listener(Self::on_find))
            .size_full()
            .gap_2()
            .child(self.render_toolbar(cx))
            // The summary and its View menu describe the files on show;
            // with none, the empty state says why.
            .when(!self.data.is_empty(), |el| el.child(self.render_summary(cx)))
            .children(branch::banner(&self.app, self.thread, cx))
            .children(self.render_conflicts(&conflicts, cx))
            .children(self.render_find(cx))
            .child(div().flex_1().min_h_0().child(body))
            .children(self.render_comment_bar(cx))
    }
}

// ── Opening ───────────────────────────────────────────────────────────────

/// The sheet that is open, so the shortcut can close it again.
#[derive(Default)]
struct OpenSheet(Option<(ThreadId, WeakEntity<ReviewView>)>);

impl Global for OpenSheet {}

/// Opens the review sheet for `thread`, or closes it when it is already
/// open for that thread.
pub fn open(app: Entity<AppState>, thread: ThreadId, window: &mut Window, cx: &mut App) {
    let open_for = cx.try_global::<OpenSheet>().and_then(|s| s.0.as_ref()).filter(|(_, v)| v.upgrade().is_some()).map(|(t, _)| *t);
    if open_for == Some(thread) && window.has_active_sheet(cx) {
        window.close_sheet(cx);
        cx.set_global(OpenSheet(None));
        return;
    }
    open_at(app, thread, None, window, cx);
}

/// What runs once a commit, push or pull request has landed (or failed):
/// the caller refreshes what it shows.
pub type AfterGit = Rc<dyn Fn(&mut Window, &mut App)>;

/// What text generation reads to write a commit message or a pull
/// request: the task, then the patch, within a budget.
fn change_context(thread: Option<&Thread>, files: &[FileDiff]) -> String {
    const BUDGET: usize = 48 * 1024;
    let mut out = String::new();
    if let Some(t) = thread {
        out.push_str(&format!("Task: {}\n\n", crate::thread::display_title(t)));
    }
    let mut left = Vec::new();
    for f in files {
        if out.len() + f.raw.len() <= BUDGET {
            out.push_str(&f.raw);
        } else {
            left.push(f.path());
        }
    }
    if !left.is_empty() {
        out.push_str(&format!("\n…and {} more changed files: {}\n", left.len(), left.join(", ")));
    }
    out
}

/// Opens a git dialog from outside the sheet (the thread header's ship
/// pill) once the patch it describes is read.
fn with_patch(
    app: Entity<AppState>,
    thread: ThreadId,
    scope: DiffScope,
    window: &mut Window,
    cx: &mut App,
    open: impl FnOnce(Entity<AppState>, Vec<FileDiff>, String, &mut Window, &mut App) + 'static,
) {
    let task = app.update(cx, |app, cx| app.call(Command::Diff { thread, scope }, cx));
    window
        .spawn(cx, async move |cx| {
            let patch = match task.await {
                Ok(Reply::Diff(patch)) => patch,
                Ok(_) => String::new(),
                Err(message) => {
                    let _ = cx.update(|window, cx| {
                        window.push_notification(crate::notify::error(message).title("Couldn’t read the changes"), cx)
                    });
                    return;
                }
            };
            let files = cx.background_spawn(async move { orbit_proto::diff::parse(&patch) }).await;
            let _ = cx.update(|window, cx| {
                let context = change_context(app.read(cx).state().threads.get(&thread), &files);
                open(app, files, context, window, cx);
            });
        })
        .detach();
}

/// The commit dialog for `thread`'s uncommitted work, from outside the
/// sheet; its message is written from those changes.
pub fn commit_changes(app: Entity<AppState>, thread: ThreadId, after: AfterGit, window: &mut Window, cx: &mut App) {
    with_patch(app, thread, DiffScope::Uncommitted, window, cx, move |app, _, context, window, cx| {
        dialogs::commit(app, thread, context, after, window, cx)
    });
}

/// Pushes `thread`'s branch, from outside the sheet.
pub fn push(app: Entity<AppState>, thread: ThreadId, after: AfterGit, window: &mut Window, cx: &mut App) {
    dialogs::push(app, thread, after, window, cx);
}

/// The pull request dialog for `thread`'s work, from outside the sheet;
/// title and description are written from every change of the thread.
pub fn create_pull_request(app: Entity<AppState>, thread: ThreadId, after: AfterGit, window: &mut Window, cx: &mut App) {
    with_patch(app, thread, DiffScope::Thread, window, cx, move |app, files, context, window, cx| {
        let files = files.iter().map(|f| f.path().to_owned()).collect();
        dialogs::create_pr(app, thread, files, context, after, window, cx)
    });
}

/// A commit link in a reply: the review opens on that commit when the
/// thread's repository has it, and the browser opens the link otherwise.
pub fn open_commit_link(app: Entity<AppState>, thread: ThreadId, sha: String, url: String, window: &mut Window, cx: &mut App) {
    let request = DiffRequest::new(thread, DiffScope::Commit(sha.clone()));
    let task = app.update(cx, |app, cx| app.call(Command::Review(Box::new(ReviewCommand::Diff(request))), cx));
    window
        .spawn(cx, async move |cx| {
            let known = task.await.is_ok();
            let _ = cx.update(|window, cx| {
                if known {
                    open_at(app, thread, Some(DiffScope::Commit(sha)), window, cx);
                } else {
                    cx.open_url(&url);
                }
            });
        })
        .detach();
}

/// Opens the review sheet on a given scope (a turn's diff from its
/// summary, for example).
pub fn open_at(app: Entity<AppState>, thread: ThreadId, scope: Option<DiffScope>, window: &mut Window, cx: &mut App) {
    open_with(app, thread, scope, None, window, cx);
}

/// Opens the review sheet on a scope with one file selected and expanded
/// (a step's file from the inspector). `path` may be absolute or relative
/// to the repository, as tools report it.
pub fn open_file(app: Entity<AppState>, thread: ThreadId, scope: Option<DiffScope>, path: String, window: &mut Window, cx: &mut App) {
    open_with(app, thread, scope, Some(path), window, cx);
}

fn open_with(
    app: Entity<AppState>,
    thread: ThreadId,
    scope: Option<DiffScope>,
    reveal: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    bind_keys(cx);
    let view = cx.new(|cx| {
        let mut view = ReviewView::new(app, thread, scope, window, cx);
        view.reveal = reveal;
        view
    });
    cx.set_global(OpenSheet(Some((thread, view.downgrade()))));
    let focus = view.read(cx).focus.clone();
    window.open_sheet_at(Placement::Right, cx, move |sheet, _, _| {
        sheet.size(rems(68.)).resizable(true).title("Review changes").child(view.clone())
    });
    window.defer(cx, move |window, cx| focus.focus(window, cx));
}

/// "Turn 3 · Fix the parser" for turns 1 to `turns`: the loaded timeline's
/// prompt first, then the engine's, else just "Turn 3".
fn turn_labels(turns: u32, loaded: &HashMap<u32, String>, fetched: &HashMap<u32, String>) -> Vec<(u32, SharedString)> {
    (1..=turns)
        .map(|n| {
            let prompt = [loaded.get(&n), fetched.get(&n)].into_iter().flatten().map(|p| p.trim()).find(|p| !p.is_empty());
            let label = match prompt {
                Some(p) => {
                    let cut: String = p.chars().take(48).collect();
                    let ellipsis = if cut.len() < p.len() { "…" } else { "" };
                    format!("Turn {n} · {cut}{ellipsis}")
                }
                None => format!("Turn {n}"),
            };
            (n, label.into())
        })
        .collect()
}

/// Whether a turn up to `turns` has no prompt from either source.
fn missing_prompts(turns: u32, loaded: &HashMap<u32, String>, fetched: &HashMap<u32, String>) -> bool {
    (1..=turns).any(|n| !loaded.contains_key(&n) && !fetched.contains_key(&n))
}

#[cfg(test)]
mod picker_tests {
    use std::collections::HashMap;

    use super::{missing_prompts, turn_labels, workspace_path};

    fn prompts(pairs: &[(u32, &str)]) -> HashMap<u32, String> {
        pairs.iter().map(|(n, p)| (*n, (*p).to_owned())).collect()
    }

    #[test]
    fn turns_not_paged_in_are_named_from_the_log() {
        // Only turns 3 and 4 are loaded; the log knows 1 and 2.
        let loaded = prompts(&[(3, "Add a benchmark"), (4, "Ship it")]);
        assert!(missing_prompts(4, &loaded, &HashMap::new()));
        let fetched = prompts(&[(1, "Fix the parser"), (2, "  "), (3, "stale")]);
        let labels: Vec<String> = turn_labels(4, &loaded, &fetched).into_iter().map(|(_, l)| l.to_string()).collect();
        assert_eq!(labels, ["Turn 1 · Fix the parser", "Turn 2", "Turn 3 · Add a benchmark", "Turn 4 · Ship it"]);
        assert!(!missing_prompts(4, &loaded, &fetched));
        let long = prompts(&[(1, &"x".repeat(60))]);
        assert_eq!(turn_labels(1, &long, &HashMap::new())[0].1.to_string(), format!("Turn 1 · {}…", "x".repeat(48)));
    }

    #[test]
    fn a_nested_repositorys_files_open_from_the_workspace() {
        assert_eq!(workspace_path("", "src/lib.rs"), "src/lib.rs");
        assert_eq!(workspace_path("libs/inner", "src/lib.rs"), "libs/inner/src/lib.rs");
        assert_eq!(workspace_path("libs/inner/", "src/lib.rs"), "libs/inner/src/lib.rs");
    }
}

#[cfg(test)]
mod scope_tests {
    use super::{SCOPES, Scope};

    #[test]
    fn a_folder_without_git_keeps_only_the_turn_scopes() {
        let offered: Vec<&str> = SCOPES.iter().filter(|(s, _)| !s.needs_git()).map(|(_, label)| *label).collect();
        assert_eq!(offered, ["Turn", "All turns"]);
        assert!(Scope::Commit.needs_git() && Scope::Branch.needs_git() && Scope::Uncommitted.needs_git());
    }

    #[test]
    fn the_commit_tab_does_not_echo_the_commit_button() {
        assert!(SCOPES.iter().all(|(_, label)| *label != "Commit"));
    }
}
