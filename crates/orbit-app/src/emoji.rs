//! Whether this computer can draw color emoji.
//!
//! GPUI's Linux text renderer draws color bitmaps (`CBDT`, `sbix`) and
//! layered color glyphs (`COLR` version 0), not `COLR` version 1 paint graphs.
//! Some distributions now ship only a `COLR` version 1 emoji font, and every
//! emoji then draws as nothing. Places where an emoji stands in for something
//! (a project's mark) ask [`drawable`] and fall back to letters.
//!
//! The answer is worked out once, off the main thread, at start. Until it is
//! known, emoji count as drawable: that is the answer on every other platform
//! and on most Linux systems.

use std::sync::atomic::{AtomicU8, Ordering};

const UNKNOWN: u8 = 0;
const YES: u8 = 1;
const NO: u8 = 2;

static DRAWABLE: AtomicU8 = AtomicU8::new(UNKNOWN);

/// Starts working out the answer (Linux only; elsewhere emoji are drawable).
pub fn init() {
    if cfg!(target_os = "linux") {
        std::thread::Builder::new()
            .name("emoji-font".into())
            .spawn(|| {
                let ok = emoji_font_file().map(|path| std::fs::read(path).map(|bytes| font_has_drawable_color(&bytes)).unwrap_or(true)).unwrap_or(true);
                DRAWABLE.store(if ok { YES } else { NO }, Ordering::Relaxed);
            })
            .ok();
    }
}

/// False only when the emoji font is known to hold nothing the renderer
/// draws.
pub fn drawable() -> bool {
    DRAWABLE.load(Ordering::Relaxed) != NO
}

/// The file fontconfig picks for emoji.
fn emoji_font_file() -> Option<std::path::PathBuf> {
    let out = std::process::Command::new("fc-match").args(["-f", "%{file}", "emoji:color=true"]).output().ok()?;
    let path = String::from_utf8(out.stdout).ok()?;
    (out.status.success() && !path.trim().is_empty()).then(|| path.trim().into())
}

/// Whether an OpenType font (or the first font of a collection) holds color
/// glyphs the renderer draws: a bitmap table, or `COLR` layers of version 0.
/// A font that can't be read counts as drawable, so a parse slip never hides
/// an emoji that would have shown.
fn font_has_drawable_color(bytes: &[u8]) -> bool {
    let u16_at = |at: usize| bytes.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize);
    let u32_at = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let start = if bytes.starts_with(b"ttcf") {
        match u32_at(12) {
            Some(first) => first,
            None => return true,
        }
    } else {
        0
    };
    let Some(tables) = u16_at(start + 4) else { return true };
    let mut colr_layers = None;
    for i in 0..tables {
        let record = start + 12 + i * 16;
        let Some(tag) = bytes.get(record..record + 4) else { return true };
        match tag {
            b"CBDT" | b"sbix" => return true,
            b"COLR" => {
                let Some(offset) = u32_at(record + 8) else { return true };
                // Version 0 and 1 both start with the count of version-0 base
                // glyph records.
                colr_layers = u16_at(offset + 2);
                if colr_layers.is_none() {
                    return true;
                }
            }
            _ => {}
        }
    }
    // A font with no color tables at all is an outline emoji font: drawn.
    colr_layers.is_none_or(|n| n > 0)
}

#[cfg(test)]
mod tests {
    use super::font_has_drawable_color;

    /// A font of the given tables; `COLR` gets a header with `layers`
    /// version-0 base glyphs.
    fn font(tags: &[&[u8; 4]], layers: u16) -> Vec<u8> {
        let mut out = vec![0, 1, 0, 0];
        out.extend((tags.len() as u16).to_be_bytes());
        out.extend([0; 6]);
        let data_at = 12 + tags.len() * 16;
        for tag in tags {
            out.extend(*tag);
            out.extend([0; 4]);
            out.extend((data_at as u32).to_be_bytes());
            out.extend(14u32.to_be_bytes());
        }
        out.extend(1u16.to_be_bytes());
        out.extend(layers.to_be_bytes());
        out.extend([0; 10]);
        out
    }

    #[test]
    fn only_a_colr_of_paint_graphs_counts_as_blank() {
        assert!(!font_has_drawable_color(&font(&[b"cmap", b"COLR", b"CPAL"], 0)));
        assert!(font_has_drawable_color(&font(&[b"cmap", b"COLR", b"CPAL"], 3)));
        assert!(font_has_drawable_color(&font(&[b"cmap", b"CBDT", b"CBLC"], 0)));
        assert!(font_has_drawable_color(&font(&[b"COLR", b"sbix"], 0)));
        assert!(font_has_drawable_color(&font(&[b"cmap", b"glyf"], 0)));
    }

    #[test]
    fn a_collection_is_read_from_its_first_font() {
        let inner = font(&[b"COLR"], 0);
        let mut ttc = b"ttcf".to_vec();
        ttc.extend([0, 1, 0, 0]);
        ttc.extend(1u32.to_be_bytes());
        ttc.extend(16u32.to_be_bytes());
        // Offsets inside the inner font are from the file's start.
        let shifted: Vec<u8> = {
            let mut f = inner.clone();
            let at = 12 + 8;
            let off = u32::from_be_bytes([f[at], f[at + 1], f[at + 2], f[at + 3]]) + 16;
            f[at..at + 4].copy_from_slice(&off.to_be_bytes());
            f
        };
        ttc.extend(shifted);
        assert!(!font_has_drawable_color(&ttc));
    }

    #[test]
    fn a_short_or_strange_file_counts_as_drawable() {
        assert!(font_has_drawable_color(&[]));
        assert!(font_has_drawable_color(b"ttcf"));
        let mut cut = font(&[b"COLR"], 0);
        cut.truncate(20);
        assert!(font_has_drawable_color(&cut));
    }
}
