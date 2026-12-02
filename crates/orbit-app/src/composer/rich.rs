//! The composer's text drawn as rich text: the message stays its Markdown
//! source (what the agent reads), styled in place. Headings and bold are
//! bold, emphasis is italic, code sits on a tint, links take the link
//! colour, and the markers themselves (`**`, `# `, fences, a link's
//! address) are drawn quietly, more quietly away from the caret. Misspelt
//! words get a wavy underline (`spell`).
//!
//! The styling is a set of text decorations on the field, recomputed when
//! the text or the caret changes (`markdown::looks`, one pass over the
//! text); nothing in the text changes. Settings › Composer › Markdown
//! editing turns the styling off.

use std::hash::{Hash as _, Hasher as _};
use std::ops::Range;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::TextDecoration;
use gpui_kit::*;

use super::Composer;
use super::markdown::{self, Look};

/// What the decorations were last made from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct LooksKey {
    text: u64,
    caret: usize,
    styled: bool,
    spelling: u64,
    dark: bool,
}

fn hash_of(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// The style for one look.
fn style_for(look: Look, theme: &gpui_kit::component::Theme) -> HighlightStyle {
    let quiet = theme.muted_foreground;
    match look {
        Look::Heading | Look::Bold => HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() },
        Look::Italic => HighlightStyle { font_style: Some(FontStyle::Italic), ..Default::default() },
        Look::Strike => HighlightStyle {
            strikethrough: Some(StrikethroughStyle { thickness: px(1.), color: Some(quiet) }),
            ..Default::default()
        },
        Look::Code => HighlightStyle { background_color: Some(theme.muted), ..Default::default() },
        Look::Quote => HighlightStyle { color: Some(quiet), ..Default::default() },
        Look::Link => HighlightStyle { color: Some(theme.link), ..Default::default() },
        Look::Marker => HighlightStyle { color: Some(quiet), ..Default::default() },
        Look::FarMarker => HighlightStyle { color: Some(quiet), fade_out: Some(0.5), ..Default::default() },
    }
}

/// A misspelt word's underline.
fn misspelt(theme: &gpui_kit::component::Theme) -> HighlightStyle {
    HighlightStyle {
        underline: Some(UnderlineStyle { thickness: px(1.), color: Some(theme.danger), wavy: true }),
        ..Default::default()
    }
}

/// The decorations for `text`: its looks, then the misspelt words (which
/// add an underline to whatever look they are in).
pub(super) fn decorations(
    text: &str,
    caret: usize,
    styled: bool,
    spelling: &[Range<usize>],
    chips: &[Range<usize>],
    theme: &gpui_kit::component::Theme,
) -> Vec<TextDecoration> {
    let outside_chips = |r: &Range<usize>| !chips.iter().any(|c| c.start < r.end && r.start < c.end);
    let mut out: Vec<TextDecoration> = if styled {
        markdown::looks(text, caret)
            .into_iter()
            .filter(|(r, _)| outside_chips(r))
            .map(|(r, look)| TextDecoration::new(r, style_for(look, theme)))
            .collect()
    } else {
        Vec::new()
    };
    let underline = misspelt(theme);
    out.extend(spelling.iter().filter(|r| r.end <= text.len() && outside_chips(r)).map(|r| TextDecoration::new(r.clone(), underline)));
    out
}

impl Composer {
    /// Restyles the field when its text, caret or misspellings changed.
    /// Called while rendering: it costs a hash of the text when nothing
    /// changed.
    pub(super) fn sync_looks(&mut self, cx: &mut Context<Self>) {
        let styled = crate::prefs::get(cx).markdown_editing;
        let input = self.input.read(cx);
        let text = input.value();
        let caret = input.cursor();
        let spelling = self.spell.ranges();
        let key = LooksKey {
            text: hash_of(&text),
            caret,
            styled,
            spelling: self.spell.revision(),
            dark: cx.theme().mode.is_dark(),
        };
        if self.looks_key == Some(key) {
            return;
        }
        self.looks_key = Some(key);
        let chips: Vec<Range<usize>> = input.tokens().iter().map(|t| t.range()).collect();
        let theme = cx.theme().clone();
        let decorations = decorations(&text, caret, styled, spelling, &chips, &theme);
        self.input.update(cx, |input, cx| input.set_decorations(decorations, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::decorations;

    #[test]
    fn chips_stay_plain_and_misspellings_are_underlined() {
        let theme = gpui_kit::component::Theme::default();
        let text = "Fix **this** in @src/**x**.rs teh end";
        let chip_start = text.find('@').unwrap();
        let chip = chip_start..chip_start + "@src/**x**.rs".len();
        let typo = text.find("teh").unwrap();
        let typo = typo..typo + 3;
        let decorated = decorations(text, 0, true, std::slice::from_ref(&typo), std::slice::from_ref(&chip), &theme);
        assert!(decorated.iter().all(|d| d.range.end <= chip.start || d.range.start >= chip.end), "nothing styled in a chip");
        assert!(decorated.iter().any(|d| &text[d.range.clone()] == "this"));
        assert!(decorated.iter().any(|d| &text[d.range.clone()] == "teh" && d.style.underline.is_some_and(|u| u.wavy)));
        let plain = decorations(text, 0, false, &[], &[], &theme);
        assert!(plain.is_empty(), "styling off, no misspellings: nothing drawn");
    }
}
