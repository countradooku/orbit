//! Office documents and e-books as Markdown or tables: Word (`.docx`) and
//! PowerPoint (`.pptx`) text with headings, lists and tables, Excel
//! workbooks (`.xlsx`, `.xls`, `.ods`) as one table per sheet, and EPUB
//! chapters in reading order. Password-protected Office files are
//! decrypted first ([`decrypt`]).
//!
//! Everything here is bounded (parts, rows, columns and characters), so a
//! hostile or huge file costs a capped amount of work; it runs off the UI
//! thread.

use std::borrow::Cow;
use std::io::{Cursor, Read};
use std::sync::Arc;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use super::table::Table;

/// Bytes of one part (an XML file inside the package) read at most.
const MAX_PART: u64 = 32 * 1024 * 1024;
/// Characters of Markdown produced at most.
const MAX_TEXT: usize = 4 * 1024 * 1024;
/// Slides or chapters read at most.
const MAX_PARTS: usize = 2_000;
/// Rows and columns of a sheet kept.
const MAX_ROWS: usize = 100_000;
const MAX_COLUMNS: usize = 64;

/// Why a document couldn't be shown.
#[derive(Debug, PartialEq, Eq)]
pub enum OfficeError {
    /// Encrypted: the password is missing or wrong.
    Password { wrong: bool },
    Invalid(String),
}

/// An OLE compound file: what Office writes for an encrypted document
/// (and for the old binary formats).
pub fn is_compound(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
}

/// The package inside a password-protected Office file.
pub fn decrypt(bytes: &[u8], password: &str) -> Result<Vec<u8>, OfficeError> {
    if password.is_empty() {
        return Err(OfficeError::Password { wrong: false });
    }
    match office_crypto::decrypt_from_bytes(bytes.to_vec(), password) {
        // A wrong password decrypts to noise, not a package.
        Ok(plain) if plain.starts_with(b"PK") => Ok(plain),
        Ok(_) => Err(OfficeError::Password { wrong: true }),
        Err(office_crypto::DecryptError::Unimplemented(what)) => Err(OfficeError::Invalid(what)),
        Err(office_crypto::DecryptError::NotEncrypted) => {
            Err(OfficeError::Invalid("This is an old binary Office file, which Orbit can’t show.".into()))
        }
        Err(_) => Err(OfficeError::Password { wrong: true }),
    }
}

type Zip<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn open(bytes: &[u8]) -> Result<Zip<'_>, OfficeError> {
    zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| OfficeError::Invalid(format!("It isn’t a valid package: {e}")))
}

/// One part of the package as text, bounded.
fn part(zip: &mut Zip<'_>, name: &str) -> Option<String> {
    let file = zip.by_name(name).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_PART).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn reader(xml: &str) -> Reader<&[u8]> {
    let mut reader = Reader::from_reader(xml.as_bytes());
    let config = reader.config_mut();
    config.check_end_names = false;
    config.allow_unmatched_ends = true;
    reader
}

fn local(e: &BytesStart<'_>) -> Vec<u8> {
    e.local_name().as_ref().to_vec()
}

fn attr<'a>(e: &'a BytesStart<'_>, name: &[u8]) -> Option<Cow<'a, str>> {
    e.attributes().flatten().find(|a| a.key.local_name().as_ref() == name).and_then(|a| match a.value {
        Cow::Borrowed(b) => std::str::from_utf8(b).ok().map(Cow::Borrowed),
        Cow::Owned(b) => String::from_utf8(b).ok().map(Cow::Owned),
    })
}

/// Text of a text or entity event.
fn text_of(event: &Event<'_>) -> Option<String> {
    match event {
        Event::Text(t) => t.xml10_content().ok().map(Cow::into_owned),
        Event::CData(t) => t.decode().ok().map(Cow::into_owned),
        Event::GeneralRef(r) => {
            if let Ok(Some(c)) = r.resolve_char_ref() {
                return Some(c.to_string());
            }
            let name = r.decode().ok()?;
            Some(
                match name.as_ref() {
                    "lt" => "<",
                    "gt" => ">",
                    "amp" => "&",
                    "quot" => "\"",
                    "apos" => "'",
                    "nbsp" => "\u{a0}",
                    _ => "",
                }
                .to_owned(),
            )
        }
        _ => None,
    }
}

