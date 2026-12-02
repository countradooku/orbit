//! `Command::McpApp`: the app an MCP tool call drew, and what the app asks
//! of its server (see [`crate::mcp_apps`]).
//!
//! The command names a thread and a call; the engine finds the call in the
//! timeline, the server from the call's name and the agent's MCP
//! configuration, and keeps one client per thread and server. A request is
//! relayed only for a call whose app was opened, so an app reaches only its
//! own server.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use orbit_proto::*;
use tokio::sync::OnceCell;

use super::orchestrator::{Orchestrator, Outcome};
use crate::mcp_apps::{self, Call, McpClient, ServerConfig, Sources, config};

/// A server's client, or why it couldn't start: kept, so a thread with
/// many calls to a broken server doesn't start it once per call. Closing
/// the thread forgets it.
type Slot = Arc<OnceCell<Result<McpClient, String>>>;

#[derive(Default)]
pub(crate) struct McpAppsState {
    /// (thread, server name) → its client, started on first use.
    clients: HashMap<(ThreadId, String), Slot>,
    /// Calls whose app was opened: (thread, call id).
    opened: HashSet<(ThreadId, String)>,
}

/// What a command needs, read on the engine thread.
struct Target {
    slot: Slot,
    server: ServerConfig,
    tool: String,
    cwd: PathBuf,
    call: Call,
}

impl Orchestrator {
    pub(crate) fn mcp_app_command(&mut self, command: McpAppCommand) -> Outcome {
        match command {
            McpAppCommand::Open { thread, call_id } => {
                let target = match self.mcp_app_target(thread, &call_id) {
                    Ok(Ok(target)) => target,
                    Ok(Err(reason)) => return Outcome::Ready(Ok(Reply::McpApp(McpAppReply::NoApp(reason)))),
                    Err(e) => return Outcome::Ready(Err(e)),
                };
                // Marked before the answer: a request can only follow an
                // `App` reply, and a `NoApp` reply has nothing to call.
                self.mcp_apps.opened.insert((thread, call_id));
                Outcome::Deferred(Box::pin(async move {
                    let client = connect(&target).await?;
                    mcp_apps::open(&client, &target.tool, &target.call).await.map(Reply::McpApp)
                }))
            }
            McpAppCommand::Request { thread, call_id, method, params } => {
                if !self.mcp_apps.opened.contains(&(thread, call_id.clone())) {
                    return Outcome::Ready(Err("That app isn't open.".into()));
                }
                let target = match self.mcp_app_target(thread, &call_id) {
                    Ok(Ok(target)) => target,
                    Ok(Err(reason)) => return Outcome::Ready(Err(reason)),
                    Err(e) => return Outcome::Ready(Err(e)),
                };
                Outcome::Deferred(Box::pin(async move {
                    let client = connect(&target).await?;
                    mcp_apps::request(&client, &method, &params).await.map(|r| Reply::McpApp(McpAppReply::Result(r)))
                }))
            }
        }
    }

    /// The call's server and client slot. `Ok(Err(reason))` when there is
    /// no app to look for.
    fn mcp_app_target(&mut self, thread: ThreadId, call_id: &str) -> Result<Result<Target, String>, String> {
        let record = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
        let was_loaded = self.store.timeline(thread).is_some();
        let found = self.store.load_timeline(thread).map_err(|e| e.to_string())?.items().iter().find_map(|item| match &item.body {
            ItemBody::Tool(call) if call.call_id == call_id => Some((call.clone(), item.status)),
            _ => None,
        });
        if !was_loaded && !self.open.contains(&thread) {
            self.unload_timeline(thread);
        }
        let Some((tool_call, status)) = found else { return Err("That tool call no longer exists.".into()) };
        if tool_call.kind != ToolKind::Mcp || !tool_call.name.starts_with("mcp__") {
            return Ok(Err("Only MCP tools have apps.".into()));
        }
        let cwd = self.workspace_dir(&record);
        let instance = self.instance_of(&record.config);
        let config_dir = (!instance.config_dir.trim().is_empty()).then(|| expand_home(&instance.config_dir));
        let sources = Sources { kind: record.config.provider, config_dir, home: dirs::home_dir(), cwd: cwd.clone() };
        let servers = config::servers(&sources, &|name| std::env::var(name).ok());
        let Some((server, tool)) = config::server_for_call(&servers, &tool_call.name) else {
            return Ok(Err("Orbit can't find this tool's MCP server in the agent's settings.".into()));
        };
        let key = (thread, server.name.clone());
        let slot = match self.mcp_apps.clients.get(&key) {
            // A server that stopped is started again.
            Some(slot) if slot.get().is_none_or(|c| c.as_ref().map_or(true, McpClient::is_alive)) => slot.clone(),
            _ => {
                let slot = Slot::default();
                self.mcp_apps.clients.insert(key, slot.clone());
                slot
            }
        };
        let call = Call {
            name: tool_call.name.clone(),
            input: tool_call.input.clone(),
            output: tool_call.output.clone(),
            is_error: status == ItemStatus::Failed,
        };
        Ok(Ok(Target { slot, server: server.clone(), tool, cwd, call }))
    }

    /// Stops a thread's app servers (its session ended or it was closed).
    pub(crate) fn mcp_apps_close(&mut self, thread: ThreadId) {
        self.mcp_apps.clients.retain(|(t, _), _| *t != thread);
        self.mcp_apps.opened.retain(|(t, _)| *t != thread);
    }
}

async fn connect(target: &Target) -> Result<McpClient, String> {
    target.slot.get_or_init(|| McpClient::connect(&target.server, &target.cwd)).await.clone()
}

fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}
