//! File paths in replies: reading a link as a file and a line range, the
//! chip label it is drawn with, and finding paths written without a link
//! (in prose, in inline code, Windows paths).

use std::collections::HashMap;

/// A link to a file, with the lines it points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLink {
    /// The path as written (decoded from a `file://` address), without the
    /// position.
    pub path: String,
    /// The first line, from 1.
    pub line: Option<u32>,
    /// The last line of a range (`:12-20`, `#L12-L20`).
    pub end_line: Option<u32>,
    /// The column (`:12:5`, `#L12C5`).
    pub column: Option<u32>,
}

/// Names that are files without an extension.
const EXTENSIONLESS: [&str; 16] = [
    "Makefile",
    "Dockerfile",
    "LICENSE",
    "README",
    "CHANGELOG",
    "Gemfile",
    "Rakefile",
    "Procfile",
    "Brewfile",
    "Justfile",
    "justfile",
    "Containerfile",
    "Vagrantfile",
    "CODEOWNERS",
    "Jenkinsfile",
    "Podfile",
];

/// Where absolute paths in prose usually start; other absolute-looking
/// words (`/api/users`, `/s`) link only with a line (`:12`).
const POSIX_ROOTS: [&str; 16] = [
    "/Users/", "/home/", "/tmp/", "/var/", "/etc/", "/opt/", "/mnt/", "/Volumes/", "/private/", "/root/", "/usr/", "/bin/",
    "/srv/", "/workspace/", "/workspaces/", "/nix/",
];

/// `name` has a file extension (`.ts`, `.d.ts`, `.tar.gz`).
fn has_extension(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((stem, ext)) => !stem.is_empty() && !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
        None => false,
    }
}

fn file_shaped(name: &str) -> bool {
    has_extension(name) || EXTENSIONLESS.contains(&name)
}

/// The basename of `path` (either slash).
pub fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(trimmed)
}

/// Splits a position off the end of `raw`: `:12`, `:12:5`, `:12-20`,
/// `#L12`, `#L12-L20`, `#L12C5`.
fn split_position(raw: &str) -> (&str, Option<u32>, Option<u32>, Option<u32>) {
    if let Some((path, frag)) = raw.rsplit_once('#') {
        let frag = frag.strip_prefix(['L', 'l']).unwrap_or("");
        if !frag.is_empty() {
            let (start, rest) = frag.split_at(frag.find(|c: char| !c.is_ascii_digit()).unwrap_or(frag.len()));
            if let Ok(line) = start.parse() {
                let rest = rest.to_ascii_uppercase();
                if let Some(col) = rest.strip_prefix('C') {
                    return (path, Some(line), None, col.parse().ok());
                }
                if let Some(end) = rest.strip_prefix('-') {
                    return (path, Some(line), end.trim_start_matches('L').parse().ok(), None);
                }
                if rest.is_empty() {
                    return (path, Some(line), None, None);
                }
            }
        }
        return (raw, None, None, None);
    }
    // `:12`, `:12:5`, `:12-20`, read from the end.
    let mut parts = raw.rsplitn(3, ':');
    let last = parts.next().unwrap_or("");
    if last.len() == raw.len() {
        // No colon: nothing to split (a bare `12` or `3-4` is not a path).
        return (raw, None, None, None);
    }
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    if let Some((a, b)) = last.split_once('-')
        && digits(a)
        && digits(b)
    {
        let path = &raw[..raw.len() - last.len() - 1];
        if path.len() > 1 {
            return (path, a.parse().ok(), b.parse().ok(), None);
        }
    }
    if digits(last) {
        let before = &raw[..raw.len() - last.len() - 1];
        if let Some((path, line)) = before.rsplit_once(':')
            && digits(line)
            && path.len() > 1
        {
            return (path, line.parse().ok(), None, last.parse().ok());
        }
        if before.len() > 1 && !before.ends_with(':') {
            return (before, last.parse().ok(), None, None);
        }
    }
    (raw, None, None, None)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len() + 1
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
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

/// Whether `path` starts at a drive (`C:\`, `C:/`) or a share (`\\host\x`).
pub fn is_windows_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')) || path.starts_with("\\\\")
}

