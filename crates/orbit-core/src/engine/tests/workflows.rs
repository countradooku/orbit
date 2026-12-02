//! Workflows against the fake agent, with the clock in the test's hands:
//! typed agent returns, questions, conditions, shell retries, child runs,
//! cancelling, restarts, triggers and webhooks.

use std::time::Duration;

use crossfire::{AsyncRx, mpsc};
use orbit_proto::*;

use super::fake_launcher;
use crate::engine::automations::Observed;
use crate::engine::{Internal, Orchestrator};
use crate::provider::AgentEvent;
use crate::store::Store;

const MIN: u64 = 60_000;
/// 2026-11-25 00:00 UTC.
const T0: u64 = 1_795_564_800_000;

struct Rig {
    o: Orchestrator,
    agent_rx: AsyncRx<mpsc::List<(ThreadId, AgentEvent)>>,
    internal_rx: AsyncRx<mpsc::List<Internal>>,
    dir: std::path::PathBuf,
    _keep: Option<tempfile::TempDir>,
}

impl Rig {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let flows = dir.path().join("flows");
        std::fs::create_dir_all(&flows).unwrap();
        for (name, text) in files {
            std::fs::write(flows.join(format!("{name}.toml")), text).unwrap();
        }
        let mut rig = Self::open(dir.path().to_owned(), T0);
        rig._keep = Some(dir);
        rig
    }

    fn open(dir: std::path::PathBuf, now: u64) -> Self {
        let store = Store::open(dir.join("data")).unwrap();
        let (agent_tx, agent_rx) = mpsc::unbounded_async();
        let (internal_tx, internal_rx) = mpsc::unbounded_async();
        let (term_tx, _term_rx) = mpsc::bounded_blocking_async(crate::terminal::OUTPUT_CAPACITY);
        let (exit_tx, _exit_rx) = mpsc::unbounded_async();
        let mut o = Orchestrator::new(store, agent_tx, internal_tx, fake_launcher(), term_tx, exit_tx);
        o.automations.clock = Some(now);
        o.automations.no_listener = true;
        o.workflows.dir = Some(dir.join("flows"));
        o.workflows.no_watch = true;
        o.recover();
        Self { o, agent_rx, internal_rx, dir, _keep: None }
    }

    fn restart(self, now: u64) -> Self {
        let Rig { mut o, dir, _keep, .. } = self;
        o.shutdown();
        drop(o);
        let mut rig = Self::open(dir, now);
        rig._keep = _keep;
        rig
    }

    async fn pump(&mut self) {
        for _ in 0..30 {
            tokio::task::yield_now().await;
            while let Ok((thread, event)) = self.agent_rx.try_recv() {
                self.o.handle_agent(thread, event);
            }
            while let Ok(msg) = self.internal_rx.try_recv() {
                self.o.handle_internal(msg);
            }
        }
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !done(self) {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}: {:#?}", self.o.store.workflow_runs().newest());
            self.pump().await;
            self.o.tick();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    async fn at(&mut self, now: u64) {
        self.o.automations.clock = Some(now);
        self.o.tick();
        self.pump().await;
    }

    fn call(&mut self, command: WorkflowCommand) -> CommandResult {
        self.o.handle_command(Command::Workflow(command))
    }

    fn start(&mut self, workflow: &str, input: &str) -> WorkflowRunId {
        match self.call(WorkflowCommand::Start { workflow: workflow.into(), input: input.into(), key: String::new() }) {
            Ok(Reply::Workflow(WorkflowReply::Started(id))) => id,
            other => panic!("{other:?}"),
        }
    }

    fn run(&self, id: WorkflowRunId) -> WorkflowRun {
        self.o.store.workflow_runs().get(id).cloned().unwrap()
    }

    fn output(&self, id: WorkflowRunId, step: &str) -> sonic_rs::Value {
        sonic_rs::from_str(&self.run(id).step(step).unwrap().output).unwrap()
    }
}

type CommandResult = Result<Reply, String>;

fn run(test: impl AsyncFnOnce()) {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(test());
}

fn status(r: &Rig, id: WorkflowRunId) -> WorkflowStatus {
    r.run(id).status
}

const RELEASE: &str = r#"
title = "Release"
input = { version = "string" }

[[step]]
id = "notes"
agent = '''Notes for {{input.version}}. ```json
{"summary": "3 fixes", "risky": false}
```'''
returns = { summary = "string", risky = "bool" }

[[step]]
id = "ship"
ask = "Ship {{input.version}}? {{steps.notes.summary}}"
choices = ["Ship", "Hold"]

[[step]]
id = "held"
when = "{{steps.ship.answer}} != Ship"
stop = "Held back {{input.version}}."

[[step]]
id = "tag"
run = "echo tagged-{{input.version}}"
"#;

#[test]
fn a_run_goes_through_an_agent_a_question_and_a_command() {
    use sonic_rs::JsonValueTrait;
    run(async || {
        let mut r = Rig::new(&[("release", RELEASE)]);
        match r.call(WorkflowCommand::List) {
            Ok(Reply::Workflow(WorkflowReply::Defs(defs))) => {
                assert_eq!(defs.len(), 1);
                assert_eq!(defs[0].title, "Release");
                assert_eq!(defs[0].steps, vec!["notes", "ship", "held", "tag"]);
            }
            other => panic!("{other:?}"),
        }
        assert!(r.call(WorkflowCommand::Start { workflow: "release".into(), input: "{}".into(), key: String::new() })
            .unwrap_err()
            .contains("version"));
        let id = r.start("release", r#"{"version":"1.2"}"#);
        r.until("the question", |r| matches!(status(r, id), WorkflowStatus::Waiting(_))).await;
        let WorkflowStatus::Waiting(question) = status(&r, id) else { unreachable!() };
        assert_eq!(question.title, "Ship 1.2? 3 fixes");
        assert_eq!(question.choices, vec!["Ship", "Hold"]);
        let notes = r.output(id, "notes");
        assert_eq!(notes.get("risky").and_then(|v| v.as_bool()), Some(false));
        // The agent's thread is kept out of the lists.
        let thread = r.run(id).step("notes").unwrap().thread.unwrap();
        assert!(r.o.store.thread(thread).unwrap().side);
        // A wrong answer is refused; the right one, in any case, moves on.
        assert!(r.call(WorkflowCommand::Answer { run: id, answer: "Maybe".into() }).unwrap_err().contains("Ship, Hold"));
        r.call(WorkflowCommand::Answer { run: id, answer: "ship".into() }).unwrap();
        r.until("the end", |r| !status(r, id).is_open()).await;
        assert_eq!(status(&r, id), WorkflowStatus::Succeeded);
        let steps = r.run(id).steps;
        assert_eq!(steps[2].status, StepStatus::Skipped);
        let tag = r.output(id, "tag");
        assert!(tag.get("stdout").and_then(|v| v.as_str()).unwrap().contains("tagged-1.2"), "{tag:?}");
        // "Hold" stops the run early with its message.
        let held = r.start("release", r#"{"version":"1.3"}"#);
        r.until("the second question", |r| matches!(status(r, held), WorkflowStatus::Waiting(_))).await;
        r.call(WorkflowCommand::Answer { run: held, answer: "Hold".into() }).unwrap();
        assert_eq!(status(&r, held), WorkflowStatus::Stopped("Held back 1.3.".into()));
        // Runs, newest first.
        match r.call(WorkflowCommand::Runs { workflow: "release".into(), limit: 0 }) {
            Ok(Reply::Workflow(WorkflowReply::Runs(runs))) => assert_eq!(runs.iter().map(|x| x.id).collect::<Vec<_>>(), vec![held, id]),
            other => panic!("{other:?}"),
        }
    });
}

#[test]
fn a_restart_resumes_where_the_run_stopped_and_edits_reach_new_runs() {
    run(async || {
        let mut r = Rig::new(&[("release", RELEASE)]);
        let id = r.start("release", r#"{"version":"2.0"}"#);
        r.until("the question", |r| matches!(status(r, id), WorkflowStatus::Waiting(_))).await;
        // Edited while the run waits: the run keeps its own definition.
        let edited = RELEASE.replace("echo tagged-", "echo new-");
        match r.call(WorkflowCommand::Save { name: "release".into(), source: edited }) {
            Ok(Reply::Workflow(WorkflowReply::Defs(defs))) => assert!(defs[0].source.contains("new-")),
            other => panic!("{other:?}"),
        }
        let mut r = r.restart(T0 + MIN);
        assert!(matches!(status(&r, id), WorkflowStatus::Waiting(_)), "still waiting after the restart");
        r.call(WorkflowCommand::Answer { run: id, answer: "Ship".into() }).unwrap();
        r.until("the end", |r| !status(r, id).is_open()).await;
        let tag = r.run(id).step("tag").unwrap().output.clone();
        assert!(tag.contains("tagged-2.0"), "{tag}");
        // A broken edit is refused; deleting removes the file but not runs.
        assert!(r.call(WorkflowCommand::Save { name: "release".into(), source: "nope = 1".into() }).is_err());
        r.call(WorkflowCommand::Delete { name: "release".into() }).unwrap();
        assert!(r.o.snapshot().workflows.is_empty());
        assert!(r.o.snapshot().workflow_runs.iter().any(|x| x.id == id));
    });
}

#[test]
fn an_agent_step_cut_off_by_a_restart_runs_again() {
    run(async || {
        let flow = "[[step]]\nid = \"work\"\nagent = \"slow\"\n";
        let mut r = Rig::new(&[("slowpoke", flow)]);
        let id = r.start("slowpoke", "");
        r.until("the agent to start", |r| r.run(id).step("work").unwrap().thread.is_some()).await;
        let thread = r.run(id).step("work").unwrap().thread.unwrap();
        let mut r = r.restart(T0 + MIN);
        r.pump().await;
        let step = r.run(id).step("work").unwrap().clone();
        assert_eq!(step.status, StepStatus::Running);
        assert_eq!(step.thread, Some(thread), "the same thread");
        assert_eq!(step.attempts, 1, "a cut-off turn isn't a retry");
        // Pausing stops the turn; cancelling ends the run.
        r.call(WorkflowCommand::Pause { run: id }).unwrap();
        assert!(matches!(status(&r, id), WorkflowStatus::Paused(_)));
        r.call(WorkflowCommand::Cancel { run: id, reason: String::new() }).unwrap();
        assert_eq!(status(&r, id), WorkflowStatus::Cancelled("Cancelled by you.".into()));
        assert!(r.call(WorkflowCommand::Resume { run: id }).is_err());
    });
}

#[test]
fn a_malformed_return_is_corrected_then_pauses_the_run() {
    run(async || {
        let flow = "[[step]]\nid = \"classify\"\nagent = \"classify it\"\nreturns = { label = \"string\" }\nretries = 1\n";
        let mut r = Rig::new(&[("classify", flow)]);
        let id = r.start("classify", "");
        r.until("the pause", |r| matches!(status(r, id), WorkflowStatus::Paused(_))).await;
        let step = r.run(id).step("classify").unwrap().clone();
        assert_eq!(step.attempts, 2, "asked once to correct it");
        assert!(step.error.contains("JSON"), "{}", step.error);
        let WorkflowStatus::Paused(why) = status(&r, id) else { unreachable!() };
        assert!(why.starts_with("Step “classify” failed"), "{why}");
    });
}

#[test]
fn a_failing_command_retries_later_and_resume_retries_now() {
    run(async || {
        let flow = "[[step]]\nid = \"build\"\nrun = \"exit 3\"\nretries = 1\n";
        let mut r = Rig::new(&[("build", flow)]);
        let id = r.start("build", "");
        r.until("the retry wait", |r| r.run(id).step("build").unwrap().status == StepStatus::Waiting).await;
        let step = r.run(id).step("build").unwrap().clone();
        assert_eq!(step.retry_ms, T0 + 5 * MIN);
        assert!(step.error.starts_with("Exit 3."), "{}", step.error);
        r.at(T0 + 5 * MIN).await;
        r.until("the second failure", |r| matches!(status(r, id), WorkflowStatus::Paused(_))).await;
        assert_eq!(r.run(id).step("build").unwrap().attempts, 2);
        r.call(WorkflowCommand::Resume { run: id }).unwrap();
        r.until("the retry after resuming", |r| r.run(id).step("build").unwrap().status == StepStatus::Waiting).await;
        assert_eq!(r.run(id).step("build").unwrap().attempts, 1, "resuming starts the count again");
    });
}

#[test]
fn child_runs_return_their_output_and_cancelling_cascades() {
    use sonic_rs::JsonValueTrait;
    run(async || {
        let child = "input = { who = \"string\" }\n[[step]]\nid = \"greet\"\nrun = \"echo hi-{{input.who}}\"\n";
        let waits = "[[step]]\nid = \"ask\"\nask = \"Go?\"\n";
        let parent = "[[step]]\nid = \"sub\"\nworkflow = \"child\"\ninput = '{\"who\": \"{{run.workflow}}\"}'\n\n[[step]]\nid = \"after\"\nrun = \"echo {{steps.sub.status}}\"\n";
        let nested = "[[step]]\nid = \"sub\"\nworkflow = \"waits\"\n";
        let mut r = Rig::new(&[("child", child), ("parent", parent), ("waits", waits), ("nested", nested)]);
        let id = r.start("parent", "");
        r.until("the parent", |r| !status(r, id).is_open()).await;
        assert_eq!(status(&r, id), WorkflowStatus::Succeeded);
        let sub = r.output(id, "sub");
        let stdout = sub.get("output").and_then(|o| o.get("stdout")).and_then(|v| v.as_str()).unwrap().to_owned();
        assert_eq!(stdout, "hi-parent");
        let child_id = r.run(id).step("sub").unwrap().child.unwrap();
        assert_eq!(r.run(child_id).parent, Some(id));
        // Cancelling a parent cancels the child it waits on.
        let top = r.start("nested", "");
        r.pump().await;
        let below = r.run(top).step("sub").unwrap().child.unwrap();
        assert!(matches!(status(&r, below), WorkflowStatus::Waiting(_)));
        r.call(WorkflowCommand::Cancel { run: top, reason: "Not needed.".into() }).unwrap();
        assert_eq!(status(&r, top), WorkflowStatus::Cancelled("Not needed.".into()));
        assert_eq!(status(&r, below), WorkflowStatus::Cancelled("Its parent run was cancelled.".into()));
    });
}

#[test]
fn triggers_start_runs_on_time_from_webhooks_and_on_new_issues() {
    use sonic_rs::JsonValueTrait;
    run(async || {
        let every = "[[trigger]]\nevery = 30\n[[step]]\nid = \"a\"\nrun = \"echo tick\"\n";
        let hooked = "[[trigger]]\nwebhook = true\n[[step]]\nid = \"a\"\nrun = \"echo {{input.action}}\"\n";
        let mut r = Rig::new(&[("tick", every), ("hooked", hooked)]);
        // Every 30 minutes, counted from when it was first read.
        r.at(T0 + 29 * MIN).await;
        assert!(r.o.store.workflow_runs().is_empty());
        r.at(T0 + 30 * MIN).await;
        r.until("the scheduled run", |r| r.o.store.workflow_runs().iter().any(|x| x.reason == "every 30 min")).await;
        // A webhook: JSON body as input, retries with the same delivery id
        // ignored.
        let token = r.o.snapshot().workflows.iter().find(|d| d.name == "hooked").unwrap().hook.clone();
        assert_eq!(token.len(), 32);
        let request = |body: &str| WebhookRequest {
            method: "POST".into(),
            path: format!("/hooks/w/{token}"),
            headers: vec![("x-github-delivery".into(), "d1".into())],
            body: body.as_bytes().to_vec(),
            ..Default::default()
        };
        let answer = r.o.webhook_answer(request(r#"{"action":"opened"}"#));
        assert_eq!(answer.status, 202, "{answer:?}");
        let again = r.o.webhook_answer(request(r#"{"action":"opened"}"#));
        assert_eq!(again.status, 200);
        let mut wrong = request("{}");
        wrong.path = "/hooks/w/nope".into();
        assert_eq!(r.o.webhook_answer(wrong).status, 404);
        r.until("the hook's run", |r| {
            r.o.store.workflow_runs().iter().any(|x| x.workflow == "hooked" && x.status == WorkflowStatus::Succeeded)
        })
        .await;
        let hook_run = r.o.store.workflow_runs().iter().find(|x| x.workflow == "hooked").unwrap().clone();
        let out: sonic_rs::Value = sonic_rs::from_str(&hook_run.steps[0].output).unwrap();
        assert!(out.get("stdout").and_then(|v| v.as_str()).unwrap().contains("opened"));
        // New issues in the project: the first look is the baseline.
        let project_dir = r.dir.join("repo");
        std::fs::create_dir_all(&project_dir).unwrap();
        let issues = format!("project = '{}'\n[[trigger]]\nnew_issue = true\n[[step]]\nid = \"a\"\nrun = \"echo {{{{input.key}}}}\"\n", project_dir.display());
        r.call(WorkflowCommand::Save { name: "triage".into(), source: issues }).unwrap();
        let issue = |key: &str| Issue {
            tracker: TrackerKind::GitHub,
            key: key.into(),
            title: "Broken".into(),
            state: IssueState::Open,
            status: String::new(),
            author: "someone".into(),
            assignee: None,
            labels: Vec::new(),
            url: String::new(),
            updated_ms: 0,
            comments: 0,
            branch: None,
        };
        let seen = |list: Vec<Issue>| Observed { new_issues: Some(list), ..Default::default() };
        r.o.workflows_observed(project_dir.clone(), seen(vec![issue("#1")]));
        assert!(!r.o.store.workflow_runs().iter().any(|x| x.workflow == "triage"));
        r.o.workflows_observed(project_dir.clone(), seen(vec![issue("#1"), issue("#2")]));
        let triage: Vec<WorkflowRun> = r.o.store.workflow_runs().iter().filter(|x| x.workflow == "triage").cloned().collect();
        assert_eq!(triage.len(), 1);
        assert_eq!(triage[0].reason, "New issue #2");
    });
}
