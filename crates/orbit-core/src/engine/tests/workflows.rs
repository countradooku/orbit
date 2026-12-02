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

fn waiting(r: &Rig, id: WorkflowRunId) -> bool {
    matches!(status(r, id), WorkflowStatus::Waiting(_))
}

fn answer_with(r: &mut Rig, id: WorkflowRunId, answer: &str, reason: &str, by: &str) -> CommandResult {
    r.call(WorkflowCommand::AnswerWith { run: id, answer: answer.into(), reason: reason.into(), by: by.into() })
}

#[test]
fn a_concurrency_limit_queues_runs_in_order() {
    run(async || {
        let flow = "concurrency = 1\n[[step]]\nid = \"gate\"\nask = \"Go?\"\nchoices = [\"Go\"]\n";
        let mut r = Rig::new(&[("gate", flow)]);
        let first = r.start("gate", "");
        r.o.automations.clock = Some(T0 + 1);
        let second = r.start("gate", "");
        r.o.automations.clock = Some(T0 + 2);
        let third = r.start("gate", "");
        r.pump().await;
        assert!(waiting(&r, first));
        // The others wait for room, in the order they came.
        for id in [second, third] {
            let run = r.run(id);
            assert!(crate::workflows::run_queued(&run), "{run:#?}");
            assert!(run.step("gate").unwrap().error.contains("already runs 1 at once"), "{:?}", run.step("gate"));
        }
        r.call(WorkflowCommand::Answer { run: first, answer: "Go".into() }).unwrap();
        assert_eq!(status(&r, first), WorkflowStatus::Succeeded);
        assert!(waiting(&r, second), "the oldest queued run goes next");
        assert!(crate::workflows::run_queued(&r.run(third)));
        // A cancelled run lets go of its place too.
        r.call(WorkflowCommand::Cancel { run: second, reason: String::new() }).unwrap();
        assert!(waiting(&r, third));
    });
}

#[test]
fn a_step_pool_is_held_across_its_section() {
    run(async || {
        let flow = "pools = { deploy = 1 }\n\
            [[step]]\nid = \"build\"\nrun = \"echo built\"\n\
            [[step]]\nid = \"lock\"\npool = \"deploy\"\nrun = \"echo locked\"\n\
            [[step]]\nid = \"confirm\"\npool = \"deploy\"\nask = \"Deployed?\"\n\
            [[step]]\nid = \"after\"\nrun = \"echo after\"\n";
        let mut r = Rig::new(&[("deploy", flow)]);
        let a = r.start("deploy", "");
        r.until("a's question", |r| waiting(r, a)).await;
        let b = r.start("deploy", "");
        r.until("b to queue", |r| crate::workflows::run_queued(&r.run(b))).await;
        assert_eq!(r.run(b).step("build").unwrap().status, StepStatus::Done, "steps outside the pool go ahead");
        assert!(r.run(b).step("lock").unwrap().error.contains("pool “deploy” is full (1 of 1)"));
        r.call(WorkflowCommand::Answer { run: a, answer: "yes".into() }).unwrap();
        r.until("b's question", |r| waiting(r, b)).await;
        r.until("a's end", |r| status(r, a) == WorkflowStatus::Succeeded).await;
        // A bad pool name is caught when the file is read.
        let bad = "[[step]]\nid = \"x\"\npool = \"nope\"\nrun = \"true\"\n";
        assert!(r.call(WorkflowCommand::Save { name: "bad".into(), source: bad.into() }).unwrap_err().contains("declare it under pools"));
    });
}