/// Reads a link destination as a file link: `src/a.ts`, `./a.ts:12`,
/// `/abs/a.rs#L3-L9`, `file:///abs/a%20b.rs`, `C:\repo\a.ts:4`. Web, mail,
/// in-page (`#…`), thread and other scheme links are not files.
pub fn file_link(url: &str) -> Option<FileLink> {
    let url = url.trim();
    if url.is_empty() || url.starts_with('#') || url.starts_with("//") {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    let raw = if let Some(rest) = url.strip_prefix("file://").or_else(|| (lower.starts_with("file://")).then(|| &url[7..])) {
        percent_decode(rest)
    } else {
        if !is_windows_absolute(url)
            && let Some(colon) = url.find(':')
        {
            let scheme = &url[..colon];
            let slash = url.find('/').unwrap_or(usize::MAX);
            if colon < slash && !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
                // A scheme (`https:`, `mailto:`, `orbit:`), unless it is a
                // file name with a line (`a.rs:12`).
                let after = &url[colon + 1..];
                if !(has_extension(scheme) || EXTENSIONLESS.contains(&scheme)) || !after.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    return None;
                }
            }
        }
        percent_decode(url)
    };
    let (path, line, end_line, column) = split_position(&raw);
    let path = path.trim();
    if path.is_empty() || path.contains(['\n', '<', '>']) {
        return None;
    }
    Some(FileLink { path: path.to_owned(), line, end_line, column })
}

/// The chip's label: `a.ts`, `a.ts · src`, `a.ts · L12–20`, `a.ts · L4:C2`.
/// `suffix` tells apart files of the same name in one reply.
pub fn label(link: &FileLink, suffix: Option<&str>) -> String {
    let mut parts = vec![basename(&link.path).to_owned()];
    if let Some(s) = suffix.filter(|s| !s.is_empty()) {
        parts.push(s.to_owned());
    }
    if let Some(line) = link.line {
        parts.push(match (link.end_line, link.column) {
            (Some(end), _) if end != line => format!("L{line}–{end}"),
            (_, Some(col)) => format!("L{line}:C{col}"),
            _ => format!("L{line}"),
        });
    }
    parts.join(" · ")
}

/// For paths that share a basename, the shortest run of parent folders that
/// tells each apart (`server`, `web/src`); paths with a unique name get none.
pub fn parent_suffixes<'a>(paths: impl IntoIterator<Item = &'a str>) -> HashMap<String, String> {
    let mut groups: HashMap<String, Vec<String>> = HashMap::new();
    for p in paths {
        let norm = p.replace('\\', "/");
        let group = groups.entry(basename(&norm).to_owned()).or_default();
        if !group.contains(&norm) {
            group.push(norm);
        }
    }
    let mut out = HashMap::new();
    for group in groups.values().filter(|g| g.len() > 1) {
        let parents: Vec<Vec<&str>> = group
            .iter()
            .map(|p| {
                let mut segs: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
                segs.pop();
                segs
            })
            .collect();
        for (ix, segs) in parents.iter().enumerate() {
            let mut chosen = segs.join("/");
            for depth in 1..=segs.len() {
                let suffix = &segs[segs.len() - depth..];
                let unique = parents.iter().enumerate().all(|(j, other)| j == ix || other.len() < depth || other[other.len() - depth..] != *suffix);
                if unique {
                    chosen = suffix.join("/");
                    break;
                }
            }
            out.insert(group[ix].clone(), chosen);
        }
    }
    out
}

/// Characters that end a path written in prose when they close it.
fn trailing_punct(c: char) -> bool {
    matches!(c, '.' | ',' | ';' | '!' | '?' | ':' | '。' | '、' | '，' | '；' | '：')
}

/// Trims sentence punctuation and unbalanced closing brackets off a path
/// candidate.
fn trim_candidate(s: &str) -> &str {
    let mut parens: i32 = s.matches('(').count() as i32 - s.matches(')').count() as i32;
    let mut brackets: i32 = s.matches('[').count() as i32 - s.matches(']').count() as i32;
    let mut end = s.len();
    while let Some(c) = s[..end].chars().next_back() {
        if c == ')' && parens < 0 {
            parens += 1;
        } else if c == ']' && brackets < 0 {
            brackets += 1;
        } else if !trailing_punct(c) {
            break;
        }
        end -= c.len_utf8();
    }
    &s[..end]
}

fn has_position(path: &str) -> bool {
    let (_, line, _, _) = split_position(path);
    line.is_some()
}

/// Whether the candidate at `at` in `text` starts a word (after a space,
/// an opening bracket or a quote).
fn starts_word(text: &str, at: usize) -> bool {
    text[..at].chars().next_back().is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '“' | '‘' | '（'))
}

