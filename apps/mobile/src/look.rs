//! One app, two native looks, with Orbit's accent on both.
//!
//! * **iOS and iPadOS** follow the Human Interface Guidelines: the system's
//!   grouped backgrounds, separators and label colours, a 10-point corner,
//!   and floating chrome (the snackbar, the composer bar) in Liquid Glass
//!   on iOS 26 and later, with a blurred material below it. Glass is only
//!   for surfaces that float over content, never for content.
//! * **Android** follows Material 3: the colour roles (primary, its
//!   container, surface and its containers, outline variant) as tonal
//!   palettes from a seed colour, Orbit's violet, and the larger corners of
//!   M3's shape scale; floating chrome sits on a surface container.
//! * **Desktops** (the development run, headless tests) keep Orbit's desktop
//!   palette (`crates/orbit-app/assets/orbit-theme.json`).
//!
//! Each has a light and a dark value per token, so the app follows the
//! system's appearance with no flash. Text follows the system's size
//! (Dynamic Type, Android's font scale) by itself; layouts that would
//! crowd at accessibility sizes wrap ([`large_text`]). The app has no
//! motion of its own: pages and sheets move as the system moves them,
//! which follows Reduce Motion.

use nsh_core::GlassEffect;
use nsh_core::platform::Os;
use nsh_core::prelude::*;

/// Orbit's accent (its desktop theme's primary), light and dark.
pub const ORBIT_ACCENT: (u32, u32) = (0x5b4ff0, 0x6b5cf0);

/// Which design the platform gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// Apple's Human Interface Guidelines and Liquid Glass.
    Hig,
    /// Material 3.
    Material,
    /// Orbit's desktop palette.
    Desktop,
}

pub fn look_for(os: Os) -> Look {
    match os {
        Os::Ios => Look::Hig,
        Os::Android => Look::Material,
        _ => Look::Desktop,
    }
}

/// `rgb` as `#rrggbb`.
fn hex(rgb: u32) -> String {
    format!("#{rgb:06x}")
}

/// HSL (degrees, 0–1, 0–1) to `0xrrggbb`.
fn hsl(h: f32, s: f32, l: f32) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h.rem_euclid(360.0)) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let byte = |v: f32| (((v + m).clamp(0.0, 1.0)) * 255.0).round() as u32;
    (byte(r) << 16) | (byte(g) << 8) | byte(b)
}

