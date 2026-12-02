//! Orbit's own MCP client for one server, over stdio.
//!
//! A task owns the server process: it writes requests, matches answers to
//! them by id, answers the server's own requests (`ping`, `roots/list`;
//! anything else is "not offered"), and ends the process when the last
//! handle is dropped.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value, json};
use tokio::sync::{mpsc, oneshot};

use super::app;
use super::config::{ServerConfig, Transport};
use crate::provider::jsonrpc::{Pipe, common_install_dirs, json_string, resolve_command};

/// The MCP revision Orbit asks for.
pub const PROTOCOL: &str = "2025-06-18";
/// How long one request may take, the handshake included.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Pages of `tools/list` read at most.
const MAX_PAGES: usize = 20;

enum Message {
    Request { method: String, params: Value, reply: oneshot::Sender<Result<Value, String>> },
    Notify { method: String, params: Value },
}

/// A connection to one server. Cheap to clone; the server stops when the
/// last clone is dropped.
#[derive(Clone, Debug)]
pub struct McpClient {
    tx: mpsc::UnboundedSender<Message>,
    name: String,
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Message::Request { method, .. } | Message::Notify { method, .. } => f.write_str(method),
        }
    }
}

impl McpClient {
    /// Starts the server and completes the MCP handshake, announcing the
    /// MCP Apps extension.
    pub async fn connect(server: &ServerConfig, cwd: &Path) -> Result<Self, String> {
        let Transport::Stdio { command, args, env, cwd: own_cwd } = &server.transport else {
            return Err(format!(
                "“{}” is reached over HTTP; Orbit opens apps only from MCP servers it starts itself so far.",
                server.name
            ));
        };
        let program = resolve_command(Some(Path::new(command)), "", &common_install_dirs())
            .ok_or_else(|| format!("`{command}` (the “{}” MCP server) was not found.", server.name))?;
        let dir: PathBuf = match own_cwd {
            Some(dir) if dir.is_absolute() => dir.clone(),
            Some(dir) => cwd.join(dir),
            None => cwd.to_owned(),
        };
        let label = format!("The “{}” MCP server", server.name);
        let (pipe, lines) = Pipe::spawn(&label, &program, args, &dir, env, true)
            .map_err(|e| format!("Couldn't start the “{}” MCP server: {e}", server.name))?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(run(pipe, lines, rx, dir));
        let client = Self { tx, name: server.name.clone() };
        let init = json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {
                "roots": {"listChanged": false},
                "extensions": {"io.modelcontextprotocol/ui": {"mimeTypes": [app::MIME]}}
            },
            "clientInfo": {"name": "orbit", "title": "Orbit", "version": env!("CARGO_PKG_VERSION")}
        });
        client.request("initialize", init).await?;
        let _ = client.tx.send(Message::Notify { method: "notifications/initialized".into(), params: json!({}) });
        Ok(client)
    }

    /// The server's name as configured.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the server is still running.
    pub fn is_alive(&self) -> bool {
        !self.tx.is_closed()
    }

    /// Sends a request and waits for its result (or the server's error).
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(Message::Request { method: method.to_owned(), params, reply })
            .map_err(|_| format!("The “{}” MCP server stopped.", self.name))?;
        match tokio::time::timeout(TIMEOUT, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(format!("The “{}” MCP server stopped.", self.name)),
            Err(_) => Err(format!("The “{}” MCP server didn't answer within {} seconds.", self.name, TIMEOUT.as_secs())),
        }
    }

    /// Every tool, across pages.
    pub async fn tools(&self) -> Result<Vec<Value>, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let page = self.request("tools/list", params).await?;
            if let Some(list) = page.get("tools").and_then(|t| t.as_array()) {
                tools.extend(list.iter().cloned());
            }
            cursor = page.get("nextCursor").and_then(|c| c.as_str()).filter(|c| !c.is_empty()).map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }
}

async fn run(
    mut pipe: Pipe,
    mut lines: mpsc::Receiver<Vec<u8>>,
    mut rx: mpsc::UnboundedReceiver<Message>,
    cwd: PathBuf,
) {
    let mut pending: HashMap<u64, oneshot::Sender<Result<Value, String>>> = HashMap::new();
    loop {
        tokio::select! {
            message = rx.recv() => match message {
                Some(Message::Request { method, params, reply }) => {
                    let id = pipe.request(&method, &params);
                    pending.insert(id, reply);
                }
                Some(Message::Notify { method, params }) => pipe.notify(&method, &params),
                // Every handle is gone: stop the server (dropping the pipe
                // kills its process).
                None => return,
            },
            line = lines.recv() => match line {
                Some(line) => on_line(&pipe, &line, &mut pending, &cwd),
                None => {
                    let reason = pipe.exit_reason().await;
                    for (_, reply) in pending.drain() {
                        let _ = reply.send(Err(reason.clone()));
                    }
                    return;
                }
            },
        }
    }
}

fn on_line(pipe: &Pipe, line: &[u8], pending: &mut HashMap<u64, oneshot::Sender<Result<Value, String>>>, cwd: &Path) {
    let Ok(message) = sonic_rs::from_slice::<Value>(line) else { return };
    let method = message.get("method").and_then(|m| m.as_str());
    match (method, message.get("id")) {
        (Some(method), Some(id)) => {
            let raw = sonic_rs::to_string(id).unwrap_or_else(|_| "null".into());
            match method {
                "ping" => pipe.respond(&raw, "{}"),
                "roots/list" => {
                    let uri = file_uri(cwd);
                    let name = cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    pipe.respond(&raw, &format!(r#"{{"roots":[{{"uri":{},"name":{}}}]}}"#, json_string(&uri), json_string(&name)));
                }
                _ => pipe.respond_error(&raw, -32601, &format!("Orbit doesn't offer {method}")),
            }
        }
        (Some(_), None) => {}
        (None, Some(id)) => {
            let Some(reply) = id.as_u64().and_then(|id| pending.remove(&id)) else { return };
            let result = match message.get("error") {
                Some(error) => Err(error.get("message").and_then(|m| m.as_str()).unwrap_or("The MCP server failed.").to_owned()),
                None => Ok(message.get("result").cloned().unwrap_or_default()),
            };
            let _ = reply.send(result);
        }
        (None, None) => {}
    }
}

fn file_uri(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    if text.starts_with('/') { format!("file://{text}") } else { format!("file:///{text}") }
}