/// Absolute paths written in prose (`/Users/me/repo/src/a.ts:42`,
/// `C:\repo\a.ts`), as byte ranges of `text`. A path ends at whitespace, so
/// one with a space in it is not linked.
pub fn prose_paths(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        let c = bytes[i];
        let posix = c == b'/' && bytes.get(i + 1).is_some_and(|b| *b != b'/');
        let windows = c.is_ascii_alphabetic() && is_windows_absolute(&text[i..]);
        if (posix || windows) && starts_word(text, i) {
            let end = text[i..].find(|ch: char| ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '`' | '|')).map_or(text.len(), |e| i + e);
            let cand = trim_candidate(&text[i..end]);
            let ok = if posix {
                (POSIX_ROOTS.iter().any(|r| cand.starts_with(r)) || has_position(cand)) && {
                    let (p, ..) = split_position(cand);
                    has_position(cand) || file_shaped(basename(p))
                } && !cand.ends_with('/')
            } else {
                let (p, ..) = split_position(cand);
                file_shaped(basename(p)) || has_position(cand)
            };
            if ok && cand.len() > 1 {
                out.push(i..i + cand.len());
                i += cand.len();
                continue;
            }
            i = end.max(i + 1);
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

/// Looks like a host name (`github.com`, `api.example.org`).
fn hostname(segment: &str) -> bool {
    let Some((_, tld)) = segment.rsplit_once('.') else { return false };
    let tlds = ["com", "org", "net", "io", "dev", "app", "ai", "co", "edu", "gov", "sh", "me", "us", "uk", "de", "fr", "xyz", "cloud", "so"];
    segment.contains('.') && tlds.contains(&tld.to_ascii_lowercase().as_str())
}

/// The path inline code names, when it is a path (`src/a.ts`, `./run.sh`,
/// `a.rs:12`, `/abs/x.py`): what to link it to.
pub fn inline_code_path(code: &str) -> Option<String> {
    let t = code.trim();
    if t.is_empty() || t.contains(['`', '<', '>', '*', '?', '{', '}', '$', '=', '(', ')', ',', ';', '"', '\'']) || t.chars().any(char::is_whitespace) {
        return None;
    }
    if t.contains("://") || t.starts_with("//") || t.starts_with('-') || t.starts_with('@') {
        return None;
    }
    let candidate = if is_windows_absolute(t) { t.to_owned() } else { t.replace('\\', "/") };
    let (bare, line, ..) = split_position(&candidate);
    let positioned = line.is_some();
    if !positioned && !candidate.contains('/') {
        return None;
    }
    if bare.split(['/', '\\']).any(|s| s == "..." || s == "…" || s.starts_with("...")) {
        return None;
    }
    let explicit = bare.starts_with("./") || bare.starts_with("../") || bare.starts_with("~/") || bare.starts_with('/') || is_windows_absolute(bare);
    let name = basename(bare);
    if !explicit {
        if bare.ends_with('/') {
            return None;
        }
        let first = bare.split('/').next().unwrap_or(bare);
        if hostname(first) {
            return None;
        }
        // `1.2.3`, `v0.4.1`: versions, not files.
        if name.chars().next().is_some_and(|c| c.is_ascii_digit() || c == 'v') && name.chars().filter(|c| *c == '.').count() >= 1 && name.trim_start_matches('v').chars().all(|c| c.is_ascii_digit() || c == '.') {
            return None;
        }
    }
    if !file_shaped(name) && !(explicit && positioned) {
        return None;
    }
    Some(candidate)
}

/// What kind of file a name is, for the chip's icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Code,
    Image,
    Text,
    Data,
    Config,
    Archive,
    Folder,
    Other,
}

/// The kind of `name`, from its extension.
pub fn file_kind(name: &str) -> FileKind {
    if name.ends_with('/') || name.ends_with('\\') {
        return FileKind::Folder;
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "rb" | "java" | "kt" | "swift" | "c" | "h" | "cc" | "cpp" | "hpp" | "cs"
        | "php" | "lua" | "ex" | "exs" | "zig" | "sh" | "bash" | "zsh" | "fish" | "ps1" | "sql" | "css" | "scss" | "html" | "vue" | "svelte" | "dart"
        | "scala" | "hs" | "ml" | "clj" | "erl" | "r" | "m" | "mm" => FileKind::Code,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif" | "tiff" => FileKind::Image,
        "md" | "mdx" | "txt" | "rst" | "adoc" | "org" | "log" => FileKind::Text,
        "json" | "jsonl" | "csv" | "tsv" | "xml" | "parquet" | "db" | "sqlite" => FileKind::Data,
        "toml" | "yaml" | "yml" | "ini" | "env" | "lock" | "cfg" | "conf" | "properties" => FileKind::Config,
        "zip" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "7z" | "rar" => FileKind::Archive,
        _ if EXTENSIONLESS.contains(&name) => FileKind::Config,
        _ => FileKind::Other,
    }
}

/// What kind of media a link or image source points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Audio,
    Video,
}

