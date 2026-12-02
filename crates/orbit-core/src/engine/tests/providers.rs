//! The ACP registry, custom models, secret variables and update checks
//! (`engine/providers.rs`), against a fake network and a fake computer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossfire::{AsyncRx, mpsc};
use orbit_proto::*;

use super::scripted_launcher;
use crate::engine::bus::EventRx;
use crate::engine::providers::{Fetched, Fetcher};
use crate::engine::{Internal, Orchestrator, Outcome};
use crate::provider::registry::{self, Host};
use crate::provider::{AgentEvent, SessionSpec};
use crate::store::Store;

const INDEX: &str = include_str!("../../../tests/fixtures/acp-registry/registry.json");
const NPM_CLAUDE: &str = include_str!("../../../tests/fixtures/npm/claude-code-latest.json");

/// Answers by address; an address without an answer is unreachable.
#[derive(Clone, Default)]
struct Net {
    answers: Arc<Mutex<HashMap<String, (u16, String)>>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl Net {
    fn answer(&self, url: &str, status: u16, body: &str) {
        self.answers.lock().unwrap().insert(url.to_owned(), (status, body.to_owned()));
    }

    fn offline(&self) {
        self.answers.lock().unwrap().clear();
    }

    fn calls(&self, url: &str) -> usize {
        self.calls.lock().unwrap().iter().filter(|c| *c == url).count()
    }

    fn fetcher(&self) -> Fetcher {
        let net = self.clone();
        Arc::new(move |url: String| {
            let net = net.clone();
            Box::pin(async move {
                net.calls.lock().unwrap().push(url.clone());
                match net.answers.lock().unwrap().get(&url) {
                    Some((status, body)) => Ok(Fetched { status: *status, body: body.clone().into_bytes() }),
                    None => Err("Couldn’t reach the network: offline".to_owned()),
                }
            })
        })
    }
}

struct Rig {
    o: Orchestrator,
    agent_rx: AsyncRx<mpsc::List<(ThreadId, AgentEvent)>>,
    internal_rx: AsyncRx<mpsc::List<Internal>>,
    exit_rx: AsyncRx<mpsc::List<(TermId, Option<i32>)>>,
    term_rx: AsyncRx<mpsc::Array<(TermId, Vec<u8>)>>,
    events: EventRx,
    net: Net,
    specs: Arc<Mutex<Vec<SessionSpec>>>,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
        Self::with_net(dir, Net::default())
    }

    fn with_net(dir: &std::path::Path, net: Net) -> Self {
        let store = Store::open(dir).unwrap();
        let (agent_tx, agent_rx) = mpsc::unbounded_async();
        let (internal_tx, internal_rx) = mpsc::unbounded_async();
        let (term_tx, term_rx) = mpsc::bounded_blocking_async(crate::terminal::OUTPUT_CAPACITY);
        let (exit_tx, exit_rx) = mpsc::unbounded_async();
        let specs = Arc::new(Mutex::new(Vec::new()));
        let mut o = Orchestrator::new(store, agent_tx, internal_tx, scripted_launcher(|p| format!("echo: {p}"), specs.clone()), term_tx, exit_tx);
        o.recover();
        o.providers_extra.fetch = net.fetcher();
        // This computer has Node.js (npx) and nothing else.
        o.providers_extra.host = Arc::new(|| Host {
            target: Some("linux-x86_64".into()),
            npx: true,
            uvx: false,
            installed: Arc::new(|name: &str| name == "npx"),
        });
        let (events, _) = o.bus.subscribe(None);
        Self { o, agent_rx, internal_rx, exit_rx, term_rx, events, net, specs }
    }

    async fn pump(&mut self) {
        for _ in 0..20 {
            tokio::task::yield_now().await;
            while let Ok((thread, event)) = self.agent_rx.try_recv() {
                self.o.handle_agent(thread, event);
            }
            while let Ok(msg) = self.internal_rx.try_recv() {
                self.o.handle_internal(msg);
            }
            while let Ok((term, data)) = self.term_rx.try_recv() {
                self.o.terminal_output(term, data);
            }
            while let Ok((term, code)) = self.exit_rx.try_recv() {
                self.o.terminal_exited(term, code);
            }
        }
    }

    async fn until(&mut self, what: &str, limit: Duration, done: impl Fn(&mut Self) -> bool) {
        let deadline = std::time::Instant::now() + limit;
        while !done(self) {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
            self.pump().await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// Runs a command to its reply, applying background work meanwhile.
    async fn run(&mut self, command: ProvidersCommand) -> Result<Reply, String> {
        match self.o.handle(Command::Providers(command)) {
            Outcome::Ready(result) => result,
            Outcome::Deferred(work) => {
                let task = tokio::spawn(work);
                while !task.is_finished() {
                    self.pump().await;
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                task.await.unwrap()
            }
        }
    }

    async fn ok(&mut self, command: ProvidersCommand) -> ProvidersReply {
        match self.run(command).await {
            Ok(Reply::Providers(reply)) => reply,
            other => panic!("{other:?}"),
        }
    }

    async fn state(&mut self) -> ProvidersState {
        match self.ok(ProvidersCommand::State).await {
            ProvidersReply::State(state) => *state,
            other => panic!("{other:?}"),
        }
    }

    async fn registry(&mut self, refresh: bool) -> Result<AcpRegistry, String> {
        match self.run(ProvidersCommand::Registry { refresh }).await? {
            Reply::Providers(ProvidersReply::Registry(r)) => Ok(*r),
            other => panic!("{other:?}"),
        }
    }

    /// Every event published so far.
    fn drain(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(env) = self.events.try_recv() {
            out.push(env.event);
        }
        out
    }

    /// The probe found `instance` installed at `binary`, at `version`.
    fn probed(&mut self, kind: ProviderKind, instance: &str, binary: &str, version: &str) {
        self.o.handle_internal(Internal::Probed(ProviderInfo {
            kind,
            instance: instance.into(),
            installed: true,
            signed_in: Some(true),
            version: Some(version.into()),
            binary: Some(binary.into()),
            models: vec![ModelInfo {
                slug: "default".into(),
                name: "Default".into(),
                description: None,
                context_window: 200_000,
                is_default: true,
                options: Vec::new(),
            }],
            ..Default::default()
        }));
    }

    fn provider(&self, instance: &str) -> ProviderInfo {
        self.o.providers.iter().find(|p| p.instance_id() == instance).cloned().unwrap_or_default()
    }
}

/// The files under `dir` that contain `needle`.
fn files_holding(dir: &std::path::Path, needle: &[u8]) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files_holding(&path, needle));
        } else if std::fs::read(&path).unwrap_or_default().windows(needle.len()).any(|w| w == needle) {
            out.push(path);
        }
    }
    out
}

