//! Claude Code's `/goal`, read from its transcript. In print mode the CLI
//! says what happened to a goal only in text: a synthetic reply ("Goal set:
//! …", "Goal active: … (3 turns)", "Goal cleared: …", "No goal set"), the
//! Stop hook's feedback when a check finds the goal unmet ("[objective]:
//! what is missing"), and an informational note when it drops the goal
//! after an error.

use orbit_proto::{Goal, GoalStatus};

/// What a line of the transcript does to the goal.
#[derive(Debug, PartialEq)]
pub enum Change {
    /// Nothing.
    Keep,
    /// The goal is now this (`None`: no goal).
    Set(Option<Goal>),
}

/// A synthetic reply from the CLI (`model: "<synthetic>"`).
pub fn from_reply(current: Option<&Goal>, text: &str) -> Change {
    let text = text.trim();
    if let Some(objective) = text.strip_prefix("Goal set: ") {
        let objective = objective.trim();
        if objective.is_empty() {
            return Change::Keep;
        }
        return Change::Set(Some(Goal { objective: objective.to_owned(), status: GoalStatus::Active, ..Default::default() }));
    }
    if text.starts_with("Goal cleared: ") || text.starts_with("No goal set") {
        return Change::Set(None);
    }
    let Some(rest) = text.strip_prefix("Goal active: ") else { return Change::Keep };
    // `<objective> (not yet evaluated)` or `<objective> (3 turns)`.
    let Some(open) = rest.rfind(" (") else { return Change::Keep };
    let (objective, tail) = (&rest[..open], &rest[open + 2..]);
    let Some(inside) = tail.split(')').next() else { return Change::Keep };
    let checks = if inside == "not yet evaluated" {
        0
    } else {
        match inside.split_whitespace().next().and_then(|n| n.parse::<u32>().ok()) {
            Some(n) if inside.ends_with("turn") || inside.ends_with("turns") => n,
            _ => return Change::Keep,
        }
    };
    let mut goal = current.filter(|g| g.objective == objective).cloned().unwrap_or_default();
    goal.objective = objective.to_owned();
    goal.status = GoalStatus::Active;
    goal.checks = checks;
    Change::Set(Some(goal))
}

/// A synthetic user message: the Stop hook's feedback when a check found
/// the goal not met yet.
pub fn from_stop_hook(current: Option<&Goal>, text: &str) -> Change {
    let Some(current) = current else { return Change::Keep };
    let Some(feedback) = text.strip_prefix("Stop hook feedback:\n") else { return Change::Keep };
    let prefix = format!("[{}]: ", current.objective);
    let Some(missing) = feedback.strip_prefix(&prefix) else { return Change::Keep };
    let mut goal = current.clone();
    goal.status = GoalStatus::Active;
    goal.checks += 1;
    goal.last_check = Some(missing.trim().to_owned()).filter(|m| !m.is_empty());
    Change::Set(Some(goal))
}

/// A system note: the CLI dropped the goal after an error it can't recover
/// from (context limit, sign-in, billing).
pub fn from_note(text: &str) -> Change {
    if text.starts_with("Goal cleared after an unrecoverable error (") { Change::Set(None) } else { Change::Keep }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal(objective: &str, checks: u32) -> Goal {
        Goal { objective: objective.into(), status: GoalStatus::Active, checks, ..Default::default() }
    }

    #[test]
    fn the_transcript_sets_checks_and_clears_the_goal() {
        assert_eq!(from_reply(None, "Goal set: all tests pass"), Change::Set(Some(goal("all tests pass", 0))));
        assert_eq!(from_reply(None, "Goal set:   "), Change::Keep);
        let active = from_reply(None, "Goal active: all tests pass (3 turns)");
        assert_eq!(active, Change::Set(Some(goal("all tests pass", 3))));
        assert_eq!(from_reply(None, "Goal active: x (not yet evaluated)"), Change::Set(Some(goal("x", 0))));
        assert_eq!(from_reply(None, "Goal active: x (soon)"), Change::Keep);
        assert_eq!(from_reply(None, "Goal cleared: all tests pass"), Change::Set(None));
        assert_eq!(from_reply(None, "No goal set."), Change::Set(None));
        assert_eq!(from_reply(None, "Hello"), Change::Keep);
        let current = goal("all tests pass", 1);
        let Change::Set(Some(checked)) = from_stop_hook(Some(&current), "Stop hook feedback:\n[all tests pass]: 2 tests still fail") else {
            panic!("a check")
        };
        assert_eq!((checked.checks, checked.last_check.as_deref()), (2, Some("2 tests still fail")));
        assert_eq!(from_stop_hook(Some(&current), "Stop hook feedback:\n[other]: x"), Change::Keep, "another goal's");
        assert_eq!(from_stop_hook(None, "Stop hook feedback:\n[x]: y"), Change::Keep);
        assert_eq!(from_note("Goal cleared after an unrecoverable error (billing)"), Change::Set(None));
        // A later "active" keeps the last check of the same goal.
        let Change::Set(Some(again)) = from_reply(Some(&checked), "Goal active: all tests pass (4 turns)") else { panic!() };
        assert_eq!((again.checks, again.last_check.as_deref()), (4, Some("2 tests still fail")));
    }
}
