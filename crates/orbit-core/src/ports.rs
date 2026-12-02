//! Local servers: the processes listening on this computer's loopback (or
//! every address), and which thread started each one.
//!
//! * **Listeners.** Linux reads `/proc/net/tcp{,6}` and maps socket inodes
//!   to processes through `/proc/<pid>/fd`; macOS asks `lsof`; Windows asks
//!   `netstat -ano`. Only ports from 1024 up count: a dev server, not a
//!   system service.
//! * **Owners.** A server belongs to a thread when its process (or one of
//!   its ancestors) carries the `ORBIT_THREAD` variable Orbit gives agents
//!   and terminals (readable on Linux), descends from one of the thread's
//!   terminal shells, or runs in the thread's own worktree. It is Orbit's
//!   when it descends from the engine's process or from a terminal, or
//!   carries the variable: only those may be stopped.
//!
//! Everything here blocks (files and short commands); the engine runs it
//! off its loop.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use orbit_proto::{LocalServer, ThreadId};

/// Ports below this are system services, not dev servers.
pub const MIN_PORT: u16 = 1024;

/// How far up the parent chain a server's owner is looked for.
const MAX_DEPTH: usize = 32;

/// A listening socket and the process holding it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    pub pid: u32,
}

/// A process's parent and name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Process {
    pub ppid: u32,
    pub name: String,
}

/// What the engine knows about who runs what.
#[derive(Clone, Debug, Default)]
pub struct Owners {
    /// The engine's own process: what descends from it, Orbit started.
    pub engine: u32,
    /// Terminal shells by process id, and their thread when they have one.
    pub terminals: HashMap<u32, Option<ThreadId>>,
    /// Threads' own worktrees.
    pub worktrees: Vec<(PathBuf, ThreadId)>,
}

/// What the system says about the processes, for [`attribute`].
pub trait Inspect {
    fn process(&self, pid: u32) -> Option<Process>;
    /// The `ORBIT_THREAD` a process was started with, where readable.
    fn thread_var(&self, pid: u32) -> Option<String>;
    /// The process's working directory, where readable.
    fn cwd(&self, pid: u32) -> Option<PathBuf>;
}

/// The servers listening now, attributed, sorted (a thread's first, then
/// Orbit's, then the rest; by port), without the engine's own sockets.
pub fn scan(owners: &Owners) -> std::io::Result<Vec<LocalServer>> {
    let listeners = listeners()?;
    let system = System::read();
    Ok(attribute(&listeners, owners, &system))
}

/// Turns listeners into servers with their owners.
pub fn attribute(listeners: &[Listener], owners: &Owners, inspect: &impl Inspect) -> Vec<LocalServer> {
    let mut servers: Vec<LocalServer> = Vec::new();
    for listener in listeners {
        if listener.port < MIN_PORT || listener.pid == owners.engine || listener.pid == 0 {
            continue;
        }
        // IPv4 and IPv6 sockets of one server are one server.
        if servers.iter().any(|s| s.port == listener.port && s.pid == listener.pid) {
            continue;
        }
        let name = inspect.process(listener.pid).map(|p| p.name).unwrap_or_default();
        let (thread, orbit) = owner_of(listener.pid, owners, inspect);
        servers.push(LocalServer { port: listener.port, pid: listener.pid, process: name, thread, orbit });
    }
    servers.sort_by_key(|s| (s.thread.is_none(), !s.orbit, s.port, s.pid));
    servers
}

/// The thread a process belongs to and whether Orbit started it.
fn owner_of(pid: u32, owners: &Owners, inspect: &impl Inspect) -> (Option<ThreadId>, bool) {
    let mut thread = None;
    let mut orbit = false;
    let mut current = pid;
    for _ in 0..MAX_DEPTH {
        if thread.is_none()
            && let Some(id) = inspect.thread_var(current).and_then(|v| v.parse::<ThreadId>().ok())
        {
            thread = Some(id);
            orbit = true;
        }
        if let Some(term_thread) = owners.terminals.get(&current) {
            orbit = true;
            thread = thread.or(*term_thread);
        }
        if current == owners.engine {
            orbit = true;
        }
        if orbit && thread.is_some() {
            break;
        }
        match inspect.process(current) {
            Some(p) if p.ppid != 0 && p.ppid != current => current = p.ppid,
            _ => break,
        }
    }
    if thread.is_none()
        && let Some(cwd) = inspect.cwd(pid)
    {
        let mut matching = owners.worktrees.iter().filter(|(root, _)| cwd.starts_with(root));
        if let (Some((_, id)), None) = (matching.next(), matching.next()) {
            thread = Some(*id);
        }
    }
    (thread, orbit)
}

