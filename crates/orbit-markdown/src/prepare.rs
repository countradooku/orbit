//! The source rewrites a reply goes through before it is parsed, so that
//! CommonMark and GFM read what agents write the way T3 Code shows it.
//! Code (fenced blocks, inline code, `$$` blocks) is never changed, apart
//! from inline code that names a file becoming a link.
//!
//! Block rewrites:
//! * `★ Insight ───` … `───` (Claude's explanatory style) becomes a
//!   `> [!insight]` callout.
//! * `::artifact-template{…}` becomes an ```` ```orbit-artifact ```` block.
//! * `<details><summary>…</summary>…</details>` becomes an
//!   `orbit-details` block, drawn as a disclosure.
//! * With math on, `\[ … \]` and a line that is only `$$ … $$` become `$$`
//!   display blocks.
//! * Footnote definitions move to a numbered section at the end, in the
//!   order they are first referenced, each with a link back.
//!
//! Inline rewrites:
//! * With math on, `\( … \)` becomes `$…$`.
//! * `:codex-file-citation{…}` becomes a file link and `:codex-followup[…]{…}`
//!   a follow-up link (`orbit:followup?…`).
//! * `<kbd>`, `<sup>`, `<sub>` become `orbit:kbd`, `orbit:sup`, `orbit:sub`
//!   links (drawn as keys and raised or lowered text), `<img>` an image.
//! * Footnote references become `orbit:footnote/N` links.
//! * Absolute paths in prose, Windows paths, and inline code that names a
//!   file become file links; files that share a name get the parent folder
//!   that tells them apart as the link title (`orbit-parent:…`).
//! * A `*` or `~` run beside CJK punctuation gets a zero-width space so
//!   `**「強調」**です` is emphasis, as remark-cjk-friendly reads it.

use std::collections::HashMap;
use std::ops::Range;

use crate::scan::{Chunk, chunks, fence_open, tilde_fence};

/// What to rewrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Options {
    /// Read `\(…\)`, `\[…\]` and one-line `$$…$$` as math.
    pub math: bool,
    /// Turn the raw HTML subset (`<kbd>`, `<sup>`, `<sub>`, `<img>`,
    /// `<details>`) into what the view draws.
    pub html: bool,
    /// Draw `★ Insight` blocks as callouts.
    pub insights: bool,
    /// Link file paths written without a link.
    pub file_paths: bool,
    /// Keep every line break (sent messages, as the composer showed them),
    /// and a single `~` as text.
    pub line_breaks: bool,
}

impl Options {
    /// For an agent's reply.
    pub fn reply(math: bool) -> Self {
        Self { math, html: true, insights: true, file_paths: true, line_breaks: false }
    }

    /// For a message you sent: no HTML, every line break kept.
    pub fn sent_message() -> Self {
        Self { math: false, html: false, insights: false, file_paths: true, line_breaks: true }
    }
}

const MARK_OPEN: char = '\u{E000}';
const MARK_CLOSE: char = '\u{E001}';

/// `text` rewritten for the Markdown view (see the module docs).
pub fn prepare(text: &str, options: &Options) -> String {
    let mut parts = chunks(text);
    parts = parts.into_iter().flat_map(|c| block_pass(c, options)).collect();
    let notes = take_footnotes(&mut parts);
    let mut state = Inline { options, notes: &notes, used: Vec::new(), files: Vec::new() };
    let mut out = String::with_capacity(text.len() + 64);
    for part in &parts {
        match part {
            Chunk::Code(code) => out.push_str(code),
            Chunk::Prose(prose) => out.push_str(&state.run(prose)),
        }
    }
    if !state.used.is_empty() {
        let used = std::mem::take(&mut state.used);
        out.truncate(out.trim_end_matches('\n').len());
        out.push_str("\n\n---\n\n");
        for (n, id) in used.iter().enumerate() {
            let note = state.run(notes.get(id).map(String::as_str).unwrap_or(""));
            let body = note.trim().replace('\n', "\n   ");
            out.push_str(&format!("{}. {body} [↩](orbit:footnote-ref/{})\n", n + 1, n + 1));
        }
    }
    finish_marks(out, &state.files)
}

