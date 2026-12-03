//! Provider instances beyond the logged settings: the ACP agent registry,
//! each instance's custom models and secret variables, and agent update
//! checks.
//!
//! [`crate::settings::ProviderInstance`] (binary, arguments, environment,
//! configuration folder) travels in the logged settings. What does not fit
//! there lives in the engine's own files and reaches clients only through
//! [`ProvidersCommand`] replies and the ephemeral
//! [`crate::Event::ProvidersState`]:
//!
//! * custom models, which the engine adds to the instance's model list;
//! * secret variables, whose names are listed and whose values stay in the
//!   system keychain (or a private file where there is none) and reach only
//!   the agent's process;
//! * which registry agent an instance was added from;
//! * the installed and latest version of each agent CLI.

use bitcode::{Decode, Encode};

use crate::ids::TermId;
use crate::model::Access;
use crate::settings::EnvVar;

/// Provider instance extras, the ACP registry and update checks. Replies
/// [`crate::Reply::Providers`]. Its `Debug` hides secret values.
#[derive(Clone, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ProvidersCommand {
    /// Replies [`ProvidersReply::State`].
    State,
    /// The ACP agent registry, from the copy read within the last hour
    /// unless `refresh`. When it can't be reached the last copy read is
    /// returned with [`AcpRegistry::problem`] set; with no copy at all the
    /// command fails. Replies [`ProvidersReply::Registry`].
    Registry { refresh: bool },
    /// Adds the registry agent `agent` as an ACP instance (pinned to the
    /// registry's current version) and replies [`ProvidersReply::Added`].
    /// Refused when it has no way to run here (see
    /// [`RegistryAgent::unavailable`]).
    AddFromRegistry { agent: String },
    /// Replaces an instance's custom models. Replies `State`.
    SetCustomModels { instance: String, models: Vec<CustomModel> },
    /// Sets (`Some`) or removes (`None`) a secret environment variable of an
    /// instance. The value goes to the keychain, never to the log, events
    /// or replies. Replies `State`.
    SetSecret { instance: String, name: String, value: Option<String> },
    /// Reads the latest version of every installed agent whose last check
    /// is older than a few hours (all of them with `force`), then replies
    /// `State`. Failed checks back off; offline, the last answer stays.
    /// Without `force`, nothing is read while automatic checks are off
    /// ([`ProvidersState::auto_update_checks`]).
    CheckUpdates { force: bool },
    /// Updates an instance's agent: a registry agent is moved to the
    /// registry's current version ([`ProvidersReply::Repinned`]); any other
    /// runs the CLI's own updater in a terminal the user watches
    /// ([`ProvidersReply::Updating`]), and the agent is checked again when
    /// it ends.
    Update { instance: String },
    /// Turns the automatic update checks on or off (about once an hour, and
    /// when an agent is found, they ask npm and the ACP registry for new
    /// versions). Off, the engine reads the network only when asked
    /// (`CheckUpdates { force: true }`, the registry dialog, Update now).
    /// Kept by the engine. Replies `State`.
    SetUpdateChecks { on: bool },
    /// Updates every agent with a newer version: registry agents move to
    /// the registry's version at once; the others' updaters run one after
    /// another in terminals (two package installs at the same time can
    /// break each other). Replies [`ProvidersReply::UpdatingAll`].
    UpdateAll,
    /// Signs an ACP agent in with its own terminal sign-in (an auth method
    /// of type `terminal`): the agent's command line with the method's
    /// arguments runs in a terminal the user watches
    /// ([`ProvidersReply::SigningIn`]). When it ends the agent is probed
    /// again; when it fails, the instance's
    /// [`crate::ProviderInfo::message`] says so with the end of its output.
    /// Refused for agents that don't offer one.
    SignIn { instance: String },
    /// The accounts saved for the configuration folder `instance` runs
    /// in (Claude Code or Codex), and which one is signed in there now.
    /// The signed-in account is saved first, so it can always be switched
    /// back to. Replies [`ProvidersReply::Accounts`].
    Accounts { instance: String },
    /// Signs the configuration folder of `instance` in to the saved
    /// account `account` ([`SavedAccount::id`]): the signed-in account is
    /// saved and its credential files backed up before they are replaced.
    /// The folder's idle agent processes end, so the next message starts
    /// them on the new account; refused while one of them runs a turn.
    /// Replies [`ProvidersReply::Accounts`].
    SwitchAccount { instance: String, account: String },
    /// Removes a saved account from the switcher. Its credentials are moved
    /// to the backups, not deleted, and the signed-in account can't be
    /// forgotten. Replies [`ProvidersReply::Accounts`].
    ForgetAccount { instance: String, account: String },
    /// Saves the signed-in account, then runs the agent's own sign-in
    /// (`claude auth login`, `codex login`) for this configuration folder in
    /// a terminal the user watches. Replies [`ProvidersReply::SigningIn`].
    AddAccount { instance: String },
}

