//! End-to-end engine tests against a scripted fake agent.

use std::time::{Duration, Instant};

use crossfire::{BlockingTxTrait, mpsc};
use orbit_proto::*;

use super::*;
use crate::provider::{AgentEvent, BlockKind, SessionHandle, SessionInput, SessionSpec, TurnOutcome};

mod agent_prefs;
mod agent_tools;
mod accounts;
mod automations;
mod diffs;
mod git_actions;
mod history;
mod host;
mod lifecycle;
mod maintenance;
mod mcp_sign_in;
mod providers;
mod restart;
mod review;
mod side;
mod status;
mod teams;
mod project_setup;
mod tunnel;
mod workspaces;
mod worktrees;
mod usage;
mod projects;
mod thread_lifecycle;
mod thread_moves;
mod trace;
mod worktree_prefs;
mod textgen;
mod workflows;
mod voice;

/// A fake agent whose behavior is chosen by the prompt text:
/// `ask` raises an approval, `crash` exits mid-turn, `slow` streams until
/// interrupted, anything else answers `echo: <text>`.
fn fake_launcher() -> Launcher {
    Box::new(|_kind, spec, events| {
        let (input, rx) = mpsc::bounded_blocking_async::<SessionInput>(64);
        let thread = spec.thread;
        let spec = spec.clone();
        tokio::spawn(async move {
            let emit = |e: AgentEvent| {
                let _ = events.send((thread, e));
            };
            emit(AgentEvent::Ready { session_id: "fake-session".into(), model: None });
            let mut turn = 0;
            while let Ok(msg) = rx.recv().await {
                match msg {
                    SessionInput::Prompt { text, steer: false, .. } => {
                        turn += 1;
                        let block = format!("t{turn}");
                        emit(AgentEvent::TurnStarted { prompt: Some("p".into()) });
                        match text.as_str() {
                            "ask" => {
                                emit(AgentEvent::Request {
                                    provider_ref: "req-1".into(),
                                    kind: RequestKind::Command {
                                        command: "cargo test".into(),
                                        cwd: ".".into(),
                                        reason: String::new(),
                                    },
                                    choices: Vec::new(),
                                });
                                // Wait for the answer.
                                while let Ok(msg) = rx.recv().await {
                                    if let SessionInput::Resolve { decision, .. } = msg {
                                        let text = format!("decision: {decision:?}");
                                        emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text });
                                        break;
                                    }
                                }
                                finish(&emit);
                            }
                            // An approval with the provider's own answers.
                            "ask-choices" => {
                                emit(AgentEvent::Request {
                                    provider_ref: "req-c".into(),
                                    kind: RequestKind::Command { command: "npm test".into(), cwd: ".".into(), reason: String::new() },
                                    choices: vec![
                                        RequestChoice::new("once", "Yes", ChoiceKind::Allow),
                                        RequestChoice::new("forever", "Always allow npm test", ChoiceKind::AllowAlways),
                                        RequestChoice::new("no", "No", ChoiceKind::Deny),
                                    ],
                                });
                                while let Ok(msg) = rx.recv().await {
                                    if let SessionInput::Resolve { decision, .. } = msg {
                                        let text = format!("decision: {decision:?}");
                                        emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text });
                                        break;
                                    }
                                }
                                finish(&emit);
                            }
                            // A subagent goes on in the background until it is
                            // stopped by itself.
                            "background-stop" => {
                                let call_id = format!("task-{turn}");
                                emit(AgentEvent::ToolStarted(ToolCall {
                                    call_id: call_id.clone(),
                                    kind: ToolKind::Task,
                                    name: "Task".into(),
                                    title: "Watch the build".into(),
                                    input: String::new(),
                                    output: String::new(),
                                    output_blob: None,
                                    exit_code: None,
                                    files: Vec::new(),
                                }));
                                emit(AgentEvent::ToolBackgrounded { call_id: call_id.clone() });
                                finish(&emit);
                                while let Ok(msg) = rx.recv().await {
                                    if let SessionInput::StopTask { call_id: stop } = msg {
                                        assert_eq!(stop, call_id, "the stop names the task's call");
                                        emit(AgentEvent::ToolStopped { call_id: stop });
                                        break;
                                    }
                                }
                            }
                            // A subagent asks while it runs (`subagent-ask`), or
                            // after its turn ended and it went on in the
                            // background (`background-ask`).
                            t @ ("subagent-ask" | "background-ask") => {
                                let call = ToolCall {
                                    call_id: format!("task-{turn}"),
                                    kind: ToolKind::Task,
                                    name: "Task".into(),
                                    title: "Run the tests".into(),
                                    input: String::new(),
                                    output: String::new(),
                                    output_blob: None,
                                    exit_code: None,
                                    files: Vec::new(),
                                };
                                emit(AgentEvent::ToolStarted(call));
                                if t == "background-ask" {
                                    emit(AgentEvent::ToolBackgrounded { call_id: format!("task-{turn}") });
                                    finish(&emit);
                                }
                                emit(AgentEvent::Request {
                                    provider_ref: format!("sub-{turn}"),
                                    kind: RequestKind::Command { command: "cargo test".into(), cwd: ".".into(), reason: "From the subagent".into() },
                                    choices: Vec::new(),
                                });
                                emit(AgentEvent::RequestFrom { provider_ref: format!("sub-{turn}"), task: format!("task-{turn}") });
                                while let Ok(msg) = rx.recv().await {
                                    if let SessionInput::Resolve { decision, .. } = msg {
                                        emit(AgentEvent::ToolFinished {
                                            call_id: format!("task-{turn}"),
                                            output: format!("subagent got {decision:?}"),
                                            is_error: false,
                                            exit_code: None,
                                            files: Vec::new(),
                                        });
                                        break;
                                    }
                                }
                                if t == "subagent-ask" {
                                    finish(&emit);
                                }
                            }
                            t if t.starts_with("goal ") => {
                                let objective = t["goal ".len()..].to_owned();
                                let goal = Goal { objective, tokens_used: 1_200, ..Default::default() };
                                emit(AgentEvent::Goal((goal.objective != "clear").then_some(goal)));
                                emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text: "on it".into() });
                                finish(&emit);
                            }
                            "compact" => {
                                emit(AgentEvent::Compacting(true));
                                emit(AgentEvent::Compacting(false));
                                emit(AgentEvent::Compacted { before: 120_000, after: 4_000, auto: false });
                                emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text: "compacted".into() });
                                finish(&emit);
                            }
                            "write" => {
                                std::fs::write(spec.cwd.join("written-by-agent.txt"), "hello
").unwrap();
                                emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text: "wrote it".into() });
                                finish(&emit);
                            }
                            // Runs git in the workspace (a pull or merge during a turn).
                            t if t.starts_with("git ") => {
                                let args: Vec<&str> = t["git ".len()..].split_whitespace().collect();
                                let out = std::process::Command::new("git").args(&args).current_dir(&spec.cwd).output().unwrap();
                                let text = format!("git: {}", String::from_utf8_lossy(&out.stderr));
                                emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text });
                                finish(&emit);
                            }
                            // Writes a file inside a folder of the workspace (a nested repository).
                            t if t.starts_with("write-in ") => {
                                let dir = spec.cwd.join(t["write-in ".len()..].trim());
                                std::fs::write(dir.join("written-by-agent.txt"), "nested\n").unwrap();
                                emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text: "wrote it".into() });
                                finish(&emit);
                            }
                            t if t.starts_with("open-pr ") => {
                                // Runs `gh pr create`, which prints the new address.
                                let url = t.trim_start_matches("open-pr ").to_owned();
                                let call = ToolCall {
                                    call_id: format!("call-{turn}"),
                                    kind: ToolKind::Command,
                                    name: "Bash".into(),
                                    title: "gh pr create --fill".into(),
                                    input: r#"{"command":"gh pr create --fill"}"#.into(),
                                    output: String::new(),
                                    output_blob: None,
                                    exit_code: None,
                                    files: Vec::new(),
                                };
                                emit(AgentEvent::ToolStarted(call));
                                emit(AgentEvent::ToolFinished {
                                    call_id: format!("call-{turn}"),
                                    output: format!("Creating pull request for topic into main\n\n{url}\n"),
                                    is_error: false,
                                    exit_code: Some(0),
                                    files: Vec::new(),
                                });
                                finish(&emit);
                            }
                            "env" => {
                                // What the session was started with, as NAME=value lines.
                                let lines: String = spec.env.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
                                std::fs::write(spec.cwd.join("agent-env.txt"), lines).unwrap();
                                emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text: "env".into() });
                                finish(&emit);
                            }
                            "crash" => {
                                emit(AgentEvent::Exited { error: Some("boom".into()) });
                                return;
                            }
                            "vanish" => {
                                // The session task dies without a word.
                                return;
                            }
                            "hang" => {
                                // Alive, but says nothing more until shut down.
                                while let Ok(msg) = rx.recv().await {
                                    if matches!(msg, SessionInput::Shutdown) {
                                        return;
                                    }
                                }
                            }
                            t if t.starts_with("Write a title") => {
                                // No title from this fake: threads keep the
                                // first line of their first message.
                                finish(&emit);
                            }
                            // Lists the agent's own commands, then works like `slow`.
                            "slow-commands" => {
                                emit(AgentEvent::Catalog(ProviderInfo {
                                    kind: spec.config.provider,
                                    installed: true,
                                    slash_commands: vec![SlashCommand {
                                        name: "review".into(),
                                        description: "Review the diff".into(),
                                        argument_hint: "[focus]".into(),
                                    }],
                                    ..Default::default()
                                }));
                                emit(AgentEvent::Delta { block: block.clone(), kind: BlockKind::Text, text: "listed".into() });
                                while let Ok(msg) = rx.recv().await {
                                    if matches!(msg, SessionInput::Interrupt) {
                                        emit(AgentEvent::TurnFinished {
                                            outcome: TurnOutcome::Interrupted,
                                            usage: Usage::default(),
                                            duration_ms: 1,
                                        });
                                        break;
                                    }
                                }
                            }
                            "slow" => {
                                emit(AgentEvent::Delta { block: block.clone(), kind: BlockKind::Text, text: "working".into() });
                                while let Ok(msg) = rx.recv().await {
                                    if matches!(msg, SessionInput::Interrupt) {
                                        emit(AgentEvent::TurnFinished {
                                            outcome: TurnOutcome::Interrupted,
                                            usage: Usage::default(),
                                            duration_ms: 1,
                                        });
                                        break;
                                    }
                                }
                            }
                            "stuck" => {
                                // Ignores Stop; only shutting it down ends it.
                                emit(AgentEvent::Delta { block: block.clone(), kind: BlockKind::Text, text: "busy".into() });
                                while let Ok(msg) = rx.recv().await {
                                    if matches!(msg, SessionInput::Shutdown) {
                                        return;
                                    }
                                }
                            }
                            t if (t.starts_with("flaky") || t.starts_with("limited")) && first_time(t) => {
                                let outcome = if t.starts_with("flaky") {
                                    TurnOutcome::Failed { message: "The model is overloaded.".into() }
                                } else {
                                    TurnOutcome::RateLimited { resets_ms: 0 }
                                };
                                emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text: "partial".into() });
                                emit(AgentEvent::TurnFinished { outcome, usage: Usage::default(), duration_ms: 1 });
                            }
                            _ => {
                                for piece in ["echo", ": ", &text] {
                                    emit(AgentEvent::Delta { block: block.clone(), kind: BlockKind::Text, text: piece.to_string() });
                                }
                                emit(AgentEvent::BlockDone { block: block.clone(), kind: BlockKind::Text, text: format!("echo: {text}") });
                                emit(AgentEvent::Checkpoint { provider_message: format!("msg-{turn}") });
                                finish(&emit);
                            }
                        }
                    }
                    SessionInput::Shutdown => return,
                    _ => {}
                }
            }
        });
        SessionHandle { input }
    })
}

