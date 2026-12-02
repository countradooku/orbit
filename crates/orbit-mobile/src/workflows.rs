//! Workflows and schedules on the phone: the run feed with what needs you
//! first (a step's question to answer, a paused run to resume), the
//! workflows there are to start, and the schedules (automations) with
//! their next and last runs. Answer, pause, resume, cancel, start, run a
//! schedule now and pause it are the desktop's commands.
//!
//! The host broadcasts runs and definitions as they change; the core
//! keeps them and says so on the code stream
//! ([`CodeUpdate::Workflows`](crate::CodeUpdate::Workflows)), and the app
//! reads these snapshots again.

use orbit_proto::{
    Automation, AutomationCommand, AutomationRun, Command, Reply, RunStatus, StepStatus, WorkflowCommand, WorkflowReply, WorkflowRun,
    WorkflowRunId, WorkflowStatus,
};

use crate::core::OrbitCore;
use crate::model::MobileError;

/// A step's question, answered with one of its choices (or free text when
/// it offers none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionRow {
    pub step: String,
    pub title: String,
    pub choices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRow {
    pub id: String,
    /// "done", "running", "failed: …".
    pub status: String,
    /// The thread it ran in, to open.
    pub thread: Option<u64>,
}

/// One run of a workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowRunRow {
    pub id: u64,
    pub workflow: String,
    pub title: String,
    /// "running", "waiting", "paused", "succeeded", "failed"…
    pub status: String,
    /// Why it paused, failed or was cancelled.
    pub reason: String,
    pub needs_you: bool,
    pub open: bool,
    pub paused: bool,
    pub question: Option<QuestionRow>,
    pub steps: Vec<StepRow>,
    pub updated_ms: u64,
}

/// A workflow to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowDefRow {
    pub name: String,
    pub title: String,
    pub description: String,
    /// Why the file doesn't load, when it doesn't.
    pub error: String,
}

/// A schedule (an automation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRow {
    pub id: u64,
    pub name: String,
    pub paused: bool,
    /// When it runs next (Unix ms), `None` while paused or with no time.
    pub next_ms: Option<u64>,
    /// "succeeded", "failed: …", "running", empty before its first run.
    pub last: String,
    /// The thread of its last run.
    pub last_thread: Option<u64>,
}

fn step_status(status: StepStatus, error: &str) -> String {
    match status {
        StepStatus::Pending => "pending".into(),
        StepStatus::Running => "running".into(),
        StepStatus::Waiting => "waiting".into(),
        StepStatus::Done => "done".into(),
        StepStatus::Skipped => "skipped".into(),
        StepStatus::Failed if error.is_empty() => "failed".into(),
        StepStatus::Failed => format!("failed: {error}"),
    }
}

/// The row of `run`.
pub fn run_row(run: &WorkflowRun) -> WorkflowRunRow {
    let (reason, question) = match &run.status {
        WorkflowStatus::Waiting(q) => {
            (String::new(), Some(QuestionRow { step: q.step.clone(), title: q.title.clone(), choices: q.choices.clone() }))
        }
        WorkflowStatus::Paused(why) | WorkflowStatus::Failed(why) | WorkflowStatus::Cancelled(why) | WorkflowStatus::Stopped(why) => {
            (why.clone(), None)
        }
        WorkflowStatus::Running | WorkflowStatus::Succeeded => (String::new(), None),
    };
    WorkflowRunRow {
        id: run.id.0,
        workflow: run.workflow.clone(),
        title: if run.title.is_empty() { run.workflow.clone() } else { run.title.clone() },
        status: run.status.label().to_owned(),
        reason,
        needs_you: run.status.needs_you(),
        open: run.status.is_open(),
        paused: matches!(run.status, WorkflowStatus::Paused(_)),
        question,
        steps: run.steps.iter().map(|s| StepRow { id: s.id.clone(), status: step_status(s.status, &s.error), thread: s.thread.map(|t| t.0) }).collect(),
        updated_ms: run.updated_ms,
    }
}

/// The feed's order: what needs you, then what runs, then the newest.
pub fn sort_runs(rows: &mut [WorkflowRunRow]) {
    rows.sort_by(|a, b| b.needs_you.cmp(&a.needs_you).then(b.open.cmp(&a.open)).then(b.updated_ms.cmp(&a.updated_ms)));
}

fn last_label(run: &AutomationRun) -> String {
    match &run.status {
        RunStatus::Running => "running".into(),
        RunStatus::Succeeded => "succeeded".into(),
        RunStatus::Failed(why) => format!("failed: {why}"),
        RunStatus::TimedOut => "timed out".into(),
        RunStatus::Skipped(_) => "skipped".into(),
        RunStatus::Cancelled => "cancelled".into(),
    }
}

/// The row of `automation`, with its newest run.
pub fn schedule_row(automation: &Automation, newest: Option<&AutomationRun>) -> ScheduleRow {
    ScheduleRow {
        id: automation.id.0,
        name: automation.spec.name.clone(),
        paused: automation.paused,
        next_ms: automation.next_run_ms(),
        last: newest.map(last_label).unwrap_or_default(),
        last_thread: newest.and_then(|r| r.thread).map(|t| t.0),
    }
}

