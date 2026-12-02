//! The managed policy: what an administrator allows on this computer.
//!
//! Read once when the engine starts, from the first of:
//!
//! * the file `ORBIT_POLICY_FILE` names (for testing a policy before
//!   deploying it);
//! * `/Library/Application Support/Orbit/policy.json` (macOS),
//!   `%ProgramFiles%\Orbit\policy.json` (Windows),
//!   `/etc/orbit/policy.json` (Linux and the rest).
//!
//! The file is JSON (`docs/POLICY.md`):
//!
//! ```json
//! { "schemaVersion": 1, "organization": "Example Corp",
//!   "supportUrl": "https://it.example.com/orbit",
//!   "limits": { "maxAccess": "auto-edit" } }
//! ```
//!
//! `maxAccess` takes Orbit's ids (`readonly`, `ask`, `auto-edit`, `auto`,
//! `full`) and T3 Code's `maxRuntimeMode` names. A file that exists but
//! can't be read as a policy caps every thread at Ask first and says why,
//! so a typo never grants more than the policy meant.
//!
//! The engine enforces the ceiling for every client: a thread can't be set
//! above it, and a thread already above it (set before the policy came) is
//! lowered before its next turn and its agent is never started above it.

use std::path::{Path, PathBuf};

use orbit_proto::*;
use serde::Deserialize;

use super::orchestrator::Orchestrator;

/// Names the policy file to read instead of the system one.
pub const POLICY_ENV: &str = "ORBIT_POLICY_FILE";

/// The system policy file of this platform.
pub fn system_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/Orbit/policy.json")
    } else if cfg!(windows) {
        let base = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        base.join("Orbit").join("policy.json")
    } else {
        PathBuf::from("/etc/orbit/policy.json")
    }
}

/// The policy in force, if this computer has one. The crate's own tests
/// never read the computer's policy.
pub fn load() -> Option<ManagedPolicy> {
    if cfg!(test) {
        return None;
    }
    let path = std::env::var_os(POLICY_ENV).map(PathBuf::from).unwrap_or_else(system_path);
    read(&path)
}

/// The policy in `path`; `None` when there is no such file.
pub fn read(path: &Path) -> Option<ManagedPolicy> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(broken(path, format!("Couldn’t read it: {e}"))),
    };
    let policy = parse(&text, path);
    if let Some(problem) = &policy.problem {
        log::warn!("managed policy {}: {problem}", path.display());
    }
    Some(policy)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct File {
    schema_version: u32,
    organization: String,
    #[serde(default)]
    support_url: Option<String>,
    #[serde(default)]
    limits: Limits,
    /// Kept for T3 Code policies; Orbit manages no settings through it.
    #[serde(default)]
    #[allow(dead_code)]
    settings: Option<sonic_rs::Value>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    #[serde(default)]
    max_access: Option<String>,
    /// T3 Code's name for the same ceiling.
    #[serde(default)]
    max_runtime_mode: Option<String>,
}

/// Reads a policy file's text. Problems are reported in the policy, which
/// then allows at most Ask first.
pub fn parse(text: &str, source: &Path) -> ManagedPolicy {
    let file: File = match sonic_rs::from_str(text) {
        Ok(file) => file,
        Err(e) => return broken(source, format!("It isn’t a valid policy: {e}")),
    };
    if file.schema_version != 1 {
        return broken(source, format!("Schema version {} is newer than this Orbit reads (1); update Orbit.", file.schema_version));
    }
    if file.organization.trim().is_empty() {
        return broken(source, "It names no organization.".into());
    }
    let wanted = file.limits.max_access.or(file.limits.max_runtime_mode);
    let max_access = match wanted.as_deref().map(|id| (id, Access::from_id(id))) {
        None => None,
        Some((_, Some(access))) => Some(access),
        Some((id, None)) => {
            let mut policy = broken(source, format!("“{id}” isn’t an access level (readonly, ask, auto-edit, auto or full)."));
            policy.organization = file.organization.trim().to_owned();
            return policy;
        }
    };
    ManagedPolicy {
        organization: file.organization.trim().to_owned(),
        support_url: file.support_url.map(|u| u.trim().to_owned()).filter(|u| u.starts_with("https://") || u.starts_with("http://")),
        max_access,
        source: source.display().to_string(),
        problem: None,
    }
}

/// A policy file that exists but doesn't read: Ask first at most.
fn broken(source: &Path, problem: String) -> ManagedPolicy {
    ManagedPolicy {
        organization: String::new(),
        support_url: None,
        max_access: Some(Access::Ask),
        source: source.display().to_string(),
        problem: Some(problem),
    }
}

impl Orchestrator {
    /// The policy in force.
    pub(crate) fn policy(&self) -> Option<&ManagedPolicy> {
        self.providers_extra.policy.as_ref()
    }

    /// `config` within the policy's ceiling.
    pub(crate) fn within_policy(&self, mut config: ThreadConfig) -> ThreadConfig {
        if let Some(policy) = self.policy() {
            config.access = policy.cap(config.access);
        }
        config
    }

