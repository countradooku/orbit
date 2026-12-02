//! End to end: an engine with a scripted fake agent, served on its local
//! control endpoint, driven by the CLI in-process, through the built
//! `orbit` binary, and over MCP.

use std::path::Path;
use std::process::Command as Process;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossfire::{BlockingTxTrait, mpsc};
use orbit_cli::Env;
use orbit_core::engine::Launcher;
use orbit_core::provider::{AgentEvent, BlockKind, SessionHandle, SessionInput, TurnOutcome};
use orbit_core::{EngineHandle, EngineOptions};
use orbit_proto::*;
use serde_json::{Value, json};

/// Environment each fake session was started with, by thread.
type Seen = Arc<Mutex<Vec<(ThreadId, Vec<(String, String)>)>>>;

/// `ask` raises an approval, `question` asks a question, `slow` works until
/// stopped; anything else is answered `echo: <text>`.
fn fake_launcher(seen: Seen) -> Launcher {
    Box::new(move |_kind, spec, events| {
        seen.lock().unwrap().push((spec.thread, spec.env.clone()));
        let (input, rx) = mpsc::bounded_blocking_async::<SessionInput>(64);
        let thread = spec.thread;
        tokio::spawn(async move {
            let emit = |e: AgentEvent| {
                let _ = events.send((thread, e));
            };
            let finish = |emit: &dyn Fn(AgentEvent)| {
                emit(AgentEvent::TurnFinished {
                    outcome: TurnOutcome::Completed,
                    usage: Usage { input_tokens: 10, output_tokens: 5, ..Default::default() },
                    duration_ms: 3,
                })
            };
            emit(AgentEvent::Ready { session_id: "fake".into(), model: None });
            while let Ok(msg) = rx.recv().await {
                let SessionInput::Prompt { text, steer: false, .. } = msg else {
                    if matches!(msg, SessionInput::Shutdown) {
                        return;
                    }
                    continue;
                };
                emit(AgentEvent::TurnStarted { prompt: None });
                let kind = match text.as_str() {
                    "ask" => Some(RequestKind::Command { command: "cargo test".into(), cwd: ".".into(), reason: String::new() }),
                    "question" => Some(RequestKind::Question {
                        header: String::new(),
                        question: "Which database?".into(),
                        options: vec!["SQLite".into(), "Postgres".into()],
                        multi_select: false,
                    }),
                    _ => None,
                };
                if let Some(kind) = kind {
                    emit(AgentEvent::Request { provider_ref: "r1".into(), kind, choices: Vec::new() });
                    while let Ok(msg) = rx.recv().await {
                        if let SessionInput::Resolve { decision, .. } = msg {
                            emit(AgentEvent::BlockDone { block: "b".into(), kind: BlockKind::Text, text: format!("decision: {decision:?}") });
                            break;
                        }
                    }
                    finish(&emit);
                } else if text == "slow" {
                    emit(AgentEvent::Delta { block: "b".into(), kind: BlockKind::Text, text: "working".into() });
                    while let Ok(msg) = rx.recv().await {
                        if matches!(msg, SessionInput::Interrupt) {
                            emit(AgentEvent::TurnFinished { outcome: TurnOutcome::Interrupted, usage: Usage::default(), duration_ms: 1 });
                            break;
                        }
                    }
                } else {
                    for piece in ["echo", ": ", &text] {
                        emit(AgentEvent::Delta { block: "b".into(), kind: BlockKind::Text, text: piece.to_owned() });
                    }
                    emit(AgentEvent::BlockDone { block: "b".into(), kind: BlockKind::Text, text: format!("echo: {text}") });
                    finish(&emit);
                }
            }
        });
        SessionHandle { input }
    })
}

struct Harness {
    engine: EngineHandle,
    endpoint: orbit_net::endpoint::LocalEndpoint,
    seen: Seen,
    data: tempfile::TempDir,
    repo: tempfile::TempDir,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.endpoint.close();
        self.engine.shutdown();
    }
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Process::new("git").args(args).current_dir(dir).output().unwrap().status.success();
    assert!(ok, "git {args:?}");
}

impl Harness {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"]);
        git(repo.path(), &["config", "user.email", "t@example.invalid"]);
        git(repo.path(), &["config", "user.name", "T"]);
        std::fs::write(repo.path().join("README.md"), "hello\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-q", "-m", "init"]);
        let seen = Seen::default();
        let engine = EngineHandle::start_with(
            EngineOptions { data_dir: data.path().to_owned(), probe_providers: false },
            fake_launcher(seen.clone()),
        )
        .unwrap();
        let endpoint = orbit_net::endpoint::start(engine.clone(), data.path(), "test").unwrap();
        Self { engine, endpoint, seen, data, repo }
    }

    fn env(&self) -> Env {
        Env { data: Some(self.data.path().to_owned()), cwd: self.repo.path().to_owned(), ..Env::default() }
    }

    /// Runs the CLI in-process.
    fn run_with(&self, env: Env, args: &str) -> (i32, String, String) {
        let argv = split(args);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = orbit_cli::run(&argv, env, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn run(&self, args: &str) -> (i32, String, String) {
        self.run_with(self.env(), args)
    }

    /// Runs and parses `--json` output; asserts the exit code.
    fn json(&self, args: &str, code: i32) -> Value {
        let (got, out, err) = self.run(&format!("{args} --json"));
        assert_eq!(got, code, "orbit {args}\nstdout: {out}\nstderr: {err}");
        let v: Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("{e}: {out}"));
        if code == 0 || v["ok"] == true { v["result"].clone() } else { v["error"].clone() }
    }

    fn add_project(&self) -> String {
        let r = self.json(&format!("projects add {}", quote(self.repo.path())), 0);
        r["project"]["id"].as_str().unwrap().to_owned()
    }
}