impl OrbitCore {
    /// The workflow runs the host has open and its newest finished ones,
    /// what needs you first.
    pub fn workflow_runs(&self) -> Vec<WorkflowRunRow> {
        let shared = self.inner.lock();
        let mut rows: Vec<WorkflowRunRow> = shared.view.state.workflow_runs.iter().map(run_row).collect();
        sort_runs(&mut rows);
        rows
    }

    /// The workflows there are to start.
    pub fn workflows(&self) -> Vec<WorkflowDefRow> {
        let shared = self.inner.lock();
        shared
            .view
            .state
            .workflows
            .iter()
            .map(|d| WorkflowDefRow {
                name: d.name.clone(),
                title: if d.title.is_empty() { d.name.clone() } else { d.title.clone() },
                description: d.description.clone(),
                error: d.error.clone(),
            })
            .collect()
    }

    /// The schedules, by name.
    pub fn schedules(&self) -> Vec<ScheduleRow> {
        let shared = self.inner.lock();
        let state = &shared.view.state;
        let mut rows: Vec<ScheduleRow> = state
            .automations
            .iter()
            .map(|a| schedule_row(a, state.automation_runs.get(&a.id).and_then(|runs| runs.first())))
            .collect();
        rows.sort_by_key(|r| r.name.to_lowercase());
        rows
    }

    /// Asks the host for its workflow files and runs again (they then
    /// arrive as broadcasts too).
    pub async fn refresh_workflows(&self) -> Result<(), MobileError> {
        let defs = match self.inner.ask(Command::Workflow(WorkflowCommand::List)).await? {
            Reply::Workflow(WorkflowReply::Defs(defs)) => defs,
            _ => return Err(MobileError::host("The computer answered something else.")),
        };
        self.inner.lock().view.state.workflows = defs;
        Ok(())
    }

    /// Starts workflow `name` with `input`; returns its run's id.
    pub async fn start_workflow(&self, name: String, input: String) -> Result<u64, MobileError> {
        match self.inner.ask(Command::Workflow(WorkflowCommand::Start { workflow: name, input, key: String::new() })).await? {
            Reply::Workflow(WorkflowReply::Started(id)) => Ok(id.0),
            _ => Err(MobileError::host("The computer answered something else.")),
        }
    }

    /// Answers the question a run waits on.
    pub fn answer_workflow(&self, run: u64, answer: String) {
        let command = Command::Workflow(WorkflowCommand::Answer { run: WorkflowRunId(run), answer });
        self.inner.send_command(command, "Couldn’t answer the workflow");
    }

    pub fn pause_workflow(&self, run: u64) {
        self.inner.send_command(Command::Workflow(WorkflowCommand::Pause { run: WorkflowRunId(run) }), "Couldn’t pause the workflow");
    }

    pub fn resume_workflow(&self, run: u64) {
        self.inner.send_command(Command::Workflow(WorkflowCommand::Resume { run: WorkflowRunId(run) }), "Couldn’t resume the workflow");
    }

    pub fn cancel_workflow(&self, run: u64) {
        let command = Command::Workflow(WorkflowCommand::Cancel { run: WorkflowRunId(run), reason: "Cancelled from the phone".into() });
        self.inner.send_command(command, "Couldn’t cancel the workflow");
    }

    /// Runs a schedule now, outside its times.
    pub fn run_schedule_now(&self, id: u64) {
        let command = Command::Automation(AutomationCommand::RunNow { id: orbit_proto::AutomationId(id) });
        self.inner.send_command(command, "Couldn’t run the schedule");
    }

    /// Pauses or resumes a schedule.
    pub fn pause_schedule(&self, id: u64, paused: bool) {
        let command = Command::Automation(AutomationCommand::SetPaused { id: orbit_proto::AutomationId(id), paused });
        self.inner.send_command(command, "Couldn’t change the schedule");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: u64, status: WorkflowStatus, updated_ms: u64) -> WorkflowRun {
        WorkflowRun {
            id: WorkflowRunId(id),
            workflow: "ship".into(),
            title: String::new(),
            source: String::new(),
            input: String::new(),
            reason: String::new(),
            parent: None,
            key: String::new(),
            status,
            steps: vec![],
            created_ms: 0,
            updated_ms,
            finished_ms: 0,
        }
    }

    #[test]
    fn the_feed_puts_what_needs_you_first() {
        let question = orbit_proto::Question { step: "review".into(), title: "Ship it?".into(), choices: vec!["yes".into(), "no".into()], asked_ms: 1 };
        let mut rows = vec![
            run_row(&run(1, WorkflowStatus::Succeeded, 30)),
            run_row(&run(2, WorkflowStatus::Running, 10)),
            run_row(&run(3, WorkflowStatus::Waiting(question), 5)),
            run_row(&run(4, WorkflowStatus::Paused("budget".into()), 1)),
        ];
        sort_runs(&mut rows);
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![3, 4, 2, 1]);
        assert_eq!(rows[0].question.as_ref().unwrap().choices, vec!["yes", "no"]);
        assert!(rows[1].paused && rows[1].reason == "budget");
        assert_eq!(rows[0].title, "ship");
    }
}
