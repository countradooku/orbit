//! Paired hosts as the Hosts screen shows them: how each is reached (the
//! route), what waits there, and, when the connection fails, what is wrong
//! in words with the fix.
//!
//! The app holds one connection at a time, so only the connected host's
//! counts are live; the others come from their cached thread lists, with
//! the time they were saved.

use std::net::IpAddr;

use crate::model::{HostInfo, ThreadRow, ThreadSection};

/// How a host's address is reached.
#[boltffi::data]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRoute {
    /// A private address: the same Wi-Fi or wired network.
    LocalNetwork,
    /// Tailscale's 100.64.0.0/10 range, its IPv6 range or a `*.ts.net` name.
    Tailscale,
    /// This device itself (only a simulator or emulator reaches its
    /// computer this way).
    ThisDevice,
    /// A public address or another name.
    Internet,
}

impl HostRoute {
    pub fn label(self) -> &'static str {
        match self {
            HostRoute::LocalNetwork => "Local network",
            HostRoute::Tailscale => "Tailscale",
            HostRoute::ThisDevice => "This device",
            HostRoute::Internet => "Internet",
        }
    }
}

/// The host part of `ws://host:port/…`, without brackets.
fn host_part(address: &str) -> &str {
    let rest = address.split_once("://").map(|(_, r)| r).unwrap_or(address);
    let authority = rest.split(['/', '#']).next().unwrap_or(rest);
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next().unwrap_or(v6);
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => host,
        _ => authority,
    }
}

/// How `address` is reached.
#[boltffi::export]
pub fn host_route(address: String) -> HostRoute {
    let host = host_part(&address).to_ascii_lowercase();
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            let o = v4.octets();
            if v4.is_loopback() {
                HostRoute::ThisDevice
            } else if o[0] == 100 && (64..128).contains(&o[1]) {
                HostRoute::Tailscale
            } else if v4.is_private() || v4.is_link_local() {
                HostRoute::LocalNetwork
            } else {
                HostRoute::Internet
            }
        }
        Ok(IpAddr::V6(v6)) => {
            let s = v6.segments();
            if v6.is_loopback() {
                HostRoute::ThisDevice
            } else if s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0 {
                HostRoute::Tailscale
            } else if (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 {
                HostRoute::LocalNetwork
            } else {
                HostRoute::Internet
            }
        }
        Err(_) if host == "localhost" => HostRoute::ThisDevice,
        Err(_) if host.ends_with(".ts.net") => HostRoute::Tailscale,
        Err(_) if host.ends_with(".local") || host.ends_with(".lan") || host.ends_with(".home.arpa") || !host.contains('.') => {
            HostRoute::LocalNetwork
        }
        Err(_) => HostRoute::Internet,
    }
}

/// What is wrong with a connection.
#[boltffi::data]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionProblem {
    None,
    /// The address didn't answer.
    Unreachable,
    /// The host doesn't know this device any more (removed there). The
    /// core stops retrying.
    Removed,
    /// One side is too old for the other.
    UpdateNeeded,
    /// Another key answered on the address.
    KeyChanged,
    /// Lost for another reason; retrying.
    Lost,
}

/// What a disconnection's reason amounts to.
pub fn problem_of(reason: &str) -> ConnectionProblem {
    if reason.is_empty() {
        ConnectionProblem::None
    } else if reason == orbit_net::share::NOT_PAIRED || reason.contains("isn’t paired with that computer") || reason.contains("access token is wrong") {
        ConnectionProblem::Removed
    } else if reason.contains("isn’t the one this device paired with") {
        ConnectionProblem::KeyChanged
    } else if reason == orbit_net::share::UPDATE_TO_CONNECT || reason.contains("update Orbit") || reason.contains("Update Orbit") {
        ConnectionProblem::UpdateNeeded
    } else if reason.starts_with("Couldn’t reach") || reason.contains("didn’t answer") {
        ConnectionProblem::Unreachable
    } else {
        ConnectionProblem::Lost
    }
}

