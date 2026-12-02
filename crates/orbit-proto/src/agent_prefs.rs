//! Host-kept agent preferences that the logged [`crate::Settings`] don't
//! carry: the default and fallback model for new threads, which models the
//! picker hides and in what order it lists them, MCP servers and skills
//! every agent session gets (with each project's overrides), which agents a
//! project may start turns on, when background activity pauses for power,
//! and the host's icon.
//!
//! The engine keeps them in `<data>/agent-prefs.bin` (one version byte,
//! then the record in Orbit's wire format), so the logged settings keep
//! their layout. Clients read them from the snapshot and
//! [`crate::Event::AgentPrefs`], and change them with
//! [`AgentPrefsCommand`].
//!
//! Secret values of MCP servers (a token in a header, an API key in the
//! environment) never travel in this record: a variable marked
//! [`McpVar::secret`] has its value moved to the system keychain when it is
//! saved, and goes out with an empty value and [`McpVar::stored`] set.

use bitcode::{Decode, Encode};

use crate::ids::ProjectId;
use crate::model::ThreadConfig;

/// MCP servers kept at most, host-wide or per project.
pub const MAX_MCP_SERVERS: usize = 64;
/// Skill names kept at most, host-wide or per project.
pub const MAX_SKILLS: usize = 256;
/// The bounds of the power monitor's intervals, in seconds.
pub const POWER_INTERVAL_MIN: u32 = 5;
pub const POWER_INTERVAL_MAX: u32 = 3_600;

/// Changes to [`AgentPrefs`]. Every command replies
/// [`crate::Reply::AgentPrefs`] with the record now in force.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum AgentPrefsCommand {
    /// The record now in force.
    Get,
    /// Replaces the whole record (sanitized). A secret MCP variable sent
    /// with an empty value keeps the value stored for it; with a value, the
    /// value replaces it in the keychain.
    Set(Box<AgentPrefs>),
    /// The client's device is (or no longer is) in low-power mode; with
    /// [`PowerPrefs::pause_when_client_low_power`], background activity
    /// pauses while any client says so.
    ClientLowPower { low: bool },
}

/// What [`AgentPrefsCommand`] answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AgentPrefsState {
    pub prefs: AgentPrefs,
    /// Why background activity is paused now; `None` while it runs.
    pub paused: Option<PauseReason>,
}

/// The preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AgentPrefs {
    /// The agent, model and options a new thread starts with on this host,
    /// unless its project has its own; `None` follows the last used.
    pub default_model: Option<ThreadConfig>,
    /// What a new thread starts with instead when the default's agent is
    /// out of usage, switched off, or switched off for the project.
    pub fallback_model: Option<ThreadConfig>,
    /// Per agent instance: models the picker hides and the order it lists
    /// them in.
    pub models: Vec<ModelPrefs>,
    /// MCP servers added to every agent session on this host.
    pub mcp_servers: Vec<McpServerConfig>,
    /// Skills (by the name agents invoke them with) hidden from every
    /// agent and from the slash and `$` menus.
    pub disabled_skills: Vec<String>,
    /// Each project's overrides.
    pub projects: Vec<ProjectAgentPrefs>,
    /// When background activity pauses.
    pub power: PowerPrefs,
    /// What the host is drawn as in the host switcher and title bar;
    /// `None` draws the artwork made from its name.
    pub host_icon: Option<HostIcon>,
    /// When an idle Claude Code thread with a long context is compacted.
    pub idle_compaction: IdleCompaction,
}

/// When an idle Claude Code thread is compacted (T3 Code's idle
/// compaction).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum IdleCompaction {
    /// When you come back: a long session idle past its cache offers to
    /// compact before the next message.
    #[default]
    OnReturn,
    /// Orbit sends `/compact` shortly before the prompt cache of the last
    /// request expires, while compacting is still cheap.
    BeforeCacheExpires,
    /// Never.
    Off,
}

