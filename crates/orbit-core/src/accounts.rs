//! Switching the signed-in account of one Claude Code or Codex
//! configuration folder.
//!
//! Both CLIs keep one sign-in per configuration folder. A second account
//! has always been possible as a second folder (an instance with its own
//! `config_dir`); this module lets one folder change accounts instead, so a
//! thread keeps its sessions, settings and history while it moves to
//! another subscription.
//!
//! **Where a sign-in lives.**
//!
//! * Codex: `$CODEX_HOME/auth.json` (`~/.codex`).
//! * Claude Code: the OAuth tokens in `<config dir>/.credentials.json`, or
//!   on macOS in the keychain item `Claude Code-credentials` (with a short
//!   hash of the folder for a folder other than `~/.claude`); and which
//!   account they belong to in the `oauthAccount` entry of its global
//!   configuration, `~/.claude.json` (or `<config dir>/.claude.json` when
//!   `CLAUDE_CONFIG_DIR` is set). Only that entry is rewritten: the rest of
//!   the file (projects, settings) is the folder's, not the account's.
//!
//! **Never losing an account.** The vault, `<data>/accounts/<folder>/`,
//! holds every account seen signed in to the folder (`saved/<id>/`, owner
//! only). Listing the accounts saves the signed-in one first; switching
//! saves it again (its tokens rotate while the CLI runs), copies the live
//! files as they are into `backups/<time>-<why>/`, writes the target's,
//! reads them back and puts the backup back if they don't name the target.
//! Forgetting an account moves it to the backups; nothing here deletes a
//! credential. The newest [`BACKUPS_KEPT`] backups are kept.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use orbit_proto::{AccountList, ProviderKind, SavedAccount};
use sonic_rs::{JsonValueMutTrait as _, JsonValueTrait as _, Value};

use crate::private_fs;

/// Backups kept per folder; older ones are removed once a newer one is
/// written.
pub const BACKUPS_KEPT: usize = 30;

/// One piece of a sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Codex's `auth.json`.
    CodexAuth,
    /// Claude Code's OAuth tokens (`.credentials.json` or the keychain).
    ClaudeCredentials,
    /// The `oauthAccount` entry of Claude Code's global configuration.
    ClaudeAccount,
}

impl Part {
    /// The file name in the vault.
    fn file(self) -> &'static str {
        match self {
            Part::CodexAuth => "auth.json",
            Part::ClaudeCredentials => "credentials.json",
            Part::ClaudeAccount => "oauth-account.json",
        }
    }
}

/// A configuration folder whose account can be switched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub kind: ProviderKind,
    /// `CLAUDE_CONFIG_DIR` / `CODEX_HOME` as the agent sees it.
    pub config_dir: PathBuf,
    /// Claude Code's global configuration file (`oauthAccount`).
    pub claude_json: PathBuf,
    /// Claude Code's tokens are in the macOS keychain rather than a file.
    pub keychain: bool,
}

impl Folder {
    /// The folder an instance with environment `env` runs in, for the
    /// runtimes that have one sign-in per folder.
    pub fn of(kind: ProviderKind, env: &[(String, String)], home: &Path) -> Option<Folder> {
        let var = |name: &str| {
            env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.trim()).filter(|v| !v.is_empty()).map(PathBuf::from)
        };
        match kind {
            ProviderKind::Codex => {
                let dir = var("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
                Some(Folder { kind, claude_json: dir.join(".claude.json"), config_dir: dir, keychain: false })
            }
            ProviderKind::Claude => {
                let (dir, claude_json) = match var("CLAUDE_CONFIG_DIR") {
                    Some(dir) => (dir.clone(), dir.join(".claude.json")),
                    None => (home.join(".claude"), home.join(".claude.json")),
                };
                Some(Folder { kind, config_dir: dir, claude_json, keychain: cfg!(target_os = "macos") })
            }
            _ => None,
        }
    }

    pub fn parts(&self) -> &'static [Part] {
        match self.kind {
            ProviderKind::Codex => &[Part::CodexAuth],
            _ => &[Part::ClaudeCredentials, Part::ClaudeAccount],
        }
    }

    /// The vault's folder for this configuration folder under `root`.
    pub fn vault(&self, root: &Path) -> Vault {
        let key = blake3::hash(self.config_dir.display().to_string().as_bytes()).to_hex();
        Vault { dir: root.join(format!("{}-{}", self.kind.id(), &key[..16])) }
    }

    /// The command that signs this folder in to another account.
    pub fn sign_in_command(&self, binary: &str) -> String {
        let (var, args) = match self.kind {
            ProviderKind::Codex => ("CODEX_HOME", "login"),
            _ => ("CLAUDE_CONFIG_DIR", "auth login"),
        };
        let dir = shell_quote(&self.config_dir.display().to_string());
        let binary = shell_quote(binary);
        if cfg!(windows) {
            format!("$env:{var}={dir}; & {binary} {args}")
        } else {
            format!("{var}={dir} {binary} {args}")
        }
    }
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-:~+".contains(c)) {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