/// The fix for `problem` reaching `name` at `address`, in words.
pub fn fix_for(problem: ConnectionProblem, name: &str, address: &str) -> String {
    let sharing = "Orbit is open there and sharing it (Settings › Hosts › Share this computer)";
    match problem {
        ConnectionProblem::None => String::new(),
        ConnectionProblem::Unreachable => match host_route(address.to_owned()) {
            HostRoute::LocalNetwork => format!(
                "Check this phone is on the same Wi-Fi as {name}, that {name} is awake, and that {sharing}. Away from that network, pair over Tailscale instead."
            ),
            HostRoute::Tailscale => {
                format!("Turn on Tailscale on this phone, check {name} shows as connected in Tailscale and is awake, and that {sharing}.")
            }
            HostRoute::ThisDevice => {
                "That address is this device itself. Pair again with the address Orbit shows on the computer.".to_owned()
            }
            HostRoute::Internet => format!("Check {name} is awake and reachable at this address, and that {sharing}."),
        },
        ConnectionProblem::Removed => format!("This phone was removed on {name}. Pair it again with a new code, or forget the host."),
        ConnectionProblem::UpdateNeeded => format!("Update Orbit on {name} or on this phone so both speak the same version."),
        ConnectionProblem::KeyChanged => {
            format!("Another computer may be answering at {name}’s address. Pair again only if you trust it.")
        }
        ConnectionProblem::Lost => "Reconnecting. Pull down to try now.".to_owned(),
    }
}

/// One paired host on the Hosts screen.
#[boltffi::data]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSummary {
    pub host: HostInfo,
    pub route: HostRoute,
    /// "Local network", "Tailscale", …
    pub route_label: String,
    /// The host this app is connected to (or connecting to) now.
    pub current: bool,
    /// Threads that need the user.
    pub waiting: u32,
    pub working: u32,
    pub unread: u32,
    pub threads: u32,
    /// When the counts were last true: now for the current host, the
    /// cache's time for the others (0 when nothing is cached).
    pub as_of_ms: u64,
    /// "2 working · 1 needs you", "Nothing waiting", "Not opened yet".
    pub summary: String,
    /// The host key's fingerprint (pinned when it paired), or empty for a
    /// host paired without the encrypted transport.
    pub fingerprint: String,
}

/// The counts of `rows` and their words, as the desktop host switcher says.
pub fn summarize(rows: &[ThreadRow]) -> (u32, u32, u32, String) {
    let waiting = rows.iter().filter(|r| r.section == ThreadSection::NeedsYou).count() as u32;
    let working = rows.iter().filter(|r| r.section == ThreadSection::Working).count() as u32;
    let unread = rows.iter().filter(|r| r.unread).count() as u32;
    let need = |n: u32| if n == 1 { "1 needs you".to_owned() } else { format!("{n} need you") };
    let words = match (working, waiting) {
        (0, 0) if unread > 0 => format!("{unread} new result{}", if unread == 1 { "" } else { "s" }),
        (0, 0) => "Nothing waiting".to_owned(),
        (w, 0) => format!("{w} working"),
        (0, n) => need(n),
        (w, n) => format!("{w} working · {}", need(n)),
    };
    (waiting, working, unread, words)
}