fn run(test: impl AsyncFnOnce()) {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(test());
}

#[test]
fn the_registry_is_read_kept_and_shown_offline() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        // Never read, and unreachable: nothing to show.
        let err = r.registry(false).await.unwrap_err();
        assert!(err.contains("offline"), "{err}");

        r.net.answer(registry::URL, 200, INDEX);
        let list = r.registry(false).await.unwrap();
        assert!(list.problem.is_none());
        let codex = list.agents.iter().find(|a| a.id == "codex-acp").unwrap();
        assert_eq!(codex.launch.as_ref().unwrap().runner, RegistryRunner::Npx, "npx is here; the program isn't");
        let fast = list.agents.iter().find(|a| a.id == "fast-agent").unwrap();
        assert!(fast.unavailable.as_deref().unwrap().contains("uv"), "{fast:?}");

        // Within the hour the copy is used without asking again.
        r.registry(false).await.unwrap();
        assert_eq!(r.net.calls(registry::URL), 2);

        // Offline: the copy, saying so.
        r.net.offline();
        let list = r.registry(true).await.unwrap();
        assert_eq!(list.agents.len(), 5);
        assert!(list.problem.as_deref().unwrap().contains("as last read"), "{:?}", list.problem);

        // After a restart the copy on disk still works offline.
        drop(r);
        let mut r = Rig::new(dir.path());
        let list = r.registry(true).await.unwrap();
        assert_eq!(list.agents.len(), 5);
        assert!(list.problem.is_some());

        // A broken answer doesn't replace a good copy.
        r.net.answer(registry::URL, 200, "<html>maintenance</html>");
        let list = r.registry(true).await.unwrap();
        assert_eq!(list.agents.len(), 5);
        assert!(list.problem.as_deref().unwrap().contains("unreadable"), "{:?}", list.problem);
    });
}

#[test]
fn a_registry_agent_becomes_an_instance_pinned_to_its_version() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        r.net.answer(registry::URL, 200, INDEX);
        let ProvidersReply::Added { instance } = r.ok(ProvidersCommand::AddFromRegistry { agent: "codex-acp".into() }).await else {
            panic!()
        };
        assert_eq!(instance, "codex-acp");
        let added = r.o.store.settings().agents.instances.iter().find(|i| i.id == instance).cloned().unwrap();
        assert_eq!(added.kind, ProviderKind::Acp);
        assert_eq!(added.name, "Codex CLI");
        assert_eq!(added.binary, "npx");
        assert_eq!(added.args, ["-y", "@zed-industries/codex-acp@0.4.1"]);
        assert_eq!(added.env, [EnvVar::new("CODEX_ACP_LOG", "warn")]);
        let state = r.state().await;
        let origin = state.extras("codex-acp").unwrap().registry.clone().unwrap();
        assert_eq!((origin.agent.as_str(), origin.version.as_str()), ("codex-acp", "0.4.1"));

        // The list says so, and adding it again is refused.
        let list = r.registry(false).await.unwrap();
        assert_eq!(list.agents.iter().find(|a| a.id == "codex-acp").unwrap().added.as_deref(), Some("codex-acp"));
        let err = r.run(ProvidersCommand::AddFromRegistry { agent: "codex-acp".into() }).await.unwrap_err();
        assert!(err.contains("already added"), "{err}");
        // Agents that can't run here are refused with the reason.
        let err = r.run(ProvidersCommand::AddFromRegistry { agent: "goose".into() }).await.unwrap_err();
        assert!(err.contains("Install goose first"), "{err}");
        let err = r.run(ProvidersCommand::AddFromRegistry { agent: "nope".into() }).await.unwrap_err();
        assert!(err.contains("no longer lists"), "{err}");

        // A new release: the update check offers it, and updating moves the
        // instance to it without running anything.
        r.probed(ProviderKind::Acp, "codex-acp", "/usr/bin/npx", "0.4.1");
        let state = r.state().await;
        let update = state.update("codex-acp").unwrap();
        assert_eq!(update.source, UpdateSource::Registry { agent: "codex-acp".into() });
        assert!(!update.available());
        assert!(update.command.is_none());
        let newer = INDEX.replace("0.4.1", "0.5.0");
        r.net.answer(registry::URL, 200, &newer);
        let ProvidersReply::State(state) = r.ok(ProvidersCommand::CheckUpdates { force: true }).await else { panic!() };
        let update = state.update("codex-acp").unwrap();
        assert_eq!((update.installed.as_deref(), update.latest.as_deref()), (Some("0.4.1"), Some("0.5.0")));
        assert!(update.available());
        let ProvidersReply::Repinned { version } = r.ok(ProvidersCommand::Update { instance: "codex-acp".into() }).await else { panic!() };
        assert_eq!(version, "0.5.0");
        let added = r.o.store.settings().agents.instances.iter().find(|i| i.id == "codex-acp").cloned().unwrap();
        assert_eq!(added.args, ["-y", "@zed-industries/codex-acp@0.5.0"]);
        assert!(!r.state().await.update("codex-acp").unwrap().available());
        let err = r.run(ProvidersCommand::Update { instance: "codex-acp".into() }).await.unwrap_err();
        assert!(err.contains("newest"), "{err}");

        // Removing the instance forgets where it came from.
        let mut settings = r.o.store.settings().clone();
        settings.agents.instances.retain(|i| i.id != "codex-acp");
        r.o.handle_command(Command::UpdateSettings { settings: Box::new(settings) }).unwrap();
        assert!(r.state().await.extras("codex-acp").is_none());
        let list = r.registry(false).await.unwrap();
        assert!(list.agents.iter().all(|a| a.added.is_none()));
    });
}