impl std::fmt::Debug for ProvidersCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProvidersCommand::State => f.write_str("State"),
            ProvidersCommand::Registry { refresh } => f.debug_struct("Registry").field("refresh", refresh).finish(),
            ProvidersCommand::AddFromRegistry { agent } => f.debug_struct("AddFromRegistry").field("agent", agent).finish(),
            ProvidersCommand::SetCustomModels { instance, models } => {
                f.debug_struct("SetCustomModels").field("instance", instance).field("models", models).finish()
            }
            ProvidersCommand::SetSecret { instance, name, value } => f
                .debug_struct("SetSecret")
                .field("instance", instance)
                .field("name", name)
                .field("value", &value.as_ref().map(|_| "<hidden>"))
                .finish(),
            ProvidersCommand::CheckUpdates { force } => f.debug_struct("CheckUpdates").field("force", force).finish(),
            ProvidersCommand::Update { instance } => f.debug_struct("Update").field("instance", instance).finish(),
            ProvidersCommand::SetUpdateChecks { on } => f.debug_struct("SetUpdateChecks").field("on", on).finish(),
            ProvidersCommand::UpdateAll => f.write_str("UpdateAll"),
            ProvidersCommand::SignIn { instance } => f.debug_struct("SignIn").field("instance", instance).finish(),
            ProvidersCommand::Accounts { instance } => f.debug_struct("Accounts").field("instance", instance).finish(),
            ProvidersCommand::SwitchAccount { instance, account } => {
                f.debug_struct("SwitchAccount").field("instance", instance).field("account", account).finish()
            }
            ProvidersCommand::ForgetAccount { instance, account } => {
                f.debug_struct("ForgetAccount").field("instance", instance).field("account", account).finish()
            }
            ProvidersCommand::AddAccount { instance } => f.debug_struct("AddAccount").field("instance", instance).finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ProvidersReply {
    State(Box<ProvidersState>),
    Registry(Box<AcpRegistry>),
    /// The id of the instance added.
    Added { instance: String },
    /// The updater runs in `term` (its output arrives as
    /// [`crate::Event::TerminalOutput`]; [`crate::Command::ReadTerminal`]
    /// reads what came before).
    Updating { term: TermId, command: String },
    /// A registry agent now runs `version`.
    Repinned { version: String },
    /// What "Update all" did, per instance.
    UpdatingAll(Vec<UpdateStarted>),
    /// The accounts of one configuration folder.
    Accounts(Box<AccountList>),
    /// The agent's sign-in runs in `term`, like [`Self::Updating`]. After
    /// [`ProvidersCommand::AddAccount`], list the accounts again once it
    /// ends to see the new one.
    SigningIn { term: TermId, command: String },
}

