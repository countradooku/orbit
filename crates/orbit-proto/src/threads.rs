//! Thread lifecycle and sidebar state kept by the host: preferences for
//! settling, snoozing, sorting and titles, each thread's tags and
//! auto-settle choice, and the manual order of the pinned and active lists.
//!
//! None of this is logged: the engine keeps it in its own versioned file
//! beside the logs (so [`crate::Thread`] and [`crate::Settings`] keep their
//! layouts), sends it in the snapshot and as the ephemeral
//! [`crate::Event::Threads`], and takes changes as [`ThreadsCommand`]s.

use bitcode::{Decode, Encode};

use crate::ids::*;

/// The fewest inactive days auto-settle waits, when it is on.
pub const AUTO_SETTLE_MIN_DAYS: u16 = 1;
/// The most inactive days auto-settle waits.
pub const AUTO_SETTLE_MAX_DAYS: u16 = 90;
/// Tags a thread can carry at most.
pub const MAX_TAGS: usize = 16;
/// The longest tag, in characters.
pub const MAX_TAG_CHARS: usize = 32;
/// Snooze presets kept at most.
pub const MAX_SNOOZE_PRESETS: usize = 12;
/// The longest title or branch instructions, in characters.
pub const MAX_INSTRUCTION_CHARS: usize = 2_000;
/// The wake time of a snooze that lasts until the thread is woken: by hand,
/// or early by an approval, a question, an error or a new message.
pub const SNOOZE_INDEFINITELY: u64 = u64::MAX;
/// Return times kept at most ([`ThreadsState::returned`]); older threads
/// sort by when they were made.
pub const MAX_RETURNS: usize = 1_000;

/// How the host treats threads, and how its sidebar lists them.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ThreadPrefs {
    /// Settle a thread nobody worked in for this many days (1–90); 0 never
    /// does. A running turn, an open request, background work or a watched
    /// pull request holds a thread open, as does a pin or a snooze.
    pub auto_settle_days: u16,
    /// Settle a thread when its watched pull request is merged.
    pub settle_on_merge: bool,
    /// Settle a thread when its watched pull request is closed unmerged.
    pub settle_on_close: bool,
    /// Ask before archiving a thread (otherwise an undo notice follows).
    pub confirm_archive: bool,
    /// The snooze menu's choices, in order.
    pub snooze_presets: Vec<SnoozePreset>,
    /// How each project's threads are ordered.
    pub thread_sort: ThreadSort,
    /// How projects are ordered.
    pub project_sort: ProjectSort,
    /// Rows show the title on up to two lines and the latest activity
    /// under it.
    pub multiline_rows: bool,
    /// Threads with any of these tags are left out of the sidebar and
    /// their notifications are muted.
    pub hidden_tags: Vec<String>,
    /// Added to the instructions a thread title is written with.
    pub title_instructions: String,
    /// How a new worktree's branch is named.
    pub branch_naming: BranchNaming,
    /// What a new worktree's branch name starts with (`orbit/` unless
    /// changed); empty means no prefix at all.
    pub branch_prefix: String,
    /// Added to the instructions a branch name is written with
    /// ([`BranchNaming::Model`]).
    pub branch_instructions: String,
    /// Where subagent, side and linked threads open.
    pub linked_open: LinkedOpen,
    /// Per project title instructions, used instead of
    /// [`Self::title_instructions`] for that project's threads.
    pub project_title_instructions: Vec<(ProjectId, String)>,
    /// Per project commands run in a thread's folder when it settles (stop
    /// a dev database, clean build output), in a terminal of their own.
    pub settle_scripts: Vec<(ProjectId, String)>,
    /// Inactivity never settles a thread with a linked pull request; its
    /// merge or close still does ([`Self::settle_on_merge`]). File version 2.
    pub keep_with_pull_request: bool,
    /// The environment's run targets, each project's override, and what a
    /// target does on settle. File version 2.
    pub scripts: crate::prefs::ScriptPrefs,
    /// Worktree cleanup tuning, per-project worktree overrides and approved
    /// checked-in commands. File version 2.
    pub worktrees: crate::prefs::WorktreePrefs,
}

