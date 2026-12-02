//! MCP Apps: interactive views an MCP tool draws in the timeline (the MCP
//! Apps extension, `io.modelcontextprotocol/ui`). See [`orbit_proto::mcp_app`]
//! for the wire.
//!
//! The agent ran the tool; Orbit never sees the tool's definition through
//! the agent. So Orbit opens a client of its own to the same server
//! ([`config`] reads where the agent configured it, [`client`] speaks MCP),
//! reads the tool's `_meta.ui.resourceUri` and the `ui://` resource it names
//! ([`app`]), and hands the client the app's HTML with a content security
//! policy that allows nothing but inline code and the origins the server
//! declared. The client draws it in a sandboxed web view and relays the
//! app's requests through [`bridge`]; those that reach the server come back
//! here ([`request`]), where only the app's own server is reachable and only
//! the tools it lets apps call.
//!
//! One client per thread and server, started on first use and stopped with
//! the thread's session or when the thread is closed.

pub mod app;
pub mod bridge;
pub mod client;
pub mod config;

use orbit_proto::{McpAppReply, McpAppView};
use sonic_rs::{JsonValueTrait, Value, json};

pub use client::McpClient;
pub use config::{ServerConfig, Sources, Transport};

/// The tool call an app belongs to, as the timeline kept it.
#[derive(Clone, Debug, Default)]
pub struct Call {
    /// `mcp__<server>__<tool>`.
    pub name: String,
    pub input: String,
    pub output: String,
    pub is_error: bool,
}

/// Finds the app `call`'s tool draws on `client`'s server; `tool` is the
/// tool part of the call's name.
pub async fn open(client: &McpClient, tool: &str, call: &Call) -> Result<McpAppReply, String> {
    let tools = client.tools().await?;
    let Some(definition) = tools.iter().find(|t| t.get("name").and_then(|n| n.as_str()).is_some_and(|n| config::tool_matches(n, tool)))
    else {
        return Ok(McpAppReply::NoApp(format!("The “{}” MCP server no longer has this tool.", client.name())));
    };
    let Some(uri) = app::resource_uri(definition) else {
        return Ok(McpAppReply::NoApp("This tool has no app.".into()));
    };
    let read = client.request("resources/read", json!({"uri": uri})).await?;
    let resource = app::read_resource(&read, &uri)?;
    let name = definition.get("name").and_then(|n| n.as_str()).unwrap_or(tool).to_owned();
    Ok(McpAppReply::App(Box::new(McpAppView {
        server: client.name().to_owned(),
        title: app::tool_title(definition),
        tool: name,
        resource_uri: uri,
        html: app::with_policy(&resource.html, &resource.csp),
        input: if call.input.trim().is_empty() { "{}".into() } else { call.input.clone() },
        result: app::tool_result(&call.output, call.is_error),
        prefers_border: resource.prefers_border,
    })))
}

/// Relays an app's request to its server: `tools/call` of a tool the
/// server lets apps call, or `resources/read`. Returns the result as JSON.
pub async fn request(client: &McpClient, method: &str, params: &str) -> Result<String, String> {
    let params: Value = sonic_rs::from_str(params).map_err(|_| "The app sent a malformed request.".to_owned())?;
    match method {
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).ok_or("The app named no tool.")?;
            let tools = client.tools().await?;
            let callable = tools
                .iter()
                .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))
                .is_some_and(app::callable_by_app);
            if !callable {
                return Err(format!("This app can't call “{name}”."));
            }
        }
        "resources/read" => {
            params.get("uri").and_then(|u| u.as_str()).ok_or("The app named no resource.")?;
        }
        other => return Err(format!("Apps can't ask their server for {other}.")),
    }
    let result = client.request(method, params).await?;
    sonic_rs::to_string(&result).map_err(|e| e.to_string())
}
