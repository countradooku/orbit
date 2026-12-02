//! Markdown editing in the composer: the message is Markdown source (what
//! the agent reads), and these helpers make writing it feel like a rich
//! editor without hiding a single marker.
//!
//! * **Lists continue.** A new line in a list item starts the next item
//!   (`- `, `2. `, `- [ ] `, `> `); a new line in an empty item ends the
//!   list (or steps it out one level when nested).
//! * **Tab nests.** Tab and Shift+Tab indent and outdent a list item.
//! * **Code blocks behave like code.** Opening a fence closes it; inside,
//!   a new line keeps the indent (one more after `{`, `(`, `[` or `:`), Tab
//!   inserts spaces, and Backspace at the start of the first line unwraps
//!   the block (the fences go, the code stays).
//! * **Backspace after a marker** removes the marker (or outdents).
//! * **Formatting keys and wrapping.** Mod+B, Mod+I, Mod+Shift+S and Mod+E
//!   toggle bold, italic, strike and code on the selection; typing a
//!   bracket, quote or emphasis marker over a selection wraps it.
//!
//! Pure text logic: each helper looks at the caret's line (and, for code
//! blocks, counts fence lines above it), so it costs one pass over the text
//! at most. Settings › Composer › Markdown editing turns it off.

use std::ops::Range;

/// A change to make instead of the key's own: replace `range` with `text`,
/// then put the caret at `caret` (a byte offset in the new text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
    pub caret: usize,
}

/// Spaces one nesting level of a list adds.
const LIST_INDENT: &str = "  ";
/// Spaces Tab inserts in a code block.
const CODE_INDENT: &str = "    ";

/// The line around `at`: its byte range, without the newline.
fn line_at(text: &str, at: usize) -> Range<usize> {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    start..end
}

fn is_fence(line: &str) -> bool {
    line.trim_start().starts_with("```")
}

/// Whether the line starting at `line_start` is inside a code block (the
/// fence lines above it are unbalanced). A fence line itself is not inside.
fn in_code_block(text: &str, line_start: usize) -> bool {
    text[..line_start].lines().filter(|l| is_fence(l)).count() % 2 == 1
}

/// A list or quote item's opening: its indent, its marker as typed, and
/// the marker the next item gets.
#[derive(Debug, PartialEq, Eq)]
struct Item<'a> {
    indent: &'a str,
    /// The whole marker with its trailing space (`- `, `12. `, `- [x] `, `> `).
    marker: &'a str,
    next: String,
}

fn list_item(line: &str) -> Option<Item<'_>> {
    let body = line.trim_start_matches([' ', '\t']);
    let indent = &line[..line.len() - body.len()];
    let bullet = |m: &str| -> Option<usize> {
        let rest = body.strip_prefix(m)?;
        // A task box after the bullet: `- [ ] `, `- [x] `.
        for task in ["[ ] ", "[x] ", "[X] "] {
            if rest.starts_with(task) {
                return Some(m.len() + task.len());
            }
        }
        Some(m.len())
    };
    for m in ["- ", "* ", "+ "] {
        if let Some(len) = bullet(m) {
            let marker = &body[..len];
            let next = if len > m.len() { format!("{m}[ ] ") } else { m.to_owned() };
            return Some(Item { indent, marker, next });
        }
    }
    if body.starts_with("> ") {
        return Some(Item { indent, marker: &body[..2], next: "> ".into() });
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits) {
        let after = &body[digits..];
        for close in [". ", ") "] {
            if after.starts_with(close) {
                let n: u64 = body[..digits].parse().ok()?;
                let marker = &body[..digits + 2];
                return Some(Item { indent, marker, next: format!("{}{}", n + 1, &close[..1]) + " " });
            }
        }
    }
    None
}

