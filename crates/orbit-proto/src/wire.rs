//! Messages on the wire: commands in, events out.

use bitcode::{Decode, Encode};

use crate::automation::*;
use crate::bots::{BotCommand, BotReply, BotsState, Via, ViaAction};
use crate::forge::{ForgeCommand, ForgeReply};
use crate::guard::GuardSettings;
use crate::host::{HostCommand, HostReply};
use crate::plugin::{PluginCommand, PluginReply, PluginsState};
use crate::ids::*;
use crate::model::*;
use crate::settings::Settings;
use crate::status::*;
use crate::teams::*;
use crate::workspace::*;
use crate::usage::*;
use crate::workflow::*;

/// Client → engine.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ClientMsg {
    /// First message on a connection. `epoch` and `since` identify the last
    /// event the client holds (0 for none). Within the same epoch the engine
    /// replays everything after `since`; otherwise, or when the gap is too
    /// old, it sends a fresh snapshot.
    Hello { version: u16, token: String, epoch: u64, since: u64 },
    Call { id: u32, command: Command },
}

/// Engine → client.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ServerMsg {
    /// Reply to `Hello`. `snapshot` is `None` when the client's `since` was
    /// replayable; the missed events follow in `Events`.
    /// Boxed: a snapshot is large, and `Box<T>` encodes exactly like `T`.
    /// `read_only`: the host lets this device read and triage threads
    /// only ([`Command::allowed_read_only`]).
    Welcome { version: u16, snapshot: Option<Box<Snapshot>>, read_only: bool },
    /// Events in order. Ephemeral events have `seq == 0`.
    Events(Vec<Envelope>),
    Reply { id: u32, result: Result<Reply, String> },
    /// The connection is being closed; `reason` is shown to the user.
    Goodbye { reason: String },
}

