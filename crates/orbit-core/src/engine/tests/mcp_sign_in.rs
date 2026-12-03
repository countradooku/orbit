//! MCP server sign-ins in the thread (`engine/mcp_sign_in.rs`): what the
//! agent reports becomes `ThreadLive::mcp_sign_ins` with one notice per
//! server, and `Command::McpSignIn` reaches the agent's session.

use std::sync::{Arc, Mutex};

use crossfire::{AsyncRx, MTx, mpsc};
use orbit_proto::*;

use crate::engine::{EventRx, Internal, Launcher, Orchestrator};
use crate::provider::{AgentEvent, BlockKind, McpUpdate, SessionHandle, SessionInput, TurnOutcome};
use crate::store::Store;

type Inputs = Arc<Mutex<Vec<String>>>;

/// Answers every prompt at once and records the sign-in steps it gets.
fn recording_launcher(inputs: Inputs) -> Launcher {
    Box::new(move |_kind, spec, events| {
        let (input, rx) = mpsc::bounded_blocking_async::<SessionInput>(64);
        let thread = spec.thread;
        let inputs = inputs.clone();
        tokio::spawn(async move {
            let emit = |e: AgentEvent| {
                use crossfire::BlockingTxTrait as _;
                let _ = events.send((thread, e));
            };
            emit(AgentEvent::Ready { session_id: "s".into(), model: None });
            while let Ok(msg) = rx.recv().await {
                match msg {
                    SessionInput::Prompt { .. } => {
                        emit(AgentEvent::TurnStarted { prompt: Some("p".into()) });
                        emit(AgentEvent::BlockDone { block: "b".into(), kind: BlockKind::Text, text: "ok".into() });
                        emit(AgentEvent::TurnFinished { outcome: TurnOutcome::Completed, usage: Usage::default(), duration_ms: 1 });
                    }
                    SessionInput::McpSignIn { server, step } => {
                        let step = match step {
                            McpSignInStep::Start => "start".to_owned(),
                            McpSignInStep::Finish { callback_url } => format!("finish {callback_url}"),
                            McpSignInStep::Dismiss => "dismiss".to_owned(),
                        };
                        inputs.lock().unwrap().push(format!("{server} {step}"));
                    }
                    SessionInput::Shutdown => return,
                    _ => {}
                }
            }
        });
        SessionHandle { input }
    })
}

