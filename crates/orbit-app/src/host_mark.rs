//! Which host the window shows, at a glance (Settings › Chat › Host
//! mark): beside "Orbit" in the title bar, a remote host's name with its
//! own artwork, a small symmetric pattern in a color of its own, both
//! derived from the name. Two hosts rarely look alike, and
//! a host looks the same every time. This computer's own engine shows
//! nothing.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::HostMark;

use crate::app_state::AppState;

/// Cells per side of the pattern.
const SIDE: usize = 5;

/// A host's artwork: a hue (0–1) and a 5×5 pattern mirrored left to
/// right, from a hash of its name.
#[derive(Clone, Debug, PartialEq)]
pub struct Artwork {
    pub hue: f32,
    pub cells: [[bool; SIDE]; SIDE],
}

pub fn artwork(name: &str) -> Artwork {
    // FNV-1a: stable across builds and platforms.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.trim().to_lowercase().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let hue = (hash % 360) as f32 / 360.;
    let mut bits = hash >> 9;
    let mut cells = [[false; SIDE]; SIDE];
    for row in cells.iter_mut() {
        for col in 0..SIDE.div_ceil(2) {
            let on = bits & 1 == 1;
            bits >>= 1;
            row[col] = on;
            row[SIDE - 1 - col] = on;
        }
    }
    // Never blank: the middle column always has its centre.
    cells[SIDE / 2][SIDE / 2] = true;
    Artwork { hue, cells }
}

/// The title bar's mark of the host shown, when it is not this computer.
pub fn title_item(app: &Entity<AppState>, cx: &App) -> Option<AnyElement> {
    let entry = app.read(cx).active_entry();
    if entry.is_local() {
        return None;
    }
    let name = entry.label();
    let mark = crate::settings::get(cx).chat.host_mark;
    let theme = cx.theme();
    let art = artwork(&name);
    let color = hsla(art.hue, 0.62, if theme.is_dark() { 0.62 } else { 0.45 }, 1.);
    // An icon chosen for the host (Settings › Hosts › Icon) stands in for
    // the artwork.
    let icon = app.read(cx).state().agent_prefs.prefs.host_icon;
    let pattern = (mark == HostMark::Artwork).then(|| match icon {
        Some(icon) => gpui_kit::component::Icon::new(crate::settings::agent_prefs::host_icon(icon)).xsmall().text_color(color).into_any_element(),
        None => div().flex().flex_col().gap(px(1.)).children(art.cells.iter().map(|row| {
            div().flex().gap(px(1.)).children(
                row.iter().map(|on| div().size(px(3.)).rounded(px(0.5)).when(*on, |el| el.bg(color))),
            )
        })).into_any_element(),
    });
    Some(
        h_flex()
            .id("host-mark")
            .gap_1p5()
            .px_2()
            .py_0p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(if mark == HostMark::Artwork { color.opacity(0.5) } else { theme.border })
            .when(mark == HostMark::Artwork, |el| el.bg(color.opacity(0.1)))
            .text_xs()
            .text_color(theme.foreground)
            .children(pattern)
            .child(name.clone())
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(format!("This window shows {name}")).build(window, cx)
            })
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{SIDE, artwork};

    #[test]
    fn a_host_always_gets_the_same_artwork_and_others_differ() {
        let a = artwork("build-box");
        assert_eq!(a, artwork("  Build-Box "), "case and spaces don't matter");
        assert_ne!(a, artwork("laptop"));
        for row in a.cells {
            assert_eq!(row[0], row[SIDE - 1]);
            assert_eq!(row[1], row[SIDE - 2]);
        }
        assert!(a.cells[SIDE / 2][SIDE / 2]);
        assert!((0. ..1.).contains(&a.hue));
    }
}