/// True the first time a prompt is seen in this test process; prompts are
/// unique per test, so parallel tests do not interfere.
fn first_time(prompt: &str) -> bool {
    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap();
    if seen.iter().any(|p| p == prompt) {
        return false;
    }
    seen.push(prompt.to_owned());
    true
}

fn finish(emit: &impl Fn(AgentEvent)) {
    emit(AgentEvent::TurnFinished {
        outcome: TurnOutcome::Completed,
        usage: Usage { input_tokens: 10, output_tokens: 5, context_tokens: 1000, context_window: 200_000, ..Default::default() },
        duration_ms: 3,
    });
}

struct Harness {
    engine: EngineHandle,
    events: EventRx,
    threads: std::collections::HashMap<ThreadId, Thread>,
    items: std::collections::HashMap<ItemId, Item>,
    settings: Settings,
    live: std::collections::HashMap<ThreadId, ThreadLive>,
    /// Every live-status event, in order.
    lives: Vec<(ThreadId, ThreadLive)>,
    _dir: Option<tempfile::TempDir>,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Self::open(dir.path().to_owned());
        h._dir = Some(dir);
        h
    }

    fn open(path: std::path::PathBuf) -> Self {
        Self::open_with(path, fake_launcher())
    }

    fn open_with(path: std::path::PathBuf, launcher: Launcher) -> Self {
        let engine = EngineHandle::start_with(EngineOptions { data_dir: path, probe_providers: false }, launcher).unwrap();
        let sub = engine.subscribe(0, 0).recv().unwrap();
        let snapshot = sub.snapshot.expect("fresh clients get a snapshot");
        Self {
            engine,
            events: sub.events,
            threads: snapshot.threads.into_iter().map(|t| (t.id, t)).collect(),
            items: Default::default(),
            settings: *snapshot.settings,
            live: snapshot.live.into_iter().collect(),
            lives: Vec::new(),
            _dir: None,
        }
    }

    fn call(&self, command: Command) -> Reply {
        self.engine.call(command).recv().unwrap().unwrap()
    }

    fn new_thread(&self) -> ThreadId {
        match self.call(Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false }) {
            Reply::Thread(id) => id,
            other => panic!("{other:?}"),
        }
    }

    fn send(&self, thread: ThreadId, text: &str) {
        self.call(Command::Send { thread, text: text.into(), attachments: vec![], steer: false });
    }

    /// Applies events until `done` holds or two seconds pass.
    fn wait(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        self.wait_for(what, Duration::from_secs(2), done);
    }

    /// [`Self::wait`] with its own limit, for steps that run git.
    fn wait_for(&mut self, what: &str, limit: Duration, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + limit;
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            match self.events.try_recv() {
                Ok(env) => self.apply(env.event),
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::ThreadUpserted(t) => {
                self.threads.insert(t.id, *t);
            }
            Event::ItemUpserted { item, .. } => {
                self.items.insert(item.id, *item);
            }
            Event::ItemRemoved { item, .. } => {
                self.items.remove(&item);
            }
            Event::SettingsChanged(settings) => self.settings = *settings,
            Event::ThreadLive { thread, live } => {
                self.live.insert(thread, (*live).clone());
                self.lives.push((thread, *live));
            }
            Event::ThreadRemoved(id) => {
                self.threads.remove(&id);
            }
            _ => {}
        }
    }

    /// Whether the thread's queue waits for Resume.
    fn queue_held(&self, id: ThreadId) -> bool {
        self.live.get(&id).is_some_and(|l| l.queue_held)
    }

    /// The latest state of a thread; a default until its first event lands.
    fn thread(&self, id: ThreadId) -> Thread {
        self.threads.get(&id).cloned().unwrap_or_default()
    }

    fn texts(&self, turn: u32) -> Vec<String> {
        let mut items: Vec<&Item> = self.items.values().filter(|i| i.turn == turn).collect();
        items.sort_by_key(|i| i.id);
        items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::User(m) => Some(format!("user: {}", m.text)),
                ItemBody::Assistant { text } => Some(format!("agent: {text}")),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_message_streams_a_reply_and_settles_the_turn() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "hi there");
    h.wait("turn to finish", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    assert_eq!(h.texts(1), vec!["user: hi there", "agent: echo: hi there"]);
    let t = h.thread(id);
    assert_eq!(t.title, "hi there");
    assert_eq!(t.session.as_deref(), Some("fake-session"));
    assert_eq!(t.usage.output_tokens, 5);
    assert_eq!(t.usage.context_fill(), Some(0.005));
    let end = h.items.values().find_map(|i| match &i.body {
        ItemBody::TurnEnd(s) => Some(s.clone()),
        _ => None,
    });
    assert_eq!(end.unwrap().provider_cursor.as_deref(), Some("msg-1"));
}

#[test]
fn messages_sent_during_a_turn_queue_and_run_next() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "slow");
    h.wait("slow turn to start", |h| h.thread(id).status == ThreadStatus::Running);
    h.send(id, "second");
    h.wait("message to queue", |h| h.thread(id).queued == 1);
    // Stop holds what was queued behind the stopped turn until Resume.
    h.call(Command::Interrupt { thread: id });
    h.wait("stopped turn to end, queue held", |h| {
        h.thread(id).status == ThreadStatus::Idle && h.thread(id).queued == 1 && h.queue_held(id)
    });
    std::thread::sleep(Duration::from_millis(50));
    while let Ok(env) = h.events.try_recv() {
        h.apply(env.event);
    }
    assert_eq!(h.thread(id).turns, 1, "the held message did not start on its own");
    h.call(Command::ResumeQueue { thread: id });
    h.wait("queued turn to finish", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    assert_eq!(h.thread(id).queued, 0);
    assert!(!h.queue_held(id));
    assert_eq!(h.texts(2), vec!["user: second", "agent: echo: second"]);
}

#[test]
fn a_held_queue_lets_new_messages_and_send_now_through() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "slow");
    h.wait("slow turn to start", |h| h.thread(id).status == ThreadStatus::Running);
    h.send(id, "first queued");
    h.send(id, "second queued");
    h.wait("two queued", |h| h.thread(id).queued == 2);
    h.call(Command::Interrupt { thread: id });
    h.wait("held", |h| h.thread(id).status == ThreadStatus::Idle && h.queue_held(id));
    // A new message is the user acting now: it runs, the held two wait.
    h.send(id, "fresh");
    h.wait("fresh turn ran", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    assert_eq!(h.thread(id).queued, 2);
    assert!(h.queue_held(id));
    // Send now takes one out of the hold; removing the last releases it.
    let mut queued: Vec<ItemId> = h.items.values().filter(|i| i.status == ItemStatus::Queued).map(|i| i.id).collect();
    queued.sort();
    h.call(Command::SteerQueued { thread: id, item: queued[0] });
    h.wait("sent now", |h| h.thread(id).turns == 3 && h.thread(id).status == ThreadStatus::Idle);
    assert!(h.queue_held(id), "one message still waits");
    h.call(Command::EditQueued { thread: id, item: queued[1], text: String::new() });
    h.wait("hold released", |h| h.thread(id).queued == 0 && !h.queue_held(id));
    // Nothing held: Resume is harmless, and a Stop with an empty queue holds nothing.
    h.call(Command::ResumeQueue { thread: id });
    h.send(id, "slow");
    h.wait("slow again", |h| h.thread(id).status == ThreadStatus::Running);
    h.call(Command::Interrupt { thread: id });
    h.wait("stopped", |h| h.thread(id).status == ThreadStatus::Idle);
    assert!(!h.queue_held(id));
}

