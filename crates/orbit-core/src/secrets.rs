//! Secret references in credential fields: a value written
//! `op://<vault>/<item>/<field>` is read from 1Password with its CLI
//! (`op read`) when it is used, never stored by Orbit.
//!
//! Where references work: provider and runtime environment variables
//! (an `ANTHROPIC_API_KEY` of `op://Private/Anthropic/credential`), the
//! Linear API key and Jira API token, and the chat bots' tokens. Anything
//! else is passed on as written.
//!
//! * `op` is found on PATH and in the usual install folders (`ORBIT_OP`
//!   overrides it). It runs with `--cache=false`: the `op` daemon can hang on
//!   prompts a background host can't show. The account is `op`'s own
//!   choice (`OP_ACCOUNT` in Orbit's environment picks one).
//! * A read may wait for a fingerprint or the 1Password app's approval: it
//!   gives up after [`READ_TIMEOUT`].
//! * Values are kept in memory for [`CACHE_TTL`] so starting ten agents asks
//!   once; failures are not kept, so fixing 1Password and retrying works.
//! * A reference that can't be read is an error naming the reference and
//!   what `op` said, never an empty credential: a fallback could silently
//!   act as another account.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How a 1Password reference starts.
pub const OP_PREFIX: &str = "op://";
/// How long a read may wait (a fingerprint, the app's approval).
pub const READ_TIMEOUT: Duration = Duration::from_secs(45);
/// How long a value read is reused.
pub const CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// Whether `value` names a secret rather than holding one.
pub fn is_reference(value: &str) -> bool {
    value.trim().starts_with(OP_PREFIX)
}

fn cache() -> &'static Mutex<HashMap<String, (String, Instant)>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<String, (String, Instant)>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Forgets every value read (after the references changed).
pub fn forget() {
    cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Tests: a value as if read from 1Password.
#[cfg(test)]
pub(crate) fn remember(reference: &str, value: &str) {
    cache().lock().unwrap_or_else(|e| e.into_inner()).insert(reference.to_owned(), (value.to_owned(), Instant::now()));
}

fn program() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ORBIT_OP").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let extra: Vec<PathBuf> = if cfg!(windows) {
        dirs::data_local_dir().map(|d| vec![d.join("Microsoft/WinGet/Links")]).unwrap_or_default()
    } else {
        vec![PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")]
    };
    crate::provider::process::resolve_binary("op", None, &extra)
}

/// `value` itself, or the secret it names. Blocking: a read may wait for
/// the user (see [`READ_TIMEOUT`]); call it off the engine thread.
pub fn resolve(value: &str) -> Result<String, String> {
    if !is_reference(value) {
        return Ok(value.to_owned());
    }
    let reference = value.trim();
    if let Some((secret, at)) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(reference)
        && at.elapsed() < CACHE_TTL
    {
        return Ok(secret.clone());
    }
    let secret = read(reference)?;
    cache().lock().unwrap_or_else(|e| e.into_inner()).insert(reference.to_owned(), (secret.clone(), Instant::now()));
    Ok(secret)
}

/// [`resolve`] on a blocking thread.
pub async fn resolve_async(value: &str) -> Result<String, String> {
    if !is_reference(value) {
        return Ok(value.to_owned());
    }
    let value = value.to_owned();
    tokio::task::spawn_blocking(move || resolve(&value)).await.unwrap_or_else(|e| Err(e.to_string()))
}

/// An environment with its references read. The error names the variable.
pub fn resolve_env(env: &[(String, String)]) -> Result<Vec<(String, String)>, String> {
    env.iter()
        .map(|(key, value)| match resolve(value) {
            Ok(value) => Ok((key.clone(), value)),
            Err(why) => Err(format!("{key}: {why}")),
        })
        .collect()
}

fn read(reference: &str) -> Result<String, String> {
    use std::process::{Command, Stdio};
    let op = program().ok_or_else(|| {
        format!("{reference} is a 1Password reference, but the 1Password CLI (op) isn’t installed. Install it and turn on its app integration.")
    })?;
    let mut cmd = Command::new(&op);
    cmd.args(["--cache=false", "read", "--no-newline", reference])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Couldn’t run {}: {e}", op.display()))?;
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let stdout = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(out) = out.as_mut() {
            let _ = out.read_to_end(&mut buf);
        }
        buf
    });
    let stderr = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(err) = err.as_mut() {
            let _ = err.read_to_end(&mut buf);
        }
        buf
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < READ_TIMEOUT => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("1Password didn’t answer for {reference} within {} s (was it waiting for approval?).", READ_TIMEOUT.as_secs()));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let value = String::from_utf8(stdout.join().unwrap_or_default()).map_err(|_| format!("{reference} isn’t text."))?;
    let said = String::from_utf8_lossy(&stderr.join().unwrap_or_default()).trim().to_owned();
    if !status.success() {
        let said = said.lines().last().unwrap_or("it failed").trim_start_matches("[ERROR]").trim();
        return Err(format!("1Password couldn’t read {reference}: {said}"));
    }
    if value.trim().is_empty() {
        return Err(format!("{reference} is empty in 1Password."));
    }
    Ok(value)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// One test owns the `ORBIT_OP` variable and the cache.
    #[test]
    fn references_are_read_with_op_cached_and_failures_named() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls");
        let op = dir.path().join("op");
        std::fs::write(
            &op,
            format!(
                "#!/bin/sh\necho \"$@\" >> '{}'\ncase \"$4\" in\n  op://Private/Anthropic/credential) printf 'sk-secret' ;;\n  op://Private/Empty/x) printf '' ;;\n  *) echo '[ERROR] 2026/12/02 \"nope\" isn'\"'\"'t an item.' >&2; exit 1 ;;\nesac\n",
                log.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&op, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: only this test reads ORBIT_OP.
        unsafe { std::env::set_var("ORBIT_OP", &op) };

        assert_eq!(resolve("plain-token").unwrap(), "plain-token");
        assert!(is_reference(" op://Private/Anthropic/credential "));
        assert_eq!(resolve("op://Private/Anthropic/credential").unwrap(), "sk-secret");
        assert_eq!(resolve(" op://Private/Anthropic/credential").unwrap(), "sk-secret");
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 1, "read once, then cached: {calls}");
        assert_eq!(calls.trim(), "--cache=false read --no-newline op://Private/Anthropic/credential");

        let err = resolve("op://Private/nope/x").unwrap_err();
        assert!(err.contains("couldn’t read op://Private/nope/x") && err.contains("isn't an item"), "{err}");
        assert!(resolve("op://Private/Empty/x").unwrap_err().contains("is empty"));

        let env = vec![("A".to_owned(), "1".to_owned()), ("KEY".to_owned(), "op://Private/Anthropic/credential".to_owned())];
        assert_eq!(resolve_env(&env).unwrap()[1].1, "sk-secret");
        let bad = vec![("TOKEN".to_owned(), "op://Private/nope/x".to_owned())];
        assert!(resolve_env(&bad).unwrap_err().starts_with("TOKEN: "));

        // Without op at all.
        unsafe { std::env::set_var("ORBIT_OP", dir.path().join("missing")) };
        assert!(resolve("op://Private/Uncached/credential").unwrap_err().contains("Couldn’t run"));
        unsafe { std::env::remove_var("ORBIT_OP") };
    }
}