/// Everything a client needs to draw the shell. Timelines are not included;
/// they are fetched with [`Command::OpenThread`].
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Snapshot {
    /// The engine's process lifetime; `seq` is only meaningful within it.
    pub epoch: u64,
    pub seq: u64,
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    pub providers: Vec<ProviderInfo>,
    pub defaults: ThreadConfig,
    /// Unsent messages, per composer.
    pub drafts: Vec<(DraftTarget, Draft)>,
    /// Boxed: the snapshot travels inside small enums.
    pub settings: Box<Settings>,
    /// Live status evidence of threads that have any (see [`ThreadLive`]).
    pub live: Vec<(ThreadId, ThreadLive)>,
    pub automations: Vec<Automation>,
    /// The newest runs of each automation, newest first.
    pub automation_runs: Vec<AutomationRun>,
    /// Agent teams and races (see [`crate::teams`]).
    pub teams: TeamBoard,
    /// Each project's configuration (projects without one use defaults).
    pub project_configs: Vec<(ProjectId, ProjectConfig)>,
    /// The latest git status of every watched checkout.
    pub git: Vec<(WorkspaceRoot, GitSummary)>,
    /// Run targets started since the engine started, running or ended.
    pub runs: Vec<TargetRun>,
    /// Every account's quota and the usage settings (see [`crate::usage`]).
    /// Boxed like `settings`.
    pub quota: Box<QuotaBoard>,
    /// Installed plugins, their contributions and the catalogs (see
    /// [`crate::plugin`]). Boxed like `settings`.
    pub plugins: Box<PluginsState>,
    /// Projects' own access levels for new threads (see
    /// [`crate::WorkspaceCommand::SetAccess`]); a project not listed
    /// follows Settings › Agents.
    pub project_access: Vec<(ProjectId, Access)>,
    /// Thread lifecycle and sidebar state (see [`crate::threads`]). Boxed
    /// like `settings`.
    pub threads_state: Box<crate::threads::ThreadsState>,
    /// The workflow files (see [`crate::workflow`]).
    pub workflows: Vec<WorkflowDef>,
    /// Open workflow runs and the newest finished ones, newest first.
    pub workflow_runs: Vec<WorkflowRun>,
    /// Projects' host-kept settings and what was read from their folders
    /// (see [`crate::ProjectSetup`]).
    pub project_setup: Vec<(ProjectId, ProjectSetup)>,
    /// The environment's defaults for its projects.
    pub project_defaults: Box<ProjectDefaults>,
    /// Host-kept agent preferences (see [`crate::agent_prefs`]). Boxed
    /// like `settings`.
    pub agent_prefs: Box<crate::agent_prefs::AgentPrefsState>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Envelope {
    pub seq: u64,
    pub event: Event,
}

/// Large payloads are boxed so an event stays small to move: every streamed
/// token travels as one. `Box<T>` encodes exactly like `T`, so this changes
/// nothing on disk or on the wire.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Event {
    ProjectUpserted(Box<Project>),
    ProjectRemoved(ProjectId),
    ThreadUpserted(Box<Thread>),
    ThreadRemoved(ThreadId),
    /// A timeline item was added or replaced.
    ItemUpserted { thread: ThreadId, item: Box<Item> },
    /// Streamed text appended to an item. Ephemeral.
    ItemDelta { thread: ThreadId, item: ItemId, delta: Delta },
    ItemRemoved { thread: ThreadId, item: ItemId },
    Providers(Vec<ProviderInfo>),
    DefaultsChanged(Box<ThreadConfig>),
    /// The user's settings were replaced (whole record, already sanitized).
    SettingsChanged(Box<Settings>),
    /// The thread's working tree changed on disk. Ephemeral.
    WorkspaceChanged { thread: ThreadId, files: Vec<FileChange> },
    /// Live token and context accounting of a running turn. Ephemeral; the
    /// durable total lands on the thread when the turn ends.
    UsageChanged { thread: ThreadId, usage: Usage },
    /// Files changed in more than one live worktree. Ephemeral.
    Conflicts(Vec<Conflict>),
    /// Ephemeral.
    TerminalOutput { term: TermId, data: Vec<u8> },
    /// Marks the instant a timeline was read for an `OpenThread` reply:
    /// events before it are in the reply, events after it are not.
    /// Ephemeral.
    TimelineMark { thread: ThreadId, mark: u64 },
    TerminalExited { term: TermId, code: Option<i32> },
    /// A composer's unsent message changed; an empty draft means none.
    DraftSaved { target: DraftTarget, draft: Box<Draft> },
    /// A thread's live status evidence changed: its session went quiet or
    /// unverified, or an agent in one of its terminals changed state.
    /// Ephemeral; the latest value is in the snapshot.
    ThreadLive { thread: ThreadId, live: Box<ThreadLive> },
    /// An agent started, changed state or ended (`None`) in a terminal,
    /// whether or not the terminal belongs to a thread. Ephemeral.
    TerminalAgent { term: TermId, agent: Option<Box<TerminalAgent>> },
    /// An automation was created, edited, paused or its state advanced.
    AutomationUpserted(Box<Automation>),
    /// An automation and its run history were deleted.
    AutomationRemoved(AutomationId),
    /// A run was queued, started, finished or skipped (the whole record).
    AutomationRun(Box<AutomationRun>),
    /// The chat bots' settings, pairings or connections changed. Ephemeral;
    /// read the current state with [`BotCommand::State`].
    Bots(Box<BotsState>),
    /// The guard list changed. Ephemeral; read it with `Command::Guard(None)`.
    GuardChanged(GuardSettings),
    /// A team or race changed. Ephemeral; the latest state is in the
    /// snapshot.
    Team(TeamEvent),
    /// A project's configuration was replaced (whole record, sanitized).
    ProjectConfigChanged { project: ProjectId, config: Box<ProjectConfig> },
    /// A checkout's status changed (branch, ahead/behind, changes,
    /// conflicts). Ephemeral; the latest value is in the snapshot.
    GitStatus { root: WorkspaceRoot, status: Box<GitSummary> },
    /// A run target started, ended or was stopped. Ephemeral; the latest
    /// state is in the snapshot.
    RunChanged(Box<TargetRun>),
    /// The quota board changed: limits read, history advanced, settings
    /// replaced. Ephemeral; the latest board is in the snapshot.
    Quota(Box<QuotaBoard>),
    /// A terminal's shell was stopped to save resources (its scrollback is
    /// kept) or started again. Ephemeral; see [`HostCommand::Terminals`].
    TerminalSleep { term: TermId, sleeping: bool },
    /// The plugins changed: installed, enabled, granted, reloaded, or a
    /// catalog was read. Ephemeral; the latest state is in the snapshot.
    Plugins(Box<PluginsState>),
    /// One plugin's storage changed (a panel action, its own logic): the
    /// new JSON object. Ephemeral.
    PluginStorage { plugin: String, storage: String },
    /// A plugin asked to show a notification (it holds
    /// [`crate::Capability::Notifications`]). Ephemeral.
    PluginNotice { plugin: String, title: String, body: String },
    /// Provider instances' custom models, secret names and update checks
    /// changed (see [`crate::provider`]). Ephemeral; read the current state
    /// with [`ProvidersCommand::State`].
    ProvidersState(Box<crate::provider::ProvidersState>),
    /// A project's access level for new threads was set (`None`: it
    /// follows Settings › Agents). Ephemeral; the levels are in the
    /// snapshot.
    ProjectAccess { project: ProjectId, access: Option<Access> },
    /// A clone started by [`crate::WorkspaceCommand::Clone`] advanced,
    /// stalled, finished, failed or was cancelled. Ephemeral.
    CloneProgress(Box<crate::workspace::CloneState>),
    /// The program in a terminal's foreground changed (`vim` started, the
    /// shell's prompt came back): what its tab is labelled with. Ephemeral;
    /// the latest is in [`crate::TermSession::process`].
    TerminalProcess { term: TermId, name: String },
    /// Thread preferences, tags, auto-settle choices or the arranged order
    /// changed (see [`crate::threads`]). Ephemeral; the latest state is in
    /// the snapshot.
    Threads(Box<crate::threads::ThreadsState>),
    /// A request reached an automation's webhook (see
    /// [`AutomationCommand::Deliveries`]).
    WebhookDelivery(Box<WebhookDelivery>),
    /// A workflow run started or advanced (the whole record).
    WorkflowRun(Box<WorkflowRun>),
    /// The workflow files were read again. Ephemeral; the latest list is in
    /// the snapshot.
    WorkflowDefs(Vec<WorkflowDef>),
    /// A project's host-kept settings changed, or its folder was read
    /// again. Ephemeral; the latest value is in the snapshot.
    ProjectSetup { project: ProjectId, setup: Box<ProjectSetup> },
    /// The environment's project defaults changed. Ephemeral; the latest
    /// value is in the snapshot.
    ProjectDefaults(Box<ProjectDefaults>),
    /// The host's agent preferences changed, or background activity paused
    /// or resumed. Ephemeral; the latest state is in the snapshot.
    AgentPrefs(Box<crate::agent_prefs::AgentPrefsState>),
    /// The threads with a watched pull request (sent when it changes and
    /// on each watch round). Ephemeral.
    WatchedThreads(Vec<ThreadId>),
    /// The themes this host publishes, when they change
    /// ([`crate::theme::ThemeCommand`]). Ephemeral: clients ask for the
    /// list when they connect.
    ThemesPublished(Vec<crate::theme::PublishedTheme>),
    /// Bytes a tunnelled stream's port on the host sent (see
    /// [`crate::tunnel`]). Ephemeral.
    TunnelData { stream: crate::tunnel::StreamId, data: Vec<u8> },
    /// A tunnelled stream ended on the host's side: the port closed it, or
    /// it failed with `error`. Ephemeral.
    TunnelClosed { stream: crate::tunnel::StreamId, error: Option<String> },
}

