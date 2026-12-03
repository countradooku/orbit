//! Source-control hosts (pull requests, checks, merges) and issue trackers.
//!
//! The engine talks to each host through the user's own CLI (`gh`, `glab`)
//! and to trackers through their APIs; these records are what every client
//! sees, whichever host produced them. Times are Unix milliseconds, 0 when
//! unknown.

use bitcode::{Decode, Encode};

use crate::ids::*;
use crate::model::ThreadConfig;

// ── Hosts ────────────────────────────────────────────────────────────────

/// A git hosting service, detected from the repository's remote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ForgeKind {
    #[default]
    GitHub,
    GitLab,
    Bitbucket,
    AzureDevOps,
    Gitea,
}

impl ForgeKind {
    pub fn label(self) -> &'static str {
        match self {
            ForgeKind::GitHub => "GitHub",
            ForgeKind::GitLab => "GitLab",
            ForgeKind::Bitbucket => "Bitbucket",
            ForgeKind::AzureDevOps => "Azure DevOps",
            ForgeKind::Gitea => "Forgejo / Gitea",
        }
    }

    /// Every kind, GitHub first.
    pub const ALL: [ForgeKind; 5] = [ForgeKind::GitHub, ForgeKind::GitLab, ForgeKind::Gitea, ForgeKind::AzureDevOps, ForgeKind::Bitbucket];

    /// What the host calls a change proposal.
    pub fn review_noun(self) -> &'static str {
        match self {
            ForgeKind::GitLab => "merge request",
            _ => "pull request",
        }
    }

    /// The sigil before a change proposal's number (`#12`, `!12`).
    pub fn review_sigil(self) -> &'static str {
        match self {
            ForgeKind::GitLab => "!",
            _ => "#",
        }
    }
}

/// The hosted repository behind a project's remote.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ForgeRepo {
    pub kind: ForgeKind,
    /// `github.com`, `gitlab.example.com`.
    pub host: String,
    /// `owner/name`, or `group/subgroup/name` on GitLab.
    pub path: String,
    /// The repository's web page.
    pub web_url: String,
    /// The git remote it was read from (`origin`).
    pub remote: String,
}

/// Whether Orbit can talk to the host, and the exact fix when it cannot.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ForgeAuth {
    /// Signed in as `account` (may be empty when the CLI does not say).
    Ready { account: String },
    /// The host's CLI is not installed. `fix` says how to install it.
    NotInstalled { program: String, fix: String },
    /// The CLI is installed but not signed in to this host. `fix` is the
    /// exact command to run.
    SignedOut { program: String, fix: String },
    /// Orbit has no adapter for this host yet.
    Unsupported,
    /// Turned off in Settings › Source control › Hosts.
    Disabled,
    /// A host without a CLI Orbit uses, with no token saved for it.
    NeedsToken,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ForgeInfo {
    /// `None` when the project has no remote on a known host.
    pub repo: Option<ForgeRepo>,
    pub auth: ForgeAuth,
    /// The local branch checked out in the project, for "my PR" defaults.
    pub branch: Option<String>,
}

// ── Pull requests ────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PrState {
    #[default]
    Open,
    Draft,
    Merged,
    Closed,
}

impl PrState {
    pub fn label(self) -> &'static str {
        match self {
            PrState::Open => "Open",
            PrState::Draft => "Draft",
            PrState::Merged => "Merged",
            PrState::Closed => "Closed",
        }
    }

    pub fn is_open(self) -> bool {
        matches!(self, PrState::Open | PrState::Draft)
    }
}

/// Which pull requests a list shows: a state, or open ones by how the
/// signed-in user is involved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PrFilter {
    #[default]
    Open,
    /// Open ones the signed-in user wrote, was asked to review, or is
    /// assigned.
    Mine,
    Merged,
    Closed,
    /// Open ones waiting on the user's review.
    ReviewRequested,
    /// Open ones the user wrote.
    Authored,
    /// Open ones assigned to the user.
    Assigned,
}

impl PrFilter {
    /// The lists by state.
    pub const ALL: [PrFilter; 4] = [PrFilter::Open, PrFilter::Mine, PrFilter::Merged, PrFilter::Closed];
    /// Every list: by state, then by involvement.
    pub const EVERY: [PrFilter; 7] = [
        PrFilter::Open,
        PrFilter::Mine,
        PrFilter::ReviewRequested,
        PrFilter::Authored,
        PrFilter::Assigned,
        PrFilter::Merged,
        PrFilter::Closed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PrFilter::Open => "Open",
            PrFilter::Mine => "Involving me",
            PrFilter::Merged => "Merged",
            PrFilter::Closed => "Closed",
            PrFilter::ReviewRequested => "Review requested",
            PrFilter::Authored => "Created by me",
            PrFilter::Assigned => "Assigned to me",
        }
    }

    /// The list holds open pull requests only.
    pub fn open_only(self) -> bool {
        !matches!(self, PrFilter::Merged | PrFilter::Closed)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum CheckState {
    #[default]
    Queued,
    Running,
    Passed,
    Failed,
    Cancelled,
    Skipped,
    /// Finished without a verdict (neutral, stale, action required).
    Neutral,
}

impl CheckState {
    pub fn is_pending(self) -> bool {
        matches!(self, CheckState::Queued | CheckState::Running)
    }

    pub fn label(self) -> &'static str {
        match self {
            CheckState::Queued => "Queued",
            CheckState::Running => "Running",
            CheckState::Passed => "Passed",
            CheckState::Failed => "Failed",
            CheckState::Cancelled => "Cancelled",
            CheckState::Skipped => "Skipped",
            CheckState::Neutral => "Neutral",
        }
    }
}

/// Counts of a pull request's checks by outcome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ChecksSummary {
    pub passed: u16,
    pub failed: u16,
    pub pending: u16,
    /// Skipped, cancelled and neutral.
    pub other: u16,
}

impl ChecksSummary {
    pub fn total(&self) -> u16 {
        self.passed + self.failed + self.pending + self.other
    }

    pub fn add(&mut self, state: CheckState) {
        match state {
            CheckState::Passed => self.passed += 1,
            CheckState::Failed => self.failed += 1,
            CheckState::Queued | CheckState::Running => self.pending += 1,
            _ => self.other += 1,
        }
    }