struct Rig {
    o: Orchestrator,
    agent_rx: AsyncRx<mpsc::List<(ThreadId, AgentEvent)>>,
    agent_tx: MTx<mpsc::List<(ThreadId, AgentEvent)>>,
    internal_rx: AsyncRx<mpsc::List<Internal>>,
    events: EventRx,
    seen: Vec<Event>,
    inputs: Inputs,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (agent_tx, agent_rx) = mpsc::unbounded_async();
        let (internal_tx, internal_rx) = mpsc::unbounded_async();
        let (term_tx, _term_rx) = mpsc::bounded_blocking_async(crate::terminal::OUTPUT_CAPACITY);
        let (exit_tx, _exit_rx) = mpsc::unbounded_async();
        let inputs = Inputs::default();
        let mut o = Orchestrator::new(store, agent_tx.clone(), internal_tx, recording_launcher(inputs.clone()), term_tx, exit_tx);
        let (_, _, events) = o.subscribe(0, 0);
        Self { o, agent_rx, agent_tx, internal_rx, events, seen: Vec::new(), inputs, _dir: dir }
    }

    async fn pump(&mut self) {
        for _ in 0..20 {
            tokio::task::yield_now().await;
            while let Ok((thread, event)) = self.agent_rx.try_recv() {
                self.o.handle_agent(thread, event);
            }
            while let Ok(msg) = self.internal_rx.try_recv() {
                self.o.handle_internal(msg);
            }
        }
        while let Ok(env) = self.events.try_recv() {
            self.seen.push(env.event);
        }
    }

    fn thread(&mut self, provider: ProviderKind) -> ThreadId {
        let config = ThreadConfig { provider, ..ThreadConfig::default() };
        match self.o.handle_command(Command::CreateThread { project: None, config, worktree: false }) {
            Ok(Reply::Thread(id)) => id,
            other => panic!("{other:?}"),
        }
    }

    async fn send(&mut self, thread: ThreadId, text: &str) {
        self.o.handle_command(Command::Send { thread, text: text.into(), attachments: vec![], steer: false }).unwrap();
        self.pump().await;
    }

    async fn agent(&mut self, thread: ThreadId, server: &str, update: McpUpdate) {
        use crossfire::BlockingTxTrait as _;
        self.agent_tx.send((thread, AgentEvent::McpSignIn { server: server.into(), update })).unwrap();
        self.pump().await;
    }

    fn sign_ins(&self, thread: ThreadId) -> Vec<McpSignIn> {
        self.seen
            .iter()
            .rev()
            .find_map(|e| match e {
                Event::ThreadLive { thread: t, live } if *t == thread => Some(live.mcp_sign_ins.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn notices(&self, thread: ThreadId) -> Vec<String> {
        let mut out: Vec<(ItemId, String)> = Vec::new();
        for e in &self.seen {
            if let Event::ItemUpserted { thread: t, item } = e
                && *t == thread
                && let ItemBody::Notice { text, .. } = &item.body
                && !out.iter().any(|(id, _)| *id == item.id)
            {
                out.push((item.id, text.clone()));
            }
        }
        out.into_iter().map(|(_, t)| t).filter(|t| t.contains("MCP server")).collect()
    }

    fn step(&mut self, thread: ThreadId, server: &str, step: McpSignInStep) -> Result<Reply, String> {
        self.o.handle_command(Command::McpSignIn { thread, server: server.into(), step })
    }
}

fn run(test: impl AsyncFnOnce()) {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(test());
}

#[test]
fn a_server_that_needs_a_sign_in_is_offered_once_and_signed_in_through_the_agent() {
    run(async || {
        let mut r = Rig::new();
        let id = r.thread(ProviderKind::Claude);
        r.send(id, "hello").await;
        r.agent(id, "linear", McpUpdate::Needed).await;
        // Reported again at the next turn: still one entry, one notice.
        r.agent(id, "linear", McpUpdate::Needed).await;
        assert_eq!(r.sign_ins(id), [McpSignIn { server: "linear".into(), state: McpSignInState::Needed }]);
        assert_eq!(r.notices(id).len(), 1, "{:?}", r.notices(id));
        assert!(r.o.snapshot().live.iter().any(|(t, l)| *t == id && l.mcp_sign_ins.len() == 1), "a new client sees it too");

        r.step(id, "linear", McpSignInStep::Start).unwrap();
        r.pump().await;
        assert_eq!(r.sign_ins(id)[0].state, McpSignInState::Starting);
        r.agent(id, "linear", McpUpdate::Open { url: "https://auth.example/authorize".into() }).await;
        assert_eq!(r.sign_ins(id)[0].state, McpSignInState::Open { url: "https://auth.example/authorize".into() });
        // A report at the next turn doesn't undo a sign-in under way.
        r.agent(id, "linear", McpUpdate::Needed).await;
        assert!(matches!(r.sign_ins(id)[0].state, McpSignInState::Open { .. }));

        assert!(r.step(id, "linear", McpSignInStep::Finish { callback_url: "  ".into() }).is_err(), "an empty address");
        r.step(id, "linear", McpSignInStep::Finish { callback_url: "http://localhost:3/cb?code=c&state=s".into() }).unwrap();
        r.pump().await;
        assert_eq!(r.sign_ins(id)[0].state, McpSignInState::Finishing);
        assert_eq!(*r.inputs.lock().unwrap(), ["linear start", "linear finish http://localhost:3/cb?code=c&state=s"]);

        r.agent(id, "linear", McpUpdate::SignedIn).await;
        assert!(r.sign_ins(id).is_empty());
        assert!(r.notices(id).iter().any(|n| n == "Signed in to the MCP server linear."));
    })
}

#[test]
fn failures_dismissals_and_the_end_of_the_session_are_shown_honestly() {
    run(async || {
        let mut r = Rig::new();
        let id = r.thread(ProviderKind::Codex);
        r.send(id, "hello").await;
        assert!(r.step(id, "github", McpSignInStep::Start).is_err(), "nothing asked for a sign-in");
        r.agent(id, "github", McpUpdate::Needed).await;
        r.agent(id, "notion", McpUpdate::Needed).await;
        r.agent(id, "github", McpUpdate::Failed { message: "Start the sign-in to github again.".into() }).await;
        assert_eq!(r.sign_ins(id)[0].state, McpSignInState::Failed { message: "Start the sign-in to github again.".into() });
        // Connected elsewhere: it goes without a notice.
        r.agent(id, "notion", McpUpdate::Connected).await;
        assert_eq!(r.sign_ins(id).len(), 1);
        assert!(!r.notices(id).iter().any(|n| n.contains("Signed in")));
        r.step(id, "github", McpSignInStep::Dismiss).unwrap();
        r.pump().await;
        assert!(r.sign_ins(id).is_empty());
        assert!(r.inputs.lock().unwrap().is_empty(), "dismissing stays in Orbit");

        r.agent(id, "github", McpUpdate::Needed).await;
        r.o.handle_agent(id, AgentEvent::Exited { error: None });
        r.pump().await;
        assert!(r.sign_ins(id).is_empty(), "the sign-ins go with the session");
    })
}

#[test]
fn agents_that_sign_in_on_their_own_are_refused() {
    run(async || {
        let mut r = Rig::new();
        let id = r.thread(ProviderKind::OpenCode);
        let err = r.step(id, "x", McpSignInStep::Start).unwrap_err();
        assert!(err.contains("itself"), "{err}");
    })
}
