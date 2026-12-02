//! Guest links and Tailscale HTTPS serve.
//!
//! **Guest links** share one thread with someone in a browser: a small
//! read-and-reply page served by the host's web listener (the one webhooks
//! use), at `/guest/<token>`. The guest sees that thread only, follows it
//! live, and (unless the link is view-only) sends messages that arrive
//! marked as theirs. Links expire and can be revoked.
//!
//! **Tailscale HTTPS serve** puts that listener on the user's tailnet over
//! HTTPS (`tailscale serve`), with a certificate for the machine's
//! `*.ts.net` name, so guest pages and webhooks are reachable from the
//! tailnet with no other setup. A browser can't speak the Noise transport
//! paired devices use, so this is how a guest reaches a host.

use bitcode::{Decode, Encode};

use crate::ids::*;

/// One guest link (never its token, which only the link holds).
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct GuestLink {
    /// `gst_…`.
    pub id: String,
    pub thread: ThreadId,
    /// Who it is for, as the owner wrote it.
    pub label: String,
    /// The guest may send messages (else they only read).
    pub reply: bool,
    pub created_ms: u64,
    pub expires_ms: u64,
    /// When the guest last opened or polled the page (0: never).
    pub last_seen_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum GuestCommand {
    /// A link to `thread` for `hours` (1 to 720). Replies
    /// [`GuestReply::Created`] with the address, shown once.
    Create { thread: ThreadId, label: String, reply: bool, hours: u32 },
    /// The links (of `thread`, or all). Replies [`GuestReply::Links`].
    List { thread: Option<ThreadId> },
    Revoke { id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum GuestReply {
    /// The link and the address to give the guest: the tailnet's HTTPS
    /// address when Tailscale serve is on, else this computer's.
    Created { link: GuestLink, url: String },
    Links(Vec<GuestLink>),
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TailscaleCommand {
    /// Replies [`TailscaleStatus`].
    Status,
    /// Turns `tailscale serve` of the web listener on or off. Replies
    /// [`TailscaleStatus`].
    Serve { on: bool },
}

/// Whether Tailscale can serve this host over HTTPS, and where.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct TailscaleStatus {
    /// The `tailscale` CLI was found.
    pub installed: bool,
    /// Logged in and connected to a tailnet.
    pub running: bool,
    /// This machine's name on the tailnet (`studio.tail1234.ts.net`).
    pub dns_name: String,
    /// `tailscale serve` forwards HTTPS to the web listener.
    pub serving: bool,
    /// `https://studio.tail1234.ts.net` while serving.
    pub url: String,
    /// What went wrong, with the fix.
    pub error: String,
}
