//! The host's agent preferences (`engine/agent_prefs.rs`): kept across
//! restarts with secrets out of the record, fallback models for new
//! threads, agents switched off per project, MCP servers and skills in
//! sessions, and background activity paused for power.

use std::sync::{Arc, Mutex};

use crossfire::mpsc;
use orbit_proto::*;

use super::{Harness, scripted_launcher};
use crate::engine::Orchestrator;
use crate::provider::SessionSpec;
use crate::store::Store;

fn prefs_of(reply: Reply) -> AgentPrefsState {
    match reply {
        Reply::AgentPrefs(state) => *state,
        other => panic!("{other:?}"),
    }
}

fn header(name: &str, value: &str, secret: bool) -> McpVar {
    McpVar { name: name.into(), value: value.into(), secret, stored: false }
}

fn linear() -> McpServerConfig {
    McpServerConfig {
        name: "linear".into(),
        enabled: true,
        transport: McpTransport::Http {
            url: "https://mcp.linear.app/mcp".into(),
            headers: vec![header("Authorization", "Bearer s3cret", true), header("X-Team", "core", false)],
        },
    }
}

fn add_project(h: &Harness, dir: &std::path::Path) -> ProjectId {
    let Reply::Project(id) = h.call(Command::AddProject { path: dir.display().to_string() }) else { panic!() };
    id
}

#[test]
fn preferences_survive_a_restart_and_secret_values_never_travel() {
    let dir = tempfile::tempdir().unwrap();
    let specs = Arc::new(Mutex::new(Vec::<SessionSpec>::new()));
    let h = Harness::open_with(dir.path().to_owned(), scripted_launcher(|p| format!("echo: {p}"), specs.clone()));
    let prefs = AgentPrefs {
        mcp_servers: vec![linear()],
        disabled_skills: vec!["/deploy".into()],
        host_icon: Some(HostIcon::MacMini),
        ..Default::default()
    };
    let state = prefs_of(h.call(Command::AgentPrefs(AgentPrefsCommand::Set(Box::new(prefs)))));
    let vars = state.prefs.mcp_servers[0].transport.vars().to_vec();
    assert_eq!(vars[0], McpVar { name: "Authorization".into(), value: String::new(), secret: true, stored: true }, "the value moved to the keychain");
    assert_eq!(vars[1].value, "core");
    assert_eq!(state.prefs.disabled_skills, ["deploy"]);

    // Saving again without the value keeps the stored one.
    let again = prefs_of(h.call(Command::AgentPrefs(AgentPrefsCommand::Set(Box::new(state.prefs.clone())))));
    assert!(again.prefs.mcp_servers[0].transport.vars()[0].stored);

    // A session gets the server with the secret read back, and the skills.
    let thread = h.new_thread();
    h.send(thread, "hello");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while specs.lock().unwrap().is_empty() {
        assert!(std::time::Instant::now() < deadline, "no session started");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let spec = specs.lock().unwrap()[0].clone();
    let server = spec.mcp.iter().find(|s| s.name == "linear").expect("the host's server is in the session");
    assert_eq!(server.url.as_deref(), Some("https://mcp.linear.app/mcp"));
    assert!(server.headers.contains(&("Authorization".into(), "Bearer s3cret".into())));
    assert!(server.config_file.is_some(), "Claude Code reads its servers from a file");
    assert_eq!(spec.disabled_skills, ["deploy"]);
    h.engine.shutdown();
    drop(h);

    let h = Harness::open(dir.path().to_owned());
    let sub = h.engine.subscribe(0, 0).recv().unwrap();
    let snapshot = sub.snapshot.unwrap();
    assert_eq!(snapshot.agent_prefs.prefs, again.prefs);
    assert_eq!(snapshot.agent_prefs.prefs.host_icon, Some(HostIcon::MacMini));
}

#[test]
fn a_new_thread_takes_the_fallback_when_its_agent_is_switched_off_for_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let h = Harness::open(dir.path().to_owned());
    let project = add_project(&h, folder.path());
    // Created before Claude Code was switched off for the project.
    let Reply::Thread(old) = h.call(Command::CreateThread { project: Some(project), config: ThreadConfig::default(), worktree: false }) else {
        panic!()
    };

    let codex = ThreadConfig { provider: ProviderKind::Codex, model: "gpt-5.5".into(), ..Default::default() };
    let mut prefs = AgentPrefs { fallback_model: Some(codex.clone()), ..Default::default() };
    prefs.project_mut(project).disabled_providers = vec!["claude".into()];
    h.call(Command::AgentPrefs(AgentPrefsCommand::Set(Box::new(prefs))));

    let plan = ThreadConfig { mode: Mode::Plan, ..Default::default() };
    let Reply::Thread(id) = h.call(Command::CreateThread { project: Some(project), config: plan.clone(), worktree: false }) else { panic!() };
    let mut h = h;
    h.wait("the new thread", |h| h.threads.contains_key(&id));
    let config = h.thread(id).config;
    assert_eq!((config.provider, config.model.as_str(), config.mode), (ProviderKind::Codex, "gpt-5.5", Mode::Plan));

    // Outside the project Claude Code is still on.
    let Reply::Thread(free) = h.call(Command::CreateThread { project: None, config: plan, worktree: false }) else { panic!() };
    h.wait("the free thread", |h| h.threads.contains_key(&free));
    assert_eq!(h.thread(free).config.provider, ProviderKind::Claude);

    // The old thread starts no new turn on it.
    let refused = h.engine.call(Command::Send { thread: old, text: "go".into(), attachments: vec![], steer: false }).recv().unwrap();
    let error = refused.expect_err("a turn on an agent switched off for the project");
    assert!(error.contains("switched off for this project"), "{error}");
}

