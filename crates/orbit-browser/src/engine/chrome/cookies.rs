//! Signing the preview in as you are in your own browser: cookies copied
//! from an installed Chromium browser's profile into the preview's.
//!
//! Orbit doesn't decrypt the cookies itself. It copies the profile's cookie
//! database and its `Local State` (which holds the key's wrapping) to a
//! private temporary folder, starts the same browser headless on that copy
//! *with* the system's keychain or keyring (so the browser decrypts them as
//! it always does; macOS asks once to let it read "Chrome Safe Storage"),
//! reads them over the DevTools Protocol and sets them in the preview's
//! browser. The copy is deleted. Nothing leaves this computer.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use futures::executor::block_on;
use serde_json::{Value, json};

use super::process::Browser;

/// Copies the cookie files of `profile` (a folder such as `Default` inside
/// the browser's user data folder `user_data`) into `to`.
fn copy_profile(user_data: &Path, profile: &str, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to.join(profile).join("Network"))?;
    let local_state = user_data.join("Local State");
    if local_state.exists() {
        std::fs::copy(&local_state, to.join("Local State"))?;
    }
    let mut copied = false;
    for relative in ["Network/Cookies", "Network/Cookies-journal", "Cookies", "Cookies-journal"] {
        let from = user_data.join(profile).join(relative);
        if from.exists() {
            std::fs::copy(&from, to.join(profile).join(relative))?;
            copied |= !relative.ends_with("journal");
        }
    }
    anyhow::ensure!(copied, "no cookies in {}", user_data.join(profile).display());
    Ok(())
}

/// The parameters `Storage.setCookies` takes for a cookie
/// `Storage.getCookies` gave.
pub(crate) fn cookie_param(cookie: &Value) -> Option<Value> {
    let mut param = serde_json::Map::new();
    for key in ["name", "value", "domain", "path", "secure", "httpOnly", "sameSite", "priority", "sourceScheme", "sourcePort"] {
        if let Some(value) = cookie.get(key).filter(|v| !v.is_null()) {
            param.insert(key.to_owned(), value.clone());
        }
    }
    // Session cookies have no expiry (-1).
    if let Some(expires) = cookie["expires"].as_f64().filter(|e| *e > 0.) {
        param.insert("expires".into(), json!(expires));
    }
    let named = param.get("name").and_then(Value::as_str).is_some_and(|n| !n.is_empty());
    let has_value = param.get("value").and_then(Value::as_str).is_some_and(|v| !v.is_empty());
    (named && has_value).then_some(Value::Object(param))
}

/// Imports the cookies of `profile` in the browser whose user data folder
/// is `user_data` (run by `program`) into the preview's browser `into`.
/// Blocks: call it off the UI thread. Returns how many were imported.
pub(crate) fn import(program: &Path, user_data: &Path, profile: &str, into: &Arc<Browser>) -> Result<usize> {
    let scratch = std::env::temp_dir().join(format!("orbit-cookie-import-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o700));
    }
    let result = (|| {
        copy_profile(user_data, profile, &scratch)?;
        let source = Browser::launch_with_keychain(program, &scratch, 1.)?;
        // The browser answers once it is up.
        let reply = block_on(source.connection().call(None, "Storage.getCookies", json!({})))
            .context("reading the cookies")?;
        source.kill();
        let params: Vec<Value> = reply["cookies"].as_array().into_iter().flatten().filter_map(cookie_param).collect();
        if !params.is_empty() {
            block_on(into.connection().call(None, "Storage.setCookies", json!({ "cookies": params })))
                .context("setting the cookies")?;
        }
        Ok(params.len())
    })();
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// Chromium browsers installed for this user: their name and user data folder.
pub fn sources() -> Vec<(&'static str, PathBuf)> {
    let candidates: Vec<(&'static str, PathBuf)> = if cfg!(target_os = "macos") {
        let base = dirs::home_dir().unwrap_or_default().join("Library/Application Support");
        vec![
            ("Google Chrome", base.join("Google/Chrome")),
            ("Chromium", base.join("Chromium")),
            ("Brave", base.join("BraveSoftware/Brave-Browser")),
            ("Microsoft Edge", base.join("Microsoft Edge")),
        ]
    } else {
        let base = dirs::config_dir().unwrap_or_default();
        vec![
            ("Google Chrome", base.join("google-chrome")),
            ("Chromium", base.join("chromium")),
            ("Brave", base.join("BraveSoftware/Brave-Browser")),
            ("Microsoft Edge", base.join("microsoft-edge")),
        ]
    };
    candidates.into_iter().filter(|(_, dir)| dir.join("Default").is_dir()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_carry_what_setting_them_takes() {
        let cookie = json!({
            "name": "sid", "value": "abc", "domain": ".example.com", "path": "/", "expires": 1.9e9,
            "size": 6, "httpOnly": true, "secure": true, "session": false, "sameSite": "Lax", "priority": "Medium",
            "sourceScheme": "Secure", "sourcePort": 443
        });
        let param = cookie_param(&cookie).unwrap();
        assert_eq!(param["name"], "sid");
        assert_eq!(param["expires"], 1.9e9);
        assert!(param.get("size").is_none() && param.get("session").is_none());
        // A session cookie keeps no expiry; one that couldn't be decrypted is left out.
        assert!(cookie_param(&json!({ "name": "a", "value": "1", "expires": -1 })).unwrap().get("expires").is_none());
        assert!(cookie_param(&json!({ "name": "a", "value": "" })).is_none());
    }

    #[test]
    fn a_profile_without_cookies_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("from/Default/Network")).unwrap();
        assert!(copy_profile(&dir.path().join("from"), "Default", &dir.path().join("to")).is_err());
        std::fs::write(dir.path().join("from/Default/Network/Cookies"), b"db").unwrap();
        std::fs::write(dir.path().join("from/Local State"), b"{}").unwrap();
        copy_profile(&dir.path().join("from"), "Default", &dir.path().join("to")).unwrap();
        assert!(dir.path().join("to/Default/Network/Cookies").exists() && dir.path().join("to/Local State").exists());
    }
}
