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
use crate::cookie_import::{Scratch, cookie_param, copy_profile};

/// Imports the cookies of `profile` in the browser whose user data folder
/// is `user_data` (run by `program`) into the preview's browser `into`.
/// Blocks: call it off the UI thread. Returns how many were imported.
pub(crate) fn import(program: &Path, user_data: &Path, profile: &str, into: &Arc<Browser>) -> Result<usize> {
    let scratch = Scratch::new()?;
    copy_profile(user_data, profile, &scratch.0)?;
    let source = Browser::launch_with_keychain(program, &scratch.0, 1.)?;
    // The browser answers once it is up.
    let reply =
        block_on(source.connection().call(None, "Storage.getCookies", json!({}))).context("reading the cookies")?;
    source.kill();
    let params: Vec<Value> = reply["cookies"].as_array().into_iter().flatten().filter_map(cookie_param).collect();
    if !params.is_empty() {
        block_on(into.connection().call(None, "Storage.setCookies", json!({ "cookies": params })))
            .context("setting the cookies")?;
    }
    Ok(params.len())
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
