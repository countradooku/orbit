//! The host's agent preferences ([`AgentPrefs`]): kept in
//! `<data>/agent-prefs.bin` beside the logs (one version byte, then the
//! record in Orbit's wire format), sent in the snapshot and as
//! [`Event::AgentPrefs`], and applied where they matter:
//!
//! * **New threads** ([`Orchestrator::agent_new_thread_config`]): a thread
//!   whose agent is switched off (everywhere, or for its project) or out of
//!   usage starts on the fallback model instead, the project's own first.
//! * **Turns** ([`Orchestrator::agent_turn_allowed`]): a turn doesn't start
//!   on an agent switched off for the thread's project; turns already
//!   running finish.
//! * **Sessions** ([`Orchestrator::agent_session_tools`]): the MCP servers
//!   and hidden skills of the thread's project, with secret values read
//!   from the keychain.
//! * **Power** ([`Orchestrator::agent_power_tick`]): the power state is read
//!   off the engine thread at the chosen interval, and background activity
//!   (pull request checks, fetches, update checks, usage reads) pauses while
//!   a chosen condition holds. Agents' turns never pause.

use std::path::Path;
use std::time::{Duration, Instant};

use orbit_proto::*;

use super::orchestrator::{CommandResult, Internal, Orchestrator};
use crate::provider::McpServer;

pub(crate) const FILE: &str = "agent-prefs.bin";
const VERSION: u8 = 1;

/// The engine's part of the agent preferences.
#[derive(Default)]
pub(crate) struct AgentPrefsEngine {
    loaded: bool,
    prefs: AgentPrefs,
    power: PowerState,
    /// A client said its device is in low-power mode.
    client_low_power: bool,
    paused: Option<PauseReason>,
    next_power_read: Option<Instant>,
    reading_power: bool,
    /// Reads the power state (blocking; run off the engine thread).
    /// Tests replace it.
    pub(crate) power_reader: Option<fn() -> PowerState>,
    /// Idle Claude Code threads to compact: when (Unix ms) and after which
    /// turn. Kept in memory: a restart skips them.
    pub(crate) idle_compactions: std::collections::HashMap<ThreadId, (u64, u32)>,
    /// Threads whose `/compact` Orbit sent, so that turn schedules none.
    compacting: std::collections::HashSet<ThreadId>,
}

#[cfg(test)]
impl AgentPrefsEngine {
    /// Makes the next tick read the power state.
    pub(crate) fn next_power_read_now(&mut self) {
        self.next_power_read = None;
    }
}

fn load(path: &Path) -> AgentPrefs {
    let Ok(bytes) = std::fs::read(path) else { return AgentPrefs::default() };
    match bytes.split_first() {
        Some((&VERSION, rest)) => decode::<AgentPrefs>(rest).map(AgentPrefs::sanitized).unwrap_or_else(|e| {
            log::warn!("{}: unreadable ({e}); using the defaults", path.display());
            AgentPrefs::default()
        }),
        _ => AgentPrefs::default(),
    }
}