/// What a new line at `caret` does, when it does something special.
pub fn on_newline(text: &str, caret: usize) -> Option<Edit> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let line = line_at(text, caret);
    let current = &text[line.clone()];
    let before = &text[line.start..caret];
    if in_code_block(text, line.start) {
        let indent: String = before.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let opens = before.trim_end().ends_with(['{', '(', '[', ':']);
        let indent = if opens { format!("{indent}{CODE_INDENT}") } else { indent };
        if indent.is_empty() {
            return None;
        }
        let text = format!("\n{indent}");
        return Some(Edit { caret: caret + text.len(), range: caret..caret, text });
    }
    // Opening a fence at its line's end closes it below.
    if is_fence(current) && caret == line.end && !fence_closed_below(text, line.end) {
        let indent = &current[..current.len() - current.trim_start().len()];
        let text = format!("\n{indent}\n{indent}```");
        return Some(Edit { caret: caret + 1 + indent.len(), range: caret..caret, text });
    }
    let item = list_item(current)?;
    let marker_end = line.start + item.indent.len() + item.marker.len();
    if caret < marker_end {
        return None; // the caret is before the marker: a plain new line
    }
    if current[item.indent.len() + item.marker.len()..].trim().is_empty() {
        // An empty item: step out one level, or end the list.
        let outdented = item.indent.strip_prefix(LIST_INDENT).or_else(|| item.indent.strip_prefix('\t'));
        let text = match outdented {
            Some(indent) => format!("{indent}{}", item.marker),
            None => String::new(),
        };
        return Some(Edit { caret: line.start + text.len(), range: line.clone(), text });
    }
    let text = format!("\n{}{}", item.indent, item.next);
    Some(Edit { caret: caret + text.len(), range: caret..caret, text })
}

/// Whether a fence opened on the line ending at `line_end` already has its
/// closing fence below (it is not the last fence of the text, and the
/// fences up to it balance out with it opening).
fn fence_closed_below(text: &str, line_end: usize) -> bool {
    let above = text[..line_end].lines().filter(|l| is_fence(l)).count();
    let below = text[line_end..].lines().filter(|l| is_fence(l)).count();
    // Opening fence: odd count so far. It is closed if any fence follows.
    above % 2 == 0 || below > 0
}

/// What Tab (or Shift+Tab, `outdent`) does at `caret`, when it does
/// something special: nest a list item, or indent code.
pub fn on_tab(text: &str, caret: usize, outdent: bool) -> Option<Edit> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let line = line_at(text, caret);
    let current = &text[line.clone()];
    if in_code_block(text, line.start) {
        if outdent {
            let spaces = current.bytes().take(CODE_INDENT.len()).take_while(|b| *b == b' ').count();
            let removed = if spaces == 0 && current.starts_with('\t') { 1 } else { spaces };
            if removed == 0 {
                return None;
            }
            return Some(Edit { range: line.start..line.start + removed, text: String::new(), caret: caret.saturating_sub(removed).max(line.start) });
        }
        return Some(Edit { range: caret..caret, text: CODE_INDENT.into(), caret: caret + CODE_INDENT.len() });
    }
    list_item(current)?;
    if outdent {
        let removed = if current.starts_with(LIST_INDENT) {
            LIST_INDENT.len()
        } else if current.starts_with([' ', '\t']) {
            1
        } else {
            return None;
        };
        return Some(Edit { range: line.start..line.start + removed, text: String::new(), caret: caret.saturating_sub(removed).max(line.start) });
    }
    Some(Edit { range: line.start..line.start, text: LIST_INDENT.into(), caret: caret + LIST_INDENT.len() })
}

/// What Backspace does at `caret` (nothing selected), when it does
/// something special: drop a marker the caret sits right after, or unwrap
/// a code block from the start of its first line.
pub fn on_backspace(text: &str, caret: usize) -> Option<Edit> {
    if caret == 0 || caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let line = line_at(text, caret);
    let current = &text[line.clone()];
    if caret == line.start {
        return unwrap_code_block(text, line.start);
    }
    if in_code_block(text, line.start) {
        return None;
    }
    let item = list_item(current)?;
    let marker_end = line.start + item.indent.len() + item.marker.len();
    if caret != marker_end {
        return None;
    }
    // Nested: step out a level first; at the top, the marker goes.
    let text = match item.indent.strip_prefix(LIST_INDENT) {
        Some(indent) => format!("{indent}{}", item.marker),
        None => item.indent.to_owned(),
    };
    Some(Edit { caret: line.start + text.len(), range: line.start..marker_end, text })
}

/// Backspace at the start of a code block's first line: the opening fence
/// and its closing fence go, the code stays.
fn unwrap_code_block(text: &str, line_start: usize) -> Option<Edit> {
    if line_start == 0 || !in_code_block(text, line_start) {
        return None;
    }
    let opening = line_at(text, line_start - 1);
    if !is_fence(&text[opening.clone()]) {
        return None;
    }
    // The closing fence: the next fence line below.
    let mut at = line_start;
    let closing = loop {
        let line = line_at(text, at);
        if is_fence(&text[line.clone()]) {
            break line;
        }
        if line.end >= text.len() {
            return None; // never closed: leave it
        }
        at = line.end + 1;
    };
    let code = if closing.start > line_start { &text[line_start..closing.start - 1] } else { "" };
    // Remove from the opening fence to the closing fence's line end (and
    // the closing fence's own newline when the code is empty).
    Some(Edit { range: opening.start..closing.end, text: code.to_owned(), caret: opening.start })
}

