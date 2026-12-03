//! Provider instances beyond the logged settings: the ACP agent registry,
//! custom models, secret variables and agent update checks
//! ([`Command::Providers`]).
//!
//! Files in the data folder:
//!
//! * `providers.bin`: each instance's custom models, the names of its
//!   secret variables and the registry agent it was added from, and whether
//!   update checks run by themselves. One version byte, then Orbit's wire
//!   format (version 1 held the instances only; it is read as checks on).
//! * `provider-secrets/`: secret values when there is no usable keychain
//!   (readable by the user only); with a keychain they live there, filed
//!   under "Orbit agents". Values reach only the agent's process: never
//!   the log, events or replies.
//! * `acp-registry.json`: the registry's index as last read, so the list
//!   works offline; its modification time is when it was read.
//! * `agent-versions.json`: the latest version of each npm package last
//!   read, when, and how often in a row reading failed (for backing off).
//!
//! Network reads go through [`ProvidersExtra::fetch`], which tests replace.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use orbit_plugin::secrets::{Protection, Secrets};
use orbit_proto::*;
use parking_lot::Mutex;

use super::forge::on_engine;
use super::orchestrator::{CommandResult, Orchestrator, Outcome};
use crate::provider::registry::{self, Entry, Host};
use crate::provider::{presets, updates};

const EXTRAS_FILE: &str = "providers.bin";
const EXTRAS_VERSION: u8 = 3;
/// `providers.bin` before the update-check switch: the instances alone.
const EXTRAS_VERSION_1: u8 = 1;
/// `providers.bin` before custom models had options.
const EXTRAS_VERSION_2: u8 = 2;
const SECRETS_DIR: &str = "provider-secrets";
const REGISTRY_FILE: &str = "acp-registry.json";
const VERSIONS_FILE: &str = "agent-versions.json";
/// A registry copy younger than this is used without asking again.
const REGISTRY_FRESH_MS: u64 = 60 * 60 * 1000;
/// Besides when a probe finds an agent, automatic checks look this often
/// for packages whose check is due.
const CHECK_TICK: Duration = Duration::from_secs(60 * 60);
/// [`ProvidersExtra::in_flight`]'s key for the registry.
const REGISTRY_KEY: &str = "\0registry";
/// Secret variables per instance.
const SECRETS_MAX: usize = 32;
/// The description of a custom model in the model list.
const CUSTOM_MODEL_NOTE: &str = "Custom model";

/// What a fetch read: the HTTP status and body.
pub(crate) struct Fetched {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Reads an https address. Fails with a sentence for the user.
pub(crate) type Fetcher = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Fetched, String>> + Send>> + Send + Sync>;

/// How the registry is matched to this computer; tests replace it.
pub(crate) type HostProbe = Arc<dyn Fn() -> Host + Send + Sync>;

fn http_fetcher() -> Fetcher {
    Arc::new(|url: String| {
        Box::pin(async move {
            crate::forge::http::send("GET", &url, &[("accept", "application/json".to_owned())], None)
                .await
                .map(|r| Fetched { status: r.status, body: r.body.to_vec() })
                .map_err(|e| e.to_string())
        })
    })
}

/// The latest version of one npm package, as last read.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Latest {
    version: Option<String>,
    checked_ms: u64,
    problem: Option<String>,
    failures: u32,
    /// Not checked again before this time (Unix ms).
    retry_ms: u64,
}

/// The registry as last read.
struct RegistryCopy {
    entries: Vec<Entry>,
    fetched_ms: u64,
}

/// `providers.bin` (version 3).
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
struct ExtrasFile {
    instances: Vec<InstanceExtras>,
    auto_update_checks: bool,
}

/// `providers.bin` as versions 1 and 2 wrote it: custom models without
/// options.
mod v2 {
    use orbit_proto::{InstanceExtras, RegistryOrigin};

    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub(super) struct CustomModel {
        pub slug: String,
        pub name: String,
        pub context_window: u64,
    }

    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub(super) struct Extras {
        pub instance: String,
        pub models: Vec<CustomModel>,
        pub secrets: Vec<String>,
        pub registry: Option<RegistryOrigin>,
    }

    #[derive(wincode::SchemaWrite, wincode::SchemaRead)]
    pub(super) struct ExtrasFile {
        pub instances: Vec<Extras>,
        pub auto_update_checks: bool,
    }

    impl From<Extras> for InstanceExtras {
        fn from(e: Extras) -> Self {
            InstanceExtras {
                instance: e.instance,
                models: e
                    .models
                    .into_iter()
                    .map(|m| orbit_proto::CustomModel { slug: m.slug, name: m.name, context_window: m.context_window, options: Vec::new() })
                    .collect(),
                secrets: e.secrets,
                registry: e.registry,
            }
        }
    }
}

pub(crate) struct ProvidersExtra {
    pub(crate) dir: PathBuf,
    extras: Vec<InstanceExtras>,
    /// The engine checks for new agent versions by itself (hourly, and when
    /// a probe finds an agent). Off, only checks asked for read the network.
    auto_checks: bool,
    keychain: bool,
    secrets: OnceLock<Arc<Secrets>>,
    /// Secret values by instance, read from the keychain on first launch.
    values: Mutex<HashMap<String, Vec<(String, String)>>>,
    /// Counts secret changes, so a background read that began before one
    /// doesn't put back what it replaced.
    secrets_epoch: u64,
    /// Custom model slugs added to each instance's provider entry.
    overlaid: HashMap<String, Vec<String>>,
    registry: Option<RegistryCopy>,
    /// Why the last registry read failed, while the copy is older.
    registry_problem: Option<String>,
    /// Registry reads that failed in a row, and when an automatic check may
    /// read it again (Unix ms), like [`Latest`]'s.
    registry_failures: u32,
    registry_retry_ms: u64,
    pub(crate) latest: HashMap<String, Latest>,
    /// Update terminals running, with the instance they were started for.
    pub(crate) running: HashMap<TermId, RunningUpdate>,
    /// Instances whose updater waits for the one running ("Update all").
    /// One instance per installation: the others that share its updater
    /// wait with it.
    pub(crate) update_queue: Vec<String>,
    /// Terminal sign-ins running, by instance.
    pub(crate) signing_in: HashMap<TermId, String>,
    pub(crate) next_check: Option<Instant>,
    /// Packages (and the registry) being read now, so checks don't overlap.
    in_flight: HashSet<String>,
    started: bool,
    last_state: Option<ProvidersState>,
    pub(crate) fetch: Fetcher,
    pub(crate) host: HostProbe,
    /// The managed policy, read when the engine starts
    /// (`engine/policy.rs`).
    pub(crate) policy: Option<ManagedPolicy>,
    /// The home folder account switching resolves default configuration
    /// folders against (`None`: the user's); tests point it elsewhere.
    pub(crate) accounts_home: Option<PathBuf>,
    /// Claude Code's tokens may be in the macOS keychain. Off in the
    /// crate's own tests, which never touch the user's keychain.
    pub(crate) accounts_keychain: bool,
}

/// An updater running in a terminal.
pub(crate) struct RunningUpdate {
    /// The instance it was started for.
    pub(crate) instance: String,
    /// The updater's command line. Instances that share an installation
    /// (two Claude instances with their own config folders, one `claude`
    /// program) have the same one, so they are all updating while it runs.
    pub(crate) command: Option<String>,
}

impl RunningUpdate {
    /// Whether this updater updates `target`'s installation.
    fn updates(&self, target: &Target) -> bool {
        self.instance == target.instance || (target.command.is_some() && self.command == target.command)
    }
}