fn save(path: &Path, prefs: &AgentPrefs) -> std::io::Result<()> {
    let mut bytes = vec![VERSION];
    encode_into(prefs, &mut bytes);
    let tmp = path.with_extension("bin.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// The keychain account of a server's secrets: the host's, or a project's.
fn secret_account(project: Option<ProjectId>) -> String {
    match project {
        Some(p) => format!("mcp-{}", p.0),
        None => "mcp-host".to_owned(),
    }
}

fn secret_key(server: &str, var: &str) -> String {
    format!("{server}.{var}")
}

impl Orchestrator {
    fn agent_prefs_engine(&mut self) -> &mut AgentPrefsEngine {
        if !self.agent_prefs.loaded {
            self.agent_prefs.loaded = true;
            self.agent_prefs.prefs = load(&self.store.dir().join(FILE));
        }
        &mut self.agent_prefs
    }

    /// The preferences in force.
    pub(crate) fn agent_prefs(&mut self) -> &AgentPrefs {
        &self.agent_prefs_engine().prefs
    }

    /// What the snapshot and events carry.
    pub(crate) fn agent_prefs_state(&mut self) -> AgentPrefsState {
        let engine = self.agent_prefs_engine();
        AgentPrefsState { prefs: engine.prefs.clone(), paused: engine.paused }
    }

    /// For the snapshot, which can't load the file: the state once loaded
    /// (the engine loads it when it starts).
    pub(crate) fn agent_prefs_snapshot(&self) -> AgentPrefsState {
        AgentPrefsState { prefs: self.agent_prefs.prefs.clone(), paused: self.agent_prefs.paused }
    }

    fn agent_prefs_changed(&mut self) {
        let state = self.agent_prefs_state();
        self.emit(Event::AgentPrefs(Box::new(state)));
    }

    pub(crate) fn agent_prefs_command(&mut self, command: AgentPrefsCommand) -> CommandResult {
        match command {
            AgentPrefsCommand::Get => {}
            AgentPrefsCommand::Set(prefs) => self.agent_prefs_set(*prefs)?,
            AgentPrefsCommand::ClientLowPower { low } => {
                self.agent_prefs_engine().client_low_power = low;
                self.agent_power_apply();
            }
        }
        Ok(Reply::AgentPrefs(Box::new(self.agent_prefs_state())))
    }

    fn agent_prefs_set(&mut self, prefs: AgentPrefs) -> Result<(), String> {
        let mut prefs = prefs.sanitized();
        let old = self.agent_prefs().clone();
        // Secret values go to the keychain; the record keeps their names.
        let secrets = self.providers_extra.secrets();
        let stash = |project: Option<ProjectId>, server: &str, transport: &mut McpTransport| -> Result<(), String> {
            let account = secret_account(project);
            for var in transport.vars_mut() {
                let key = secret_key(server, &var.name);
                if var.secret && !var.value.is_empty() {
                    secrets.set(&account, &key, &var.value)?;
                    var.value.clear();
                    var.stored = true;
                } else if var.secret {
                    var.stored = secrets.has(&account, &key);
                }
            }
            Ok(())
        };
        for server in &mut prefs.mcp_servers {
            stash(None, &server.name, &mut server.transport)?;
        }
        for project in &mut prefs.projects {
            let id = project.project;
            for server in &mut project.mcp_servers {
                if let Some(t) = &mut server.transport {
                    stash(Some(id), &server.name, t)?;
                }
            }
        }
        // Secrets of variables that went (or stopped being secret).
        let kept = |p: &AgentPrefs, project: Option<ProjectId>| -> Vec<(String, String)> {
            let mut out = Vec::new();
            let mut add = |server: &str, t: &McpTransport| {
                out.extend(t.vars().iter().filter(|v| v.secret).map(|v| (server.to_owned(), v.name.clone())));
            };
            match project {
                None => p.mcp_servers.iter().for_each(|s| add(&s.name, &s.transport)),
                Some(id) => {
                    if let Some(own) = p.project(id) {
                        for s in &own.mcp_servers {
                            if let Some(t) = &s.transport {
                                add(&s.name, t);
                            }
                        }
                    }
                }
            }
            out
        };
        let mut scopes: Vec<Option<ProjectId>> = vec![None];
        scopes.extend(old.projects.iter().map(|p| Some(p.project)));
        for scope in scopes {
            let now = kept(&prefs, scope);
            for (server, var) in kept(&old, scope) {
                if !now.contains(&(server.clone(), var.clone())) {
                    let _ = secrets.delete(&secret_account(scope), &secret_key(&server, &var));
                }
            }
        }
        if prefs == old {
            return Ok(());
        }
        save(&self.store.dir().join(FILE), &prefs).map_err(|e| format!("Couldn’t save the agent preferences: {e}"))?;
        self.agent_prefs.prefs = prefs;
        // A new pause condition is read at once.
        self.agent_prefs.next_power_read = None;
        self.agent_prefs_changed();
        self.agent_power_apply();
        Ok(())
    }

    // ── New threads and turns ────────────────────────────────────────────

    /// Whether `config`'s agent can take a new thread in `project`: it is
    /// switched on, on for the project, and not out of usage.
    fn agent_available(&mut self, project: Option<ProjectId>, config: &ThreadConfig) -> bool {
        let instance = self.instance_of(config);
        if !instance.enabled || !self.agent_prefs().provider_enabled(project, &instance.id) {
            return false;
        }
        let board = self.usage_board();
        !board.account(&instance.id).is_some_and(|a| a.limited(now_ms()))
    }

    /// The config a new thread in `project` starts with: `config`, else the
    /// fallback model when `config`'s agent can't take it and the fallback's
    /// can.
    pub(crate) fn agent_new_thread_config(&mut self, project: Option<ProjectId>, config: ThreadConfig) -> ThreadConfig {
        if self.agent_available(project, &config) {
            return config;
        }
        match self.agent_prefs().fallback_for(project).cloned() {
            Some(mut fallback) if !fallback.same_instance(&config) && self.agent_available(project, &fallback) => {
                // The thread keeps its mode and access.
                fallback.mode = config.mode;
                fallback.access = config.access;
                fallback
            }
            _ => config,
        }
    }

    /// Why a new turn can't start on `thread`'s agent, if it can't.
    pub(crate) fn agent_turn_allowed(&mut self, thread: &Thread) -> Result<(), String> {
        let instance = self.instance_of(&thread.config);
        if self.agent_prefs().provider_enabled(thread.project, &instance.id) {
            return Ok(());
        }
        let name = self.display_name(&instance);
        Err(format!("{name} is switched off for this project. Pick another agent for this thread, or switch {name} on in the project’s settings."))
    }

    // ── Sessions ─────────────────────────────────────────────────────────

    /// The MCP servers and hidden skills a session of `thread` gets.
    pub(crate) fn agent_session_tools(&mut self, thread: &Thread) -> (Vec<McpServer>, Vec<String>) {
        let prefs = self.agent_prefs().clone();
        let servers = prefs.servers_for(thread.project);
        let skills = prefs.skills_off_for(thread.project);
        let secrets = (!servers.is_empty()).then(|| self.providers_extra.secrets());
        let own = thread.project.and_then(|p| prefs.project(p));
        let mut out = Vec::new();
        for server in servers {
            // A project's replacement keeps its secrets under the project.
            let scope = own.filter(|p| p.mcp_servers.iter().any(|o| o.name == server.name && o.transport.is_some())).map(|p| p.project);
            let account = secret_account(scope);
            let value = |var: &McpVar| -> Option<(String, String)> {
                if var.secret {
                    match secrets.as_ref().map(|s| s.get(&account, &secret_key(&server.name, &var.name))) {
                        Some(Ok(Some(v))) => Some((var.name.clone(), v)),
                        Some(Err(e)) => {
                            log::warn!("mcp: couldn’t read the secret {} of {}: {e}", var.name, server.name);
                            None
                        }
                        _ => None,
                    }
                } else {
                    Some((var.name.clone(), var.value.clone()))
                }
            };
            let entry = match &server.transport {
                McpTransport::Stdio { command, args, env } => McpServer {
                    name: server.name.clone(),
                    command: command.into(),
                    args: args.clone(),
                    env: env.iter().filter_map(value).collect(),
                    url: None,
                    headers: Vec::new(),
                    config_file: None,
                },
                McpTransport::Http { url, headers } => McpServer {
                    name: server.name.clone(),
                    command: Default::default(),
                    args: Vec::new(),
                    env: Vec::new(),
                    url: Some(url.clone()),
                    headers: headers.iter().filter_map(value).collect(),
                    config_file: None,
                },
            };
            out.push(entry);
        }
        (out, skills)
    }

    // ── Idle compaction ──────────────────────────────────────────────────

    /// A turn ended: schedules (or drops) the thread's idle compaction.
    pub(crate) fn agent_turn_ended(&mut self, thread: ThreadId, turn: u32, completed: bool, context_tokens: u64, ended_ms: u64) {
        let engine = self.agent_prefs_engine();
        engine.idle_compactions.remove(&thread);
        // Never compact a compaction: one idle spell compacts at most once.
        if engine.compacting.remove(&thread) || !completed {
            return;
        }
        let mode = engine.prefs.idle_compaction;
        let Some(t) = self.store.thread(thread).cloned() else { return };
        if t.config.provider != ProviderKind::Claude {
            return;
        }
        // An hour's cache on a subscription (the account names a plan),
        // five minutes with an API key.
        let instance = self.instance_of(&t.config).id;
        let subscription = self.providers.iter().find(|p| p.instance_id() == instance).and_then(|p| p.account.as_deref()).is_some_and(|a| a.contains('('));
        if let Some(due) = idle_compaction_due(mode, context_tokens, ended_ms, subscription) {
            self.agent_prefs.idle_compactions.insert(thread, (due, turn));
        }
    }

    /// Sends `/compact` to idle threads whose time came, if they are still
    /// idle, on their last turn, and not archived, settled or snoozed.
    pub(crate) fn agent_idle_compaction_tick(&mut self, now: u64) {
        if self.agent_prefs.idle_compactions.is_empty() {
            return;
        }
        let due: Vec<(ThreadId, u32)> =
            self.agent_prefs.idle_compactions.iter().filter(|(_, (at, _))| *at <= now).map(|(t, (_, turn))| (*t, *turn)).collect();
        for (thread, turn) in due {
            self.agent_prefs.idle_compactions.remove(&thread);
            let Some(t) = self.store.thread(thread) else { continue };
            let busy = self.runtimes.get(&thread).is_some_and(|r| r.turn.is_some() || !r.queue.is_empty());
            let away = t.archived || t.settled_ms.is_some() || t.snoozed_until.is_some_and(|s| s > now);
            if busy || away || t.turns != turn || t.status != ThreadStatus::Idle || self.agent_prefs.prefs.idle_compaction != IdleCompaction::BeforeCacheExpires {
                continue;
            }
            self.agent_prefs.compacting.insert(thread);
            if let Err(e) = self.send(thread, "/compact".to_owned(), Vec::new(), false) {
                self.agent_prefs.compacting.remove(&thread);
                log::info!("idle compaction of {thread} skipped: {e}");
            }
        }
    }

    // ── Power ────────────────────────────────────────────────────────────

    /// Whether background activity is paused now.
    pub(crate) fn background_paused(&self) -> bool {
        self.agent_prefs.paused.is_some()
    }

    /// Reads the power state when it is due (off the engine thread).
    pub(crate) fn agent_power_tick(&mut self) {
        let now = Instant::now();
        let engine = self.agent_prefs_engine();
        let power = engine.prefs.power.clone();
        if !power.watches_host() {
            if engine.power != PowerState::default() {
                engine.power = PowerState::default();
                self.agent_power_apply();
            }
            return;
        }
        if engine.reading_power || engine.next_power_read.is_some_and(|t| now < t) {
            return;
        }
        // Read more often while agents work.
        let busy = self.runtimes.values().any(|r| r.turn.is_some());
        let engine = &mut self.agent_prefs;
        let secs = if busy { power.active_interval_s } else { power.idle_interval_s };
        engine.next_power_read = Some(now + Duration::from_secs(u64::from(secs)));
        let reader = engine.power_reader.unwrap_or(crate::power::read);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            // Driven by hand (tests): read in place.
            let state = reader();
            self.agent_power_read(state);
            return;
        };
        engine.reading_power = true;
        let tx = self.internal_tx.clone();
        runtime.spawn(async move {
            let state = tokio::task::spawn_blocking(reader).await.unwrap_or_default();
            let _ = tx.send(Internal::Run(Box::new(move |o| o.agent_power_read(state))));
        });
    }

    fn agent_power_read(&mut self, state: PowerState) {
        let engine = &mut self.agent_prefs;
        engine.reading_power = false;
        engine.power = state;
        self.agent_power_apply();
    }

    /// Recomputes the pause and tells clients when it changed.
    fn agent_power_apply(&mut self) {
        let engine = self.agent_prefs_engine();
        let paused = engine.prefs.power.pause_reason(&engine.power, engine.client_low_power);
        if paused == engine.paused {
            return;
        }
        engine.paused = paused;
        match paused {
            Some(reason) => log::info!("background activity paused: {}", reason.label()),
            None => log::info!("background activity resumed"),
        }
        self.agent_prefs_changed();
        if paused.is_none() {
            // What paused picks up again.
            self.ensure_fetch_loop();
        }
    }
}
