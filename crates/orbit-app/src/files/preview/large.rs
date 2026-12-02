//! Whole large text files: read in parts, indexed by line off the UI
//! thread, and drawn as one virtualized list of lines (only the visible
//! ones are laid out), up to [`MAX_LARGE`] bytes.

use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The largest text file read whole.
pub const MAX_LARGE: u64 = 256 * 1024 * 1024;
/// Characters of one line drawn; the rest of a longer line is cut with an
/// ellipsis (Copy contents still copies it whole).
const MAX_LINE_DRAWN: usize = 4_096;

/// A text and where each of its lines starts.
pub struct LargeText {
    text: String,
    /// Byte offset of each line's start.
    starts: Vec<usize>,
    /// The longest line, by characters drawn.
    widest: usize,
    /// The bytes held invalid UTF-8, shown as U+FFFD.
    not_utf8: bool,
}

impl LargeText {
    /// Indexes `bytes` (invalid UTF-8 replaced). Linear; run it off the UI
    /// thread.
    pub fn new(bytes: &[u8]) -> Self {
        let not_utf8 = std::str::from_utf8(bytes).is_err();
        let text = String::from_utf8_lossy(bytes).into_owned();
        let mut starts = vec![0];
        starts.extend(line_breaks(text.as_bytes()).map(|ix| ix + 1));
        // A final line break doesn't start an empty line.
        if starts.len() > 1 && *starts.last().unwrap() == text.len() {
            starts.pop();
        }
        let widest = (0..starts.len()).map(|ix| line_range(&text, &starts, ix).len()).max().unwrap_or(0);
        Self { widest: widest.min(MAX_LINE_DRAWN), text, starts, not_utf8 }
    }

    pub fn lines(&self) -> usize {
        self.starts.len()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The file is not UTF-8 text: what can't be read shows as U+FFFD.
    pub fn not_utf8(&self) -> bool {
        self.not_utf8
    }

    /// Line `ix` (0-based) without its line break.
    pub fn line(&self, ix: usize) -> &str {
        &self.text[line_range(&self.text, &self.starts, ix)]
    }
}

/// The index of the last byte of each line break: `\r\n`, a lone `\n`, or
/// a lone `\r` (classic Mac files).
fn line_breaks(bytes: &[u8]) -> impl Iterator<Item = usize> + '_ {
    bytes.iter().enumerate().filter_map(|(ix, b)| match b {
        b'\n' => Some(ix),
        b'\r' if bytes.get(ix + 1) != Some(&b'\n') => Some(ix),
        _ => None,
    })
}

/// Lines in `text`, each `\r\n`, `\n` or lone `\r` one break; a final
/// break doesn't start an empty line, and empty text is one line.
pub fn count_lines(text: &str) -> usize {
    let breaks = line_breaks(text.as_bytes()).count();
    let trailing = breaks > 0 && text.ends_with(['\n', '\r']);
    (breaks + 1 - usize::from(trailing)).max(1)
}

fn line_range(text: &str, starts: &[usize], ix: usize) -> std::ops::Range<usize> {
    let start = starts[ix];
    let mut end = starts.get(ix + 1).copied().unwrap_or(text.len());
    let bytes = text.as_bytes();
    if end > start && bytes[end - 1] == b'\n' {
        end -= 1;
    }
    if end > start && bytes[end - 1] == b'\r' {
        end -= 1;
    }
    start..end
}

/// What a line looks like drawn: cut at [`MAX_LINE_DRAWN`] characters,
/// tabs as four spaces.
fn drawn(line: &str) -> SharedString {
    let mut out: String = line.chars().take(MAX_LINE_DRAWN).collect();
    if out.len() < line.len() {
        out.push('…');
    }
    out.replace('\t', "    ").into()
}

/// The lines as a list with line numbers; `highlight` marks one line (the
/// one gone to).
pub fn render_large(text: Arc<LargeText>, scroll: &UniformListScrollHandle, highlight: Option<usize>, cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let digits = text.lines().to_string().len().max(3);
    let gutter = rems(digits as f32 * 0.55 + 1.0);
    let widest = text.widest;
    let list = uniform_list("large-text", text.lines(), move |range, _, cx| {
        let theme = cx.theme().clone();
        range
            .map(|ix| {
                h_flex()
                    .id(("large-line", ix))
                    .h(rems(1.25))
                    .min_w(rems(widest as f32 * 0.55 + 4.0))
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .when(highlight == Some(ix), |el| el.bg(theme.accent.opacity(0.5)))
                    .child(div().flex_none().w(gutter).pr_3().text_right().text_color(theme.muted_foreground).child((ix + 1).to_string()))
                    .child(div().flex_none().whitespace_nowrap().child(drawn(text.line(ix))))
            })
            .collect()
    })
    .track_scroll(scroll)
    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
    .with_width_from_item(Some(0))
    .size_full();
    div().flex_1().min_h_0().size_full().bg(theme.background).child(list).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{LargeText, MAX_LINE_DRAWN, count_lines, drawn};

    #[test]
    fn large_texts_index_their_lines() {
        let text = LargeText::new(b"one\r\ntwo\n\nfour\tx\n");
        assert_eq!(text.lines(), 4);
        assert_eq!((text.line(0), text.line(1), text.line(2), text.line(3)), ("one", "two", "", "four\tx"));
        assert_eq!(LargeText::new(b"no break").lines(), 1);
        assert_eq!(LargeText::new(b"").lines(), 1);
        assert_eq!(drawn("a\tb").as_ref(), "a    b");
        let long = "x".repeat(MAX_LINE_DRAWN + 5);
        assert_eq!(drawn(&long).chars().count(), MAX_LINE_DRAWN + 1);
    }

    #[test]
    fn carriage_return_line_endings_count_as_lines() {
        // Classic Mac files end lines with a lone CR.
        let cr = LargeText::new(b"one\rtwo\r\rfour\r");
        assert_eq!(cr.lines(), 4);
        assert_eq!((cr.line(0), cr.line(1), cr.line(2), cr.line(3)), ("one", "two", "", "four"));
        let mixed = LargeText::new(b"a\r\nb\rc\nd");
        assert_eq!((mixed.lines(), mixed.line(1), mixed.line(2)), (4, "b", "c"));
        // Over the editor's limit either way, so a CR file goes to the large view too.
        let cr = "x\r".repeat(50_001);
        assert_eq!(count_lines(&cr), 50_001);
        assert_eq!(count_lines(&cr), count_lines(&"x\n".repeat(50_001)));
        assert_eq!(count_lines("one\r\ntwo\r\nthree\r\rfour"), 5);
        assert_eq!((count_lines(""), count_lines("a"), count_lines("a\n"), count_lines("\n")), (1, 1, 1, 1));
        assert_eq!(count_lines("a\n\n"), 2);
    }

    #[test]
    fn invalid_utf8_is_flagged() {
        assert!(LargeText::new(b"Caf\xE9\n").not_utf8());
        assert!(!LargeText::new("Caf\u{e9} \u{FFFD}".as_bytes()).not_utf8());
    }
}
