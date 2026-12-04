//! Automations: schedules, the scheduler's timing rules, prompt templates,
//! the recipe gallery, and the store's records. The engine side is
//! `engine/automations.rs`.

pub mod inspector;
pub mod listener;
pub mod recipes;
pub mod records;
pub mod schedule;
pub mod scheduler;
pub mod template;
pub mod webhook;

use orbit_proto::*;

/// Whether `name` can be a git branch (or `origin/…`) name: no spaces,
/// control characters, `..`, or characters git refuses, and not an option.
pub fn branch_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && !name.contains("@{")
        && !name.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
}

/// Checks a spec before it is saved; the message says what to fix.
pub fn validate(spec: &AutomationSpec) -> Result<(), String> {
    if spec.name.trim().is_empty() {
        return Err("Give the automation a name.".into());
    }
    if spec.prompt.trim().is_empty() {
        return Err("Write what the agent should do.".into());
    }
    if spec.triggers.is_empty() {
        return Err("Add a schedule or an event that starts it.".into());
    }
    for trigger in &spec.triggers {
        schedule::Schedule::of(trigger)?;
        match trigger {
            Trigger::Event(EventTrigger::IssueLabeled { label }) if label.trim().is_empty() => {
                return Err("Say which label to watch for.".into());
            }
            Trigger::Event(EventTrigger::BranchPushed { branch }) if branch.trim().is_empty() => {
                return Err("Say which branch to watch.".into());
            }
            Trigger::Event(EventTrigger::WatchPr { number: 0 }) => {
                return Err("Say which pull request to watch.".into());
            }
            Trigger::Webhook(hook) => webhook::validate(hook)?,
            _ if spec.project.is_none() && needs_forge(trigger) => {
                return Err("Pull request, issue and branch events need a project.".into());
            }
            _ => {}
        }
    }
    let hooked = spec.triggers.iter().any(|t| matches!(t, Trigger::Webhook(_)));
    if !hooked && webhook::uses_request(&spec.prompt) {
        return Err("Only a webhook automation's prompt can use the request's fields, such as {{body.action}}.".into());
    }
    if matches!(spec.target, RunTarget::Worktree | RunTarget::PullRequest) && spec.project.is_none() {
        return Err("A worktree needs a project: pick one.".into());
    }
    if !spec.base_branch.trim().is_empty() {
        if !matches!(spec.target, RunTarget::Worktree | RunTarget::PullRequest) {
            return Err("Only runs in a new worktree start from a base branch.".into());
        }
        if !branch_name_ok(spec.base_branch.trim()) {
            return Err(format!("“{}” isn't a branch name.", spec.base_branch.trim()));
        }
    }
    let unknown = template::unknown(&spec.prompt);
    if !unknown.is_empty() {
        let names: Vec<String> = unknown.iter().map(|n| format!("{{{n}}}")).collect();
        return Err(format!("The prompt uses {} that Orbit doesn't know.", names.join(", ")));
    }
    Ok(())
}

/// Whether a trigger is answered by watching the project's forge or remote.
pub fn needs_forge(trigger: &Trigger) -> bool {
    matches!(
        trigger,
        Trigger::Event(
            EventTrigger::ChecksFailed { .. }
                | EventTrigger::ReviewRequested
                | EventTrigger::IssueLabeled { .. }
                | EventTrigger::BranchPushed { .. }
                | EventTrigger::WatchPr { .. }
                | EventTrigger::IssueOpened
                | EventTrigger::PrOpened
        )
    )
}

/// A short description of a trigger: `weekdays 09:00`, `when checks fail`.
pub fn describe(trigger: &Trigger) -> String {
    match trigger {
        Trigger::Event(event) => match event {
            EventTrigger::ChecksFailed { mine: true } => "when checks fail on my pull requests".into(),
            EventTrigger::ChecksFailed { mine: false } => "when checks fail on a pull request".into(),
            EventTrigger::ReviewRequested => "when my review is requested".into(),
            EventTrigger::IssueLabeled { label } => format!("on new issues labeled “{label}”"),
            EventTrigger::BranchPushed { branch } => format!("when {branch} is pushed"),
            EventTrigger::Finished { source, when } => {
                let what = match source {
                    ChainSource::Automation(_) => "another automation",
                    ChainSource::Thread(_) => "a thread",
                };
                match when {
                    ChainWhen::Succeeded => format!("after {what} succeeds"),
                    ChainWhen::Failed => format!("after {what} fails"),
                    ChainWhen::Either => format!("after {what} finishes"),
                }
            }
            EventTrigger::WatchPr { number: 0 } => "watching a pull request until it merges".into(),
            EventTrigger::WatchPr { number } => format!("watching #{number} until it merges"),
            EventTrigger::IssueOpened => "on new issues".into(),
            EventTrigger::PrOpened => "on new pull requests".into(),
        },
        Trigger::Webhook(_) => "on a webhook".into(),
        other => match schedule::Schedule::of(other) {
            Ok(Some(s)) => s.describe(),
            Ok(None) => String::new(),
            Err(_) => "invalid schedule".into(),
        },
    }
}
