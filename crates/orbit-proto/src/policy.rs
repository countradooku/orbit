//! Managed policy: settings an administrator sets or locks for everyone
//! who uses Orbit on a computer, read by the engine from a JSON file (see
//! `orbit-core`'s `policy` module and `docs/POLICY.md`).
//!
//! The engine applies it to every settings update; clients read what it
//! holds with [`crate::Command::Policy`] to show which rows are locked and
//! by whom.

use bitcode::{Decode, Encode};

use crate::model::Access;

/// The policy the engine loaded, and what it could not use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PolicyState {
    /// Where it was read from; empty when there is none.
    pub source: String,
    pub organization: String,
    /// Where users ask about it.
    pub support_url: String,
    /// Settings paths (`agents.default_access`) whose value is enforced.
    pub locked: Vec<String>,
    /// Settings paths given a default the user can change.
    pub defaults: Vec<String>,
    /// The most access a thread may have; above it is lowered.
    pub max_access: Option<Access>,
    /// Entries that were not applied, each with why ("unknown setting
    /// `foo.bar`"). The rest of the policy still applies.
    pub problems: Vec<String>,
}

impl PolicyState {
    pub fn is_active(&self) -> bool {
        !self.source.is_empty()
    }

    pub fn is_locked(&self, path: &str) -> bool {
        self.locked.iter().any(|p| p == path)
    }

    /// `access` lowered to the policy's ceiling.
    pub fn cap(&self, access: Access) -> Access {
        match self.max_access {
            Some(max) if rank(access) > rank(max) => max,
            _ => access,
        }
    }
}

fn rank(access: Access) -> u8 {
    match access {
        Access::Readonly => 0,
        Access::Ask => 1,
        Access::AutoEdit => 2,
        Access::Auto => 3,
        Access::Full => 4,
    }
}

#[cfg(feature = "json")]
pub use file::*;

