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
const VERSION: u8 = 1;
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

fn load(path: &Path) -> ThreadsState {
    let Ok(bytes) = std::fs::read(path) else { return ThreadsState::default() };
    match bytes.split_first() {
        Some((&VERSION, rest)) => decode::<ThreadsState>(rest)
            .map(|mut s| {
                s.prefs = s.prefs.sanitized();
                s
            })
            .unwrap_or_else(|e| {
                log::warn!("{}: unreadable ({e}); thread preferences start over", path.display());
                ThreadsState::default()
            }),
        _ => ThreadsState::default(),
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

    /// A deleted thread's tags and places go with it.
    pub(crate) fn lifecycle_thread_removed(&mut self, thread: ThreadId) {
        let mut next = self.lifecycle.state.clone();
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
        };
        save(&path, &state).unwrap();
        assert_eq!(load(&path), state);
        std::fs::write(&path, [VERSION, 0xff]).unwrap();
        assert_eq!(load(&path), ThreadsState::default());
    }
}
