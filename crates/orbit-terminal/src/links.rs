//! Finds links in terminal text: URLs, and file paths with an optional
//! position (`src/main.rs:12:5`, `src/a.ts(12,5)`, `File "a.py", line 3`).
//!
//! Detection is a small scanner, not a regex: it takes the token around the
//! hovered column and decides what it is. A URL needs a known scheme. A path
//! needs to look like one, so prose and addresses stay text:
//!
//! * `/abs`, `./rel`, `../rel`, `~/home` and `C:\drive` paths always link;
//! * `dir/name.ext` and `dir/name:12` link (a separator and an extension or
//!   a position);
//! * a bare `name.ext` links only with a line and a column (`main.rs:12:5`)
//!   or a compiler's `(12,5)`, so `example.com:8080` does not.
//!
//! Positions are read as compilers, linters and stack traces write them:
//! `:line`, `:line:col`, `(line)`, `(line,col)`, `:[line,col]`, and Python's
//! `"file", line N`. Text after a position (grep's `a.rs:12:fn main`) is not
//! part of the link.

/// Schemes opened in the browser or mail client. Anything else (e.g.
/// `javascript:`) is never treated as a link.
const SCHEMES: [&str; 5] = ["https://", "http://", "file://", "mailto:", "ftp://"];

/// Stands in for the second column of a wide character, so a line stays one
/// char per column and a path with wide characters is one token.
pub const WIDE_SPACER: char = '\u{200B}';

/// What a link opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    /// A web, mail or `file://` address.
    Url(String),
    /// A file, as written (relative paths are the owner's to resolve), and
    /// the 1-based position named after it.
    Path { path: String, line: Option<u32>, column: Option<u32> },
}

/// The link covering `col` in `line` (one char per column) and its column
/// range, if any: a URL, else a path.
pub fn link_at(line: &[char], col: usize) -> Option<(std::ops::Range<usize>, LinkTarget)> {
    if let Some((range, url)) = url_at(line, col) {
        return Some((range, LinkTarget::Url(url)));
    }
    path_at(line, col)
}

/// The URL covering `col` in `line` (one char per column) and its column
/// range, if any.
pub fn url_at(line: &[char], col: usize) -> Option<(std::ops::Range<usize>, String)> {
    let (start, end) = token(line, col)?;
    let token: String = line[start..end].iter().collect();
    // A scheme may follow a prefix such as `(` or `href=`.
    let (offset, _) = SCHEMES.iter().filter_map(|s| token.find(s).map(|ix| (ix, *s))).min_by_key(|(ix, _)| *ix)?;
    let url_start = start + token[..offset].chars().count();
    if url_start > col {
        return None;
    }
    let mut url_end = end;
    // Trim trailing punctuation, keeping balanced parentheses (Wikipedia).
    while url_end > url_start {
        let c = line[url_end - 1];
        let trim = match c {
            '.' | ',' | ';' | ':' | '!' | '?' | ']' | '}' => true,
            ')' => unbalanced(&line[url_start..url_end], '(', ')'),
            _ => false,
        };
        if trim {
            url_end -= 1;
        } else if let Some(run) = closing_emphasis(line, url_start, url_end) {
            url_end -= run;
        } else {
            break;
        }
    }
    if col >= url_end {
        return None;
    }
    let url: String = line[url_start..url_end].iter().filter(|c| **c != WIDE_SPACER).collect();
    // A bare scheme is not a link.
    if SCHEMES.contains(&url.as_str()) {
        return None;
    }
    Some((url_start..url_end, url))
}