// ── The live sign-in ─────────────────────────────────────────────────────

/// Where a folder's live sign-in is read and written. The engine uses
/// [`FolderStore`]; tests use it too, on a temporary folder.
pub trait LiveStore {
    /// A part's current value; `None` when it is not there.
    fn read(&self, part: Part) -> std::io::Result<Option<Vec<u8>>>;
    /// Replaces a part; `None` removes it ([`Part::ClaudeAccount`] only).
    fn write(&self, part: Part, data: Option<&[u8]>) -> std::io::Result<()>;
    /// The whole files behind the live parts, as they are, for a backup.
    fn raw_files(&self) -> Vec<(String, PathBuf)>;
}

/// The real places a folder's sign-in lives.
pub struct FolderStore {
    pub folder: Folder,
}

impl FolderStore {
    fn file(&self, part: Part) -> PathBuf {
        match part {
            Part::CodexAuth => self.folder.config_dir.join("auth.json"),
            Part::ClaudeCredentials => self.folder.config_dir.join(".credentials.json"),
            Part::ClaudeAccount => self.folder.claude_json.clone(),
        }
    }

    /// Whether the tokens are in the keychain: on macOS, unless only the
    /// file exists.
    fn uses_keychain(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.folder.keychain {
            return keychain::read(&self.folder.config_dir).is_some() || !self.file(Part::ClaudeCredentials).exists();
        }
        false
    }
}

impl LiveStore for FolderStore {
    fn read(&self, part: Part) -> std::io::Result<Option<Vec<u8>>> {
        match part {
            Part::ClaudeAccount => {
                let Some(text) = read_optional(&self.file(part))? else { return Ok(None) };
                Ok(oauth_account(&text))
            }
            Part::ClaudeCredentials if self.uses_keychain() => {
                #[cfg(target_os = "macos")]
                return Ok(keychain::read(&self.folder.config_dir));
                #[cfg(not(target_os = "macos"))]
                unreachable!("the keychain is only used on macOS")
            }
            _ => Ok(read_optional(&self.file(part))?.map(String::into_bytes)),
        }
    }

    fn write(&self, part: Part, data: Option<&[u8]>) -> std::io::Result<()> {
        match part {
            Part::ClaudeAccount => {
                let path = self.file(part);
                let text = read_optional(&path)?;
                let merged = with_oauth_account(text.as_deref(), data)?;
                write_atomic(&path, merged.as_bytes())
            }
            Part::ClaudeCredentials if self.uses_keychain() => {
                let data = data.ok_or_else(|| std::io::Error::other("the tokens can't be removed"))?;
                #[cfg(target_os = "macos")]
                return keychain::write(&self.folder.config_dir, data);
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = data;
                    unreachable!("the keychain is only used on macOS")
                }
            }
            _ => {
                let data = data.ok_or_else(|| std::io::Error::other("the sign-in can't be removed"))?;
                write_atomic(&self.file(part), data)
            }
        }
    }

    fn raw_files(&self) -> Vec<(String, PathBuf)> {
        match self.folder.kind {
            ProviderKind::Codex => vec![("auth.json".into(), self.file(Part::CodexAuth))],
            _ => vec![
                (".credentials.json".into(), self.file(Part::ClaudeCredentials)),
                ("claude.json".into(), self.file(Part::ClaudeAccount)),
            ],
        }
    }
}

