//! Links in replies: web addresses open in the browser; paths into the
//! thread's folder open in the in-app file viewer, at their line. A file
//! outside the folder opens with the system. A commit link opens the review
//! on that commit when the thread's repository has it, and a pull request
//! link opens its page here when Settings › Diffs says so.

use std::path::Path;

use gpui_kit::*;

use super::ThreadView;

/// Where a link in a reply leads.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// A web (or mail) address.
    Web(String),
    /// A file of the thread's folder, relative to it, with a line.
    Workspace { path: String, line: Option<u32> },
    /// A file elsewhere on this machine.
    Elsewhere(String),
}

/// Reads a link: `https://…`, `file:///abs/path`, `/abs/path`, `src/a.rs`,
/// with an optional line as `#L42`, `#42` or `:42`.
pub fn target(link: &str, root: Option<&Path>) -> Target {
    let link = link.trim();
    let lower = link.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"].iter().any(|p| lower.starts_with(p)) {
        return Target::Web(link.to_owned());
    }
    // Any other address (`vscode://…`, `ftp://…`) goes to the system, as
    // every link did before; only `file://` and bare paths are files.
    if let Some((scheme, _)) = lower.split_once("://")
        && scheme != "file"
        && scheme.len() > 1
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return Target::Web(link.to_owned());
    }
    let raw = link.strip_prefix("file://").unwrap_or(link);
    let (path, line) = split_line(raw);
    let path = percent_decode(path);
    let absolute = path.starts_with('/') || path.chars().nth(1) == Some(':');
    if !absolute {
        return Target::Workspace { path: path.trim_start_matches("./").to_owned(), line };
    }
    match root.and_then(|r| Path::new(&path).strip_prefix(r).ok()) {
        Some(rel) => Target::Workspace { path: rel.to_string_lossy().replace('\\', "/"), line },
        None => Target::Elsewhere(path),
    }
}

fn split_line(raw: &str) -> (&str, Option<u32>) {
    if let Some((path, frag)) = raw.rsplit_once('#') {
        let digits = frag.trim_start_matches(['L', 'l']).split(['-', 'C', 'c']).next().unwrap_or("");
        return (path, digits.parse().ok());
    }
    match raw.rsplit_once(':') {
        Some((path, line)) if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) && path.len() > 1 => (path, line.parse().ok()),
        _ => (raw, None),
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl ThreadView {
    /// Follows a link clicked in a reply.
    pub(crate) fn open_link(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        match crate::review::scopes::forge_link(link) {
            Some(crate::review::scopes::ForgeLink::Commit(sha)) => {
                crate::review::open_commit_link(self.app.clone(), self.id, sha, link.to_owned(), window, cx);
                return;
            }
            Some(crate::review::scopes::ForgeLink::PullRequest(number)) if crate::prefs::get(cx).review.prs_in_app => {
                let project = self.app.read(cx).state().threads.get(&self.id).and_then(|t| t.project);
                if let Some(workspace) = self.workspace.upgrade() {
                    workspace.update(cx, |w, cx| w.open_pull_request(project, number, window, cx));
                    return;
                }
            }
            _ => {}
        }
        match target(link, self.root.as_deref()) {
            Target::Web(url) => cx.open_url(&url),
            Target::Workspace { path, line } => {
                self.panels.files.update(cx, |files, cx| files.open_file(&path, line, window, cx));
                self.sync_dock_shell(cx);
                cx.notify();
            }
            Target::Elsewhere(path) => cx.open_url(&format!("file://{path}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Target, target};
    use std::path::Path;

    #[test]
    fn links_lead_to_the_web_the_viewer_or_the_system() {
        let root = Some(Path::new("/home/me/repo"));
        assert_eq!(target("https://example.com/a#b", root), Target::Web("https://example.com/a#b".into()));
        assert_eq!(target("src/cart/shipping.ts#L42", root), Target::Workspace { path: "src/cart/shipping.ts".into(), line: Some(42) });
        assert_eq!(target("./src/a.rs:7", root), Target::Workspace { path: "src/a.rs".into(), line: Some(7) });
        assert_eq!(target("file:///home/me/repo/src/a%20b.rs", root), Target::Workspace { path: "src/a b.rs".into(), line: None });
        assert_eq!(target("/home/me/repo/README.md#L3-L9", root), Target::Workspace { path: "README.md".into(), line: Some(3) });
        assert_eq!(target("/etc/hosts", root), Target::Elsewhere("/etc/hosts".into()));
        assert_eq!(target("vscode://file/home/me/repo/a.rs", root), Target::Web("vscode://file/home/me/repo/a.rs".into()));
    }
}
