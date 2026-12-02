//! Links in replies: web addresses open in the browser; paths into the
//! thread's folder open in the in-app file viewer, at their line. A file
//! outside the folder opens with the system. A commit link opens the review
//! on that commit when the thread's repository has it, and a pull request
//! link opens its page here when Settings › Diffs says so.

use std::path::{Path, PathBuf};

use gpui_kit::*;

use super::ThreadView;
use crate::files::DraggedPath;

/// Where a link in a reply leads.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// Another thread (`orbit://thread/<id>`): opened here, not through the
    /// system.
    Thread(orbit_proto::ThreadId),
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
    if let Some(id) = lower.strip_prefix("orbit://thread/").and_then(|rest| rest.trim_end_matches('/').parse().ok()) {
        return Target::Thread(id);
    }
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

/// What a file link drags: inside the window, its path (relative to the
/// thread's folder, or absolute outside it; onto the composer it is a
/// mention), and out of it, the file it names when that can be told.
/// `None` for anything but a file.
pub(crate) fn dragged(link: &str, root: Option<&Path>) -> Option<(DraggedPath, Option<PathBuf>)> {
    match target(link, root) {
        Target::Workspace { path, .. } if !path.is_empty() => {
            let file = root.map(|r| r.join(path.trim_end_matches('/').replace('/', std::path::MAIN_SEPARATOR_STR)));
            Some((DraggedPath { is_dir: path.ends_with('/'), path }, file))
        }
        Target::Elsewhere(path) => Some((DraggedPath { path: path.clone(), is_dir: false }, Some(PathBuf::from(path)))),
        _ => None,
    }
}

/// The web and thread addresses a reply links to, in order, each once:
/// Markdown link targets, `<…>` autolinks and bare `https://` addresses.
pub fn reply_links(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |url: &str| {
        let url = url.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '"']);
        let lower = url.to_ascii_lowercase();
        let web = ["http://", "https://", "orbit://thread/"].iter().any(|p| lower.starts_with(p));
        if web && url.len() > 8 && !out.iter().any(|u| u == url) {
            out.push(url.to_owned());
        }
    };
    for (at, _) in text.match_indices("](") {
        let rest = &text[at + 2..];
        if let Some(end) = rest.find(')') {
            push(rest[..end].split_whitespace().next().unwrap_or(""));
        }
    }
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '[' | ']' | '`')) {
        push(word);
    }
    out
}

/// A pull request's or issue's key on its host, from its address:
/// `#12` (GitHub, Gitea, Forgejo), `!12` (a GitLab merge request).
pub fn forge_key(url: &str) -> Option<(orbit_proto::LinkKind, String)> {
    use orbit_proto::LinkKind;
    let path = url.split_once("://")?.1.split(['?', '#']).next()?;
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    let number = parts.last().filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))?;
    match parts.get(parts.len().checked_sub(2)?).copied()? {
        "pull" | "pulls" => Some((LinkKind::PullRequest, format!("#{number}"))),
        "merge_requests" => Some((LinkKind::PullRequest, format!("!{number}"))),
        "issues" => Some((LinkKind::Issue, format!("#{number}"))),
        _ => None,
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
            // Beside the thread, on the part the address points at (its
            // changes, a comment), whichever repository it is in.
            Some(crate::review::scopes::ForgeLink::PullRequest(_))
                if crate::prefs::get(cx).review.prs_in_app && crate::forge::docked_pull_request(link).is_some() =>
            {
                self.open_pull_request_beside(link, window, cx);
                return;
            }
            _ => {}
        }
        match target(link, self.root.as_deref()) {
            Target::Thread(id) => cx.emit(super::ThreadViewEvent::Open(id)),
            // Settings › Chat › Open links: the system's browser, or the
            // preview beside the thread (web pages only; mail goes to the
            // system).
            Target::Web(url) => {
                let preview = crate::prefs::get(cx).link_target == crate::prefs::LinkTarget::Preview
                    && ["http://", "https://"].iter().any(|p| url.to_ascii_lowercase().starts_with(p));
                self.open_web(&url, preview, window, cx);
            }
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
    use super::{Target, dragged, forge_key, reply_links, target};
    use std::path::{Path, PathBuf};

    #[test]
    fn a_file_link_drags_as_its_path_and_its_file() {
        let root = Some(Path::new("/home/me/repo"));
        let (drag, file) = dragged("src/cart/shipping.ts#L42", root).unwrap();
        assert_eq!((drag.path.as_str(), drag.is_dir), ("src/cart/shipping.ts", false));
        assert_eq!(file, Some(Path::new("/home/me/repo").join("src").join("cart").join("shipping.ts")));
        let (drag, file) = dragged("docs/", root).unwrap();
        assert_eq!((drag.path.as_str(), drag.is_dir), ("docs/", true));
        assert_eq!(file, Some(Path::new("/home/me/repo").join("docs")));
        // Outside the folder: the absolute path, both ways.
        let (drag, file) = dragged("/etc/hosts", root).unwrap();
        assert_eq!((drag.path.as_str(), file), ("/etc/hosts", Some(PathBuf::from("/etc/hosts"))));
        // No folder known: it drags in the window only.
        assert_eq!(dragged("src/a.rs", None).unwrap().1, None);
        assert!(dragged("https://example.com/a", root).is_none());
        assert!(dragged("orbit://thread/thr_1f", root).is_none());
    }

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
        assert_eq!(target("orbit://thread/thr_1f/", root), Target::Thread(orbit_proto::ThreadId(0x1f)));
    }

    #[test]
    fn a_reply_s_links_are_found_once_each() {
        let text = "See [the PR](https://github.com/o/r/pull/12 \"title\") and https://github.com/o/r/pull/12, \
                    <https://example.com/a>, also orbit://thread/thr_2 and `https://in.code/x`.";
        assert_eq!(
            reply_links(text),
            vec!["https://github.com/o/r/pull/12", "https://example.com/a", "orbit://thread/thr_2", "https://in.code/x"]
        );
    }

    #[test]
    fn pull_requests_and_issues_are_read_from_their_addresses() {
        use orbit_proto::LinkKind;
        assert_eq!(forge_key("https://github.com/o/r/pull/12"), Some((LinkKind::PullRequest, "#12".into())));
        assert_eq!(forge_key("https://github.com/o/r/pull/12/files#diff"), None);
        assert_eq!(forge_key("https://gitlab.com/g/p/-/merge_requests/7"), Some((LinkKind::PullRequest, "!7".into())));
        assert_eq!(forge_key("https://codeberg.org/o/r/issues/3?x=1"), Some((LinkKind::Issue, "#3".into())));
        assert_eq!(forge_key("https://example.com/a/12"), None);
    }
}