/// Markdown that shows `text` as it is.
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '>' | '|' | '#') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

// ── Word ─────────────────────────────────────────────────────────────────

/// A Word document's body as Markdown: headings (by paragraph style),
/// paragraphs, list items and tables.
pub fn docx_markdown(bytes: &[u8]) -> Result<String, OfficeError> {
    let mut zip = open(bytes)?;
    let xml = part(&mut zip, "word/document.xml").ok_or_else(|| OfficeError::Invalid("It has no document body.".into()))?;
    Ok(word_markdown(&xml))
}

fn word_markdown(xml: &str) -> String {
    let mut reader = reader(xml);
    let mut out = String::new();
    let mut paragraph = String::new();
    let mut heading: Option<usize> = None;
    let mut listed = false;
    let mut in_text = false;
    // Tables: rows of cells; a cell's paragraphs join with a space.
    let mut table: Vec<Vec<String>> = Vec::new();
    let mut depth = 0usize;
    let mut cell: Option<String> = None;
    loop {
        let event = match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,
            Ok(event) => event,
        };
        if out.len() > MAX_TEXT {
            break;
        }
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                let empty = matches!(event, Event::Empty(_));
                match local(e).as_slice() {
                    b"p" if !empty => {
                        paragraph.clear();
                        heading = None;
                        listed = false;
                    }
                    b"pStyle" => {
                        let style = attr(e, b"val").unwrap_or_default().to_ascii_lowercase();
                        heading = if style == "title" {
                            Some(1)
                        } else {
                            style.strip_prefix("heading").and_then(|n| n.trim().parse::<usize>().ok()).map(|n| n.clamp(1, 6))
                        };
                        if style.contains("list") {
                            listed = true;
                        }
                    }
                    b"numPr" => listed = true,
                    b"t" if !empty => in_text = true,
                    b"tab" => paragraph.push('\t'),
                    b"br" | b"cr" => paragraph.push_str(if depth > 0 { " " } else { "  \n" }),
                    b"tbl" if !empty => {
                        depth += 1;
                        if depth == 1 {
                            table.clear();
                        }
                    }
                    b"tr" if !empty && depth == 1 => table.push(Vec::new()),
                    b"tc" if !empty && depth == 1 => cell = Some(String::new()),
                    _ => {}
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"t" => in_text = false,
                b"p" => {
                    let text = paragraph.trim().to_owned();
                    if let Some(cell) = cell.as_mut() {
                        if !text.is_empty() {
                            if !cell.is_empty() {
                                cell.push(' ');
                            }
                            cell.push_str(&text);
                        }
                    } else if !text.is_empty() {
                        match (heading, listed) {
                            (Some(level), _) => out.push_str(&format!("{} {}\n\n", "#".repeat(level), text)),
                            (None, true) => out.push_str(&format!("- {text}\n")),
                            (None, false) => out.push_str(&format!("{text}\n\n")),
                        }
                    }
                    paragraph.clear();
                }
                b"tc" if depth == 1 => {
                    if let (Some(text), Some(row)) = (cell.take(), table.last_mut()) {
                        row.push(text.replace('|', "\\|"));
                    }
                }
                b"tbl" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        out.push_str(&markdown_table(&table));
                        table.clear();
                    }
                }
                _ => {}
            },
            other if in_text => {
                if let Some(text) = text_of(other) {
                    paragraph.push_str(&escape(&text));
                }
            }
            _ => {}
        }
    }
    out
}

fn markdown_table(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return String::new();
    }
    let line = |row: &[String]| {
        let cells: Vec<String> = (0..columns).map(|i| row.get(i).cloned().unwrap_or_default()).collect();
        format!("| {} |\n", cells.join(" | "))
    };
    let mut out = String::from("\n");
    out.push_str(&line(&rows[0]));
    out.push_str(&format!("|{}\n", " --- |".repeat(columns)));
    for row in &rows[1..] {
        out.push_str(&line(row));
    }
    out.push('\n');
    out
}

// ── PowerPoint ───────────────────────────────────────────────────────────