/// Replaces file link marks with the parent-folder titles that tell apart
/// files of one name.
fn finish_marks(text: String, files: &[String]) -> String {
    if files.is_empty() {
        return text;
    }
    let paths: Vec<String> = files.iter().map(|f| crate::paths::file_link(f).map(|l| l.path).unwrap_or_else(|| f.clone())).collect();
    let suffixes = crate::paths::parent_suffixes(paths.iter().map(String::as_str));
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find(MARK_OPEN) {
        out.push_str(&rest[..at]);
        let after = &rest[at + MARK_OPEN.len_utf8()..];
        let Some(end) = after.find(MARK_CLOSE) else {
            rest = after;
            continue;
        };
        if let Some(path) = after[..end].parse::<usize>().ok().and_then(|ix| paths.get(ix))
            && let Some(suffix) = suffixes.get(&path.replace('\\', "/"))
            && !suffix.is_empty()
        {
            out.push_str(&format!(" \"orbit-parent:{}\"", suffix.replace('"', "")));
        }
        rest = &after[end + MARK_CLOSE.len_utf8()..];
    }
    out.push_str(rest);
    out
}

/// The parent folder a file link's title carries (`orbit-parent:…`).
pub fn parent_from_title(title: &str) -> Option<&str> {
    title.strip_prefix("orbit-parent:")
}

// ── Block rewrites ─────────────────────────────────────────────────────

fn block_pass(chunk: Chunk, options: &Options) -> Vec<Chunk> {
    let Chunk::Prose(prose) = chunk else { return vec![chunk] };
    let prose = if options.insights && prose.contains("★ Insight") { insights(&prose) } else { prose };
    let mut out: Vec<Chunk> = Vec::new();
    let mut buf = String::new();
    let lines: Vec<&str> = prose.split_inclusive('\n').collect();
    let mut i = 0;
    let flush = |buf: &mut String, out: &mut Vec<Chunk>| {
        if !buf.is_empty() {
            out.push(Chunk::Prose(std::mem::take(buf)));
        }
    };
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        // A `$$` block as written: kept whole.
        if trimmed == "$$"
            && let Some(end) = (i + 1..lines.len()).find(|j| lines[*j].trim() == "$$") {
                flush(&mut buf, &mut out);
                out.push(Chunk::Code(lines[i..=end].concat()));
                i = end + 1;
                continue;
            }
        if options.math {
            // `\[` … `\]` over several lines.
            if trimmed == "\\[" && let Some(end) = (i + 1..lines.len()).find(|j| lines[*j].trim() == "\\]") {
                flush(&mut buf, &mut out);
                let body: String = lines[i + 1..end].concat();
                out.push(Chunk::Code(display_block(body.trim_end(), &out)));
                i = end + 1;
                continue;
            }
            // A line that is one display formula: `$$x$$` or `\[x\]`.
            let one = trimmed.strip_prefix("$$").and_then(|r| r.strip_suffix("$$")).or_else(|| trimmed.strip_prefix("\\[").and_then(|r| r.strip_suffix("\\]")));
            if let Some(body) = one.filter(|b| !b.trim().is_empty() && !b.contains("$$")) {
                let before = std::mem::take(&mut buf);
                if !before.is_empty() {
                    out.push(Chunk::Prose(before));
                }
                out.push(Chunk::Code(display_block(body.trim(), &out)));
                i += 1;
                continue;
            }
        }
        if options.html && trimmed.starts_with("::artifact-template{") {
            let attrs = &trimmed["::artifact-template".len()..];
            if crate::directives::Template::decode(attrs).is_some() {
                flush(&mut buf, &mut out);
                out.push(Chunk::Code(format!("```orbit-artifact\n{attrs}\n```\n")));
                i += 1;
                continue;
            }
        }
        if options.html && fence_open(line).is_none() && trimmed.get(..8).is_some_and(|t| t.eq_ignore_ascii_case("<details"))
            && let Some((block, used)) = details(&lines[i..]) {
                flush(&mut buf, &mut out);
                out.push(Chunk::Code(block));
                i += used;
                continue;
            }
        buf.push_str(line);
        i += 1;
    }
    flush(&mut buf, &mut out);
    out
}

/// A `$$` block for `body`, after a blank line so it doesn't join the
/// paragraph before it.
fn display_block(body: &str, before: &[Chunk]) -> String {
    let joined = before.last().is_some_and(|c| match c {
        Chunk::Prose(p) => !p.ends_with("\n\n") && !p.trim().is_empty(),
        Chunk::Code(_) => false,
    });
    format!("{}$$\n{body}\n$$\n", if joined { "\n" } else { "" })
}