impl Default for ThreadPrefs {
    fn default() -> Self {
        Self {
            auto_settle_days: 7,
            settle_on_merge: true,
            settle_on_close: false,
            confirm_archive: false,
            snooze_presets: SnoozePreset::defaults(),
            thread_sort: ThreadSort::default(),
            project_sort: ProjectSort::default(),
            multiline_rows: false,
            hidden_tags: Vec::new(),
            title_instructions: String::new(),
            branch_naming: BranchNaming::default(),
            branch_prefix: "orbit/".into(),
            branch_instructions: String::new(),
            linked_open: LinkedOpen::default(),
            project_title_instructions: Vec::new(),
            settle_scripts: Vec::new(),
            keep_with_pull_request: true,
            scripts: Default::default(),
            worktrees: Default::default(),
        }
    }
}

impl ThreadPrefs {
    /// The preferences with every invariant enforced. Idempotent.
    pub fn sanitized(mut self) -> Self {
        if self.auto_settle_days != 0 {
            self.auto_settle_days = self.auto_settle_days.clamp(AUTO_SETTLE_MIN_DAYS, AUTO_SETTLE_MAX_DAYS);
        }
        self.snooze_presets.retain(SnoozePreset::is_valid);
        let mut seen = Vec::new();
        self.snooze_presets.retain(|p| {
            let fresh = !seen.contains(p);
            seen.push(p.clone());
            fresh
        });
        self.snooze_presets.truncate(MAX_SNOOZE_PRESETS);
        self.hidden_tags = clean_tags(std::mem::take(&mut self.hidden_tags));
        self.title_instructions = clip(self.title_instructions.trim(), MAX_INSTRUCTION_CHARS);
        self.branch_instructions = clip(self.branch_instructions.trim(), MAX_INSTRUCTION_CHARS);
        self.branch_prefix = branch_prefix(&self.branch_prefix);
        self.project_title_instructions = per_project(std::mem::take(&mut self.project_title_instructions));
        self.settle_scripts = per_project(std::mem::take(&mut self.settle_scripts));
        self.scripts = std::mem::take(&mut self.scripts).sanitized();
        self.worktrees = std::mem::take(&mut self.worktrees).sanitized();
        self
    }

    /// How a new worktree's branch is named in `project`: its override,
    /// else the environment's.
    pub fn branch_naming_for(&self, project: Option<ProjectId>) -> BranchNaming {
        self.worktrees.project(project).branch_naming.unwrap_or(self.branch_naming)
    }

    /// What a new worktree's branch starts with in `project`.
    pub fn branch_prefix_for(&self, project: Option<ProjectId>) -> String {
        self.worktrees.project(project).branch_prefix.unwrap_or_else(|| self.branch_prefix.clone())
    }

    /// The branch instructions for `project`.
    pub fn branch_instructions_for(&self, project: Option<ProjectId>) -> String {
        self.worktrees.project(project).branch_instructions.unwrap_or_else(|| self.branch_instructions.clone())
    }

    /// The command run when a thread of `project` settles.
    pub fn settle_script(&self, project: Option<ProjectId>) -> Option<&str> {
        let project = project?;
        self.settle_scripts.iter().find(|(p, _)| *p == project).map(|(_, s)| s.as_str())
    }

    /// The title instructions for a thread in `project`.
    pub fn title_instructions_for(&self, project: Option<ProjectId>) -> &str {
        project
            .and_then(|p| self.project_title_instructions.iter().find(|(id, _)| *id == p))
            .map(|(_, text)| text.as_str())
            .unwrap_or(&self.title_instructions)
    }

