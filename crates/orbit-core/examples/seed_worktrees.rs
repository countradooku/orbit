//! A data folder whose threads work in real git worktrees, for the screens
//! that show them: the composer's "Previous worktree ▸" menu, Settings ›
//! Workspace & Git's cleanup preview, the delete dialog, the run control
//! with and without project actions, and the setup card.
//!
//! `cargo run -p orbit-core --example seed_worktrees -- <data dir> <repos dir>`
//! then start Orbit with `ORBIT_DATA=<data dir>`. `<repos dir>` gets two
//! small repositories (`storefront`, `docs-site`); the worktrees go in
//! `<data dir>/worktrees`.

use std::path::{Path, PathBuf};
use std::process::Command as Process;

use orbit_core::store::Store;
use orbit_proto::*;

fn git(dir: &Path, args: &[&str]) {
    let status = Process::new("git")
        .current_dir(dir)
        .args(["-c", "user.email=seed@orbit", "-c", "user.name=Seed", "-c", "init.defaultBranch=main"])
        .args(args)
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn repo(dir: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).unwrap();
    if dir.join(".git").exists() {
        return;
    }
    git(dir, &["init", "-q"]);
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "Initial commit"]);
}

/// A worktree on a new branch from `main`.
fn worktree(repo: &Path, root: &Path, branch: &str) -> PathBuf {
    let path = root.join(branch.replace('/', "-"));
    if !path.exists() {
        git(repo, &["worktree", "add", "-q", "-b", branch, path.to_str().unwrap(), "main"]);
    }
    path
}

fn item(turn: u32, body: ItemBody) -> Item {
    Item { id: ItemId::new(), turn, status: ItemStatus::Done, body }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().expect("usage: seed_worktrees <data dir> <repos dir>"));
    let repos = PathBuf::from(args.next().expect("usage: seed_worktrees <data dir> <repos dir>"));
    let storefront = repos.join("storefront");
    let docs = repos.join("docs-site");
    repo(&storefront, &[("README.md", "# Storefront\n"), ("src/checkout.ts", "export const total = 0;\n")]);
    repo(&docs, &[("README.md", "# Docs\n")]);

    let trees = dir.join("worktrees").join("storefront");
    let flaky = worktree(&storefront, &trees, "orbit/fix-flaky-checkout");
    let tokens = worktree(&storefront, &trees, "orbit/dark-mode-tokens");
    let notes = worktree(&storefront, &trees, "orbit/release-notes");
    let cache = worktree(&storefront, &trees, "orbit/parser-cache");
    // Uncommitted work in one worktree.
    std::fs::write(tokens.join("tokens.css"), ":root { --surface: #fff; }\n").unwrap();
    std::fs::write(tokens.join("dark.css"), ":root { --surface: #111; }\n").unwrap();
    std::fs::write(tokens.join("README.md"), "# Storefront\n\nNow with dark mode.\n").unwrap();
    // A branch committed to and merged: the after-merge policy lets it go.
    std::fs::write(cache.join("cache.ts"), "export const cache = new Map();\n").unwrap();
    git(&cache, &["add", "."]);
    git(&cache, &["commit", "-q", "-m", "Cache parsed templates"]);
    git(&storefront, &["merge", "-q", "--ff-only", "orbit/parser-cache"]);

    let mut store = Store::open(&dir).expect("open store");
    let now = now_ms();
    let setup = if cfg!(windows) {
        "echo Installing dependencies... && for /l %i in (1,1,30) do @(echo   step %i of 30 && ping -n 2 127.0.0.1 >NUL)"
    } else {
        "echo 'Installing dependencies…'; for i in $(seq 1 30); do echo \"  resolving package $i of 30\"; sleep 1; done; echo done"
    };
    let project = Project {
        id: ProjectId::new(),
        name: "storefront".into(),
        path: storefront.display().to_string(),
        order: 1,
        scripts: ProjectScripts { setup: Some(setup.into()), teardown: None, run: Vec::new() },
        base_branch: Some("main".into()),
    };
    let docs_project = Project {
        id: ProjectId::new(),
        name: "docs-site".into(),
        path: docs.display().to_string(),
        order: 2,
        scripts: ProjectScripts::default(),
        base_branch: Some("main".into()),
    };
    store.commit(Event::ProjectUpserted(Box::new(project.clone()))).unwrap();
    store.commit(Event::ProjectUpserted(Box::new(docs_project.clone()))).unwrap();
    let config = ProjectConfig {
        icon: "🛒".into(),
        targets: vec![
            ProjectTarget {
                name: "Dev".into(),
                command: "npm run dev".into(),
                kind: TargetKind::Dev,
                url: "http://localhost:$PORT".into(),
            },
            ProjectTarget { name: "Test".into(), command: "npm test".into(), kind: TargetKind::Test, url: String::new() },
        ],
        ..Default::default()
    };
    store.commit(Event::ProjectConfigChanged { project: project.id, config: Box::new(config) }).unwrap();

    let mut port = 41_000u16;
    let mut thread = |title: &str, project: &Project, tree: Option<&Path>, hours_ago: u64, f: &dyn Fn(&mut Thread)| {
        let workspace = match tree {
            Some(tree) => {
                port += 10;
                Workspace {
                    branch: Some(format!("orbit/{}", tree.file_name().unwrap().to_string_lossy().trim_start_matches("orbit-"))),
                    worktree: Some(tree.display().to_string()),
                    port_base: Some(port),
                }
            }
            None => Workspace { branch: Some("main".into()), ..Default::default() },
        };
        let mut t = Thread {
            id: ThreadId::new(),
            project: Some(project.id),
            title: title.into(),
            created_ms: now - hours_ago * 3_600_000 - 3_600_000,
            updated_ms: now - hours_ago * 3_600_000,
            turns: 1,
            workspace,
            ..Default::default()
        };
        f(&mut t);
        store.commit(Event::ThreadUpserted(Box::new(t.clone()))).unwrap();
        let items = [
            item(1, ItemBody::User(UserMessage { text: title.to_owned(), ..Default::default() })),
            item(1, ItemBody::Assistant { text: "Done: the change is in this thread's worktree, ready for review.".into() }),
            item(1, ItemBody::TurnEnd(TurnSummary { duration_ms: 42_000, ..Default::default() })),
        ];
        for item in items {
            store.commit(Event::ItemUpserted { thread: t.id, item: Box::new(item) }).unwrap();
        }
        t
    };
    thread("Fix the flaky checkout test", &project, Some(&flaky), 2, &|_| {});
    thread("Add dark mode tokens", &project, Some(&tokens), 26, &|_| {});
    let shared = thread("Review the dark mode contrast", &project, Some(&tokens), 30, &|_| {});
    thread("Draft the release notes", &project, Some(&notes), 120, &|t| t.settled_ms = Some(t.updated_ms));
    thread("Cache parsed templates", &project, Some(&cache), 72, &|_| {});
    thread("Fix the typo in the install guide", &docs_project, None, 5, &|_| {});
    // The shared worktree's newer thread opens with `ORBIT_DEBUG_ROUTE=latest`.
    if std::env::var("SEED_FOCUS").as_deref() == Ok("shared") {
        let mut t = shared;
        t.updated_ms = now + 60_000;
        store.commit(Event::ThreadUpserted(Box::new(t))).unwrap();
    }
    store.sync().unwrap();
    println!("seeded {}", dir.display());
}
