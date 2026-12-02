//! Small SVG helpers shared by math, diagrams and table pictures.

/// An sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// `#rrggbb`.
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Mixes `amount` (0–1) of `other` into this colour.
    pub fn mix(self, other: Rgb, amount: f32) -> Rgb {
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * amount.clamp(0.0, 1.0)).round() as u8;
        Rgb::new(m(self.r, other.r), m(self.g, other.g), m(self.b, other.b))
    }

    /// Relative lightness, 0 (black) to 1 (white).
    pub fn lightness(self) -> f32 {
        (0.2126 * self.r as f32 + 0.7152 * self.g as f32 + 0.0722 * self.b as f32) / 255.0
    }
}

/// Escapes text for SVG and HTML.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// The value of attribute `name` in the first `<svg …>` tag.
fn root_attr<'a>(svg: &'a str, name: &str) -> Option<&'a str> {
    let start = svg.find("<svg")?;
    let tag = &svg[start..start + svg[start..].find('>')?];
    let key = format!(" {name}=\"");
    let at = tag.find(&key)? + key.len();
    Some(&tag[at..at + tag[at..].find('"')?])
}

/// The width and height of an SVG document, from its `viewBox` (or its
/// `width` and `height` when it has none).
pub fn size(svg: &str) -> Option<(f32, f32)> {
    if let Some(vb) = root_attr(svg, "viewBox") {
        let n: Vec<f32> = vb.split([' ', ',']).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
        if n.len() == 4 && n[2] > 0.0 && n[3] > 0.0 {
            return Some((n[2], n[3]));
        }
    }
    let num = |s: &str| s.trim_end_matches(|c: char| c.is_ascii_alphabetic()).parse::<f32>().ok();
    Some((num(root_attr(svg, "width")?)?, num(root_attr(svg, "height")?)?))
}

/// `svg` with its root `width` and `height` set to `w` × `h` user units,
/// so renderers that size an image from them (and not from a `100%` or a
/// `pt`) draw it at that size.
pub fn with_size(svg: &str, w: f32, h: f32) -> String {
    let Some(start) = svg.find("<svg") else { return svg.to_owned() };
    let Some(end) = svg[start..].find('>').map(|e| start + e) else { return svg.to_owned() };
    let mut tag = svg[start..end].to_owned();
    // Drop the root's own width, height and style.
    for name in [" width=\"", " height=\"", " style=\""] {
        if let Some(at) = tag.find(name)
            && let Some(close) = tag[at + name.len()..].find('"')
        {
            tag.replace_range(at..at + name.len() + close + 1, "");
        }
    }
    format!("{}<svg width=\"{w}\" height=\"{h}\"{}{}", &svg[..start], &tag[4..], &svg[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_come_from_the_view_box() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" viewBox="0 0 416 360" style="max-width: 416px;"><rect/></svg>"#;
        assert_eq!(size(svg), Some((416.0, 360.0)));
        let fixed = with_size(svg, 208.0, 180.0);
        assert!(fixed.starts_with(r#"<svg width="208" height="180" xmlns="#), "{fixed}");
        assert!(!fixed.contains("100%") && !fixed.contains("max-width"));
        assert_eq!(size(r#"<svg width="12pt" height="3pt">"#), Some((12.0, 3.0)));
        assert_eq!(Rgb::new(0, 0, 0).mix(Rgb::new(255, 255, 255), 0.5).hex(), "#808080");
        assert_eq!(escape("<a & 'b'>"), "&lt;a &amp; &#39;b&#39;&gt;");
    }
}
