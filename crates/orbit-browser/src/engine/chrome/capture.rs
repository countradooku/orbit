//! Picking an element and capturing pixels, for the composer.
//!
//! Picking uses Chrome's own inspect mode: the element under the pointer is
//! highlighted in the page (so the highlight is in the frames Orbit draws)
//! and a click reports it instead of reaching the page. Orbit then reads a
//! selector, the element's HTML and its box with one call, and crops the box
//! out of a fresh screenshot at the page's device scale.

use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, Result};
use base64::Engine as _;
use gpui_kit::Bounds;
use serde_json::{Value, json};

use super::target::Handle;
use crate::{PickedElement, Screenshot};

/// The most HTML a picked element carries; longer markup is cut.
pub(crate) const MAX_HTML: usize = 4000;

/// How Chrome highlights the element under the pointer while picking: the
/// DevTools colours, with its size tooltip.
pub(crate) static HIGHLIGHT: LazyLock<Value> = LazyLock::new(|| {
    json!({
        "showInfo": true,
        "showStyles": false,
        "showAccessibilityInfo": false,
        "contentColor": { "r": 111, "g": 168, "b": 220, "a": 0.55 },
        "paddingColor": { "r": 147, "g": 196, "b": 125, "a": 0.45 },
        "borderColor": { "r": 255, "g": 229, "b": 153, "a": 0.6 },
        "marginColor": { "r": 246, "g": 178, "b": 107, "a": 0.45 },
    })
});

/// Runs on the picked node: a selector that finds it, its markup and box.
const DESCRIBE: &str = r#"function () {
  const el = this.nodeType === 1 ? this : this.parentElement;
  const esc = (s) => (window.CSS && CSS.escape) ? CSS.escape(s) : s;
  const part = (e) => {
    if (e.id) return '#' + esc(e.id);
    let s = e.localName;
    const classes = [...e.classList].slice(0, 2);
    if (classes.length) s += '.' + classes.map(esc).join('.');
    const parent = e.parentElement;
    if (parent) {
      const same = [...parent.children].filter((c) => c.localName === e.localName);
      if (same.length > 1) s += ':nth-of-type(' + (same.indexOf(e) + 1) + ')';
    }
    return s;
  };
  const parts = [];
  for (let e = el; e && e.nodeType === 1; e = e.parentElement) {
    parts.unshift(part(e));
    if (e.id || e === document.body) break;
    try { if (document.querySelectorAll(parts.join(' > ')).length === 1) break; } catch (_) {}
  }
  const r = el.getBoundingClientRect();
  return {
    selector: parts.join(' > '),
    html: el.outerHTML,
    tag: el.localName,
    text: (el.innerText || '').trim().slice(0, 200),
    rect: { x: r.x, y: r.y, width: r.width, height: r.height },
    viewport: { width: innerWidth, height: innerHeight },
    scroll: { x: scrollX, y: scrollY },
  };
}"#;

/// Reads the picked node and crops it out of the page.
pub(crate) async fn element(session: &Handle, node: Value) -> Result<PickedElement> {
    let resolved = session.call("DOM.resolveNode", json!({ "backendNodeId": node })).await?;
    let object = resolved["object"]["objectId"].as_str().context("the element has gone")?.to_owned();
    let described = session
        .call(
            "Runtime.callFunctionOn",
            json!({ "objectId": object, "functionDeclaration": DESCRIBE, "returnByValue": true }),
        )
        .await?;
    session.send("Runtime.releaseObject", json!({ "objectId": object }));
    let value = &described["result"]["value"];
    let number = |v: &Value| v.as_f64().unwrap_or_default() as f32;
    let rect = &value["rect"];
    let (x, y, width, height) = (number(&rect["x"]), number(&rect["y"]), number(&rect["width"]), number(&rect["height"]));
    let (view_width, view_height) = (number(&value["viewport"]["width"]), number(&value["viewport"]["height"]));
    // Only what is on screen: an element taller than the view is cropped to it.
    let left = x.max(0.);
    let top = y.max(0.);
    let right = (x + width).min(view_width);
    let bottom = (y + height).min(view_height);
    let crop = if right - left >= 1. && bottom - top >= 1. {
        let clip = Bounds { origin: gpui_kit::point(left, top), size: gpui_kit::size(right - left, bottom - top) };
        match screenshot(session, Some(clip)).await {
            Ok(shot) => Some(shot.png_bytes()),
            Err(err) => {
                log::debug!("cropping the picked element: {err:#}");
                None
            }
        }
    } else {
        None
    };
    Ok(PickedElement::new(
        value["selector"].as_str().unwrap_or_default().to_owned(),
        trim_html(value["html"].as_str().unwrap_or_default()),
        value["tag"].as_str().unwrap_or_default().to_owned(),
        value["text"].as_str().unwrap_or_default().to_owned(),
        crop,
    ))
}