/// One agent's part of "Update all".
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct UpdateStarted {
    pub instance: String,
    pub outcome: UpdateOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum UpdateOutcome {
    /// Its updater runs in this terminal.
    Running { term: TermId, command: String },
    /// It waits for the updater before it to end
    /// ([`AgentUpdate::queued`]).
    Queued,
    /// A registry agent now runs this version.
    Repinned { version: String },
    /// It couldn't be updated: why.
    Failed { message: String },
}

// ── Accounts ─────────────────────────────────────────────────────────────

/// The accounts of one configuration folder (instances that share the
/// folder share the list).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AccountList {
    /// The folder, as the agent sees it.
    pub config_dir: String,
    /// The id of the account signed in there now; `None` when signed out.
    pub current: Option<String>,
    /// Every saved account, the signed-in one included, by label.
    pub saved: Vec<SavedAccount>,
    /// Why the signed-in account could not be read (interface copy).
    pub problem: Option<String>,
}

impl AccountList {
    pub fn current(&self) -> Option<&SavedAccount> {
        let id = self.current.as_deref()?;
        self.saved.iter().find(|a| a.id == id)
    }
}

/// A saved sign-in. Its credentials stay in Orbit's data folder (readable
/// by the user only) and never travel: only the label does.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct SavedAccount {
    /// Stable for the account (the provider's account id, or a hash).
    pub id: String,
    /// The e-mail address, or what else tells the account apart.
    pub label: String,
    /// The plan, when the credentials say (`Max 20x`, `plus`).
    pub plan: Option<String>,
    /// When its credentials were last saved (Unix ms).
    pub saved_ms: u64,
}

/// Everything about provider instances that is not in the settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProvidersState {
    /// Per instance (built-in ids included); instances without extras are
    /// absent.
    pub instances: Vec<InstanceExtras>,
    /// One entry per installed instance whose version Orbit can check.
    pub updates: Vec<AgentUpdate>,
    /// Where secret values are kept.
    pub secret_storage: SecretStorage,
    /// Whether the engine checks for new agent versions by itself (on
    /// unless the user switched it off).
    pub auto_update_checks: bool,
    /// The organization's managed policy, when this computer has one.
    pub policy: Option<ManagedPolicy>,
}

impl ProvidersState {
    pub fn extras(&self, instance: &str) -> Option<&InstanceExtras> {
        self.instances.iter().find(|e| e.instance == instance)
    }

    pub fn update(&self, instance: &str) -> Option<&AgentUpdate> {
        self.updates.iter().find(|u| u.instance == instance)
    }
}

/// One instance's custom models, secret names and registry origin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct InstanceExtras {
    pub instance: String,
    /// Listed in the model picker after the agent's own models.
    pub models: Vec<CustomModel>,
    /// Names of the secret environment variables set; never their values.
    pub secrets: Vec<String>,
    /// The registry agent this instance was added from.
    pub registry: Option<RegistryOrigin>,
}

impl InstanceExtras {
    pub fn is_empty(&self) -> bool {
        self.models.is_empty() && self.secrets.is_empty() && self.registry.is_none()
    }
}

/// A model the agent accepts but does not list (a new release, a proxy's
/// model, a fine-tune).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct CustomModel {
    /// What the agent is told (`--model <slug>`).
    pub slug: String,
    /// Shown in the picker; empty shows the slug.
    pub name: String,
    /// Context window in tokens; 0 when unknown.
    pub context_window: u64,
    /// What can be set for it, as the agent's own models describe theirs
    /// (an effort level, fast mode, thinking): shown in the picker and sent
    /// with the model. Empty: none.
    pub options: Vec<crate::model::OptionDescriptor>,
}

impl CustomModel {
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() { &self.slug } else { &self.name }
    }
}

/// The longest custom model slug.
pub const CUSTOM_MODEL_SLUG_MAX: usize = 200;
/// Custom models per instance.
pub const CUSTOM_MODELS_MAX: usize = 64;
/// Options per custom model.
pub const CUSTOM_MODEL_OPTIONS_MAX: usize = 8;

/// Which registry agent an instance runs, and the version it is pinned to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RegistryOrigin {
    pub agent: String,
    pub version: String,
    pub runner: RegistryRunner,
}