/// Stops `server` if a fresh look finds `pid` still listening on `port`
/// and started by Orbit.
pub fn stop(port: u16, pid: u32, owners: &Owners) -> Result<LocalServer, String> {
    let servers = scan(owners).map_err(|e| format!("Couldn’t list the local servers: {e}"))?;
    let Some(server) = servers.into_iter().find(|s| s.port == port && s.pid == pid) else {
        return Err(format!("Nothing is listening on port {port} any more."));
    };
    if !server.orbit {
        return Err(format!(
            "{} on port {port} wasn’t started by Orbit, so Orbit won’t stop it.",
            if server.process.is_empty() { "The server" } else { &server.process }
        ));
    }
    terminate(pid).map_err(|e| format!("Couldn’t stop {} on port {port}: {e}", server.process))?;
    Ok(server)
}

#[cfg(unix)]
fn terminate(pid: u32) -> std::io::Result<()> {
    // A dev server stops cleanly on SIGTERM; its runner (npm, a shell) exits with it.
    let output = std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_owned()))
    }
}

#[cfg(windows)]
fn terminate(pid: u32) -> std::io::Result<()> {
    let status = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).status()?;
    if status.success() { Ok(()) } else { Err(std::io::Error::other(format!("taskkill exited with {status}"))) }
}

// ── Listeners ───────────────────────────────────────────────────────────

/// The listening TCP sockets on loopback or every address.
#[cfg(target_os = "linux")]
pub fn listeners() -> std::io::Result<Vec<Listener>> {
    let mut inodes: HashMap<u64, u16> = HashMap::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(table) {
            inodes.extend(parse_proc_net_tcp(&text).into_iter().map(|(port, inode)| (inode, port)));
        }
    }
    let mut found = Vec::new();
    if inodes.is_empty() {
        return Ok(found);
    }
    for entry in std::fs::read_dir("/proc")?.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else { continue };
            let Some(inode) = link.to_str().and_then(socket_inode) else { continue };
            if let Some(&port) = inodes.get(&inode) {
                found.push(Listener { port, pid });
            }
        }
    }
    Ok(found)
}

#[cfg(target_os = "macos")]
pub fn listeners() -> std::io::Result<Vec<Listener>> {
    let output = std::process::Command::new("lsof").args(["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pn"]).output()?;
    // lsof exits 1 when nothing matched.
    Ok(parse_lsof(&String::from_utf8_lossy(&output.stdout)))
}

#[cfg(windows)]
pub fn listeners() -> std::io::Result<Vec<Listener>> {
    let output = std::process::Command::new("netstat").args(["-ano", "-p", "TCP"]).output()?;
    let mut found = parse_netstat(&String::from_utf8_lossy(&output.stdout));
    if let Ok(v6) = std::process::Command::new("netstat").args(["-ano", "-p", "TCPv6"]).output() {
        found.extend(parse_netstat(&String::from_utf8_lossy(&v6.stdout)));
    }
    Ok(found)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn listeners() -> std::io::Result<Vec<Listener>> {
    Ok(Vec::new())
}

/// `socket:[12345]` → 12345.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn socket_inode(link: &str) -> Option<u64> {
    link.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
}

/// Listening sockets (state `0A`) on loopback or every address in
/// `/proc/net/tcp` or `tcp6`: their ports and inodes.
pub fn parse_proc_net_tcp(text: &str) -> Vec<(u16, u64)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (local, state, inode) = (fields.get(1)?, fields.get(3)?, fields.get(9)?);
            if *state != "0A" {
                return None;
            }
            let (address, port) = local.split_once(':')?;
            if !proc_address_is_local(address) {
                return None;
            }
            Some((u16::from_str_radix(port, 16).ok()?, inode.parse().ok()?))
        })
        .collect()
}

/// Whether a hex address of `/proc/net/tcp{,6}` is loopback or any.
fn proc_address_is_local(hex: &str) -> bool {
    match hex.len() {
        // IPv4, little-endian: 0100007F is 127.0.0.1.
        8 => hex == "00000000" || hex.ends_with("7F"),
        // IPv6 as four little-endian words: ::1, ::, and ::ffff:127.x.
        32 => {
            hex == "00000000000000000000000000000000"
                || hex == "00000000000000000000000001000000"
                || (hex.starts_with("0000000000000000FFFF0000") && hex.ends_with("7F"))
        }
        _ => false,
    }
}

/// `lsof -F pn` output: `p<pid>` lines, then `n<address>:<port>` lines
/// for each of its sockets. Loopback and wildcard addresses only.
pub fn parse_lsof(text: &str) -> Vec<Listener> {
    let mut found = Vec::new();
    let mut pid = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.trim().parse::<u32>().ok();
        } else if let (Some(name), Some(pid)) = (line.strip_prefix('n'), pid)
            && let Some((host, port)) = name.rsplit_once(':')
            && is_local_host(host)
            && let Ok(port) = port.parse::<u16>()
            && !found.contains(&Listener { port, pid })
        {
            found.push(Listener { port, pid });
        }
    }
    found
}

