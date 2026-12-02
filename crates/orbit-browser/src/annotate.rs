//! Annotations: marks drawn over the page (freehand strokes and boxes
//! around regions) with a note, sent to the composer as a screenshot with
//! the marks drawn in.
//!
//! No UI in here: [`Mark`]s are in the page's own pixels (as the view draws
//! it, from its top left), and [`compose`] draws them onto a screenshot.

use std::sync::Arc;

use image::{Rgba, RgbaImage};
use url::Url;

/// What a drag draws while annotating.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnnotateTool {
    /// Freehand strokes.
    #[default]
    Pen,
    /// A box around a region.
    Box,
}

/// One mark, in the drawn page's pixels.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Mark {
    Stroke(Vec<(f32, f32)>),
    Box { from: (f32, f32), to: (f32, f32) },
}

impl Mark {
    /// Whether the mark is too small to mean anything (a click).
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Mark::Stroke(points) => points.len() < 2,
            Mark::Box { from, to } => (from.0 - to.0).abs() < 4. || (from.1 - to.1).abs() < 4.,
        }
    }
}

/// A screenshot of the page with marks drawn in and the note that goes with
/// them.
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    png: Arc<[u8]>,
    size: (u32, u32),
    note: String,
    url: Option<Url>,
}

impl Annotation {
    pub fn png(&self) -> &[u8] {
        &self.png
    }

    /// The image's size in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// What the user wrote (or said) about the marks; may be empty.
    pub fn note(&self) -> &str {
        &self.note
    }

    pub fn url(&self) -> Option<&Url> {
        self.url.as_ref()
    }

    pub(crate) fn with_url(mut self, url: Option<Url>) -> Self {
        self.url = url;
        self
    }
}

/// The colour marks are drawn in: a red that reads on light and dark pages.
const INK: Rgba<u8> = Rgba([239, 68, 68, 255]);

/// Draws `marks` (in pixels of a page drawn `drawn` big) onto the PNG
/// `screenshot` of that page, scaled to its size, with `note`.
pub(crate) fn compose(screenshot: &[u8], drawn: (f32, f32), marks: &[Mark], note: String) -> Option<Annotation> {
    let mut image = image::load_from_memory_with_format(screenshot, image::ImageFormat::Png).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    if drawn.0 <= 0. || drawn.1 <= 0. {
        return None;
    }
    let (sx, sy) = (width as f32 / drawn.0, height as f32 / drawn.1);
    let thickness = (3. * sx).max(2.);
    let scale = |(x, y): (f32, f32)| (x * sx, y * sy);
    for mark in marks {
        match mark {
            Mark::Stroke(points) => {
                for pair in points.windows(2) {
                    line(&mut image, scale(pair[0]), scale(pair[1]), thickness);
                }
            }
            Mark::Box { from, to } => {
                let (a, b) = (scale(*from), scale(*to));
                for (p, q) in [((a.0, a.1), (b.0, a.1)), ((b.0, a.1), (b.0, b.1)), ((b.0, b.1), (a.0, b.1)), ((a.0, b.1), (a.0, a.1))] {
                    line(&mut image, p, q, thickness);
                }
            }
        }
    }
    let mut png = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
    Some(Annotation { png: png.into(), size: (width, height), note: note.trim().to_owned(), url: None })
}

/// A line `thickness` wide, as round dabs along it.
fn line(image: &mut RgbaImage, from: (f32, f32), to: (f32, f32), thickness: f32) {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let steps = dx.abs().max(dy.abs()).ceil().max(1.) as usize;
    let radius = thickness / 2.;
    let r = radius.ceil() as i32;
    let (width, height) = (image.width() as i32, image.height() as i32);
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let (cx, cy) = (from.0 + dx * t, from.1 + dy * t);
        for oy in -r..=r {
            for ox in -r..=r {
                if (ox * ox + oy * oy) as f32 > radius * radius + 0.5 {
                    continue;
                }
                let (x, y) = (cx.round() as i32 + ox, cy.round() as i32 + oy);
                if (0..width).contains(&x) && (0..height).contains(&y) {
                    image.put_pixel(x as u32, y as u32, INK);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_png(width: u32, height: u32) -> Vec<u8> {
        let image = RgbaImage::from_pixel(width, height, Rgba([255, 255, 255, 255]));
        let mut png = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        png
    }

    #[test]
    fn marks_are_scaled_onto_the_screenshot() {
        // A page drawn 100×50, captured at twice that.
        let marks = vec![
            Mark::Stroke(vec![(10., 10.), (40., 10.)]),
            Mark::Box { from: (50., 20.), to: (90., 40.) },
        ];
        let annotation = compose(&blank_png(200, 100), (100., 50.), &marks, "  the button is cut off ".into()).unwrap();
        assert_eq!(annotation.size(), (200, 100));
        assert_eq!(annotation.note(), "the button is cut off");
        let image = image::load_from_memory(annotation.png()).unwrap().to_rgba8();
        assert_eq!(image.get_pixel(50, 20), &INK, "on the stroke, scaled");
        assert_eq!(image.get_pixel(50, 60), &Rgba([255, 255, 255, 255]), "under it");
        assert_eq!(image.get_pixel(100, 60), &INK, "the box's left side");
        assert_eq!(image.get_pixel(140, 60), &Rgba([255, 255, 255, 255]), "inside the box");
    }

    #[test]
    fn clicks_are_not_marks() {
        assert!(Mark::Stroke(vec![(1., 1.)]).is_empty());
        assert!(Mark::Box { from: (1., 1.), to: (3., 40.) }.is_empty());
        assert!(!Mark::Box { from: (1., 1.), to: (30., 40.) }.is_empty());
        assert!(compose(b"not a png", (10., 10.), &[], String::new()).is_none());
    }
}
