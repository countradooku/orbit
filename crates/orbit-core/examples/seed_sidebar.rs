//! Writes a data folder for screenshots of the sidebar and its threads:
//! linked pull requests and issues, a thread setting up its worktree, a
//! failure not yet seen, a pinned, a snoozed and a settled thread, and a
//! side chat. `cargo run -p orbit-core --example seed_sidebar -- <data dir> <project dir>`

use orbit_core::store::Store;
use orbit_proto::*;

fn item(turn: u32, body: ItemBody) -> Item {
    Item { id: ItemId::new(), turn, status: ItemStatus::Done, body }
}

fn link(kind: LinkKind, key: &str, title: &str) -> ThreadLink {
    ThreadLink { kind, url: format!("https://example.test/{key}"), key: key.into(), title: title.into(), manual: false }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: seed_sidebar <data dir> <project dir>");
    let project_dir = args.next().expect("usage: seed_sidebar <data dir> <project dir>");
    let mut store = Store::open(&dir).expect("open store");
    let now = now_ms();
    let project = |name: &str, order: i64| Project {
        id: ProjectId::new(),
        name: name.into(),
        path: project_dir.clone(),
        order,
        scripts: ProjectScripts::default(),
        base_branch: Some("main".into()),
    };
    // A setup script slow enough to see a new worktree "setting up".
    let web = Project {
        scripts: ProjectScripts { setup: Some("echo Installing dependencies; sleep 60".into()), ..Default::default() },
        ..project("storefront-web", 1)
    };
    let docs = project("docs-site", 2);
    let api = project("billing-api", 3);
    for p in [&web, &docs, &api] {
        store.commit(Event::ProjectUpserted(Box::new(p.clone()))).unwrap();
    }
    let usage = Usage { input_tokens: 31_000, output_tokens: 4_200, context_tokens: 60_000, context_window: 200_000, ..Default::default() };
    // Made `made` minutes ago, last active `active` minutes ago.
    let mut thread = |title: &str, project: &Project, made: u64, active: u64, f: &dyn Fn(&mut Thread)| {
        let mut t = Thread {
            id: ThreadId::new(),
            project: Some(project.id),
            title: title.into(),
            created_ms: now - made * 60_000,
            updated_ms: now - active * 60_000,
            turns: 2,
            usage,
            workspace: Workspace { branch: Some("main".into()), ..Default::default() },
            ..Default::default()
        };
        f(&mut t);
        store.commit(Event::ThreadUpserted(Box::new(t.clone()))).unwrap();
        t
    };
    let checkout = thread("Add Playwright tests for checkout", &web, 5, 1, &|t| {
        t.unread = true;
        t.workspace = Workspace {
            branch: Some("orbit/checkout-tests".into()),
            worktree: Some(format!("{}/.orbit-worktrees/checkout-tests", std::env::var("HOME").unwrap_or_default())),
            port_base: None,
        };
        t.links = vec![link(LinkKind::PullRequest, "#482", "Checkout end-to-end tests"), link(LinkKind::Issue, "ENG-91", "Flaky checkout")];
    });
    thread("Migrate auth to passkeys", &api, 3, 0, &|t| {
        t.status = ThreadStatus::Starting;
        t.turns = 0;
        t.workspace = Workspace::default();
    });
    thread("Fix flaky websocket reconnect test", &web, 60, 20, &|t| {
        t.status = ThreadStatus::Failed { message: "The agent exited unexpectedly: out of memory".into() };
        t.unread = true;
    });
    thread("Explain the event-sourcing layer", &docs, 240, 90, &|t| {
        t.pinned = true;
        t.links = vec![link(LinkKind::PullRequest, "#17", "Architecture notes")];
    });
    thread("Write the release notes for 2.4", &docs, 300, 200, &|_| {});
    thread("Rename the billing tables", &api, 400, 380, &|t| t.snoozed_until = Some(now + 3 * 3_600_000));
    thread("Bump dependencies and fix breakages", &web, 900, 800, &|t| t.settled_ms = Some(now - 600 * 60_000));

    // A side chat of the checkout thread: hidden from every list.
    let side = Thread {
        id: ThreadId::new(),
        project: Some(web.id),
        title: "What does the checkout suite cover?".into(),
        created_ms: now - 60_000,
        updated_ms: now - 30_000,
        turns: 1,
        parent: Some(checkout.id),
        side: true,
        config: checkout.config.clone(),
        workspace: checkout.workspace.clone(),
        ..Default::default()
    };
    store.commit(Event::ThreadUpserted(Box::new(side.clone()))).unwrap();
    let items = vec![
        item(1, ItemBody::User(UserMessage { text: "What does the checkout suite cover so far?".into(), ..Default::default() })),
        item(1, ItemBody::Tool(ToolCall {
            call_id: "c1".into(),
            kind: ToolKind::Read,
            name: "Read".into(),
            title: "tests/checkout.spec.ts".into(),
            input: "{}".into(),
            output: String::new(),
            output_blob: None,
            exit_code: None,
            files: Vec::new(),
        })),
        item(1, ItemBody::Assistant {
            text: "Three flows so far:\n\n- **Guest checkout** with a card\n- **Saved address** reuse\n- A declined card shows the retry banner\n\nCoupons and tax are not covered yet.".into(),
        }),
        item(1, ItemBody::TurnEnd(TurnSummary { duration_ms: 9_000, ..Default::default() })),
    ];
    for item in items {
        store.commit(Event::ItemUpserted { thread: side.id, item: Box::new(item) }).unwrap();
    }
    let parent_items = vec![
        item(1, ItemBody::User(UserMessage { text: "Add Playwright tests for the checkout flow.".into(), ..Default::default() })),
        item(1, ItemBody::Assistant { text: "I added three end-to-end tests and opened #482.".into() }),
        item(1, ItemBody::TurnEnd(TurnSummary { duration_ms: 64_000, ..Default::default() })),
    ];
    for item in parent_items {
        store.commit(Event::ItemUpserted { thread: checkout.id, item: Box::new(item) }).unwrap();
    }
    store.sync().unwrap();
    println!("seeded {dir}");
}