/// The hue of `0xrrggbb`, in degrees.
fn hue(rgb: u32) -> f32 {
    let (r, g, b) = (((rgb >> 16) & 0xff) as f32 / 255.0, ((rgb >> 8) & 0xff) as f32 / 255.0, (rgb & 0xff) as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    if d == 0.0 {
        return 0.0;
    }
    let h = if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    h.rem_euclid(360.0)
}

/// A tonal palette from a seed: tone 0 (black) to 100 (white), as M3
/// names them, at the seed's hue and `saturation`.
#[derive(Debug, Clone, Copy)]
pub struct Tonal {
    hue: f32,
    saturation: f32,
}

impl Tonal {
    pub fn tone(self, tone: u8) -> u32 {
        hsl(self.hue, self.saturation, f32::from(tone.min(100)) / 100.0)
    }
}

/// The Material 3 palettes from `seed`: primary, secondary (less
/// colourful), neutral and neutral variant (nearly grey, tinted).
pub fn material_palettes(seed: u32) -> [Tonal; 4] {
    let h = hue(seed);
    [
        Tonal { hue: h, saturation: 0.72 },
        Tonal { hue: h, saturation: 0.22 },
        Tonal { hue: h, saturation: 0.05 },
        Tonal { hue: h, saturation: 0.10 },
    ]
}

/// The theme file (shadcn's `cssVars`, which NSH's theme reads) of `look`.
pub fn theme_json(look: Look) -> String {
    let (light, dark, radius): Roles = match look {
        Look::Hig => {
            let both = |light: u32, dark: u32| (hex(light), hex(dark));
            let roles = [
                // systemBackground, label
                ("background", both(0xffffff, 0x000000)),
                ("foreground", both(0x000000, 0xffffff)),
                // secondarySystemGroupedBackground
                ("card", both(0xffffff, 0x1c1c1e)),
                ("card-foreground", both(0x000000, 0xffffff)),
                ("popover", both(0xffffff, 0x2c2c2e)),
                ("popover-foreground", both(0x000000, 0xffffff)),
                ("primary", both(ORBIT_ACCENT.0, 0x7d70f5)),
                ("primary-foreground", both(0xffffff, 0xffffff)),
                // tertiarySystemFill-like
                ("secondary", both(0xeeeef3, 0x2c2c2e)),
                ("secondary-foreground", both(0x000000, 0xffffff)),
                // systemGray6, secondaryLabel
                ("muted", both(0xf2f2f7, 0x1c1c1e)),
                ("muted-foreground", both(0x6c6c70, 0x98989f)),
                ("accent", both(0xe5e5ea, 0x3a3a3c)),
                ("accent-foreground", both(0x000000, 0xffffff)),
                // systemRed
                ("destructive", both(0xff3b30, 0xff453a)),
                // separator (opaque)
                ("border", both(0xc6c6c8, 0x38383a)),
                ("input", both(0xc6c6c8, 0x38383a)),
                ("ring", both(ORBIT_ACCENT.0, 0x7d70f5)),
            ];
            split(&roles, "0.625rem")
        }
        Look::Material => {
            let [p, s, n, nv] = material_palettes(ORBIT_ACCENT.0);
            let both = |light: u32, dark: u32| (hex(light), hex(dark));
            let roles = [
                ("background", both(n.tone(98), n.tone(6))),
                ("foreground", both(n.tone(10), n.tone(90))),
                // surface container low / high
                ("card", both(n.tone(96), n.tone(10))),
                ("card-foreground", both(n.tone(10), n.tone(90))),
                ("popover", both(n.tone(94), n.tone(17))),
                ("popover-foreground", both(n.tone(10), n.tone(90))),
                ("primary", both(p.tone(40), p.tone(80))),
                ("primary-foreground", both(p.tone(100), p.tone(20))),
                // secondary container
                ("secondary", both(s.tone(90), s.tone(30))),
                ("secondary-foreground", both(s.tone(10), s.tone(90))),
                // surface container highest, on surface variant
                ("muted", both(n.tone(90), n.tone(22))),
                ("muted-foreground", both(nv.tone(30), nv.tone(80))),
                // primary container
                ("accent", both(p.tone(90), p.tone(30))),
                ("accent-foreground", both(p.tone(10), p.tone(90))),
                ("destructive", both(0xba1a1a, 0xffb4ab)),
                // outline variant
                ("border", both(nv.tone(80), nv.tone(30))),
                ("input", both(nv.tone(50), nv.tone(60))),
                ("ring", both(p.tone(40), p.tone(80))),
            ];
            split(&roles, "1rem")
        }
        Look::Desktop => {
            let both = |light: u32, dark: u32| (hex(light), hex(dark));
            let roles = [
                ("background", both(0xffffff, 0x121318)),
                ("foreground", both(0x15161c, 0xecedf2)),
                ("card", both(0xffffff, 0x17181e)),
                ("card-foreground", both(0x15161c, 0xecedf2)),
                ("popover", both(0xffffff, 0x1a1b22)),
                ("popover-foreground", both(0x15161c, 0xecedf2)),
                ("primary", both(ORBIT_ACCENT.0, ORBIT_ACCENT.1)),
                ("primary-foreground", both(0xffffff, 0xffffff)),
                ("secondary", both(0xf1f1f6, 0x1d1e25)),
                ("secondary-foreground", both(0x15161c, 0xecedf2)),
                ("muted", both(0xf3f3f7, 0x1a1b22)),
                ("muted-foreground", both(0x676979, 0x8e909f)),
                ("accent", both(0xf1f1f6, 0x1d1e25)),
                ("accent-foreground", both(0x15161c, 0xecedf2)),
                ("destructive", both(0xdc2626, 0xf87171)),
                ("border", both(0xe6e7ed, 0x24262f)),
                ("input", both(0xe6e7ed, 0x24262f)),
                ("ring", both(ORBIT_ACCENT.0, ORBIT_ACCENT.1)),
            ];
            split(&roles, "0.5rem")
        }
    };
    let section = |pairs: &[(&str, String)]| {
        let body: Vec<String> = pairs.iter().map(|(k, v)| format!("\"{k}\": \"{v}\"")).collect();
        format!("{{ {} }}", body.join(", "))
    };
    format!(
        "{{ \"name\": \"Orbit\", \"cssVars\": {{ \"theme\": {{ \"radius\": \"{radius}\" }}, \"light\": {}, \"dark\": {} }} }}",
        section(&light),
        section(&dark)
    )
}

type Roles<'a> = (Vec<(&'a str, String)>, Vec<(&'a str, String)>, &'a str);

