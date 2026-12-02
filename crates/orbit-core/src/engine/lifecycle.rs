//! Thread lifecycle kept by the host (see [`orbit_proto::threads`]): the
//! preferences for settling, snoozing, sorting and titles, each thread's
//! tags and auto-settle choice, the hand-arranged order of the pinned and
//! active lists, and the auto-settle sweep.
//!
//! The state lives in `<data>/threads.bin`: one version byte, then the
//! [`ThreadsState`] in Orbit's wire format. It is not logged, so the logged
//! [`Thread`] and [`Settings`] keep their layouts; it goes out as
//! [`Event::Threads`] and in the snapshot.

use std::path::Path;
use std::time::{Duration, Instant};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Orchestrator};

pub(crate) const FILE: &str = "threads.bin";
/// Version 2 added [`ThreadsState::returned`]; version 1 files are read
/// with [`v1::ThreadsState`].
const VERSION: u8 = 2;
const DAY_MS: u64 = 86_400_000;
/// How often the auto-settle sweep runs.
const SWEEP_EVERY: Duration = Duration::from_secs(10 * 60);

pub(crate) struct LifecycleState {
    pub(crate) state: ThreadsState,
    /// When the auto-settle sweep runs next.
    next_sweep: Instant,
}

impl LifecycleState {
    pub(crate) fn open(dir: &Path) -> Self {
        // The first sweep waits a minute, so a restart settles nothing
        // before its clients connect.
        Self { state: load(&dir.join(FILE)), next_sweep: Instant::now() + Duration::from_secs(60) }
    }
}

/// The file's layout before [`ThreadsState::returned`].
mod v1 {
    use orbit_proto::*;

    pub(super) const VERSION: u8 = 1;

    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub(super) struct ThreadsState {
        pub prefs: ThreadPrefs,
        pub meta: Vec<(ThreadId, ThreadMeta)>,
        pub pinned_order: Vec<ThreadId>,
        pub active_order: Vec<ThreadId>,
    }

    impl From<ThreadsState> for orbit_proto::ThreadsState {
        fn from(old: ThreadsState) -> Self {
            Self { prefs: old.prefs, meta: old.meta, pinned_order: old.pinned_order, active_order: old.active_order, returned: Vec::new() }
        }
    }
}

fn load(path: &Path) -> ThreadsState {
    let Ok(bytes) = std::fs::read(path) else { return ThreadsState::default() };
    let decoded = match bytes.split_first() {
        Some((&VERSION, rest)) => decode::<ThreadsState>(rest),
        Some((&v1::VERSION, rest)) => decode::<v1::ThreadsState>(rest).map(Into::into),
        _ => return ThreadsState::default(),
    };
    {
        decoded
            .map(|mut s| {
                s.prefs = s.prefs.sanitized();
                s
            })
            .unwrap_or_else(|e| {
                log::warn!("{}: unreadable ({e}); thread preferences start over", path.display());
                ThreadsState::default()
            })
    }
}

