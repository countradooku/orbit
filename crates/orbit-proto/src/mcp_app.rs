//! MCP Apps: the interactive views an MCP tool can draw in the timeline
//! (the MCP Apps extension, `io.modelcontextprotocol/ui`).
//!
//! A tool whose definition names a `ui://` resource in `_meta.ui.resourceUri`
//! has an app. The engine reads both from the tool's MCP server, with an MCP
//! client of its own for that server ([`McpAppCommand::Open`]); the client
//! draws the app's HTML in a sandboxed web view and relays what the app asks
//! of its server ([`McpAppCommand::Request`]). An app reaches only the server
//! of the tool call that drew it, and only tools that server lets apps call.

use bitcode::{Decode, Encode};

use crate::ids::ThreadId;

/// Replies [`crate::Reply::McpApp`].
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum McpAppCommand {
    /// The app the MCP tool call `call_id` of `thread` drew, if its tool has
    /// one. Replies [`McpAppReply::App`], or [`McpAppReply::NoApp`] with the
    /// reason.
    Open { thread: ThreadId, call_id: String },
    /// A request the app makes of its server: `tools/call` (of a tool the
    /// server lets apps call) or `resources/read`, its params as JSON.
    /// Replies [`McpAppReply::Result`] with the server's result as JSON.
    Request { thread: ThreadId, call_id: String, method: String, params: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum McpAppReply {
    App(Box<McpAppView>),
    /// Why there is nothing to draw (no app, or a server Orbit can't reach).
    NoApp(String),
    /// A server result, as JSON.
    Result(String),
}

/// An app, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct McpAppView {
    /// The MCP server and its tool, as the server names them.
    pub server: String,
    pub tool: String,
    /// The tool's title, when the server gives one.
    pub title: Option<String>,
    pub resource_uri: String,
    /// The app's document, with its content security policy as the first
    /// thing in it: only the origins the server declared, nothing of Orbit's.
    pub html: String,
    /// The tool call's arguments and result as JSON, for the app's
    /// `ui/notifications/tool-input` and `tool-result`.
    pub input: String,
    pub result: String,
    /// Whether the server asked for a border around the app.
    pub prefers_border: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};
    use crate::wire::{ClientMsg, Command, Reply};

    #[test]
    fn mcp_app_commands_and_replies_round_trip() {
        let msg = ClientMsg::Call {
            id: 3,
            command: Command::McpApp(McpAppCommand::Request {
                thread: ThreadId::new(),
                call_id: "toolu_1".into(),
                method: "tools/call".into(),
                params: r#"{"name":"refresh","arguments":{}}"#.into(),
            }),
        };
        let back: ClientMsg = decode(&encode(&msg)).unwrap();
        assert_eq!(back, msg);
        let reply = Reply::McpApp(McpAppReply::App(Box::new(McpAppView {
            server: "charts".into(),
            tool: "plot".into(),
            html: "<!doctype html><p>hi".into(),
            prefers_border: true,
            ..Default::default()
        })));
        let back: Reply = decode(&encode(&reply)).unwrap();
        assert_eq!(back, reply);
    }
}