impl IdleCompaction {
    pub const ALL: [IdleCompaction; 3] = [IdleCompaction::OnReturn, IdleCompaction::BeforeCacheExpires, IdleCompaction::Off];

    pub fn label(self) -> &'static str {
        match self {
            IdleCompaction::OnReturn => "When you return",
            IdleCompaction::BeforeCacheExpires => "Before the cache expires",
            IdleCompaction::Off => "Never",
        }
    }
}

/// Contexts below this many tokens are never compacted when idle: a cold
/// re-read of them is cheap.
pub const IDLE_COMPACTION_MIN_TOKENS: u64 = 200_000;
/// How long before the prompt cache expires the compaction is sent.
pub const IDLE_COMPACTION_LEAD_MS: u64 = 2 * 60_000;

/// When an idle thread whose last turn ended at `ended_ms` with
/// `context_tokens` of context is compacted, if it is: before the prompt
/// cache expires (an hour on a subscription, five minutes with an API key).
pub fn idle_compaction_due(mode: IdleCompaction, context_tokens: u64, ended_ms: u64, subscription: bool) -> Option<u64> {
    if mode != IdleCompaction::BeforeCacheExpires || context_tokens < IDLE_COMPACTION_MIN_TOKENS {
        return None;
    }
    let ttl = if subscription { 60 * 60_000 } else { 5 * 60_000 };
    Some(ended_ms + ttl - IDLE_COMPACTION_LEAD_MS)
}

impl AgentPrefs {
    /// The record with every invariant enforced. Idempotent.
    pub fn sanitized(mut self) -> Self {
        self.models.iter_mut().for_each(ModelPrefs::sanitize);
        self.models.retain(|m| !m.instance.is_empty() && !(m.hidden.is_empty() && m.order.is_empty()));
        dedup_by(&mut self.models, |m| m.instance.clone());
        self.mcp_servers = sanitize_servers(std::mem::take(&mut self.mcp_servers));
        self.disabled_skills = sanitize_names(std::mem::take(&mut self.disabled_skills));
        for project in &mut self.projects {
            project.sanitize();
        }
        self.projects.retain(|p| !p.is_empty());
        dedup_by(&mut self.projects, |p| p.project);
        self.projects.sort_by_key(|p| p.project.0);
        self.power.sanitize();
        self
    }

    pub fn project(&self, project: ProjectId) -> Option<&ProjectAgentPrefs> {
        self.projects.iter().find(|p| p.project == project)
    }

    /// A project's overrides, created on first use.
    pub fn project_mut(&mut self, project: ProjectId) -> &mut ProjectAgentPrefs {
        let ix = match self.projects.iter().position(|p| p.project == project) {
            Some(ix) => ix,
            None => {
                self.projects.push(ProjectAgentPrefs { project, ..Default::default() });
                self.projects.len() - 1
            }
        };
        &mut self.projects[ix]
    }

    pub fn model_prefs(&self, instance: &str) -> Option<&ModelPrefs> {
        self.models.iter().find(|m| m.instance == instance)
    }

    /// An instance's model preferences, created on first use.
    pub fn model_prefs_mut(&mut self, instance: &str) -> &mut ModelPrefs {
        let ix = match self.models.iter().position(|m| m.instance == instance) {
            Some(ix) => ix,
            None => {
                self.models.push(ModelPrefs { instance: instance.to_owned(), ..Default::default() });
                self.models.len() - 1
            }
        };
        &mut self.models[ix]
    }

    /// Whether new turns may start on `instance` in `project`.
    pub fn provider_enabled(&self, project: Option<ProjectId>, instance: &str) -> bool {
        project.and_then(|p| self.project(p)).is_none_or(|p| !p.disabled_providers.iter().any(|i| i == instance))
    }

    /// The fallback for new threads in `project`: its own, else the host's.
    pub fn fallback_for(&self, project: Option<ProjectId>) -> Option<&ThreadConfig> {
        project.and_then(|p| self.project(p)).and_then(|p| p.fallback_model.as_ref()).or(self.fallback_model.as_ref())
    }

