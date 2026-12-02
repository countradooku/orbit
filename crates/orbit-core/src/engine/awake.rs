//! Keeping the computer awake while agents work (Settings ›
//! `sessions.keep_awake`).
//!
//! The engine owns the agents, so it decides: while any thread has a turn
//! running (or a background subagent still working), it holds the
//! platform's sleep inhibitor ([`crate::keep_awake`]). The hold is released
//! a minute after the last turn ends, so a queued message or the next
//! automation does not let the computer doze off in between, and at once
//! when the setting is turned off. Checked on every engine tick.

use std::time::{Duration, Instant};

use super::Orchestrator;
use crate::keep_awake;

/// How long the computer stays awake after the last turn ends.
pub(crate) const RELEASE_AFTER: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct AwakeState {
    hold: Option<keep_awake::Hold>,
    /// When the engine last stopped working while holding.
    idle_since: Option<Instant>,
    /// The inhibitor could not be taken (or ended by itself) during this
    /// stretch of work: not asked again until the work ends.
    gave_up: bool,
}

/// What to do with the hold on this tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Acquire,
    Release,
    Keep,
}

/// The decision, from what is true now: whether a hold exists, whether any
/// agent works, the setting, and how long the engine has been idle while
/// holding.
pub(crate) fn decide(holding: bool, working: bool, enabled: bool, idle_for: Option<Duration>) -> Step {
    match (holding, working && enabled) {
        (false, true) => Step::Acquire,
        (true, _) if !enabled => Step::Release,
        (true, false) if idle_for.is_some_and(|idle| idle >= RELEASE_AFTER) => Step::Release,
        _ => Step::Keep,
    }
}

impl Orchestrator {
    /// Whether any agent works now.
    fn agents_working(&self) -> bool {
        self.runtimes.values().any(|r| r.turn.is_some() || r.held_prompt.is_some() || !r.background.is_empty())
    }

    /// Whether the computer is being kept awake.
    pub(crate) fn keeping_awake(&self) -> bool {
        self.awake.hold.is_some()
    }

    /// Called from [`Orchestrator::tick`].
    pub(crate) fn awake_tick(&mut self, now: Instant) {
        let working = self.agents_working();
        let enabled = self.store.settings().sessions.keep_awake;
        if let Some(hold) = self.awake.hold.as_mut()
            && !hold.holds()
        {
            log::info!("the sleep inhibitor ended by itself; not taking it again until the agents finish");
            self.awake.hold = None;
            self.awake.gave_up = true;
        }
        if !working {
            self.awake.gave_up = false;
        }
        let state = &mut self.awake;
        if working || state.hold.is_none() {
            state.idle_since = None;
        } else if state.idle_since.is_none() {
            state.idle_since = Some(now);
        }
        let idle_for = state.idle_since.map(|since| now.saturating_duration_since(since));
        match decide(state.hold.is_some(), working, enabled, idle_for) {
            Step::Acquire if !state.gave_up => {
                state.hold = keep_awake::acquire();
                state.gave_up = state.hold.is_none();
                if state.hold.is_some() {
                    log::debug!("keeping the computer awake while agents work");
                }
            }
            Step::Release => {
                state.hold = None;
                state.idle_since = None;
                log::debug!("the computer may sleep again");
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hold_follows_the_work_with_a_grace_minute() {
        // Work starts: take it, and keep it while working.
        assert_eq!(decide(false, true, true, None), Step::Acquire);
        assert_eq!(decide(true, true, true, None), Step::Keep);
        // Work ends: kept through the grace period, then released.
        assert_eq!(decide(true, false, true, Some(Duration::from_secs(5))), Step::Keep);
        assert_eq!(decide(true, false, true, Some(RELEASE_AFTER)), Step::Release);
        // Nothing to do while idle without a hold.
        assert_eq!(decide(false, false, true, None), Step::Keep);
    }

    #[test]
    fn turning_the_setting_off_releases_at_once_and_never_acquires() {
        assert_eq!(decide(true, true, false, None), Step::Release);
        assert_eq!(decide(true, false, false, Some(Duration::ZERO)), Step::Release);
        assert_eq!(decide(false, true, false, None), Step::Keep);
    }
}