    /// One state for the whole set: any failure fails it, then anything
    /// pending keeps it running. `None` when there are no checks.
    pub fn overall(&self) -> Option<CheckState> {
        if self.total() == 0 {
            None
        } else if self.failed > 0 {
            Some(CheckState::Failed)
        } else if self.pending > 0 {
            Some(CheckState::Running)
        } else if self.passed > 0 {
            Some(CheckState::Passed)
        } else {
            Some(CheckState::Neutral)
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ReviewDecision {
    #[default]
    None,
    ReviewRequired,
    Approved,
    ChangesRequested,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Mergeability {
    #[default]
    Unknown,
    /// Can be merged now.
    Clean,
    Conflicting,
    /// Branch protection blocks it (reviews or required checks missing).
    Blocked,
    /// The base moved; the branch must be updated first.
    Behind,
    /// Mergeable, but some non-required checks fail.
    Unstable,
    Draft,
}

impl Mergeability {
    pub fn label(self) -> &'static str {
        match self {
            Mergeability::Unknown => "Checking mergeability",
            Mergeability::Clean => "Ready to merge",
            Mergeability::Conflicting => "Has conflicts",
            Mergeability::Blocked => "Blocked by branch rules",
            Mergeability::Behind => "Behind the base branch",
            Mergeability::Unstable => "Mergeable with failing checks",
            Mergeability::Draft => "Draft",
        }
    }

    pub fn can_merge(self) -> bool {
        matches!(self, Mergeability::Clean | Mergeability::Unstable)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum MergeMethod {
    Merge,
    #[default]
    Squash,
    Rebase,
}

impl MergeMethod {
    pub const ALL: [MergeMethod; 3] = [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase];

    pub fn label(self) -> &'static str {
        match self {
            MergeMethod::Merge => "Merge commit",
            MergeMethod::Squash => "Squash and merge",
            MergeMethod::Rebase => "Rebase and merge",
        }
    }
}

/// A pull (or merge) request as lists show it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: PrState,
    /// Source branch.
    pub head: String,
    /// Target branch.
    pub base: String,
    pub url: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub checks: ChecksSummary,
    pub review: ReviewDecision,
    pub additions: u32,
    pub deletions: u32,
    pub labels: Vec<String>,
    /// The source branch lives in a fork.
    pub cross_repo: bool,
    /// People (logins) whose review is requested.
    pub requested: Vec<String>,
    pub assignees: Vec<String>,
    /// As the list reports it; `Unknown` when the host doesn't say there.
    pub mergeable: Mergeability,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Check {
    pub name: String,
    /// The workflow or pipeline stage it belongs to, when there is one.
    pub group: String,
    pub state: CheckState,
    pub started_ms: u64,
    pub finished_ms: u64,
    /// Where its details and logs are.
    pub url: String,
    /// The host's job id, used to fetch failure logs; empty when the check
    /// is not a job Orbit can read (an external status).
    pub job: String,
    /// Branch protection requires it to pass.
    pub required: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    #[default]
    Commented,
    Dismissed,
    Pending,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Review {
    pub author: String,
    pub state: ReviewState,
    /// Markdown.
    pub body: String,
    pub submitted_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Comment {
    pub author: String,
    /// Markdown.
    pub body: String,
    pub created_ms: u64,
    /// A review comment's file, when it is attached to code.
    pub path: Option<String>,
    pub line: Option<u32>,
    /// The host's id, for editing and reacting; empty when it has none.
    pub id: String,
    pub reactions: Vec<ReactionCount>,
    /// The signed-in user may edit it (they wrote it).
    pub editable: bool,
    /// Visible to the team only (a Jira Service Management internal note).
    pub internal: bool,
    /// The fragment that names it in the host's web address
    /// (`issuecomment-12`, GitLab's `note_5`), lower-case; empty when the
    /// host gave none. An address pointing at it opens the conversation
    /// scrolled to it.
    pub anchor: String,
}

/// How many people reacted one way, and whether the user did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ReactionCount {
    pub reaction: Reaction,
    pub count: u32,
    pub mine: bool,
}

/// Review comments on one place in the code, with their replies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ReviewThread {
    /// The host's id, for replying and resolving.
    pub id: String,
    pub path: String,
    /// The line on the new side (or the old side when `old_side`); 0 when
    /// the code it was on is gone.
    pub line: u32,
    pub old_side: bool,
    pub resolved: bool,
    /// The code moved on since it was written.
    pub outdated: bool,
    /// Oldest first.
    pub comments: Vec<Comment>,
}

/// A commit of a pull request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PrCommit {
    pub sha: String,
    /// The subject line.
    pub title: String,
    pub author: String,
    pub committed_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PullRequestDetail {
    pub pr: PullRequest,
    /// Markdown.
    pub body: String,
    /// The head commit the detail was read at; merges are pinned to it.
    pub head_sha: String,
    pub mergeable: Mergeability,
    /// Methods the repository allows; empty when unknown (all are offered).
    pub merge_methods: Vec<MergeMethod>,
    /// Auto-merge is enabled, with this method.
    pub auto_merge: Option<MergeMethod>,
    pub checks: Vec<Check>,
    pub reviews: Vec<Review>,
    /// Conversation comments, oldest first.
    pub comments: Vec<Comment>,
    pub changed_files: u32,
    /// Review comments on the code, by place.
    pub threads: Vec<ReviewThread>,
    /// Oldest first.
    pub commits: Vec<PrCommit>,
    /// The base repository's maintainers may push to the source branch.
    pub maintainer_can_modify: bool,
    /// Reactions on the pull request itself.
    pub reactions: Vec<ReactionCount>,
    /// Workflow runs from a fork waiting for a maintainer's approval.
    pub waiting_runs: Vec<String>,
    /// The pull request is in the merge queue.
    pub queued: bool,
}

/// A list as the engine last fetched it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PullRequestList {
    pub items: Vec<PullRequest>,
    pub fetched_ms: u64,
    /// Set when the list comes from the cache because a refresh failed
    /// (rate limit, offline); says why.
    pub stale: Option<String>,
    /// The host has more than these; ask again with a higher limit.
    pub more: bool,
}

/// A change to a pull request's state on its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PrAction {
    /// A draft becomes ready for review.
    MarkReady,
    /// Back to draft.
    MarkDraft,
    Close,
    Reopen,
    /// Deletes the source branch on the host (after a merge or close).
    DeleteBranch,
    /// Brings the base branch's new commits into the source branch.
    UpdateBranch,
    /// Rebases the source branch onto the base branch on the host.
    RebaseBranch,
}

impl PrAction {
    pub fn label(self) -> &'static str {
        match self {
            PrAction::MarkReady => "Mark ready for review",
            PrAction::MarkDraft => "Convert to draft",
            PrAction::Close => "Close",
            PrAction::Reopen => "Reopen",
            PrAction::DeleteBranch => "Delete branch",
            PrAction::UpdateBranch => "Update branch",
            PrAction::RebaseBranch => "Rebase branch",
        }
    }

    /// What was done, to start a sentence: `Closed 2 pull requests`.
    pub fn past(self) -> &'static str {
        match self {
            PrAction::MarkReady => "Marked ready",
            PrAction::MarkDraft => "Converted to draft",
            PrAction::Close => "Closed",
            PrAction::Reopen => "Reopened",
            PrAction::DeleteBranch => "Deleted the branches of",
            PrAction::UpdateBranch => "Updated",
            PrAction::RebaseBranch => "Rebased",
        }
    }
}

/// What one action on several pull requests did: the ones it changed and
/// the ones the host refused, each with its reason. Replied to
/// [`ForgeCommand::UpdateMany`].
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct BatchOutcome {
    pub action: PrAction,
    /// In the order asked.
    pub done: Vec<u64>,
    /// `(number, why)`, in the order asked.
    pub failed: Vec<(u64, String)>,
}

impl BatchOutcome {
    pub fn total(&self) -> usize {
        self.done.len() + self.failed.len()
    }

    /// The summary line: `Closed 3 pull requests`, or with a failure
    /// `Closed 1 of 2 pull requests` and `Closed 0 of 1 pull request`
    /// (the noun agrees with the total asked, not with the count done).
    /// `noun` is the host's singular: `pull request`, `merge request`.
    pub fn title(&self, noun: &str) -> String {
        let total = self.total();
        let nouns = if total == 1 { noun.to_owned() } else { format!("{noun}s") };
        if self.failed.is_empty() {
            format!("{} {total} {nouns}", self.action.past())
        } else {
            format!("{} {} of {total} {nouns}", self.action.past(), self.done.len())
        }
    }
}

/// A submitted review's verdict.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ReviewEvent {
    #[default]
    Comment,
    Approve,
    RequestChanges,
}

impl ReviewEvent {
    pub fn label(self) -> &'static str {
        match self {
            ReviewEvent::Comment => "Comment",
            ReviewEvent::Approve => "Approve",
            ReviewEvent::RequestChanges => "Request changes",
        }
    }
}

/// A line comment written in the Code tab, sent with the review.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ReviewDraft {
    pub path: String,
    /// The last line the comment covers.
    pub line: u32,
    /// The first line when it covers several.
    pub start_line: Option<u32>,
    /// On the old side of the diff (a removed line), else the new side.
    pub old_side: bool,
    /// Markdown.
    pub body: String,
}

/// A thread's link with what is known about it now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct LinkState {
    pub link: crate::model::ThreadLink,
    /// The pull request as the host reports it; `None` for issues and when
    /// the host couldn't be asked.
    pub pr: Option<PullRequest>,
    /// The agent is woken when this pull request needs it.
    pub watched: bool,
}

// ── Issues ───────────────────────────────────────────────────────────────

/// Where issues come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TrackerKind {
    #[default]
    GitHub,
    GitLab,
    Linear,
    Jira,
    Forgejo,
    AzureDevOps,
}