fn read_optional(path: &Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes through a temporary file in the same folder, so a crash leaves
/// either the old file or the new one, never half of one.
fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no parent folder"))?;
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.orbit-{}.tmp", uuid::Uuid::new_v4().simple()));
    private_fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// The `oauthAccount` entry of a Claude Code global configuration.
pub fn oauth_account(claude_json: &str) -> Option<Vec<u8>> {
    let value: Value = sonic_rs::from_str(claude_json).ok()?;
    let account = value.get("oauthAccount")?;
    if account.is_null() {
        return None;
    }
    sonic_rs::to_vec(account).ok()
}

/// `claude_json` with its `oauthAccount` replaced (or removed), every
/// other entry kept.
pub fn with_oauth_account(claude_json: Option<&str>, account: Option<&[u8]>) -> std::io::Result<String> {
    let mut value: Value = match claude_json.filter(|t| !t.trim().is_empty()) {
        Some(text) => sonic_rs::from_str(text)
            .map_err(|e| std::io::Error::other(format!("Claude Code's configuration isn't valid JSON: {e}")))?,
        None => sonic_rs::from_str("{}").expect("an empty object"),
    };
    let object = value.as_object_mut().ok_or_else(|| std::io::Error::other("Claude Code's configuration isn't an object"))?;
    match account {
        Some(bytes) => {
            let entry: Value = sonic_rs::from_slice(bytes).map_err(|e| std::io::Error::other(format!("a saved account is unreadable: {e}")))?;
            object.insert("oauthAccount", entry);
        }
        None => {
            object.remove(&"oauthAccount");
        }
    }
    sonic_rs::to_string_pretty(&value).map_err(std::io::Error::other)
}

#[cfg(target_os = "macos")]
mod keychain {
    //! Claude Code's keychain item, through `/usr/bin/security` as Claude
    //! Code itself reads it. The secret goes in through `security -i`'s
    //! standard input as hex, never on a command line.

    use std::io::Write as _;
    use std::path::Path;
    use std::process::{Command, Stdio};

    pub fn read(dir: &Path) -> Option<Vec<u8>> {
        let output = Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", &crate::usage::claude::keychain_service(dir), "-w"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        (output.status.success() && !text.is_empty()).then(|| text.into_bytes())
    }

    /// The account attribute of the existing item, so `-U` updates it
    /// instead of adding a second one.
    fn account(service: &str) -> String {
        let attributes = Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", service])
            .stderr(Stdio::null())
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        super::keychain_account(&attributes)
            .or_else(|| std::env::var("USER").ok())
            .unwrap_or_else(|| "claude".into())
    }

    pub fn write(dir: &Path, data: &[u8]) -> std::io::Result<()> {
        let service = crate::usage::claude::keychain_service(dir);
        let account = account(&service);
        let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
        let mut child = Command::new("/usr/bin/security")
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        {
            let mut stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
            writeln!(stdin, "add-generic-password -U -a \"{}\" -s \"{}\" -X {hex}", account.replace('"', ""), service)?;
        }
        child.wait()?;
        // `security -i` doesn't fail on a refused command: read it back.
        if read(dir).as_deref() == Some(data) {
            Ok(())
        } else {
            Err(std::io::Error::other("the keychain didn't take the new sign-in"))
        }
    }
}

/// The `"acct"<blob>="…"` attribute of `security find-generic-password`'s
/// output.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn keychain_account(attributes: &str) -> Option<String> {
    attributes.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("\"acct\"<blob>=\"")?;
        Some(rest.strip_suffix('"')?.to_owned()).filter(|a| !a.is_empty())
    })
}

// ── Who is signed in ─────────────────────────────────────────────────────

/// Who a sign-in belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub id: String,
    pub label: String,
    pub plan: Option<String>,
}

fn short_hash(s: &str) -> String {
    blake3::hash(s.as_bytes()).to_hex()[..16].to_owned()
}

/// The account a sign-in belongs to, or `None` when it holds no
/// credentials.
pub fn identify(kind: ProviderKind, parts: &[(Part, Vec<u8>)]) -> Option<Identity> {
    let get = |p: Part| parts.iter().find(|(q, _)| *q == p).map(|(_, v)| String::from_utf8_lossy(v).into_owned());
    match kind {
        ProviderKind::Codex => codex_identity(&get(Part::CodexAuth)?),
        _ => claude_identity(&get(Part::ClaudeCredentials)?, get(Part::ClaudeAccount).as_deref()),
    }
}

/// Codex's `auth.json`: a ChatGPT sign-in (`tokens`, whose `id_token`
/// names the e-mail address and plan) or an API key.
pub fn codex_identity(auth_json: &str) -> Option<Identity> {
    let value: Value = sonic_rs::from_str(auth_json).ok()?;
    if let Some(tokens) = value.get("tokens").filter(|t| t.is_object()) {
        let claims = tokens.get("id_token").and_then(|t| t.as_str()).and_then(jwt_claims);
        let claim = |name: &str| claims.as_ref().and_then(|c| c.get(name)).and_then(|v| v.as_str()).map(str::to_owned);
        let auth = claims.as_ref().and_then(|c| c.get("https://api.openai.com/auth"));
        let auth_claim = |name: &str| auth.and_then(|a| a.get(name)).and_then(|v| v.as_str()).map(str::to_owned);
        let email = claim("email");
        let account = tokens
            .get("account_id")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .or_else(|| auth_claim("chatgpt_account_id"));
        let user = auth_claim("chatgpt_user_id").or_else(|| claim("sub"));
        // Several people share a workspace's account id: the user (or the
        // e-mail address) tells them apart.
        let who = user.or_else(|| email.clone());
        if who.is_none() && account.is_none() {
            return None;
        }
        let key = format!("{}|{}", who.unwrap_or_default(), account.unwrap_or_default());
        return Some(Identity {
            id: short_hash(&key),
            label: email.unwrap_or_else(|| "ChatGPT account".into()),
            plan: auth_claim("chatgpt_plan_type").map(|p| crate::usage::claude::plan_name(Some(&p), None).unwrap_or(p)),
        });
    }
    let key = value.get("OPENAI_API_KEY").and_then(|v| v.as_str()).map(str::trim).filter(|k| !k.is_empty())?;
    let tail: String = key.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    Some(Identity { id: short_hash(key), label: format!("API key …{tail}"), plan: None })
}