#[test]
fn approvals_reach_the_inbox_and_the_answer_reaches_the_agent() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "ask");
    h.wait("request", |h| h.thread(id).status == ThreadStatus::Waiting);
    let pending = h.thread(id).pending.clone();
    assert_eq!(pending.len(), 1);
    assert!(matches!(pending[0].request.kind, RequestKind::Command { ref command, .. } if command == "cargo test"));
    h.call(Command::Resolve { thread: id, request: pending[0].request.id, decision: Decision::Allow });
    h.wait("turn to finish", |h| h.thread(id).status == ThreadStatus::Idle && h.thread(id).turns == 1);
    assert!(h.thread(id).pending.is_empty());
    assert_eq!(h.texts(1).last().unwrap(), "agent: decision: Allow");
    let request = h.items.values().find_map(|i| match &i.body {
        ItemBody::Request(r) => Some(r.clone()),
        _ => None,
    });
    assert_eq!(request.unwrap().resolution, Some(Decision::Allow));
}

#[test]
fn the_providers_own_choices_reach_the_card_and_a_choice_reaches_the_agent() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "ask-choices");
    h.wait("request", |h| h.thread(id).status == ThreadStatus::Waiting);
    let request = h.thread(id).pending[0].request.clone();
    let labels: Vec<&str> = request.choices.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["Yes", "Always allow npm test", "No"]);
    let decision = Decision::Choose { id: "forever".into() };
    assert_eq!(decision.kind(&request), ChoiceKind::AllowAlways);
    let unknown = Command::Resolve { thread: id, request: request.id, decision: Decision::Choose { id: "made-up".into() } };
    assert!(h.engine.call(unknown).recv().unwrap().is_err(), "a choice the agent didn't offer is refused");
    assert_eq!(h.thread(id).pending.len(), 1, "and the request still waits");
    h.call(Command::Resolve { thread: id, request: request.id, decision: decision.clone() });
    h.wait("turn to finish", |h| h.thread(id).status == ThreadStatus::Idle && h.thread(id).turns == 1);
    assert_eq!(h.texts(1).last().unwrap(), "agent: decision: Choose { id: \"forever\" }");
    let settled = h.items.values().find_map(|i| match &i.body {
        ItemBody::Request(r) => Some(r.clone()),
        _ => None,
    });
    assert_eq!(settled.unwrap().resolution, Some(decision), "the card records the choice, with the choices kept");
}

#[test]
fn always_allow_for_claude_code_without_its_suggestion_is_for_the_session() {
    for (provider, expected) in [(ProviderKind::Claude, Decision::AllowForSession), (ProviderKind::Codex, Decision::AllowAlways)] {
        let mut h = Harness::new();
        let config = ThreadConfig { provider, ..Default::default() };
        let Reply::Thread(id) = h.call(Command::CreateThread { project: None, config, worktree: false }) else { panic!() };
        h.send(id, "ask");
        h.wait("request", |h| h.thread(id).status == ThreadStatus::Waiting);
        let request = h.thread(id).pending[0].request.clone();
        assert!(request.choices.is_empty(), "the agent suggested nothing");
        h.call(Command::Resolve { thread: id, request: request.id, decision: Decision::AllowAlways });
        h.wait("turn to finish", |h| h.thread(id).status == ThreadStatus::Idle && h.thread(id).turns == 1);
        assert_eq!(h.texts(1).last().unwrap(), &format!("agent: decision: {expected:?}"), "{provider:?}");
        let settled = h.items.values().find_map(|i| match &i.body {
            ItemBody::Request(r) => Some(r.clone()),
            _ => None,
        });
        assert_eq!(settled.unwrap().resolution, Some(expected), "{provider:?}: the timeline says what it was");
    }
}

#[test]
fn a_guarded_request_turns_a_lasting_choice_into_the_providers_allow_once() {
    let mut h = Harness::new();
    let guard = GuardSettings { enabled: true, rules: vec![GuardRule::new("npm test", "Runs the tests")] };
    h.call(Command::Guard(Some(guard)));
    let id = h.new_thread();
    h.send(id, "ask-choices");
    h.wait("request", |h| h.thread(id).status == ThreadStatus::Waiting);
    let request = h.thread(id).pending[0].request.id;
    h.call(Command::Resolve { thread: id, request, decision: Decision::Choose { id: "forever".into() } });
    h.wait("turn to finish", |h| h.thread(id).status == ThreadStatus::Idle && h.thread(id).turns == 1);
    assert_eq!(h.texts(1).last().unwrap(), "agent: decision: Choose { id: \"once\" }");
}

/// Row 559: a subagent's approval is the parent thread's: it waits on it,
/// lists it, and the answer goes back through the parent's session; the
/// same holds for a subagent that went on in the background after its turn
/// ended.
#[test]
fn a_subagents_approval_reaches_the_parent_thread() {
    for prompt in ["subagent-ask", "background-ask"] {
        let mut h = Harness::new();
        let id = h.new_thread();
        h.send(id, prompt);
        h.wait("the subagent's request", |h| !h.thread(id).pending.is_empty());
        let thread = h.thread(id);
        assert_eq!(thread.status, ThreadStatus::Waiting, "{prompt}: the parent waits on its subagent's approval");
        assert!(matches!(&thread.pending[0].request.kind, RequestKind::Command { reason, .. } if reason == "From the subagent"));
        // The parent's card names the subagent asking ("from Run the tests").
        let request = thread.pending[0].request.id;
        h.wait("who asks", |h| h.live.get(&id).is_some_and(|l| l.request_origins.iter().any(|o| o.request == request)));
        assert_eq!(h.live[&id].request_origins[0].from, "Run the tests", "{prompt}");
        let task_running = h.items.values().any(|i| matches!(&i.body, ItemBody::Tool(c) if c.kind == ToolKind::Task) && i.status == ItemStatus::Streaming);
        assert!(task_running, "{prompt}: the subagent card still runs");
        h.call(Command::Resolve { thread: id, request: thread.pending[0].request.id, decision: Decision::Allow });
        h.wait("the subagent to finish", |h| {
            h.items.values().any(|i| matches!(&i.body, ItemBody::Tool(c) if c.kind == ToolKind::Task && c.output == "subagent got Allow"))
        });
        h.wait("the parent to settle", |h| h.thread(id).pending.is_empty() && h.thread(id).status == ThreadStatus::Idle);
        h.wait("the origin to go", |h| h.live.get(&id).is_none_or(|l| l.request_origins.is_empty()));
    }
}

/// Stop on one task: the engine names its call to the agent, and the
/// card ends as stopped while the thread stays idle.
#[test]
fn one_background_task_can_be_stopped() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "background-stop");
    h.wait("the turn to end with the task running", |h| {
        h.thread(id).status == ThreadStatus::Idle
            && h.items.values().any(|i| matches!(&i.body, ItemBody::Tool(c) if c.kind == ToolKind::Task) && i.status == ItemStatus::Streaming)
    });
    let task = h.items.values().find(|i| matches!(&i.body, ItemBody::Tool(c) if c.kind == ToolKind::Task)).map(|i| i.id).unwrap();
    h.call(Command::StopTask { thread: id, item: task });
    h.wait("the task to stop", |h| h.items.get(&task).is_some_and(|i| i.status == ItemStatus::Cancelled));
    let again = h.engine.call(Command::StopTask { thread: id, item: task }).recv().unwrap();
    assert!(again.is_err(), "a stopped task can't be stopped again: {again:?}");
}

#[test]
fn compacting_is_a_live_state_of_the_turn() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "compact");
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let states: Vec<bool> = h.lives.iter().filter(|(t, _)| *t == id).map(|(_, l)| l.compacting).collect();
    let on = states.iter().position(|c| *c).expect("compacting was published");
    assert!(states[on..].contains(&false), "and cleared: {states:?}");
    assert!(!states.last().unwrap(), "{states:?}");
    // The compaction stays in the timeline as a row with its sizes.
    let row = h.items.values().find_map(|i| match &i.body {
        ItemBody::Lifecycle(l @ Lifecycle::Compacted { .. }) => Some(l.clone()),
        _ => None,
    });
    assert_eq!(row, Some(Lifecycle::Compacted { before: 120_000, after: 4_000, auto: false }));
    assert_eq!(row.unwrap().label(), "Conversation compacted: 120K → 4K tokens");
}

#[test]
fn cancelling_auto_resume_stops_waiting_and_keeps_the_queue() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "limited once");
    h.wait("the limit", |h| matches!(h.thread(id).status, ThreadStatus::RateLimited { .. }));
    h.send(id, "then this");
    h.wait("the message to queue", |h| h.thread(id).queued == 1);
    h.call(Command::CancelAutoResume { thread: id });
    h.wait("idle", |h| h.thread(id).status == ThreadStatus::Idle);
    assert_eq!(h.thread(id).queued, 1, "the queue waits for you");
    let refused = h.engine.call(Command::CancelAutoResume { thread: id }).recv().unwrap();
    assert!(refused.is_err(), "nothing to cancel any more");
}

