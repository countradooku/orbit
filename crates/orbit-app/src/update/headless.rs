//! Updating a headless host from its terminal: `orbit host update` runs
//! `orbit-desktop --orbit-update [version] [--channel c] [--allow-downgrade]
//! [--check]`, which does what the window's updater does (read the
//! channel's manifest, download, check the checksum and the release
//! signature, unpack) without a window, then swaps the installed files
//! (keeping the old ones as `.orbit-old` until the next start is healthy).
//!
//! A version names its own manifest: the channel's manifest address with
//! `{channel}` replaced by `versions/<version>` (see `docs/RELEASING.md`).
//! Installing an older version than this one needs `--allow-downgrade`.

use std::path::Path;

use super::manifest::{self, Channel, Check, Manifest, Release};
use super::{MANIFEST_URL, VERSION, download, install, verify};

/// The flag `orbit host update` starts this program with.
pub const FLAG: &str = "--orbit-update";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub version: Option<String>,
    pub channel: Channel,
    pub allow_downgrade: bool,
    pub check: bool,
}

pub fn parse(args: &[String]) -> Result<Request, String> {
    let mut request = Request::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--channel" => {
                let id = it.next().ok_or("--channel needs stable, beta or nightly")?;
                request.channel = Channel::ALL.into_iter().find(|c| c.id() == id).ok_or_else(|| format!("“{id}” isn't stable, beta or nightly."))?;
            }
            "--allow-downgrade" => request.allow_downgrade = true,
            "--check" => request.check = true,
            version if !version.starts_with('-') && request.version.is_none() => request.version = Some(version.trim_start_matches('v').to_owned()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(request)
}

fn manifest_url(request: &Request) -> String {
    let template = std::env::var("ORBIT_UPDATE_URL").ok().filter(|u| !u.trim().is_empty());
    let template = template.as_deref().unwrap_or(MANIFEST_URL).trim().to_owned();
    match &request.version {
        Some(v) => template.replace("{channel}", &format!("versions/{v}")),
        None => template.replace("{channel}", request.channel.id()),
    }
}

/// What to install for `request` given the manifest found.
pub fn choose(m: Manifest, request: &Request, current: &str, platform: &str) -> Result<Option<Release>, String> {
    let Some(wanted) = &request.version else {
        return match manifest::evaluate(m, request.channel, current, platform)? {
            Check::Available(release) => Ok(Some(*release)),
            Check::UpToDate => Ok(None),
        };
    };
    let offered = semver::Version::parse(m.version.trim()).map_err(|_| format!("The update information names an invalid version “{}”.", m.version))?;
    if offered.to_string() != *wanted {
        return Err(format!("Asked for {wanted}, but the update information is for {offered}."));
    }
    let current = semver::Version::parse(current).map_err(|e| format!("This build’s version is invalid ({e})."))?;
    if offered == current {
        return Ok(None);
    }
    if offered < current && !request.allow_downgrade {
        return Err(format!("{offered} is older than this Orbit ({current}): add --allow-downgrade to go back to it."));
    }
    let artifact = m.platforms.get(platform).cloned().ok_or_else(|| format!("{offered} has no download for {platform}."))?;
    Ok(Some(Release { version: offered, channel: m.channel.unwrap_or(request.channel), notes: m.notes, pub_date: m.pub_date, platform: platform.to_owned(), artifact }))
}

/// Runs the update; returns the process exit code (0: updated or up to
/// date, 1: failed, 2: bad arguments).
pub fn run(args: &[String], data_dir: &Path) -> i32 {
    let request = match parse(args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    match update(&request, data_dir) {
        Ok(said) => {
            println!("{said}");
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

fn update(request: &Request, data_dir: &Path) -> Result<String, String> {
    let layout = install::Layout::current()?;
    let appimage = matches!(layout, install::Layout::AppImage { .. });
    let platform = manifest::platform_key(env!("ORBIT_TARGET"), appimage);
    let text = download::fetch_text(&manifest_url(request))?;
    let Some(release) = choose(manifest::parse(&text)?, request, VERSION, &platform)? else {
        return Ok(format!("Orbit {VERSION} is up to date."));
    };
    let version = release.version.to_string();
    if request.check {
        return Ok(format!("Orbit {version} is available (this is {VERSION}). Run `orbit host update` to install it."));
    }
    let key = verify::release_key().ok_or("This build has no release key, so it can't check an update: install it by hand.")?;
    let updates = install::updates_dir(data_dir);
    let file_name = release.artifact.url.rsplit('/').next().unwrap_or("bundle").split('?').next().unwrap_or("bundle").to_owned();
    let dest = updates.join("downloads").join(format!("{version}-{}", super::sanitize(&file_name)));
    std::fs::create_dir_all(dest.parent().unwrap_or(&dest)).map_err(|e| format!("Couldn’t save the download: {e}"))?;
    println!("Downloading Orbit {version}…");
    download::download(&release.artifact.url, &dest, release.artifact.size, &download::Progress::new())?;
    if let Err(e) = verify::verify_file(&dest, &release.artifact.sha256, &release.artifact.signature, &version, &release.platform, &key) {
        let _ = std::fs::remove_file(&dest);
        return Err(e);
    }
    let staged = updates.join("staged").join(&version);
    let payload = install::stage(&dest, &layout, &staged)?;
    let _ = std::fs::remove_file(&dest);
    let swaps = layout.swaps(&payload)?;
    install::apply_swaps(&swaps)?;
    Ok(format!(
        "Installed Orbit {version} (was {VERSION}); the old files are kept beside the new ones until it starts well. Restart the host to run it."
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::update::manifest::Artifact;

    fn manifest(version: &str) -> Manifest {
        let mut platforms = BTreeMap::new();
        platforms.insert("x86_64-unknown-linux-gnu".to_owned(), Artifact { url: "https://x/y.tar.gz".into(), sha256: "ab".repeat(32), size: None, signature: "s".into() });
        Manifest { version: version.into(), channel: None, pub_date: None, notes: String::new(), platforms, schema: None }
    }

    #[test]
    fn arguments_name_a_version_a_channel_and_whether_to_go_back() {
        let args = |a: &[&str]| parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(args(&[]).unwrap(), Request::default());
        let r = args(&["v0.3.1", "--channel", "beta", "--allow-downgrade"]).unwrap();
        assert_eq!((r.version.as_deref(), r.channel, r.allow_downgrade), (Some("0.3.1"), Channel::Beta, true));
        assert!(args(&["--channel", "weekly"]).is_err());
        assert!(args(&["--nope"]).is_err());
    }

    #[test]
    fn a_named_version_installs_even_backwards_when_allowed() {
        let platform = "x86_64-unknown-linux-gnu";
        let newest = choose(manifest("0.5.0"), &Request::default(), "0.4.0", platform).unwrap();
        assert_eq!(newest.unwrap().version.to_string(), "0.5.0");
        assert!(choose(manifest("0.4.0"), &Request::default(), "0.4.0", platform).unwrap().is_none());
        let older = Request { version: Some("0.3.0".into()), ..Default::default() };
        assert!(choose(manifest("0.3.0"), &older, "0.4.0", platform).unwrap_err().contains("--allow-downgrade"));
        let allowed = Request { allow_downgrade: true, ..older };
        assert_eq!(choose(manifest("0.3.0"), &allowed, "0.4.0", platform).unwrap().unwrap().version.to_string(), "0.3.0");
        assert!(choose(manifest("0.3.1"), &allowed, "0.4.0", platform).unwrap_err().contains("Asked for 0.3.0"));
        assert!(manifest_url(&allowed).contains("versions/0.3.0"));
    }
}