impl Event {
    /// Durable events are logged and replayable; ephemeral ones are not.
    pub fn is_durable(&self) -> bool {
        !matches!(
            self,
            Event::ItemDelta { .. }
                | Event::WorkspaceChanged { .. }
                | Event::UsageChanged { .. }
                | Event::Conflicts(_)
                | Event::Providers(_)
                | Event::TerminalOutput { .. }
                | Event::TimelineMark { .. }
                | Event::ThreadLive { .. }
                | Event::TerminalAgent { .. }
                | Event::Bots(_)
                | Event::GuardChanged(_)
                | Event::Team(_)
                | Event::GitStatus { .. }
                | Event::RunChanged(_)
                | Event::Quota(_)
                | Event::TerminalSleep { .. }
                | Event::Plugins(_)
                | Event::PluginStorage { .. }
                | Event::PluginNotice { .. }
                | Event::ProvidersState(_)
                | Event::ProjectAccess { .. }
                | Event::CloneProgress(_)
                | Event::TerminalProcess { .. }
                | Event::Threads(_)
                | Event::WorkflowDefs(_)
                | Event::ProjectSetup { .. }
                | Event::ProjectDefaults(_)
                | Event::AgentPrefs(_)
                | Event::WatchedThreads(_)
                | Event::ThemesPublished(_)
                | Event::TunnelData { .. }
                | Event::TunnelClosed { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Delta {
    Text(String),
    Reasoning(String),
    ToolOutput(String),
    /// A tool call's input JSON as the model writes it.
    ToolInput(String),
}

/// What part of a thread's changes a diff covers.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum DiffScope {
    /// The given turn only.
    Turn(u32),
    /// Everything since the thread started.
    Thread,
    /// The working tree against a branch or commit.
    Base(String),
    /// Uncommitted changes in the working tree.
    Uncommitted,
    /// Everything from before the given turn to the working tree now: what
    /// restoring to before that turn would undo.
    SinceTurn(u32),
    /// One commit (by id or any revision git resolves) against its first
    /// parent; a root commit against the empty tree.
    Commit(String),
}

/// A field-wise update to a thread; `None` leaves the field unchanged.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ThreadPatch {
    pub title: Option<String>,
    pub config: Option<ThreadConfig>,
    pub archived: Option<bool>,
    pub pinned: Option<bool>,
    pub unread: Option<bool>,
    pub settled: Option<bool>,
    /// `Some(Some(t))` snoozes until `t` (Unix ms); `Some(None)` wakes now.
    pub snooze_until: Option<Option<u64>>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Command {
    AddProject { path: String },
    UpdateProject { project: Project },
    RemoveProject { id: ProjectId },

    CreateThread {
        project: Option<ProjectId>,
        config: ThreadConfig,
        /// Give the thread its own worktree on a new branch.
        worktree: bool,
    },
    UpdateThread { id: ThreadId, patch: ThreadPatch },
    /// Deletes the thread, its timeline, blobs only it references and
    /// checkpoints. Its worktree goes too when
    /// `Settings::maintenance.worktrees.with_thread` says so, unless another
    /// thread works in it or it has uncommitted changes.
    DeleteThread { id: ThreadId },
    /// New thread with the timeline up to and including `at`.
    ForkThread { id: ThreadId, at: ItemId },
    /// Returns [`Reply::Timeline`] and starts streaming the thread's deltas.
    OpenThread { id: ThreadId },
    CloseThread { id: ThreadId },

    /// Send a message. While a turn runs, `steer` injects it into the turn;
    /// otherwise it is queued for after the turn.
    Send { thread: ThreadId, text: String, attachments: Vec<Attachment>, steer: bool },
    /// Replace a queued message, or remove it with empty text.
    EditQueued { thread: ThreadId, item: ItemId, text: String },
    /// Remove the timeline from `item` on and send `text` and
    /// `attachments` in its place. Refused, with nothing removed, when the
    /// new message could not be sent (an archived thread, an empty message).
    EditAndResend { thread: ThreadId, item: ItemId, text: String, attachments: Vec<Attachment> },
    Interrupt { thread: ThreadId },
    /// End the agent's process now, for when Stop did not take. The turn
    /// ends as stopped; the next message resumes the session.
    ForceStop { thread: ThreadId },
    /// Stop one running subagent or background command (`item`, its tool
    /// call) and leave the rest of the thread's work going. Refused by
    /// agents that can't (see [`ProviderKind::stops_tasks`]).
    StopTask { thread: ThreadId, item: ItemId },
    /// Run the thread's last failed or rate-limited turn again. The
    /// provider's history is rewound to before the turn and its message is
    /// sent again; the failed attempt stays in the timeline.
    Retry { thread: ThreadId },
    Resolve { thread: ThreadId, request: RequestId, decision: Decision },

    Diff { thread: ThreadId, scope: DiffScope },
    /// Reverse-apply a patch (one hunk or file of a diff) to the workspace.
    RevertPatch { thread: ThreadId, patch: String },
    /// Restore the workspace to how it was before `turn` started (undo the
    /// turn and everything after it); the current state is snapshotted
    /// first so the restore itself can be undone.
    RestoreCheckpoint { thread: ThreadId, turn: u32 },
    /// Undo the thread's last restore (itself undoable: it swaps back).
    UndoRestore { thread: ThreadId },
    Commit { thread: ThreadId, message: String, push: bool },
    /// Push the thread's branch, setting its upstream on the first push.
    /// Replies with [`Reply::Text`] naming where it went (`origin/topic`).
    Push { thread: ThreadId },
    CreatePullRequest { thread: ThreadId, title: String, body: String },
    Branches { project: ProjectId },
    /// Merge the thread's branch into `into` locally, without a pull
    /// request. Uncommitted work is committed first with `message`. With
    /// `dry_run` nothing changes and the reply previews the merge.
    MergeLocal { thread: ThreadId, into: String, message: String, dry_run: bool },

    Search { query: String, limit: u32 },
    /// Store bytes in the blob store; returns [`Reply::Blob`].
    PutBlob { name: String, mime: String, data: Vec<u8> },
    /// Read a stored blob by its hash (full tool output, an attachment).
    /// Returns [`Reply::Bytes`].
    ReadBlob { hash: String },

    OpenTerminal { cwd: String, cols: u16, rows: u16 },
    TerminalInput { term: TermId, data: Vec<u8> },
    ResizeTerminal { term: TermId, cols: u16, rows: u16 },
    CloseTerminal { term: TermId },
    /// Say which thread a terminal belongs to (`None`: no thread), so the
    /// agents running in it count toward that thread's status. Terminals
    /// opened in a thread's own folder are bound to it automatically.
    BindTerminal { term: TermId, thread: Option<ThreadId> },

    RefreshProviders,
    SetDefaults { config: ThreadConfig },

    /// Keep a composer's unsent message; an empty draft removes it.
    SaveDraft { target: DraftTarget, draft: Draft },
    /// Fuzzy-find files and folders in a thread's workspace (or a project's
    /// folder when `thread` is `None`); returns [`Reply::Files`].
    SearchFiles { thread: Option<ThreadId>, project: Option<ProjectId>, query: String, limit: u32 },
    /// A readable digest of a thread (its messages and replies) stored as a
    /// blob, so another thread's agent can read it; returns [`Reply::Blob`].
    ExportThread { thread: ThreadId },
    /// Move a queued message to position `to` of the queue (0 = next).
    MoveQueued { thread: ThreadId, item: ItemId, to: u32 },
    /// Send a queued message now: into the running turn, or as the next
    /// turn when nothing runs.
    SteerQueued { thread: ThreadId, item: ItemId },
    /// Replace the settings. The engine sanitizes them, persists them,
    /// applies what affects it (provider binaries and environment, git and
    /// worktree locations) and broadcasts [`Event::SettingsChanged`].
    /// Boxed: settings are by far the largest command, and every other
    /// command would otherwise be as large.
    UpdateSettings { settings: Box<Settings> },

    /// One-shot text generation (titles, commit messages, pull request
    /// text) on the thread's instance in a cheap mode, or on any available
    /// one when `thread` is `None`. Replies [`Reply::Text`].
    GenerateText { thread: Option<ThreadId>, task: TextTask, input: String },
    /// End the thread's agent session; the next message starts a fresh one
    /// in the same thread (what `/clear` does).
    NewSession { thread: ThreadId },
    /// Pull requests, checks, merges, issues and tracker settings; see
    /// [`ForgeCommand`]. Replies [`Reply::Forge`] (or `Thread`, `Text` or
    /// `Done`, per command).
    Forge(ForgeCommand),

    // ── Automation (the `orbit` CLI and MCP server) ──────────────────────
    /// Create a thread and, when `prompt` is set, send it as the first
    /// message in the same step. Returns [`Reply::Thread`].
    StartThread(ThreadStart),
    /// A thread's items after `after` (all when `None`), at most `limit`
    /// of the newest (0 = no limit), without opening the thread or marking
    /// it read. Returns [`Reply::Timeline`].
    ReadTimeline { id: ThreadId, after: Option<ItemId>, limit: u32 },
    /// Run `command` through the user's shell in a new terminal in `cwd`.
    /// Its output arrives as [`Event::TerminalOutput`] and its exit as
    /// [`Event::TerminalExited`]. Returns [`Reply::Terminal`].
    RunInTerminal { cwd: String, command: String, cols: u16, rows: u16 },
    /// The last `max_bytes` of a terminal's output (0 = all that is kept).
    /// Returns [`Reply::TerminalTail`].
    ReadTerminal { term: TermId, max_bytes: u32 },
    /// Returns [`Reply::Terminals`].
    ListTerminals,

    /// Create, edit, pause, run and read automations; see
    /// [`AutomationCommand`]. Replies [`Reply::Automation`] or `Done`.
    Automation(AutomationCommand),
    // ── Chat bots and the guard ──────────────────────────────────────────
    /// Bot settings, pairing and status; see [`BotCommand`]. Replies
    /// [`Reply::Bots`] or `Done`. Fails when the host runs no bots.
    Bots(BotCommand),
    /// Reads the guard list (`None`) or replaces it. Replies
    /// [`Reply::Guard`] with the list now in force.
    Guard(Option<GuardSettings>),
    /// An action on behalf of someone outside the app (a chat bot). The
    /// engine notes the origin in the thread's timeline and refuses
    /// approvals the guard reserves for the app. Replies as the matching
    /// command would.
    Via { via: Via, action: ViaAction },
    /// Agent teams and races; see [`TeamCommand`].
    Team(Box<TeamCommand>),
    /// Project configuration, run targets, git status and reading files;
    /// see [`WorkspaceCommand`]. Replies [`Reply::Workspace`] or `Done`.
    Workspace(WorkspaceCommand),
    /// Quota, usage stats and account failover; see [`UsageCommand`].
    /// Replies [`Reply::Usage`], `Text` or `Done`, per command.
    Usage(UsageCommand),
    /// The background host and its terminals; see [`HostCommand`].
    Host(HostCommand),
    Plugin(Box<PluginCommand>),
    /// Storage upkeep the engine also does on its own schedule; see
    /// [`MaintenanceCommand`]. Replies [`Reply::Maintenance`].
    Maintenance(MaintenanceCommand),

    /// [`Command::CreateThread`] in a chosen place: the checkout, a new
    /// worktree from a chosen base, or a worktree another thread works in.
    /// Returns [`Reply::Thread`].
    CreateThreadAt { project: ProjectId, config: ThreadConfig, place: ThreadPlace },
    /// [`Command::DeleteThread`] with the worktree's fate chosen: with
    /// `worktree` it is removed, uncommitted changes and all, unless another
    /// thread works in it; without, it stays.
    DeleteThreadWith { id: ThreadId, worktree: bool },
    /// Branches, commit, pull, sync, publish and init on a thread's
    /// checkout; see [`crate::GitCommand`].
    Git(crate::git::GitCommand),
    /// Ends the thread's agent process but keeps its session: the next
    /// message starts the agent again, resuming the same conversation (so
    /// it re-reads its skills, plugins and MCP servers). A running turn
    /// ends as stopped first.
    RestartSession { thread: ThreadId },
    /// Sends the queued messages a Stop or a restart held, oldest first.
    /// Replies `Done`; a thread with nothing held is left as it is.
    ResumeQueue { thread: ThreadId },
    /// A thread waiting out a usage limit stops waiting: it is not retried
    /// at the reset, and what it queued stays queued until sent. Refused
    /// when the thread is not waiting for a limit.
    CancelAutoResume { thread: ThreadId },
    /// [`Command::CreateThreadAt`] and its first [`Command::Send`] in one
    /// step, as the composer starts a thread: when the message can't be
    /// sent, no thread is left behind. Without a project the thread works
    /// in a scratch folder and `place` is ignored. Returns
    /// [`Reply::Thread`].
    BeginThread(Box<ThreadBegin>),
    /// A side chat (`/side`, `/btw`): a hidden child thread of `parent`
    /// that continues from its latest finished turn, in the same folder,
    /// with the same agent, model and access level, and gets `text` as its
    /// first message. The parent keeps working undisturbed. Returns
    /// [`Reply::Thread`].
    StartSideChat { parent: ThreadId, text: String, attachments: Vec<Attachment> },
    /// Writes the thread a new title from its conversation, in the
    /// background; it lands as a thread update unless the thread is renamed
    /// meanwhile. Replies [`Reply::Done`] at once.
    RegenerateTitle { thread: ThreadId },
    /// The ACP agent registry, provider instances' custom models and
    /// secrets, and agent update checks; see [`ProvidersCommand`]. Replies
    /// [`Reply::Providers`].
    Providers(crate::provider::ProvidersCommand),
    /// Opens a thread like [`Command::OpenThread`], but replies with only
    /// its newest whole turns, as many as fit one page (about ten of your
    /// turns, 500 items or 1 MiB). Returns [`Reply::TimelinePage`]; earlier
    /// turns are read with [`Command::ReadEarlier`].
    OpenThreadTail { id: ThreadId },
    /// Turns of an open thread before turn `before`, as far back as `reach`
    /// says. Returns [`Reply::TimelinePage`], whose mark orders it against
    /// the stream like `OpenThread`'s.
    ReadEarlier { id: ThreadId, before: u32, reach: Reach },
    /// An empty side chat of `parent` (`/side` sent with no question): its
    /// first message, written in the side panel, continues from the
    /// parent's latest finished turn as [`Command::StartSideChat`]'s does.
    /// Returns [`Reply::Thread`].
    OpenSideChat { parent: ThreadId },
    /// The side panel closed on `thread`: a side chat nothing was said in
    /// yet is deleted; any other is kept. Replies [`Reply::Done`].
    CloseSideChat { thread: ThreadId },
    /// The first line of the message that started each turn of `thread`,
    /// read from its whole log, also turns not paged in yet (the review
    /// sheet's turn picker). Returns [`Reply::TurnPrompts`].
    TurnPrompts { thread: ThreadId },
    /// Puts the listed projects first, in that order (the sidebar's manual
    /// order); projects left out keep their order after them. Each project
    /// that moved goes out as [`Event::ProjectUpserted`]. Replies `Done`.
    ReorderProjects { order: Vec<ProjectId> },
    /// Diffs with options, a branch's commits and nested repositories; see
    /// [`crate::review::ReviewCommand`]. Replies [`Reply::Review`] or as
    /// each command says.
    Review(Box<crate::review::ReviewCommand>),
    /// Thread preferences, tags, auto-settle and the arranged order; see
    /// [`crate::threads::ThreadsCommand`]. Replies [`Reply::Threads`].
    Threads(crate::threads::ThreadsCommand),
    /// Undoes [`Command::NewSession`] (`/clear`) before anything was sent:
    /// the thread goes back to the session it had, and the notice goes.
    /// Refused once a message started the fresh session.
    KeepSession { thread: ThreadId },
    /// [`WorkflowCommand`]. Replies [`Reply::Workflow`] or `Done`.
    Workflow(WorkflowCommand),
    /// The managed policy the engine applies. Returns [`Reply::Policy`].
    Policy,
    /// Telemetry export to the user's own OTLP receiver; see
    /// [`crate::TelemetryCommand`]. Replies [`Reply::Telemetry`].
    Telemetry(crate::telemetry::TelemetryCommand),
    /// Orbit's own tools for the agent (`orbit mcp` inside a thread); see
    /// [`crate::AgentToolCommand`]. Replies `Done` or `Text`.
    AgentTool(crate::agent_tools::AgentToolCommand),
    /// Default and fallback models, model list preferences, MCP servers,
    /// skills, per-project agents, power pauses and the host icon; see
    /// [`crate::agent_prefs::AgentPrefsCommand`]. Replies
    /// [`Reply::AgentPrefs`].
    AgentPrefs(crate::agent_prefs::AgentPrefsCommand),
    /// Runs a forge command against `repo` through this machine's own
    /// sign-in, for another machine that can't reach the host (pull
    /// request routing). Commands that need a checkout are refused.
    ForgeOnRepo { repo: Box<crate::forge::ForgeRepo>, command: Box<ForgeCommand> },
    /// Dictation transcribed on this host: its speech models and a
    /// recording to turn into text; see [`crate::VoiceCommand`]. Replies
    /// [`Reply::Voice`].
    Voice(crate::voice::VoiceCommand),
    /// MCP Apps: open the app an MCP tool call drew, or relay what it asks
    /// of its server. Returns [`Reply::McpApp`]; see [`crate::mcp_app`].
    McpApp(crate::mcp_app::McpAppCommand),
    /// Themes this host publishes to its clients; see
    /// [`crate::theme::ThemeCommand`]. Replies [`Reply::Theme`].
    Theme(crate::theme::ThemeCommand),
    /// A step of signing the thread's agent in to an MCP server that
    /// [`crate::ThreadLive::mcp_sign_ins`] lists (Claude Code's
    /// `mcp_authenticate`, Codex's `mcpServer/oauth/login`). Replies
    /// [`Reply::Done`] once the step was handed to the agent; progress
    /// arrives as `ThreadLive`. Refused when the thread has no running
    /// agent, or its agent signs in to MCP servers on its own.
    McpSignIn { thread: ThreadId, server: String, step: crate::status::McpSignInStep },
    /// A remote host's localhost ports, carried over this connection (see
    /// [`crate::tunnel`]). Replies [`Reply::Tunnel`] or `Done`.
    Tunnel(crate::tunnel::TunnelCommand),
}

/// The message that started a turn ([`Command::TurnPrompts`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TurnPrompt {
    pub turn: u32,
    /// Its first line, trimmed.
    pub text: String,
}

/// How far back [`Command::ReadEarlier`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Reach {
    /// One more page.
    Page,
    /// Back to the turn that holds this item (a search hit to show).
    Item(ItemId),
    /// Back to the first turn (find in thread, a transcript).
    All,
}

/// Whole turns of a thread's timeline, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TimelinePage {
    pub items: Vec<Item>,
    /// The [`Event::TimelineMark`] emitted when the page was read: events
    /// before it are in `items`.
    pub mark: u64,
    /// The oldest turn the page holds (the turn it was asked to stop
    /// before, when it is empty).
    pub first_turn: u32,
    /// Turns before `first_turn` exist and are not in the page.
    pub earlier: bool,
}