/// Where secret values are kept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum SecretStorage {
    /// Not known until the first secret is read or written.
    #[default]
    Unknown,
    /// The system keychain (Keychain, Credential Manager, Secret Service).
    Keychain,
    /// A file in the data folder only the user can read: there is no usable
    /// keychain.
    File,
}

// ── Managed policy ───────────────────────────────────────────────────────

/// What an administrator decided for every user of this computer, read
/// from a policy file only administrators can write (see
/// `docs/POLICY.md`). The engine enforces it for every
/// client, local or remote.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ManagedPolicy {
    /// Shown wherever the policy limits something ("Example Corp allows at
    /// most Auto-edit").
    pub organization: String,
    /// Where users ask for an exception.
    pub support_url: Option<String>,
    /// The most an agent may do without asking, on every thread. `None`
    /// allows every level.
    pub max_access: Option<Access>,
    /// The file it was read from.
    pub source: String,
    /// Why the file could not be read as written. The engine then allows at
    /// most [`Access::Ask`] until it is fixed: a broken policy never grants
    /// more than a working one could.
    pub problem: Option<String>,
}

impl ManagedPolicy {
    /// `access` when the policy allows it, else the highest level it does.
    pub fn cap(&self, access: Access) -> Access {
        access.capped(self.max_access)
    }

    /// Whether `access` is above the policy's ceiling.
    pub fn forbids(&self, access: Access) -> bool {
        self.cap(access) != access
    }

    /// Why `access` is not allowed, as one sentence.
    pub fn refusal(&self, access: Access) -> String {
        let cap = self.max_access.unwrap_or(Access::Ask);
        let org = if self.organization.trim().is_empty() { "Your organization" } else { self.organization.trim() };
        format!("{org}’s policy allows at most {} here, not {}.", cap.label(), access.label())
    }
}

// ── Update checks ────────────────────────────────────────────────────────

/// An agent CLI's installed and latest version.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AgentUpdate {
    pub instance: String,
    /// As the agent reports it (the probe).
    pub installed: Option<String>,
    /// The newest release its update source offers, once read.
    pub latest: Option<String>,
    pub source: UpdateSource,
    /// When `latest` was last read (Unix ms); 0 never.
    pub checked_ms: u64,
    /// Why the last check failed (offline, the source refused); `latest`
    /// is then the last answer read.
    pub problem: Option<String>,
    /// What "Update now" runs, shown before it runs. `None` for a registry
    /// agent (Orbit moves it to the new version itself) and when Orbit
    /// knows no updater.
    pub command: Option<String>,
    /// The terminal an update runs in now.
    pub running: Option<TermId>,
    /// Waiting for another agent's updater to end ("Update all").
    pub queued: bool,
}

impl AgentUpdate {
    /// A newer version than the installed one is available.
    pub fn available(&self) -> bool {
        match (&self.installed, &self.latest) {
            (Some(installed), Some(latest)) => version_newer(latest, installed),
            _ => false,
        }
    }
}

/// Where an agent's releases are read from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum UpdateSource {
    #[default]
    Unknown,
    /// The npm registry's `latest` tag of this package.
    Npm { package: String },
    /// The ACP registry's entry for this agent.
    Registry { agent: String },
}

/// Whether version `a` is newer than `b`. Numeric dotted parts compare as
/// numbers; a leading `v` and build metadata (`+…`) are ignored; a release
/// is newer than its own pre-releases (`1.2.0` > `1.2.0-beta.1`). Text
/// around the version (`2.1.3 (Claude Code)`) is skipped.
pub fn version_newer(a: &str, b: &str) -> bool {
    compare_versions(a, b) == std::cmp::Ordering::Greater
}

/// Orders two version strings as [`version_newer`] describes.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (a, b) = (Version::parse(a), Version::parse(b));
    for i in 0..a.core.len().max(b.core.len()) {
        let (x, y) = (a.core.get(i).copied().unwrap_or(0), b.core.get(i).copied().unwrap_or(0));
        match x.cmp(&y) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    match (a.pre, b.pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => compare_pre(x, y),
    }
}