impl ProvidersExtra {
    /// Reads the extras and the version cache (small files) from `dir`.
    pub(crate) fn open(dir: &Path) -> Self {
        let (extras, auto_checks) = load_extras(&dir.join(EXTRAS_FILE));
        Self {
            dir: dir.to_owned(),
            extras,
            auto_checks,
            // The crate's own tests never touch the user's keychain.
            keychain: !cfg!(test),
            secrets: OnceLock::new(),
            values: Mutex::new(HashMap::new()),
            secrets_epoch: 0,
            overlaid: HashMap::new(),
            registry: None,
            registry_problem: None,
            registry_failures: 0,
            registry_retry_ms: 0,
            latest: std::fs::read_to_string(dir.join(VERSIONS_FILE))
                .ok()
                .and_then(|t| sonic_rs::from_str(&t).ok())
                .unwrap_or_default(),
            running: HashMap::new(),
            update_queue: Vec::new(),
            signing_in: HashMap::new(),
            next_check: None,
            in_flight: HashSet::new(),
            started: false,
            last_state: None,
            fetch: http_fetcher(),
            host: Arc::new(Host::here),
            policy: super::policy::load(),
            accounts_home: None,
            accounts_keychain: !cfg!(test),
        }
    }

    pub(crate) fn secrets(&self) -> Arc<Secrets> {
        self.secrets.get_or_init(|| Arc::new(Secrets::open_as("Orbit agents", &self.dir.join(SECRETS_DIR), self.keychain))).clone()
    }

    fn extras_of(&self, instance: &str) -> Option<&InstanceExtras> {
        self.extras.iter().find(|e| e.instance == instance)
    }

    /// Changes one instance's extras (creating them), drops empty ones and
    /// saves the file.
    fn edit(&mut self, instance: &str, edit: impl FnOnce(&mut InstanceExtras)) -> Result<(), String> {
        let ix = match self.extras.iter().position(|e| e.instance == instance) {
            Some(ix) => ix,
            None => {
                self.extras.push(InstanceExtras { instance: instance.to_owned(), ..Default::default() });
                self.extras.len() - 1
            }
        };
        edit(&mut self.extras[ix]);
        self.extras.retain(|e| !e.is_empty());
        self.extras.sort_by(|a, b| a.instance.cmp(&b.instance));
        self.save()
    }

    fn save(&self) -> Result<(), String> {
        save_extras(&self.dir.join(EXTRAS_FILE), &self.extras, self.auto_checks).map_err(|e| format!("Couldn’t save the agent settings: {e}"))
    }

    /// The secret variables of `instance` for its process. Reads the
    /// keychain the first time an instance with secrets starts (it may
    /// already be read by [`Orchestrator::providers_tick`]).
    pub(crate) fn secret_env(&self, instance: &str) -> Vec<(String, String)> {
        let Some(names) = self.extras_of(instance).map(|e| e.secrets.clone()).filter(|n| !n.is_empty()) else {
            return Vec::new();
        };
        if let Some(values) = self.values.lock().get(instance) {
            return values.clone();
        }
        let values = read_secrets(&self.secrets(), instance, &names);
        self.values.lock().insert(instance.to_owned(), values.clone());
        values
    }

    /// [`Self::secret_env`] for a task: the values when they are read
    /// already, else what reading them takes, so the engine thread never
    /// waits on the keychain for a probe.
    pub(crate) fn secrets_for(&self, instance: &str) -> PendingSecrets {
        let Some(names) = self.extras_of(instance).map(|e| e.secrets.clone()).filter(|n| !n.is_empty()) else {
            return PendingSecrets::Ready(Vec::new());
        };
        match self.values.lock().get(instance) {
            Some(values) => PendingSecrets::Ready(values.clone()),
            None => PendingSecrets::Read { secrets: self.secrets(), instance: instance.to_owned(), names },
        }
    }

    fn secret_storage(&self) -> SecretStorage {
        match self.secrets.get().and_then(|s| s.protection()) {
            Some(Protection::Keychain) => SecretStorage::Keychain,
            Some(Protection::File) => SecretStorage::File,
            None if !self.keychain => SecretStorage::File,
            None => SecretStorage::Unknown,
        }
    }

    fn save_versions(&self) {
        match sonic_rs::to_string(&self.latest) {
            Ok(text) => {
                let path = self.dir.join(VERSIONS_FILE);
                let tmp = path.with_extension("json.tmp");
                if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)) {
                    log::warn!("agent versions: couldn’t save ({e})");
                }
            }
            Err(e) => log::warn!("agent versions: couldn’t save ({e})"),
        }
    }

    /// The registry copy, read from disk when nothing is in memory yet.
    fn registry_copy(&mut self) -> Option<&RegistryCopy> {
        if self.registry.is_none() {
            let path = self.dir.join(REGISTRY_FILE);
            let fetched_ms = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64);
            if let (Ok(text), Some(fetched_ms)) = (std::fs::read_to_string(&path), fetched_ms)
                && let Ok(entries) = registry::parse(&text)
            {
                self.registry = Some(RegistryCopy { entries, fetched_ms });
            }
        }
        self.registry.as_ref()
    }
}

/// Secret values to add to a process's environment, maybe still to read.
pub(crate) enum PendingSecrets {
    Ready(Vec<(String, String)>),
    Read { secrets: Arc<Secrets>, instance: String, names: Vec<String> },
}

impl PendingSecrets {
    pub(crate) async fn read(self) -> Vec<(String, String)> {
        match self {
            PendingSecrets::Ready(values) => values,
            PendingSecrets::Read { secrets, instance, names } => {
                tokio::task::spawn_blocking(move || read_secrets(&secrets, &instance, &names)).await.unwrap_or_default()
            }
        }
    }
}

fn read_secrets(secrets: &Secrets, instance: &str, names: &[String]) -> Vec<(String, String)> {
    names
        .iter()
        .filter_map(|name| match secrets.get(instance, name) {
            Ok(Some(value)) => Some((name.clone(), value)),
            Ok(None) => {
                log::warn!("agents: the secret {name} of {instance} is missing from the keychain");
                None
            }
            Err(e) => {
                log::warn!("agents: couldn’t read the secret {name} of {instance}: {e}");
                None
            }
        })
        .collect()
}

/// The instances' extras and whether update checks run by themselves (on
/// when the file is missing, unreadable or from before the switch).
fn load_extras(path: &Path) -> (Vec<InstanceExtras>, bool) {
    let Ok(bytes) = std::fs::read(path) else { return (Vec::new(), true) };
    let read = match bytes.split_first() {
        Some((&EXTRAS_VERSION, rest)) => decode::<ExtrasFile>(rest).map(|f| (f.instances, f.auto_update_checks)),
        Some((&EXTRAS_VERSION_2, rest)) => {
            decode::<v2::ExtrasFile>(rest).map(|f| (f.instances.into_iter().map(Into::into).collect(), f.auto_update_checks))
        }
        Some((&EXTRAS_VERSION_1, rest)) => {
            decode::<Vec<v2::Extras>>(rest).map(|instances| (instances.into_iter().map(Into::into).collect(), true))
        }
        _ => return (Vec::new(), true),
    };
    read.unwrap_or_else(|e| {
        log::warn!("{}: unreadable ({e}); starting without custom models and secrets", path.display());
        (Vec::new(), true)
    })
}

