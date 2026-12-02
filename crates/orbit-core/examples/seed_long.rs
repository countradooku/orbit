//! Adds a long thread to a data folder, for measuring and screenshotting
//! history paging: `cargo run -p orbit-core --example seed_long -- <data
//! dir> [turns]` (default 3,250 turns: 13,000 items). The thread joins the
//! first project, titled "A very long thread", as its newest thread.

use orbit_core::store::Store;
use orbit_proto::*;

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: seed_long <data dir> [turns]");
    let turns: u32 = args.next().map(|n| n.parse().expect("a number of turns")).unwrap_or(3_250);
    let mut store = Store::open(&dir).expect("open store");
    let project = store.projects().first().map(|p| p.id);
    let id = ThreadId::new();
    // The newest thread, so `ORBIT_DEBUG_ROUTE=latest` opens it (a snoozed
    // thread of the seed wakes, and is touched, when the app starts).
    let now = store.threads().map(|t| t.updated_ms + 1).max().unwrap_or(0).max(now_ms()) + 10 * 60_000;
    store
        .commit(Event::ThreadUpserted(Box::new(Thread {
            id,
            project,
            title: "A very long thread".into(),
            turns,
            created_ms: now,
            updated_ms: now,
            ..Default::default()
        })))
        .unwrap();
    for turn in 1..=turns {
        let step = |n: u32, title: &str| {
            ItemBody::Tool(ToolCall {
                call_id: format!("call-{turn}-{n}"),
                kind: ToolKind::Command,
                name: "Bash".into(),
                title: title.into(),
                input: format!(r#"{{"command":"{title}"}}"#),
                output: "test parser::tests::splits_tokens ... ok\n".repeat(6),
                output_blob: None,
                exit_code: Some(0),
                files: Vec::new(),
            })
        };
        let reply = format!(
            "Round {turn} is done. I split the tokenizer out of the parser and added tests for it.\n\n\
             ```rust\nfn tokens(input: &str) -> impl Iterator<Item = Token> + '_ {{\n    Lexer::new(input).filter(|t| !t.is_trivia())\n}}\n\n\
             let spans: Vec<Span> = tokens(source).map(|t| source_map.span_for(t.range())).filter(|s| !s.is_empty()).collect(); // spans for diagnostics\n```\n\n\
             All 14 tests pass."
        );
        for body in [
            ItemBody::User(UserMessage { text: format!("Round {turn}: refactor the next part of the parser."), ..Default::default() }),
            step(1, "cargo test -p parser"),
            step(2, "cargo clippy -p parser"),
            ItemBody::Assistant { text: reply },
        ] {
            let item = Item { id: ItemId::new(), turn, status: ItemStatus::Done, body };
            store.commit(Event::ItemUpserted { thread: id, item: Box::new(item) }).unwrap();
        }
        if turn % 500 == 0 {
            eprintln!("{turn} turns");
        }
    }
    store.sync().unwrap();
    println!("{id}");
}
