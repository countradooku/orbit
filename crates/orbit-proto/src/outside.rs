//! Outside agents: other programs (Claude Code or Codex in a terminal, any
//! MCP client, a bot) that drive this host through `orbit mcp` or the CLI.
//!
//! * **Sign-ins with an approval level.** `orbit mcp install` asks the host
//!   for a sign-in ([`OutsideCommand::Grant`]): a token the MCP server
//!   presents on every call, with a level ([`AgentLevel`]) that caps what
//!   it may do. Sign-ins last 30 days and can be revoked at any time
//!   (Settings › Outside agents, `orbit mcp sign-ins`).
//! * **The milestone feed.** The host remembers its latest 1,000
//!   milestones (a turn finished or failed, an approval or question is
//!   waiting, a workflow run needs you or ended) for agents to poll
//!   ([`OutsideCommand::Milestones`]), and posts them to webhook
//!   subscriptions with leases of up to an hour.
//!
//! Not logged: sign-ins live in `<data>/agent-sign-ins.json` (tokens only
//! as hashes), the feed and subscriptions in memory.

use bitcode::{Decode, Encode};

use crate::ids::*;

/// The milestones kept for polling.
pub const MILESTONES_KEPT: usize = 1_000;
/// The longest lease of a webhook subscription.
pub const LEASE_MAX_MINUTES: u32 = 60;
/// How long a sign-in lasts.
pub const SIGN_IN_DAYS: u64 = 30;

/// What an outside agent signed in at may do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum AgentLevel {
    /// Read projects, threads, providers, models and the feed.
    #[default]
    ReadOnly,
    /// Also start, message and stop threads, up to "ask before acting".
    Supervised,
    /// Everything, including workflow runs and approval-skipping access.
    Full,
}

impl AgentLevel {
    pub const ALL: [AgentLevel; 3] = [AgentLevel::ReadOnly, AgentLevel::Supervised, AgentLevel::Full];

    pub fn id(self) -> &'static str {
        match self {
            AgentLevel::ReadOnly => "read-only",
            AgentLevel::Supervised => "supervised",
            AgentLevel::Full => "full",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AgentLevel::ReadOnly => "Read only",
            AgentLevel::Supervised => "Supervised",
            AgentLevel::Full => "Full access",
        }
    }

    pub fn from_id(id: &str) -> Option<AgentLevel> {
        AgentLevel::ALL.into_iter().find(|l| l.id().eq_ignore_ascii_case(id.trim()))
    }
}

/// A sign-in an outside agent holds (never its token).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AgentGrant {
    /// `agt_…`.
    pub id: String,
    /// The app it was made for (`Claude Code`, `Codex`, a name you gave).
    pub name: String,
    pub level: AgentLevel,
    pub created_ms: u64,
    pub expires_ms: u64,
    /// 0: never used.
    pub last_used_ms: u64,
}

/// Something that happened that an outside agent may want to know.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Milestone {
    /// Grows by one per milestone; poll with `after` set to the last seen.
    pub seq: u64,
    pub at_ms: u64,
    /// `turn.finished`, `turn.failed`, `approval.requested`,
    /// `question.asked`, `thread.created`, `workflow.waiting`,
    /// `workflow.finished`, `workflow.failed`.
    pub kind: String,
    pub thread: Option<ThreadId>,
    pub run: Option<WorkflowRunId>,
    /// The thread's or run's title.
    pub title: String,
    /// One line about it (the question, the failure).
    pub detail: String,
}

/// A webhook that receives milestones until its lease ends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct MilestoneSubscription {
    /// `sub_…`.
    pub id: String,
    /// `https://…`, or `http://` to this computer.
    pub url: String,
    /// Kinds it wants (empty: all); a kind ending in `.` matches a prefix
    /// (`workflow.`).
    pub kinds: Vec<String>,
    pub expires_ms: u64,
    /// Deliveries that failed in a row (it is dropped after 10).
    pub failures: u32,
    pub last_error: String,
}

/// Outside-agent requests ([`crate::HostCommand::Outside`]).
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum OutsideCommand {
    /// Milestones after `after` (0: the oldest kept), at most `limit` (0:
    /// all). Replies [`OutsideReply::Milestones`].
    Milestones { after: u64, limit: u32 },
    /// Posts milestones to `url` until the lease ends (1 to 60 minutes);
    /// each POST is signed with `secret` (`X-Orbit-Signature: sha256=…`,
    /// HMAC of the body) when one is given. Replies
    /// [`OutsideReply::Subscription`].
    Subscribe { url: String, secret: String, kinds: Vec<String>, lease_minutes: u32 },
    /// Extends a subscription's lease. Replies [`OutsideReply::Subscription`].
    Renew { id: String, lease_minutes: u32 },
    Unsubscribe { id: String },
    /// Replies [`OutsideReply::Subscriptions`].
    Subscriptions,
    /// A new sign-in for an outside agent. Replies [`OutsideReply::Granted`]
    /// with its token, shown this once.
    Grant { name: String, level: AgentLevel },
    /// Replies [`OutsideReply::Grants`].
    Grants,
    /// Ends a sign-in at once.
    Revoke { id: String },
    /// What a token may do (the MCP server asks before each call). Replies
    /// [`OutsideReply::Grant`]; an error when it is unknown, revoked or
    /// expired.
    Check { token: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum OutsideReply {
    /// `latest` is the newest milestone's `seq` (0: none yet).
    Milestones { items: Vec<Milestone>, latest: u64 },
    Subscription(MilestoneSubscription),
    Subscriptions(Vec<MilestoneSubscription>),
    Granted { grant: AgentGrant, token: String },
    Grants(Vec<AgentGrant>),
    Grant(AgentGrant),
}

impl Milestone {
    /// Whether a subscription wanting `kinds` gets it.
    pub fn wanted(&self, kinds: &[String]) -> bool {
        kinds.is_empty() || kinds.iter().any(|k| if k.ends_with('.') { self.kind.starts_with(k.as_str()) } else { *k == self.kind })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_match_exactly_or_by_prefix() {
        let m = Milestone { kind: "workflow.waiting".into(), ..Default::default() };
        assert!(m.wanted(&[]));
        assert!(m.wanted(&["workflow.".into()]));
        assert!(m.wanted(&["turn.finished".into(), "workflow.waiting".into()]));
        assert!(!m.wanted(&["turn.".into()]));
        assert_eq!(AgentLevel::from_id("Supervised"), Some(AgentLevel::Supervised));
        assert_eq!(AgentLevel::from_id("nope"), None);
    }
}