/// What [`Command::BeginThread`] starts a thread with.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ThreadBegin {
    pub project: Option<ProjectId>,
    pub config: ThreadConfig,
    /// Where it works in the project.
    pub place: crate::workspace::ThreadPlace,
    pub text: String,
    pub attachments: Vec<Attachment>,
}

/// Storage upkeep on request (Settings › Maintenance).
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum MaintenanceCommand {
    /// Prune checkpoints now, under the maintenance settings: threads
    /// settled or archived long enough keep their baseline and newest
    /// checkpoints, and checkpoints of deleted threads go. With `all`, the
    /// age is ignored and every idle thread is pruned.
    PruneCheckpoints { all: bool },
    /// Removes the worktrees the cleanup policies
    /// (`Settings::maintenance.worktrees`) let go now; with `dry_run`,
    /// only says which. Never one with uncommitted changes, one a running
    /// thread works in, or one shared with a thread the policies keep; a
    /// worktree kept when its thread was deleted is left alone. Replies
    /// [`Reply::WorktreeCleanup`].
    CleanWorktrees { dry_run: bool },
    /// The scratch folders of threads without a project, and with `clean`,
    /// removes the ones whose thread was deleted. Replies
    /// [`Reply::ScratchFolders`].
    ScratchFolders { clean: bool },
    /// Deletes the logs, crash reports and preview browser caches older
    /// than `Settings::storage` keeps; with `dry_run`, only says how much.
    /// Replies [`Reply::StorageCleanup`].
    CleanStorage { dry_run: bool },
    /// When each maintenance task last ran and what it did. Replies
    /// [`Reply::MaintenanceRuns`].
    LastRuns,
}