    /// The MCP servers a session in `project` gets: the host's, with the
    /// project's switches and replacements applied, enabled ones only, in
    /// name order.
    pub fn servers_for(&self, project: Option<ProjectId>) -> Vec<McpServerConfig> {
        let mut servers: Vec<McpServerConfig> = self.mcp_servers.clone();
        if let Some(own) = project.and_then(|p| self.project(p)) {
            for o in &own.mcp_servers {
                match (servers.iter_mut().find(|s| s.name == o.name), &o.transport) {
                    (Some(s), Some(t)) => {
                        s.transport = t.clone();
                        s.enabled = o.enabled;
                    }
                    (Some(s), None) => s.enabled = o.enabled,
                    (None, Some(t)) => servers.push(McpServerConfig { name: o.name.clone(), enabled: o.enabled, transport: t.clone() }),
                    (None, None) => {}
                }
            }
        }
        servers.retain(|s| s.enabled);
        servers.sort_by(|a, b| a.name.cmp(&b.name));
        servers
    }

    /// The skills hidden in `project`: the host's, with the project's
    /// switches applied, in name order.
    pub fn skills_off_for(&self, project: Option<ProjectId>) -> Vec<String> {
        let mut off: Vec<String> = self.disabled_skills.clone();
        if let Some(own) = project.and_then(|p| self.project(p)) {
            for (name, disabled) in &own.skills {
                off.retain(|n| !n.eq_ignore_ascii_case(name));
                if *disabled {
                    off.push(name.clone());
                }
            }
        }
        off.sort_by_key(|n| n.to_lowercase());
        off
    }

    /// Whether `name` (a slash command or skill, with or without its `/` or
    /// `$`) is hidden in `project`.
    pub fn skill_hidden(&self, project: Option<ProjectId>, name: &str) -> bool {
        let name = name.trim_start_matches(['/', '$']);
        self.skills_off_for(project).iter().any(|n| n.eq_ignore_ascii_case(name))
    }
}

/// One instance's model list preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ModelPrefs {
    /// The agent instance id.
    pub instance: String,
    /// Model slugs the picker leaves out (the default model's slug is
    /// empty, and can't be hidden). A thread already on a hidden model
    /// keeps it.
    pub hidden: Vec<String>,
    /// Model slugs listed first, in this order; the rest follow in the
    /// agent's order.
    pub order: Vec<String>,
}

impl ModelPrefs {
    fn sanitize(&mut self) {
        self.instance = self.instance.trim().to_owned();
        self.hidden = sanitize_slugs(std::mem::take(&mut self.hidden));
        self.order = sanitize_slugs(std::mem::take(&mut self.order));
    }

    pub fn is_hidden(&self, slug: &str) -> bool {
        !slug.is_empty() && self.hidden.iter().any(|h| h == slug)
    }

    /// Sorts `items` (each with its slug) by the chosen order: slugs in
    /// [`Self::order`] first, in that order, then the rest as they were.
    pub fn arrange<T>(&self, items: &mut [T], slug: impl Fn(&T) -> &str) {
        let rank = |s: &str| self.order.iter().position(|o| o == s).unwrap_or(usize::MAX);
        items.sort_by_key(|item| rank(slug(item)));
    }

    /// Moves `slug` one place up (`delta < 0`) or down among `listed` (the
    /// slugs as the picker lists them now), writing the whole order.
    pub fn nudge(&mut self, listed: &[String], slug: &str, delta: i32) {
        let mut order: Vec<String> = listed.to_vec();
        let Some(ix) = order.iter().position(|s| s == slug) else { return };
        let to = (ix as i64 + delta as i64).clamp(0, order.len() as i64 - 1) as usize;
        let item = order.remove(ix);
        order.insert(to, item);
        self.order = order;
    }
}

