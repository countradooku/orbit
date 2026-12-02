//! RTF documents (`.rtf`, as TextEdit and WordPad save them) read as
//! Markdown: paragraphs and line breaks, bold and italic, and the text in
//! its code page (`\ansicpg`, `\'hh`) or as Unicode (`\uN`, skipping the
//! `\ucN` fallback characters after it, however many). Fonts, colours,
//! pictures, headers and other destinations are left out.

use encoding_rs::{Encoding, WINDOWS_1252};

use super::office::escape;

/// Nested groups kept; deeper ones are read as part of the deepest.
const MAX_DEPTH: usize = 1_024;

/// Destinations whose text is not the document's.
const SKIPPED: &[&str] = &[
    "fonttbl", "colortbl", "stylesheet", "info", "pict", "header", "headerl", "headerr", "headerf", "footer",
    "footerl", "footerr", "footerf", "footnote", "fldinst", "object", "objdata", "themedata", "colorschememapping",
    "latentstyles", "datastore", "xmlnstbl", "listtable", "listoverridetable", "rsidtbl", "generator", "filetbl",
    "revtbl", "pgdsctbl", "nonshppict", "shpinst", "annotation", "atnid", "atnauthor", "bkmkstart", "bkmkend",
    "listtext", "pntext", "pntxta", "pntxtb", "expandedcolortbl",
];

/// A group's formatting.
#[derive(Clone, Copy)]
struct State {
    bold: bool,
    italic: bool,
    /// Fallback characters after each `\uN`.
    uc: usize,
    /// The group is a destination left out.
    skip: bool,
}

/// Text in one style.
struct Run {
    text: String,
    bold: bool,
    italic: bool,
}

struct Reader {
    stack: Vec<State>,
    /// Groups opened past [`MAX_DEPTH`], closed without popping.
    overflow: usize,
    encoding: &'static Encoding,
    /// Code-page bytes waiting to be decoded together (double-byte pages).
    bytes: Vec<u8>,
    /// Fallback characters still to skip after a `\uN`.
    fallback: usize,
    /// A high surrogate waiting for its low half.
    high: Option<u16>,
    paragraphs: Vec<Vec<Run>>,
    runs: Vec<Run>,
}

impl Reader {
    fn state(&self) -> State {
        *self.stack.last().expect("the document group")
    }

    fn state_mut(&mut self) -> &mut State {
        self.stack.last_mut().expect("the document group")
    }

    /// Decodes the waiting code-page bytes.
    fn flush(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let bytes = std::mem::take(&mut self.bytes);
        let (text, _) = self.encoding.decode_without_bom_handling(&bytes);
        self.push_str(&text);
    }

    fn push_str(&mut self, text: &str) {
        let state = self.state();
        if state.skip || text.is_empty() {
            return;
        }
        match self.runs.last_mut() {
            Some(run) if run.bold == state.bold && run.italic == state.italic => run.text.push_str(text),
            _ => self.runs.push(Run { text: text.to_owned(), bold: state.bold, italic: state.italic }),
        }
    }

    fn push(&mut self, c: char) {
        self.flush();
        self.push_str(c.encode_utf8(&mut [0; 4]));
    }

    fn paragraph(&mut self) {
        self.flush();
        if self.state().skip {
            return;
        }
        let runs = std::mem::take(&mut self.runs);
        self.paragraphs.push(runs);
    }

    /// One UTF-16 unit from `\uN`.
    fn unicode(&mut self, unit: u16) {
        self.flush();
        match unit {
            0xD800..=0xDBFF => self.high = Some(unit),
            0xDC00..=0xDFFF => {
                if let Some(high) = self.high.take() {
                    let c = 0x10000 + ((u32::from(high) - 0xD800) << 10) + (u32::from(unit) - 0xDC00);
                    self.push(char::from_u32(c).unwrap_or('\u{FFFD}'));
                }
            }
            // TextEdit writes a soft line break as U+2028.
            0x2028 => self.push('\n'),
            _ => self.push(char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}')),
        }
    }

    /// A character of a `\uN` fallback consumed: true while skipping.
    fn skipped(&mut self) -> bool {
        if self.fallback > 0 {
            self.fallback -= 1;
            return true;
        }
        false
    }

