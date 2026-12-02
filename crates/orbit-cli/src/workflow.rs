//! `orbit workflow …`: durable multi-step runs ([`WorkflowCommand`]).

use std::fmt::Write as _;
use std::time::Duration;

use orbit_net::state::ClientState;
use orbit_proto::*;
use serde_json::{Map, Value, json};

use crate::conn::Conn;
use crate::error::CliError;
use crate::exec::{Ctx, Outcome, duration};
use crate::render::ago_or_in;
use crate::spec::exit;

fn s<'a>(args: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Value::as_str).filter(|v| !v.is_empty())
}

fn flag(args: &Map<String, Value>, name: &str) -> bool {
    args.get(name).and_then(Value::as_bool).unwrap_or(false)
}

fn int(args: &Map<String, Value>, name: &str) -> Option<u64> {
    args.get(name).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
}

fn unexpected() -> CliError {
    CliError::engine("Unexpected reply.")
}

async fn call(conn: &Conn, command: WorkflowCommand) -> Result<Reply, CliError> {
    conn.call(Command::Workflow(command)).await
}

/// A run by id (`wfr_…`, or the end of one).
pub fn run_id(state: &ClientState, selector: &str) -> Result<WorkflowRunId, CliError> {
    let sel = selector.trim();
    if let Ok(id) = sel.parse::<WorkflowRunId>()
        && state.workflow_run(id).is_some()
    {
        return Ok(id);
    }
    let hex = sel.trim_start_matches("wfr_");
    let matches: Vec<WorkflowRunId> =
        state.workflow_runs.iter().filter(|r| !hex.is_empty() && r.id.to_string().ends_with(hex)).map(|r| r.id).collect();
    match matches.as_slice() {
        [one] => Ok(*one),
        [] => Err(CliError::not_found(format!("No workflow run matches “{sel}”.")).hint("See them with `orbit workflow runs`.")),
        _ => Err(CliError::usage(format!("“{sel}” matches {} runs: give more of its id.", matches.len()))),
    }
}

fn status_json(status: &WorkflowStatus) -> (&'static str, Option<String>) {
    let detail = match status {
        WorkflowStatus::Waiting(q) => Some(q.title.clone()),
        WorkflowStatus::Paused(why) | WorkflowStatus::Failed(why) | WorkflowStatus::Cancelled(why) | WorkflowStatus::Stopped(why) => {
            Some(why.clone())
        }
        _ => None,
    };
    (status.label(), detail)
}

fn step_word(status: StepStatus) -> &'static str {
    match status {
        StepStatus::Pending => "pending",
        StepStatus::Running => "running",
        StepStatus::Waiting => "waiting",
        StepStatus::Done => "done",
        StepStatus::Skipped => "skipped",
        StepStatus::Failed => "failed",
    }
}

pub fn run_json(run: &WorkflowRun) -> Value {
    let (status, detail) = status_json(&run.status);
    let question = match &run.status {
        WorkflowStatus::Waiting(q) => json!({"step": q.step, "title": q.title, "choices": q.choices}),
        _ => Value::Null,
    };
    json!({
        "id": run.id.to_string(),
        "workflow": run.workflow,
        "title": run.title,
        "status": status,
        "detail": detail,
        "question": question,
        "reason": run.reason,
        "parent": run.parent.map(|p| p.to_string()),
        "key": (!run.key.is_empty()).then_some(&run.key),
        "input": serde_json::from_str::<Value>(&run.input).unwrap_or(Value::Null),
        "created_ms": run.created_ms,
        "finished_ms": run.finished_ms,
        "steps": run.steps.iter().map(|s| json!({
            "id": s.id,
            "status": step_word(s.status),
            "thread": s.thread.map(|t| t.to_string()),
            "child": s.child.map(|c| c.to_string()),
            "attempts": s.attempts,
            "output": serde_json::from_str::<Value>(&s.output).unwrap_or(Value::Null),
            "error": (!s.error.is_empty()).then_some(&s.error),
            "retry_ms": (s.retry_ms > 0).then_some(s.retry_ms),
        })).collect::<Vec<_>>(),
    })
}

/// `--input`: a JSON object, or `name=value` pairs separated by commas.
fn input_json(text: &str) -> Result<String, CliError> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('{') {
        return Ok(text.to_owned());
    }
    let mut object = Map::new();
    for pair in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').ok_or_else(|| CliError::usage(format!("“{pair}” isn't name=value.")))?;
        object.insert(k.trim().to_owned(), Value::String(v.trim().to_owned()));
    }
    Ok(Value::Object(object).to_string())
}

