//! Account switching within one configuration folder through the engine
//! (`engine/accounts.rs`), on a temporary home folder: never the user's.

use std::time::Duration;

use base64::Engine as _;
use crossfire::{AsyncRx, mpsc};
use orbit_proto::*;

use super::fake_launcher;
use crate::engine::{EventRx, Internal, Orchestrator, Outcome};
use crate::provider::AgentEvent;
use crate::store::Store;

struct Rig {
    o: Orchestrator,
    agent_rx: AsyncRx<mpsc::List<(ThreadId, AgentEvent)>>,
    internal_rx: AsyncRx<mpsc::List<Internal>>,
    events: EventRx,
    seen: Vec<Event>,
    home: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        let store = Store::open(&data).unwrap();
        let (agent_tx, agent_rx) = mpsc::unbounded_async();
        let (internal_tx, internal_rx) = mpsc::unbounded_async();
        let (term_tx, _term_rx) = mpsc::bounded_blocking_async(crate::terminal::OUTPUT_CAPACITY);
        let (exit_tx, _exit_rx) = mpsc::unbounded_async();
        let mut o = Orchestrator::new(store, agent_tx, internal_tx, fake_launcher(), term_tx, exit_tx);
        o.providers_extra.accounts_home = Some(home.clone());
        let (_, _, events) = o.subscribe(0, 0);
        Self { o, agent_rx, internal_rx, events, seen: Vec::new(), home, _dir: dir }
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
        }
        while let Ok(env) = self.events.try_recv() {
            self.seen.push(env.event);
        }
    }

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

    async fn accounts(&mut self, command: ProvidersCommand) -> AccountList {
        match self.run(command).await {
            Ok(Reply::Providers(ProvidersReply::Accounts(list))) => *list,
            other => panic!("{other:?}"),
        }
    }

    fn sign_in(&self, email: &str) {
        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let claims = format!(r#"{{"email":"{email}","https://api.openai.com/auth":{{"chatgpt_user_id":"u-{email}"}}}}"#);
        let jwt = format!("{}.{}.s", enc.encode("{}"), enc.encode(claims));
        let auth = format!(r#"{{"tokens":{{"id_token":"{jwt}","access_token":"a","refresh_token":"r-{email}","account_id":"ws"}}}}"#);
        std::fs::write(self.home.join(".codex/auth.json"), auth).unwrap();
    }

    fn live_email(&self) -> String {
        std::fs::read_to_string(self.home.join(".codex/auth.json")).unwrap()
    }
}

fn run(test: impl AsyncFnOnce()) {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(test());
}

#[test]
fn a_codex_folder_switches_accounts_and_its_idle_agents_restart_on_the_new_one() {
    run(async || {
        let mut r = Rig::new();
        r.sign_in("work@x.io");
        let first = r.accounts(ProvidersCommand::Accounts { instance: "codex".into() }).await;
        assert_eq!(first.current().unwrap().label, "work@x.io");
        assert!(first.config_dir.ends_with(".codex"), "{}", first.config_dir);
        let work = first.current.unwrap();
        r.sign_in("home@x.io");
        let second = r.accounts(ProvidersCommand::Accounts { instance: "codex".into() }).await;
        assert_eq!(second.saved.len(), 2);

        // A Codex thread whose agent is idle in that folder.
        let config = ThreadConfig { provider: ProviderKind::Codex, ..ThreadConfig::default() };
        let Ok(Reply::Thread(id)) = r.o.handle_command(Command::CreateThread { project: None, config, worktree: false }) else { panic!() };
        r.o.handle_command(Command::Send { thread: id, text: "hello".into(), attachments: vec![], steer: false }).unwrap();
        r.pump().await;
        assert!(r.o.runtimes.get(&id).is_some_and(|rt| rt.session.is_some()));

        let switched = r.accounts(ProvidersCommand::SwitchAccount { instance: "codex".into(), account: work.clone() }).await;
        assert_eq!(switched.current.as_deref(), Some(work.as_str()));
        assert!(r.live_email().contains("r-work@x.io"));
        assert!(r.o.runtimes.get(&id).is_none_or(|rt| rt.session.is_none()), "the old process ended");
        r.pump().await;
        let noticed = r.seen.iter().any(|e| {
            matches!(e, Event::ItemUpserted { thread, item } if *thread == id
                && matches!(&item.body, ItemBody::Notice { text, .. } if text.contains("work@x.io")))
        });
        assert!(noticed, "the thread says which account it continues on");
        // The backups and the vault are in Orbit's data folder.
        let vault = std::fs::read_dir(r.o.providers_extra.dir.join("accounts")).unwrap().count();
        assert_eq!(vault, 1);
    })
}

#[test]
fn only_claude_and_codex_switch_and_the_signed_in_account_stays() {
    run(async || {
        let mut r = Rig::new();
        let err = r.run(ProvidersCommand::Accounts { instance: "nope".into() }).await.unwrap_err();
        assert!(err.contains("no longer exists"), "{err}");
        r.sign_in("a@x.io");
        let a = r.accounts(ProvidersCommand::Accounts { instance: "codex".into() }).await.current.unwrap();
        let err = r.run(ProvidersCommand::ForgetAccount { instance: "codex".into(), account: a }).await.unwrap_err();
        assert!(err.contains("signed in here now"), "{err}");
        let err = r.run(ProvidersCommand::SwitchAccount { instance: "codex".into(), account: "ffff".into() }).await.unwrap_err();
        assert!(err.contains("isn’t saved"), "{err}");
        assert!(r.live_email().contains("r-a@x.io"), "a refused switch changes nothing");
    })
}
