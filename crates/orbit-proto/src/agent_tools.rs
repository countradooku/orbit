//! Orbit's own tools for the agent: what `orbit mcp` offers inside a thread
//! besides driving other threads. The agent can hand the user a message,
//! files or a visual reply, and ask for a secret or for another machine to
//! be linked. Each call names its thread (`ORBIT_THREAD`); the host token
//! never reaches the agent's process tree, only the engine's local
//! endpoint the CLI already uses.

use bitcode::{Decode, Encode};

use crate::ids::*;

/// A file an agent sends, read by the CLI on the agent's machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct AgentFile {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
}

/// [`crate::Command::AgentTool`].
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum AgentToolCommand {
    /// `send_to_user`: a message in the thread's timeline, shown as the
    /// agent's, that notifies like a finished reply. Replies `Done`.
    SendToUser { thread: ThreadId, text: String },
    /// `send_attachments`: files stored in the blob store and shown as a
    /// row the user opens or saves them from. Replies `Done`.
    SendFiles { thread: ThreadId, title: String, files: Vec<AgentFile> },
    /// `render_html`: a page drawn for the user (a chart, a mock-up),
    /// shown as a card that opens it sandboxed. Replies `Done`.
    RenderHtml { thread: ThreadId, title: String, html: String },
    /// `request_secret`: asks the user for a secret value in the thread.
    /// Replies [`crate::Reply::Text`] with the value once given, or fails
    /// when the user declines.
    RequestSecret { thread: ThreadId, name: String, prompt: String },
    /// `request_link`: asks the user to link a machine. Replies
    /// [`crate::Reply::Text`] with the linked machine's name once linked,
    /// or fails when the user declines.
    RequestLink { thread: ThreadId, machine: String, reason: String },
    /// `continue_elsewhere`: proposes moving the thread to a linked
    /// machine. The user sees a confirm card, and on Allow the thread
    /// continues there ([`crate::HostCommand::ContinueElsewhere`]). Replies
    /// [`crate::Reply::Text`] saying where it went, or fails when the user
    /// declines.
    ProposeContinue { thread: ThreadId, machine: String, reason: String },
}

impl AgentToolCommand {
    pub fn thread(&self) -> ThreadId {
        match self {
            AgentToolCommand::SendToUser { thread, .. }
            | AgentToolCommand::SendFiles { thread, .. }
            | AgentToolCommand::RenderHtml { thread, .. }
            | AgentToolCommand::RequestSecret { thread, .. }
            | AgentToolCommand::RequestLink { thread, .. }
            | AgentToolCommand::ProposeContinue { thread, .. } => *thread,
        }
    }
}

/// Who an approval waiting in a thread really comes from, when that is not
/// the thread's own agent: a subagent's description ([`crate::ThreadLive`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct RequestOrigin {
    pub request: RequestId,
    /// The subagent's description (`Run the tests`), or `subagent`.
    pub from: String,
}
