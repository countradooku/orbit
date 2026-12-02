//! Publishing a local repository: creating it on GitHub (`gh`) or GitLab
//! (`glab`), adding it as `origin` with the address the user chose (SSH or
//! HTTPS) and pushing the branch.

use std::path::Path;

use orbit_proto::{ForgeKind, NewRemoteRepo};

use super::cmd::{Opts, args, failed};
use super::{Git, GitError, Result};

/// A repository name a host accepts: letters, digits, `-`, `_` and `.`.
pub fn repo_name_error(name: &str) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Some("Give the repository a name.");
    }
    if name.len() > 100 {
        return Some("That name is too long.");
    }
    if name == "." || name == ".." || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Some("Use letters, digits, - _ and . only.");
    }
    None
}

/// The web address and the two clone addresses of a new repository, read
/// from `gh repo view --json` or `glab repo view -F json`.
fn addresses(json: &str, host: ForgeKind) -> Option<(String, String, String)> {
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
    let value: sonic_rs::Value = sonic_rs::from_str(json).ok()?;
    let object = value.as_object()?;
    let get = |key: &str| object.get(&key).and_then(|v| v.as_str()).map(str::to_owned);
    match host {
        ForgeKind::GitLab => Some((get("web_url")?, get("ssh_url_to_repo")?, get("http_url_to_repo")?)),
        _ => {
            let web = get("url")?;
            Some((web.clone(), get("sshUrl")?, format!("{web}.git")))
        }
    }
}

impl Git {
    /// [`orbit_proto::GitCommand::PublishRepo`]: creates the repository,
    /// adds it as `origin` and pushes the current branch. Returns its web
    /// address.
    pub async fn publish_repo(&self, repo: &Path, spec: &NewRemoteRepo, on_line: super::OnLine<'_>) -> Result<String> {
        if let Some(why) = repo_name_error(&spec.name) {
            return Err(GitError::Invalid(why.into()));
        }
        let info = self.repo(repo).await?;
        let root = info.root.clone();
        let remotes = String::from_utf8_lossy(&self.git(&root, ["remote"]).await?).into_owned();
        if remotes.lines().any(|r| r.trim() == "origin") {
            return Err(GitError::Invalid("This repository already has an origin remote.".into()));
        }
        let name = spec.name.trim();
        let full = if spec.owner.trim().is_empty() { name.to_owned() } else { format!("{}/{name}", spec.owner.trim()) };
        let visibility = if spec.private { "--private" } else { "--public" };
        let (program, label, create, view): (_, &'static str, Vec<String>, Vec<String>) = match spec.host {
            ForgeKind::GitHub => {
                let gh = crate::provider::process::resolve_binary("gh", self.inner.cfg.gh.as_deref(), &[]).ok_or(GitError::NotInstalled("gh"))?;
                let mut create = vec!["repo".into(), "create".into(), full.clone(), visibility.into()];
                if !spec.description.trim().is_empty() {
                    create.extend(["--description".into(), spec.description.trim().into()]);
                }
                let view = vec!["repo".into(), "view".into(), full.clone(), "--json".into(), "url,sshUrl".into()];
                (gh, "gh", create, view)
            }
            ForgeKind::GitLab => {
                let glab = crate::provider::process::resolve_binary("glab", None, &[]).ok_or(GitError::NotInstalled("glab"))?;
                let mut create = vec!["repo".into(), "create".into(), full.clone(), visibility.into(), "--defaultBranch".into(), "main".into()];
                if !spec.description.trim().is_empty() {
                    create.extend(["--description".into(), spec.description.trim().into()]);
                }
                let view = vec!["repo".into(), "view".into(), full.clone(), "-F".into(), "json".into()];
                (glab, "glab", create, view)
            }
            other => return Err(GitError::Invalid(format!("Orbit can’t create repositories on {} yet.", other.label()))),
        };
        on_line(&format!("Creating {full} on {}", spec.host.label()));
        // Run away from the checkout, so the CLI adds no remote of its own.
        let neutral = self.inner.cfg.data_dir.clone();
        let out = self.exec(label, &program, &neutral, args(&create), Opts::default()).await?;
        if !out.ok() {
            return Err(failed(label, &args(&create), &out));
        }
        let out = self.exec(label, &program, &neutral, args(&view), Opts::default()).await?;
        if !out.ok() {
            return Err(failed(label, &args(&view), &out));
        }
        let (web, ssh, https) =
            addresses(&out.stdout_text(), spec.host).ok_or_else(|| GitError::Invalid("The host didn’t say where the new repository is.".into()))?;
        let url = if spec.ssh { ssh } else { https };
        self.git(&root, ["remote", "add", "origin", url.as_str()]).await?;
        on_line("Pushing");
        self.push_with(&root, on_line).await?;
        Ok(web)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_what_hosts_accept() {
        assert_eq!(repo_name_error("orbit-site"), None);
        assert_eq!(repo_name_error("my.app_2"), None);
        for bad in ["", " ", "..", "a b", "a/b", "ünï"] {
            assert!(repo_name_error(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn addresses_are_read_from_each_cli() {
        let gh = r#"{"sshUrl":"git@github.com:me/app.git","url":"https://github.com/me/app"}"#;
        assert_eq!(
            addresses(gh, ForgeKind::GitHub),
            Some(("https://github.com/me/app".into(), "git@github.com:me/app.git".into(), "https://github.com/me/app.git".into()))
        );
        let glab = r#"{"web_url":"https://gitlab.com/g/app","ssh_url_to_repo":"git@gitlab.com:g/app.git","http_url_to_repo":"https://gitlab.com/g/app.git"}"#;
        assert_eq!(addresses(glab, ForgeKind::GitLab).map(|a| a.1), Some("git@gitlab.com:g/app.git".into()));
        assert_eq!(addresses("{}", ForgeKind::GitHub), None);
    }
}