fn save_extras(path: &Path, extras: &[InstanceExtras], auto_update_checks: bool) -> std::io::Result<()> {
    let mut bytes = vec![EXTRAS_VERSION];
    encode_into(&ExtrasFile { instances: extras.to_vec(), auto_update_checks }, &mut bytes);
    let tmp = path.with_extension("bin.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn reply(reply: ProvidersReply) -> CommandResult {
    Ok(Reply::Providers(reply))
}

/// One instance's update check: what is installed and where its releases
/// come from.
struct Target {
    instance: String,
    installed: Option<String>,
    source: UpdateSource,
    command: Option<String>,
}

/// What a registry read found, before it is matched to this computer.
type RegistryRead = (Vec<Entry>, u64, Option<String>, HashMap<String, String>);

impl Orchestrator {
    // ── State ────────────────────────────────────────────────────────────

    pub(crate) fn providers_command(&mut self, command: ProvidersCommand) -> Outcome {
        match command {
            ProvidersCommand::State => Outcome::Ready(reply(ProvidersReply::State(Box::new(self.providers_state())))),
            ProvidersCommand::Registry { refresh } => self.read_registry(refresh),
            ProvidersCommand::AddFromRegistry { agent } => self.add_from_registry(agent),
            ProvidersCommand::SetCustomModels { instance, models } => Outcome::Ready(self.set_custom_models(&instance, models)),
            ProvidersCommand::SetSecret { instance, name, value } => self.set_secret(instance, name, value),
            ProvidersCommand::CheckUpdates { force } => self.check_updates(force),
            ProvidersCommand::Update { instance } => self.update_agent(&instance),
            ProvidersCommand::SetUpdateChecks { on } => Outcome::Ready(self.set_update_checks(on)),
            ProvidersCommand::UpdateAll => Outcome::Ready(self.update_all()),
            ProvidersCommand::SignIn { instance } => self.sign_in(instance),
            ProvidersCommand::Accounts { instance } => self.list_accounts(&instance),
            ProvidersCommand::SwitchAccount { instance, account } => self.switch_account(&instance, account),
            ProvidersCommand::ForgetAccount { instance, account } => self.forget_account(&instance, account),
            ProvidersCommand::AddAccount { instance } => self.add_account(&instance),
        }
    }

    pub(crate) fn providers_state(&mut self) -> ProvidersState {
        let targets = self.update_targets();
        // The updaters "Update all" queued: an instance sharing one waits with it.
        let queued_commands: Vec<String> = targets
            .iter()
            .filter(|t| self.providers_extra.update_queue.contains(&t.instance))
            .filter_map(|t| t.command.clone())
            .collect();
        let updates = targets
            .into_iter()
            .map(|t| {
                let (latest, checked_ms, problem) = match &t.source {
                    UpdateSource::Npm { package } => match self.providers_extra.latest.get(package) {
                        Some(l) => (l.version.clone(), l.checked_ms, l.problem.clone()),
                        None => (None, 0, None),
                    },
                    UpdateSource::Registry { agent } => {
                        let problem = self.providers_extra.registry_problem.clone();
                        match self.providers_extra.registry_copy() {
                            Some(copy) => {
                                (copy.entries.iter().find(|e| e.id == *agent).map(|e| e.version.clone()), copy.fetched_ms, problem)
                            }
                            None => (None, 0, problem),
                        }
                    }
                    UpdateSource::Unknown => (None, 0, None),
                };
                let running = self.providers_extra.running.iter().find(|(_, r)| r.updates(&t)).map(|(term, _)| *term);
                let queued = running.is_none()
                    && (self.providers_extra.update_queue.contains(&t.instance)
                        || t.command.as_ref().is_some_and(|c| queued_commands.contains(c)));
                AgentUpdate {
                    instance: t.instance,
                    installed: t.installed,
                    latest,
                    source: t.source,
                    checked_ms,
                    problem,
                    command: t.command,
                    running,
                    queued,
                }
            })
            .collect();
        ProvidersState {
            instances: self.providers_extra.extras.clone(),
            updates,
            secret_storage: self.providers_extra.secret_storage(),
            auto_update_checks: self.providers_extra.auto_checks,
            policy: self.providers_extra.policy.clone(),
        }
    }

    /// Emits [`Event::ProvidersState`] when the state differs from the last
    /// one sent.
    pub(crate) fn providers_state_changed(&mut self) {
        let state = self.providers_state();
        if self.providers_extra.last_state.as_ref() != Some(&state) {
            self.providers_extra.last_state = Some(state.clone());
            self.emit(Event::ProvidersState(Box::new(state)));
        }
    }

    /// Whether `id` names an instance: configured, or a preset.
    fn instance_exists(&self, id: &str) -> bool {
        self.store.settings().agents.instances.iter().any(|i| i.id == id) || presets::all().iter().any(|p| p.instance.id == id)
    }

    /// An instance (built-in included) was removed from the settings for
    /// good: its extras and secrets go too, so a new instance with the same
    /// id starts clean.
    pub(crate) fn forget_instance_extras(&mut self, id: &str) {
        let Some(extras) = self.providers_extra.extras_of(id).cloned() else { return };
        if let Err(e) = self.providers_extra.edit(id, |e| *e = InstanceExtras { instance: e.instance.clone(), ..Default::default() }) {
            log::warn!("agents: {e}");
        }
        self.providers_extra.values.lock().remove(id);
        self.providers_extra.secrets_epoch += 1;
        self.providers_extra.overlaid.remove(id);
        if !extras.secrets.is_empty() {
            let (secrets, id) = (self.providers_extra.secrets(), id.to_owned());
            tokio::task::spawn_blocking(move || {
                for name in extras.secrets {
                    if let Err(e) = secrets.delete(&id, &name) {
                        log::warn!("agents: couldn’t delete the secret {name} of {id}: {e}");
                    }
                }
            });
        }
        self.providers_state_changed();
    }

    // ── Custom models ────────────────────────────────────────────────────

    /// Adds `info`'s instance's custom models to its model list (those it
    /// does not list already). `info` is fresh from a probe or a session, or
    /// is the entry listed now with a new quota: that one holds the custom
    /// models already, and they stay marked as Orbit's so an edit can still
    /// take them out.
    pub(crate) fn add_custom_models(&mut self, info: &mut ProviderInfo) {
        let id = info.instance_id().to_owned();
        let models = self.providers_extra.extras_of(&id).map(|e| e.models.clone()).unwrap_or_default();
        let before = self.providers_extra.overlaid.get(&id).cloned().unwrap_or_default();
        let mut added = Vec::new();
        for m in models {
            if let Some(listed) = info.models.iter().find(|x| x.slug == m.slug) {
                if before.contains(&m.slug) && listed.description.as_deref() == Some(CUSTOM_MODEL_NOTE) {
                    added.push(m.slug);
                }
                continue;
            }
            added.push(m.slug.clone());
            info.models.push(custom_model_info(m));
        }
        if added.is_empty() {
            self.providers_extra.overlaid.remove(&id);
        } else {
            self.providers_extra.overlaid.insert(id, added);
        }
    }

    /// The custom models of the instance `config` runs on, as a session
    /// gets them ([`crate::provider::SessionSpec::models`]).
    pub(crate) fn custom_model_infos(&self, config: &ThreadConfig) -> Vec<ModelInfo> {
        self.providers_extra
            .extras_of(config.instance_id())
            .map(|e| e.models.iter().cloned().map(custom_model_info).collect())
            .unwrap_or_default()
    }

    fn set_custom_models(&mut self, instance: &str, models: Vec<CustomModel>) -> CommandResult {
        if !self.instance_exists(instance) {
            return Err("That agent no longer exists.".into());
        }
        let models = sanitize_models(models)?;
        self.providers_extra.edit(instance, |e| e.models = models)?;
        // Swap the models listed now for the new ones.
        if let Some(ix) = self.providers.iter().position(|p| p.instance_id() == instance) {
            let mut info = self.providers[ix].clone();
            let old = self.providers_extra.overlaid.remove(instance).unwrap_or_default();
            info.models.retain(|m| !old.contains(&m.slug));
            self.add_custom_models(&mut info);
            self.providers[ix] = info;
            self.emit(Event::Providers(self.providers.clone()));
        }
        self.providers_state_changed();
        reply(ProvidersReply::State(Box::new(self.providers_state())))
    }

    // ── Secrets ──────────────────────────────────────────────────────────

    fn set_secret(&mut self, instance: String, name: String, value: Option<String>) -> Outcome {
        let name = name.trim().to_owned();
        let check = || -> Result<(), String> {
            if !self.instance_exists(&instance) {
                return Err("That agent no longer exists.".into());
            }
            if !is_env_name(&name) {
                return Err(format!("“{name}” isn’t a variable name: use letters, digits and _, not starting with a digit."));
            }
            if let Some(v) = &value {
                if v.is_empty() {
                    return Err("Give the secret a value, or remove it.".into());
                }
                let names = self.providers_extra.extras_of(&instance).map(|e| e.secrets.len()).unwrap_or(0);
                if names >= SECRETS_MAX && !self.providers_extra.extras_of(&instance).is_some_and(|e| e.secrets.contains(&name)) {
                    return Err(format!("An agent can have at most {SECRETS_MAX} secrets."));
                }
            }
            Ok(())
        };
        if let Err(e) = check() {
            return Outcome::Ready(Err(e));
        }
        let secrets = self.providers_extra.secrets();
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let (id, key, cached) = (instance.clone(), name.clone(), value.clone());
            tokio::task::spawn_blocking(move || match &value {
                Some(v) => secrets.set(&id, &key, v),
                None => secrets.delete(&id, &key),
            })
            .await
            .map_err(|e| e.to_string())??;
            on_engine(&tx, move |o| {
                let extra = &mut o.providers_extra;
                extra.edit(&instance, |e| {
                    e.secrets.retain(|n| *n != name);
                    if cached.is_some() {
                        e.secrets.push(name.clone());
                        e.secrets.sort();
                    }
                })?;
                // The values the next session gets, without reading the
                // keychain on the engine thread again. Unknown when other
                // secrets were never read: then they are read at launch.
                extra.secrets_epoch += 1;
                let only = extra.extras_of(&instance).is_none_or(|e| e.secrets.len() <= 1);
                let mut values = extra.values.lock();
                match values.get_mut(&instance) {
                    Some(list) => {
                        list.retain(|(n, _)| *n != name);
                        list.extend(cached.map(|v| (name, v)));
                    }
                    None if only => {
                        values.insert(instance.clone(), cached.map(|v| (name, v)).into_iter().collect());
                    }
                    None => {}
                }
                drop(values);
                o.providers_state_changed();
                reply(ProvidersReply::State(Box::new(o.providers_state())))
            })
            .await
        }))
    }

    /// Reads every instance's secrets in the background once, so the first
    /// session doesn't wait on the keychain.
    fn preload_secrets(&mut self) {
        let wanted: Vec<(String, Vec<String>)> = self
            .providers_extra
            .extras
            .iter()
            .filter(|e| !e.secrets.is_empty())
            .map(|e| (e.instance.clone(), e.secrets.clone()))
            .collect();
        if wanted.is_empty() {
            return;
        }
        let (secrets, tx) = (self.providers_extra.secrets(), self.internal_tx.clone());
        let epoch = self.providers_extra.secrets_epoch;
        tokio::spawn(async move {
            let read = tokio::task::spawn_blocking(move || {
                wanted.into_iter().map(|(id, names)| (read_secrets(&secrets, &id, &names), id)).collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            let _ = on_engine(&tx, move |o| {
                if o.providers_extra.secrets_epoch != epoch {
                    // Changed meanwhile: what was read may be old.
                    return Ok(Reply::Done);
                }
                let mut values = o.providers_extra.values.lock();
                for (read, id) in read {
                    values.entry(id).or_insert(read);
                }
                drop(values);
                o.providers_state_changed();
                Ok(Reply::Done)
            })
            .await;
        });
    }

    // ── The ACP registry ─────────────────────────────────────────────────

    /// Registry agents already added, by agent id → instance id.
    fn registry_instances(&self) -> HashMap<String, String> {
        let configured = &self.store.settings().agents.instances;
        self.providers_extra
            .extras
            .iter()
            .filter(|e| configured.iter().any(|i| i.id == e.instance))
            .filter_map(|e| e.registry.as_ref().map(|r| (r.agent.clone(), e.instance.clone())))
            .collect()
    }

    /// Reads the registry from the network when `refresh` or the copy is
    /// older than an hour; falls back to the copy when that fails.
    fn registry_read(&mut self, refresh: bool) -> impl Future<Output = Result<RegistryRead, String>> + Send + 'static {
        let fresh = self.providers_extra.registry_copy().is_some_and(|c| now_ms().saturating_sub(c.fetched_ms) < REGISTRY_FRESH_MS);
        let fetch = (refresh || !fresh).then(|| self.providers_extra.fetch.clone());
        let tx = self.internal_tx.clone();
        async move {
            let mut read: Option<(Vec<Entry>, String)> = None;
            let mut problem = None;
            if let Some(fetch) = fetch {
                match fetch(registry::URL.to_owned()).await {
                    Ok(r) if r.status == 200 => {
                        let text = String::from_utf8_lossy(&r.body).into_owned();
                        match registry::parse(&text) {
                            Ok(entries) => read = Some((entries, text)),
                            Err(e) => problem = Some(e),
                        }
                    }
                    Ok(r) => problem = Some(format!("The ACP registry answered HTTP {}.", r.status)),
                    Err(e) => problem = Some(e),
                }
            }
            on_engine_value(&tx, move |o| {
                let extra = &mut o.providers_extra;
                if let Some((entries, text)) = read {
                    let path = extra.dir.join(REGISTRY_FILE);
                    let tmp = path.with_extension("json.tmp");
                    if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)) {
                        log::warn!("acp registry: couldn’t keep a copy ({e})");
                    }
                    extra.registry = Some(RegistryCopy { entries, fetched_ms: now_ms() });
                    extra.registry_problem = None;
                    extra.registry_failures = 0;
                    extra.registry_retry_ms = 0;
                } else if problem.is_some() {
                    extra.registry_problem = problem.clone();
                    extra.registry_failures = extra.registry_failures.saturating_add(1);
                    extra.registry_retry_ms = now_ms() + updates::retry_after_ms(extra.registry_failures);
                }
                let added = o.registry_instances();
                let extra = &mut o.providers_extra;
                match extra.registry_copy() {
                    Some(copy) => Ok((copy.entries.clone(), copy.fetched_ms, problem, added)),
                    None => Err(problem.unwrap_or_else(|| "The ACP registry couldn’t be read.".into())),
                }
            })
            .await
        }
    }

    fn read_registry(&mut self, refresh: bool) -> Outcome {
        let read = self.registry_read(refresh);
        let host = self.providers_extra.host.clone();
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let (entries, fetched_ms, problem, added) = read.await?;
            let agents = tokio::task::spawn_blocking(move || {
                let host = host();
                entries.iter().map(|e| registry::describe(e, &host, added.get(&e.id).cloned())).collect::<Vec<_>>()
            })
            .await
            .map_err(|e| e.to_string())?;
            let registry = AcpRegistry { agents, fetched_ms, problem: problem.map(|p| format!("{p} Showing the list as last read.")) };
            // The registry's versions feed the update checks of agents added
            // from it.
            let _ = on_engine(&tx, |o| {
                o.providers_state_changed();
                Ok(Reply::Done)
            })
            .await;
            reply(ProvidersReply::Registry(Box::new(registry)))
        }))
    }

    fn add_from_registry(&mut self, agent: String) -> Outcome {
        if let Some(instance) = self.registry_instances().get(&agent) {
            return Outcome::Ready(Err(format!("That agent is already added, as “{instance}”.")));
        }
        let read = self.registry_read(false);
        let host = self.providers_extra.host.clone();
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let (entries, _, _, _) = read.await?;
            let entry = entries.into_iter().find(|e| e.id == agent).ok_or("The ACP registry no longer lists that agent.")?;
            let (entry, launch) = tokio::task::spawn_blocking(move || {
                let launch = registry::resolve(&entry, &host());
                (entry, launch)
            })
            .await
            .map_err(|e| e.to_string())?;
            let launch = launch?;
            on_engine(&tx, move |o| o.add_registry_instance(&entry, &launch)).await
        }))
    }

    fn add_registry_instance(&mut self, entry: &Entry, launch: &RegistryLaunch) -> CommandResult {
        if let Some(instance) = self.registry_instances().get(&entry.id) {
            return Err(format!("That agent is already added, as “{instance}”."));
        }
        let mut settings = self.store.settings().clone();
        let id = registry::instance_id(&entry.id, |id| {
            settings.agents.instances.iter().any(|i| i.id == id)
                || presets::all().iter().any(|p| p.instance.id == id)
                || ProviderKind::ALL.iter().any(|k| k.id() == id)
        });
        settings.agents.instances.push(registry::instance(id.clone(), entry, launch));
        let origin = RegistryOrigin { agent: entry.id.clone(), version: entry.version.clone(), runner: launch.runner };
        self.providers_extra.edit(&id, |e| e.registry = Some(origin))?;
        self.update_settings(settings)?;
        self.providers_state_changed();
        reply(ProvidersReply::Added { instance: id })
    }

    // ── Update checks ────────────────────────────────────────────────────

    /// The installed instances whose releases Orbit can read.
    fn update_targets(&self) -> Vec<Target> {
        let mut out = Vec::new();
        for (instance, _) in presets::effective(&self.store.settings().agents.instances) {
            let Some(info) = self.providers.iter().find(|p| p.instance_id() == instance.id && p.installed) else { continue };
            if let Some(origin) = self.providers_extra.extras_of(&instance.id).and_then(|e| e.registry.clone()) {
                let installed = match origin.runner {
                    RegistryRunner::Binary => info.version.clone(),
                    _ => Some(origin.version.clone()),
                };
                out.push(Target { instance: instance.id.clone(), installed, source: UpdateSource::Registry { agent: origin.agent }, command: None });
                continue;
            }
            // Not `launch_of`: that reads secrets.
            let runtime = self.store.settings().provider(instance.kind);
            let configured = instance.launch(&runtime).0.unwrap_or_else(|| instance.kind.id().to_owned());
            let program = updates::resolved(info.binary.as_deref(), &configured);
            if updates::is_runner(&program) {
                continue;
            }
            let Some(known) = updates::known(instance.kind, &program) else { continue };
            out.push(Target {
                instance: instance.id.clone(),
                installed: info.version.clone(),
                source: UpdateSource::Npm { package: known.package.to_owned() },
                command: Some(updates::updater(known, &program)),
            });
        }
        out
    }

    fn set_update_checks(&mut self, on: bool) -> CommandResult {
        if self.providers_extra.auto_checks != on {
            self.providers_extra.auto_checks = on;
            if let Err(e) = self.providers_extra.save() {
                self.providers_extra.auto_checks = !on;
                return Err(e);
            }
            self.providers_state_changed();
            if on {
                // What fell due while they were off is read now.
                self.check_due_updates();
            }
        }
        reply(ProvidersReply::State(Box::new(self.providers_state())))
    }

    /// Whether update checks nobody asked for run: the switch is on and
    /// the background activity profile allows them (not on battery saver).
    fn background_update_checks(&self) -> bool {
        self.providers_extra.auto_checks && self.store.settings().activity.checks_updates() && !self.background_paused()
    }

    fn check_updates(&mut self, force: bool) -> Outcome {
        if !force && !self.background_update_checks() {
            return Outcome::Ready(reply(ProvidersReply::State(Box::new(self.providers_state()))));
        }
        let now = now_ms();
        let targets = self.update_targets();
        let mut packages: Vec<String> = targets
            .iter()
            .filter_map(|t| match &t.source {
                UpdateSource::Npm { package } => Some(package.clone()),
                _ => None,
            })
            .filter(|p| force || self.providers_extra.latest.get(p).is_none_or(|l| now >= l.retry_ms))
            .filter(|p| !self.providers_extra.in_flight.contains(p))
            .collect();
        packages.sort();
        packages.dedup();
        let registry_due = targets.iter().any(|t| matches!(t.source, UpdateSource::Registry { .. }))
            && !self.providers_extra.in_flight.contains(REGISTRY_KEY)
            && (force
                || (now >= self.providers_extra.registry_retry_ms
                    && self
                        .providers_extra
                        .registry_copy()
                        .is_none_or(|c| now.saturating_sub(c.fetched_ms) >= updates::CHECK_EVERY_MS)));
        if packages.is_empty() && !registry_due {
            return Outcome::Ready(reply(ProvidersReply::State(Box::new(self.providers_state()))));
        }
        let registry = registry_due.then(|| self.registry_read(true));
        let mut reading = packages.clone();
        if registry_due {
            reading.push(REGISTRY_KEY.to_owned());
        }
        self.providers_extra.in_flight.extend(reading.iter().cloned());
        // Released when the work ends, and also when it is dropped before
        // it ends: otherwise these packages would never be checked again.
        let reserved = Reserved { keys: reading, tx: Some(self.internal_tx.clone()) };
        let fetch = self.providers_extra.fetch.clone();
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let mut tasks = tokio::task::JoinSet::new();
            for package in packages {
                let fetch = fetch.clone();
                tasks.spawn(async move {
                    let read = match fetch(updates::npm_latest_url(&package)).await {
                        Ok(r) if r.status == 200 => updates::parse_npm_latest(&String::from_utf8_lossy(&r.body)),
                        Ok(r) if r.status == 404 => Err(format!("npm doesn’t know the package {package}.")),
                        Ok(r) => Err(format!("The npm registry answered HTTP {}.", r.status)),
                        Err(e) => Err(e),
                    };
                    (package, read)
                });
            }
            let mut read = Vec::new();
            while let Some(done) = tasks.join_next().await {
                if let Ok(done) = done {
                    read.push(done);
                }
            }
            if let Some(registry) = registry {
                // A failure is kept as the registry's problem.
                let _ = registry.await;
            }
            on_engine(&tx, move |o| {
                let now = now_ms();
                reserved.release(o);
                for (package, result) in read {
                    let entry = o.providers_extra.latest.entry(package).or_default();
                    match result {
                        Ok(version) => {
                            *entry = Latest { version: Some(version), checked_ms: now, problem: None, failures: 0, retry_ms: now + updates::CHECK_EVERY_MS };
                        }
                        Err(problem) => {
                            entry.failures = entry.failures.saturating_add(1);
                            entry.retry_ms = now + updates::retry_after_ms(entry.failures);
                            entry.problem = Some(problem);
                        }
                    }
                }
                o.providers_extra.save_versions();
                o.providers_state_changed();
                reply(ProvidersReply::State(Box::new(o.providers_state())))
            })
            .await
        }))
    }

    fn update_agent(&mut self, instance: &str) -> Outcome {
        let Some(target) = self.update_targets().into_iter().find(|t| t.instance == instance) else {
            return Outcome::Ready(Err("Orbit can’t update that agent: it isn’t installed, or Orbit doesn’t know how it updates.".into()));
        };
        if let Some(other) = self.providers_extra.running.values().find(|r| r.updates(&target)) {
            let message = if other.instance == instance {
                "That agent is already updating.".to_owned()
            } else {
                format!("That agent is already updating: it shares its installation with {}, whose update is running.", other.instance)
            };
            return Outcome::Ready(Err(message));
        }
        match target.source {
            UpdateSource::Registry { .. } => self.repin(instance.to_owned()),
            _ => Outcome::Ready(self.run_updater(&target)),
        }
    }

    /// Runs the agent's updater in a terminal the user watches.
    fn run_updater(&mut self, target: &Target) -> CommandResult {
        let command = target.command.clone().ok_or("Orbit doesn’t know how this agent updates.")?;
        let cwd = dirs::home_dir().unwrap_or_else(std::env::temp_dir).display().to_string();
        let Reply::Terminal(term) = self.cli_command(Command::RunInTerminal { cwd, command: command.clone(), cols: 120, rows: 30 })? else {
            return Err("The updater didn’t start.".into());
        };
        self.providers_extra.running.insert(term, RunningUpdate { instance: target.instance.clone(), command: Some(command.clone()) });
        self.providers_state_changed();
        reply(ProvidersReply::Updating { term, command })
    }

    /// Moves a registry agent to the registry's current version.
    fn repin(&mut self, instance: String) -> Outcome {
        let read = self.registry_read(false);
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let (entries, ..) = read.await?;
            on_engine(&tx, move |o| o.repin_to(&instance, &entries)).await
        }))
    }

    fn repin_to(&mut self, id: &str, entries: &[Entry]) -> CommandResult {
        let origin = self.providers_extra.extras_of(id).and_then(|e| e.registry.clone()).ok_or("That agent wasn’t added from the ACP registry.")?;
        let entry = entries.iter().find(|e| e.id == origin.agent).ok_or("The ACP registry no longer lists that agent.")?;
        if !version_newer(&entry.version, &origin.version) {
            return Err(format!("{} {} is the newest version.", entry.name, origin.version));
        }
        let new = registry::pinned_spec(entry, origin.runner)
            .ok_or("This agent runs a program you installed: update it the way you installed it.")?
            .to_owned();
        let mut settings = self.store.settings().clone();
        let instance = settings.agents.instances.iter_mut().find(|i| i.id == id).ok_or("That agent no longer exists.")?;
        // The old spec is the new one with the old version.
        let sep = if new.contains("==") { "==" } else { "@" };
        let name = new.rsplit_once(sep).map(|(n, _)| n).unwrap_or(&new);
        let old = format!("{name}{sep}{}", origin.version);
        instance.args = match registry::repin(&instance.args, &old, &new) {
            Some(args) => args,
            None => {
                // The arguments were changed by hand: run the registry's
                // command line for the new version.
                let host = (self.providers_extra.host)();
                registry::resolve(entry, &host).map_err(|e| e.to_string())?.args
            }
        };
        let version = entry.version.clone();
        self.providers_extra.edit(id, |e| {
            if let Some(r) = &mut e.registry {
                r.version = version.clone();
            }
        })?;
        self.update_settings(settings)?;
        self.providers_state_changed();
        reply(ProvidersReply::Repinned { version })
    }

    /// Runs an ACP agent's terminal sign-in: asks the agent for the method
    /// (in the background: it starts the agent), then runs the agent's
    /// command line with the method's arguments in a terminal.
    fn sign_in(&mut self, id: String) -> Outcome {
        let Some(instance) = presets::find(&self.store.settings().agents.instances, &id) else {
            return Outcome::Ready(Err("That agent no longer exists.".into()));
        };
        if instance.kind != ProviderKind::Acp {
            return Outcome::Ready(Err(format!("Sign in to {} with its own command in a terminal.", instance.display_name())));
        }
        if let Some((term, _)) = self.providers_extra.signing_in.iter().find(|(_, i)| **i == id) {
            let command = self.cli.terminals.get(term).map(|r| r.info.command.clone()).unwrap_or_default();
            return Outcome::Ready(reply(ProvidersReply::SigningIn { term: *term, command }));
        }
        let launch = self.launch_of(&instance);
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let login = crate::provider::acp::terminal_login(launch.binary.clone(), &launch.args, &launch.env).await?;
            on_engine(&tx, move |o| o.run_sign_in(id, login, launch.env)).await
        }))
    }

    pub(crate) fn run_sign_in(&mut self, id: String, login: crate::provider::acp::TerminalLogin, base_env: Vec<(String, String)>) -> CommandResult {
        let cwd = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
        // Shown without the environment: it may hold secrets.
        let command = std::iter::once(login.program.display().to_string())
            .chain(login.args.iter().cloned())
            .map(|w| updates::quote(&w))
            .collect::<Vec<_>>()
            .join(" ");
        let mut shell = crate::terminal::Shell::new(login.program.clone()).args(login.args.iter());
        // The method's variables override the instance's own.
        for (name, value) in base_env.iter().filter(|(n, _)| !login.env.iter().any(|(m, _)| m == n)).chain(login.env.iter()) {
            shell = shell.env(name, value);
        }
        let term = self
            .terminals
            .open(&cwd, crate::terminal::TermSize::new(120, 30), Some(shell))
            .map_err(|e| format!("Couldn’t start “{command}”: {e}"))?;
        self.cli.record(term, command.clone(), cwd.display().to_string());
        self.providers_extra.signing_in.insert(term, id);
        reply(ProvidersReply::SigningIn { term, command })
    }

    /// A sign-in ended: the agent is probed again, and a failure is shown
    /// on its card with the end of what the sign-in printed.
    fn sign_in_exited(&mut self, term: TermId, id: String) {
        let Some(instance) = presets::find(&self.store.settings().agents.instances, &id) else { return };
        let record = self.cli.terminals.get(&term);
        let code = record.and_then(|r| r.info.exit_code);
        if code == Some(0) {
            self.probe_instance(&instance);
            return;
        }
        let output = record.map(|r| String::from_utf8_lossy(&r.tail.tail(SIGN_IN_TAIL_BYTES)).into_owned()).unwrap_or_default();
        let message = sign_in_failure(&output);
        if let Some(info) = self.providers.iter_mut().find(|p| p.instance_id() == id) {
            info.message = Some(message);
            self.emit(Event::Providers(self.providers.clone()));
        }
    }

    /// A terminal ended: when it ran an update, check every instance of
    /// that installation again and start the next updater "Update all"
    /// queued.
    pub(crate) fn providers_terminal_exited(&mut self, term: TermId) {
        if let Some(id) = self.providers_extra.signing_in.remove(&term) {
            self.sign_in_exited(term, id);
            return;
        }
        let Some(done) = self.providers_extra.running.remove(&term) else { return };
        // Every instance of the installation it updated reads its version again.
        let ids: Vec<String> = self.update_targets().into_iter().filter(|t| done.updates(t)).map(|t| t.instance).collect();
        let ids = if ids.is_empty() { vec![done.instance] } else { ids };
        for id in ids {
            if let Some(instance) = presets::find(&self.store.settings().agents.instances, &id) {
                self.probe_instance(&instance);
            }
        }
        self.start_queued_update();
        self.providers_state_changed();
    }

    /// "Update all": registry agents move to the registry's newest
    /// version now; the others' updaters run one at a time.
    fn update_all(&mut self) -> CommandResult {
        let due: Vec<AgentUpdate> =
            self.providers_state().updates.into_iter().filter(|u| u.available() && u.running.is_none() && !u.queued).collect();
        if due.is_empty() {
            return Err("Every agent is up to date.".into());
        }
        let entries = self.providers_extra.registry_copy().map(|c| c.entries.clone()).unwrap_or_default();
        let mut queued_commands: Vec<String> = Vec::new();
        let mut out = Vec::new();
        for update in due {
            let outcome = match update.source {
                UpdateSource::Registry { .. } => match self.repin_to(&update.instance, &entries) {
                    Ok(Reply::Providers(ProvidersReply::Repinned { version })) => UpdateOutcome::Repinned { version },
                    Ok(_) => UpdateOutcome::Failed { message: "The agent didn’t move to the new version.".into() },
                    Err(message) => UpdateOutcome::Failed { message },
                },
                _ => {
                    // Instances that share an installation share its updater:
                    // one runs for all of them.
                    let shared = update.command.as_ref().is_some_and(|c| queued_commands.contains(c));
                    if !shared {
                        self.providers_extra.update_queue.push(update.instance.clone());
                        queued_commands.extend(update.command.clone());
                    }
                    UpdateOutcome::Queued
                }
            };
            out.push(UpdateStarted { instance: update.instance, outcome });
        }
        // The first queued updater starts now unless one already runs.
        if let Some((term, instance)) = self.start_queued_update() {
            let state = self.providers_state();
            let command = state.update(&instance).and_then(|u| u.command.clone()).unwrap_or_default();
            // Every instance of that installation is updating now.
            for entry in out.iter_mut().filter(|e| matches!(e.outcome, UpdateOutcome::Queued)) {
                if entry.instance == instance || state.update(&entry.instance).is_some_and(|u| u.running == Some(term)) {
                    entry.outcome = UpdateOutcome::Running { term, command: command.clone() };
                }
            }
        }
        self.providers_state_changed();
        reply(ProvidersReply::UpdatingAll(out))
    }

    /// Starts the next queued updater when none runs: its terminal and
    /// instance. One that can't start is skipped (with a warning).
    fn start_queued_update(&mut self) -> Option<(TermId, String)> {
        while self.providers_extra.running.is_empty() && !self.providers_extra.update_queue.is_empty() {
            let instance = self.providers_extra.update_queue.remove(0);
            let Some(target) = self.update_targets().into_iter().find(|t| t.instance == instance) else { continue };
            match self.run_updater(&target) {
                Ok(Reply::Providers(ProvidersReply::Updating { term, .. })) => return Some((term, instance)),
                Ok(_) => {}
                Err(e) => log::warn!("agents: the update of {instance} didn’t start: {e}"),
            }
        }
        None
    }

    /// Background work: the secrets are read once, and every hour the
    /// update checks that are due run (each package on its own schedule,
    /// backing off when it fails).
    pub(crate) fn providers_tick(&mut self) {
        if !self.providers_extra.started {
            self.providers_extra.started = true;
            self.preload_secrets();
            self.providers_extra.next_check = Some(Instant::now() + self.store.settings().activity.interval(CHECK_TICK));
        }
        if self.providers_extra.next_check.is_some_and(|at| Instant::now() >= at) {
            self.providers_extra.next_check = Some(Instant::now() + self.store.settings().activity.interval(CHECK_TICK));
            self.check_due_updates();
        }
    }

    /// Reads, in the background, the latest versions whose check is due:
    /// called when a probe finds an agent (so a check asked for before the
    /// probes answered still sees it) and from [`Self::providers_tick`].
    /// Only when probes run (tests and tools never reach the network on
    /// their own) and the user left automatic checks on.
    pub(crate) fn check_due_updates(&mut self) {
        if !self.probes || !self.background_update_checks() {
            return;
        }
        if let Outcome::Deferred(work) = self.check_updates(false) {
            tokio::spawn(async move {
                if let Err(e) = work.await {
                    log::info!("agent update check: {e}");
                }
            });
        }
    }
}