/// A deck's slides in order, each a heading over its text.
pub fn pptx_markdown(bytes: &[u8]) -> Result<String, OfficeError> {
    let mut zip = open(bytes)?;
    let mut slides: Vec<(u32, String)> = zip
        .file_names()
        .filter_map(|name| {
            let name = name.ok()?;
            let n = name.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?.parse::<u32>().ok()?;
            Some((n, name.into_owned()))
        })
        .collect();
    if slides.is_empty() {
        return Err(OfficeError::Invalid("It has no slides.".into()));
    }
    slides.sort();
    let mut out = String::new();
    for (n, name) in slides.into_iter().take(MAX_PARTS) {
        let Some(xml) = part(&mut zip, &name) else { continue };
        out.push_str(&format!("## Slide {n}\n\n"));
        let lines = slide_lines(&xml);
        if lines.is_empty() {
            out.push_str("*No text on this slide.*\n\n");
        }
        for (ix, line) in lines.iter().enumerate() {
            // The first line is the slide's title, the rest its points.
            if ix == 0 {
                out.push_str(&format!("**{line}**\n\n"));
            } else {
                out.push_str(&format!("- {line}\n"));
            }
        }
        out.push('\n');
        if out.len() > MAX_TEXT {
            break;
        }
    }
    Ok(out)
}

fn slide_lines(xml: &str) -> Vec<String> {
    let mut reader = reader(xml);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(e)) if e.local_name().as_ref() == b"t" => in_text = true,
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"t" => in_text = false,
                b"p" => {
                    let text = line.trim().to_owned();
                    if !text.is_empty() {
                        lines.push(text);
                    }
                    line.clear();
                }
                _ => {}
            },
            Ok(Event::Empty(e)) if e.local_name().as_ref() == b"br" => line.push(' '),
            Ok(event) if in_text => {
                if let Some(text) = text_of(&event) {
                    line.push_str(&escape(&text));
                }
            }
            Ok(_) => {}
        }
    }
    lines
}

// ── Spreadsheets ─────────────────────────────────────────────────────────

/// Each sheet of a workbook as a table, in the workbook's order.
pub fn workbook_tables(bytes: &[u8]) -> Result<Vec<(String, Arc<Table>)>, OfficeError> {
    use calamine::Reader as _;
    let mut book = calamine::open_workbook_auto_from_rs(Cursor::new(bytes))
        .map_err(|e| OfficeError::Invalid(format!("Couldn’t read the workbook: {e}")))?;
    let mut sheets = Vec::new();
    for name in book.sheet_names().into_iter().take(64) {
        let Ok(range) = book.worksheet_range(&name) else { continue };
        let mut rows: Vec<Vec<String>> = range
            .rows()
            .take(MAX_ROWS + 1)
            .map(|row| row.iter().take(MAX_COLUMNS).map(|cell| cell.to_string()).collect())
            .collect();
        // A sheet's first row is usually its header; a lettered header
        // (A, B, C…) stands in when it is empty.
        let header = if rows.is_empty() { Vec::new() } else { rows.remove(0) };
        sheets.push((name, Arc::new(Table::from_records(header, rows))));
    }
    if sheets.is_empty() {
        return Err(OfficeError::Invalid("The workbook has no sheets Orbit can read.".into()));
    }
    Ok(sheets)
}

// ── EPUB ─────────────────────────────────────────────────────────────────

/// An e-book: its title and its chapters in reading order, as Markdown.
pub fn epub_markdown(bytes: &[u8]) -> Result<String, OfficeError> {
    let mut zip = open(bytes)?;
    let container = part(&mut zip, "META-INF/container.xml").ok_or_else(|| OfficeError::Invalid("It isn’t an EPUB.".into()))?;
    let opf_path = first_attr(&container, b"rootfile", b"full-path").ok_or_else(|| OfficeError::Invalid("It has no package file.".into()))?;
    let opf = part(&mut zip, &opf_path).ok_or_else(|| OfficeError::Invalid("Its package file is missing.".into()))?;
    let base = opf_path.rsplit_once('/').map(|(dir, _)| format!("{dir}/")).unwrap_or_default();
    let (title, order) = epub_spine(&opf);
    let mut out = String::new();
    if let Some(title) = title {
        out.push_str(&format!("# {}\n\n", escape(&title)));
    }
    for href in order.into_iter().take(MAX_PARTS) {
        let path = resolve_href(&base, &href);
        let Some(xhtml) = part(&mut zip, &path) else { continue };
        out.push_str(&html_markdown(&xhtml));
        out.push_str("\n---\n\n");
        if out.len() > MAX_TEXT {
            break;
        }
    }
    Ok(out)
}