fn rig(dir: &std::path::Path) -> Orchestrator {
    let store = Store::open(dir).unwrap();
    let (agent_tx, _agent_rx) = mpsc::unbounded_async();
    let (internal_tx, _internal_rx) = mpsc::unbounded_async();
    let (term_tx, _term_rx) = mpsc::bounded_blocking_async(crate::terminal::OUTPUT_CAPACITY);
    let (exit_tx, _exit_rx) = mpsc::unbounded_async();
    let specs = Arc::new(Mutex::new(Vec::new()));
    let mut o = Orchestrator::new(store, agent_tx, internal_tx, scripted_launcher(|p| format!("echo: {p}"), specs), term_tx, exit_tx);
    o.recover();
    o
}

#[test]
fn background_activity_pauses_on_battery_and_for_a_client_in_low_power() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = rig(dir.path());
    let (events, _) = o.bus.subscribe(None);
    o.agent_prefs.power_reader = Some(|| PowerState { on_battery: true, ..Default::default() });
    o.agent_power_tick();
    assert!(!o.background_paused(), "nothing is set to pause on battery");

    let prefs = AgentPrefs { power: PowerPrefs { pause_on_battery: true, ..Default::default() }, ..Default::default() };
    o.handle_command(Command::AgentPrefs(AgentPrefsCommand::Set(Box::new(prefs)))).unwrap();
    o.agent_power_tick();
    assert!(o.background_paused());
    let mut paused = None;
    while let Ok(env) = events.try_recv() {
        if let Event::AgentPrefs(state) = env.event {
            paused = state.paused;
        }
    }
    assert_eq!(paused, Some(PauseReason::OnBattery), "clients are told why");

    // Back on mains: read at the next interval, not before.
    o.agent_prefs.power_reader = Some(PowerState::default);
    o.agent_power_tick();
    assert!(o.background_paused(), "read again only when the interval is up");
    o.agent_prefs.next_power_read_now();
    o.agent_power_tick();
    assert!(!o.background_paused());

    let prefs = AgentPrefs { power: PowerPrefs { pause_when_client_low_power: true, ..Default::default() }, ..Default::default() };
    o.handle_command(Command::AgentPrefs(AgentPrefsCommand::Set(Box::new(prefs)))).unwrap();
    let Reply::AgentPrefs(state) = o.handle_command(Command::AgentPrefs(AgentPrefsCommand::ClientLowPower { low: true })).unwrap() else {
        panic!()
    };
    assert_eq!(state.paused, Some(PauseReason::ClientLowPower));
    o.handle_command(Command::AgentPrefs(AgentPrefsCommand::ClientLowPower { low: false })).unwrap();
    assert!(!o.background_paused());
}

#[test]
fn an_idle_claude_thread_is_compacted_before_its_cache_expires_once() {
    let dir = tempfile::tempdir().unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut o = rig(dir.path());
        let Reply::Thread(thread) =
            o.handle_command(Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false }).unwrap()
        else {
            panic!()
        };
        let now = now_ms();
        // Off by default (Claude Code asks itself when you return).
        o.agent_turn_ended(thread, 0, true, 300_000, now - 2 * 3_600_000);
        assert!(o.agent_prefs.idle_compactions.is_empty());

        let prefs = AgentPrefs { idle_compaction: IdleCompaction::BeforeCacheExpires, ..Default::default() };
        o.handle_command(Command::AgentPrefs(AgentPrefsCommand::Set(Box::new(prefs)))).unwrap();
        o.agent_turn_ended(thread, 0, true, 100_000, now);
        assert!(o.agent_prefs.idle_compactions.is_empty(), "a short context is cheap to read again");
        o.agent_turn_ended(thread, 0, true, 300_000, now - 2 * 3_600_000);
        assert!(o.agent_prefs.idle_compactions.contains_key(&thread));
        o.agent_idle_compaction_tick(now);
        assert!(o.agent_prefs.idle_compactions.is_empty());
        let sent = o.store.load_timeline(thread).unwrap().items().iter().any(|i| matches!(&i.body, ItemBody::User(m) if m.text == "/compact"));
        assert!(sent, "the compaction is a visible turn");
        // Its own end schedules nothing: one idle spell compacts once.
        o.agent_turn_ended(thread, 1, true, 300_000, now - 2 * 3_600_000);
        assert!(o.agent_prefs.idle_compactions.is_empty());
    });
}