impl TrackerKind {
    pub const ALL: [TrackerKind; 6] = [
        TrackerKind::GitHub,
        TrackerKind::GitLab,
        TrackerKind::Forgejo,
        TrackerKind::AzureDevOps,
        TrackerKind::Linear,
        TrackerKind::Jira,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TrackerKind::GitHub => "GitHub",
            TrackerKind::GitLab => "GitLab",
            TrackerKind::Linear => "Linear",
            TrackerKind::Jira => "Jira",
            TrackerKind::Forgejo => "Forgejo",
            TrackerKind::AzureDevOps => "Azure DevOps",
        }
    }

    /// Trackers that belong to the project's host rather than an account.
    pub fn is_forge(self) -> bool {
        self.host().is_some()
    }

    /// The host whose issues these are.
    pub fn host(self) -> Option<ForgeKind> {
        match self {
            TrackerKind::GitHub => Some(ForgeKind::GitHub),
            TrackerKind::GitLab => Some(ForgeKind::GitLab),
            TrackerKind::Forgejo => Some(ForgeKind::Gitea),
            TrackerKind::AzureDevOps => Some(ForgeKind::AzureDevOps),
            TrackerKind::Linear | TrackerKind::Jira => None,
        }
    }

    /// The tracker of a host's own issues.
    pub fn of_host(kind: ForgeKind) -> Option<TrackerKind> {
        TrackerKind::ALL.into_iter().find(|t| t.host() == Some(kind))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum IssueState {
    #[default]
    Open,
    /// In progress (Linear "started", Jira "In Progress").
    Started,
    Closed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Issue {
    pub tracker: TrackerKind,
    /// What people call it: `#42`, `ENG-123`, `PROJ-7`.
    pub key: String,
    pub title: String,
    pub state: IssueState,
    /// The tracker's own name for the state (`In Review`, `Backlog`).
    pub status: String,
    pub author: String,
    pub assignee: Option<String>,
    pub labels: Vec<String>,
    pub url: String,
    pub updated_ms: u64,
    pub comments: u32,
    /// The branch name the tracker suggests (Linear's `branchName`).
    pub branch: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct IssueDetail {
    pub issue: Issue,
    /// Markdown.
    pub body: String,
    /// Oldest first.
    pub comments: Vec<Comment>,
    /// What happened to it, oldest first.
    pub events: Vec<IssueEvent>,
    /// Pull requests that mention or close it.
    pub linked: Vec<LinkedPullRequest>,
    /// Older comments than these exist; page 1 onwards has them.
    pub more_comments: bool,
    pub reactions: Vec<ReactionCount>,
    pub assignees: Vec<String>,
    /// The workflow states it can move to (Linear states, Jira
    /// transitions), by name; empty when the tracker only opens and closes.
    pub transitions: Vec<String>,
    /// A Jira Service Management request: comments can be internal notes.
    pub service_desk: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum IssueEventKind {
    #[default]
    Other,
    Labeled,
    Unlabeled,
    Assigned,
    Unassigned,
    Renamed,
    Referenced,
    Closed,
    Reopened,
    /// Moved to another workflow state.
    Moved,
}

/// One thing that happened to an issue.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct IssueEvent {
    pub kind: IssueEventKind,
    pub actor: String,
    /// What it was about: the label, the person, the new title, the commit
    /// or the new state.
    pub subject: String,
    pub at_ms: u64,
}

/// A pull request that mentions or closes an issue.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct LinkedPullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PrState,
    /// Merging it closes the issue.
    pub closes: bool,
}

/// Which issues a list shows, beyond its search text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct IssueQuery {
    pub text: String,
    pub state: IssueStateFilter,
    pub labels: Vec<String>,
    /// A login, `@me`, or empty for anyone.
    pub assignee: String,
    pub author: String,
    /// How many to fetch (0 is the default page).
    pub limit: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum IssueStateFilter {
    #[default]
    Open,
    Closed,
    All,
}

impl IssueStateFilter {
    pub const ALL: [IssueStateFilter; 3] = [IssueStateFilter::Open, IssueStateFilter::Closed, IssueStateFilter::All];

    pub fn label(self) -> &'static str {
        match self {
            IssueStateFilter::Open => "Open",
            IssueStateFilter::Closed => "Closed",
            IssueStateFilter::All => "All",
        }
    }
}

/// A new issue, for [`ForgeCommand::CreateIssue`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct NewIssue {
    pub title: String,
    /// Markdown.
    pub body: String,
    pub labels: Vec<String>,
    /// Logins (`@me` is the signed-in user).
    pub assignees: Vec<String>,
    /// The Linear team key or Jira project key; empty uses the project's
    /// binding, else the tracker's first.
    pub team: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct IssueList {
    pub items: Vec<Issue>,
    pub fetched_ms: u64,
    pub stale: Option<String>,
    /// The tracker has more; ask again with a higher limit.
    pub more: bool,
}

// ── Ship state ───────────────────────────────────────────────────────────

/// Where a thread's work is on the way from edit to merge. Each stage names
/// the next step, so one control can always offer it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ShipStage {
    /// Not in a git repository.
    #[default]
    NoRepo,
    /// Nothing changed yet.
    Clean,
    /// Files changed, not committed.
    Uncommitted,
    /// Commits not pushed.
    Committed,
    /// Pushed; no pull request yet.
    Pushed,
    /// A pull request is open and its checks run.
    ChecksRunning,
    ChecksFailed,
    /// Checks are done; reviews, conflicts or rules still block it.
    Blocked,
    Mergeable,
    Merged,
    Closed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ShipState {
    pub stage: ShipStage,
    pub branch: Option<String>,
    /// The branch is the project's default branch (pushing there skips
    /// review).
    pub on_default: bool,
    /// Uncommitted changes.
    pub files: u32,
    pub additions: u32,
    pub deletions: u32,
    /// Commits not on the upstream, and upstream commits not here.
    pub ahead: u32,
    pub behind: u32,
    pub forge: Option<ForgeKind>,
    pub pr: Option<PullRequest>,
    pub mergeable: Mergeability,
    pub auto_merge: bool,
    /// Why the forge part is missing (signed out, no remote); the stage then
    /// stops at `Pushed`.
    pub note: Option<String>,
    /// The branch tracks an upstream branch.
    pub upstream: bool,
    /// HEAD is detached: no branch to commit on, push or pull.
    pub detached: bool,
    /// The repository has at least one remote.
    pub has_remote: bool,
}

// ── Commands and replies ─────────────────────────────────────────────────

/// Commands for hosts and trackers, carried by `Command::Forge`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ForgeCommand {
    /// The project's host, repository and sign-in state.
    Info { project: ProjectId },
    /// `refresh` asks for fresh data (window focus, the Refresh button);
    /// the engine still serves a seconds-old result instead of refetching.
    PullRequests { project: ProjectId, filter: PrFilter, refresh: bool },
    PullRequest { project: ProjectId, number: u64, refresh: bool },
    /// Merges at `head_sha` (empty skips the pin), or enables auto-merge
    /// when `auto` is set.
    Merge { project: ProjectId, number: u64, method: MergeMethod, auto: bool, delete_branch: bool, head_sha: String },
    DisableAutoMerge { project: ProjectId, number: u64 },
    /// Opens the pull request's branch in a thread on its own worktree, or
    /// returns the thread that already has it. Replies `Reply::Thread`.
    Checkout { project: ProjectId, number: u64, config: ThreadConfig },
    /// Sends the failing checks' names and log excerpts to `thread` (or to
    /// the thread working on the branch, checking it out when none is).
    /// Replies `Reply::Thread`.
    FixChecks { project: ProjectId, number: u64, thread: Option<ThreadId>, config: ThreadConfig },
    /// Issues assigned to the user, or matching `query` when it is set.
    /// `project` picks the repository for GitHub and GitLab issues.
    Issues { project: Option<ProjectId>, tracker: TrackerKind, query: String, refresh: bool },
    Issue { project: Option<ProjectId>, tracker: TrackerKind, key: String, refresh: bool },
    /// Creates a thread (on its own branch and worktree when `worktree`) and
    /// sends it the issue as its first prompt. Replies `Reply::Thread`.
    StartFromIssue { project: ProjectId, tracker: TrackerKind, key: String, config: ThreadConfig, worktree: bool },
    /// Where a thread's work stands; see [`ShipStage`].
    Ship { thread: ThreadId, refresh: bool },
    /// The context `Command::GenerateText` needs to draft a commit message
    /// (`pull_request: false`: status, diff, recent subjects) or pull
    /// request text (commits, files, diff against the base, the
    /// repository's template). Replies `Reply::Text`.
    DraftInput { thread: ThreadId, pull_request: bool },
    /// The host and tracker settings. Replies [`ForgeReply::Integrations`].
    Integrations,
    /// Replaces them (sanitized). Replies `Reply::Done`.
    SetIntegrations { settings: Box<IntegrationSettings> },
    /// The thread's links with their pull requests' state, after looking
    /// up the pull request for the thread's branch. Replies
    /// [`ForgeReply::Links`].
    Links { thread: ThreadId, refresh: bool },
    /// Links a pull request to the thread by hand: its number (`12`,
    /// `#12`, `!12`) on the project's host, or its web address. Replies
    /// [`ForgeReply::Links`].
    Link { thread: ThreadId, target: String },
    /// Removes the link with this address. Replies [`ForgeReply::Links`].
    Unlink { thread: ThreadId, url: String },
    /// Watches a linked pull request (or stops): the thread's agent gets a
    /// message when its checks fail, a review asks for changes, someone
    /// comments, or it stops merging cleanly. Replies [`ForgeReply::Links`].
    Watch { thread: ThreadId, url: String, watch: bool },
    /// The pull request's whole diff. Replies `Reply::Diff`.
    PullRequestDiff { project: ProjectId, number: u64 },
    /// Submits a review with its line comments, pinned to `head_sha`.
    SubmitReview { project: ProjectId, number: u64, event: ReviewEvent, body: String, comments: Vec<ReviewDraft>, head_sha: String },
    /// A check's log: the failing part when it failed, else its end.
    /// Replies `Reply::Text`.
    CheckLog { project: ProjectId, check: Check },
    /// Runs the pull request's failed checks again (every check of their
    /// runs when `failed_only` is off).
    RerunChecks { project: ProjectId, number: u64, failed_only: bool },
    /// Changes the pull request's state; see [`PrAction`].
    Update { project: ProjectId, number: u64, action: PrAction },
    /// Checks the pull request's branch out in the project folder itself
    /// (refused while it has uncommitted changes) and returns the thread
    /// working there. Replies `Reply::Thread`.
    CheckoutHere { project: ProjectId, number: u64, config: ThreadConfig },
    /// The source control and text generation preferences. Replies
    /// [`ForgeReply::SourceControl`].
    SourceControl,
    /// Replaces them (sanitized). Replies `Reply::Done`.
    SetSourceControl { settings: Box<SourceControlSettings> },
    /// Writes a sample for `task` with `settings` (not saved), so the
    /// settings page can show that a backend and model answer. Replies
    /// `Reply::Text`.
    TestTextGeneration { task: TextTaskKind, settings: Box<SourceControlSettings> },
    /// Edits a pull request: title and body, a comment, labels, reviewers,
    /// a reaction, or a revert; see [`PrEdit`].
    EditPullRequest { project: ProjectId, number: u64, edit: PrEdit },
    /// Changes an issue on its tracker; see [`IssueEdit`].
    EditIssue { project: Option<ProjectId>, tracker: TrackerKind, key: String, edit: IssueEdit },
    /// The hosts Orbit can see from this computer: every project's remote,
    /// each host's CLI and whether it is signed in, read afresh. Replies
    /// [`ForgeReply::Hosts`].
    RescanHosts,
    /// Starts signing the host's CLI in with a one-time code entered in
    /// the browser (GitHub's device flow, through `gh`). Replies
    /// [`ForgeReply::SignIn`] at once; the sign-in finishes in the
    /// background, and [`ForgeCommand::RescanHosts`] shows it.
    SignIn { kind: ForgeKind, host: String },
    /// Up to `limit` pull requests (0 is the default page). Replies
    /// [`ForgeReply::PullRequests`] with `more` set when there are others.
    ListPullRequests { project: ProjectId, filter: PrFilter, limit: u32, refresh: bool },
    /// How many open pull requests each involvement list holds. Replies
    /// [`ForgeReply::Counts`].
    PullRequestCounts { project: ProjectId, refresh: bool },
    /// Who and what a picker can offer. Replies [`ForgeReply::Candidates`].
    Candidates { project: ProjectId, kind: CandidateKind },
    /// Merges the stack this pull request tops, oldest first, each onto
    /// the default branch. Replies `Reply::Text` with what happened.
    MergeStack { project: ProjectId, number: u64, method: MergeMethod },
    /// Rebases every pull request of the stack onto the one below it,
    /// oldest first. Replies `Reply::Text`.
    RebaseStack { project: ProjectId, number: u64 },
    /// Approves the workflow runs from a fork waiting for a maintainer.
    ApproveWorkflows { project: ProjectId, number: u64 },
    /// Starts a thread that reads the pull request in a temporary checkout
    /// and writes a review guide. Replies `Reply::Thread`.
    StartReviewGuide { project: ProjectId, number: u64, config: ThreadConfig },
    /// The review guide written for the pull request, empty when none.
    /// Replies [`ForgeReply::Guide`].
    ReviewGuide { project: ProjectId, number: u64 },
    /// One commit's diff. Replies `Reply::Diff`.
    CommitDiff { project: ProjectId, sha: String },
    /// Opens an issue. Replies [`ForgeReply::Created`].
    CreateIssue { project: Option<ProjectId>, tracker: TrackerKind, issue: NewIssue },
    /// Issues matching `query` (state, labels, people, text, how many).
    /// Replies [`ForgeReply::Issues`].
    ListIssues { project: Option<ProjectId>, tracker: TrackerKind, query: IssueQuery, refresh: bool },
    /// A page of an issue's older comments (page 1 is the one before the
    /// detail's). Replies [`ForgeReply::Comments`].
    IssueComments { project: Option<ProjectId>, tracker: TrackerKind, key: String, page: u32 },
    /// The account's teams (Linear) or projects (Jira), for binding a
    /// project. Replies [`ForgeReply::Candidates`].
    Teams { tracker: TrackerKind, account: String },
    /// The models a text generator offers (`""` is the main one, else a
    /// [`TextGenerator::id`]), with `settings` as on the page. Replies
    /// [`ForgeReply::Models`].
    TextModels { generator: String, settings: Box<SourceControlSettings> },
    /// Starts a project-less thread on Orbit's own source and logs that
    /// turns `report` into a bug report. Replies `Reply::Thread`.
    Triage { report: String, config: ThreadConfig },
    /// Pushes the thread's branch and opens a pull request (a draft when
    /// `draft`) against `base` (empty: the default branch). Replies
    /// `Reply::Text` with its address.
    OpenPullRequest { thread: ThreadId, title: String, body: String, draft: bool, base: String },
    /// The same change to several pull requests, one after another (a
    /// refusal doesn't stop the rest). Replies [`ForgeReply::Batch`].
    UpdateMany { project: ProjectId, numbers: Vec<u64>, action: PrAction },
    /// Links an issue to an existing thread (made by hand, so it stays).
    /// `project` picks the repository for GitHub and GitLab issues.
    /// Replies [`ForgeReply::Links`].
    LinkIssue { thread: ThreadId, project: Option<ProjectId>, tracker: TrackerKind, key: String },
    /// Where a file uploaded to the project's host (a video in a pull
    /// request's description) can be downloaded from without signing in:
    /// for a GitHub upload, the short-lived signed address it redirects to
    /// when asked with the host's sign-in (so a private repository's video
    /// plays without a browser sign-in); elsewhere, `url` itself. Only the
    /// host's own addresses get the sign-in. Replies `Reply::Text`.
    MediaAddress { project: ProjectId, url: String },
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ForgeReply {
    Info(Box<ForgeInfo>),
    PullRequests(PullRequestList),
    PullRequest(Box<PullRequestDetail>),
    Issues(IssueList),
    Issue(Box<IssueDetail>),
    Ship(Box<ShipState>),
    Integrations(Box<IntegrationSettings>),
    Links(Vec<LinkState>),
    SourceControl(Box<SourceControlSettings>),
    Hosts(Vec<DetectedHost>),
    SignIn(DeviceSignIn),
    /// Open pull requests per involvement list.
    Counts(Vec<(PrFilter, u32)>),
    Candidates(Vec<PickerItem>),
    Guide(Vec<GuideStop>),
    /// Older comments, oldest first, and whether there are more still.
    Comments { comments: Vec<Comment>, more: bool },
    Models(Vec<String>),
    /// A new issue's key and address.
    Created { key: String, url: String },
    Batch(BatchOutcome),
}

/// An edit to a pull request that carries text, for
/// [`ForgeCommand::EditPullRequest`].
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PrEdit {
    /// New title and description (Markdown, checkboxes ticked or not).
    Describe { title: String, body: String },
    /// A comment on the conversation.
    Comment { body: String },
    /// Labels to add and to remove.
    Labels { add: Vec<String>, remove: Vec<String> },
    /// People (logins) whose review is requested.
    RequestReviewers { reviewers: Vec<String> },
    /// A reaction on the pull request itself.
    React { reaction: Reaction },
    /// Opens a pull request that reverts this merged one.
    Revert,
    /// Changes one of the user's own comments.
    EditComment { id: String, body: String },
    /// A reaction on a comment.
    ReactComment { id: String, reaction: Reaction },
    /// Answers a review thread.
    Reply { thread: String, body: String },
    /// Resolves a review thread, or opens it again.
    Resolve { thread: String, resolved: bool },
    /// Lets the base repository's maintainers push to the source branch.
    MaintainerEdits { allow: bool },
}

/// The reactions every host offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Reaction {
    #[default]
    ThumbsUp,
    ThumbsDown,
    Laugh,
    Hooray,
    Confused,
    Heart,
    Rocket,
    Eyes,
}

