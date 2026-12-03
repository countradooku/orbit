//! File previews: what a file is ([`Format`]), and the view that shows it
//! ([`FilePreview`]), for the file viewer's non-text files, an archive's
//! entries, and attachments in the composer and the conversation.
//!
//! * Text: highlighted code and JSON; Markdown, HTML, CSV and TSV, Jupyter
//!   notebooks, Mermaid diagrams and SVG pictures rendered, each with its
//!   source a click away.
//! * Documents: PDF pages, Word, RTF and PowerPoint text, Excel sheets and
//!   EPUB chapters; password-protected PDF and Office files ask for their
//!   password.
//! * Media: pictures, fonts (a specimen in the font itself), audio with
//!   play, pause and seek, and videos played in place ([`crate::video`]).
//! * ZIP archives browsed up to 50 MB, each entry previewed on its own,
//!   encrypted ones behind their password. Anything else as hex.
//!
//! Parsing and decoding run off the UI thread and are bounded.

pub mod archive;
pub mod audio;
pub mod dialog;
pub mod large;
pub mod notebook;
pub mod office;
pub mod pdf;
pub mod rtf;
pub mod table;
mod view;

pub use view::{FilePreview, FilePreviewEvent};

use gpui_kit::ImageFormat;

/// What a file is, for showing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Source code or plain text, highlighted as `language`.
    Code(&'static str),
    Markdown,
    Html,
    Table { separator: u8 },
    Notebook,
    Mermaid,
    Svg,
    Image(ImageFormat),
    Pdf,
    Word,
    Rtf,
    Sheet,
    Slides,
    Epub,
    Zip,
    Font,
    Audio,
    /// MP4, QuickTime, WebM: played by the system's decoder.
    Video,
    Binary,
}

impl Format {
    /// The file is text: its source can be shown, copied and edited.
    pub fn is_text(self) -> bool {
        matches!(self, Format::Code(_) | Format::Markdown | Format::Html | Format::Table { .. } | Format::Notebook | Format::Mermaid | Format::Svg)
    }

    /// The name of its rendered view, for the text kinds that have one.
    pub fn rendered_label(self) -> Option<&'static str> {
        Some(match self {
            Format::Markdown | Format::Html => "Preview",
            Format::Table { .. } => "Table",
            Format::Notebook => "Notebook",
            Format::Mermaid => "Diagram",
            Format::Svg => "Picture",
            _ => return None,
        })
    }

    /// The highlighter's language for its source.
    pub fn language(self) -> &'static str {
        match self {
            Format::Code(language) => language,
            Format::Markdown => "markdown",
            Format::Html | Format::Svg => "html",
            Format::Notebook => "json",
            _ => "text",
        }
    }
}

fn extension(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
    name.rsplit_once('.').map(|(_, e)| e.to_owned()).unwrap_or_default()
}

/// What `name` is, from its extension and, for documents and archives,
/// its first bytes (`head`, which may be empty when not read yet).
pub fn format_of(name: &str, head: &[u8]) -> Format {
    let ext = extension(name);
    if head.starts_with(b"%PDF-") {
        return Format::Pdf;
    }
    if head.starts_with(b"{\\rtf") {
        return Format::Rtf;
    }
    let compound = office::is_compound(head);
    match ext.as_str() {
        "pdf" => Format::Pdf,
        "docx" | "docm" | "dotx" => Format::Word,
        "rtf" => Format::Rtf,
        "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => Format::Sheet,
        "pptx" | "pptm" | "potx" => Format::Slides,
        "epub" => Format::Epub,
        "zip" | "jar" | "whl" | "nupkg" | "vsix" | "apk" | "ipa" => Format::Zip,
        "ttf" | "otf" | "ttc" => Format::Font,
        "mp3" | "wav" | "wave" | "m4a" | "aac" | "flac" | "ogg" | "oga" | "opus" => Format::Audio,
        "mp4" | "m4v" | "mov" | "webm" => Format::Video,
        "png" => Format::Image(ImageFormat::Png),
        "jpg" | "jpeg" => Format::Image(ImageFormat::Jpeg),
        "gif" => Format::Image(ImageFormat::Gif),
        "webp" => Format::Image(ImageFormat::Webp),
        "bmp" => Format::Image(ImageFormat::Bmp),
        "tif" | "tiff" => Format::Image(ImageFormat::Tiff),
        "ico" => Format::Image(ImageFormat::Ico),
        "svg" => Format::Svg,
        "md" | "mdx" | "markdown" => Format::Markdown,
        "html" | "htm" | "xhtml" => Format::Html,
        // Excel writes `;` where the decimal mark is a comma.
        "csv" => Format::Table { separator: table::csv_separator(head) },
        "tsv" => Format::Table { separator: b'\t' },
        "ipynb" => Format::Notebook,
        "mmd" | "mermaid" => Format::Mermaid,
        _ if compound => Format::Binary,
        _ if archive::is_zip(head) => Format::Zip,
        _ if !head.is_empty() && looks_binary(head) => Format::Binary,
        _ => Format::Code(language_of(name)),
    }
}

/// NUL bytes, or mostly invalid UTF-8, in the first few KB.
pub fn looks_binary(head: &[u8]) -> bool {
    let head = &head[..head.len().min(8 * 1024)];
    if head.contains(&0) {
        return true;
    }
    match std::str::from_utf8(head) {
        Ok(_) => false,
        Err(e) if e.error_len().is_none() => false,
        Err(_) => {
            let bad = String::from_utf8_lossy(head).chars().filter(|c| *c == '\u{FFFD}').count();
            bad * 10 > head.len().max(1)
        }
    }
}

