//! Client-side state, independent of any UI framework.
//!
//! [`ClientState`] applies [`Update`]s and reports what changed as a
//! [`Changes`] value, so a UI can notify only the views that show it: the
//! sidebar when thread records change, one timeline when its items change,
//! and the composer's meter when live usage changes. Streaming deltas touch
//! one string in one item.

use std::collections::{HashMap, HashSet};

use orbit_proto::*;

use crate::{ConnectionStatus, Update};

/// The items of one open thread, in order, with an id index.
///
/// A long thread is loaded a page of whole turns at a time, newest first
/// (`Command::OpenThreadTail`, `Command::ReadEarlier`): until its first
/// turn is in, [`Timeline::earlier`] names the oldest turn held, and
/// updates to items of older turns are left for the page that brings them.
#[derive(Default, Debug)]
pub struct Timeline {
    items: Vec<Item>,
    index: HashMap<ItemId, usize>,
    /// Bumped on every change; views use it to skip work.
    revision: u64,
    /// The oldest turn held, while older ones are still on the host.
    earlier: Option<u32>,
}

impl Timeline {
    pub fn new(items: Vec<Item>) -> Self {
        let index = items.iter().enumerate().map(|(ix, item)| (item.id, ix)).collect();
        Self { items, index, revision: 1, earlier: None }
    }

    /// The oldest turn held, when older turns are still on the host.
    pub fn earlier(&self) -> Option<u32> {
        self.earlier
    }

    /// Whether `event` is about an item of a turn not loaded yet: an update
    /// to an item it does not hold. A new item is never older than what is
    /// held: it joins the running turn or the queue after it.
    fn is_earlier(&self, event: &Event) -> bool {
        let Some(floor) = self.earlier else { return false };
        match event {
            Event::ItemUpserted { item, .. } => item.turn < floor && !self.index.contains_key(&item.id),
            Event::ItemDelta { item, .. } | Event::ItemRemoved { item, .. } => !self.index.contains_key(item),
            _ => false,
        }
    }

    /// Adds a page of earlier turns; returns how many items it added.
    fn prepend(&mut self, page: Vec<Item>, earlier: Option<u32>) -> usize {
        let fresh: Vec<Item> = page.into_iter().filter(|i| !self.index.contains_key(&i.id)).collect();
        let added = fresh.len();
        let mut items = fresh;
        items.append(&mut self.items);
        // Both halves are in id order; a stable sort of the two runs merges them.
        items.sort_by_key(|i| i.id);
        self.items = items;
        self.reindex(0);
        self.earlier = earlier;
        self.revision += 1;
        added
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn get(&self, id: ItemId) -> Option<&Item> {
        self.index.get(&id).map(|&ix| &self.items[ix])
    }

    pub fn position(&self, id: ItemId) -> Option<usize> {
        self.index.get(&id).copied()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn upsert(&mut self, item: Item) -> Option<ItemChange> {
        if self.earlier.is_some_and(|floor| item.turn < floor) && !self.index.contains_key(&item.id) {
            // Its turn is not loaded; the page that loads it has it.
            return None;
        }
        self.revision += 1;
        Some(match self.index.get(&item.id) {
            Some(&ix) => {
                self.items[ix] = item;
                ItemChange::Updated(ix)
            }
            None => {
                // Items normally arrive in id order; keep the vector sorted
                // even when one arrives late (replay after reconnect).
                let ix = self.items.partition_point(|i| i.id < item.id);
                self.items.insert(ix, item);
                if ix + 1 == self.items.len() {
                    self.index.insert(self.items[ix].id, ix);
                } else {
                    self.reindex(ix);
                }
                ItemChange::Inserted(ix)
            }
        })
    }

    fn remove(&mut self, id: ItemId) -> Option<usize> {
        let ix = self.index.remove(&id)?;
        self.items.remove(ix);
        self.reindex(ix);
        self.revision += 1;
        Some(ix)
    }

    fn reindex(&mut self, from: usize) {
        for (ix, item) in self.items.iter().enumerate().skip(from) {
            self.index.insert(item.id, ix);
        }
    }

    fn delta(&mut self, id: ItemId, delta: &Delta) -> Option<usize> {
        let ix = *self.index.get(&id)?;
        let item = &mut self.items[ix];
        match (&mut item.body, delta) {
            (ItemBody::Assistant { text } | ItemBody::Reasoning { text }, Delta::Text(d) | Delta::Reasoning(d)) => {
                text.push_str(d)
            }
            // The same tail rule as the engine, so both hold the same text.
            (ItemBody::Tool(call), Delta::ToolOutput(d)) => append_output_tail(&mut call.output, d),
            (ItemBody::Tool(call), Delta::ToolInput(d)) => {
                if call.input.len() < INLINE_OUTPUT {
                    call.input.push_str(d);
                }
            }
            _ => return None,
        }
        self.revision += 1;
        Some(ix)
    }
}

/// How one item changed, by its position in the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemChange {
    Inserted(usize),
    Updated(usize),
    Removed(usize),
}

/// What an applied batch changed.
#[derive(Default, Debug)]
pub struct Changes {
    /// Everything was replaced.
    pub reset: bool,
    pub projects: bool,
    pub threads: HashSet<ThreadId>,
    pub removed_threads: HashSet<ThreadId>,
    pub timelines: HashMap<ThreadId, Vec<ItemChange>>,
    pub usage: HashSet<ThreadId>,
    pub providers: bool,
    pub defaults: bool,
    pub settings: bool,
    pub conflicts: bool,
    pub connection: bool,
    pub workspace: HashSet<ThreadId>,
    pub terminals: Vec<(TermId, Vec<u8>)>,
    pub exited_terminals: Vec<(TermId, Option<i32>)>,
    /// Terminals that went to sleep (`true`) or woke.
    pub sleeping_terminals: Vec<(TermId, bool)>,
    /// Timelines that finished loading in this batch.
    pub loaded: Vec<ThreadId>,
    /// Timelines that gained a page of earlier turns in this batch.
    pub earlier: Vec<ThreadId>,
    /// Composers whose saved draft changed.
    pub drafts: HashSet<DraftTarget>,
    /// Terminals whose agent started, changed or ended.
    pub terminal_agents: Vec<TermId>,
    /// An automation or one of its runs changed.
    pub automations: bool,
    /// The chat bots' state or the guard list changed.
    pub bots: bool,
    pub guard: bool,
    /// A team or race changed (or went away).
    pub teams: bool,
    /// A project's configuration changed.
    pub project_configs: bool,
    /// Roots whose git status changed.
    pub git: HashSet<WorkspaceRoot>,
    /// Threads whose run targets changed.
    pub runs: HashSet<ThreadId>,
    /// The quota board changed.
    pub quota: bool,
    /// The plugins changed (installed, enabled, a catalog read), or one's
    /// storage did.
    pub plugins: bool,
    /// Notifications plugins asked for: (plugin, title, body).
    pub plugin_notices: Vec<(String, String, String)>,
    /// Clones that advanced, stalled or ended, latest state each.
    pub clones: Vec<CloneState>,
    /// Terminals whose foreground program changed (their tab label).
    pub terminal_processes: Vec<TermId>,
    /// Thread preferences, tags or the arranged order changed.
    pub threads_state: bool,
    /// A workflow file or run changed.
    pub workflows: bool,
    /// The host's agent preferences changed, or background activity paused
    /// or resumed.
    pub agent_prefs: bool,
    /// The themes the host publishes changed.
    pub themes: bool,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        !self.reset
            && !self.projects
            && self.threads.is_empty()
            && self.removed_threads.is_empty()
            && self.timelines.is_empty()
            && self.usage.is_empty()
            && !self.providers
            && !self.defaults
            && !self.settings
            && !self.conflicts
            && !self.connection
            && self.workspace.is_empty()
            && self.terminals.is_empty()
            && self.exited_terminals.is_empty()
            && self.sleeping_terminals.is_empty()
            && self.loaded.is_empty()
            && self.earlier.is_empty()
            && self.drafts.is_empty()
            && self.terminal_agents.is_empty()
            && !self.automations
            && !self.bots
            && !self.guard
            && !self.teams
            && !self.project_configs
            && self.git.is_empty()
            && self.runs.is_empty()
            && !self.quota
            && !self.agent_prefs
            && !self.plugins
            && self.plugin_notices.is_empty()
            && self.clones.is_empty()
            && self.terminal_processes.is_empty()
            && !self.threads_state
            && !self.workflows
            && !self.themes
    }

