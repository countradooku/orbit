//! Workflows in the engine: [`Command::Workflow`], reading the workflow
//! files (and reading them again when they change), triggers on the tick,
//! and the life of a run.
//!
//! A run advances one step at a time. Each step's record is logged before
//! and after it runs, so a restart resumes at the step that was going: an
//! agent step whose turn finished is collected, one that was cut off is
//! sent again; a shell step runs again. Agent steps work in their own
//! threads, kept out of the thread lists (they are side threads without a
//! parent), so their approvals still reach the Inbox.
//!
//! Cost: with no workflow files and no open runs the tick returns after
//! two emptiness checks.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossfire::BlockingTxTrait;
use orbit_proto::*;
use sonic_rs::{JsonValueTrait, Value};

use super::automations::{Observed, SWEEP_EVERY_MS, SweepPlan, issue_vars, pr_vars, shell_command, sweep};
use super::orchestrator::{CommandResult, Internal, Orchestrator};
use crate::automations::listener::Answer;
use crate::automations::schedule::Schedule;
use crate::workflows::{self as wf, StepKind, Workflow, WorkflowTrigger};

const MINUTE_MS: u64 = 60_000;
/// A daily trigger missed by more than this (Orbit was closed) is skipped.
const DAILY_GRACE_MS: u64 = 10 * MINUTE_MS;
/// Webhook starts allowed per minute; more are answered 429.
const HOOKS_PER_MINUTE: usize = 60;
/// Shell output kept in a step's output.
const OUTPUT_CHARS: usize = 8_000;

/// The workflow engine's memory that is not persisted.
#[derive(Default)]
pub(crate) struct WorkflowsState {
    /// Stands in for the workflows folder in tests.
    pub(crate) dir: Option<PathBuf>,
    /// Tests don't watch the folder.
    pub(crate) no_watch: bool,
    defs: Vec<WorkflowDef>,
    parsed: HashMap<String, Workflow>,
    /// Definitions of open runs, parsed from their frozen source.
    run_defs: HashMap<WorkflowRunId, Workflow>,
    /// Open runs, so the tick doesn't scan finished ones.
    open: HashSet<WorkflowRunId>,
    watcher: Option<notify::RecommendedWatcher>,
    /// When each trigger is next due, by `name#index#description`.
    due: HashMap<String, u64>,
    /// Issues and pull requests already seen, by the same key; present once
    /// the first look learned what was already open.
    seen: HashMap<String, HashSet<String>>,
    swept: HashMap<PathBuf, u64>,
    sweeping: HashSet<PathBuf>,
    hook_key: String,
    hook_times: VecDeque<u64>,
}

fn trigger_key(name: &str, index: usize, trigger: &WorkflowTrigger) -> String {
    format!("{name}#{index}#{}", trigger.describe())
}

impl Orchestrator {
    fn wf_now(&self) -> u64 {
        self.automations.clock.unwrap_or_else(now_ms)
    }

    pub(crate) fn workflows_dir(&self) -> PathBuf {
        self.workflows
            .dir
            .clone()
            .or_else(|| std::env::var_os("ORBIT_WORKFLOWS").map(PathBuf::from))
            .unwrap_or_else(|| self.store.dir().join("workflows"))
    }

    fn wf_run(&self, id: WorkflowRunId) -> Option<WorkflowRun> {
        self.store.workflow_runs().get(id).cloned()
    }

    fn put_wf_run(&mut self, mut run: WorkflowRun) {
        run.updated_ms = self.wf_now();
        if run.status.is_open() {
            self.workflows.open.insert(run.id);
        } else {
            if run.finished_ms == 0 {
                run.finished_ms = run.updated_ms;
            }
            self.workflows.open.remove(&run.id);
            self.workflows.run_defs.remove(&run.id);
        }
        self.emit(Event::WorkflowRun(Box::new(run)));
    }

    /// The definition a run follows (the one it started with).
    fn run_def(&mut self, run: &WorkflowRun) -> Result<Workflow, String> {
        if let Some(def) = self.workflows.run_defs.get(&run.id) {
            return Ok(def.clone());
        }
        let def = wf::parse(&run.workflow, &run.source)?;
        self.workflows.run_defs.insert(run.id, def.clone());
        Ok(def)
    }

    pub(crate) fn workflows_want_hooks(&self) -> bool {
        self.workflows.defs.iter().any(|d| !d.hook.is_empty())
    }

    // ── Definitions ──────────────────────────────────────────────────────

