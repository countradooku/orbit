//! Page icons: which image format a favicon's bytes are, and the GPUI image
//! a tab draws.

use std::sync::Arc;

use gpui_kit::{Image, ImageFormat};

/// The format of an icon GPUI can draw, read from its first bytes: PNG,
/// JPEG, GIF, WebP, BMP, ICO or SVG.
pub(crate) fn image_format(bytes: &[u8]) -> Option<ImageFormat> {
    let starts = |magic: &[u8]| bytes.starts_with(magic);
    if starts(b"\x89PNG") {
        Some(ImageFormat::Png)
    } else if starts(b"\xFF\xD8\xFF") {
        Some(ImageFormat::Jpeg)
    } else if starts(b"GIF8") {
        Some(ImageFormat::Gif)
    } else if starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(ImageFormat::Webp)
    } else if starts(b"BM") {
        Some(ImageFormat::Bmp)
    } else if starts(&[0, 0, 1, 0]) {
        Some(ImageFormat::Ico)
    } else {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_lowercase();
        head.contains("<svg").then_some(ImageFormat::Svg)
    }
}

/// The image a tab draws for an icon's bytes, when they are one.
pub(crate) fn image(bytes: Vec<u8>) -> Option<Arc<Image>> {
    let format = image_format(&bytes)?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_formats_are_read_from_their_bytes() {
        assert_eq!(image_format(b"\x89PNG\r\n"), Some(ImageFormat::Png));
        assert_eq!(image_format(&[0, 0, 1, 0, 1, 0]), Some(ImageFormat::Ico));
        assert_eq!(image_format(b"RIFF\0\0\0\0WEBPVP8"), Some(ImageFormat::Webp));
        assert_eq!(image_format(b"<?xml version='1.0'?><SVG xmlns='x'/>"), Some(ImageFormat::Svg));
        assert_eq!(image_format(b"<html>not found</html>"), None);
        assert!(image(b"GIF89a".to_vec()).is_some());
        assert!(image(Vec::new()).is_none());
    }
}