fn def_json(d: &WorkflowDef) -> Value {
    json!({
        "name": d.name,
        "title": d.title,
        "description": d.description,
        "path": d.path,
        "error": (!d.error.is_empty()).then_some(&d.error),
        "triggers": d.triggers,
        "steps": d.steps,
        "hook": (!d.hook.is_empty()).then(|| hook_url(&d.hook)),
    })
}

fn hook_url(token: &str) -> String {
    let addr = std::env::var("ORBIT_WEBHOOK_ADDR").unwrap_or_else(|_| format!("127.0.0.1:{}", orbit_proto::WEBHOOK_PORT));
    format!("http://{addr}/hooks/w/{token}")
}

fn run_line(run: &WorkflowRun) -> String {
    let (status, detail) = status_json(&run.status);
    let mut line = format!("{}  {:<10} {:<16} {}", run.id, status, run.workflow, ago_or_in(run.created_ms));
    if let Some(detail) = detail {
        let _ = write!(line, "  {}", crate::json::one_line(&detail, 70));
    }
    line
}

fn run_text(run: &WorkflowRun) -> String {
    let mut out = format!("{}  {} ({})\n", run.id, run.title, run.workflow);
    let (status, detail) = status_json(&run.status);
    let _ = writeln!(out, "  {status}{}  · started by {}", detail.map(|d| format!(": {d}")).unwrap_or_default(), run.reason);
    if let WorkflowStatus::Waiting(q) = &run.status
        && !q.choices.is_empty()
    {
        let _ = writeln!(out, "  Answer with one of: {}  (`orbit workflow answer {} <answer>`)", q.choices.join(", "), run.id);
    }
    for step in &run.steps {
        let mark = match step.status {
            StepStatus::Done => "✓",
            StepStatus::Skipped => "–",
            StepStatus::Failed => "✗",
            StepStatus::Running => "…",
            StepStatus::Waiting => "?",
            StepStatus::Pending => " ",
        };
        let _ = write!(out, "  {mark} {}", step.id);
        if let Some(thread) = step.thread {
            let _ = write!(out, "  thread {thread}");
        }
        if let Some(child) = step.child {
            let _ = write!(out, "  run {child}");
        }
        if !step.error.is_empty() {
            let _ = write!(out, "  {}", crate::json::one_line(&step.error, 80));
        }
        out.push('\n');
    }
    out.trim_end().to_owned()
}

async fn wait_for(conn: &Conn, id: WorkflowRunId, timeout: Option<Duration>) -> Result<Outcome, CliError> {
    let mut changes = conn.changes();
    let deadline = timeout.map(|t| tokio::time::Instant::now() + t);
    loop {
        let found = conn.state().workflow_run(id).cloned().filter(|r| !matches!(r.status, WorkflowStatus::Running));
        if let Some(run) = found {
            let mut outcome = Outcome::ok(run_json(&run), run_text(&run));
            if matches!(run.status, WorkflowStatus::Failed(_) | WorkflowStatus::Cancelled(_) | WorkflowStatus::Paused(_)) {
                outcome.exit = exit::FAILED;
            }
            return Ok(outcome);
        }
        let wait = changes.changed();
        match deadline {
            Some(at) => {
                if tokio::time::timeout_at(at, wait).await.is_err() {
                    return Err(CliError::new(exit::TIMEOUT, format!("{id} is still running.")));
                }
            }
            None => {
                let _ = wait.await;
            }
        }
    }
}

/// Waits briefly for a record the engine just logged.
async fn settle(conn: &Conn, id: WorkflowRunId) -> Option<WorkflowRun> {
    let mut changes = conn.changes();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(run) = conn.state().workflow_run(id).cloned() {
            return Some(run);
        }
        if tokio::time::timeout_at(deadline, changes.changed()).await.is_err() {
            return None;
        }
    }
}

