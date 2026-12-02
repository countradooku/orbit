//! Pull requests and issues on the phone, through the host's forge (every
//! host and tracker the desktop supports: GitHub, GitLab, Linear, Jira):
//! lists, a pull request's detail with its checks, reviews and comments,
//! review (approve, request changes, comment), merge, close / reopen /
//! ready, and an issue's detail with triage (comment, close or reopen,
//! labels, assign, start a thread on it).

use orbit_proto::{
    CheckState, Command, ForgeCommand, ForgeReply, IssueEdit, IssueState, MergeMethod, Mergeability, PrAction, PrEdit, PrFilter,
    ProjectId, PullRequest, Reply, ReviewDecision, ReviewEvent, ReviewState, ThreadId, TrackerKind,
};

use crate::core::OrbitCore;
use crate::model::MobileError;

/// Which pull requests a list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrList {
    Open,
    Mine,
    ReviewRequested,
    Merged,
    Closed,
}

impl PrList {
    pub const ALL: [PrList; 5] = [PrList::Open, PrList::Mine, PrList::ReviewRequested, PrList::Merged, PrList::Closed];

    pub fn label(self) -> &'static str {
        match self {
            PrList::Open => "Open",
            PrList::Mine => "Mine",
            PrList::ReviewRequested => "To review",
            PrList::Merged => "Merged",
            PrList::Closed => "Closed",
        }
    }

    fn wire(self) -> PrFilter {
        match self {
            PrList::Open => PrFilter::Open,
            PrList::Mine => PrFilter::Mine,
            PrList::ReviewRequested => PrFilter::ReviewRequested,
            PrList::Merged => PrFilter::Merged,
            PrList::Closed => PrFilter::Closed,
        }
    }
}

/// A pull request in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrRow {
    pub number: u64,
    pub title: String,
    pub author: String,
    /// "Open", "Draft", "Merged", "Closed".
    pub state: String,
    pub open: bool,
    pub draft: bool,
    /// "head → base".
    pub branches: String,
    /// "2 failing", "3 passed", "1 running", empty without checks.
    pub checks: String,
    pub checks_failed: bool,
    /// "Approved", "Changes requested", "Review required", empty.
    pub review: String,
    pub additions: u32,
    pub deletions: u32,
    pub labels: Vec<String>,
    pub url: String,
    pub updated_ms: u64,
}

/// A check of a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRow {
    pub name: String,
    /// "passed", "failed", "running"…
    pub state: String,
    pub failed: bool,
}

/// A review or a comment, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentRow {
    pub author: String,
    /// "approved", "requested changes", "commented", or a file and line.
    pub what: String,
    /// Markdown.
    pub body: String,
    pub at_ms: u64,
}

/// A pull request read whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrDetail {
    pub row: PrRow,
    /// Markdown.
    pub body: String,
    pub head_sha: String,
    /// "Ready to merge", "Has conflicts", "Blocked by required reviews or
    /// checks", "Behind its base", "Some checks fail".
    pub mergeable: String,
    pub can_merge: bool,
    /// The methods the repository allows: "squash", "merge", "rebase".
    pub merge_methods: Vec<String>,
    pub auto_merge: bool,
    pub checks: Vec<CheckRow>,
    pub conversation: Vec<CommentRow>,
    pub changed_files: u32,
}

/// An issue in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRow {
    /// `github`, `gitlab`, `linear`, `jira`.
    pub tracker: String,
    /// `#42`, `ENG-123`.
    pub key: String,
    pub title: String,
    /// "Open", "Started", "Closed", or the tracker's own status.
    pub state: String,
    pub open: bool,
    pub author: String,
    pub assignee: String,
    pub labels: Vec<String>,
    pub comments: u32,
    pub url: String,
    pub updated_ms: u64,
}

/// An issue read whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueDetailRow {
    pub row: IssueRow,
    /// Markdown.
    pub body: String,
    pub comments: Vec<CommentRow>,
}

/// What an issue's triage does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueChange {
    Comment(String),
    Close,
    Reopen,
    AddLabel(String),
    RemoveLabel(String),
    Assign(String),
    Unassign(String),
}

