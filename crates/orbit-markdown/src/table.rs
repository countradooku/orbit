//! A reply's table copied out: as Markdown, CSV, HTML (pastes as a real
//! table in mail and documents), aligned text for chat apps, or a picture.

use crate::svg::{Rgb, escape};

/// A table's cells as text, the header row first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(headers: Vec<String>, rows: Vec<Vec<String>>) -> Self {
        Self { headers, rows }
    }

    fn columns(&self) -> usize {
        self.rows.iter().map(Vec::len).chain([self.headers.len()]).max().unwrap_or(0)
    }

    fn cell(row: &[String], column: usize) -> &str {
        row.get(column).map(|s| s.trim()).unwrap_or("")
    }

    /// GFM table source.
    pub fn markdown(&self) -> String {
        let n = self.columns();
        let line = |row: &[String]| {
            let cells: Vec<String> = (0..n).map(|c| Self::cell(row, c).replace('|', "\\|").replace('\n', "<br>")).collect();
            format!("| {} |", cells.join(" | "))
        };
        let mut out = vec![line(&self.headers), format!("|{}", " --- |".repeat(n))];
        out.extend(self.rows.iter().map(|r| line(r)));
        out.join("\n")
    }

    /// RFC 4180 CSV.
    pub fn csv(&self) -> String {
        let n = self.columns();
        let field = |s: &str| {
            if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_owned() }
        };
        std::iter::once(&self.headers)
            .chain(&self.rows)
            .map(|r| (0..n).map(|c| field(Self::cell(r, c))).collect::<Vec<_>>().join(","))
            .collect::<Vec<_>>()
            .join("\r\n")
    }

    /// An HTML `<table>`.
    pub fn html(&self) -> String {
        let n = self.columns();
        let mut out = String::from("<table>\n<thead>\n<tr>");
        for c in 0..n {
            out.push_str(&format!("<th>{}</th>", escape(Self::cell(&self.headers, c))));
        }
        out.push_str("</tr>\n</thead>\n<tbody>\n");
        for r in &self.rows {
            out.push_str("<tr>");
            for c in 0..n {
                out.push_str(&format!("<td>{}</td>", escape(Self::cell(r, c))));
            }
            out.push_str("</tr>\n");
        }
        out.push_str("</tbody>\n</table>");
        out
    }

    /// Columns padded to line up in a monospace font, in a code fence, so
    /// Slack and similar apps that have no tables show it aligned.
    pub fn chat(&self) -> String {
        let n = self.columns();
        let widths: Vec<usize> = (0..n)
            .map(|c| std::iter::once(&self.headers).chain(&self.rows).map(|r| width(Self::cell(r, c))).max().unwrap_or(1).max(1))
            .collect();
        let line = |row: &[String]| {
            (0..n)
                .map(|c| {
                    let s = Self::cell(row, c);
                    format!("{s}{}", " ".repeat(widths[c] - width(s)))
                })
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_owned()
        };
        let mut lines = vec![line(&self.headers), widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join("  ")];
        lines.extend(self.rows.iter().map(|r| line(r)));
        let body = lines.join("\n");
        let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat((longest + 1).max(3));
        format!("{fence}\n{body}\n{fence}")
    }

    /// The table drawn as an SVG picture, in `text` on `background`, for
    /// "Copy as PNG". Text is measured roughly (Latin about half an em,
    /// wide CJK a full em), which a picture forgives.
    pub fn svg(&self, text: Rgb, background: Rgb, font_size: f32) -> String {
        let n = self.columns();
        let pad = font_size * 0.75;
        let row_h = font_size * 2.0;
        let col_w: Vec<f32> = (0..n)
            .map(|c| {
                std::iter::once(&self.headers).chain(&self.rows).map(|r| width(Self::cell(r, c)) as f32 * font_size * 0.56).fold(font_size, f32::max) + pad * 2.0
            })
            .collect();
        let w: f32 = col_w.iter().sum::<f32>() + 2.0;
        let h = row_h * (self.rows.len() + 1) as f32 + 2.0;
        let border = text.mix(background, 0.8);
        let header_bg = text.mix(background, 0.94);
        let mut out = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="-apple-system, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="{font_size}">"#
        );
        out.push_str(&format!(r#"<rect x="0" y="0" width="{w}" height="{h}" fill="{}"/>"#, background.hex()));
        out.push_str(&format!(r#"<rect x="1" y="1" width="{}" height="{row_h}" fill="{}"/>"#, w - 2.0, header_bg.hex()));
        for (ri, row) in std::iter::once(&self.headers).chain(&self.rows).enumerate() {
            let y = 1.0 + ri as f32 * row_h;
            let mut x = 1.0;
            for (c, cw) in col_w.iter().enumerate() {
                let weight = if ri == 0 { r#" font-weight="600""# } else { "" };
                out.push_str(&format!(
                    r#"<text x="{}" y="{}" fill="{}"{weight}>{}</text>"#,
                    x + pad,
                    y + row_h * 0.5 + font_size * 0.35,
                    text.hex(),
                    escape(Self::cell(row, c))
                ));
                x += cw;
            }
            out.push_str(&format!(r#"<line x1="1" y1="{y}" x2="{}" y2="{y}" stroke="{}"/>"#, w - 1.0, border.hex()));
        }
        let mut x = 1.0;
        out.push_str(&format!(r#"<line x1="1" y1="{0}" x2="{1}" y2="{0}" stroke="{2}"/>"#, h - 1.0, w - 1.0, border.hex()));
        for cw in std::iter::once(&0.0).chain(&col_w) {
            x += cw;
            out.push_str(&format!(r#"<line x1="{x}" y1="1" x2="{x}" y2="{}" stroke="{}"/>"#, h - 1.0, border.hex()));
        }
        out.push_str("</svg>");
        out
    }
}

/// Columns `s` takes in a monospace font: wide East Asian characters two.
pub fn width(s: &str) -> usize {
    s.chars()
        .map(|c| match c as u32 {
            0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1FAFF | 0x20000..=0x3FFFD => 2,
            0x0300..=0x036F | 0x200B..=0x200F => 0,
            _ => 1,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Table {
        Table::new(vec!["Name".into(), "Note".into()], vec![vec!["a|b".into(), "say \"hi\", ok".into()], vec!["名前".into(), "x".into()]])
    }

    #[test]
    fn tables_copy_in_every_format() {
        let t = sample();
        assert_eq!(t.markdown(), "| Name | Note |\n| --- | --- |\n| a\\|b | say \"hi\", ok |\n| 名前 | x |");
        assert_eq!(t.csv(), "Name,Note\r\na|b,\"say \"\"hi\"\", ok\"\r\n名前,x");
        assert!(t.html().contains("<td>say &quot;hi&quot;, ok</td>"));
        assert_eq!(t.chat(), "```\nName  Note\n----  ------------\na|b   say \"hi\", ok\n名前  x\n```");
        let svg = t.svg(Rgb::new(0, 0, 0), Rgb::new(255, 255, 255), 14.0);
        assert!(svg.starts_with("<svg") && svg.contains(">名前</text>"));
    }
}