fn first_attr(xml: &str, element: &[u8], name: &[u8]) -> Option<String> {
    let mut reader = reader(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => return None,
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == element => {
                if let Some(value) = attr(&e, name) {
                    return Some(value.into_owned());
                }
            }
            Ok(_) => {}
        }
    }
}

/// The book's title and its spine's documents, in order.
fn epub_spine(opf: &str) -> (Option<String>, Vec<String>) {
    let mut reader = reader(opf);
    let mut manifest: Vec<(String, String)> = Vec::new();
    let mut spine: Vec<String> = Vec::new();
    let mut title: Option<String> = None;
    let mut in_title = false;
    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(e) | Event::Empty(e)) => match e.local_name().as_ref() {
                b"item" => {
                    if let (Some(id), Some(href)) = (attr(&e, b"id"), attr(&e, b"href")) {
                        manifest.push((id.into_owned(), href.into_owned()));
                    }
                }
                b"itemref" => {
                    if let Some(id) = attr(&e, b"idref") {
                        spine.push(id.into_owned());
                    }
                }
                b"title" if title.is_none() => in_title = true,
                _ => {}
            },
            Ok(Event::End(e)) if e.local_name().as_ref() == b"title" => in_title = false,
            Ok(event) if in_title => {
                if let Some(text) = text_of(&event) {
                    title.get_or_insert_with(String::new).push_str(&text);
                }
            }
            Ok(_) => {}
        }
    }
    let order = spine.iter().filter_map(|id| manifest.iter().find(|(m, _)| m == id).map(|(_, href)| href.clone())).collect();
    (title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()), order)
}

