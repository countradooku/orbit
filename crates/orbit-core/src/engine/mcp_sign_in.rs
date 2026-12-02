//! MCP server sign-ins surfaced in the thread.
//!
//! Claude Code and Codex report an MCP server that needs an OAuth sign-in
//! (`needs-auth` in Claude Code's `system/init`, a startup failure that
//! asks for a login in Codex). The thread lists such servers in
//! [`ThreadLive::mcp_sign_ins`] with one notice per server, not per turn or
//! plugin, and [`Command::McpSignIn`] walks through the sign-in: Start asks
//! the agent for the provider's page, the user approves in any browser and
//! pastes the address it ended on, Finish hands that to the agent. The
//! entry goes when the server is signed in (with a notice) or connects on
//! its own, and with the session.

use orbit_proto::*;

use super::orchestrator::{CommandResult, Orchestrator};
use crate::provider::{McpUpdate, SessionInput};

impl Orchestrator {
    /// An adapter's news about a server's sign-in.
    pub(crate) fn on_mcp_update(&mut self, thread: ThreadId, server: String, update: McpUpdate) {
        let Some(runtime) = self.runtimes.get_mut(&thread) else { return };
        let list = &mut runtime.mcp_sign_ins;
        let at = list.iter().position(|s| s.server == server);
        let mut notice = None;
        match (update, at) {
            (McpUpdate::Needed, None) => {
                notice = Some(format!("The MCP server {server} needs a sign-in before the agent can use it."));
                list.push(McpSignIn { server, state: McpSignInState::Needed });
            }
            // Already listed: a sign-in under way keeps its state.
            (McpUpdate::Needed, Some(_)) => return,
            (McpUpdate::Open { url }, Some(i)) => list[i].state = McpSignInState::Open { url },
            (McpUpdate::Open { url }, None) => list.push(McpSignIn { server, state: McpSignInState::Open { url } }),
            (McpUpdate::Failed { message }, Some(i)) => list[i].state = McpSignInState::Failed { message },
            (McpUpdate::Failed { message }, None) => list.push(McpSignIn { server, state: McpSignInState::Failed { message } }),
            (McpUpdate::SignedIn, at) => {
                if let Some(i) = at {
                    list.remove(i);
                }
                notice = Some(format!("Signed in to the MCP server {server}."));
            }
            (McpUpdate::Connected, Some(i)) => {
                list.remove(i);
            }
            (McpUpdate::Connected, None) => return,
        }
        if let Some(text) = notice {
            self.notice(thread, NoticeLevel::Info, text);
        }
        self.publish_live(thread);
    }

    /// [`Command::McpSignIn`].
    pub(crate) fn mcp_sign_in(&mut self, thread: ThreadId, server: String, step: McpSignInStep) -> CommandResult {
        let config = self.store.thread(thread).ok_or("That thread no longer exists.")?.config.clone();
        if !matches!(config.provider, ProviderKind::Claude | ProviderKind::Codex) {
            return Err("This agent signs in to its MCP servers itself.".into());
        }
        let runtime = self.runtimes.get_mut(&thread).ok_or("The agent isn’t running. Send a message, then sign in.")?;
        let at = runtime.mcp_sign_ins.iter().position(|s| s.server == server);
        if matches!(step, McpSignInStep::Dismiss) {
            if let Some(i) = at {
                runtime.mcp_sign_ins.remove(i);
                self.publish_live(thread);
            }
            return Ok(Reply::Done);
        }
        let Some(i) = at else {
            return Err(format!("{server} doesn’t need a sign-in now."));
        };
        if matches!(&step, McpSignInStep::Finish { callback_url } if callback_url.trim().is_empty()) {
            return Err("Paste the address your browser went to after you approved.".into());
        }
        let session = runtime.session.as_ref().ok_or("The agent isn’t running. Send a message, then sign in.")?;
        runtime.mcp_sign_ins[i].state = match step {
            McpSignInStep::Start => McpSignInState::Starting,
            _ => McpSignInState::Finishing,
        };
        if !session.send(SessionInput::McpSignIn { server, step }) {
            return Err("The agent stopped. Send a message, then sign in.".into());
        }
        self.publish_live(thread);
        Ok(Reply::Done)
    }

    /// The session ended: its sign-ins go with it (the next one reports
    /// again what still needs one).
    pub(crate) fn clear_mcp_sign_ins(&mut self, thread: ThreadId) {
        if let Some(runtime) = self.runtimes.get_mut(&thread)
            && !runtime.mcp_sign_ins.is_empty()
        {
            runtime.mcp_sign_ins.clear();
            self.publish_live(thread);
        }
    }
}
