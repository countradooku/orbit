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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ForgeKind {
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
            ForgeKind::Gitea => "Gitea",
        }
    }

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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TrackerKind {
    GitHub,
    GitLab,
    Linear,
    Jira,
}

impl TrackerKind {
    pub const ALL: [TrackerKind; 4] = [TrackerKind::GitHub, TrackerKind::GitLab, TrackerKind::Linear, TrackerKind::Jira];

    pub fn label(self) -> &'static str {
        match self {
            TrackerKind::GitHub => "GitHub",
            TrackerKind::GitLab => "GitLab",
            TrackerKind::Linear => "Linear",
            TrackerKind::Jira => "Jira",
        }
    }

    /// Trackers that belong to the project's host rather than an account.
    pub fn is_forge(self) -> bool {
        matches!(self, TrackerKind::GitHub | TrackerKind::GitLab)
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

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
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

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct IssueDetail {
    pub issue: Issue,
    /// Markdown.
    pub body: String,
    /// Oldest first.
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct IssueList {
    pub items: Vec<Issue>,
    pub fetched_ms: u64,
    pub stale: Option<String>,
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
    SetIntegrations { settings: IntegrationSettings },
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
    Integrations(IntegrationSettings),
    Links(Vec<LinkState>),
    SourceControl(Box<SourceControlSettings>),
    Hosts(Vec<DetectedHost>),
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
}

impl Default for SourceControlSettings {
    fn default() -> Self {
        Self {
            auto_fetch: true,
            fetch_interval_secs: 30,
            worktrees_from_remote: false,
            remove_agent_credits: false,
            text: TextGenSettings { follow_templates: true, ..Default::default() },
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
        self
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
}

impl IntegrationSettings {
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
        self
    }

    pub fn linear_configured(&self) -> bool {
        !self.linear_api_key.is_empty()
    }

    pub fn jira_configured(&self) -> bool {
        !self.jira_url.is_empty() && !self.jira_api_token.is_empty()
    }

    pub fn configured(&self, tracker: TrackerKind) -> bool {
        match tracker {
            TrackerKind::Linear => self.linear_configured(),
            TrackerKind::Jira => self.jira_configured(),
            TrackerKind::GitHub | TrackerKind::GitLab => true,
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
            .finish()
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
    }
}