fn quote(p: &Path) -> String {
    format!("\"{}\"", p.display())
}

/// Splits on spaces, keeping "double-quoted" runs together.
fn split(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in args.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            ' ' if !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

#[test]
fn threads_flow_from_new_to_wait_log_and_diff() {
    let h = Harness::new();
    let project = h.add_project();
    assert_eq!(h.json("projects", 0)["projects"][0]["id"], project.as_str());

    // `new --wait` returns the agent's answer.
    let r = h.json("new \"hello there\" --wait --title Greeter", 0);
    let id = r["thread"].as_str().unwrap().to_owned();
    assert_eq!(r["threads"][0]["state"], "idle");
    assert_eq!(r["threads"][0]["last_message"], "echo: hello there");
    let thread = &h.json("threads", 0)["threads"][0];
    assert_eq!(thread["title"], "Greeter");
    assert_eq!(thread["project"]["id"], project.as_str(), "project from the current folder");

    // The engine told the agent who it is.
    let seen = h.seen.lock().unwrap().clone();
    let env = &seen.iter().find(|(t, _)| t.to_string() == id).unwrap().1;
    assert!(env.contains(&("ORBIT_THREAD".to_owned(), id.clone())));
    assert!(env.iter().any(|(k, v)| k == "ORBIT_DATA" && Path::new(v) == h.data.path()));

    // send + wait by title, log, status.
    assert_eq!(h.run("send Greeter again").0, 0);
    let w = h.json(&format!("wait {id}"), 0);
    assert_eq!(w["threads"][0]["last_message"], "echo: again");
    let log = h.json(&format!("log {id}"), 0);
    let kinds: Vec<&str> = log["items"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["user", "assistant", "turn_end", "user", "assistant", "turn_end"]);
    assert_eq!(log["thread"]["unread"], true, "reading through the CLI leaves it unread");
    let (code, text, _) = h.run(&format!("log {id} --limit 2"));
    assert_eq!(code, 0);
    assert!(text.contains("echo: again") && !text.contains("hello there"), "{text}");
    let status = h.json(&format!("status {id}"), 0);
    assert_eq!(status["turns"], 2);
    assert_eq!(status["last_message"], "echo: again");
    let overview = h.json("status", 0);
    assert_eq!(overview["counts"]["idle"], 1);
    assert_eq!(overview["engine"]["kind"], "test");

    // Search finds it; diff runs (no changes by the fake agent).
    let hits = h.json("search again", 0);
    assert_eq!(hits["hits"][0]["thread"], id.as_str());
    assert_eq!(h.json(&format!("diff {id} --stat"), 0)["files"], json!([]));
    assert_eq!(h.json(&format!("diff {id} --since-turn 1 --stat"), 0)["scope"], "since turn 1");
    let digest = h.json(&format!("export {id}"), 0);
    assert!(digest["digest"].as_str().unwrap().contains("hello there"), "{digest}");
    let files = h.json("files READ", 0);
    assert_eq!(files["files"][0]["path"], "README.md");
    h.json(&format!("draft {id} --text \"half a thought\""), 0);

    // settle hides it from the default list; --all shows it.
    h.json(&format!("settle {id}"), 0);
    assert_eq!(h.json("threads", 0)["total"], 0);
    assert_eq!(h.json("threads --all", 0)["total"], 1);
    h.json(&format!("archive {id}"), 0);
    let e = h.json(&format!("send {id} nope"), 1);
    assert!(e["message"].as_str().unwrap().contains("archived"), "{e}");
}

#[test]
fn requests_are_answered_and_wait_reports_needs_you() {
    let h = Harness::new();
    let r = h.json("new ask", 0);
    let id = r["thread"].as_str().unwrap().to_owned();
    assert_eq!(r["details"]["title"], "ask");
    // wait stops with 6 and shows the request.
    let w = h.json(&format!("wait {id} --timeout 10s"), 6);
    assert_eq!(w["threads"][0]["state"], "needs-you");
    assert_eq!(w["threads"][0]["pending"][0]["kind"], "command");
    assert_eq!(w["threads"][0]["result"], "needs_you");
    assert_eq!(h.json("threads --needs-you", 0)["total"], 1);
    // `answer` refuses an approval; `approve` takes it.
    let e = h.json(&format!("answer {id} yes"), 4);
    assert_eq!(e["code"], "not_found");
    let a = h.json(&format!("approve {id}"), 0);
    assert_eq!(a["decision"]["decision"], "allow");
    let w = h.json(&format!("wait {id}"), 0);
    assert_eq!(w["threads"][0]["last_message"], "decision: Allow");

    // Questions take answers.
    h.json(&format!("send {id} question"), 0);
    h.json(&format!("wait {id} --until needs-you"), 0);
    h.json(&format!("answer {id} SQLite"), 0);
    let w = h.json(&format!("wait {id}"), 0);
    assert!(w["threads"][0]["last_message"].as_str().unwrap().contains("SQLite"));
    // Nothing pending now.
    assert_eq!(h.json(&format!("deny {id}"), 4)["code"], "not_found");
}

#[test]
fn the_agents_own_tools_reach_its_thread() {
    let h = Harness::new();
    let id = h.json("new hello --wait", 0)["thread"].as_str().unwrap().to_owned();
    let env = Env { thread: Some(id.clone()), ..h.env() };
    let run = |args: &str| {
        let (code, out, err) = h.run_with(env.clone(), &format!("{args} --json"));
        assert_eq!(code, 0, "orbit {args}\n{out}\n{err}");
    };
    run("tell \"The build is green.\"");
    std::fs::write(h.repo.path().join("shot.png"), [137, 80, 78, 71]).unwrap();
    run("attach shot.png --title Screens");
    std::fs::write(h.repo.path().join("chart.html"), "<h1>Load</h1>").unwrap();
    run("render chart.html --title Load");
    let log = h.json(&format!("log {id}"), 0);
    let kinds: Vec<&str> = log["items"].as_array().unwrap().iter().filter_map(|i| i["delivery"].as_str()).collect();
    assert_eq!(kinds, ["message", "files", "html"]);
    let files: Vec<&Value> = log["items"].as_array().unwrap().iter().filter(|i| i["delivery"] == "files").collect();
    assert_eq!(files[0]["files"][0], "shot.png");

    // A secret waits for the user; giving up leaves the request in the thread.
    let (code, _, _) = h.run_with(env.clone(), "secret API_KEY --why tests --timeout 1s --json");
    assert_eq!(code, 5, "timed out");
    let status = h.json(&format!("status {id}"), 0);
    assert_eq!(status["pending"][0]["kind"], "secret", "{status}");
}

#[test]
fn stop_timeout_and_selectors() {
    let h = Harness::new();
    let id = h.json("new slow", 0)["thread"].as_str().unwrap().to_owned();
    let started = Instant::now();
    let w = h.json(&format!("wait {id} --timeout 1s"), 5);
    assert_eq!(w["timed_out"], true);
    assert!(started.elapsed() < Duration::from_secs(5));
    // --until idle keeps waiting; stop ends the turn.
    h.json(&format!("stop {id}"), 0);
    assert_eq!(h.json(&format!("wait {id} --until idle --timeout 10s"), 0)["threads"][0]["state"], "idle");
    // needs-you on a thread that finished without asking: 8.
    assert_eq!(h.json(&format!("wait {id} --until needs-you --timeout 10s"), 8)["threads"][0]["result"], "idle");
    // Unknown and ambiguous selectors.
    assert_eq!(h.json("status nothing-like-this", 4)["code"], "not_found");
    h.json("new slow", 0);
    let e = h.json("stop slow", 4);
    assert!(e["message"].as_str().unwrap().contains("matches 2 threads"), "{e}");
    // Bad arguments are usage errors, in JSON too.
    assert_eq!(h.json("threads --status asleep", 2)["code"], "usage");
}

#[test]
fn worktree_children_are_linked_to_their_parent() {
    let h = Harness::new();
    h.add_project();
    let parent = h.json("new \"lead the work\" --wait", 0)["thread"].as_str().unwrap().to_owned();
    // A thread started from inside the parent (ORBIT_THREAD) is its child.
    let mut env = h.env();
    env.thread = Some(parent.clone());
    let (code, out, err) = h.run_with(env.clone(), "new \"do part one\" --worktree --wait --json");
    assert_eq!(code, 0, "{out}{err}");
    let child: Value = serde_json::from_str(out.trim()).unwrap();
    let child_id = child["result"]["thread"].as_str().unwrap().to_owned();
    assert_eq!(child["result"]["threads"][0]["last_message"], "echo: do part one");
    let status = h.json(&format!("status {child_id}"), 0);
    assert_eq!(status["parent"], parent.as_str());
    let worktree = status["worktree"].as_str().expect("a worktree");
    assert!(Path::new(worktree).is_dir());
    assert!(status["branch"].as_str().unwrap().starts_with("orbit/"));
    assert_eq!(h.json(&format!("threads --parent {parent}"), 0)["total"], 1);
    let (_, out, _) = h.run_with(env, "threads --parent self --json");
    assert!(out.contains(&child_id));
    // A dry-run merge previews without changing anything.
    let preview = h.json(&format!("merge {child_id} --dry-run --into main"), 0);
    assert_eq!((preview["target"].as_str(), preview["dry_run"].as_bool()), (Some("main"), Some(true)));
    // Forge: where the child's work stands (a local repository, no host).
    let ship = h.json(&format!("ship {child_id}"), 0);
    assert!(ship["stage"].is_string(), "{ship}");
    assert_eq!(ship["branch"], status["branch"]);
    // The parent's detail lists its children.
    assert_eq!(h.json(&format!("status {parent}"), 0)["children"][0]["id"], child_id.as_str());
}

#[test]
fn terminal_run_streams_output_and_passes_the_exit_code() {
    let h = Harness::new();
    let (code, out, err) = h.run("terminal run echo orbit-terminal-ok");
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("orbit-terminal-ok"), "{out:?}");
    // `exit 3` means the same in PowerShell, cmd and POSIX shells.
    assert_eq!(h.run("terminal run \"exit 3\"").0, 3);
    // Flags after the command belong to the command, so --json goes first.
    let (code, out, _) = h.run("--json terminal run --detach echo later");
    assert_eq!(code, 0);
    let r = serde_json::from_str::<Value>(&out).unwrap()["result"].clone();
    let term = r["terminal"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let read = h.json(&format!("terminal read {term}"), 0);
        if read["output"].as_str().unwrap().contains("later") {
            break;
        }
        assert!(Instant::now() < deadline, "{read}");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(h.json("terminal list", 0)["terminals"].as_array().unwrap().iter().any(|t| t["id"] == term.as_str()));
}

#[test]
fn policy_files_are_checked_without_an_engine_and_shown_by_one() {
    let dir = tempfile::tempdir().unwrap();
    let env = Env { data: Some(dir.path().to_owned()), cwd: dir.path().to_owned(), ..Env::default() };
    let run = |args: &str| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = orbit_cli::run(&split(args), env.clone(), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    };
    std::fs::write(
        dir.path().join("good.json"),
        r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"agents.default_access":{"value":"readonly","locked":true}},"limits":{"maxAccess":"ask"}}"#,
    )
    .unwrap();
    let (code, out, _) = run("policy check good.json");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("is a valid policy") && out.contains("Locked: agents.default_access") && out.contains("Ask first"));

    std::fs::write(dir.path().join("bad.json"), r#"{"schemaVersion":1,"organization":"X","settings":{"nope":{"value":1}}}"#).unwrap();
    let (code, _, err) = run("policy check bad.json");
    assert_eq!(code, 1);
    assert!(err.contains("unknown setting \"nope\""), "{err}");
    let (code, _, err) = run("policy check missing.json");
    assert_eq!(code, 1);
    assert!(err.contains("Couldn’t read"), "{err}");

    let (code, out, _) = run("policy settings --json");
    assert_eq!(code, 0);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["result"]["settings"]["sessions.idle_minutes"], 15);
    assert_eq!(v["result"]["settings"]["activity"], "balanced");

    // A running engine without a policy says so.
    let h = Harness::new();
    let (code, out, _) = h.run("policy show");
    assert_eq!(code, 0);
    assert!(out.starts_with("No managed policy."), "{out}");
}