/// A project's overrides of the host's agent preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectAgentPrefs {
    pub project: ProjectId,
    /// Agent instances no new turn starts on in this project. Turns that
    /// run finish; a thread on one asks to switch agent before it sends.
    pub disabled_providers: Vec<String>,
    /// Overrides the host's [`AgentPrefs::fallback_model`].
    pub fallback_model: Option<ThreadConfig>,
    /// Added servers, replacements of the host's (same name, with a
    /// transport) and switches of the host's (no transport).
    pub mcp_servers: Vec<McpServerOverride>,
    /// Skill switches: `true` hides the skill in this project, `false`
    /// shows one the host hides. A name not listed inherits.
    pub skills: Vec<(String, bool)>,
}

impl ProjectAgentPrefs {
    fn sanitize(&mut self) {
        self.disabled_providers = sanitize_slugs(std::mem::take(&mut self.disabled_providers));
        let mut seen: Vec<String> = Vec::new();
        self.mcp_servers.retain_mut(|o| {
            o.name = o.name.trim().to_owned();
            if let Some(t) = &mut o.transport {
                t.sanitize();
            }
            let fresh = is_server_name(&o.name) && !seen.contains(&o.name);
            seen.push(o.name.clone());
            fresh
        });
        self.mcp_servers.truncate(MAX_MCP_SERVERS);
        let mut seen: Vec<String> = Vec::new();
        self.skills.retain_mut(|(name, _)| {
            *name = name.trim().trim_start_matches(['/', '$']).to_owned();
            let key = name.to_lowercase();
            let fresh = !name.is_empty() && !seen.contains(&key);
            seen.push(key);
            fresh
        });
        self.skills.truncate(MAX_SKILLS);
    }

    pub fn is_empty(&self) -> bool {
        self.disabled_providers.is_empty() && self.fallback_model.is_none() && self.mcp_servers.is_empty() && self.skills.is_empty()
    }
}

/// An MCP server every agent session gets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct McpServerConfig {
    /// The name agents know it by (`github`): letters, digits, `-` and `_`.
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
}

/// A project's change to one server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct McpServerOverride {
    pub name: String,
    pub enabled: bool,
    /// `Some`: adds the server to the project, or replaces the host's of
    /// the same name. `None`: only switches the host's on or off.
    pub transport: Option<McpTransport>,
}

/// How a session reaches an MCP server.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum McpTransport {
    /// A program the agent starts, talking over its standard streams.
    Stdio { command: String, args: Vec<String>, env: Vec<McpVar> },
    /// A server reached over streamable HTTP.
    Http { url: String, headers: Vec<McpVar> },
}

impl Default for McpTransport {
    fn default() -> Self {
        McpTransport::Stdio { command: String::new(), args: Vec::new(), env: Vec::new() }
    }
}

impl McpTransport {
    fn sanitize(&mut self) {
        match self {
            McpTransport::Stdio { command, args, env } => {
                *command = command.trim().to_owned();
                args.retain(|a| !a.trim().is_empty());
                sanitize_vars(env);
            }
            McpTransport::Http { url, headers } => {
                *url = url.trim().to_owned();
                sanitize_vars(headers);
            }
        }
    }

    pub fn is_valid(&self) -> bool {
        match self {
            McpTransport::Stdio { command, .. } => !command.is_empty(),
            McpTransport::Http { url, .. } => url.starts_with("http://") || url.starts_with("https://"),
        }
    }

    /// What a row shows: the command line or the address, never a secret.
    pub fn summary(&self) -> String {
        match self {
            McpTransport::Stdio { command, args, .. } => {
                let mut line = command.clone();
                for a in args {
                    line.push(' ');
                    line.push_str(a);
                }
                line
            }
            McpTransport::Http { url, .. } => url.clone(),
        }
    }

    pub fn vars(&self) -> &[McpVar] {
        match self {
            McpTransport::Stdio { env, .. } => env,
            McpTransport::Http { headers, .. } => headers,
        }
    }

