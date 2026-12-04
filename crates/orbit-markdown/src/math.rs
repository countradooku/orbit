//! TeX math laid out as SVG, with [`latex_rust`]: a TeX-faithful box
//! layout (stacked fractions, big operators with limits, radicals over
//! whole expressions, accents, math alphabets, `aligned`, `matrix`,
//! `cases`, `array`) drawn with the STIX Two Math outlines it carries, so
//! nothing depends on an installed font.
//!
//! Inline math (`$…$`, `\(…\)`) uses TeX's text style; display math
//! (`$$…$$`, `\[…\]`, ```` ```math ````) its display style. The SVG is in
//! pixels at the size asked for, with the baseline reported so inline
//! formulas sit on the line of text around them.

use std::sync::OnceLock;

use latex_rust::{Color, Dim, MathFont, MathStyle, SvgOptions};

use crate::svg::Rgb;

/// Whether a formula sits in a line of text or in a block of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Inline,
    Display,
}

/// A formula drawn as SVG.
#[derive(Clone, Debug, PartialEq)]
pub struct Formula {
    /// A standalone SVG document, `width` × `height` pixels.
    pub svg: String,
    pub width: f32,
    pub height: f32,
    /// The baseline, in pixels from the top.
    pub baseline: f32,
}

fn font() -> Result<&'static MathFont, String> {
    static FONT: OnceLock<Result<MathFont, String>> = OnceLock::new();
    FONT.get_or_init(|| MathFont::stix_two_math().map_err(|e| e.to_string())).as_ref().map_err(Clone::clone)
}

fn to_f32(d: &Dim) -> f32 {
    d.to_dec_string().parse().unwrap_or(0.0)
}

/// What KaTeX accepts that the layout engine spells differently.
fn normalize(tex: &str) -> String {
    let mut s = tex.trim().to_owned();
    // `align` and `align*` lay out as `aligned` in a formula; `equation`,
    // `gather*` and `displaystyle` wrappers add nothing here.
    for (from, to) in [
        ("\\begin{align*}", "\\begin{aligned}"),
        ("\\end{align*}", "\\end{aligned}"),
        ("\\begin{equation}", ""),
        ("\\end{equation}", ""),
        ("\\begin{equation*}", ""),
        ("\\end{equation*}", ""),
    ] {
        s = s.replace(from, to);
    }
    s
}

/// `tex` laid out at `size` pixels to the em, in `color`. An error says why
/// it can't be drawn (an unknown command, unbalanced braces); show the
/// source then.
pub fn render(tex: &str, mode: Mode, size: f32, color: Rgb) -> Result<Formula, String> {
    let font = font()?;
    let source = normalize(tex);
    if source.is_empty() {
        return Err("The formula is empty.".into());
    }
    let ast = latex_rust::parse(&source).map_err(|e| e.to_string())?;
    let style = match mode {
        Mode::Inline => MathStyle::Text,
        Mode::Display => MathStyle::Display,
    };
    let boxed = latex_rust::layout(&ast, font, style).map_err(|e| e.to_string())?;
    let mut options = SvgOptions::new();
    options.font_size_pt = Dim::ratio((size * 64.0).round() as i64, 64);
    options.color = Color::rgb(color.r, color.g, color.b);
    options.display = mode == Mode::Display;
    let image = latex_rust::render_svg_with_metrics(&boxed, font, &options).map_err(|e| e.to_string())?;
    let (width, height, baseline) = (to_f32(&image.width_pt), to_f32(&image.height_pt), to_f32(&image.baseline_pt));
    // The engine sizes the document in points; the units are the em we
    // asked for, so say pixels.
    let svg = crate::svg::with_size(&image.svg, width, height);
    Ok(Formula { svg, width, height, baseline })
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: Rgb = Rgb::new(20, 20, 20);

    #[test]
    fn fractions_stack_and_display_math_is_taller() {
        let inline = render(r"\frac{a+b}{2}", Mode::Inline, 16.0, INK).unwrap();
        let display = render(r"\frac{a+b}{2}", Mode::Display, 16.0, INK).unwrap();
        assert!(display.height > inline.height, "display style is larger");
        assert!(inline.height > 16.0, "a stacked fraction is taller than a line");
        assert!(inline.baseline > 0.0 && inline.baseline < inline.height);
        assert!(inline.svg.starts_with("<?xml") || inline.svg.contains("<svg width=\""));
        assert!(inline.svg.contains("#141414"), "drawn in the colour asked for");
    }

    #[test]
    fn layout_constructs_render() {
        for tex in [
            r"\sum_{i=1}^{n} i^2",
            r"\sqrt{x^2+1}",
            r"\hat{x} + \vec{v} + \overline{AB}",
            r"\mathbf{F} = m\mathbf{a}, \mathcal{L}, \mathfrak{g}, \mathbb{R}",
            r"\begin{aligned} a &= b + c \\ d &= e \end{aligned}",
            r"\begin{align*} a &= b \end{align*}",
            r"\begin{pmatrix} 1 & 2 \\ 3 & 4 \end{pmatrix}",
            r"\begin{bmatrix} 1 & 2 \\ 3 & 4 \end{bmatrix}",
            r"f(x) = \begin{cases} 1 & x > 0 \\ 0 & \text{otherwise} \end{cases}",
            r"\begin{array}{cc} a & b \\ c & d \end{array}",
            r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
            r"\lim_{x \to 0} \frac{\sin x}{x} = 1",
        ] {
            let f = render(tex, Mode::Display, 16.0, INK).unwrap_or_else(|e| panic!("{tex}: {e}"));
            assert!(f.width > 0.0 && f.height > 0.0, "{tex}");
        }
    }

    #[test]
    fn broken_tex_says_why() {
        assert!(render(r"\frac{a", Mode::Inline, 16.0, INK).is_err());
        assert!(render("  ", Mode::Inline, 16.0, INK).is_err());
    }
}