    fn word(&mut self, word: &str, param: Option<i32>) {
        let on = param != Some(0);
        match word {
            _ if SKIPPED.contains(&word) => self.state_mut().skip = true,
            "par" | "sect" | "page" | "row" => self.paragraph(),
            "line" => self.push('\n'),
            "tab" | "cell" => self.push('\u{2003}'),
            "b" => {
                self.flush();
                self.state_mut().bold = on;
            }
            "i" => {
                self.flush();
                self.state_mut().italic = on;
            }
            "plain" => {
                self.flush();
                let state = self.state_mut();
                (state.bold, state.italic) = (false, false);
            }
            // Any count: Word and TextEdit write more than ten for some
            // characters.
            "uc" => self.state_mut().uc = param.unwrap_or(1).max(0) as usize,
            "u" => {
                // Negative values are the upper half of the 16-bit range.
                let unit = param.unwrap_or(0).rem_euclid(0x10000) as u16;
                self.unicode(unit);
                self.fallback = self.state().uc;
            }
            "ansicpg" => {
                self.flush();
                if let Some(encoding) = param.and_then(|p| u16::try_from(p).ok()).and_then(codepage::to_encoding) {
                    self.encoding = encoding;
                }
            }
            "mac" => self.encoding = encoding_rs::MACINTOSH,
            "lquote" => self.push('\u{2018}'),
            "rquote" => self.push('\u{2019}'),
            "ldblquote" => self.push('\u{201C}'),
            "rdblquote" => self.push('\u{201D}'),
            "bullet" => self.push('\u{2022}'),
            "endash" => self.push('\u{2013}'),
            "emdash" => self.push('\u{2014}'),
            "enspace" => self.push('\u{2002}'),
            "emspace" => self.push('\u{2003}'),
            _ => {}
        }
    }

    fn markdown(mut self) -> String {
        self.paragraph();
        let mut out = Vec::new();
        for runs in self.paragraphs {
            let mut paragraph = String::new();
            for run in runs {
                paragraph.push_str(&styled(&run));
            }
            let paragraph = paragraph.trim_matches(|c: char| c == ' ' || c == '\n');
            if !paragraph.is_empty() {
                out.push(paragraph.replace('\n', "  \n"));
            }
        }
        out.join("\n\n")
    }
}

/// A run as Markdown: escaped, its markers around the text inside its
/// outer spaces.
fn styled(run: &Run) -> String {
    let marker = match (run.bold, run.italic) {
        (true, true) => "***",
        (true, false) => "**",
        (false, true) => "*",
        (false, false) => "",
    };
    let inner = run.text.trim_matches(char::is_whitespace);
    if marker.is_empty() || inner.is_empty() {
        return escape(&run.text);
    }
    let start = run.text.len() - run.text.trim_start_matches(char::is_whitespace).len();
    let end = start + inner.len();
    format!("{}{marker}{}{marker}{}", &run.text[..start], escape(inner), &run.text[end..])
}

