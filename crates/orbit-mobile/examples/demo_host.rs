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
use orbit_core::provider::SessionHandle;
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
        Box::new(|_, _, _| {
            // An agent that never answers: its threads stay working.
            let (input, rx) = mpsc::bounded_blocking(1);
            std::mem::forget(rx);
            SessionHandle { input }
        }),
    )
    .expect("the engine");
    let call = |command: Command| {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(engine.call(command)).unwrap().unwrap()
    };
    for (title, message, pinned) in [
        ("Fix the flaky parser test", "The parser test fails one run in ten; find out why.", false),
        ("Write the mobile docs", "Document how the apps pair and build.", true),
        ("Tidy the release script", "Drop the old signing step.", false),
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