#[test]
fn the_hosts_theme_is_set_shown_and_cleared() {
    let h = Harness::new();
    assert_eq!(h.json("theme show", 0), serde_json::json!({"scheme": "system", "light": "Orbit Light", "dark": "Orbit Dark"}));
    h.json("theme set \"Tokyo Night\" --for dark --scheme dark", 0);
    let shown = h.json("theme show", 0);
    assert_eq!((shown["scheme"].as_str(), shown["dark"].as_str(), shown["light"].as_str()), (Some("dark"), Some("Tokyo Night"), Some("Orbit Light")));
    h.json("theme clear", 0);
    assert_eq!(h.json("theme show", 0)["dark"], "Orbit Dark");
}

#[test]
fn a_theme_file_is_published_with_its_background_listed_and_unpublished() {
    let h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("harbor.json");
    std::fs::write(&file, r#"{"name": "Harbor", "themes": [{"name": "Harbor Light", "mode": "light"}, {"name": "Harbor Dark", "mode": "dark"}]}"#).unwrap();
    let image = dir.path().join("harbor.png");
    std::fs::write(&image, b"\x89PNG\r\n\x1a\nnot really").unwrap();
    assert_eq!(h.json("theme published", 0)["published"], serde_json::json!([]));
    let made = h.json(&format!("theme publish \"{}\" --background \"{}\"", file.display(), image.display()), 0);
    assert_eq!(made["published"][0]["name"], "Harbor");
    assert_eq!(made["published"][0]["background"], "png");
    assert_eq!(made["published"][0]["themes"], serde_json::json!(["Harbor Light", "Harbor Dark"]));
    // Not an image of the type it claims: refused.
    std::fs::write(&image, b"GIF89a").unwrap();
    h.json(&format!("theme publish \"{}\" --background \"{}\"", file.display(), image.display()), 1);
    h.json("theme set \"Harbor Dark\" --for dark", 0);
    assert_eq!(h.json("theme show", 0)["dark"], "Harbor Dark");
    assert_eq!(h.json("theme unpublish \"Harbor Dark\"", 0)["published"], serde_json::json!([]));
}

#[test]
fn no_engine_is_exit_3() {
    let dir = tempfile::tempdir().unwrap();
    let env = Env { data: Some(dir.path().to_owned()), ..Env::default() };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = orbit_cli::run(&split("threads"), env, &mut out, &mut err);
    assert_eq!(code, 3);
    assert!(String::from_utf8(err).unwrap().contains("Orbit isn’t running"));
}

// ── Through the built binary ────────────────────────────────────────────

fn binary() -> Process {
    let mut cmd = Process::new(env!("CARGO_BIN_EXE_orbit"));
    for var in ["ORBIT_HOST", "ORBIT_TOKEN", "ORBIT_THREAD", "ORBIT_PARENT_THREAD"] {
        cmd.env_remove(var);
    }
    cmd
}

#[test]
fn the_binary_talks_to_the_endpoint_quickly() {
    let h = Harness::new();
    h.json("new \"from the binary test\" --title \"from the binary test\" --wait", 0);
    let mut times = Vec::new();
    for _ in 0..5 {
        let started = Instant::now();
        let out = binary().args(["threads", "--json"]).env("ORBIT_DATA", h.data.path()).output().unwrap();
        times.push(started.elapsed());
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["result"]["threads"][0]["title"], "from the binary test");
    }
    times.sort();
    eprintln!("orbit threads --json: median {:?} (min {:?})", times[2], times[0]);
    let out = binary().args(["status", "latest"]).env("ORBIT_DATA", h.data.path()).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("from the binary test"));
    // Usage errors exit 2 with clap's message on stderr.
    let out = binary().args(["threads", "--status", "asleep"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    // Self-description needs no engine.
    let out = binary().args(["help", "--json"]).env("ORBIT_DATA", h.data.path()).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["result"]["commands"].as_array().unwrap().len() > 20);
}