/// The document's text as Markdown.
pub fn rtf_markdown(bytes: &[u8]) -> Result<String, String> {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(bytes.len());
    if !bytes[start..].starts_with(b"{\\rtf") {
        return Err("It isn’t an RTF document Orbit can read.".into());
    }
    let mut reader = Reader {
        // The state outside the document group, which `{\rtf1` copies.
        stack: vec![State { bold: false, italic: false, uc: 1, skip: false }],
        overflow: 0,
        encoding: WINDOWS_1252,
        bytes: Vec::new(),
        fallback: 0,
        high: None,
        paragraphs: Vec::new(),
        runs: Vec::new(),
    };
    let mut ix = start;
    while ix < bytes.len() {
        let b = bytes[ix];
        ix += 1;
        match b {
            b'{' => {
                reader.flush();
                reader.fallback = 0;
                if reader.stack.len() < MAX_DEPTH {
                    let state = reader.state();
                    reader.stack.push(state);
                } else {
                    reader.overflow += 1;
                }
            }
            b'}' => {
                reader.flush();
                reader.fallback = 0;
                if reader.overflow > 0 {
                    reader.overflow -= 1;
                } else if reader.stack.len() > 1 {
                    reader.stack.pop();
                }
            }
            b'\r' | b'\n' => {}
            b'\\' => {
                let Some(&next) = bytes.get(ix) else { break };
                if next.is_ascii_alphabetic() {
                    let word_start = ix;
                    while ix < bytes.len() && bytes[ix].is_ascii_alphabetic() && ix - word_start < 32 {
                        ix += 1;
                    }
                    let word = std::str::from_utf8(&bytes[word_start..ix]).unwrap_or_default().to_owned();
                    let param_start = ix;
                    if bytes.get(ix) == Some(&b'-') {
                        ix += 1;
                    }
                    while ix < bytes.len() && bytes[ix].is_ascii_digit() && ix - param_start < 11 {
                        ix += 1;
                    }
                    let param = std::str::from_utf8(&bytes[param_start..ix]).ok().and_then(|p| p.parse::<i32>().ok());
                    // A space ends the word and is part of it.
                    if bytes.get(ix) == Some(&b' ') {
                        ix += 1;
                    }
                    if word == "bin" {
                        // Raw bytes, never fallback text.
                        ix = ix.saturating_add(param.unwrap_or(0).max(0) as usize).min(bytes.len());
                        continue;
                    }
                    if reader.skipped() {
                        continue;
                    }
                    reader.word(&word, param);
                    continue;
                }
                ix += 1;
                match next {
                    b'\'' => {
                        let hex = bytes.get(ix..ix + 2).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
                        if let Some(byte) = hex {
                            ix += 2;
                            if !reader.skipped() {
                                reader.bytes.push(byte);
                            }
                        }
                    }
                    _ if reader.skipped() => {}
                    b'*' => reader.state_mut().skip = true,
                    b'\r' | b'\n' => reader.paragraph(),
                    b'{' | b'}' | b'\\' => reader.push(next as char),
                    b'~' => reader.push('\u{00A0}'),
                    b'_' => reader.push('\u{2011}'),
                    // `\-` (an optional hyphen) and anything unknown.
                    _ => {}
                }
            }
            _ => {
                if reader.skipped() {
                    continue;
                }
                reader.bytes.push(b);
            }
        }
    }
    Ok(reader.markdown())
}

#[cfg(test)]
mod tests {
    use super::rtf_markdown;

    fn md(rtf: &str) -> String {
        rtf_markdown(rtf.as_bytes()).unwrap()
    }

    #[test]
    fn paragraphs_and_styles_read_as_markdown() {
        let doc = r"{\rtf1\ansi\ansicpg1252{\fonttbl\f0\fswiss Helvetica;}{\colortbl;\red0\green0\blue0;}
{\*\generator Riched20 10.0;}\f0\fs24 Hello {\b bold} and {\i it}.\par
Next line\line soft\par\par {\b\i both }end}";
        assert_eq!(md(doc), "Hello **bold** and *it*.\n\nNext line  \nsoft\n\n***both*** end");
    }

    #[test]
    fn unicode_skips_its_fallback_however_long() {
        // More than ten fallback bytes: all eleven are skipped.
        assert_eq!(md(r"{\rtf1\ansi\uc11\u945abcdefghijkZ}"), "αZ");
        assert_eq!(md(r"{\rtf1\ansi\u945?Z}"), "αZ");
        assert_eq!(md(r"{\rtf1\uc0\u945 Z}"), "αZ");
        // A surrogate pair, the first with a control symbol as its fallback.
        assert_eq!(md("{\\rtf1\\b\\uc1\\u-10179\\_\\uc0\\u-8576 }"), "**🚀**");
        // A \'hh fallback counts as one character, and a group's end stops it.
        assert_eq!(md(r"{\rtf1\uc2\u8364\'80\'80x{\uc5\u8364}y}"), "€x€y");
    }

    #[test]
    fn code_pages_and_escapes_decode() {
        assert_eq!(md(r"{\rtf1\ansi\ansicpg1252 Caf\'e9 \'80}"), "Café €");
        assert_eq!(md(r"{\rtf1\ansi\ansicpg1251 \'cf\'f0\'e8\'e2\'e5\'f2}"), "Привет");
        assert_eq!(md(r"{\rtf1 a\{b\}c\\d *x* #1}"), r"a{b}c\\d \*x\* \#1");
        assert_eq!(md("{\\rtf1 A\\\nB}"), "A\n\nB");
        // Binary picture bytes may hold braces; they don't end the group.
        assert_eq!(md(r"{\rtf1 pic{\*\shppict{\pict\bin3 }{\ }}x}"), "picx");
        assert!(rtf_markdown(b"plain text").is_err());
        assert_eq!(md(r"{\rtf1 }"), "");
    }
}