/// The highlighter's language for a path: the same names the review's
/// diffs use; anything else is plain text.
pub fn language_of(path: &str) -> &'static str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    match name.as_str() {
        "dockerfile" => return "bash",
        "cargo.lock" | "pipfile" => return "toml",
        _ => {}
    }
    match extension(&name).as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "py" | "pyi" => "python",
        "go" => "go",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "mdx" | "markdown" => "markdown",
        "css" | "scss" => "css",
        "html" | "htm" | "svg" | "xml" | "xhtml" => "html",
        "sh" | "bash" | "zsh" => "bash",
        "json" | "jsonc" | "ipynb" | "geojson" => "json",
        _ => "text",
    }
}

/// The first `count` bytes of `bytes` as a hex dump: offset, sixteen
/// bytes, and their printable characters.
pub fn hex_lines(bytes: &[u8], count: usize) -> Vec<String> {
    bytes[..bytes.len().min(count)]
        .chunks(16)
        .enumerate()
        .map(|(row, chunk)| {
            let mut hex = String::with_capacity(48);
            for (ix, b) in chunk.iter().enumerate() {
                if ix == 8 {
                    hex.push(' ');
                }
                hex.push_str(&format!("{b:02x} "));
            }
            let text: String = chunk.iter().map(|b| if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '.' }).collect();
            format!("{:08x}  {hex:<49} {text}", row * 16)
        })
        .collect()
}

/// A font file's family name and glyph count.
pub fn font_info(bytes: &[u8]) -> Option<(String, u16)> {
    let face = ttf_parser::Face::parse(bytes, 0).ok()?;
    let name_of = |id: u16| {
        face.names().into_iter().filter(|n| n.name_id == id).find_map(|n| n.to_string()).filter(|n| !n.trim().is_empty())
    };
    let family = name_of(ttf_parser::name_id::TYPOGRAPHIC_FAMILY).or_else(|| name_of(ttf_parser::name_id::FAMILY))?;
    Some((family, face.number_of_glyphs()))
}

/// A Mermaid diagram drawn as SVG.
pub fn mermaid_svg(source: &str) -> Result<String, String> {
    // The renderer panics on some malformed input; a bad diagram must not
    // take the app down.
    let source = source.to_owned();
    std::panic::catch_unwind(move || mermaid_rs_renderer::render(&source))
        .map_err(|_| "Orbit couldn’t draw this diagram.".to_owned())?
        .map_err(|e| format!("Orbit couldn’t draw this diagram: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_follow_the_name_and_the_first_bytes() {
        assert_eq!(format_of("src/main.rs", b"fn main() {}"), Format::Code("rust"));
        assert_eq!(format_of("data.json", b""), Format::Code("json"));
        assert_eq!(format_of("README.md", b""), Format::Markdown);
        assert_eq!(format_of("page.HTML", b""), Format::Html);
        assert_eq!(format_of("x.tsv", b""), Format::Table { separator: b'\t' });
        assert_eq!(format_of("x.csv", b""), Format::Table { separator: b',' });
        assert_eq!(format_of("Prices.CSV", b"Name;Price\nTea;1,50\n"), Format::Table { separator: b';' });
        assert_eq!(format_of("a.ipynb", b"{"), Format::Notebook);
        assert_eq!(format_of("flow.mmd", b""), Format::Mermaid);
        assert_eq!(format_of("report", b"%PDF-1.7"), Format::Pdf);
        assert_eq!(format_of("bundle.bin", b"PK\x03\x04rest"), Format::Zip);
        assert_eq!(format_of("blob.dat", &[0, 1, 2]), Format::Binary);
        assert_eq!(format_of("Report.DOCX", b"PK"), Format::Word);
        assert_eq!(format_of("Letter.RTF", b""), Format::Rtf);
        assert_eq!(format_of("letter.txt", b"{\\rtf1\\ansi Hi}"), Format::Rtf);
        assert!(!Format::Rtf.is_text());
        assert_eq!(format_of("song.mp3", b"ID3"), Format::Audio);
        assert_eq!(format_of("Inter.ttf", b""), Format::Font);
        assert_eq!(format_of("demo.MP4", b""), Format::Video);
        assert_eq!(format_of("clip.webm", b""), Format::Video);
        assert_eq!(format_of("notes.txt", b"plain"), Format::Code("text"));
        assert!(Format::Markdown.is_text() && !Format::Pdf.is_text());
        assert_eq!(Format::Table { separator: b',' }.rendered_label(), Some("Table"));
        assert_eq!(Format::Code("rust").rendered_label(), None);
        assert_eq!(language_of("web/App.TSX"), "tsx");
        assert_eq!(language_of("Dockerfile"), "bash");
    }

    #[test]
    fn binary_files_dump_as_hex() {
        let lines = hex_lines(b"Hello, world!\x00\x01\x02more", 64);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "00000000  48 65 6c 6c 6f 2c 20 77  6f 72 6c 64 21 00 01 02  Hello, world!...");
        assert!(lines[1].starts_with("00000010  6d 6f 72 65"));
        assert!(looks_binary(&[0x89, b'P', 0]));
        assert!(!looks_binary("ok ✓".as_bytes()));
    }

    #[test]
    fn mermaid_diagrams_draw_as_svg() {
        let svg = mermaid_svg("flowchart LR\n  A[Start] --> B[Done]\n").unwrap();
        assert!(svg.contains("<svg") && svg.contains("Start"), "{svg}");
    }
}
