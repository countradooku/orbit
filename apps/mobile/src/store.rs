//! The app's state: the client core (`orbit-mobile`) and the signals the
//! screens read, kept current by tasks that drain the core's streams on the
//! engine thread. Only the core speaks to the host; the screens call its
//! command methods and read these signals.

use std::path::PathBuf;
use std::sync::Arc;

use nsh_core::prelude::*;
use nsh_core::platform::Os;
use nsh_core::storage::Storage;
use orbit_mobile::*;

/// Where the app keeps its encrypted cache, under NSH's data directory.
const CACHE_FOLDER: &str = "orbit";
/// The storage key of the cache's key (hex).
const KEY_ENTRY: &str = "orbit.cache-key";
/// Tests and development builds point the app at another folder with this.
pub const DATA_DIR_ENV: &str = "ORBIT_MOBILE_DATA";

/// The app's tabs; the Inbox is home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Inbox,
    Threads,
    Computers,
    /// Workflows, usage and the rest.
    More,
}

/// A page pushed over the tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// The tabs.
    Home,
    /// A thread's timeline.
    Thread(u64),
    /// Pair another computer.
    Pair,
    /// A thread's settings: model, options, mode, access.
    Settings(u64),
    /// A thread's changes, for review.
    Review(u64),
    /// The host's terminals, from a thread.
    Terminals(u64),
    /// One terminal, live.
    Terminal(u64),
    /// A folder of a thread (`""` is its own).
    Files(u64, String),
    /// A file of a thread.
    File(u64, String),
    /// Workflow runs, workflows and schedules.
    Workflows,
    /// Limits and usage.
    Usage,
    /// Pull requests of the projects.
    PullRequests,
    /// One pull request: its project and number.
    PullRequest(u64, u64),
    /// Issues.
    Issues,
    /// One issue: its project, tracker and key.
    Issue(Option<u64>, String, String),
    /// A pull request's changed files: its project and number.
    PullRequestDiff(u64, u64),
    /// The changes waiting to be sent.
    Outbox,
    /// Crash reports and Copy diagnostics.
    Diagnostics,
    /// The computer's simulators and emulators.
    Devices,
    /// One device, live: its id and name.
    Device(String, String),
    /// Where dictation is recognized.
    Dictation,
    /// The computer's localhost ports, to preview.
    Previews,
    /// A page of the computer's localhost, in the web view: what was
    /// typed or picked (`5173`, `localhost:3000/path`).
    Preview(String),
}

/// The open thread's timeline as the app holds it: the rows the core sent,
/// in order, by their stable ids.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TimelineView {
    pub thread: Option<u64>,
    pub rows: Vec<TimelineRow>,
    pub has_earlier: bool,
    pub from_cache: bool,
}

/// A thread action that can be undone, offered briefly.
#[derive(Debug, Clone, PartialEq)]
pub struct UndoOffer {
    pub thread: u64,
    pub undo: ThreadAction,
    /// "Settled “Fix the parser”".
    pub label: String,
    /// Tells offers apart, so an old one's timer leaves a newer one.
    pub serial: u64,
}