impl Reaction {
    pub const ALL: [Reaction; 8] = [
        Reaction::ThumbsUp,
        Reaction::ThumbsDown,
        Reaction::Laugh,
        Reaction::Hooray,
        Reaction::Confused,
        Reaction::Heart,
        Reaction::Rocket,
        Reaction::Eyes,
    ];

    /// GitHub's REST name.
    pub fn github(self) -> &'static str {
        match self {
            Reaction::ThumbsUp => "+1",
            Reaction::ThumbsDown => "-1",
            Reaction::Laugh => "laugh",
            Reaction::Hooray => "hooray",
            Reaction::Confused => "confused",
            Reaction::Heart => "heart",
            Reaction::Rocket => "rocket",
            Reaction::Eyes => "eyes",
        }
    }

    /// GitLab's award emoji name.
    pub fn gitlab(self) -> &'static str {
        match self {
            Reaction::ThumbsUp => "thumbsup",
            Reaction::ThumbsDown => "thumbsdown",
            Reaction::Laugh => "laughing",
            Reaction::Hooray => "tada",
            Reaction::Confused => "confused",
            Reaction::Heart => "heart",
            Reaction::Rocket => "rocket",
            Reaction::Eyes => "eyes",
        }
    }

    pub fn emoji(self) -> &'static str {
        match self {
            Reaction::ThumbsUp => "👍",
            Reaction::ThumbsDown => "👎",
            Reaction::Laugh => "😄",
            Reaction::Hooray => "🎉",
            Reaction::Confused => "😕",
            Reaction::Heart => "❤️",
            Reaction::Rocket => "🚀",
            Reaction::Eyes => "👀",
        }
    }
}