struct Version<'a> {
    core: Vec<u64>,
    pre: Option<&'a str>,
}

impl<'a> Version<'a> {
    fn parse(text: &'a str) -> Self {
        // The first token that starts with a digit (after an optional `v`).
        let token = text
            .split_whitespace()
            .map(|t| t.trim_start_matches(['v', 'V']))
            .find(|t| t.starts_with(|c: char| c.is_ascii_digit()))
            .unwrap_or("");
        let token = token.split('+').next().unwrap_or("");
        let (core, pre) = match token.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (token, None),
        };
        let core = core.split('.').map(|p| p.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0)).collect();
        Self { core, pre }
    }
}

fn compare_pre(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.split('.'), b.split('.'));
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) => {
                let order = match (p.parse::<u64>(), q.parse::<u64>()) {
                    (Ok(p), Ok(q)) => p.cmp(&q),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => p.cmp(q),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

// ── The ACP registry ─────────────────────────────────────────────────────

/// The ACP agent registry (agentclientprotocol.com), as read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AcpRegistry {
    /// By name.
    pub agents: Vec<RegistryAgent>,
    /// When this copy was read from the registry (Unix ms).
    pub fetched_ms: u64,
    /// Set when the registry couldn't be reached or read and this is an
    /// older copy: why.
    pub problem: Option<String>,
}

/// One agent the registry lists.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RegistryAgent {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub authors: Vec<String>,
    pub license: Option<String>,
    pub website: Option<String>,
    pub repository: Option<String>,
    /// An https address of its icon (SVG).
    pub icon: Option<String>,
    /// How Orbit would run it here, when it can.
    pub launch: Option<RegistryLaunch>,
    /// Why it can't be added here (no build for this computer, Node.js or
    /// uv missing).
    pub unavailable: Option<String>,
    /// The instance already added from it.
    pub added: Option<String>,
}

/// The command line a registry agent runs with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RegistryLaunch {
    pub runner: RegistryRunner,
    /// `npx`, `uvx`, or the agent's own program.
    pub binary: String,
    pub args: Vec<String>,
    /// Variables the registry asks for (not secrets).
    pub env: Vec<EnvVar>,
}

/// How a registry agent is distributed and run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum RegistryRunner {
    /// An npm package run with `npx`, pinned to an exact version.
    #[default]
    Npx,
    /// A Python package run with `uvx`, pinned to an exact version.
    Uvx,
    /// A program for this platform, already installed on PATH.
    Binary,
}

impl RegistryRunner {
    pub fn label(self) -> &'static str {
        match self {
            RegistryRunner::Npx => "npm",
            RegistryRunner::Uvx => "Python (uv)",
            RegistryRunner::Binary => "Program",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};

    #[test]
    fn account_commands_and_lists_round_trip_and_sign_in_codes_stay_out_of_logs() {
        let list = AccountList {
            config_dir: "/home/u/.codex".into(),
            current: Some("ab12".into()),
            saved: vec![SavedAccount { id: "ab12".into(), label: "me@x.io".into(), plan: Some("Plus".into()), saved_ms: 5 }],
            problem: None,
        };
        assert_eq!(list.current().unwrap().label, "me@x.io");
        let reply = crate::Reply::Providers(ProvidersReply::Accounts(Box::new(list)));
        let back: crate::Reply = decode(&encode(&reply)).unwrap();
        assert_eq!(back, reply);
        for command in [
            ProvidersCommand::Accounts { instance: "codex".into() },
            ProvidersCommand::SwitchAccount { instance: "codex".into(), account: "ab12".into() },
            ProvidersCommand::ForgetAccount { instance: "codex".into(), account: "ab12".into() },
            ProvidersCommand::AddAccount { instance: "claude".into() },
        ] {
            let wire = crate::Command::Providers(command);
            let back: crate::Command = decode(&encode(&wire)).unwrap();
            assert_eq!(back, wire);
        }
        let step = crate::McpSignInStep::Finish { callback_url: "http://localhost/cb?code=SECRET".into() };
        let command = crate::Command::McpSignIn { thread: crate::ThreadId(1), server: "linear".into(), step };
        assert!(!format!("{command:?}").contains("SECRET"), "the one-time code never reaches a log");
        let back: crate::Command = decode(&encode(&command)).unwrap();
        assert_eq!(back, command);
    }