#[test]
fn an_agent_crash_fails_the_turn_with_its_error() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "crash");
    h.wait("failure", |h| matches!(h.thread(id).status, ThreadStatus::Failed { .. }));
    assert_eq!(h.thread(id).status, ThreadStatus::Failed { message: "boom".into() });
    assert!(h.items.values().any(|i| matches!(&i.body, ItemBody::Notice { text, .. } if text == "boom")));
}

#[test]
fn history_survives_a_restart_and_stays_unloaded_until_opened() {
    let dir = tempfile::tempdir().unwrap();
    let id;
    {
        let mut h = Harness::open(dir.path().to_owned());
        id = h.new_thread();
        h.send(id, "persist me");
        h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
        h.engine.shutdown();
    }
    let h = Harness::open(dir.path().to_owned());
    assert_eq!(h.thread(id).title, "persist me");
    match h.call(Command::OpenThread { id }) {
        Reply::Timeline { items, .. } => {
            let texts: Vec<_> = items
                .iter()
                .filter_map(|i| match &i.body {
                    ItemBody::Assistant { text } => Some(text.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(texts, vec!["echo: persist me"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn editing_an_earlier_message_replaces_the_rest_of_the_thread() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "first");
    h.wait("turn 1", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    h.send(id, "second");
    h.wait("turn 2", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    let second = h
        .items
        .values()
        .find(|i| matches!(&i.body, ItemBody::User(m) if m.text == "second"))
        .unwrap()
        .id;
    h.call(Command::EditAndResend { thread: id, item: second, text: "rewritten".into(), attachments: Vec::new() });
    h.wait("replacement turn", |h| {
        h.thread(id).status == ThreadStatus::Idle && h.texts(2).contains(&"agent: echo: rewritten".to_string())
    });
    assert_eq!(h.texts(2), vec!["user: rewritten", "agent: echo: rewritten"]);
    assert_eq!(h.texts(1), vec!["user: first", "agent: echo: first"]);
}

#[test]
fn editing_a_message_keeps_its_attachments_and_an_archived_thread_refuses_before_removing_anything() {
    let mut h = Harness::new();
    let id = h.new_thread();
    let Reply::Blob(file) = h.call(Command::PutBlob { name: "notes.txt".into(), mime: "text/plain".into(), data: b"hello".to_vec() })
    else {
        panic!()
    };
    h.call(Command::Send { thread: id, text: "read this".into(), attachments: vec![file.clone()], steer: false });
    h.wait("turn 1", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let first = h.items.values().find(|i| matches!(&i.body, ItemBody::User(_))).unwrap().id;
    h.call(Command::EditAndResend { thread: id, item: first, text: "read this, carefully".into(), attachments: vec![file.clone()] });
    h.wait("replacement turn", |h| h.thread(id).status == ThreadStatus::Idle && h.texts(1).len() == 2 && h.texts(1)[0] == "user: read this, carefully");
    let sent = h.items.values().find_map(|i| match &i.body {
        ItemBody::User(m) => Some(m.clone()),
        _ => None,
    });
    assert_eq!(sent.unwrap().attachments, vec![file.clone()], "the attachment went with the edit");

    // Archived: refused, and the thread is left as it was.
    h.call(Command::UpdateThread { id, patch: ThreadPatch { archived: Some(true), ..Default::default() } });
    let before = h.items.len();
    let edited = h.items.values().find(|i| matches!(&i.body, ItemBody::User(_))).unwrap().id;
    let refused = h
        .engine
        .call(Command::EditAndResend { thread: id, item: edited, text: "again".into(), attachments: vec![file] })
        .recv()
        .unwrap();
    assert!(refused.unwrap_err().contains("archived"));
    h.wait("the archive", |h| h.thread(id).archived);
    while let Ok(env) = h.events.try_recv() {
        h.apply(env.event);
    }
    assert_eq!(h.items.len(), before, "nothing was removed");
}

#[test]
fn search_finds_text_in_loaded_and_unloaded_threads() {
    let mut h = Harness::new();
    let a = h.new_thread();
    h.send(a, "needle in thread a");
    h.wait("turn a", |h| h.thread(a).turns == 1 && h.thread(a).status == ThreadStatus::Idle);
    h.call(Command::CloseThread { id: a });
    let b = h.new_thread();
    h.send(b, "another NEEDLE");
    h.wait("turn b", |h| h.thread(b).turns == 1 && h.thread(b).status == ThreadStatus::Idle);
    let Reply::SearchHits(hits) = h.call(Command::Search { query: "needle".into(), limit: 10 }) else { panic!() };
    let threads: std::collections::HashSet<ThreadId> = hits.iter().map(|h| h.thread).collect();
    assert!(threads.contains(&a) && threads.contains(&b), "{hits:?}");
    assert!(hits.iter().any(|h| h.excerpt.contains("needle in thread a")));
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = std::process::Command::new("git").args(args).current_dir(dir).status().unwrap().success();
    assert!(ok, "git {args:?}");
}

/// A project that is not a git repository still gets checkpoints, a turn
/// diff and undo (through a shadow repository), and stays free of `.git`.
#[test]
fn a_project_without_git_gets_checkpoints_diffs_and_undo() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("before.txt"), "already here
").unwrap();
    let mut h = Harness::new();
    let Reply::Project(project) = h.call(Command::AddProject { path: folder.path().display().to_string() }) else { panic!() };
    let Reply::Thread(id) =
        h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    h.send(id, "write");
    // The first turn creates the shadow repository and two snapshots: real
    // git work, slow on a loaded machine.
    let git = Duration::from_secs(20);
    h.wait_for("turn", git, |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    h.wait_for("checkpoint", git, |h| {
        h.items.values().any(|i| matches!(&i.body, ItemBody::TurnEnd(s) if s.checkpoint.is_some() && s.base_checkpoint.is_some()))
    });
    let Reply::Diff(patch) = h.call(Command::Diff { thread: id, scope: DiffScope::Turn(1) }) else { panic!() };
    assert!(patch.contains("written-by-agent.txt") && patch.contains("+hello"), "{patch}");
    assert!(!patch.contains("before.txt"), "{patch}");
    h.call(Command::RestoreCheckpoint { thread: id, turn: 1 });
    assert!(!folder.path().join("written-by-agent.txt").exists(), "undo removes the turn's file");
    assert!(folder.path().join("before.txt").exists());
    assert!(!folder.path().join(".git").exists(), "the folder never becomes a repository");
}

#[test]
fn a_turns_diff_shows_exactly_what_the_turn_changed() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    git(repo.path(), &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init"]);
    std::fs::write(repo.path().join("before.txt"), "already here
").unwrap();

    let mut h = Harness::new();
    let Reply::Project(project) = h.call(Command::AddProject { path: repo.path().display().to_string() }) else { panic!() };
    let Reply::Thread(id) =
        h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    h.send(id, "write");
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    // The snapshot after the turn lands asynchronously.
    h.wait("checkpoint", |h| {
        h.items.values().any(|i| matches!(&i.body, ItemBody::TurnEnd(s) if s.checkpoint.is_some()))
    });
    let summary = h
        .items
        .values()
        .find_map(|i| match &i.body {
            ItemBody::TurnEnd(s) => Some(s.clone()),
            _ => None,
        })
        .unwrap();
    let paths: Vec<&str> = summary.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["written-by-agent.txt"], "untouched pre-existing files are not the turn's");

    let Reply::Diff(patch) = h.call(Command::Diff { thread: id, scope: DiffScope::Turn(1) }) else { panic!() };
    assert!(patch.contains("written-by-agent.txt") && patch.contains("+hello"), "{patch}");
    assert!(!patch.contains("before.txt"), "{patch}");

    // Undo the turn: back to how the files were before it.
    h.call(Command::RestoreCheckpoint { thread: id, turn: 1 });
    assert!(!repo.path().join("written-by-agent.txt").exists(), "undo removes the turn's file");
    assert!(repo.path().join("before.txt").exists(), "files from before the turn stay");
    std::fs::write(repo.path().join("written-by-agent.txt"), "hello
").unwrap();

    // Revert the turn's file through its patch.
    let file = orbit_proto::diff::parse(&patch).remove(0);
    h.call(Command::RevertPatch { thread: id, patch: orbit_proto::file_patch(&file) });
    assert!(!repo.path().join("written-by-agent.txt").exists());
}

#[test]
fn terminals_round_trip_through_the_engine() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let Reply::Terminal(term) =
        h.call(Command::OpenTerminal { cwd: dir.path().display().to_string(), cols: 80, rows: 24 })
    else {
        panic!()
    };
    // ConPTY waits for a cursor-position reply before it shows output.
    h.call(Command::TerminalInput { term, data: b"[1;1R".to_vec() });
    h.call(Command::TerminalInput { term, data: b"echo orbit-term-ok
".to_vec() });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains("orbit-term-ok") {
        assert!(Instant::now() < deadline, "no echo; got {:?}", String::from_utf8_lossy(&seen));
        match h.events.try_recv() {
            Ok(Envelope { event: Event::TerminalOutput { term: t, data }, .. }) if t == term => seen.extend(data),
            Ok(env) => h.apply(env.event),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    h.call(Command::CloseTerminal { term });
}

#[test]
fn settings_persist_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::default();
    settings.appearance.mode = ColorMode::Dark;
    settings.appearance.chat_width = ChatWidth::Wide;
    settings.composer.submit = SubmitKey::ModEnter;
    settings.workspace.worktree_root = dir.path().join("trees").display().to_string();
    // Sanitized on the way in: a new thread never defaults to full access.
    settings.agents.default_access = Access::Full;
    {
        let mut h = Harness::open(dir.path().to_owned());
        assert_eq!(h.settings, Settings::default());
        h.call(Command::UpdateSettings { settings: Box::new(settings.clone()) });
        h.wait("settings", |h| h.settings.composer.submit == SubmitKey::ModEnter);
        assert_eq!(h.settings.agents.default_access, Access::AutoEdit);
        h.engine.shutdown();
    }
    let h = Harness::open(dir.path().to_owned());
    assert_eq!(h.settings, settings.sanitized());
}

#[test]
fn a_provider_binary_override_reaches_the_session() {
    let (specs, launched) = std::sync::mpsc::channel::<SessionSpec>();
    let mut inner = fake_launcher();
    let launcher: Launcher = Box::new(move |kind, spec, events| {
        let _ = specs.send(spec.clone());
        inner(kind, spec, events)
    });
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::open_with(dir.path().to_owned(), launcher);
    let mut settings = Settings::default();
    let claude = settings.provider_mut(ProviderKind::Claude);
    claude.binary = "/opt/agents/claude".into();
    claude.env.push(EnvVar::new("CLAUDE_CONFIG_DIR", "/tmp/claude-home"));
    h.call(Command::UpdateSettings { settings: Box::new(settings) });

    let id = h.new_thread();
    h.send(id, "hello");
    let spec = launched.recv_timeout(Duration::from_secs(2)).expect("a session starts");
    assert_eq!(spec.binary, Some(std::path::PathBuf::from("/opt/agents/claude")));
    assert!(spec.env.contains(&("CLAUDE_CONFIG_DIR".to_owned(), "/tmp/claude-home".to_owned())), "{:?}", spec.env);
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
}

#[test]
fn settle_snooze_and_wake() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.call(Command::UpdateThread { id, patch: ThreadPatch { pinned: Some(true), ..Default::default() } });
    h.call(Command::UpdateThread { id, patch: ThreadPatch { settled: Some(true), ..Default::default() } });
    h.wait("settled", |h| h.thread(id).settled_ms.is_some());
    assert!(!h.thread(id).pinned, "settling unpins");

    // A message brings a settled thread back.
    h.send(id, "hi");
    h.wait("unsettled", |h| h.thread(id).settled_ms.is_none() && h.thread(id).turns == 1);

    // A snooze ends by itself and marks the thread as woken.
    let until = now_ms() + 300;
    h.call(Command::UpdateThread { id, patch: ThreadPatch { snooze_until: Some(Some(until)), ..Default::default() } });
    h.wait("snoozed", |h| h.thread(id).snoozed_until == Some(until));
    h.wait("woke", |h| h.thread(id).snoozed_until.is_none() && h.thread(id).woke);

    // A request wakes a snoozed thread early.
    h.call(Command::UpdateThread {
        id,
        patch: ThreadPatch { snooze_until: Some(Some(now_ms() + 3_600_000)), ..Default::default() },
    });
    h.wait("snoozed again", |h| h.thread(id).snoozed_until.is_some());
    h.send(id, "ask");
    h.wait("woken by the request", |h| h.thread(id).status == ThreadStatus::Waiting && h.thread(id).snoozed_until.is_none());
}

#[test]
fn a_worktree_thread_queues_until_its_worktree_is_ready() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "hi\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "init"]);

    let mut h = Harness::new();
    let Reply::Project(project) = h.call(Command::AddProject { path: repo.path().display().to_string() }) else { panic!() };
    let Reply::Thread(id) =
        h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: true })
    else {
        panic!()
    };
    // Sent before the worktree exists: queued, then run in the worktree.
    h.send(id, "write");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !(h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle) {
        assert!(Instant::now() < deadline, "worktree turn never ran: {:?}", h.thread(id).status);
        match h.events.try_recv() {
            Ok(env) => h.apply(env.event),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    let worktree = h.thread(id).workspace.worktree.clone().expect("worktree path");
    assert!(std::path::Path::new(&worktree).join("written-by-agent.txt").exists(), "the agent ran in the worktree");
    assert!(!repo.path().join("written-by-agent.txt").exists(), "the main checkout is untouched");
    assert!(h.thread(id).workspace.branch.as_deref().is_some_and(|b| b.starts_with("orbit/")));

    // The agent's file is uncommitted: only the delete dialog's explicit
    // choice takes it (the policy alone would keep the worktree).
    h.call(Command::DeleteThreadWith { id, worktree: true });
    let deadline = Instant::now() + Duration::from_secs(20);
    while std::path::Path::new(&worktree).exists() {
        assert!(Instant::now() < deadline, "worktree was not removed");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_restart_closes_unanswerable_requests_and_holds_queued_messages() {
    let dir = tempfile::tempdir().unwrap();
    let id;
    {
        let mut h = Harness::open(dir.path().to_owned());
        id = h.new_thread();
        h.send(id, "ask");
        h.wait("request", |h| h.thread(id).status == ThreadStatus::Waiting);
        h.send(id, "after the restart");
        h.wait("queued", |h| h.thread(id).queued == 1);
        h.engine.shutdown();
    }
    let mut h = Harness::open(dir.path().to_owned());
    // The request is closed (its session is gone) and the queued message
    // waits for the user to resume it.
    h.wait("queue held after the restart", |h| h.thread(id).pending.is_empty() && h.queue_held(id));
    assert_eq!(h.thread(id).queued, 1);
    h.call(Command::ResumeQueue { thread: id });
    h.wait("queued message ran", |h| {
        h.thread(id).pending.is_empty() && h.thread(id).queued == 0 && h.thread(id).status == ThreadStatus::Idle && h.thread(id).turns == 2
    });
    let Reply::Timeline { items, .. } = h.call(Command::OpenThread { id }) else { panic!() };
    assert!(items.iter().any(|i| matches!(&i.body, ItemBody::Request(r) if matches!(r.resolution, Some(Decision::Deny { .. })))));
    assert!(items.iter().any(|i| matches!(&i.body, ItemBody::Assistant { text } if text == "echo: after the restart")));
}

#[test]
fn a_restart_keeps_the_queue_of_a_rate_limited_thread_until_the_reset() {
    let dir = tempfile::tempdir().unwrap();
    let id;
    {
        let mut h = Harness::open(dir.path().to_owned());
        id = h.new_thread();
        // The fake reports no reset time, so no timer retries it by itself.
        h.send(id, "limited-restart");
        h.wait("limit", |h| matches!(h.thread(id).status, ThreadStatus::RateLimited { .. }));
        h.send(id, "behind the limit");
        h.wait("queued", |h| h.thread(id).queued == 1);
        h.engine.shutdown();
    }
    let mut h = Harness::open(dir.path().to_owned());
    // Give recovery time to (wrongly) send the queue.
    std::thread::sleep(Duration::from_millis(150));
    while let Ok(env) = h.events.try_recv() {
        h.apply(env.event);
    }
    assert!(matches!(h.thread(id).status, ThreadStatus::RateLimited { .. }), "{:?}", h.thread(id).status);
    assert_eq!(h.thread(id).queued, 1, "the queue waits for the reset");
    assert!(!h.queue_held(id), "and sends after it, with nothing to resume");
    assert_eq!(h.thread(id).turns, 1);
    // When the limit lifts (here: Retry now), the limited turn runs, then the queue.
    h.call(Command::Retry { thread: id });
    h.wait("queue sent after the retry", |h| {
        h.thread(id).queued == 0 && h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle
    });
    let Reply::Timeline { items, .. } = h.call(Command::OpenThread { id }) else { panic!() };
    assert!(items.iter().any(|i| matches!(&i.body, ItemBody::Assistant { text } if text == "echo: limited-restart")));
    assert!(items.iter().any(|i| matches!(&i.body, ItemBody::Assistant { text } if text == "echo: behind the limit")));
}

#[test]
fn archived_threads_refuse_messages() {
    let h = Harness::new();
    let id = h.new_thread();
    h.call(Command::UpdateThread { id, patch: ThreadPatch { archived: Some(true), ..Default::default() } });
    let result = h.engine.call(Command::Send { thread: id, text: "hi".into(), attachments: vec![], steer: false }).recv().unwrap();
    assert!(result.unwrap_err().contains("archived"));
}

#[test]
fn switching_provider_starts_a_fresh_session() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "hello");
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    assert!(h.thread(id).session.is_some());
    let config = ThreadConfig { provider: ProviderKind::Codex, ..Default::default() };
    h.call(Command::UpdateThread { id, patch: ThreadPatch { config: Some(config), ..Default::default() } });
    h.wait("session cleared and the context handed off", |h| {
        h.thread(id).session.is_none()
            && h.thread(id).config.provider == ProviderKind::Codex
            && h.items.values().any(|i| matches!(&i.body, ItemBody::Handoff(x) if x.from == "Claude Code" && x.to == "Codex"))
    });
    // The new session's first prompt carries the earlier conversation.
    h.send(id, "next");
    h.wait("the handoff reaches the new agent", |h| {
        h.texts(2).iter().any(|t| {
            t.starts_with("agent: echo: [Context handed off from Claude Code]")
                && t.contains("User: hello")
                && t.ends_with("The user's new message:\n\nnext")
        })
    });
    // Only once.
    h.send(id, "again");
    h.wait("a plain third prompt", |h| h.texts(3).iter().any(|t| t == "agent: echo: again"));
}

/// A launcher that answers every prompt with `answer(prompt)` and records
/// each session's spec.
fn scripted_launcher(
    answer: fn(&str) -> String,
    specs: std::sync::Arc<std::sync::Mutex<Vec<SessionSpec>>>,
) -> Launcher {
    Box::new(move |_kind, spec, events| {
        let (input, rx) = mpsc::bounded_blocking_async::<SessionInput>(64);
        let thread = spec.thread;
        specs.lock().unwrap().push(spec);
        tokio::spawn(async move {
            let emit = |e: AgentEvent| {
                let _ = events.send((thread, e));
            };
            emit(AgentEvent::Ready { session_id: format!("s-{}", thread.0), model: None });
            while let Ok(msg) = rx.recv().await {
                match msg {
                    SessionInput::Prompt { text, .. } => {
                        emit(AgentEvent::TurnStarted { prompt: Some("p".into()) });
                        emit(AgentEvent::BlockDone { block: "b".into(), kind: BlockKind::Text, text: answer(&text) });
                        finish(&emit);
                    }
                    SessionInput::Shutdown => return,
                    _ => {}
                }
            }
        });
        SessionHandle { input }
    })
}

fn titles(prompt: &str) -> String {
    if prompt.starts_with("Write a title") { "Title: \"Fix the login bug.\"".into() } else { format!("echo: {prompt}") }
}

fn linked_titles(prompt: &str) -> String {
    match prompt.starts_with("Write a title") {
        true if prompt.contains("<linked>\nhttps://github.com/acme/api/issues/12: unavailable") => "Title: From the linked issue".into(),
        true => "Title: Without the link".into(),
        false => format!("echo: {prompt}"),
    }
}

#[test]
fn issue_addresses_in_the_first_message_reach_the_title_prompt() {
    let specs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::open_with(dir.path().to_owned(), scripted_launcher(linked_titles, specs));
    let id = h.new_thread();
    h.send(id, "please fix https://github.com/acme/api/issues/12.");
    h.wait_for("a generated title", Duration::from_secs(5), |h| h.thread(id).title == "From the linked issue");
}

#[test]
fn the_first_turn_earns_a_generated_title_unless_renamed() {
    let specs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::open_with(dir.path().to_owned(), scripted_launcher(titles, specs.clone()));
    let id = h.new_thread();
    h.send(id, "the login form throws on submit");
    h.wait("a generated title", |h| h.thread(id).title == "Fix the login bug");
    // The title run was a throwaway read-only session, not the thread's.
    let specs = specs.lock().unwrap();
    assert!(specs.iter().any(|s| s.thread != id && s.config.access == Access::Readonly));
    drop(specs);

    // A thread the user renamed before the turn ended keeps its name.
    let other = h.new_thread();
    h.send(other, "second thread");
    h.call(Command::UpdateThread { id: other, patch: ThreadPatch { title: Some("Mine".into()), ..Default::default() } });
    h.wait("turn", |h| h.thread(other).turns == 1 && h.thread(other).status == ThreadStatus::Idle);
    std::thread::sleep(Duration::from_millis(100));
    h.wait("events", |_| true);
    while let Ok(env) = h.events.try_recv() {
        h.apply(env.event);
    }
    assert_eq!(h.thread(other).title, "Mine");
}

#[test]
fn generate_text_writes_commit_messages_with_the_threads_agent() {
    let specs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::open_with(dir.path().to_owned(), scripted_launcher(|p| format!("```\n{}\n```", p.lines().next().unwrap_or("")), specs));
    let id = h.new_thread();
    let reply = h.call(Command::GenerateText { thread: Some(id), task: TextTask::CommitMessage, input: "diff --git a/x b/x".into() });
    let Reply::Text(text) = reply else { panic!("{reply:?}") };
    assert!(text.starts_with("Write a git commit message"), "{text}");
    assert!(!text.contains("```"), "fences are stripped: {text}");
}

#[test]
fn clear_starts_a_fresh_session_in_the_same_thread() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "hello");
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    assert!(h.thread(id).session.is_some());
    h.send(id, "  /clear ");
    h.wait("fresh session", |h| {
        h.thread(id).session.is_none()
            && h.items.values().any(|i| matches!(&i.body, ItemBody::Lifecycle(Lifecycle::NewSession)))
    });
    assert!(!h.items.values().any(|i| matches!(&i.body, ItemBody::User(m) if m.text.contains("/clear"))), "/clear never reaches the agent");
    assert_eq!(h.thread(id).turns, 1, "no turn was started");
    h.send(id, "after");
    h.wait("the next message starts a new session", |h| h.thread(id).session.is_some() && h.thread(id).turns == 2);
}

#[test]
fn a_clear_can_be_taken_back_until_the_next_message() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "hello");
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let session = h.thread(id).session.clone();
    let is_fresh = |h: &Harness| h.live.get(&id).is_some_and(|l| l.fresh_session);
    let notices = |h: &Harness| h.items.values().filter(|i| matches!(&i.body, ItemBody::Lifecycle(Lifecycle::NewSession))).count();
    h.call(Command::NewSession { thread: id });
    h.wait("the fresh session is announced", |h| is_fresh(h) && h.thread(id).session.is_none() && notices(h) == 1);
    // Keep the current session: the old one comes back, the divider goes.
    h.call(Command::KeepSession { thread: id });
    h.wait("kept", |h| !is_fresh(h) && h.thread(id).session == session && notices(h) == 0);
    assert!(h.engine.call(Command::KeepSession { thread: id }).recv().unwrap().is_err(), "nothing left to take back");
    // Once a message starts the fresh session, there is no way back.
    h.call(Command::NewSession { thread: id });
    h.wait("fresh again", is_fresh);
    h.send(id, "after");
    h.wait("the fresh session is used", |h| !is_fresh(h) && h.thread(id).turns == 2);
    assert!(h.engine.call(Command::KeepSession { thread: id }).recv().unwrap().is_err());
}

#[test]
fn the_agents_goal_is_live_state_of_the_thread() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "goal all tests pass");
    let goal = |h: &Harness| h.live.get(&id).and_then(|l| l.goal.clone());
    h.wait("the goal shows", |h| goal(h).is_some_and(|g| g.objective == "all tests pass" && g.tokens_used == 1_200));
    // A fresh client gets it in its snapshot.
    let snapshot = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap();
    let live = snapshot.live.iter().find(|(t, _)| *t == id).map(|(_, l)| l.goal.clone());
    assert_eq!(live.flatten().map(|g| g.objective), Some("all tests pass".to_owned()));
    h.wait("the turn ends", |h| h.thread(id).status == ThreadStatus::Idle);
    h.send(id, "goal clear");
    h.wait("the goal is gone", |h| goal(h).is_none() && h.thread(id).turns == 2);
}

#[test]
fn restarting_the_agent_keeps_the_conversation_and_resumes_it() {
    let specs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::open_with(dir.path().to_owned(), scripted_launcher(|p| format!("echo: {p}"), specs.clone()));
    let id = h.new_thread();
    h.send(id, "hello");
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let session = h.thread(id).session.clone();
    assert!(session.is_some());
    h.call(Command::RestartSession { thread: id });
    h.wait("the restart notice", |h| {
        h.items.values().any(|i| matches!(&i.body, ItemBody::Notice { text, .. } if text.starts_with("Restarted the agent")))
    });
    assert_eq!(h.thread(id).session, session, "the session id is kept");
    assert_eq!(specs.lock().unwrap().iter().filter(|s| s.thread == id).count(), 1, "nothing starts until the next message");
    h.send(id, "after");
    h.wait("the next turn", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    let specs = specs.lock().unwrap();
    let ours: Vec<&SessionSpec> = specs.iter().filter(|s| s.thread == id).collect();
    assert_eq!(ours.len(), 2, "a new process");
    assert_eq!(ours[1].resume, session, "which resumes the same conversation");
}

#[test]
fn restarting_during_a_turn_stops_it_first() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "stuck");
    h.wait("turn to start", |h| h.thread(id).status == ThreadStatus::Running);
    // Let the agent's first events land, as Force stop's test does.
    std::thread::sleep(Duration::from_millis(50));
    h.call(Command::RestartSession { thread: id });
    h.wait("stopped", |h| h.thread(id).status == ThreadStatus::Idle && !h.turn_ends(1).is_empty());
    assert!(h.turn_ends(1)[0].interrupted);
    h.send(id, "after");
    h.wait("next turn", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    // Archived threads have nothing to restart.
    h.call(Command::UpdateThread { id, patch: ThreadPatch { archived: Some(true), ..Default::default() } });
    let refused = h.engine.call(Command::RestartSession { thread: id }).recv().unwrap();
    assert!(refused.unwrap_err().contains("archived"));
}

#[test]
fn a_second_account_runs_with_its_own_config_dir_and_hands_off() {
    let specs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::open_with(dir.path().to_owned(), scripted_launcher(|p| format!("echo: {p}"), specs.clone()));
    let mut settings = h.settings.clone();
    settings.provider_mut(ProviderKind::Claude).env.push(EnvVar::new("HTTPS_PROXY", "http://proxy"));
    settings.agents.instances.push(ProviderInstance {
        id: "claude-work".into(),
        kind: ProviderKind::Claude,
        name: "Claude (work)".into(),
        enabled: true,
        config_dir: "/home/u/.claude-work".into(),
        ..Default::default()
    });
    settings.agents.generate_titles = false;
    h.call(Command::UpdateSettings { settings: Box::new(settings) });
    let id = h.new_thread();
    h.send(id, "hello");
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let work = ThreadConfig { instance: "claude-work".into(), ..Default::default() };
    h.call(Command::UpdateThread { id, patch: ThreadPatch { config: Some(work), ..Default::default() } });
    h.wait("handoff to the work account", |h| {
        h.items.values().any(|i| matches!(&i.body, ItemBody::Handoff(x) if x.to == "Claude (work)"))
    });
    h.send(id, "next");
    h.wait("second turn", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    let specs = specs.lock().unwrap();
    let last = specs.iter().rev().find(|s| s.thread == id).unwrap();
    assert_eq!(last.config.instance_id(), "claude-work");
    assert!(last.env.contains(&("CLAUDE_CONFIG_DIR".into(), "/home/u/.claude-work".into())), "{:?}", last.env);
    assert!(last.env.contains(&("HTTPS_PROXY".into(), "http://proxy".into())), "the runtime's settings apply too");
    assert!(last.resume.is_none(), "another account cannot resume the first one's session");
    let first = specs.iter().find(|s| s.thread == id).unwrap();
    assert!(!first.env.iter().any(|(k, _)| k == "CLAUDE_CONFIG_DIR"));
}

#[test]
fn drafts_persist_across_restarts_and_go_with_their_thread() {
    let dir = tempfile::tempdir().unwrap();
    let id;
    {
        let h = Harness::open(dir.path().to_owned());
        id = h.new_thread();
        let draft = Draft { text: "Half a thought".into(), ..Default::default() };
        h.call(Command::SaveDraft { target: DraftTarget::Thread(id), draft });
        h.call(Command::SaveDraft { target: DraftTarget::Home, draft: Draft { text: "Next idea".into(), ..Default::default() } });
        h.engine.shutdown();
    }
    let h = Harness::open(dir.path().to_owned());
    let snapshot = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap();
    let drafts: std::collections::HashMap<DraftTarget, Draft> = snapshot.drafts.into_iter().collect();
    assert_eq!(drafts[&DraftTarget::Thread(id)].text, "Half a thought");
    assert!(drafts[&DraftTarget::Thread(id)].updated_ms > 0);
    assert_eq!(drafts[&DraftTarget::Home].text, "Next idea");

    // Saving the same text again is free; clearing removes it.
    let sub = h.engine.subscribe(0, 0).recv().unwrap();
    h.call(Command::SaveDraft { target: DraftTarget::Home, draft: Draft { text: "Next idea".into(), ..Default::default() } });
    h.call(Command::SaveDraft { target: DraftTarget::Home, draft: Draft::default() });
    std::thread::sleep(Duration::from_millis(50));
    let mut saved = Vec::new();
    while let Ok(env) = sub.events.try_recv() {
        if let Event::DraftSaved { target, draft } = env.event {
            saved.push((target, draft.text));
        }
    }
    assert_eq!(saved, vec![(DraftTarget::Home, String::new())]);

    h.call(Command::DeleteThread { id });
    let snapshot = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap();
    assert!(snapshot.drafts.is_empty());
    let gone = h.engine.call(Command::SaveDraft { target: DraftTarget::Thread(id), draft: Draft::default() }).recv().unwrap();
    assert!(gone.is_err());
}

#[test]
fn the_stash_keeps_prompts_with_their_attachments_across_restarts_and_refuses_when_full() {
    let dir = tempfile::tempdir().unwrap();
    let stashed = |h: &Harness| -> Vec<(u64, Draft)> {
        let snapshot = h.engine.subscribe(0, 0).recv().unwrap().snapshot.unwrap();
        let mut out: Vec<(u64, Draft)> = snapshot
            .drafts
            .into_iter()
            .filter_map(|(target, draft)| match target {
                DraftTarget::Stash(id) => Some((id, draft)),
                _ => None,
            })
            .collect();
        out.sort_by_key(|(id, _)| *id);
        out
    };
    {
        let h = Harness::open(dir.path().to_owned());
        let blob = match h.call(Command::PutBlob { name: "notes.txt".into(), mime: "text/plain".into(), data: b"keep me".to_vec() }) {
            Reply::Blob(attachment) => attachment,
            other => panic!("{other:?}"),
        };
        let first = Draft { text: "Idea 1".into(), attachments: vec![blob.clone()], updated_ms: 0 };
        h.call(Command::SaveDraft { target: DraftTarget::Stash(1), draft: first });
        for n in 2..=(MAX_STASHED as u64) {
            let draft = Draft { text: format!("Idea {n}"), ..Default::default() };
            h.call(Command::SaveDraft { target: DraftTarget::Stash(n), draft });
        }
        // Full: one more is refused, and nothing already stashed goes.
        let more = Draft { text: "One too many".into(), ..Default::default() };
        let refused = h.engine.call(Command::SaveDraft { target: DraftTarget::Stash(1_000), draft: more }).recv().unwrap();
        assert!(refused.is_err_and(|e| e.contains("full")), "a full stash says so");
        let kept = stashed(&h);
        assert_eq!(kept.len(), MAX_STASHED);
        assert_eq!(kept[0].0, 1, "the oldest stays");
        // An entry already stashed can still change.
        h.call(Command::SaveDraft { target: DraftTarget::Stash(2), draft: Draft { text: "Idea 2, edited".into(), ..Default::default() } });
        // Restoring an entry takes it out of the stash, which makes room.
        h.call(Command::SaveDraft { target: DraftTarget::Stash(5), draft: Draft::default() });
        h.call(Command::SaveDraft { target: DraftTarget::Stash(1_000), draft: Draft { text: "Now it fits".into(), ..Default::default() } });
        h.engine.shutdown();
    }
    let h = Harness::open(dir.path().to_owned());
    let kept = stashed(&h);
    assert_eq!(kept.len(), MAX_STASHED);
    assert!(!kept.iter().any(|(id, _)| *id == 5));
    assert_eq!(kept[0].1.attachments.len(), 1, "stashed attachments come back with the prompt");
    assert_eq!(kept.last().unwrap().1.text, "Now it fits");
}

#[test]
fn file_mentions_search_the_project_fuzzily_and_respect_gitignore() {
    let h = Harness::new();
    let project_dir = tempfile::tempdir().unwrap();
    for file in ["src/engine/files.rs", "src/engine/orchestrator.rs", "README.md", "target/debug/files.rs"] {
        let path = project_dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }
    std::fs::write(project_dir.path().join(".gitignore"), "target/\n").unwrap();
    let Reply::Project(project) = h.call(Command::AddProject { path: project_dir.path().display().to_string() }) else { panic!() };
    let search = |query: &str| match h.call(Command::SearchFiles { thread: None, project: Some(project), query: query.into(), limit: 10 }) {
        Reply::Files(files) => files,
        other => panic!("{other:?}"),
    };
    let hits = search("files");
    assert_eq!(hits[0], FileMatch { path: "src/engine/files.rs".into(), is_dir: false });
    assert!(hits.iter().all(|m| !m.path.starts_with("target")), "ignored files stay out: {hits:?}");
    let hits = search("eng/");
    assert_eq!(hits[0], FileMatch { path: "src/engine/".into(), is_dir: true });
    assert!(search("zzzz").is_empty());
    // A thread searches its own workspace.
    let Reply::Thread(thread) =
        h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    let Reply::Files(hits) = h.call(Command::SearchFiles { thread: Some(thread), project: None, query: "readme".into(), limit: 5 }) else {
        panic!()
    };
    assert_eq!(hits[0].path, "README.md");
}

#[test]
fn a_thread_exports_as_a_readable_digest() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "explain the parser");
    h.wait("turn", |h| h.thread(id).turns == 1 && h.thread(id).status == ThreadStatus::Idle);
    let Reply::Blob(attachment) = h.call(Command::ExportThread { thread: id }) else { panic!() };
    assert_eq!(attachment.mime, THREAD_DIGEST_MIME);
    assert!(attachment.name.starts_with("thread-explain-the-parser"));
    // The digest is an ordinary attachment another thread can send.
    let other = h.new_thread();
    h.call(Command::Send { thread: other, text: "read this".into(), attachments: vec![attachment], steer: false });
    h.wait("second thread's turn", |h| h.thread(other).turns == 1);
}

#[test]
fn queued_messages_reorder_and_send_ahead() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "slow");
    h.wait("slow turn to start", |h| h.thread(id).status == ThreadStatus::Running);
    for text in ["first", "second", "third"] {
        h.send(id, text);
    }
    h.wait("three queued", |h| h.thread(id).queued == 3);
    let queued = |h: &Harness| {
        let mut items: Vec<&Item> = h.items.values().filter(|i| i.status == ItemStatus::Queued).collect();
        items.sort_by_key(|i| i.id);
        items
            .iter()
            .map(|i| match &i.body {
                ItemBody::User(m) => (i.id, m.text.clone()),
                _ => unreachable!(),
            })
            .collect::<Vec<_>>()
    };
    let third = queued(&h)[2].0;
    h.call(Command::MoveQueued { thread: id, item: third, to: 0 });
    h.wait("third moved first", |h| queued(h).iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>() == ["third", "first", "second"]);
    assert_eq!(queued(&h)[0].0, third, "the moved message keeps its id");

    // Send "first" into the running turn now.
    let first = queued(&h)[1].0;
    h.call(Command::SteerQueued { thread: id, item: first });
    h.wait("first steered", |h| {
        h.thread(id).queued == 2
            && h.items.values().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == "first" && m.steer) && i.status == ItemStatus::Done)
    });
    // A row right before it says it came from the queue.
    let steered = h.items.values().find(|i| matches!(&i.body, ItemBody::User(m) if m.text == "first")).unwrap();
    let mut turn: Vec<&Item> = h.items.values().filter(|i| i.turn == steered.turn).collect();
    turn.sort_by_key(|i| i.id);
    let at = turn.iter().position(|i| i.id == steered.id).unwrap();
    assert!(matches!(turn[at - 1].body, ItemBody::Lifecycle(Lifecycle::FromQueue)), "{turn:#?}");
    // The rest run in the new order once the turn is stopped and the held
    // queue resumed.
    h.call(Command::Interrupt { thread: id });
    h.wait("queue held", |h| h.thread(id).status == ThreadStatus::Idle && h.queue_held(id));
    h.call(Command::ResumeQueue { thread: id });
    h.wait("queue drained", |h| h.thread(id).queued == 0 && h.thread(id).turns == 3 && h.thread(id).status == ThreadStatus::Idle);
    assert_eq!(h.texts(2), vec!["user: third", "agent: echo: third"]);
    assert_eq!(h.texts(3), vec!["user: second", "agent: echo: second"]);
}

