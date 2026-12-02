//! Splitting a document into fenced code, which every rewrite leaves alone,
//! and the prose around it.

/// A stretch of the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Chunk {
    /// Lines outside code fences.
    Prose(String),
    /// A fenced code block, fences included, exactly as written.
    Code(String),
}

/// The opening fence on `line`: its character, length and indentation.
pub(crate) fn fence_open(line: &str) -> Option<(char, usize, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let ch = rest.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = rest.chars().take_while(|c| *c == ch).count();
    if run < 3 {
        return None;
    }
    // A backtick fence's info string can't hold a backtick.
    if ch == '`' && rest[run..].contains('`') {
        return None;
    }
    Some((ch, run, indent))
}

/// Whether `line` closes a fence opened with `run` × `ch`.
pub(crate) fn fence_close(line: &str, ch: char, run: usize) -> bool {
    let trimmed = line.trim_end_matches(['\n', '\r']);
    let indent = trimmed.len() - trimmed.trim_start_matches(' ').len();
    if indent > 3 {
        return false;
    }
    let rest = &trimmed[indent..];
    let n = rest.chars().take_while(|c| *c == ch).count();
    n >= run && rest[n * ch.len_utf8()..].trim().is_empty()
}

/// `text` as prose and code chunks, in order; joined they give `text` back.
/// An unclosed fence runs to the end, as CommonMark reads it.
pub(crate) fn chunks(text: &str) -> Vec<Chunk> {
    let mut out = Vec::new();
    let mut prose = String::new();
    let mut code = String::new();
    let mut open: Option<(char, usize)> = None;
    for line in text.split_inclusive('\n') {
        match open {
            Some((ch, run)) => {
                code.push_str(line);
                if fence_close(line, ch, run) {
                    out.push(Chunk::Code(std::mem::take(&mut code)));
                    open = None;
                }
            }
            None => match fence_open(line) {
                Some((ch, run, _)) => {
                    if !prose.is_empty() {
                        out.push(Chunk::Prose(std::mem::take(&mut prose)));
                    }
                    code.push_str(line);
                    open = Some((ch, run));
                }
                None => prose.push_str(line),
            },
        }
    }
    if !code.is_empty() {
        out.push(Chunk::Code(code));
    }
    if !prose.is_empty() {
        out.push(Chunk::Prose(prose));
    }
    out
}

/// A tilde fence long enough to hold `body`: one longer than any tilde
/// run that starts a line in it.
pub(crate) fn tilde_fence(body: &str) -> String {
    let longest = body.lines().map(|l| l.trim_start().chars().take_while(|c| *c == '~').count()).max().unwrap_or(0);
    "~".repeat((longest + 1).max(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_fences_are_kept_whole() {
        let text = "a\n```rust\nlet x = `$1`;\n```\nb\n~~~\nopen";
        let parts = chunks(text);
        assert_eq!(
            parts,
            vec![
                Chunk::Prose("a\n".into()),
                Chunk::Code("```rust\nlet x = `$1`;\n```\n".into()),
                Chunk::Prose("b\n".into()),
                Chunk::Code("~~~\nopen".into()),
            ]
        );
        let joined: String = parts.iter().map(|c| match c {
            Chunk::Prose(s) | Chunk::Code(s) => s.as_str(),
        }).collect();
        assert_eq!(joined, text);
    }

    #[test]
    fn a_longer_fence_holds_a_shorter_one() {
        let text = "````md\n```js\nx\n```\n````\nafter";
        assert_eq!(chunks(text)[0], Chunk::Code("````md\n```js\nx\n```\n````\n".into()));
        assert_eq!(tilde_fence("~~~\nx\n~~~~"), "~~~~~");
    }
}