/// The file path covering `col` in `line`, with the position after it.
pub fn path_at(line: &[char], col: usize) -> Option<(std::ops::Range<usize>, LinkTarget)> {
    let (mut start, mut end) = token(line, col)?;
    // Brackets and Markdown emphasis around a path, as in a stack frame's
    // `(src/a.js:3:7)` or `**src/a.rs**`.
    loop {
        match line.get(start) {
            Some('(' | '[' | '{' | '*') if start < end => start += 1,
            // `_` and `~` open emphasis only when the token closes it too, so
            // `__init__.py` and `~/notes` keep theirs.
            Some(&mark @ ('_' | '~')) if start < end => {
                let tail = line[start..end].iter().rev().find(|c| !matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'));
                if tail == Some(&mark) && end - start > 1 {
                    start += 1;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    loop {
        let &c = line[start..end].last()?;
        let trim = match c {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => unbalanced(&line[start..end], '(', ')'),
            ']' => unbalanced(&line[start..end], '[', ']'),
            '}' => unbalanced(&line[start..end], '{', '}'),
            _ => false,
        };
        if trim {
            end -= 1;
        } else if let Some(run) = closing_emphasis(line, start, end) {
            end -= run;
        } else {
            break;
        }
    }
    if col < start || col >= end {
        return None;
    }
    let text = &line[start..end];
    let as_string: String = text.iter().collect();
    if as_string.contains("://") || is_scp_remote(&as_string) {
        return None;
    }
    let (base_len, position) = match find_position(text) {
        Some((at, len, line, column)) => (at, Some((len, line, column))),
        None => (text.len(), None),
    };
    let base: String = text[..base_len].iter().filter(|c| **c != WIDE_SPACER).collect();
    let (mut line_no, column) = position.map_or((None, None), |(_, l, c)| (Some(l), c));
    // Python: `File "/x/a.py", line 12, in f` (quotes end the token), and
    // Bash: `deploy.sh: line 12: foo: command not found`.
    let python = match line_no {
        None => python_line(&line[end..])
            .or_else(|| bash_line(&line[..start], &line[end..]))
            .inspect(|l| line_no = Some(*l))
            .is_some(),
        Some(_) => false,
    };
    if !looks_like_path(&base, line_no.is_some(), column.is_some() || python) {
        return None;
    }
    let link_end = start + base_len + position.map_or(0, |(len, _, _)| len);
    if col >= link_end {
        return None;
    }
    Some((
        start..link_end,
        LinkTarget::Path { path: base, line: line_no.filter(|l| *l > 0), column: column.filter(|c| *c > 0) },
    ))
}

/// Whether `uri` may be opened (used for OSC 8 hyperlinks as well).
pub fn is_openable(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    SCHEMES.iter().any(|s| lower.starts_with(s))
}

/// The maximal run of non-break characters around `col`.
fn token(line: &[char], col: usize) -> Option<(usize, usize)> {
    if col >= line.len() || is_break(line[col]) {
        return None;
    }
    let mut start = col;
    while start > 0 && !is_break(line[start - 1]) {
        start -= 1;
    }
    let mut end = col + 1;
    while end < line.len() && !is_break(line[end]) {
        end += 1;
    }
    Some((start, end))
}

fn is_break(c: char) -> bool {
    c.is_whitespace() || c == '\0' || matches!(c, '<' | '>' | '"' | '\'' | '`' | '\u{2502}' | '\u{2503}')
}

/// More closing than opening brackets: the last closing one is not the
/// link's.
fn unbalanced(text: &[char], open: char, close: char) -> bool {
    let opens = text.iter().filter(|&&c| c == open).count();
    let closes = text.iter().filter(|&&c| c == close).count();
    closes > opens
}

/// `git@github.com:acme/widgets.git`: a Git remote, not a path.
fn is_scp_remote(text: &str) -> bool {
    let Some((user_host, _)) = text.split_once(':') else { return false };
    let Some((user, host)) = user_host.split_once('@') else { return false };
    !user.is_empty() && !host.is_empty() && !user_host.contains(['/', '\\'])
}

/// The first position marker after a non-empty base: where it starts, how
/// many chars it takes, and the line and column it names.
fn find_position(text: &[char]) -> Option<(usize, usize, u32, Option<u32>)> {
    (1..text.len()).find_map(|at| position_at(&text[at..]).map(|(len, line, column)| (at, len, line, column)))
}

/// A position marker at the start of `rest`: `:L`, `:L:C`, `(L)`, `(L,C)`,
/// `:[L]` or `:[L,C]`.
fn position_at(rest: &[char]) -> Option<(usize, u32, Option<u32>)> {
    let number = |from: usize| -> Option<(u32, usize)> {
        let digits = rest.get(from..)?.iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        let value: String = rest[from..from + digits].iter().collect();
        Some((value.parse().ok()?, from + digits))
    };
    // `L` or `L,C`, then `close`.
    let enclosed = |from: usize, close: char| -> Option<(usize, u32, Option<u32>)> {
        let (line, at) = number(from)?;
        let (column, at) = match rest.get(at) {
            Some(',') => number(at + 1).map(|(c, at)| (Some(c), at))?,
            _ => (None, at),
        };
        (rest.get(at) == Some(&close)).then_some((at + 1, line, column))
    };
    match rest.first()? {
        ':' if rest.get(1) == Some(&'[') => enclosed(2, ']'),
        ':' => {
            let (line, at) = number(1)?;
            match rest.get(at) {
                Some(':') => match number(at + 1) {
                    Some((column, end)) => Some((end, line, Some(column))),
                    None => Some((at, line, None)),
                },
                _ => Some((at, line, None)),
            }
        }
        '(' => enclosed(1, ')'),
        _ => None,
    }
}

/// `", line 12` right after a quoted path (Python tracebacks).
fn python_line(after: &[char]) -> Option<u32> {
    let prefix: Vec<char> = "\", line ".chars().collect();
    if after.len() <= prefix.len() || after[..prefix.len()] != prefix[..] {
        return None;
    }
    let digits: String = after[prefix.len()..].iter().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// `: line 12:` right after a script named at the start of a line, as Bash
/// reports an error in a script (`deploy.sh: line 12: foo: command not
/// found`). A shell's own name may come first (`bash: deploy.sh: line 3:`).
fn bash_line(before: &[char], after: &[char]) -> Option<u32> {
    let before: String = before.iter().collect();
    let before = before.trim_start();
    let at_line_start = before.is_empty()
        || before.strip_suffix(": ").is_some_and(|shell| !shell.is_empty() && !shell.contains(char::is_whitespace));
    if !at_line_start {
        return None;
    }
    let prefix: Vec<char> = ": line ".chars().collect();
    if after.len() <= prefix.len() || after[..prefix.len()] != prefix[..] {
        return None;
    }
    let rest = &after[prefix.len()..];
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 9 || rest.get(digits) != Some(&':') {
        return None;
    }
    rest[..digits].iter().collect::<String>().parse().ok()
}

/// A run of Markdown emphasis marks (`**`, `_`, `~~`) ending `line[start..end]`
/// that closes a run of the same marks opened earlier on the line, so
/// `**see https://a.io**` links `https://a.io`. Returns the run's length.
fn closing_emphasis(line: &[char], start: usize, end: usize) -> Option<usize> {
    let &mark = line[start..end].last()?;
    if !matches!(mark, '*' | '_' | '~') {
        return None;
    }
    let run = line[start..end].iter().rev().take_while(|&&c| c == mark).count();
    if run == end - start {
        return None;
    }
    // An opening run: at least as long, not preceded by a word character
    // and followed by something other than a space.
    let mut ix = 0;
    while ix < start {
        if line[ix] != mark {
            ix += 1;
            continue;
        }
        let len = line[ix..start].iter().take_while(|&&c| c == mark).count();
        let left_ok = ix == 0 || !line[ix - 1].is_alphanumeric();
        let right_ok = line.get(ix + len).is_some_and(|c| !c.is_whitespace());
        if len >= run && left_ok && right_ok {
            return Some(run);
        }
        ix += len;
    }
    None
}

/// Whether `base` reads as a file path (see the module docs).
fn looks_like_path(base: &str, has_line: bool, strong_position: bool) -> bool {
    if base.is_empty() || base.chars().all(|c| matches!(c, '/' | '\\' | '.' | '~')) {
        return false;
    }
    let anchored = base.starts_with('/')
        || base.starts_with("./")
        || base.starts_with("../")
        || base.starts_with("~/")
        || base.starts_with(".\\")
        || base.starts_with("..\\")
        || is_drive_path(base);
    if anchored {
        return true;
    }
    let has_separator = base.contains(['/', '\\']);
    let name = base.rsplit(['/', '\\']).next().unwrap_or(base);
    if name.is_empty() {
        return false;
    }
    if has_separator {
        // Every segment must be a name (not `a//b` or `http:`).
        let segments_ok = base.split(['/', '\\']).all(|s| !s.is_empty() && !s.ends_with(':'));
        return segments_ok && (has_extension(name) || has_line);
    }
    has_extension(name) && strong_position
}

fn is_drive_path(base: &str) -> bool {
    let mut chars = base.chars();
    matches!((chars.next(), chars.next(), chars.next()), (Some(d), Some(':'), Some('\\' | '/')) if d.is_ascii_alphabetic())
}

/// `name.ext`: a stem and an extension that starts with a letter.
fn has_extension(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else { return false };
    !stem.is_empty()
        && (1..=10).contains(&ext.len())
        && ext.starts_with(|c: char| c.is_ascii_alphabetic())
        && ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(text: &str, col: usize) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        url_at(&chars, col).map(|(_, url)| url)
    }

    /// The link at the first char of `needle` in `text`, as `path[:line[:col]]`
    /// (URLs as themselves), and the text it covers.
    fn link(text: &str, needle: &str) -> Option<(String, String)> {
        let chars: Vec<char> = text.chars().collect();
        let at = text.find(needle).map(|b| text[..b].chars().count()).expect("needle");
        let (range, target) = link_at(&chars, at)?;
        let covered: String = chars[range].iter().collect();
        let target = match target {
            LinkTarget::Url(url) => url,
            LinkTarget::Path { path, line, column } => match (line, column) {
                (Some(l), Some(c)) => format!("{path}:{l}:{c}"),
                (Some(l), None) => format!("{path}:{l}"),
                _ => path,
            },
        };
        Some((target, covered))
    }

    fn target(text: &str, needle: &str) -> Option<String> {
        link(text, needle).map(|(target, _)| target)
    }

    #[test]
    fn finds_urls_and_trims_punctuation() {
        let text = "see https://example.com/a?b=c. next";
        assert_eq!(find(text, 10).as_deref(), Some("https://example.com/a?b=c"));
        assert_eq!(find(text, 2), None);
        assert_eq!(find(text, 30), None);
        assert_eq!(
            find("(https://en.wikipedia.org/wiki/Rust_(language))", 5).as_deref(),
            Some("https://en.wikipedia.org/wiki/Rust_(language)")
        );
        assert_eq!(find("href=\"http://x.io\"", 8).as_deref(), Some("http://x.io"));
        assert_eq!(find("javascript:alert(1)", 3), None);
        assert_eq!(find("https://", 2), None);
    }

    #[test]
    fn only_known_schemes_open() {
        assert!(is_openable("https://a.b"));
        assert!(is_openable("MAILTO:x@y.z"));
        assert!(!is_openable("javascript:alert(1)"));
        assert!(!is_openable("vscode://x"));
    }

    #[test]
    fn compiler_and_linter_locations() {
        // rustc, gcc, eslint, tsc's pretty output.
        assert_eq!(target("  --> src/main.rs:12:5", "src"), Some("src/main.rs:12:5".into()));
        assert_eq!(target("lib/a.c:3:14: error: x", "lib"), Some("lib/a.c:3:14".into()));
        assert_eq!(target("src/a.ts:7 warn", "src"), Some("src/a.ts:7".into()));
        // tsc's classic and MSBuild's `(line,col)`.
        assert_eq!(target("src/app.ts(12,5): error TS2322: x", "src"), Some("src/app.ts:12:5".into()));
        assert_eq!(target("C:\\work\\a.cs(3,1): error CS1002", "C:"), Some("C:\\work\\a.cs:3:1".into()));
        // A bare file name needs line and column, or a compiler's (l,c).
        assert_eq!(target("main.rs:12:5", "main"), Some("main.rs:12:5".into()));
        assert_eq!(target("index.ts(4,2): error TS1", "index"), Some("index.ts:4:2".into()));
        // Maven's `:[line,col]`.
        assert_eq!(target("Foo.java:[10,3] cannot find symbol", "Foo"), Some("Foo.java:10:3".into()));
    }

    #[test]
    fn paths_without_positions() {
        assert_eq!(target("wrote ./out/report.html", "./out"), Some("./out/report.html".into()));
        assert_eq!(target("cd /home/me/proj", "/home"), Some("/home/me/proj".into()));
        assert_eq!(target("see ~/notes.md.", "~/"), Some("~/notes.md".into()));
        assert_eq!(target("modified: crates/app/src/lib.rs", "crates"), Some("crates/app/src/lib.rs".into()));
        // The link covers the path only.
        assert_eq!(link("(src/a.js:3:7)", "src").map(|(_, c)| c), Some("src/a.js:3:7".into()));
    }

    #[test]
    fn text_after_a_position_is_not_the_link() {
        // grep -n and ripgrep.
        let (target, covered) = link("src/lib.rs:42:fn main() {", "src").unwrap();
        assert_eq!(target, "src/lib.rs:42");
        assert_eq!(covered, "src/lib.rs:42");
        assert_eq!(path_at(&"src/lib.rs:42:fn main".chars().collect::<Vec<_>>(), 15), None);
    }

    #[test]
    fn python_tracebacks_name_the_line_after_the_path() {
        let text = r#"  File "/srv/app/main.py", line 12, in run"#;
        assert_eq!(target(text, "/srv"), Some("/srv/app/main.py:12".into()));
        assert_eq!(target(r#"  File "tool.py", line 3"#, "tool"), Some("tool.py:3".into()));
    }

    #[test]
    fn prose_addresses_and_remotes_are_not_paths() {
        assert_eq!(target("listening on localhost:3000", "localhost"), None);
        assert_eq!(target("visit example.com:8080 now", "example"), None);
        assert_eq!(target("either and/or both", "and"), None);
        assert_eq!(target("version 1.2.3:4:5", "1.2"), None);
        assert_eq!(target("git@github.com:acme/widgets.git", "git@"), None);
        assert_eq!(target("a main.rs file", "main"), None);
        assert_eq!(target("speed km/h", "km"), None);
        assert_eq!(target("just / here", "/"), None);
        // A URL stays a URL.
        assert_eq!(target("open https://x.io/a/b.html:3", "https"), Some("https://x.io/a/b.html:3".into()));
    }

    #[test]
    fn markdown_emphasis_around_a_link_is_not_part_of_it() {
        assert_eq!(link("**see https://example.com**", "https"), Some(("https://example.com".into(), "https://example.com".into())));
        assert_eq!(target("**see https://example.com.**", "https"), Some("https://example.com".into()));
        assert_eq!(target("(**see https://example.com**)", "https"), Some("https://example.com".into()));
        assert_eq!(target("a stray **see (https://example.com)**", "https"), Some("https://example.com".into()));
        assert_eq!(target("~~old https://example.com/a~~", "https"), Some("https://example.com/a".into()));
        assert_eq!(target("**see ./src/app.ts**", "./src"), Some("./src/app.ts".into()));
        assert_eq!(target("**(see ./src/app.ts)**", "./src"), Some("./src/app.ts".into()));
        assert_eq!(target("(**see ./src/app.ts**)", "./src"), Some("./src/app.ts".into()));
        assert_eq!(target("**src/a.rs:3**", "src"), Some("src/a.rs:3".into()));
        assert_eq!(target("_./src/app.ts_", "./src"), Some("./src/app.ts".into()));
        assert_eq!(target("__init__.py:3:1", "__init"), Some("__init__.py:3:1".into()));
        // Marks with no opener on the line are kept.
        assert_eq!(target("see https://example.com/a_", "https"), Some("https://example.com/a_".into()));
        assert_eq!(target("snake_case https://x.io/a_", "https"), Some("https://x.io/a_".into()));
    }

    #[test]
    fn bash_errors_name_the_script_and_line() {
        assert_eq!(target("run.sh: line 3: foo: command not found", "run"), Some("run.sh:3".into()));
        assert_eq!(target("bash: deploy.sh: line 12: syntax error", "deploy"), Some("deploy.sh:12".into()));
        assert_eq!(link("run.sh: line 3: x", "run").map(|(_, c)| c), Some("run.sh".into()));
        // Only at the start of a line, and only with the closing colon.
        assert_eq!(target("my run.sh: line 3: foo: command not found", "run"), None);
        assert_eq!(target("run.sh: line 3", "run"), None);
    }

    #[test]
    fn wide_characters_stay_in_one_path() {
        let chars: Vec<char> = format!("docs/日{WIDE_SPACER}本{WIDE_SPACER}.md:2").chars().collect();
        let (_, target) = link_at(&chars, 0).unwrap();
        assert_eq!(target, LinkTarget::Path { path: "docs/日本.md".into(), line: Some(2), column: None });
    }
}
