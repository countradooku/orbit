//! Writes a data folder and real git repositories for checking the review
//! sheet by eye:
//!
//! `cargo run -p orbit-core --example seed_review -- <data dir> <work dir> [--big]`
//!
//! `<work dir>/app` is a project on `main`. Thread "Stream the parser"
//! works in its own worktree with two turns (each with real checkpoints)
//! plus uncommitted edits made after them; thread "Tidy the lexer" works in
//! another worktree and touches one of the same files, so the two overlap;
//! its checkout was switched to another branch behind its back.
//! With `--big` the first thread's second turn changes 800 files and about
//! 50,000 lines, for measuring large reviews. Thread "Cover the lexer"
//! only changes tests, for the hide-tests setting; "Document the parser"
//! works in the project folder on `main`, the default branch.
//!
//! With `--forge <fake gh>` (the `orbit-fake-forge` test binary) the
//! repository's remote is `github.com/acme/app` and `gh` answers from
//! recorded pull requests: a list, #12's detail, diff and failing check
//! log. "Stream the parser" is linked to #12 (watched) and to issue #4.
//! `--hide-tests` turns the review's hide-tests setting on.
//! Start Orbit with `ORBIT_DATA=<data dir>`.

use std::path::{Path, PathBuf};
use std::process::Command;

use orbit_core::git::{Git, GitConfig};
use orbit_core::store::Store;
use orbit_proto::*;

fn sh(dir: &Path, args: &[&str]) {
    let ok = Command::new("git").args(args).current_dir(dir).status().expect("git runs").success();
    assert!(ok, "git {args:?}");
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn item(turn: u32, body: ItemBody) -> Item {
    Item { id: ItemId::new(), turn, status: ItemStatus::Done, body }
}

const LEXER: &str = "//! Splits source text into tokens.

pub struct Lexer<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    pub fn next_token(&mut self) -> Option<&'a str> {
        let rest = &self.text[self.pos..];
        let start = rest.find(|c: char| !c.is_whitespace())?;
        let rest = &rest[start..];
        let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        self.pos += start + len;
        Some(&rest[..len])
    }
}
";

const PARSER: &str = "//! Builds a syntax tree from tokens.

use crate::lexer::Lexer;

pub struct Parser<'a> {
    lexer: Lexer<'a>,
    buffer: Vec<&'a str>,
}

impl<'a> Parser<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { lexer: Lexer::new(text), buffer: Vec::new() }
    }

    /// Reads every token before parsing.
    pub fn parse(&mut self) -> Vec<&'a str> {
        while let Some(token) = self.lexer.next_token() {
            self.buffer.push(token);
        }
        self.buffer.clone()
    }
}
";