/// One JSON-RPC exchange over the binary's pipes.
struct McpProcess {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl McpProcess {
    fn start(data: &Path, thread: Option<&str>) -> Self {
        let mut cmd = binary();
        cmd.arg("mcp").env("ORBIT_DATA", data).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
        if let Some(thread) = thread {
            cmd.env("ORBIT_THREAD", thread);
        }
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, stdout }
    }

    fn send(&mut self, msg: Value) {
        use std::io::Write;
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn recv(&mut self) -> Value {
        use std::io::BufRead;
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    }

    fn call(&mut self, id: u64, tool: &str, args: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": tool, "arguments": args}}));
        let reply = self.recv();
        assert_eq!(reply["id"], id, "{reply}");
        reply["result"].clone()
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn mcp_over_the_binary_pipes() {
    let h = Harness::new();
    h.add_project();
    let parent = h.json("new \"I lead\" --access ask --wait", 0)["thread"].as_str().unwrap().to_owned();
    let mut mcp = McpProcess::start(h.data.path(), Some(&parent));

    mcp.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}
    }}));
    let init = mcp.recv();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "orbit");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    mcp.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let tools = mcp.recv();
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for want in ["list_threads", "start_thread", "send_message", "wait", "read_thread", "get_diff", "approve_request"] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }

    // A child in a worktree, linked to the caller, with access capped.
    let started = mcp.call(3, "start_thread", json!({"prompt": "part two", "worktree": true, "access": "full"}));
    assert_eq!(started["isError"], false, "{started}");
    let child = started["structuredContent"]["thread"].as_str().unwrap().to_owned();
    assert_eq!(started["structuredContent"]["access_capped"], true);
    let waited = mcp.call(4, "wait", json!({"threads": [child.clone()], "timeout": 30}));
    assert_eq!(waited["structuredContent"]["threads"][0]["last_message"], "echo: part two", "{waited}");
    let listed = mcp.call(5, "list_threads", json!({"parent": "self"}));
    assert_eq!(listed["structuredContent"]["threads"][0]["id"], child.as_str());
    assert_eq!(listed["structuredContent"]["threads"][0]["access"], "ask");
    assert_eq!(listed["structuredContent"]["threads"][0]["parent"], parent.as_str());
    let read = mcp.call(6, "read_thread", json!({"thread": child.clone()}));
    assert_eq!(read["structuredContent"]["items"][1]["text"], "echo: part two");
    // Text content mirrors the structured result.
    let text: Value = serde_json::from_str(read["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, read["structuredContent"]);

    // Agents may not stop the user's other threads.
    let other = h.json("new unrelated", 0)["thread"].as_str().unwrap().to_owned();
    let refused = mcp.call(7, "stop_thread", json!({"thread": other}));
    assert_eq!(refused["isError"], true);
    // Bad arguments are tool errors with the reason.
    let bad = mcp.call(8, "list_threads", json!({"status": "asleep"}));
    assert_eq!(bad["isError"], true);
    assert!(bad["content"][0]["text"].as_str().unwrap().contains("status"));
    // Unknown methods and tools are protocol errors.
    mcp.send(json!({"jsonrpc": "2.0", "id": 9, "method": "nope"}));
    assert_eq!(mcp.recv()["error"]["code"], -32601);
    mcp.send(json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "nope"}}));
    assert_eq!(mcp.recv()["error"]["code"], -32602);
    mcp.send(json!({"jsonrpc": "2.0", "id": 11, "method": "ping"}));
    assert_eq!(mcp.recv()["result"], json!({}));
}