fn save(path: &Path, state: &ThreadsState) -> std::io::Result<()> {
    let mut bytes = vec![VERSION];
    encode_into(state, &mut bytes);
    let tmp = path.with_extension("bin.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// What keeps a thread from settling by itself, besides its own record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Holds {
    /// A turn runs, a prompt waits, or subagents work in the background.
    pub(crate) working: bool,
    /// One of its pull requests is watched.
    pub(crate) watched: bool,
    /// One of its terminals runs a program or an agent.
    pub(crate) terminal: bool,
}

impl Holds {
    fn any(self) -> bool {
        self.working || self.watched || self.terminal
    }
}

/// Whether auto-settle may settle `thread` at all: not archived, settled,
/// pinned, a side chat, set to Never, waiting for an answer, queued or held
/// by work.
pub(crate) fn may_auto_settle(thread: &Thread, meta: Option<&ThreadMeta>, holds: Holds) -> bool {
    !thread.archived
        && thread.settled_ms.is_none()
        && !thread.pinned
        && !thread.side
        && meta.is_none_or(|m| m.auto_settle == AutoSettle::FollowSettings)
        && thread.pending.is_empty()
        && thread.queued == 0
        && !matches!(thread.status, ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::RateLimited { .. })
        && !holds.any()
}

/// Whether auto-settle settles `thread` at `now`: it may, it is not snoozed,
/// and nothing happened in it for `days` days. `days == 0` never settles.
pub(crate) fn inactive_long_enough(thread: &Thread, days: u16, now: u64) -> bool {
    if days == 0 || thread.snoozed_until.is_some_and(|until| until > now) {
        return false;
    }
    let active = thread.updated_ms.max(thread.created_ms).max(thread.snoozed_until.unwrap_or(0));
    active.saturating_add(days as u64 * DAY_MS) <= now
}

/// Whether a change brings a thread back to the list: its turn ended, it
/// was brought back from Settled, or it woke.
pub(crate) fn returned(before: &Thread, after: &Thread) -> bool {
    let turn_ended = before.status == ThreadStatus::Running && after.status != ThreadStatus::Running;
    let unsettled = before.settled_ms.is_some() && after.settled_ms.is_none();
    let woke = before.snoozed_until.is_some() && after.snoozed_until.is_none();
    turn_ended || unsettled || woke
}

/// `new` first, then the threads of `old` it leaves out, in their order.
fn arranged(old: &[ThreadId], new: Vec<ThreadId>) -> Vec<ThreadId> {
    let mut out: Vec<ThreadId> = Vec::with_capacity(old.len() + new.len());
    for id in new.into_iter().chain(old.iter().copied()) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

impl Orchestrator {
    pub(crate) fn threads_snapshot(&self) -> ThreadsState {
        self.lifecycle.state.clone()
    }

    pub(crate) fn thread_prefs(&self) -> &ThreadPrefs {
        &self.lifecycle.state.prefs
    }

    /// `Command::Threads`.
    pub(crate) fn threads_command(&mut self, command: ThreadsCommand) -> CommandResult {
        let mut next = self.lifecycle.state.clone();
        match command {
            ThreadsCommand::State => return Ok(Reply::Threads(Box::new(next))),
            ThreadsCommand::SetPrefs(prefs) => next.prefs = prefs.sanitized(),
            ThreadsCommand::SetTags { thread, tags } => {
                self.store.thread(thread).ok_or("That thread no longer exists.")?;
                let tags = clean_tags(tags);
                set_meta(&mut next, thread, |m| m.tags = tags);
            }
            ThreadsCommand::SetAutoSettle { thread, auto_settle } => {
                self.store.thread(thread).ok_or("That thread no longer exists.")?;
                set_meta(&mut next, thread, |m| m.auto_settle = auto_settle);
            }
            ThreadsCommand::Reorder { list, order } => {
                let order: Vec<ThreadId> = order.into_iter().filter(|t| self.store.thread(*t).is_some()).collect();
                match list {
                    ThreadList::Pinned => next.pinned_order = arranged(&next.pinned_order, order),
                    ThreadList::Active => next.active_order = arranged(&next.active_order, order),
                }
                let exists = |t: &ThreadId| self.store.thread(*t).is_some();
                next.pinned_order.retain(exists);
                next.active_order.retain(exists);
            }
            ThreadsCommand::TurnIntoProject { thread, folder } => return self.turn_into_project(thread, &folder),
            ThreadsCommand::SettleInactive => {
                let candidates = self.auto_settle_candidates();
                for id in candidates {
                    self.auto_settle(id, "Settled with the other inactive threads.");
                }
                return Ok(Reply::Threads(Box::new(next)));
            }
        }
        self.set_threads_state(next)?;
        Ok(Reply::Threads(Box::new(self.lifecycle.state.clone())))
    }

    fn set_threads_state(&mut self, next: ThreadsState) -> Result<(), String> {
        if next == self.lifecycle.state {
            return Ok(());
        }
        save(&self.store.dir().join(FILE), &next).map_err(|e| format!("Couldn’t save the thread preferences: {e}"))?;
        self.lifecycle.state = next;
        self.emit(Event::Threads(Box::new(self.lifecycle.state.clone())));
        Ok(())
    }

    /// A thread came back to the list when its turn ended, it was brought
    /// back from Settled or woken: the sidebar's Recent lists the latest
    /// return first while its Working section is on.
    pub(crate) fn lifecycle_thread_changed(&mut self, before: &Thread, after: &Thread) {
        if !returned(before, after) {
            return;
        }
        let mut next = self.lifecycle.state.clone();
        next.note_return(after.id, after.updated_ms);
        if let Err(e) = self.set_threads_state(next) {
            log::warn!("{e}");
        }
    }

    /// A deleted thread's tags and places go with it.
    pub(crate) fn lifecycle_thread_removed(&mut self, thread: ThreadId) {
        let mut next = self.lifecycle.state.clone();
        next.returned.retain(|(t, _)| *t != thread);
        next.meta.retain(|(t, _)| *t != thread);
        next.pinned_order.retain(|t| *t != thread);
        next.active_order.retain(|t| *t != thread);
        if let Err(e) = self.set_threads_state(next) {
            log::warn!("{e}");
        }
    }

    /// What holds `thread` open besides its record.
    fn holds(&mut self, thread: ThreadId) -> Holds {
        let working = self
            .runtimes
            .get(&thread)
            .is_some_and(|r| r.turn.is_some() || r.held_prompt.is_some() || !r.background.is_empty() || !r.queue.is_empty());
        Holds { working, watched: self.watches_any(thread), terminal: self.host_thread_busy(thread) }
    }

    /// Threads auto-settle may settle, whatever their days.
    fn auto_settle_candidates(&mut self) -> Vec<ThreadId> {
        let threads: Vec<Thread> = self.store.threads().cloned().collect();
        let mut out = Vec::new();
        for thread in threads {
            let meta = self.lifecycle.state.meta(thread.id).cloned();
            let holds = self.holds(thread.id);
            if may_auto_settle(&thread, meta.as_ref(), holds) && thread.snoozed_until.is_none_or(|u| u <= now_ms()) {
                out.push(thread.id);
            }
        }
        out.sort();
        out
    }

    /// Settles every thread inactive for the configured days; the ones it
    /// settled.
    pub(crate) fn auto_settle_sweep(&mut self, now: u64) -> Vec<ThreadId> {
        let days = self.lifecycle.state.prefs.auto_settle_days;
        if days == 0 {
            return Vec::new();
        }
        let threads: Vec<Thread> = self.store.threads().cloned().collect();
        let mut settled = Vec::new();
        for thread in threads {
            if !inactive_long_enough(&thread, days, now) {
                continue;
            }
            let meta = self.lifecycle.state.meta(thread.id).cloned();
            let holds = self.holds(thread.id);
            if may_auto_settle(&thread, meta.as_ref(), holds) {
                let text = match days {
                    1 => "Settled after a day without activity.".to_owned(),
                    n => format!("Settled after {n} days without activity."),
                };
                self.auto_settle(thread.id, &text);
                settled.push(thread.id);
            }
        }
        settled
    }

    pub(crate) fn lifecycle_tick(&mut self, now: Instant) {
        if now < self.lifecycle.next_sweep {
            return;
        }
        self.lifecycle.next_sweep = now + SWEEP_EVERY;
        self.auto_settle_sweep(now_ms());
    }

    /// A watched pull request of `thread` was merged (or closed unmerged):
    /// settles the thread when the preferences say so and nothing else
    /// holds it open.
    pub(crate) fn settle_after_pull_request(&mut self, thread: ThreadId, merged: bool) {
        let prefs = &self.lifecycle.state.prefs;
        if !(if merged { prefs.settle_on_merge } else { prefs.settle_on_close }) {
            return;
        }
        let Some(record) = self.store.thread(thread).cloned() else { return };
        let meta = self.lifecycle.state.meta(thread).cloned();
        // The watch that just ended no longer holds it; another one would.
        let holds = self.holds(thread);
        // A pin keeps a thread on purpose; a snooze only defers inactivity.
        let record = Thread { snoozed_until: None, ..record };
        if may_auto_settle(&record, meta.as_ref(), holds) {
            let text = if merged { "Settled: its pull request was merged." } else { "Settled: its pull request was closed." };
            self.auto_settle(thread, text);
        }
    }

    fn auto_settle(&mut self, thread: ThreadId, why: &str) {
        let patch = ThreadPatch { settled: Some(true), ..Default::default() };
        if self.patch_thread(thread, patch).is_ok() {
            if self.store.load_timeline(thread).is_ok() {
                self.notice(thread, NoticeLevel::Info, why.to_owned());
            }
            if !self.open.contains(&thread) && self.runtimes.get(&thread).is_none_or(|r| r.turn.is_none()) {
                self.unload_timeline(thread);
            }
        }
    }

    /// `MaintenanceCommand::ScratchFolders`: lists (and with `clean`
    /// removes) the scratch folders under `<data>/scratch`, off the engine
    /// thread.
    pub(crate) fn scratch_folders(&mut self, clean: bool) -> super::orchestrator::Deferred {
        let root = self.store.dir().join("scratch");
        let live: std::collections::HashSet<ThreadId> = self.store.threads().map(|t| t.id).collect();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || scratch_report(&root, &live, clean))
                .await
                .map_err(|e| format!("Couldn’t read the scratch folders: {e}"))
                .map(|report| Reply::ScratchFolders(Box::new(report)))
        })
    }

    /// `ThreadsCommand::TurnIntoProject`.
    fn turn_into_project(&mut self, thread: ThreadId, folder: &str) -> CommandResult {
        let record = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
        if record.project.is_some() || record.side {
            return Err("Only a thread without a project works in a scratch folder.".into());
        }
        if self.runtimes.get(&thread).is_some_and(|r| r.turn.is_some() || !r.background.is_empty()) {
            return Err("The agent is working. Turn it into a project once it stops.".into());
        }
        let target = std::path::PathBuf::from(folder.trim());
        if !target.is_absolute() {
            return Err(format!("“{}” isn’t a full path.", folder.trim()));
        }
        if target.exists() {
            return Err(format!("“{}” already exists. Pick a new folder.", target.display()));
        }
        if !target.parent().is_some_and(Path::is_dir) {
            return Err(format!("The folder to put “{}” in doesn’t exist.", target.display()));
        }
        let source = self.workspace_dir(&record);
        move_folder(&source, &target).map_err(|e| format!("Couldn’t move the scratch folder: {e}"))?;
        let reply = self.add_project(&target.display().to_string())?;
        let Reply::Project(project) = reply else { return Ok(reply) };
        // The agent's process worked in the old folder: it starts again in
        // the new one with the next message.
        if let Some(session) = self.runtimes.get_mut(&thread).and_then(|r| r.session.take()) {
            session.send(crate::provider::SessionInput::Shutdown);
        }
        let mut moving = vec![thread];
        moving.extend(self.side_chats(thread));
        for id in moving {
            self.update_thread(id, |t| t.project = Some(project));
        }
        if self.store.load_timeline(thread).is_ok() {
            self.notice(thread, NoticeLevel::Info, format!("Turned into a project in {}.", target.display()));
        }
        Ok(Reply::Project(project))
    }

    /// The branch a new worktree of `thread` gets: the prefix from
    /// Settings › Threads and a short id.
    pub(crate) fn new_branch_name(&self, thread: ThreadId) -> String {
        let id = super::orchestrator::worktree_branch(thread);
        let id = id.strip_prefix("orbit/").unwrap_or(&id);
        format!("{}{id}", self.lifecycle.state.prefs.branch_prefix)
    }

    /// With [`BranchNaming::Model`], a thread whose worktree is still on the
    /// branch it was made with, unpushed, gets a branch named for its task
    /// once its title is written: from the title, or by its agent when
    /// there are branch instructions.
    pub(crate) fn name_branch_after_title(&mut self, thread: ThreadId) {
        let prefs = self.lifecycle.state.prefs.clone();
        if prefs.branch_naming != BranchNaming::Model {
            return;
        }
        let Some(record) = self.store.thread(thread).cloned() else { return };
        let (Some(worktree), Some(branch)) = (record.workspace.worktree.clone(), record.workspace.branch.clone()) else { return };
        if branch != self.new_branch_name(thread) {
            return;
        }
        let naming = (!prefs.branch_instructions.is_empty()).then(|| {
            let task = TextTask::Custom {
                instructions: format!(
                    "Name a git branch for this task: two to five lower-case words joined by hyphens, no prefix. \
                     Reply with the name only. {}",
                    prefs.branch_instructions
                ),
            };
            self.generate_text(Some(thread), task, record.title.clone())
        });
        let (git, tx, title, prefix) = (self.git.clone(), self.internal_tx.clone(), record.title.clone(), prefs.branch_prefix);
        tokio::spawn(async move {
            let named = match naming {
                Some(future) => match future.await {
                    Ok(Reply::Text(text)) => branch_slug(&text),
                    _ => String::new(),
                },
                None => String::new(),
            };
            let slug = if named.is_empty() { branch_slug(&title) } else { named };
            if slug.is_empty() {
                return;
            }
            let path = std::path::PathBuf::from(&worktree);
            if !matches!(git.upstream(&path).await, Ok(None)) {
                return;
            }
            let mut name = format!("{prefix}{slug}");
            if git.git(&path, ["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]).await.is_ok() {
                name = format!("{name}-{}", branch.rsplit(['/', '-']).next().unwrap_or("2"));
            }
            if let Err(e) = git.git(&path, ["branch", "-m", &branch, &name]).await {
                log::info!("couldn’t name the branch of {thread}: {e}");
                return;
            }
            let _ = super::forge::on_engine(&tx, move |o| {
                o.update_thread(thread, |t| {
                    if t.workspace.branch.as_deref() == Some(branch.as_str()) {
                        t.workspace.branch = Some(name);
                    }
                });
                Ok(Reply::Done)
            })
            .await;
        });
    }

    /// A thread was settled (by hand or by itself): its idle terminals
    /// close and its project's settle script runs in its folder.
    pub(crate) fn after_settle(&mut self, thread: ThreadId) {
        self.host_close_idle(thread);
        let Some(record) = self.store.thread(thread).cloned() else { return };
        let Some(script) = self.lifecycle.state.prefs.settle_script(record.project).map(str::to_owned) else { return };
        let cwd = self.workspace_dir(&record).display().to_string();
        let run = Command::RunInTerminal { cwd, command: script, cols: 120, rows: 30 };
        if let Err(e) = self.cli_command(run) {
            log::warn!("the settle script of {thread} didn’t start: {e}");
        }
    }
}