/// `netstat -ano` lines: `TCP  127.0.0.1:3000  0.0.0.0:0  LISTENING  4242`.
pub fn parse_netstat(text: &str) -> Vec<Listener> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 5 || !fields[0].eq_ignore_ascii_case("TCP") || fields[3] != "LISTENING" {
                return None;
            }
            let (host, port) = fields[1].rsplit_once(':')?;
            if !is_local_host(host) {
                return None;
            }
            Some(Listener { port: port.parse().ok()?, pid: fields[4].parse().ok()? })
        })
        .collect()
}

/// Loopback or every address, as lsof and netstat write them.
fn is_local_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    matches!(host, "*" | "localhost" | "0.0.0.0" | "::" | "::1") || host.starts_with("127.") || host.starts_with("::ffff:127.")
}

/// `ps -A -o pid=,ppid=,comm=` output.
pub fn parse_ps(text: &str) -> HashMap<u32, Process> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let ppid = fields.next()?.parse().ok()?;
            let command = fields.collect::<Vec<_>>().join(" ");
            let name = Path::new(&command).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(command);
            Some((pid, Process { ppid, name }))
        })
        .collect()
}

/// `/proc/<pid>/stat`: the name in parentheses (which may hold spaces and
/// parentheses), then the state and the parent.
pub fn parse_proc_stat(text: &str) -> Option<Process> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text.get(open + 1..close)?.to_owned();
    let mut rest = text.get(close + 1..)?.split_whitespace();
    let _state = rest.next()?;
    let ppid = rest.next()?.parse().ok()?;
    Some(Process { ppid, name })
}

/// The `ORBIT_THREAD` value in `/proc/<pid>/environ` (NUL-separated).
pub fn parse_environ_thread(raw: &[u8]) -> Option<String> {
    raw.split(|&b| b == 0)
        .find_map(|entry| entry.strip_prefix(b"ORBIT_THREAD="))
        .map(|value| String::from_utf8_lossy(value).into_owned())
        .filter(|v| !v.is_empty())
}

/// The processes as this system shows them.
struct System {
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    table: HashMap<u32, Process>,
}

