//! MCP Apps against a scripted MCP server (`tests/support/fake_agent.rs`
//! speaking JSON-RPC 2.0 lines): Orbit's own client, the app it reads, the
//! requests it relays, and the same through the engine's `Command::McpApp`.

#[path = "support/agent.rs"]
mod support;

use std::time::{Duration, Instant};

use crossfire::{BlockingTxTrait, mpsc};
use orbit_core::engine::Launcher;
use orbit_core::mcp_apps::{self, Call, McpClient, ServerConfig, Transport};
use orbit_core::provider::{AgentEvent, BlockKind, SessionHandle, SessionInput, TurnOutcome};
use orbit_core::{EngineHandle, EngineOptions};
use orbit_proto::*;
use sonic_rs::{JsonValueTrait, Value, json};
use support::*;

const APP_HTML: &str = "<!doctype html><html><body><script>parent.postMessage({})</script></body></html>";

fn server_script() -> Value {
    json!({"protocol": "acp",
      "handlers": {
        "initialize": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}, "resources": {}}, "serverInfo": {"name": "charts", "version": "1"}},
        "tools/list": {"tools": [
            {"name": "plot", "title": "Plot a chart", "inputSchema": {"type": "object"},
             "_meta": {"ui": {"resourceUri": "ui://charts/plot.html"}}},
            {"name": "refresh", "inputSchema": {"type": "object"}, "_meta": {"ui": {"visibility": ["app"]}}},
            {"name": "drop_table", "inputSchema": {"type": "object"}, "_meta": {"ui": {"visibility": ["model"]}}}
        ]},
        "resources/read": {"contents": [{"uri": "ui://charts/plot.html", "mimeType": "text/html;profile=mcp-app", "text": APP_HTML,
            "_meta": {"ui": {"prefersBorder": true, "csp": {"connectDomains": ["https://api.charts.example"]}}}}]},
        "tools/call": {"content": [{"type": "text", "text": "refreshed"}], "structuredContent": {"points": 3}}
      },
      "steps": [
        {"expect": "initialize", "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "charts"}}},
        {"send": {"jsonrpc": "2.0", "id": 50, "method": "roots/list"}},
        {"awaitResponse": 50}
      ]})
}

fn stdio(fake: &Fake) -> ServerConfig {
    ServerConfig {
        name: "charts".into(),
        transport: Transport::Stdio { command: fake.exe.display().to_string(), args: vec![], env: vec![], cwd: None },
    }
}

