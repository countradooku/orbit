//! Tables: CSV and TSV files, and the sheets of a workbook, drawn as one
//! virtualized list of rows that scrolls both ways.

use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Rows of a table kept.
const MAX_ROWS: usize = 100_000;
/// Columns of a table shown.
const MAX_COLUMNS: usize = 64;

/// A parsed CSV or TSV file, or a sheet.
#[derive(Debug, PartialEq)]
pub struct Table {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// Characters of the widest cell per column, capped.
    pub widths: Vec<usize>,
}

impl Table {
    /// A table from its header and rows, at most [`MAX_COLUMNS`] wide.
    pub fn from_records(header: Vec<String>, rows: Vec<Vec<String>>) -> Self {
        let header: Vec<String> = header.into_iter().take(MAX_COLUMNS).collect();
        let rows: Vec<Vec<String>> = rows.into_iter().take(MAX_ROWS).map(|r| r.into_iter().take(MAX_COLUMNS).collect()).collect();
        let columns = rows.iter().map(Vec::len).chain([header.len()]).max().unwrap_or(0);
        let mut widths = vec![3usize; columns];
        for row in std::iter::once(&header).chain(rows.iter().take(2_000)) {
            for (ix, cell) in row.iter().enumerate() {
                widths[ix] = widths[ix].max(cell.chars().count().min(48));
            }
        }
        Table { header, rows, widths }
    }
}

/// Parses delimited text: quoted fields with doubled quotes and line
/// breaks inside quotes, as RFC 4180 writes them.
pub fn parse_table(text: &str, separator: u8) -> Table {
    let separator = separator as char;
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut record = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    field.push('"');
                    chars.next();
                }
                '"' => quoted = false,
                c => field.push(c),
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => quoted = true,
            c if c == separator => record.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
                if records.len() > MAX_ROWS {
                    break;
                }
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    let mut records = records.into_iter();
    let header = records.next().unwrap_or_default();
    Table::from_records(header, records.collect())
}

/// Records of a `.csv` file looked at to tell its separator.
const SNIFF_RECORDS: usize = 20;

/// The separator of a `.csv` file from its first bytes: `;` (as Excel
/// writes CSV where the decimal mark is a comma) or `,`.
///
/// A record whose first field is quoted settles it at once: the character
/// right after that field's closing quote is the separator. Otherwise the
/// one that appears the same number of times on every record wins, then
/// the one the first record holds more of; a tie is a comma.
pub fn csv_separator(head: &[u8]) -> u8 {
    let head = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head);
    // (commas, semicolons) outside quotes, per complete record.
    let mut records: Vec<(usize, usize)> = Vec::new();
    let (mut commas, mut semicolons) = (0, 0);
    let mut quoted = false;
    let mut field_start = true;
    let mut record_empty = true;
    // The quote open is the record's first field's.
    let mut quoted_first = false;
    let mut bytes = head.iter().copied().peekable();
    while let Some(b) = bytes.next() {
        if quoted {
            if b == b'"' {
                if bytes.peek() == Some(&b'"') {
                    bytes.next();
                } else {
                    quoted = false;
                    if std::mem::take(&mut quoted_first)
                        && let Some(&next @ (b',' | b';')) = bytes.peek()
                    {
                        return next;
                    }
                }
            }
            continue;
        }
        match b {
            b'\r' | b'\n' => {
                if !record_empty {
                    records.push((commas, semicolons));
                    if records.len() >= SNIFF_RECORDS {
                        break;
                    }
                }
                (commas, semicolons, record_empty, field_start) = (0, 0, true, true);
                continue;
            }
            b'"' if field_start => {
                quoted = true;
                quoted_first = record_empty;
            }
            b',' => commas += 1,
            b';' => semicolons += 1,
            _ => {}
        }
        record_empty = false;
        field_start = matches!(b, b',' | b';');
    }
    // A record cut by the end of `head` counts when there is no other.
    if records.is_empty() && !record_empty {
        records.push((commas, semicolons));
    }
    let Some(&(first_commas, first_semicolons)) = records.first() else { return b',' };
    let steady = |count: fn(&(usize, usize)) -> usize| {
        let n = count(&records[0]);
        n > 0 && records.iter().all(|r| count(r) == n)
    };
    match (steady(|r| r.0), steady(|r| r.1)) {
        (true, false) => b',',
        (false, true) => b';',
        _ if first_semicolons > first_commas => b';',
        _ => b',',
    }
}