/// The claims of a JWT, unverified (only to name the account).
fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    sonic_rs::from_slice(&bytes).ok()
}

/// Claude Code's tokens and its `oauthAccount` entry.
pub fn claude_identity(credentials: &str, account: Option<&str>) -> Option<Identity> {
    let creds = crate::usage::claude::parse_credentials(credentials)?;
    let account: Option<Value> = account.and_then(|a| sonic_rs::from_str(a).ok());
    let field = |name: &str| {
        account.as_ref().and_then(|a| a.get(name)).and_then(|v| v.as_str()).map(str::to_owned).filter(|s| !s.is_empty())
    };
    let email = field("emailAddress");
    let key = match (field("accountUuid"), field("organizationUuid")) {
        (Some(user), org) => format!("{user}|{}", org.unwrap_or_default()),
        (None, _) => match &email {
            Some(email) => email.clone(),
            // Nothing says whose tokens these are: the refresh token stands
            // in, until Claude Code records the account.
            None => {
                let value: Value = sonic_rs::from_str(credentials).ok()?;
                value.get("claudeAiOauth")?.get("refreshToken")?.as_str()?.to_owned()
            }
        },
    };
    Some(Identity { id: short_hash(&key), label: email.unwrap_or_else(|| "Claude account".into()), plan: creds.plan })
}

// ── The vault ────────────────────────────────────────────────────────────

/// Orbit's saved sign-ins for one configuration folder.
pub struct Vault {
    pub dir: PathBuf,
}

/// Why a switch or a read failed: interface copy.
pub type Error = String;

impl Vault {
    fn saved_dir(&self) -> PathBuf {
        self.dir.join("saved")
    }

    fn backups_dir(&self) -> PathBuf {
        self.dir.join("backups")
    }

    /// The live sign-in's parts that are there.
    fn live_parts(store: &dyn LiveStore, folder: &Folder) -> Result<Vec<(Part, Vec<u8>)>, Error> {
        let mut parts = Vec::new();
        for part in folder.parts() {
            match store.read(*part) {
                Ok(Some(data)) => parts.push((*part, data)),
                Ok(None) => {}
                Err(e) => return Err(format!("Orbit couldn’t read the current sign-in: {e}")),
            }
        }
        Ok(parts)
    }