#[test]
fn sent_messages_cannot_be_moved_or_sent_again() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "slow");
    h.wait("running", |h| h.thread(id).status == ThreadStatus::Running);
    h.send(id, "later");
    h.wait("queued", |h| h.thread(id).queued == 1);
    let item = h.items.values().find(|i| i.status == ItemStatus::Queued).unwrap().id;
    assert!(h.engine.call(Command::MoveQueued { thread: id, item: ItemId(1), to: 0 }).recv().unwrap().is_err());
    h.call(Command::SteerQueued { thread: id, item });
    h.wait("steered", |h| h.thread(id).queued == 0);
    let again = h.engine.call(Command::SteerQueued { thread: id, item }).recv().unwrap();
    assert!(again.is_err());
}

#[test]
fn an_agent_command_sent_mid_turn_waits_for_the_turn() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "slow-commands");
    // The reply starts after the catalog, so the engine has it by then.
    h.wait("running with its commands listed", |h| {
        h.thread(id).status == ThreadStatus::Running
            && h.items.values().any(|i| matches!(&i.body, ItemBody::Assistant { text } if text.contains("listed")))
    });
    // A steered plain message still joins the turn.
    h.call(Command::Send { thread: id, text: "and this".into(), attachments: vec![], steer: true });
    h.wait("plain steer joined the turn", |h| {
        h.items.values().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == "and this" && m.steer))
    });
    // The agent's own command does not steer: it queues.
    h.call(Command::Send { thread: id, text: "/review the parser".into(), attachments: vec![], steer: true });
    h.wait("command queued", |h| h.thread(id).queued == 1);
    let command = h.items.values().find(|i| matches!(&i.body, ItemBody::User(m) if m.text == "/review the parser")).unwrap();
    assert_eq!(command.status, ItemStatus::Queued);
    // A slash word the agent does not list is just text and steers.
    h.call(Command::Send { thread: id, text: "/usr/bin is missing".into(), attachments: vec![], steer: true });
    h.wait("path steered", |h| {
        h.items.values().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == "/usr/bin is missing" && m.steer))
    });
    assert_eq!(h.thread(id).queued, 1);
}