/// A change to an issue, for [`ForgeCommand::EditIssue`].
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum IssueEdit {
    Comment { body: String },
    Describe { title: String, body: String },
    Close,
    Reopen,
    Labels { add: Vec<String>, remove: Vec<String> },
    /// Logins to assign and to unassign (`@me` is the signed-in user).
    Assignees { add: Vec<String>, remove: Vec<String> },
    React { reaction: Reaction },
    /// Changes one of the user's own comments.
    EditComment { id: String, body: String },
    ReactComment { id: String, reaction: Reaction },
    /// Moves it to a workflow state named in [`IssueDetail::transitions`].
    Transition { to: String },
    /// A comment only the team sees (Jira Service Management).
    InternalNote { body: String },
}

/// A host found by [`ForgeCommand::RescanHosts`].
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct DetectedHost {
    pub kind: ForgeKind,
    /// `github.com`, `gitlab.example.com`.
    pub host: String,
    /// Repositories on it, as `owner/name`, from the projects' remotes.
    pub repos: Vec<String>,
    /// The CLI Orbit uses for it (`gh`, `glab`), empty when none.
    pub program: String,
    pub auth: ForgeAuth,
    /// Every account the host's CLI is signed in with (several `gh`
    /// logins), the one in use first.
    pub accounts: Vec<String>,
    /// Turned off in Settings: Orbit doesn't talk to it.
    pub disabled: bool,
    /// A token is saved in Settings for it.
    pub token: bool,
}

/// What Settings › Source control keeps for one host.
#[derive(Clone, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct HostSettings {
    pub kind: ForgeKind,
    /// `github.com`, `codeberg.org`, `dev.azure.com`.
    pub host: String,
    /// The CLI login to use when several are signed in; empty uses the
    /// CLI's active one.
    pub account: String,
    /// A token (or a secret reference like `op://…`) used instead of the
    /// CLI's sign-in; the only way in for hosts without a CLI.
    pub token: String,
    /// The Atlassian account email that goes with a Bitbucket API token.
    pub email: String,
    /// Orbit doesn't talk to this host.
    pub disabled: bool,
}

impl std::fmt::Debug for HostSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostSettings")
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("account", &self.account)
            .field("token", &if self.token.is_empty() { "" } else { "<redacted>" })
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

/// A device sign-in under way: the code to enter at `url`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct DeviceSignIn {
    pub code: String,
    pub url: String,
}

/// What a picker offers: reviewers, labels, assignees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum CandidateKind {
    Reviewers,
    Labels,
    Assignees,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PickerItem {
    /// What is sent: a login, `org/team`, a label or a team key.
    pub name: String,
    /// A full name or description.
    pub detail: String,
    /// A label's colour (`d73a4a`), empty when none.
    pub color: String,
}

/// One stop of a review guide: a place to read, in order, with why.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct GuideStop {
    pub path: String,
    pub line: u32,
    pub title: String,
    /// Markdown.
    pub note: String,
}

/// An account on a tracker beyond the first (another Linear workspace,
/// another Jira site).
#[derive(Clone, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TrackerAccount {
    /// Stable; bindings name it.
    pub id: String,
    /// What the user calls it (`Acme`, `Side project`).
    pub name: String,
    /// The Jira site; empty for Linear.
    pub url: String,
    /// The Atlassian account email (Jira Cloud).
    pub email: String,
    /// The API key or token, or a secret reference.
    pub token: String,
}

impl std::fmt::Debug for TrackerAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackerAccount")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("url", &self.url)
            .field("token", &if self.token.is_empty() { "" } else { "<redacted>" })
            .finish_non_exhaustive()
    }
}

/// A project's own account and team (Linear) or project (Jira) on a
/// tracker: its issue list shows them and new issues go there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TrackerBinding {
    pub project: ProjectId,
    pub tracker: TrackerKind,
    /// A [`TrackerAccount::id`], empty for the first account.
    pub account: String,
    /// The Linear team key (`ENG`) or Jira project key (`PROJ`).
    pub team: String,
}

// ── Source control and text generation preferences ───────────────────────

/// Who writes generated text (commit messages, pull requests, branch
/// names, titles).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TextBackend {
    /// A coding agent that is set up (the thread's own when it can, else
    /// the first signed-in Claude Code or Codex).
    #[default]
    Agent,
    OpenAi,
    Anthropic,
    OpenRouter,
    /// Any OpenAI-compatible endpoint: Ollama, LM Studio, vLLM…
    Compatible,
}

impl TextBackend {
    pub const ALL: [TextBackend; 5] =
        [TextBackend::Agent, TextBackend::OpenAi, TextBackend::Anthropic, TextBackend::OpenRouter, TextBackend::Compatible];

    pub fn label(self) -> &'static str {
        match self {
            TextBackend::Agent => "Coding agent",
            TextBackend::OpenAi => "OpenAI",
            TextBackend::Anthropic => "Anthropic",
            TextBackend::OpenRouter => "OpenRouter",
            TextBackend::Compatible => "OpenAI-compatible (Ollama, LM Studio)",
        }
    }

    /// The base address used when none is set.
    pub fn default_endpoint(self) -> &'static str {
        match self {
            TextBackend::Agent => "",
            TextBackend::OpenAi => "https://api.openai.com/v1",
            TextBackend::Anthropic => "https://api.anthropic.com/v1",
            TextBackend::OpenRouter => "https://openrouter.ai/api/v1",
            TextBackend::Compatible => "http://localhost:11434/v1",
        }
    }

    /// The model used when none is set.
    pub fn default_model(self) -> &'static str {
        match self {
            TextBackend::Agent => "",
            TextBackend::OpenAi => "gpt-4o-mini",
            TextBackend::Anthropic => "claude-haiku-4-5",
            TextBackend::OpenRouter => "openai/gpt-4o-mini",
            TextBackend::Compatible => "llama3.2",
        }
    }

    /// Needs an API key (local endpoints usually don't).
    pub fn needs_key(self) -> bool {
        matches!(self, TextBackend::OpenAi | TextBackend::Anthropic | TextBackend::OpenRouter)
    }
}

/// The tasks text generation runs, for the per-task model picker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TextTaskKind {
    #[default]
    CommitMessage,
    PullRequest,
    BranchName,
    ThreadTitle,
}

impl TextTaskKind {
    pub const ALL: [TextTaskKind; 4] =
        [TextTaskKind::CommitMessage, TextTaskKind::PullRequest, TextTaskKind::BranchName, TextTaskKind::ThreadTitle];

