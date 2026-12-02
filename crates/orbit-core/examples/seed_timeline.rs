//! A data folder for the timeline's screens: sent attachments and context,
//! a long message, work logs, a reply with code and file links, a stopped
//! turn, approvals with the provider's own choices, a plan to approve, a
//! question with a header and previews, a subagent in the background, a
//! thread waiting for its usage limit, and an empty thread.
//!
//! `cargo run -p orbit-core --example seed_timeline -- <data dir> <project dir>`

use orbit_core::store::Store;
use orbit_proto::*;

fn item(turn: u32, body: ItemBody) -> Item {
    Item { id: ItemId::new(), turn, status: ItemStatus::Done, body }
}

fn tool(kind: ToolKind, name: &str, title: &str, output: &str, exit: Option<i32>, files: Vec<FileChange>) -> ItemBody {
    ItemBody::Tool(ToolCall {
        call_id: ItemId::new().to_string(),
        kind,
        name: name.into(),
        title: title.into(),
        input: "{}".into(),
        output: output.into(),
        output_blob: None,
        exit_code: exit,
        files,
    })
}

/// A small PNG (a soft diagonal gradient with a bar), written by hand:
/// stored (uncompressed) deflate blocks need no compressor.
fn png(width: u32, height: u32) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            let bar = y > height / 3 && y < height / 3 + 6 && x > 8 && x < width - 8;
            let (r, g, b) = if bar { (255, 255, 255) } else { (90 + (x * 120 / width) as u8, 110 + (y * 90 / height) as u8, 200) };
            raw.extend([r, g, b]);
        }
    }
    // zlib: header, stored blocks, adler32.
    let mut z = vec![0x78, 0x01];
    for (i, block) in raw.chunks(65_535).enumerate() {
        let last = (i + 1) * 65_535 >= raw.len();
        z.push(last as u8);
        z.extend((block.len() as u16).to_le_bytes());
        z.extend((!(block.len() as u16)).to_le_bytes());
        z.extend(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + byte as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: seed_timeline <data dir> <project dir>");
    let project_dir = args.next().unwrap_or_else(|| std::env::current_dir().unwrap().display().to_string());
    let mut store = Store::open(&dir).expect("open store");
    let now = now_ms();

    let project = Project {
        id: ProjectId::new(),
        name: std::path::Path::new(&project_dir).file_name().unwrap().to_string_lossy().into_owned(),
        path: project_dir.clone(),
        order: 1,
        scripts: ProjectScripts::default(),
        base_branch: Some("main".into()),
    };
    store.commit(Event::ProjectUpserted(Box::new(project.clone()))).unwrap();

    let mut thread = |title: &str, minutes_ago: u64, f: &dyn Fn(&mut Thread)| {
        let mut t = Thread {
            id: ThreadId::new(),
            project: Some(project.id),
            title: title.into(),
            created_ms: now - minutes_ago * 60_000 - 3_600_000,
            updated_ms: now - minutes_ago * 60_000,
            turns: 2,
            workspace: Workspace { branch: Some("main".into()), ..Default::default() },
            ..Default::default()
        };
        f(&mut t);
        store.commit(Event::ThreadUpserted(Box::new(t.clone()))).unwrap();
        t
    };

    let tour = thread("Timeline tour: sent files, work logs and a stopped turn", 1, &|t| {
        t.links = vec![ThreadLink {
            kind: LinkKind::PullRequest,
            url: "https://github.com/example/storefront/pull/128".into(),
            key: "#128".into(),
            title: "Fix the doubled shipping fee".into(),
            manual: true,
        }];
    });
    let approvals = thread("Approvals with the provider's own choices", 4, &|t| t.status = ThreadStatus::Waiting);
    let questions = thread("A question with previews", 6, &|t| t.status = ThreadStatus::Waiting);
    let background = thread("A subagent still working in the background", 8, &|_| {});
    let limited = thread("Waiting for the usage limit", 12, &|t| {
        t.status = ThreadStatus::RateLimited { resets_ms: now + 47 * 60_000 };
        t.queued = 1;
    });
    thread("An empty thread", 30, &|t| t.turns = 0);

    // ── The tour ─────────────────────────────────────────────────────────
    let shot = store.put_blob("checkout-before.png".into(), "image/png".into(), &png(240, 150)).unwrap();
    let notes = store
        .put_blob("repro-notes.txt".into(), "text/plain".into(), b"1. Open /checkout\n2. Pick Express shipping\n3. The total jumps by 4.99 twice\n")
        .unwrap();
    let terminal = store
        .put_blob(
            "terminal-selection.md".into(),
            "text/markdown; orbit-context=terminal".into(),
            b"Terminal output selected in `~/seed-repo`:\n\n```\nFAIL src/cart.test.ts\n  expected 24.99, got 29.98\n```\n",
        )
        .unwrap();
    let pr = store
        .put_blob(
            "#128 Fix the doubled shipping fee".into(),
            "text/markdown; orbit-context=pr".into(),
            b"Pull request #128: Fix the doubled shipping fee\nhttps://github.com/example/storefront/pull/128\n",
        )
        .unwrap();
    let issue = store
        .put_blob(
            "#97 Express shipping total is wrong".into(),
            "text/markdown; orbit-context=issue".into(),
            b"Issue #97: Express shipping total is wrong\nhttps://github.com/example/storefront/issues/97\n",
        )
        .unwrap();
    let long = (1..=24)
        .map(|i| format!("{i}. The shipping total is added again when step {i} of the checkout re-renders, so the order summary shows the wrong amount."))
        .collect::<Vec<_>>()
        .join("\n");
    let reply = "Found it. `ShippingSummary` adds the fee on every render instead of once per change, so a re-render doubles it. See [src/cart/shipping.ts](src/cart/shipping.ts#L42) and [the test](src/cart.test.ts).\n\nRun the suite again with:\n\n```bash\nnpm test -- src/cart.test.ts\n```\n\nThe fix keeps the fee in the memoized total:\n\n```ts\nconst total = useMemo(() => subtotal + fee, [subtotal, fee]);\n```";
    let mut tour_items = vec![
        item(1, ItemBody::User(UserMessage { text: format!("The checkout total is wrong after picking Express shipping. Steps below.\n\n{long}"), attachments: vec![shot, notes, terminal, pr, issue], ..Default::default() })),
        item(1, ItemBody::Reasoning { text: "The fee is probably applied in a render path. I should look at the summary component and how the cart recomputes its total when the shipping option changes; a memo with the wrong dependencies would explain a doubled fee.".into() }),
        item(1, tool(ToolKind::Search, "Grep", "shippingFee", "src/cart/shipping.ts:42\nsrc/cart/summary.tsx:18", Some(0), vec![])),
        item(1, tool(ToolKind::Read, "Read", "src/cart/shipping.ts", "", None, vec![])),
        item(1, tool(ToolKind::Read, "Read", "src/cart/summary.tsx", "", None, vec![])),
        item(1, tool(ToolKind::Read, "Read", "src/cart.test.ts", "", None, vec![])),
        item(1, tool(ToolKind::Command, "Bash", "npm test -- src/cart.test.ts", &((0..80).map(|i| format!("  ✓ cart case {i} (3 ms)\n")).collect::<String>() + "  ✕ express shipping total (12 ms)\n\nTests: 1 failed, 80 passed\n"), Some(1), vec![])),
        item(1, tool(ToolKind::Edit, "Edit", "src/cart/shipping.ts", "", None, vec![FileChange { path: "src/cart/shipping.ts".into(), kind: ChangeKind::Modified, additions: 6, deletions: 3 }])),
        item(1, tool(ToolKind::Command, "Bash", "npm test -- src/cart.test.ts", "Tests: 81 passed\n", Some(0), vec![])),
        item(1, ItemBody::Assistant { text: reply.into() }),
        item(1, ItemBody::TurnEnd(TurnSummary {
            usage: Usage { input_tokens: 18_000, output_tokens: 2_400, cost_micros: 151_000, ..Default::default() },
            duration_ms: 96_000,
            files: vec![FileChange { path: "src/cart/shipping.ts".into(), kind: ChangeKind::Modified, additions: 6, deletions: 3 }],
            ..Default::default()
        })),
        item(2, ItemBody::User(UserMessage { text: "Also check the tax line while you're there.".into(), ..Default::default() })),
        item(2, tool(ToolKind::Read, "Read", "src/cart/tax.ts", "", None, vec![])),
        Item { id: ItemId::new(), turn: 2, status: ItemStatus::Cancelled, body: ItemBody::Assistant { text: "The tax line reads the same memo, so it".into() } },
        item(2, ItemBody::TurnEnd(TurnSummary { duration_ms: 8_000, interrupted: true, ..Default::default() })),
    ];
    for item in tour_items.drain(..) {
        store.commit(Event::ItemUpserted { thread: tour.id, item: Box::new(item) }).unwrap();
    }

    // ── Approvals: a command with Claude Code's suggestions, and a plan ───
    let command = AgentRequest {
        id: RequestId::new(),
        provider_ref: "p-1".into(),
        kind: RequestKind::Command { command: "npm test -- --runInBand".into(), cwd: project_dir.clone(), reason: "Run the test suite".into() },
        resolution: None,
        choices: vec![
            RequestChoice::new("allow", "Allow", ChoiceKind::Allow),
            RequestChoice::new("s0", "Always allow Bash(npm test:*) in this project", ChoiceKind::AllowAlways),
            RequestChoice::new("s1", "Allow all edits this session", ChoiceKind::AllowForSession),
            RequestChoice::new("deny", "Deny", ChoiceKind::Deny),
            RequestChoice::new("cancel", "Deny and stop", ChoiceKind::Cancel),
        ],
    };
    let plan_text = "## Plan: passkeys for sign-in\n\n1. **Server**: add WebAuthn registration and assertion endpoints (`/auth/passkey/*`).\n2. **Storage**: a `credentials` table keyed by user, with the public key and sign count.\n3. **Client**: a \"Sign in with a passkey\" button that falls back to the password form.\n4. **Tests**: register, sign in, and a replayed assertion that must fail.\n\nRisks:\n- Safari needs a user gesture before `navigator.credentials.get`.\n- Existing sessions stay valid; nothing is migrated.";
    let plan = AgentRequest { id: RequestId::new(), provider_ref: "plan-1".into(), kind: RequestKind::Plan { plan: plan_text.into() }, resolution: None, choices: Vec::new() };
    let approval_items = vec![
        (item(1, ItemBody::User(UserMessage { text: "Run the tests, then plan the passkey sign-in.".into(), ..Default::default() })), None),
        (item(1, tool(ToolKind::Read, "Read", "package.json", "", None, vec![])), None),
        (Item { id: ItemId::new(), turn: 1, status: ItemStatus::Streaming, body: ItemBody::Request(command.clone()) }, Some(command)),
        (Item { id: ItemId::new(), turn: 1, status: ItemStatus::Streaming, body: ItemBody::Request(plan.clone()) }, Some(plan)),
    ];
    let mut pending = Vec::new();
    for (item, request) in approval_items {
        if let Some(request) = request {
            pending.push(PendingRequest { item: item.id, request, created_ms: now });
        }
        store.commit(Event::ItemUpserted { thread: approvals.id, item: Box::new(item) }).unwrap();
    }
    let mut t = approvals.clone();
    t.pending = pending;
    store.commit(Event::ThreadUpserted(Box::new(t))).unwrap();

    // ── A question with a header and previews ───────────────────────────
    let question = AgentRequest {
        id: RequestId::new(),
        provider_ref: "q-1#0".into(),
        kind: RequestKind::Question {
            header: "Layout".into(),
            question: "Which layout should the settings page use?".into(),
            options: vec![
                QuestionOption { label: "Sidebar".into(), description: "Groups in a left rail".into(), preview: "```\n+----------+----------------------+\n| General  | Theme      [Dark  v] |\n| Theme  < | Font size  [ 15px  ] |\n| Keys     | Density    [Cozy  v] |\n+----------+----------------------+\n```".into() },
                QuestionOption { label: "Tabs".into(), description: "Groups as tabs across the top".into(), preview: "```\n[ General | Theme | Keys ]\n+---------------------------+\n| Theme       [Dark      v] |\n| Font size   [ 15px     ] |\n+---------------------------+\n```".into() },
                QuestionOption::new("Single page", "Everything in one scroll"),
            ],
            multi_select: false,
        },
        resolution: None,
        choices: Vec::new(),
    };
    let q_item = Item { id: ItemId::new(), turn: 1, status: ItemStatus::Streaming, body: ItemBody::Request(question.clone()) };
    for item in [
        item(1, ItemBody::User(UserMessage { text: "Redesign the settings page.".into(), ..Default::default() })),
        item(1, ItemBody::Assistant { text: "One choice first:".into() }),
        q_item.clone(),
    ] {
        store.commit(Event::ItemUpserted { thread: questions.id, item: Box::new(item) }).unwrap();
    }
    let mut t = questions.clone();
    t.pending = vec![PendingRequest { item: q_item.id, request: question, created_ms: now }];
    store.commit(Event::ThreadUpserted(Box::new(t))).unwrap();

    // ── A subagent that went on in the background ────────────────────────
    for item in [
        item(1, ItemBody::User(UserMessage { text: "Audit the dependencies in the background and tell me what's outdated.".into(), ..Default::default() })),
        Item {
            id: ItemId::new(),
            turn: 1,
            status: ItemStatus::Streaming,
            body: ItemBody::Tool(ToolCall {
                call_id: "task-bg".into(),
                kind: ToolKind::Task,
                name: "Task".into(),
                title: "Audit outdated dependencies (general-purpose)".into(),
                input: r#"{"description":"Audit outdated dependencies","prompt":"List outdated packages with their latest versions and breaking changes.","run_in_background":true}"#.into(),
                output: "Read: package.json\nBash: npm outdated --json\nRead: CHANGELOG of react-router\n".into(),
                output_blob: None,
                exit_code: None,
                files: vec![],
            }),
        },
        item(1, ItemBody::Assistant { text: "The audit runs in the background; I'll report when it's done.".into() }),
        item(1, ItemBody::TurnEnd(TurnSummary { duration_ms: 4_000, ..Default::default() })),
    ] {
        store.commit(Event::ItemUpserted { thread: background.id, item: Box::new(item) }).unwrap();
    }

    // ── Waiting for the usage limit, a message queued ────────────────────
    for item in [
        item(1, ItemBody::User(UserMessage { text: "Migrate the auth module to passkeys.".into(), ..Default::default() })),
        item(1, ItemBody::Notice { level: NoticeLevel::Warning, text: "Claude's usage limit was reached. The queued message is sent when it resets.".into() }),
        Item { id: ItemId::new(), turn: 2, status: ItemStatus::Queued, body: ItemBody::User(UserMessage { text: "Then update the docs.".into(), ..Default::default() }) },
    ] {
        store.commit(Event::ItemUpserted { thread: limited.id, item: Box::new(item) }).unwrap();
    }
    store.sync().unwrap();
    println!("{dir}");
}
