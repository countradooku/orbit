//! The engine's process tree for Settings › Diagnostics: the engine, the
//! agents it started, their tools, and the terminals' shells, with CPU and
//! memory, the history of the tree's totals, and signals to its
//! descendants.
//!
//! Nothing is sampled until a client asks ([`HostCommand::Processes`]); a
//! request keeps sampling going every [`EVERY`] for [`LEASE`], so the
//! history covers the time the diagnostics page is open and a little more.
//! A signal reaches only a descendant of the engine: the engine itself and
//! anything outside its tree are refused.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use orbit_proto::*;
use sysinfo::{Pid, ProcessesToUpdate, Signal, System};

use super::orchestrator::{CommandResult, Orchestrator};

/// How often the tree is sampled while someone looks.
const EVERY: Duration = Duration::from_secs(5);
/// How long sampling continues after the last request.
const LEASE: Duration = Duration::from_secs(5 * 60);
/// History kept: an hour at one sample per [`EVERY`].
const HISTORY: usize = 720;
/// A command line is cut at this many characters.
const COMMAND_MAX: usize = 400;

#[derive(Default)]
pub(crate) struct ProcessState {
    system: Option<System>,
    history: VecDeque<ResourceSample>,
    last_sample: Option<Instant>,
    wanted_until: Option<Instant>,
}

/// Flags whose next argument is a secret.
const SECRET_FLAGS: &[&str] = &["--token", "--api-key", "--apikey", "--password", "--secret", "--auth", "--key"];
/// Name parts that make `NAME=value` a secret.
const SECRET_NAMES: &[&str] = &["TOKEN", "KEY", "SECRET", "PASSWORD", "PASSWD", "AUTH", "CREDENTIAL"];

/// A command line as diagnostics show it: secrets masked, cut at
/// [`COMMAND_MAX`] characters.
pub(crate) fn mask_command<S: AsRef<str>>(args: &[S]) -> String {
    let mut out: Vec<String> = Vec::with_capacity(args.len());
    let mut hide_next = false;
    for arg in args {
        let arg = arg.as_ref();
        if hide_next {
            out.push("••••".into());
            hide_next = false;
            continue;
        }
        let lower = arg.to_ascii_lowercase();
        if let Some((flag, _)) = lower.split_once('=')
            && SECRET_FLAGS.contains(&flag)
        {
            out.push(format!("{}=••••", &arg[..flag.len()]));
            continue;
        }
        if SECRET_FLAGS.contains(&lower.as_str()) {
            hide_next = true;
            out.push(arg.to_owned());
            continue;
        }
        if let Some((name, _)) = arg.split_once('=')
            && !name.starts_with('-')
            && SECRET_NAMES.iter().any(|s| name.to_ascii_uppercase().contains(s))
        {
            out.push(format!("{name}=••••"));
            continue;
        }
        out.push(arg.to_owned());
    }
    let line = out.join(" ");
    match line.char_indices().nth(COMMAND_MAX) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// `root` and its descendants in `parents` (pid → parent), depth-first,
/// children by pid.
pub(crate) fn tree_order(root: u32, parents: &HashMap<u32, Option<u32>>) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&pid, &parent) in parents {
        if let Some(parent) = parent
            && pid != root
        {
            children.entry(parent).or_default().push(pid);
        }
    }
    for list in children.values_mut() {
        list.sort_unstable();
    }
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if out.contains(&pid) {
            continue;
        }
        out.push(pid);
        if let Some(kids) = children.get(&pid) {
            stack.extend(kids.iter().rev());
        }
    }
    out
}