/// `href` (relative to the package file, maybe with `..` and a fragment)
/// as a path inside the archive.
fn resolve_href(base: &str, href: &str) -> String {
    let href = href.split('#').next().unwrap_or(href);
    let href = percent_decode(href);
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for piece in href.split('/') {
        match piece {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            piece => parts.push(piece),
        }
    }
    parts.join("/")
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(value) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(value);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// (X)HTML as Markdown: headings, paragraphs, list items, line breaks,
/// emphasis and code; scripts and styles left out.
pub fn html_markdown(html: &str) -> String {
    let mut reader = reader(html);
    let mut out = String::new();
    let mut line = String::new();
    let mut skip = 0usize;
    let mut prefix: Option<String> = None;
    let flush = |out: &mut String, line: &mut String, prefix: &mut Option<String>| {
        let text = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            match prefix.take() {
                Some(p) => out.push_str(&format!("{p}{text}\n\n")),
                None => out.push_str(&format!("{text}\n\n")),
            }
        }
        line.clear();
    };
    loop {
        let event = match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,
            Ok(event) => event,
        };
        if out.len() > MAX_TEXT {
            break;
        }
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                let empty = matches!(event, Event::Empty(_));
                let name = local(e).to_ascii_lowercase();
                match name.as_slice() {
                    b"script" | b"style" | b"head" if !empty => skip += 1,
                    b"br" => line.push_str("  \n"),
                    b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6" => {
                        flush(&mut out, &mut line, &mut prefix);
                        let level = (name[1] - b'0') as usize;
                        prefix = Some(format!("{} ", "#".repeat(level)));
                    }
                    b"li" => {
                        flush(&mut out, &mut line, &mut prefix);
                        prefix = Some("- ".into());
                    }
                    b"p" | b"div" | b"blockquote" | b"section" | b"tr" => flush(&mut out, &mut line, &mut prefix),
                    b"em" | b"i" if !empty => line.push('*'),
                    b"strong" | b"b" if !empty => line.push_str("**"),
                    b"code" if !empty => line.push('`'),
                    b"td" | b"th" => line.push(' '),
                    _ => {}
                }
            }
            Event::End(e) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                match name.as_slice() {
                    b"script" | b"style" | b"head" => skip = skip.saturating_sub(1),
                    b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6" | b"li" | b"p" | b"div" | b"blockquote" | b"tr" => {
                        flush(&mut out, &mut line, &mut prefix)
                    }
                    b"em" | b"i" => line.push('*'),
                    b"strong" | b"b" => line.push_str("**"),
                    b"code" => line.push('`'),
                    _ => {}
                }
            }
            other if skip == 0 => {
                if let Some(text) = text_of(other) {
                    line.push_str(&escape(&text));
                }
            }
            _ => {}
        }
    }
    flush(&mut out, &mut line, &mut prefix);
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write as _;

    use super::*;

    /// A zip holding `files`, as Office and EPUB packages are.
    pub(crate) fn package(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn word_documents_keep_headings_lists_and_tables() {
        let body = r#"<w:document xmlns:w="w"><w:body>
            <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Plan</w:t></w:r></w:p>
            <w:p><w:r><w:t xml:space="preserve">Ship it &amp; </w:t></w:r><w:r><w:t>see *why*</w:t></w:r></w:p>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/></w:numPr></w:pPr><w:r><w:t>First</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Name</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Cost</w:t></w:r></w:p></w:tc></w:tr>
            <w:tr><w:tc><w:p><w:r><w:t>A|B</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>3</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
        </w:body></w:document>"#;
        let markdown = docx_markdown(&package(&[("word/document.xml", body)])).unwrap();
        assert!(markdown.starts_with("# Plan\n\n"), "{markdown}");
        assert!(markdown.contains("Ship it & see \\*why\\*\n\n"), "{markdown}");
        assert!(markdown.contains("- First\n"), "{markdown}");
        assert!(markdown.contains("| Name | Cost |\n| --- | --- |\n| A\\\\|B | 3 |"), "{markdown}");
        assert!(matches!(docx_markdown(b"not a zip"), Err(OfficeError::Invalid(_))));
    }

    #[test]
    fn slides_come_in_numeric_order_with_their_titles() {
        let slide = |title: &str, point: &str| {
            format!(r#"<p:sld xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>{title}</a:t></a:r></a:p><a:p><a:r><a:t>{point}</a:t></a:r></a:p></p:sld>"#)
        };
        let (two, ten) = (slide("Second", "b"), slide("Tenth", "c"));
        let deck = package(&[("ppt/slides/slide10.xml", &ten), ("ppt/slides/slide2.xml", &two)]);
        let markdown = pptx_markdown(&deck).unwrap();
        let (second, tenth) = (markdown.find("## Slide 2").unwrap(), markdown.find("## Slide 10").unwrap());
        assert!(second < tenth);
        assert!(markdown.contains("**Second**\n\n- b\n"), "{markdown}");
    }

    #[test]
    fn epub_chapters_follow_the_spine() {
        let book = package(&[
            ("META-INF/container.xml", r#"<container><rootfiles><rootfile full-path="OEBPS/book.opf"/></rootfiles></container>"#),
            (
                "OEBPS/book.opf",
                r#"<package><metadata><dc:title>A Tale</dc:title></metadata><manifest>
                <item id="c2" href="text/two.xhtml"/><item id="c1" href="text/one%20a.xhtml"/></manifest>
                <spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#,
            ),
            ("OEBPS/text/one a.xhtml", "<html><head><style>p{}</style></head><body><h1>One</h1><p>It <em>began</em>.</p></body></html>"),
            ("OEBPS/text/two.xhtml", "<html><body><h2>Two</h2><ul><li>end</li></ul><script>x()</script></body></html>"),
        ]);
        let markdown = epub_markdown(&book).unwrap();
        assert!(markdown.starts_with("# A Tale\n\n# One\n\nIt *began*.\n\n"), "{markdown}");
        assert!(markdown.contains("## Two\n\n- end\n\n"), "{markdown}");
        assert!(!markdown.contains("x()") && !markdown.contains("p{}"));
        assert_eq!(resolve_href("OEBPS/", "../img/a.png#x"), "img/a.png");
    }

    #[test]
    fn encrypted_office_files_ask_for_a_password() {
        assert!(is_compound(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0]));
        assert_eq!(decrypt(&[0xD0, 0xCF], ""), Err(OfficeError::Password { wrong: false }));
        assert!(matches!(decrypt(b"garbage", "pw"), Err(OfficeError::Password { wrong: true }) | Err(OfficeError::Invalid(_))));
    }
}