/// What a pull request's buttons do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrChange {
    Comment(String),
    Approve(String),
    RequestChanges(String),
    Close,
    Reopen,
    MarkReady,
    /// Merge with a method (`squash`, `merge`, `rebase`), at the head the
    /// detail was read at; `auto` enables auto-merge instead.
    Merge { method: String, auto: bool, delete_branch: bool },
}

fn tracker_id(kind: TrackerKind) -> &'static str {
    match kind {
        TrackerKind::GitHub => "github",
        TrackerKind::GitLab => "gitlab",
        TrackerKind::Linear => "linear",
        TrackerKind::Jira => "jira",
        TrackerKind::Forgejo => "forgejo",
        TrackerKind::AzureDevOps => "azure-devops",
    }
}

fn tracker_of(id: &str) -> Option<TrackerKind> {
    TrackerKind::ALL.into_iter().find(|k| tracker_id(*k) == id)
}

fn method_id(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "merge",
        MergeMethod::Squash => "squash",
        MergeMethod::Rebase => "rebase",
    }
}

fn check_label(state: CheckState) -> &'static str {
    match state {
        CheckState::Queued => "queued",
        CheckState::Running => "running",
        CheckState::Passed => "passed",
        CheckState::Failed => "failed",
        CheckState::Cancelled => "cancelled",
        CheckState::Skipped => "skipped",
        CheckState::Neutral => "neutral",
    }
}

/// The row of `pr`.
pub fn pr_row(pr: &PullRequest) -> PrRow {
    let c = &pr.checks;
    let checks = if c.failed > 0 {
        format!("{} failing", c.failed)
    } else if c.pending > 0 {
        format!("{} running", c.pending)
    } else if c.passed > 0 {
        format!("{} passed", c.passed)
    } else {
        String::new()
    };
    let review = match pr.review {
        ReviewDecision::None => "",
        ReviewDecision::ReviewRequired => "Review required",
        ReviewDecision::Approved => "Approved",
        ReviewDecision::ChangesRequested => "Changes requested",
    };
    PrRow {
        number: pr.number,
        title: pr.title.clone(),
        author: pr.author.clone(),
        state: pr.state.label().to_owned(),
        open: pr.state.is_open(),
        draft: pr.state == orbit_proto::PrState::Draft,
        branches: format!("{} → {}", pr.head, pr.base),
        checks,
        checks_failed: c.failed > 0,
        review: review.to_owned(),
        additions: pr.additions,
        deletions: pr.deletions,
        labels: pr.labels.clone(),
        url: pr.url.clone(),
        updated_ms: pr.updated_ms,
    }
}

fn issue_row(issue: &orbit_proto::Issue) -> IssueRow {
    let state = match issue.state {
        _ if !issue.status.is_empty() => issue.status.clone(),
        IssueState::Open => "Open".into(),
        IssueState::Started => "Started".into(),
        IssueState::Closed => "Closed".into(),
    };
    IssueRow {
        tracker: tracker_id(issue.tracker).to_owned(),
        key: issue.key.clone(),
        title: issue.title.clone(),
        state,
        open: issue.state != IssueState::Closed,
        author: issue.author.clone(),
        assignee: issue.assignee.clone().unwrap_or_default(),
        labels: issue.labels.clone(),
        comments: issue.comments,
        url: issue.url.clone(),
        updated_ms: issue.updated_ms,
    }
}

fn unexpected() -> MobileError {
    MobileError::host("The computer answered something else.")
}

impl OrbitCore {
    async fn forge(&self, command: ForgeCommand) -> Result<Reply, MobileError> {
        self.inner.ask(Command::Forge(command)).await
    }

    /// The pull requests of `project`'s repository; `stale` says why the
    /// list came from the host's cache when a refresh failed.
    pub async fn pull_requests(&self, project: u64, list: PrList, refresh: bool) -> Result<(Vec<PrRow>, Option<String>), MobileError> {
        match self.forge(ForgeCommand::PullRequests { project: ProjectId(project), filter: list.wire(), refresh }).await? {
            Reply::Forge(ForgeReply::PullRequests(list)) => Ok((list.items.iter().map(pr_row).collect(), list.stale)),
            _ => Err(unexpected()),
        }
    }