/// Renames `from` to `to`, or copies and removes it across file systems.
fn move_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.exists() {
        return std::fs::create_dir(to);
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_tree(from, to)?;
    std::fs::remove_dir_all(from)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn tree_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(kind) if kind.is_dir() => tree_size(&e.path()),
            Ok(kind) if kind.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// The scratch folders under `root` (one per thread, named by its id);
/// with `clean`, those of threads not in `live` are removed.
fn scratch_report(root: &Path, live: &std::collections::HashSet<ThreadId>, clean: bool) -> ScratchReport {
    let mut report = ScratchReport::default();
    let Ok(entries) = std::fs::read_dir(root) else { return report };
    for entry in entries.flatten() {
        let Ok(thread) = entry.file_name().to_string_lossy().parse::<ThreadId>() else { continue };
        if !entry.file_type().is_ok_and(|k| k.is_dir()) {
            continue;
        }
        let path = entry.path();
        let bytes = tree_size(&path);
        let alive = live.contains(&thread);
        if clean && !alive {
            match std::fs::remove_dir_all(&path) {
                Ok(()) => {
                    report.removed += 1;
                    report.removed_bytes += bytes;
                    continue;
                }
                Err(e) => log::warn!("couldn’t remove {}: {e}", path.display()),
            }
        }
        report.folders.push(ScratchFolder { thread, path: path.display().to_string(), bytes, live: alive });
    }
    report.folders.sort_by_key(|f| (std::cmp::Reverse(f.bytes), f.thread));
    report
}

/// A branch name made of a title: lower-case words joined by `-`, at most
/// six words and 48 characters; empty when nothing usable is left.
pub(crate) fn branch_slug(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let line = line.trim_matches(['`', '"', '\'']);
    let words: Vec<String> = line
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(6)
        .map(|w| w.to_lowercase())
        .collect();
    let mut out = String::new();
    for word in words {
        if out.len() + word.len() + 1 > 48 {
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&word);
    }
    out
}

fn set_meta(state: &mut ThreadsState, thread: ThreadId, f: impl FnOnce(&mut ThreadMeta)) {
    let mut meta = state.meta(thread).cloned().unwrap_or_default();
    f(&mut meta);
    state.meta.retain(|(t, _)| *t != thread);
    if !meta.is_default() {
        state.meta.push((thread, meta));
        state.meta.sort_by_key(|(t, _)| t.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(updated_ms: u64) -> Thread {
        Thread { id: ThreadId(1), created_ms: 0, updated_ms, ..Default::default() }
    }

    #[test]
    fn inactivity_counts_whole_days_from_the_last_change() {
        let now = 30 * DAY_MS;
        assert!(inactive_long_enough(&thread(now - 7 * DAY_MS), 7, now));
        assert!(!inactive_long_enough(&thread(now - 7 * DAY_MS + 1), 7, now));
        assert!(!inactive_long_enough(&thread(0), 0, now), "0 days is off");
        let snoozed = Thread { snoozed_until: Some(now + 1), ..thread(0) };
        assert!(!inactive_long_enough(&snoozed, 7, now), "a snooze defers it");
        let woke = Thread { snoozed_until: Some(now - DAY_MS), ..thread(0) };
        assert!(!inactive_long_enough(&woke, 7, now), "counted from the wake-up");
    }

    #[test]
    fn running_waiting_pinned_and_never_threads_stay() {
        let idle = thread(0);
        assert!(may_auto_settle(&idle, None, Holds::default()));
        for blocked in [
            Thread { pinned: true, ..idle.clone() },
            Thread { archived: true, ..idle.clone() },
            Thread { settled_ms: Some(1), ..idle.clone() },
            Thread { side: true, ..idle.clone() },
            Thread { status: ThreadStatus::Running, ..idle.clone() },
            Thread { status: ThreadStatus::Waiting, ..idle.clone() },
            Thread { queued: 1, ..idle.clone() },
        ] {
            assert!(!may_auto_settle(&blocked, None, Holds::default()), "{blocked:?}");
        }
        let never = ThreadMeta { auto_settle: AutoSettle::Never, ..Default::default() };
        assert!(!may_auto_settle(&idle, Some(&never), Holds::default()));
        for holds in [
            Holds { working: true, ..Default::default() },
            Holds { watched: true, ..Default::default() },
            Holds { terminal: true, ..Default::default() },
        ] {
            assert!(!may_auto_settle(&idle, None, holds), "{holds:?}");
        }
    }

    #[test]
    fn branch_slugs_are_short_hyphenated_words() {
        assert_eq!(branch_slug("Fix the login bug on Safari"), "fix-the-login-bug-on-safari");
        assert_eq!(branch_slug("`add-dark-mode`\n"), "add-dark-mode");
        assert_eq!(branch_slug("  "), "");
        assert!(branch_slug(&"word ".repeat(40)).len() <= 48);
    }

    #[test]
    fn scratch_folders_of_deleted_threads_are_cleaned_and_live_ones_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (kept, gone) = (ThreadId::new(), ThreadId::new());
        for id in [kept, gone] {
            std::fs::create_dir_all(dir.path().join(id.to_string())).unwrap();
            std::fs::write(dir.path().join(id.to_string()).join("notes.md"), "12345").unwrap();
        }
        std::fs::create_dir(dir.path().join("not-a-thread")).unwrap();
        let live = [kept].into_iter().collect();
        let report = scratch_report(dir.path(), &live, false);
        assert_eq!(report.folders.len(), 2);
        assert!(report.folders.iter().all(|f| f.bytes == 5));
        let report = scratch_report(dir.path(), &live, true);
        assert_eq!((report.removed, report.removed_bytes), (1, 5));
        assert_eq!(report.folders.iter().map(|f| (f.thread, f.live)).collect::<Vec<_>>(), vec![(kept, true)]);
        assert!(!dir.path().join(gone.to_string()).exists());
        assert!(dir.path().join("not-a-thread").exists(), "only thread folders are touched");
    }

    #[test]
    fn arranging_puts_the_given_order_first() {
        let (a, b, c) = (ThreadId(1), ThreadId(2), ThreadId(3));
        assert_eq!(arranged(&[a, b, c], vec![c, a]), vec![c, a, b]);
        assert_eq!(arranged(&[], vec![b, b]), vec![b]);
    }

    #[test]
    fn the_state_survives_a_restart_and_an_unreadable_file_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert_eq!(load(&path), ThreadsState::default());
        let state = ThreadsState {
            prefs: ThreadPrefs { auto_settle_days: 3, ..Default::default() },
            meta: vec![(ThreadId(4), ThreadMeta { tags: vec!["later".into()], auto_settle: AutoSettle::Never })],
            pinned_order: vec![ThreadId(9)],
            active_order: vec![],
            returned: vec![(ThreadId(9), 5)],
        };
        save(&path, &state).unwrap();
        assert_eq!(load(&path), state);
        // A version 1 file keeps everything it had.
        let old = v1::ThreadsState {
            prefs: state.prefs.clone(),
            meta: state.meta.clone(),
            pinned_order: state.pinned_order.clone(),
            active_order: vec![ThreadId(3)],
        };
        let mut bytes = vec![v1::VERSION];
        encode_into(&old, &mut bytes);
        std::fs::write(&path, bytes).unwrap();
        let back = load(&path);
        assert_eq!((back.prefs.auto_settle_days, back.pinned_order, back.active_order), (3, vec![ThreadId(9)], vec![ThreadId(3)]));
        assert!(back.returned.is_empty());
        std::fs::write(&path, [VERSION, 0xff]).unwrap();
        assert_eq!(load(&path), ThreadsState::default());
    }
}