/// Languages the code-fence picker offers, the common ones first.
pub const LANGUAGES: &[&str] = &[
    "rust", "typescript", "javascript", "tsx", "python", "go", "bash", "shell", "json", "yaml", "toml", "sql",
    "html", "css", "markdown", "diff", "c", "cpp", "csharp", "java", "kotlin", "swift", "ruby", "php", "lua",
    "zig", "haskell", "elixir", "scala", "dockerfile", "graphql", "xml", "text",
];

/// The fence being typed at the caret: a line that is only backticks and
/// a language word (` ```ru `). Returns the language typed so far and the
/// line's range.
pub fn fence_at(text: &str, caret: usize) -> Option<(String, Range<usize>)> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let line = line_at(text, caret);
    if caret != line.end || in_code_block(text, line.start) || fence_closed_below(text, line.end) {
        return None;
    }
    let lang = text[line.clone()].trim_start().strip_prefix("```")?;
    if lang.contains(char::is_whitespace) || lang.contains('`') {
        return None;
    }
    Some((lang.to_owned(), line))
}

/// Languages matching `query`, those starting with it first.
pub fn rank_languages(query: &str, limit: usize) -> Vec<&'static str> {
    let query = query.to_lowercase();
    let mut starts: Vec<&'static str> = LANGUAGES.iter().copied().filter(|l| l.starts_with(&query)).collect();
    starts.extend(LANGUAGES.iter().copied().filter(|l| !l.starts_with(&query) && l.contains(&query)));
    starts.truncate(limit);
    starts
}

/// The fence a picked language becomes: the opening line, an empty line
/// for the code (where the caret goes) and the closing fence.
pub fn fence_for(line: &str, language: &str, line_start: usize) -> Edit {
    let indent = &line[..line.len() - line.trim_start().len()];
    let text = format!("{indent}```{language}\n{indent}\n{indent}```");
    let caret = line_start + indent.len() + 3 + language.len() + 1 + indent.len();
    Edit { range: line_start..line_start + line.len(), text, caret }
}

/// How a stretch of the source looks in the field (`looks`): styled like
/// what it means, with its Markdown markers drawn quietly, and quieter still
/// away from the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Heading,
    Bold,
    Italic,
    Strike,
    /// An inline code span or a code block's lines.
    Code,
    Quote,
    /// A link's text.
    Link,
    /// A marker (`**`, `# `, a fence, a link's address) in the span the
    /// caret is in.
    Marker,
    /// A marker away from the caret: dimmed further.
    FarMarker,
}

/// A span's markers and the text they style.
struct Styled {
    whole: Range<usize>,
    content: Range<usize>,
    look: Look,
    markers: Vec<Range<usize>>,
}

/// The closing `marker` for an opening one at `from` on `line` (offsets in
/// the line): not right after the opening, not after a space.
fn closing(line: &str, from: usize, marker: &str) -> Option<usize> {
    let mut at = from;
    while let Some(found) = line[at..].find(marker) {
        let close = at + found;
        let after_space = line[..close].ends_with(char::is_whitespace);
        if close > from && !after_space {
            return Some(close);
        }
        at = close + marker.len();
    }
    None
}

