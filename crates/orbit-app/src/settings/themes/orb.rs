//! How a theme looks before it is chosen: an orb (the theme cards, the
//! palette) and a miniature of Orbit (the colour scheme tiles), both drawn
//! from the theme file's own colours.
//!
//! These draw a theme other than the one in use, so their colours come
//! from that theme's file, not from `cx.theme()`; the only fixed colours
//! are the white and near-black an orb's base leans towards, which belong
//! to the preview itself.

use gpui_kit::component::{ThemeColor, ThemeConfig, try_parse_color};
use gpui_kit::*;

/// The colours of a theme the previews use, resolved from its file with
/// GPUI Kit's defaults for what the file leaves out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swatch {
    pub dark: bool,
    pub background: Hsla,
    pub foreground: Hsla,
    pub sidebar: Hsla,
    pub border: Hsla,
    pub muted: Hsla,
    pub primary: Hsla,
    pub popover: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    /// A selected row's fill.
    pub selection: Hsla,
}

impl Swatch {
    pub fn of(theme: &ThemeConfig) -> Self {
        let dark = theme.mode.is_dark();
        let d = if dark { ThemeColor::dark() } else { ThemeColor::light() };
        let c = &theme.colors;
        let pick = |value: &Option<SharedString>, default: Hsla| value.as_ref().and_then(|v| try_parse_color(v).ok()).unwrap_or(default);
        let background = pick(&c.background, d.background);
        Self {
            dark,
            background,
            foreground: pick(&c.foreground, d.foreground),
            sidebar: pick(&c.sidebar, background),
            border: pick(&c.border, d.border),
            muted: pick(&c.muted, d.muted),
            primary: pick(&c.primary, d.primary),
            popover: pick(&c.popover, background),
            success: pick(&c.success, d.success),
            warning: pick(&c.warning, d.warning),
            selection: pick(&c.list_active, d.list_active),
        }
    }

    /// Hairlines and placeholder text in the miniature.
    fn line(&self) -> Hsla {
        self.foreground.opacity(0.22)
    }
}

/// White and near-black: what an orb's base leans towards in light and dark
/// themes, so pale and deep themes still read as a disc on any card.
const ORB_LIGHT: Hsla = Hsla { h: 0., s: 0., l: 1., a: 1. };
const ORB_DARK: Hsla = Hsla { h: 0., s: 0., l: 0.06, a: 1. };

/// The orb's base: the background, a third of the way to white or near-black.
pub fn orb_base(swatch: &Swatch) -> Hsla {
    let target = if swatch.dark { ORB_DARK } else { ORB_LIGHT };
    swatch.background.blend(target.opacity(0.35))
}

/// The second glow: the accent turned 50° round the colour wheel, as a
/// theme's secondary action would be.
pub fn orb_glow(swatch: &Swatch) -> Hsla {
    let mut glow = swatch.primary;
    glow.h = (glow.h + 50. / 360.).fract();
    glow
}

/// A disc of `size` in a theme's colours: its tinted background with two
/// soft accent glows from opposite corners. Each layer is a full circle of
/// its own, so the round edge clips every one of them.
pub fn orb(swatch: &Swatch, size: Rems, page: Hsla) -> Div {
    let layer = || div().absolute().inset_0().rounded_full();
    let (accent, glow) = (swatch.primary, orb_glow(swatch));
    // A hairline that keeps a pale orb apart from a pale card and a deep one
    // from a deep card.
    let edge = if swatch.dark { Hsla { h: 0., s: 0., l: 1., a: 0.14 } } else { Hsla { h: 0., s: 0., l: 0., a: 0.10 } };
    div()
        .relative()
        .flex_none()
        .size(size)
        .rounded_full()
        .border_2()
        .border_color(page)
        .child(layer().bg(orb_base(swatch)))
        .child(layer().bg(linear_gradient(135., linear_color_stop(accent.opacity(0.9), 0.), linear_color_stop(accent.opacity(0.), 0.6))))
        .child(layer().bg(linear_gradient(315., linear_color_stop(glow.opacity(0.65), 0.), linear_color_stop(glow.opacity(0.), 0.55))))
        .child(layer().border_1().border_color(edge))
}

