//! A throwaway host for trying the mobile apps: the engine in process on a
//! temporary data folder, a few threads, and sharing on, with every pairing
//! request allowed (a real host asks the person at it).
//!
//! ```text
//! cargo run -p orbit-mobile --example demo_host -- [--listen 127.0.0.1:7841]
//! ```
//!
//! It prints the address and the pairing code (a fresh one after each
//! pairing). The iOS Simulator reaches this computer at 127.0.0.1; the
//! Android emulator at 10.0.2.2 (`--listen 0.0.0.0:7841`, then pair with
//! `10.0.2.2:7841`). Development only: never listen on a network you
//! don't trust with `--listen 0.0.0.0`.

use std::sync::Arc;
use std::time::Duration;

use crossfire::mpsc;
use orbit_core::provider::{AgentEvent, BlockKind, EventSender, SessionHandle, TurnOutcome};
use orbit_core::{EngineHandle, EngineOptions};
use orbit_net::host::HostControl;
use orbit_net::share::Share;
use orbit_proto::*;

fn main() {
    let mut listen = "127.0.0.1:7841".to_owned();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => listen = args.next().expect("--listen needs ip:port"),
            other => panic!("unknown argument {other}"),
        }
    }
    let data = tempfile::tempdir().expect("a temporary folder");
    let engine = EngineHandle::start_with(
        EngineOptions { data_dir: data.path().to_owned(), probe_providers: false },
        Box::new(move |_, spec, events| {
            // A scripted agent per thread, in the order they start: one
            // finishes a turn with Markdown, code and a command; one asks
            // to run a command; one asks a question; the rest keep working.
            let (input, rx) = mpsc::bounded_blocking(16);
            std::mem::forget(rx);
            let script = SESSIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::thread::spawn(move || play(script, spec.thread, &events));
            SessionHandle { input }
        }),
    )
    .expect("the engine");
    let call = |command: Command| {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(engine.call(command)).unwrap().unwrap()
    };
    for (title, message, pinned) in [
        ("Fix the flaky parser test", "The parser test fails one run in ten; find out why.", false),
        ("Run the test suite", "Run the whole test suite and tell me what fails.", false),
        ("Pick a licence", "Which licence should the new crate use?", false),
        ("Write the mobile docs", "Document how the apps pair and build.", true),
    ] {
        let Reply::Thread(id) = call(Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false }) else {
            panic!("no thread")
        };
        call(Command::UpdateThread {
            id,
            patch: ThreadPatch { title: Some(title.into()), pinned: pinned.then_some(true), ..Default::default() },
        });
        call(Command::Send { thread: id, text: message.into(), attachments: vec![], steer: false });
    }

    let share = Share::start(engine.clone(), Arc::new(HostControl::default()), data.path());
    let status = share.command(ShareCommand::Enable { listen: listen.clone() }).expect("sharing");
    if let Some(error) = status.error {
        panic!("{error}");
    }
    let mut shown = None;
    loop {
        let status = share.status();
        for request in &status.pending {
            println!("Allowing “{}” (digits {})", request.device, request.verify);
            let _ = share.command(ShareCommand::Confirm { request: request.id, accept: true });
        }
        if status.code.is_none() {
            let code = share.command(ShareCommand::NewCode).expect("a code").code.expect("a code").code;
            if shown.as_ref() != Some(&code) {
                println!("\nAddress: {listen}\nCode:    {code}\nLink:    {}", orbit_net::share::pair_link(&format!("ws://{listen}/"), &code, &status.key));
                shown = Some(code);
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Agent sessions started so far, which picks each one's script.
static SESSIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// What session `script` of `thread` does.
fn play(script: usize, thread: ThreadId, events: &EventSender) {
    use crossfire::BlockingTxTrait as _;
    let send = |event: AgentEvent| {
        let _ = events.send((thread, event));
    };
    send(AgentEvent::TurnStarted { prompt: None });
    match script {
        0 => {
            send(AgentEvent::BlockDone {
                block: "r1".into(),
                kind: BlockKind::Reasoning,
                text: "The failure is intermittent, so it is probably ordering.".into(),
            });
            send(AgentEvent::ToolStarted(ToolCall {
                call_id: "t1".into(),
                kind: ToolKind::Command,
                name: "Bash".into(),
                title: "cargo test -p parser".into(),
                input: "{}".into(),
                output: String::new(),
                output_blob: None,
                exit_code: None,
                files: vec![],
            }));
            send(AgentEvent::ToolFinished {
                call_id: "t1".into(),
                output: "running 42 tests\ntest lexer::numbers ... ok\ntest parser::nested ... FAILED\n".into(),
                is_error: true,
                exit_code: Some(101),
                files: vec![],
            });
            send(AgentEvent::BlockDone {
                block: "b1".into(),
                kind: BlockKind::Text,
                text: "## Found it\n\nThe test reads a **shared** fixture that another test rewrites. \
                       Two fixes:\n\n1. Give each test its own copy.\n2. Run them in order with `--test-threads=1`.\n\n\
                       ```rust\nfn fixture() -> String {\n    std::fs::read_to_string(\"tests/data.txt\").unwrap()\n}\n```\n\n\
                       | Option | Cost |\n| --- | --- |\n| Copies | none |\n| Serial | slower |\n"
                    .into(),
            });
            send(AgentEvent::TurnFinished { outcome: TurnOutcome::Completed, usage: Usage::default(), duration_ms: 8_400 });
        }
        1 => send(AgentEvent::Request {
            provider_ref: "approve".into(),
            kind: RequestKind::Command { command: "npm test -- --runInBand".into(), cwd: "/work/web".into(), reason: String::new() },
            choices: vec![],
        }),
        2 => send(AgentEvent::Request {
            provider_ref: "ask".into(),
            kind: RequestKind::Question {
                header: "Licence".into(),
                question: "Which licence should the new crate use?".into(),
                options: vec![
                    QuestionOption::new("MIT", "Short and permissive, like the rest of the workspace."),
                    QuestionOption::new("Apache-2.0", "Permissive, with a patent grant."),
                ],
                multi_select: false,
            },
            choices: vec![],
        }),
        // An agent that never answers: its thread stays working.
        _ => {}
    }
}