impl ProcessState {
    fn sample(&mut self) -> Vec<ProcessInfo> {
        let system = self.system.get_or_insert_with(System::new);
        system.refresh_processes(ProcessesToUpdate::All);
        let root = std::process::id();
        let parents: HashMap<u32, Option<u32>> =
            system.processes().iter().map(|(pid, p)| (pid.as_u32(), p.parent().map(Pid::as_u32))).collect();
        let first = self.last_sample.is_none();
        let processes: Vec<ProcessInfo> = tree_order(root, &parents)
            .into_iter()
            .filter_map(|pid| {
                let p = system.process(Pid::from_u32(pid))?;
                let args: Vec<String> = p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect();
                Some(ProcessInfo {
                    pid,
                    parent: (pid != root).then(|| p.parent().map(Pid::as_u32)).flatten(),
                    name: p.name().to_string_lossy().into_owned(),
                    command: mask_command(&args),
                    cpu_permille: if first { 0 } else { (p.cpu_usage() * 10.0).round().max(0.0) as u32 },
                    memory: p.memory(),
                    started_ms: p.start_time() * 1000,
                })
            })
            .collect();
        self.last_sample = Some(Instant::now());
        self.history.push_back(ResourceSample {
            at_ms: now_ms(),
            cpu_permille: processes.iter().map(|p| p.cpu_permille).sum(),
            memory: processes.iter().map(|p| p.memory).sum(),
            processes: processes.len() as u32,
        });
        while self.history.len() > HISTORY {
            self.history.pop_front();
        }
        processes
    }

    /// Whether `pid` is a descendant of the engine (not the engine).
    fn descendant(&mut self, pid: u32) -> bool {
        let system = self.system.get_or_insert_with(System::new);
        system.refresh_processes(ProcessesToUpdate::All);
        let root = std::process::id();
        let mut at = Pid::from_u32(pid);
        for _ in 0..64 {
            let Some(parent) = system.process(at).and_then(|p| p.parent()) else { return false };
            if parent.as_u32() == root {
                return true;
            }
            at = parent;
        }
        false
    }
}

impl Orchestrator {
    pub(crate) fn processes_report(&mut self) -> ProcessReport {
        let state = &mut self.processes;
        state.wanted_until = Some(Instant::now() + LEASE);
        let processes = state.sample();
        ProcessReport { processes, history: state.history.iter().copied().collect() }
    }

    pub(crate) fn processes_signal(&mut self, pid: u32, signal: ProcessSignal) -> CommandResult {
        if pid == std::process::id() {
            return Err("That is Orbit’s engine. Quit Orbit to stop it.".into());
        }
        if !self.processes.descendant(pid) {
            return Err("That process isn’t one Orbit started (or it has exited).".into());
        }
        let system = self.processes.system.as_ref().ok_or("No processes were read.")?;
        let process = system.process(Pid::from_u32(pid)).ok_or("That process has exited.")?;
        let wanted = match signal {
            ProcessSignal::Interrupt => Signal::Interrupt,
            ProcessSignal::Terminate => Signal::Term,
            ProcessSignal::Kill => Signal::Kill,
        };
        // Windows has no SIGINT or SIGTERM: those end the process too.
        let sent = process.kill_with(wanted).unwrap_or_else(|| process.kill());
        if sent { Ok(Reply::Done) } else { Err(format!("Couldn’t signal process {pid}.")) }
    }

    /// Samples while someone looked recently, for the history.
    pub(crate) fn processes_tick(&mut self) {
        let state = &mut self.processes;
        let now = Instant::now();
        if state.wanted_until.is_some_and(|t| now < t) && state.last_sample.is_none_or(|t| now.duration_since(t) >= EVERY) {
            state.sample();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_hide_their_secrets() {
        let masked = mask_command(&["claude", "--token", "sk-1", "--api-key=abc", "GITHUB_TOKEN=ghp_x", "--model", "opus", "path=a"]);
        assert_eq!(masked, "claude --token •••• --api-key=•••• GITHUB_TOKEN=•••• --model opus path=a");
        let long: Vec<String> = (0..200).map(|i| format!("arg{i}")).collect();
        let cut = mask_command(&long);
        assert_eq!(cut.chars().count(), COMMAND_MAX + 1);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn the_tree_lists_the_root_then_its_descendants_depth_first() {
        let parents: HashMap<u32, Option<u32>> =
            [(1, None), (10, Some(1)), (30, Some(10)), (20, Some(10)), (21, Some(20)), (11, Some(1)), (99, Some(5))].into_iter().collect();
        assert_eq!(tree_order(10, &parents), [10, 20, 21, 30]);
        assert_eq!(tree_order(1, &parents), [1, 10, 20, 21, 30, 11]);
    }
}