    /// Whether a thread with these tags is hidden from the sidebar (and its
    /// notifications muted).
    pub fn hides(&self, tags: &[String]) -> bool {
        tags.iter().any(|t| self.hidden_tags.iter().any(|h| h.eq_ignore_ascii_case(t)))
    }
}

/// One snooze menu choice.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum SnoozePreset {
    /// For this many minutes from now.
    For { minutes: u32 },
    /// At this local time, `days` days from today (0 today, 1 tomorrow);
    /// a time today that has passed is not offered.
    At { days: u8, hour: u8, minute: u8 },
    /// At this local time on the next given weekday (0 Monday … 6 Sunday),
    /// never today.
    Weekday { weekday: u8, hour: u8, minute: u8 },
}

impl SnoozePreset {
    /// Orbit's presets: an hour, three hours, this evening, tomorrow
    /// morning, Monday morning.
    pub fn defaults() -> Vec<SnoozePreset> {
        vec![
            SnoozePreset::For { minutes: 60 },
            SnoozePreset::For { minutes: 180 },
            SnoozePreset::At { days: 0, hour: 18, minute: 0 },
            SnoozePreset::At { days: 1, hour: 9, minute: 0 },
            SnoozePreset::Weekday { weekday: 0, hour: 9, minute: 0 },
        ]
    }

    pub fn is_valid(&self) -> bool {
        match *self {
            SnoozePreset::For { minutes } => (1..=366 * 24 * 60).contains(&minutes),
            SnoozePreset::At { days, hour, minute } => days <= 30 && hour < 24 && minute < 60,
            SnoozePreset::Weekday { weekday, hour, minute } => weekday < 7 && hour < 24 && minute < 60,
        }
    }
}

/// How threads are ordered within a project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ThreadSort {
    /// The most recently active first.
    Updated,
    /// The newest first, so activity never moves a row.
    #[default]
    Created,
    /// As arranged by hand ([`ThreadsCommand::Reorder`]); threads not yet
    /// arranged come first, most recently active first.
    Manual,
}

/// How projects are ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ProjectSort {
    /// As added (and arranged in Settings).
    #[default]
    Added,
    /// The project with the most recent thread activity first.
    Updated,
    /// By name.
    Name,
}

/// How a new worktree's branch is named.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum BranchNaming {
    /// [`ThreadPrefs::branch_prefix`] and a short id: no model call.
    #[default]
    Prefix,
    /// The thread's agent names the branch from the first message, after
    /// the prefix, with [`ThreadPrefs::branch_instructions`].
    Model,
}

/// Where subagent, side and linked threads open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum LinkedOpen {
    /// In the side panel beside their parent.
    #[default]
    Panel,
    /// In the main view, like any thread.
    Main,
}

/// Whether a thread settles by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum AutoSettle {
    /// As [`ThreadPrefs`] says.
    #[default]
    FollowSettings,
    /// Never by itself; only when settled by hand.
    Never,
}

/// What the host keeps about one thread besides its record.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ThreadMeta {
    /// Lower-case labels, sorted, unique.
    pub tags: Vec<String>,
    pub auto_settle: AutoSettle,
    /// An agent below Full access asked for this thread's worktree: the
    /// project's scripts (setup, a checked-in worktree command, targets that
    /// run on settle) don't run for it. File version 2.
    pub scripts_refused: bool,
}

impl ThreadMeta {
    pub fn is_default(&self) -> bool {
        self == &ThreadMeta::default()
    }
}

/// Which hand-arranged list [`ThreadsCommand::Reorder`] sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ThreadList {
    Pinned,
    Active,
}

