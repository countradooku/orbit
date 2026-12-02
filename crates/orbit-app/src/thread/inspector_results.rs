//! What the inspector reads out of a tool's output besides its text: the
//! results of a search (files and lines from Grep and Glob, pages from a web
//! search) as a list to open, and the images a tool returned (an MCP tool's
//! screenshot) drawn as pictures.

use orbit_proto::*;

/// One hit of a file search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHit {
    pub path: String,
    pub line: Option<u32>,
    pub text: String,
}

/// One page of a web search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebHit {
    pub title: String,
    pub url: String,
}

/// At most this many results are listed.
pub const MAX_RESULTS: usize = 200;

/// A file search's hits: `path:line:text` (Grep's content mode), or one path
/// per line (Glob, Grep's files mode). Lines that are neither are skipped.
pub fn file_hits(call: &ToolCall) -> Vec<FileHit> {
    if call.kind != ToolKind::Search {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in call.output.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if out.len() == MAX_RESULTS {
            break;
        }
        let mut parts = line.splitn(3, ':');
        let first = parts.next().unwrap_or_default();
        // A Windows drive letter is part of the path.
        let (path, rest) = if first.len() == 1 && line.chars().nth(1) == Some(':') {
            let after = &line[2..];
            let mut p = after.splitn(3, ':');
            (format!("{first}:{}", p.next().unwrap_or_default()), (p.next(), p.next()))
        } else {
            (first.to_owned(), (parts.next(), parts.next()))
        };
        match rest {
            (Some(n), text) if n.parse::<u32>().is_ok() => {
                out.push(FileHit { path, line: n.parse().ok(), text: text.unwrap_or_default().trim().to_owned() })
            }
            (None, _) if looks_like_path(&path) => out.push(FileHit { path, line: None, text: String::new() }),
            _ => {}
        }
    }
    out
}

fn looks_like_path(text: &str) -> bool {
    !text.contains(char::is_whitespace) && (text.contains('/') || text.contains('\\') || text.contains('.')) && !text.starts_with("Found")
}

/// A web search's pages: `{"title": …, "url": …}` objects anywhere in the
/// output (Claude Code's WebSearch lists them as JSON).
pub fn web_hits(call: &ToolCall) -> Vec<WebHit> {
    if call.kind != ToolKind::Web && !call.name.to_ascii_lowercase().contains("search") {
        return Vec::new();
    }
    let mut out: Vec<WebHit> = Vec::new();
    let text = &call.output;
    let mut from = 0;
    while let Some(at) = text[from..].find("\"url\"") {
        let at = from + at;
        from = at + 5;
        let Some(url) = string_after(&text[at + 5..]) else { continue };
        // The title is the nearest "title" before or after, within the object.
        let start = text[..at].rfind('{').unwrap_or(0);
        let end = text[at..].find('}').map_or(text.len(), |e| at + e);
        let object = &text[start..end];
        let title = object.find("\"title\"").and_then(|t| string_after(&object[t + 7..])).unwrap_or_else(|| url.clone());
        if url.starts_with("http") && !out.iter().any(|h| h.url == url) {
            out.push(WebHit { title, url });
        }
        if out.len() == MAX_RESULTS {
            break;
        }
    }
    out
}

/// The JSON string after a `:` at the start of `text`.
fn string_after(text: &str) -> Option<String> {
    let rest = text.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                c => out.push(c),
            },
            c => out.push(c),
        }
    }
    None
}

/// Images a tool returned as content blocks: `{"type":"image","data":"<base64>",
/// "mimeType":"image/png"}` (MCP) or `{"type":"image","source":{"data":…,
/// "media_type":…}}` (Anthropic), as (mime, bytes).
pub fn output_images(output: &str) -> Vec<(String, Vec<u8>)> {
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
    if !output.contains("\"image\"") {
        return Vec::new();
    }
    let Ok(value) = sonic_rs::from_str::<sonic_rs::Value>(output.trim()) else { return Vec::new() };
    let mut out = Vec::new();
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        if v.get("type").and_then(|t| t.as_str()) == Some("image") {
            let source = v.get("source");
            let data = v.get("data").or_else(|| source.and_then(|s| s.get("data"))).and_then(|d| d.as_str());
            let mime = v.get("mimeType").or_else(|| source.and_then(|s| s.get("media_type"))).and_then(|m| m.as_str()).unwrap_or("image/png");
            if let Some(bytes) = data.and_then(base64_decode) {
                out.push((mime.to_owned(), bytes));
            }
            continue;
        }
        if let Some(array) = v.as_array() {
            stack.extend(array.iter().rev().cloned());
        } else if let Some(object) = v.as_object() {
            stack.extend(object.iter().map(|(_, v)| v.clone()));
        }
    }
    out
}

/// Standard base64 (padding optional, whitespace ignored).
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        acc = (acc << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(kind: ToolKind, name: &str, output: &str) -> ToolCall {
        ToolCall {
            call_id: "c".into(),
            kind,
            name: name.into(),
            title: String::new(),
            input: String::new(),
            output: output.into(),
            output_blob: None,
            exit_code: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn grep_and_glob_output_lists_files_and_lines() {
        let grep = call(ToolKind::Search, "Grep", "src/main.rs:12:fn main() {\nsrc/lib.rs:3:  pub mod a;\nFound 2 matches\n");
        let hits = file_hits(&grep);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0], FileHit { path: "src/main.rs".into(), line: Some(12), text: "fn main() {".into() });
        let glob = call(ToolKind::Search, "Glob", "/repo/a.rs\n/repo/b/c.ts\n");
        assert_eq!(file_hits(&glob).iter().map(|h| h.path.as_str()).collect::<Vec<_>>(), ["/repo/a.rs", "/repo/b/c.ts"]);
        let windows = call(ToolKind::Search, "Grep", r"C:\repo\a.rs:4:x");
        assert_eq!(file_hits(&windows)[0].path, r"C:\repo\a.rs");
        assert!(file_hits(&call(ToolKind::Command, "Bash", "a.rs:1:x")).is_empty());
    }

    #[test]
    fn web_search_output_lists_pages() {
        let out = r#"Web search results for query: "gpui"
Links: [{"title":"GPUI \"docs\"","url":"https://gpui.rs"},{"title":"Zed","url":"https://zed.dev"},{"title":"dup","url":"https://zed.dev"}]"#;
        let hits = web_hits(&call(ToolKind::Web, "WebSearch", out));
        assert_eq!(hits, [WebHit { title: "GPUI \"docs\"".into(), url: "https://gpui.rs".into() }, WebHit { title: "Zed".into(), url: "https://zed.dev".into() }]);
    }

    #[test]
    fn images_in_tool_output_are_decoded() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGk").unwrap(), b"hi");
        let out = r#"[{"type":"text","text":"shot"},{"type":"image","data":"iVBORw==","mimeType":"image/png"}]"#;
        let images = output_images(out);
        assert_eq!(images, [("image/png".to_owned(), vec![0x89, 0x50, 0x4e, 0x47])]);
        assert!(output_images("no images").is_empty());
    }
}