#[test]
fn mcp_in_process_runs_calls_concurrently() {
    let h = Harness::new();
    let slow = h.json("new slow", 0)["thread"].as_str().unwrap().to_owned();
    let env = h.env();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (server_read, server_write) = tokio::io::split(server);
        let ctx = orbit_cli::exec::Ctx::new(env, Default::default(), orbit_cli::exec::Origin::Tool);
        tokio::task::spawn_local(orbit_cli::mcp::serve(ctx, server_read, server_write));
        let (client_read, mut client_write) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(client_read).lines();
        let mut send = async |v: Value| {
            client_write.write_all(format!("{v}\n").as_bytes()).await.unwrap();
        };
        // A long wait, then a quick list: the list must answer first.
        send(json!({"jsonrpc": "2.0", "id": "w", "method": "tools/call", "params": {"name": "wait", "arguments": {"threads": [slow], "timeout": "3s"}}})).await;
        send(json!({"jsonrpc": "2.0", "id": "l", "method": "tools/call", "params": {"name": "list_threads", "arguments": {}}})).await;
        let first: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(first["id"], "l");
        let second: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(second["id"], "w");
        assert_eq!(second["result"]["structuredContent"]["timed_out"], true);
        assert_eq!(second["result"]["structuredContent"]["exit"], 5);
        // Garbage is a parse error with a null id.
        send(json!("not an object")).await;
        let reply: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], -32600);
        client_write.write_all(b"{oops\n").await.unwrap();
        let reply: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!((reply["error"]["code"].clone(), reply["id"].clone()), (json!(-32700), Value::Null));
    });
}