/// The scratch folders [`MaintenanceCommand::ScratchFolders`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ScratchReport {
    /// Folders still there, largest first.
    pub folders: Vec<ScratchFolder>,
    /// Folders removed by this request.
    pub removed: u32,
    /// Bytes they held.
    pub removed_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ScratchFolder {
    pub thread: ThreadId,
    pub path: String,
    pub bytes: u64,
    /// Its thread still exists (a deleted thread's folder is left over).
    pub live: bool,
}

/// What [`MaintenanceCommand::CleanStorage`] found or did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct StorageCleanupReport {
    /// Log files and crash reports.
    pub logs: u32,
    /// Preview browser cache files.
    pub artifacts: u32,
    pub bytes: u64,
    /// Whether they were deleted (not a dry run).
    pub removed: bool,
}

/// One maintenance task's last run.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct MaintenanceRun {
    pub task: MaintenanceTask,
    pub ended_ms: u64,
    /// Run by the engine's own sweep rather than on request.
    pub automatic: bool,
    /// Checkpoints pruned, worktrees removed or files deleted.
    pub items: u32,
    /// Bytes freed, where known.
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum MaintenanceTask {
    Checkpoints,
    Worktrees,
    Storage,
}

/// What [`MaintenanceCommand::CleanWorktrees`] found or did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WorktreeCleanupReport {
    /// The worktrees that go (or went), with why.
    pub worktrees: Vec<CleanupCandidate>,
    /// Bytes they take (took) on disk.
    pub bytes: u64,
    /// How many were removed; 0 on a dry run.
    pub removed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct CleanupCandidate {
    pub path: String,
    pub project: Option<ProjectId>,
    pub branch: Option<String>,
    pub threads: Vec<ThreadId>,
    pub reason: CleanupReason,
    pub bytes: u64,
}