/// Everything in this module, as the snapshot and [`crate::Event::Threads`]
/// carry it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ThreadsState {
    pub prefs: ThreadPrefs,
    /// Threads with tags or their own auto-settle choice.
    pub meta: Vec<(ThreadId, ThreadMeta)>,
    /// Pinned threads in the order arranged; pinned threads not listed
    /// follow, most recently active first.
    pub pinned_order: Vec<ThreadId>,
    /// Active threads in the order arranged ([`ThreadSort::Manual`]).
    pub active_order: Vec<ThreadId>,
    /// When each thread last came back to the list (Unix ms): a turn ended,
    /// it was brought back from Settled or woken. With the sidebar's
    /// Working section on, Recent lists the latest return first. Newest
    /// first, at most [`MAX_RETURNS`].
    pub returned: Vec<(ThreadId, u64)>,
}

impl ThreadsState {
    pub fn meta(&self, thread: ThreadId) -> Option<&ThreadMeta> {
        self.meta.iter().find(|(id, _)| *id == thread).map(|(_, m)| m)
    }

    pub fn tags(&self, thread: ThreadId) -> &[String] {
        self.meta(thread).map(|m| m.tags.as_slice()).unwrap_or(&[])
    }

    /// Whether the sidebar leaves this thread out (a hidden tag).
    pub fn hidden(&self, thread: ThreadId) -> bool {
        self.prefs.hides(self.tags(thread))
    }

    /// Every tag in use, sorted.
    pub fn all_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = self.meta.iter().flat_map(|(_, m)| m.tags.iter().cloned()).collect();
        tags.sort();
        tags.dedup();
        tags
    }

    /// Where `thread` sits in a hand-arranged list, for sorting: arranged
    /// threads by their place, others after them.
    pub fn rank(&self, list: ThreadList, thread: ThreadId) -> Option<usize> {
        let order = match list {
            ThreadList::Pinned => &self.pinned_order,
            ThreadList::Active => &self.active_order,
        };
        order.iter().position(|t| *t == thread)
    }

    /// When `thread` last came back to the list, if it is remembered.
    pub fn returned_ms(&self, thread: ThreadId) -> Option<u64> {
        self.returned.iter().find(|(id, _)| *id == thread).map(|(_, at)| *at)
    }

    /// Remembers that `thread` came back at `at`; the oldest are forgotten
    /// past [`MAX_RETURNS`].
    pub fn note_return(&mut self, thread: ThreadId, at: u64) {
        self.returned.retain(|(id, _)| *id != thread);
        let ix = self.returned.iter().position(|(_, t)| *t <= at).unwrap_or(self.returned.len());
        self.returned.insert(ix, (thread, at));
        self.returned.truncate(MAX_RETURNS);
    }
}

/// Thread lifecycle and sidebar commands. Each replies
/// [`crate::Reply::Threads`] with the state now in force.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ThreadsCommand {
    /// Read the state.
    State,
    /// Replace the preferences (sanitized).
    SetPrefs(Box<ThreadPrefs>),
    /// Replace a thread's tags (trimmed, lower-cased, deduplicated).
    SetTags { thread: ThreadId, tags: Vec<String> },
    SetAutoSettle { thread: ThreadId, auto_settle: AutoSettle },
    /// Arrange a list: `order` is the threads in their new order; threads
    /// left out keep their place after them.
    Reorder { list: ThreadList, order: Vec<ThreadId> },
    /// Settle now every thread auto-settle would settle once its days have
    /// passed, ignoring the days. Replies with the state; the threads
    /// settle as updates.
    SettleInactive,
    /// A thread without a project becomes one: its scratch folder moves to
    /// `folder` (a full path that doesn't exist yet), which is added as a
    /// project, and the thread and its side chats move into it. Replies
    /// [`crate::Reply::Project`] with the new project.
    TurnIntoProject { thread: ThreadId, folder: String },
    /// An idle thread moves to another project: its conversation and link
    /// stay, its next turn runs in the destination's folder, and files stay
    /// where they are (a worktree of the old project is left to it). Its
    /// side chats come along.
    MoveToProject { thread: ThreadId, project: ProjectId },
    /// A thread forks at `at` (the newest point when `None`), also while it
    /// runs: the fork copies what finished up to there. `Native` resumes the
    /// provider's own history; `Handoff` starts a fresh session carrying a
    /// written summary, for providers that can't fork. Replies
    /// [`crate::Reply::Thread`] with the fork.
    Fork { thread: ThreadId, at: Option<ItemId>, strategy: ForkStrategy },
    /// What a fork did since it was forked reaches its parent as context for
    /// the parent's next turn, and a note in the parent's timeline.
    MergeBack { fork: ThreadId },
    /// Replaces one project's worktree overrides.
    SetProjectWorktrees { project: ProjectId, overrides: Box<crate::prefs::ProjectWorktrees> },
    /// Approves (or with `approve: false` revokes) a project's checked-in
    /// worktree command, for its exact text.
    ApproveLayout { project: ProjectId, kind: crate::prefs::LayoutKind, command: String, approve: bool },
    /// Approves (or revokes) a hook of the thread's repository at the
    /// contents whose BLAKE3 is `digest` (as [`crate::GitCommand::Hooks`]
    /// showed it), so pushes from Orbit run it; a changed hook asks again.
    ApproveHook { thread: ThreadId, hook: String, digest: String, approve: bool },
    /// The thread's missing folder: point the project at a moved checkout,
    /// point the thread's worktree at another folder, go on without a
    /// project in a scratch folder, or look again. Queued messages then go
    /// out.
    Relocate { thread: ThreadId, to: Relocation },
}