#[test]
fn runs_carry_tags_and_subjects_and_questions_carry_kinds_choices_and_links() {
    use crate::workflows::{Answered, QuestionInfo, RunInfo};
    run(async || {
        let flow = r#"
tags = ["release"]
subject = "{{input.url}}"
asks = { approval = "Approvals" }
input = { url = "string" }

[[step]]
id = "ship"
ask = "Ship {{input.url}}?"
kind = "approval"
choices = ["Ship", { value = "Hold", description = "Wait for {{input.url}}", require_reason = true }]
links = [{ label = "Pull request", url = "{{input.url}}" }, { label = "Nothing", url = "{{input.none}}" }]
"#;
        let mut r = Rig::new(&[("ship", flow)]);
        let url = "https://github.com/acme/api/pull/12";
        let started = r.call(WorkflowCommand::StartWith {
            workflow: "ship".into(),
            input: format!(r#"{{"url":"{url}"}}"#),
            key: String::new(),
            tags: vec!["nightly".into(), "release".into()],
            subject: "thread:42".into(),
        });
        let Ok(Reply::Workflow(WorkflowReply::Started(id))) = started else { panic!("{started:?}") };
        let run = r.run(id);
        let info = RunInfo::of(&run);
        assert_eq!(info.tags, vec!["release", "nightly"]);
        assert!(info.concerns("#12") && info.concerns(url) && info.concerns("thread:42"));
        assert!(!info.concerns("#13"));
        // The reserved record isn't a step: the question comes first.
        assert!(waiting(&r, id));
        let details = QuestionInfo::of(&r.run(id)).unwrap();
        assert_eq!((details.kind.as_str(), details.kind_label.as_str()), ("approval", "Approvals"));
        assert_eq!(details.choices[1].description, format!("Wait for {url}"));
        assert!(details.choices[1].require_reason && !details.choices[0].require_reason);
        assert_eq!(details.links.len(), 1, "links whose address is empty are left out");
        assert_eq!(details.links[0].url, url);
        // Hold needs a reason; the answer records who and when.
        assert!(answer_with(&mut r, id, "Hold", "", "").unwrap_err().contains("needs a reason"));
        answer_with(&mut r, id, "hold", "CI is red", "Radu's phone").unwrap();
        let answered = Answered::of(r.run(id).step("ship").unwrap()).unwrap();
        assert_eq!(answered.answer, "Hold");
        assert_eq!(answered.reason, "CI is red");
        assert_eq!(answered.by, "Radu's phone");
        assert_eq!(answered.at_ms, T0);
        assert_eq!(status(&r, id), WorkflowStatus::Succeeded);
        // Undeclared kinds are caught when the file is read.
        let bad = "[[step]]\nid = \"x\"\nask = \"?\"\nkind = \"nope\"\n";
        assert!(r.call(WorkflowCommand::Save { name: "bad".into(), source: bad.into() }).unwrap_err().contains("declare it under asks"));
    });
}

#[test]
fn the_store_is_shared_between_runs_and_signals_wait_for_their_run() {
    use sonic_rs::JsonValueTrait;
    run(async || {
        let writer = "[[step]]\nid = \"remember\"\nset = { last = '{\"version\": \"1.4\"}', note = \"plain text\" }\n";
        let reader = "[[step]]\nid = \"use\"\nrun = \"echo v{{store.last.version}} {{store.note}}\"\n";
        let waiter = "[[step]]\nid = \"deploy\"\nwait = \"deploys\"\n\n[[step]]\nid = \"after\"\nrun = \"echo got-{{steps.deploy.payload.env}}\"\n";
        let mut r = Rig::new(&[("writer", writer), ("reader", reader), ("waiter", waiter)]);
        let w = r.start("writer", "");
        r.until("the writer", |r| status(r, w) == WorkflowStatus::Succeeded).await;
        let read = r.start("reader", "");
        r.until("the reader", |r| status(r, read) == WorkflowStatus::Succeeded).await;
        let out = r.output(read, "use");
        assert_eq!(out.get("stdout").and_then(|v| v.as_str()), Some("v1.4 plain text"));
        // The CLI's view of the store.
        match r.call(WorkflowCommand::StoreSet { key: "count".into(), value: "3".into() }) {
            Ok(Reply::Workflow(WorkflowReply::Store(entries))) => {
                assert!(entries.contains(&("count".to_owned(), "3".to_owned())));
                assert!(entries.iter().any(|(k, v)| k == "note" && v == "\"plain text\""));
            }
            other => panic!("{other:?}"),
        }
        r.call(WorkflowCommand::StoreDelete { key: "count".into() }).unwrap();
        assert!(r.call(WorkflowCommand::StoreDelete { key: "count".into() }).is_err());
        assert!(r.call(WorkflowCommand::StoreSet { key: "bad key".into(), value: "1".into() }).is_err());
        // A signal sent before any run waits is kept for the next one.
        let sent = r.call(WorkflowCommand::Signal { workflow: "waiter".into(), channel: "deploys".into(), payload: r#"{"env":"staging"}"#.into() });
        assert!(matches!(sent, Ok(Reply::Text(ref t)) if t.contains("kept")), "{sent:?}");
        let early = r.start("waiter", "");
        r.until("the early run", |r| status(r, early) == WorkflowStatus::Succeeded).await;
        assert_eq!(r.output(early, "after").get("stdout").and_then(|v| v.as_str()), Some("got-staging"));
        // A run waiting gets the next signal at once.
        let late = r.start("waiter", "");
        r.pump().await;
        assert_eq!(r.run(late).step("deploy").unwrap().status, StepStatus::Waiting);
        let sent = r.call(WorkflowCommand::Signal { workflow: "waiter".into(), channel: "deploys".into(), payload: r#"{"env":"prod"}"#.into() });
        assert!(matches!(sent, Ok(Reply::Text(ref t)) if t.contains("Delivered")), "{sent:?}");
        r.until("the late run", |r| status(r, late) == WorkflowStatus::Succeeded).await;
        assert_eq!(r.output(late, "after").get("stdout").and_then(|v| v.as_str()), Some("got-prod"));
        // Buffered signals survive a restart.
        r.call(WorkflowCommand::Signal { workflow: "waiter".into(), channel: "deploys".into(), payload: "later".into() }).unwrap();
        let mut r = r.restart(T0 + MIN);
        let again = r.start("waiter", "");
        r.until("the run after the restart", |r| status(r, again) == WorkflowStatus::Succeeded).await;
        assert!(r.call(WorkflowCommand::Signal { workflow: "nope".into(), channel: "x".into(), payload: String::new() }).is_err());
    });
}

#[test]
fn agent_steps_pick_their_agent_model_mode_and_machine() {
    use sonic_rs::JsonValueTrait;
    run(async || {
        let planned = "[[step]]\nid = \"plan\"\nagent = \"plan it\"\nmodel = \"big-model\"\nmode = \"plan\"\n";
        let unknown = "[[step]]\nid = \"x\"\nagent = \"hi\"\nprovider = \"nobody\"\n";
        let remote = "[[step]]\nid = \"far\"\nagent = \"build it\"\nhost = \"studio\"\n";
        let mut r = Rig::new(&[("planned", planned), ("unknown", unknown), ("remote", remote)]);
        labs_on(&mut r);
        let id = r.start("planned", "");
        r.until("the agent's thread", |r| r.run(id).step("plan").unwrap().thread.is_some()).await;
        let thread = r.run(id).step("plan").unwrap().thread.unwrap();
        let config = r.o.store.thread(thread).unwrap().config.clone();
        assert_eq!(config.mode, Mode::Plan);
        assert_eq!(config.model, "big-model");
        let bad = r.start("unknown", "");
        r.until("the unknown agent's pause", |r| matches!(status(r, bad), WorkflowStatus::Paused(_))).await;
        assert!(r.run(bad).step("x").unwrap().error.contains("no agent “nobody”"));
        // Another machine: without a way to reach it the step says so...
        let far = r.start("remote", "");
        r.until("the remote pause", |r| matches!(status(r, far), WorkflowStatus::Paused(_))).await;
        assert!(r.run(far).step("far").unwrap().error.contains("“studio”"));
        // ...and with one, the thread runs there and its answer comes back.
        r.o.delegate = Some(std::sync::Arc::new(EchoDelegate));
        r.call(WorkflowCommand::Resume { run: far }).unwrap();
        r.until("the remote step", |r| status(r, far) == WorkflowStatus::Succeeded).await;
        let out = r.output(far, "far");
        assert_eq!(out.get("machine").and_then(|v| v.as_str()), Some("studio"));
        assert_eq!(out.get("text").and_then(|v| v.as_str()), Some("done: build it"));
        // Options outside agent steps are mistakes.
        let wrong = "[[step]]\nid = \"x\"\nrun = \"true\"\nmodel = \"m\"\n";
        assert!(r.call(WorkflowCommand::Save { name: "wrong".into(), source: wrong.into() }).unwrap_err().contains("go with agent"));
    });
}

/// A linked machine that answers every task at once.
struct EchoDelegate;

impl crate::delegate::Delegate for EchoDelegate {
    fn run_task(&self, task: crate::delegate::DelegateTask) -> crate::delegate::DelegateFuture<crate::delegate::DelegateReply> {
        Box::pin(async move {
            Ok(crate::delegate::DelegateReply { machine: task.machine, thread: "thr_remote".into(), text: format!("done: {}", task.prompt) })
        })
    }

    fn start_task(&self, task: crate::delegate::DelegateTask) -> crate::delegate::DelegateFuture<crate::delegate::DelegateReply> {
        self.run_task(task)
    }

    fn read_thread(&self, _machine: &str, _thread: &str) -> crate::delegate::DelegateFuture<crate::delegate::LinkedThread> {
        Box::pin(async { Err("not here".into()) })
    }
}

#[test]
fn forge_steps_need_a_project_and_check_their_arguments() {
    run(async || {
        let missing = "[[step]]\nid = \"c\"\nforge = \"issue.comment\"\nargs = { issue = \"#1\" }\n";
        let unknown = "[[step]]\nid = \"c\"\nforge = \"issue.burn\"\n";
        let mut r = Rig::new(&[]);
        assert!(r.call(WorkflowCommand::Save { name: "m".into(), source: missing.into() }).unwrap_err().contains("needs args.body"));
        assert!(r.call(WorkflowCommand::Save { name: "u".into(), source: unknown.into() }).unwrap_err().contains("isn't a forge operation"));
        let homeless = "[[step]]\nid = \"list\"\nforge = \"issues.list\"\n";
        r.call(WorkflowCommand::Save { name: "homeless".into(), source: homeless.into() }).unwrap();
        let id = r.start("homeless", "");
        r.until("the pause", |r| matches!(status(r, id), WorkflowStatus::Paused(_))).await;
        assert!(r.run(id).step("list").unwrap().error.contains("need the workflow's project"));
    });
}

/// `gh` stood in for by a script: a forge step comments on an issue, opens
/// another, and both become subjects the run touched.
#[cfg(unix)]
#[test]
fn forge_steps_comment_and_open_issues_through_the_users_gh() {
    use std::os::unix::fs::PermissionsExt as _;
    use sonic_rs::JsonValueTrait;
    run(async || {
        let mut r = Rig::new(&[]);
        let repo = r.dir.join("api");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["remote", "add", "origin", "https://github.com/acme/api.git"]);
        let log = r.dir.join("gh.log");
        let gh = r.dir.join("gh");
        let issue = |n: u32| {
            format!(r#"{{"number":{n},"title":"Issue {n}","state":"OPEN","author":{{"login":"ann"}},"assignees":[],"labels":[],"url":"https://github.com/acme/api/issues/{n}","updatedAt":"2026-11-01T00:00:00Z"}}"#)
        };
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{log}'\ncase \"$1 $2\" in\n  'issue comment') cat >> '{log}' ;;\n  'issue create') cat > /dev/null; echo 'https://github.com/acme/api/issues/9' ;;\n  'issue view') if [ \"$3\" = 9 ]; then echo '{nine}'; else echo '{four}'; fi ;;\n  *) echo \"unexpected $*\" >&2; exit 1 ;;\nesac\n",
            log = log.display(),
            nine = issue(9),
            four = issue(4),
        );
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut settings = r.o.store.settings().clone();
        settings.advanced.gh_binary = gh.display().to_string();
        r.o.handle_command(Command::UpdateSettings { settings: Box::new(settings) }).unwrap();
        r.o.handle_command(Command::AddProject { path: repo.display().to_string() }).unwrap();
        let repo = std::path::PathBuf::from(&r.o.store.projects()[0].path);
        let flow = format!(
            "project = '{}'\n\
             [[step]]\nid = \"note\"\nforge = \"issue.comment\"\nargs = {{ issue = \"#4\", body = \"Looked at it.\", tracker = \"github\" }}\n\
             [[step]]\nid = \"open\"\nforge = \"issue.create\"\nargs = {{ title = \"Follow-up\", body = \"After #4\", tracker = \"github\" }}\n",
            repo.display()
        );
        r.call(WorkflowCommand::Save { name: "triage".into(), source: flow }).unwrap();
        let id = r.start("triage", "");
        r.until("the forge steps", |r| !status(r, id).is_open()).await;
        assert_eq!(status(&r, id), WorkflowStatus::Succeeded, "{:#?}", r.run(id));
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.contains("issue comment 4 --body-file - --repo acme/api"), "{calls}");
        assert!(calls.contains("Looked at it."), "{calls}");
        assert!(calls.contains("issue create --title Follow-up"), "{calls}");
        assert_eq!(r.output(id, "open").get("key").and_then(|v| v.as_str()), Some("#9"));
        let info = crate::workflows::RunInfo::of(&r.run(id));
        assert!(info.concerns("https://github.com/acme/api/issues/4") && info.concerns("https://github.com/acme/api/issues/9"));
        assert!(info.subjects.iter().all(|s| !s.primary), "touched, not the run's subject");
    });
}

fn outside(r: &mut Rig, command: OutsideCommand) -> Result<OutsideReply, String> {
    match r.o.handle_command(Command::Host(HostCommand::Outside(command))) {
        Ok(Reply::Host(HostReply::Outside(reply))) => Ok(reply),
        Ok(Reply::Done) => Ok(OutsideReply::Grants(Vec::new())),
        Ok(other) => panic!("{other:?}"),
        Err(e) => Err(e),
    }
}

/// Outside agents: the milestone feed with webhook subscriptions, and
/// sign-ins with levels that can be revoked.
#[test]
fn outside_agents_poll_milestones_get_them_posted_and_sign_in_with_a_level() {
    run(async || {
        let flow = "[[step]]\nid = \"ok\"\nask = \"Go?\"\n";
        let mut r = Rig::new(&[("gate", flow)]);
        r.o.outside.clock = Some(T0);
        r.o.outside.sent = Some(Vec::new());
        // A subscription for workflow milestones only, signed.
        let Ok(OutsideReply::Subscription(sub)) = outside(
            &mut r,
            OutsideCommand::Subscribe { url: "http://localhost:9/hook".into(), secret: "s".into(), kinds: vec!["workflow.".into()], lease_minutes: 600 },
        ) else {
            panic!()
        };
        assert_eq!(sub.expires_ms, T0 + 60 * MIN, "leases last an hour at most");
        assert!(outside(&mut r, OutsideCommand::Subscribe { url: "http://example.com".into(), secret: String::new(), kinds: vec![], lease_minutes: 5 }).is_err());
        // A thread's turn and a workflow question.
        let started = r.o.handle_command(Command::StartThread(ThreadStart {
            project: None,
            config: ThreadConfig::default(),
            worktree: false,
            parent: None,
            title: "Fix it".into(),
            prompt: Some("hello".into()),
        }));
        let Ok(Reply::Thread(thread)) = started else { panic!("{started:?}") };
        r.until("the turn", |r| r.o.store.thread(thread).is_some_and(|t| t.turns == 1 && !t.status.is_busy())).await;
        let id = r.start("gate", "");
        assert!(matches!(status(&r, id), WorkflowStatus::Waiting(_)));
        let Ok(OutsideReply::Milestones { items, latest }) = outside(&mut r, OutsideCommand::Milestones { after: 0, limit: 0 }) else { panic!() };
        let kinds: Vec<&str> = items.iter().map(|m| m.kind.as_str()).collect();
        assert!(kinds.contains(&"thread.created") && kinds.contains(&"turn.finished") && kinds.contains(&"workflow.waiting"), "{kinds:?}");
        assert_eq!(latest, items.last().unwrap().seq);
        let finished = items.iter().find(|m| m.kind == "turn.finished").unwrap();
        assert_eq!((finished.thread, finished.title.as_str()), (Some(thread), "Fix it"));
        // Polling after the last one seen returns nothing new.
        let Ok(OutsideReply::Milestones { items: none, .. }) = outside(&mut r, OutsideCommand::Milestones { after: latest, limit: 0 }) else { panic!() };
        assert!(none.is_empty());
        // Only the workflow milestone was posted, signed.
        let sent = r.o.outside.sent.clone().unwrap();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].2.contains("\"workflow.waiting\""));
        let signature = sent[0].1.iter().find(|(k, _)| k == "x-orbit-signature").unwrap().1.clone();
        assert_eq!(signature, format!("sha256={}", crate::automations::webhook::sign("s", sent[0].2.as_bytes())));
        // An ended lease posts nothing more.
        r.o.outside.clock = Some(T0 + 61 * MIN);
        r.call(WorkflowCommand::Answer { run: id, answer: "yes".into() }).unwrap();
        assert_eq!(r.o.outside.sent.as_ref().unwrap().len(), 1);

        // Sign-ins: the token is shown once, checks report the level, a
        // revoked one stops working.
        let Ok(OutsideReply::Granted { grant, token }) = outside(&mut r, OutsideCommand::Grant { name: "Codex".into(), level: AgentLevel::Supervised }) else {
            panic!()
        };
        assert!(token.starts_with("orbit_agt_"));
        let Ok(OutsideReply::Grant(checked)) = outside(&mut r, OutsideCommand::Check { token: token.clone() }) else { panic!() };
        assert_eq!((checked.level, checked.last_used_ms), (AgentLevel::Supervised, T0 + 61 * MIN));
        let file = std::fs::read_to_string(r.o.store.dir().join("agent-sign-ins.json")).unwrap();
        assert!(!file.contains(&token), "only a hash of the token is kept");
        let Ok(OutsideReply::Grants(list)) = outside(&mut r, OutsideCommand::Grants) else { panic!() };
        assert_eq!(list.len(), 1);
        outside(&mut r, OutsideCommand::Revoke { id: grant.id.clone() }).unwrap();
        assert!(outside(&mut r, OutsideCommand::Check { token: token.clone() }).unwrap_err().contains("revoked"));
        // Sign-ins expire after 30 days.
        let Ok(OutsideReply::Granted { token, .. }) = outside(&mut r, OutsideCommand::Grant { name: String::new(), level: AgentLevel::ReadOnly }) else { panic!() };
        r.o.outside.clock = Some(T0 + 61 * MIN + 31 * 24 * 60 * MIN);
        assert!(outside(&mut r, OutsideCommand::Check { token }).unwrap_err().contains("expired"));
    });
}

/// Turns on the Labs switches for guest sharing and linked environments.
fn labs_on(r: &mut Rig) {
    let mut settings = r.o.store.settings().clone();
    settings.labs.guest_sharing = true;
    settings.labs.linked_environments = true;
    r.o.handle_command(Command::UpdateSettings { settings: Box::new(settings) }).unwrap();
}

#[test]
fn labs_switches_gate_guest_sharing_and_linked_environments() {
    run(async || {
        let mut r = Rig::new(&[]);
        let Ok(Reply::Thread(thread)) = r.o.handle_command(Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false }) else {
            panic!()
        };
        let create = Command::Host(HostCommand::Guest(GuestCommand::Create { thread, label: "Dana".into(), reply: false, hours: 1 }));
        let link = Command::Host(HostCommand::Link { name: "studio".into(), address: "10.0.0.2:7878".into(), token: String::new() });
        // Off by default: both are refused, and say where to turn them on.
        for command in [create.clone(), link.clone()] {
            let refused = r.o.handle_command(command).unwrap_err();
            assert!(refused.contains("Settings › General › Labs"), "{refused}");
        }
        for command in [
            Command::Host(HostCommand::LinkedThread { machine: "studio".into(), thread: "thr_1".into() }),
            Command::Host(HostCommand::ContinueElsewhere { thread, machine: "studio".into() }),
            Command::AgentTool(AgentToolCommand::RequestLink { thread, machine: "studio".into(), reason: String::new() }),
        ] {
            assert!(matches!(r.o.handle(command), crate::engine::Outcome::Ready(Err(ref e)) if e.contains("Labs")));
        }
        // Listing what exists still works, so it can be cleaned up.
        assert!(r.o.handle_command(Command::Host(HostCommand::Linked)).is_ok());
        assert!(r.o.handle_command(Command::Host(HostCommand::Guest(GuestCommand::List { thread: None }))).is_ok());

        labs_on(&mut r);
        let Ok(Reply::Host(HostReply::Guest(GuestReply::Created { url, .. }))) = r.o.handle_command(create) else { panic!() };
        assert!(r.o.handle_command(link).is_ok());
        let token = url.rsplit('/').next().unwrap().to_owned();
        let get = || WebhookRequest { method: "GET".into(), path: format!("/guest/{token}"), ..Default::default() };
        assert_eq!(r.o.webhook_answer(get()).status, 200);
        let marker = r.o.store.dir().join(crate::engine::guests::LINKED_OFF_MARKER);
        assert!(!marker.exists(), "the CLI's `--host <linked machine>` works while they are on");
        // Switched off again, the link made while it was on stops answering,
        // and the CLI refuses linked machines.
        let mut settings = r.o.store.settings().clone();
        settings.labs.guest_sharing = false;
        settings.labs.linked_environments = false;
        r.o.handle_command(Command::UpdateSettings { settings: Box::new(settings) }).unwrap();
        assert_eq!(r.o.webhook_answer(get()).status, 404);
        assert!(marker.exists());
    });
}