#[test]
fn workflows_are_listed_started_answered_and_cancelled_from_the_command_line() {
    let h = Harness::new();
    assert_eq!(h.json("workflow list", 0), json!([]));
    // A file saved in the workflows folder is picked up as it is written.
    let flow = "title = \"Ship it\"\ninput = { version = \"string\" }\n\n[[trigger]]\nwebhook = true\n\n[[step]]\nid = \"ok\"\nask = \"Ship {{input.version}}?\"\nchoices = [\"Ship\", \"Hold\"]\n\n[[step]]\nid = \"say\"\nrun = \"echo shipped {{input.version}}\"\n";
    let dir = h.data.path().join("workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ship.toml"), flow).unwrap();
    std::fs::write(dir.join("broken.toml"), "nope = 1").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let list = loop {
        let list = h.json("workflow list", 0);
        if list.as_array().unwrap().len() == 2 {
            break list;
        }
        assert!(std::time::Instant::now() < deadline, "the files were never read: {list}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(list[0]["error"].as_str().unwrap().contains("nope"), "{list}");
    assert_eq!(list[1]["title"], "Ship it");
    assert_eq!(list[1]["steps"], json!(["ok", "say"]));
    assert!(list[1]["hook"].as_str().unwrap().contains("/hooks/w/"));
    assert_eq!(h.json("workflow hooks", 0).as_array().unwrap().len(), 1);

    // Missing input is refused; a key makes a second start return the first run.
    assert!(h.json("workflow start ship", 1)["message"].as_str().unwrap().contains("version"));
    let started = h.json("workflow start ship --input version=3.1 --key v3.1 --wait --timeout 10s", 0);
    assert_eq!(started["status"], "waiting");
    assert_eq!(started["question"]["title"], "Ship 3.1?");
    let id = started["id"].as_str().unwrap().to_owned();
    let again = h.json("workflow start ship --input version=3.1 --key v3.1", 0);
    assert_eq!(again["id"], id.as_str());
    assert_eq!(h.json("workflow questions", 0).as_array().unwrap().len(), 1);
    assert_eq!(h.json("workflow runs --status needs-you", 0).as_array().unwrap().len(), 1);

    // A wrong answer is refused; the right one finishes the run.
    assert!(h.json(&format!("workflow answer {id} maybe"), 1)["message"].as_str().unwrap().contains("Ship, Hold"));
    h.json(&format!("workflow answer {id} Ship"), 0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let shown = loop {
        let shown = h.json(&format!("workflow show {id}"), 0);
        if shown["status"] != "running" {
            break shown;
        }
        assert!(std::time::Instant::now() < deadline, "{shown}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(shown["status"], "succeeded", "{shown}");
    assert!(shown["steps"][1]["output"]["stdout"].as_str().unwrap().contains("shipped 3.1"));

    // Cancelling a waiting run.
    let other = h.json("workflow start ship --input version=4", 0);
    let other = other["id"].as_str().unwrap().to_owned();
    assert_eq!(h.json(&format!("workflow cancel {other} --reason later"), 0)["cancelled"], true);
    assert_eq!(h.json(&format!("workflow show {other}"), 0)["detail"], "later");
    assert_eq!(h.json("workflow show wfr_nothing", 4)["code"], "not_found");
}

#[test]
fn workflow_tags_subjects_reasons_signals_and_the_store_from_the_command_line() {
    let h = Harness::new();
    let flow = "tags = [\"ops\"]\nasks = { approval = \"Approvals\" }\n\n[[step]]\nid = \"ok\"\nask = \"Deploy?\"\nkind = \"approval\"\nchoices = [\"Go\", { value = \"Hold\", description = \"Not now\", require_reason = true }]\n\n[[step]]\nid = \"wait\"\nwait = \"deploys\"\n\n[[step]]\nid = \"keep\"\nset = { env = \"{{steps.wait.payload}}\" }\n";
    let dir = h.data.path().join("workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("deploy.toml"), flow).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while h.json("workflow list", 0).as_array().unwrap().is_empty() {
        assert!(std::time::Instant::now() < deadline, "the file was never read");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let started = h.json("workflow start deploy --tag nightly --subject #12 --wait --timeout 10s", 0);
    let id = started["id"].as_str().unwrap().to_owned();
    assert_eq!(started["tags"], json!(["ops", "nightly"]));
    assert_eq!(started["subjects"], json!(["#12"]));
    assert_eq!(started["question"]["kind"], "approval");
    assert_eq!(started["question"]["options"][1]["require_reason"], true);
    assert_eq!(h.json("workflow runs --tag nightly", 0).as_array().unwrap().len(), 1);
    assert_eq!(h.json("workflow runs --subject 12", 0).as_array().unwrap().len(), 1);
    assert_eq!(h.json("workflow runs --tag other", 0).as_array().unwrap().len(), 0);
    assert_eq!(h.json("workflow questions --kind approval", 0).as_array().unwrap().len(), 1);
    assert_eq!(h.json("workflow questions --kind other", 0).as_array().unwrap().len(), 0);
    // Hold needs a reason, and the answer says who gave it.
    assert!(h.json(&format!("workflow answer {id} Hold"), 1)["message"].as_str().unwrap().contains("reason"));
    h.json(&format!("workflow answer {id} Go"), 0);
    // The run waits on its channel until a signal comes.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let shown = h.json(&format!("workflow show {id}"), 0);
        if shown["steps"][1]["status"] == "waiting" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{shown}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let sent = h.json("workflow signal deploy --channel deploys prod", 0);
    assert!(sent["result"].as_str().unwrap().contains("Delivered"), "{sent}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let store = h.json("workflow store list", 0);
        if store["env"] == "prod" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{store}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let shown = h.json(&format!("workflow show {id}"), 0);
    assert_eq!(shown["steps"][0]["output"]["answered_by"], "orbit CLI");
    assert_eq!(h.json("workflow store set count 3", 0)["count"], 3);
    assert_eq!(h.json("workflow store delete count", 0).get("count"), None);
}

#[test]
fn automations_are_created_run_paused_and_deleted_from_the_command_line() {
    let h = Harness::new();
    h.add_project();
    assert_eq!(h.json("automation list", 0), json!([]));

    // A schedule in a time zone, run in the project folder.
    let created = h.json(
        "automation create \"Standup for {date}\" --name Standup --rule \"FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=9\" --tz Europe/London --target project --notify failures",
        0,
    );
    let id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["name"], "Standup");
    assert_eq!(created["triggers"][0], "rule FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=9 (Europe/London)");
    assert!(created["next_run_ms"].as_u64().unwrap() > now_ms());
    assert_eq!(created["agent"]["access"], "auto-edit", "unattended runs don't wait for approvals");
    assert_eq!(created["on_finish"]["notify"], "failures");

    // Bad input is refused with a reason.
    let error = h.json("automation create hi --cron \"61 * * * *\"", 1);
    assert!(error["message"].as_str().unwrap().contains("minute"), "{error}");
    assert_eq!(h.json("automation create hi", 2)["code"], "usage");
    assert_eq!(h.json("automation create hi --on issue-labeled", 2)["code"], "usage");

    // Run now, wait, and read the history; by name.
    let run = h.json("automation run standup --wait", 0);
    assert_eq!(run["status"], "succeeded");
    assert_eq!(run["reason"], "run now");
    assert_eq!(run["tokens"], 15);
    assert!(run["summary"].as_str().unwrap().starts_with("echo: Standup for 20"), "{run}");
    let history = h.json("automation history Standup", 0);
    assert_eq!(history.as_array().unwrap().len(), 1);
    let (code, text, _) = h.run("automation show Standup");
    assert_eq!(code, 0);
    assert!(text.contains("✓") && text.contains("Standup for {date}"), "{text}");

    // A recipe, with its placeholder filled in, created paused.
    let triage = h.json("automation create --recipe triage-issues --label bug --paused", 0);
    assert_eq!(triage["triggers"][0], "on new issues labeled bug");
    assert_eq!(triage["paused"], true);
    assert_eq!(triage["agent"]["access"], "readonly", "the recipe's own access");
    assert_eq!(triage["recipe"], "triage-issues");

    // A webhook with a signature check, a filter and a dedupe key; its
    // address rotates.
    let hook = h.json(
        "automation create \"Triage {{body.issue.number}}\" --name Hook --target project --on webhook --secret s3 --filter \"body.action=opened;body.draft!=true\" --dedupe \"{{headers.x-github-delivery}}\"",
        0,
    );
    let first = hook["triggers"][0].as_str().unwrap().to_owned();
    assert!(first.starts_with("webhook http://") && first.contains("/hooks/"), "{first}");
    assert_eq!(h.json("automation deliveries Hook", 0), json!([]));
    let rotated = h.json("automation rotate-hook Hook", 0);
    assert!(rotated["url"].as_str().unwrap().contains("/hooks/"), "{rotated}");
    assert_ne!(format!("webhook {}", rotated["url"].as_str().unwrap()), first);
    assert_eq!(h.json("automation rotate-hook Standup", 2)["code"], "usage");
    assert_eq!(h.json("automation delete Hook", 0)["deleted"], true);
    // Once, at a local time.
    let once = h.json("automation create later --name Later --target project --at \"2999-01-01 09:00\"", 0);
    assert!(once["triggers"][0].as_str().unwrap().starts_with("once "), "{once}");
    assert_eq!(h.json("automation delete Later", 0)["deleted"], true);

    // Pause, resume, delete.
    assert_eq!(h.json(&format!("automation pause {id}"), 0)["paused"], true);
    assert_eq!(h.json("automation list", 0)[0]["paused"], true);
    assert_eq!(h.json(&format!("automation resume {id}"), 0)["paused"], false);
    assert_eq!(h.json(&format!("automation delete {id}"), 0)["deleted"], true);
    assert_eq!(h.json("automation list", 0).as_array().unwrap().len(), 1);
    assert_eq!(h.json("automation show nothing-like-this", 4)["code"], "not_found");
}

#[test]
fn plugins_are_started_checked_installed_approved_and_removed() {
    let h = Harness::new();
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().display().to_string();

    // new + validate, here, without the engine.
    let r = h.json(&format!("plugin new my-notes --name \"My notes\" --dir \"{dir}\""), 0);
    let created = r["path"].as_str().unwrap().to_owned();
    let r = h.json(&format!("plugin validate \"{created}\""), 0);
    assert_eq!((r["id"].as_str(), r["tier"].as_str()), (Some("my-notes"), Some("data")));
    assert!(r["hash"].as_str().unwrap().starts_with("blake3:"));
    let manifest = Path::new(&created).join("orbit-plugin.toml");
    std::fs::write(&manifest, std::fs::read_to_string(&manifest).unwrap() + "\ncolour = \"blue\"\n").unwrap();
    let (code, _, err) = h.run(&format!("plugin validate \"{created}\""));
    assert_eq!(code, 1);
    assert!(err.contains("unknown field `colour`"), "{err}");

    // A plugin that asks for capabilities waits for approval.
    let guard = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/guard-rm");
    let r = h.json(&format!("plugin install \"{}\"", guard.display()), 0);
    assert_eq!(r["status"], "needs approval");
    assert_eq!(r["capabilities"], json!(["hooks.tools"]));
    let (_, out, _) = h.run(&format!("plugin install \"{}\"", guard.display()));
    assert!(out.contains("See every agent tool call"), "{out}");
    assert!(out.contains("orbit plugin enable guard-rm --yes"), "{out}");

    h.json("plugin enable guard-rm --yes", 0);
    let list = h.json("plugin list", 0);
    let row = list["plugins"].as_array().unwrap().iter().find(|p| p["id"] == "guard-rm").unwrap().clone();
    assert_eq!((row["status"].as_str(), row["granted"].clone()), (Some("on"), json!(["hooks.tools"])));

    // Packed archives install too (the theme example: one click, no consent).
    let archive = work.path().join("midnight.orbitplugin");
    let theme = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/midnight-theme");
    h.json(&format!("plugin pack \"{}\" --out \"{}\"", theme.display(), archive.display()), 0);
    let r = h.json(&format!("plugin install \"{}\"", archive.display()), 0);
    assert_eq!(r["status"], "on");

    h.json("plugin disable guard-rm", 0);
    let logs = h.json("plugin logs guard-rm", 0);
    let calls: Vec<&str> = logs["logs"].as_array().unwrap().iter().map(|l| l["call"].as_str().unwrap()).collect();
    assert!(calls.contains(&"install") && calls.contains(&"grant") && calls.contains(&"disable"), "{calls:?}");
    h.json("plugin remove guard-rm", 0);
    let e = h.json("plugin enable guard-rm", 4);
    assert_eq!(e["code"], "not_found");
    assert!(h.json("plugin install https://example.invalid/x", 2)["message"].as_str().unwrap().contains("--commit"));
}

#[test]
fn a_signed_in_agent_is_held_to_its_level_until_revoked_and_reads_the_feed() {
    let h = Harness::new();
    h.json("new hello", 0);
    let granted = h.engine.call(Command::Host(HostCommand::Outside(OutsideCommand::Grant { name: "Codex".into(), level: AgentLevel::ReadOnly })));
    let Ok(Reply::Host(HostReply::Outside(OutsideReply::Granted { grant, token }))) = granted.recv().unwrap() else { panic!() };
    let listed = h.json("mcp sign-ins", 0);
    assert_eq!(listed[0]["level"], "read-only");
    assert_eq!(listed[0]["name"], "Codex");
    let env = h.env();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let local = tokio::task::LocalSet::new();
    let id = grant.id.clone();
    let engine = h.engine.clone();
    let revoke = move || {
        let done = engine.call(Command::Host(HostCommand::Outside(OutsideCommand::Revoke { id: id.clone() }))).recv().unwrap();
        assert!(done.is_ok());
    };
    local.block_on(&rt, async move {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (server_read, server_write) = tokio::io::split(server);
        let mut ctx = orbit_cli::exec::Ctx::new(env, Default::default(), orbit_cli::exec::Origin::Tool);
        ctx.grant = Some(token);
        tokio::task::spawn_local(orbit_cli::mcp::serve(ctx, server_read, server_write));
        let (client_read, mut client_write) = tokio::io::split(client);
        let mut lines = tokio::io::BufReader::new(client_read).lines();
        let mut call = async |id: u32, name: &str, arguments: Value| -> Value {
            let message = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
            client_write.write_all(format!("{message}\n").as_bytes()).await.unwrap();
            let reply: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            reply["result"].clone()
        };
        let read = call(1, "list_threads", json!({})).await;
        assert_eq!(read["isError"], false, "{read}");
        let refused = call(2, "start_thread", json!({"prompt": "go"})).await;
        assert_eq!(refused["isError"], true);
        assert!(refused["content"][0]["text"].as_str().unwrap().contains("read only"), "{refused}");
        // The feed: the thread made above and its turn.
        let feed = call(3, "milestones", json!({"kind": "thread."})).await;
        assert_eq!(feed["structuredContent"]["milestones"][0]["kind"], "thread.created", "{feed}");
        // Revoked: the next call is refused.
        revoke();
        let gone = call(4, "list_threads", json!({})).await;
        assert_eq!(gone["isError"], true);
        assert!(gone["content"][0]["text"].as_str().unwrap().contains("revoked"), "{gone}");
    });
    assert_eq!(h.json("mcp sign-ins", 0), json!([]));
}

#[test]
fn guest_links_are_made_listed_and_revoked_from_the_command_line() {
    let h = Harness::new();
    let thread = h.json("new hello", 0)["thread"].as_str().unwrap().to_owned();
    // A Labs feature: refused until it is switched on.
    h.json(&format!("guest create {thread} --label Dana"), 1);
    let mut settings = orbit_proto::Settings::default();
    settings.labs.guest_sharing = true;
    h.engine.call(orbit_proto::Command::UpdateSettings { settings: Box::new(settings) }).recv().unwrap().unwrap();
    let made = h.json(&format!("guest create {thread} --label Dana --hours 3 --view-only"), 0);
    assert!(made["url"].as_str().unwrap().contains("/guest/"), "{made}");
    assert_eq!(made["reply"], false);
    assert_eq!(made["label"], "Dana");
    let id = made["id"].as_str().unwrap().to_owned();
    assert_eq!(h.json(&format!("guest list {thread}"), 0).as_array().unwrap().len(), 1);
    h.json(&format!("guest revoke {id}"), 0);
    assert_eq!(h.json("guest list", 0), json!([]));
}
