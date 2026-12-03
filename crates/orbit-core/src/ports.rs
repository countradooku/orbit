//! The TCP ports listening on this computer: what a remote host's tunnel
//! offers (see `orbit_proto::tunnel`).
//!
//! Only listeners a loopback connection reaches are kept: those on a
//! loopback address or on every address. A listener bound to one network
//! address is skipped (the tunnel connects to loopback only), and so is
//! this process's own (the host's Orbit port).
//!
//! * Linux: `/proc/net/tcp` and `tcp6`, the owning process found through
//!   `/proc/<pid>/fd` (the user's own processes).
//! * macOS: `lsof -nP -iTCP -sTCP:LISTEN`.
//! * Windows: `netstat -ano -p TCP` (and `TCPv6`), without process names.
//!
//! Each is blocking and quick; callers run it off the engine thread.

use std::collections::BTreeMap;

use orbit_proto::ListeningPort;

/// One listening socket as a platform reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Listener {
    port: u16,
    /// Bound to every address (`0.0.0.0`, `::`, `*`).
    any: bool,
    /// Bound to a loopback address.
    loopback: bool,
    pid: Option<u32>,
    process: Option<String>,
}

/// The listening TCP ports a loopback connection reaches, by port.
pub fn listening() -> Vec<ListeningPort> {
    let own = std::process::id();
    merge(platform().into_iter().filter(|l| l.pid != Some(own)))
}

/// One entry per port, sorted, keeping the first process name seen.
fn merge(listeners: impl IntoIterator<Item = Listener>) -> Vec<ListeningPort> {
    let mut ports: BTreeMap<u16, ListeningPort> = BTreeMap::new();
    for l in listeners {
        if !(l.any || l.loopback) || l.port == 0 {
            continue;
        }
        let entry = ports.entry(l.port).or_insert_with(|| ListeningPort { port: l.port, ..Default::default() });
        entry.public |= l.any;
        if entry.pid.is_none() {
            entry.pid = l.pid;
        }
        if entry.process.is_none() {
            entry.process = l.process;
        }
    }
    ports.into_values().collect()
}

/// Splits `host:port` (`[::1]:3000`, `*:80`, `127.0.0.1:5173`) and says
/// whether the host is every address or loopback.
fn classify(addr: &str) -> Option<(u16, bool, bool)> {
    let (host, port) = addr.rsplit_once(':')?;
    let port = port.parse().ok()?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let host = host.split('%').next().unwrap_or(host);
    let any = matches!(host, "*" | "0.0.0.0" | "::" | "::0");
    let loopback = host == "::1" || host == "localhost" || host.starts_with("127.") || host == "::ffff:127.0.0.1";
    Some((port, any, loopback))
}

#[cfg(target_os = "macos")]
fn platform() -> Vec<Listener> {
    let out = std::process::Command::new("lsof").args(["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpcn"]).output();
    match out {
        Ok(out) => parse_lsof(&String::from_utf8_lossy(&out.stdout)),
        Err(e) => {
            log::debug!("lsof failed: {e}");
            Vec::new()
        }
    }
}

/// `lsof -F pcn` output: `p<pid>` and `c<command>` start a process, each
/// `n<addr>` is one of its sockets.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_lsof(text: &str) -> Vec<Listener> {
    let mut out = Vec::new();
    let (mut pid, mut command) = (None, None);
    for line in text.lines() {
        let Some(kind) = line.chars().next() else { continue };
        let value = &line[kind.len_utf8()..];
        match kind {
            'p' => {
                pid = value.parse().ok();
                command = None;
            }
            'c' => command = Some(value.to_owned()),
            'n' => {
                // A listener has no `->peer` part.
                if value.contains("->") {
                    continue;
                }
                if let Some((port, any, loopback)) = classify(value) {
                    out.push(Listener { port, any, loopback, pid, process: command.clone() });
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn platform() -> Vec<Listener> {
    let mut sockets = Vec::new();
    for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        if let Ok(text) = std::fs::read_to_string(file) {
            sockets.extend(parse_proc_net(&text, v6));
        }
    }
    let owners = socket_owners();
    sockets
        .into_iter()
        .map(|(mut l, inode)| {
            if let Some((pid, name)) = owners.get(&inode) {
                l.pid = Some(*pid);
                l.process = Some(name.clone());
            }
            l
        })
        .collect()
}

/// Socket inodes to the process holding them, for the processes this user
/// can read.
#[cfg(target_os = "linux")]
fn socket_owners() -> std::collections::HashMap<u64, (u32, String)> {
    let mut owners = std::collections::HashMap::new();
    let Ok(procs) = std::fs::read_dir("/proc") else { return owners };
    for entry in procs.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else { continue };
        let mut name = None;
        for fd in fds.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else { continue };
            let Some(inode) = link.to_str().and_then(|l| l.strip_prefix("socket:[")).and_then(|l| l.strip_suffix(']')).and_then(|l| l.parse().ok())
            else {
                continue;
            };
            let name = name.get_or_insert_with(|| {
                std::fs::read_to_string(entry.path().join("comm")).map(|c| c.trim().to_owned()).unwrap_or_default()
            });
            owners.insert(inode, (pid, name.clone()));
        }
    }
    owners
}

/// `/proc/net/tcp{,6}`: the listening sockets (state `0A`) and their inodes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_net(text: &str, v6: bool) -> Vec<(Listener, u64)> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 || cols[3] != "0A" {
            continue;
        }
        let Some((addr, port)) = cols[1].split_once(':') else { continue };
        let Ok(port) = u16::from_str_radix(port, 16) else { continue };
        let (any, loopback) = if v6 {
            // Four little-endian 32-bit words.
            let any = addr.chars().all(|c| c == '0');
            let loopback = addr.eq_ignore_ascii_case("00000000000000000000000001000000")
                // ::ffff:127.x.x.x
                || (addr.len() == 32 && addr[..24].eq_ignore_ascii_case("0000000000000000FFFF0000") && addr[30..].eq_ignore_ascii_case("7F"));
            (any, loopback)
        } else {
            // One little-endian word: 127.0.0.1 is `0100007F`.
            (addr == "00000000", addr.len() == 8 && addr[6..].eq_ignore_ascii_case("7F"))
        };
        let inode = cols[9].parse().unwrap_or(0);
        out.push((Listener { port, any, loopback, pid: None, process: None }, inode));
    }
    out
}