    /// Saves a sign-in under its identity, replacing an older copy.
    fn save(&self, identity: &Identity, parts: &[(Part, Vec<u8>)], now_ms: u64) -> Result<(), Error> {
        let dir = self.saved_dir().join(&identity.id);
        let fail = |e: std::io::Error| format!("Orbit couldn’t save the signed-in account: {e}");
        private_fs::create_dir_all(&self.dir).map_err(fail)?;
        private_fs::create_dir_all(&self.saved_dir()).map_err(fail)?;
        private_fs::create_dir_all(&dir).map_err(fail)?;
        for part in [Part::CodexAuth, Part::ClaudeCredentials, Part::ClaudeAccount] {
            match parts.iter().find(|(p, _)| *p == part) {
                Some((_, data)) => write_atomic(&dir.join(part.file()), data).map_err(fail)?,
                None => match std::fs::remove_file(dir.join(part.file())) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(fail(e)),
                    _ => {}
                },
            }
        }
        let meta = Meta { label: identity.label.clone(), plan: identity.plan.clone(), saved_ms: now_ms };
        let text = sonic_rs::to_string(&meta).map_err(|e| e.to_string())?;
        write_atomic(&dir.join("account.json"), text.as_bytes()).map_err(fail)
    }

    fn load(&self, id: &str) -> Option<Vec<(Part, Vec<u8>)>> {
        if !is_account_id(id) {
            return None;
        }
        let dir = self.saved_dir().join(id);
        let parts: Vec<(Part, Vec<u8>)> = [Part::CodexAuth, Part::ClaudeCredentials, Part::ClaudeAccount]
            .into_iter()
            .filter_map(|p| std::fs::read(dir.join(p.file())).ok().map(|d| (p, d)))
            .collect();
        (!parts.is_empty()).then_some(parts)
    }

    /// Every saved account, by label.
    pub fn saved(&self) -> Vec<SavedAccount> {
        let Ok(entries) = std::fs::read_dir(self.saved_dir()) else { return Vec::new() };
        let mut out: Vec<SavedAccount> = entries
            .flatten()
            .filter_map(|e| {
                let id = e.file_name().to_string_lossy().into_owned();
                let text = std::fs::read_to_string(e.path().join("account.json")).ok()?;
                let meta: Meta = sonic_rs::from_str(&text).ok()?;
                Some(SavedAccount { id, label: meta.label, plan: meta.plan, saved_ms: meta.saved_ms })
            })
            .collect();
        out.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()).then(a.id.cmp(&b.id)));
        out
    }

    /// Copies the live files, as they are, into a new backup.
    fn backup(&self, store: &dyn LiveStore, live: &[(Part, Vec<u8>)], why: &str, now_ms: u64) -> Result<PathBuf, Error> {
        let fail = |e: std::io::Error| format!("Orbit couldn’t back up the current sign-in, so it changed nothing: {e}");
        private_fs::create_dir_all(&self.dir).map_err(fail)?;
        private_fs::create_dir_all(&self.backups_dir()).map_err(fail)?;
        let dir = self.backups_dir().join(format!("{now_ms}-{why}-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]));
        private_fs::create_dir_all(&dir).map_err(fail)?;
        for (name, path) in store.raw_files() {
            match std::fs::read(&path) {
                Ok(data) => private_fs::write(&dir.join(name), &data).map_err(fail)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(fail(e)),
            }
        }
        // The parts as read (the keychain's tokens are in no file).
        for (part, data) in live {
            private_fs::write(&dir.join(format!("part-{}", part.file())), data).map_err(fail)?;
        }
        self.prune_backups();
        Ok(dir)
    }

    fn prune_backups(&self) {
        let Ok(entries) = std::fs::read_dir(self.backups_dir()) else { return };
        let mut names: Vec<(u64, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                Some((name.split('-').next()?.parse().ok()?, e.path()))
            })
            .collect();
        names.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        for (_, path) in names.into_iter().skip(BACKUPS_KEPT) {
            let _ = std::fs::remove_dir_all(path);
        }
    }

    /// The folder's accounts, saving the signed-in one first.
    pub fn list(&self, store: &dyn LiveStore, folder: &Folder, now_ms: u64) -> AccountList {
        let mut list = AccountList { config_dir: folder.config_dir.display().to_string(), ..Default::default() };
        match Self::live_parts(store, folder) {
            Ok(live) => match identify(folder.kind, &live) {
                Some(identity) => {
                    if let Err(e) = self.save(&identity, &live, now_ms) {
                        list.problem = Some(e);
                    }
                    list.current = Some(identity.id);
                }
                None if live.is_empty() => {}
                None => list.problem = Some("Orbit can’t tell which account is signed in here.".into()),
            },
            Err(e) => list.problem = Some(e),
        }
        list.saved = self.saved();
        list
    }

    /// Signs the folder in to the saved account `target`.
    pub fn switch(&self, store: &dyn LiveStore, folder: &Folder, target: &str, now_ms: u64) -> Result<AccountList, Error> {
        let wanted = self.load(target).ok_or("That account isn’t saved any more.")?;
        let wanted_id = identify(folder.kind, &wanted).map(|i| i.id);
        let live = Self::live_parts(store, folder)?;
        let current = identify(folder.kind, &live);
        if let Some(identity) = &current {
            if identity.id == target {
                return Ok(self.list(store, folder, now_ms));
            }
            self.save(identity, &live, now_ms)?;
        }
        self.backup(store, &live, "switch", now_ms)?;
        let restore = |why: String| -> Error {
            let restored = folder.parts().iter().all(|part| {
                let data = live.iter().find(|(p, _)| p == part).map(|(_, d)| d.as_slice());
                // A part that wasn't there stays as the switch left it
                // rather than being deleted.
                data.is_none() || store.write(*part, data).is_ok()
            });
            if restored {
                format!("{why} The previous account is signed in again.")
            } else {
                format!("{why} Orbit couldn’t put the previous sign-in back either; it is in the backup at {}.", self.backups_dir().display())
            }
        };
        for part in folder.parts() {
            let data = wanted.iter().find(|(p, _)| p == part).map(|(_, d)| d.as_slice());
            if data.is_none() && *part != Part::ClaudeAccount {
                return Err(restore("That saved account is missing its credentials.".into()));
            }
            if let Err(e) = store.write(*part, data) {
                return Err(restore(format!("Orbit couldn’t sign in to that account: {e}.")));
            }
        }
        let now = Self::live_parts(store, folder).ok().and_then(|p| identify(folder.kind, &p)).map(|i| i.id);
        if now.is_none() || now != wanted_id.or_else(|| Some(target.to_owned())) {
            return Err(restore("The sign-in didn’t read back as that account.".into()));
        }
        Ok(self.list(store, folder, now_ms))
    }

    /// Moves a saved account to the backups.
    pub fn forget(&self, store: &dyn LiveStore, folder: &Folder, id: &str, now_ms: u64) -> Result<AccountList, Error> {
        let current = Self::live_parts(store, folder).ok().and_then(|p| identify(folder.kind, &p)).map(|i| i.id);
        if current.as_deref() == Some(id) {
            return Err("That account is signed in here now: switch to another one first.".into());
        }
        if !is_account_id(id) || !self.saved_dir().join(id).is_dir() {
            return Err("That account isn’t saved any more.".into());
        }
        let fail = |e: std::io::Error| format!("Orbit couldn’t forget that account: {e}");
        private_fs::create_dir_all(&self.backups_dir()).map_err(fail)?;
        std::fs::rename(self.saved_dir().join(id), self.backups_dir().join(format!("{now_ms}-forgotten-{id}"))).map_err(fail)?;
        Ok(self.list(store, folder, now_ms))
    }
}