    /// The shell (sidebar, inbox, fleet) needs a render.
    pub fn affects_shell(&self) -> bool {
        self.reset
            || self.projects
            || !self.threads.is_empty()
            || !self.removed_threads.is_empty()
            || self.providers
            || self.defaults
            || self.settings
            || self.conflicts
            || self.connection
            || self.automations
            || self.project_configs
            || !self.git.is_empty()
            || self.quota
            || self.plugins
            || self.threads_state
    }
}

/// Runs kept per automation on the client.
const KEEP_AUTOMATION_RUNS: usize = 50;

/// A lifecycle patch as the host applies it (settling unpins and wakes).
fn apply_lifecycle(thread: &mut Thread, patch: &ThreadPatch, now: u64) {
    if let Some(pinned) = patch.pinned {
        thread.pinned = pinned;
    }
    if let Some(unread) = patch.unread {
        thread.unread = unread;
    }
    if let Some(settled) = patch.settled {
        thread.settled_ms = if settled { Some(thread.settled_ms.unwrap_or(now)) } else { None };
        if settled {
            thread.pinned = false;
            thread.snoozed_until = None;
        }
    }
    if let Some(snooze) = patch.snooze_until {
        thread.snoozed_until = snooze;
    }
}
/// Finished workflow runs kept on the client (open ones are all kept).
const KEEP_WORKFLOW_RUNS: usize = 200;

#[derive(Default)]
pub struct ClientState {
    /// Settles, snoozes and pins made while the host was unreachable, in
    /// order: shown at once (the sidebar marks the rows "Pending") and sent
    /// when the connection is back ([`Self::take_waiting_to_sync`]).
    pub waiting_to_sync: Vec<(ThreadId, ThreadPatch)>,
    pub connection: Option<ConnectionStatus>,
    /// The host lets this connection read and triage threads only
    /// (`orbit_proto::Command::allowed_read_only`).
    pub read_only: bool,
    pub projects: Vec<Project>,
    pub threads: HashMap<ThreadId, Thread>,
    pub providers: Vec<ProviderInfo>,
    pub defaults: ThreadConfig,
    /// The engine's settings, as last broadcast.
    pub settings: Settings,
    pub conflicts: Vec<Conflict>,
    /// Live usage of running turns, newer than the thread record's total.
    pub live_usage: HashMap<ThreadId, Usage>,
    /// Working-tree changes of threads with a watched workspace.
    pub workspace: HashMap<ThreadId, Vec<FileChange>>,
    /// Unsent messages saved on the host, per composer.
    pub drafts: HashMap<DraftTarget, Draft>,
    /// Live status evidence per thread (quiet, unverified, terminal
    /// agents); absent means nothing to qualify. See [`LiveStatus::of`].
    pub live: HashMap<ThreadId, ThreadLive>,
    /// Agents running in terminals, bound to a thread or not.
    pub terminal_agents: HashMap<TermId, TerminalAgent>,
    /// The program in each terminal's foreground (`Event::TerminalProcess`),
    /// what its tab is labelled with.
    pub terminal_processes: HashMap<TermId, String>,
    /// Automations, oldest first.
    pub automations: Vec<Automation>,
    /// Each automation's newest runs, newest first.
    pub automation_runs: HashMap<AutomationId, Vec<AutomationRun>>,
    /// The chat bots, once read (`BotCommand::State`) or broadcast.
    pub bots: Option<BotsState>,
    /// The guard list, once read (`Command::Guard(None)`) or broadcast.
    pub guard: Option<GuardSettings>,
    /// Agent teams and races (see `orbit_proto::teams`).
    pub teams: HashMap<TeamId, Team>,
    pub races: HashMap<RaceId, Race>,
    /// Projects' configurations; a project without one uses the defaults.
    pub project_configs: HashMap<ProjectId, ProjectConfig>,
    /// Projects' own access levels for new threads; a project not here
    /// follows Settings › Agents.
    pub project_access: HashMap<ProjectId, Access>,
    /// Projects' host-kept settings and what was read from their folders.
    pub project_setup: HashMap<ProjectId, ProjectSetup>,
    /// The environment's defaults for its projects.
    pub project_defaults: ProjectDefaults,
    /// The host's agent preferences (see `orbit_proto::agent_prefs`).
    pub agent_prefs: AgentPrefsState,
    /// The latest git status of each watched checkout.
    pub git: HashMap<WorkspaceRoot, GitSummary>,
    /// Run targets by thread and name, running or ended.
    pub runs: HashMap<(ThreadId, String), TargetRun>,
    /// Every account's quota and the usage settings.
    pub quota: QuotaBoard,
    /// Installed plugins, their contributions and the catalogs.
    pub plugins: PluginsState,
    /// Provider instances' custom models, secret names and update checks,
    /// once read (`ProvidersCommand::State`) or broadcast.
    pub provider_extras: Option<ProvidersState>,
    /// Clones started on the host this session (`WorkspaceCommand::Clone`),
    /// latest state each; an ended one stays, with how it ended, for the
    /// toast that shows it.
    pub clones: HashMap<u64, CloneState>,
    /// Thread preferences, tags, auto-settle choices and the arranged order
    /// (see `orbit_proto::threads`).
    pub threads_state: ThreadsState,
    /// Threads with a watched pull request (they count as working).
    pub watched: std::collections::HashSet<ThreadId>,
    /// The themes the host publishes, once read (`ThemeCommand::List`) or
    /// broadcast.
    pub published_themes: Option<Vec<PublishedTheme>>,
    timelines: HashMap<ThreadId, Timeline>,
    /// Timelines being fetched: the reply and the stream are separate
    /// channels, so events are held until both the reply and its mark have
    /// arrived, then the ones after the mark are applied.
    fetching: HashMap<ThreadId, Fetch>,
    /// Pages of earlier turns being fetched, held like `fetching` but only
    /// for events about turns not loaded yet (see `try_prepend`).
    paging: HashMap<ThreadId, Fetch>,
    /// Webhook deliveries received since this client connected, newest
    /// first, per automation; older ones are read with
    /// `AutomationCommand::Deliveries`.
    pub webhook_deliveries: HashMap<AutomationId, Vec<WebhookDelivery>>,
    /// The workflow files.
    pub workflows: Vec<WorkflowDef>,
    /// Open workflow runs and the newest finished ones, newest first.
    pub workflow_runs: Vec<WorkflowRun>,
}

#[derive(Default)]
struct Fetch {
    /// The items, their mark and the oldest turn they hold when older
    /// turns are still on the host.
    reply: Option<(Vec<Item>, u64, Option<u32>)>,
    /// Events for the thread (and marks) in stream order.
    buffer: Vec<Event>,
}

impl ClientState {
    pub fn timeline(&self, thread: ThreadId) -> Option<&Timeline> {
        self.timelines.get(&thread)
    }

    /// Installs a timeline directly (tests, tools). UIs use
    /// [`begin_fetch`](Self::begin_fetch) / [`finish_fetch`](Self::finish_fetch).
    pub fn set_timeline(&mut self, thread: ThreadId, items: Vec<Item>) {
        self.timelines.insert(thread, Timeline::new(items));
    }