/// Everything the screens share. Cheap to clone: signals are handles, and
/// the core is behind an `Arc`.
#[derive(Clone, Copy)]
pub struct Store {
    /// `None` when the core could not open (the reason is in `fatal`).
    core_cell: Stored<Option<Arc<OrbitCore>>>,
    pub fatal: Signal<Option<String>>,
    pub hosts: Signal<Vec<HostSummary>>,
    pub connection: Signal<ConnectionState>,
    pub threads: Signal<Vec<ThreadRow>>,
    pub projects: Signal<Vec<ProjectRow>>,
    pub from_cache: Signal<bool>,
    pub inbox: Signal<Vec<InboxItem>>,
    /// A failure of something the user asked for, shown briefly.
    pub notice: Signal<Option<String>>,
    /// The pairing form (a link that opens the app fills it).
    pub pair: crate::pair::PairForm,
    pub tab: Signal<Tab>,
    /// The pages, bottom to top; `Home` is always first.
    pub routes: Signal<Vec<Route>>,
    pub timeline: Signal<TimelineView>,
    pub undo: Signal<Option<UndoOffer>>,
    /// The open thread's composer.
    pub composer: Signal<Option<ComposerState>>,
    /// Threads whose files changed on the host since their diff was read.
    pub stale_diffs: Signal<Vec<u64>>,
    /// The terminal shown, and its output not drawn yet.
    pub attached_terminal: Signal<Option<u64>>,
    pub terminal_output: Signal<Vec<u8>>,
    pub terminal_ended: Signal<bool>,
    /// Bumped when terminals open, end or change program.
    pub terminals_changed: Signal<u64>,
    pub workflow_runs: Signal<Vec<WorkflowRunRow>>,
    pub workflow_defs: Signal<Vec<WorkflowDefRow>>,
    pub schedules: Signal<Vec<ScheduleRow>>,
    pub usage: Signal<Vec<AccountRow>>,
    /// The changes waiting for the connection (`orbit_mobile::outbox`).
    pub outbox: Signal<OutboxUpdate>,
    /// The keyboard shortcuts sheet is open (`crate::shortcuts`).
    pub shortcuts_open: Signal<bool>,
    /// One screen at a time, or split on a tablet (`crate::layout`).
    pub layout: Signal<crate::layout::Layout>,
    /// The thread beside the sidebar when split.
    pub selected: Signal<Option<u64>>,
    /// The selected thread's Changes beside its timeline (wide splits).
    pub side_panel: Signal<bool>,
}

impl Store {
    /// The store of the running app (provided by the root).
    pub fn get() -> Store {
        use_context::<Store>().expect("the root provides the store")
    }

    /// Opens the core on the app's data folder and starts reading its
    /// streams. Call once, from the root component.
    pub fn open() -> Store {
        let disconnected = ConnectionState {
            host_id: None,
            phase: ConnectionPhase::Offline,
            reason: String::new(),
            problem: ConnectionProblem::None,
            fix: String::new(),
        };
        let store = Store {
            core_cell: stored(None),
            fatal: signal(None),
            hosts: signal(Vec::new()),
            connection: signal(disconnected),
            threads: signal(Vec::new()),
            projects: signal(Vec::new()),
            from_cache: signal(false),
            inbox: signal(Vec::new()),
            notice: signal(None),
            pair: crate::pair::PairForm::new(),
            tab: signal(Tab::Inbox),
            routes: signal(vec![Route::Home]),
            timeline: signal(TimelineView::default()),
            undo: signal(None),
            composer: signal(None),
            stale_diffs: signal(Vec::new()),
            attached_terminal: signal(None),
            terminal_output: signal(Vec::new()),
            terminal_ended: signal(false),
            terminals_changed: signal(0),
            workflow_runs: signal(Vec::new()),
            workflow_defs: signal(Vec::new()),
            schedules: signal(Vec::new()),
            usage: signal(Vec::new()),
            outbox: signal(OutboxUpdate::default()),
            shortcuts_open: signal(false),
            layout: signal(crate::layout::Layout::Stack),
            selected: signal(None),
            side_panel: signal(false),
        };
        match open_core() {
            Ok(core) => {
                let core = Arc::new(core);
                store.core_cell.replace(Some(core.clone()));
                store.listen(&core);
                store.refresh_hosts();
                // Start on the most recently used host.
                if let Some(first) = core.hosts().first() {
                    let _ = core.connect(first.id.clone());
                }
            }
            Err(error) => store.fatal.set(Some(error)),
        }
        store
    }

    /// The core, `None` when it did not open.
    pub fn core(&self) -> Option<Arc<OrbitCore>> {
        self.core_cell.get()
    }

    /// Reads the hosts and their summaries again.
    pub fn refresh_hosts(&self) {
        if let Some(core) = &self.core() {
            self.hosts.set(core.host_summaries());
        }
    }

    /// Shows `message` briefly.
    pub fn say(&self, message: impl Into<String>) {
        self.notice.set(Some(message.into()));
    }