#[test]
fn custom_models_join_the_instances_models_and_survive_new_probes() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        let next = CustomModel { slug: "claude-next".into(), name: "Claude Next".into(), context_window: 1_000_000, options: vec![] };
        let dup = CustomModel { slug: "default".into(), name: "Already listed".into(), context_window: 0, options: vec![] };
        r.ok(ProvidersCommand::SetCustomModels { instance: "claude".into(), models: vec![next.clone(), dup] }).await;
        let slugs = |r: &Rig| r.provider("claude").models.iter().map(|m| m.slug.clone()).collect::<Vec<_>>();
        assert_eq!(slugs(&r), ["default", "claude-next"]);
        let custom = r.provider("claude").models[1].clone();
        assert_eq!((custom.name.as_str(), custom.context_window, custom.is_default), ("Claude Next", 1_000_000, false));
        assert!(
            r.drain().iter().any(|e| matches!(e, Event::Providers(p) if p.iter().any(|p| p.models.iter().any(|m| m.slug == "claude-next")))),
            "clients see the new model in the picker"
        );

        // A new probe keeps them; replacing them swaps them.
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        assert_eq!(slugs(&r), ["default", "claude-next"]);
        // A quota update sets the entry listed now, custom models included:
        // they are still swapped out below.
        let listed = r.provider("claude");
        r.o.set_provider(listed);
        assert_eq!(slugs(&r), ["default", "claude-next"]);
        let other = CustomModel { slug: "claude-other".into(), ..Default::default() };
        r.ok(ProvidersCommand::SetCustomModels { instance: "claude".into(), models: vec![other] }).await;
        assert_eq!(slugs(&r), ["default", "claude-other"]);
        assert_eq!(r.provider("claude").models[1].name, "claude-other", "unnamed models show their id");
        // Other instances are untouched; unknown instances are refused.
        assert!(r.provider("codex").models.iter().all(|m| !m.slug.starts_with("claude-")));
        assert!(r.run(ProvidersCommand::SetCustomModels { instance: "ghost".into(), models: vec![] }).await.is_err());

        // A thread can pick one: the agent is told that model.
        let id = match r.o.handle_command(Command::CreateThread {
            project: None,
            config: ThreadConfig { model: "claude-other".into(), ..Default::default() },
            worktree: false,
        }) {
            Ok(Reply::Thread(id)) => id,
            other => panic!("{other:?}"),
        };
        r.o.handle_command(Command::Send { thread: id, text: "hi".into(), attachments: vec![], steer: false }).unwrap();
        r.until("the session", Duration::from_secs(5), |r| !r.specs.lock().unwrap().is_empty()).await;
        assert_eq!(r.specs.lock().unwrap()[0].config.model, "claude-other");
        assert_eq!(r.specs.lock().unwrap()[0].models.iter().map(|m| m.slug.as_str()).collect::<Vec<_>>(), ["claude-other"]);

        // They are kept across restarts.
        drop(r);
        let mut r = Rig::new(dir.path());
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        assert_eq!(slugs(&r), ["default", "claude-other"]);
    });
}

#[test]
fn secrets_reach_the_agent_and_nothing_else() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let ProvidersReply::State(state) = r
            .ok(ProvidersCommand::SetSecret { instance: "claude".into(), name: "ANTHROPIC_API_KEY".into(), value: Some("sk-test-123".into()) })
            .await
        else {
            panic!()
        };
        assert_eq!(state.extras("claude").unwrap().secrets, ["ANTHROPIC_API_KEY"]);
        assert_eq!(state.secret_storage, SecretStorage::File, "tests never use the keychain");
        let events = format!("{:?}", r.drain());
        assert!(events.contains("ANTHROPIC_API_KEY") && !events.contains("sk-test-123"), "{events}");
        // Only the private secrets file (no keychain in tests) holds it.
        assert_eq!(files_holding(dir.path(), b"sk-test-123"), [dir.path().join("provider-secrets/claude/secrets.json")]);

        // Bad names and unknown instances are refused.
        assert!(r.run(ProvidersCommand::SetSecret { instance: "claude".into(), name: "1BAD".into(), value: Some("x".into()) }).await.is_err());
        assert!(r.run(ProvidersCommand::SetSecret { instance: "ghost".into(), name: "OK".into(), value: Some("x".into()) }).await.is_err());
        assert!(r.run(ProvidersCommand::SetSecret { instance: "claude".into(), name: "OK".into(), value: Some(String::new()) }).await.is_err());

        // The session gets it, after the settings' own variables.
        let mut settings = r.o.store.settings().clone();
        settings.provider_mut(ProviderKind::Claude).env.push(EnvVar::new("HTTPS_PROXY", "http://proxy"));
        r.o.handle_command(Command::UpdateSettings { settings: Box::new(settings) }).unwrap();
        let send = |r: &mut Rig| {
            let id = match r.o.handle_command(Command::CreateThread { project: None, config: ThreadConfig::default(), worktree: false }) {
                Ok(Reply::Thread(id)) => id,
                other => panic!("{other:?}"),
            };
            r.o.handle_command(Command::Send { thread: id, text: "hi".into(), attachments: vec![], steer: false }).unwrap();
            id
        };
        let first = send(&mut r);
        r.until("the session", Duration::from_secs(5), |r| r.specs.lock().unwrap().iter().any(|s| s.thread == first)).await;
        let env = r.specs.lock().unwrap().iter().find(|s| s.thread == first).unwrap().env.clone();
        let at = |name: &str| env.iter().position(|(k, _)| k == name);
        assert!(env.contains(&("ANTHROPIC_API_KEY".into(), "sk-test-123".into())), "{env:?}");
        assert!(at("HTTPS_PROXY") < at("ANTHROPIC_API_KEY"));
        // Not for other instances.
        assert!(r.o.launch_of(&ProviderInstance::builtin(ProviderKind::Codex)).env.iter().all(|(k, _)| k != "ANTHROPIC_API_KEY"));

        // After a restart it is read back from storage.
        drop(r);
        let mut r = Rig::new(dir.path());
        assert!(r.o.launch_of(&ProviderInstance::builtin(ProviderKind::Claude)).env.contains(&("ANTHROPIC_API_KEY".into(), "sk-test-123".into())));

        // Removed, it is gone from the next session.
        r.ok(ProvidersCommand::SetSecret { instance: "claude".into(), name: "ANTHROPIC_API_KEY".into(), value: None }).await;
        assert!(r.o.launch_of(&ProviderInstance::builtin(ProviderKind::Claude)).env.iter().all(|(k, _)| k != "ANTHROPIC_API_KEY"));
        assert!(r.state().await.extras("claude").is_none());
        let stored = std::fs::read_to_string(dir.path().join("provider-secrets/claude/secrets.json")).unwrap_or_default();
        assert!(!stored.contains("sk-test-123"), "{stored}");
    });
}

