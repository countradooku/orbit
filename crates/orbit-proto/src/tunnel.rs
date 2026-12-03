//! Remote localhost tunnels: a host's loopback ports reached from a client.
//!
//! A dev server on a remote host listens on that host's `localhost`. A
//! client lists those ports ([`TunnelCommand::Ports`]), opens one TCP
//! stream per local connection ([`TunnelCommand::Open`]) and carries its
//! bytes over the paired, encrypted Orbit connection: no hosted relay and
//! no extra port open on the host. The host only ever connects to its own
//! loopback addresses.
//!
//! * Client to host: [`TunnelCommand::Data`].
//! * Host to client: [`Event::TunnelData`](crate::Event::TunnelData), and
//!   [`Event::TunnelClosed`](crate::Event::TunnelClosed) when the host's
//!   side ends. Both are ephemeral.
//! * Flow control: the host reads from the port only as far as the client
//!   granted with [`TunnelCommand::Ack`] (nothing until the first one), so
//!   a slow client never makes the host buffer a whole download, and data
//!   never arrives before the client knows the stream's id.
//!
//! None of these types are logged.

use bitcode::{Decode, Encode};

/// One tunnelled TCP stream, numbered by the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct StreamId(pub u64);

/// What a client grants a fresh stream with its first [`TunnelCommand::Ack`],
/// and then keeps topped up: bytes the host may send ahead.
pub const TUNNEL_WINDOW: u32 = 1024 * 1024;

/// The most bytes in one [`TunnelCommand::Data`] or `TunnelData`.
pub const TUNNEL_CHUNK: usize = 32 * 1024;

/// What [`Command::Tunnel`](crate::Command::Tunnel) asks.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TunnelCommand {
    /// The TCP ports listening on the host's loopback (or on every
    /// address). Replies [`TunnelReply::Ports`].
    Ports,
    /// Connects to `port` on the host's loopback (`127.0.0.1`, then
    /// `[::1]`). Replies [`TunnelReply::Opened`] once connected; fails when
    /// nothing listens there.
    Open { port: u16 },
    /// Bytes to write to the stream on the host.
    Data { stream: StreamId, data: Vec<u8> },
    /// The client consumed `bytes` of the stream's data: the host may read
    /// that much more (see [`TUNNEL_WINDOW`]).
    Ack { stream: StreamId, bytes: u32 },
    /// Closes the stream on the host. `Done` when it is closed already.
    Close { stream: StreamId },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum TunnelReply {
    Ports(Vec<ListeningPort>),
    Opened { stream: StreamId },
}

/// A TCP port something listens on, on the host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ListeningPort {
    pub port: u16,
    /// The listening program's name, when the host could tell.
    pub process: Option<String>,
    pub pid: Option<u32>,
    /// It listens on every address, not just loopback (reachable from the
    /// host's network too).
    pub public: bool,
}

/// Whether `url` names a loopback host (`localhost`, `*.localhost`,
/// `127.x.x.x`, `[::1]`, `0.0.0.0`), and its port: an address a remote
/// host's tunnel can carry. `None` for anything else.
pub fn loopback_port(url: &str) -> Option<u16> {
    let rest = url.split_once("://").map_or(url, |(scheme, rest)| {
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("ws") || scheme.eq_ignore_ascii_case("wss") { rest } else { "" }
    });
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (host, after) = v6.split_once(']')?;
        (host, after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let loopback = host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || host == "0.0.0.0"
        || host == "::"
        || host.strip_prefix("127.").is_some_and(|r| r.split('.').count() == 3 && r.split('.').all(|o| o.parse::<u8>().is_ok()));
    if !loopback {
        return None;
    }
    let https = url.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("https:")) || url.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("wss:"));
    match port {
        Some(p) => p.parse().ok().filter(|p| *p != 0),
        None => Some(if https { 443 } else { 80 }),
    }
}

