//! Saved machines with ordered routes: a direct host (a paired computer)
//! can be reached several ways, tried in the order the user put them:
//! its local network address at home, its Tailscale address elsewhere, a
//! VPN's, and SSH as the last resort.
//!
//! * A route is a `ws://ip:port/` address (the same device token and the
//!   same pinned key as the host's own address: it is the same computer)
//!   or `ssh:<target>` (`user@host`, `host:port` or an alias), which reaches
//!   that computer's background host through `ssh <target>
//!   ~/.orbit/bin/orbitd --local --stdio`, as an SSH host does.
//! * Before each connection the WebSocket routes are probed at once (a TCP
//!   connect, [`PROBE_TIMEOUT`]); the first route in the user's order that
//!   answers is used. An SSH route can't be probed cheaply and counts as
//!   answering; nothing answering at all falls back to the first route, so
//!   the connection's own error is shown.
//! * **Re-probed when the network changes:** a watcher looks at this
//!   computer's addresses every few seconds; when they change (another
//!   Wi-Fi, a VPN up or down, Tailscale on) it probes again, and moves the
//!   connection when a different route is now the best. While on a fallback
//!   route it also probes the better ones every [`RECHECK`], so coming home
//!   moves back to the local network. Moving replays from the last event,
//!   as any reconnect does.
//!
//! The routes live in the host's entry in `hosts.json` ([`HostEntry::routes`],
//! [`crate::remote::HostEntry`]), read again before every connection, so an
//! edit takes effect at the next move.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::RemoteClient;
use crate::remote::{HostEntry, HostKind, INSTALL_PATH, Remote, Tools};

/// How long a WebSocket route has to accept a TCP connection.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// How often the watcher looks at the network.
pub const WATCH: Duration = Duration::from_secs(5);
/// How often a fallback route checks whether a better one is back.
pub const RECHECK: Duration = Duration::from_secs(60);

/// The ways to reach a direct host, in order: its routes, or its address
/// when it has none.
pub fn candidates(entry: &HostEntry) -> Vec<String> {
    let HostKind::Url { url, .. } = &entry.kind else { return Vec::new() };
    let routes: Vec<String> = entry.routes.iter().map(|r| r.trim().to_owned()).filter(|r| !r.is_empty()).collect();
    if routes.is_empty() { vec![url.clone()] } else { routes }
}

/// Checks routes the user typed: `ws://…` or `ssh:…`, one per line.
pub fn parse(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(target) = line.strip_prefix("ssh:") {
            HostEntry::parse_ssh(target.trim(), "")?;
            out.push(format!("ssh:{}", target.trim()));
        } else if line.starts_with("ws://") {
            out.push(line.to_owned());
        } else if line.contains(':') && !line.contains('/') {
            // `100.1.2.3:7840`.
            out.push(format!("ws://{line}/"));
        } else {
            return Err(format!("“{line}” isn’t a route: write ws://address:port/ or ssh:user@host."));
        }
    }
    if out.is_empty() {
        return Err("Add at least one route.".into());
    }
    Ok(out)
}

/// What to connect to for `route`: a WebSocket route pins the host
/// address's key (`main`); an SSH route becomes the `exec:` relay.
pub fn connect_url(route: &str, main: &str, tools: &Tools) -> Option<String> {
    if let Some(target) = route.strip_prefix("ssh:") {
        let entry = HostEntry::parse_ssh(target, "").ok()?;
        let mut argv: Vec<String> = Remote::new(&entry, tools).prefix()?.into_iter().map(|w| w.to_string_lossy().into_owned()).collect();
        argv.extend([INSTALL_PATH.to_owned(), "--local".into(), "--stdio".into()]);
        return Some(crate::transport::exec_url(&argv));
    }
    let (base, key) = crate::noise::split_key(route);
    Some(match (key, crate::noise::split_key(main).1) {
        (Some(_), _) => route.to_owned(),
        (None, Some(pinned)) => crate::noise::with_key(base, &crate::noise::to_hex(&pinned)),
        (None, None) => route.to_owned(),
    })
}

/// Whether a route answers now: a TCP connect for `ws://`, always for SSH.
pub fn answers(route: &str) -> bool {
    let Some(rest) = route.strip_prefix("ws://") else { return route.starts_with("ssh:") };
    let rest = crate::noise::split_key(rest).0;
    let authority = rest.split('/').next().unwrap_or_default();
    use std::net::ToSocketAddrs as _;
    let Ok(addrs) = authority.to_socket_addrs() else { return false };
    addrs.into_iter().any(|addr| std::net::TcpStream::connect_timeout(&addr, PROBE_TIMEOUT).is_ok())
}

/// The first route that answers, probing them all at once. Nothing
/// answering: the first, whose failure the connection then reports.
pub fn pick(routes: &[String]) -> Option<String> {
    pick_with(routes, answers)
}

fn pick_with(routes: &[String], answers: impl Fn(&str) -> bool + Sync) -> Option<String> {
    let answered: Vec<bool> =
        std::thread::scope(|scope| routes.iter().map(|r| scope.spawn(|| answers(r))).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap_or(false)).collect());
    routes.iter().zip(answered).find(|(_, ok)| *ok).map(|(r, _)| r.clone()).or_else(|| routes.first().cloned())
}

/// This computer's network as the routes see it: its addresses. Changes
/// when it joins another network or a VPN comes up.
pub fn network_fingerprint() -> String {
    let mut ips: Vec<String> = crate::share::addresses().into_iter().map(|a| a.ip).collect();
    ips.sort();
    ips.join(",")
}