/// How [`ThreadsCommand::Fork`] carries the conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ForkStrategy {
    /// The provider's own fork when it has one, else a handoff.
    #[default]
    Auto,
    Native,
    Handoff,
}

/// Where a thread whose folder went missing works from now on.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Relocation {
    /// The project's checkout moved here.
    ProjectFolder(String),
    /// The thread's worktree is here now.
    Worktree(String),
    /// Leave the project: the thread works in an empty scratch folder.
    Scratch,
    /// Look again: the folder may be back (a drive mounted).
    CheckAgain,
}

/// A tag as it is kept: trimmed, lower-case, inner spaces as `-`, at most
/// [`MAX_TAG_CHARS`] characters; empty when nothing is left.
pub fn clean_tag(tag: &str) -> String {
    let words: Vec<&str> = tag.split_whitespace().collect();
    let joined = words.join("-").trim_start_matches('#').to_lowercase();
    clip(&joined, MAX_TAG_CHARS)
}

/// Tags cleaned, without empties or duplicates, sorted, at most
/// [`MAX_TAGS`].
pub fn clean_tags(tags: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = tags.iter().map(|t| clean_tag(t)).filter(|t| !t.is_empty()).collect();
    out.sort();
    out.dedup();
    out.truncate(MAX_TAGS);
    out
}