/// `★ Insight ───` … `───` as a `> [!insight]` blockquote.
fn insights(text: &str) -> String {
    let opening = |line: &str| -> Option<usize> {
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent > 3 {
            return None;
        }
        let rest = line.trim().trim_matches('`');
        let rest = rest.strip_prefix("★ Insight")?;
        let rule = rest.trim();
        (rest.starts_with([' ', '\t']) && rule.chars().count() >= 3 && rule.chars().all(|c| c == '─')).then_some(indent)
    };
    let closing = |line: &str, indent: usize| {
        let i = line.len() - line.trim_start_matches(' ').len();
        let rule = line.trim().trim_matches('`');
        i == indent && rule.chars().count() >= 3 && rule.chars().all(|c| c == '─')
    };
    let mut out = String::with_capacity(text.len() + 32);
    let mut open: Option<usize> = None;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        let eol = &line[content.len()..];
        match open {
            None => match opening(content) {
                Some(indent) => {
                    open = Some(indent);
                    out.push_str("> [!insight]");
                    out.push_str(if eol.is_empty() { "\n" } else { eol });
                }
                None => out.push_str(line),
            },
            Some(indent) if closing(content, indent) => {
                open = None;
                out.push_str(eol);
            }
            Some(_) => {
                out.push_str("> ");
                out.push_str(line);
            }
        }
    }
    out
}

/// `<details>` … `</details>` at the start of `lines` as an
/// `orbit-details` block, and how many lines it took.
fn details(lines: &[&str]) -> Option<(String, usize)> {
    let mut depth = 0usize;
    let mut end = None;
    for (ix, line) in lines.iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        depth += lower.matches("<details").count();
        let closes = lower.matches("</details>").count();
        if closes >= depth {
            end = Some(ix);
            break;
        }
        depth -= closes;
    }
    let end = end?;
    let whole: String = lines[..=end].concat();
    let lower = whole.to_ascii_lowercase();
    let open_end = lower.find('>')?;
    let open = lower[..open_end].contains(" open");
    let close_at = lower.rfind("</details>")?;
    let mut inner = whole[open_end + 1..close_at].to_owned();
    let mut summary = String::from("Details");
    let li = inner.to_ascii_lowercase();
    if let Some(s) = li.find("<summary")
        && let Some(gt) = li[s..].find('>')
        && let Some(e) = li.find("</summary>")
        && e > s + gt
    {
        summary = strip_tags(&inner[s + gt + 1..e]).trim().to_owned();
        inner.replace_range(s..e + "</summary>".len(), "");
    }
    let body = inner.trim_matches('\n').trim_end();
    let body = dedent(body);
    let fence = tilde_fence(&body);
    let summary = summary.replace('\n', " ");
    let state = if open { "open" } else { "closed" };
    let after = whole[close_at + "</details>".len()..].trim();
    let mut block = format!("{fence}orbit-details {state} {summary}\n{body}\n{fence}\n");
    if !after.is_empty() {
        block.push_str(after);
        block.push('\n');
    }
    Some((block, end + 1))
}

/// An `orbit-details` block's parts: whether it starts open, its summary,
/// and its body.
pub fn details_parts(meta: &str) -> (bool, String) {
    let meta = meta.trim();
    let (state, summary) = meta.split_once(' ').unwrap_or((meta, ""));
    (state == "open", if summary.trim().is_empty() { "Details".to_owned() } else { summary.trim().to_owned() })
}

fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn dedent(text: &str) -> String {
    let indent = text.lines().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start_matches(' ').len()).min().unwrap_or(0);
    text.lines().map(|l| if l.len() >= indent { &l[indent..] } else { l.trim_start() }).collect::<Vec<_>>().join("\n")
}

/// Footnote definitions taken out of the prose: id → text.
fn take_footnotes(parts: &mut [Chunk]) -> HashMap<String, String> {
    let mut notes = HashMap::new();
    for part in parts.iter_mut() {
        let Chunk::Prose(prose) = part else { continue };
        if !prose.contains("[^") {
            continue;
        }
        let mut kept = String::with_capacity(prose.len());
        let mut current: Option<(String, String)> = None;
        for line in prose.split_inclusive('\n') {
            let indent = line.len() - line.trim_start_matches(' ').len();
            if indent <= 3
                && let Some(rest) = line.trim_start().strip_prefix("[^")
                && let Some(close) = rest.find("]:")
                && !rest[..close].is_empty()
                && !rest[..close].contains(char::is_whitespace)
            {
                if let Some((id, text)) = current.take() {
                    notes.entry(id).or_insert(text);
                }
                current = Some((rest[..close].to_owned(), rest[close + 2..].trim().to_owned()));
                continue;
            }
            if let Some((_, text)) = current.as_mut() {
                if line.starts_with("    ") || line.starts_with('\t') {
                    text.push('\n');
                    text.push_str(line.trim());
                    continue;
                }
                if line.trim().is_empty() {
                    continue;
                }
                let (id, text) = current.take().unwrap_or_default();
                notes.entry(id).or_insert(text);
            }
            kept.push_str(line);
        }
        if let Some((id, text)) = current.take() {
            notes.entry(id).or_insert(text);
        }
        *prose = kept;
    }
    notes
}

