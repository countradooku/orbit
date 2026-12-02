//! The background host's engine side: activity, terminal re-attach with
//! scrollback, held output, sleep and wake.

use super::*;

fn host(h: &Harness, command: HostCommand) -> Reply {
    h.call(Command::Host(command))
}

fn activity(h: &Harness) -> HostActivity {
    match host(h, HostCommand::Activity) {
        Reply::Host(HostReply::Activity(a)) => a,
        other => panic!("{other:?}"),
    }
}

fn attach(h: &Harness, thread: ThreadId, cwd: &std::path::Path) -> (TermSession, Vec<u8>) {
    attach_with(h, thread, cwd, true)
}

fn attach_with(h: &Harness, thread: ThreadId, cwd: &std::path::Path, wake: bool) -> (TermSession, Vec<u8>) {
    match host(h, HostCommand::AttachTerminal { thread, cwd: cwd.display().to_string(), cols: 100, rows: 30, wake }) {
        Reply::Host(HostReply::Terminal { session, scrollback }) => (session, scrollback),
        other => panic!("{other:?}"),
    }
}

/// Collects `term`'s output until it contains `needle`, answering the
/// cursor-position query ConPTY sends when a shell starts. Returns what was
/// seen, and whether the terminal went to sleep or woke meanwhile.
fn output_until(h: &mut Harness, term: TermId, needle: &str, within: Duration) -> Option<Vec<u8>> {
    let deadline = Instant::now() + within;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        match h.events.try_recv() {
            // Every terminal's query is answered, not only `term`'s: ConPTY
            // holds a shell back until it has its answer, so a sibling
            // started meanwhile would otherwise never print.
            Ok(Envelope { event: Event::TerminalOutput { term: t, data }, .. })
                if t != term && memchr::memmem::find(&data, b"\x1b[6n").is_some() =>
            {
                h.call(Command::TerminalInput { term: t, data: b"\x1b[1;1R".to_vec() });
            }
            Ok(Envelope { event: Event::TerminalOutput { term: t, data }, .. }) if t == term => {
                if memchr::memmem::find(&data, b"\x1b[6n").is_some() {
                    h.call(Command::TerminalInput { term, data: b"\x1b[1;1R".to_vec() });
                }
                seen.extend(data);
                if String::from_utf8_lossy(&seen).contains(needle) {
                    return Some(seen);
                }
            }
            Ok(Envelope { event: Event::TerminalExited { term: t, .. }, .. }) if t == term => {
                panic!("the terminal exited: {}", String::from_utf8_lossy(&seen))
            }
            Ok(env) => h.apply(env.event),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    None
}

fn type_line(h: &Harness, term: TermId, line: &str) {
    h.call(Command::TerminalInput { term, data: format!("{line}\r").into_bytes() });
}

#[test]
fn activity_counts_running_turns() {
    let mut h = Harness::new();
    let thread = h.new_thread();
    assert!(!activity(&h).is_live(now_ms()));
    h.send(thread, "slow");
    h.wait("the turn to start", |h| h.thread(thread).status.is_busy());
    let a = activity(&h);
    assert_eq!(a.working, vec![thread]);
    assert!(a.is_live(now_ms()));
    assert_eq!(a.protocol, PROTOCOL_VERSION);
    h.call(Command::Interrupt { thread });
    h.wait("the turn to stop", |h| !h.thread(thread).status.is_busy());
    let deadline = Instant::now() + Duration::from_secs(2);
    while !activity(&h).working.is_empty() {
        assert!(Instant::now() < deadline, "the turn still counts as working");
        std::thread::sleep(Duration::from_millis(10));
    }
    // In-process there is no host to restart; holds and windows are no-ops.
    assert!(h.engine.call(Command::Host(HostCommand::Restart { when: RestartWhen::Now })).recv().unwrap().is_err());
    assert_eq!(host(&h, HostCommand::AttachUi), Reply::Done);
}

#[test]
fn resources_report_the_computer_and_the_turns_running() {
    let mut h = Harness::new();
    let resources = |h: &Harness| match host(h, HostCommand::Resources) {
        Reply::Host(HostReply::Resources(r)) => r,
        other => panic!("{other:?}"),
    };
    let idle = resources(&h);
    assert!(idle.cpu_count >= 1 && idle.memory_total > 0, "{idle:?}");
    assert_eq!(idle.working, 0);
    let thread = h.new_thread();
    h.send(thread, "slow");
    h.wait("the turn to start", |h| h.thread(thread).status.is_busy());
    assert_eq!(resources(&h).working, 1, "load balancing sees the turn");
    h.call(Command::Interrupt { thread });
}

#[test]
fn a_terminal_reattaches_with_its_scrollback_and_nothing_is_lost_or_doubled() {
    let mut h = Harness::new();
    let thread = h.new_thread();
    let dir = tempfile::tempdir().unwrap();

    // The first screen opens the thread's terminal.
    let (first, scrollback) = attach(&h, thread, dir.path());
    assert!(scrollback.is_empty());
    assert_eq!(first.thread, Some(thread));
    assert!(!first.sleeping);
    let term = first.term;
    host(&h, HostCommand::TerminalReady { term });
    type_line(&h, term, "echo orbit-before");
    output_until(&mut h, term, "orbit-before", Duration::from_secs(20)).expect("first output");

    // The app closes and comes back: the same terminal, with what it showed.
    let (again, scrollback) = attach(&h, thread, dir.path());
    assert_eq!(again.term, term, "the thread's terminal is found again");
    assert!(String::from_utf8_lossy(&scrollback).contains("orbit-before"));
    let listed = match host(&h, HostCommand::Terminals) {
        Reply::Host(HostReply::Terminals(list)) => list,
        other => panic!("{other:?}"),
    };
    assert_eq!(listed.iter().map(|s| (s.term, s.thread)).collect::<Vec<_>>(), vec![(term, Some(thread))]);

    // Output after the reply is held until the screen is ready…
    type_line(&h, term, "echo orbit-after");
    assert!(
        output_until(&mut h, term, "orbit-after", Duration::from_millis(700)).is_none(),
        "output reached clients before the screen said it was ready"
    );
    // …and then sent once, in full.
    host(&h, HostCommand::TerminalReady { term });
    let after = output_until(&mut h, term, "orbit-after", Duration::from_secs(10)).expect("held output");
    // What the screen drew (the scrollback, then what was held and what
    // followed) is exactly what the terminal wrote: nothing lost or doubled.
    // (The replay leaves out the shell's cursor query: nothing may answer it
    // twice.)
    let Reply::TerminalTail { data: written, .. } = h.call(Command::ReadTerminal { term, max_bytes: 0 }) else { panic!() };
    let without_queries = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\x1b[6n", "").into_bytes();
    let written = without_queries(&written);
    let drawn = without_queries(&[scrollback.as_slice(), after.as_slice()].concat());
    assert!(
        written.starts_with(&drawn),
        "drawn {:?}\nwritten {:?}",
        String::from_utf8_lossy(&drawn),
        String::from_utf8_lossy(&written)
    );
    h.call(Command::CloseTerminal { term });
}

#[test]
fn a_sleeping_terminal_keeps_its_scrollback_and_wakes_on_input() {
    let mut h = Harness::new();
    let thread = h.new_thread();
    let dir = tempfile::tempdir().unwrap();
    let (session, _) = attach(&h, thread, dir.path());
    let term = session.term;
    host(&h, HostCommand::TerminalReady { term });
    type_line(&h, term, "echo orbit-asleep");
    output_until(&mut h, term, "orbit-asleep", Duration::from_secs(20)).expect("output");

    host(&h, HostCommand::SleepTerminal { term });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut slept = false;
    // Its shell stops; the exit is not reported as one.
    while Instant::now() < deadline && !(slept && activity(&h).terminals == 0) {
        match h.events.try_recv() {
            Ok(Envelope { event: Event::TerminalSleep { term: t, sleeping: true }, .. }) if t == term => slept = true,
            Ok(Envelope { event: Event::TerminalExited { term: t, .. }, .. }) if t == term => panic!("a sleeping terminal was reported as exited"),
            Ok(env) => h.apply(env.event),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    assert!(slept, "no sleep event");
    let a = activity(&h);
    assert_eq!((a.terminals, a.sleeping_terminals), (0, 1), "no shell runs while it sleeps");

    // A screen restored at startup shows it asleep, with its scrollback.
    let (restored, scrollback) = attach_with(&h, thread, dir.path(), false);
    assert_eq!(restored.term, term);
    assert!(restored.sleeping);
    assert!(String::from_utf8_lossy(&scrollback).contains("orbit-asleep"));
    host(&h, HostCommand::TerminalReady { term });

    // Input wakes it (as focusing or attaching would) and reaches the new shell.
    type_line(&h, term, "echo orbit-awake");
    let woke = output_until(&mut h, term, "orbit-awake", Duration::from_secs(20)).expect("the new shell answers");
    assert!(String::from_utf8_lossy(&woke).contains("Woke from sleep"));
    let (session, scrollback) = attach(&h, thread, dir.path());
    assert_eq!(session.term, term, "it keeps its id");
    assert!(!session.sleeping);
    let text = String::from_utf8_lossy(&scrollback);
    assert!(text.contains("orbit-asleep") && text.contains("orbit-awake"), "scrollback: {text}");

    // Closing a sleeping terminal reports its exit (there is no shell to).
    host(&h, HostCommand::TerminalReady { term });
    host(&h, HostCommand::SleepTerminal { term });
    let deadline = Instant::now() + Duration::from_secs(10);
    while activity(&h).sleeping_terminals == 0 || activity(&h).terminals != 0 {
        assert!(Instant::now() < deadline, "never fell asleep");
        while let Ok(env) = h.events.try_recv() {
            h.apply(env.event);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.call(Command::CloseTerminal { term });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "no exit for the closed sleeping terminal");
        match h.events.try_recv() {
            Ok(Envelope { event: Event::TerminalExited { term: t, .. }, .. }) if t == term => break,
            Ok(env) => h.apply(env.event),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    assert_eq!(activity(&h).sleeping_terminals, 0);
}

fn terminal_reply(reply: Reply) -> (TermSession, Vec<u8>) {
    match reply {
        Reply::Host(HostReply::Terminal { session, scrollback }) => (session, scrollback),
        other => panic!("{other:?}"),
    }
}

fn sessions(h: &Harness) -> Vec<TermSession> {
    match host(h, HostCommand::Terminals) {
        Reply::Host(HostReply::Terminals(list)) => list,
        other => panic!("{other:?}"),
    }
}

/// Waits for the exits of all `terms` to be reported, in any order.
fn exits_of(h: &mut Harness, terms: &[TermId], within: Duration) {
    let mut waiting = terms.to_vec();
    let deadline = Instant::now() + within;
    while !waiting.is_empty() {
        assert!(Instant::now() < deadline, "no exit for {waiting:?}");
        match h.events.try_recv() {
            Ok(Envelope { event: Event::TerminalExited { term, .. }, .. }) if waiting.contains(&term) => {
                waiting.retain(|t| *t != term)
            }
            Ok(env) => h.apply(env.event),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

#[test]
fn a_thread_has_several_terminals_and_each_reattaches_by_id() {
    let mut h = Harness::new();
    let thread = h.new_thread();
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().display().to_string();
    let new = |h: &Harness| {
        terminal_reply(host(h, HostCommand::NewTerminal { thread, cwd: cwd.clone(), cols: 90, rows: 20 }))
    };

    // Two terminals side by side, both the thread's.
    let (left, scrollback) = new(&h);
    assert!(scrollback.is_empty());
    let (right, _) = new(&h);
    assert_ne!(left.term, right.term);
    assert_eq!((left.thread, right.thread), (Some(thread), Some(thread)));
    for term in [left.term, right.term] {
        host(&h, HostCommand::TerminalReady { term });
    }
    type_line(&h, left.term, "echo orbit-left");
    output_until(&mut h, left.term, "orbit-left", Duration::from_secs(20)).expect("left output");
    type_line(&h, right.term, "echo orbit-right");
    output_until(&mut h, right.term, "orbit-right", Duration::from_secs(20)).expect("right output");
    let mut listed: Vec<(TermId, Option<ThreadId>)> = sessions(&h).iter().map(|s| (s.term, s.thread)).collect();
    listed.sort();
    assert_eq!(listed, vec![(left.term, Some(thread)), (right.term, Some(thread))]);

    // The view went away and comes back: each terminal by its id, with its
    // own scrollback only.
    let (again, scrollback) =
        terminal_reply(host(&h, HostCommand::ReattachTerminal { term: left.term, cols: 80, rows: 24, wake: true }));
    assert_eq!(again.term, left.term);
    let text = String::from_utf8_lossy(&scrollback);
    assert!(text.contains("orbit-left") && !text.contains("orbit-right"), "scrollback: {text}");
    host(&h, HostCommand::TerminalReady { term: left.term });

    // A closed terminal can't be re-attached.
    h.call(Command::CloseTerminal { term: right.term });
    exits_of(&mut h, &[right.term], Duration::from_secs(10));
    let closed = h.engine.call(Command::Host(HostCommand::ReattachTerminal { term: right.term, cols: 80, rows: 24, wake: true }));
    assert!(closed.recv().unwrap().is_err());
    assert_eq!(sessions(&h).iter().map(|s| s.term).collect::<Vec<_>>(), vec![left.term]);

    // A thread that no longer exists gets none.
    let gone = h.engine.call(Command::Host(HostCommand::NewTerminal { thread: ThreadId(u64::MAX), cwd, cols: 80, rows: 24 }));
    assert!(gone.recv().unwrap().is_err());
    h.call(Command::CloseTerminal { term: left.term });
}

#[test]
fn deleting_a_thread_closes_its_terminals_awake_or_asleep() {
    let mut h = Harness::new();
    let thread = h.new_thread();
    let other = h.new_thread();
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().display().to_string();
    let open = |h: &Harness, thread| {
        let (session, _) =
            terminal_reply(host(h, HostCommand::NewTerminal { thread, cwd: cwd.clone(), cols: 80, rows: 24 }));
        host(h, HostCommand::TerminalReady { term: session.term });
        session.term
    };
    let awake = open(&h, thread);
    let asleep = open(&h, thread);
    let kept = open(&h, other);
    type_line(&h, asleep, "echo orbit-sleepy");
    output_until(&mut h, asleep, "orbit-sleepy", Duration::from_secs(20)).expect("output");
    host(&h, HostCommand::SleepTerminal { term: asleep });
    let deadline = Instant::now() + Duration::from_secs(10);
    while activity(&h).sleeping_terminals == 0 {
        assert!(Instant::now() < deadline, "never fell asleep");
        while let Ok(env) = h.events.try_recv() {
            h.apply(env.event);
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    h.call(Command::DeleteThread { id: thread });
    exits_of(&mut h, &[asleep, awake], Duration::from_secs(10));
    // Another thread's terminal keeps running.
    assert_eq!(sessions(&h).iter().map(|s| s.term).collect::<Vec<_>>(), vec![kept]);
    h.call(Command::CloseTerminal { term: kept });
}

#[test]
fn terminals_come_back_after_a_restart_with_their_scrollback() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (thread, term);
    {
        let mut h = Harness::open(data.path().to_owned());
        thread = h.new_thread();
        let (session, _) = attach(&h, thread, work.path());
        term = session.term;
        assert!(!session.restored);
        host(&h, HostCommand::TerminalReady { term });
        type_line(&h, term, "echo orbit-saved-across-restarts");
        output_until(&mut h, term, "orbit-saved-across-restarts", Duration::from_secs(20)).expect("output");
        h.engine.shutdown();
    }
    let saved = data.path().join("terminals");
    assert!(saved.join(format!("{term}.out")).exists(), "saved at shutdown");

    let mut h = Harness::open(data.path().to_owned());
    let (session, scrollback) = attach_with(&h, thread, work.path(), false);
    assert_eq!(session.term, term, "the same terminal, by id");
    assert!(session.sleeping && session.restored);
    assert_eq!(session.cwd, work.path().display().to_string());
    assert!(String::from_utf8_lossy(&scrollback).contains("orbit-saved-across-restarts"));
    // Focus starts a fresh shell below the saved output.
    host(&h, HostCommand::TerminalReady { term });
    host(&h, HostCommand::WakeTerminal { term });
    output_until(&mut h, term, "Restored after Orbit restarted", Duration::from_secs(20)).expect("the restored marker");
    type_line(&h, term, "echo orbit-new-shell");
    output_until(&mut h, term, "orbit-new-shell", Duration::from_secs(20)).expect("the new shell answers");

    // Closed for good, it is not saved any more.
    h.call(Command::CloseTerminal { term });
    exits_of(&mut h, &[term], Duration::from_secs(20));
    assert!(!saved.join(format!("{term}.out")).exists() && !saved.join(format!("{term}.json")).exists());
}

#[test]
fn saved_scrollback_keeps_the_last_lines_and_the_screen_mode() {
    use crate::engine::host::{SAVE_LINES, saved_tail};
    let mut replay = b"\x1b[?1049h".to_vec();
    for i in 0..SAVE_LINES + 50 {
        replay.extend_from_slice(format!("line {i}\r\n").as_bytes());
    }
    let tail = saved_tail(&replay);
    let text = String::from_utf8_lossy(&tail);
    assert!(text.starts_with("\x1b[?1049h"), "still on the alternate screen");
    assert!(!text.contains("line 49\r\n") && text.contains("line 51\r\n"));
    assert_eq!(text.matches("\r\n").count(), SAVE_LINES);
    assert_eq!(saved_tail(b"short\r\n"), b"short\r\n");
}

#[test]
fn the_shell_override_is_saved_checked_and_used() {
    let mut h = Harness::new();
    let Reply::Host(HostReply::TerminalShell { shell, .. }) = host(&h, HostCommand::TerminalShell(None)) else { panic!() };
    assert_eq!(shell, "", "the user's default at first");
    let err = h.engine.call(Command::Host(HostCommand::TerminalShell(Some("orbit-no-such-shell".into())))).recv().unwrap();
    assert!(err.unwrap_err().contains("orbit-no-such-shell"));

    let (program, probe, expect) = if cfg!(windows) {
        ("cmd.exe", "echo orbit-%ComSpec%", "orbit-")
    } else {
        ("/bin/sh", "echo \"$0\"-orbit", "sh-orbit")
    };
    let Reply::Host(HostReply::TerminalShell { shell, .. }) = host(&h, HostCommand::TerminalShell(Some(format!(" {program} ")))) else {
        panic!()
    };
    assert_eq!(shell, program);
    let thread = h.new_thread();
    let dir = tempfile::tempdir().unwrap();
    let (session, _) = attach(&h, thread, dir.path());
    host(&h, HostCommand::TerminalReady { term: session.term });
    type_line(&h, session.term, probe);
    output_until(&mut h, session.term, expect, Duration::from_secs(20)).expect("the override runs");
    // The tab's label follows the foreground program.
    let deadline = Instant::now() + Duration::from_secs(10);
    let name = loop {
        assert!(Instant::now() < deadline, "no process name reported");
        match h.events.try_recv() {
            Ok(Envelope { event: Event::TerminalProcess { term, name }, .. }) if term == session.term => break name,
            Ok(env) => h.apply(env.event),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert!(!name.is_empty());
    let listed = sessions(&h).into_iter().find(|s| s.term == session.term).unwrap();
    assert_eq!(listed.process, name);
    let Reply::Host(HostReply::TerminalShell { shell, .. }) = host(&h, HostCommand::TerminalShell(Some(String::new()))) else { panic!() };
    assert_eq!(shell, "", "back to the default");
}

/// Listens on a free loopback port, prints `PORT <n>` and waits a minute.
#[cfg(unix)]
const LISTEN: &str = "python3 -c \"import socket,time;s=socket.socket();s.bind(('127.0.0.1',0));s.listen();print('PORT',s.getsockname()[1],flush=True);time.sleep(60)\"";

#[cfg(unix)]
fn servers(h: &Harness) -> Vec<LocalServer> {
    match host(h, HostCommand::Servers) {
        Reply::Host(HostReply::Servers(servers)) => servers,
        other => panic!("{other:?}"),
    }
}

/// The port a `PORT <n>` line names.
#[cfg(unix)]
fn printed_port(text: &str) -> Option<u16> {
    let at = text.find("PORT ")?;
    text[at + 5..].split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// The port a server printed to `file`, once it has (20 s at most).
#[cfg(unix)]
fn wait_for_port(h: &mut Harness, file: &std::path::Path) -> u16 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        if let Some(port) = printed_port(&text) {
            return port;
        }
        assert!(Instant::now() < deadline, "no server started: {text:?}");
        while let Ok(env) = h.events.try_recv() {
            if let Event::TerminalOutput { term, data } = &env.event
                && memchr::memmem::find(data, b"\x1b[6n").is_some()
            {
                h.call(Command::TerminalInput { term: *term, data: b"\x1b[1;1R".to_vec() });
            }
            h.apply(env.event);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(unix)]
#[test]
fn a_dev_server_started_in_a_thread_terminal_is_its_own_and_can_be_stopped() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: no python3 to run a server");
        return;
    }
    let mut h = Harness::new();
    let thread = h.new_thread();
    let dir = tempfile::tempdir().unwrap();
    let (session, _) = attach(&h, thread, dir.path());
    host(&h, HostCommand::TerminalReady { term: session.term });
    let printed = dir.path().join("port.txt");
    type_line(&h, session.term, &format!("{LISTEN} > '{}' 2>&1", printed.display()));
    let port = wait_for_port(&mut h, &printed);

    let server = servers(&h).into_iter().find(|s| s.port == port).expect("the server is listed");
    assert_eq!((server.thread, server.orbit), (Some(thread), true), "{server:?}");
    assert!(server.process.starts_with("python") || server.process.starts_with("Python"), "{server:?}");

    // A server Orbit didn't start (here: its parent exits at once, so it
    // belongs to no one) is listed but never stopped.
    let out = dir.path().join("orphan.txt");
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{LISTEN} > '{}' 2>&1 &", out.display()))
        .status()
        .unwrap();
    let orphan_port = wait_for_port(&mut h, &out);
    let orphan = servers(&h).into_iter().find(|s| s.port == orphan_port).expect("the orphan is listed");
    assert_eq!((orphan.thread, orphan.orbit), (None, false), "{orphan:?}");
    let refused = h.engine.call(Command::Host(HostCommand::StopServer { port: orphan_port, pid: orphan.pid }));
    assert!(refused.recv().unwrap().unwrap_err().contains("wasn’t started by Orbit"));
    let _ = std::process::Command::new("kill").arg(orphan.pid.to_string()).status();

    // The thread's own server stops; a wrong pid is refused.
    let wrong = h.engine.call(Command::Host(HostCommand::StopServer { port, pid: server.pid + 100_000 }));
    assert!(wrong.recv().unwrap().is_err());
    assert_eq!(host(&h, HostCommand::StopServer { port, pid: server.pid }), Reply::Done);
    let deadline = Instant::now() + Duration::from_secs(10);
    while servers(&h).iter().any(|s| s.port == port) {
        assert!(Instant::now() < deadline, "the server is still listening");
        std::thread::sleep(Duration::from_millis(50));
    }
    h.call(Command::CloseTerminal { term: session.term });
}

#[test]
fn the_process_tree_lists_descendants_and_signals_only_them() {
    let h = Harness::new();
    let program = if cfg!(windows) { "ping" } else { "sleep" };
    let args: &[&str] = if cfg!(windows) { &["-n", "60", "127.0.0.1"] } else { &["60"] };
    let mut child = std::process::Command::new(program).args(args).spawn().unwrap();
    let pid = child.id();
    let report = match host(&h, HostCommand::Processes) {
        Reply::Host(HostReply::Processes(report)) => report,
        other => panic!("{other:?}"),
    };
    assert_eq!(report.processes[0].pid, std::process::id(), "the engine comes first");
    assert_eq!(report.processes[0].parent, None);
    let listed = report.processes.iter().find(|p| p.pid == pid).expect("the child is listed");
    assert_eq!(listed.parent, Some(std::process::id()));
    assert!(listed.name.contains(program), "{listed:?}");
    assert_eq!(report.history.len(), 1);
    // Never the engine, nor a process outside its tree.
    let engine = h.engine.call(Command::Host(HostCommand::Signal { pid: std::process::id(), signal: ProcessSignal::Kill })).recv().unwrap();
    assert!(engine.unwrap_err().contains("engine"));
    let outside = h.engine.call(Command::Host(HostCommand::Signal { pid: 1, signal: ProcessSignal::Kill })).recv().unwrap();
    assert!(outside.is_err());
    assert_eq!(host(&h, HostCommand::Signal { pid, signal: ProcessSignal::Kill }), Reply::Done);
    let status = child.wait().unwrap();
    assert!(!status.success(), "the child was killed");
}

#[test]
fn an_observer_watches_a_terminal_without_resizing_or_waking_it() {
    let mut h = Harness::new();
    let thread = h.new_thread();
    let dir = tempfile::tempdir().unwrap();
    let (session, _) = attach(&h, thread, dir.path());
    let term = session.term;
    assert_eq!((session.cols, session.rows), (100, 30));
    host(&h, HostCommand::TerminalReady { term });
    type_line(&h, term, "echo orbit-watched");
    output_until(&mut h, term, "orbit-watched", Duration::from_secs(20)).expect("output");

    // The observer gets the scrollback, and the owner's size stays.
    let (watched, scrollback) = terminal_reply(host(&h, HostCommand::ObserveTerminal { term }));
    assert_eq!(watched.term, term);
    assert_eq!((watched.cols, watched.rows), (100, 30), "watching keeps the owner's size");
    assert!(String::from_utf8_lossy(&scrollback).contains("orbit-watched"));
    host(&h, HostCommand::TerminalReady { term });
    let listed = sessions(&h);
    assert_eq!((listed[0].cols, listed[0].rows), (100, 30));

    // A sleeping terminal stays asleep while it is watched.
    host(&h, HostCommand::SleepTerminal { term });
    let deadline = Instant::now() + Duration::from_secs(10);
    while activity(&h).sleeping_terminals == 0 || activity(&h).terminals != 0 {
        assert!(Instant::now() < deadline, "never fell asleep");
        while let Ok(env) = h.events.try_recv() {
            h.apply(env.event);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (asleep, _) = terminal_reply(host(&h, HostCommand::ObserveTerminal { term }));
    assert!(asleep.sleeping, "watching never wakes it");
    host(&h, HostCommand::TerminalReady { term });
    assert_eq!(activity(&h).sleeping_terminals, 1);

    // A closed one can't be watched.
    h.call(Command::CloseTerminal { term });
    exits_of(&mut h, &[term], Duration::from_secs(5));
    assert!(h.engine.call(Command::Host(HostCommand::ObserveTerminal { term })).recv().unwrap().is_err());
}