/// `url` with its loopback host and port replaced by `127.0.0.1:local`
/// (keeping `localhost` as written, so cookies scoped to it still apply).
/// `None` when `url` is not a loopback address.
pub fn forwarded_url(url: &str, local: u16) -> Option<String> {
    loopback_port(url)?;
    let (scheme, rest) = url.split_once("://").unwrap_or(("http", url));
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    // A forward listens on 127.0.0.1, where the system resolves
    // `localhost` too: a name is kept (cookies scoped to it still apply),
    // an address becomes 127.0.0.1.
    let name = if authority.starts_with('[') { "" } else { authority.rsplit_once(':').map_or(authority, |(h, _)| h) };
    let lower = name.to_ascii_lowercase();
    let host = if lower == "localhost" || lower.ends_with(".localhost") { name } else { "127.0.0.1" };
    Some(format!("{scheme}://{host}:{local}{tail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode, encode};
    use crate::wire::{Command, Event, Reply};

    #[test]
    fn tunnel_messages_round_trip() {
        for cmd in [
            TunnelCommand::Ports,
            TunnelCommand::Open { port: 5173 },
            TunnelCommand::Data { stream: StreamId(7), data: b"GET / HTTP/1.1\r\n\r\n".to_vec() },
            TunnelCommand::Ack { stream: StreamId(7), bytes: TUNNEL_WINDOW },
            TunnelCommand::Close { stream: StreamId(7) },
        ] {
            let cmd = Command::Tunnel(cmd);
            assert_eq!(decode::<Command>(&encode(&cmd)).unwrap(), cmd);
        }
        for reply in [
            Reply::Tunnel(TunnelReply::Opened { stream: StreamId(3) }),
            Reply::Tunnel(TunnelReply::Ports(vec![ListeningPort { port: 3000, process: Some("node".into()), pid: Some(42), public: false }])),
        ] {
            assert_eq!(decode::<Reply>(&encode(&reply)).unwrap(), reply);
        }
        for event in [
            Event::TunnelData { stream: StreamId(3), data: vec![1, 2, 3] },
            Event::TunnelClosed { stream: StreamId(3), error: Some("reset".into()) },
        ] {
            assert!(!event.is_durable(), "tunnel bytes are never logged");
            assert_eq!(decode::<Event>(&encode(&event)).unwrap(), event);
        }
    }

    #[test]
    fn loopback_addresses_and_their_ports() {
        assert_eq!(loopback_port("http://localhost:3000/"), Some(3000));
        assert_eq!(loopback_port("localhost:5173"), Some(5173));
        assert_eq!(loopback_port("http://127.0.0.1:8080/a?b#c"), Some(8080));
        assert_eq!(loopback_port("http://[::1]:4000"), Some(4000));
        assert_eq!(loopback_port("http://0.0.0.0:9000"), Some(9000));
        assert_eq!(loopback_port("http://app.localhost:3000"), Some(3000));
        assert_eq!(loopback_port("http://localhost"), Some(80));
        assert_eq!(loopback_port("https://localhost"), Some(443));
        assert_eq!(loopback_port("HTTP://LOCALHOST:1/"), Some(1));
        assert_eq!(loopback_port("http://example.com:3000"), None);
        assert_eq!(loopback_port("http://127.0.0.1.example.com:3000"), None);
        assert_eq!(loopback_port("http://localhost:0"), None);
        assert_eq!(loopback_port("file://localhost/etc"), None);
    }

    #[test]
    fn forwarded_urls_keep_path_and_name() {
        assert_eq!(forwarded_url("http://localhost:3000/a?b", 3000).as_deref(), Some("http://localhost:3000/a?b"));
        assert_eq!(forwarded_url("http://localhost:3000/a", 51234).as_deref(), Some("http://localhost:51234/a"));
        assert_eq!(forwarded_url("http://0.0.0.0:8000", 8001).as_deref(), Some("http://127.0.0.1:8001"));
        assert_eq!(forwarded_url("http://[::1]:8000/x", 8001).as_deref(), Some("http://127.0.0.1:8001/x"));
        assert_eq!(forwarded_url("localhost:5173", 5173).as_deref(), Some("http://localhost:5173"));
        assert_eq!(forwarded_url("https://example.com", 1), None);
    }
}