    /// One pull request with its checks, reviews and comments.
    pub async fn pull_request(&self, project: u64, number: u64) -> Result<PrDetail, MobileError> {
        let detail = match self.forge(ForgeCommand::PullRequest { project: ProjectId(project), number, refresh: true }).await? {
            Reply::Forge(ForgeReply::PullRequest(detail)) => *detail,
            _ => return Err(unexpected()),
        };
        let (mergeable, can_merge) = match detail.mergeable {
            Mergeability::Clean => ("Ready to merge", true),
            Mergeability::Unstable => ("Some checks fail", true),
            Mergeability::Conflicting => ("Has conflicts", false),
            Mergeability::Blocked => ("Blocked by required reviews or checks", false),
            Mergeability::Behind => ("Behind its base", false),
            Mergeability::Draft => ("A draft", false),
            Mergeability::Unknown => ("Checking whether it can merge", false),
        };
        let methods = if detail.merge_methods.is_empty() { MergeMethod::ALL.to_vec() } else { detail.merge_methods.clone() };
        let mut conversation: Vec<CommentRow> = detail
            .reviews
            .iter()
            .map(|r| CommentRow {
                author: r.author.clone(),
                what: match r.state {
                    ReviewState::Approved => "approved",
                    ReviewState::ChangesRequested => "requested changes",
                    ReviewState::Commented => "reviewed",
                    ReviewState::Dismissed => "review dismissed",
                    ReviewState::Pending => "review pending",
                }
                .into(),
                body: r.body.clone(),
                at_ms: r.submitted_ms,
            })
            .chain(detail.comments.iter().map(|c| CommentRow {
                author: c.author.clone(),
                what: match (&c.path, c.line) {
                    (Some(path), Some(line)) => format!("on {path}:{line}"),
                    (Some(path), None) => format!("on {path}"),
                    _ => "commented".into(),
                },
                body: c.body.clone(),
                at_ms: c.created_ms,
            }))
            .collect();
        conversation.sort_by_key(|c| c.at_ms);
        Ok(PrDetail {
            row: pr_row(&detail.pr),
            body: detail.body,
            head_sha: detail.head_sha,
            mergeable: mergeable.to_owned(),
            can_merge: can_merge && detail.pr.state.is_open(),
            merge_methods: methods.into_iter().map(|m| method_id(m).to_owned()).collect(),
            auto_merge: detail.auto_merge.is_some(),
            checks: detail
                .checks
                .iter()
                .map(|c| CheckRow { name: c.name.clone(), state: check_label(c.state).to_owned(), failed: c.state == CheckState::Failed })
                .collect(),
            conversation,
            changed_files: detail.changed_files,
        })
    }

    /// Reviews, comments on, merges or changes the state of a pull
    /// request. `head_sha` is the head the detail was read at.
    pub async fn change_pull_request(&self, project: u64, number: u64, head_sha: String, change: PrChange) -> Result<(), MobileError> {
        let project = ProjectId(project);
        let command = match change {
            PrChange::Comment(body) => ForgeCommand::EditPullRequest { project, number, edit: PrEdit::Comment { body } },
            PrChange::Approve(body) => ForgeCommand::SubmitReview { project, number, event: ReviewEvent::Approve, body, comments: vec![], head_sha },
            PrChange::RequestChanges(body) => {
                if body.trim().is_empty() {
                    return Err(MobileError::invalid("Say what should change."));
                }
                ForgeCommand::SubmitReview { project, number, event: ReviewEvent::RequestChanges, body, comments: vec![], head_sha }
            }
            PrChange::Close => ForgeCommand::Update { project, number, action: PrAction::Close },
            PrChange::Reopen => ForgeCommand::Update { project, number, action: PrAction::Reopen },
            PrChange::MarkReady => ForgeCommand::Update { project, number, action: PrAction::MarkReady },
            PrChange::Merge { method, auto, delete_branch } => {
                let method = MergeMethod::ALL.into_iter().find(|m| method_id(*m) == method).ok_or_else(|| MobileError::invalid("Pick how to merge."))?;
                ForgeCommand::Merge { project, number, method, auto, delete_branch, head_sha }
            }
        };
        self.forge(command).await.map(|_| ())
    }

