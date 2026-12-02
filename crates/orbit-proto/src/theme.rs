//! Themes a host publishes to its clients.
//!
//! A host's settings name its light and dark themes
//! (`AppearanceSettings::light_theme`, `dark_theme`), so every client of the
//! host shows them. A bundled theme every Orbit has; a custom one only the
//! computer that has its file. Publishing puts the file (a GPUI Kit theme
//! set: one family of light and dark themes) on the host, with an optional
//! background image, so clients that lack it fetch it ([`ThemeCommand::Get`])
//! and show the host's look, background included.
//!
//! The host keeps published themes in `<data>/published-themes/` as
//! `<name>.json` and `<name>.<webp|png|jpg|jpeg>` beside it. Clients cache
//! what they fetched by [`PublishedTheme::digest`], and fetch again when
//! [`crate::Event::ThemesPublished`] says it changed.

use bitcode::{Decode, Encode};

/// Largest theme file a host publishes.
pub const MAX_THEME_FILE: usize = 512 * 1024;
/// Largest background image a host publishes.
pub const MAX_THEME_BACKGROUND: usize = 16 * 1024 * 1024;
/// Most themes a host publishes.
pub const MAX_PUBLISHED_THEMES: usize = 32;
/// Background image types, by file extension, in the order a host looks
/// for them beside a theme file.
pub const BACKGROUND_EXTENSIONS: [&str; 4] = ["webp", "png", "jpg", "jpeg"];

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ThemeCommand {
    /// The published themes. Replies [`ThemeReply::List`].
    List,
    /// One published theme's file and background. Replies
    /// [`ThemeReply::Theme`].
    Get { name: String },
    /// Publishes a theme file (its JSON text) under its family's name,
    /// replacing one published under that name, with a background image or
    /// none. Replies [`ThemeReply::List`].
    Publish { file: String, background: Option<ThemeBackground> },
    /// Stops publishing `name`. Replies [`ThemeReply::List`].
    Remove { name: String },
}

/// A background image: its type (`png`, …) and its bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct ThemeBackground {
    /// One of [`BACKGROUND_EXTENSIONS`].
    pub ext: String,
    pub bytes: Vec<u8>,
}

/// A published theme file, without its contents.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct PublishedTheme {
    /// The family's name (the file's `name`, else its first theme's).
    pub name: String,
    /// The themes in it, by the names settings use.
    pub themes: Vec<String>,
    /// The background image's type; empty: none.
    pub background: String,
    /// A hex hash (BLAKE3) of the file and the background: changes with
    /// either.
    pub digest: String,
    /// The file's and the background's sizes together.
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum ThemeReply {
    List(Vec<PublishedTheme>),
    Theme { theme: PublishedTheme, file: String, background: Option<ThemeBackground> },
}

/// Whether `bytes` look like an image of type `ext` (its magic number), so
/// a client never hands something else to its image decoder.
pub fn background_ok(ext: &str, bytes: &[u8]) -> bool {
    match ext {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "webp" => bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    }
}

/// A file name for a published family: letters, digits, `-` and `_`,
/// lower case (`Tokyo Night` → `tokyo-night`); empty when nothing is left.
pub fn theme_file_stem(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').chars().take(64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backgrounds_are_checked_by_their_magic_number() {
        assert!(background_ok("png", b"\x89PNG\r\n\x1a\nrest"));
        assert!(!background_ok("png", b"GIF89a"));
        assert!(background_ok("jpeg", &[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(background_ok("webp", b"RIFF\0\0\0\0WEBPVP8 "));
        assert!(!background_ok("svg", b"<svg"));
    }

    #[test]
    fn family_names_become_safe_file_names() {
        assert_eq!(theme_file_stem("Tokyo Night"), "tokyo-night");
        assert_eq!(theme_file_stem("  ../../etc/passwd "), "etc-passwd");
        assert_eq!(theme_file_stem("Ünïcode ✨"), "n-code");
        assert_eq!(theme_file_stem("///"), "");
    }
}