impl System {
    fn read() -> Self {
        #[cfg(target_os = "macos")]
        let table = std::process::Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,comm="])
            .output()
            .map(|o| parse_ps(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_default();
        #[cfg(not(target_os = "macos"))]
        let table = HashMap::new();
        Self { table }
    }
}

impl Inspect for System {
    fn process(&self, pid: u32) -> Option<Process> {
        #[cfg(target_os = "linux")]
        {
            parse_proc_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.table.get(&pid).cloned()
        }
    }

    fn thread_var(&self, pid: u32) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            parse_environ_thread(&std::fs::read(format!("/proc/{pid}/environ")).ok()?)
        }
        // macOS keeps other processes' environments to itself.
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            None
        }
    }

    fn cwd(&self, pid: u32) -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        {
            std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
        }
        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("lsof")
                .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
                .output()
                .ok()?;
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .find_map(|line| line.strip_prefix('n').map(PathBuf::from))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = pid;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_net_tcp_keeps_local_listeners() {
        let text = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 111 1 0000000000000000 100 0 0 10 0
   1: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 222 1 0000000000000000 100 0 0 10 0
   2: 0F02000A:1F91 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 333 1 0000000000000000 100 0 0 10 0
   3: 0100007F:0BB9 0100007F:D431 01 00000000:00000000 00:00000000 00000000  1000        0 444 1 0000000000000000 100 0 0 10 0";
        assert_eq!(parse_proc_net_tcp(text), vec![(3000, 111), (8080, 222)]);
        let v6 = "header\n   0: 00000000000000000000000001000000:1538 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 555 1";
        assert_eq!(parse_proc_net_tcp(v6), vec![(5432, 555)]);
        assert_eq!(socket_inode("socket:[555]"), Some(555));
        assert_eq!(socket_inode("pipe:[1]"), None);
    }

    #[test]
    fn lsof_and_netstat_keep_local_listeners() {
        let lsof = "p100\nn*:5173\nn*:5173\np200\nn127.0.0.1:3000\nn[::1]:3001\np300\nn192.168.1.4:9000\n";
        assert_eq!(
            parse_lsof(lsof),
            vec![
                Listener { port: 5173, pid: 100 },
                Listener { port: 3000, pid: 200 },
                Listener { port: 3001, pid: 200 }
            ]
        );
        let netstat = "\nActive Connections\n\n  Proto  Local Address          Foreign Address        State           PID\n  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1044\n  TCP    127.0.0.1:5173         0.0.0.0:0              LISTENING       4242\n  TCP    [::1]:3000             [::]:0                 LISTENING       77\n  TCP    10.0.0.2:5000          0.0.0.0:0              LISTENING       9\n  TCP    127.0.0.1:5173         127.0.0.1:50000        ESTABLISHED     4242\n";
        assert_eq!(
            parse_netstat(netstat),
            vec![
                Listener { port: 135, pid: 1044 },
                Listener { port: 5173, pid: 4242 },
                Listener { port: 3000, pid: 77 }
            ]
        );
    }

    #[test]
    fn process_tables_parse() {
        let ps = "    1     0 /sbin/launchd\n  500     1 /usr/local/bin/node\n  501   500 npm run dev\n";
        let table = parse_ps(ps);
        assert_eq!(table[&500], Process { ppid: 1, name: "node".into() });
        assert_eq!(table[&501].ppid, 500);
        assert_eq!(parse_proc_stat("42 (vite (dev)) S 41 42 42 0"), Some(Process { ppid: 41, name: "vite (dev)".into() }));
        assert_eq!(parse_environ_thread(b"PATH=/bin\0ORBIT_THREAD=thr_9\0X=1"), Some("thr_9".into()));
        assert_eq!(parse_environ_thread(b"PATH=/bin\0"), None);
    }

    /// A made-up process tree.
    #[derive(Default)]
    struct Fake {
        processes: HashMap<u32, Process>,
        vars: HashMap<u32, String>,
        cwds: HashMap<u32, PathBuf>,
    }

    impl Fake {
        fn add(&mut self, pid: u32, ppid: u32, name: &str) {
            self.processes.insert(pid, Process { ppid, name: name.into() });
        }
    }

    impl Inspect for Fake {
        fn process(&self, pid: u32) -> Option<Process> {
            self.processes.get(&pid).cloned()
        }
        fn thread_var(&self, pid: u32) -> Option<String> {
            self.vars.get(&pid).cloned()
        }
        fn cwd(&self, pid: u32) -> Option<PathBuf> {
            self.cwds.get(&pid).cloned()
        }
    }

    #[test]
    fn servers_are_attributed_to_their_threads() {
        let (a, b, c) = (ThreadId(1), ThreadId(2), ThreadId(3));
        let mut fake = Fake::default();
        fake.add(10, 1, "orbitd"); // the engine
        fake.add(20, 10, "zsh"); // thread a's terminal
        fake.add(21, 20, "node"); // npm run dev in it
        fake.add(30, 10, "claude"); // thread b's agent
        fake.add(31, 30, "python3");
        fake.vars.insert(30, b.to_string());
        fake.add(40, 10, "codex"); // an agent whose variable can't be read
        fake.add(41, 40, "vite");
        fake.cwds.insert(41, PathBuf::from("/wt/c/web"));
        fake.add(50, 1, "postgres"); // not Orbit's
        let owners = Owners {
            engine: 10,
            terminals: HashMap::from([(20, Some(a))]),
            worktrees: vec![(PathBuf::from("/wt/c"), c), (PathBuf::from("/wt/d"), ThreadId(4))],
        };
        let listeners = [
            Listener { port: 5432, pid: 50 },
            Listener { port: 8000, pid: 31 },
            Listener { port: 5173, pid: 21 },
            Listener { port: 5173, pid: 21 },
            Listener { port: 4321, pid: 41 },
            Listener { port: 80, pid: 21 },
            Listener { port: 9999, pid: 10 },
        ];
        let servers = attribute(&listeners, &owners, &fake);
        let summary: Vec<_> = servers.iter().map(|s| (s.port, s.process.as_str(), s.thread, s.orbit)).collect();
        assert_eq!(
            summary,
            vec![
                (4321, "vite", Some(c), true),
                (5173, "node", Some(a), true),
                (8000, "python3", Some(b), true),
                (5432, "postgres", None, false),
            ]
        );
    }

    #[test]
    fn a_working_directory_shared_by_threads_names_none() {
        let mut fake = Fake::default();
        fake.add(41, 1, "vite");
        fake.cwds.insert(41, PathBuf::from("/repo"));
        let owners = Owners {
            engine: 10,
            worktrees: vec![(PathBuf::from("/repo"), ThreadId(1)), (PathBuf::from("/repo"), ThreadId(2))],
            ..Owners::default()
        };
        let servers = attribute(&[Listener { port: 3000, pid: 41 }], &owners, &fake);
        assert_eq!((servers[0].thread, servers[0].orbit), (None, false));
    }
}
