//! Passkeys in the preview: headless Chrome has no platform authenticator,
//! so each page gets a virtual one (resident keys, user verification that
//! always succeeds, as Touch ID or Windows Hello would after the user
//! confirmed) through the DevTools Protocol's WebAuthn domain. The passkeys
//! a site makes are kept in the preview profile, owner-only, and given to
//! every page opened later, so signing in with a passkey works like in a
//! browser.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::target::Target;

/// Where a profile's passkeys are kept.
pub(crate) fn file(profile: &Path) -> PathBuf {
    profile.join("orbit-passkeys.json")
}

/// The passkeys kept in `path`.
pub(crate) fn read(path: &Path) -> Vec<Value> {
    std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// Keeps `credential` (made or used: its sign count changes) in `path`,
/// replacing the one with its id.
pub(crate) fn keep(path: &Path, credential: &Value) {
    let Some(id) = credential["credentialId"].as_str() else { return };
    if credential["privateKey"].as_str().is_none_or(str::is_empty) {
        return;
    }
    let mut all = read(path);
    all.retain(|c| c["credentialId"].as_str() != Some(id));
    all.push(credential.clone());
    let Ok(bytes) = serde_json::to_vec(&all) else { return };
    let partial = path.with_extension("partial");
    if std::fs::write(&partial, bytes).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600));
        }
        let _ = std::fs::rename(&partial, path);
    }
}

/// The virtual authenticator's options.
pub(crate) fn authenticator() -> Value {
    json!({
        "options": {
            "protocol": "ctap2",
            "transport": "internal",
            "hasResidentKey": true,
            "hasUserVerification": true,
            "isUserVerified": true,
            "automaticPresenceSimulation": true,
        }
    })
}

/// Gives the page a platform authenticator with the profile's passkeys, and
/// asks for word when one is made or used. A page where the domain isn't
/// available simply has none.
pub(crate) async fn attach(target: &Target) {
    if target.call("WebAuthn.enable", json!({ "enableUI": false })).await.is_err() {
        return;
    }
    let Ok(reply) = target.call("WebAuthn.addVirtualAuthenticator", authenticator()).await else { return };
    let Some(authenticator) = reply["authenticatorId"].as_str() else { return };
    for credential in read(&file(target.browser().profile())) {
        let _ = target
            .call("WebAuthn.addCredential", json!({ "authenticatorId": authenticator, "credential": credential }))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passkeys_are_kept_once_each_with_their_latest_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path());
        assert!(read(&path).is_empty());
        let key = |count: u32| json!({ "credentialId": "AAE", "rpId": "example.com", "privateKey": "MIG", "isResidentCredential": true, "signCount": count });
        keep(&path, &key(0));
        keep(&path, &key(3));
        keep(&path, &json!({ "credentialId": "BBB", "privateKey": "" }));
        assert_eq!(read(&path), vec![key(3)]);
        assert_eq!(authenticator()["options"]["transport"], "internal");
    }
}