fn main() {
    let mut args = std::env::args().skip(1);
    let data = PathBuf::from(args.next().expect("usage: seed_review <data dir> <work dir> [--big]"));
    let work = PathBuf::from(args.next().expect("usage: seed_review <data dir> <work dir> [--big]"));
    let rest: Vec<String> = args.collect();
    let big = rest.iter().any(|a| a == "--big");
    let forge = rest.iter().position(|a| a == "--forge").and_then(|i| rest.get(i + 1)).map(PathBuf::from);
    let hide_tests = rest.iter().any(|a| a == "--hide-tests");
    let repo = work.join("app");
    std::fs::create_dir_all(&repo).unwrap();
    sh(&repo, &["init", "-q", "-b", "main"]);
    sh(&repo, &["config", "user.name", "Orbit Demo"]);
    sh(&repo, &["config", "user.email", "demo@example.com"]);
    sh(&repo, &["config", "core.autocrlf", "false"]);
    write(&repo, "src/lexer.rs", LEXER);
    write(&repo, "src/parser.rs", PARSER);
    write(&repo, "src/lib.rs", "pub mod lexer;\npub mod parser;\n");
    write(&repo, "README.md", "# app\n\nA tiny parser.\n");
    write(&repo, "tests/parse.rs", "#[test]\nfn parses() {\n    assert!(true);\n}\n");
    write(&repo, "Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    sh(&repo, &["add", "-A"]);
    sh(&repo, &["commit", "-qm", "Initial parser"]);

    let wt_a = work.join("wt-stream");
    let wt_b = work.join("wt-lexer");
    let wt_c = work.join("wt-tests");
    sh(&repo, &["worktree", "add", "-q", "-b", "orbit/stream", wt_a.to_str().unwrap()]);
    sh(&repo, &["worktree", "add", "-q", "-b", "orbit/lexer", wt_b.to_str().unwrap()]);
    sh(&repo, &["worktree", "add", "-q", "-b", "orbit/tests", wt_c.to_str().unwrap()]);
    // Thread C changes tests only.
    write(&wt_c, "tests/parse.rs", "#[test]\nfn parses() {\n    assert!(true);\n}\n\n#[test]\nfn parses_empty_text() {\n    assert!(app::parser::Parser::new(\"\").parse().is_empty());\n}\n");
    write(&wt_c, "tests/lexer.rs", "use app::lexer::Lexer;\n\n#[test]\nfn splits_on_whitespace() {\n    let mut l = Lexer::new(\"a  b\");\n    assert_eq!(l.next_token(), Some(\"a\"));\n    assert_eq!(l.next_token(), Some(\"b\"));\n}\n");

    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let git = Git::new(GitConfig::new(&data));
    let (a, b, c) = (ThreadId::new(), ThreadId::new(), ThreadId::new());

    // Thread A: two turns, then edits after them.
    let tree = |n: &str| runtime.block_on(git.checkpoint(Path::new(n), a)).unwrap().tree.as_str().to_owned();
    let a_dir = wt_a.to_str().unwrap().to_owned();
    let base = tree(&a_dir);
    write(&wt_a, "src/parser.rs", &PARSER.replace(
        "    /// Reads every token before parsing.\n    pub fn parse(&mut self) -> Vec<&'a str> {\n        while let Some(token) = self.lexer.next_token() {\n            self.buffer.push(token);\n        }\n        self.buffer.clone()\n    }",
        "    /// Yields tokens as the lexer finds them, without buffering.\n    pub fn tokens(&mut self) -> impl Iterator<Item = &'a str> + '_ {\n        std::iter::from_fn(move || self.lexer.next_token())\n    }\n\n    /// Reads every token before parsing.\n    pub fn parse(&mut self) -> Vec<&'a str> {\n        self.tokens().collect()\n    }",
    ).replace("    buffer: Vec<&'a str>,\n", "").replace("Self { lexer: Lexer::new(text), buffer: Vec::new() }", "Self { lexer: Lexer::new(text) }"));
    write(&wt_a, "src/stream.rs", "//! Streaming entry points.\n\nuse crate::parser::Parser;\n\n/// Counts tokens without collecting them.\npub fn count(text: &str) -> usize {\n    Parser::new(text).tokens().count()\n}\n");
    write(&wt_a, "src/lib.rs", "pub mod lexer;\npub mod parser;\npub mod stream;\n");
    let turn1 = tree(&a_dir);
    write(&wt_a, "tests/parse.rs", "use app::stream::count;\n\n#[test]\nfn parses() {\n    assert!(true);\n}\n\n#[test]\nfn counts_tokens_lazily() {\n    assert_eq!(count(\"a b  c\"), 3);\n}\n");
    write(&wt_a, "README.md", "# app\n\nA tiny parser that streams tokens instead of buffering them.\n");
    if big {
        for d in 0..40 {
            for f in 0..20 {
                let body: String = (0..62).map(|l| format!("pub fn f{d}_{f}_{l}(x: u64) -> u64 {{ x.wrapping_mul({l}) + {f} }}\n")).collect();
                write(&wt_a, &format!("gen/m{d:02}/file{f:02}.rs"), &body);
            }
        }
    }
    let turn2 = tree(&a_dir);
    // After the turns: an edit by hand, visible in "Uncommitted" and live.
    write(&wt_a, "src/lexer.rs", &LEXER.replace("//! Splits source text into tokens.", "//! Splits source text into whitespace-separated tokens."));

    // Thread B touches the lexer too.
    write(&wt_b, "src/lexer.rs", &LEXER.replace("    pos: usize,\n", "    pos: usize,\n    line: u32,\n").replace("Self { text, pos: 0 }", "Self { text, pos: 0, line: 1 }"));
    sh(&wt_b, &["switch", "-q", "-c", "orbit/lexer-spike"]);

    let changes = |from: &str, to: &str| -> Vec<FileChange> {
        let d = runtime
            .block_on(git.diff(&wt_a, &orbit_core::git::TreeId::new(from), Some(&orbit_core::git::TreeId::new(to))))
            .unwrap();
        d.changes()
    };

    let mut store = Store::open(&data).expect("open store");
    let now = now_ms();
    let project = Project {
        id: ProjectId::new(),
        name: "app".into(),
        path: repo.display().to_string(),
        order: 1,
        scripts: ProjectScripts::default(),
        base_branch: Some("main".into()),
    };
    store.commit(Event::ProjectUpserted(Box::new(project.clone()))).unwrap();
    let thread = |id: ThreadId, title: &str, wt: &Path, branch: &str, turns: u32| Thread {
        id,
        project: Some(project.id),
        title: title.into(),
        created_ms: now - 3_600_000,
        updated_ms: now - 60_000,
        turns,
        workspace: Workspace { branch: Some(branch.into()), worktree: Some(wt.display().to_string()), port_base: None },
        ..Default::default()
    };
    store.commit(Event::ThreadUpserted(Box::new(thread(a, "Stream the parser", &wt_a, "orbit/stream", 2)))).unwrap();
    store.commit(Event::ThreadUpserted(Box::new(thread(b, "Tidy the lexer", &wt_b, "orbit/lexer", 0)))).unwrap();
    store.commit(Event::ThreadUpserted(Box::new(thread(c, "Cover the lexer", &wt_c, "orbit/tests", 0)))).unwrap();
    // Thread D works in the project folder itself, on main.
    write(&repo, "README.md", "# app\n\nA tiny parser.\n\n## Usage\n\n`Parser::new(text).parse()`\n");
    let mut local = thread(ThreadId::new(), "Document the parser", &repo, "main", 0);
    local.workspace.worktree = None;
    store.commit(Event::ThreadUpserted(Box::new(local))).unwrap();
    if hide_tests {
        let mut settings = store.settings().clone();
        settings.review.hide_tests = true;
        store.commit(Event::SettingsChanged(Box::new(settings))).unwrap();
    }
    if let Some(fake) = &forge {
        // The pull request's diff: the thread's two turns.
        let out = Command::new("git").args(["diff", base.as_str(), turn2.as_str()]).current_dir(&wt_a).output().unwrap();
        let bin = seed_forge(&work, &repo, fake, &out.stdout);
        let mut settings = store.settings().clone();
        settings.advanced.gh_binary = bin.join(if cfg!(windows) { "gh.exe" } else { "gh" }).display().to_string();
        store.commit(Event::SettingsChanged(Box::new(settings))).unwrap();
        let mut stream = thread(a, "Stream the parser", &wt_a, "orbit/stream", 2);
        stream.links = vec![
            ThreadLink {
                kind: LinkKind::PullRequest,
                url: "https://github.com/acme/app/pull/12".into(),
                key: "#12".into(),
                title: "Stream tokens from the parser".into(),
                manual: false,
            },
            ThreadLink {
                kind: LinkKind::Issue,
                url: "https://github.com/acme/app/issues/4".into(),
                key: "#4".into(),
                title: "Parsing large files runs out of memory".into(),
                manual: true,
            },
        ];
        store.commit(Event::ThreadUpserted(Box::new(stream))).unwrap();
        std::fs::write(data.join("pr-watch.txt"), format!("{}\thttps://github.com/acme/app/pull/12\n", a.0)).unwrap();
    }

    let end = |base: &str, cp: &str, files: Vec<FileChange>| {
        ItemBody::TurnEnd(TurnSummary {
            duration_ms: 42_000,
            checkpoint: Some(cp.into()),
            base_checkpoint: Some(base.into()),
            files,
            ..Default::default()
        })
    };
    let user = |text: &str| ItemBody::User(UserMessage { text: text.into(), attachments: vec![], steer: false });
    let items = vec![
        item(1, user("Make the parser stream tokens instead of buffering them")),
        item(1, ItemBody::Assistant { text: "The parser now yields tokens lazily through `tokens()`, and `stream::count` uses it.".into() }),
        item(1, end(&base, &turn1, changes(&base, &turn1))),
        item(2, user("Add a test for the streaming path and update the README")),
        item(2, ItemBody::Assistant { text: "Added `counts_tokens_lazily` and described streaming in the README.".into() }),
        item(2, end(&turn1, &turn2, changes(&turn1, &turn2))),
    ];
    for item in items {
        store.commit(Event::ItemUpserted { thread: a, item: Box::new(item) }).unwrap();
    }
    store.sync().unwrap();
    println!("seeded {} and {}", data.display(), work.display());
}

/// A fake `gh` next to its answers, and the repository's remote on GitHub.
fn seed_forge(work: &Path, repo: &Path, fake: &Path, diff: &[u8]) -> PathBuf {
    sh(repo, &["remote", "add", "origin", "https://github.com/acme/app.git"]);
    let bin = work.join("forge-bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(fake, bin.join(if cfg!(windows) { "gh.exe" } else { "gh" })).unwrap();
    let pr = |n: u64, title: &str, author: &str, head: &str, draft: bool, review: &str, checks: &str, labels: &str, hours: u64| {
        format!(
            r#"{{"number":{n},"title":"{title}","author":{{"login":"{author}"}},"state":"OPEN","isDraft":{draft},"headRefName":"{head}","baseRefName":"main","url":"https://github.com/acme/app/pull/{n}","createdAt":"2026-11-20T10:00:00Z","updatedAt":"2026-11-30T{:02}:00:00Z","statusCheckRollup":[{checks}],"reviewDecision":"{review}","additions":{},"deletions":{},"labels":[{labels}],"isCrossRepository":false}}"#,
            23 - hours, 40 + n * 3, n
        )
    };
    let ok = r#"{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"SUCCESS","workflowName":"CI"}"#;
    let bad = r#"{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","workflowName":"CI","detailsUrl":"https://github.com/acme/app/actions/runs/31/job/77","startedAt":"2026-11-30T09:00:00Z","completedAt":"2026-11-30T09:03:12Z"},{"__typename":"CheckRun","name":"lint","status":"COMPLETED","conclusion":"SUCCESS","workflowName":"CI","detailsUrl":"https://github.com/acme/app/actions/runs/31/job/78","startedAt":"2026-11-30T09:00:00Z","completedAt":"2026-11-30T09:00:41Z"},{"__typename":"CheckRun","name":"e2e","status":"IN_PROGRESS","conclusion":null,"workflowName":"CI","startedAt":"2026-11-30T09:00:00Z"}"#;
    let list = [
        pr(12, "Stream tokens from the parser", "orbit-agent", "orbit/stream", false, "CHANGES_REQUESTED", bad, r#"{"name":"perf"}"#, 1),
        pr(11, "Report lexer positions in errors", "dana", "lexer-positions", false, "APPROVED", ok, r#"{"name":"errors"}"#, 3),
        pr(10, "Document the grammar", "lee", "docs-grammar", true, "", "", r#"{"name":"docs"}"#, 6),
        pr(9, "Speed up whitespace skipping", "orbit-agent", "fast-skip", false, "REVIEW_REQUIRED", ok, "", 9),
    ];
    std::fs::write(bin.join("pr_list.json"), format!("[{}]", list.join(","))).unwrap();
    std::fs::write(bin.join("pr_head.json"), format!("[{}]", list[0])).unwrap();
    let detail = list[0].trim_end_matches('}').to_owned()
        + r#","body":"The parser now yields tokens as the lexer finds them instead of buffering the whole file.

- `Parser::tokens()` streams
- `stream::count` counts without collecting

Fixes #4.","headRefOid":"4f9c2d1e8b7a6f5e4d3c2b1a0f9e8d7c6b5a4f3e","mergeable":"MERGEABLE","mergeStateStatus":"BLOCKED","autoMergeRequest":null,"changedFiles":5,"reviews":[{"author":{"login":"dana"},"state":"CHANGES_REQUESTED","body":"Streaming looks right. Can `count` avoid the extra `Parser`?","submittedAt":"2026-11-30T10:00:00Z"}],"comments":[{"author":{"login":"lee"},"body":"Nice memory win on the 400 MB fixture.","createdAt":"2026-11-30T11:00:00Z"}]}"#;
    // The description's line breaks, escaped for JSON.
    std::fs::write(bin.join("pr_view_12.json"), detail.replace('\n', "\\n")).unwrap();
    std::fs::write(bin.join("pr_diff_12.patch"), diff).unwrap();
    std::fs::write(
        bin.join("log_77.txt"),
        "test\tRun tests\t2026-11-30T09:03:00.0000000Z running 3 tests\ntest\tRun tests\t2026-11-30T09:03:01.0000000Z test counts_tokens_lazily ... FAILED\ntest\tRun tests\t2026-11-30T09:03:01.5000000Z thread 'counts_tokens_lazily' panicked at tests/parse.rs:9:5:\ntest\tRun tests\t2026-11-30T09:03:01.6000000Z assertion `left == right` failed\ntest\tRun tests\t2026-11-30T09:03:01.7000000Z   left: 2\ntest\tRun tests\t2026-11-30T09:03:01.8000000Z  right: 3\ntest\tRun tests\t2026-11-30T09:03:02.0000000Z ##[error]Process completed with exit code 101.\n",
    )
    .unwrap();
    let rules = r#"{"rules":[
  {"args":["auth","status"],"stdout":"github.com\n  ✓ Logged in to github.com account orbit-demo (keyring)\n  - Active account: true\n"},
  {"args":["pr","list","--head"],"stdout_file":"pr_head.json"},
  {"args":["pr","list"],"stdout_file":"pr_list.json"},
  {"args":["pr","view","12"],"stdout_file":"pr_view_12.json"},
  {"args":["pr","diff","12"],"stdout_file":"pr_diff_12.patch"},
  {"args":["repo","view"],"stdout":"{\"mergeCommitAllowed\":false,\"squashMergeAllowed\":true,\"rebaseMergeAllowed\":true}"},
  {"args":["run","view","--job","77"],"stdout_file":"log_77.txt"},
  {"args":["issue","list"],"stdout":"[]"}
]}"#;
    std::fs::write(bin.join("fake-forge.json"), rules).unwrap();
    bin
}