    /// Issues assigned to the user, or matching `query`, on `tracker`
    /// (`github`, `gitlab`, `linear`, `jira`); `project` picks the
    /// repository for GitHub and GitLab.
    pub async fn issues(&self, project: Option<u64>, tracker: String, query: String, refresh: bool) -> Result<(Vec<IssueRow>, Option<String>), MobileError> {
        let tracker = tracker_of(&tracker).ok_or_else(|| MobileError::invalid("That tracker isn’t one Orbit knows."))?;
        match self.forge(ForgeCommand::Issues { project: project.map(ProjectId), tracker, query, refresh }).await? {
            Reply::Forge(ForgeReply::Issues(list)) => Ok((list.items.iter().map(issue_row).collect(), list.stale)),
            _ => Err(unexpected()),
        }
    }

    /// One issue with its comments.
    pub async fn issue(&self, project: Option<u64>, tracker: String, key: String) -> Result<IssueDetailRow, MobileError> {
        let tracker = tracker_of(&tracker).ok_or_else(|| MobileError::invalid("That tracker isn’t one Orbit knows."))?;
        match self.forge(ForgeCommand::Issue { project: project.map(ProjectId), tracker, key, refresh: true }).await? {
            Reply::Forge(ForgeReply::Issue(detail)) => Ok(IssueDetailRow {
                row: issue_row(&detail.issue),
                body: detail.body,
                comments: detail
                    .comments
                    .iter()
                    .map(|c| CommentRow { author: c.author.clone(), what: "commented".into(), body: c.body.clone(), at_ms: c.created_ms })
                    .collect(),
            }),
            _ => Err(unexpected()),
        }
    }

    /// Triage: comments on, closes, reopens, labels or assigns an issue.
    pub async fn change_issue(&self, project: Option<u64>, tracker: String, key: String, change: IssueChange) -> Result<(), MobileError> {
        let tracker = tracker_of(&tracker).ok_or_else(|| MobileError::invalid("That tracker isn’t one Orbit knows."))?;
        let edit = match change {
            IssueChange::Comment(body) => IssueEdit::Comment { body },
            IssueChange::Close => IssueEdit::Close,
            IssueChange::Reopen => IssueEdit::Reopen,
            IssueChange::AddLabel(label) => IssueEdit::Labels { add: vec![label], remove: vec![] },
            IssueChange::RemoveLabel(label) => IssueEdit::Labels { add: vec![], remove: vec![label] },
            IssueChange::Assign(who) => IssueEdit::Assignees { add: vec![who], remove: vec![] },
            IssueChange::Unassign(who) => IssueEdit::Assignees { add: vec![], remove: vec![who] },
        };
        self.forge(ForgeCommand::EditIssue { project: project.map(ProjectId), tracker, key, edit }).await.map(|_| ())
    }

    /// Starts a thread on an issue (its own branch and worktree with
    /// `worktree`), the issue as its first prompt; returns the thread.
    pub async fn start_from_issue(&self, project: u64, tracker: String, key: String, worktree: bool) -> Result<u64, MobileError> {
        let tracker = tracker_of(&tracker).ok_or_else(|| MobileError::invalid("That tracker isn’t one Orbit knows."))?;
        let config = self.inner.lock().view.state.defaults.clone();
        match self.forge(ForgeCommand::StartFromIssue { project: ProjectId(project), tracker, key, config, worktree }).await? {
            Reply::Thread(ThreadId(id)) => Ok(id),
            _ => Err(unexpected()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_proto::ChecksSummary;

    #[test]
    fn rows_say_checks_and_reviews_in_words() {
        let pr = PullRequest {
            number: 7,
            title: "Fast search".into(),
            head: "feature".into(),
            base: "main".into(),
            checks: ChecksSummary { passed: 3, failed: 1, pending: 0, other: 0 },
            review: ReviewDecision::Approved,
            ..Default::default()
        };
        let row = pr_row(&pr);
        assert_eq!((row.checks.as_str(), row.checks_failed, row.review.as_str(), row.branches.as_str()), ("1 failing", true, "Approved", "feature → main"));
        assert_eq!(tracker_of("jira"), Some(TrackerKind::Jira));
        assert_eq!(tracker_of("trello"), None);
    }
}