    pub fn vars_mut(&mut self) -> &mut Vec<McpVar> {
        match self {
            McpTransport::Stdio { env, .. } => env,
            McpTransport::Http { headers, .. } => headers,
        }
    }
}

/// An environment variable (stdio) or HTTP header (HTTP).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct McpVar {
    pub name: String,
    /// Empty for a secret whose value is stored.
    pub value: String,
    /// Kept in the system keychain, never in this record.
    pub secret: bool,
    /// A secret value is stored for it.
    pub stored: bool,
}

fn sanitize_vars(vars: &mut Vec<McpVar>) {
    vars.retain_mut(|v| {
        v.name = v.name.trim().to_owned();
        if !v.secret {
            v.stored = false;
        }
        !v.name.is_empty()
    });
    // The last definition of a name wins.
    let mut seen: Vec<String> = Vec::new();
    for ix in (0..vars.len()).rev() {
        if seen.contains(&vars[ix].name) {
            vars.remove(ix);
        } else {
            seen.push(vars[ix].name.clone());
        }
    }
}

/// A server name agents accept: 1–64 letters, digits, `-` or `_`.
pub fn is_server_name(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn sanitize_servers(servers: Vec<McpServerConfig>) -> Vec<McpServerConfig> {
    let mut out: Vec<McpServerConfig> = Vec::new();
    for mut s in servers {
        s.name = s.name.trim().to_owned();
        s.transport.sanitize();
        if is_server_name(&s.name) && !out.iter().any(|o| o.name == s.name) && out.len() < MAX_MCP_SERVERS {
            out.push(s);
        }
    }
    out
}

fn sanitize_names(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim().trim_start_matches(['/', '$']).to_owned();
        if !name.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&name)) && out.len() < MAX_SKILLS {
            out.push(name);
        }
    }
    out
}

fn sanitize_slugs(slugs: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for slug in slugs {
        let slug = slug.trim().to_owned();
        if !slug.is_empty() && !out.contains(&slug) {
            out.push(slug);
        }
    }
    out
}

fn dedup_by<T, K: PartialEq>(items: &mut Vec<T>, key: impl Fn(&T) -> K) {
    let mut seen: Vec<K> = Vec::new();
    items.retain(|item| {
        let k = key(item);
        let fresh = !seen.contains(&k);
        if fresh {
            seen.push(k);
        }
        fresh
    });
}

// ── Power ────────────────────────────────────────────────────────────────

/// When background activity (pull request checks, automatic fetches,
/// agent update checks, usage reads) pauses. Agents' turns never pause.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PowerPrefs {
    pub pause_when_locked: bool,
    pub pause_on_battery: bool,
    /// The host is in low-power mode (macOS Low Power Mode, Windows
    /// battery saver, a Linux power profile of `power-saver`).
    pub pause_when_low_power: bool,
    /// A client says its own device is in low-power mode.
    pub pause_when_client_low_power: bool,
    /// How often the power state is read while an agent works, in seconds.
    pub active_interval_s: u32,
    /// How often it is read while no agent works, in seconds. Nothing is
    /// read while no pause condition is set.
    pub idle_interval_s: u32,
}

impl Default for PowerPrefs {
    fn default() -> Self {
        Self {
            pause_when_locked: false,
            pause_on_battery: false,
            pause_when_low_power: true,
            pause_when_client_low_power: false,
            active_interval_s: 30,
            idle_interval_s: 300,
        }
    }
}

impl PowerPrefs {
    fn sanitize(&mut self) {
        self.active_interval_s = self.active_interval_s.clamp(POWER_INTERVAL_MIN, POWER_INTERVAL_MAX);
        self.idle_interval_s = self.idle_interval_s.clamp(POWER_INTERVAL_MIN, POWER_INTERVAL_MAX);
    }

    /// Whether anything is set to pause on the host's own state.
    pub fn watches_host(&self) -> bool {
        self.pause_when_locked || self.pause_on_battery || self.pause_when_low_power
    }