/// Where footnote `n`'s note is in prepared text: its line.
pub fn footnote_note(prepared: &str, n: usize) -> Option<Range<usize>> {
    let line = line_around(prepared, &format!("](orbit:footnote-ref/{n})"))?;
    // A note of several lines starts at its number.
    let start = prepared[..line.end].rfind(&format!("\n{n}. ")).map_or(line.start, |at| at + 1);
    Some(start..line.end)
}

/// Where footnote `n` is first referenced in prepared text.
pub fn footnote_reference(prepared: &str, n: usize) -> Option<Range<usize>> {
    let needle = format!("](orbit:footnote/{n})");
    let at = prepared.find(&needle)?;
    let start = prepared[..at].rfind('[')?;
    Some(start..at + needle.len())
}

fn line_around(text: &str, needle: &str) -> Option<Range<usize>> {
    let at = text.find(needle)?;
    let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let end = text[at..].find('\n').map_or(text.len(), |n| at + n);
    Some(start..end)
}

// ── Inline rewrites ────────────────────────────────────────────────────

struct Inline<'a> {
    options: &'a Options,
    notes: &'a HashMap<String, String>,
    /// Footnote ids in the order first referenced.
    used: Vec<String>,
    /// File link destinations, by mark index.
    files: Vec<String>,
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11FF | 0x2E80..=0x2FDF | 0x3000..=0x30FF | 0x3100..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x2FA1F)
}

fn is_punct(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(c as u32, 0x2010..=0x2027 | 0x2030..=0x205E | 0x3000..=0x3003 | 0x3008..=0x3020 | 0x3030 | 0x303D | 0x30FB | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20 | 0xFF3B..=0xFF40 | 0xFF5B..=0xFF65 | 0x00A1..=0x00BF)
}

fn escape_text(text: &str) -> String {
    crate::directives::escape_label(text)
}

/// The end of the code span opened by the backtick run at `i`: the index
/// just past its closing run.
fn code_span_end(s: &str, i: usize) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let n = b[i..].iter().take_while(|c| **c == b'`').count();
    let mut j = i + n;
    while j < b.len() {
        if b[j] == b'`' {
            let m = b[j..].iter().take_while(|c| **c == b'`').count();
            if m == n {
                return Some((n, j + m));
            }
            j += m;
        } else {
            j += 1;
        }
    }
    None
}

/// For a `[` at `i`: the index of its `]` and, when a `(…)` destination
/// follows, the index of the `(` and of the closing `)`.
fn link_at(s: &str, i: usize) -> Option<(usize, Option<(usize, usize)>)> {
    let b = s.as_bytes();
    let mut depth = 0;
    let mut j = i;
    let close = loop {
        if j >= b.len() {
            return None;
        }
        match b[j] {
            b'\\' => j += 1,
            b'`' => {
                if let Some((_, end)) = code_span_end(s, j) {
                    j = end;
                    continue;
                }
            }
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break j;
                }
            }
            b'\n' if b.get(j + 1) == Some(&b'\n') => return None,
            _ => {}
        }
        j += 1;
    };
    if b.get(close + 1) != Some(&b'(') {
        return Some((close, None));
    }
    let open = close + 1;
    let mut k = open + 1;
    let mut parens = 0;
    let mut quote: Option<u8> = None;
    let mut angle = b.get(k) == Some(&b'<');
    while k < b.len() {
        let c = b[k];
        if c == b'\\' {
            k += 2;
            continue;
        }
        if angle {
            if c == b'>' {
                angle = false;
            }
        } else if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == b'"' || (c == b'\'' && b[k - 1] == b' ') {
            quote = Some(c);
        } else if c == b'(' {
            parens += 1;
        } else if c == b')' {
            if parens == 0 {
                return Some((close, Some((open, k))));
            }
            parens -= 1;
        } else if c == b'\n' && b.get(k + 1) == Some(&b'\n') {
            return Some((close, None));
        }
        k += 1;
    }
    Some((close, None))
}