    /// Drains each of the core's streams into the signals, on the engine
    /// thread: the core never calls into the UI.
    fn listen(&self, core: &Arc<OrbitCore>) {
        let store = *self;
        let connection = core.connection_updates();
        spawn(async move {
            while let Some(state) = connection.next().await {
                let host_changed = store.connection.with_untracked(|c| c.host_id != state.host_id || c.phase != state.phase);
                store.connection.set(state);
                if host_changed {
                    store.refresh_hosts();
                }
            }
        });

        let store = *self;
        let threads = core.thread_updates();
        spawn(async move {
            while let Some(diff) = threads.next().await {
                store.apply_threads(diff);
                store.refresh_hosts();
            }
        });

        let store = *self;
        let inbox = core.inbox_updates();
        spawn(async move {
            while let Some(update) = inbox.next().await {
                store.inbox.set(update.items);
            }
        });

        let store = *self;
        let timelines = core.timeline_updates();
        spawn(async move {
            while let Some(diff) = timelines.next().await {
                store.apply_timeline(diff);
            }
        });

        let store = *self;
        let code = core.code_updates();
        spawn(async move {
            while let Some(update) = code.next().await {
                store.apply_code(update);
            }
        });

        let store = *self;
        let outbox = core.outbox_updates();
        spawn(async move {
            while let Some(update) = outbox.next().await {
                store.outbox.set(update);
            }
        });

        let store = *self;
        let notices = core.notices();
        spawn(async move {
            while let Some(notice) = notices.next().await {
                store.say(notice.message);
            }
        });
    }

    /// Pushes a page.
    pub fn push(&self, route: Route) {
        if let Route::Thread(id) = route {
            // Split on a tablet: the thread opens beside the sidebar.
            if self.layout.get_untracked().is_split() {
                self.select(id);
                return;
            }
            self.open_thread(id);
        }
        self.routes.update(|r| r.push(route));
    }

    /// Shows `thread` beside the sidebar (split layouts).
    pub fn select(&self, thread: u64) {
        if self.selected.get_untracked() != Some(thread) || self.timeline.with_untracked(|t| t.thread != Some(thread)) {
            self.open_thread(thread);
        }
        self.selected.set(Some(thread));
    }

    /// Pops the top page (the tabs stay).
    pub fn pop(&self) {
        self.truncate(self.routes.with_untracked(Vec::len).saturating_sub(1));
    }

    /// Keeps the first `len` pages (at least the tabs), closing the
    /// timelines of the pages that go.
    pub fn truncate(&self, len: usize) {
        let len = len.max(1);
        let gone: Vec<Route> = self.routes.with_untracked(|r| r.iter().skip(len).cloned().collect());
        if gone.is_empty() {
            return;
        }
        self.routes.update(|r| r.truncate(len));
        for route in gone {
            if let Route::Thread(id) = route {
                self.close_thread(id);
            }
        }
    }

    /// Opens `thread`'s timeline: the core sends a reset with its rows.
    fn open_thread(&self, thread: u64) {
        let Some(core) = &self.core() else { return };
        let previous = self.timeline.with_untracked(|t| t.thread);
        if let Some(previous) = previous.filter(|p| *p != thread) {
            core.close_timeline(previous);
        }
        self.timeline.set(TimelineView { thread: Some(thread), ..Default::default() });
        self.composer.set(core.composer(thread));
        core.open_timeline(thread);
        let rows = core.timeline_rows(thread, 0, u32::MAX);
        if !rows.is_empty() {
            self.timeline.update(|t| t.rows = rows);
        }
        if self.threads.with_untracked(|t| t.iter().any(|r| r.id == thread && r.unread)) {
            core.act(thread, ThreadAction::MarkRead);
        }
    }

    fn close_thread(&self, thread: u64) {
        if let Some(core) = &self.core() {
            core.close_timeline(thread);
        }
        if self.timeline.with_untracked(|t| t.thread == Some(thread)) {
            self.timeline.set(TimelineView::default());
            self.composer.set(None);
        }
    }