#[cfg(windows)]
fn platform() -> Vec<Listener> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut out = Vec::new();
    for proto in ["TCP", "TCPv6"] {
        let run = std::process::Command::new("netstat").args(["-ano", "-p", proto]).creation_flags(CREATE_NO_WINDOW).output();
        if let Ok(run) = run {
            out.extend(parse_netstat(&String::from_utf8_lossy(&run.stdout)));
        }
    }
    out
}

/// `netstat -ano`: `TCP  127.0.0.1:3000  0.0.0.0:0  LISTENING  1234`.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_netstat(text: &str) -> Vec<Listener> {
    let mut out = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        // The state is localized on some systems; a listener's foreign
        // port is always 0.
        if cols.len() < 5 || !cols[0].eq_ignore_ascii_case("TCP") || !cols[2].ends_with(":0") {
            continue;
        }
        if let Some((port, any, loopback)) = classify(cols[1]) {
            out.push(Listener { port, any, loopback, pid: cols[4].parse().ok(), process: None });
        }
    }
    out
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn platform() -> Vec<Listener> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lsof_listeners_by_process() {
        let text = "p501\ncnode\nn127.0.0.1:5173\nn[::1]:5173\np77\ncpostgres\nn*:5432\np88\ncchrome\nn192.168.1.4:7000\nn127.0.0.1:9222->127.0.0.1:50000\n";
        let ports = merge(parse_lsof(text));
        assert_eq!(
            ports,
            vec![
                ListeningPort { port: 5173, process: Some("node".into()), pid: Some(501), public: false },
                ListeningPort { port: 5432, process: Some("postgres".into()), pid: Some(77), public: true },
            ],
            "a listener on one network address and a connection are skipped"
        );
    }

    #[test]
    fn proc_net_listeners() {
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1 0000000000000000 100 0 0 10 0\n\
   1: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4343 1 0000000000000000 100 0 0 10 0\n\
   2: 0100007F:0BB8 0100007F:D431 01 00000000:00000000 00:00000000 00000000  1000        0 4444 1 0000000000000000 100 0 0 10 0\n\
   3: 0401A8C0:1B58 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4545 1 0000000000000000 100 0 0 10 0\n";
        let parsed = parse_proc_net(v4, false);
        assert_eq!(parsed.iter().map(|(l, i)| (l.port, l.any, l.loopback, *i)).collect::<Vec<_>>(), vec![
            (3000, false, true, 4242),
            (8080, true, false, 4343),
            (7000, false, false, 4545),
        ]);
        let v6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 00000000000000000000000001000000:1771 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 99 1 0000000000000000 100 0 0 10 0\n\
   1: 00000000000000000000000000000000:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 98 1 0000000000000000 100 0 0 10 0\n";
        let parsed = parse_proc_net(v6, true);
        assert_eq!(parsed.iter().map(|(l, _)| (l.port, l.any, l.loopback)).collect::<Vec<_>>(), vec![(6001, false, true), (80, true, false)]);
        let ports = merge(parse_proc_net(v4, false).into_iter().map(|(l, _)| l));
        assert_eq!(ports.iter().map(|p| (p.port, p.public)).collect::<Vec<_>>(), vec![(3000, false), (8080, true)]);
    }

    #[test]
    fn netstat_listeners() {
        let text = "\nActive Connections\n\n  Proto  Local Address          Foreign Address        State           PID\n\
  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1000\n\
  TCP    127.0.0.1:3000         0.0.0.0:0              LISTENING       4321\n\
  TCP    127.0.0.1:3000         127.0.0.1:50123        ESTABLISHED     4321\n\
  TCP    [::1]:5173             [::]:0                 LISTENING       555\n\
  TCP    10.0.0.2:139           0.0.0.0:0              LISTENING       4\n";
        let ports = merge(parse_netstat(text));
        assert_eq!(ports.iter().map(|p| (p.port, p.public, p.pid)).collect::<Vec<_>>(), vec![
            (135, true, Some(1000)),
            (3000, false, Some(4321)),
            (5173, false, Some(555)),
        ]);
    }

    #[test]
    fn finds_a_port_listening_here() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // This process's own listeners are skipped, so read the platform's
        // list directly.
        let found = merge(platform());
        if cfg!(any(target_os = "macos", target_os = "linux", windows)) {
            assert!(found.iter().any(|p| p.port == port), "port {port} not in {found:?}");
        }
    }
}
