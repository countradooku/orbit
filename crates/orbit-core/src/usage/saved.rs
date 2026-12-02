//! `<data>/usage.bin`: the usage settings, each account's last readings
//! and their history, so the rings show the last known state at once after a
//! restart. Written whole (beside, then renamed); a file Orbit cannot read
//! starts over rather than failing.

use std::path::Path;

use orbit_proto::*;

use super::burn::Sample;

const FILE: &str = "usage.bin";
/// 2: the settings gained price overrides and aliases ([`v1`] reads 1).
const VERSION: u8 = 2;

#[derive(Clone, Debug, Default, PartialEq, wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Saved {
    pub settings: UsageSettings,
    pub accounts: Vec<SavedAccount>,
}

#[derive(Clone, Debug, PartialEq, wincode::SchemaWrite, wincode::SchemaRead)]
pub struct SavedAccount {
    /// The provider instance id.
    pub instance: String,
    pub plan: Option<String>,
    pub windows: Vec<QuotaWindow>,
    pub updated_ms: u64,
    pub source: QuotaSource,
    /// Each window's samples, oldest first.
    pub history: Vec<(String, Vec<Sample>)>,
}

/// What `dir` holds; the defaults when nothing (readable) is there.
pub fn load(dir: &Path) -> Saved {
    let path = dir.join(FILE);
    let Ok(bytes) = std::fs::read(&path) else { return Saved::default() };
    match bytes.split_first() {
        Some((&VERSION, rest)) => decode(rest).unwrap_or_else(|e| {
            log::warn!("{}: unreadable ({e}); starting over", path.display());
            Saved::default()
        }),
        Some((&1, rest)) => decode::<v1::Saved>(rest).map(Saved::from).unwrap_or_default(),
        _ => Saved::default(),
    }
}

/// Version 1 of the file: settings without prices and aliases.
pub mod v1 {
    use orbit_proto::*;

    use super::SavedAccount;

    #[derive(Clone, Debug, PartialEq, wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct UsageSettings {
        pub failover: FailoverPolicy,
        pub alert_80: bool,
        pub alert_95: bool,
        pub poll: bool,
        pub pins: Vec<AccountPin>,
    }

    #[derive(Clone, Debug, PartialEq, wincode::SchemaWrite, wincode::SchemaRead)]
    pub struct Saved {
        pub settings: UsageSettings,
        pub accounts: Vec<SavedAccount>,
    }

    impl From<Saved> for super::Saved {
        fn from(old: Saved) -> Self {
            let s = old.settings;
            super::Saved {
                settings: orbit_proto::UsageSettings {
                    failover: s.failover,
                    alert_80: s.alert_80,
                    alert_95: s.alert_95,
                    poll: s.poll,
                    pins: s.pins,
                    ..Default::default()
                },
                accounts: old.accounts,
            }
        }
    }
}

pub fn save(dir: &Path, saved: &Saved) -> std::io::Result<()> {
    let path = dir.join(FILE);
    let mut bytes = vec![VERSION];
    encode_into(saved, &mut bytes);
    let tmp = path.with_extension("bin.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_round_trips_and_a_bad_one_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), Saved::default());
        let saved = Saved {
            settings: UsageSettings { failover: FailoverPolicy::Auto, ..Default::default() },
            accounts: vec![SavedAccount {
                instance: "claude".into(),
                plan: Some("Max 20x".into()),
                windows: vec![QuotaWindow { window: "five_hour".into(), utilization: Some(0.4), resets_ms: 9, rejected: false }],
                updated_ms: 7,
                source: QuotaSource::Provider,
                history: vec![("five_hour".into(), vec![Sample { at_ms: 1, used: 0.3, resets_ms: 9 }])],
            }],
        };
        save(dir.path(), &saved).unwrap();
        assert_eq!(load(dir.path()), saved);
        std::fs::write(dir.path().join(FILE), [VERSION, 0xff, 0xff]).unwrap();
        assert_eq!(load(dir.path()), Saved::default());
    }

    #[test]
    fn a_version_1_file_keeps_its_settings_and_history() {
        let dir = tempfile::tempdir().unwrap();
        let old = v1::Saved {
            settings: v1::UsageSettings { failover: FailoverPolicy::Never, alert_80: false, alert_95: true, poll: false, pins: vec![] },
            accounts: vec![SavedAccount {
                instance: "codex".into(),
                plan: None,
                windows: vec![],
                updated_ms: 3,
                source: QuotaSource::Session,
                history: vec![],
            }],
        };
        let mut bytes = vec![1];
        encode_into(&old, &mut bytes);
        std::fs::write(dir.path().join(FILE), bytes).unwrap();
        let loaded = load(dir.path());
        assert_eq!(loaded.settings.failover, FailoverPolicy::Never);
        assert!(!loaded.settings.alert_80 && !loaded.settings.poll);
        assert!(loaded.settings.prices.is_empty());
        assert_eq!(loaded.accounts.len(), 1);
    }
}