/// Which policy lets a worktree go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum CleanupReason {
    /// No activity for this many days.
    Inactive { days: u16 },
    /// Its threads are settled.
    Settled,
    /// Its branch was merged into the base branch.
    Merged,
    /// Its threads are settled and it holds no work of its own.
    Unchanged,
    /// Its threads are archived.
    Archived,
}

impl CleanupReason {
    /// Why, in a few words, for a list of worktrees.
    pub fn label(self) -> String {
        match self {
            CleanupReason::Inactive { days: 1 } => "No activity for a day".into(),
            CleanupReason::Inactive { days } => format!("No activity for {days} days"),
            CleanupReason::Settled => "Settled".into(),
            CleanupReason::Merged => "Branch merged".into(),
            CleanupReason::Unchanged => "Settled, no changes".into(),
            CleanupReason::Archived => "Archived".into(),
        }
    }
}

/// What a [`MaintenanceCommand`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct MaintenanceReport {
    /// Threads whose checkpoints were pruned.
    pub threads: u32,
    /// Checkpoint refs deleted, deleted threads' included.
    pub checkpoints: u32,
}

impl From<TeamCommand> for Command {
    fn from(command: TeamCommand) -> Self {
        Command::Team(Box::new(command))
    }
}

/// Everything needed to start a thread in one step.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ThreadStart {
    pub project: Option<ProjectId>,
    pub config: ThreadConfig,
    /// Give the thread its own worktree on a new branch.
    pub worktree: bool,
    /// The thread that started this one (an agent delegating work).
    pub parent: Option<ThreadId>,
    /// Empty: titled from the first message.
    pub title: String,
    /// Sent as the first message; queued until a new worktree is ready.
    pub prompt: Option<String>,
}

/// A terminal the engine runs.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TerminalInfo {
    pub id: TermId,
    /// The command given to [`Command::RunInTerminal`]; empty for an
    /// interactive shell.
    pub command: String,
    pub cwd: String,
    pub running: bool,
    pub exit_code: Option<i32>,
}

