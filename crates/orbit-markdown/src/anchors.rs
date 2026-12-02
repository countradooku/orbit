//! Heading anchors: `[see setup](#setup)` in a reply jumps to its heading.

use std::ops::Range;

/// GitHub's anchor for a heading: lowercase, punctuation dropped, spaces
/// as hyphens (`"Set up & run!"` → `set-up--run`).
pub fn slug(heading: &str) -> String {
    let mut out = String::with_capacity(heading.len());
    for c in heading.trim().chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            out.extend(c.to_lowercase());
        } else if c == ' ' {
            out.push('-');
        }
    }
    out
}

/// Heading text without its inline Markdown (`**`, `` ` ``, links).
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' | '_' | '`' | '~' => {}
            '[' => {}
            ']' => {
                // `](url)`: drop the destination.
                if chars.peek() == Some(&'(') {
                    for d in chars.by_ref() {
                        if d == ')' {
                            break;
                        }
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The headings of `text` (ATX `#` headings outside code), as their
/// byte range and anchor. Repeated anchors get `-1`, `-2`, as on GitHub.
pub fn headings(text: &str) -> Vec<(Range<usize>, String)> {
    let mut out: Vec<(Range<usize>, String)> = Vec::new();
    let mut at = 0;
    let mut fence: Option<(char, usize)> = None;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        if let Some((ch, run)) = fence {
            if crate::scan::fence_close(line, ch, run) {
                fence = None;
            }
            continue;
        }
        if let Some((ch, run, _)) = crate::scan::fence_open(line) {
            fence = Some((ch, run));
            continue;
        }
        let t = line.trim_start_matches(' ');
        let hashes = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with([' ', '\t', '\n']) {
            let title = t[hashes..].trim().trim_end_matches('#').trim();
            let base = slug(&plain(title));
            let n = out.iter().filter(|(_, s)| *s == base || s.starts_with(&format!("{base}-")) && s[base.len() + 1..].chars().all(|c| c.is_ascii_digit())).count();
            let anchor = if n == 0 { base } else { format!("{base}-{n}") };
            out.push((start..start + line.trim_end().len(), anchor));
        }
    }
    out
}

/// Where the heading `#anchor` points at is in `text`.
pub fn find(text: &str, anchor: &str) -> Option<Range<usize>> {
    let anchor = anchor.trim_start_matches('#');
    let wanted = crate::directives::decode(anchor).to_lowercase();
    headings(text).into_iter().find(|(_, s)| *s == wanted).map(|(r, _)| r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_follow_github() {
        assert_eq!(slug("Set up & run!"), "set-up--run");
        assert_eq!(slug("Résumé Ünïcode"), "résumé-ünïcode");
        let text = "# Intro\n```\n# not a heading\n```\n## Set **up**\n## Set up\n";
        let h = headings(text);
        assert_eq!(h.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["intro", "set-up", "set-up-1"]);
        assert_eq!(find(text, "#set-up-1").map(|r| &text[r]), Some("## Set up"));
        assert_eq!(find(text, "#missing"), None);
    }
}
