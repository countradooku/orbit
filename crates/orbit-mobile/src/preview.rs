//! The preview browser: a page the paired computer serves on its own
//! `localhost` (a dev server), opened in the phone's web view through the
//! localhost tunnel (`orbit_proto::tunnel`).
//!
//! The phone lists the ports listening on the computer
//! ([`OrbitCore::preview_ports`], `TunnelCommand::Ports`), and opening one
//! ([`OrbitCore::preview_open`]) serves it on the phone's own loopback with
//! `orbit-net`'s [`Forwards`]: every connection the web view makes there
//! becomes a stream on the computer, carried over the paired, encrypted
//! connection the app already has. No hosted relay, no port opened on the
//! computer, which connects only to its own loopback.
//!
//! A forward keeps its port on the phone when the connection is replaced
//! (back from the background, a new route), so the page the web view shows
//! reloads where it was. Switching or forgetting the computer stops them.
//! A read-only pairing can't open previews: the host refuses the tunnel to
//! it, as it does any command that could change something (a page's
//! requests can).

use orbit_net::{ForwardInfo, Forwards, RemoteClient};
use orbit_proto::{Command, ListeningPort, Reply, TunnelCommand, TunnelReply, forwarded_url, loopback_port};

use crate::core::{OrbitCore, Shared};
use crate::model::MobileError;

/// A port the computer listens on, as the Preview list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewPort {
    pub port: u16,
    /// "localhost:5173".
    pub title: String,
    /// The listening program and its pid, "node · 4242"; empty when the
    /// computer couldn't tell.
    pub detail: String,
    /// It listens on every address, not just loopback.
    pub public: bool,
    /// Already served on the phone (the local port).
    pub forwarded: Option<u16>,
}

impl PreviewPort {
    fn of(port: &ListeningPort, forwards: &[ForwardInfo]) -> PreviewPort {
        let mut detail = match (&port.process, port.pid) {
            (Some(name), Some(pid)) => format!("{name} · {pid}"),
            (Some(name), None) => name.clone(),
            (None, Some(pid)) => format!("pid {pid}"),
            (None, None) => String::new(),
        };
        if port.public {
            detail = if detail.is_empty() { "every address".to_owned() } else { format!("{detail} · every address") };
        }
        PreviewPort {
            port: port.port,
            title: format!("localhost:{}", port.port),
            detail,
            public: port.public,
            forwarded: forwards.iter().find(|f| f.remote == port.port).map(|f| f.local),
        }
    }
}

/// A preview opened on the phone: where its web view loads it, and the
/// computer's address it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewPage {
    /// What the web view loads: the phone's own loopback.
    pub url: String,
    /// The same page as the computer sees it (`http://localhost:5173/…`),
    /// for the address bar.
    pub address: String,
    /// The port on the computer.
    pub remote: u16,
    /// The port on the phone.
    pub local: u16,
}

/// The computer's address for what the user typed: a bare port (`5173`),
/// `localhost:5173/path`, or a loopback URL (`http://127.0.0.1:5173/x`);
/// `http://` added when there is no scheme. An error for anything that
/// isn't the computer's own loopback: other sites open in the phone's
/// browser, not through the tunnel.
pub fn preview_address(typed: &str) -> Result<(u16, String), MobileError> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err(MobileError::invalid("Type a port or a localhost address."));
    }
    if typed.contains(char::is_whitespace) {
        return Err(MobileError::invalid("An address has no spaces."));
    }
    let url = if let Ok(port) = typed.parse::<u16>() {
        if port == 0 {
            return Err(MobileError::invalid("Port 0 isn’t a port."));
        }
        format!("http://localhost:{port}/")
    } else if typed.contains("://") {
        typed.to_owned()
    } else {
        format!("http://{typed}")
    };
    let port = loopback_port(&url)
        .ok_or_else(|| MobileError::invalid("Only the computer’s own localhost opens here: a port, or an address like localhost:3000."))?;
    // The site's root when no path was typed, as a browser shows it.
    let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
    let url = if rest.contains(['/', '?', '#']) { url } else { format!("{url}/") };
    Ok((port, url))
}

/// `url`, a page of the phone's loopback the web view went to, as the
/// computer's address: its forward's local port replaced by the
/// computer's. `None` when it isn't one of `forwards` (another site).
pub fn address_on_computer(url: &str, forwards: &[ForwardInfo]) -> Option<String> {
    let local = loopback_port(url)?;
    let forward = forwards.iter().find(|f| f.local == local)?;
    forwarded_url(url, forward.remote)
}

/// The phone's forwards to the selected computer.
pub(crate) struct Preview {
    /// The computer they reach.
    host: String,
    forwards: Forwards,
}

impl Shared {
    /// The connection was replaced (`start_client`): the forwards of the
    /// same computer move to the new one and stay on their ports, so open
    /// pages reload where they were; another computer's stop.
    pub(crate) fn follow_preview(&mut self, host: &str, client: &RemoteClient) {
        match &self.preview {
            Some(preview) if preview.host == host => preview.forwards.set_client(client.clone()),
            Some(_) => self.preview = None,
            None => {}
        }
    }

    /// Stops every preview forward (another computer, or none).
    pub(crate) fn stop_preview(&mut self) {
        self.preview = None;
    }
}

fn other() -> MobileError {
    MobileError::host("The computer answered something else.")
}

fn read_only() -> MobileError {
    MobileError::host("This phone may only read on this computer: previews need full access.")
}