/// The inline spans of one line (`offset`: where the line starts).
fn inline_spans(line: &str, offset: usize, out: &mut Vec<Styled>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &line[i..];
        let span = |open: usize, close: usize, close_len: usize, look| Styled {
            whole: offset + i..offset + close + close_len,
            content: offset + i + open..offset + close,
            look,
            markers: vec![offset + i..offset + i + open, offset + close..offset + close + close_len],
        };
        let found = if rest.starts_with('`') {
            line[i + 1..].find('`').map(|j| span(1, i + 1 + j, 1, Look::Code))
        } else if rest.starts_with("**") || rest.starts_with("__") || rest.starts_with("~~") {
            let marker = &rest[..2];
            let look = if marker == "~~" { Look::Strike } else { Look::Bold };
            let word_start = !(marker == "__" && line[..i].ends_with(char::is_alphanumeric));
            let opens = word_start && !rest[2..].starts_with(char::is_whitespace);
            opens.then(|| closing(line, i + 2, marker)).flatten().map(|close| span(2, close, 2, look))
        } else if rest.starts_with('*') || rest.starts_with('_') {
            let marker = &rest[..1];
            // `snake_case` is a word, not emphasis.
            let word_start = !(marker == "_" && line[..i].ends_with(char::is_alphanumeric));
            let opens = word_start && !rest[1..].starts_with(char::is_whitespace) && !rest[1..].starts_with(marker);
            opens.then(|| closing(line, i + 1, marker)).flatten().map(|close| span(1, close, 1, Look::Italic))
        } else if rest.starts_with('[') {
            rest.find("](").and_then(|mid| {
                let close = rest[mid..].find(')')? + mid;
                (mid > 1).then(|| Styled {
                    whole: offset + i..offset + i + close + 1,
                    content: offset + i + 1..offset + i + mid,
                    look: Look::Link,
                    markers: vec![offset + i..offset + i + 1, offset + i + mid..offset + i + close + 1],
                })
            })
        } else {
            None
        };
        match found {
            Some(styled) => {
                i = styled.whole.end - offset;
                out.push(styled);
            }
            None => i += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
}

/// How the source should look: each styled stretch, as byte ranges, with
/// the markers of the span holding `caret` kept clearer than the rest.
/// Pure and one pass over the text.
pub fn looks(text: &str, caret: usize) -> Vec<(Range<usize>, Look)> {
    let mut spans = Vec::new();
    let mut in_code = false;
    let mut offset = 0;
    for line in text.split('\n') {
        let end = offset + line.len();
        if is_fence(line) {
            let fence = offset..end;
            spans.push(Styled { whole: fence.clone(), content: end..end, look: Look::Code, markers: vec![fence] });
            in_code = !in_code;
        } else if in_code {
            if !line.is_empty() {
                spans.push(Styled { whole: offset..end, content: offset..end, look: Look::Code, markers: Vec::new() });
            }
        } else {
            let body = line.trim_start();
            let indent = line.len() - body.len();
            let hashes = body.chars().take_while(|&c| c == '#').count();
            if (1..=6).contains(&hashes) && body[hashes..].starts_with(' ') {
                let marker = offset + indent..offset + indent + hashes + 1;
                spans.push(Styled { whole: offset..end, content: marker.end..end, look: Look::Heading, markers: vec![marker] });
            } else if let Some(quoted) = body.strip_prefix('>') {
                let marker_len = 1 + (quoted.starts_with(' ') as usize);
                let marker = offset + indent..offset + indent + marker_len;
                spans.push(Styled { whole: offset..end, content: marker.end..end, look: Look::Quote, markers: vec![marker] });
            }
            inline_spans(line, offset, &mut spans);
        }
        offset = end + 1;
    }
    let mut out = Vec::new();
    for span in spans {
        if !span.content.is_empty() {
            out.push((span.content.clone(), span.look));
        }
        let near = span.whole.start <= caret && caret <= span.whole.end;
        for marker in span.markers.into_iter().filter(|m| !m.is_empty()) {
            out.push((marker, if near { Look::Marker } else { Look::FarMarker }));
        }
    }
    out
}

/// Which way a block of text reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Ltr,
    Rtl,
}

/// Whether `c` is a letter of a right-to-left script (Hebrew, Arabic,
/// Syriac, Thaana, N'Ko and their presentation forms).
fn is_rtl(c: char) -> bool {
    matches!(c, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}' | '\u{10800}'..='\u{10FFF}' | '\u{1E800}'..='\u{1EFFF}')
}

/// The direction of the first letter in `text` that has one; code spans
/// and chips don't count.
fn first_strong(text: &str) -> Option<Direction> {
    let mut in_code = false;
    for c in text.chars() {
        if c == '`' {
            in_code = !in_code;
        } else if !in_code && is_rtl(c) {
            return Some(Direction::Rtl);
        } else if !in_code && c.is_alphabetic() {
            return Some(Direction::Ltr);
        }
    }
    None
}