/// What [`Command::GenerateText`] writes.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TextTask {
    /// A short thread title from the conversation in `input`.
    ThreadTitle,
    /// A commit message for the changes (diff and context) in `input`.
    CommitMessage,
    /// A pull request title on the first line, then its body.
    PullRequest,
    /// Free-form: `instructions` applied to `input`.
    Custom { instructions: String },
    /// A git branch name (`kebab-case`, no prefix) for the work in `input`.
    BranchName,
    /// The message the user most likely sends next, from the end of the
    /// conversation in `input` (the composer's suggested next prompt).
    /// Empty when nothing is a good guess.
    NextPrompt,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Reply {
    Done,
    Project(ProjectId),
    Thread(ThreadId),
    /// A thread's items and the `TimelineMark` emitted when they were read.
    Timeline { items: Vec<Item>, mark: u64 },
    Diff(String),
    Branches { current: Option<String>, all: Vec<String> },
    SearchHits(Vec<SearchHit>),
    Blob(Attachment),
    Bytes(Vec<u8>),
    Terminal(TermId),
    PullRequest { url: String },
    Merge(MergeInfo),
    Files(Vec<FileMatch>),
    Text(String),
    Forge(ForgeReply),
    /// Raw output (with escape sequences); `dropped` bytes were older than
    /// what is kept.
    TerminalTail { info: TerminalInfo, data: Vec<u8>, dropped: u64 },
    Terminals(Vec<TerminalInfo>),
    Automation(AutomationReply),
    Bots(BotReply),
    Guard(GuardSettings),
    Team(TeamReply),
    Workspace(WorkspaceReply),
    Usage(Box<UsageReply>),
    Host(HostReply),
    Plugin(Box<PluginReply>),
    Maintenance(MaintenanceReport),
    WorktreeCleanup(Box<WorktreeCleanupReport>),
    Git(crate::git::GitReply),
    Providers(crate::provider::ProvidersReply),
    /// Part of a thread's timeline ([`Command::OpenThreadTail`],
    /// [`Command::ReadEarlier`]).
    TimelinePage(TimelinePage),
    /// Each turn's opening message, oldest first ([`Command::TurnPrompts`]).
    TurnPrompts(Vec<TurnPrompt>),
    Review(Box<crate::review::ReviewReply>),
    /// The thread lifecycle state now in force ([`Command::Threads`]).
    Threads(Box<crate::threads::ThreadsState>),
    /// Scratch folders found or cleaned ([`MaintenanceCommand::ScratchFolders`]).
    ScratchFolders(Box<ScratchReport>),
    Workflow(WorkflowReply),
    StorageCleanup(StorageCleanupReport),
    /// The last run of each maintenance task that ever ran.
    MaintenanceRuns(Vec<MaintenanceRun>),
    Policy(Box<crate::policy::PolicyState>),
    Telemetry(crate::telemetry::TelemetryReply),
    AgentPrefs(Box<crate::agent_prefs::AgentPrefsState>),
    Voice(crate::voice::VoiceReply),
    McpApp(crate::mcp_app::McpAppReply),
    Theme(Box<crate::theme::ThemeReply>),
    Tunnel(crate::tunnel::TunnelReply),
}

/// A local merge of a thread's branch, previewed or done.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct MergeInfo {
    /// The thread's branch.
    pub source: String,
    /// The branch it merges into.
    pub target: String,
    /// Commits on `source` that `target` does not have yet.
    pub commits: u32,
    /// Files with uncommitted changes, committed before merging.
    pub uncommitted: u32,
    /// What the merge changes on `target`.
    pub files: Vec<FileChange>,
    /// Paths both branches changed in ways git cannot combine.
    pub conflicts: Vec<String>,
    /// `target` only moves forward; no merge commit is needed.
    pub fast_forward: bool,
    /// The new tip of `target` once merged.
    pub merged: Option<String>,
}