    /// Does `action` to `thread` and offers its undo for five seconds.
    pub fn act(&self, thread: u64, action: ThreadAction, label: String) {
        let Some(core) = &self.core() else { return };
        let Some(undo) = core.act(thread, action) else { return };
        let serial = self.undo.with_untracked(|u| u.as_ref().map_or(0, |u| u.serial)) + 1;
        self.undo.set(Some(UndoOffer { thread, undo, label, serial }));
        let offers = self.undo;
        set_timeout(std::time::Duration::from_secs(5), move || {
            if offers.with_untracked(|u| u.as_ref().is_some_and(|u| u.serial == serial)) {
                offers.set(None);
            }
        });
    }

    /// Undoes the offered action.
    pub fn undo_last(&self) {
        if let (Some(core), Some(offer)) = (&self.core(), self.undo.get_untracked()) {
            core.act(offer.thread, offer.undo);
        }
        self.undo.set(None);
    }

    fn apply_timeline(&self, diff: TimelineDiff) {
        if self.timeline.with_untracked(|t| t.thread != Some(diff.thread)) {
            return;
        }
        if diff.reset {
            let rows = self.core().map(|c| c.timeline_rows(diff.thread, 0, diff.total)).unwrap_or_default();
            self.timeline.update(|t| {
                t.rows = rows;
                t.has_earlier = diff.has_earlier;
                t.from_cache = diff.from_cache;
            });
            return;
        }
        self.timeline.update(|t| {
            apply_row_changes(&mut t.rows, diff.changes);
            t.has_earlier = diff.has_earlier;
            t.from_cache = diff.from_cache;
        });
    }

    /// Reads the workflow runs, workflows and schedules again.
    pub fn refresh_workflows(&self) {
        if let Some(core) = &self.core() {
            self.workflow_runs.set(core.workflow_runs());
            self.workflow_defs.set(core.workflows());
            self.schedules.set(core.schedules());
        }
    }

    /// Reads the accounts' limits again.
    pub fn refresh_usage(&self) {
        if let Some(core) = &self.core() {
            self.usage.set(core.usage_accounts());
        }
    }

    /// Shows terminal `term`: its output goes to `terminal_output`.
    pub fn attach_terminal(&self, term: u64) {
        self.attached_terminal.set(Some(term));
        self.terminal_output.set(Vec::new());
        self.terminal_ended.set(false);
    }

    pub fn detach_terminal(&self, term: u64) {
        if self.attached_terminal.get_untracked() == Some(term) {
            self.attached_terminal.set(None);
            self.terminal_output.set(Vec::new());
        }
    }

    fn apply_code(&self, update: CodeUpdate) {
        match update {
            CodeUpdate::Composer(state) if self.timeline.with_untracked(|t| t.thread == Some(state.thread)) => {
                self.composer.set(Some(state));
            }
            CodeUpdate::Workspace { thread }
                if self.routes.with_untracked(|r| r.contains(&Route::Review(thread)))
                    && !self.stale_diffs.with_untracked(|s| s.contains(&thread)) =>
            {
                self.stale_diffs.update(|s| s.push(thread));
            }
            CodeUpdate::TerminalOutput { term, mut data } if self.attached_terminal.get_untracked() == Some(term) => {
                self.terminal_output.update(|out| out.append(&mut data));
            }
            CodeUpdate::TerminalExited { term, .. } => {
                if self.attached_terminal.get_untracked() == Some(term) {
                    self.terminal_ended.set(true);
                }
                self.terminals_changed.update(|n| *n += 1);
            }
            CodeUpdate::Terminals => self.terminals_changed.update(|n| *n += 1),
            CodeUpdate::Workflows => self.refresh_workflows(),
            CodeUpdate::Usage => self.refresh_usage(),
            _ => {}
        }
    }

    fn apply_threads(&self, diff: ThreadListDiff) {
        if let Some(projects) = diff.projects {
            self.projects.set(projects);
        }
        self.from_cache.set(diff.from_cache);
        self.threads.update(|rows| apply_thread_diff(rows, diff.reset, diff.upserted, &diff.removed));
    }
}