#[test]
fn a_removed_instance_takes_its_secrets_with_it() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let mut settings = r.o.store.settings().clone();
        settings.agents.instances.push(ProviderInstance { id: "claude-work".into(), kind: ProviderKind::Claude, enabled: true, ..Default::default() });
        r.o.handle_command(Command::UpdateSettings { settings: Box::new(settings) }).unwrap();
        r.ok(ProvidersCommand::SetSecret { instance: "claude-work".into(), name: "TOKEN".into(), value: Some("work-secret".into()) }).await;
        let mut settings = r.o.store.settings().clone();
        settings.agents.instances.clear();
        r.o.handle_command(Command::UpdateSettings { settings: Box::new(settings) }).unwrap();
        assert!(r.state().await.extras("claude-work").is_none());
        let file = dir.path().join("provider-secrets/claude-work/secrets.json");
        r.until("the secret to go", Duration::from_secs(5), |_| {
            !std::fs::read_to_string(&file).unwrap_or_default().contains("work-secret")
        })
        .await;
    });
}

/// `path` made absolute on this platform: the engine only trusts an
/// absolute probed binary, and `/home/…` is not one on Windows.
fn abs(path: &str) -> String {
    if cfg!(windows) { format!("C:{path}") } else { path.to_owned() }
}

#[test]
fn update_checks_read_npm_back_off_and_keep_the_last_answer_offline() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let npm = crate::provider::updates::npm_latest_url("@anthropic-ai/claude-code");
        let codex_npm = crate::provider::updates::npm_latest_url("@openai/codex");
        // Nothing installed: nothing to check, no network.
        let ProvidersReply::State(state) = r.ok(ProvidersCommand::CheckUpdates { force: true }).await else { panic!() };
        assert!(state.updates.is_empty());
        assert!(r.net.calls.lock().unwrap().is_empty());

        r.probed(ProviderKind::Claude, "claude", &abs("/home/u/.local/bin/claude"), "2.1.3");
        r.probed(ProviderKind::Codex, "codex", &abs("/opt/homebrew/bin/codex"), "0.47.0");
        r.net.answer(&npm, 200, NPM_CLAUDE);
        r.net.answer(&codex_npm, 200, r#"{"name":"@openai/codex","version":"0.47.0"}"#);
        let ProvidersReply::State(state) = r.ok(ProvidersCommand::CheckUpdates { force: false }).await else { panic!() };
        let claude = state.update("claude").unwrap();
        assert_eq!((claude.installed.as_deref(), claude.latest.as_deref()), (Some("2.1.3"), Some("2.1.40")));
        assert!(claude.available());
        assert_eq!(claude.command, Some(format!("{} update", abs("/home/u/.local/bin/claude"))));
        assert!(claude.checked_ms > 0 && claude.problem.is_none());
        let codex = state.update("codex").unwrap();
        assert!(!codex.available());
        assert_eq!(codex.command.as_deref(), Some("brew upgrade codex"));
        assert!(r.drain().iter().any(|e| matches!(e, Event::ProvidersState(s) if s.update("claude").is_some_and(|u| u.available()))));

        // Checked recently: not asked again unless forced.
        r.ok(ProvidersCommand::CheckUpdates { force: false }).await;
        assert_eq!(r.net.calls(&npm), 1);

        // Offline: the last answer stays, with the reason, and the next
        // automatic check waits.
        r.net.offline();
        r.ok(ProvidersCommand::CheckUpdates { force: true }).await;
        let claude = r.state().await.update("claude").cloned().unwrap();
        assert_eq!(claude.latest.as_deref(), Some("2.1.40"));
        assert!(claude.problem.as_deref().unwrap().contains("offline"), "{:?}", claude.problem);
        r.ok(ProvidersCommand::CheckUpdates { force: false }).await;
        assert_eq!(r.net.calls(&npm), 2, "a failed check backs off");

        // What was read is kept across restarts.
        drop(r);
        let mut r = Rig::new(dir.path());
        r.probed(ProviderKind::Claude, "claude", &abs("/home/u/.local/bin/claude"), "2.1.3");
        let claude = r.state().await.update("claude").cloned().unwrap();
        assert_eq!(claude.latest.as_deref(), Some("2.1.40"));
        r.ok(ProvidersCommand::CheckUpdates { force: false }).await;
        assert_eq!(r.net.calls(&npm), 0, "still backing off after a restart");

        // npm's errors are reported as such.
        r.net.answer(&npm, 404, "{}");
        r.ok(ProvidersCommand::CheckUpdates { force: true }).await;
        assert!(r.state().await.update("claude").unwrap().problem.as_deref().unwrap().contains("doesn’t know"));
    });
}

#[cfg(unix)]
#[test]
fn update_now_runs_the_agents_own_updater_in_a_terminal() {
    use std::os::unix::fs::PermissionsExt as _;
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        // A stand-in for `claude` whose `update` prints and exits.
        let bin = dir.path().join("claude");
        std::fs::write(&bin, "#!/bin/sh\necho \"updating with $1\"\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut r = Rig::new(dir.path());
        r.probed(ProviderKind::Claude, "claude", &bin.display().to_string(), "2.1.3");
        let ProvidersReply::Updating { term, command } = r.ok(ProvidersCommand::Update { instance: "claude".into() }).await else {
            panic!()
        };
        assert_eq!(command, format!("{} update", bin.display()));
        assert_eq!(r.state().await.update("claude").unwrap().running, Some(term));
        let err = r.run(ProvidersCommand::Update { instance: "claude".into() }).await.unwrap_err();
        assert!(err.contains("already updating"), "{err}");
        r.until("the updater to finish", Duration::from_secs(20), |r| {
            !r.o.providers_extra.running.contains_key(&term)
        })
        .await;
        assert_eq!(r.state().await.update("claude").unwrap().running, None);
        let Ok(Reply::TerminalTail { data, info, .. }) = r.o.handle_command(Command::ReadTerminal { term, max_bytes: 0 }) else { panic!() };
        assert!(String::from_utf8_lossy(&data).contains("updating with update"), "{}", String::from_utf8_lossy(&data));
        assert_eq!(info.exit_code, Some(0));

        // Agents Orbit can't update are refused.
        let err = r.run(ProvidersCommand::Update { instance: "codex".into() }).await.unwrap_err();
        assert!(err.contains("can’t update"), "{err}");
    });
}