/// The direction of each block of `text` (a run of lines between blank
/// lines), as T3 Code sets it: by the block's first strong letter; a block
/// without letters yet continues the one above (a new line after Arabic
/// starts on the right); code blocks stay left to right. Byte ranges.
pub fn block_directions(text: &str) -> Vec<(Range<usize>, Direction)> {
    let mut out = Vec::new();
    let mut previous = Direction::Ltr;
    let mut offset = 0;
    let mut block_start: Option<usize> = None;
    let mut in_code = false;
    let mut code_start = 0;
    let lines: Vec<&str> = text.split('\n').collect();
    let flush = |start: usize, end: usize, out: &mut Vec<(Range<usize>, Direction)>, previous: &mut Direction| {
        let dir = first_strong(&text[start..end]).unwrap_or(*previous);
        out.push((start..end, dir));
        *previous = dir;
    };
    for line in lines {
        let end = offset + line.len();
        if is_fence(line) {
            if let Some(start) = block_start.take() {
                flush(start, offset.saturating_sub(1).max(start), &mut out, &mut previous);
            }
            if in_code {
                out.push((code_start..end, Direction::Ltr));
            } else {
                code_start = offset;
            }
            in_code = !in_code;
        } else if !in_code {
            if line.trim().is_empty() {
                if let Some(start) = block_start.take() {
                    flush(start, offset.saturating_sub(1).max(start), &mut out, &mut previous);
                }
            } else if block_start.is_none() {
                block_start = Some(offset);
            }
        }
        offset = end + 1;
    }
    if in_code {
        out.push((code_start..text.len(), Direction::Ltr));
    } else if let Some(start) = block_start {
        flush(start, text.len(), &mut out, &mut previous);
    }
    out
}

/// The direction of the block the caret is in (or ends): the field reads
/// that way while it is being written.
pub fn direction_at(text: &str, caret: usize) -> Direction {
    let blocks = block_directions(text);
    blocks
        .iter()
        .find(|(r, _)| r.start <= caret && caret <= r.end)
        .or_else(|| blocks.iter().rev().find(|(r, _)| r.end <= caret))
        .map_or(Direction::Ltr, |(_, d)| *d)
}

/// A change that leaves a range selected: replace `range` with `text`,
/// then select `select` (byte offsets in the new text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrap {
    pub range: Range<usize>,
    pub text: String,
    pub select: Range<usize>,
}

/// Inline styles the formatting keys toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Mod+B: `**bold**`.
    Bold,
    /// Mod+I: `*italic*`.
    Italic,
    /// Mod+Shift+S: `~~strike~~`.
    Strike,
    /// Mod+E: `` `code` ``.
    Code,
}

impl Mark {
    pub fn marker(self) -> &'static str {
        match self {
            Mark::Bold => "**",
            Mark::Italic => "*",
            Mark::Strike => "~~",
            Mark::Code => "`",
        }
    }
}

/// How many `c` end `s`.
fn run_end(s: &str, c: char) -> usize {
    s.chars().rev().take_while(|&x| x == c).count()
}

/// How many `c` start `s`.
fn run_start(s: &str, c: char) -> usize {
    s.chars().take_while(|&x| x == c).count()
}

/// Whether a run of `n` marker characters holds `marker` (for `*`, an odd
/// run: `*a*` or `***a***`, not the bold `**a**`).
fn run_holds(n: usize, marker: &str) -> bool {
    match marker {
        "*" => n % 2 == 1,
        "**" => n >= 2,
        _ => n >= marker.chars().count(),
    }
}

/// Toggles `mark` on the selected text: markers around it (or just inside
/// it) come off, else it is wrapped. The text stays selected. `None` when
/// nothing is selected.
pub fn toggle_mark(text: &str, selection: Range<usize>, mark: Mark) -> Option<Wrap> {
    if selection.is_empty() || selection.end > text.len() {
        return None;
    }
    let marker = mark.marker();
    let m = marker.len();
    let c = marker.chars().next()?;
    let selected = &text[selection.clone()];
    let (before, after) = (&text[..selection.start], &text[selection.end..]);
    // `**word**` with `word` selected: the markers outside come off.
    if run_holds(run_end(before, c), marker) && run_holds(run_start(after, c), marker) {
        let range = selection.start - m..selection.end + m;
        let start = range.start;
        return Some(Wrap { range, text: selected.to_owned(), select: start..start + selected.len() });
    }
    // `**word**` selected whole: the markers inside come off.
    if selected.len() > 2 * m && run_holds(run_start(selected, c), marker) && run_holds(run_end(selected, c), marker) {
        let inner = &selected[m..selected.len() - m];
        let start = selection.start;
        return Some(Wrap { range: selection, text: inner.to_owned(), select: start..start + inner.len() });
    }
    Some(surround_with(selection, selected, marker, marker))
}

