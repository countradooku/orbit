//! Adds composer states to a data folder made by the `seed` example, for
//! visual checks of the composer:
//! `cargo run -p orbit-core --example seed_composer -- <data dir> <project dir>`.
//!
//! * "Ship the onboarding emails": four messages queued behind a turn. The
//!   engine holds a queue across a restart, so it opens held, with Resume.
//! * "Port the CLI to Pi": a thread on an agent that is not installed here,
//!   for the agent banner.
//! * The Claude account's five-hour window at 93 %, for the usage banner;
//!   reading limits from the agents is turned off.

use std::path::Path;

use orbit_core::store::Store;
use orbit_core::usage::saved::{self, Saved, SavedAccount};
use orbit_proto::*;

const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;

fn item(turn: u32, status: ItemStatus, body: ItemBody) -> Item {
    Item { id: ItemId::new(), turn, status, body }
}

fn user(text: &str) -> ItemBody {
    ItemBody::User(UserMessage { text: text.into(), ..Default::default() })
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: seed_composer <data dir> <project dir>");
    let project_dir = args.next().expect("usage: seed_composer <data dir> <project dir>");
    let mut store = Store::open(&dir).expect("open store");
    let now = now_ms();

    let project = Project {
        id: ProjectId::new(),
        name: "mailer".into(),
        path: project_dir,
        order: 3,
        scripts: ProjectScripts::default(),
        base_branch: Some("main".into()),
    };
    store.commit(Event::ProjectUpserted(Box::new(project.clone()))).unwrap();

    // Queued behind a turn: held when the host starts.
    let queued = [
        "Also send a welcome email when an invite is accepted.",
        "Use the brand template from emails/base.html for all of them.",
        "Add a plain-text part to every email.",
        "Then write tests for the three triggers.",
    ];
    let held = Thread {
        id: ThreadId::new(),
        project: Some(project.id),
        title: "Ship the onboarding emails".into(),
        created_ms: now - 2 * HOUR,
        // The latest thread, for `ORBIT_DEBUG_ROUTE=latest`.
        updated_ms: now + 86_400_000,
        turns: 1,
        queued: queued.len() as u32,
        workspace: Workspace { branch: Some("main".into()), ..Default::default() },
        ..Default::default()
    };
    store.commit(Event::ThreadUpserted(Box::new(held.clone()))).unwrap();
    let mut items = vec![
        item(1, ItemStatus::Done, user("Send the onboarding emails: signup confirmation, day-1 tips and day-7 check-in.")),
        item(1, ItemStatus::Done, ItemBody::Assistant { text: "I’ll add a mailer job per email and schedule them from the signup handler.".into() }),
        item(1, ItemStatus::Done, ItemBody::TurnEnd(TurnSummary { duration_ms: 41_000, interrupted: true, ..Default::default() })),
    ];
    items.extend(queued.iter().map(|text| item(2, ItemStatus::Queued, user(text))));
    for item in items {
        store.commit(Event::ItemUpserted { thread: held.id, item: Box::new(item) }).unwrap();
    }

    // On an agent this computer does not have.
    let absent = Thread {
        id: ThreadId::new(),
        project: Some(project.id),
        title: "Port the CLI to Pi".into(),
        config: ThreadConfig { provider: ProviderKind::Pi, ..Default::default() },
        created_ms: now - 3 * HOUR,
        updated_ms: now - 2 * HOUR,
        workspace: Workspace { branch: Some("main".into()), ..Default::default() },
        ..Default::default()
    };
    store.commit(Event::ThreadUpserted(Box::new(absent.clone()))).unwrap();
    store
        .commit(Event::ItemUpserted {
            thread: absent.id,
            item: Box::new(item(1, ItemStatus::Done, user("Port the command-line parser to the Pi agent's tool format."))),
        })
        .unwrap();
    store.sync().unwrap();

    // Usage running out on the Claude account.
    let five = now + 38 * MIN;
    let window = |id: &str, used: f32, resets_ms: u64| QuotaWindow { window: id.into(), utilization: Some(used), resets_ms, rejected: false };
    let saved = Saved {
        settings: UsageSettings { poll: false, ..Default::default() },
        accounts: vec![SavedAccount {
            instance: "claude".into(),
            plan: Some("Max 20x".into()),
            windows: vec![window("five_hour", 0.93, five), window("seven_day", 0.41, now + 80 * HOUR)],
            updated_ms: now - 2 * MIN,
            source: QuotaSource::Provider,
            history: Vec::new(),
        }],
    };
    saved::save(Path::new(&dir), &saved).expect("write usage.bin");
    println!("seeded composer states in {dir}");
}