    pub fn label(self) -> &'static str {
        match self {
            TextTaskKind::CommitMessage => "Commit messages",
            TextTaskKind::PullRequest => "Pull requests",
            TextTaskKind::BranchName => "Branch names",
            TextTaskKind::ThreadTitle => "Thread titles",
        }
    }
}

/// How generated commit messages and pull requests are written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum WritingStyle {
    /// Follow what the repository's recent commits do.
    #[default]
    Repository,
    /// `type(scope): summary`.
    Conventional,
    /// The user's own instructions ([`TextGenSettings::instructions`]).
    Custom,
}

impl WritingStyle {
    pub const ALL: [WritingStyle; 3] = [WritingStyle::Repository, WritingStyle::Conventional, WritingStyle::Custom];

    pub fn label(self) -> &'static str {
        match self {
            WritingStyle::Repository => "Follow the repository",
            WritingStyle::Conventional => "Conventional Commits",
            WritingStyle::Custom => "Custom instructions",
        }
    }
}

/// Text generation: backend, models per task, and writing style.
#[derive(Clone, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TextGenSettings {
    pub backend: TextBackend,
    /// Base address of the API; empty uses the backend's default.
    pub endpoint: String,
    /// The API key; never logged.
    pub api_key: String,
    /// The model for every task without its own; empty uses the backend's
    /// default (for the agent backend: the agent's own cheap model).
    pub model: String,
    /// Per-task overrides, `(task, model)`. For the agent backend the model
    /// is an agent instance id, optionally with a model (`codex`,
    /// `claude/sonnet`).
    pub task_models: Vec<(TextTaskKind, String)>,
    pub style: WritingStyle,
    /// The custom style's instructions.
    pub instructions: String,
    /// Fill in the repository's pull request template when it has one.
    pub follow_templates: bool,
    /// More named generators beside the main one; a model written
    /// `<generator id>:<model>` runs on that one.
    pub generators: Vec<TextGenerator>,
}

/// A named text generator beside the main one (Settings › Source control).
#[derive(Clone, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TextGenerator {
    /// Stable, short, no spaces or colons; model choices name it.
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub backend: TextBackend,
    /// Empty uses the backend's default.
    pub endpoint: String,
    /// The key, or a secret reference (`op://…`, `env:NAME`).
    pub api_key: String,
}

impl std::fmt::Debug for TextGenerator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextGenerator")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("backend", &self.backend)
            .field("endpoint", &self.endpoint)
            .field("api_key", &if self.api_key.is_empty() { "" } else { "<redacted>" })
            .finish()
    }
}

impl TextGenerator {
    /// The API's base address.
    pub fn endpoint(&self) -> String {
        let e = self.endpoint.trim().trim_end_matches('/');
        if e.is_empty() { self.backend.default_endpoint().to_owned() } else { e.to_owned() }
    }
}

/// How a pull request list is ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum PrSort {
    /// Most recently updated first.
    #[default]
    Updated,
    Newest,
    Oldest,
    /// Ready to merge first, then nearly ready, blocked last.
    Readiness,
    /// Waiting on the signed-in user (review requested, changes asked of
    /// their own) first.
    BlockedOnMe,
    /// Smallest change first.
    Size,
}

impl PrSort {
    pub const ALL: [PrSort; 6] = [PrSort::Updated, PrSort::Readiness, PrSort::BlockedOnMe, PrSort::Newest, PrSort::Oldest, PrSort::Size];

    pub fn label(self) -> &'static str {
        match self {
            PrSort::Updated => "Recently updated",
            PrSort::Newest => "Newest",
            PrSort::Oldest => "Oldest",
            PrSort::Readiness => "Merge readiness",
            PrSort::BlockedOnMe => "Blocked on me",
            PrSort::Size => "Smallest first",
        }
    }
}

/// A saved pull request list: its tabs, search, narrowing and order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PrView {
    pub name: String,
    pub filter: PrFilter,
    pub query: String,
    pub sort: PrSort,
    /// Sections: review requested, created by me, others.
    pub grouped: bool,
    /// Every project's pull requests, not only the one picked.
    pub all_projects: bool,
    pub drafts: Option<bool>,
    pub review: Option<ReviewDecision>,
    pub checks: Option<CheckState>,
    pub labels: Vec<String>,
    pub authors: Vec<String>,
}

/// A saved issue list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct IssueView {
    pub name: String,
    pub tracker: TrackerKind,
    pub query: IssueQuery,
}

/// One project's own source control and text generation choices; each
/// unset one follows Settings › Source control.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ProjectSourceControl {
    pub project: ProjectId,
    /// The model for commit messages, pull requests and branch names;
    /// empty follows the settings.
    pub writer_model: String,
    /// The model for thread titles; empty follows the settings.
    pub text_model: String,
    pub style: Option<WritingStyle>,
    /// The custom style's instructions, when `style` is custom.
    pub instructions: String,
    pub remove_agent_credits: Option<bool>,
    pub merge_method: Option<MergeMethod>,
}

impl ProjectSourceControl {
    pub fn is_empty(&self) -> bool {
        *self == ProjectSourceControl { project: self.project, ..Default::default() }
    }
}

impl TextGenSettings {
    /// The model for `task`: its own, else the shared one, else the
    /// backend's default.
    pub fn model_for(&self, task: TextTaskKind) -> String {
        let own = self.task_models.iter().find(|(t, m)| *t == task && !m.trim().is_empty()).map(|(_, m)| m.trim());
        let shared = Some(self.model.trim()).filter(|m| !m.is_empty());
        own.or(shared).unwrap_or(self.backend.default_model()).to_owned()
    }

    /// The task's own model, empty when it uses the shared one.
    pub fn own_model(&self, task: TextTaskKind) -> &str {
        self.task_models.iter().find(|(t, _)| *t == task).map(|(_, m)| m.as_str()).unwrap_or("")
    }

    /// Sets (or clears, with an empty model) the task's own model.
    pub fn set_own_model(&mut self, task: TextTaskKind, model: &str) {
        self.task_models.retain(|(t, _)| *t != task);
        if !model.trim().is_empty() {
            self.task_models.push((task, model.trim().to_owned()));
        }
    }

    /// The API's base address.
    pub fn endpoint(&self) -> String {
        let e = self.endpoint.trim().trim_end_matches('/');
        if e.is_empty() { self.backend.default_endpoint().to_owned() } else { e.to_owned() }
    }
}

impl std::fmt::Debug for TextGenSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextGenSettings")
            .field("backend", &self.backend)
            .field("endpoint", &self.endpoint)
            .field("api_key", &if self.api_key.is_empty() { "" } else { "<redacted>" })
            .field("model", &self.model)
            .field("task_models", &self.task_models)
            .field("style", &self.style)
            .field("follow_templates", &self.follow_templates)
            .finish_non_exhaustive()
    }
}

/// The shortest automatic fetch interval, in seconds.
pub const MIN_FETCH_SECS: u32 = 10;

/// Source control preferences (Settings › Source control).
///
/// Kept by the engine in `<data>/source-control.bin`, outside the logged
/// settings, because it holds an API key.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct SourceControlSettings {
    /// Fetch the repositories of open threads in the background.
    pub auto_fetch: bool,
    /// Seconds between fetches (at least [`MIN_FETCH_SECS`]); Orbit waits
    /// longer while nothing changes and after failures.
    pub fetch_interval_secs: u32,
    /// New worktrees start from the remote's default branch (fetched
    /// first) instead of the local one.
    pub worktrees_from_remote: bool,
    /// Drop agents' `Co-Authored-By` and "Generated with" lines from the
    /// merge commit's message.
    pub remove_agent_credits: bool,
    pub text: TextGenSettings,
    /// The merge method offered first; `None` uses the last one used in
    /// the repository, else squash.
    pub merge_method: Option<MergeMethod>,
    /// The last method used per repository (`host/owner/name`).
    pub repo_merge_methods: Vec<(String, MergeMethod)>,
    /// Per-project overrides.
    pub projects: Vec<ProjectSourceControl>,
    pub pr_views: Vec<PrView>,
    pub issue_views: Vec<IssueView>,
}

impl Default for SourceControlSettings {
    fn default() -> Self {
        Self {
            auto_fetch: true,
            fetch_interval_secs: 30,
            worktrees_from_remote: false,
            remove_agent_credits: false,
            text: TextGenSettings { follow_templates: true, ..Default::default() },
            merge_method: None,
            repo_merge_methods: Vec::new(),
            projects: Vec::new(),
            pr_views: Vec::new(),
            issue_views: Vec::new(),
        }
    }
}