fn surround_with(selection: Range<usize>, selected: &str, open: &str, close: &str) -> Wrap {
    let start = selection.start + open.len();
    Wrap { range: selection, text: format!("{open}{selected}{close}"), select: start..start + selected.len() }
}

/// What typing `typed` over a selection closes with: brackets, quotes and
/// emphasis markers wrap the selection instead of replacing it.
pub fn closer(typed: char) -> Option<char> {
    Some(match typed {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        '\'' | '"' | '`' | '*' | '_' => typed,
        '“' => '”',
        '«' => '»',
        _ => return None,
    })
}

/// Typing `typed` with `selection` selected: wraps the selection when
/// `typed` opens a pair. The selection stays, inside the new pair.
pub fn surround(text: &str, selection: Range<usize>, typed: char) -> Option<Wrap> {
    if selection.is_empty() || selection.end > text.len() {
        return None;
    }
    let close = closer(typed)?;
    let selected = &text[selection.clone()];
    Some(surround_with(selection, selected, &typed.to_string(), &close.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies `wrap` and shows the selection as `[` … `]`.
    fn wrapped(text: &str, wrap: Wrap) -> String {
        let mut out = String::new();
        out.push_str(&text[..wrap.range.start]);
        out.push_str(&wrap.text);
        out.push_str(&text[wrap.range.end..]);
        out.insert(wrap.select.end, '⟧');
        out.insert(wrap.select.start, '⟦');
        out
    }

    fn sel(text: &str, part: &str) -> Range<usize> {
        let start = text.find(part).unwrap();
        start..start + part.len()
    }

    /// The looks of `text` (caret at the end), as `look:text` strings.
    fn shown(text: &str, caret: usize) -> Vec<String> {
        looks(text, caret).into_iter().map(|(r, look)| format!("{look:?}:{}", &text[r])).collect()
    }

    #[test]
    fn the_source_is_styled_and_markers_away_from_the_caret_dim() {
        let text = "# Plan\nUse **bold**, *it*, ~~old~~ and `code`; see [docs](https://x).";
        let far = shown(text, 0);
        for expected in [
            "Heading:Plan",
            "Bold:bold",
            "FarMarker:**",
            "Italic:it",
            "Strike:old",
            "Code:code",
            "Link:docs",
            "FarMarker:](https://x)",
        ] {
            assert!(far.contains(&expected.to_owned()), "{expected} in {far:?}");
        }
        assert!(far.contains(&"Marker:# ".to_owned()), "the caret's heading keeps its marker clear");
        let caret_in_bold = text.find("bold").unwrap() + 2;
        let near = shown(text, caret_in_bold);
        assert_eq!(near.iter().filter(|s| *s == "Marker:**").count(), 2, "{near:?}");
        assert!(near.contains(&"FarMarker:# ".to_owned()));
    }

    #[test]
    fn code_blocks_quotes_and_words_with_underscores() {
        let text = "> quoted\n```rust\nlet **x** = 1;\n```\nsnake_case_name and _it_";
        let s = shown(text, text.len());
        assert!(s.contains(&"Quote:quoted".to_owned()));
        assert!(s.contains(&"Code:let **x** = 1;".to_owned()), "code is code: {s:?}");
        assert!(!s.contains(&"Bold:x".to_owned()), "no bold inside a code block");
        assert!(s.contains(&"FarMarker:```rust".to_owned()));
        assert!(!s.iter().any(|x| x == "Italic:case"), "snake_case is a word: {s:?}");
        assert!(s.contains(&"Italic:it".to_owned()));
        assert!(shown("2 * 3 * 4", 0).iter().all(|s| !s.starts_with("Italic")), "spaced stars are arithmetic");
    }

    #[test]
    fn styling_a_long_message_is_quick() {
        let text = "Some **bold** and `code` in a line.\n".repeat(2_000);
        let start = std::time::Instant::now();
        assert!(!looks(&text, 10).is_empty());
        assert!(start.elapsed() < std::time::Duration::from_millis(100));
    }

    #[test]
    fn each_block_reads_the_way_its_first_letter_does() {
        let text = "Fix the parser\n\nمرحبا بالعالم\n123\n\n```\nلا\n```\n\n`code` שלום";
        let dirs: Vec<Direction> = block_directions(text).into_iter().map(|(_, d)| d).collect();
        assert_eq!(dirs, vec![Direction::Ltr, Direction::Rtl, Direction::Ltr, Direction::Rtl]);
        let arabic = text.find("مرحبا").unwrap();
        assert_eq!(direction_at(text, arabic + 2), Direction::Rtl);
        assert_eq!(direction_at(text, 3), Direction::Ltr);
        // A block with no letters yet continues the one above.
        let typing = "שלום\n\n12";
        assert_eq!(direction_at(typing, typing.len()), Direction::Rtl);
        assert_eq!(direction_at("", 0), Direction::Ltr);
    }

    #[test]
    fn formatting_keys_wrap_and_unwrap_the_selection() {
        let t = "make it bold now";
        assert_eq!(wrapped(t, toggle_mark(t, sel(t, "bold"), Mark::Bold).unwrap()), "make it **⟦bold⟧** now");
        let t = "make it **bold** now";
        assert_eq!(wrapped(t, toggle_mark(t, sel(t, "bold"), Mark::Bold).unwrap()), "make it ⟦bold⟧ now", "off again");
        assert_eq!(wrapped(t, toggle_mark(t, sel(t, "**bold**"), Mark::Bold).unwrap()), "make it ⟦bold⟧ now", "selected whole");
        // Italic inside bold adds a star; it doesn't take one of bold's.
        assert_eq!(wrapped(t, toggle_mark(t, sel(t, "bold"), Mark::Italic).unwrap()), "make it ***⟦bold⟧*** now");
        let t = "an *idea*";
        assert_eq!(wrapped(t, toggle_mark(t, sel(t, "idea"), Mark::Italic).unwrap()), "an ⟦idea⟧");
        let t = "run cargo test";
        assert_eq!(wrapped(t, toggle_mark(t, sel(t, "cargo test"), Mark::Code).unwrap()), "run `⟦cargo test⟧`");
        assert_eq!(wrapped(t, toggle_mark(t, sel(t, "test"), Mark::Strike).unwrap()), "run cargo ~~⟦test⟧~~");
        assert_eq!(toggle_mark(t, 3..3, Mark::Bold), None, "nothing selected: the key does what it does elsewhere");
    }

    #[test]
    fn typing_a_bracket_or_quote_over_a_selection_wraps_it() {
        let t = "see the docs";
        assert_eq!(wrapped(t, surround(t, sel(t, "docs"), '(').unwrap()), "see the (⟦docs⟧)");
        assert_eq!(wrapped(t, surround(t, sel(t, "docs"), '"').unwrap()), "see the \"⟦docs⟧\"");
        assert_eq!(wrapped(t, surround(t, sel(t, "the docs"), '_').unwrap()), "see _⟦the docs⟧_");
        assert_eq!(wrapped(t, surround(t, sel(t, "docs"), '“').unwrap()), "see the “⟦docs⟧”");
        assert_eq!(surround(t, sel(t, "docs"), 'x'), None, "other keys replace the selection");
        assert_eq!(surround(t, 4..4, '('), None);
    }

    /// Applies `edit` and shows the caret as `|`.
    fn apply(text: &str, edit: Edit) -> String {
        let mut out = String::with_capacity(text.len() + edit.text.len() + 1);
        out.push_str(&text[..edit.range.start]);
        out.push_str(&edit.text);
        out.push_str(&text[edit.range.end..]);
        out.insert(edit.caret, '|');
        out
    }

    fn split(with_caret: &str) -> (String, usize) {
        let caret = with_caret.find('|').unwrap();
        (with_caret.replacen('|', "", 1), caret)
    }

    fn newline(with_caret: &str) -> Option<String> {
        let (text, caret) = split(with_caret);
        on_newline(&text, caret).map(|e| apply(&text, e))
    }

    fn tab(with_caret: &str, outdent: bool) -> Option<String> {
        let (text, caret) = split(with_caret);
        on_tab(&text, caret, outdent).map(|e| apply(&text, e))
    }

    fn backspace(with_caret: &str) -> Option<String> {
        let (text, caret) = split(with_caret);
        on_backspace(&text, caret).map(|e| apply(&text, e))
    }

    #[test]
    fn lists_continue_with_the_next_marker() {
        assert_eq!(newline("- one|").as_deref(), Some("- one\n- |"));
        assert_eq!(newline("* one|").as_deref(), Some("* one\n* |"));
        assert_eq!(newline("1. one|").as_deref(), Some("1. one\n2. |"));
        assert_eq!(newline("9) nine|").as_deref(), Some("9) nine\n10) |"));
        assert_eq!(newline("- [x] done|").as_deref(), Some("- [x] done\n- [ ] |"), "a new task starts open");
        assert_eq!(newline("> quoted|").as_deref(), Some("> quoted\n> |"));
        assert_eq!(newline("  - nested|").as_deref(), Some("  - nested\n  - |"));
        assert_eq!(newline("- spl|it").as_deref(), Some("- spl\n- |it"), "splits the item at the caret");
        assert_eq!(newline("plain text|"), None);
        assert_eq!(newline("-not a list|"), None);
        assert_eq!(newline("2024. was a year|").as_deref(), Some("2024. was a year\n2025. |"));
        assert_eq!(newline("12345678901. too long|"), None, "a long number is not an item");
    }

    #[test]
    fn an_empty_item_ends_the_list_or_steps_out() {
        assert_eq!(newline("- one\n- |").as_deref(), Some("- one\n|"));
        assert_eq!(newline("- one\n  - |").as_deref(), Some("- one\n- |"));
        assert_eq!(newline("1. one\n2. |").as_deref(), Some("1. one\n|"));
    }

    #[test]
    fn tab_nests_list_items_and_shift_tab_brings_them_back() {
        assert_eq!(tab("- one\n- tw|o", false).as_deref(), Some("- one\n  - tw|o"));
        assert_eq!(tab("  - tw|o", true).as_deref(), Some("- tw|o"));
        assert_eq!(tab("- tw|o", true), None, "already at the top");
        assert_eq!(tab("plain|", false), None, "Tab keeps its own meaning outside lists");
    }

    #[test]
    fn code_blocks_keep_their_indent() {
        assert_eq!(newline("```rust\nfn main() {|\n```").as_deref(), Some("```rust\nfn main() {\n    |\n```"));
        assert_eq!(newline("```\n    let x = 1;|\n```").as_deref(), Some("```\n    let x = 1;\n    |\n```"));
        assert_eq!(newline("```\nflat|\n```"), None, "nothing to keep: a plain new line");
        assert_eq!(newline("```\n- not a list|\n```"), None, "lists don't continue inside code");
        assert_eq!(tab("```\nx|\n```", false).as_deref(), Some("```\nx    |\n```"));
        assert_eq!(tab("```\n    x|\n```", true).as_deref(), Some("```\nx|\n```"));
    }

    #[test]
    fn opening_a_fence_closes_it() {
        assert_eq!(newline("```rust|").as_deref(), Some("```rust\n|\n```"));
        assert_eq!(newline("```rust|\nfn x() {}\n```"), None, "already closed");
        assert_eq!(newline("```\ncode\n```|"), None, "a closing fence is just a line end");
    }

    #[test]
    fn backspace_drops_markers_and_unwraps_code() {
        assert_eq!(backspace("- |").as_deref(), Some("|"));
        assert_eq!(backspace("  - |x").as_deref(), Some("- |x"), "nested: steps out first");
        assert_eq!(backspace("3. |").as_deref(), Some("|"));
        assert_eq!(backspace("- x|"), None, "inside the text: a plain Backspace");
        assert_eq!(backspace("intro\n```rust\n|let x = 1;\nlet y;\n```\nafter").as_deref(), Some("intro\n|let x = 1;\nlet y;\nafter"));
        assert_eq!(backspace("```\n|\n```").as_deref(), Some("|"), "an empty block goes entirely");
        assert_eq!(backspace("```\n|never closed"), None);
        assert_eq!(backspace("text\n|more"), None);
    }

    #[test]
    fn the_fence_picker_completes_a_language() {
        let (text, caret) = split("Look:\n```ru|");
        let (lang, line) = fence_at(&text, caret).unwrap();
        assert_eq!(lang, "ru");
        assert_eq!(rank_languages(&lang, 3), vec!["rust", "ruby"]);
        let edit = fence_for(&text[line.clone()], "rust", line.start);
        assert_eq!(apply(&text, edit), "Look:\n```rust\n|\n```");
        assert!(fence_at("```\ncode\n```", 12).is_none(), "a closing fence");
        assert!(fence_at("``` two words", 13).is_none());
        assert_eq!(rank_languages("script", 5), vec!["typescript", "javascript"]);
    }

    #[test]
    fn non_ascii_and_odd_carets_are_safe() {
        assert_eq!(newline("- héllo|").as_deref(), Some("- héllo\n- |"));
        assert!(on_newline("- é", 3).is_none(), "not a char boundary");
        assert!(on_tab("x", 5, false).is_none());
        assert!(on_backspace("", 0).is_none());
    }
}