impl Inline<'_> {
    fn mark(&mut self, dest: &str) -> String {
        self.files.push(dest.to_owned());
        format!("{MARK_OPEN}{}{MARK_CLOSE}", self.files.len() - 1)
    }

    fn file_link(&mut self, text: &str, dest: &str) -> String {
        let mark = self.mark(dest);
        format!("[{text}](<{dest}>{mark})")
    }

    fn run(&mut self, s: &str) -> String {
        let o = *self.options;
        let mut out = String::with_capacity(s.len() + 16);
        let b = s.as_bytes();
        let mut i = 0;
        while i < s.len() {
            let c = b[i];
            let prev = s[..i].chars().next_back();
            let word_start = prev.is_none_or(|p| p.is_whitespace() || matches!(p, '(' | '[' | '"' | '\'' | '“' | '‘' | '（' | '「'));
            match c {
                b'`' => {
                    if let Some((n, end)) = code_span_end(s, i) {
                        let code = &s[i + n..end - n];
                        let span = &s[i..end];
                        match (o.file_paths).then(|| crate::paths::inline_code_path(code)).flatten() {
                            Some(path) => {
                                let link = self.file_link(span, &path);
                                out.push_str(&link);
                            }
                            None => out.push_str(span),
                        }
                        i = end;
                    } else {
                        let n = b[i..].iter().take_while(|c| **c == b'`').count();
                        out.push_str(&s[i..i + n]);
                        i += n;
                    }
                    continue;
                }
                b'\\' => {
                    if o.math && b.get(i + 1) == Some(&b'(')
                        && let Some(end) = s[i + 2..].find("\\)")
                        && !s[i + 2..i + 2 + end].contains("\n\n")
                    {
                        let body = s[i + 2..i + 2 + end].trim();
                        if !body.is_empty() {
                            out.push('$');
                            out.push_str(body);
                            out.push('$');
                            i += 2 + end + 2;
                            continue;
                        }
                    }
                    if o.math && b.get(i + 1) == Some(&b'[')
                        && let Some(end) = s[i + 2..].find("\\]")
                        && !s[i + 2..i + 2 + end].contains("\n\n")
                    {
                        let body = s[i + 2..i + 2 + end].trim();
                        if !body.is_empty() {
                            out.push_str("$$");
                            out.push_str(&body.replace('\n', " "));
                            out.push_str("$$");
                            i += 2 + end + 2;
                            continue;
                        }
                    }
                    let len = s[i + 1..].chars().next().map_or(0, char::len_utf8);
                    out.push_str(&s[i..i + 1 + len]);
                    i += 1 + len;
                    continue;
                }
                b'<' if o.html => {
                    // `<pre>` and `<a>` are kept whole: code in a block or
                    // in a link's label is never a file chip.
                    if let Some(used) = verbatim_element(&s[i..]) {
                        out.push_str(&s[i..i + used]);
                        i += used;
                        continue;
                    }
                    if let Some((code, used)) = html_code(&s[i..]) {
                        let span = code_span(&code);
                        match o.file_paths.then(|| crate::paths::inline_code_path(&code)).flatten() {
                            Some(path) => {
                                let link = self.file_link(&span, &path);
                                out.push_str(&link);
                            }
                            None => out.push_str(&span),
                        }
                        i += used;
                        continue;
                    }
                    if let Some((text, used)) = html_inline(&s[i..]) {
                        out.push_str(&text);
                        i += used;
                        continue;
                    }
                    if let Some(end) = s[i..].find('>').filter(|e| !s[i..i + e].contains(char::is_whitespace)) {
                        out.push_str(&s[i..=i + end]);
                        i += end + 1;
                        continue;
                    }
                }
                b'[' => {
                    if let Some(rest) = s[i..].strip_prefix("[^")
                        && let Some(close) = rest.find(']')
                        && self.notes.contains_key(&rest[..close])
                    {
                        let id = rest[..close].to_owned();
                        let n = match self.used.iter().position(|u| *u == id) {
                            Some(ix) => ix + 1,
                            None => {
                                self.used.push(id);
                                self.used.len()
                            }
                        };
                        out.push_str(&format!("[{n}](orbit:footnote/{n})"));
                        i += 2 + close + 1;
                        continue;
                    }
                    let image = prev == Some('!');
                    if let Some((close, dest)) = link_at(s, i) {
                        match dest {
                            Some((open, end)) => {
                                let inner = s[open + 1..end].trim();
                                let (url, titled) = match inner.strip_prefix('<') {
                                    Some(r) => {
                                        let e = r.find('>').unwrap_or(r.len());
                                        (&r[..e], !r[e..].trim_start_matches('>').trim().is_empty())
                                    }
                                    None => {
                                        let mut parts = inner.splitn(2, char::is_whitespace);
                                        (parts.next().unwrap_or(""), parts.next().is_some_and(|t| !t.trim().is_empty()))
                                    }
                                };
                                out.push_str(&s[i..end]);
                                if !image && !titled && crate::paths::file_link(url).is_some() {
                                    let mark = self.mark(url);
                                    out.push_str(&mark);
                                }
                                out.push(')');
                                i = end + 1;
                            }
                            None => {
                                out.push_str(&s[i..=close]);
                                i = close + 1;
                            }
                        }
                        continue;
                    }
                }
                b':' if prev.is_none_or(|p| !p.is_alphanumeric()) && s[i..].starts_with(":codex-") => {
                    if let Some((md, used)) = crate::directives::inline(&s[i..]) {
                        if md.contains("](<orbit:") {
                            out.push_str(&md);
                        } else if let Some(open) = md.rfind("](<") {
                            let dest = md[open + 3..md.len() - 2].to_owned();
                            let mark = self.mark(&dest);
                            out.push_str(&md[..md.len() - 1]);
                            out.push_str(&mark);
                            out.push(')');
                        }
                        i += used;
                        continue;
                    }
                }
                b'h' | b'H' | b'w' if word_start && (s[i..].starts_with("http://") || s[i..].starts_with("https://") || s[i..].starts_with("www.")) => {
                    let end = s[i..].find(|ch: char| ch.is_whitespace() || ch == '<').map_or(s.len(), |e| i + e);
                    out.push_str(&s[i..end]);
                    i = end;
                    continue;
                }
                b'~' if o.line_breaks && b.get(i + 1) != Some(&b'~') && prev != Some('~') => {
                    out.push_str("\\~");
                    i += 1;
                    continue;
                }
                _ => {}
            }
            if o.file_paths && word_start && (c == b'/' || (c.is_ascii_alphabetic() && b.get(i + 1) == Some(&b':'))) {
                let word_end = s[i..].find(char::is_whitespace).map_or(s.len(), |e| i + e);
                if let Some(r) = crate::paths::prose_paths(&s[i..word_end]).into_iter().next().filter(|r| r.start == 0) {
                    let path = &s[i..i + r.end];
                    let link = self.file_link(&escape_text(path), path);
                    out.push_str(&link);
                    i += r.end;
                    continue;
                }
            }
            if matches!(c, b'*' | b'~') {
                let n = b[i..].iter().take_while(|x| **x == c).count();
                let next = s[i + n..].chars().next();
                let run = &s[i..i + n];
                let (p, q) = (prev.unwrap_or(' '), next.unwrap_or(' '));
                let cjk = is_cjk(p) || is_cjk(q);
                if cjk && is_punct(p) && !q.is_whitespace() && !is_punct(q) {
                    out.push('\u{200B}');
                    out.push_str(run);
                } else if cjk && is_punct(q) && !p.is_whitespace() && !is_punct(p) {
                    out.push_str(run);
                    out.push('\u{200B}');
                } else {
                    out.push_str(run);
                }
                i += n;
                continue;
            }
            if o.line_breaks && c == b'\n' {
                // Keep each line break: two spaces end the line (they are
                // dropped where a block ends anyway).
                let line_start = s[..i].rfind('\n').map_or(0, |n| n + 1);
                let has_text = !s[line_start..i].trim().is_empty();
                let next_text = s[i + 1..].split('\n').next().is_some_and(|l| !l.trim().is_empty());
                if has_text && next_text && !s[..i].ends_with("  ") && !s[..i].ends_with('\\') {
                    out.push_str("  ");
                }
            }
            let len = s[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&s[i..i + len]);
            i += len;
        }
        out
    }
}