/// Ids are hex hashes; anything else never names a folder.
fn is_account_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_hexdigit())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Meta {
    label: String,
    #[serde(default)]
    plan: Option<String>,
    #[serde(default)]
    saved_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jwt(claims: &str) -> String {
        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        format!("{}.{}.sig", enc.encode(r#"{"alg":"none"}"#), enc.encode(claims))
    }

    fn codex_auth(email: &str, user: &str, account: &str) -> String {
        let claims = format!(
            r#"{{"email":"{email}","https://api.openai.com/auth":{{"chatgpt_plan_type":"plus","chatgpt_user_id":"{user}","chatgpt_account_id":"{account}"}}}}"#
        );
        format!(
            r#"{{"OPENAI_API_KEY":null,"tokens":{{"id_token":"{}","access_token":"at-{user}","refresh_token":"rt-{user}","account_id":"{account}"}},"last_refresh":"2026-11-01T00:00:00Z"}}"#,
            jwt(&claims)
        )
    }

    fn claude_creds(refresh: &str) -> String {
        format!(
            r#"{{"claudeAiOauth":{{"accessToken":"at-{refresh}","refreshToken":"{refresh}","expiresAt":1,"subscriptionType":"max","rateLimitTier":"default_claude_max_20x"}}}}"#
        )
    }

    fn claude_account(email: &str, uuid: &str) -> String {
        format!(r#"{{"accountUuid":"{uuid}","emailAddress":"{email}","organizationUuid":"org-1"}}"#)
    }

    struct Setup {
        _tmp: tempfile::TempDir,
        home: PathBuf,
        vault_root: PathBuf,
    }

    fn setup() -> Setup {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let vault_root = tmp.path().join("data").join("accounts");
        Setup { home, vault_root, _tmp: tmp }
    }

    fn files(folder: &Folder) -> FolderStore {
        FolderStore { folder: Folder { keychain: false, ..folder.clone() } }
    }

    #[test]
    fn codex_accounts_are_told_apart_by_user_even_in_one_workspace() {
        let a = codex_identity(&codex_auth("a@x.io", "user-a", "ws-1")).unwrap();
        let b = codex_identity(&codex_auth("b@x.io", "user-b", "ws-1")).unwrap();
        assert_eq!(a.label, "a@x.io");
        assert_eq!(a.plan.as_deref(), Some("Plus"));
        assert_ne!(a.id, b.id, "one workspace, two people");
        assert_eq!(a, codex_identity(&codex_auth("a@x.io", "user-a", "ws-1")).unwrap(), "stable across token refreshes");
        let key = codex_identity(r#"{"OPENAI_API_KEY":"sk-test-abcd1234"}"#).unwrap();
        assert_eq!(key.label, "API key …1234");
        assert!(codex_identity(r#"{"OPENAI_API_KEY":null}"#).is_none());
    }

    #[test]
    fn claude_accounts_are_named_by_their_oauth_account() {
        let id = claude_identity(&claude_creds("r1"), Some(&claude_account("me@x.io", "u-1"))).unwrap();
        assert_eq!((id.label.as_str(), id.plan.as_deref()), ("me@x.io", Some("Max 20x")));
        let refreshed = claude_identity(&claude_creds("r2"), Some(&claude_account("me@x.io", "u-1"))).unwrap();
        assert_eq!(id.id, refreshed.id, "a rotated token is the same account");
        assert!(claude_identity("{}", None).is_none(), "no tokens, nobody signed in");
        assert_eq!(claude_identity(&claude_creds("r1"), None).unwrap().label, "Claude account");
    }

    #[test]
    fn oauth_account_is_replaced_and_everything_else_kept() {
        let original = r#"{"numStartups":3,"projects":{"/p":{"allowedTools":[]}},"oauthAccount":{"emailAddress":"a@x.io"}}"#;
        let merged = with_oauth_account(Some(original), Some(br#"{"emailAddress":"b@x.io"}"#)).unwrap();
        let v: Value = sonic_rs::from_str(&merged).unwrap();
        assert_eq!(v.get("oauthAccount").unwrap().get("emailAddress").unwrap().as_str(), Some("b@x.io"));
        assert_eq!(v.get("numStartups").unwrap().as_u64(), Some(3));
        assert!(v.get("projects").unwrap().get("/p").is_some());
        let removed = with_oauth_account(Some(&merged), None).unwrap();
        assert!(oauth_account(&removed).is_none());
        assert!(with_oauth_account(Some("not json"), None).is_err(), "a file Orbit can't read is never overwritten");
    }

    #[test]
    fn the_folder_follows_the_instance_environment() {
        let home = Path::new("/home/u");
        let claude = Folder::of(ProviderKind::Claude, &[], home).unwrap();
        assert_eq!((claude.config_dir.as_path(), claude.claude_json.as_path()), (Path::new("/home/u/.claude"), Path::new("/home/u/.claude.json")));
        let env = vec![("CLAUDE_CONFIG_DIR".to_owned(), "/w/.claude-work".to_owned())];
        let work = Folder::of(ProviderKind::Claude, &env, home).unwrap();
        assert_eq!(work.claude_json, Path::new("/w/.claude-work/.claude.json"));
        let codex = Folder::of(ProviderKind::Codex, &[("CODEX_HOME".into(), "/c".into())], home).unwrap();
        assert_eq!(codex.config_dir, Path::new("/c"));
        assert!(Folder::of(ProviderKind::Acp, &[], home).is_none());
        assert_ne!(claude.vault(Path::new("/v")).dir, work.vault(Path::new("/v")).dir, "one vault per folder");
        if !cfg!(windows) {
            assert_eq!(codex.sign_in_command("codex"), "CODEX_HOME=/c codex login");
            assert_eq!(work.sign_in_command("/opt/my claude"), "CLAUDE_CONFIG_DIR=/w/.claude-work '/opt/my claude' auth login");
        }
    }

    #[test]
    fn codex_switches_back_and_forth_without_losing_either_account() {
        let s = setup();
        let folder = Folder::of(ProviderKind::Codex, &[], &s.home).unwrap();
        let store = files(&folder);
        let vault = folder.vault(&s.vault_root);
        let auth = folder.config_dir.join("auth.json");
        std::fs::create_dir_all(&folder.config_dir).unwrap();

        std::fs::write(&auth, codex_auth("a@x.io", "user-a", "ws")).unwrap();
        let first = vault.list(&store, &folder, 1);
        let a = first.current.clone().unwrap();
        assert_eq!(first.current().unwrap().label, "a@x.io");

        // The user signs in to B (as `codex login` would).
        std::fs::write(&auth, codex_auth("b@x.io", "user-b", "ws")).unwrap();
        let second = vault.list(&store, &folder, 2);
        let b = second.current.clone().unwrap();
        assert_eq!(second.saved.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["a@x.io", "b@x.io"]);

        // B's tokens rotate while Codex runs; switching away saves them.
        let rotated = codex_auth("b@x.io", "user-b", "ws").replace("rt-user-b", "rt-user-b-2");
        std::fs::write(&auth, &rotated).unwrap();
        let after = vault.switch(&store, &folder, &a, 3).unwrap();
        assert_eq!(after.current.as_deref(), Some(a.as_str()));
        assert!(std::fs::read_to_string(&auth).unwrap().contains("rt-user-a"));

        let back = vault.switch(&store, &folder, &b, 4).unwrap();
        assert_eq!(back.current.as_deref(), Some(b.as_str()));
        assert_eq!(std::fs::read_to_string(&auth).unwrap(), rotated, "B comes back with its newest tokens");

        let backups: Vec<_> = std::fs::read_dir(vault.dir.join("backups")).unwrap().flatten().collect();
        assert_eq!(backups.len(), 2, "one backup per switch");
        assert!(backups.iter().all(|b| b.path().join("auth.json").exists()));
    }

    #[test]
    fn claude_switches_tokens_and_account_but_keeps_the_rest_of_the_configuration() {
        let s = setup();
        let folder = Folder::of(ProviderKind::Claude, &[], &s.home).unwrap();
        let store = files(&folder);
        let vault = folder.vault(&s.vault_root);
        std::fs::create_dir_all(&folder.config_dir).unwrap();
        let creds = folder.config_dir.join(".credentials.json");
        let global = |email: &str, uuid: &str, startups: u32| {
            format!(r#"{{"numStartups":{startups},"oauthAccount":{}}}"#, claude_account(email, uuid))
        };
        std::fs::write(&creds, claude_creds("ra")).unwrap();
        std::fs::write(&folder.claude_json, global("a@x.io", "u-a", 1)).unwrap();
        let a = vault.list(&store, &folder, 1).current.unwrap();
        std::fs::write(&creds, claude_creds("rb")).unwrap();
        std::fs::write(&folder.claude_json, global("b@x.io", "u-b", 2)).unwrap();
        let b = vault.list(&store, &folder, 2).current.unwrap();
        assert_ne!(a, b);

        // Claude Code changes its own settings meanwhile.
        std::fs::write(&folder.claude_json, global("b@x.io", "u-b", 7)).unwrap();
        let list = vault.switch(&store, &folder, &a, 3).unwrap();
        assert_eq!(list.current().unwrap().label, "a@x.io");
        let now: Value = sonic_rs::from_str(&std::fs::read_to_string(&folder.claude_json).unwrap()).unwrap();
        assert_eq!(now.get("numStartups").unwrap().as_u64(), Some(7), "only the account entry changed");
        assert!(std::fs::read_to_string(&creds).unwrap().contains("\"ra\""));
    }

    #[test]
    fn a_failed_switch_puts_the_previous_sign_in_back() {
        let s = setup();
        let folder = Folder::of(ProviderKind::Claude, &[], &s.home).unwrap();
        let store = files(&folder);
        let vault = folder.vault(&s.vault_root);
        std::fs::create_dir_all(&folder.config_dir).unwrap();
        let creds = folder.config_dir.join(".credentials.json");
        std::fs::write(&creds, claude_creds("ra")).unwrap();
        std::fs::write(&folder.claude_json, format!(r#"{{"oauthAccount":{}}}"#, claude_account("a@x.io", "u-a"))).unwrap();
        let a = vault.list(&store, &folder, 1).current.unwrap();
        std::fs::write(&creds, claude_creds("rb")).unwrap();
        std::fs::write(&folder.claude_json, format!(r#"{{"oauthAccount":{}}}"#, claude_account("b@x.io", "u-b"))).unwrap();
        vault.list(&store, &folder, 2);
        // The global configuration was damaged: the switch must not write
        // over it, and must leave B's tokens in place.
        std::fs::write(&folder.claude_json, "{ not json").unwrap();
        let err = vault.switch(&store, &folder, &a, 3).unwrap_err();
        assert!(err.contains("previous account is signed in again") || err.contains("couldn’t put"), "{err}");
        assert!(std::fs::read_to_string(&creds).unwrap().contains("\"rb\""), "B's tokens are back");
        assert_eq!(std::fs::read_to_string(&folder.claude_json).unwrap(), "{ not json", "the damaged file is untouched");
    }

    #[test]
    fn forgetting_moves_an_account_to_the_backups_and_never_the_signed_in_one() {
        let s = setup();
        let folder = Folder::of(ProviderKind::Codex, &[], &s.home).unwrap();
        let store = files(&folder);
        let vault = folder.vault(&s.vault_root);
        std::fs::create_dir_all(&folder.config_dir).unwrap();
        let auth = folder.config_dir.join("auth.json");
        std::fs::write(&auth, codex_auth("a@x.io", "user-a", "ws")).unwrap();
        let a = vault.list(&store, &folder, 1).current.unwrap();
        std::fs::write(&auth, codex_auth("b@x.io", "user-b", "ws")).unwrap();
        let b = vault.list(&store, &folder, 2).current.unwrap();
        assert!(vault.forget(&store, &folder, &b, 3).is_err(), "B is signed in");
        assert!(vault.forget(&store, &folder, "../etc", 3).is_err());
        let left = vault.forget(&store, &folder, &a, 3).unwrap();
        assert_eq!(left.saved.len(), 1);
        let kept = vault.dir.join("backups").join(format!("3-forgotten-{a}")).join("auth.json");
        assert!(std::fs::read_to_string(kept).unwrap().contains("rt-user-a"), "the credentials are kept");
        assert!(vault.switch(&store, &folder, &a, 4).is_err(), "a forgotten account can't be switched to");
    }

    #[test]
    fn old_backups_are_pruned_to_the_newest() {
        let s = setup();
        let folder = Folder::of(ProviderKind::Codex, &[], &s.home).unwrap();
        let store = files(&folder);
        let vault = folder.vault(&s.vault_root);
        for at in 0..(BACKUPS_KEPT as u64 + 5) {
            vault.backup(&store, &[], "switch", 1000 + at).unwrap();
        }
        let left = std::fs::read_dir(vault.dir.join("backups")).unwrap().count();
        assert_eq!(left, BACKUPS_KEPT);
    }

    #[test]
    fn the_keychain_account_attribute_is_read() {
        let out = "keychain: \"/u/login.keychain-db\"\nattributes:\n    \"acct\"<blob>=\"radu\"\n    \"svce\"<blob>=\"Claude Code-credentials\"\n";
        assert_eq!(keychain_account(out).as_deref(), Some("radu"));
        assert_eq!(keychain_account("attributes:\n"), None);
    }
}
