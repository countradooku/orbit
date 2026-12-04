//! The orchestrator: single owner of engine state.
//!
//! Commands and agent events are applied one at a time on the engine thread,
//! so there are no locks and no races between, say, a turn finishing and the
//! user steering it. Anything slow (provider probes, git, worktrees) runs in a
//! spawned task and reports back through [`Internal`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossfire::{BlockingTxTrait, MTx, mpsc};
use orbit_proto::*;

use super::bus::{Bus, EventRx};
use crate::provider::{
    AgentEvent, BlockKind, EventSender, PromptAttachment, SessionHandle, SessionInput, SessionSpec,
    TurnOutcome,
};
use crate::git::{Git, TreeId};
use crate::store::{PagePolicy, Store, Timeline};
use crate::terminal::{ExitSender, OutputSender, TermSize, Terminals};

/// Results of background work, applied on the engine thread.
pub enum Internal {
    Probed(ProviderInfo),
    /// The baseline snapshot before a thread's first turn is taken; send the
    /// held prompt.
    BaselineReady { thread: ThreadId, tree: Option<String> },
    /// A finished turn's snapshot is taken.
    Checkpointed { thread: ThreadId, item: ItemId, tree: Option<String>, files: Option<Vec<FileChange>> },
    /// The project's current branch was read.
    ProjectBranch { project: ProjectId, branch: Option<String> },
    /// The provider's quota window has reset; resume the thread's queue.
    QuotaReset(ThreadId),
    /// A snooze timer fired.
    SnoozeEnded { thread: ThreadId, until: u64 },
    /// A thread's worktree finished setting up (or failed to).
    WorktreeReady {
        thread: ThreadId,
        result: Result<Workspace, String>,
        setup_log: Option<String>,
        /// Files copied in from the checkout (`.worktreeinclude` and the
        /// project's shared files).
        copied: Vec<String>,
    },
    /// Review engine results (live refresh, conflicts).
    Review(super::review::ReviewInternal),
    /// A generated title for a thread still titled `seed`.
    TitleGenerated { thread: ThreadId, seed: String, title: String },
    /// A hook call from an agent in a terminal (see `status::hook`).
    Hook(crate::status::hook::HookMessage),
    /// Work to apply on the engine thread once a task has finished.
    Run(Box<dyn FnOnce(&mut Orchestrator) + Send>),
}

/// Starts provider sessions. Tests replace it with scripted fakes.
pub type Launcher = Box<dyn FnMut(ProviderKind, SessionSpec, EventSender) -> SessionHandle + Send>;

/// Thread titles taken from the first message are cut to this many chars.
const TITLE_CHARS: usize = 72;
/// Streaming items are persisted at most this often.
const STREAM_PERSIST: Duration = Duration::from_secs(2);

pub(crate) struct ActiveTurn {
    pub(crate) number: u32,
    pub(crate) started: Instant,
    /// Provider block id → timeline item.
    pub(crate) blocks: HashMap<String, ItemId>,
    /// Provider tool call id → timeline item.
    pub(crate) tools: HashMap<String, ItemId>,
    pub(crate) plan: Option<ItemId>,
    /// Provider request id → (request id, timeline item).
    pub(crate) requests: HashMap<String, (RequestId, ItemId)>,
    pub(crate) usage: Usage,
    pub(crate) cursor: Option<String>,
    pub(crate) files: Vec<FileChange>,
    pub(crate) interrupted: bool,
    /// The tree the turn started from.
    pub(crate) base: Option<String>,
}