    /// Starts holding `thread`'s events: call before sending `OpenThread`.
    pub fn begin_fetch(&mut self, thread: ThreadId) {
        self.fetching.insert(thread, Fetch::default());
    }

    /// The `OpenThread` reply arrived. Returns true when the timeline is now
    /// installed (its mark had already arrived on the stream).
    pub fn finish_fetch(&mut self, thread: ThreadId, items: Vec<Item>, mark: u64) -> bool {
        let Some(fetch) = self.fetching.get_mut(&thread) else { return false };
        fetch.reply = Some((items, mark, None));
        self.try_install(thread)
    }

    /// The `OpenThreadTail` reply arrived: like [`Self::finish_fetch`], for
    /// a timeline whose earlier turns stay on the host until paged in.
    pub fn finish_fetch_page(&mut self, thread: ThreadId, page: TimelinePage) -> bool {
        let Some(fetch) = self.fetching.get_mut(&thread) else { return false };
        fetch.reply = Some((page.items, page.mark, page.earlier.then_some(page.first_turn)));
        self.try_install(thread)
    }

    /// A page of `thread`'s earlier turns is on its way (its reply or its
    /// mark has not arrived yet).
    pub fn paging_earlier(&self, thread: ThreadId) -> bool {
        self.paging.contains_key(&thread)
    }

    /// Starts holding events about `thread`'s turns not loaded yet: call
    /// before sending `ReadEarlier`.
    pub fn begin_earlier(&mut self, thread: ThreadId) {
        self.paging.insert(thread, Fetch::default());
    }

    /// The `ReadEarlier` reply arrived. Returns true when the page is now
    /// in the timeline (its mark had already arrived on the stream).
    pub fn finish_earlier(&mut self, thread: ThreadId, page: TimelinePage) -> bool {
        let Some(fetch) = self.paging.get_mut(&thread) else { return false };
        fetch.reply = Some((page.items, page.mark, page.earlier.then_some(page.first_turn)));
        let mut ignored = Changes::default();
        self.try_prepend(thread, &mut ignored)
    }

    /// Stops a page fetch (it failed, or the view went away).
    pub fn cancel_earlier(&mut self, thread: ThreadId) {
        self.paging.remove(&thread);
    }

    /// Adds a fetched page once both its reply and its mark are in: held
    /// events up to the mark are already in the page and are dropped; the
    /// rest are applied in order, now that their turns are loaded.
    fn try_prepend(&mut self, thread: ThreadId, changes: &mut Changes) -> bool {
        let Some(fetch) = self.paging.get(&thread) else { return false };
        let Some((_, mark, _)) = &fetch.reply else { return false };
        let mark = *mark;
        let Some(pos) = fetch.buffer.iter().position(|e| matches!(e, Event::TimelineMark { mark: m, .. } if *m == mark))
        else {
            return false;
        };
        let mut fetch = self.paging.remove(&thread).unwrap();
        let (items, _, earlier) = fetch.reply.take().unwrap();
        let Some(timeline) = self.timelines.get_mut(&thread) else { return false };
        timeline.prepend(items, earlier);
        for event in fetch.buffer.drain(pos + 1..) {
            self.apply_event(event, changes);
        }
        true
    }

    /// Installs a fetched timeline once both its reply and its mark are in:
    /// events up to the mark are already in the reply and are dropped; the
    /// rest are applied in order.
    fn try_install(&mut self, thread: ThreadId) -> bool {
        let Some(fetch) = self.fetching.get(&thread) else { return false };
        let Some((_, mark, _)) = &fetch.reply else { return false };
        let mark = *mark;
        let Some(pos) = fetch
            .buffer
            .iter()
            .position(|e| matches!(e, Event::TimelineMark { mark: m, .. } if *m == mark))
        else {
            return false;
        };
        let mut fetch = self.fetching.remove(&thread).unwrap();
        let (items, _, earlier) = fetch.reply.take().unwrap();
        let mut timeline = Timeline::new(items);
        timeline.earlier = earlier;
        self.timelines.insert(thread, timeline);
        let mut ignored = Changes::default();
        for event in fetch.buffer.drain(pos + 1..) {
            self.apply_event(event, &mut ignored);
        }
        true
    }

    /// Stops a fetch (the view went away first).
    pub fn cancel_fetch(&mut self, thread: ThreadId) {
        self.fetching.remove(&thread);
        self.paging.remove(&thread);
    }

    /// Forgets a timeline the UI no longer shows.
    pub fn drop_timeline(&mut self, thread: ThreadId) {
        self.timelines.remove(&thread);
        self.paging.remove(&thread);
    }

    pub fn open_timelines(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.timelines.keys().copied()
    }

    /// The built-in instance of a runtime.
    pub fn provider(&self, kind: ProviderKind) -> Option<&ProviderInfo> {
        self.providers.iter().find(|p| p.kind == kind && p.instance_id() == kind.id())
    }

    /// The instance a thread config runs on.
    pub fn provider_for(&self, config: &ThreadConfig) -> Option<&ProviderInfo> {
        self.providers.iter().find(|p| p.serves(config))
    }

