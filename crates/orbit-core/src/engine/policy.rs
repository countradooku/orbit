//! The managed policy in the engine (see `orbit_proto::policy` and
//! `docs/POLICY.md`): read once at start from `ORBIT_POLICY` or the
//! system's place for it, its defaults seeded where the user still has
//! Orbit's own, its locked values and access ceiling enforced on every
//! settings update and every thread's access.
//!
//! A file that is not a policy at all is not applied, and its error is in
//! [`PolicyState::problems`] for Settings and `orbit policy show`; Orbit
//! still starts. Entries it can't use are listed the same way while the
//! rest applies.

use orbit_proto::*;

use super::orchestrator::Orchestrator;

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
        let path = policy_path();
        let source = path.display().to_string();
        match std::fs::read_to_string(&path) {
            Ok(text) => match parse(&text, &source) {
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
