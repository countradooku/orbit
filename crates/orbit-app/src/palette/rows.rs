//! How palette rows look: a leading mark, the label with the matched
//! letters drawn in the highlight color, muted context that says why the
//! row was found, and a trailing hint (keys, an age, a check).

use std::ops::Range;

use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::rank::Match;

/// Text with the ranges a query matched.
#[derive(Clone, Default)]
pub struct Text {
    pub text: SharedString,
    pub ranges: Vec<Range<usize>>,
}

impl Text {
    pub fn plain(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), ranges: Vec::new() }
    }

    pub fn matched(text: impl Into<SharedString>, found: Option<&Match>) -> Self {
        Self { text: text.into(), ranges: found.map(|m| m.ranges.clone()).unwrap_or_default() }
    }

    pub fn with_ranges(text: impl Into<SharedString>, ranges: Vec<Range<usize>>) -> Self {
        Self { text: text.into(), ranges }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The text with its matches highlighted. Ranges that are out of bounds
    /// or split a character are dropped rather than trusted.
    pub fn styled(&self, cx: &App) -> StyledText {
        let style = HighlightStyle { color: Some(cx.theme().list_highlight_foreground), ..Default::default() };
        let text = &self.text;
        let highlights: Vec<(Range<usize>, HighlightStyle)> = self
            .ranges
            .iter()
            .filter(|r| r.start < r.end && r.end <= text.len() && text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
            .map(|r| (r.clone(), style))
            .collect();
        StyledText::new(self.text.clone()).with_highlights(highlights)
    }
}

/// One line: the mark, the label, muted context (why it matched, where it
/// is) and a trailing hint.
pub fn row(lead: AnyElement, label: &Text, meta: Option<&Text>, trail: Option<AnyElement>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(h_flex().size_4().flex_none().justify_center().child(lead))
        .child(div().flex_shrink(1.).min_w_0().truncate().text_sm().child(label.styled(cx)))
        .when_some(meta.filter(|m| !m.is_empty()), |el, meta| {
            el.child(div().flex_shrink_0().max_w(rems(14.)).truncate().text_xs().text_color(theme.muted_foreground).child(meta.styled(cx)))
        })
        .child(div().flex_1())
        .children(trail)
        .into_any_element()
}

/// A line of code (a `%` hit): the text in the code font.
pub fn code_row(lead: AnyElement, label: &Text, trail: Option<AnyElement>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(h_flex().size_4().flex_none().justify_center().child(lead))
        .child(div().flex_1().min_w_0().truncate().text_xs().font_family(theme.mono_font_family.clone()).child(label.styled(cx)))
        .children(trail)
        .into_any_element()
}

/// A muted trailing note (an age, a line number).
pub fn note(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div().flex_none().text_xs().text_color(cx.theme().muted_foreground).child(text.into()).into_any_element()
}

/// A row whose mark is wider than an icon (a theme's orbs).
pub fn wide_row(lead: AnyElement, label: &Text, meta: Option<&Text>, trail: Option<AnyElement>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(lead)
        .child(div().flex_shrink(1.).min_w_0().truncate().text_sm().child(label.styled(cx)))
        .when_some(meta.filter(|m| !m.is_empty()), |el, meta| {
            el.child(div().flex_shrink_0().max_w(rems(14.)).truncate().text_xs().text_color(theme.muted_foreground).child(meta.styled(cx)))
        })
        .child(div().flex_1())
        .children(trail)
        .into_any_element()
}

/// A short muted tag at a row's end ("Current").
pub fn tag(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .flex_none()
        .px_1p5()
        .rounded(theme.radius_tokens().sm)
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text.into())
        .into_any_element()
}