/// The opening tag of `name` at the start of `s` (`<name>` or `<name …>`,
/// any case): its length.
fn open_tag(s: &str, name: &str) -> Option<usize> {
    let rest = s.strip_prefix('<')?;
    let head = rest.get(..name.len())?;
    if !head.eq_ignore_ascii_case(name) {
        return None;
    }
    let after = &rest[name.len()..];
    if !after.starts_with(|c: char| c == '>' || c.is_ascii_whitespace()) {
        return None;
    }
    Some(1 + name.len() + after.find('>')? + 1)
}

/// A `<pre>` or `<a>` element at the start of `s`, through its closing
/// tag: how long it is.
fn verbatim_element(s: &str) -> Option<usize> {
    let name = ["pre", "a"].into_iter().find(|n| open_tag(s, n).is_some())?;
    let close = format!("</{name}>");
    let end = s.to_ascii_lowercase().find(&close)?;
    Some(end + close.len())
}

/// `<code>…</code>` at the start of `s`, on one line and with no tags
/// inside: its text (entities decoded) and how much it replaces.
fn html_code(s: &str) -> Option<(String, usize)> {
    let open = open_tag(s, "code")?;
    let rest = &s[open..];
    let end = rest.to_ascii_lowercase().find("</code>")?;
    let inner = &rest[..end];
    if inner.trim().is_empty() || inner.contains(['<', '\n']) {
        return None;
    }
    let text = inner.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&");
    Some((text, open + end + "</code>".len()))
}