#[test]
fn agents_run_by_a_package_runner_are_not_checked_as_npm_installs() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let mut settings = r.o.store.settings().clone();
        settings.agents.instances.push(ProviderInstance {
            id: "by-hand".into(),
            kind: ProviderKind::Acp,
            enabled: true,
            binary: "npx".into(),
            args: vec!["-y".into(), "@google/gemini-cli@1.0.0".into()],
            ..Default::default()
        });
        r.o.handle_command(Command::UpdateSettings { settings: Box::new(settings) }).unwrap();
        r.probed(ProviderKind::Acp, "by-hand", "/usr/bin/npx", "1.0.0");
        assert!(r.state().await.update("by-hand").is_none());
    });
}

#[test]
fn an_agent_a_probe_finds_is_checked_at_once_and_only_once() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let npm = crate::provider::updates::npm_latest_url("@anthropic-ai/claude-code");
        r.net.answer(&npm, 200, NPM_CLAUDE);
        // As the app runs: a check asked for before the probes answered
        // found nothing installed.
        r.ok(ProvidersCommand::CheckUpdates { force: false }).await;
        assert_eq!(r.net.calls(&npm), 0);
        // Only here: the engine reads the network on its own.
        r.o.probes = true;
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        // A second answer (a session's catalog) while the read is under way
        // doesn't read again.
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        r.until("the check", Duration::from_secs(5), |r| {
            r.drain().iter().any(|e| matches!(e, Event::ProvidersState(s) if s.update("claude").is_some_and(|u| u.available())))
        })
        .await;
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        r.pump().await;
        assert_eq!(r.net.calls(&npm), 1);
        r.o.probes = false;
    });
}

#[test]
fn switched_off_update_checks_reach_the_network_only_when_asked() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let npm = crate::provider::updates::npm_latest_url("@anthropic-ai/claude-code");
        r.net.answer(&npm, 200, NPM_CLAUDE);
        assert!(r.state().await.auto_update_checks, "on by default");
        let ProvidersReply::State(state) = r.ok(ProvidersCommand::SetUpdateChecks { on: false }).await else { panic!() };
        assert!(!state.auto_update_checks);
        assert!(r.drain().iter().any(|e| matches!(e, Event::ProvidersState(s) if !s.auto_update_checks)), "clients hear of it");

        // As the app runs, with probes: an agent found, Settings opened, the
        // hourly tick. None of them reads the network.
        r.o.probes = true;
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        r.ok(ProvidersCommand::CheckUpdates { force: false }).await;
        r.o.providers_tick();
        r.o.providers_extra.next_check = Some(std::time::Instant::now());
        r.o.providers_tick();
        r.pump().await;
        assert!(r.net.calls.lock().unwrap().is_empty(), "{:?}", r.net.calls.lock().unwrap());
        assert_eq!(r.state().await.update("claude").unwrap().latest, None);

        // Check again still checks.
        r.ok(ProvidersCommand::CheckUpdates { force: true }).await;
        assert_eq!(r.net.calls(&npm), 1);
        assert!(r.state().await.update("claude").unwrap().available());
        r.o.probes = false;

        // The choice survives a restart.
        drop(r);
        let mut r = Rig::new(dir.path());
        r.net.answer(&npm, 200, NPM_CLAUDE);
        assert!(!r.state().await.auto_update_checks);
        r.o.probes = true;
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        r.pump().await;
        assert_eq!(r.net.calls(&npm), 0);
        // Switched back on, what is due is read at once.
        std::fs::remove_file(dir.path().join("agent-versions.json")).unwrap();
        r.o.providers_extra.latest.clear();
        r.ok(ProvidersCommand::SetUpdateChecks { on: true }).await;
        r.until("the check", Duration::from_secs(5), |r| r.net.calls(&npm) == 1).await;
        r.o.probes = false;
    });
}

#[test]
fn a_managed_policy_locks_settings_and_caps_thread_access() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let text = r#"{"schemaVersion":1,"organization":"Example Corp",
            "settings":{"sessions.keep_awake":{"value":false,"locked":true},"chat.math":{"value":true}},
            "limits":{"maxAccess":"auto-edit"}}"#;
        r.o.set_policy(orbit_proto::parse(text, "policy.json").unwrap());
        let s = r.o.store.settings().clone();
        assert!(!s.sessions.keep_awake && s.chat.math, "seeded at once");
        assert!(r.drain().iter().any(|e| matches!(e, Event::SettingsChanged(s) if s.chat.math)), "clients hear of it");

        // The user turns the locked one back on and the default off: only
        // the default moves.
        let mut mine = s.clone();
        mine.sessions.keep_awake = true;
        mine.chat.math = false;
        r.o.update_settings(mine).unwrap();
        let s = r.o.store.settings();
        assert!(!s.sessions.keep_awake && !s.chat.math);

        // No thread gets more than the ceiling.
        let config = ThreadConfig { access: Access::Full, ..Default::default() };
        let Ok(Reply::Thread(id)) = r.o.create_thread(None, config.clone(), false) else { panic!() };
        assert_eq!(r.o.store.thread(id).unwrap().config.access, Access::AutoEdit);
        r.o.patch_thread(id, ThreadPatch { config: Some(config), ..Default::default() }).unwrap();
        assert_eq!(r.o.store.thread(id).unwrap().config.access, Access::AutoEdit);
        assert_eq!(r.o.policy.state.organization, "Example Corp");
        assert!(r.o.policy.state.is_locked("sessions.keep_awake"));
    });
}