/// The table as rows that scroll both ways; `id` keeps each table's
/// scroll state apart.
pub fn render_table(id: impl Into<SharedString>, table: Arc<Table>, cx: &App) -> AnyElement {
    let id: SharedString = id.into();
    let theme = cx.theme().clone();
    let char_width = 0.45;
    let widths: Vec<Rems> = table.widths.iter().map(|w| rems(*w as f32 * char_width + 1.0)).collect();
    let total: f32 = table.widths.iter().map(|w| *w as f32 * char_width + 1.0).sum::<f32>() + 3.0;
    let cell = |text: String, width: Rems, header: bool, theme: &gpui_kit::component::Theme| {
        div()
            .flex_none()
            .w(width)
            .px_2()
            .truncate()
            .border_r_1()
            .border_color(theme.border.opacity(0.5))
            .when(header, |el| el.font_weight(FontWeight::SEMIBOLD))
            .child(text)
    };
    let header_widths = widths.clone();
    let header = h_flex()
        .h_7()
        .flex_none()
        .w(rems(total))
        .bg(theme.muted)
        .border_b_1()
        .border_color(theme.border)
        .text_xs()
        .child(div().flex_none().w(rems(3.)).px_2().text_color(theme.muted_foreground).child("#"))
        .children(table.header.iter().enumerate().map(|(ix, h)| cell(h.clone(), header_widths.get(ix).copied().unwrap_or(rems(4.)), true, &theme)));
    let rows = table.clone();
    let list = uniform_list(SharedString::from(format!("{id}-rows")), table.rows.len(), move |range, _, cx| {
        let theme = cx.theme().clone();
        range
            .map(|ix| {
                let row = &rows.rows[ix];
                h_flex()
                    .h_6()
                    .w(rems(total))
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .border_b_1()
                    .border_color(theme.border.opacity(0.35))
                    .when(ix % 2 == 1, |el| el.bg(theme.muted.opacity(0.35)))
                    .child(div().flex_none().w(rems(3.)).px_2().text_color(theme.muted_foreground).child((ix + 1).to_string()))
                    .children(row.iter().enumerate().map(|(c, text)| cell(text.clone(), widths.get(c).copied().unwrap_or(rems(4.)), false, &theme)))
            })
            .collect()
    })
    .w(rems(total))
    .flex_1();
    div()
        .id(SharedString::from(format!("{id}-scroll")))
        .flex_1()
        .min_h_0()
        .overflow_x_scroll()
        .child(v_flex().h_full().w(rems(total)).child(header).child(list))
        .into_any_element()
}

/// The table as tab-separated text (Copy contents).
pub fn table_text(table: &Table) -> String {
    let mut out = table.header.join("\t");
    for row in &table.rows {
        out.push('\n');
        out.push_str(&row.join("\t"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Table, csv_separator, parse_table, table_text};

    #[test]
    fn csv_quotes_and_line_breaks_parse() {
        let table = parse_table("name,note\r\nAda,\"likes, commas\"\nBob,\"says \"\"hi\"\"\nthen leaves\"\n", b',');
        assert_eq!(table.header, vec!["name", "note"]);
        assert_eq!(table.rows, vec![vec!["Ada", "likes, commas"], vec!["Bob", "says \"hi\"\nthen leaves"]]);
        let tsv = parse_table("a\tb\n1\t2", b'\t');
        assert_eq!(tsv.rows, vec![vec!["1", "2"]]);
        assert_eq!(table_text(&tsv), "a\tb\n1\t2");
        assert_eq!(parse_table("", b','), Table { header: vec![], rows: vec![], widths: vec![] });
    }

    #[test]
    fn semicolon_csv_is_detected() {
        // Excel in locales with a decimal comma.
        assert_eq!(csv_separator(b"Name;Price\nTea;1,50\nCake;2,75\n"), b';');
        assert_eq!(csv_separator("\u{feff}a;b;c\n1;2;3\n".as_bytes()), b';');
        assert_eq!(csv_separator(b"name,note\nAda,\"a;b\"\n"), b',');
        assert_eq!(csv_separator(b"just one field\n"), b',');
        assert_eq!(csv_separator(b""), b',');
        // A cut first record still counts.
        assert_eq!(csv_separator(b"a;b;c"), b';');
    }

    #[test]
    fn a_quoted_first_field_settles_the_separator_by_what_follows_its_close() {
        // The header alone is a tie, and the quoted field holds both.
        let sample = "head;other,notes\r\n\"first;value\r\nwith \"\"quotes\"\"\";last,more\r\n";
        assert_eq!(csv_separator(sample.as_bytes()), b';');
        let table = parse_table(sample, csv_separator(sample.as_bytes()));
        assert_eq!(table.header, vec!["head", "other,notes"]);
        assert_eq!(table.rows, vec![vec!["first;value\r\nwith \"quotes\"", "last,more"]]);
        // A quoted field that doesn't start its record doesn't decide; the
        // comma is the steady one.
        let sample = "head,other;notes\nfoo;\"bar\";baz,qux\n";
        assert_eq!(csv_separator(sample.as_bytes()), b',');
        assert_eq!(parse_table(sample, b',').rows, vec![vec!["foo;\"bar\";baz", "qux"]]);
    }
}