pub async fn run(_ctx: &Ctx, conn: &Conn, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    let pick = |args: &Map<String, Value>| run_id(&conn.state(), s(args, "run").unwrap_or_default());
    match path {
        ["workflow", "list"] => {
            let defs = conn.state().workflows.clone();
            let human = if defs.is_empty() {
                "No workflows yet. Put a .toml file in Orbit's workflows folder: see `orbit help workflow start`.".to_owned()
            } else {
                defs.iter()
                    .map(|d| {
                        let what = if d.error.is_empty() { d.triggers.join(", ") } else { format!("doesn't load: {}", d.error) };
                        format!("{:<20} {:<28} {what}", d.name, crate::json::one_line(&d.title, 28))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(Outcome::ok(json!(defs.iter().map(def_json).collect::<Vec<_>>()), human))
        }
        ["workflow", "start"] => {
            let workflow = s(args, "workflow").unwrap_or_default().to_owned();
            let input = input_json(s(args, "input").unwrap_or_default())?;
            let key = s(args, "key").unwrap_or_default().to_owned();
            let Reply::Workflow(WorkflowReply::Started(id)) = call(conn, WorkflowCommand::Start { workflow, input, key }).await? else {
                return Err(unexpected());
            };
            if flag(args, "wait") {
                let timeout = duration(s(args, "timeout").unwrap_or("10m"))?;
                return wait_for(conn, id, timeout).await;
            }
            let value = settle(conn, id).await.map(|r| run_json(&r)).unwrap_or_else(|| json!({"id": id.to_string()}));
            Ok(Outcome::ok(value, format!("Started {id}. Follow it with `orbit workflow show {id}`.")))
        }
        ["workflow", "runs"] => {
            let state = conn.state();
            let workflow = s(args, "workflow");
            let status = s(args, "status");
            let limit = int(args, "limit").unwrap_or(20) as usize;
            let runs: Vec<&WorkflowRun> = state
                .workflow_runs
                .iter()
                .filter(|r| workflow.is_none_or(|w| r.workflow == w))
                .filter(|r| match status {
                    Some("needs-you") => r.status.needs_you(),
                    Some("open") => r.status.is_open(),
                    Some(word) => r.status.label() == word,
                    None => true,
                })
                .take(if limit == 0 { usize::MAX } else { limit })
                .collect();
            let human = if runs.is_empty() { "No runs.".to_owned() } else { runs.iter().map(|r| run_line(r)).collect::<Vec<_>>().join("\n") };
            Ok(Outcome::ok(json!(runs.iter().map(|r| run_json(r)).collect::<Vec<_>>()), human))
        }
        ["workflow", "questions"] => {
            let state = conn.state();
            let open: Vec<&WorkflowRun> = state.workflow_runs.iter().filter(|r| matches!(r.status, WorkflowStatus::Waiting(_))).collect();
            let human = if open.is_empty() {
                "No questions.".to_owned()
            } else {
                open.iter()
                    .map(|r| {
                        let WorkflowStatus::Waiting(q) = &r.status else { return String::new() };
                        let choices = if q.choices.is_empty() { String::new() } else { format!("  [{}]", q.choices.join(" / ")) };
                        format!("{}  {}: {}{choices}", r.id, r.workflow, q.title)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(Outcome::ok(json!(open.iter().map(|r| run_json(r)).collect::<Vec<_>>()), human))
        }
        ["workflow", "show"] => {
            let id = pick(args)?;
            let run = conn.state().workflow_run(id).cloned().ok_or_else(|| CliError::not_found("That run is gone."))?;
            Ok(Outcome::ok(run_json(&run), run_text(&run)))
        }
        ["workflow", "answer"] => {
            let id = pick(args)?;
            let answer = s(args, "answer").unwrap_or_default().to_owned();
            call(conn, WorkflowCommand::Answer { run: id, answer }).await?;
            Ok(Outcome::ok(json!({"id": id.to_string(), "answered": true}), format!("Answered {id}.")))
        }
        ["workflow", "withdraw"] => {
            let id = pick(args)?;
            call(conn, WorkflowCommand::Withdraw { run: id }).await?;
            Ok(Outcome::ok(json!({"id": id.to_string(), "withdrawn": true}), format!("Withdrew {id}'s question.")))
        }
        ["workflow", "pause"] | ["workflow", "resume"] => {
            let id = pick(args)?;
            let command = if path[1] == "pause" { WorkflowCommand::Pause { run: id } } else { WorkflowCommand::Resume { run: id } };
            call(conn, command).await?;
            let verb = if path[1] == "pause" { "Paused" } else { "Resumed" };
            Ok(Outcome::ok(json!({"id": id.to_string(), "status": path[1]}), format!("{verb} {id}.")))
        }
        ["workflow", "cancel"] => {
            let id = pick(args)?;
            let reason = s(args, "reason").unwrap_or_default().to_owned();
            call(conn, WorkflowCommand::Cancel { run: id, reason }).await?;
            Ok(Outcome::ok(json!({"id": id.to_string(), "cancelled": true}), format!("Cancelled {id} and the runs under it.")))
        }
        ["workflow", "hooks"] => {
            let defs: Vec<WorkflowDef> = conn.state().workflows.iter().filter(|d| !d.hook.is_empty()).cloned().collect();
            let value: Vec<Value> = defs.iter().map(|d| json!({"workflow": d.name, "url": hook_url(&d.hook)})).collect();
            let human = if defs.is_empty() {
                "No workflow has a webhook trigger.".to_owned()
            } else {
                defs.iter().map(|d| format!("{:<20} {}", d.name, hook_url(&d.hook))).collect::<Vec<_>>().join("\n")
            };
            Ok(Outcome::ok(json!(value), human))
        }
        _ => Err(CliError::usage("Unknown workflow command.")),
    }
}