    /// Reads the workflow files again; new runs follow them at once.
    pub(crate) fn reload_workflows(&mut self) {
        let dir = self.workflows_dir();
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "toml") && p.is_file())
                    .collect()
            })
            .unwrap_or_default();
        paths.sort();
        let mut defs = Vec::new();
        let mut parsed = HashMap::new();
        for path in paths {
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with('.') {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap_or_default();
            let mut def = WorkflowDef { name: name.clone(), path: path.display().to_string(), source, ..Default::default() };
            match wf::parse(&name, &def.source) {
                Ok(w) => {
                    def.title = w.title.clone();
                    def.description = w.description.clone();
                    def.triggers = w.triggers.iter().map(WorkflowTrigger::describe).collect();
                    def.steps = w.steps.iter().map(|s| s.id.clone()).collect();
                    if w.triggers.contains(&WorkflowTrigger::Webhook) {
                        def.hook = self.workflow_hook_token(&name);
                    }
                    parsed.insert(name, w);
                }
                Err(error) => {
                    def.title = name.clone();
                    def.error = error;
                }
            }
            defs.push(def);
        }
        let changed = defs != self.workflows.defs;
        self.workflows.defs = defs;
        self.workflows.parsed = parsed;
        self.arm_workflow_triggers();
        if changed {
            self.emit(Event::WorkflowDefs(self.workflows.defs.clone()));
        }
        self.ensure_webhook_listener();
    }

    pub(crate) fn workflow_defs(&self) -> Vec<WorkflowDef> {
        self.workflows.defs.clone()
    }

    /// The secret webhook path segment of a workflow: a hash of the name
    /// under a key kept beside the files.
    fn workflow_hook_token(&mut self, name: &str) -> String {
        if self.workflows.hook_key.is_empty() {
            let path = self.workflows_dir().join(".hooks-key");
            let key = std::fs::read_to_string(&path).ok().map(|k| k.trim().to_owned()).filter(|k| k.len() >= 16);
            self.workflows.hook_key = match key {
                Some(key) => key,
                None => {
                    let key = crate::automations::webhook::new_token();
                    let _ = std::fs::write(&path, &key);
                    key
                }
            };
        }
        blake3::hash(format!("{}:{name}", self.workflows.hook_key).as_bytes()).to_hex()[..32].to_owned()
    }

    fn watch_workflows(&mut self) {
        if self.workflows.no_watch || self.workflows.watcher.is_some() {
            return;
        }
        let dir = self.workflows_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let pending = Arc::new(AtomicBool::new(false));
        let tx = self.internal_tx.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            if !(event.kind.is_create() || event.kind.is_modify() || event.kind.is_remove()) || pending.swap(true, Ordering::SeqCst) {
                return;
            }
            let pending = pending.clone();
            let tx = tx.clone();
            // Editors write in bursts: read once they settle.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                pending.store(false, Ordering::SeqCst);
                let _ = tx.send(Internal::Run(Box::new(|o: &mut Orchestrator| o.reload_workflows())));
            });
        });
        let watcher = watcher.and_then(|mut w| {
            use notify::Watcher as _;
            w.watch(&dir, notify::RecursiveMode::NonRecursive).map(|_| w)
        });
        match watcher {
            Ok(w) => self.workflows.watcher = Some(w),
            Err(e) => log::warn!("workflows: not watching {}: {e}", dir.display()),
        }
    }

    /// Reads the files, watches the folder and picks up the runs a restart
    /// cut off. Call once after startup.
    pub(crate) fn workflows_recover(&mut self) {
        self.reload_workflows();
        self.watch_workflows();
        let open: Vec<WorkflowRun> = self.store.workflow_runs().iter().filter(|r| r.status.is_open()).cloned().collect();
        for run in &open {
            self.workflows.open.insert(run.id);
        }
        for mut run in open {
            if run.status != WorkflowStatus::Running {
                continue;
            }
            let mut changed = false;
            for step in run.steps.iter_mut().filter(|s| s.status == StepStatus::Running) {
                if step.child.is_some() {
                    continue;
                }
                let collect = step.thread.and_then(|t| self.store.thread(t).cloned()).is_some_and(|t| {
                    t.turns > step.turn && !t.status.is_busy() && self.turn_ended_cleanly(t.id, t.turns)
                });
                if !collect {
                    // Cut off: it runs again, without counting as a retry.
                    step.status = StepStatus::Pending;
                    step.attempts = step.attempts.saturating_sub(1);
                    if step.thread.is_some_and(|t| self.store.thread(t).is_none()) {
                        step.thread = None;
                    }
                    changed = true;
                }
            }
            let id = run.id;
            if changed {
                self.put_wf_run(run);
            }
            self.advance_workflow(id);
        }
    }

    // ── Commands ─────────────────────────────────────────────────────────

    pub(crate) fn workflow_command(&mut self, command: WorkflowCommand) -> CommandResult {
        match command {
            WorkflowCommand::List => Ok(Reply::Workflow(WorkflowReply::Defs(self.workflow_defs()))),
            WorkflowCommand::Start { workflow, input, key } => {
                let def = self.workflows.parsed.get(&workflow).cloned();
                let def = match def {
                    Some(def) => def,
                    None => {
                        let broken = self.workflows.defs.iter().find(|d| d.name == workflow).map(|d| d.error.clone());
                        return Err(match broken {
                            Some(error) => format!("“{workflow}” doesn't load: {error}"),
                            None => format!("There is no workflow “{workflow}”."),
                        });
                    }
                };
                let input = if input.trim().is_empty() { "{}".to_owned() } else { input };
                let value: Value = sonic_rs::from_str(&input).map_err(|_| "The input isn't JSON.".to_owned())?;
                if !value.is_object() {
                    return Err("The input is a JSON object, such as {\"version\": \"1.2\"}.".into());
                }
                wf::check_input(&def, &value)?;
                let id = self.start_workflow(&workflow, input, "Manual".into(), None, key, true)?;
                Ok(Reply::Workflow(WorkflowReply::Started(id)))
            }
            WorkflowCommand::Answer { run, answer } => self.answer_workflow(run, answer, false),
            WorkflowCommand::Withdraw { run } => self.answer_workflow(run, String::new(), true),
            WorkflowCommand::Pause { run } => self.pause_workflow(run),
            WorkflowCommand::Resume { run } => self.resume_workflow(run),
            WorkflowCommand::Cancel { run, reason } => {
                let r = self.wf_run(run).ok_or("That run no longer exists.")?;
                if !r.status.is_open() {
                    return Err("That run has already ended.".into());
                }
                let reason = if reason.trim().is_empty() { "Cancelled by you.".to_owned() } else { reason.trim().to_owned() };
                self.cancel_workflow(run, reason);
                Ok(Reply::Done)
            }
            WorkflowCommand::Save { name, source } => {
                let name = name.trim().trim_end_matches(".toml").to_owned();
                if !wf::valid_name(&name) {
                    return Err("Name it with letters, digits, - and _.".into());
                }
                wf::parse(&name, &source)?;
                let dir = self.workflows_dir();
                std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't make {}: {e}", dir.display()))?;
                std::fs::write(dir.join(format!("{name}.toml")), source).map_err(|e| format!("Couldn't save it: {e}"))?;
                self.reload_workflows();
                Ok(Reply::Workflow(WorkflowReply::Defs(self.workflow_defs())))
            }
            WorkflowCommand::Delete { name } => {
                if !wf::valid_name(&name) {
                    return Err(format!("There is no workflow “{name}”."));
                }
                let path = self.workflows_dir().join(format!("{name}.toml"));
                std::fs::remove_file(&path).map_err(|_| format!("There is no workflow “{name}”."))?;
                self.reload_workflows();
                Ok(Reply::Done)
            }
            WorkflowCommand::Runs { workflow, limit } => {
                let take = if limit == 0 { usize::MAX } else { limit as usize };
                let runs = self
                    .store
                    .workflow_runs()
                    .newest()
                    .into_iter()
                    .filter(|r| workflow.is_empty() || r.workflow == workflow)
                    .take(take)
                    .cloned()
                    .collect();
                Ok(Reply::Workflow(WorkflowReply::Runs(runs)))
            }
        }
    }

    /// Creates a run of `workflow` (logged), and starts it unless the caller
    /// starts it later (a child run, once its parent knows it).
    fn start_workflow(
        &mut self,
        workflow: &str,
        input: String,
        reason: String,
        parent: Option<WorkflowRunId>,
        key: String,
        advance: bool,
    ) -> Result<WorkflowRunId, String> {
        let def = self.workflows.parsed.get(workflow).cloned().ok_or_else(|| format!("There is no workflow “{workflow}”."))?;
        let source = self.workflows.defs.iter().find(|d| d.name == workflow).map(|d| d.source.clone()).unwrap_or_default();
        let key = key.trim().to_owned();
        if !key.is_empty()
            && let Some(existing) = self.store.workflow_runs().iter().find(|r| r.workflow == workflow && r.key == key)
        {
            return Ok(existing.id);
        }
        let now = self.wf_now();
        let run = WorkflowRun {
            id: WorkflowRunId::new(),
            workflow: workflow.to_owned(),
            title: def.title.clone(),
            source,
            input,
            reason,
            parent,
            key,
            status: WorkflowStatus::Running,
            steps: def.steps.iter().map(|s| StepRecord { id: s.id.clone(), ..Default::default() }).collect(),
            created_ms: now,
            ..Default::default()
        };
        let id = run.id;
        self.workflows.run_defs.insert(id, def);
        self.put_wf_run(run);
        if advance {
            self.advance_workflow(id);
        }
        Ok(id)
    }

    fn answer_workflow(&mut self, id: WorkflowRunId, answer: String, withdrawn: bool) -> CommandResult {
        let mut run = self.wf_run(id).ok_or("That run no longer exists.")?;
        let WorkflowStatus::Waiting(question) = run.status.clone() else {
            return Err("That run isn't waiting for an answer.".into());
        };
        let answer = answer.trim().to_owned();
        let answer = if withdrawn || question.choices.is_empty() {
            answer
        } else {
            question
                .choices
                .iter()
                .find(|c| c.eq_ignore_ascii_case(&answer))
                .cloned()
                .ok_or_else(|| format!("Answer with one of: {}.", question.choices.join(", ")))?
        };
        if !withdrawn && answer.is_empty() {
            return Err("Write an answer.".into());
        }
        let now = self.wf_now();
        if let Some(step) = run.steps.iter_mut().find(|s| s.id == question.step) {
            let mut out = sonic_rs::Object::new();
            out.insert("answer", answer.as_str());
            out.insert("withdrawn", withdrawn);
            step.output = sonic_rs::to_string(&out).unwrap_or_default();
            step.status = StepStatus::Done;
            step.finished_ms = now;
        }
        run.status = WorkflowStatus::Running;
        self.put_wf_run(run);
        self.advance_workflow(id);
        Ok(Reply::Done)
    }

    fn pause_workflow(&mut self, id: WorkflowRunId) -> CommandResult {
        let mut run = self.wf_run(id).ok_or("That run no longer exists.")?;
        match run.status {
            WorkflowStatus::Running => {}
            WorkflowStatus::Waiting(_) => return Err("It is waiting for your answer: answer or cancel it.".into()),
            WorkflowStatus::Paused(_) => return Ok(Reply::Done),
            _ => return Err("That run has already ended.".into()),
        }
        let mut children = Vec::new();
        for step in run.steps.iter_mut().filter(|s| s.status == StepStatus::Running) {
            if let Some(child) = step.child {
                children.push(child);
                continue;
            }
            if let Some(thread) = step.thread {
                let _ = self.interrupt(thread);
            }
            step.status = StepStatus::Pending;
        }
        run.status = WorkflowStatus::Paused("Paused by you.".into());
        self.put_wf_run(run);
        for child in children {
            let _ = self.pause_workflow(child);
        }
        Ok(Reply::Done)
    }

    fn resume_workflow(&mut self, id: WorkflowRunId) -> CommandResult {
        let mut run = self.wf_run(id).ok_or("That run no longer exists.")?;
        if !matches!(run.status, WorkflowStatus::Paused(_) | WorkflowStatus::Failed(_) | WorkflowStatus::Running) {
            return Err(match run.status {
                WorkflowStatus::Waiting(_) => "It is waiting for your answer.".into(),
                _ => "That run has already ended.".into(),
            });
        }
        let mut children = Vec::new();
        for step in &mut run.steps {
            match step.status {
                StepStatus::Failed => {
                    step.status = StepStatus::Pending;
                    step.attempts = 0;
                    step.error.clear();
                }
                // A retry that waits starts now.
                StepStatus::Waiting if step.retry_ms > 0 => {
                    step.status = StepStatus::Pending;
                    step.retry_ms = 0;
                }
                StepStatus::Running => {
                    if let Some(child) = step.child {
                        children.push(child);
                    }
                }
                _ => {}
            }
        }
        run.status = WorkflowStatus::Running;
        run.finished_ms = 0;
        self.put_wf_run(run);
        for child in children {
            if self.wf_run(child).is_some_and(|c| matches!(c.status, WorkflowStatus::Paused(_))) {
                let _ = self.resume_workflow(child);
            }
        }
        self.advance_workflow(id);
        Ok(Reply::Done)
    }

    /// Ends a run and everything under it: agent turns stop, child runs are
    /// cancelled.
    fn cancel_workflow(&mut self, id: WorkflowRunId, reason: String) {
        let Some(mut run) = self.wf_run(id) else { return };
        if !run.status.is_open() {
            return;
        }
        let mut children = Vec::new();
        for step in run.steps.iter_mut().filter(|s| matches!(s.status, StepStatus::Running | StepStatus::Waiting)) {
            if let Some(thread) = step.thread
                && self.store.thread(thread).is_some_and(|t| t.status.is_busy())
            {
                let _ = self.interrupt(thread);
            }
            if let Some(child) = step.child {
                children.push(child);
            }
            step.status = StepStatus::Failed;
            step.error = "Cancelled.".into();
        }
        run.status = WorkflowStatus::Cancelled(reason);
        self.put_wf_run(run);
        for child in children {
            self.cancel_workflow(child, "Its parent run was cancelled.".into());
        }
    }

    // ── Advancing ────────────────────────────────────────────────────────

    /// Runs steps until one has to wait (an agent, a command, a question or
    /// a child run) or the run ends.
    pub(crate) fn advance_workflow(&mut self, id: WorkflowRunId) {
        for _ in 0..1024 {
            let Some(mut run) = self.wf_run(id) else { return };
            if run.status != WorkflowStatus::Running {
                return;
            }
            let def = match self.run_def(&run) {
                Ok(def) => def,
                Err(error) => {
                    run.status = WorkflowStatus::Failed(format!("Its definition doesn't load: {error}"));
                    return self.finish_workflow(run);
                }
            };
            let Some(index) = run.steps.iter().position(|s| !matches!(s.status, StepStatus::Done | StepStatus::Skipped)) else {
                run.status = WorkflowStatus::Succeeded;
                return self.finish_workflow(run);
            };
            if run.steps[index].status != StepStatus::Pending {
                return; // running, or waiting for a retry
            }
            let Some(step) = def.steps.iter().find(|s| s.id == run.steps[index].id).cloned() else {
                run.status = WorkflowStatus::Failed(format!("Step “{}” is gone from its definition.", run.steps[index].id));
                return self.finish_workflow(run);
            };
            let context = wf::context(&run);
            let now = self.wf_now();
            if !wf::holds(&step.when, &context) {
                run.steps[index].status = StepStatus::Skipped;
                run.steps[index].finished_ms = now;
                self.put_wf_run(run);
                continue;
            }
            let record = &mut run.steps[index];
            record.status = StepStatus::Running;
            record.attempts += 1;
            record.started_ms = now;
            record.retry_ms = 0;
            record.error.clear();
            match &step.kind {
                StepKind::Agent(prompt) => {
                    let prompt = format!("{}{}", wf::render(prompt, &context), wf::returns_instructions(&step.returns));
                    return self.start_agent_step(run, index, &def, &step, prompt);
                }
                StepKind::Run(command) => {
                    let command = wf::render(command, &context);
                    let attempt = record.attempts;
                    let step_id = record.id.clone();
                    self.put_wf_run(run);
                    return self.start_shell_step(id, step_id, attempt, command, &def, step.timeout);
                }
                StepKind::Ask { question, choices } => {
                    record.status = StepStatus::Waiting;
                    let question = Question {
                        step: record.id.clone(),
                        title: wf::render(question, &context),
                        choices: choices.iter().map(|c| wf::render(c, &context)).collect(),
                        asked_ms: now,
                    };
                    run.status = WorkflowStatus::Waiting(question);
                    return self.put_wf_run(run);
                }
                StepKind::Stop(message) => {
                    record.status = StepStatus::Done;
                    record.finished_ms = now;
                    run.status = WorkflowStatus::Stopped(wf::render(message, &context));
                    return self.finish_workflow(run);
                }
                StepKind::Workflow { name, input } => {
                    let input = wf::render(input, &context);
                    let input = match sonic_rs::from_str::<Value>(&input) {
                        Ok(v) if v.is_object() => input,
                        _ if input.trim().is_empty() => "{}".to_owned(),
                        _ => {
                            let message = format!("Its input for “{name}” isn't a JSON object.");
                            self.put_wf_run(run);
                            return self.fail_step(id, index, message);
                        }
                    };
                    let reason = format!("Step {} of {}", record.id, id);
                    match self.start_workflow(name, input, reason, Some(id), String::new(), false) {
                        Ok(child) => {
                            run.steps[index].child = Some(child);
                            self.put_wf_run(run);
                            self.advance_workflow(child);
                            // The child may have finished at once.
                            continue;
                        }
                        Err(message) => {
                            self.put_wf_run(run);
                            return self.fail_step(id, index, message);
                        }
                    }
                }
            }
        }
    }

    fn finish_workflow(&mut self, run: WorkflowRun) {
        let parent = run.parent;
        let child = run.clone();
        self.put_wf_run(run);
        if let Some(parent) = parent {
            self.child_finished(parent, &child);
        }
    }

    /// A step failed for good: the run pauses for you to resume it.
    fn fail_step(&mut self, id: WorkflowRunId, index: usize, message: String) {
        let Some(mut run) = self.wf_run(id) else { return };
        let Some(step) = run.steps.get_mut(index) else { return };
        step.status = StepStatus::Failed;
        step.error = message.clone();
        step.finished_ms = self.wf_now();
        let step_id = step.id.clone();
        run.status = WorkflowStatus::Paused(format!("Step “{step_id}” failed: {message}"));
        self.put_wf_run(run);
    }

    fn step_done(&mut self, id: WorkflowRunId, index: usize, output: String) {
        let Some(mut run) = self.wf_run(id) else { return };
        let now = self.wf_now();
        let Some(step) = run.steps.get_mut(index) else { return };
        step.status = StepStatus::Done;
        step.output = output;
        step.finished_ms = now;
        step.error.clear();
        self.put_wf_run(run);
        self.advance_workflow(id);
    }

    fn child_finished(&mut self, parent: WorkflowRunId, child: &WorkflowRun) {
        let Some(run) = self.wf_run(parent) else { return };
        if !run.status.is_open() {
            return;
        }
        let Some(index) = run.steps.iter().position(|s| s.child == Some(child.id) && s.status == StepStatus::Running) else { return };
        match &child.status {
            WorkflowStatus::Succeeded | WorkflowStatus::Stopped(_) => {
                let mut out = sonic_rs::Object::new();
                out.insert("status", child.status.label());
                if let WorkflowStatus::Stopped(message) = &child.status {
                    out.insert("message", message.as_str());
                }
                let last = child.steps.iter().rev().find(|s| s.status == StepStatus::Done && !s.output.is_empty());
                if let Some(v) = last.and_then(|s| sonic_rs::from_str::<Value>(&s.output).ok()) {
                    out.insert("output", v);
                }
                if run.status == WorkflowStatus::Running {
                    self.step_done(parent, index, sonic_rs::to_string(&out).unwrap_or_default());
                }
            }
            WorkflowStatus::Failed(why) | WorkflowStatus::Cancelled(why) => {
                self.fail_step(parent, index, format!("“{}” ended: {why}", child.workflow));
            }
            _ => {}
        }
    }

    // ── Agent steps ──────────────────────────────────────────────────────

    /// The project a workflow names (by path or name), and the folder its
    /// shell steps run in.
    fn workflow_place(&self, def: &Workflow) -> (Option<ProjectId>, PathBuf) {
        let wanted = def.project.trim();
        if wanted.is_empty() {
            return (None, self.workflows_dir());
        }
        let expanded = match wanted.strip_prefix("~/") {
            Some(rest) => dirs::home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(wanted)),
            None => PathBuf::from(wanted),
        };
        let project = self
            .store
            .projects()
            .iter()
            .find(|p| std::path::Path::new(&p.path) == expanded || p.name.eq_ignore_ascii_case(wanted));
        match project {
            Some(p) => (Some(p.id), PathBuf::from(&p.path)),
            None => (None, expanded),
        }
    }

    fn start_agent_step(&mut self, mut run: WorkflowRun, index: usize, def: &Workflow, step: &wf::Step, prompt: String) {
        let id = run.id;
        // A retry continues in the step's thread.
        if let Some(thread) = run.steps[index].thread.filter(|t| self.store.thread(*t).is_some()) {
            run.steps[index].turn = self.store.thread(thread).map(|t| t.turns).unwrap_or(0);
            self.put_wf_run(run);
            if let Err(message) = self.send(thread, prompt, Vec::new(), false) {
                self.fail_step(id, index, message);
            }
            return;
        }
        let (project, _) = self.workflow_place(def);
        let mut config = self.store.defaults().clone();
        config.access = match step.access.as_str() {
            "readonly" => Access::Readonly,
            "ask" => Access::Ask,
            "full" => Access::Full,
            _ => Access::AutoEdit,
        };
        let title = if step.title.is_empty() { format!("{} · {}", def.title, step.id) } else { step.title.clone() };
        let start = ThreadStart { project, config, worktree: project.is_some() && step.worktree, parent: None, title, prompt: Some(prompt) };
        match self.cli_command(Command::StartThread(start)) {
            Ok(Reply::Thread(thread)) => {
                // Kept out of the thread lists, like a side chat.
                self.update_thread(thread, |t| t.side = true);
                run.steps[index].thread = Some(thread);
                run.steps[index].turn = 0;
                self.put_wf_run(run);
            }
            Ok(_) => {
                self.put_wf_run(run);
                self.fail_step(id, index, "The agent's thread didn't start.".into());
            }
            Err(message) => {
                self.put_wf_run(run);
                self.fail_step(id, index, message);
            }
        }
    }

    /// Agent steps whose turn ended, failed or ran too long.
    fn watch_agent_steps(&mut self, now: u64) {
        let open: Vec<WorkflowRunId> = self.workflows.open.iter().copied().collect();
        for id in open {
            let Some(run) = self.wf_run(id) else { continue };
            if run.status != WorkflowStatus::Running {
                continue;
            }
            for (index, record) in run.steps.iter().enumerate() {
                if record.status == StepStatus::Waiting && record.retry_ms > 0 && record.retry_ms <= now {
                    let mut run = run.clone();
                    run.steps[index].status = StepStatus::Pending;
                    run.steps[index].retry_ms = 0;
                    self.put_wf_run(run);
                    self.advance_workflow(id);
                    break;
                }
                if record.status != StepStatus::Running || record.child.is_some() {
                    continue;
                }
                let Some(thread_id) = record.thread else { continue };
                let Ok(def) = self.run_def(&run) else { continue };
                let Some(step) = def.steps.iter().find(|s| s.id == record.id).cloned() else { continue };
                let Some(thread) = self.store.thread(thread_id).cloned() else {
                    self.fail_step(id, index, "Its thread was deleted.".into());
                    break;
                };
                if step.timeout > 0 && now >= record.started_ms + step.timeout as u64 * MINUTE_MS {
                    let _ = self.interrupt(thread_id);
                    self.fail_step(id, index, format!("It ran longer than {} min.", step.timeout));
                    break;
                }
                let checkpointing = self.runtimes.get(&thread_id).is_some_and(|r| r.checkpointing);
                if thread.status.is_busy() || thread.queued > 0 || checkpointing || thread.turns <= record.turn {
                    continue;
                }
                match &thread.status {
                    ThreadStatus::Failed { message } => self.fail_step(id, index, message.clone()),
                    ThreadStatus::RateLimited { .. } => self.fail_step(id, index, "The agent hit its usage limit.".into()),
                    _ => {
                        let text = self.last_agent_message(thread_id, record.turn);
                        match wf::agent_output(&text, &step.returns) {
                            Ok(output) => self.step_done(id, index, output),
                            Err(why) if record.attempts <= step.retries => {
                                let mut run = run.clone();
                                run.steps[index].attempts += 1;
                                run.steps[index].turn = thread.turns;
                                run.steps[index].error = why.clone();
                                self.put_wf_run(run);
                                let fix = format!("{why}{}", wf::returns_instructions(&step.returns));
                                if let Err(message) = self.send(thread_id, fix, Vec::new(), false) {
                                    self.fail_step(id, index, message);
                                }
                            }
                            Err(why) => self.fail_step(id, index, why),
                        }
                    }
                }
                break;
            }
        }
    }

    /// The agent's last message after turn `since`.
    fn last_agent_message(&mut self, thread: ThreadId, since: u32) -> String {
        let was_loaded = self.store.timeline(thread).is_some();
        let Ok(timeline) = self.store.load_timeline(thread) else { return String::new() };
        let text = timeline
            .items()
            .iter()
            .filter(|i| i.turn > since)
            .filter_map(|i| match &i.body {
                ItemBody::Assistant { text } if !text.trim().is_empty() => Some(text.clone()),
                _ => None,
            })
            .next_back()
            .unwrap_or_default();
        let busy = self.runtimes.get(&thread).is_some_and(|r| r.turn.is_some());
        if !was_loaded && !busy && !self.open.contains(&thread) {
            self.unload_timeline(thread);
        }
        text
    }

    // ── Shell steps ──────────────────────────────────────────────────────

    fn start_shell_step(&mut self, id: WorkflowRunId, step: String, attempt: u32, command: String, def: &Workflow, timeout: u32) {
        let (_, folder) = self.workflow_place(def);
        let folder = if folder.is_dir() { folder } else { self.workflows_dir() };
        let tx = self.internal_tx.clone();
        let limit = if timeout == 0 { Duration::from_secs(3600) } else { Duration::from_secs(timeout as u64 * 60) };
        tokio::spawn(async move {
            let (program, args) = shell_command(&command);
            let mut child = tokio::process::Command::new(program);
            child.args(args).current_dir(&folder).kill_on_drop(true).stdin(std::process::Stdio::null());
            let result = match tokio::time::timeout(limit, child.output()).await {
                Err(_) => Err(format!("“{command}” ran longer than {} min.", limit.as_secs() / 60)),
                Ok(Err(e)) => Err(format!("“{command}” didn't start: {e}")),
                Ok(Ok(out)) => Ok((
                    out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&out.stdout).into_owned(),
                    String::from_utf8_lossy(&out.stderr).into_owned(),
                )),
            };
            let _ = tx.send(Internal::Run(Box::new(move |o| o.shell_step_done(id, step, attempt, result))));
        });
    }

    fn shell_step_done(&mut self, id: WorkflowRunId, step: String, attempt: u32, result: Result<(i32, String, String), String>) {
        let Some(mut run) = self.wf_run(id) else { return };
        let Some(index) = run.steps.iter().position(|s| s.id == step) else { return };
        let record = &run.steps[index];
        if run.status != WorkflowStatus::Running || record.status != StepStatus::Running || record.attempts != attempt {
            return; // paused, cancelled or retried since
        }
        let tail = |text: &str| {
            let text = text.trim();
            let cut = text.len().saturating_sub(OUTPUT_CHARS);
            let cut = (cut..=text.len()).find(|i| text.is_char_boundary(*i)).unwrap_or(text.len());
            text[cut..].to_owned()
        };
        let failure = match &result {
            Ok((0, stdout, stderr)) => {
                let mut out = sonic_rs::Object::new();
                out.insert("stdout", tail(stdout).as_str());
                out.insert("stderr", tail(stderr).as_str());
                out.insert("code", 0);
                return self.step_done(id, index, sonic_rs::to_string(&out).unwrap_or_default());
            }
            Ok((code, stdout, stderr)) => {
                let last = if stderr.trim().is_empty() { stdout } else { stderr };
                let last: Vec<&str> = last.trim().lines().rev().take(3).collect();
                let last: Vec<&str> = last.into_iter().rev().collect();
                format!("Exit {code}. {}", last.join(" ")).trim().to_owned()
            }
            Err(message) => message.clone(),
        };
        let retries = self.run_def(&run).ok().and_then(|d| d.steps.iter().find(|s| s.id == step).map(|s| s.retries)).unwrap_or(0);
        if attempt <= retries {
            let wait = wf::RETRY_MINUTES[(attempt as usize - 1).min(wf::RETRY_MINUTES.len() - 1)];
            let record = &mut run.steps[index];
            record.status = StepStatus::Waiting;
            record.retry_ms = self.wf_now() + wait * MINUTE_MS;
            record.error = format!("{failure} Trying again in {wait} min.");
            self.put_wf_run(run);
        } else {
            self.fail_step(id, index, failure);
        }
    }

    // ── Triggers ─────────────────────────────────────────────────────────

    /// When each schedule trigger is next due, keeping times already known.
    fn arm_workflow_triggers(&mut self) {
        let now = self.wf_now();
        let mut due = HashMap::new();
        let mut seen_keys = HashSet::new();
        for (name, w) in &self.workflows.parsed {
            for (index, trigger) in w.triggers.iter().enumerate() {
                let key = trigger_key(name, index, trigger);
                seen_keys.insert(key.clone());
                let reason = trigger.describe();
                let last = self
                    .store
                    .workflow_runs()
                    .iter()
                    .filter(|r| r.workflow == *name && r.reason == reason)
                    .map(|r| r.created_ms)
                    .max();
                let next = match (trigger, self.workflows.due.get(&key)) {
                    (WorkflowTrigger::Every(_) | WorkflowTrigger::Daily(..), Some(known)) => *known,
                    (WorkflowTrigger::Every(minutes), None) => match last {
                        Some(last) => last + *minutes as u64 * MINUTE_MS,
                        None => now + *minutes as u64 * MINUTE_MS,
                    },
                    (WorkflowTrigger::Daily(h, m), None) => {
                        let Some(schedule) = daily(*h, *m) else { continue };
                        match schedule.next_after(now.saturating_sub(DAILY_GRACE_MS)) {
                            Some(at) if at <= now && last.is_some_and(|l| l >= at) => schedule.next_after(now).unwrap_or(0),
                            Some(at) => at,
                            None => 0,
                        }
                    }
                    _ => continue,
                };
                due.insert(key, next);
            }
        }
        self.workflows.due = due;
        self.workflows.seen.retain(|k, _| seen_keys.contains(k));
    }

    pub(crate) fn workflows_tick(&mut self) {
        if self.workflows.parsed.is_empty() && self.workflows.open.is_empty() {
            return;
        }
        let now = self.wf_now();
        let fired: Vec<String> = self.workflows.due.iter().filter(|(_, t)| **t > 0 && **t <= now).map(|(k, _)| k.clone()).collect();
        for key in fired {
            let mut parts = key.splitn(3, '#');
            let (Some(name), Some(index)) = (parts.next().map(str::to_owned), parts.next().and_then(|i| i.parse::<usize>().ok())) else {
                continue;
            };
            let Some(trigger) = self.workflows.parsed.get(&name).and_then(|w| w.triggers.get(index)).cloned() else { continue };
            let next = match trigger {
                WorkflowTrigger::Every(minutes) => now + minutes as u64 * MINUTE_MS,
                WorkflowTrigger::Daily(h, m) => daily(h, m).and_then(|s| s.next_after(now)).unwrap_or(0),
                _ => 0,
            };
            self.workflows.due.insert(key, next);
            if let Err(e) = self.start_workflow(&name, "{}".into(), trigger.describe(), None, String::new(), true) {
                log::warn!("workflow {name}: {e}");
            }
        }
        if !self.workflows.open.is_empty() {
            self.watch_agent_steps(now);
        }
        self.sweep_workflow_forges(now);
    }

    fn sweep_workflow_forges(&mut self, now: u64) {
        let mut plans: HashMap<PathBuf, (bool, bool)> = HashMap::new();
        for w in self.workflows.parsed.values() {
            for trigger in &w.triggers {
                let (issues, prs) = match trigger {
                    WorkflowTrigger::NewIssue => (true, false),
                    WorkflowTrigger::NewPr => (false, true),
                    _ => continue,
                };
                let (_, path) = self.workflow_place(w);
                let plan = plans.entry(path).or_default();
                plan.0 |= issues;
                plan.1 |= prs;
            }
        }
        for (path, (issues, prs)) in plans {
            let due = self.workflows.swept.get(&path).is_none_or(|t| now >= t + SWEEP_EVERY_MS);
            if !due || self.workflows.sweeping.contains(&path) || !path.is_dir() {
                continue;
            }
            self.workflows.swept.insert(path.clone(), now);
            self.workflows.sweeping.insert(path.clone());
            let plan = SweepPlan { open: prs, new_issues: issues, ..Default::default() };
            let (service, config, git, tx) =
                (self.forge.service.clone(), self.forge_config(), self.git.clone(), self.internal_tx.clone());
            tokio::spawn(async move {
                let observed = sweep(&service, &config, &git, &path, plan).await;
                let _ = tx.send(Internal::Run(Box::new(move |o| {
                    o.workflows.sweeping.remove(&path);
                    o.workflows_observed(path, observed);
                })));
            });
        }
    }

    /// Starts runs for issues and pull requests opened since the first look.
    pub(crate) fn workflows_observed(&mut self, path: PathBuf, observed: Observed) {
        let mut starts: Vec<(String, String, String)> = Vec::new();
        let workflows: Vec<Workflow> = self.workflows.parsed.values().cloned().collect();
        for w in workflows {
            if self.workflow_place(&w).1 != path {
                continue;
            }
            for (index, trigger) in w.triggers.iter().enumerate() {
                let items: Vec<Found> = match trigger {
                    WorkflowTrigger::NewIssue => match &observed.new_issues {
                        Some(list) => list.iter().map(|i| (i.key.clone(), format!("New issue {}", i.key), issue_input(i))).collect(),
                        None => continue,
                    },
                    WorkflowTrigger::NewPr => match &observed.open {
                        Some(list) => list
                            .iter()
                            .filter(|p| p.state.is_open())
                            .map(|p| (format!("#{}", p.number), format!("New pull request #{}", p.number), pr_input(p)))
                            .collect(),
                        None => continue,
                    },
                    _ => continue,
                };
                let key = trigger_key(&w.name, index, trigger);
                let first = !self.workflows.seen.contains_key(&key);
                let seen = self.workflows.seen.entry(key).or_default();
                for (item, reason, vars) in items {
                    if seen.insert(item) && !first {
                        let mut input = sonic_rs::Object::new();
                        for (k, v) in &vars {
                            input.insert(k, v.as_str());
                        }
                        starts.push((w.name.clone(), sonic_rs::to_string(&input).unwrap_or_default(), reason));
                    }
                }
            }
        }
        for (name, input, reason) in starts {
            if let Err(e) = self.start_workflow(&name, input, reason, None, String::new(), true) {
                log::warn!("workflow {name}: {e}");
            }
        }
    }

    /// A request to a workflow's webhook (`/hooks/w/<token>`): its JSON body
    /// is the run's input.
    pub(crate) fn workflow_hook(&mut self, token: &str, request: WebhookRequest) -> Answer {
        let Some(name) = self.workflows.defs.iter().find(|d| !d.hook.is_empty() && d.hook == token).map(|d| d.name.clone()) else {
            return Answer::json(404, "not_found", "No hook has this address.");
        };
        let now = self.wf_now();
        while self.workflows.hook_times.front().is_some_and(|t| now.saturating_sub(*t) >= MINUTE_MS) {
            self.workflows.hook_times.pop_front();
        }
        if self.workflows.hook_times.len() >= HOOKS_PER_MINUTE {
            return Answer::json(429, "rate_limited", "More than 60 runs a minute: try again shortly.");
        }
        let input = match sonic_rs::from_slice::<Value>(&request.body) {
            Ok(v) if v.is_object() => String::from_utf8_lossy(&request.body).into_owned(),
            _ => {
                let mut o = sonic_rs::Object::new();
                o.insert("body", String::from_utf8_lossy(&request.body).as_ref());
                sonic_rs::to_string(&o).unwrap_or_default()
            }
        };
        let delivery = ["x-github-delivery", "x-gitlab-event-uuid", "x-delivery-id", "idempotency-key"]
            .iter()
            .find_map(|h| request.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(h)).map(|(_, v)| v.trim().to_owned()))
            .filter(|v| !v.is_empty());
        let key = delivery.map(|d| format!("hook:{d}")).unwrap_or_default();
        if !key.is_empty() && self.store.workflow_runs().iter().any(|r| r.workflow == name && r.key == key) {
            return Answer::json(200, "duplicate", "Already received: ignored.");
        }
        self.workflows.hook_times.push_back(now);
        match self.start_workflow(&name, input, "Webhook".into(), None, key, true) {
            Ok(id) => Answer::json(202, "started", &id.to_string()),
            Err(message) => Answer::json(409, "refused", &message),
        }
    }
}

/// An issue or pull request a look found: its key, the run's reason and
/// its input fields.
type Found = (String, String, Vec<(String, String)>);

fn daily(hour: u32, minute: u32) -> Option<Schedule> {
    Schedule::of(&Trigger::Rule { rule: format!("FREQ=DAILY;BYHOUR={hour};BYMINUTE={minute}"), tz: String::new() }).ok().flatten()
}

fn issue_input(issue: &Issue) -> Vec<(String, String)> {
    let mut vars = issue_vars(issue);
    vars.push(("key".into(), issue.key.clone()));
    vars.push(("title".into(), issue.title.clone()));
    vars.push(("url".into(), issue.url.clone()));
    vars
}

fn pr_input(pr: &PullRequest) -> Vec<(String, String)> {
    let mut vars = pr_vars(pr);
    vars.push(("title".into(), pr.title.clone()));
    vars.push(("url".into(), pr.url.clone()));
    vars
}