impl ActiveTurn {
    pub(crate) fn new(number: u32) -> Self {
        Self {
            base: None,
            number,
            started: Instant::now(),
            blocks: HashMap::new(),
            tools: HashMap::new(),
            plan: None,
            requests: HashMap::new(),
            usage: Usage::default(),
            cursor: None,
            files: Vec::new(),
            interrupted: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct Runtime {
    pub(crate) session: Option<SessionHandle>,
    pub(crate) turn: Option<ActiveTurn>,
    /// Queued user messages, in send order.
    pub(crate) queue: VecDeque<ItemId>,
    /// The next session must resume at this provider cursor (rollback).
    pub(crate) resume_at: Option<String>,
    /// A prompt held until the baseline snapshot exists.
    pub(crate) held_prompt: Option<SessionInput>,
    /// The last turn's snapshot is being taken; queued turns wait for it so
    /// one turn's files never land in another's diff.
    pub(crate) checkpointing: bool,
    /// Last time the session did anything, for idle release.
    pub(crate) last_active: Option<Instant>,
    /// Context from the previous provider, sent with the next prompt.
    pub(crate) handoff: Option<String>,
    /// Tool calls still working in the background after their turn ended
    /// (background subagents), by call id.
    pub(crate) background: HashMap<String, ItemId>,
    /// The queue waits for [`Command::ResumeQueue`]: the user stopped the
    /// turn ahead of it, or the host restarted with messages queued.
    pub(crate) queue_held: bool,
    /// What `/clear` set aside, until the next turn starts: the session it
    /// ended (none when there was none) and its notice, so
    /// [`Command::KeepSession`] can take them back.
    pub(crate) cleared: Option<(Option<String>, ItemId)>,
    /// The folder the thread works in is gone; its messages wait for
    /// [`ThreadsCommand::Relocate`] (`engine/relocate.rs`).
    pub(crate) missing: Option<String>,
    /// The goal the agent last said it works toward (`/goal`).
    pub(crate) goal: Option<Goal>,
    /// MCP servers waiting for a sign-in (`engine/mcp_sign_in.rs`).
    pub(crate) mcp_sign_ins: Vec<McpSignIn>,
}

pub struct Orchestrator {
    /// While a [`GitCommand::InRepo`] is dispatched: the nested repository
    /// its thread's git action runs in.
    pub(crate) repo_override: Option<(ThreadId, PathBuf)>,
    pub(crate) store: Store,
    pub(crate) bus: Bus,
    pub(crate) providers: Vec<ProviderInfo>,
    pub(crate) runtimes: HashMap<ThreadId, Runtime>,
    pub(crate) agent_tx: EventSender,
    pub(crate) internal_tx: MTx<mpsc::List<Internal>>,
    pub(crate) launcher: Launcher,
    /// Streaming items changed since they were last persisted.
    pub(crate) dirty: HashSet<(ThreadId, ItemId)>,
    /// The time read once for a burst of agent events (see [`Self::begin_burst`]).
    pub(crate) burst_clock: Option<(Instant, u64)>,
    pub(crate) last_persist: Instant,
    /// Threads a client has open; they stay loaded.
    pub(crate) open: HashSet<ThreadId>,
    pub(crate) git: Git,
    pub(crate) terminals: Terminals,
    pub(crate) review: super::review::ReviewState,
    pub(crate) files: super::files::FileIndex,
    /// How one-shot text is generated.
    pub(crate) generator: super::textgen::Generator,
    pub(crate) seeded_titles: super::textgen::SeededTitles,
    /// Liveness and terminal-agent evidence (`engine/status.rs`).
    pub(crate) status: crate::status::StatusState,
    pub(crate) forge: super::forge::ForgeState,
    pub(crate) cli: super::cli::CliState,
    pub(crate) automations: super::automations::AutomationsState,
    pub(crate) workflows: super::workflows::WorkflowsState,
    pub(crate) guard: super::guard::GuardState,
    pub(crate) bots: super::bots::BotsLink,
    /// Agent teams and races (`engine/teams.rs`).
    pub(crate) teams: crate::teams::TeamsState,
    /// Run targets and git status (`engine/workspaces.rs`).
    pub(crate) workspaces: super::workspaces::WorkspacesState,
    /// Quota, usage ledger and failover (`engine/usage.rs`).
    pub(crate) usage: super::usage::UsageState,
    /// Terminal sessions that outlive the app (`engine/host.rs`).
    pub(crate) host: super::host::HostState,
    /// Tunnelled streams to this computer's localhost ports
    /// (`engine/tunnel.rs`).
    pub(crate) tunnels: super::tunnel::TunnelState,
    /// Installed plugins and their hooks (`engine/plugins.rs`).
    pub(crate) plugins: super::plugins::PluginRuntime,
    /// Idle sessions and checkpoint pruning (`engine/maintenance.rs`).
    pub(crate) maintenance: super::maintenance::MaintenanceState,
    /// The sleep inhibitor held while agents work (`engine/awake.rs`).
    pub(crate) awake: super::awake::AwakeState,
    /// Custom models, secrets, the ACP registry and update checks
    /// (`engine/providers.rs`).
    pub(crate) providers_extra: super::providers::ProvidersExtra,
    /// Clients of the MCP servers whose apps are open (`engine/mcp_apps.rs`).
    pub(crate) mcp_apps: super::mcp_apps::McpAppsState,
    /// Whether provider instances are probed when settings or plugins change
    /// them or a client asks. Always, except in this crate's unit tests
    /// unless they ask: a probe runs the machine's real agent CLI, and its
    /// answer replaces what the tests' fake sessions report, so the tests
    /// would depend on whether (and how fast) Claude Code answers where they
    /// run.
    pub(crate) probes: bool,
    /// Stands in for the clock when [`Self::recover`] dates cut-off turns,
    /// in tests.
    pub(crate) restart_clock: Option<u64>,
    /// Thread preferences, tags, arranged order and auto-settle
    /// (`engine/lifecycle.rs`).
    pub(crate) lifecycle: super::lifecycle::LifecycleState,
    /// The managed policy, when one is installed (`engine/policy.rs`).
    pub(crate) policy: super::policy::PolicyHold,
    /// The process tree for diagnostics (`engine/processes.rs`).
    pub(crate) processes: super::processes::ProcessState,
    /// Export to the user's own OTLP receiver (`engine/telemetry.rs`).
    pub(crate) telemetry: super::telemetry::TelemetryState,
    /// Orbit's own agent tools: requests waiting on the user, and who
    /// subagents' requests come from (`engine/agent_tools.rs`).
    pub(crate) agent_tools: super::agent_tools::AgentToolsState,
    /// Default and fallback models, model list preferences, MCP servers,
    /// skills, per-project agents and power pauses
    /// (`engine/agent_prefs.rs`).
    pub(crate) agent_prefs: super::agent_prefs::AgentPrefsEngine,
    /// Reaches linked machines, when whoever runs the engine installed it
    /// ([`crate::delegate`]).
    pub(crate) delegate: Option<std::sync::Arc<dyn crate::delegate::Delegate>>,
    /// Headless browser pages for clients (`host_browser.rs`).
    pub(crate) host_browser: std::sync::Arc<crate::host_browser::HostBrowser>,
    /// Outside agents' sign-ins and the milestone feed
    /// (`engine/outside.rs`).
    pub(crate) outside: super::outside::OutsideState,
    /// Threads arriving from another machine (`engine/continuation.rs`).
    pub(crate) continuation: super::continuation::ContinuationState,
    /// Guest links and Tailscale serve (`engine/guests.rs`).
    pub(crate) guests: super::guests::GuestState,
    /// Dictation transcribed here for clients (`engine/voice.rs`).
    pub(crate) voice: super::voice::VoiceState,
}

pub type CommandResult = Result<Reply, String>;

/// Work a command hands off so the engine thread stays responsive.
pub type Deferred = std::pin::Pin<Box<dyn std::future::Future<Output = CommandResult> + Send>>;

/// A command's result: now, or later from a task.
pub enum Outcome {
    Ready(CommandResult),
    Deferred(Deferred),
}

impl From<CommandResult> for Outcome {
    fn from(result: CommandResult) -> Self {
        Outcome::Ready(result)
    }
}

impl Orchestrator {
    /// An engine that probes provider instances, except in this crate's
    /// unit tests (see `probes`).
    pub fn new(
        store: Store,
        agent_tx: EventSender,
        internal_tx: MTx<mpsc::List<Internal>>,
        launcher: Launcher,
        terminal_output: OutputSender,
        terminal_exits: ExitSender,
    ) -> Self {
        Self::with_probes(store, agent_tx, internal_tx, launcher, terminal_output, terminal_exits, !cfg!(test))
    }

    pub(crate) fn with_probes(
        store: Store,
        agent_tx: EventSender,
        internal_tx: MTx<mpsc::List<Internal>>,
        launcher: Launcher,
        terminal_output: OutputSender,
        terminal_exits: ExitSender,
        probes: bool,
    ) -> Self {
        let git = Git::new(super::settings::git_config(store.dir(), store.settings()));
        let teams = crate::teams::TeamsState::load(store.dir());
        let providers = Self::initial_providers(store.settings());
        let plugins = super::plugins::PluginRuntime::open(store.dir());
        let providers_extra = super::providers::ProvidersExtra::open(store.dir());
        let workspaces = super::workspaces::WorkspacesState::open(store.dir());
        let lifecycle = super::lifecycle::LifecycleState::open(store.dir());
        git.set_hook_approvals(lifecycle.state.prefs.worktrees.hooks.clone());
        let mut orchestrator = Self {
            repo_override: None,
            store,
            bus: Bus::new(),
            providers,
            runtimes: HashMap::new(),
            agent_tx,
            internal_tx,
            launcher,
            dirty: HashSet::new(),
            burst_clock: None,
            last_persist: Instant::now(),
            open: HashSet::new(),
            git,
            terminals: Terminals::new(terminal_output, terminal_exits),
            review: Default::default(),
            files: Default::default(),
            generator: super::textgen::Generator::Native,
            seeded_titles: Default::default(),
            status: Default::default(),
            forge: Default::default(),
            cli: Default::default(),
            automations: Default::default(),
            workflows: Default::default(),
            guard: Default::default(),
            bots: Default::default(),
            teams,
            workspaces,
            usage: Default::default(),
            host: Default::default(),
            tunnels: Default::default(),
            plugins,
            maintenance: Default::default(),
            policy: Default::default(),
            awake: Default::default(),
            providers_extra,
            mcp_apps: Default::default(),
            probes,
            restart_clock: None,
            lifecycle,
            processes: Default::default(),
            telemetry: Default::default(),
            agent_tools: Default::default(),
            agent_prefs: Default::default(),
            delegate: None,
            host_browser: Default::default(),
            outside: Default::default(),
            continuation: Default::default(),
            guests: Default::default(),
            voice: Default::default(),
        };
        orchestrator.plugins_start();
        // Read now, so the snapshot carries them.
        let _ = orchestrator.agent_prefs();
        orchestrator
    }

    /// The git repository a thread works in, if any.
    pub(crate) fn repo_of(&self, thread: &Thread) -> Option<PathBuf> {
        if let Some(worktree) = &thread.workspace.worktree {
            return Some(PathBuf::from(worktree));
        }
        thread.project.and_then(|p| self.store.project(p)).map(|p| PathBuf::from(&p.path))
    }

    pub(crate) fn repo_for(&self, thread: ThreadId) -> Result<PathBuf, String> {
        // A git action aimed at one repository of a multi-repo workspace
        // (`GitCommand::InRepo`).
        if let Some((t, path)) = &self.repo_override
            && *t == thread
        {
            return Ok(path.clone());
        }
        let t = self.store.thread(thread).ok_or("That thread no longer exists.")?;
        self.repo_of(t).ok_or_else(|| "This thread isn’t in a project, so it has no changes to show.".into())
    }

    /// The (from, to) trees of a turn; `to` is `None` while it runs (the
    /// working tree).
    pub(crate) fn turn_range(&mut self, thread: ThreadId, turn: u32) -> Option<(String, Option<String>)> {
        if let Some(active) = self.runtimes.get(&thread).and_then(|r| r.turn.as_ref())
            && active.number == turn
        {
            return active.base.clone().map(|b| (b, None));
        }
        let timeline = self.store.load_timeline(thread).ok()?;
        timeline.items().iter().rev().find_map(|i| match &i.body {
            ItemBody::TurnEnd(s) if i.turn == turn => s.base_checkpoint.clone().map(|b| (b, s.checkpoint.clone())),
            _ => None,
        })
    }

    /// The tree the thread's first turn started from.
    pub(crate) fn thread_base(&mut self, thread: ThreadId) -> Option<String> {
        let timeline = self.store.load_timeline(thread).ok()?;
        let from_items = timeline.items().iter().find_map(|i| match &i.body {
            ItemBody::TurnEnd(s) => s.base_checkpoint.clone(),
            _ => None,
        });
        from_items.or_else(|| self.runtimes.get(&thread).and_then(|r| r.turn.as_ref()?.base.clone()))
    }

    /// The last finished turn's snapshot, the next turn's starting point.
    pub(crate) fn last_checkpoint(&mut self, thread: ThreadId) -> Option<String> {
        let timeline = self.store.load_timeline(thread).ok()?;
        timeline.items().iter().rev().find_map(|i| match &i.body {
            ItemBody::TurnEnd(s) => s.checkpoint.clone(),
            _ => None,
        })
    }

    pub(crate) fn diff(&mut self, thread: ThreadId, scope: DiffScope) -> Outcome {
        self.review_diff(DiffRequest::new(thread, scope), true)
    }

    /// The changes of the turns `turns` accepts, from the agent's recorded
    /// edits rather than checkpoints.
    pub(crate) fn edits_diff(&mut self, thread: ThreadId, repo: &Path, turns: impl Fn(u32) -> bool + Send + 'static) -> Outcome {
        let items = match self.store.load_timeline(thread) {
            Ok(timeline) => timeline.items().to_vec(),
            Err(e) => return Outcome::Ready(Err(e.to_string())),
        };
        let repo = repo.to_owned();
        Outcome::Deferred(Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let read = |rel: &str| std::fs::read_to_string(repo.join(rel)).ok();
                Reply::Diff(crate::edits::scope_patch(&items, turns, Some(&repo), read).unwrap_or_default())
            })
            .await
            .map_err(|e| e.to_string())
        }))
    }

    pub(crate) fn git_command(&mut self, command: Command) -> Outcome {
        let git = self.git.clone();
        match command {
            Command::Diff { thread, scope } => self.diff(thread, scope),
            Command::RevertPatch { thread, patch } => match self.repo_for(thread) {
                Err(e) => Outcome::Ready(Err(e)),
                Ok(repo) => Outcome::Deferred(Box::pin(async move {
                    git.revert_patch(&repo, &patch).await.map(|_| Reply::Done).map_err(|e| e.to_string())
                })),
            },
            Command::RestoreCheckpoint { thread, turn } => {
                let repo = match self.repo_for(thread) {
                    Ok(repo) => repo,
                    Err(e) => return Outcome::Ready(Err(e)),
                };
                let Some((tree, _)) = self.turn_range(thread, turn) else {
                    return Outcome::Ready(Err("That turn has no snapshot to restore.".into()));
                };
                Outcome::Deferred(Box::pin(async move {
                    let tree = TreeId::new(tree);
                    git.restore_scopes(&repo, thread, &tree, turn.checked_sub(1)).await.map(|_| Reply::Done).map_err(|e| e.to_string())
                }))
            }
            Command::Commit { thread, message, push } => match self.repo_for(thread) {
                Err(e) => Outcome::Ready(Err(e)),
                Ok(repo) => Outcome::Deferred(Box::pin(async move {
                    git.commit(&repo, &message, push).await.map(|_| Reply::Done).map_err(|e| e.to_string())
                })),
            },
            Command::Push { thread } => match self.repo_for(thread) {
                Err(e) => Outcome::Ready(Err(e)),
                Ok(repo) => Outcome::Deferred(Box::pin(async move {
                    git.push(&repo)
                        .await
                        .map(|pushed| Reply::Text(format!("{}/{}", pushed.remote, pushed.branch)))
                        .map_err(|e| e.to_string())
                })),
            },
            Command::CreatePullRequest { thread, title, body } => match self.repo_for(thread) {
                Err(e) => Outcome::Ready(Err(e)),
                Ok(repo) => Outcome::Deferred(Box::pin(async move {
                    git.create_pull_request(&repo, &title, &body, None)
                        .await
                        .map(|url| Reply::PullRequest { url })
                        .map_err(|e| e.to_string())
                })),
            },
            Command::Branches { project } => {
                let Some(path) = self.store.project(project).map(|p| PathBuf::from(&p.path)) else {
                    return Outcome::Ready(Err("That project no longer exists.".into()));
                };
                Outcome::Deferred(Box::pin(async move {
                    let branches = git.branches(&path).await.map_err(|e| e.to_string())?;
                    let current = branches.iter().find(|b| b.current).map(|b| b.name.clone());
                    Ok(Reply::Branches { current, all: branches.into_iter().map(|b| b.name).collect() })
                }))
            }
            command @ (Command::UndoRestore { .. } | Command::MergeLocal { .. }) => self.review_command(command),
            other => Outcome::Ready(self.handle_command(other)),
        }
    }

    pub(crate) fn terminal_command(&mut self, command: Command) -> CommandResult {
        match command {
            Command::OpenTerminal { cwd, cols, rows } => self.open_terminal(&cwd, TermSize::new(cols.max(2), rows.max(1))),
            Command::TerminalInput { term, data } => {
                if !self.host_terminal_input(term, &data) {
                    self.status_terminal_input(term, &data);
                    self.terminals.input(term, &data);
                }
                Ok(Reply::Done)
            }
            Command::ResizeTerminal { term, cols, rows } => {
                let _ = self.terminals.resize(term, TermSize::new(cols.max(2), rows.max(1)));
                Ok(Reply::Done)
            }
            Command::CloseTerminal { term } => {
                self.host_terminal_closed(term);
                self.terminals.close(term);
                self.status_terminal_closed(term);
                Ok(Reply::Done)
            }
            Command::BindTerminal { term, thread } => self.bind_terminal(term, thread),
            _ => Err("not a terminal command".into()),
        }
    }

    pub fn terminal_output(&mut self, term: TermId, data: Vec<u8>) {
        self.status_terminal_output(term, &data);
        self.cli_terminal_output(term, &data);
        if self.host_terminal_output(term) {
            self.emit(Event::TerminalOutput { term, data });
        }
    }

    pub fn terminal_exited(&mut self, term: TermId, code: Option<i32>) {
        if self.host_terminal_exited(term) {
            return;
        }
        self.terminals.remove_exited(term);
        self.status_terminal_closed(term);
        self.cli.exited(term, code);
        self.run_exited(term, code);
        self.providers_terminal_exited(term);
        self.emit(Event::TerminalExited { term, code });
    }

    /// Reconciles state a crash or quit left behind: a turn it cut off is
    /// continued when Settings › Sessions allows it and the turn was active
    /// within the last hour (`engine/resume.rs`), and that thread's queue
    /// then sends after the continued turn as usual; requests the agent can
    /// no longer receive are closed; any other queue is held until the user
    /// resumes it (or, on a thread waiting for a usage limit, sent after the
    /// reset); and snooze and quota timers are re-armed. Call once after
    /// startup.
    pub fn recover(&mut self) {
        self.mark_linked();
        self.ensure_watch_loop();
        self.ensure_fetch_loop();
        self.restore_terminals();
        // Before the queues below, so a continued turn runs first.
        let mut cut = self.resume_cut_off();
        self.drop_unused_side_chats();
        let threads: Vec<Thread> = self.store.threads().cloned().collect();
        for thread in threads {
            let id = thread.id;
            // One notice per thread the restart stopped: how, then what
            // waits for the user.
            let mut stopped = cut.stopped.remove(&id);
            let mut held = 0;
            if !thread.pending.is_empty() {
                let pending: Vec<RequestId> = thread.pending.iter().map(|p| p.request.id).collect();
                if self.store.load_timeline(id).is_ok() {
                    for request in pending {
                        self.settle_request(id, request, Decision::unanswered(UnansweredReason::Restarted));
                    }
                    stopped.get_or_insert_with(|| super::resume::STOPPED.to_owned());
                }
                self.update_thread(id, |t| t.pending.clear());
            }
            // An indefinite snooze has no timer: only a wake ends it.
            if let Some(until) = thread.snoozed_until.filter(|u| *u != SNOOZE_INDEFINITELY) {
                let wait = Duration::from_millis(until.saturating_sub(now_ms()));
                let tx = self.internal_tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(wait).await;
                    let _ = tx.send(Internal::SnoozeEnded { thread: id, until });
                });
            }
            if thread.queued > 0
                && let Ok(timeline) = self.store.load_timeline(id)
            {
                let queued: Vec<ItemId> =
                    timeline.items().iter().filter(|i| i.status == ItemStatus::Queued).map(|i| i.id).collect();
                let count = queued.len() as u32;
                self.runtimes.entry(id).or_default().queue = queued.into();
                self.update_thread(id, |t| t.queued = count);
                // A thread waiting out a usage limit keeps its queue until
                // the reset (re-armed below), which retries the limited turn
                // and then sends the queue; sending now would only hit the
                // limit again. A thread whose cut-off turn was continued
                // sends its queue after that turn, as it would have without
                // the restart. Any other queue waits for the user to resume
                // it: it was written for a turn the restart cut short.
                let limited = matches!(thread.status, ThreadStatus::RateLimited { .. });
                if count > 0 && !limited && !cut.continued.contains(&id) {
                    if let Some(runtime) = self.runtimes.get_mut(&id) {
                        runtime.queue_held = true;
                    }
                    held = count;
                    self.publish_live(id);
                }
            }
            if stopped.is_some() || held > 0 {
                let first = stopped.unwrap_or_else(|| "Orbit restarted.".to_owned());
                let then = match held {
                    0 => "Send a message to continue.".to_owned(),
                    1 => "1 queued message waits until you resume the queue.".to_owned(),
                    n => format!("{n} queued messages wait until you resume the queue."),
                };
                self.notice(id, NoticeLevel::Info, format!("{first} {then}"));
            }
            if !self.open.contains(&id) && self.runtimes.get(&id).is_none_or(|r| r.turn.is_none()) {
                self.unload_timeline(id);
            }
        }
        self.rearm_quota_resets();
        self.automations_recover();
        self.workflows_recover();
        self.watch_projects();
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn epoch(&self) -> u64 {
        self.store.epoch()
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            live: self.live_snapshot(),
            teams: self.teams.board(),
            git: self.workspaces.git_snapshot(),
            runs: self.workspaces.runs_snapshot(),
            quota: Box::new(self.usage_board()),
            plugins: Box::new(self.plugins.host.state()),
            project_access: self.project_access_snapshot(),
            threads_state: Box::new(self.threads_snapshot()),
            workflows: self.workflow_defs(),
            project_setup: self.project_setup_snapshot(),
            project_defaults: Box::new(self.project_defaults().clone()),
            agent_prefs: Box::new(self.agent_prefs_snapshot()),
            ..self.store.snapshot(self.providers.clone())
        }
    }

    pub fn subscribe(&mut self, epoch: u64, since: u64) -> (Option<Snapshot>, Vec<Envelope>, EventRx) {
        let same_epoch = epoch == self.store.epoch() && since > 0;
        let (rx, replay) = self.bus.subscribe(same_epoch.then_some(since));
        match replay {
            Some(replay) => (None, replay, rx),
            None => (Some(self.snapshot()), Vec::new(), rx),
        }
    }

    // ── Emission helpers ─────────────────────────────────────────────────

    pub(crate) fn emit(&mut self, event: Event) {
        self.observe_milestones(&event);
        if event.is_durable() {
            match self.store.commit(event.clone()) {
                Ok(env) => self.bus.publish(env),
                Err(err) => {
                    log::error!("could not persist event: {err}");
                    self.bus.publish(Envelope { seq: 0, event });
                }
            }
        } else {
            self.bus.publish(Envelope { seq: 0, event });
        }
    }

    pub(crate) fn update_thread(&mut self, id: ThreadId, f: impl FnOnce(&mut Thread)) {
        let Some(mut thread) = self.store.thread(id).cloned() else { return };
        let before = thread.clone();
        f(&mut thread);
        if thread != before {
            thread.updated_ms = now_ms();
            self.lifecycle_thread_changed(&before, &thread);
            self.emit(Event::ThreadUpserted(Box::new(thread)));
        }
    }

    pub(crate) fn put_item(&mut self, thread: ThreadId, item: Item) {
        self.dirty.remove(&(thread, item.id));
        self.emit(Event::ItemUpserted { thread, item: Box::new(item) });
    }

    pub(crate) fn item(&self, thread: ThreadId, id: ItemId) -> Option<Item> {
        self.store.timeline(thread)?.get(id).cloned()
    }

    /// Changes a streaming item in memory and broadcasts the delta; the item
    /// is persisted on the next [`Orchestrator::tick`].
    pub(crate) fn stream_into(&mut self, thread: ThreadId, id: ItemId, delta: Delta) {
        let Some(timeline) = self.store.timeline_mut(thread) else { return };
        let Some(item) = timeline.get_mut(id) else { return };
        match (&mut item.body, &delta) {
            (ItemBody::Assistant { text } | ItemBody::Reasoning { text }, Delta::Text(d) | Delta::Reasoning(d)) => {
                text.push_str(d)
            }
            (ItemBody::Tool(call), Delta::ToolOutput(d)) => append_output_tail(&mut call.output, d),
            (ItemBody::Tool(call), Delta::ToolInput(d)) => {
                if call.input.len() < INLINE_OUTPUT {
                    call.input.push_str(d);
                }
            }
            _ => return,
        }
        self.dirty.insert((thread, id));
        self.emit(Event::ItemDelta { thread, item: id, delta });
    }

    /// Periodic work: persist streaming items, flush logs, release idle
    /// agent processes.
    pub fn tick(&mut self) {
        self.status_tick();
        self.automations_tick();
        self.workflows_tick();
        self.run_agreed_moves();
        self.teams_tick();
        self.usage_tick();
        self.host_tick();
        self.plugins_tick();
        self.maintenance_tick(Instant::now());
        self.awake_tick(Instant::now());
        self.providers_tick();
        self.lifecycle_tick(Instant::now());
        self.processes_tick();
        self.telemetry_tick();
        self.agent_power_tick();
        self.agent_idle_compaction_tick(now_ms());
        if self.last_persist.elapsed() >= STREAM_PERSIST && !self.dirty.is_empty() {
            for (thread, id) in std::mem::take(&mut self.dirty) {
                if let Some(item) = self.item(thread, id) {
                    self.emit(Event::ItemUpserted { thread, item: Box::new(item) });
                }
            }
            if let Err(err) = self.store.sync() {
                log::warn!("sync failed: {err}");
            }
            self.last_persist = Instant::now();
        }
    }

    pub fn shutdown(&mut self) {
        self.usage_shutdown();
        self.host_shutdown();
        for (thread, id) in std::mem::take(&mut self.dirty) {
            if let Some(item) = self.item(thread, id) {
                self.emit(Event::ItemUpserted { thread, item: Box::new(item) });
            }
        }
        for runtime in self.runtimes.values_mut() {
            if let Some(session) = runtime.session.take() {
                session.send(SessionInput::Shutdown);
            }
        }
        let _ = self.store.sync();
    }

    pub fn handle_internal(&mut self, msg: Internal) {
        match msg {
            Internal::Probed(info) => self.set_provider(info),
            Internal::BaselineReady { thread, tree } => {
                let Some(runtime) = self.runtimes.get_mut(&thread) else { return };
                if let Some(turn) = runtime.turn.as_mut() {
                    turn.base = tree;
                }
                if let Some(prompt) = runtime.held_prompt.take() {
                    let delivered = runtime.session.as_ref().is_some_and(|s| s.send(prompt));
                    if !delivered {
                        self.finish_turn(
                            thread,
                            TurnOutcome::Failed { message: "The agent stopped before it received the message.".into() },
                            Usage::default(),
                            0,
                        );
                    }
                }
            }
            Internal::Checkpointed { thread, item, tree, files } => {
                if let Some(runtime) = self.runtimes.get_mut(&thread) {
                    runtime.checkpointing = false;
                }
                if self.store.thread(thread).is_some()
                    && self.store.load_timeline(thread).is_ok()
                    && let Some(mut end) = self.item(thread, item)
                    && let ItemBody::TurnEnd(summary) = &mut end.body
                {
                    summary.checkpoint = tree;
                    if let Some(files) = files {
                        summary.files = files;
                    }
                    self.put_item(thread, end);
                }
                self.usage_after_checkpoint(thread);
                self.start_next_queued(thread);
                if !self.open.contains(&thread) && self.runtimes.get(&thread).is_none_or(|r| r.turn.is_none()) {
                    self.unload_timeline(thread);
                }
            }
            Internal::WorktreeReady { thread, result, setup_log, copied } => self.worktree_ready(thread, result, setup_log, copied),
            Internal::SnoozeEnded { thread, until } => {
                // Ignore timers for snoozes that were changed since.
                if self.store.thread(thread).is_some_and(|t| t.snoozed_until == Some(until)) {
                    self.wake(thread);
                }
            }
            Internal::ProjectBranch { project, branch } => {
                if let Some(mut p) = self.store.project(project).cloned()
                    && p.base_branch != branch
                {
                    p.base_branch = branch;
                    self.emit(Event::ProjectUpserted(Box::new(p)));
                }
            }
            Internal::TitleGenerated { thread, seed, title } => self.on_title_generated(thread, seed, title),
            Internal::Run(work) => work(self),
            Internal::QuotaReset(thread) => self.quota_reset(thread),
            Internal::Review(msg) => self.handle_review(msg),
            Internal::Hook(msg) => self.on_hook(msg),
        }
    }

    // ── Commands ─────────────────────────────────────────────────────────

    /// Applies a command. Slow commands return [`Outcome::Deferred`]; the
    /// engine loop runs the future in a task and replies when it finishes.
    pub fn handle(&mut self, command: Command) -> Outcome {
        match command {
            Command::Forge(command) => self.forge(command),
            Command::ForgeOnRepo { repo, command } => self.forge_on_repo(*repo, *command),
            Command::Bots(command) => self.bots_command(command),
            Command::Team(command) => self.team_command(*command),
            Command::Workspace(command) => self.workspace_command(command),
            Command::Plugin(command) => self.plugin_command(*command),
            Command::Maintenance(command) => self.maintenance_command(command),
            Command::Git(command) => self.git_action(command),
            Command::Providers(command) => self.providers_command(command),
            Command::Telemetry(command) => self.telemetry_command(command),
            Command::AgentTool(command) => self.agent_tool(command),
            Command::Usage(command @ (UsageCommand::UseReset { .. } | UsageCommand::SetSourceKey { .. })) => self.usage_command(command),
            Command::McpApp(command) => self.mcp_app_command(command),
            Command::Tunnel(command) => self.tunnel_command(command),
            Command::Host(HostCommand::ListDir { path }) => Outcome::Deferred(Box::pin(async move {
                tokio::task::spawn_blocking(move || super::host::list_host_dir(&path))
                    .await
                    .map_err(|e| format!("Couldn’t read the folder: {e}"))?
                    .map(|listing| Reply::Host(HostReply::Dir(listing)))
            })),
            Command::Host(HostCommand::ContinueElsewhere { .. } | HostCommand::ReceiveContinuation(_) | HostCommand::LinkedThread { .. })
                if !self.linked_on() =>
            {
                Outcome::Ready(Err(super::guests::LINKED_OFF.into()))
            }
            Command::Host(HostCommand::ContinueElsewhere { thread, machine }) => self.continue_elsewhere(thread, machine),
            Command::Host(HostCommand::Tailscale(command)) => self.tailscale_command(command),
            Command::Host(HostCommand::ReceiveContinuation(c)) => self.receive_continuation(*c),
            Command::Host(HostCommand::LinkedThread { machine, thread }) => {
                let Some(delegate) = self.delegate.clone() else {
                    return Outcome::Ready(Err("This host can't reach other machines.".into()));
                };
                Outcome::Deferred(Box::pin(async move {
                    let linked = delegate.read_thread(&machine, &thread).await?;
                    let view = LinkedThreadView { machine: linked.machine, thread: linked.thread, items: linked.items };
                    Ok(Reply::Host(HostReply::LinkedThread(Box::new(view))))
                }))
            }
            Command::Host(HostCommand::Devices(command)) => Outcome::Deferred(Box::pin(async move {
                tokio::task::spawn_blocking(move || super::host::devices_command(command))
                    .await
                    .map_err(|e| format!("Couldn’t reach the devices: {e}"))?
            })),
            Command::Host(HostCommand::Browser(command)) => {
                let browser = self.host_browser.clone();
                let data_dir = self.store.dir().to_owned();
                Outcome::Deferred(Box::pin(browser.command(command, data_dir)))
            }
            Command::Host(HostCommand::Servers) => {
                let owners = self.server_owners();
                Outcome::Deferred(Box::pin(async move {
                    tokio::task::spawn_blocking(move || super::host::list_servers(&owners))
                        .await
                        .map_err(|e| format!("Couldn’t list the local servers: {e}"))?
                }))
            }
            Command::Host(HostCommand::StopServer { port, pid }) => {
                let owners = self.server_owners();
                Outcome::Deferred(Box::pin(async move {
                    tokio::task::spawn_blocking(move || super::host::stop_server(port, pid, &owners))
                        .await
                        .map_err(|e| format!("Couldn’t stop the server: {e}"))?
                }))
            }
            command if super::forge::pushes(&command) => self.forge_after_push(command),
            Command::Search { query, limit } => Outcome::Deferred(self.search(query, limit as usize)),
            Command::SearchFiles { thread, project, query, limit } => {
                Outcome::Deferred(self.search_files(thread, project, query, limit))
            }
            Command::ExportThread { thread } => Outcome::Deferred(self.export_thread(thread)),
            Command::ReadBlob { hash } => Outcome::Deferred(self.read_blob(hash)),
            Command::GenerateText { thread, task, input } => Outcome::Deferred(self.generate_text(thread, task, input)),
            command @ (Command::Diff { .. }
            | Command::RevertPatch { .. }
            | Command::RestoreCheckpoint { .. }
            | Command::Commit { .. }
            | Command::Push { .. }
            | Command::CreatePullRequest { .. }
            | Command::Branches { .. }
            | Command::UndoRestore { .. }
            | Command::MergeLocal { .. }) => self.git_command(command),
            Command::Review(command) => self.review_request(*command),
            Command::Voice(command) => self.voice_command(command),
            command => Outcome::Ready(self.handle_command(command)),
        }
    }

    pub fn handle_command(&mut self, command: Command) -> CommandResult {
        match command {
            Command::AddProject { path } => self.add_project(&path),
            Command::UpdateProject { project } => {
                if self.store.project(project.id).is_none() {
                    return Err("That project no longer exists.".into());
                }
                self.emit(Event::ProjectUpserted(Box::new(project)));
                Ok(Reply::Done)
            }
            Command::RemoveProject { id } => {
                // Side chats go with their parents, not a second time.
                let threads: Vec<ThreadId> =
                    self.store.threads().filter(|t| t.project == Some(id) && !t.side).map(|t| t.id).collect();
                for thread in threads {
                    self.delete_thread(thread)?;
                }
                self.project_removed(id);
                self.emit(Event::ProjectRemoved(id));
                Ok(Reply::Done)
            }
            Command::CreateThread { project, config, worktree } => self.create_thread(project, config, worktree),
            Command::CreateThreadAt { project, config, place } => self.create_thread_at(project, config, place),
            Command::DeleteThreadWith { id, worktree } => {
                use super::workspaces::worktrees::WorktreeFate;
                self.delete_thread_with(id, if worktree { WorktreeFate::Remove } else { WorktreeFate::Keep })
            }
            Command::UpdateThread { id, patch } => self.patch_thread(id, patch),
            Command::DeleteThread { id } => self.delete_thread(id),
            Command::ForkThread { id, at } => self.fork_thread(id, at),
            Command::OpenThread { id } => self.open_thread(id),
            Command::OpenThreadTail { id } => self.open_thread_tail(id),
            Command::ReadEarlier { id, before, reach } => self.read_earlier(id, before, reach),
            Command::CloseThread { id } => {
                self.open.remove(&id);
                self.mcp_apps_close(id);
                self.unwatch_workspace(id);
                let busy = self.runtimes.get(&id).is_some_and(|r| r.turn.is_some());
                if !busy {
                    self.flush_thread(id);
                    self.unload_timeline(id);
                }
                Ok(Reply::Done)
            }
            Command::Send { thread, text, attachments, steer } => self.send(thread, text, attachments, steer),
            Command::EditQueued { thread, item, text } => self.edit_queued(thread, item, text),
            Command::EditAndResend { thread, item, text, attachments } => self.edit_and_resend(thread, item, text, attachments),
            Command::Interrupt { thread } => {
                self.hold_queue(thread);
                self.interrupt(thread)
            }
            Command::ForceStop { thread } => {
                self.hold_queue(thread);
                self.force_stop(thread)
            }
            Command::StopTask { thread, item } => self.stop_task(thread, item),
            Command::ResumeQueue { thread } => self.resume_queue(thread),
            Command::Retry { thread } => self.retry(thread),
            Command::CancelAutoResume { thread } => self.cancel_auto_resume(thread),
            Command::ReadBlob { hash } => futures_block_on(self.read_blob(hash)),
            Command::Resolve { thread, request, decision } => self.resolve_guarded(thread, request, decision),
            Command::Search { query, limit } => {
                // Synchronous callers (tests) get a blocking scan.
                let future = self.search(query, limit as usize);
                futures_block_on(future)
            }
            Command::PutBlob { name, mime, data } => self
                .store
                .put_blob(name, mime, &data)
                .map(Reply::Blob)
                .map_err(|e| format!("Couldn’t store the attachment: {e}")),
            Command::RefreshProviders => {
                self.refresh_providers();
                Ok(Reply::Done)
            }
            Command::SetDefaults { config } => {
                let config = self.within_policy(config);
                self.emit(Event::DefaultsChanged(Box::new(config)));
                Ok(Reply::Done)
            }
            Command::SaveDraft { target, draft } => self.save_draft(target, draft),
            Command::MoveQueued { thread, item, to } => self.move_queued(thread, item, to),
            Command::SteerQueued { thread, item } => self.steer_queued(thread, item),
            Command::SearchFiles { thread, project, query, limit } => {
                futures_block_on(self.search_files(thread, project, query, limit))
            }
            Command::ExportThread { thread } => futures_block_on(self.export_thread(thread)),
            Command::UpdateSettings { settings } => self.update_settings(*settings),
            Command::NewSession { thread } => self.new_session(thread),
            Command::RestartSession { thread } => self.restart_session(thread),
            // Needs the engine's runtime free; only `handle` runs it.
            Command::GenerateText { .. } => Err("Text generation runs asynchronously.".into()),
            Command::Team(command) => match self.team_command(*command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::Voice(command) => match self.voice_command(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::Forge(command) => match self.forge(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::ForgeOnRepo { repo, command } => match self.forge_on_repo(*repo, *command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::Guard(settings) => self.guard_command(settings),
            Command::Workspace(command) => match self.workspace_command(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::Bots(command) => match self.bots_command(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::Via { via, action } => self.via(via, action),
            Command::Diff { .. }
            | Command::RevertPatch { .. }
            | Command::RestoreCheckpoint { .. }
            | Command::Commit { .. }
            | Command::Push { .. }
            | Command::CreatePullRequest { .. }
            | Command::Branches { .. }
            | Command::UndoRestore { .. }
            | Command::MergeLocal { .. } => futures_block_on(match self.git_command(command) {
                Outcome::Ready(result) => return result,
                Outcome::Deferred(future) => future,
            }),
            Command::Review(command) => futures_block_on(match self.review_request(*command) {
                Outcome::Ready(result) => return result,
                Outcome::Deferred(future) => future,
            }),
            command @ (Command::OpenTerminal { .. }
            | Command::TerminalInput { .. }
            | Command::ResizeTerminal { .. }
            | Command::CloseTerminal { .. }
            | Command::BindTerminal { .. }) => self.terminal_command(command),
            command @ (Command::StartThread(_)
            | Command::ReadTimeline { .. }
            | Command::RunInTerminal { .. }
            | Command::ReadTerminal { .. }
            | Command::ListTerminals) => self.cli_command(command),
            Command::Automation(command) => self.automation_command(command),
            Command::Workflow(command) => self.workflow_command(command),
            Command::Usage(command) => match self.usage_command(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::Host(command) => self.host_command(command),
            Command::Telemetry(command) => match self.telemetry_command(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::AgentTool(command) => match self.agent_tool(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(_) => Err("This tool waits for the user; call it through the engine's channel.".into()),
            },
            // Streams live on the engine's own runtime: only the commands
            // that answer at once are handled here.
            Command::Tunnel(TunnelCommand::Ports | TunnelCommand::Open { .. }) => {
                Err("Tunnels are opened through the engine’s handle.".into())
            }
            Command::Tunnel(command) => match self.tunnel_command(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(_) => Err("Tunnels are opened through the engine’s handle.".into()),
            },
            Command::Plugin(command) => match self.plugin_command(*command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::Maintenance(command) => match self.maintenance_command(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::Git(command) => match self.git_action(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::BeginThread(begin) => self.begin_thread(*begin),
            Command::StartSideChat { parent, text, attachments } => self.start_side_chat(parent, text, attachments),
            Command::RegenerateTitle { thread } => self.regenerate_title(thread),
            Command::OpenSideChat { parent } => self.open_side_chat(parent),
            Command::CloseSideChat { thread } => self.close_side_chat(thread),
            Command::TurnPrompts { thread } => self.turn_prompts(thread),
            Command::ReorderProjects { order } => self.reorder_projects(&order),
            Command::Threads(command) => self.threads_command(command),
            Command::KeepSession { thread } => self.keep_session(thread),
            Command::AgentPrefs(command) => self.agent_prefs_command(command),
            Command::Theme(command) => self.theme_command(command),
            Command::Policy => Ok(Reply::Policy(Box::new(self.policy.state.clone()))),
            Command::McpApp(command) => match self.mcp_app_command(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(future) => futures_block_on(future),
            },
            Command::McpSignIn { thread, server, step } => self.mcp_sign_in(thread, server, step),
            // Its slow work finishes on the engine thread, which blocking
            // here would hold: it runs in a task as `handle` would run it,
            // and what it finds arrives as `Event::ProvidersState`. With no
            // runtime to run it, it is dropped, which releases what it
            // reserved (see `engine/providers.rs`).
            Command::Providers(command) => match self.providers_command(command) {
                Outcome::Ready(result) => result,
                Outcome::Deferred(work) => match tokio::runtime::Handle::try_current() {
                    Ok(runtime) => {
                        runtime.spawn(async move {
                            if let Err(e) = work.await {
                                log::info!("providers: {e}");
                            }
                        });
                        Ok(Reply::Done)
                    }
                    Err(_) => Err("This runs asynchronously.".into()),
                },
            },
        }
    }

    /// `Command::ReorderProjects`: the listed projects first, in that order,
    /// then the rest as they were. Orders are renumbered from 1, and only
    /// projects whose order changed are sent.
    fn reorder_projects(&mut self, order: &[ProjectId]) -> CommandResult {
        let mut projects: Vec<Project> = self.store.projects().to_vec();
        projects.sort_by_key(|p| p.order);
        let mut ranked: Vec<Project> = Vec::with_capacity(projects.len());
        for id in order {
            if let Some(ix) = projects.iter().position(|p| p.id == *id) {
                ranked.push(projects.remove(ix));
            }
        }
        ranked.extend(projects);
        for (ix, mut project) in ranked.into_iter().enumerate() {
            let order = ix as i64 + 1;
            if project.order != order {
                project.order = order;
                self.emit(Event::ProjectUpserted(Box::new(project)));
            }
        }
        Ok(Reply::Done)
    }

    pub(crate) fn add_project(&mut self, path: &str) -> CommandResult {
        let path = Path::new(path);
        let canonical = dunce_canonical(path).map_err(|e| format!("Couldn’t open “{}”: {e}", path.display()))?;
        if !canonical.is_dir() {
            return Err(format!("“{}” is not a folder.", canonical.display()));
        }
        let path_str = canonical.display().to_string();
        if let Some(existing) = self.store.projects().iter().find(|p| p.path == path_str) {
            return Ok(Reply::Project(existing.id));
        }
        let name = canonical.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path_str.clone());
        let order = self.store.projects().iter().map(|p| p.order).max().unwrap_or(0) + 1;
        let project = Project {
            id: ProjectId::new(),
            name,
            path: path_str,
            order,
            scripts: ProjectScripts::default(),
            base_branch: None,
        };
        let id = project.id;
        let path = PathBuf::from(&project.path);
        self.emit(Event::ProjectUpserted(Box::new(project)));
        self.project_added(id);
        let (git, tx) = (self.git.clone(), self.internal_tx.clone());
        tokio::spawn(async move {
            let branch = git.current_branch(&path).await.ok().flatten();
            let _ = tx.send(Internal::ProjectBranch { project: id, branch });
        });
        Ok(Reply::Project(id))
    }

    pub(crate) fn create_thread(&mut self, project: Option<ProjectId>, mut config: ThreadConfig, worktree: bool) -> CommandResult {
        // A managed policy's access ceiling.
        config.access = self.policy.state.cap(config.access);
        if let Some(project) = project
            && self.store.project(project).is_none()
        {
            return Err("That project no longer exists.".into());
        }
        let project_record = project.and_then(|p| self.store.project(p).cloned());
        if worktree && project_record.is_none() {
            return Err("A worktree needs a project: pick one first.".into());
        }
        // The fallback model when this agent can't take a new thread.
        let config = self.agent_new_thread_config(project, config);
        let now = now_ms();
        // A worktree brings its own ports.
        let port_base = if worktree { None } else { self.new_port_block(project) };
        let thread = Thread {
            id: ThreadId::new(),
            project,
            title: String::new(),
            config: self.usage_pin_config(project, &config),
            created_ms: now,
            updated_ms: now,
            // Messages queue until the worktree is ready.
            status: if worktree { ThreadStatus::Starting } else { ThreadStatus::Idle },
            // A thread in the project folder remembers the branch it began
            // on, so a switch behind its back can be pointed out.
            workspace: Workspace {
                branch: project_record.as_ref().filter(|_| !worktree).and_then(|p| super::git_actions::head_branch(Path::new(&p.path))),
                port_base,
                ..Default::default()
            },
            ..Default::default()
        };
        let id = thread.id;
        self.emit(Event::ThreadUpserted(Box::new(thread)));
        if let (true, Some(project)) = (worktree, project_record) {
            self.create_worktree(id, project);
        }
        if *self.store.defaults() != config {
            self.emit(Event::DefaultsChanged(Box::new(config)));
        }
        Ok(Reply::Thread(id))
    }

    pub(crate) fn create_worktree(&mut self, thread: ThreadId, project: Project) {
        // The project's own choice wins over Settings › Source control.
        let from_remote = self.thread_prefs().worktrees.project(Some(project.id)).start_from_origin;
        if from_remote.unwrap_or(self.source_control().worktrees_from_remote) {
            return self.create_worktree_from_remote(thread, project);
        }
        let mut base = project.base_branch.clone();
        // "Start worktrees from the remote": the remote's branch, when the
        // project has a remote (`origin/main`, else the remote's HEAD).
        let setup = self.project_setup(project.id);
        if setup.start_from_origin(self.project_defaults()).value && setup.scan.identity.as_ref().is_some_and(|i| i.remote.is_some()) {
            base = Some(match base {
                Some(branch) if !branch.starts_with("origin/") => format!("origin/{branch}"),
                Some(branch) => branch,
                None => "origin/HEAD".to_owned(),
            });
        }
        self.create_worktree_from(thread, project, base);
    }

    /// Like [`Self::create_worktree`], branching from `base` (`None`: the
    /// main checkout's HEAD).
    /// The setup script then runs in a terminal (`workspaces/worktrees.rs`).
    pub(crate) fn create_worktree_from(&mut self, thread: ThreadId, project: Project, base: Option<String>) {
        let branch = self.new_branch_name(thread);
        self.spawn_worktree(thread, project, branch, base, None);
    }

    pub(crate) fn patch_thread(&mut self, id: ThreadId, patch: ThreadPatch) -> CommandResult {
        let Some(was) = self.store.thread(id).cloned() else {
            return Err("That thread no longer exists.".into());
        };
        // A snooze picked from a menu that sat open past its time is
        // reported, not dropped without a word.
        if let Some(Some(until)) = patch.snooze_until
            && until <= now_ms()
        {
            return Err("That time has already passed. Pick a later one.".into());
        }
        if let Some(config) = &patch.config {
            self.check_policy(config)?;
        }
        let mut patch = patch;
        if let Some(config) = &mut patch.config {
            config.access = self.policy.state.cap(config.access);
        }
        let config = patch.config.clone();
        let previous = self.store.thread(id).map(|t| t.config.clone()).unwrap_or_default();
        self.update_thread(id, |t| {
            if let Some(title) = patch.title {
                t.title = title;
            }
            if let Some(config) = patch.config {
                t.config = config;
            }
            if let Some(archived) = patch.archived {
                t.archived = archived;
            }
            if let Some(pinned) = patch.pinned {
                t.pinned = pinned;
            }
            if let Some(unread) = patch.unread {
                t.unread = unread;
                if !unread {
                    t.woke = false;
                }
            }
            if let Some(settled) = patch.settled {
                t.settled_ms = settled.then(now_ms);
                if settled {
                    // Settling ends the thread's active life: unpin, unsnooze.
                    t.pinned = false;
                    t.snoozed_until = None;
                }
            }
            if let Some(snooze) = patch.snooze_until {
                t.snoozed_until = snooze.filter(|until| *until > now_ms());
                t.woke = false;
            }
        });
        // Targets that run on settle go first; the worktree's cleanup then
        // waits for them.
        let settle_runs = patch.settled == Some(true) && was.settled_ms.is_none() && self.after_settle(id);
        // Settling or archiving may let the worktree go (cleanup policies).
        if (patch.settled == Some(true) || patch.archived == Some(true)) && !settle_runs {
            self.worktree_policy_check(id);
        }
        // Side chats are archived and brought back with their thread.
        if let Some(archived) = patch.archived {
            self.archive_side_chats(id, archived);
        }
        if let Some(Some(until)) = patch.snooze_until.filter(|u| *u != Some(SNOOZE_INDEFINITELY)) {
            let wait = Duration::from_millis(until.saturating_sub(now_ms()));
            let tx = self.internal_tx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                let _ = tx.send(Internal::SnoozeEnded { thread: id, until });
            });
        }
        if let Some(config) = config {
            // Another instance ends the session and hands the conversation
            // off; the same one applies the change live.
            self.apply_config_change(id, &previous, &config);
            self.restrict_side_chats(id, &config);
            self.emit(Event::DefaultsChanged(Box::new(config)));
        }
        Ok(Reply::Done)
    }

    pub(crate) fn delete_thread(&mut self, id: ThreadId) -> CommandResult {
        self.delete_thread_with(id, super::workspaces::worktrees::WorktreeFate::Policy)
    }

    pub(crate) fn delete_thread_with(&mut self, id: ThreadId, worktree: super::workspaces::worktrees::WorktreeFate) -> CommandResult {
        // Its side chats go with it; they share its folder, which they
        // never decide the fate of.
        for side in self.side_chats(id) {
            self.delete_thread_with(side, super::workspaces::worktrees::WorktreeFate::Keep)?;
        }
        // Automations that continue it would only skip from now on.
        let continuing: Vec<AutomationId> = self
            .store
            .automations()
            .iter()
            .filter(|a| a.spec.target.thread() == Some(id))
            .map(|a| a.id)
            .collect();
        for automation in continuing {
            let _ = self.automation_command(AutomationCommand::Delete { id: automation });
        }
        // Its terminals go with it (they outlive its views, not the thread).
        self.host_thread_deleted(id);
        if let Some(thread) = self.store.thread(id).cloned() {
            self.dispose_worktree(&thread, worktree);
        }
        if let Some(repo) = self.store.thread(id).and_then(|t| self.repo_of(t)) {
            let git = self.git.clone();
            tokio::spawn(async move {
                if let Err(err) = git.delete_thread(&repo, id).await {
                    log::debug!("checkpoint cleanup for {id}: {err}");
                }
            });
        }
        if let Some(mut runtime) = self.runtimes.remove(&id)
            && let Some(session) = runtime.session.take()
        {
            session.send(SessionInput::Shutdown);
        }
        self.open.remove(&id);
        self.unwatch_workspace(id);
        self.thread_removed(id);
        self.lifecycle_thread_removed(id);
        self.dirty.retain(|(t, _)| *t != id);
        self.emit(Event::ThreadRemoved(id));
        if let Err(err) = self.store.collect_garbage() {
            log::warn!("blob cleanup failed: {err}");
        }
        Ok(Reply::Done)
    }

    pub(crate) fn fork_thread(&mut self, id: ThreadId, at: ItemId) -> CommandResult {
        let source = self.store.thread(id).cloned().ok_or("That thread no longer exists.")?;
        let items: Vec<Item> = {
            let timeline = self.store.load_timeline(id).map_err(|e| e.to_string())?;
            let end = timeline.items().iter().position(|i| i.id == at).ok_or("That message no longer exists.")?;
            timeline.items()[..=end].to_vec()
        };
        let cursor = items.iter().rev().find_map(|i| match &i.body {
            ItemBody::TurnEnd(summary) => summary.provider_cursor.clone(),
            _ => None,
        });
        let now = now_ms();
        let fork = Thread {
            id: ThreadId::new(),
            project: source.project,
            title: format!("{} (fork)", display_title(&source)),
            config: source.config.clone(),
            workspace: Workspace { port_base: self.new_port_block(source.project), ..Default::default() },
            created_ms: now,
            updated_ms: now,
            parent: Some(id),
            turns: items.iter().map(|i| i.turn).max().unwrap_or(0),
            ..Default::default()
        };
        let (fork_id, fork_title, fork_turn) = (fork.id, fork.title.clone(), fork.turns);
        self.emit(Event::ThreadUpserted(Box::new(fork)));
        for item in items {
            let item = Item { id: ItemId::new(), ..item };
            self.put_item(fork_id, item);
        }
        // Each side says where the other went: the fork where its copy
        // ends, the source where it stands now.
        let from = Lifecycle::ForkedFrom { thread: id, title: display_title(&source).to_owned() };
        self.put_item(fork_id, Item { id: ItemId::new(), turn: fork_turn, status: ItemStatus::Done, body: ItemBody::Lifecycle(from) });
        self.lifecycle(id, Lifecycle::ForkedInto { thread: fork_id, title: fork_title });
        // The fork's first turn resumes the source's provider history at the
        // fork point, in a new provider session.
        self.runtimes.entry(fork_id).or_default().resume_at = cursor;
        if let Some(session) = source.session {
            self.update_thread(fork_id, |t| t.session = Some(session));
        }
        Ok(Reply::Thread(fork_id))
    }

    pub(crate) fn open_thread(&mut self, id: ThreadId) -> CommandResult {
        let (items, mark) = self.open_timeline(id, |timeline| timeline.items().to_vec())?;
        Ok(Reply::Timeline { items, mark })
    }

    /// Opens a thread with only its newest page of turns; the reader pages
    /// earlier ones in with [`Command::ReadEarlier`] as they scroll up.
    pub(crate) fn open_thread_tail(&mut self, id: ThreadId) -> CommandResult {
        let (page, mark) =
            self.open_timeline(id, |timeline| timeline.page(None, Reach::Page, PagePolicy::DEFAULT))?;
        Ok(Reply::TimelinePage(TimelinePage { items: page.items, mark, first_turn: page.first_turn, earlier: page.earlier }))
    }

    /// Marks `id` open (deltas stream to it, its workspace is watched, it
    /// is read) and returns what `read` takes from its timeline, with the
    /// mark that orders it against the stream.
    fn open_timeline<T>(&mut self, id: ThreadId, read: impl FnOnce(&Timeline) -> T) -> Result<(T, u64), String> {
        if self.store.thread(id).is_none() {
            return Err("That thread no longer exists.".into());
        }
        self.open.insert(id);
        self.watch_workspace(id);
        let read = read(self.store.load_timeline(id).map_err(|e| e.to_string())?);
        // Everything emitted before this mark is in what was read.
        let mark = next_raw_id();
        self.emit(Event::TimelineMark { thread: id, mark });
        self.update_thread(id, |t| t.unread = false);
        Ok((read, mark))
    }

    /// Earlier turns of a thread, before turn `before`. Like
    /// [`Command::ReadTimeline`] it has no side effects: a timeline nobody
    /// shows is unloaded again right away.
    pub(crate) fn read_earlier(&mut self, id: ThreadId, before: u32, reach: Reach) -> CommandResult {
        if self.store.thread(id).is_none() {
            return Err("That thread no longer exists.".into());
        }
        let was_loaded = self.store.timeline(id).is_some();
        let page = self
            .store
            .load_timeline(id)
            .map_err(|e| e.to_string())?
            .page(Some(before), reach, PagePolicy::DEFAULT);
        let mark = next_raw_id();
        self.emit(Event::TimelineMark { thread: id, mark });
        let busy = self.runtimes.get(&id).is_some_and(|r| r.turn.is_some());
        if !was_loaded && !busy && !self.open.contains(&id) {
            self.unload_timeline(id);
        }
        Ok(Reply::TimelinePage(TimelinePage { items: page.items, mark, first_turn: page.first_turn, earlier: page.earlier }))
    }

    pub(crate) fn flush_thread(&mut self, id: ThreadId) {
        let dirty: Vec<ItemId> = self.dirty.iter().filter(|(t, _)| *t == id).map(|(_, i)| *i).collect();
        for item in dirty {
            if let Some(item) = self.item(id, item) {
                self.put_item(id, item);
            }
        }
    }

    // ── Turns ────────────────────────────────────────────────────────────

    pub(crate) fn send(&mut self, thread_id: ThreadId, text: String, attachments: Vec<Attachment>, steer: bool) -> CommandResult {
        let thread = self.store.thread(thread_id).cloned().ok_or("That thread no longer exists.")?;
        if text.trim().is_empty() && attachments.is_empty() {
            return Err("Write a message first.".into());
        }
        validate_message(&text, &attachments)?;
        self.plugin_prompt_gate(thread_id, &text)?;
        if thread.archived {
            return Err("This thread is archived. Unarchive it to continue.".into());
        }
        if let Some(result) = self.intercept_side(thread_id, &text, &attachments) {
            return result;
        }
        if let Some(result) = self.intercept_clear(thread_id, &text, &attachments) {
            return result;
        }
        if thread.side {
            self.catch_up_side_chat(thread_id);
        }
        self.store.load_timeline(thread_id).map_err(|e| e.to_string())?;
        let in_turn = self.runtimes.get(&thread_id).is_some_and(|r| r.turn.is_some());
        // A folder that is gone for good waits for the user to say where
        // to work (`engine/relocate.rs`).
        let missing = !in_turn && self.pause_if_folder_missing(&thread);
        // A worktree folder that went away is made again first.
        let restoring = !in_turn && !missing && self.restore_worktree_if_missing(&thread);
        // Between a turn's end and its snapshot nothing can be steered; new
        // messages queue behind the snapshot instead.
        let busy = in_turn
            || missing
            || restoring
            || self.runtimes.get(&thread_id).is_some_and(|r| r.checkpointing)
            || thread.status == ThreadStatus::Starting;
        let rate_limited = matches!(thread.status, ThreadStatus::RateLimited { .. });
        // The agent's own commands wait for the turn to end instead of
        // steering it (`engine/queue.rs`).
        let steer = steer && !self.opens_with_agent_command(&thread.config, &text);
        let item_id = ItemId::new();
        let current_turn = thread.turns;
        let steering = in_turn && steer;
        let item = Item {
            id: item_id,
            turn: if steering { current_turn } else { current_turn + 1 },
            status: if (busy && !steer) || rate_limited { ItemStatus::Queued } else { ItemStatus::Done },
            body: ItemBody::User(UserMessage { text: text.clone(), attachments: attachments.clone(), steer: steering }),
        };
        self.put_item(thread_id, item);
        if thread.title.is_empty() {
            let title = title_for(&text, &attachments);
            self.note_seeded_title(thread_id, title.clone());
            self.update_thread(thread_id, |t| t.title = title);
        }
        // Writing to a settled or snoozed thread brings it back.
        self.update_thread(thread_id, |t| {
            t.settled_ms = None;
            t.snoozed_until = None;
            t.woke = false;
        });
        if steering {
            let prompt = self.prompt_input(thread_id, item_id, text, &attachments, true);
            if let Some(session) = self.runtimes.get(&thread_id).and_then(|r| r.session.as_ref()) {
                session.send(prompt);
            }
        } else if busy || rate_limited {
            self.runtimes.entry(thread_id).or_default().queue.push_back(item_id);
            self.update_thread(thread_id, |t| t.queued += 1);
        } else {
            self.start_turn(thread_id, item_id)?;
        }
        Ok(Reply::Done)
    }

    pub(crate) fn prompt_input(
        &self,
        _thread: ThreadId,
        item: ItemId,
        text: String,
        attachments: &[Attachment],
        steer: bool,
    ) -> SessionInput {
        let attachments = attachments
            .iter()
            .map(|a| PromptAttachment { attachment: a.clone(), path: self.store.blob_path(&a.hash) })
            .collect();
        SessionInput::Prompt { uuid: prompt_uuid(item), text, attachments, steer }
    }

    pub(crate) fn workspace_dir(&self, thread: &Thread) -> PathBuf {
        if let Some(worktree) = &thread.workspace.worktree {
            return PathBuf::from(worktree);
        }
        if let Some(project) = thread.project.and_then(|p| self.store.project(p)) {
            return PathBuf::from(&project.path);
        }
        let dir = self.store.dir().join("scratch").join(thread.id.to_string());
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    pub(crate) fn ensure_session(&mut self, thread_id: ThreadId) -> Result<(), String> {
        if self.runtimes.get(&thread_id).is_some_and(|r| r.session.is_some()) {
            return Ok(());
        }
        self.ensure_ports(thread_id);
        let thread = self.store.thread(thread_id).cloned().ok_or("That thread no longer exists.")?;
        let cwd = self.workspace_dir(&thread);
        let launch = self.launch_of(&self.instance_of(&thread.config));
        // The model as the agent lists it, never above the managed
        // policy's ceiling.
        let config = self.session_config(&thread.config);
        let (binary, mut args, mut env) = (launch.binary, launch.args, launch.env);
        // An imported Claude Code session is forked, never written to.
        if self.forks_imported_session(&thread) {
            args.push("--fork-session".into());
        }
        if let Some(port) = thread.workspace.port_base {
            env.extend(self.port_env(thread.project, port));
        }
        // Lets `orbit` and `orbit mcp` inside the agent find this engine and
        // know which thread they act for (never the access token).
        env.push(("ORBIT_THREAD".to_owned(), thread_id.to_string()));
        env.push(("ORBIT_DATA".to_owned(), self.store.dir().display().to_string()));
        let guard = self.guard().clone();
        // A team member's Orbit tools, and the user's servers for every
        // session (the project's overrides applied), for this session only.
        let mut mcp = self.team_session(&thread);
        let (user_mcp, disabled_skills) = self.agent_session_tools(&thread);
        // The team's own `orbit` server keeps its name.
        let team = !mcp.is_empty();
        mcp.extend(user_mcp.into_iter().filter(|s| !(team && s.name == "orbit")));
        self.write_session_mcp(&thread, &mut mcp, &mut env);
        let tool_policy = self.plugin_tool_policy(thread_id, &cwd);
        let runtime = self.runtimes.entry(thread_id).or_default();
        let spec = SessionSpec {
            thread: thread_id,
            cwd,
            config,
            resume: thread.session.clone(),
            resume_at: runtime.resume_at.take(),
            binary,
            args,
            env,
            extra_dirs: vec![self.store.dir().join("blobs")],
            guard,
            mcp,
            tool_policy,
            models: self.custom_model_infos(&thread.config),
            disabled_skills,
        };
        let session = (self.launcher)(thread.config.provider, spec, self.agent_tx.clone());
        self.runtimes.get_mut(&thread_id).unwrap().session = Some(session);
        Ok(())
    }

    pub(crate) fn start_turn(&mut self, thread_id: ThreadId, user_item: ItemId) -> Result<(), String> {
        self.lower_to_policy(thread_id);
        let thread = self.store.thread(thread_id).cloned().ok_or("That thread no longer exists.")?;
        // A fresh session (`/clear`) is used from here on: no taking it back.
        if self.runtimes.get_mut(&thread_id).and_then(|r| r.cleared.take()).is_some() {
            self.publish_live(thread_id);
        }
        // An agent switched off for the project starts no new turn.
        self.agent_turn_allowed(&thread)?;
        let number = thread.turns + 1;
        let Some(mut item) = self.item(thread_id, user_item) else {
            return Err("That message no longer exists.".into());
        };
        let ItemBody::User(message) = &item.body else {
            return Err("Only messages can start a turn.".into());
        };
        let (text, attachments) = (message.text.clone(), message.attachments.clone());
        if item.status != ItemStatus::Done || item.turn != number {
            item.status = ItemStatus::Done;
            item.turn = number;
            self.put_item(thread_id, item);
        }
        self.ensure_session(thread_id)?;
        self.imported_handoff(thread_id);
        let mut prompt = self.prompt_input(thread_id, user_item, text, &attachments, false);
        self.attach_handoff(thread_id, &mut prompt);
        let base = self.last_checkpoint(thread_id);
        let repo = self.repo_of(&thread);
        let runtime = self.runtimes.get_mut(&thread_id).unwrap();
        let mut turn = ActiveTurn::new(number);
        turn.base = base.clone();
        runtime.turn = Some(turn);
        let delivered = if base.is_none() && let Some(repo) = repo {
            // First turn in a repository: snapshot the starting point before
            // the agent can touch anything, then send.
            runtime.held_prompt = Some(prompt);
            let (git, tx) = (self.git.clone(), self.internal_tx.clone());
            tokio::spawn(async move {
                // A checkpoint (not a bare snapshot) is pinned by a ref, so
                // `git gc` can never take it.
                let tree = match git.checkpoint(&repo, thread_id).await {
                    Ok(cp) => Some(cp.tree.as_str().to_owned()),
                    Err(err) => {
                        log::debug!("no baseline for {thread_id}: {err}");
                        None
                    }
                };
                let _ = tx.send(Internal::BaselineReady { thread: thread_id, tree });
            });
            true
        } else {
            runtime.session.as_ref().is_some_and(|s| s.send(prompt))
        };
        self.update_thread(thread_id, |t| {
            t.turns = number;
            t.status = ThreadStatus::Running;
        });
        if !delivered {
            self.finish_turn(
                thread_id,
                TurnOutcome::Failed { message: "The agent stopped before it received the message.".into() },
                Usage::default(),
                0,
            );
        }
        Ok(())
    }

    pub(crate) fn start_next_queued(&mut self, thread_id: ThreadId) {
        if self.runtimes.get(&thread_id).is_some_and(|r| r.checkpointing) {
            return; // resumed when the snapshot lands
        }
        // A turn already runs (a failover resent the limited one), or the
        // thread waits for its usage limit: the queue keeps until then.
        let limited = matches!(self.store.thread(thread_id).map(|t| &t.status), Some(ThreadStatus::RateLimited { .. }));
        // A worktree being made (or set up) holds the queue until it's ready.
        let starting = self.store.thread(thread_id).is_some_and(|t| t.status == ThreadStatus::Starting);
        // A Stop or a restart holds it until the user resumes it.
        // A folder that is gone holds it until the user says where to work.
        let held = self.runtimes.get(&thread_id).is_some_and(|r| r.queue_held || r.missing.is_some());
        if limited || starting || held || self.runtimes.get(&thread_id).is_some_and(|r| r.turn.is_some()) {
            return;
        }
        let Some(next) = self.runtimes.get_mut(&thread_id).and_then(|r| r.queue.pop_front()) else { return };
        self.update_thread(thread_id, |t| t.queued = t.queued.saturating_sub(1));
        if let Err(err) = self.start_turn(thread_id, next) {
            self.notice(thread_id, NoticeLevel::Error, err);
        }
    }

    pub(crate) fn edit_queued(&mut self, thread: ThreadId, item_id: ItemId, text: String) -> CommandResult {
        // A held queue waits on an idle thread whose timeline may be unloaded.
        self.store.load_timeline(thread).map_err(|e| e.to_string())?;
        let item = self.item(thread, item_id).ok_or("That message no longer exists.")?;
        if item.status != ItemStatus::Queued {
            return Err("That message was already sent.".into());
        }
        if text.trim().is_empty() {
            if let Some(runtime) = self.runtimes.get_mut(&thread) {
                runtime.queue.retain(|id| *id != item_id);
            }
            self.update_thread(thread, |t| t.queued = t.queued.saturating_sub(1));
            self.emit(Event::ItemRemoved { thread, item: item_id });
            self.release_empty_hold(thread);
        } else if let ItemBody::User(mut message) = item.body {
            message.text = text;
            self.put_item(thread, Item { body: ItemBody::User(message), ..item });
        }
        self.release_idle_timeline(thread);
        Ok(Reply::Done)
    }

    pub(crate) fn edit_and_resend(
        &mut self,
        thread_id: ThreadId,
        item_id: ItemId,
        text: String,
        attachments: Vec<Attachment>,
    ) -> CommandResult {
        if self.runtimes.get(&thread_id).is_some_and(|r| r.turn.is_some()) {
            return Err("Stop the current turn before editing an earlier message.".into());
        }
        // Everything `send` would refuse is refused before anything is
        // removed: a refused edit leaves the thread as it was.
        let thread = self.store.thread(thread_id).cloned().ok_or("That thread no longer exists.")?;
        if thread.archived {
            return Err("This thread is archived. Unarchive it to continue.".into());
        }
        if text.trim().is_empty() && attachments.is_empty() {
            return Err("Write a message first.".into());
        }
        validate_message(&text, &attachments)?;
        self.plugin_prompt_gate(thread_id, &text)?;
        let (target_turn, removed, cursor) = {
            let timeline = self.store.load_timeline(thread_id).map_err(|e| e.to_string())?;
            let ix = timeline.items().iter().position(|i| i.id == item_id).ok_or("That message no longer exists.")?;
            let target = &timeline.items()[ix];
            if !matches!(target.body, ItemBody::User(_)) {
                return Err("Only your own messages can be edited.".into());
            }
            let turn = target.turn;
            let removed: Vec<ItemId> = timeline.items()[ix..].iter().map(|i| i.id).collect();
            let cursor = timeline.items()[..ix].iter().rev().find_map(|i| match &i.body {
                ItemBody::TurnEnd(summary) => summary.provider_cursor.clone(),
                _ => None,
            });
            (turn, removed, cursor)
        };
        for id in removed {
            self.emit(Event::ItemRemoved { thread: thread_id, item: id });
        }
        // Restart the provider session at the cursor before the edited turn so
        // its own history forgets the replaced turns too.
        let runtime = self.runtimes.entry(thread_id).or_default();
        if let Some(session) = runtime.session.take() {
            session.send(SessionInput::Shutdown);
        }
        runtime.resume_at = cursor.clone();
        let fresh = cursor.is_none();
        self.update_thread(thread_id, |t| {
            t.turns = target_turn.saturating_sub(1);
            if fresh {
                t.session = None;
            }
        });
        self.send(thread_id, text, attachments, false)
    }

    pub(crate) fn interrupt(&mut self, thread: ThreadId) -> CommandResult {
        let Some(runtime) = self.runtimes.get_mut(&thread) else { return Ok(Reply::Done) };
        let Some(turn) = runtime.turn.as_mut() else { return Ok(Reply::Done) };
        turn.interrupted = true;
        // Stopped while the first snapshot was still being taken: the
        // prompt never left, so the turn simply ends.
        if runtime.held_prompt.take().is_some() {
            self.finish_turn(thread, TurnOutcome::Interrupted, Usage::default(), 0);
            return Ok(Reply::Done);
        }
        if let Some(session) = runtime.session.as_ref()
            && session.send(SessionInput::Interrupt)
        {
            return Ok(Reply::Done);
        }
        self.finish_turn(thread, TurnOutcome::Interrupted, Usage::default(), 0);
        Ok(Reply::Done)
    }

    /// Asks the agent to stop one running subagent or background command;
    /// its call ends as stopped when the agent says it did.
    pub(crate) fn stop_task(&mut self, thread: ThreadId, item: ItemId) -> CommandResult {
        let provider = self.store.thread(thread).map(|t| t.config.provider).ok_or("That thread no longer exists.")?;
        if !provider.stops_tasks() {
            return Err("This agent can’t stop one task on its own. Stop the turn instead.".into());
        }
        let gone = "That task already finished.";
        let runtime = self.runtimes.get(&thread).ok_or(gone)?;
        let call_id = runtime
            .background
            .iter()
            .chain(runtime.turn.iter().flat_map(|t| t.tools.iter()))
            .find(|(_, id)| **id == item)
            .map(|(call, _)| call.clone())
            .ok_or(gone)?;
        match runtime.session.as_ref() {
            Some(session) if session.send(SessionInput::StopTask { call_id }) => Ok(Reply::Done),
            _ => Err(gone.into()),
        }
    }

    pub(crate) fn resolve(&mut self, thread: ThreadId, request: RequestId, decision: Decision) -> CommandResult {
        let pending = self
            .store
            .thread(thread)
            .and_then(|t| t.pending.iter().find(|p| p.request.id == request).cloned())
            .ok_or("That request was already answered.")?;
        if Self::is_tool_request(&pending.request) {
            return self.resolve_tool_request(thread, pending, decision);
        }
        // The timeline keeps the answer as given; the session gets the
        // files' paths spelled out.
        let logged = decision.clone();
        let decision = self.session_decision(decision);
        // A provider reads a choice it doesn't know as its own default (Claude
        // Code allows), so only the request's own choices are passed on.
        if let Decision::Choose { id } = &decision
            && pending.request.choice(id).is_none()
        {
            return Err("That answer isn’t one the agent offered.".into());
        }
        // Claude Code keeps a rule past the session only as it suggested it
        // (one of its own choices); Orbit never writes its settings files.
        // Without such a choice, "Always allow" is an allow for the session,
        // and the timeline says so.
        let claude = self.store.thread(thread).is_some_and(|t| t.config.provider == ProviderKind::Claude);
        let decision = match decision {
            Decision::AllowAlways if claude && !pending.request.choices.iter().any(|c| c.kind == ChoiceKind::AllowAlways) => {
                log::info!("{thread}: Always allow for Claude Code without its suggestion; allowed for this session");
                Decision::AllowForSession
            }
            d => d,
        };
        let provider_ref = pending.request.provider_ref.clone();
        let delivered = self
            .runtimes
            .get(&thread)
            .and_then(|r| r.session.as_ref())
            .is_some_and(|s| s.send(SessionInput::Resolve { provider_ref, decision: decision.clone() }));
        if !delivered {
            return Err("The agent is no longer running, so it can’t receive your answer.".into());
        }
        self.settle_request(thread, request, if matches!(logged, Decision::AnswerWith { .. }) { logged } else { decision });
        Ok(Reply::Done)
    }

    pub(crate) fn settle_request(&mut self, thread: ThreadId, request: RequestId, decision: Decision) {
        let Some(pending) =
            self.store.thread(thread).and_then(|t| t.pending.iter().find(|p| p.request.id == request).cloned())
        else {
            return;
        };
        if let Some(mut item) = self.item(thread, pending.item)
            && let ItemBody::Request(req) = &mut item.body
        {
            // Never a secret's value or a pairing code.
            req.resolution = Some(decision.for_log());
            item.status = ItemStatus::Done;
            self.put_item(thread, item);
        }
        self.forget_request_origin(thread, request);
        let busy = self.runtimes.get(&thread).is_some_and(|r| r.turn.is_some());
        self.update_thread(thread, |t| {
            t.pending.retain(|p| p.request.id != request);
            if t.pending.is_empty() && t.status == ThreadStatus::Waiting {
                t.status = if busy { ThreadStatus::Running } else { ThreadStatus::Idle };
            }
        });
    }

    /// Ends a snooze and marks the thread as woken, if it was snoozed.
    pub(crate) fn wake(&mut self, thread: ThreadId) {
        self.update_thread(thread, |t| {
            if t.snoozed_until.take().is_some() {
                t.woke = true;
            }
        });
    }

    pub(crate) fn notice(&mut self, thread: ThreadId, level: NoticeLevel, text: String) {
        self.notice_id(thread, level, text);
    }

    /// [`Self::notice`], returning the notice's id when it was posted.
    pub(crate) fn notice_id(&mut self, thread: ThreadId, level: NoticeLevel, text: String) -> Option<ItemId> {
        if self.store.load_timeline(thread).is_err() {
            return None;
        }
        let turn = self.store.thread(thread).map(|t| t.turns).unwrap_or(0);
        self.telemetry_notice(thread, turn, level, &text);
        let id = ItemId::new();
        self.put_item(thread, Item { id, turn, status: ItemStatus::Done, body: ItemBody::Notice { level, text } });
        Some(id)
    }

    /// A divider in `thread`'s timeline at its current turn.
    pub(crate) fn lifecycle(&mut self, thread: ThreadId, lifecycle: Lifecycle) {
        self.lifecycle_id(thread, lifecycle);
    }

    /// [`Self::lifecycle`], returning the divider's id when it was put.
    pub(crate) fn lifecycle_id(&mut self, thread: ThreadId, lifecycle: Lifecycle) -> Option<ItemId> {
        if self.store.load_timeline(thread).is_err() {
            return None;
        }
        let turn = self.store.thread(thread).map(|t| t.turns).unwrap_or(0);
        let id = ItemId::new();
        self.put_item(thread, Item { id, turn, status: ItemStatus::Done, body: ItemBody::Lifecycle(lifecycle) });
        Some(id)
    }

    pub(crate) fn finish_turn(&mut self, thread_id: ThreadId, outcome: TurnOutcome, usage: Usage, duration_ms: u64) {
        if self.runtimes.get(&thread_id).is_some_and(|r| r.turn.is_some()) {
            self.status_close_requests(thread_id);
        }
        let Some(runtime) = self.runtimes.get_mut(&thread_id) else { return };
        let Some(turn) = runtime.turn.take() else { return };
        // Settle everything still streaming in this turn.
        let open_items: Vec<ItemId> = turn.blocks.values().chain(turn.tools.values()).copied().collect();
        let interrupted = turn.interrupted || outcome == TurnOutcome::Interrupted;
        for id in open_items {
            if let Some(mut item) = self.item(thread_id, id)
                && item.status == ItemStatus::Streaming
            {
                item.status = if interrupted { ItemStatus::Cancelled } else { ItemStatus::Done };
                self.put_item(thread_id, item);
            }
        }
        let mut total = turn.usage;
        if usage != Usage::default() {
            total = usage;
        }
        let duration = if duration_ms > 0 { duration_ms } else { turn.started.elapsed().as_millis() as u64 };
        let summary = TurnSummary {
            usage: total,
            provider_cursor: turn.cursor.clone(),
            duration_ms: duration,
            checkpoint: None,
            base_checkpoint: turn.base.clone(),
            files: turn.files.clone(),
            interrupted,
        };
        if let Some(t) = self.store.thread(thread_id).cloned() {
            let error = match &outcome {
                _ if interrupted => Some("interrupted".to_owned()),
                TurnOutcome::Completed | TurnOutcome::Interrupted => None,
                TurnOutcome::Failed { message } => Some(message.clone()),
                TurnOutcome::RateLimited { .. } => Some("usage limit reached".to_owned()),
            };
            let ended_ms = now_ms();
            let record = crate::telemetry::TurnRecord {
                thread: thread_id,
                turn: turn.number,
                provider: t.config.provider,
                instance: self.instance_of(&t.config).id,
                model: t.config.model.clone(),
                started_ms: ended_ms.saturating_sub(duration),
                ended_ms,
                usage: total,
                error,
            };
            self.telemetry_turn(record);
            // Claude Code: compact the idle thread before its cache expires.
            let completed = matches!(outcome, TurnOutcome::Completed) && !interrupted;
            self.agent_turn_ended(thread_id, turn.number, completed, total.context_tokens, ended_ms);
        }
        let end_item = ItemId::new();
        self.put_item(
            thread_id,
            Item { id: end_item, turn: turn.number, status: ItemStatus::Done, body: ItemBody::TurnEnd(summary) },
        );
        // Snapshot what the turn left behind; its diff replaces the
        // tool-reported file list with what actually changed on disk.
        if let Some(repo) = self.store.thread(thread_id).and_then(|t| self.repo_of(t)) {
            if let Some(runtime) = self.runtimes.get_mut(&thread_id) {
                runtime.checkpointing = true;
            }
            let (git, tx, base, number) = (self.git.clone(), self.internal_tx.clone(), turn.base.clone(), turn.number);
            tokio::spawn(async move {
                let (tree, files) = match git.checkpoint(&repo, thread_id).await.map(|cp| cp.tree) {
                    Ok(tree) => {
                        let files = match &base {
                            Some(base) => git.turn_changes(&repo, thread_id, number, &TreeId::new(base.clone()), &tree).await.ok(),
                            None => None,
                        };
                        (Some(tree.as_str().to_owned()), files)
                    }
                    Err(err) => {
                        log::debug!("no checkpoint for {thread_id}: {err}");
                        (None, None)
                    }
                };
                let _ = tx.send(Internal::Checkpointed { thread: thread_id, item: end_item, tree, files });
            });
        }
        let status = match &outcome {
            TurnOutcome::Completed | TurnOutcome::Interrupted => ThreadStatus::Idle,
            TurnOutcome::Failed { message } => ThreadStatus::Failed { message: message.clone() },
            TurnOutcome::RateLimited { resets_ms } => ThreadStatus::RateLimited { resets_ms: *resets_ms },
        };
        if let TurnOutcome::Failed { message } = &outcome {
            self.notice(thread_id, NoticeLevel::Error, message.clone());
            self.wake(thread_id);
        }
        let open = self.open.contains(&thread_id);
        self.update_thread(thread_id, |t| {
            t.usage.add_turn(&total);
            t.status = status;
            t.unread = !open;
            t.pending.clear();
        });
        self.usage_record_turn(thread_id, &total);
        match outcome {
            TurnOutcome::RateLimited { resets_ms } => {
                self.schedule_quota_reset(thread_id, resets_ms);
                self.usage_on_limit(thread_id);
            }
            TurnOutcome::Completed | TurnOutcome::Interrupted => self.start_next_queued(thread_id),
            TurnOutcome::Failed { .. } => {}
        }
        if !self.open.contains(&thread_id) && self.runtimes.get(&thread_id).is_none_or(|r| r.turn.is_none()) {
            self.flush_thread(thread_id);
            self.unload_timeline(thread_id);
        }
    }

    pub(crate) fn schedule_quota_reset(&self, thread: ThreadId, resets_ms: u64) {
        if resets_ms == 0 {
            return;
        }
        let wait = Duration::from_millis(resets_ms.saturating_sub(now_ms()) + 5_000);
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let _ = tx.send(Internal::QuotaReset(thread));
        });
    }

    // ── Agent events ─────────────────────────────────────────────────────

    /// Reads the clock once for a burst of agent events: streaming calls
    /// [`Self::handle_agent`] per token, and liveness only needs the tick's
    /// half-second precision, not two clock reads per token.
    pub fn begin_burst(&mut self) {
        self.burst_clock = Some((Instant::now(), now_ms()));
    }

    pub fn end_burst(&mut self) {
        self.burst_clock = None;
    }

    /// Now, as read for the current burst of agent events (or now).
    pub(crate) fn clock(&self) -> (Instant, u64) {
        self.burst_clock.unwrap_or_else(|| (Instant::now(), now_ms()))
    }

    pub fn handle_agent(&mut self, thread_id: ThreadId, event: AgentEvent) {
        if self.store.thread(thread_id).is_none() {
            return; // deleted while the session was still reporting
        }
        if self.store.load_timeline(thread_id).is_err() {
            return;
        }
        let (now, _) = self.clock();
        if let Some(runtime) = self.runtimes.get_mut(&thread_id) {
            runtime.last_active = Some(now);
        }
        self.status_on_agent(thread_id, &event);
        self.plugins_on_agent(thread_id, &event);
        match event {
            AgentEvent::Ready { session_id, .. } => {
                self.imported_session_ready(thread_id, &session_id);
                self.update_thread(thread_id, |t| t.session = Some(session_id));
            }
            AgentEvent::Catalog(info) => {
                let info = self.tag_with_instance(thread_id, info);
                self.set_provider(info)
            }
            AgentEvent::TurnStarted { .. } => {
                let thread = self.store.thread(thread_id).cloned().unwrap();
                let runtime = self.runtimes.entry(thread_id).or_default();
                if runtime.turn.is_none() {
                    // The agent started a turn on its own (background work
                    // finished), or one the adapter queued (a steer the
                    // runtime could not take mid-turn): track it like any
                    // other turn.
                    runtime.turn = Some(ActiveTurn::new(thread.turns + 1));
                    self.update_thread(thread_id, |t| {
                        t.turns += 1;
                        t.status = ThreadStatus::Running;
                    });
                }
            }
            AgentEvent::PromptAccepted { .. } => {}
            AgentEvent::Delta { block, kind: BlockKind::ToolInput, text } => {
                // `block` is the tool call id; the call's card already exists.
                if let Some(id) = self.tool_item(thread_id, &block) {
                    self.stream_into(thread_id, id, Delta::ToolInput(text));
                }
            }
            AgentEvent::BlockDone { kind: BlockKind::ToolInput, .. } => {
                // The adapter re-sends ToolStarted with the complete input.
            }
            AgentEvent::Delta { block, kind, text } => {
                let id = self.ensure_block(thread_id, &block, kind);
                if let Some(id) = id {
                    let delta = match kind {
                        BlockKind::Reasoning => Delta::Reasoning(text),
                        _ => Delta::Text(text),
                    };
                    self.stream_into(thread_id, id, delta);
                }
            }
            AgentEvent::BlockDone { block, kind, text } => {
                if let Some(id) = self.ensure_block(thread_id, &block, kind)
                    && let Some(mut item) = self.item(thread_id, id)
                {
                    item.body = match kind {
                        BlockKind::Reasoning => ItemBody::Reasoning { text },
                        _ => ItemBody::Assistant { text },
                    };
                    item.status = ItemStatus::Done;
                    self.put_item(thread_id, item);
                }
            }
            AgentEvent::ToolStarted(call) => {
                let Some(turn) = self.active_turn_number(thread_id) else { return };
                let call_id = call.call_id.clone();
                let existing = self.runtimes.get(&thread_id).and_then(|r| r.turn.as_ref()?.tools.get(&call_id).copied());
                let id = match existing {
                    Some(id) => id,
                    None => ItemId::new(),
                };
                self.put_item(thread_id, Item { id, turn, status: ItemStatus::Streaming, body: ItemBody::Tool(call) });
                if let Some(t) = self.runtimes.get_mut(&thread_id).and_then(|r| r.turn.as_mut()) {
                    t.tools.insert(call_id, id);
                }
            }
            AgentEvent::ToolOutput { call_id, text } => {
                if let Some(id) = self.tool_item(thread_id, &call_id) {
                    self.stream_into(thread_id, id, Delta::ToolOutput(text));
                }
            }
            AgentEvent::ToolFinished { call_id, output, is_error, exit_code, files } => {
                let Some(id) = self.tool_item(thread_id, &call_id) else { return };
                let Some(mut item) = self.item(thread_id, id) else { return };
                if let ItemBody::Tool(call) = &mut item.body {
                    if output.len() > INLINE_OUTPUT {
                        call.output_blob = self
                            .store
                            .put_blob(format!("{call_id}.txt"), "text/plain".into(), output.as_bytes())
                            .ok()
                            .map(|a| a.hash);
                        call.output = output_tail(&output, INLINE_OUTPUT).to_owned();
                    } else if !output.is_empty() {
                        call.output = output;
                    }
                    call.exit_code = exit_code;
                    if !files.is_empty() {
                        call.files = files.clone();
                    }
                }
                item.status = if is_error { ItemStatus::Failed } else { ItemStatus::Done };
                let call = match &item.body {
                    ItemBody::Tool(call) if !is_error => Some(call.clone()),
                    _ => None,
                };
                self.put_item(thread_id, item);
                if let Some(call) = call {
                    self.link_from_tool(thread_id, &call);
                }
                if self.runtimes.get_mut(&thread_id).is_some_and(|r| r.background.remove(&call_id).is_some()) {
                    self.publish_live(thread_id);
                }
                if let Some(turn) = self.runtimes.get_mut(&thread_id).and_then(|r| r.turn.as_mut()) {
                    for file in files {
                        merge_file_change(&mut turn.files, file);
                    }
                }
            }
            AgentEvent::ToolBackgrounded { call_id } => {
                // Move the call out of its turn, so the turn's end doesn't
                // settle it, while it stays findable for its result.
                let Some(runtime) = self.runtimes.get_mut(&thread_id) else { return };
                let Some(id) = runtime.turn.as_mut().and_then(|t| t.tools.remove(&call_id)) else { return };
                runtime.background.insert(call_id, id);
                self.publish_live(thread_id);
            }
            AgentEvent::ToolStopped { call_id } => {
                let Some(id) = self.runtimes.get_mut(&thread_id).and_then(|r| r.background.remove(&call_id)) else {
                    return;
                };
                self.publish_live(thread_id);
                if let Some(mut item) = self.item(thread_id, id)
                    && item.status == ItemStatus::Streaming
                {
                    item.status = ItemStatus::Cancelled;
                    self.put_item(thread_id, item);
                }
            }
            AgentEvent::Plan(steps) => {
                let Some(turn) = self.active_turn_number(thread_id) else { return };
                let existing = self.runtimes.get(&thread_id).and_then(|r| r.turn.as_ref()?.plan);
                let id = match existing {
                    Some(id) => id,
                    None => ItemId::new(),
                };
                self.put_item(thread_id, Item { id, turn, status: ItemStatus::Done, body: ItemBody::Plan { steps } });
                if let Some(t) = self.runtimes.get_mut(&thread_id).and_then(|r| r.turn.as_mut()) {
                    t.plan = Some(id);
                }
            }
            AgentEvent::Request { provider_ref, kind, choices } => {
                let turn = self.active_turn_number(thread_id).unwrap_or_else(|| {
                    self.store.thread(thread_id).map(|t| t.turns).unwrap_or(0)
                });
                let request = AgentRequest { id: RequestId::new(), provider_ref: provider_ref.clone(), kind, resolution: None, choices };
                let item = Item { id: ItemId::new(), turn, status: ItemStatus::Streaming, body: ItemBody::Request(request.clone()) };
                let pending = PendingRequest { item: item.id, request: request.clone(), created_ms: now_ms() };
                if let Some(t) = self.runtimes.get_mut(&thread_id).and_then(|r| r.turn.as_mut()) {
                    t.requests.insert(provider_ref, (request.id, item.id));
                }
                self.put_item(thread_id, item);
                self.wake(thread_id);
                self.update_thread(thread_id, |t| {
                    t.pending.push(pending);
                    t.status = ThreadStatus::Waiting;
                    if !t.unread {
                        t.unread = true;
                    }
                });
                self.plugin_review_request(thread_id, request.id, &request.kind);
            }
            AgentEvent::RequestWithdrawn { provider_ref } => {
                let request = self
                    .store
                    .thread(thread_id)
                    .and_then(|t| t.pending.iter().find(|p| p.request.provider_ref == provider_ref))
                    .map(|p| p.request.id);
                if let Some(request) = request {
                    self.settle_request(thread_id, request, Decision::unanswered(UnansweredReason::Withdrawn));
                }
            }
            AgentEvent::Usage(usage) => {
                if let Some(t) = self.runtimes.get_mut(&thread_id).and_then(|r| r.turn.as_mut()) {
                    t.usage = usage;
                }
                let mut live = self.store.thread(thread_id).map(|t| t.usage).unwrap_or_default();
                live.add_turn(&usage);
                self.emit(Event::UsageChanged { thread: thread_id, usage: live });
            }
            AgentEvent::Quota { window, utilization, resets_ms, rejected } => {
                self.usage_on_quota(thread_id, QuotaWindow { window: window.clone(), utilization, resets_ms, rejected });
                let config = self.store.thread(thread_id).map(|t| t.config.clone()).unwrap_or_default();
                if let Some(info) = self.providers.iter().find(|p| p.serves(&config)).cloned() {
                    let mut info = info;
                    let entry = QuotaWindow { window: window.clone(), utilization, resets_ms, rejected };
                    match info.quota.iter_mut().find(|q| q.window == window) {
                        Some(slot) => *slot = entry,
                        None => info.quota.push(entry),
                    }
                    self.set_provider(info);
                }
            }
            AgentEvent::Notice { level, text } => self.notice(thread_id, level, text),
            AgentEvent::Compacted { before, after, auto } => {
                self.lifecycle(thread_id, Lifecycle::Compacted { before, after, auto })
            }
            AgentEvent::RequestFrom { provider_ref, task } => self.note_request_from(thread_id, &provider_ref, &task),
            AgentEvent::McpSignIn { server, update } => self.on_mcp_update(thread_id, server, update),
            // Live state only (`status_on_agent`).
            AgentEvent::Compacting(_) => {}
            AgentEvent::Goal(goal) => {
                let runtime = self.runtimes.entry(thread_id).or_default();
                if runtime.goal != goal {
                    runtime.goal = goal;
                    self.publish_live(thread_id);
                }
            }
            AgentEvent::Checkpoint { provider_message } => {
                if let Some(t) = self.runtimes.get_mut(&thread_id).and_then(|r| r.turn.as_mut()) {
                    t.cursor = Some(provider_message);
                }
            }
            AgentEvent::TurnFinished { outcome, usage, duration_ms } => {
                let completed = outcome == TurnOutcome::Completed;
                self.finish_turn(thread_id, outcome, usage, duration_ms);
                self.after_turn_for_title(thread_id, completed);
            }
            AgentEvent::TitleChanged(title) => self.update_thread(thread_id, |t| t.title = title),
            AgentEvent::Exited { error } => {
                let background: Vec<ItemId> = match self.runtimes.get_mut(&thread_id) {
                    Some(runtime) => {
                        runtime.session = None;
                        runtime.background.drain().map(|(_, id)| id).collect()
                    }
                    None => Vec::new(),
                };
                // Background work dies with its session.
                if !background.is_empty() {
                    self.publish_live(thread_id);
                }
                for id in background {
                    if let Some(mut item) = self.item(thread_id, id)
                        && item.status == ItemStatus::Streaming
                    {
                        item.status = ItemStatus::Cancelled;
                        self.put_item(thread_id, item);
                    }
                }
                self.clear_mcp_sign_ins(thread_id);
                let busy = self.runtimes.get(&thread_id).is_some_and(|r| r.turn.is_some());
                if busy {
                    let message = error.unwrap_or_else(|| "The agent exited unexpectedly.".into());
                    self.finish_turn(thread_id, TurnOutcome::Failed { message }, Usage::default(), 0);
                } else if let Some(error) = error {
                    self.notice(thread_id, NoticeLevel::Error, error);
                }
                self.status_after_exit(thread_id);
            }
        }
    }

    /// Releases a thread's timeline unless work still streams into it: a
    /// reload settles streaming items of idle threads as cancelled, which
    /// would wrongly stop background subagents.
    pub(crate) fn unload_timeline(&mut self, thread: ThreadId) {
        if self.runtimes.get(&thread).is_some_and(|r| !r.background.is_empty()) {
            return;
        }
        self.store.unload_timeline(thread);
    }

    pub(crate) fn active_turn_number(&self, thread: ThreadId) -> Option<u32> {
        self.runtimes.get(&thread)?.turn.as_ref().map(|t| t.number)
    }

    pub(crate) fn tool_item(&self, thread: ThreadId, call_id: &str) -> Option<ItemId> {
        let runtime = self.runtimes.get(&thread)?;
        runtime
            .turn
            .as_ref()
            .and_then(|t| t.tools.get(call_id).copied())
            .or_else(|| runtime.background.get(call_id).copied())
    }

    /// The timeline item for a streamed block, created on first use.
    pub(crate) fn ensure_block(&mut self, thread: ThreadId, block: &str, kind: BlockKind) -> Option<ItemId> {
        let turn = self.runtimes.get_mut(&thread)?.turn.as_mut()?;
        if let Some(id) = turn.blocks.get(block) {
            return Some(*id);
        }
        let id = ItemId::new();
        turn.blocks.insert(block.to_owned(), id);
        let number = turn.number;
        let body = match kind {
            BlockKind::Reasoning => ItemBody::Reasoning { text: String::new() },
            BlockKind::Text | BlockKind::ToolInput => ItemBody::Assistant { text: String::new() },
        };
        self.put_item(thread, Item { id, turn: number, status: ItemStatus::Streaming, body });
        Some(id)
    }

    // ── Search ───────────────────────────────────────────────────────────

    /// Full-text search over every thread, newest first. Loaded timelines
    /// are searched in memory; the rest are scanned from their logs on the
    /// blocking pool, so a search never stalls streaming.
    pub(crate) fn search(&mut self, query: String, limit: usize) -> Deferred {
        let needle = query.trim().to_owned();
        // Side chats are part of their parent's view, not results of their own.
        let mut threads: Vec<(ThreadId, u64)> = self.store.threads().filter(|t| !t.side).map(|t| (t.id, t.updated_ms)).collect();
        threads.sort_by_key(|(_, updated)| std::cmp::Reverse(*updated));
        let mut loaded: HashMap<ThreadId, Vec<(ItemId, String)>> = HashMap::new();
        for (id, _) in &threads {
            if let Some(timeline) = self.store.timeline(*id) {
                loaded.insert(*id, timeline.items().iter().filter_map(searchable).collect());
            }
        }
        let dir = self.store.dir().to_owned();
        Box::pin(async move {
            if needle.is_empty() {
                return Ok(Reply::SearchHits(Vec::new()));
            }
            tokio::task::spawn_blocking(move || {
                let mut hits = Vec::new();
                for (id, _) in threads {
                    let items = match loaded.remove(&id) {
                        Some(items) => items,
                        None => Store::scan_timeline(&dir, id).iter().filter_map(searchable).collect(),
                    };
                    for (item, text) in items {
                        if let Some(excerpt) = super::search::excerpt(&text, &needle) {
                            hits.push(SearchHit { thread: id, item, excerpt });
                            if hits.len() >= limit {
                                return Ok(Reply::SearchHits(hits));
                            }
                        }
                    }
                }
                Ok(Reply::SearchHits(hits))
            })
            .await
            .unwrap_or_else(|e| Err(format!("Search failed: {e}")))
        })
    }
}

fn searchable(item: &Item) -> Option<(ItemId, String)> {
    let text = match &item.body {
        ItemBody::User(m) => m.text.clone(),
        ItemBody::Assistant { text } => text.clone(),
        ItemBody::Tool(call) => call.title.clone(),
        ItemBody::Plan { steps } => steps.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n"),
        _ => return None,
    };
    Some((item.id, text))
}

/// Runs a future to completion on a throwaway runtime (synchronous callers).
fn futures_block_on(future: Deferred) -> CommandResult {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(future)
}

/// A stable UUID-shaped id for a prompt, derived from its item id, so the
/// provider's acknowledgement maps straight back to the timeline item.
pub fn prompt_uuid(item: ItemId) -> String {
    let v = item.0;
    let mix = v.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (v >> 32) as u32,
        (v >> 16) as u16,
        (v & 0xfff) as u16,
        (mix >> 52) as u16 & 0xfff,
        mix & 0xffff_ffff_ffff
    )
}

/// The branch of a thread's new worktree. Ids made in the same millisecond
/// differ only in their low bits, and ids a few seconds apart share them, so
/// the id is mixed before it is cut to six hex digits.
pub(crate) fn worktree_branch(thread: ThreadId) -> String {
    format!("orbit/{:06x}", thread.0.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40)
}

/// A thread's first title: the first line of its first message, or for a
/// message of attachments only, what was attached.
fn title_for(text: &str, attachments: &[Attachment]) -> String {
    if !text.trim().is_empty() {
        return title_from(text);
    }
    let images = attachments.iter().filter(|a| a.mime.starts_with("image/")).count();
    match (attachments, images) {
        ([], _) => title_from(text),
        ([_], 1) => "Attached image".to_owned(),
        ([one], _) => title_from(&format!("File: {}", one.name)),
        (all, n) if n == all.len() => format!("Attached {n} images"),
        (all, _) => format!("Attached {} files", all.len()),
    }
}

fn title_from(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("New thread");
    let mut title: String = line.chars().take(TITLE_CHARS).collect();
    if line.chars().count() > TITLE_CHARS {
        title.push('…');
    }
    title
}

pub(crate) fn display_title(thread: &Thread) -> &str {
    if thread.title.is_empty() { "New thread" } else { &thread.title }
}

fn merge_file_change(files: &mut Vec<FileChange>, change: FileChange) {
    match files.iter_mut().find(|f| f.path == change.path) {
        Some(existing) => {
            existing.additions += change.additions;
            existing.deletions += change.deletions;
            if change.kind == ChangeKind::Deleted || existing.kind != ChangeKind::Added {
                existing.kind = change.kind;
            }
        }
        None => files.push(change),
    }
}

/// `canonicalize` without Windows' `\\?\` prefix, so paths stay readable and
/// work with tools that do not understand verbatim paths.
pub(crate) fn dunce_canonical(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        let s = canonical.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\")
            && !rest.starts_with("UNC\\")
        {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(canonical)
}