pub fn summary_of(host: HostInfo, current: bool, rows: Option<(&[ThreadRow], u64)>) -> HostSummary {
    let route = host_route(host.address.clone());
    let fingerprint = match orbit_net::noise::split_key(&host.address).1 {
        Some(key) => orbit_net::noise::fingerprint(&key),
        None => String::new(),
    };
    let (waiting, working, unread, threads, as_of_ms, summary) = match rows {
        Some((rows, at)) => {
            let (waiting, working, unread, words) = summarize(rows);
            (waiting, working, unread, rows.len() as u32, at, words)
        }
        None => (0, 0, 0, 0, 0, "Not opened yet".to_owned()),
    };
    HostSummary {
        host,
        route,
        route_label: route.label().to_owned(),
        current,
        waiting,
        working,
        unread,
        threads,
        as_of_ms,
        summary,
        fingerprint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_are_read_from_the_address() {
        let route = |a: &str| host_route(a.into());
        assert_eq!(route("ws://192.168.1.4:7840/"), HostRoute::LocalNetwork);
        assert_eq!(route("ws://10.0.0.2:7840/#key=ab"), HostRoute::LocalNetwork);
        assert_eq!(route("ws://100.101.102.103:7840/"), HostRoute::Tailscale);
        assert_eq!(route("ws://box.tail1234.ts.net:7840/"), HostRoute::Tailscale);
        assert_eq!(route("ws://[fd7a:115c:a1e0::1]:7840/"), HostRoute::Tailscale);
        assert_eq!(route("ws://[fd00::1]:7840/"), HostRoute::LocalNetwork);
        assert_eq!(route("ws://127.0.0.1:7841/"), HostRoute::ThisDevice);
        assert_eq!(route("ws://mac-mini.local:7840/"), HostRoute::LocalNetwork);
        assert_eq!(route("ws://8.8.8.8:7840/"), HostRoute::Internet);
        assert_eq!(route("ws://orbit.example.com:7840/"), HostRoute::Internet);
    }

    #[test]
    fn reasons_become_problems_with_fixes() {
        assert_eq!(problem_of(""), ConnectionProblem::None);
        assert_eq!(problem_of(orbit_net::share::NOT_PAIRED), ConnectionProblem::Removed);
        assert_eq!(problem_of("The access token is wrong."), ConnectionProblem::Removed);
        assert_eq!(problem_of(orbit_net::share::UPDATE_TO_CONNECT), ConnectionProblem::UpdateNeeded);
        assert_eq!(problem_of("This host speaks protocol 40; update Orbit to connect."), ConnectionProblem::UpdateNeeded);
        assert_eq!(problem_of("Couldn’t reach the host: refused"), ConnectionProblem::Unreachable);
        assert_eq!(problem_of("That computer didn’t answer the encrypted handshake."), ConnectionProblem::Unreachable);
        assert_eq!(
            problem_of("That computer’s key (a) isn’t the one this device paired with (b). It may be another computer"),
            ConnectionProblem::KeyChanged
        );
        assert_eq!(problem_of("Connection lost: reset"), ConnectionProblem::Lost);
        let lan = fix_for(ConnectionProblem::Unreachable, "Desk", "ws://192.168.1.4:7840/");
        assert!(lan.contains("same Wi-Fi as Desk"), "{lan}");
        let tailnet = fix_for(ConnectionProblem::Unreachable, "Desk", "ws://100.64.1.2:7840/");
        assert!(tailnet.contains("Turn on Tailscale"), "{tailnet}");
        assert!(fix_for(ConnectionProblem::Removed, "Desk", "").contains("removed on Desk"));
        assert_eq!(fix_for(ConnectionProblem::None, "Desk", ""), "");
    }

    #[test]
    fn summaries_say_what_waits() {
        let row = |section, unread| ThreadRow {
            id: 1,
            project: None,
            title: String::new(),
            section,
            glyph: crate::model::ThreadGlyph::Idle,
            status_label: String::new(),
            unread,
            pinned: false,
            pending: 0,
            queued: 0,
            updated_ms: 0,
            parent: None,
            snoozed_until: None,
        };
        assert_eq!(summarize(&[]).3, "Nothing waiting");
        assert_eq!(summarize(&[row(ThreadSection::Active, true)]).3, "1 new result");
        assert_eq!(summarize(&[row(ThreadSection::Working, false)]).3, "1 working");
        assert_eq!(summarize(&[row(ThreadSection::NeedsYou, false)]).3, "1 needs you");
        let rows = [row(ThreadSection::Working, false), row(ThreadSection::NeedsYou, false), row(ThreadSection::NeedsYou, true)];
        assert_eq!(summarize(&rows), (2, 1, 1, "1 working · 2 need you".into()));
        let host = HostInfo { id: "h".into(), name: "Desk".into(), address: "ws://100.64.0.1:7840/".into(), paired_ms: 0, last_connected_ms: 0 };
        let summary = summary_of(host, false, None);
        assert_eq!((summary.route, summary.summary.as_str(), summary.fingerprint.as_str()), (HostRoute::Tailscale, "Not opened yet", ""));
    }
}
