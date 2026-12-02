//! Automations: agent runs started by a schedule or an event.
//!
//! An [`Automation`] is logged in the meta log as
//! [`Event::AutomationUpserted`](crate::Event::AutomationUpserted), and every
//! run as [`Event::AutomationRun`](crate::Event::AutomationRun). Both are
//! logged types: follow the rules in [`crate::legacy`] before changing them.
//! Schedules are kept as text (a cron expression or a recurrence rule) and
//! parsed by the engine, so what a schedule can say can grow without a
//! schema change.

use bitcode::{Decode, Encode};

use crate::ids::*;
use crate::model::ThreadConfig;

/// The port the webhook listener serves `/hooks/<token>` on (loopback
/// unless `ORBIT_WEBHOOK_ADDR` says otherwise).
pub const WEBHOOK_PORT: u16 = 7841;

/// What the user set up. The engine owns [`AutomationState`].
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AutomationSpec {
    pub name: String,
    pub project: Option<ProjectId>,
    pub target: RunTarget,
    /// Provider, instance, model, effort (an option), mode and access.
    pub config: ThreadConfig,
    /// Sent as the run's message after its variables are filled in:
    /// `{date}`, `{time}`, `{branch}`, `{pr}`, `{issue}`, `{event}`,
    /// `{last_run_summary}`, `{project}` and `{name}`.
    pub prompt: String,
    /// Any of them starts a run.
    pub triggers: Vec<Trigger>,
    pub checks: PreChecks,
    pub limits: Limits,
    pub on_finish: OnFinish,
    /// The recipe it was made from, if any (its id).
    pub recipe: String,
    /// The branch a run's new worktree starts from (`RunTarget::Worktree`,
    /// and `PullRequest` runs without a pull request); empty: the
    /// project's base branch. Schema 8.
    pub base_branch: String,
}

/// Where a run works.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum RunTarget {
    /// A fresh worktree on a new branch for every run.
    #[default]
    Worktree,
    /// The project's own folder.
    Project,
    /// Continue one thread: every run is a new message in it.
    Thread(ThreadId),
    /// The branch of the pull request the triggering event is about (a
    /// worktree for it, or the thread that already has it); a fresh
    /// worktree when the run has no pull request.
    PullRequest,
    /// One thread, but every run starts a fresh agent session in it: the
    /// agent doesn't see the earlier runs' messages.
    FreshSession(ThreadId),
}

impl RunTarget {
    /// The thread every run works in, if the target names one.
    pub fn thread(self) -> Option<ThreadId> {
        match self {
            RunTarget::Thread(t) | RunTarget::FreshSession(t) => Some(t),
            _ => None,
        }
    }
}

/// What starts a run.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Trigger {
    /// A five-field cron expression (`0 9 * * 1-5`) in an IANA time zone
    /// (empty: the system's).
    Cron { expr: String, tz: String },
    /// A recurrence rule in the iCalendar style:
    /// `FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=9;BYMINUTE=0`.
    Rule { rule: String, tz: String },
    /// Every `minutes`, counted from the previous run.
    Interval { minutes: u32 },
    /// Something happened on the forge or in Orbit.
    Event(EventTrigger),
    /// Once, at this time (Unix ms).
    Once { at_ms: u64 },
    /// An HTTP request to the hook's address (see [`WebhookTrigger`]).
    Webhook(Box<WebhookTrigger>),
}

impl Trigger {
    /// Whether the trigger is a time the scheduler arms.
    pub fn is_schedule(&self) -> bool {
        matches!(self, Trigger::Cron { .. } | Trigger::Rule { .. } | Trigger::Interval { .. } | Trigger::Once { .. })
    }
}

