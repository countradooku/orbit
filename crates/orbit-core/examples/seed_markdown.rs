//! A data folder for the reply Markdown screens: one thread whose reply is
//! the Markdown conformance fixture (every construct T3 Code renders:
//! math, Mermaid, callouts, footnotes, tables, file chips, HTML, media,
//! Codex directives, right-to-left blocks), with Render math on, and a
//! sent message written in Markdown.
//!
//! `cargo run -p orbit-core --example seed_markdown -- <data dir> [<project dir>]`

use orbit_core::store::Store;
use orbit_proto::*;

const FIXTURE: &str = include_str!("../../orbit-markdown/tests/fixtures/conformance.md");

fn item(turn: u32, body: ItemBody) -> Item {
    Item { id: ItemId::new(), turn, status: ItemStatus::Done, body }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: seed_markdown <data dir> [<project dir>]");
    let project_dir = args.next().unwrap_or_else(|| std::env::current_dir().unwrap().display().to_string());
    let mut store = Store::open(&dir).expect("open store");
    let now = now_ms();
    let mut settings = store.settings().clone();
    settings.sessions.resume_after_restart = false;
    settings.chat.math = true;
    store.commit(Event::SettingsChanged(Box::new(settings))).unwrap();

    let project = Project {
        id: ProjectId::new(),
        name: std::path::Path::new(&project_dir).file_name().unwrap().to_string_lossy().into_owned(),
        path: project_dir.clone(),
        order: 1,
        scripts: ProjectScripts::default(),
        base_branch: Some("main".into()),
    };
    store.commit(Event::ProjectUpserted(Box::new(project.clone()))).unwrap();
    let thread = Thread {
        id: ThreadId::new(),
        project: Some(project.id),
        title: "Markdown conformance".into(),
        created_ms: now - 3_600_000,
        updated_ms: now,
        turns: 1,
        workspace: Workspace { branch: Some("main".into()), ..Default::default() },
        ..Default::default()
    };
    store.commit(Event::ThreadUpserted(Box::new(thread.clone()))).unwrap();
    let sent = "Render **everything** T3 does:\n\n1. math like `$x^2$`\n2. [diagrams](https://mermaid.js.org)\n\n```rust\nfn main() {}\n```\nThanks ~ Radu";
    for it in [
        item(1, ItemBody::User(UserMessage { text: sent.into(), ..Default::default() })),
        item(1, ItemBody::Assistant { text: FIXTURE.into() }),
    ] {
        store.commit(Event::ItemUpserted { thread: thread.id, item: Box::new(it) }).unwrap();
    }
    println!("seeded {dir}: thread {}", thread.id);
}
