//! Colour arithmetic for the theme editor: WCAG contrast, OKLCH, and the
//! solver that turns two colours (a background and an accent) into every
//! role a GPUI Kit theme has, each readable on the surface it sits on.
//!
//! The idea follows T3 Code's theme palette: surfaces are steps of the
//! background's lightness tinted with the accent's hue; text and accents
//! keep their hue and chroma and move only their OKLCH lightness until they
//! reach a contrast ratio (7:1 for body text, 4.5:1 for everything else
//! that must be read), so a colour that is too dim gets brighter instead
//! of turning black or white.

/// An sRGB colour, each channel 0–1, with alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgb {
    pub const WHITE: Rgb = Rgb { r: 1., g: 1., b: 1., a: 1. };
    pub const BLACK: Rgb = Rgb { r: 0., g: 0., b: 0., a: 1. };

    pub fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1. }
    }

    /// `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa` (the `#` is optional).
    pub fn parse_hex(text: &str) -> Option<Self> {
        let hex = text.trim().trim_start_matches('#');
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let digits: Vec<f32> = match hex.len() {
            3 | 4 => hex.chars().map(|c| c.to_digit(16).map(|d| (d * 17) as f32 / 255.)).collect::<Option<Vec<_>>>()?,
            6 | 8 => (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|v| f32::from(v) / 255.)).collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        Some(Self { r: digits[0], g: digits[1], b: digits[2], a: digits.get(3).copied().unwrap_or(1.) })
    }

    /// `#rrggbb`, or `#rrggbbaa` when not opaque.
    pub fn hex(&self) -> String {
        let c = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        if self.a >= 0.999 {
            format!("#{:02x}{:02x}{:02x}", c(self.r), c(self.g), c(self.b))
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", c(self.r), c(self.g), c(self.b), c(self.a))
        }
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// This colour laid over `base` (alpha compositing), opaque.
    pub fn over(&self, base: Rgb) -> Rgb {
        let mix = |top: f32, bottom: f32| top * self.a + bottom * (1. - self.a);
        Rgb::new(mix(self.r, base.r), mix(self.g, base.g), mix(self.b, base.b))
    }
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(c: f32) -> f32 {
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1. / 2.4) - 0.055 }
}

/// WCAG relative luminance.
pub fn luminance(c: Rgb) -> f32 {
    0.2126 * to_linear(c.r) + 0.7152 * to_linear(c.g) + 0.0722 * to_linear(c.b)
}

/// WCAG contrast ratio, 1 to 21.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Below this luminance black and white text stop being equally readable:
/// a darker surface is a dark theme's.
pub const DARK_BELOW: f32 = 0.179;

pub fn is_dark(c: Rgb) -> bool {
    luminance(c) < DARK_BELOW
}

/// A colour in OKLCH: lightness 0–1, chroma, hue in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oklch {
    pub l: f32,
    pub c: f32,
    pub h: f32,
}

pub fn to_oklch(rgb: Rgb) -> Oklch {
    let (r, g, b) = (to_linear(rgb.r), to_linear(rgb.g), to_linear(rgb.b));
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_99 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let ok_l = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
    let ok_a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let ok_b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    let c = (ok_a * ok_a + ok_b * ok_b).sqrt();
    let h = ok_b.atan2(ok_a).to_degrees().rem_euclid(360.);
    Oklch { l: ok_l, c, h }
}

