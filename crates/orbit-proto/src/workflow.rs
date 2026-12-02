//! Workflows: durable, multi-step runs written as TOML files.
//!
//! A workflow file (`<data>/workflows/<name>.toml`) lists steps: agent
//! prompts with typed returns, shell commands, questions for you, stops and
//! other workflows. Each run is logged as [`Event::WorkflowRun`] after every
//! step, so a restart picks it up where it stopped. Edits to the file reach
//! new runs at once (hot reload); a run keeps the definition it started
//! with. [`WorkflowRun`] is a logged type: follow the rules in
//! [`crate::legacy`] before changing it.
//!
//! [`Event::WorkflowRun`]: crate::Event::WorkflowRun

use bitcode::{Decode, Encode};

use crate::ids::*;

/// A workflow file as the engine read it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WorkflowDef {
    /// The file's name without `.toml`; what runs and the CLI call it.
    pub name: String,
    pub title: String,
    pub description: String,
    pub path: String,
    /// The file's text, for the editor.
    pub source: String,
    /// Why it doesn't load (empty: it loads).
    pub error: String,
    /// Its triggers in words (`every 30 min`, `daily 09:00`, `webhook`).
    pub triggers: Vec<String>,
    /// Its step ids, in order.
    pub steps: Vec<String>,
    /// The secret last segment of its webhook address (`/hooks/w/<token>`)
    /// when it has a webhook trigger.
    pub hook: String,
}

/// Where a run stands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum WorkflowStatus {
    #[default]
    Running,
    /// A step asks you something.
    Waiting(Question),
    /// Stopped until you resume it: why.
    Paused(String),
    Succeeded,
    Failed(String),
    /// Cancelled by you (or its parent): why.
    Cancelled(String),
    /// A `stop` step ended it early: its message.
    Stopped(String),
}

impl WorkflowStatus {
    /// Still going: running, waiting for you, or paused.
    pub fn is_open(&self) -> bool {
        matches!(self, WorkflowStatus::Running | WorkflowStatus::Waiting(_) | WorkflowStatus::Paused(_))
    }

    /// Something only you can move on: a question, or a pause.
    pub fn needs_you(&self) -> bool {
        matches!(self, WorkflowStatus::Waiting(_) | WorkflowStatus::Paused(_))
    }

    pub fn label(&self) -> &'static str {
        match self {
            WorkflowStatus::Running => "running",
            WorkflowStatus::Waiting(_) => "waiting",
            WorkflowStatus::Paused(_) => "paused",
            WorkflowStatus::Succeeded => "succeeded",
            WorkflowStatus::Failed(_) => "failed",
            WorkflowStatus::Cancelled(_) => "cancelled",
            WorkflowStatus::Stopped(_) => "stopped",
        }
    }
}

/// A question an `ask` step put to you.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Question {
    pub step: String,
    pub title: String,
    /// Empty: any text answers it.
    pub choices: Vec<String>,
    pub asked_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum StepStatus {
    #[default]
    Pending,
    Running,
    /// Waiting for you (a question) or for a retry.
    Waiting,
    Done,
    /// Its `when` didn't hold.
    Skipped,
    Failed,
}

/// One step of a run, as far as it got.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct StepRecord {
    pub id: String,
    pub status: StepStatus,
    /// An agent step's thread (hidden from the thread lists).
    pub thread: Option<ThreadId>,
    /// The thread's turn count when the step's prompt was sent.
    pub turn: u32,
    /// A `workflow` step's child run.
    pub child: Option<WorkflowRunId>,
    /// What it returned, as a JSON object.
    pub output: String,
    pub attempts: u32,
    pub started_ms: u64,
    pub finished_ms: u64,
    /// A failed shell step tries again at this time (0: no retry planned).
    pub retry_ms: u64,
    pub error: String,
}

/// One run of a workflow.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct WorkflowRun {
    pub id: WorkflowRunId,
    pub workflow: String,
    pub title: String,
    /// The definition it runs (frozen when it started).
    pub source: String,
    /// Its input, a JSON object.
    pub input: String,
    /// What started it: `Manual`, `every 30 min`, `Webhook`, `New issue #3`,
    /// `Run wfr_… step build`.
    pub reason: String,
    pub parent: Option<WorkflowRunId>,
    /// Deduplicates starts: a second start with the same key returns the
    /// first run.
    pub key: String,
    pub status: WorkflowStatus,
    pub steps: Vec<StepRecord>,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub finished_ms: u64,
}

impl WorkflowRun {
    pub fn step(&self, id: &str) -> Option<&StepRecord> {
        self.steps.iter().find(|s| s.id == id)
    }

    /// The threads its agent steps ran in.
    pub fn threads(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.steps.iter().filter_map(|s| s.thread)
    }
}

/// Workflow requests ([`crate::Command::Workflow`]).
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum WorkflowCommand {
    /// The definitions. Replies [`WorkflowReply::Defs`].
    List,
    /// Starts a run with `input` (a JSON object; empty for none). Replies
    /// [`WorkflowReply::Started`]; with a `key` a run already started with
    /// it is returned instead.
    Start { workflow: String, input: String, key: String },
    /// Answers a run's open question.
    Answer { run: WorkflowRunId, answer: String },
    /// Takes back an open question: the step answers with nothing.
    Withdraw { run: WorkflowRunId },
    /// Pauses a running run (its agent turn is stopped; children pause too).
    Pause { run: WorkflowRunId },
    /// Resumes a paused or failed run, retrying the step that stopped it.
    Resume { run: WorkflowRunId },
    /// Cancels a run, its agent turns and its child runs.
    Cancel { run: WorkflowRunId, reason: String },
    /// Writes a definition file and reloads. Replies
    /// [`WorkflowReply::Defs`].
    Save { name: String, source: String },
    /// Deletes a definition file. Its runs stay.
    Delete { name: String },
    /// Runs, newest first (`workflow`: only its runs). Replies
    /// [`WorkflowReply::Runs`].
    Runs { workflow: String, limit: u32 },
    /// [`Self::Start`] with tags for filtering and a subject (an issue or
    /// pull request address, `#12`, `thread:<id>`) the run is about.
    StartWith { workflow: String, input: String, key: String, tags: Vec<String>, subject: String },
    /// [`Self::Answer`] with a reason (needed by choices that require one)
    /// and who answers (a device, `orbit CLI`; empty: "you").
    AnswerWith { run: WorkflowRunId, answer: String, reason: String, by: String },
    /// Sends `payload` (JSON, or text) on a workflow's channel: the oldest
    /// run waiting on it goes on; with none waiting it is kept for 7 days
    /// for the next one. Replies `Reply::Text` saying which.
    Signal { workflow: String, channel: String, payload: String },
    /// The store shared between runs. Replies [`WorkflowReply::Store`].
    StoreList,
    /// Sets a key of the store (`value` is JSON, or text). Replies
    /// [`WorkflowReply::Store`].
    StoreSet { key: String, value: String },
    /// Removes a key of the store. Replies [`WorkflowReply::Store`].
    StoreDelete { key: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum WorkflowReply {
    Defs(Vec<WorkflowDef>),
    Started(WorkflowRunId),
    Runs(Vec<WorkflowRun>),
    /// The shared store: keys and their JSON values, by key.
    Store(Vec<(String, String)>),
}