/// A webhook: `POST /hooks/<token>` on the host's webhook address starts a
/// run. The request is in the prompt as `{{body.field}}`,
/// `{{headers.name}}`, `{{query.name}}`, `{{method}}` and `{{path}}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WebhookTrigger {
    /// The secret last segment of the hook's address. The engine makes one
    /// when it is empty; rotating it makes the old address stop working.
    pub token: String,
    /// The HMAC-SHA256 key requests are signed with (empty: no check).
    pub secret: String,
    /// The header that carries the signature (`X-Hub-Signature-256`).
    pub signature_header: String,
    /// What comes before the signature in the header (`sha256=`).
    pub signature_prefix: String,
    /// Base64 instead of hex.
    pub signature_base64: bool,
    /// Every filter must match, or the delivery is dropped.
    pub filters: Vec<WebhookFilter>,
    /// A template (`{{headers.x-github-delivery}}`): a delivery whose key
    /// was seen in the last seven days is a duplicate (empty: none).
    pub dedupe_key: String,
    /// A template: deliveries with the same key within `coalesce_seconds`
    /// become one run, with the newest request (empty: none).
    pub coalesce_key: String,
    pub coalesce_seconds: u32,
}

/// A condition on a webhook request: `body.action equals opened`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WebhookFilter {
    /// `body.pull_request.draft`, `headers.x-github-event`, `query.ref`;
    /// `body.labels[].name` looks at every element.
    pub path: String,
    pub op: FilterOp,
    /// For [`FilterOp::In`], values separated by commas.
    pub value: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum FilterOp {
    #[default]
    Equals,
    NotEquals,
    In,
    StartsWith,
    Exists,
}

/// An HTTP request to a hook, as the listener read it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WebhookRequest {
    pub method: String,
    pub path: String,
    /// Without the `?`.
    pub query: String,
    /// Names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// What became of a webhook delivery.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum DeliveryOutcome {
    /// A run was queued (the delivery's `run`).
    #[default]
    Accepted,
    /// Held to merge with deliveries that follow (coalescing).
    Held,
    /// Merged into a run that was already held.
    Coalesced,
    /// Its dedupe key was seen before.
    Duplicate,
    /// A filter didn't match; which one.
    Filtered(String),
    /// The signature was missing or wrong.
    BadSignature,
    /// The automation is paused, or the delivery was too large; why.
    Refused(String),
}

impl DeliveryOutcome {
    /// The HTTP status the sender gets.
    pub fn http_status(&self) -> u16 {
        match self {
            DeliveryOutcome::Accepted | DeliveryOutcome::Held | DeliveryOutcome::Coalesced => 202,
            DeliveryOutcome::Duplicate | DeliveryOutcome::Filtered(_) => 200,
            DeliveryOutcome::BadSignature => 401,
            DeliveryOutcome::Refused(_) => 409,
        }
    }

    /// A short word for logs and the sender.
    pub fn label(&self) -> &'static str {
        match self {
            DeliveryOutcome::Accepted => "accepted",
            DeliveryOutcome::Held => "held",
            DeliveryOutcome::Coalesced => "coalesced",
            DeliveryOutcome::Duplicate => "duplicate",
            DeliveryOutcome::Filtered(_) => "filtered",
            DeliveryOutcome::BadSignature => "bad_signature",
            DeliveryOutcome::Refused(_) => "refused",
        }
    }
}