#[test]
fn battery_saver_checks_for_updates_only_when_asked() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let npm = crate::provider::updates::npm_latest_url("@anthropic-ai/claude-code");
        r.net.answer(&npm, 200, NPM_CLAUDE);
        let mut settings = r.o.store.settings().clone();
        settings.activity = ActivityProfile::BatterySaver;
        r.o.update_settings(settings).unwrap();
        assert!(r.state().await.auto_update_checks, "the switch itself stays on");

        r.o.probes = true;
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        r.ok(ProvidersCommand::CheckUpdates { force: false }).await;
        r.o.providers_extra.next_check = Some(std::time::Instant::now());
        r.o.providers_tick();
        r.pump().await;
        assert_eq!(r.net.calls(&npm), 0, "nothing in the background");
        r.ok(ProvidersCommand::CheckUpdates { force: true }).await;
        assert_eq!(r.net.calls(&npm), 1, "Check again still checks");
        // The hourly tick waits four times as long.
        let next = r.o.providers_extra.next_check.unwrap();
        assert!(next > std::time::Instant::now() + Duration::from_secs(3 * 60 * 60));
        r.o.probes = false;
    });
}

#[test]
fn a_registry_that_cant_be_read_backs_off_too() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        r.net.answer(registry::URL, 200, INDEX);
        r.ok(ProvidersCommand::AddFromRegistry { agent: "codex-acp".into() }).await;
        // Restarted offline, without the copy: the agent's check is due.
        drop(r);
        std::fs::remove_file(dir.path().join("acp-registry.json")).unwrap();
        let mut r = Rig::new(dir.path());
        r.probed(ProviderKind::Acp, "codex-acp", "/usr/bin/npx", "0.4.1");
        r.ok(ProvidersCommand::CheckUpdates { force: false }).await;
        assert_eq!(r.net.calls(registry::URL), 1);
        let update = r.state().await.update("codex-acp").cloned().unwrap();
        assert!(update.problem.as_deref().unwrap().contains("offline"), "{update:?}");
        // Every provider answer asks for due checks: a failed read waits
        // instead of reading the registry each time.
        r.ok(ProvidersCommand::CheckUpdates { force: false }).await;
        assert_eq!(r.net.calls(registry::URL), 1, "a failed registry read backs off");
        r.ok(ProvidersCommand::CheckUpdates { force: true }).await;
        assert_eq!(r.net.calls(registry::URL), 2, "asked for, it reads again");
    });
}

#[test]
fn a_changed_secret_reaches_the_next_session_without_reading_storage_again() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let set = |name: &str, value: &str| ProvidersCommand::SetSecret {
            instance: "claude".into(),
            name: name.into(),
            value: Some(value.into()),
        };
        let env = |r: &Rig| r.o.launch_of(&ProviderInstance::builtin(ProviderKind::Claude)).env;
        r.ok(set("FIRST", "one")).await;
        // The storage can't answer now (the keychain is locked, say): what
        // was just set is still known.
        std::fs::remove_dir_all(dir.path().join("provider-secrets")).unwrap();
        assert!(env(&r).contains(&("FIRST".into(), "one".into())), "{:?}", env(&r));
        r.ok(set("SECOND", "two")).await;
        std::fs::remove_dir_all(dir.path().join("provider-secrets")).unwrap();
        let both = env(&r);
        assert!(both.contains(&("FIRST".into(), "one".into())) && both.contains(&("SECOND".into(), "two".into())), "{both:?}");
        r.ok(ProvidersCommand::SetSecret { instance: "claude".into(), name: "FIRST".into(), value: None }).await;
        assert!(env(&r).iter().all(|(k, _)| k != "FIRST"));
    });
}

#[test]
fn a_check_whose_work_is_dropped_or_run_synchronously_is_not_left_in_flight() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let npm = crate::provider::updates::npm_latest_url("@anthropic-ai/claude-code");
        r.net.answer(&npm, 200, NPM_CLAUDE);
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");

        // A synchronous caller: the check runs in a task and its answer
        // arrives as an event.
        assert_eq!(r.o.handle_command(Command::Providers(ProvidersCommand::CheckUpdates { force: true })), Ok(Reply::Done));
        r.until("the check", Duration::from_secs(5), |r| {
            r.drain().iter().any(|e| matches!(e, Event::ProvidersState(s) if s.update("claude").is_some_and(|u| u.available())))
        })
        .await;
        assert_eq!(r.net.calls(&npm), 1);

        // Work dropped before it ran: the package is free to check again.
        let Outcome::Deferred(work) = r.o.providers_command(ProvidersCommand::CheckUpdates { force: true }) else { panic!() };
        drop(work);
        r.pump().await;
        r.ok(ProvidersCommand::CheckUpdates { force: true }).await;
        assert_eq!(r.net.calls(&npm), 2, "a dropped check doesn't keep its package in flight");
    });
}

#[cfg(unix)]
#[test]
fn instances_sharing_an_installation_share_its_update() {
    use std::os::unix::fs::PermissionsExt as _;
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("claude");
        std::fs::write(&bin, "#!/bin/sh\nsleep 1\necho \"updating with $1\"\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut r = Rig::new(dir.path());
        // A second Claude instance (its own config folder) on the same program.
        let mut settings = r.o.store.settings().clone();
        settings.agents.instances.push(ProviderInstance { id: "claude-work".into(), kind: ProviderKind::Claude, enabled: true, config_dir: "/tmp/work".into(), ..Default::default() });
        r.o.handle_command(Command::UpdateSettings { settings: Box::new(settings) }).unwrap();
        r.probed(ProviderKind::Claude, "claude", &bin.display().to_string(), "2.1.3");
        r.probed(ProviderKind::Claude, "claude-work", &bin.display().to_string(), "2.1.3");
        let ProvidersReply::Updating { term, .. } = r.ok(ProvidersCommand::Update { instance: "claude".into() }).await else {
            panic!()
        };
        // Both show the one updater, and the second can't start another.
        let state = r.state().await;
        assert_eq!(state.update("claude").unwrap().running, Some(term));
        assert_eq!(state.update("claude-work").unwrap().running, Some(term));
        let err = r.run(ProvidersCommand::Update { instance: "claude-work".into() }).await.unwrap_err();
        assert!(err.contains("already updating") && err.contains("claude"), "{err}");
        r.until("the updater to finish", Duration::from_secs(20), |r| r.o.providers_extra.running.is_empty()).await;
        let state = r.state().await;
        assert_eq!(state.update("claude").unwrap().running, None);
        assert_eq!(state.update("claude-work").unwrap().running, None);
    });
}