    /// A project's configuration, or the defaults.
    pub fn project_config(&self, project: ProjectId) -> std::borrow::Cow<'_, ProjectConfig> {
        match self.project_configs.get(&project) {
            Some(config) => std::borrow::Cow::Borrowed(config),
            None => std::borrow::Cow::Owned(ProjectConfig::default()),
        }
    }

    /// What a new thread in `project` starts with: its project's agent and
    /// access level, else the last used agent at Settings › Agents' level
    /// (see [`orbit_proto::new_thread_config`]).
    pub fn workflow_run(&self, id: WorkflowRunId) -> Option<&WorkflowRun> {
        self.workflow_runs.iter().find(|r| r.id == id)
    }

    /// Workflow runs waiting for an answer or paused.
    pub fn workflows_needing_you(&self) -> usize {
        self.workflow_runs.iter().filter(|r| r.status.needs_you()).count()
    }

    pub fn new_thread_config(&self, project: Option<ProjectId>) -> ThreadConfig {
        // The host's default model for new threads, else the last used.
        orbit_proto::new_thread_config(
            self.agent_prefs.prefs.default_model.as_ref().unwrap_or(&self.defaults),
            project.and_then(|p| self.project_configs.get(&p)),
            project.and_then(|p| self.project_access.get(&p).copied()),
            self.settings.agents.default_access,
        )
    }

    /// Whether a new thread in `project` starts on its own worktree: the
    /// project's choice, the environment's, the checked-in file's, else
    /// Settings › Workspace.
    pub fn new_thread_on_worktree(&self, project: Option<ProjectId>) -> bool {
        let Some(project) = project else { return false };
        self.workspace_mode(project).value == WorkspaceMode::Worktree
    }

    /// Where new threads in `project` work, and which layer says so.
    pub fn workspace_mode(&self, project: ProjectId) -> Resolved<WorkspaceMode> {
        self.project_setup(project).workspace_mode(
            self.project_configs.get(&project),
            &self.project_defaults,
            self.settings.workspace.worktree_by_default,
        )
    }

    /// A project's setup, or the defaults.
    pub fn project_setup(&self, project: ProjectId) -> std::borrow::Cow<'_, ProjectSetup> {
        match self.project_setup.get(&project) {
            Some(setup) => std::borrow::Cow::Borrowed(setup),
            None => std::borrow::Cow::Owned(ProjectSetup::default()),
        }
    }

    /// The key a project folds under in the sidebar (see
    /// [`orbit_proto::grouping_key`]); `None` keeps it apart.
    pub fn grouping_key(&self, project: &Project) -> Option<String> {
        let setup = self.project_setup(project.id);
        let grouping = setup.grouping(&self.project_defaults).value;
        orbit_proto::grouping_key(&project.path, setup.scan.identity.as_ref(), grouping)
    }

    /// Active projects folded by repository: each group's representative
    /// (the checkout at the repository's root, else the first in order)
    /// with every member, representative first, in sidebar order.
    pub fn project_groups(&self) -> Vec<(ProjectId, Vec<ProjectId>)> {
        let mut groups: Vec<(Option<String>, Vec<&Project>)> = Vec::new();
        for project in self.active_projects() {
            let key = self.grouping_key(project);
            match groups.iter_mut().find(|(k, _)| key.is_some() && *k == key) {
                Some((_, members)) => members.push(project),
                None => groups.push((key, vec![project])),
            }
        }
        groups
            .into_iter()
            .map(|(_, mut members)| {
                // The main checkout's top, else any checkout's top.
                let at_root = |p: &Project, main: bool| {
                    self.project_setup(p.id).scan.identity.as_ref().is_some_and(|i| i.root == p.path && (!main || !i.worktree))
                };
                let root = members.iter().position(|p| at_root(p, true)).or_else(|| members.iter().position(|p| at_root(p, false)));
                if let Some(ix) = root {
                    let root = members.remove(ix);
                    members.insert(0, root);
                }
                (members[0].id, members.iter().map(|p| p.id).collect())
            })
            .collect()
    }

    /// The group `project` belongs to: its representative.
    pub fn group_of(&self, project: ProjectId) -> ProjectId {
        self.project_groups().into_iter().find(|(_, members)| members.contains(&project)).map_or(project, |(rep, _)| rep)
    }

    /// Projects not archived, in sidebar order.
    pub fn active_projects(&self) -> impl Iterator<Item = &Project> {
        self.projects.iter().filter(|p| !self.project_configs.get(&p.id).is_some_and(|c| c.archived))
    }

    /// A thread's run targets (its project's own, else the environment's
    /// defaults), in their order, each with its latest run.
    pub fn targets_of(&self, thread: ThreadId) -> Vec<(ProjectTarget, Option<&TargetRun>)> {
        let Some(project) = self.threads.get(&thread).and_then(|t| t.project) else { return Vec::new() };
        let config = self.project_configs.get(&project);
        let targets = self.threads_state.prefs.scripts.targets(project, config);
        targets.iter().map(|t| (t.clone(), self.runs.get(&(thread, t.name.clone())))).collect()
    }

    /// The best-known usage of a thread: live while a turn runs.
    pub fn usage(&self, thread: ThreadId) -> Usage {
        self.live_usage
            .get(&thread)
            .copied()
            .or_else(|| self.threads.get(&thread).map(|t| t.usage))
            .unwrap_or_default()
    }

    pub fn automation(&self, id: AutomationId) -> Option<&Automation> {
        self.automations.iter().find(|a| a.id == id)
    }

    /// An automation's newest runs, newest first.
    pub fn runs(&self, id: AutomationId) -> &[AutomationRun] {
        self.automation_runs.get(&id).map(Vec::as_slice).unwrap_or_default()
    }

    /// The status glyph of a thread, with its live evidence: what every
    /// surface draws (see [`LiveStatus`]).
    pub fn live_status(&self, thread: &Thread) -> LiveStatus {
        LiveStatus::of(thread, self.live.get(&thread.id))
    }

    /// Threads in sidebar order: pinned first, then most recently updated.
    pub fn sorted_threads(&self, project: Option<ProjectId>) -> Vec<&Thread> {
        let mut threads: Vec<&Thread> =
            self.threads.values().filter(|t| t.project == project && !t.archived).collect();
        threads.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.updated_ms.cmp(&a.updated_ms)));
        threads
    }

    pub fn apply(&mut self, updates: Vec<Update>) -> Changes {
        let mut changes = Changes::default();
        // Replies resolve once everything before them is applied.
        let mut replies = Vec::new();
        for update in updates {
            match update {
                Update::Reply(reply) => replies.push(reply),
                Update::Reset(snapshot) => {
                    let snapshot = *snapshot;
                    self.projects = snapshot.projects;
                    self.threads = snapshot.threads.into_iter().map(|t| (t.id, t)).collect();
                    self.providers = snapshot.providers;
                    self.defaults = snapshot.defaults;
                    self.drafts = snapshot.drafts.into_iter().collect();
                    self.settings = *snapshot.settings;
                    self.live = snapshot.live.into_iter().collect();
                    self.terminal_agents = self
                        .live
                        .values()
                        .flat_map(|l| l.terminals.iter().map(|a| (a.term, a.clone())))
                        .collect();
                    self.automations = snapshot.automations;
                    self.automation_runs.clear();
                    for run in snapshot.automation_runs {
                        self.automation_runs.entry(run.automation).or_default().push(run);
                    }
                    self.teams = snapshot.teams.teams.into_iter().map(|t| (t.id, t)).collect();
                    self.races = snapshot.teams.races.into_iter().map(|r| (r.id, r)).collect();
                    self.project_configs = snapshot.project_configs.into_iter().collect();
                    self.project_access = snapshot.project_access.into_iter().collect();
                    self.project_setup = snapshot.project_setup.into_iter().collect();
                    self.project_defaults = *snapshot.project_defaults;
                    self.agent_prefs = *snapshot.agent_prefs;
                    self.git = snapshot.git.into_iter().collect();
                    self.runs = snapshot.runs.into_iter().map(|r| ((r.thread, r.target.clone()), r)).collect();
                    self.quota = *snapshot.quota;
                    self.plugins = *snapshot.plugins;
                    self.threads_state = *snapshot.threads_state;
                    self.workflows = snapshot.workflows;
                    self.workflow_runs = snapshot.workflow_runs;
                    self.live_usage.clear();
                    // Open timelines may be stale; the UI refetches them.
                    self.timelines.clear();
                    self.paging.clear();
                    changes = Changes { reset: true, ..Changes::default() };
                }
                Update::Status(status) => {
                    self.connection = Some(status);
                    changes.connection = true;
                }
                Update::ReadOnly(read_only) => {
                    self.read_only = read_only;
                    changes.connection = true;
                }
                Update::Events(envs) => {
                    for env in envs {
                        self.apply_event(env.event, &mut changes);
                    }
                }
            }
        }
        for reply in replies {
            reply.resolve();
        }
        // What waits to sync stays as the user left it until it is sent.
        for (id, patch) in self.waiting_to_sync.clone() {
            if let Some(thread) = self.threads.get_mut(&id) {
                apply_lifecycle(thread, &patch, now_ms());
            }
        }
        changes
    }

    /// Whether `patch` only settles, snoozes, pins or marks a thread: what
    /// can wait for the connection and show at once.
    pub fn is_lifecycle_patch(patch: &ThreadPatch) -> bool {
        patch.title.is_none()
            && patch.config.is_none()
            && patch.archived.is_none()
            && (patch.settled.is_some() || patch.snooze_until.is_some() || patch.pinned.is_some() || patch.unread.is_some())
    }

    /// Keeps a lifecycle change made while the host is unreachable: the
    /// thread shows it now, and it is sent on reconnecting.
    pub fn queue_while_offline(&mut self, thread: ThreadId, patch: ThreadPatch) {
        if let Some(record) = self.threads.get_mut(&thread) {
            apply_lifecycle(record, &patch, now_ms());
        }
        self.waiting_to_sync.push((thread, patch));
    }

    /// Whether a change to `thread` waits for the connection.
    pub fn is_waiting_to_sync(&self, thread: ThreadId) -> bool {
        self.waiting_to_sync.iter().any(|(t, _)| *t == thread)
    }

    /// The changes to send now that the host is back, in order.
    pub fn take_waiting_to_sync(&mut self) -> Vec<(ThreadId, ThreadPatch)> {
        std::mem::take(&mut self.waiting_to_sync)
    }

    fn apply_event(&mut self, event: Event, changes: &mut Changes) {
        // Hold a fetching thread's timeline events (and marks) until the
        // fetch settles; see `try_install`.
        if let Some(thread) = timeline_thread(&event)
            && let Some(fetch) = self.fetching.get_mut(&thread)
        {
            fetch.buffer.push(event);
            if self.try_install(thread) {
                changes.loaded.push(thread);
            }
            return;
        }
        // Hold what concerns turns a page being fetched may bring, and the
        // marks, until it arrives; see `try_prepend`.
        if let Some(thread) = timeline_thread(&event)
            && self.paging.contains_key(&thread)
            && (matches!(event, Event::TimelineMark { .. })
                || self.timelines.get(&thread).is_some_and(|t| t.is_earlier(&event)))
        {
            self.paging.get_mut(&thread).unwrap().buffer.push(event);
            if self.try_prepend(thread, changes) {
                changes.earlier.push(thread);
            }
            return;
        }
        match event {
            Event::ProjectUpserted(project) => {
                match self.projects.iter_mut().find(|p| p.id == project.id) {
                    Some(slot) => *slot = *project,
                    None => self.projects.push(*project),
                }
                self.projects.sort_by_key(|p| p.order);
                changes.projects = true;
            }
            Event::ProjectRemoved(id) => {
                self.projects.retain(|p| p.id != id);
                self.project_configs.remove(&id);
                self.project_access.remove(&id);
                self.project_setup.remove(&id);
                self.git.remove(&WorkspaceRoot::Project(id));
                changes.projects = true;
            }
            Event::ProjectConfigChanged { project, config } => {
                self.project_configs.insert(project, *config);
                changes.project_configs = true;
            }
            Event::Threads(state) => {
                self.threads_state = *state;
                changes.threads_state = true;
            }
            Event::WatchedThreads(threads) => {
                self.watched = threads.into_iter().collect();
                changes.threads_state = true;
            }
            Event::ThemesPublished(list) => {
                self.published_themes = Some(list);
                changes.themes = true;
            }
            Event::ProjectSetup { project, setup } => {
                self.project_setup.insert(project, *setup);
                changes.project_configs = true;
            }
            Event::ProjectDefaults(defaults) => {
                self.project_defaults = *defaults;
                changes.project_configs = true;
            }
            Event::AgentPrefs(state) => {
                self.agent_prefs = *state;
                changes.agent_prefs = true;
            }
            Event::ProjectAccess { project, access } => {
                match access {
                    Some(level) => self.project_access.insert(project, level),
                    None => self.project_access.remove(&project),
                };
                changes.project_configs = true;
            }
            Event::GitStatus { root, status } => {
                self.git.insert(root, *status);
                changes.git.insert(root);
            }
            Event::RunChanged(run) => {
                changes.runs.insert(run.thread);
                self.runs.insert((run.thread, run.target.clone()), *run);
            }
            Event::ThreadUpserted(thread) => {
                if !thread.status.is_busy() {
                    self.live_usage.remove(&thread.id);
                }
                changes.threads.insert(thread.id);
                self.threads.insert(thread.id, *thread);
            }
            Event::ThreadRemoved(id) => {
                self.threads.remove(&id);
                self.runs.retain(|(thread, _), _| *thread != id);
                self.git.remove(&WorkspaceRoot::Thread(id));
                self.timelines.remove(&id);
                self.paging.remove(&id);
                self.live_usage.remove(&id);
                self.live.remove(&id);
                self.drafts.remove(&DraftTarget::Thread(id));
                changes.removed_threads.insert(id);
            }
            Event::ItemUpserted { thread, item } => {
                if let Some(change) = self.timelines.get_mut(&thread).and_then(|t| t.upsert(*item)) {
                    changes.timelines.entry(thread).or_default().push(change);
                }
            }
            Event::ItemDelta { thread, item, delta } => {
                if let Some(ix) = self.timelines.get_mut(&thread).and_then(|t| t.delta(item, &delta)) {
                    changes.timelines.entry(thread).or_default().push(ItemChange::Updated(ix));
                }
            }
            Event::ItemRemoved { thread, item } => {
                if let Some(ix) = self.timelines.get_mut(&thread).and_then(|t| t.remove(item)) {
                    changes.timelines.entry(thread).or_default().push(ItemChange::Removed(ix));
                }
            }
            Event::Providers(providers) => {
                self.providers = providers;
                changes.providers = true;
            }
            Event::DefaultsChanged(config) => {
                self.defaults = *config;
                changes.defaults = true;
            }
            Event::SettingsChanged(settings) => {
                self.settings = *settings;
                changes.settings = true;
            }
            Event::UsageChanged { thread, usage } => {
                self.live_usage.insert(thread, usage);
                changes.usage.insert(thread);
            }
            Event::Conflicts(conflicts) => {
                self.conflicts = conflicts;
                changes.conflicts = true;
            }
            Event::WorkspaceChanged { thread, files } => {
                self.workspace.insert(thread, files);
                changes.workspace.insert(thread);
            }
            Event::TerminalOutput { term, data } => changes.terminals.push((term, data)),
            // Carried to the forwarded ports (`crate::forward`), not state.
            Event::TunnelData { .. } | Event::TunnelClosed { .. } => {}
            Event::TimelineMark { .. } => {}
            Event::TerminalExited { term, code } => {
                self.terminal_processes.remove(&term);
                changes.exited_terminals.push((term, code));
            }
            Event::TerminalSleep { term, sleeping } => changes.sleeping_terminals.push((term, sleeping)),
            Event::TerminalProcess { term, name } => {
                self.terminal_processes.insert(term, name);
                changes.terminal_processes.push(term);
            }
            Event::ThreadLive { thread, live } => {
                if live.is_default() {
                    self.live.remove(&thread);
                } else {
                    self.live.insert(thread, *live);
                }
                // The shell redraws the thread's row and glyph.
                changes.threads.insert(thread);
            }
            Event::TerminalAgent { term, agent } => {
                match agent {
                    Some(agent) => self.terminal_agents.insert(term, *agent),
                    None => self.terminal_agents.remove(&term),
                };
                changes.terminal_agents.push(term);
            }
            Event::Bots(state) => {
                self.bots = Some(*state);
                changes.bots = true;
            }
            Event::GuardChanged(guard) => {
                self.guard = Some(guard);
                changes.guard = true;
            }
            Event::Team(event) => {
                match event {
                    TeamEvent::Team(team) => {
                        self.teams.insert(team.id, *team);
                    }
                    TeamEvent::TeamRemoved(id) => {
                        self.teams.remove(&id);
                    }
                    TeamEvent::Race(race) => {
                        self.races.insert(race.id, *race);
                    }
                    TeamEvent::RaceRemoved(id) => {
                        self.races.remove(&id);
                    }
                }
                changes.teams = true;
            }
            Event::Quota(board) => {
                self.quota = *board;
                changes.quota = true;
            }
            Event::Plugins(state) => {
                self.plugins = *state;
                changes.plugins = true;
            }
            Event::PluginStorage { plugin, storage } => {
                if let Some(p) = self.plugins.plugins.iter_mut().find(|p| p.id == plugin) {
                    p.ui.storage = storage;
                    changes.plugins = true;
                }
            }
            Event::PluginNotice { plugin, title, body } => changes.plugin_notices.push((plugin, title, body)),
            Event::CloneProgress(state) => {
                self.clones.insert(state.id, (*state).clone());
                changes.clones.retain(|c| c.id != state.id);
                changes.clones.push(*state);
            }
            Event::ProvidersState(state) => {
                self.provider_extras = Some(*state);
                changes.providers = true;
            }
            Event::DraftSaved { target, draft } => {
                if draft.is_empty() {
                    self.drafts.remove(&target);
                } else {
                    self.drafts.insert(target, *draft);
                }
                changes.drafts.insert(target);
            }
            Event::AutomationUpserted(automation) => {
                match self.automations.iter_mut().find(|a| a.id == automation.id) {
                    Some(slot) => *slot = *automation,
                    None => {
                        self.automations.push(*automation);
                        self.automations.sort_by_key(|a| a.id);
                    }
                }
                changes.automations = true;
            }
            Event::AutomationRemoved(id) => {
                self.automations.retain(|a| a.id != id);
                self.automation_runs.remove(&id);
                self.webhook_deliveries.remove(&id);
                changes.automations = true;
            }
            Event::AutomationRun(run) => {
                let runs = self.automation_runs.entry(run.automation).or_default();
                match runs.iter_mut().find(|r| r.id == run.id) {
                    Some(slot) => *slot = *run,
                    None => {
                        runs.insert(0, *run);
                        runs.truncate(KEEP_AUTOMATION_RUNS);
                    }
                }
                changes.automations = true;
            }
            // The delivery log is read on demand
            // (`AutomationCommand::Deliveries`); this says it grew.
            Event::WebhookDelivery(delivery) => {
                let list = self.webhook_deliveries.entry(delivery.automation).or_default();
                list.retain(|d| d.id != delivery.id);
                list.insert(0, *delivery);
                list.truncate(KEEP_AUTOMATION_RUNS);
                changes.automations = true;
            }
            Event::WorkflowRun(run) => {
                match self.workflow_runs.iter_mut().find(|r| r.id == run.id) {
                    Some(slot) => *slot = *run,
                    None => {
                        let at = self.workflow_runs.iter().position(|r| r.id < run.id).unwrap_or(self.workflow_runs.len());
                        self.workflow_runs.insert(at, *run);
                    }
                }
                let mut finished = 0;
                self.workflow_runs.retain(|r| {
                    if r.status.is_open() {
                        return true;
                    }
                    finished += 1;
                    finished <= KEEP_WORKFLOW_RUNS
                });
                changes.workflows = true;
            }
            Event::WorkflowDefs(defs) => {
                self.workflows = defs;
                changes.workflows = true;
            }
        }
    }
}