impl SourceControlSettings {
    /// Trimmed, with the interval clamped and empty per-task models
    /// dropped. Idempotent.
    pub fn sanitized(mut self) -> Self {
        self.fetch_interval_secs = self.fetch_interval_secs.clamp(MIN_FETCH_SECS, 3_600);
        let t = &mut self.text;
        t.endpoint = t.endpoint.trim().trim_end_matches('/').to_owned();
        t.api_key = t.api_key.trim().to_owned();
        t.model = t.model.trim().to_owned();
        t.instructions = t.instructions.trim().to_owned();
        t.task_models.retain(|(_, m)| !m.trim().is_empty());
        for (_, m) in &mut t.task_models {
            *m = m.trim().to_owned();
        }
        t.task_models.sort_by_key(|(task, _)| TextTaskKind::ALL.iter().position(|t| t == task));
        t.task_models.dedup_by_key(|(task, _)| *task);
        for g in &mut t.generators {
            g.id = g.id.trim().replace([' ', ':', '/'], "-");
            g.name = g.name.trim().to_owned();
            g.endpoint = g.endpoint.trim().trim_end_matches('/').to_owned();
            g.api_key = g.api_key.trim().to_owned();
        }
        t.generators.retain(|g| !g.id.is_empty());
        let mut seen = std::collections::HashSet::new();
        t.generators.retain(|g| seen.insert(g.id.clone()));
        for p in &mut self.projects {
            p.writer_model = p.writer_model.trim().to_owned();
            p.text_model = p.text_model.trim().to_owned();
            p.instructions = p.instructions.trim().to_owned();
        }
        self.projects.retain(|p| !p.is_empty());
        self.repo_merge_methods.retain(|(repo, _)| !repo.trim().is_empty());
        self.pr_views.retain(|v| !v.name.trim().is_empty());
        self.issue_views.retain(|v| !v.name.trim().is_empty());
        self
    }

    /// The project's overrides, when it has any.
    pub fn project(&self, project: ProjectId) -> Option<&ProjectSourceControl> {
        self.projects.iter().find(|p| p.project == project)
    }

    /// The project's overrides, made empty when it has none yet.
    pub fn project_mut(&mut self, project: ProjectId) -> &mut ProjectSourceControl {
        if let Some(ix) = self.projects.iter().position(|p| p.project == project) {
            return &mut self.projects[ix];
        }
        self.projects.push(ProjectSourceControl { project, ..Default::default() });
        self.projects.last_mut().expect("pushed above")
    }

    /// Whether merges drop agent credits in `project`.
    pub fn removes_credits(&self, project: Option<ProjectId>) -> bool {
        project.and_then(|p| self.project(p)).and_then(|p| p.remove_agent_credits).unwrap_or(self.remove_agent_credits)
    }

    /// The text settings as `project` sees them: its writer model, title
    /// model and writing style over the shared ones.
    pub fn text_for(&self, project: Option<ProjectId>) -> TextGenSettings {
        let mut text = self.text.clone();
        let Some(o) = project.and_then(|p| self.project(p)) else { return text };
        if !o.writer_model.is_empty() {
            for task in [TextTaskKind::CommitMessage, TextTaskKind::PullRequest, TextTaskKind::BranchName] {
                text.set_own_model(task, &o.writer_model);
            }
        }
        if !o.text_model.is_empty() {
            text.set_own_model(TextTaskKind::ThreadTitle, &o.text_model);
        }
        if let Some(style) = o.style {
            text.style = style;
            if style == WritingStyle::Custom && !o.instructions.is_empty() {
                text.instructions = o.instructions.clone();
            }
        }
        text
    }

    /// The merge method to offer first in `repo` (`host/owner/name`) of
    /// `project`: the project's, else the global one, else the last used
    /// there, else squash.
    pub fn merge_method_for(&self, project: Option<ProjectId>, repo: &str) -> MergeMethod {
        project
            .and_then(|p| self.project(p))
            .and_then(|p| p.merge_method)
            .or(self.merge_method)
            .or_else(|| self.repo_merge_methods.iter().find(|(r, _)| r == repo).map(|(_, m)| *m))
            .unwrap_or_default()
    }

    /// Remembers the method last used in `repo`.
    pub fn remember_merge_method(&mut self, repo: &str, method: MergeMethod) {
        self.repo_merge_methods.retain(|(r, _)| r != repo);
        self.repo_merge_methods.push((repo.to_owned(), method));
        // The newest 200 repositories.
        let excess = self.repo_merge_methods.len().saturating_sub(200);
        self.repo_merge_methods.drain(..excess);
    }
}

// ── Integration settings ─────────────────────────────────────────────────

/// Host programs and tracker credentials.
///
/// Kept by the engine in their own file in the data folder, outside the
/// settings record: settings travel in logged, replayed events to every
/// client, and tokens should not. `Debug` redacts the tokens, so they never
/// reach a log either.
#[derive(Clone, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct IntegrationSettings {
    /// Explicit GitLab CLI binary; empty uses `glab` from PATH.
    pub glab_binary: String,
    /// A Linear personal API key (Linear › Settings › Security & access).
    pub linear_api_key: String,
    /// Jira site, e.g. `https://acme.atlassian.net`, or a Server / Data
    /// Center base URL.
    pub jira_url: String,
    /// The Atlassian account email for a Jira Cloud API token; empty sends
    /// the token as a bearer token (Server / Data Center personal tokens).
    pub jira_email: String,
    pub jira_api_token: String,
    /// Per-host sign-in choices: account, token, turned off.
    pub hosts: Vec<HostSettings>,
    /// Hosts other than GitHub offered in pickers (clone, publish).
    pub offered: Vec<ForgeKind>,
    /// More Linear workspaces beside the first key.
    pub linear_accounts: Vec<TrackerAccount>,
    /// More Jira sites beside the first.
    pub jira_sites: Vec<TrackerAccount>,
    /// Projects bound to a tracker account and team.
    pub bindings: Vec<TrackerBinding>,
}

impl IntegrationSettings {
    /// The settings kept for `host` of `kind`, if any.
    pub fn host(&self, kind: ForgeKind, host: &str) -> Option<&HostSettings> {
        self.hosts.iter().find(|h| h.kind == kind && h.host.eq_ignore_ascii_case(host))
    }

    /// The settings for `host`, made empty when there are none yet.
    pub fn host_mut(&mut self, kind: ForgeKind, host: &str) -> &mut HostSettings {
        if let Some(ix) = self.hosts.iter().position(|h| h.kind == kind && h.host.eq_ignore_ascii_case(host)) {
            return &mut self.hosts[ix];
        }
        self.hosts.push(HostSettings { kind, host: host.to_owned(), ..Default::default() });
        self.hosts.last_mut().expect("pushed above")
    }

    /// The project's binding on `tracker`.
    pub fn binding(&self, project: ProjectId, tracker: TrackerKind) -> Option<&TrackerBinding> {
        self.bindings.iter().find(|b| b.project == project && b.tracker == tracker)
    }

    /// The host kind is offered in pickers (GitHub always is).
    pub fn offers(&self, kind: ForgeKind) -> bool {
        kind == ForgeKind::GitHub || self.offered.contains(&kind)
    }

    /// Trimmed, with no trailing slash on the Jira URL. Idempotent.
    pub fn sanitized(mut self) -> Self {
        for field in [&mut self.glab_binary, &mut self.linear_api_key, &mut self.jira_url, &mut self.jira_email, &mut self.jira_api_token] {
            let trimmed = field.trim();
            if trimmed.len() != field.len() {
                *field = trimmed.to_owned();
            }
        }
        while self.jira_url.ends_with('/') {
            self.jira_url.pop();
        }
        for h in &mut self.hosts {
            h.host = h.host.trim().trim_end_matches('/').to_ascii_lowercase();
            h.account = h.account.trim().to_owned();
            h.token = h.token.trim().to_owned();
            h.email = h.email.trim().to_owned();
        }
        self.hosts.retain(|h| !h.host.is_empty());
        let mut seen = std::collections::HashSet::new();
        self.hosts.retain(|h| seen.insert((h.kind, h.host.clone())));
        for a in self.linear_accounts.iter_mut().chain(self.jira_sites.iter_mut()) {
            a.id = a.id.trim().to_owned();
            a.name = a.name.trim().to_owned();
            a.url = a.url.trim().trim_end_matches('/').to_owned();
            a.email = a.email.trim().to_owned();
            a.token = a.token.trim().to_owned();
        }
        self.linear_accounts.retain(|a| !a.id.is_empty());
        self.jira_sites.retain(|a| !a.id.is_empty());
        for b in &mut self.bindings {
            b.team = b.team.trim().to_owned();
        }
        self.bindings.retain(|b| !b.team.is_empty() || !b.account.is_empty());
        self.offered.sort_by_key(|k| ForgeKind::ALL.iter().position(|x| x == k));
        self.offered.dedup();
        self
    }