/// A path that more than one thread's worktree changed.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Conflict {
    pub path: String,
    pub threads: Vec<ThreadId>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct SearchHit {
    pub thread: ThreadId,
    pub item: ItemId,
    /// Text around the match.
    pub excerpt: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};
    use bitcode::Encode;

    #[test]
    fn command_round_trips() {
        let msg = ClientMsg::Call {
            id: 7,
            command: Command::Send {
                thread: ThreadId::new(),
                text: "Run the tests".into(),
                attachments: vec![],
                steer: true,
            },
        };
        let back: ClientMsg = decode(&encode(&msg)).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn deltas_are_ephemeral() {
        let delta = Event::ItemDelta {
            thread: ThreadId::new(),
            item: ItemId::new(),
            delta: Delta::Text("hi".into()),
        };
        assert!(!delta.is_durable());
        assert!(Event::ThreadRemoved(ThreadId::new()).is_durable());
        assert!(Event::SettingsChanged(Box::default()).is_durable());
    }

    #[test]
    fn live_status_is_ephemeral_and_round_trips() {
        let live = Event::ThreadLive {
            thread: ThreadId(3),
            live: Box::new(ThreadLive {
                liveness: Liveness::Quiet { since_ms: 9, tool: Some("cargo test".into()) },
                last_signal_ms: 9,
                terminals: vec![TerminalAgent {
                    term: TermId(4),
                    agent: "claude".into(),
                    state: AgentState::NeedsYou(NeedKind::Permission),
                    evidence: Evidence::Hook,
                    since_ms: 1,
                    last_signal_ms: 2,
                    detail: "Bash".into(),
                }],
                queue_held: true,
                compacting: true,
                background: 2,
                turn_started_ms: 7,
                missing_folder: Some("/gone".into()),
                fresh_session: true,
                request_origins: vec![crate::RequestOrigin { request: RequestId(5), from: "Run the tests".into() }],
                goal: Some(Goal { objective: "ship it".into(), status: GoalStatus::BudgetLimited, tokens_used: 9, ..Default::default() }),
                mcp_sign_ins: vec![
                    McpSignIn { server: "linear".into(), state: McpSignInState::Open { url: "https://auth.example/a".into() } },
                    McpSignIn { server: "github".into(), state: McpSignInState::Failed { message: "Start again.".into() } },
                ],
            }),
        };
        assert!(!live.is_durable());
        assert!(!Event::TerminalAgent { term: TermId(4), agent: None }.is_durable());
        let env = Envelope { seq: 0, event: live };
        let back: Envelope = decode(&encode(&env)).unwrap();
        assert_eq!(back, env);
    }

    #[test]
    fn durable_events_logged_before_live_status_still_decode() {
        // `Event` as meta schema 3 wrote it (17 variants). The two live
        // status variants keep it in the same packing class, so logged
        // records read unchanged and no schema bump is needed.
        #[derive(Encode)]
        #[allow(dead_code)]
        enum V3Event {
            ProjectUpserted(Project),
            ProjectRemoved(ProjectId),
            ThreadUpserted(Thread),
            ThreadRemoved(ThreadId),
            ItemUpserted { thread: ThreadId, item: Item },
            ItemDelta { thread: ThreadId, item: ItemId, delta: Delta },
            ItemRemoved { thread: ThreadId, item: ItemId },
            Providers(Vec<ProviderInfo>),
            DefaultsChanged(ThreadConfig),
            SettingsChanged(Settings),
            WorkspaceChanged { thread: ThreadId, files: Vec<FileChange> },
            UsageChanged { thread: ThreadId, usage: Usage },
            Conflicts(Vec<Conflict>),
            TerminalOutput { term: TermId, data: Vec<u8> },
            TimelineMark { thread: ThreadId, mark: u64 },
            TerminalExited { term: TermId, code: Option<i32> },
            DraftSaved { target: DraftTarget, draft: Draft },
        }
        let thread = Thread { id: ThreadId(5), title: "Before live status".into(), ..Default::default() };
        let old = vec![
            V3Event::ThreadUpserted(thread.clone()),
            V3Event::DraftSaved { target: DraftTarget::Home, draft: Draft::default() },
            V3Event::ThreadRemoved(ThreadId(5)),
        ];
        let back: Vec<Event> = bitcode::decode(&bitcode::encode(&old)).unwrap();
        assert_eq!(
            back,
            vec![
                Event::ThreadUpserted(Box::new(thread)),
                Event::DraftSaved { target: DraftTarget::Home, draft: Box::new(Draft::default()) },
                Event::ThreadRemoved(ThreadId(5)),
            ]
        );
    }

    #[test]
    fn events_logged_before_automations_still_decode() {
        // `Event` as meta schema 4 wrote it (19 variants). The automation
        // variants keep it in the same packing class, so no schema bump.
        #[derive(Encode)]
        #[allow(dead_code)]
        enum V4Event {
            ProjectUpserted(Project),
            ProjectRemoved(ProjectId),
            ThreadUpserted(Thread),
            ThreadRemoved(ThreadId),
            ItemUpserted { thread: ThreadId, item: Item },
            ItemDelta { thread: ThreadId, item: ItemId, delta: Delta },
            ItemRemoved { thread: ThreadId, item: ItemId },
            Providers(Vec<ProviderInfo>),
            DefaultsChanged(ThreadConfig),
            SettingsChanged(Settings),
            WorkspaceChanged { thread: ThreadId, files: Vec<FileChange> },
            UsageChanged { thread: ThreadId, usage: Usage },
            Conflicts(Vec<Conflict>),
            TerminalOutput { term: TermId, data: Vec<u8> },
            TimelineMark { thread: ThreadId, mark: u64 },
            TerminalExited { term: TermId, code: Option<i32> },
            DraftSaved { target: DraftTarget, draft: Draft },
            ThreadLive { thread: ThreadId, live: ThreadLive },
            TerminalAgent { term: TermId, agent: Option<TerminalAgent> },
        }
        let thread = Thread { id: ThreadId(8), title: "Before automations".into(), ..Default::default() };
        let old = vec![V4Event::ThreadUpserted(thread.clone()), V4Event::ThreadRemoved(ThreadId(8))];
        let back: Vec<Event> = bitcode::decode(&bitcode::encode(&old)).unwrap();
        assert_eq!(back, vec![Event::ThreadUpserted(Box::new(thread)), Event::ThreadRemoved(ThreadId(8))]);
    }

    #[test]
    fn automation_events_are_durable_and_round_trip() {
        let automation = Automation {
            id: AutomationId(3),
            spec: AutomationSpec {
                name: "Nightly deps".into(),
                triggers: vec![
                    Trigger::Cron { expr: "0 2 * * *".into(), tz: "Europe/Bucharest".into() },
                    Trigger::Event(EventTrigger::ChecksFailed { mine: true }),
                    Trigger::Once { at_ms: 99 },
                    Trigger::Event(EventTrigger::PrOpened),
                    Trigger::Webhook(Box::new(WebhookTrigger {
                        token: "t".into(),
                        filters: vec![WebhookFilter { path: "body.a".into(), op: FilterOp::In, value: "x,y".into() }],
                        coalesce_seconds: 60,
                        ..Default::default()
                    })),
                ],
                target: RunTarget::FreshSession(ThreadId(2)),
                ..Default::default()
            },
            state: AutomationState { next_ms: vec![42, 0, 99, 0, 0], ..Default::default() },
            ..Default::default()
        };
        let run = AutomationRun {
            id: RunId(4),
            automation: AutomationId(3),
            status: RunStatus::Skipped(Skip::Missed { count: 2 }),
            ..Default::default()
        };
        for event in [
            Event::AutomationUpserted(Box::new(automation)),
            Event::AutomationRun(Box::new(run)),
            Event::AutomationRemoved(AutomationId(3)),
            Event::WebhookDelivery(Box::new(WebhookDelivery {
                id: DeliveryId(5),
                automation: AutomationId(3),
                outcome: DeliveryOutcome::Filtered("Filter 1".into()),
                run: Some(RunId(4)),
                ..Default::default()
            })),
        ] {
            assert!(event.is_durable());
            let env = Envelope { seq: 1, event };
            let back: Envelope = decode(&encode(&env)).unwrap();
            assert_eq!(back, env);
        }
    }

    #[test]
    fn delta_frame_is_compact() {
        let env = Envelope {
            seq: 0,
            event: Event::ItemDelta {
                thread: ThreadId(u64::MAX),
                item: ItemId(u64::MAX),
                delta: Delta::Text("token".into()),
            },
        };
        // 2 ids + tags + 5 bytes of text: far below a JSON encoding (~90 B).
        assert!(encode(&env).len() < 32, "{} bytes", encode(&env).len());
    }

    /// `Event` boxes its large payloads. Both formats must encode `Box<T>`
    /// as `T`: bitcode so schema-4 logs (written before the boxing) still
    /// decode, wincode so the boxing is free on the wire.
    #[test]
    fn boxed_payloads_encode_like_plain_ones() {
        #[derive(bitcode::Encode, bitcode::Decode, wincode::SchemaWrite, wincode::SchemaRead, Debug, PartialEq)]
        enum Plain {
            T(Thread),
            S(crate::Settings),
        }
        #[derive(bitcode::Encode, bitcode::Decode, wincode::SchemaWrite, wincode::SchemaRead, Debug, PartialEq)]
        enum Boxed {
            T(Box<Thread>),
            S(Box<crate::Settings>),
        }
        let thread = Thread { title: "hello".into(), turns: 3, ..Default::default() };
        let plain = vec![Plain::T(thread.clone()), Plain::S(Default::default())];
        let boxed = vec![Boxed::T(Box::new(thread)), Boxed::S(Box::default())];
        assert_eq!(bitcode::encode(&plain), bitcode::encode(&boxed));
        assert_eq!(crate::bitcode_decode::<Vec<Boxed>>(&bitcode::encode(&plain)).unwrap(), boxed);
        assert_eq!(encode(&plain), encode(&boxed));
        assert_eq!(decode::<Vec<Boxed>>(&encode(&plain)).unwrap(), boxed);
        assert!(std::mem::size_of::<Event>() <= 80, "Event is {} bytes", std::mem::size_of::<Event>());
    }
}