/// Orbit in miniature, in one theme's colours: a sidebar at 22 % with four
/// rows (one selected), a message bubble over two lines of reply, the
/// composer with its accent send dot, and a floating panel with green,
/// accent and amber status dots. Fills its parent; `radius` rounds the
/// corners it touches.
pub fn miniature(swatch: &Swatch, radius: Pixels) -> Div {
    let line = swatch.line();
    let at = |left: f32, top: f32, width: f32, height: f32| {
        div().absolute().left(relative(left)).top(relative(top)).w(relative(width)).h(relative(height))
    };
    let mut sidebar = div()
        .absolute()
        .left_0()
        .top_0()
        .h_full()
        .w(relative(0.22))
        .rounded_l(radius)
        .bg(swatch.sidebar)
        .border_r_1()
        .border_color(swatch.border);
    // Four rows: a search box, the selected thread and two more.
    sidebar = sidebar
        .child(at(0.12, 0.08, 0.76, 0.08).rounded_sm().bg(swatch.background).border_1().border_color(line))
        .child(at(0.12, 0.22, 0.76, 0.07).rounded_sm().bg(swatch.selection))
        .child(at(0.12, 0.33, 0.6, 0.05).rounded_sm().bg(line))
        .child(at(0.12, 0.43, 0.68, 0.05).rounded_sm().bg(line));
    let composer = at(0.26, 0.76, 0.68, 0.15)
        .rounded_md()
        .bg(swatch.popover)
        .border_1()
        .border_color(swatch.border)
        .flex()
        .items_center()
        .justify_between()
        .px(relative(0.03))
        .child(div().h(relative(0.24)).w(relative(0.36)).rounded_full().bg(line))
        .child(div().flex_none().size(rems(0.6)).rounded_full().bg(swatch.primary));
    let dot = |color: Hsla, top: f32| {
        div()
            .absolute()
            .left(relative(0.12))
            .right(relative(0.12))
            .top(relative(top))
            .h(relative(0.14))
            .flex()
            .items_center()
            .gap(relative(0.06))
            .child(div().size(rems(0.35)).flex_none().rounded_full().bg(color))
            .child(div().h(relative(0.4)).flex_1().rounded_sm().bg(line))
    };
    let panel = at(0.75, 0.08, 0.2, 0.46)
        .rounded_md()
        .bg(swatch.popover)
        .border_1()
        .border_color(swatch.border)
        .child(dot(swatch.success, 0.12))
        .child(dot(swatch.primary, 0.42))
        .child(dot(swatch.warning, 0.72));
    div()
        .absolute()
        .inset_0()
        .rounded(radius)
        .bg(swatch.background)
        .child(sidebar)
        // The user's message, then two lines of the agent's reply.
        .child(at(0.42, 0.11, 0.28, 0.1).rounded_md().bg(swatch.muted))
        .child(at(0.27, 0.3, 0.38, 0.05).rounded_sm().bg(line))
        .child(at(0.27, 0.4, 0.3, 0.05).rounded_sm().bg(line))
        .child(composer)
        .child(panel)
}

/// The left half of one miniature beside the right half of another (the
/// System tile: light on the left, dark on the right). Fills its parent.
pub fn split_miniature(left: &Swatch, right: &Swatch, radius: Pixels) -> Div {
    // Each half clips a whole-width miniature to its side.
    let half = |swatch: &Swatch, leading: bool| {
        let clip = div().absolute().top_0().h_full().w(relative(0.5)).overflow_hidden();
        let clip = if leading { clip.left_0().rounded_l(radius) } else { clip.left(relative(0.5)).rounded_r(radius) };
        let inner = div().absolute().top_0().h_full().w(relative(2.)).left(relative(if leading { 0. } else { -1. }));
        clip.child(inner.child(miniature(swatch, radius)))
    };
    div().absolute().inset_0().child(half(left, true)).child(half(right, false))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would bring in `gpui_kit::test` in place of `#[test]`.
    use super::{Swatch, orb_base, orb_glow};
    use gpui_kit::component::{ThemeColor, ThemeConfig, ThemeMode, try_parse_color};

    fn config(dark: bool, background: Option<&str>, primary: Option<&str>) -> ThemeConfig {
        let mut theme = ThemeConfig::default();
        theme.mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
        theme.colors.background = background.map(|b| b.to_owned().into());
        theme.colors.primary = primary.map(|p| p.to_owned().into());
        theme
    }

    #[test]
    fn a_swatch_reads_the_file_and_fills_gaps_from_the_defaults() {
        let swatch = Swatch::of(&config(true, Some("#102030"), None));
        assert!(swatch.dark);
        assert_eq!(swatch.background, try_parse_color("#102030").unwrap());
        assert_eq!(swatch.primary, ThemeColor::dark().primary);
        // Unset surfaces follow the background, not GPUI Kit's.
        assert_eq!(swatch.sidebar, swatch.background);
        let broken = Swatch::of(&config(false, Some("not a colour"), None));
        assert_eq!(broken.background, ThemeColor::light().background);
    }

    #[test]
    fn an_orb_leans_towards_white_or_near_black() {
        let light = Swatch::of(&config(false, Some("#808080"), Some("#ff0000")));
        let dark = Swatch::of(&config(true, Some("#808080"), Some("#ff0000")));
        assert!(orb_base(&light).l > light.background.l);
        assert!(orb_base(&dark).l < dark.background.l);
        let glow = orb_glow(&light);
        assert!((glow.h - 50. / 360.).abs() < 0.01, "the glow is the accent turned 50°");
    }
}