/// Reading policy files: `{"schemaVersion": 1, "organization": "…",
/// "supportUrl": "…", "settings": {"<path>": {"value": …, "locked": true}},
/// "limits": {"maxAccess": "ask"}}`.
#[cfg(feature = "json")]
mod file {
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _, Value};

    use super::PolicyState;
    use crate::model::Access;
    use crate::settings::*;

    /// A parsed policy: what clients see, and the values to apply.
    #[derive(Clone, Debug, Default)]
    pub struct Policy {
        pub state: PolicyState,
        entries: Vec<(&'static str, Value, bool)>,
    }

    /// A value a policy can set.
    trait Managed: Sized {
        fn read(v: &Value) -> Result<Self, String>;
        /// The value as JSON.
        fn json(&self) -> String;
    }

    impl Managed for bool {
        fn read(v: &Value) -> Result<Self, String> {
            v.as_bool().ok_or_else(|| "expected true or false".into())
        }
        fn json(&self) -> String {
            self.to_string()
        }
    }

    impl Managed for u16 {
        fn read(v: &Value) -> Result<Self, String> {
            v.as_u64().and_then(|n| u16::try_from(n).ok()).ok_or_else(|| "expected a whole number up to 65535".into())
        }
        fn json(&self) -> String {
            self.to_string()
        }
    }

    impl Managed for u32 {
        fn read(v: &Value) -> Result<Self, String> {
            v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| "expected a whole number".into())
        }
        fn json(&self) -> String {
            self.to_string()
        }
    }

    impl Managed for String {
        fn read(v: &Value) -> Result<Self, String> {
            v.as_str().map(str::to_owned).ok_or_else(|| "expected a string".into())
        }
        fn json(&self) -> String {
            sonic_rs::to_string(self).unwrap_or_default()
        }
    }

    /// Enums are written as kebab-case names.
    macro_rules! names {
        ($ty:ty { $($name:literal => $variant:path),* $(,)? }) => {
            impl Managed for $ty {
                fn read(v: &Value) -> Result<Self, String> {
                    match v.as_str() {
                        $(Some($name) => Ok($variant),)*
                        _ => Err(format!("expected one of {}", [$(concat!("\"", $name, "\"")),*].join(", "))),
                    }
                }
                fn json(&self) -> String {
                    #[allow(unreachable_patterns)]
                    match self {
                        $($variant => concat!("\"", $name, "\"").to_owned(),)*
                        _ => String::new(),
                    }
                }
            }
        };
    }

    names!(Access { "readonly" => Access::Readonly, "ask" => Access::Ask, "auto-edit" => Access::AutoEdit, "auto" => Access::Auto, "full" => Access::Full });
    names!(ActivityProfile { "balanced" => ActivityProfile::Balanced, "performance" => ActivityProfile::Performance, "battery-saver" => ActivityProfile::BatterySaver });
    names!(StreamingMode { "live" => StreamingMode::Live, "paragraph" => StreamingMode::Paragraph, "turn" => StreamingMode::Turn });
    names!(ColorMode { "system" => ColorMode::System, "light" => ColorMode::Light, "dark" => ColorMode::Dark });
    names!(Motion { "system" => Motion::System, "reduce" => Motion::Reduce, "allow" => Motion::Allow });
    names!(FollowUp { "queue" => FollowUp::Queue, "steer" => FollowUp::Steer });

    /// Every setting a policy can manage: its path and where it lives.
    macro_rules! paths {
        ($($path:literal => $($field:ident).+ : $ty:ty),* $(,)?) => {
            /// The paths a policy can manage, in the order Settings shows them.
            pub const MANAGED_PATHS: &[&str] = &[$($path),*];

            fn set(path: &str, value: &Value, settings: &mut Settings) -> Result<(), String> {
                match path {
                    $($path => { settings.$($field).+ = <$ty as Managed>::read(value)?; Ok(()) })*
                    _ => Err("unknown setting".into()),
                }
            }

            /// The value at `path` in `settings`, as JSON.
            pub fn managed_value(path: &str, settings: &Settings) -> Option<String> {
                match path {
                    $($path => Some(<$ty as Managed>::json(&settings.$($field).+)),)*
                    _ => None,
                }
            }

            /// Whether `settings` holds the same value as `other` at `path`.
            fn same(path: &str, settings: &Settings, other: &Settings) -> bool {
                match path {
                    $($path => settings.$($field).+ == other.$($field).+,)*
                    _ => true,
                }
            }
        };
    }

    paths! {
        "general.confirm_delete" => general.confirm_delete: bool,
        "general.confirm_archive" => general.confirm_archive: bool,
        "general.confirm_unpin" => general.confirm_unpin: bool,
        "general.confirm_terminal_close" => general.confirm_terminal_close: bool,
        "agents.default_access" => agents.default_access: Access,
        "agents.generate_titles" => agents.generate_titles: bool,
        "sessions.idle_minutes" => sessions.idle_minutes: u16,
        "sessions.keep_awake" => sessions.keep_awake: bool,
        "sessions.resume_after_restart" => sessions.resume_after_restart: bool,
        "activity" => activity: ActivityProfile,
        "appearance.mode" => appearance.mode: ColorMode,
        "appearance.light_theme" => appearance.light_theme: String,
        "appearance.dark_theme" => appearance.dark_theme: String,
        "appearance.motion" => appearance.motion: Motion,
        "chat.streaming" => chat.streaming: StreamingMode,
        "chat.math" => chat.math: bool,
        "composer.follow_up" => composer.follow_up: FollowUp,
        "notifications.requests" => notifications.requests: bool,
        "notifications.finished" => notifications.finished: bool,
        "notifications.failed" => notifications.failed: bool,
        "workspace.worktree_root" => workspace.worktree_root: String,
        "workspace.worktree_by_default" => workspace.worktree_by_default: bool,
        "new_projects.base_dir" => new_projects.base_dir: String,
        "new_projects.start_from_origin" => new_projects.start_from_origin: bool,
        "review.colorblind" => review.colorblind: bool,
        "advanced.git_binary" => advanced.git_binary: String,
        "advanced.gh_binary" => advanced.gh_binary: String,
        "advanced.checkpoint_file_limit_mb" => advanced.checkpoint_file_limit_mb: u32,
        "maintenance.prune_checkpoints_days" => maintenance.prune_checkpoints_days: u16,
        "maintenance.keep_checkpoints" => maintenance.keep_checkpoints: u16,
        "maintenance.worktrees.inactive_days" => maintenance.worktrees.inactive_days: u16,
        "maintenance.worktrees.after_settle" => maintenance.worktrees.after_settle: bool,
        "maintenance.worktrees.after_merge" => maintenance.worktrees.after_merge: bool,
        "maintenance.worktrees.unchanged_settled" => maintenance.worktrees.unchanged_settled: bool,
        "maintenance.worktrees.with_thread" => maintenance.worktrees.with_thread: bool,
        "storage.logs_days" => storage.logs_days: u16,
        "storage.browser_artifacts_days" => storage.browser_artifacts_days: u16,
        "labs.workflows" => labs.workflows: bool,
        "labs.linked_environments" => labs.linked_environments: bool,
        "labs.guest_sharing" => labs.guest_sharing: bool,
        "labs.prompt_suggestions" => labs.prompt_suggestions: bool,
        "usage_history.retention_days" => usage_history.retention_days: u16,
    }

    /// The schema version this Orbit reads.
    pub const POLICY_SCHEMA: u64 = 1;

    /// Parses a policy file read from `source`. A file that is not a
    /// policy at all (not JSON, no organization, a newer schema) is an
    /// error; entries that can't be used are listed in
    /// [`PolicyState::problems`] and the rest still applies.
    pub fn parse(text: &str, source: &str) -> Result<Policy, String> {
        let root: Value = sonic_rs::from_str(text).map_err(|e| format!("{source} is not valid JSON: {e}"))?;
        if !root.is_object() {
            return Err(format!("{source} must hold a JSON object."));
        }
        match root.get("schemaVersion").and_then(|v| v.as_u64()) {
            Some(POLICY_SCHEMA) => {}
            Some(n) => return Err(format!("{source} uses policy schema {n}; this Orbit reads schema {POLICY_SCHEMA}.")),
            None => return Err(format!("{source} has no \"schemaVersion\" (1).")),
        }
        let organization = root.get("organization").and_then(|v| v.as_str()).map(str::trim).unwrap_or_default();
        if organization.is_empty() {
            return Err(format!("{source} has no \"organization\": Settings names it on every locked row."));
        }
        let mut policy = Policy {
            state: PolicyState {
                source: source.to_owned(),
                organization: organization.to_owned(),
                support_url: root.get("supportUrl").and_then(|v| v.as_str()).unwrap_or_default().to_owned(),
                ..Default::default()
            },
            entries: Vec::new(),
        };
        let problems = &mut policy.state.problems;
        if let Some(obj) = root.as_object() {
            for (key, _) in obj.iter() {
                if !matches!(key, "schemaVersion" | "organization" | "supportUrl" | "settings" | "limits") {
                    problems.push(format!("unknown key \"{key}\""));
                }
            }
        }
        if let Some(settings) = root.get("settings") {
            let Some(settings) = settings.as_object() else {
                return Err(format!("{source}: \"settings\" must be an object."));
            };
            for (path, entry) in settings.iter() {
                let Some(&known) = MANAGED_PATHS.iter().find(|p| **p == path) else {
                    problems.push(format!("unknown setting \"{path}\" (`orbit policy settings` lists them)"));
                    continue;
                };
                let (value, locked) = match entry.get("value") {
                    Some(value) => (value.clone(), entry.get("locked").and_then(|l| l.as_bool()).unwrap_or(false)),
                    None => {
                        problems.push(format!("\"{path}\": expected {{\"value\": …, \"locked\": true|false}}"));
                        continue;
                    }
                };
                if let Err(e) = set(known, &value, &mut Settings::default()) {
                    problems.push(format!("\"{path}\": {e}"));
                    continue;
                }
                if locked {
                    policy.state.locked.push(known.to_owned());
                } else {
                    policy.state.defaults.push(known.to_owned());
                }
                policy.entries.push((known, value, locked));
            }
        }
        if let Some(limits) = root.get("limits") {
            if let Some(obj) = limits.as_object() {
                for (key, value) in obj.iter() {
                    match key {
                        "maxAccess" => match Access::read(value) {
                            Ok(max) => policy.state.max_access = Some(max),
                            Err(e) => policy.state.problems.push(format!("\"limits.maxAccess\": {e}")),
                        },
                        other => policy.state.problems.push(format!("unknown limit \"{other}\"")),
                    }
                }
            } else {
                return Err(format!("{source}: \"limits\" must be an object."));
            }
        }
        Ok(policy)
    }

    impl Policy {
        /// `settings` with every locked value in place and the access
        /// ceiling applied to new threads.
        pub fn enforce(&self, mut settings: Settings) -> Settings {
            for (path, value, locked) in &self.entries {
                if *locked {
                    let _ = set(path, value, &mut settings);
                }
            }
            settings.agents.default_access = self.state.cap(settings.agents.default_access);
            settings
        }

        /// `settings` with the policy's defaults where the user still has
        /// Orbit's own, then [`Self::enforce`]d. For an engine starting up.
        pub fn seed(&self, mut settings: Settings) -> Settings {
            let builtin = Settings::default();
            for (path, value, locked) in &self.entries {
                if !*locked && same(path, &settings, &builtin) {
                    let _ = set(path, value, &mut settings);
                }
            }
            self.enforce(settings)
        }
    }

    /// Where the policy file is: `ORBIT_POLICY` when set, else the system's
    /// place for it (admin-writable only).
    pub fn policy_path() -> std::path::PathBuf {
        if let Some(path) = std::env::var_os("ORBIT_POLICY").filter(|p| !p.is_empty()) {
            return path.into();
        }
        if cfg!(target_os = "macos") {
            "/Library/Application Support/Orbit/policy.json".into()
        } else if cfg!(windows) {
            let base = std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into());
            std::path::Path::new(&base).join("Orbit").join("policy.json")
        } else {
            "/etc/orbit/policy.json".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "json")]
    #[test]
    fn a_policy_locks_sets_defaults_and_lists_what_it_cannot_use() {
        use crate::settings::*;
        let text = r#"{
            "schemaVersion": 1,
            "organization": "Example Corp",
            "supportUrl": "https://it.example.com",
            "settings": {
                "sessions.keep_awake": { "value": false, "locked": true },
                "activity": { "value": "battery-saver" },
                "storage.logs_days": { "value": "ten", "locked": true },
                "telemetry.endpoint": { "value": "x" }
            },
            "limits": { "maxAccess": "ask", "clients": ["desktop"] }
        }"#;
        let policy = parse(text, "policy.json").unwrap();
        let s = &policy.state;
        assert_eq!((s.organization.as_str(), s.support_url.as_str()), ("Example Corp", "https://it.example.com"));
        assert_eq!(s.locked, ["sessions.keep_awake"]);
        assert_eq!(s.defaults, ["activity"]);
        assert_eq!(s.problems.len(), 3, "{:?}", s.problems);
        assert!(s.problems[0].contains("storage.logs_days") && s.problems[0].contains("whole number"));

        let mut mine = Settings::default();
        mine.agents.default_access = Access::AutoEdit;
        let seeded = policy.seed(mine.clone());
        assert!(!seeded.sessions.keep_awake);
        assert_eq!(seeded.activity, ActivityProfile::BatterySaver, "a default where the user kept Orbit's");
        assert_eq!(seeded.agents.default_access, Access::Ask, "lowered to the ceiling");
        // A user's own choice survives a default but not a lock.
        mine.activity = ActivityProfile::Performance;
        mine.sessions.keep_awake = true;
        let seeded = policy.seed(mine.clone());
        assert_eq!(seeded.activity, ActivityProfile::Performance);
        assert!(!policy.enforce(mine).sessions.keep_awake);
    }

    #[cfg(feature = "json")]
    #[test]
    fn files_that_are_not_policies_are_refused_with_the_reason() {
        assert!(parse("nope", "p.json").unwrap_err().contains("not valid JSON"));
        assert!(parse(r#"{"organization":"X"}"#, "p.json").unwrap_err().contains("schemaVersion"));
        assert!(parse(r#"{"schemaVersion":2,"organization":"X"}"#, "p.json").unwrap_err().contains("schema 2"));
        assert!(parse(r#"{"schemaVersion":1}"#, "p.json").unwrap_err().contains("organization"));
        assert!(parse(r#"{"schemaVersion":1,"organization":"X"}"#, "p.json").unwrap().state.problems.is_empty());
    }

    #[test]
    fn the_ceiling_lowers_only_what_is_above_it() {
        let p = PolicyState { max_access: Some(Access::Ask), ..Default::default() };
        assert_eq!(p.cap(Access::Full), Access::Ask);
        assert_eq!(p.cap(Access::Readonly), Access::Readonly);
        assert_eq!(PolicyState::default().cap(Access::Full), Access::Full);
    }
}