#[test]
fn messages_over_the_limit_are_refused() {
    let h = Harness::new();
    let id = h.new_thread();
    let long = "a".repeat(MAX_MESSAGE_CHARS + 1);
    let result = h.engine.call(Command::Send { thread: id, text: long, attachments: vec![], steer: false }).recv().unwrap();
    assert!(result.unwrap_err().contains("over the 120,000 limit"));
}

impl Harness {
    /// The turn-end records of `turn`, in order.
    fn turn_ends(&self, turn: u32) -> Vec<TurnSummary> {
        let mut items: Vec<&Item> = self.items.values().filter(|i| i.turn == turn).collect();
        items.sort_by_key(|i| i.id);
        items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::TurnEnd(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_failed_turn_retries_under_the_same_number_and_keeps_the_failed_attempt() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "flaky-retry");
    h.wait("failure", |h| matches!(h.thread(id).status, ThreadStatus::Failed { .. }));
    let err = h.engine.call(Command::Send { thread: id, text: String::new(), attachments: vec![], steer: false });
    assert!(err.recv().unwrap().is_err());
    h.call(Command::Retry { thread: id });
    h.wait("retried turn", |h| h.thread(id).status == ThreadStatus::Idle && h.turn_ends(1).len() == 2);
    assert_eq!(h.thread(id).turns, 1, "a retry is the same turn, not a new one");
    // The message is shown once; both attempts' replies stay, in order.
    assert_eq!(h.texts(1), vec!["user: flaky-retry", "agent: partial", "agent: echo: flaky-retry"]);
    // Only failed turns can be retried.
    let again = h.engine.call(Command::Retry { thread: id }).recv().unwrap();
    assert!(again.unwrap_err().contains("failed"));
}

#[test]
fn a_rate_limited_turn_can_be_retried_now() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "limited-now");
    h.wait("limit", |h| matches!(h.thread(id).status, ThreadStatus::RateLimited { .. }));
    h.call(Command::Retry { thread: id });
    h.wait("retried turn", |h| h.thread(id).status == ThreadStatus::Idle && h.turn_ends(1).len() == 2);
    assert_eq!(h.texts(1).last().unwrap(), "agent: echo: limited-now");
}