    /// Why background activity pauses for `state`, if it does.
    pub fn pause_reason(&self, state: &PowerState, client_low_power: bool) -> Option<PauseReason> {
        if self.pause_when_locked && state.locked {
            Some(PauseReason::Locked)
        } else if self.pause_when_low_power && state.low_power {
            Some(PauseReason::LowPower)
        } else if self.pause_on_battery && state.on_battery {
            Some(PauseReason::OnBattery)
        } else if self.pause_when_client_low_power && client_low_power {
            Some(PauseReason::ClientLowPower)
        } else {
            None
        }
    }
}

/// The host's power state as last read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PowerState {
    pub locked: bool,
    pub on_battery: bool,
    pub low_power: bool,
}

/// Why background activity is paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PauseReason {
    Locked,
    OnBattery,
    LowPower,
    ClientLowPower,
}

impl PauseReason {
    pub fn label(self) -> &'static str {
        match self {
            PauseReason::Locked => "Paused while the computer is locked",
            PauseReason::OnBattery => "Paused while on battery",
            PauseReason::LowPower => "Paused in low-power mode",
            PauseReason::ClientLowPower => "Paused while a client is in low-power mode",
        }
    }
}

// ── Host icon ────────────────────────────────────────────────────────────

/// What kind of machine a host is, drawn as its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum HostIcon {
    Server,
    Cloud,
    Linux,
    Desktop,
    Laptop,
    MacMini,
    MacStudio,
}

impl HostIcon {
    pub const ALL: [HostIcon; 7] =
        [HostIcon::Laptop, HostIcon::Desktop, HostIcon::MacMini, HostIcon::MacStudio, HostIcon::Server, HostIcon::Cloud, HostIcon::Linux];