/// Connects to the direct host `id` in `data_dir`'s `hosts.json` (`entry`
/// when it is not saved there, `ORBIT_HOST` say), over its best route, and
/// watches the network to move to a better one.
pub fn connect(entry: HostEntry, data_dir: std::path::PathBuf, tools: Tools) -> std::io::Result<RemoteClient> {
    let current = Arc::new(Mutex::new(None::<String>));
    let load = {
        let (entry, data_dir) = (entry.clone(), data_dir.clone());
        move || -> HostEntry { crate::remote::HostsFile::load(&data_dir).get(&entry.id).cloned().unwrap_or_else(|| entry.clone()) }
    };
    let resolver = {
        let (load, current, tools) = (load.clone(), current.clone(), tools.clone());
        Box::new(move || {
            let entry = load();
            let HostKind::Url { url, token } = &entry.kind else { return Err("This host has no address.".to_owned()) };
            let routes = candidates(&entry);
            let route = pick(&routes).ok_or("This host has no address.")?;
            let target = connect_url(&route, url, &tools).ok_or_else(|| format!("“{route}” isn’t a route Orbit can use."))?;
            *current.lock().unwrap_or_else(|e| e.into_inner()) = Some(route);
            Ok((target, token.clone()))
        })
    };
    let client = RemoteClient::connect_with(resolver)?;
    let watched = client.clone();
    std::thread::Builder::new().name("orbit-routes".into()).spawn(move || {
        let mut network = network_fingerprint();
        let mut checked = Instant::now();
        loop {
            std::thread::sleep(WATCH);
            let routes = candidates(&load());
            let now = network_fingerprint();
            let shown = current.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let on_fallback = shown.is_some() && shown.as_ref() != routes.first();
            let due = now != network || (on_fallback && checked.elapsed() >= RECHECK);
            network = now;
            if !due {
                if !watched.is_open() {
                    return;
                }
                continue;
            }
            checked = Instant::now();
            let best = pick(&routes);
            if best.is_some() && best != shown && !watched.rebind() {
                return;
            }
        }
    })?;
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(routes: &[&str]) -> HostEntry {
        let mut entry = HostEntry::url(&format!("ws://100.1.2.3:7840/#key={}", "ab".repeat(32)), "t");
        entry.routes = routes.iter().map(|r| (*r).to_owned()).collect();
        entry
    }

    #[test]
    fn routes_default_to_the_address_and_keep_the_users_order() {
        assert_eq!(candidates(&direct(&[])), [format!("ws://100.1.2.3:7840/#key={}", "ab".repeat(32))]);
        let entry = direct(&["ws://192.168.1.5:7840/", " ", "ws://100.1.2.3:7840/", "ssh:me@box"]);
        assert_eq!(candidates(&entry), ["ws://192.168.1.5:7840/", "ws://100.1.2.3:7840/", "ssh:me@box"]);
    }

    #[test]
    fn typed_routes_are_checked() {
        assert_eq!(
            parse("192.168.1.5:7840\n\n ws://100.1.2.3:7840/ \nssh:me@box:2222").unwrap(),
            ["ws://192.168.1.5:7840/", "ws://100.1.2.3:7840/", "ssh:me@box:2222"]
        );
        assert!(parse("http://x/").unwrap_err().contains("isn’t a route"));
        assert!(parse("ssh:-oProxyCommand=x").is_err(), "no options through the target");
        assert!(parse("  ").is_err());
    }

    #[test]
    fn every_websocket_route_pins_the_hosts_key_and_ssh_runs_the_relay() {
        let main = format!("ws://100.1.2.3:7840/#key={}", "ab".repeat(32));
        let tools = Tools { ssh: vec!["ssh".into()], scp: vec![], wsl: vec![] };
        assert_eq!(connect_url("ws://192.168.1.5:7840/", &main, &tools).unwrap(), format!("ws://192.168.1.5:7840/#key={}", "ab".repeat(32)));
        assert_eq!(connect_url("ws://h:1/", "ws://h:1/", &tools).unwrap(), "ws://h:1/", "a plain host stays plain");
        let ssh = connect_url("ssh:me@box", &main, &tools).unwrap();
        let argv = crate::transport::exec_argv(&ssh).unwrap();
        assert_eq!(argv.first().map(String::as_str), Some("ssh"));
        assert!(argv.ends_with(&["me@box".into(), INSTALL_PATH.into(), "--local".into(), "--stdio".into()]), "{argv:?}");
    }

    #[test]
    fn the_first_route_that_answers_wins() {
        let routes: Vec<String> = ["ws://lan/", "ws://tailscale/", "ssh:box"].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(pick_with(&routes, |r| r != "ws://lan/").as_deref(), Some("ws://tailscale/"));
        assert_eq!(pick_with(&routes, |_| true).as_deref(), Some("ws://lan/"));
        assert_eq!(pick_with(&routes, |r| r.starts_with("ssh:")).as_deref(), Some("ssh:box"));
        assert_eq!(pick_with(&routes, |_| false).as_deref(), Some("ws://lan/"), "nothing answers: the first, to report its error");
        assert_eq!(pick_with(&[], |_| true), None);
    }

    #[test]
    fn probing_a_closed_port_fails_and_an_open_one_answers() {
        let open = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = open.local_addr().unwrap().port();
        assert!(answers(&format!("ws://127.0.0.1:{port}/#key=00")));
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(!answers(&format!("ws://127.0.0.1:{closed}/")));
        assert!(answers("ssh:box"));
    }
}