/// Packages (and the registry) a check reserved in
/// [`ProvidersExtra::in_flight`]. The check releases them when it ends; if
/// its work is dropped first (a caller that can't run it, an engine
/// shutting down), dropping this releases them on the engine thread.
struct Reserved {
    keys: Vec<String>,
    tx: Option<crossfire::MTx<crossfire::mpsc::List<super::orchestrator::Internal>>>,
}

impl Reserved {
    fn release(mut self, o: &mut Orchestrator) {
        self.tx = None;
        for key in self.keys.drain(..) {
            o.providers_extra.in_flight.remove(&key);
        }
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        use crossfire::BlockingTxTrait as _;
        let Some(tx) = self.tx.take() else { return };
        let keys = std::mem::take(&mut self.keys);
        let _ = tx.send(super::orchestrator::Internal::Run(Box::new(move |o: &mut Orchestrator| {
            for key in keys {
                o.providers_extra.in_flight.remove(&key);
            }
        })));
    }
}

/// Bytes of a failed sign-in's output read for its message (enough for
/// [`SIGN_IN_TAIL_CHARS`] after escapes are stripped).
const SIGN_IN_TAIL_BYTES: usize = 16 * 1024;
/// Chars of a failed sign-in's output kept in its message: the end, where
/// the error is.
const SIGN_IN_TAIL_CHARS: usize = 500;