    pub fn linear_configured(&self) -> bool {
        !self.linear_api_key.is_empty() || self.linear_accounts.iter().any(|a| !a.token.is_empty())
    }

    pub fn jira_configured(&self) -> bool {
        (!self.jira_url.is_empty() && !self.jira_api_token.is_empty()) || self.jira_sites.iter().any(|a| !a.url.is_empty() && !a.token.is_empty())
    }

    pub fn configured(&self, tracker: TrackerKind) -> bool {
        match tracker {
            TrackerKind::Linear => self.linear_configured(),
            TrackerKind::Jira => self.jira_configured(),
            _ => true,
        }
    }
}

impl std::fmt::Debug for IntegrationSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let secret = |s: &str| if s.is_empty() { "" } else { "<redacted>" };
        f.debug_struct("IntegrationSettings")
            .field("glab_binary", &self.glab_binary)
            .field("linear_api_key", &secret(&self.linear_api_key))
            .field("jira_url", &self.jira_url)
            .field("jira_email", &self.jira_email)
            .field("jira_api_token", &secret(&self.jira_api_token))
            .field("hosts", &self.hosts)
            .field("linear_accounts", &self.linear_accounts)
            .field("jira_sites", &self.jira_sites)
            .field("bindings", &self.bindings)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};

    #[test]
    fn checks_summary_reports_the_worst_state() {
        let mut s = ChecksSummary::default();
        assert_eq!(s.overall(), None);
        s.add(CheckState::Passed);
        assert_eq!(s.overall(), Some(CheckState::Passed));
        s.add(CheckState::Running);
        assert_eq!(s.overall(), Some(CheckState::Running));
        s.add(CheckState::Failed);
        assert_eq!(s.overall(), Some(CheckState::Failed));
        assert_eq!(s.total(), 3);
    }

    #[test]
    fn tokens_never_show_in_debug_output() {
        let s = IntegrationSettings {
            linear_api_key: "lin_api_SECRET".into(),
            jira_api_token: " ATATT-SECRET ".into(),
            jira_url: "https://acme.atlassian.net/ ".into(),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s.jira_api_token, "ATATT-SECRET");
        assert_eq!(s.jira_url, "https://acme.atlassian.net");
        assert!(s.jira_configured() && s.linear_configured());
        let shown = format!("{s:?}");
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(shown.contains("<redacted>"));
        let back: IntegrationSettings = decode(&encode(&s)).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn source_control_settings_sanitize_and_hide_the_key() {
        let mut s = SourceControlSettings { fetch_interval_secs: 1, ..Default::default() };
        s.text.api_key = " sk-SECRET ".into();
        s.text.endpoint = " http://localhost:1234/v1/ ".into();
        s.text.task_models = vec![
            (TextTaskKind::BranchName, " small ".into()),
            (TextTaskKind::CommitMessage, " ".into()),
            (TextTaskKind::BranchName, "other".into()),
        ];
        let s = s.sanitized();
        assert_eq!(s.fetch_interval_secs, MIN_FETCH_SECS);
        assert_eq!((s.text.api_key.as_str(), s.text.endpoint.as_str()), ("sk-SECRET", "http://localhost:1234/v1"));
        assert_eq!(s.text.task_models, vec![(TextTaskKind::BranchName, "small".to_owned())]);
        assert_eq!(s.clone().sanitized(), s, "idempotent");
        assert!(!format!("{s:?}").contains("SECRET"));
        let reply = ForgeReply::SourceControl(Box::new(s));
        assert_eq!(decode::<ForgeReply>(&encode(&reply)).unwrap(), reply);
    }

    #[test]
    fn projects_override_writing_merging_and_credits() {
        let mut s = SourceControlSettings { remove_agent_credits: true, ..Default::default() };
        s.text.model = "shared".into();
        let p = ProjectId(4);
        assert_eq!(s.text_for(Some(p)).model_for(TextTaskKind::CommitMessage), "shared");
        let o = s.project_mut(p);
        o.writer_model = "writer".into();
        o.style = Some(WritingStyle::Conventional);
        o.remove_agent_credits = Some(false);
        o.merge_method = Some(MergeMethod::Rebase);
        let text = s.text_for(Some(p));
        assert_eq!(text.model_for(TextTaskKind::PullRequest), "writer");
        assert_eq!(text.model_for(TextTaskKind::ThreadTitle), "shared");
        assert_eq!(text.style, WritingStyle::Conventional);
        assert!(!s.removes_credits(Some(p)) && s.removes_credits(None));
        assert_eq!(s.merge_method_for(Some(p), "github.com/a/b"), MergeMethod::Rebase);
        s.remember_merge_method("github.com/a/b", MergeMethod::Merge);
        assert_eq!(s.merge_method_for(None, "github.com/a/b"), MergeMethod::Merge, "remembered per repository");
        s.merge_method = Some(MergeMethod::Squash);
        assert_eq!(s.merge_method_for(None, "github.com/a/b"), MergeMethod::Squash, "a global choice wins");
        // An empty override is dropped.
        s.project_mut(ProjectId(9));
        let clean = s.clone().sanitized();
        assert_eq!(clean.projects.len(), 1);
        assert_eq!(clean.clone().sanitized(), clean);
    }

    #[test]
    fn hosts_keep_tokens_out_of_debug_and_sanitize() {
        let mut i = IntegrationSettings::default();
        i.host_mut(ForgeKind::Gitea, " Codeberg.org/ ").token = " tok-SECRET ".into();
        i.host_mut(ForgeKind::GitHub, "github.com");
        let i = i.sanitized();
        assert_eq!(i.hosts.len(), 2, "a host added by hand stays, to say its kind");
        assert_eq!((i.hosts[0].host.as_str(), i.hosts[0].token.as_str()), ("codeberg.org", "tok-SECRET"));
        assert!(i.host(ForgeKind::Gitea, "codeberg.org").is_some());
        assert!(!format!("{i:?}").contains("SECRET"));
        assert!(i.offers(ForgeKind::GitHub) && !i.offers(ForgeKind::Gitea));
    }

    #[test]
    fn forge_replies_round_trip() {
        let detail = PullRequestDetail {
            pr: PullRequest { number: 7, title: "Fix it".into(), labels: vec!["bug".into()], ..Default::default() },
            checks: vec![Check { name: "test".into(), state: CheckState::Failed, ..Default::default() }],
            merge_methods: vec![MergeMethod::Squash],
            ..Default::default()
        };
        let reply = ForgeReply::PullRequest(Box::new(detail));
        let back: ForgeReply = decode(&encode(&reply)).unwrap();
        assert_eq!(back, reply);
        let batch = ForgeReply::Batch(BatchOutcome { action: PrAction::Close, done: vec![3], failed: vec![(4, "No".into())] });
        assert_eq!(decode::<ForgeReply>(&encode(&batch)).unwrap(), batch);
        let link = ForgeCommand::LinkIssue { thread: ThreadId::new(), project: None, tracker: TrackerKind::Linear, key: "ENG-1".into() };
        assert_eq!(decode::<ForgeCommand>(&encode(&link)).unwrap(), link);
    }

    #[test]
    fn a_batch_title_agrees_with_how_many_were_asked() {
        let outcome = |done: &[u64], failed: &[u64]| BatchOutcome {
            action: PrAction::Close,
            done: done.to_vec(),
            failed: failed.iter().map(|n| (*n, "Permission denied".to_owned())).collect(),
        };
        // T3 Code said "Closed 0 of 1 pull requests" for a batch of one.
        assert_eq!(outcome(&[], &[1]).title("pull request"), "Closed 0 of 1 pull request");
        assert_eq!(outcome(&[2], &[3]).title("pull request"), "Closed 1 of 2 pull requests");
        assert_eq!(outcome(&[1], &[]).title("pull request"), "Closed 1 pull request");
        assert_eq!(outcome(&[1, 2, 3], &[]).title("merge request"), "Closed 3 merge requests");
    }
}