    pub fn label(self) -> &'static str {
        match self {
            HostIcon::Server => "Server",
            HostIcon::Cloud => "Cloud",
            HostIcon::Linux => "Linux",
            HostIcon::Desktop => "Desktop",
            HostIcon::Laptop => "Laptop",
            HostIcon::MacMini => "Mac mini",
            HostIcon::MacStudio => "Mac Studio",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProviderKind;

    fn stdio(command: &str) -> McpTransport {
        McpTransport::Stdio { command: command.into(), args: vec![], env: vec![] }
    }

    #[test]
    fn a_projects_servers_switch_replace_and_add_to_the_hosts() {
        let project = ProjectId(7);
        let mut prefs = AgentPrefs {
            mcp_servers: vec![
                McpServerConfig { name: "github".into(), enabled: true, transport: stdio("gh-mcp") },
                McpServerConfig { name: "linear".into(), enabled: true, transport: stdio("linear-mcp") },
                McpServerConfig { name: "off".into(), enabled: false, transport: stdio("x") },
            ],
            ..Default::default()
        };
        prefs.project_mut(project).mcp_servers = vec![
            McpServerOverride { name: "linear".into(), enabled: false, transport: None },
            McpServerOverride { name: "github".into(), enabled: true, transport: Some(stdio("gh-enterprise")) },
            McpServerOverride { name: "db".into(), enabled: true, transport: Some(stdio("db-mcp")) },
        ];
        let prefs = prefs.sanitized();
        let names = |p: Option<ProjectId>| prefs.servers_for(p).into_iter().map(|s| (s.name, s.transport.summary())).collect::<Vec<_>>();
        assert_eq!(names(None), [("github".into(), "gh-mcp".to_owned()), ("linear".into(), "linear-mcp".into())]);
        assert_eq!(names(Some(project)), [("db".into(), "db-mcp".to_owned()), ("github".into(), "gh-enterprise".into())]);
    }

    #[test]
    fn a_project_hides_and_shows_skills() {
        let project = ProjectId(1);
        let mut prefs = AgentPrefs { disabled_skills: vec!["/deploy".into(), "Review".into(), "review".into()], ..Default::default() };
        prefs.project_mut(project).skills = vec![("review".into(), false), ("$lint".into(), true)];
        let prefs = prefs.sanitized();
        assert_eq!(prefs.disabled_skills, ["deploy", "Review"]);
        assert_eq!(prefs.skills_off_for(None), ["deploy", "Review"]);
        assert_eq!(prefs.skills_off_for(Some(project)), ["deploy", "lint"]);
        assert!(prefs.skill_hidden(Some(project), "$lint"));
        assert!(!prefs.skill_hidden(Some(project), "/review"));
        assert!(prefs.skill_hidden(None, "/review"));
    }

    #[test]
    fn providers_and_fallbacks_resolve_per_project() {
        let project = ProjectId(3);
        let host = ThreadConfig { provider: ProviderKind::Codex, ..Default::default() };
        let own = ThreadConfig { provider: ProviderKind::OpenCode, ..Default::default() };
        let mut prefs = AgentPrefs { fallback_model: Some(host.clone()), ..Default::default() };
        prefs.project_mut(project).disabled_providers = vec!["claude".into()];
        assert!(!prefs.provider_enabled(Some(project), "claude"));
        assert!(prefs.provider_enabled(None, "claude"));
        assert_eq!(prefs.fallback_for(Some(project)), Some(&host));
        prefs.project_mut(project).fallback_model = Some(own.clone());
        assert_eq!(prefs.fallback_for(Some(project)), Some(&own));
        assert_eq!(prefs.fallback_for(None), Some(&host));
    }

    #[test]
    fn models_are_hidden_and_arranged() {
        let mut m = ModelPrefs { instance: "claude".into(), hidden: vec!["haiku".into(), "".into()], order: vec![] };
        m.sanitize();
        assert!(m.is_hidden("haiku"));
        assert!(!m.is_hidden(""));
        let listed: Vec<String> = ["", "opus", "sonnet", "haiku"].map(String::from).to_vec();
        m.nudge(&listed, "sonnet", -1);
        assert_eq!(m.order, ["", "sonnet", "opus", "haiku"]);
        let mut items = vec!["haiku", "opus", "", "sonnet", "new"];
        m.arrange(&mut items, |s| s);
        assert_eq!(items, ["", "sonnet", "opus", "haiku", "new"]);
    }

    #[test]
    fn idle_compaction_is_due_just_before_the_cache_expires() {
        let mode = IdleCompaction::BeforeCacheExpires;
        assert_eq!(idle_compaction_due(mode, 250_000, 1_000, true), Some(1_000 + 58 * 60_000));
        assert_eq!(idle_compaction_due(mode, 250_000, 1_000, false), Some(1_000 + 3 * 60_000));
        assert_eq!(idle_compaction_due(mode, 150_000, 1_000, true), None, "short contexts are cheap to read again");
        assert_eq!(idle_compaction_due(IdleCompaction::OnReturn, 900_000, 1_000, true), None);
    }

    #[test]
    fn power_pauses_for_the_first_reason_set() {
        let p = PowerPrefs { pause_on_battery: true, ..Default::default() };
        let battery = PowerState { on_battery: true, ..Default::default() };
        assert_eq!(p.pause_reason(&battery, false), Some(PauseReason::OnBattery));
        assert_eq!(p.pause_reason(&PowerState { low_power: true, ..battery }, false), Some(PauseReason::LowPower));
        assert_eq!(PowerPrefs::default().pause_reason(&battery, true), None);
        let client = PowerPrefs { pause_when_client_low_power: true, ..Default::default() };
        assert_eq!(client.pause_reason(&PowerState::default(), true), Some(PauseReason::ClientLowPower));
        let mut odd = PowerPrefs { active_interval_s: 0, idle_interval_s: 99_999, ..Default::default() };
        odd.sanitize();
        assert_eq!((odd.active_interval_s, odd.idle_interval_s), (POWER_INTERVAL_MIN, POWER_INTERVAL_MAX));
    }
}