/// The message for a sign-in that ended without success: the end of its
/// output (escapes stripped, lines joined), cut on a char boundary so a
/// character split by the cut never shows up as a broken one.
pub(crate) fn sign_in_failure(output: &str) -> String {
    const LEAD: &str = "The sign-in didn’t finish successfully.";
    let plain = crate::forge::cli::strip_ansi(output);
    let lines: Vec<&str> = plain.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let joined = lines.join(" ");
    // A character the byte window cut shows as U+FFFD: not part of it.
    let text = joined.trim_start_matches('\u{FFFD}').trim_start();
    if text.is_empty() {
        return LEAD.to_owned();
    }
    let count = text.chars().count();
    if count <= SIGN_IN_TAIL_CHARS {
        return format!("{LEAD} {text}");
    }
    // The tail is counted in chars, so it never starts on half of one.
    let tail: String = text.chars().skip(count - (SIGN_IN_TAIL_CHARS - 1)).collect();
    format!("{LEAD} …{}", tail.trim_start())
}

/// [`on_engine`] for work that returns a value rather than a reply.
async fn on_engine_value<T: Send + 'static>(
    tx: &crossfire::MTx<crossfire::mpsc::List<super::orchestrator::Internal>>,
    work: impl FnOnce(&mut Orchestrator) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    use crossfire::BlockingTxTrait as _;
    let (reply, rx) = tokio::sync::oneshot::channel();
    let run = super::orchestrator::Internal::Run(Box::new(move |o: &mut Orchestrator| {
        let _ = reply.send(work(o));
    }));
    tx.send(run).map_err(|_| "The engine stopped.".to_owned())?;
    rx.await.unwrap_or_else(|_| Err("The engine stopped.".into()))
}