impl OrbitCore {
    /// The ports listening on the computer now, lowest first.
    pub async fn preview_ports(&self) -> Result<Vec<PreviewPort>, MobileError> {
        if self.read_only() {
            return Err(read_only());
        }
        let mut ports = match self.inner.ask(Command::Tunnel(TunnelCommand::Ports)).await? {
            Reply::Tunnel(TunnelReply::Ports(ports)) => ports,
            _ => return Err(other()),
        };
        ports.sort_by_key(|p| p.port);
        ports.dedup_by_key(|p| p.port);
        let forwards = self.preview_forwards();
        Ok(ports.iter().map(|p| PreviewPort::of(p, &forwards)).collect())
    }

    /// Opens `typed` (see [`preview_address`]) through the tunnel: its port
    /// served on the phone's loopback (the same number when free), and the
    /// URL the web view loads. Doesn't wait for the computer: a port with
    /// nothing listening shows as the web view's own load error.
    pub fn preview_open(&self, typed: &str) -> Result<PreviewPage, MobileError> {
        let (remote, address) = preview_address(typed)?;
        let mut shared = self.inner.lock();
        if shared.view.state.read_only {
            return Err(read_only());
        }
        let host = shared.host.as_ref().map(|h| h.info.id.clone()).ok_or_else(|| MobileError::host("Not connected to the computer."))?;
        let client = shared.client.clone().ok_or_else(|| MobileError::host("Not connected to the computer."))?;
        if shared.preview.as_ref().is_none_or(|p| p.host != host) {
            shared.preview = Some(Preview { host, forwards: Forwards::new(client) });
        }
        let forwards = &shared.preview.as_ref().expect("set above").forwards;
        let local = forwards.start(remote, None).map_err(MobileError::host)?;
        let url = forwarded_url(&address, local).ok_or_else(|| MobileError::invalid("That isn’t a localhost address."))?;
        let address = forwarded_url(&address, remote).unwrap_or(address);
        Ok(PreviewPage { url, address, remote, local })
    }

    /// The computer's address of `url`, a page the preview's web view went
    /// to, for the address bar; `None` for a page elsewhere.
    pub fn preview_address_of(&self, url: &str) -> Option<String> {
        address_on_computer(url, &self.preview_forwards())
    }

    /// The ports served on the phone now, by the computer's port.
    pub fn preview_forwards(&self) -> Vec<ForwardInfo> {
        self.inner.lock().preview.as_ref().map(|p| p.forwards.list()).unwrap_or_default()
    }

    /// Stops serving the computer's `remote` port on the phone; its open
    /// connections close. Whether it was served.
    pub fn preview_stop(&self, remote: u16) -> bool {
        self.inner.lock().preview.as_ref().is_some_and(|p| p.forwards.stop(remote))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses_become_the_computers_loopback() {
        assert_eq!(preview_address("5173").unwrap(), (5173, "http://localhost:5173/".into()));
        assert_eq!(preview_address(" localhost:3000/docs?x=1 ").unwrap(), (3000, "http://localhost:3000/docs?x=1".into()));
        assert_eq!(preview_address("http://127.0.0.1:8080/a").unwrap(), (8080, "http://127.0.0.1:8080/a".into()));
        assert_eq!(preview_address("https://app.localhost").unwrap(), (443, "https://app.localhost/".into()));
        assert_eq!(preview_address("[::1]:4000").unwrap(), (4000, "http://[::1]:4000/".into()));
    }

    #[test]
    fn other_sites_and_nonsense_are_refused() {
        for typed in ["", "  ", "0", "example.com", "https://example.com:3000", "local host:3000", "file://localhost/etc"] {
            let err = preview_address(typed).unwrap_err();
            assert_eq!(err.kind, crate::model::MobileErrorKind::Invalid, "{typed:?}");
        }
    }

    #[test]
    fn ports_say_who_listens_and_whether_they_are_served() {
        let forwards = [ForwardInfo { remote: 5173, local: 5174, connections: 2 }];
        let vite = PreviewPort::of(&ListeningPort { port: 5173, process: Some("node".into()), pid: Some(42), public: false }, &forwards);
        assert_eq!((vite.title.as_str(), vite.detail.as_str(), vite.forwarded), ("localhost:5173", "node · 42", Some(5174)));
        let open = PreviewPort::of(&ListeningPort { port: 8000, process: None, pid: None, public: true }, &forwards);
        assert_eq!((open.detail.as_str(), open.public, open.forwarded), ("every address", true, None));
        let pid = PreviewPort::of(&ListeningPort { port: 9, process: None, pid: Some(7), public: true }, &[]);
        assert_eq!(pid.detail, "pid 7 · every address");
    }

    #[test]
    fn a_page_on_the_phone_shows_the_computers_address() {
        let forwards = [ForwardInfo { remote: 3000, local: 51234, connections: 0 }, ForwardInfo { remote: 8080, local: 8080, connections: 0 }];
        assert_eq!(address_on_computer("http://localhost:51234/a?b#c", &forwards).as_deref(), Some("http://localhost:3000/a?b#c"));
        assert_eq!(address_on_computer("http://127.0.0.1:8080/", &forwards).as_deref(), Some("http://127.0.0.1:8080/"));
        assert_eq!(address_on_computer("http://localhost:9999/", &forwards), None);
        assert_eq!(address_on_computer("https://example.com/", &forwards), None);
    }
}