#[test]
fn force_stop_ends_a_turn_the_agent_will_not_stop() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "stuck");
    h.wait("turn to start", |h| h.thread(id).status == ThreadStatus::Running);
    h.call(Command::Interrupt { thread: id });
    std::thread::sleep(Duration::from_millis(50));
    h.wait("stop to be ignored", |h| h.thread(id).status == ThreadStatus::Running);
    h.call(Command::ForceStop { thread: id });
    h.wait("forced stop", |h| h.thread(id).status == ThreadStatus::Idle && !h.turn_ends(1).is_empty());
    assert!(h.turn_ends(1)[0].interrupted);
    // The thread takes the next message on a fresh process.
    h.send(id, "after");
    h.wait("next turn", |h| h.thread(id).turns == 2 && h.thread(id).status == ThreadStatus::Idle);
    assert_eq!(h.texts(2), vec!["user: after", "agent: echo: after"]);
}

#[test]
fn blobs_read_back_and_bad_hashes_are_refused() {
    let h = Harness::new();
    let data = b"full output".to_vec();
    let Reply::Blob(blob) = h.call(Command::PutBlob { name: "out.txt".into(), mime: "text/plain".into(), data: data.clone() })
    else {
        panic!()
    };
    assert_eq!(h.call(Command::ReadBlob { hash: blob.hash }), Reply::Bytes(data));
    for bad in ["../token", "", &"z".repeat(64)] {
        assert!(h.engine.call(Command::ReadBlob { hash: bad.into() }).recv().unwrap().is_err(), "{bad}");
    }
}