/// `text` as a Markdown code span: a backtick run longer than any inside
/// it, with a space of padding where the text starts or ends with one.
fn code_span(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// `<kbd>`, `<sup>`, `<sub>`, `<img>` at the start of `s`: what to write
/// instead, and how much it replaces.
fn html_inline(s: &str) -> Option<(String, usize)> {
    let lower: String = s.chars().take(8).collect::<String>().to_ascii_lowercase();
    for tag in ["kbd", "sup", "sub"] {
        let open = format!("<{tag}>");
        if lower.starts_with(&open) {
            let close = format!("</{tag}>");
            let rest = &s[open.len()..];
            let end = rest.to_ascii_lowercase().find(&close)?;
            let inner = rest[..end].trim();
            if inner.is_empty() || inner.contains('\n') {
                return None;
            }
            let inner = inner.replace('[', "\\[").replace(']', "\\]");
            return Some((format!("[{inner}](orbit:{tag})"), open.len() + end + close.len()));
        }
    }
    if lower.starts_with("<img ") || lower.starts_with("<img\t") {
        let end = s.find('>')?;
        let tag = &s[..end];
        let attr = |name: &str| -> Option<String> {
            let key = format!("{name}=");
            let at = tag.to_ascii_lowercase().find(&key)? + key.len();
            let rest = &tag[at..];
            let q = rest.chars().next()?;
            if q == '"' || q == '\'' {
                Some(rest[1..].split(q).next()?.to_owned())
            } else {
                Some(rest.split(|c: char| c.is_whitespace() || c == '/').next()?.to_owned())
            }
        };
        let src = attr("src").filter(|s| !s.is_empty())?;
        let alt = attr("alt").unwrap_or_default();
        return Some((format!("![{}](<{}>)", escape_text(&alt), src.replace(['<', '>'], "")), end + 1));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str) -> String {
        prepare(text, &Options::reply(true))
    }

    #[test]
    fn code_is_never_touched() {
        let text = "```sh\n/Users/me/a.ts \\(x\\) <kbd>A</kbd>\n```\n`\\(y\\)`";
        assert_eq!(reply(text), text);
        let math = "$$\n/Users/me/a.ts\n$$\n";
        assert_eq!(reply(math), math);
    }

    #[test]
    fn math_delimiters_become_dollars() {
        assert_eq!(reply("so \\(x^2\\) and"), "so $x^2$ and");
        assert_eq!(reply("Area:\n\\[\n\\pi r^2\n\\]\nend"), "Area:\n\n$$\n\\pi r^2\n$$\nend");
        assert_eq!(reply("$$E = mc^2$$\n"), "$$\nE = mc^2\n$$\n");
        assert_eq!(reply("inline \\[a\\] too"), "inline $$a$$ too");
        assert_eq!(prepare("so \\(x\\)", &Options::reply(false)), "so \\(x\\)", "math off leaves it");
    }

    #[test]
    fn insights_become_callouts() {
        let text = "Hi\n`★ Insight ─────────────────────────────────────`\n- one\n- two\n`─────────────────────────────────────────────────`\nAfter";
        assert_eq!(reply(text), "Hi\n> [!insight]\n> - one\n> - two\n\nAfter");
    }

    #[test]
    fn details_become_disclosures() {
        let text = "<details>\n<summary>More <b>info</b></summary>\n\nHidden **text**\n</details>\nafter";
        assert_eq!(reply(text), "~~~orbit-details closed More info\nHidden **text**\n~~~\nafter");
        assert_eq!(details_parts("open Click me"), (true, "Click me".to_owned()));
        assert_eq!(details_parts("closed "), (false, "Details".to_owned()));
    }

    #[test]
    fn html_keys_and_scripts_become_links_the_view_draws() {
        assert_eq!(reply("Press <kbd>Ctrl</kbd>+<kbd>C</kbd>, H<sub>2</sub>O, x<sup>2</sup>"), "Press [Ctrl](orbit:kbd)+[C](orbit:kbd), H[2](orbit:sub)O, x[2](orbit:sup)");
        assert_eq!(reply("<img src=\"a.png\" alt=\"A pic\">"), "![A pic](<a.png>)");
        assert_eq!(prepare("<kbd>A</kbd>", &Options::sent_message()), "<kbd>A</kbd>", "sent messages keep HTML as text");
    }

    #[test]
    fn footnotes_are_numbered_by_first_reference() {
        let text = "Alpha[^b] and beta[^a], again[^b].\n\n[^a]: First note.\n[^b]: Second note\n    continued.\n[^c]: Unused.\n";
        let out = reply(text);
        assert_eq!(
            out,
            "Alpha[1](orbit:footnote/1) and beta[2](orbit:footnote/2), again[1](orbit:footnote/1).\n\n---\n\n1. Second note\n   continued. [↩](orbit:footnote-ref/1)\n2. First note. [↩](orbit:footnote-ref/2)\n"
        );
        assert_eq!(footnote_reference(&out, 2).map(|r| &out[r]), Some("[2](orbit:footnote/2)"));
        assert!(footnote_note(&out, 1).is_some_and(|r| out[r].starts_with("1. Second")));
        assert_eq!(reply("x[^missing]"), "x[^missing]");
    }

    #[test]
    fn bare_paths_become_file_links() {
        assert_eq!(reply("Edit /Users/me/repo/src/a.ts:42."), "Edit [/Users/me/repo/src/a.ts:42](</Users/me/repo/src/a.ts:42>).");
        assert_eq!(reply("Open `src/a.ts` now"), "Open [`src/a.ts`](<src/a.ts>) now");
        assert_eq!(reply("Windows C:\\repo\\a_b.ts here"), "Windows [C:\\\\repo\\\\a\\_b.ts](<C:\\repo\\a_b.ts>) here");
        assert_eq!(reply("see https://x.com/Users/a.ts"), "see https://x.com/Users/a.ts");
        assert_eq!(reply("[label](/Users/me/a.ts) stays"), "[label](/Users/me/a.ts) stays");
    }

    #[test]
    fn raw_html_code_is_a_code_span_and_a_file_chip_when_it_names_a_file() {
        assert_eq!(reply("See <code>./src/index.ts:42</code>."), "See [`./src/index.ts:42`](<./src/index.ts:42>).");
        assert_eq!(reply("Run <CODE>cargo &amp;&amp; x</CODE> now"), "Run `cargo && x` now", "not a path: plain code");
        assert_eq!(reply("tick <code>a`b</code>"), "tick ``a`b``");
        assert_eq!(code_span("`x`"), "`` `x` ``");
        // Inside a link or a `<pre>` block it stays as written.
        let linked = "[See <code>./src/index.ts:42</code>](https://example.com)";
        assert_eq!(reply(linked), linked);
        let anchored = "<a href=\"https://x.dev\"><code>./src/index.ts:42</code></a>";
        assert_eq!(reply(anchored), anchored);
        let pre = "<pre><code>./src/index.ts:42</code></pre>";
        assert_eq!(reply(pre), pre);
        // A sent message shows HTML as text.
        let sent = "<code>./src/index.ts:42</code>";
        assert_eq!(prepare(sent, &Options::sent_message()), sent);
        // Not one line, or tags inside: left alone.
        assert_eq!(reply("<code><b>x</b></code>"), "<code><b>x</b></code>");
    }

    #[test]
    fn files_of_one_name_carry_their_folder() {
        let out = reply("[a](apps/web/index.ts) and [b](apps/server/index.ts) and [c](README.md)");
        assert_eq!(out, "[a](apps/web/index.ts \"orbit-parent:web\") and [b](apps/server/index.ts \"orbit-parent:server\") and [c](README.md)");
        assert_eq!(parent_from_title("orbit-parent:web"), Some("web"));
    }

    #[test]
    fn codex_directives_become_links_and_cards() {
        let out = reply("See :codex-file-citation{path=src/a.rs line_range_start=3}.\n::artifact-template{artifact_kind=email display_name=Hi skill_name=artifact-template-hi skill_directory=/s}\nThen :codex-followup[Run it]{prompt=\"run\"}");
        assert_eq!(
            out,
            "See [a.rs](<src/a.rs#L3>).\n```orbit-artifact\n{artifact_kind=email display_name=Hi skill_name=artifact-template-hi skill_directory=/s}\n```\nThen [Run it](<orbit:followup?run>)"
        );
    }

    #[test]
    fn cjk_emphasis_closes_beside_punctuation() {
        assert_eq!(reply("これは**「強調」**です"), "これは**\u{200B}「強調」\u{200B}**です");
        assert_eq!(reply("~~削除~~、"), "~~削除~~\u{200B}、");
        assert_eq!(reply("plain **bold** text"), "plain **bold** text");
    }

    #[test]
    fn sent_messages_keep_their_lines_and_tildes() {
        let out = prepare("first\nsecond ~ish\n\n- a\n- b", &Options::sent_message());
        assert_eq!(out, "first  \nsecond \\~ish\n\n- a  \n- b");
    }
}