#[test]
fn machines_are_linked_listed_and_unlinked_and_their_threads_read_through_the_delegate() {
    run(async || {
        let mut r = Rig::new(&[]);
        labs_on(&mut r);
        let host = |r: &mut Rig, c: HostCommand| r.o.handle_command(Command::Host(c));
        assert!(host(&mut r, HostCommand::Link { name: "a/b".into(), address: "x:1".into(), token: String::new() }).is_err());
        let linked = host(&mut r, HostCommand::Link { name: "studio".into(), address: "10.0.0.2:7878".into(), token: "t".into() });
        let Ok(Reply::Host(HostReply::Linked(list))) = linked else { panic!("{linked:?}") };
        assert_eq!((list.len(), list[0].name.as_str(), list[0].address.as_str()), (1, "studio", "10.0.0.2:7878"));
        // The CLI's `--host studio` reads the same file.
        let file = std::fs::read_to_string(r.o.store.dir().join("linked-machines.json")).unwrap();
        assert!(file.contains("\"token\": \"t\"") || file.contains("\"token\":\"t\""), "{file}");
        // Reading a thread there goes through the delegate.
        let outcome = r.o.handle(Command::Host(HostCommand::LinkedThread { machine: "studio".into(), thread: "thr_1".into() }));
        assert!(matches!(outcome, crate::engine::Outcome::Ready(Err(ref e)) if e.contains("can't reach")));
        r.o.delegate = Some(std::sync::Arc::new(EchoDelegate));
        let crate::engine::Outcome::Deferred(work) = r.o.handle(Command::Host(HostCommand::LinkedThread { machine: "studio".into(), thread: "thr_1".into() })) else {
            panic!()
        };
        assert_eq!(work.await.unwrap_err(), "not here");
        let gone = host(&mut r, HostCommand::Unlink { name: "Studio".into() });
        assert!(matches!(gone, Ok(Reply::Host(HostReply::Linked(ref l))) if l.is_empty()));
        assert!(host(&mut r, HostCommand::Unlink { name: "studio".into() }).is_err());
    });
}