/// The OKLCH colour in linear sRGB, unclamped.
fn oklch_linear(c: Oklch) -> (f32, f32, f32) {
    let (a, b) = (c.c * c.h.to_radians().cos(), c.c * c.h.to_radians().sin());
    let l = (c.l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (c.l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (c.l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    (
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    )
}

/// The OKLCH colour in sRGB. Out-of-gamut colours lose chroma (keeping
/// lightness and hue) until they fit.
pub fn from_oklch(c: Oklch) -> Rgb {
    let l = c.l.clamp(0., 1.);
    let fits = |chroma: f32| {
        let (r, g, b) = oklch_linear(Oklch { l, c: chroma, h: c.h });
        let ok = |v: f32| (-0.0001..=1.0001).contains(&v);
        ok(r) && ok(g) && ok(b)
    };
    let mut chroma = c.c.max(0.);
    if !fits(chroma) {
        let (mut low, mut high) = (0., chroma);
        for _ in 0..20 {
            let mid = (low + high) / 2.;
            if fits(mid) { low = mid } else { high = mid }
        }
        chroma = low;
    }
    let (r, g, b) = oklch_linear(Oklch { l, c: chroma, h: c.h });
    Rgb::new(from_linear(r.clamp(0., 1.)), from_linear(g.clamp(0., 1.)), from_linear(b.clamp(0., 1.)))
}

/// Moves `base`'s lightness (only) towards white (`lighter`) or black until
/// it has at least `min` contrast with every colour in `against`. The
/// nearest such lightness, or the extreme when none reaches it.
pub fn solve_lightness(base: Oklch, against: &[Rgb], min: f32, lighter: bool) -> Oklch {
    let worst = |c: Oklch| {
        let rgb = from_oklch(c);
        against.iter().map(|s| contrast(rgb, *s)).fold(f32::INFINITY, f32::min)
    };
    if worst(base) >= min {
        return base;
    }
    let (mut low, mut high) = if lighter { (base.l, 1.) } else { (0., base.l) };
    for _ in 0..24 {
        let mid = (low + high) / 2.;
        let ok = worst(Oklch { l: mid, ..base }) >= min;
        match (lighter, ok) {
            (true, true) | (false, false) => high = mid,
            (true, false) | (false, true) => low = mid,
        }
    }
    Oklch { l: if lighter { high } else { low }, ..base }
}

/// `color` itself when it reads on `surface` at `min`, else the same hue
/// moved lighter (on a dark surface) or darker until it does.
pub fn readable_on(color: Rgb, surface: Rgb, min: f32) -> Rgb {
    let color = color.over(surface);
    if contrast(color, surface) >= min {
        return color;
    }
    from_oklch(solve_lightness(to_oklch(color), &[surface], min, is_dark(surface)))
}

/// Text for a filled control: white or near-black, whichever reads better.
pub fn foreground_for(fill: Rgb) -> Rgb {
    let near_black = Rgb::new(0.07, 0.07, 0.09);
    if contrast(fill, Rgb::WHITE) >= contrast(fill, near_black) { Rgb::WHITE } else { near_black }
}

/// Every role a theme needs, solved from a background and an accent. Keys
/// are GPUI Kit's theme file keys.
pub fn derive(background: Rgb, accent: Rgb) -> Vec<(&'static str, Rgb)> {
    let bg = background.with_alpha(1.);
    let accent = accent.over(bg);
    let dark = is_dark(bg);
    let base = to_oklch(bg);
    let tint = to_oklch(accent);
    // A grey accent tints nothing: keep the background's own hue.
    let hue = if tint.c < 0.02 { base.h } else { tint.h };
    let tint_c = (tint.c * 0.22).clamp(0.006, 0.04);
    let toward = if dark { 1. } else { -1. };
    let surface = |step: f32, chroma: f32| from_oklch(Oklch { l: (base.l + toward * step).clamp(0.04, 0.99), c: chroma, h: hue });

    // Body text: the accent's hue, barely tinted, 7:1 on the background.
    let text_base = Oklch { l: if dark { 0.95 } else { 0.2 }, c: (tint.c * 0.2).min(0.03), h: hue };
    let text = from_oklch(solve_lightness(text_base, &[bg], 7., dark));
    // Text on another surface moves away from that surface.
    let text_on = |fill: Rgb| from_oklch(solve_lightness(text_base, &[fill], 4.6, is_dark(fill)));

    let muted = surface(if dark { 0.06 } else { 0.035 }, tint_c);
    let sidebar = surface(if dark { -0.02 } else { 0.025 }, tint_c * 1.2);
    let group = surface(if dark { 0.025 } else { 0.015 }, tint_c);
    let popover = surface(if dark { 0.035 } else { 0.0 }, tint_c);
    let hover = surface(if dark { 0.07 } else { 0.045 }, (tint.c * 0.4).min(0.06));
    let secondary = surface(if dark { 0.09 } else { 0.06 }, (tint.c * 0.4).min(0.06));
    let border = surface(if dark { 0.14 } else { 0.1 }, (tint.c * 0.3).min(0.05));
    let input = surface(if dark { 0.19 } else { 0.15 }, (tint.c * 0.3).min(0.05));
    // Muted text reads at 4.6:1 on the muted surface and the page.
    let muted_text = from_oklch(solve_lightness(
        Oklch { l: if dark { 0.7 } else { 0.5 }, c: (tint.c * 0.15).min(0.03), h: hue },
        &[bg, muted, group],
        4.6,
        dark,
    ));

    // The accent fills buttons and selections; its text is white or near-black.
    let primary = accent;
    let primary_text = foreground_for(primary);
    let step = |c: Rgb, by: f32| {
        let o = to_oklch(c);
        from_oklch(Oklch { l: (o.l + by).clamp(0., 1.), ..o })
    };
    let primary_hover = step(primary, if dark { 0.05 } else { -0.05 });
    let primary_active = step(primary, if dark { 0.09 } else { -0.09 });
    let link = readable_on(accent, bg, 4.5);

    // Status colours keep their usual hues, made readable on the page.
    let status = |h: f32, c: f32| {
        let fill = readable_on(from_oklch(Oklch { l: if dark { 0.72 } else { 0.55 }, c, h }), bg, 3.);
        (fill, foreground_for(fill), step(fill, if dark { 0.05 } else { -0.05 }), step(fill, if dark { 0.09 } else { -0.09 }))
    };
    let danger = status(25., 0.19);
    let success = status(150., 0.15);
    let warning = status(70., 0.16);
    let info = status(250., 0.14);
    let selection = accent.with_alpha(if dark { 0.35 } else { 0.25 });
    let active_row = accent.with_alpha(if dark { 0.16 } else { 0.1 });

    let mut out = vec![
        ("background", bg),
        ("foreground", text),
        ("border", border),
        ("input.border", input),
        ("ring", accent),
        ("caret", accent),
        ("selection.background", selection),
        ("muted.background", muted),
        ("muted.foreground", muted_text),
        ("accent.background", hover),
        ("accent.foreground", text_on(hover)),
        ("secondary.background", secondary),
        ("secondary.hover.background", step(secondary, if dark { 0.03 } else { -0.03 })),
        ("secondary.active.background", step(secondary, if dark { 0.05 } else { -0.05 })),
        ("secondary.foreground", text_on(secondary)),
        ("primary.background", primary),
        ("primary.hover.background", primary_hover),
        ("primary.active.background", primary_active),
        ("primary.foreground", primary_text),
        ("link", link),
        ("link.hover", step(link, if dark { 0.06 } else { -0.06 })),
        ("link.active", step(link, if dark { 0.1 } else { -0.1 })),
        ("popover.background", popover),
        ("popover.foreground", text_on(popover)),
        ("group_box.background", group),
        ("group_box.foreground", text_on(group)),
        ("sidebar.background", sidebar),
        ("sidebar.foreground", text_on(sidebar)),
        ("sidebar.border", border),
        ("sidebar.accent.background", hover),
        ("sidebar.accent.foreground", text_on(hover)),
        ("sidebar.primary.background", primary),
        ("sidebar.primary.foreground", primary_text),
        ("title_bar.background", sidebar),
        ("title_bar.border", border),
        ("tab_bar.background", sidebar),
        ("tab.background", sidebar),
        ("tab.foreground", muted_text),
        ("tab.active.background", bg),
        ("tab.active.foreground", text),
        ("list.background", bg),
        ("list.hover.background", hover),
        ("list.active.background", active_row),
        ("list.active.border", accent),
        ("list.even.background", group),
        ("list.head.background", group),
        ("table.background", bg),
        ("table.hover.background", hover),
        ("table.active.background", active_row),
        ("table.active.border", accent),
        ("table.head.background", group),
        ("table.head.foreground", muted_text),
        ("table.row.border", border),
        ("scrollbar.thumb.background", text.with_alpha(0.25)),
        ("scrollbar.thumb.hover.background", text.with_alpha(0.4)),
        ("slider.background", primary),
        ("slider.thumb.background", primary_text),
        ("switch.background", input),
        ("progress.bar.background", primary),
        ("skeleton.background", muted),
        ("drag.border", accent),
        ("drop_target.background", accent.with_alpha(0.15)),
    ];
    for (name, (fill, fg, hover, active)) in [("danger", danger), ("success", success), ("warning", warning), ("info", info)] {
        let keys: [&'static str; 4] = match name {
            "danger" => ["danger.background", "danger.foreground", "danger.hover.background", "danger.active.background"],
            "success" => ["success.background", "success.foreground", "success.hover.background", "success.active.background"],
            "warning" => ["warning.background", "warning.foreground", "warning.hover.background", "warning.active.background"],
            _ => ["info.background", "info.foreground", "info.hover.background", "info.active.background"],
        };
        out.extend(keys.into_iter().zip([fill, fg, hover, active]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(roles: &[(&str, Rgb)], key: &str) -> Rgb {
        roles.iter().find(|(k, _)| *k == key).unwrap_or_else(|| panic!("no {key}")).1
    }

    #[test]
    fn contrast_follows_wcag() {
        assert!((contrast(Rgb::WHITE, Rgb::BLACK) - 21.).abs() < 0.01);
        assert!((contrast(Rgb::WHITE, Rgb::WHITE) - 1.).abs() < 0.001);
        // #767676 on white is the classic 4.54:1.
        let grey = Rgb::parse_hex("#767676").unwrap();
        assert!((contrast(grey, Rgb::WHITE) - 4.54).abs() < 0.02);
    }

    #[test]
    fn hex_round_trips_and_reads_short_forms() {
        assert_eq!(Rgb::parse_hex("#1e1e2e").unwrap().hex(), "#1e1e2e");
        assert_eq!(Rgb::parse_hex("fff").unwrap().hex(), "#ffffff");
        assert_eq!(Rgb::parse_hex("#ff000080").unwrap().hex(), "#ff000080");
        assert!(Rgb::parse_hex("#12345").is_none());
        assert!(Rgb::parse_hex("red").is_none());
    }

    #[test]
    fn oklch_round_trips_in_gamut() {
        for hex in ["#5b4ff0", "#121318", "#f5f5f8", "#2aa198", "#ff8800"] {
            let rgb = Rgb::parse_hex(hex).unwrap();
            assert_eq!(from_oklch(to_oklch(rgb)).hex(), hex);
        }
    }

    #[test]
    fn a_dim_colour_brightens_on_dark_and_darkens_on_light_keeping_its_hue() {
        let navy = Rgb::parse_hex("#1a1a40").unwrap();
        let on_dark = readable_on(navy, Rgb::parse_hex("#101014").unwrap(), 4.5);
        assert!(contrast(on_dark, Rgb::parse_hex("#101014").unwrap()) >= 4.5);
        assert!(luminance(on_dark) > luminance(navy));
        assert!((to_oklch(on_dark).h - to_oklch(navy).h).abs() < 8., "the hue stays");
        let pale = Rgb::parse_hex("#ffe08a").unwrap();
        let on_light = readable_on(pale, Rgb::WHITE, 4.5);
        assert!(contrast(on_light, Rgb::WHITE) >= 4.5);
        // Already readable: unchanged.
        assert_eq!(readable_on(Rgb::BLACK, Rgb::WHITE, 4.5), Rgb::BLACK);
    }

    #[test]
    fn every_derived_text_role_reads_on_its_surface() {
        let cases = [
            ("#ffffff", "#5b4ff0"),
            ("#121318", "#6b5cf0"),
            ("#fdf6e3", "#b58900"), // pale accent on a pale page
            ("#002b36", "#073642"), // an accent barely off the background
            ("#808080", "#808080"), // mid grey: no hue at all
            ("#1e1e2e", "#f5c2e7"),
        ];
        for (bg, accent) in cases {
            let roles = derive(Rgb::parse_hex(bg).unwrap(), Rgb::parse_hex(accent).unwrap());
            let on = |text: &str, surface: &str| contrast(role(&roles, text), role(&roles, surface));
            // A target no colour can reach (7:1 on mid-grey) is met as
            // nearly as black or white allow.
            let need = |min: f32, surface: &str| {
                let fill = role(&roles, surface);
                min.min(contrast(fill, Rgb::WHITE).max(contrast(fill, Rgb::BLACK)) - 0.1)
            };
            assert!(on("foreground", "background") >= need(7., "background"), "{bg}/{accent}: body text");
            for (text, surface) in [
                ("muted.foreground", "background"),
                ("muted.foreground", "muted.background"),
                ("primary.foreground", "primary.background"),
                ("popover.foreground", "popover.background"),
                ("sidebar.foreground", "sidebar.background"),
                ("accent.foreground", "accent.background"),
                ("secondary.foreground", "secondary.background"),
                ("group_box.foreground", "group_box.background"),
                ("link", "background"),
            ] {
                let min = need(4.5, surface);
                assert!(on(text, surface) >= min, "{bg}/{accent}: {text} on {surface} is {:.2}", on(text, surface));
            }
            for status in ["danger", "success", "warning", "info"] {
                assert!(on(&format!("{status}.background"), "background") >= 3., "{bg}: {status} stands out");
            }
        }
    }

    #[test]
    fn a_dark_background_makes_lighter_surfaces_and_a_light_one_darker() {
        let dark = derive(Rgb::parse_hex("#121318").unwrap(), Rgb::parse_hex("#6b5cf0").unwrap());
        assert!(luminance(role(&dark, "border")) > luminance(role(&dark, "background")));
        let light = derive(Rgb::WHITE, Rgb::parse_hex("#5b4ff0").unwrap());
        assert!(luminance(role(&light, "border")) < luminance(role(&light, "background")));
    }
}