#[cfg(unix)]
#[test]
fn a_failed_terminal_sign_in_shows_the_end_of_its_output_on_the_card() {
    use std::os::unix::fs::PermissionsExt as _;
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        // A stand-in for the agent's sign-in: long output ending in the error.
        let bin = dir.path().join("agent");
        std::fs::write(&bin, "#!/bin/sh\nprintf 'x%.0s' $(seq 1 600)\necho\necho \"login for $1 failed: $LOGIN_MODE\"\nexit 3\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut r = Rig::new(dir.path());
        r.probed(ProviderKind::Acp, "gemini", &bin.display().to_string(), "0.9.0");
        let login = crate::provider::acp::TerminalLogin {
            name: "Log in".into(),
            program: bin.clone(),
            args: vec!["--login".into()],
            env: vec![("LOGIN_MODE".into(), "device".into())],
        };
        let Ok(Reply::Providers(ProvidersReply::SigningIn { term, command })) = r.o.run_sign_in("gemini".into(), login, vec![("LOGIN_MODE".into(), "old".into())]) else {
            panic!()
        };
        assert_eq!(command, format!("{} --login", bin.display()));
        // Asking again while it runs shows the same terminal.
        let Ok(Reply::Providers(ProvidersReply::SigningIn { term: again, .. })) = r.run(ProvidersCommand::SignIn { instance: "gemini".into() }).await else {
            panic!()
        };
        assert_eq!(again, term);
        r.until("the sign-in to end", Duration::from_secs(20), |r| r.o.providers_extra.signing_in.is_empty()).await;
        let message = r.provider("gemini").message.unwrap_or_default();
        assert!(message.starts_with("The sign-in didn’t finish successfully. …"), "{message}");
        assert!(message.ends_with("login for --login failed: device"), "{message}");

        // Built-in runtimes sign in their own way.
        let err = r.run(ProvidersCommand::SignIn { instance: "claude".into() }).await.unwrap_err();
        assert!(err.contains("Sign in to Claude"), "{err}");
    });
}

#[test]
fn a_sign_in_failure_keeps_the_end_of_the_output_whole() {
    use crate::engine::providers::sign_in_failure;
    assert_eq!(sign_in_failure(""), "The sign-in didn’t finish successfully.");
    assert_eq!(sign_in_failure("\u{1b}[31mbad token\u{1b}[0m\r\n\n"), "The sign-in didn’t finish successfully. bad token");
    // 20 + a key + 498: the last 499 chars are whole characters, the key
    // included (T3 cut it in half).
    let output = format!("{}🔑{}\r\n", "x".repeat(20), "y".repeat(498));
    assert_eq!(sign_in_failure(&output), format!("The sign-in didn’t finish successfully. …🔑{}", "y".repeat(498)));
    let output = format!("{}é{}", "x".repeat(21), "y".repeat(498));
    assert_eq!(sign_in_failure(&output), format!("The sign-in didn’t finish successfully. …é{}", "y".repeat(498)));
    // A character the read window cut in half is dropped.
    assert_eq!(sign_in_failure("\u{FFFD}oops"), "The sign-in didn’t finish successfully. oops");
}

#[test]
fn a_switched_off_instance_leaves_the_picker_and_keeps_its_extras() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        let settings_with = |r: &Rig, edit: &dyn Fn(&mut Settings)| {
            let mut s = r.o.store.settings().clone();
            edit(&mut s);
            Command::UpdateSettings { settings: Box::new(s) }
        };
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        r.probed(ProviderKind::Acp, "gemini", "/usr/bin/gemini", "0.9.0");
        let models = vec![CustomModel { slug: "gemini-next".into(), ..Default::default() }];
        r.ok(ProvidersCommand::SetCustomModels { instance: "gemini".into(), models }).await;
        assert!(r.provider("gemini").installed);

        // A preset switched off: gone from the list, its custom models kept.
        let mut gemini = crate::provider::presets::all().into_iter().find(|p| p.instance.id == "gemini").unwrap().instance;
        gemini.enabled = false;
        let off = settings_with(&r, &|s| s.agents.instances.push(gemini.clone()));
        r.o.handle_command(off).unwrap();
        assert!(!r.o.providers.iter().any(|p| p.instance_id() == "gemini"));
        assert_eq!(r.state().await.extras("gemini").unwrap().models.len(), 1);

        // A built-in one too, and it stays in the settings to say so.
        let off = settings_with(&r, &|s| {
            s.agents.instances.push(ProviderInstance { id: "claude".into(), kind: ProviderKind::Claude, ..Default::default() })
        });
        r.o.handle_command(off).unwrap();
        assert!(!r.o.providers.iter().any(|p| p.instance_id() == "claude"));
        assert!(r.o.store.settings().agents.instances.iter().any(|i| i.id == "claude" && !i.enabled));
        assert!(crate::provider::presets::find(&r.o.store.settings().agents.instances, "claude").is_none());

        // Switched on again: listed when its probe answers.
        let on = settings_with(&r, &|s| s.agents.instances.retain(|i| i.id != "claude"));
        r.o.handle_command(on).unwrap();
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        assert!(r.provider("claude").installed);
    });
}

#[test]
fn a_managed_policy_caps_access_for_every_thread() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        // A thread at full access from before the policy came.
        let full = ThreadConfig { access: Access::Full, ..Default::default() };
        let id = match r.o.handle_command(Command::CreateThread { project: None, config: full.clone(), worktree: false }) {
            Ok(Reply::Thread(id)) => id,
            other => panic!("{other:?}"),
        };
        r.o.providers_extra.policy =
            Some(ManagedPolicy { organization: "Example Corp".into(), max_access: Some(Access::AutoEdit), ..Default::default() });
        assert_eq!(r.state().await.policy.unwrap().organization, "Example Corp", "clients see the policy");

        // Raising a thread above the ceiling is refused, with who decided.
        let auto = ThreadConfig { access: Access::Auto, ..Default::default() };
        let refused = r.o.handle_command(Command::UpdateThread { id, patch: ThreadPatch { config: Some(auto), ..Default::default() } });
        assert_eq!(refused.unwrap_err(), "Example Corp’s policy allows at most Auto-edit here, not Auto.");
        // Defaults are lowered to it.
        r.o.handle_command(Command::SetDefaults { config: full }).unwrap();
        assert!(r.drain().iter().any(|e| matches!(e, Event::DefaultsChanged(c) if c.access == Access::AutoEdit)));

        // The thread set before is lowered before its next turn, and its
        // agent never starts above the ceiling.
        r.o.handle_command(Command::Send { thread: id, text: "hi".into(), attachments: vec![], steer: false }).unwrap();
        r.until("the session", Duration::from_secs(5), |r| !r.specs.lock().unwrap().is_empty()).await;
        assert_eq!(r.specs.lock().unwrap()[0].config.access, Access::AutoEdit);
        assert_eq!(r.o.store.thread(id).unwrap().config.access, Access::AutoEdit);
        // Within the ceiling, changes go through.
        let ask = ThreadConfig { access: Access::Ask, ..Default::default() };
        r.o.handle_command(Command::UpdateThread { id, patch: ThreadPatch { config: Some(ask), ..Default::default() } }).unwrap();
        assert_eq!(r.o.store.thread(id).unwrap().config.access, Access::Ask);
    });
}