/// One request to a hook, for the delivery log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WebhookDelivery {
    pub id: DeliveryId,
    pub automation: AutomationId,
    pub received_ms: u64,
    pub outcome: DeliveryOutcome,
    /// The run it started or joined.
    pub run: Option<RunId>,
    /// A hash of its dedupe key (empty: none).
    pub dedupe: String,
    /// `POST /hooks/…`, the body's size and its first characters.
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum EventTrigger {
    /// Checks started failing on an open pull request (`mine`: only pull
    /// requests you wrote, review or are assigned).
    ChecksFailed { mine: bool },
    /// Someone asked you to review a pull request.
    ReviewRequested,
    /// A new issue has this label.
    IssueLabeled { label: String },
    /// The remote branch moved.
    BranchPushed { branch: String },
    /// A run of another automation, or a thread's turn, ended.
    Finished { source: ChainSource, when: ChainWhen },
    /// One pull request until it is merged or closed: runs when its checks
    /// fail or a reviewer asks for changes, then the automation pauses.
    WatchPr { number: u64 },
    /// A new issue was opened (any label).
    IssueOpened,
    /// A new pull request was opened.
    PrOpened,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ChainSource {
    Automation(AutomationId),
    Thread(ThreadId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ChainWhen {
    #[default]
    Succeeded,
    Failed,
    Either,
}

/// Checked before a scheduled or event run starts; "Run now" skips them.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PreChecks {
    /// Only when the project's files or commits changed since the last run.
    pub changes_since_last_run: bool,
    /// Only when the project has no uncommitted changes.
    pub clean_repo: bool,
    /// A shell command run in the project folder that must succeed (empty:
    /// none). It has a minute.
    pub command: String,
    /// Skip a run while the previous one is still going.
    pub skip_if_running: bool,
}

impl Default for PreChecks {
    fn default() -> Self {
        Self { changes_since_last_run: false, clean_repo: false, command: String::new(), skip_if_running: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Limits {
    /// At most this many runs start per day (0: no limit).
    pub max_runs_per_day: u32,
    /// A run still going after this long is stopped (0: no limit).
    pub timeout_minutes: u32,
    /// A run missed while the computer slept or Orbit was closed still
    /// starts if it is at most this late; otherwise it is recorded as
    /// missed.
    pub grace_minutes: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_runs_per_day: 0, timeout_minutes: 60, grace_minutes: 30 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Notify {
    #[default]
    Always,
    /// Only failed or timed-out runs ask for attention.
    Failures,
    Never,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct OnFinish {
    pub notify: Notify,
    /// Settle the run's thread when it changed nothing.
    pub settle_if_unchanged: bool,
    /// Commit, push and open a pull request with the run's changes (worktree
    /// runs only).
    pub open_pr: bool,
}

/// What the engine remembers about an automation between runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AutomationState {
    /// When each trigger is next due (Unix ms; 0 for events), by index in
    /// [`AutomationSpec::triggers`]. Persisted before a run starts, so a
    /// restart never fires the same occurrence twice.
    pub next_ms: Vec<u64>,
    /// When the last run was started (interval triggers count from it).
    pub last_fire_ms: u64,
    /// The local day (days since 1970-01-01) `day_runs` counts.
    pub day: u32,
    pub day_runs: u32,
    /// The project's files and commits after the last run, for
    /// [`PreChecks::changes_since_last_run`].
    pub fingerprint: String,
    /// Events already acted on (pull requests, issues, branch tips).
    pub seen: Vec<String>,
    /// Why the automation stopped by itself, or what is wrong with it.
    pub note: String,
    /// Runs that are due but have not started: waiting for a free slot
    /// (runs are capped across automations) or for their checks. Kept here
    /// so a restart neither loses nor repeats them.
    pub pending: Vec<PendingRun>,
}

/// A run that is due but has not started.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PendingRun {
    /// The id its record will have.
    pub id: RunId,
    pub reason: RunReason,
    pub due_ms: u64,
    /// Prompt variables taken from the event (`pr`, `issue`, `branch`…).
    pub vars: Vec<(String, String)>,
}

/// A user's automation and its engine state.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Automation {
    pub id: AutomationId,
    pub spec: AutomationSpec,
    pub paused: bool,
    pub state: AutomationState,
    pub created_ms: u64,
    pub updated_ms: u64,
}

impl Automation {
    /// The earliest time a schedule trigger is due, if any.
    pub fn next_run_ms(&self) -> Option<u64> {
        if self.paused {
            return None;
        }
        self.state.next_ms.iter().copied().filter(|t| *t > 0).min()
    }
}

/// Why a run started.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum RunReason {
    #[default]
    Schedule,
    /// A scheduled run that started late (the computer slept, or Orbit was
    /// closed) but within the grace window.
    Late,
    Manual,
    /// An event, described (`Checks failed on #42`).
    Event(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum Skip {
    /// Missed by more than the grace window, `count` times.
    Missed { count: u32 },
    StillRunning,
    DailyLimit,
    NoChanges,
    Dirty,
    /// The check command failed; its last output.
    CheckFailed(String),
    /// The project, thread or forge was not available.
    Unavailable(String),
}

/// What became of a run. Runs that are due but not started yet are
/// [`AutomationState::pending`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum RunStatus {
    #[default]
    Running,
    Succeeded,
    Failed(String),
    TimedOut,
    Skipped(Skip),
    Cancelled,
}

impl RunStatus {
    pub fn is_active(&self) -> bool {
        matches!(self, RunStatus::Running)
    }
    pub fn is_failure(&self) -> bool {
        matches!(self, RunStatus::Failed(_) | RunStatus::TimedOut)
    }
}

/// One run of an automation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AutomationRun {
    pub id: RunId,
    pub automation: AutomationId,
    pub reason: RunReason,
    pub status: RunStatus,
    pub thread: Option<ThreadId>,
    /// The thread's turn count before the run, so its own turns are known.
    pub turn: u32,
    /// When it was due (Unix ms).
    pub due_ms: u64,
    pub started_ms: u64,
    pub finished_ms: u64,
    /// Input plus output tokens the run used.
    pub tokens: u64,
    /// Whether it changed files (`None`: not known).
    pub changed: Option<bool>,
    /// The agent's last message, shortened.
    pub summary: String,
    /// The pull request it opened.
    pub pr_url: String,
    /// Identical skips in a row are counted on one record.
    pub repeats: u32,
}

impl AutomationRun {
    pub fn duration_ms(&self) -> u64 {
        if self.finished_ms > self.started_ms && self.started_ms > 0 { self.finished_ms - self.started_ms } else { 0 }
    }
}

/// Automation requests ([`crate::Command::Automation`]).
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum AutomationCommand {
    /// Create (`id: None`) or replace an automation's spec. Replies
    /// [`AutomationReply::Saved`].
    Save { id: Option<AutomationId>, spec: Box<AutomationSpec> },
    /// Deletes it and its history; runs already going keep their threads.
    Delete { id: AutomationId },
    SetPaused { id: AutomationId, paused: bool },
    /// Start a run now, without pre-run checks or the daily limit. Replies
    /// [`AutomationReply::Run`].
    RunNow { id: AutomationId },
    /// The newest runs, newest first. Replies [`AutomationReply::Runs`].
    History { id: AutomationId, limit: u32 },
    /// A built-in recipe's spec for `project` on the agent `config`.
    /// Replies [`AutomationReply::Spec`].
    Recipe { id: String, project: Option<ProjectId>, config: ThreadConfig },
    /// A request to the hook with this token (the webhook listener sends
    /// it). Replies [`AutomationReply::Delivered`]; an unknown token is an
    /// error.
    Deliver { token: String, request: Box<WebhookRequest> },
    /// Gives webhook trigger `trigger` a new token; the old address stops
    /// working. Replies [`AutomationReply::Saved`].
    RotateToken { id: AutomationId, trigger: u32 },
    /// The newest webhook deliveries, newest first. Replies
    /// [`AutomationReply::Deliveries`].
    Deliveries { id: AutomationId, limit: u32 },
    /// One delivery in full, for the inspector: its request (headers,
    /// query, body), the prompt it renders, the template fields it lacks and
    /// whether its signature checked out. Replies
    /// [`AutomationReply::Delivery`]; an error when it is too old to keep.
    Delivery { id: AutomationId, delivery: DeliveryId },
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum AutomationReply {
    Saved(AutomationId),
    Run(RunId),
    Runs(Vec<AutomationRun>),
    Spec(Box<AutomationSpec>),
    Delivered(Box<WebhookDelivery>),
    Deliveries(Vec<WebhookDelivery>),
    Delivery(Box<DeliveryDetail>),
}

/// A webhook delivery in full ([`AutomationCommand::Delivery`]). Not
/// logged: the engine keeps the newest requests per automation beside the
/// log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct DeliveryDetail {
    pub delivery: WebhookDelivery,
    pub method: String,
    pub path: String,
    /// Without the `?`.
    pub query: String,
    /// Names in lower case; credentials (`authorization`, `cookie`, the
    /// signature) shown masked.
    pub headers: Vec<(String, String)>,
    /// The body as text (lossy), cut at 256 KB.
    pub body: String,
    pub body_bytes: u64,
    /// The prompt this request renders with the automation as it is now.
    pub prompt: String,
    /// `{{…}}` fields of the prompt the request doesn't have.
    pub missing: Vec<String>,
    pub signature: SignatureCheck,
}

/// Whether a delivery's signature was checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum SignatureCheck {
    /// The hook has no secret.
    #[default]
    NotChecked,
    Verified,
    Failed,
}

impl SignatureCheck {
    pub fn label(self) -> &'static str {
        match self {
            SignatureCheck::NotChecked => "Not checked (the hook has no secret)",
            SignatureCheck::Verified => "Verified",
            SignatureCheck::Failed => "Didn't match",
        }
    }
}