/// A PNG of the page, or of `region` (CSS pixels from the view's top left).
///
/// Always the whole view, cropped here: a clipped capture makes Chrome lay
/// the page out at the clip's size for a moment, and the screencast would
/// show that.
pub(crate) async fn screenshot(session: &Handle, region: Option<Bounds<f32>>) -> Result<Screenshot> {
    let params = json!({ "format": "png", "captureBeyondViewport": false });
    let view_width = match region {
        Some(_) => {
            let metrics = session.call("Page.getLayoutMetrics", json!({})).await?;
            metrics["cssVisualViewport"]["clientWidth"].as_f64().unwrap_or_default() as f32
        }
        None => 0.,
    };
    let reply = session.call("Page.captureScreenshot", params).await?;
    let png = base64::engine::general_purpose::STANDARD.decode(reply["data"].as_str().context("no image")?)?;
    let png = match region {
        Some(region) if view_width > 0. => crop_png(&png, region, view_width)?,
        _ => png,
    };
    let size = png_size(&png).unwrap_or_default();
    Ok(Screenshot::new(Arc::from(png), size))
}

/// Cuts `region` (CSS pixels) out of a PNG of a view `view_width` CSS pixels wide.
pub(crate) fn crop_png(png: &[u8], region: Bounds<f32>, view_width: f32) -> Result<Vec<u8>> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)?;
    let scale = image.width() as f32 / view_width;
    let left = ((region.origin.x * scale).round().max(0.) as u32).min(image.width().saturating_sub(1));
    let top = ((region.origin.y * scale).round().max(0.) as u32).min(image.height().saturating_sub(1));
    let width = ((region.size.width * scale).round().max(1.) as u32).min(image.width() - left);
    let height = ((region.size.height * scale).round().max(1.) as u32).min(image.height() - top);
    let mut out = Vec::new();
    image.crop_imm(left, top, width, height).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)?;
    Ok(out)
}

/// Markup longer than [`MAX_HTML`] is cut at a character boundary, with an ellipsis.
pub(crate) fn trim_html(html: &str) -> String {
    let html = html.trim();
    if html.len() <= MAX_HTML {
        return html.to_owned();
    }
    let mut end = MAX_HTML;
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &html[..end])
}

/// A PNG's width and height, from its header.
pub(crate) fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let width = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_markup_is_cut_at_a_character() {
        assert_eq!(trim_html("  <b>hi</b>\n"), "<b>hi</b>");
        let long = format!("<p>{}</p>", "é".repeat(MAX_HTML));
        let cut = trim_html(&long);
        assert!(cut.ends_with('…'));
        assert!(cut.len() <= MAX_HTML + '…'.len_utf8());
    }

    #[test]
    fn crops_are_taken_at_the_device_scale_and_kept_inside() {
        let mut png = Vec::new();
        image::RgbaImage::new(200, 100).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        // A 100 CSS pixel wide view at scale 2.
        let region = |x, y, w, h| Bounds { origin: gpui_kit::point(x, y), size: gpui_kit::size(w, h) };
        assert_eq!(png_size(&crop_png(&png, region(10., 10., 20., 5.), 100.).unwrap()), Some((40, 10)));
        assert_eq!(png_size(&crop_png(&png, region(90., 40., 50., 50.), 100.).unwrap()), Some((20, 20)), "cut at the edge");
    }

    #[test]
    fn png_headers_give_the_size() {
        let mut png = Vec::new();
        image::RgbaImage::new(3, 2).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        assert_eq!(png_size(&png), Some((3, 2)));
        assert_eq!(png_size(b"not a png"), None);
    }
}