/// Applies a timeline's row changes in order (each index is the row's
/// position after the changes before it).
pub fn apply_row_changes(rows: &mut Vec<TimelineRow>, changes: Vec<RowChange>) {
    for change in changes {
        let at = change.index as usize;
        match (change.kind, change.row) {
            (ChangeKind::Inserted, Some(row)) => rows.insert(at.min(rows.len()), row),
            (ChangeKind::Updated, Some(row)) => {
                if let Some(slot) = rows.get_mut(at) {
                    *slot = row;
                }
            }
            (ChangeKind::Removed, _) if at < rows.len() => {
                rows.remove(at);
            }
            _ => {}
        }
    }
}

/// Applies a thread-list diff to `rows`, keeping the list's order.
pub fn apply_thread_diff(rows: &mut Vec<ThreadRow>, reset: bool, upserted: Vec<ThreadRow>, removed: &[u64]) {
    if reset {
        rows.clear();
    }
    rows.retain(|r| !removed.contains(&r.id));
    for row in upserted {
        match rows.iter_mut().find(|r| r.id == row.id) {
            Some(existing) => *existing = row,
            None => rows.push(row),
        }
    }
    sort_rows(rows);
}

/// The app's data folder: `$ORBIT_MOBILE_DATA`, else NSH's data directory.
/// else (a host that keeps no files for the app, such as a headless test
/// runner) a temporary folder for this run.
pub(crate) fn data_folder() -> PathBuf {
    let dir = std::env::var_os(DATA_DIR_ENV)
        .map(PathBuf::from)
        .or_else(data_dir)
        .unwrap_or_else(|| std::env::temp_dir().join(format!("orbit-mobile-{}", std::process::id())));
    dir.join(CACHE_FOLDER)
}

/// The cache's key, made on first run and kept in the app's private
/// storage (`storage.json` in its sandboxed data directory).
fn cache_key() -> Result<Vec<u8>, String> {
    if let Some(hex) = Storage::get_item(KEY_ENTRY)
        && let Some(key) = from_hex(&hex)
        && key.len() == 32
    {
        return Ok(key);
    }
    let key = new_cache_key();
    Storage::set_item(KEY_ENTRY, to_hex(&key)).map_err(|_| "This device has no room to keep Orbit’s settings.".to_owned())?;
    Ok(key)
}

fn open_core() -> Result<OrbitCore, String> {
    let folder = data_folder();
    std::fs::create_dir_all(&folder).map_err(|e| format!("Orbit couldn’t make its folder: {e}"))?;
    let key = cache_key()?;
    OrbitCore::new(folder.to_string_lossy().into_owned(), key).map_err(|e| e.message)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

/// What this device calls itself to the host.
pub fn device_name() -> String {
    match os() {
        Os::Ios => "iPhone".to_owned(),
        Os::Android => "Android phone".to_owned(),
        _ => "Phone".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, section: ThreadSection, updated_ms: u64) -> ThreadRow {
        ThreadRow {
            id,
            project: None,
            title: format!("T{id}"),
            section,
            glyph: ThreadGlyph::Idle,
            status_label: String::new(),
            unread: false,
            pinned: false,
            pending: 0,
            queued: 0,
            updated_ms,
            parent: None,
            snoozed_until: None,
        }
    }

    #[test]
    fn diffs_replace_change_and_remove_rows_in_order() {
        let mut rows = Vec::new();
        apply_thread_diff(&mut rows, true, vec![row(1, ThreadSection::Active, 1), row(2, ThreadSection::Active, 2)], &[]);
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![2, 1]);
        apply_thread_diff(&mut rows, false, vec![row(1, ThreadSection::NeedsYou, 1)], &[2]);
        assert_eq!(rows.iter().map(|r| (r.id, r.section)).collect::<Vec<_>>(), vec![(1, ThreadSection::NeedsYou)]);
    }

    #[test]
    fn keys_round_trip_through_hex() {
        let key = vec![0, 1, 0xab, 0xff];
        assert_eq!(from_hex(&to_hex(&key)), Some(key));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
    }
}
