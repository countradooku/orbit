//! Account switching within one configuration folder
//! ([`ProvidersCommand::Accounts`] and its siblings); the files are
//! `crate::accounts`'s business, this is the engine's side: which folder
//! an instance runs in, which sessions use it, and doing the slow parts
//! (the keychain answers through a subprocess) off the engine thread.

use std::path::PathBuf;

use orbit_proto::*;

use super::forge::on_engine;
use super::orchestrator::{CommandResult, Orchestrator, Outcome};
use crate::accounts::{Folder, FolderStore};
use crate::provider::presets;

fn reply(list: AccountList) -> CommandResult {
    Ok(Reply::Providers(ProvidersReply::Accounts(Box::new(list))))
}

impl Orchestrator {
    /// The configuration folder of `instance`, and the program it runs.
    fn account_folder(&self, instance: &str) -> Result<(Folder, String), String> {
        let found = presets::find(&self.store.settings().agents.instances, instance).ok_or("That agent no longer exists.")?;
        if !matches!(found.kind, ProviderKind::Claude | ProviderKind::Codex) {
            return Err(format!("{} keeps its own sign-in: Orbit switches accounts for Claude Code and Codex.", found.display_name()));
        }
        let launch = self.launch_of(&found);
        let home = self.accounts_home().ok_or("Orbit can’t find your home folder.")?;
        let mut folder = Folder::of(found.kind, &launch.env, &home).ok_or("This agent has no configuration folder.")?;
        folder.keychain &= self.providers_extra.accounts_keychain;
        let binary = launch.binary.map(|b| b.display().to_string()).unwrap_or_else(|| found.kind.id().to_owned());
        Ok((folder, binary))
    }

    fn accounts_home(&self) -> Option<PathBuf> {
        self.providers_extra.accounts_home.clone().or_else(dirs::home_dir)
    }

    fn vault_root(&self) -> PathBuf {
        self.providers_extra.dir.join("accounts")
    }

    /// Threads whose agent process runs in `folder`, and whether any of
    /// them is in a turn.
    fn threads_in_folder(&self, folder: &Folder) -> (Vec<ThreadId>, bool) {
        let Some(home) = self.accounts_home() else { return (Vec::new(), false) };
        let mut threads = Vec::new();
        let mut busy = false;
        for (id, runtime) in &self.runtimes {
            if runtime.session.is_none() && runtime.turn.is_none() {
                continue;
            }
            let Some(thread) = self.store.thread(*id) else { continue };
            let instance = self.instance_of(&thread.config);
            let env = self.launch_of(&instance).env;
            if Folder::of(instance.kind, &env, &home).is_some_and(|f| f.kind == folder.kind && f.config_dir == folder.config_dir) {
                busy |= runtime.turn.is_some() || runtime.checkpointing;
                threads.push(*id);
            }
        }
        threads.sort();
        (threads, busy)
    }

    pub(crate) fn list_accounts(&mut self, instance: &str) -> Outcome {
        let (folder, _) = match self.account_folder(instance) {
            Ok(found) => found,
            Err(e) => return Outcome::Ready(Err(e)),
        };
        let root = self.vault_root();
        Outcome::Deferred(Box::pin(async move {
            let list = tokio::task::spawn_blocking(move || {
                let vault = folder.vault(&root);
                vault.list(&FolderStore { folder: folder.clone() }, &folder, now_ms())
            })
            .await
            .map_err(|e| e.to_string())?;
            reply(list)
        }))
    }

    pub(crate) fn switch_account(&mut self, instance: &str, account: String) -> Outcome {
        let (folder, _) = match self.account_folder(instance) {
            Ok(found) => found,
            Err(e) => return Outcome::Ready(Err(e)),
        };
        let (threads, busy) = self.threads_in_folder(&folder);
        if busy {
            return Outcome::Ready(Err(
                "An agent signed in here is working. Stop its turn (or wait for it), then switch accounts.".into(),
            ));
        }
        // End the folder's agent processes first: a running CLI renews its
        // tokens and would write the old account back over the new one.
        // Their sessions are kept, so the next message resumes them.
        for thread in &threads {
            if let Some(session) = self.runtimes.get_mut(thread).and_then(|r| r.session.take()) {
                session.send(crate::provider::SessionInput::Shutdown);
            }
        }
        let root = self.vault_root();
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let switched = tokio::task::spawn_blocking(move || {
                let vault = folder.vault(&root);
                vault.switch(&FolderStore { folder: folder.clone() }, &folder, &account, now_ms())
            })
            .await
            .map_err(|e| e.to_string())??;
            let label = switched.current().map(|a| a.label.clone()).unwrap_or_default();
            on_engine(&tx, move |o| {
                for thread in threads {
                    o.notice(thread, NoticeLevel::Info, format!("Switched the agent’s account to {label}. Your next message continues on it."));
                }
                reply(switched)
            })
            .await
        }))
    }

    pub(crate) fn forget_account(&mut self, instance: &str, account: String) -> Outcome {
        let (folder, _) = match self.account_folder(instance) {
            Ok(found) => found,
            Err(e) => return Outcome::Ready(Err(e)),
        };
        let root = self.vault_root();
        Outcome::Deferred(Box::pin(async move {
            let list = tokio::task::spawn_blocking(move || {
                let vault = folder.vault(&root);
                vault.forget(&FolderStore { folder: folder.clone() }, &folder, &account, now_ms())
            })
            .await
            .map_err(|e| e.to_string())??;
            reply(list)
        }))
    }

    pub(crate) fn add_account(&mut self, instance: &str) -> Outcome {
        let (folder, binary) = match self.account_folder(instance) {
            Ok(found) => found,
            Err(e) => return Outcome::Ready(Err(e)),
        };
        let root = self.vault_root();
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let command = folder.sign_in_command(&binary);
            // The signed-in account is saved before the CLI replaces it.
            let saved = tokio::task::spawn_blocking(move || {
                let vault = folder.vault(&root);
                vault.list(&FolderStore { folder: folder.clone() }, &folder, now_ms())
            })
            .await
            .map_err(|e| e.to_string())?;
            if let Some(problem) = saved.problem.filter(|_| saved.current.is_some()) {
                return Err(format!("Orbit didn’t start the sign-in: {problem}"));
            }
            on_engine(&tx, move |o| {
                let cwd = dirs::home_dir().unwrap_or_else(std::env::temp_dir).display().to_string();
                let Reply::Terminal(term) = o.cli_command(Command::RunInTerminal { cwd, command: command.clone(), cols: 120, rows: 30 })? else {
                    return Err("The sign-in didn’t start.".into());
                };
                Ok(Reply::Providers(ProvidersReply::SigningIn { term, command }))
            })
            .await
        }))
    }
}