    /// Refuses a config the policy doesn't allow.
    pub(crate) fn check_policy(&self, config: &ThreadConfig) -> Result<(), String> {
        match self.policy() {
            Some(policy) if policy.forbids(config.access) => Err(policy.refusal(config.access)),
            _ => Ok(()),
        }
    }

    /// Lowers a thread set above the ceiling (before the policy came) to
    /// it, before its agent runs again.
    pub(crate) fn lower_to_policy(&mut self, thread: ThreadId) {
        let Some(config) = self.store.thread(thread).map(|t| t.config.clone()) else { return };
        let capped = self.within_policy(config.clone());
        if capped != config {
            self.update_thread(thread, |t| t.config = capped);
        }
    }
}

// ── Managed settings: defaults and locks ────────────────────────────────
//
// The same file's `settings` entries (see `orbit_proto::policy` and
// `docs/POLICY.md`): read once at start from `ORBIT_POLICY` or the system's
// place for it, its defaults seeded where the user still has Orbit's own,
// its locked values and access ceiling enforced on every settings update and
// every thread's access. A file that is not a policy at all is not applied,
// and its error is in [`PolicyState::problems`] for Settings and
// `orbit policy show`; Orbit still starts. Entries it can't use are listed
// the same way while the rest applies.

/// The loaded policy and what clients see of it.
#[derive(Default)]
pub(crate) struct PolicyHold {
    pub(crate) state: PolicyState,
    policy: Option<Policy>,
}

impl PolicyHold {
    /// `settings` with the locked values in place (unchanged without a
    /// policy).
    pub(crate) fn enforce(&self, settings: Settings) -> Settings {
        match &self.policy {
            Some(p) => p.enforce(settings).sanitized(),
            None => settings,
        }
    }
}

impl Orchestrator {
    /// Reads the installed policy, if any.
    pub(crate) fn load_policy(&mut self) {
        let path = orbit_proto::policy::policy_path();
        let source = path.display().to_string();
        match std::fs::read_to_string(&path) {
            Ok(text) => match orbit_proto::policy::parse(&text, &source) {
                Ok(policy) => self.set_policy(policy),
                Err(error) => {
                    log::error!("managed policy not applied: {error}");
                    self.policy = PolicyHold { state: PolicyState { source, problems: vec![error], ..Default::default() }, policy: None };
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::error!("couldn’t read the managed policy {source}: {e}"),
        }
    }

    /// Applies `policy`: its defaults and locks reach the settings now.
    pub(crate) fn set_policy(&mut self, policy: Policy) {
        for problem in &policy.state.problems {
            log::warn!("managed policy {}: {problem}", policy.state.source);
        }
        let old = self.store.settings().clone();
        let seeded = policy.seed(old.clone()).sanitized();
        self.policy = PolicyHold { state: policy.state.clone(), policy: Some(policy) };
        if seeded != old {
            self.emit(Event::SettingsChanged(Box::new(seeded)));
            self.apply_settings(&old);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> ManagedPolicy {
        parse(text, Path::new("/etc/orbit/policy.json"))
    }

    #[test]
    fn a_policy_names_its_organization_and_ceiling() {
        let p = read(r#"{"schemaVersion":1,"organization":" Example Corp ","supportUrl":"https://it.example.com","limits":{"maxAccess":"auto-edit"}}"#);
        assert_eq!(p.organization, "Example Corp");
        assert_eq!(p.support_url.as_deref(), Some("https://it.example.com"));
        assert_eq!(p.max_access, Some(Access::AutoEdit));
        assert_eq!(p.problem, None);
        assert_eq!(p.source, "/etc/orbit/policy.json");
    }

    #[test]
    fn t3_policies_read_too() {
        let p = read(r#"{"schemaVersion":1,"organization":"Example","settings":{"x":{"value":1}},"limits":{"maxRuntimeMode":"approval-required"}}"#);
        assert_eq!(p.max_access, Some(Access::Ask));
        let p = read(r#"{"schemaVersion":1,"organization":"Example","limits":{"maxRuntimeMode":"auto"}}"#);
        assert_eq!(p.max_access, Some(Access::Auto));
    }

    #[test]
    fn no_ceiling_allows_everything() {
        let p = read(r#"{"schemaVersion":1,"organization":"Example"}"#);
        assert_eq!((p.max_access, p.problem), (None, None));
    }

    #[test]
    fn a_broken_policy_allows_at_most_ask_first() {
        for text in [
            "{not json",
            r#"{"schemaVersion":2,"organization":"Example"}"#,
            r#"{"schemaVersion":1,"organization":""}"#,
            r#"{"schemaVersion":1,"organization":"Example","limits":{"maxAccess":"everything"}}"#,
            r#"{"schemaVersion":1,"organization":"Example","unknownKey":true}"#,
        ] {
            let p = read(text);
            assert_eq!(p.max_access, Some(Access::Ask), "{text}");
            assert!(p.problem.is_some(), "{text}");
        }
    }

    #[test]
    fn a_missing_file_is_no_policy() {
        assert_eq!(super::read(Path::new("/no/such/orbit/policy.json")), None);
    }
}