#[tokio::test]
async fn orbits_client_reads_the_app_and_relays_only_what_apps_may_call() {
    let fake = Fake::new("charts-mcp", server_script());
    let client = McpClient::connect(&stdio(&fake), fake.dir.path()).await.unwrap();
    let call = Call { name: "mcp__charts__plot".into(), input: r#"{"series":"cpu"}"#.into(), output: "3 points".into(), is_error: false };
    let McpAppReply::App(view) = mcp_apps::open(&client, "plot", &call).await.unwrap() else { panic!() };
    assert_eq!((view.server.as_str(), view.tool.as_str(), view.title.as_deref()), ("charts", "plot", Some("Plot a chart")));
    assert!(view.prefers_border);
    assert!(view.html.starts_with("<!doctype html><meta http-equiv=\"Content-Security-Policy\""), "{}", view.html);
    assert!(view.html.contains("connect-src https://api.charts.example"));
    assert!(view.html.ends_with("</html>"));
    assert_eq!(view.input, r#"{"series":"cpu"}"#);
    assert!(view.result.contains("3 points"));

    let refreshed = mcp_apps::request(&client, "tools/call", r#"{"name":"refresh","arguments":{}}"#).await.unwrap();
    assert!(refreshed.contains("refreshed"));
    let refused = mcp_apps::request(&client, "tools/call", r#"{"name":"drop_table","arguments":{}}"#).await;
    assert!(refused.unwrap_err().contains("can't call"), "model-only tools stay out of reach");
    assert!(mcp_apps::request(&client, "prompts/get", "{}").await.is_err());

    let McpAppReply::NoApp(_) = mcp_apps::open(&client, "refresh", &call).await.unwrap() else { panic!("refresh has no app") };

    // The handshake announced the extension and the server's own request
    // was answered with the working folder.
    let init = &fake.sent("method", "initialize")[0];
    assert_eq!(
        at(init, &["params", "capabilities", "extensions", "io.modelcontextprotocol/ui", "mimeTypes", "0"]).and_then(|v| v.as_str()),
        Some("text/html;profile=mcp-app")
    );
    assert_eq!(fake.sent("method", "notifications/initialized").len(), 1);
    let roots = fake.received().into_iter().find(|m| m.get("id").and_then(|i| i.as_u64()) == Some(50)).unwrap();
    assert!(str_at(&roots, &["result", "roots", "0", "uri"]).is_some_and(|u| u.starts_with("file://")));
    let calls = fake.sent("method", "tools/call");
    assert_eq!(calls.len(), 1, "the refused call never reached the server");
}

#[tokio::test]
async fn a_server_orbit_cant_start_says_so() {
    let missing = ServerConfig {
        name: "gone".into(),
        transport: Transport::Stdio { command: "definitely-not-an-mcp-server-xyz".into(), args: vec![], env: vec![], cwd: None },
    };
    assert!(McpClient::connect(&missing, &std::env::temp_dir()).await.unwrap_err().contains("not found"));
    let http = ServerConfig { name: "remote".into(), transport: Transport::Http { url: "https://example.com/mcp".into() } };
    assert!(McpClient::connect(&http, &std::env::temp_dir()).await.unwrap_err().contains("HTTP"));
}

// ── Through the engine ───────────────────────────────────────────────────

/// An agent whose every turn calls the `charts` server's `plot` tool and
/// `Bash`.
fn launcher() -> Launcher {
    Box::new(|_kind, spec, events| {
        let (input, rx) = mpsc::bounded_blocking_async::<SessionInput>(64);
        let thread = spec.thread;
        tokio::spawn(async move {
            let emit = |e: AgentEvent| {
                let _ = events.send((thread, e));
            };
            emit(AgentEvent::Ready { session_id: "s".into(), model: None });
            while let Ok(msg) = rx.recv().await {
                match msg {
                    SessionInput::Prompt { .. } => {
                        emit(AgentEvent::TurnStarted { prompt: None });
                        for (id, kind, name) in [("toolu_plot", ToolKind::Mcp, "mcp__charts__plot"), ("toolu_bash", ToolKind::Command, "Bash")] {
                            emit(AgentEvent::ToolStarted(ToolCall {
                                call_id: id.into(),
                                kind,
                                name: name.into(),
                                title: name.into(),
                                input: r#"{"series":"cpu"}"#.into(),
                                output: String::new(),
                                output_blob: None,
                                exit_code: None,
                                files: vec![],
                            }));
                            emit(AgentEvent::ToolFinished {
                                call_id: id.into(),
                                output: "3 points".into(),
                                is_error: false,
                                exit_code: None,
                                files: vec![],
                            });
                        }
                        emit(AgentEvent::BlockDone { block: "b".into(), kind: BlockKind::Text, text: "plotted".into() });
                        emit(AgentEvent::TurnFinished { outcome: TurnOutcome::Completed, usage: Usage::default(), duration_ms: 1 });
                    }
                    SessionInput::Shutdown => return,
                    _ => {}
                }
            }
        });
        SessionHandle { input }
    })
}

fn call(engine: &EngineHandle, command: Command) -> Result<Reply, String> {
    engine.call(command).recv().unwrap()
}

#[test]
fn the_engine_opens_the_app_of_a_tool_call_and_relays_its_requests() {
    let fake = Fake::new("charts-mcp", server_script());
    // The project's `.mcp.json` is where Claude Code (the default agent)
    // finds the server, so Orbit finds it there too.
    let mcp = json!({"mcpServers": {"charts": {"command": fake.exe.display().to_string()}}});
    std::fs::write(fake.dir.path().join(".mcp.json"), sonic_rs::to_string(&mcp).unwrap()).unwrap();
    let data = tempfile::tempdir().unwrap();
    let engine = EngineHandle::start_with(EngineOptions { data_dir: data.path().into(), probe_providers: false }, launcher()).unwrap();
    let sub = engine.subscribe(0, 0).recv().unwrap();
    let Ok(Reply::Project(project)) = call(&engine, Command::AddProject { path: fake.dir.path().display().to_string() }) else { panic!() };
    let Ok(Reply::Thread(thread)) =
        call(&engine, Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false })
    else {
        panic!()
    };
    call(&engine, Command::Send { thread, text: "plot cpu".into(), attachments: vec![], steer: false }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "the turn never finished");
        match sub.events.try_recv() {
            Ok(env) if matches!(&env.event, Event::ItemUpserted { item, .. } if matches!(item.body, ItemBody::TurnEnd(_))) => break,
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }

    // A request before the app is opened is refused.
    let early = McpAppCommand::Request { thread, call_id: "toolu_plot".into(), method: "tools/call".into(), params: "{}".into() };
    assert!(call(&engine, Command::McpApp(early)).is_err());

    let Ok(Reply::McpApp(McpAppReply::App(view))) =
        call(&engine, Command::McpApp(McpAppCommand::Open { thread, call_id: "toolu_plot".into() }))
    else {
        panic!("no app")
    };
    assert_eq!(view.tool, "plot");
    assert!(view.html.contains("Content-Security-Policy"));

    let refresh = McpAppCommand::Request {
        thread,
        call_id: "toolu_plot".into(),
        method: "tools/call".into(),
        params: r#"{"name":"refresh","arguments":{}}"#.into(),
    };
    let Ok(Reply::McpApp(McpAppReply::Result(result))) = call(&engine, Command::McpApp(refresh)) else { panic!() };
    assert!(result.contains("\"points\":3"));

    let Ok(Reply::McpApp(McpAppReply::NoApp(reason))) =
        call(&engine, Command::McpApp(McpAppCommand::Open { thread, call_id: "toolu_bash".into() }))
    else {
        panic!()
    };
    assert!(reason.contains("Only MCP tools"));
    assert_eq!(fake.sent("method", "initialize").len(), 1, "one client per thread and server");
}