#[test]
fn a_saved_model_alias_reaches_the_agent_as_the_slug_it_lists() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        // The agent lists Haiku by its full id; the thread was saved with
        // the short name.
        let models = vec![CustomModel { slug: "claude-haiku-5-5".into(), ..Default::default() }];
        r.ok(ProvidersCommand::SetCustomModels { instance: "claude".into(), models }).await;
        let config = ThreadConfig { model: "haiku".into(), ..Default::default() };
        let id = match r.o.handle_command(Command::CreateThread { project: None, config, worktree: false }) {
            Ok(Reply::Thread(id)) => id,
            other => panic!("{other:?}"),
        };
        r.o.handle_command(Command::Send { thread: id, text: "hi".into(), attachments: vec![], steer: false }).unwrap();
        r.until("the session", Duration::from_secs(5), |r| !r.specs.lock().unwrap().is_empty()).await;
        assert_eq!(r.specs.lock().unwrap()[0].config.model, "claude-haiku-5-5");
        // The thread keeps what the user chose.
        assert_eq!(r.o.store.thread(id).unwrap().config.model, "haiku");
    });
}

#[cfg(unix)]
#[test]
fn update_all_runs_each_updater_after_the_one_before() {
    use std::os::unix::fs::PermissionsExt as _;
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        // Stand-ins for `claude update` and `opencode upgrade`.
        let script = |name: &str| {
            let bin = dir.path().join(name);
            std::fs::write(&bin, format!("#!/bin/sh\nsleep 0.2\necho \"{name} ran $1\"\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin.display().to_string()
        };
        let (claude, opencode) = (script("claude"), script("opencode"));
        let mut r = Rig::new(dir.path());
        // Nothing to update yet.
        let err = r.run(ProvidersCommand::UpdateAll).await.unwrap_err();
        assert!(err.contains("up to date"), "{err}");

        r.probed(ProviderKind::Claude, "claude", &claude, "2.1.3");
        r.probed(ProviderKind::OpenCode, "opencode", &opencode, "1.0.0");
        r.net.answer(&crate::provider::updates::npm_latest_url("@anthropic-ai/claude-code"), 200, NPM_CLAUDE);
        r.net.answer(&crate::provider::updates::npm_latest_url("opencode-ai"), 200, r#"{"name":"opencode-ai","version":"1.2.0"}"#);
        r.ok(ProvidersCommand::CheckUpdates { force: true }).await;
        let state = r.state().await;
        assert!(state.update("claude").unwrap().available() && state.update("opencode").unwrap().available());

        // The first updater runs, the second waits for it.
        let ProvidersReply::UpdatingAll(started) = r.ok(ProvidersCommand::UpdateAll).await else { panic!() };
        assert_eq!(started.len(), 2, "{started:?}");
        let first = match &started[0].outcome {
            UpdateOutcome::Running { term, command } => {
                assert_eq!(command, &format!("{claude} update"));
                *term
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(started[1], UpdateStarted { instance: "opencode".into(), outcome: UpdateOutcome::Queued });
        let state = r.state().await;
        assert!(state.update("opencode").unwrap().queued);
        // Asking again while they run starts nothing more.
        assert!(r.run(ProvidersCommand::UpdateAll).await.unwrap_err().contains("up to date"));

        // When the first ends, the second starts, and then ends too.
        r.until("the second updater", Duration::from_secs(20), |r| {
            r.o.providers_extra.running.values().any(|u| u.instance == "opencode")
        })
        .await;
        assert!(!r.state().await.update("opencode").unwrap().queued);
        r.until("both updaters", Duration::from_secs(20), |r| r.o.providers_extra.running.is_empty()).await;
        let Ok(Reply::TerminalTail { data, .. }) = r.o.handle_command(Command::ReadTerminal { term: first, max_bytes: 0 }) else { panic!() };
        assert!(String::from_utf8_lossy(&data).contains("claude ran update"));
    });
}

#[test]
fn a_custom_model_carries_the_options_it_was_given() {
    run(async || {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Rig::new(dir.path());
        r.probed(ProviderKind::Claude, "claude", "/usr/bin/claude", "2.1.3");
        let fast = OptionDescriptor { id: "fast".into(), label: "Fast mode".into(), description: None, kind: OptionKind::Toggle { default: false } };
        let model = CustomModel { slug: "claude-next".into(), options: vec![fast.clone()], ..Default::default() };
        r.ok(ProvidersCommand::SetCustomModels { instance: "claude".into(), models: vec![model] }).await;
        let listed = r.provider("claude").models.into_iter().find(|m| m.slug == "claude-next").unwrap();
        assert_eq!(listed.options, std::slice::from_ref(&fast), "the picker shows its options");
        assert_eq!(r.state().await.extras("claude").unwrap().models[0].options, [fast]);
        // Bad options are refused with the model named.
        let bad = OptionDescriptor { id: "no good".into(), label: String::new(), description: None, kind: OptionKind::Toggle { default: false } };
        let model = CustomModel { slug: "claude-bad".into(), options: vec![bad], ..Default::default() };
        let err = r.run(ProvidersCommand::SetCustomModels { instance: "claude".into(), models: vec![model] }).await.unwrap_err();
        assert!(err.starts_with("claude-bad:"), "{err}");
    });
}