#[test]
fn an_agent_proposes_continuing_elsewhere_with_a_confirm_card() {
    run(async || {
        let mut r = Rig::new(&[]);
        labs_on(&mut r);
        let Ok(Reply::Thread(thread)) = r.o.handle_command(Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false }) else {
            panic!()
        };
        let propose = |machine: &str| Command::AgentTool(AgentToolCommand::ProposeContinue { thread, machine: machine.into(), reason: "Its GPU".into() });
        assert!(matches!(r.o.handle(propose("studio")), crate::engine::Outcome::Ready(Err(ref e)) if e.contains("No machine is linked")));
        r.o.handle_command(Command::Host(HostCommand::Link { name: "studio".into(), address: "10.0.0.2:7878".into(), token: String::new() })).unwrap();
        let crate::engine::Outcome::Deferred(_waiting) = r.o.handle(propose("studio")) else { panic!("the call waits for the user") };
        let pending = r.o.store.thread(thread).unwrap().pending.clone();
        assert_eq!(pending.len(), 1);
        assert!(
            matches!(&pending[0].request.kind, RequestKind::Tool { name, input } if name == "Continue this thread on studio" && input == "Its GPU"),
            "{pending:?}"
        );
        // Without a project the move itself is refused.
        let moved = r.o.handle(Command::Host(HostCommand::ContinueElsewhere { thread, machine: "studio".into() }));
        assert!(matches!(moved, crate::engine::Outcome::Ready(Err(_))));
    });
}