#[test]
fn guarded_requests_are_approved_only_in_the_app_and_only_once() {
    let mut h = Harness::new();
    let guard = GuardSettings { enabled: true, rules: vec![GuardRule::new("cargo test", "Runs the tests")] };
    let Reply::Guard(saved) = h.call(Command::Guard(Some(guard.clone()))) else { panic!() };
    assert_eq!(saved, guard);
    let id = h.new_thread();
    let via = Via { channel: "Telegram".into(), user: "Ana".into() };
    h.call(Command::Via { via: via.clone(), action: ViaAction::Send { thread: id, text: "ask".into(), steer: false } });
    h.wait("request", |h| h.thread(id).status == ThreadStatus::Waiting);
    let request = h.thread(id).pending[0].request.id;
    // A chat cannot approve it.
    let refused = h
        .engine
        .call(Command::Via { via: via.clone(), action: ViaAction::Resolve { thread: id, request, decision: Decision::Allow } })
        .recv()
        .unwrap();
    assert!(refused.unwrap_err().contains("Guarded (Runs the tests)"));
    assert_eq!(h.thread(id).pending.len(), 1, "still waiting for a person");
    // The app can, but only once.
    h.call(Command::Resolve { thread: id, request, decision: Decision::AllowForSession });
    h.wait("turn to finish", |h| h.thread(id).status == ThreadStatus::Idle && h.thread(id).turns == 1);
    assert_eq!(h.texts(1).last().unwrap(), "agent: decision: Allow", "allow-for-session became allow-once");
    let notices: Vec<String> = h
        .items
        .values()
        .filter_map(|i| match &i.body {
            ItemBody::Notice { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(notices.iter().any(|n| n == "Sent via Telegram by Ana"), "{notices:?}");
}