/// Trims, drops blanks and duplicates, and bounds the list.
/// A custom model as the model list shows it.
fn custom_model_info(m: CustomModel) -> ModelInfo {
    ModelInfo {
        name: m.display_name().to_owned(),
        slug: m.slug,
        description: Some(CUSTOM_MODEL_NOTE.into()),
        context_window: m.context_window,
        is_default: false,
        options: m.options,
    }
}

/// A custom model's options: ids are one word, each at most once; a choice
/// list has choices with distinct ids and at most one default.
fn sanitize_options(options: Vec<OptionDescriptor>) -> Result<Vec<OptionDescriptor>, String> {
    if options.len() > CUSTOM_MODEL_OPTIONS_MAX {
        return Err(format!("a model can have at most {CUSTOM_MODEL_OPTIONS_MAX} options."));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for mut option in options {
        option.id = option.id.trim().to_owned();
        if option.id.is_empty() || option.id.chars().any(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
            return Err(format!("“{}” isn’t an option id: use letters, digits, - and _.", option.id));
        }
        if !seen.insert(option.id.clone()) {
            return Err(format!("the option {} is given twice.", option.id));
        }
        if option.label.trim().is_empty() {
            option.label = humanize_id(&option.id);
        }
        if let OptionKind::Select { choices } = &mut option.kind {
            let mut ids = HashSet::new();
            choices.retain(|c| !c.id.trim().is_empty() && ids.insert(c.id.clone()));
            if choices.is_empty() {
                return Err(format!("the option {} has no choices.", option.id));
            }
            let mut defaulted = false;
            for c in choices.iter_mut() {
                if c.is_default {
                    c.is_default = !defaulted;
                    defaulted = true;
                }
                if c.label.trim().is_empty() {
                    c.label = humanize_id(&c.id);
                }
            }
        }
        out.push(option);
    }
    Ok(out)
}

fn sanitize_models(models: Vec<CustomModel>) -> Result<Vec<CustomModel>, String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for m in models {
        let slug = m.slug.trim().to_owned();
        if slug.is_empty() {
            continue;
        }
        if slug.len() > CUSTOM_MODEL_SLUG_MAX || slug.chars().any(char::is_whitespace) {
            return Err(format!("“{slug}” isn’t a model id: it must be one word of at most {CUSTOM_MODEL_SLUG_MAX} characters."));
        }
        if seen.insert(slug.clone()) {
            let options = sanitize_options(m.options).map_err(|e| format!("{slug}: {e}"))?;
            out.push(CustomModel { slug, name: m.name.trim().to_owned(), context_window: m.context_window, options });
        }
    }
    if out.len() > CUSTOM_MODELS_MAX {
        return Err(format!("An agent can have at most {CUSTOM_MODELS_MAX} custom models."));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extras_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut extra = ProvidersExtra::open(dir.path());
        extra
            .edit("claude", |e| {
                e.models.push(CustomModel { slug: "claude-next".into(), name: String::new(), context_window: 0, options: vec![] });
                e.secrets.push("ANTHROPIC_API_KEY".into());
            })
            .unwrap();
        extra.edit("gemini", |_| {}).unwrap();
        let back = ProvidersExtra::open(dir.path());
        assert_eq!(back.extras.len(), 1, "empty extras are not kept");
        assert_eq!(back.extras[0].secrets, ["ANTHROPIC_API_KEY"]);
        let bytes = std::fs::read(dir.path().join(EXTRAS_FILE)).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("sk-"), "the file holds names only");
    }

    #[test]
    fn a_file_from_before_the_update_check_switch_reads_as_checks_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EXTRAS_FILE);
        // Version 1: the version byte, then the instances alone.
        let old = vec![InstanceExtras { instance: "claude".into(), secrets: vec!["ANTHROPIC_API_KEY".into()], ..Default::default() }];
        let mut bytes = vec![EXTRAS_VERSION_1];
        encode_into(&old, &mut bytes);
        std::fs::write(&path, bytes).unwrap();
        let mut extra = ProvidersExtra::open(dir.path());
        assert_eq!(extra.extras, old, "the instances survive the new format");
        assert!(extra.auto_checks, "checks were automatic before the switch existed");
        // Switched off, it is written in the new format and stays off.
        extra.auto_checks = false;
        extra.save().unwrap();
        assert_eq!(std::fs::read(&path).unwrap()[0], EXTRAS_VERSION);
        let back = ProvidersExtra::open(dir.path());
        assert_eq!(back.extras, old);
        assert!(!back.auto_checks);
        // Missing or unreadable: on.
        std::fs::write(&path, [EXTRAS_VERSION, 0xff, 0xff, 0xff]).unwrap();
        assert!(ProvidersExtra::open(dir.path()).auto_checks);
        assert!(ProvidersExtra::open(&dir.path().join("none")).auto_checks);
    }

    #[test]
    fn custom_models_from_before_options_keep_their_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EXTRAS_FILE);
        let old = v2::ExtrasFile {
            instances: vec![v2::Extras {
                instance: "claude".into(),
                models: vec![v2::CustomModel { slug: "claude-next".into(), name: "Next".into(), context_window: 9 }],
                secrets: vec![],
                registry: None,
            }],
            auto_update_checks: false,
        };
        let mut bytes = vec![EXTRAS_VERSION_2];
        encode_into(&old, &mut bytes);
        std::fs::write(&path, bytes).unwrap();
        let extra = ProvidersExtra::open(dir.path());
        assert_eq!(
            extra.extras[0].models,
            [CustomModel { slug: "claude-next".into(), name: "Next".into(), context_window: 9, options: vec![] }]
        );
        assert!(!extra.auto_checks);
    }

    #[test]
    fn custom_model_options_are_checked() {
        let choice = |id: &str, default: bool| OptionChoice { id: id.into(), label: String::new(), description: None, is_default: default };
        let effort = OptionDescriptor {
            id: "effort".into(),
            label: String::new(),
            description: None,
            kind: OptionKind::Select { choices: vec![choice("low", true), choice("high", true), choice("low", false), choice(" ", false)] },
        };
        let out = sanitize_options(vec![effort.clone()]).unwrap();
        let OptionKind::Select { choices } = &out[0].kind else { panic!() };
        assert_eq!(out[0].label, "Effort");
        assert_eq!(choices.iter().map(|c| (c.id.as_str(), c.label.as_str(), c.is_default)).collect::<Vec<_>>(), [("low", "Low", true), ("high", "High", false)]);
        assert!(sanitize_options(vec![effort.clone(), effort.clone()]).unwrap_err().contains("twice"));
        let bad = OptionDescriptor { id: "two words".into(), ..effort.clone() };
        assert!(sanitize_options(vec![bad]).is_err());
        let empty = OptionDescriptor { kind: OptionKind::Select { choices: vec![] }, ..effort };
        assert!(sanitize_options(vec![empty]).unwrap_err().contains("no choices"));
    }

    #[test]
    fn custom_models_are_trimmed_and_checked() {
        let m = |slug: &str| CustomModel { slug: slug.into(), name: " Next ".into(), context_window: 0, options: vec![] };
        let out = sanitize_models(vec![m(" a "), m(""), m("a"), m("b")]).unwrap();
        assert_eq!(out.iter().map(|m| m.slug.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(out[0].name, "Next");
        assert!(sanitize_models(vec![m("two words")]).is_err());
        assert!(sanitize_models((0..65).map(|i| m(&format!("m{i}"))).collect()).is_err());
    }
}