/// A branch prefix as it is used: trimmed, spaces as `-`, characters git
/// refuses in a ref left out, and ending with `/` or `-` when it ends in a
/// letter or digit (`me` → `me/`).
pub fn branch_prefix(prefix: &str) -> String {
    let mut out = String::new();
    for c in prefix.trim().chars() {
        match c {
            c if c.is_whitespace() => out.push('-'),
            '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '@' | '{' | '}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    while out.contains("//") {
        out = out.replace("//", "/");
    }
    while out.contains("..") {
        out = out.replace("..", ".");
    }
    let out = out.trim_start_matches(['/', '.', '-']).to_owned();
    if out.ends_with(|c: char| c.is_alphanumeric()) { format!("{out}/") } else { out }
}

/// One trimmed, non-empty text per project (the last given wins), sorted.
fn per_project(list: Vec<(ProjectId, String)>) -> Vec<(ProjectId, String)> {
    let mut out: Vec<(ProjectId, String)> = Vec::new();
    for (project, text) in list {
        let text = clip(text.trim(), MAX_INSTRUCTION_CHARS);
        out.retain(|(p, _)| *p != project);
        if !text.is_empty() {
            out.push((project, text));
        }
    }
    out.sort_by_key(|(p, _)| p.0);
    out
}

fn clip(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};

    #[test]
    fn prefs_are_sanitized_and_round_trip() {
        let p = ThreadPrefs {
            auto_settle_days: 400,
            snooze_presets: vec![
                SnoozePreset::For { minutes: 0 },
                SnoozePreset::At { days: 0, hour: 25, minute: 0 },
                SnoozePreset::For { minutes: 30 },
                SnoozePreset::For { minutes: 30 },
            ],
            hidden_tags: vec![" Later ".into(), "later".into(), "".into()],
            branch_prefix: " me ".into(),
            project_title_instructions: vec![(ProjectId(2), "  ".into()), (ProjectId(1), " Short. ".into())],
            ..Default::default()
        }
        .sanitized();
        assert_eq!(p.auto_settle_days, AUTO_SETTLE_MAX_DAYS);
        assert_eq!(p.snooze_presets, vec![SnoozePreset::For { minutes: 30 }]);
        assert_eq!(p.hidden_tags, vec!["later".to_owned()]);
        assert_eq!(p.branch_prefix, "me/");
        assert_eq!(p.project_title_instructions, vec![(ProjectId(1), "Short.".to_owned())]);
        assert_eq!(p.title_instructions_for(Some(ProjectId(1))), "Short.");
        assert_eq!(p.title_instructions_for(Some(ProjectId(2))), "");
        assert_eq!(p.clone().sanitized(), p);
        let back: ThreadPrefs = decode(&encode(&p)).unwrap();
        assert_eq!(back, p);
        // 0 stays off.
        assert_eq!(ThreadPrefs { auto_settle_days: 0, ..Default::default() }.sanitized().auto_settle_days, 0);
        assert_eq!(ThreadPrefs::default().auto_settle_days, 7);
    }

    #[test]
    fn tags_are_cleaned_and_hide_threads() {
        assert_eq!(clean_tag("  #Waiting On  Review "), "waiting-on-review");
        assert_eq!(clean_tags(vec!["b".into(), "A".into(), "a".into(), " ".into()]), vec!["a".to_owned(), "b".to_owned()]);
        let state = ThreadsState {
            prefs: ThreadPrefs { hidden_tags: vec!["later".into()], ..Default::default() },
            meta: vec![(ThreadId(1), ThreadMeta { tags: vec!["later".into()], ..Default::default() })],
            ..Default::default()
        };
        assert!(state.hidden(ThreadId(1)));
        assert!(!state.hidden(ThreadId(2)));
        assert_eq!(state.all_tags(), vec!["later".to_owned()]);
    }

    #[test]
    fn returns_are_kept_newest_first_and_bounded() {
        let mut state = ThreadsState::default();
        state.note_return(ThreadId(1), 10);
        state.note_return(ThreadId(2), 30);
        state.note_return(ThreadId(3), 20);
        state.note_return(ThreadId(1), 40);
        assert_eq!(state.returned, vec![(ThreadId(1), 40), (ThreadId(2), 30), (ThreadId(3), 20)]);
        assert_eq!(state.returned_ms(ThreadId(3)), Some(20));
        assert_eq!(state.returned_ms(ThreadId(9)), None);
        for n in 0..(MAX_RETURNS as u64 + 5) {
            state.note_return(ThreadId(100 + n), 100 + n);
        }
        assert_eq!(state.returned.len(), MAX_RETURNS);
        assert_eq!(state.returned[0].0, ThreadId(100 + MAX_RETURNS as u64 + 4));
    }

    #[test]
    fn branch_prefixes_are_valid_ref_parts() {
        assert_eq!(branch_prefix(""), "");
        assert_eq!(branch_prefix("feature/"), "feature/");
        assert_eq!(branch_prefix("my team"), "my-team/");
        assert_eq!(branch_prefix("/a//b..c~:"), "a/b.c/");
        assert_eq!(branch_prefix("wip-"), "wip-");
    }
}