    #[test]
    fn versions_compare_by_number_and_releases_beat_prereleases() {
        assert!(version_newer("2.1.10", "2.1.9"));
        assert!(version_newer("v0.40.0", "0.39.12"));
        assert!(version_newer("1.2.0", "1.2.0-beta.2"));
        assert!(version_newer("1.2.0-beta.10", "1.2.0-beta.9"));
        assert!(version_newer("1.2.0-rc.1", "1.2.0-beta.9"));
        assert!(!version_newer("2.1.3", "2.1.3 (Claude Code)"));
        assert!(!version_newer("1.0", "1.0.0"));
        assert!(!version_newer("1.0.0+build.5", "1.0.0"));
        assert!(version_newer("codex-cli 0.48.0", "0.47.3"));
        assert!(!version_newer("", "1.0.0"));
    }

    #[test]
    fn an_update_is_available_only_when_both_versions_are_known() {
        let mut u = AgentUpdate { installed: Some("2.1.3".into()), ..Default::default() };
        assert!(!u.available());
        u.latest = Some("2.1.3".into());
        assert!(!u.available());
        u.latest = Some("2.1.4".into());
        assert!(u.available());
    }

    #[test]
    fn secret_values_never_print() {
        let command = ProvidersCommand::SetSecret { instance: "claude".into(), name: "API_KEY".into(), value: Some("sk-123".into()) };
        let printed = format!("{:?}", crate::Command::Providers(command));
        assert!(printed.contains("API_KEY") && !printed.contains("sk-123"), "{printed}");
    }

    #[test]
    fn a_policy_caps_access_and_says_who_decided() {
        let policy = ManagedPolicy { organization: "Example Corp".into(), max_access: Some(Access::AutoEdit), ..Default::default() };
        assert_eq!(policy.cap(Access::Full), Access::AutoEdit);
        assert_eq!(policy.cap(Access::Auto), Access::AutoEdit);
        assert_eq!(policy.cap(Access::Ask), Access::Ask);
        assert!(policy.forbids(Access::Auto) && !policy.forbids(Access::AutoEdit));
        assert_eq!(policy.refusal(Access::Full), "Example Corp’s policy allows at most Auto-edit here, not Full access.");
        assert!(!ManagedPolicy::default().forbids(Access::Full), "no ceiling allows every level");
    }

    #[test]
    fn state_round_trips() {
        let state = ProvidersState {
            instances: vec![InstanceExtras {
                instance: "claude".into(),
                models: vec![CustomModel { slug: "claude-next".into(), name: "Next".into(), context_window: 1_000_000, options: vec![] }],
                secrets: vec!["ANTHROPIC_API_KEY".into()],
                registry: None,
            }],
            updates: vec![AgentUpdate {
                instance: "claude".into(),
                installed: Some("2.1.3".into()),
                latest: Some("2.1.4".into()),
                source: UpdateSource::Npm { package: "@anthropic-ai/claude-code".into() },
                checked_ms: 5,
                problem: None,
                command: Some("claude update".into()),
                running: Some(TermId(3)),
                queued: false,
            }],
            secret_storage: SecretStorage::Keychain,
            auto_update_checks: true,
            policy: Some(ManagedPolicy { organization: "Example".into(), max_access: Some(Access::AutoEdit), ..Default::default() }),
        };
        let reply = crate::Reply::Providers(ProvidersReply::State(Box::new(state)));
        let back: crate::Reply = decode(&encode(&reply)).unwrap();
        assert_eq!(back, reply);
    }
}