impl ClientState {
    /// The team a thread leads or works on.
    pub fn team_of(&self, thread: ThreadId) -> Option<&Team> {
        self.teams.values().find(|t| t.has_member(thread))
    }

    /// The race a thread is a candidate in.
    pub fn race_of(&self, thread: ThreadId) -> Option<&Race> {
        self.races.values().find(|r| r.candidate(thread).is_some())
    }
}

/// The thread whose timeline an event belongs to, if any.
fn timeline_thread(event: &Event) -> Option<ThreadId> {
    match event {
        Event::ItemUpserted { thread, .. }
        | Event::ItemDelta { thread, .. }
        | Event::ItemRemoved { thread, .. }
        | Event::TimelineMark { thread, .. } => Some(*thread),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str) -> Item {
        Item {
            id: ItemId::new(),
            turn: 1,
            status: ItemStatus::Streaming,
            body: ItemBody::Assistant { text: text.into() },
        }
    }

    fn events(events: Vec<Event>) -> Vec<Update> {
        vec![Update::Events(events.into_iter().map(|event| Envelope { seq: 1, event }).collect())]
    }

    #[test]
    fn a_settle_made_offline_shows_at_once_and_waits_to_sync() {
        let mut state = ClientState::default();
        let thread = Thread { id: ThreadId(4), pinned: true, ..Default::default() };
        state.apply(events(vec![Event::ThreadUpserted(Box::new(thread.clone()))]));
        let settle = ThreadPatch { settled: Some(true), ..Default::default() };
        assert!(ClientState::is_lifecycle_patch(&settle));
        assert!(!ClientState::is_lifecycle_patch(&ThreadPatch { title: Some("x".into()), ..Default::default() }));
        state.queue_while_offline(thread.id, settle.clone());
        let shown = &state.threads[&thread.id];
        assert!(shown.settled_ms.is_some() && !shown.pinned, "settled and unpinned at once");
        assert!(state.is_waiting_to_sync(thread.id));
        // The host's older record doesn't undo it while it waits.
        state.apply(events(vec![Event::ThreadUpserted(Box::new(thread.clone()))]));
        assert!(state.threads[&thread.id].settled_ms.is_some());
        assert_eq!(state.take_waiting_to_sync(), vec![(thread.id, settle)]);
        assert!(!state.is_waiting_to_sync(thread.id));
    }

    #[test]
    fn clones_are_tracked_while_they_run_and_reported_when_they_end() {
        let mut state = ClientState::default();
        let clone = |phase: ClonePhase, percent: Option<u8>| CloneState {
            id: 4,
            url: "https://github.com/a/b.git".into(),
            folder: "/code/b".into(),
            phase,
            stage: "Receiving objects".into(),
            percent,
            stalled: false,
        };
        let running = [clone(ClonePhase::Running, Some(10)), clone(ClonePhase::Running, Some(60))];
        let changes = state.apply(events(running.iter().cloned().map(|c| Event::CloneProgress(Box::new(c))).collect()));
        assert_eq!(changes.clones, vec![running[1].clone()], "the latest state of each, once");
        assert_eq!(state.clones.get(&4).and_then(|c| c.percent), Some(60));
        let done = clone(ClonePhase::Done(ProjectId(9)), Some(100));
        let changes = state.apply(events(vec![Event::CloneProgress(Box::new(done.clone()))]));
        assert_eq!(changes.clones, vec![done]);
        assert!(state.clones[&4].phase.is_over(), "an ended clone says how it ended");
    }

    #[test]
    fn deltas_append_and_report_only_their_item() {
        let mut state = ClientState::default();
        let thread = ThreadId::new();
        let first = item("Hello");
        state.set_timeline(thread, vec![first.clone()]);
        let changes = state.apply(events(vec![
            Event::ItemDelta { thread, item: first.id, delta: Delta::Text(", world".into()) },
            Event::ItemDelta { thread, item: first.id, delta: Delta::Text("!".into()) },
        ]));
        assert!(!changes.affects_shell(), "a delta must not re-render the sidebar");
        assert_eq!(changes.timelines[&thread], vec![ItemChange::Updated(0), ItemChange::Updated(0)]);
        assert_eq!(
            state.timeline(thread).unwrap().get(first.id).unwrap().body,
            ItemBody::Assistant { text: "Hello, world!".into() }
        );
    }

    #[test]
    fn late_items_are_inserted_in_order() {
        let mut state = ClientState::default();
        let thread = ThreadId::new();
        let (a, b, c) = (item("a"), item("b"), item("c"));
        state.set_timeline(thread, vec![a.clone(), c.clone()]);
        let changes = state.apply(events(vec![Event::ItemUpserted { thread, item: Box::new(b.clone()) }]));
        assert_eq!(changes.timelines[&thread], vec![ItemChange::Inserted(1)]);
        let ids: Vec<ItemId> = state.timeline(thread).unwrap().items().iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![a.id, b.id, c.id]);
        assert_eq!(state.timeline(thread).unwrap().position(c.id), Some(2));
    }

    #[test]
    fn events_for_closed_timelines_cost_nothing() {
        let mut state = ClientState::default();
        let thread = ThreadId::new();
        let changes = state.apply(events(vec![Event::ItemUpserted { thread, item: Box::new(item("x")) }]));
        assert!(changes.is_empty());
        assert!(state.timeline(thread).is_none());
    }

    #[test]
    fn live_status_reaches_the_glyph_and_clears() {
        let mut state = ClientState::default();
        let thread = Thread { id: ThreadId::new(), status: ThreadStatus::Running, ..Default::default() };
        let id = thread.id;
        let quiet = ThreadLive { liveness: Liveness::Quiet { since_ms: 1, tool: None }, last_signal_ms: 1, ..Default::default() };
        let changes = state.apply(vec![Update::Events(vec![
            Envelope { seq: 1, event: Event::ThreadUpserted(Box::new(thread.clone())) },
            Envelope { seq: 0, event: Event::ThreadLive { thread: id, live: Box::new(quiet) } },
        ])]);
        assert!(changes.affects_shell());
        assert_eq!(state.live_status(&thread), LiveStatus::Quiet);
        state.apply(vec![Update::Events(vec![Envelope { seq: 0, event: Event::ThreadLive { thread: id, live: Box::new(ThreadLive::default()) } }])]);
        assert_eq!(state.live_status(&thread), LiveStatus::Working);
        assert!(state.live.is_empty());
        let agent = TerminalAgent {
            term: TermId(7),
            agent: "claude".into(),
            state: AgentState::Working,
            evidence: Evidence::Hook,
            since_ms: 0,
            last_signal_ms: 0,
            detail: String::new(),
        };
        let changes = state.apply(vec![Update::Events(vec![Envelope { seq: 0, event: Event::TerminalAgent { term: TermId(7), agent: Some(Box::new(agent)) } }])]);
        assert_eq!(changes.terminal_agents, vec![TermId(7)]);
        assert!(state.terminal_agents.contains_key(&TermId(7)));
        state.apply(vec![Update::Events(vec![Envelope { seq: 0, event: Event::TerminalAgent { term: TermId(7), agent: None } }])]);
        assert!(state.terminal_agents.is_empty());

        // A terminal's foreground program labels its tab until it exits.
        let changes = state.apply(vec![Update::Events(vec![Envelope {
            seq: 0,
            event: Event::TerminalProcess { term: TermId(7), name: "vim".into() },
        }])]);
        assert_eq!(changes.terminal_processes, vec![TermId(7)]);
        assert_eq!(state.terminal_processes.get(&TermId(7)).map(String::as_str), Some("vim"));
        state.apply(vec![Update::Events(vec![Envelope { seq: 0, event: Event::TerminalExited { term: TermId(7), code: Some(0) } }])]);
        assert!(state.terminal_processes.is_empty());
    }

    #[test]
    fn live_usage_wins_until_the_turn_settles() {
        let mut state = ClientState::default();
        let mut thread = Thread { id: ThreadId::new(), status: ThreadStatus::Running, ..Default::default() };
        state.apply(events(vec![Event::ThreadUpserted(Box::new(thread.clone()))]));
        let live = Usage { context_tokens: 500, context_window: 1000, ..Default::default() };
        state.apply(events(vec![Event::UsageChanged { thread: thread.id, usage: live }]));
        assert_eq!(state.usage(thread.id).context_fill(), Some(0.5));
        thread.status = ThreadStatus::Idle;
        thread.usage = Usage { context_tokens: 600, context_window: 1000, ..Default::default() };
        state.apply(events(vec![Event::ThreadUpserted(Box::new(thread.clone()))]));
        assert_eq!(state.usage(thread.id).context_fill(), Some(0.6));
    }

    #[test]
    fn settings_come_from_the_snapshot_and_follow_events() {
        let mut state = ClientState::default();
        let mut settings = Settings::default();
        settings.appearance.ui_scale = 110;
        state.apply(vec![Update::Reset(Box::new(Snapshot { settings: Box::new(settings.clone()), ..Default::default() }))]);
        assert_eq!(state.settings, settings);
        settings.composer.submit = SubmitKey::ModEnter;
        let changes = state.apply(events(vec![Event::SettingsChanged(Box::new(settings.clone()))]));
        assert!(changes.settings && changes.affects_shell());
        assert_eq!(state.settings.composer.submit, SubmitKey::ModEnter);
    }

    #[test]
    fn a_read_only_connection_is_known_until_the_host_says_otherwise() {
        let mut state = ClientState::default();
        assert!(!state.read_only);
        let changes = state.apply(vec![Update::ReadOnly(true)]);
        assert!(state.read_only && changes.connection);
        state.apply(vec![Update::ReadOnly(false)]);
        assert!(!state.read_only);
    }

    #[test]
    fn thread_preferences_come_from_the_snapshot_and_follow_events() {
        let mut state = ClientState::default();
        let mut threads = ThreadsState::default();
        threads.prefs.multiline_rows = true;
        state.apply(vec![Update::Reset(Box::new(Snapshot { threads_state: Box::new(threads.clone()), ..Default::default() }))]);
        assert_eq!(state.threads_state, threads);
        threads.pinned_order = vec![ThreadId(4)];
        let changes = state.apply(events(vec![Event::Threads(Box::new(threads.clone()))]));
        assert!(changes.threads_state && changes.affects_shell());
        assert_eq!(state.threads_state.pinned_order, vec![ThreadId(4)]);
    }

    #[test]
    fn new_threads_follow_their_projects_defaults() {
        let mut state = ClientState::default();
        let project = ProjectId(3);
        let mut settings = Settings::default();
        settings.agents.default_access = Access::Readonly;
        settings.workspace.worktree_by_default = false;
        let snapshot = Snapshot {
            settings: Box::new(settings),
            defaults: ThreadConfig { model: "last".into(), ..Default::default() },
            project_access: vec![(project, Access::AutoEdit)],
            ..Default::default()
        };
        state.apply(vec![Update::Reset(Box::new(snapshot))]);
        assert_eq!(state.new_thread_config(None).access, Access::Readonly);
        assert_eq!(state.new_thread_config(Some(project)).access, Access::AutoEdit);
        let own = ThreadConfig { model: "own".into(), ..Default::default() };
        let config = ProjectConfig { default_config: Some(own), worktree_by_default: Some(true), ..Default::default() };
        let changes = state.apply(events(vec![Event::ProjectConfigChanged { project, config: Box::new(config) }]));
        assert!(changes.project_configs);
        assert_eq!(state.new_thread_config(Some(project)).model, "own");
        assert!(state.new_thread_on_worktree(Some(project)) && !state.new_thread_on_worktree(None));
        let changes = state.apply(events(vec![Event::ProjectAccess { project, access: None }]));
        assert!(changes.project_configs && changes.affects_shell());
        assert_eq!(state.new_thread_config(Some(project)).access, Access::Readonly, "back to the setting");
    }

    #[test]
    fn the_hosts_default_model_comes_before_the_last_used_and_after_the_projects() {
        let mut state = ClientState::default();
        let project = ProjectId(1);
        let snapshot = Snapshot { defaults: ThreadConfig { model: "last".into(), ..Default::default() }, ..Default::default() };
        state.apply(vec![Update::Reset(Box::new(snapshot))]);
        assert_eq!(state.new_thread_config(None).model, "last");
        let host = ThreadConfig { provider: ProviderKind::Codex, model: "host".into(), ..Default::default() };
        let prefs = AgentPrefsState { prefs: AgentPrefs { default_model: Some(host), ..Default::default() }, paused: None };
        let changes = state.apply(events(vec![Event::AgentPrefs(Box::new(prefs))]));
        assert!(changes.agent_prefs);
        assert_eq!((state.new_thread_config(None).provider, state.new_thread_config(None).model.as_str()), (ProviderKind::Codex, "host"));
        let own = ThreadConfig { model: "own".into(), ..Default::default() };
        let config = ProjectConfig { default_config: Some(own), ..Default::default() };
        state.apply(events(vec![Event::ProjectConfigChanged { project, config: Box::new(config) }]));
        assert_eq!(state.new_thread_config(Some(project)).model, "own");
    }

    #[test]
    fn checkouts_of_one_repository_fold_into_one_group_unless_kept_apart() {
        let mut state = ClientState::default();
        let project = |id: u64, path: &str, order| Project {
            id: ProjectId(id),
            name: path.rsplit('/').next().unwrap().into(),
            path: path.into(),
            order,
            scripts: ProjectScripts::default(),
            base_branch: None,
        };
        let identity = |root: &str| RepoIdentity { key: "github.com/o/app".into(), root: root.into(), worktree: root.starts_with("/wt"), ..Default::default() };
        let setup = |root: &str| ProjectSetup { scan: ProjectScan { identity: Some(identity(root)), ..Default::default() }, ..Default::default() };
        let snapshot = Snapshot {
            projects: vec![project(1, "/wt/app-topic", 1), project(2, "/code/app", 2), project(3, "/code/other", 3), project(4, "/code/app/web", 4)],
            project_setup: vec![(ProjectId(1), setup("/wt/app-topic")), (ProjectId(2), setup("/code/app")), (ProjectId(4), setup("/code/app"))],
            ..Default::default()
        };
        state.apply(vec![Update::Reset(Box::new(snapshot))]);
        // The repository's root checkout represents the group.
        assert_eq!(state.project_groups(), vec![(ProjectId(2), vec![ProjectId(2), ProjectId(1), ProjectId(4)]), (ProjectId(3), vec![ProjectId(3)])]);
        assert_eq!(state.group_of(ProjectId(1)), ProjectId(2));
        // A subfolder stays apart by folder; one checkout opts out.
        let mut apart = setup("/wt/app-topic");
        apart.settings.grouping = Some(ProjectGrouping::Separate);
        state.apply(events(vec![
            Event::ProjectDefaults(Box::new(ProjectDefaults { grouping: Some(ProjectGrouping::RepositoryPath), ..Default::default() })),
            Event::ProjectSetup { project: ProjectId(1), setup: Box::new(apart) },
        ]));
        assert_eq!(
            state.project_groups(),
            vec![(ProjectId(1), vec![ProjectId(1)]), (ProjectId(2), vec![ProjectId(2)]), (ProjectId(3), vec![ProjectId(3)]), (ProjectId(4), vec![ProjectId(4)])]
        );
    }

    #[test]
    fn a_fetch_loses_nothing_and_doubles_nothing_in_either_order() {
        let thread = ThreadId::new();
        let first = item("Hel");
        let delta = |text: &str| Event::ItemDelta { thread, item: first.id, delta: Delta::Text(text.into()) };
        let snapshot_text = |state: &ClientState| match &state.timeline(thread).unwrap().items()[0].body {
            ItemBody::Assistant { text } => text.clone(),
            _ => panic!(),
        };

        // Stream first: "lo" is before the mark (already in the reply),
        // ", world" after it (must be applied once).
        let mut state = ClientState::default();
        state.begin_fetch(thread);
        state.apply(events(vec![delta("lo"), Event::TimelineMark { thread, mark: 7 }, delta(", world")]));
        assert!(state.timeline(thread).is_none());
        let reply = Item { body: ItemBody::Assistant { text: "Hello".into() }, ..first.clone() };
        assert!(state.finish_fetch(thread, vec![reply.clone()], 7));
        assert_eq!(snapshot_text(&state), "Hello, world");

        // Reply first: it waits for its mark; later events then apply live.
        let mut state = ClientState::default();
        state.begin_fetch(thread);
        assert!(!state.finish_fetch(thread, vec![reply], 7));
        let changes = state.apply(events(vec![delta("lo"), Event::TimelineMark { thread, mark: 7 }, delta(", world")]));
        assert_eq!(changes.loaded, vec![thread]);
        state.apply(events(vec![delta("!")]));
        assert_eq!(snapshot_text(&state), "Hello, world!");
    }

    fn turn_item(turn: u32, text: &str) -> Item {
        Item { id: ItemId::new(), turn, status: ItemStatus::Done, body: ItemBody::Assistant { text: text.into() } }
    }

    fn page(items: Vec<Item>, mark: u64, first_turn: u32, earlier: bool) -> TimelinePage {
        TimelinePage { items, mark, first_turn, earlier }
    }

    fn texts(state: &ClientState, thread: ThreadId) -> Vec<String> {
        state
            .timeline(thread)
            .unwrap()
            .items()
            .iter()
            .map(|i| match &i.body {
                ItemBody::Assistant { text } => text.clone(),
                _ => String::new(),
            })
            .collect()
    }

    #[test]
    fn a_tail_page_leaves_older_turns_to_the_page_that_brings_them() {
        let thread = ThreadId::new();
        let (old, recent) = (turn_item(1, "old"), turn_item(2, "recent"));
        let mut state = ClientState::default();
        state.begin_fetch(thread);
        state.apply(events(vec![Event::TimelineMark { thread, mark: 1 }]));
        assert!(state.finish_fetch_page(thread, page(vec![recent.clone()], 1, 2, true)));
        assert_eq!(state.timeline(thread).unwrap().earlier(), Some(2));
        // An update to turn 1, not loaded, is not mistaken for a new item.
        let changes = state.apply(events(vec![Event::ItemUpserted {
            thread,
            item: Box::new(Item { body: ItemBody::Assistant { text: "old, edited".into() }, ..old.clone() }),
        }]));
        assert!(changes.timelines.is_empty());
        assert_eq!(texts(&state, thread), vec!["recent"]);
        // A new item of the running turn is.
        let new = turn_item(3, "new");
        state.apply(events(vec![Event::ItemUpserted { thread, item: Box::new(new) }]));
        assert_eq!(texts(&state, thread), vec!["recent", "new"]);
    }

    #[test]
    fn an_earlier_page_slots_in_before_and_keeps_updates_made_while_it_travelled() {
        let thread = ThreadId::new();
        let (one, two, three) = (turn_item(1, "one"), turn_item(2, "two"), turn_item(3, "three"));
        let edited = |item: &Item, text: &str| Event::ItemUpserted {
            thread,
            item: Box::new(Item { body: ItemBody::Assistant { text: text.into() }, ..item.clone() }),
        };
        for reply_first in [false, true] {
            let mut state = ClientState::default();
            state.begin_fetch(thread);
            state.apply(events(vec![Event::TimelineMark { thread, mark: 1 }]));
            state.finish_fetch_page(thread, page(vec![three.clone()], 1, 3, true));

            state.begin_earlier(thread);
            let reply = page(vec![one.clone(), Item { body: ItemBody::Assistant { text: "two v2".into() }, ..two.clone() }], 9, 1, false);
            if reply_first {
                assert!(!state.finish_earlier(thread, reply.clone()), "it waits for its mark");
                assert!(state.paging_earlier(thread), "still on its way");
            }
            // "two v2" was read into the page; "two v3" came after it.
            let changes = state.apply(events(vec![
                edited(&two, "two v2"),
                Event::TimelineMark { thread, mark: 9 },
                edited(&two, "two v3"),
                edited(&three, "three v2"),
            ]));
            if !reply_first {
                assert_eq!(texts(&state, thread), vec!["three v2"], "held until the page is in");
                assert!(changes.earlier.is_empty());
                assert!(state.finish_earlier(thread, reply));
            } else {
                assert_eq!(changes.earlier, vec![thread]);
            }
            assert_eq!(texts(&state, thread), vec!["one", "two v3", "three v2"]);
            assert_eq!(state.timeline(thread).unwrap().earlier(), None, "the first turn is in");
            assert!(!state.paging_earlier(thread));
        }
    }
}