/// The media kind of `src`, from its extension (query and fragment dropped).
pub fn media_kind(src: &str) -> Option<MediaKind> {
    let path = src.split(['?', '#']).next().unwrap_or(src);
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "avif" => Some(MediaKind::Image),
        "mp3" | "wav" | "ogg" | "oga" | "flac" | "m4a" | "aac" | "opus" => Some(MediaKind::Audio),
        "mp4" | "webm" | "mov" | "m4v" | "mkv" | "ogv" => Some(MediaKind::Video),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_numbers_and_ranges_without_a_colon_do_not_panic() {
        for raw in ["1", "12", "3-4", "", "-", "a"] {
            assert_eq!(split_position(raw), (raw, None, None, None), "{raw:?}");
        }
        assert_eq!(split_position("src/a.rs:12"), ("src/a.rs", Some(12), None, None));
        assert_eq!(split_position("src/a.rs:12-20"), ("src/a.rs", Some(12), Some(20), None));
    }

    fn link(path: &str, line: Option<u32>, end: Option<u32>, col: Option<u32>) -> Option<FileLink> {
        Some(FileLink { path: path.into(), line, end_line: end, column: col })
    }

    #[test]
    fn links_read_as_files_with_their_lines() {
        assert_eq!(file_link("src/a.ts"), link("src/a.ts", None, None, None));
        assert_eq!(file_link("src/a.ts:12"), link("src/a.ts", Some(12), None, None));
        assert_eq!(file_link("src/a.ts:12:5"), link("src/a.ts", Some(12), None, Some(5)));
        assert_eq!(file_link("src/a.ts:12-20"), link("src/a.ts", Some(12), Some(20), None));
        assert_eq!(file_link("/abs/a.rs#L3-L9"), link("/abs/a.rs", Some(3), Some(9), None));
        assert_eq!(file_link("/abs/a.rs#L3C2"), link("/abs/a.rs", Some(3), None, Some(2)));
        assert_eq!(file_link("file:///abs/a%20b.rs"), link("/abs/a b.rs", None, None, None));
        assert_eq!(file_link("C:\\repo\\a.ts:4"), link("C:\\repo\\a.ts", Some(4), None, None));
        assert_eq!(file_link("main.rs:7"), link("main.rs", Some(7), None, None));
        for web in ["https://example.com/a.ts", "mailto:a@b.c", "#section", "orbit://thread/thr_1", "orbit:kbd", "//cdn.x/a.js"] {
            assert_eq!(file_link(web), None, "{web}");
        }
    }

    #[test]
    fn chips_name_the_file_its_folder_and_lines() {
        let l = file_link("src/server/index.ts:12-20").unwrap();
        assert_eq!(label(&l, Some("server")), "index.ts · server · L12–20");
        assert_eq!(label(&file_link("a.rs:4:2").unwrap(), None), "a.rs · L4:C2");
        let s = parent_suffixes(["apps/web/src/index.ts", "apps/server/src/index.ts", "README.md"]);
        assert_eq!(s.get("apps/web/src/index.ts").map(String::as_str), Some("web/src"));
        assert_eq!(s.get("apps/server/src/index.ts").map(String::as_str), Some("server/src"));
        assert_eq!(s.get("README.md"), None);
    }

    #[test]
    fn paths_in_prose_are_found_where_they_are_files() {
        let text = "See /Users/me/repo/src/a.ts:42, then (/home/x/b.rs). Not /api/users or /s. C:\\repo\\c.ts too.";
        let found: Vec<&str> = prose_paths(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, ["/Users/me/repo/src/a.ts:42", "/home/x/b.rs", "C:\\repo\\c.ts"]);
        assert!(prose_paths("https://x.com/Users/a.ts and a/Users/b.ts").is_empty());
        assert!(prose_paths("/Users/me/Library/Application").is_empty());
    }

    #[test]
    fn inline_code_links_only_when_it_is_a_path() {
        assert_eq!(inline_code_path("src/a.ts").as_deref(), Some("src/a.ts"));
        assert_eq!(inline_code_path("./run.sh").as_deref(), Some("./run.sh"));
        assert_eq!(inline_code_path("a.rs:12").as_deref(), Some("a.rs:12"));
        assert_eq!(inline_code_path("crates/x/Cargo.toml").as_deref(), Some("crates/x/Cargo.toml"));
        assert_eq!(inline_code_path("docker/Dockerfile").as_deref(), Some("docker/Dockerfile"));
        for not in ["cargo test", "github.com/o/r", "a.b", "v1.2.3", "src/", "x/...", "foo()", "https://a.com/b.ts", "--flag"] {
            assert_eq!(inline_code_path(not), None, "{not}");
        }
    }

    #[test]
    fn kinds_follow_the_extension() {
        assert_eq!(file_kind("a.rs"), FileKind::Code);
        assert_eq!(file_kind("Cargo.toml"), FileKind::Config);
        assert_eq!(file_kind("shot.PNG"), FileKind::Image);
        assert_eq!(media_kind("https://x/a.mp3?x=1"), Some(MediaKind::Audio));
        assert_eq!(media_kind("clip.webm"), Some(MediaKind::Video));
        assert_eq!(media_kind("a.ts"), None);
    }
}