fn split<'a>(roles: &[(&'a str, (String, String))], radius: &'a str) -> Roles<'a> {
    let light = roles.iter().map(|(k, (l, _))| (*k, l.clone())).collect();
    let dark = roles.iter().map(|(k, (_, d))| (*k, d.clone())).collect();
    (light, dark, radius)
}

/// Draws the app in its platform's look. Call once, from the root.
pub fn apply() {
    match nsh_base::tokens_of(Some(&theme_json(look_for(os())))) {
        Ok(tokens) => set_tokens(tokens),
        Err(error) => log::warn!("the app's theme didn't read: {error}"),
    }
}

/// Floating chrome (a snackbar, the composer bar): Liquid Glass on iOS 26
/// and later, a blurred material below it; a surface container on
/// Android; the card colour elsewhere.
pub fn floating(view: View) -> View {
    match look_for(os()) {
        Look::Hig => view
            .glass_effect(GlassEffect::Regular)
            .backdrop_blur(px(24.0))
            .bg(move || nsh_base::theme().background.opacity(0.72)),
        _ => view.bg(move || nsh_base::theme().card),
    }
}

/// The user picked one of the larger accessibility text sizes: rows that
/// put several things side by side wrap instead.
pub fn large_text() -> bool {
    font_scale() > 1.35
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lightness(rgb: u32) -> f32 {
        let (r, g, b) = (((rgb >> 16) & 0xff) as f32, ((rgb >> 8) & 0xff) as f32, (rgb & 0xff) as f32);
        (r.max(g).max(b) + r.min(g).min(b)) / 2.0 / 255.0
    }

    #[test]
    fn each_platform_gets_its_look() {
        assert_eq!(look_for(Os::Ios), Look::Hig);
        assert_eq!(look_for(Os::Android), Look::Material);
        assert_eq!(look_for(Os::MacOs), Look::Desktop);
    }

    #[test]
    fn tones_run_from_dark_to_light_at_the_seeds_hue() {
        let [primary, _, neutral, _] = material_palettes(ORBIT_ACCENT.0);
        assert_eq!(primary.tone(0), 0x000000);
        assert_eq!(primary.tone(100), 0xffffff);
        assert!((lightness(primary.tone(40)) - 0.40).abs() < 0.01);
        assert!((hue(primary.tone(40)) - hue(ORBIT_ACCENT.0)).abs() < 2.0, "{}", hue(primary.tone(40)));
        // Neutral is nearly grey.
        let n = neutral.tone(50);
        let (r, b) = ((n >> 16) & 0xff, n & 0xff);
        assert!(r.abs_diff(b) < 16, "{n:06x}");
    }

    #[test]
    fn every_look_reads_as_a_theme_with_light_and_dark() {
        for look in [Look::Hig, Look::Material, Look::Desktop] {
            let json = theme_json(look);
            for role in ["background", "foreground", "primary", "primary-foreground", "muted-foreground", "border", "destructive"] {
                assert_eq!(json.matches(&format!("\"{role}\":")).count(), 2, "{look:?}: {role} in light and dark\n{json}");
            }
            assert!(nsh_base::tokens_of(Some(&json)).is_ok(), "{look:?}: {json}");
        }
    }

    #[test]
    fn text_on_the_accent_stays_readable() {
        // WCAG's contrast between the primary and the text on it, both modes.
        fn luminance(rgb: u32) -> f64 {
            let c = |v: u32| {
                let v = f64::from(v) / 255.0;
                if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * c((rgb >> 16) & 0xff) + 0.7152 * c((rgb >> 8) & 0xff) + 0.0722 * c(rgb & 0xff)
        }
        fn contrast(a: u32, b: u32) -> f64 {
            let (x, y) = (luminance(a), luminance(b));
            (x.max(y) + 0.05) / (x.min(y) + 0.05)
        }
        let [p, ..] = material_palettes(ORBIT_ACCENT.0);
        assert!(contrast(p.tone(40), p.tone(100)) >= 4.5);
        assert!(contrast(p.tone(80), p.tone(20)) >= 4.5);
        assert!(contrast(ORBIT_ACCENT.0, 0xffffff) >= 4.5);
    }
}