#[test]
fn a_guest_reads_and_replies_to_one_thread_until_the_link_is_revoked() {
    run(async || {
        let mut r = Rig::new(&[]);
        labs_on(&mut r);
        let Ok(Reply::Thread(thread)) = r.o.handle_command(Command::StartThread(ThreadStart {
            project: None,
            config: ThreadConfig::default(),
            worktree: false,
            parent: None,
            title: "Landing page".into(),
            prompt: Some("hello".into()),
        })) else {
            panic!()
        };
        r.until("the first turn", |r| r.o.store.thread(thread).is_some_and(|t| t.turns == 1 && !t.status.is_busy())).await;
        let guest = |r: &mut Rig, c: GuestCommand| r.o.handle_command(Command::Host(HostCommand::Guest(c)));
        let Ok(Reply::Host(HostReply::Guest(GuestReply::Created { link, url }))) =
            guest(&mut r, GuestCommand::Create { thread, label: "Dana".into(), reply: true, hours: 2 })
        else {
            panic!()
        };
        assert_eq!(link.expires_ms - link.created_ms, 2 * 3_600_000);
        let token = url.rsplit('/').next().unwrap().to_owned();
        assert!(url.contains("/guest/"), "{url}");
        let request = |method: &str, path: String, body: &str| WebhookRequest {
            method: method.into(),
            path,
            body: body.as_bytes().to_vec(),
            ..Default::default()
        };
        let page = r.o.webhook_answer(request("GET", format!("/guest/{token}"), ""));
        assert_eq!((page.status, page.content_type), (200, "text/html; charset=utf-8"));
        let view = r.o.webhook_answer(request("GET", format!("/guest/{token}/thread"), ""));
        assert_eq!(view.status, 200);
        let v: sonic_rs::Value = sonic_rs::from_str(&view.body).unwrap();
        use sonic_rs::{JsonContainerTrait, JsonValueTrait};
        assert_eq!(v.get("title").and_then(|t| t.as_str()), Some("Landing page"));
        let items = v.get("items").and_then(|i| i.as_array()).unwrap();
        assert!(items.iter().any(|i| i.get("who").and_then(|w| w.as_str()) == Some("agent")), "{}", view.body);
        // A reply arrives in the thread, marked as the guest's.
        let sent = r.o.webhook_answer(request("POST", format!("/guest/{token}/reply"), r#"{"name":"Dana","text":"Make the button blue"}"#));
        assert_eq!(sent.status, 202, "{sent:?}");
        r.until("the guest's turn", |r| r.o.store.thread(thread).is_some_and(|t| t.turns == 2 && !t.status.is_busy())).await;
        let after = r.o.webhook_answer(request("GET", format!("/guest/{token}/thread"), ""));
        assert!(after.body.contains("[From Dana, through a guest link]"), "{}", after.body);
        // A view-only link can't send; a wrong token and a revoked link are 404.
        let Ok(Reply::Host(HostReply::Guest(GuestReply::Created { url: view_url, .. }))) =
            guest(&mut r, GuestCommand::Create { thread, label: String::new(), reply: false, hours: 1 })
        else {
            panic!()
        };
        let view_token = view_url.rsplit('/').next().unwrap().to_owned();
        assert_eq!(r.o.webhook_answer(request("POST", format!("/guest/{view_token}/reply"), r#"{"text":"hi"}"#)).status, 403);
        assert_eq!(r.o.webhook_answer(request("GET", "/guest/nope".into(), "")).status, 404);
        let Ok(Reply::Host(HostReply::Guest(GuestReply::Links(list)))) = guest(&mut r, GuestCommand::List { thread: Some(thread) }) else { panic!() };
        assert_eq!(list.len(), 2);
        let file = std::fs::read_to_string(r.o.store.dir().join("guest-links.json")).unwrap();
        assert!(!file.contains(&token), "only a hash of the token is kept");
        guest(&mut r, GuestCommand::Revoke { id: link.id }).unwrap();
        assert_eq!(r.o.webhook_answer(request("GET", format!("/guest/{token}/thread"), "")).status, 404);
        // Links expire.
        r.o.guests.clock = Some(now_ms() + 2 * 3_600_000);
        assert_eq!(r.o.webhook_answer(request("GET", format!("/guest/{view_token}"), "")).status, 404);
    });
}
