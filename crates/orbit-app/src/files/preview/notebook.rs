//! Jupyter notebooks (`.ipynb`): Markdown cells rendered, code cells
//! highlighted with their outputs (text, errors, and PNG or JPEG images).

use serde::Deserialize;

/// Cells read at most.
const MAX_CELLS: usize = 5_000;
/// Characters of one text output kept.
const MAX_OUTPUT: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum NotebookCell {
    Markdown(String),
    Code { source: String, count: Option<u32>, outputs: Vec<CellOutput> },
    Raw(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum CellOutput {
    Text(String),
    Error(String),
    Image { png: bool, data: Vec<u8> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notebook {
    /// The kernel's language, for highlighting code cells.
    pub language: String,
    pub cells: Vec<NotebookCell>,
}

/// Text in a notebook is a string or a list of lines.
#[derive(Deserialize, Default)]
#[serde(untagged)]
enum Lines {
    One(String),
    Many(Vec<String>),
    #[default]
    None,
}

impl Lines {
    fn text(self) -> String {
        match self {
            Lines::One(s) => s,
            Lines::Many(lines) => lines.concat(),
            Lines::None => String::new(),
        }
    }
}

#[derive(Deserialize)]
struct RawNotebook {
    #[serde(default)]
    cells: Vec<RawCell>,
    #[serde(default)]
    metadata: RawMetadata,
}

#[derive(Deserialize, Default)]
struct RawMetadata {
    language_info: Option<RawLanguage>,
    kernelspec: Option<RawKernel>,
}

#[derive(Deserialize)]
struct RawLanguage {
    name: Option<String>,
}

#[derive(Deserialize)]
struct RawKernel {
    language: Option<String>,
}

#[derive(Deserialize)]
struct RawCell {
    cell_type: String,
    #[serde(default)]
    source: Lines,
    #[serde(default)]
    execution_count: Option<u32>,
    #[serde(default)]
    outputs: Vec<RawOutput>,
}

#[derive(Deserialize)]
struct RawOutput {
    output_type: String,
    #[serde(default)]
    text: Lines,
    #[serde(default)]
    data: Option<RawData>,
    #[serde(default)]
    ename: Option<String>,
    #[serde(default)]
    evalue: Option<String>,
}

#[derive(Deserialize)]
struct RawData {
    #[serde(rename = "image/png", default)]
    png: Lines,
    #[serde(rename = "image/jpeg", default)]
    jpeg: Lines,
    #[serde(rename = "text/plain", default)]
    plain: Lines,
    #[serde(rename = "text/markdown", default)]
    markdown: Lines,
}

pub fn parse(text: &str) -> Result<Notebook, String> {
    let raw: RawNotebook = sonic_rs::from_str(text).map_err(|e| format!("It isn’t a valid notebook: {e}"))?;
    let language = raw
        .metadata
        .language_info
        .and_then(|l| l.name)
        .or_else(|| raw.metadata.kernelspec.and_then(|k| k.language))
        .unwrap_or_else(|| "python".into())
        .to_ascii_lowercase();
    let cells = raw
        .cells
        .into_iter()
        .take(MAX_CELLS)
        .map(|cell| match cell.cell_type.as_str() {
            "markdown" => NotebookCell::Markdown(cell.source.text()),
            "code" => NotebookCell::Code {
                source: cell.source.text(),
                count: cell.execution_count,
                outputs: cell.outputs.into_iter().filter_map(output).collect(),
            },
            _ => NotebookCell::Raw(cell.source.text()),
        })
        .collect();
    Ok(Notebook { language, cells })
}

fn output(raw: RawOutput) -> Option<CellOutput> {
    let cut = |mut text: String| {
        if text.len() > MAX_OUTPUT {
            let mut end = MAX_OUTPUT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("\n…");
        }
        text
    };
    match raw.output_type.as_str() {
        "stream" => Some(CellOutput::Text(cut(raw.text.text()))),
        "error" => Some(CellOutput::Error(format!("{}: {}", raw.ename.unwrap_or_default(), raw.evalue.unwrap_or_default()))),
        "execute_result" | "display_data" => {
            let data = raw.data?;
            let png = data.png.text();
            if !png.is_empty() {
                return decode_base64(&png).map(|data| CellOutput::Image { png: true, data });
            }
            let jpeg = data.jpeg.text();
            if !jpeg.is_empty() {
                return decode_base64(&jpeg).map(|data| CellOutput::Image { png: false, data });
            }
            let text = data.plain.text();
            let text = if text.is_empty() { data.markdown.text() } else { text };
            (!text.is_empty()).then(|| CellOutput::Text(cut(text)))
        }
        _ => None,
    }
}

/// Standard base64, whitespace ignored.
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        if c.is_ascii_whitespace() || c == b'=' {
            continue;
        }
        acc = (acc << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notebooks_keep_cells_outputs_and_pictures() {
        let text = r##"{
          "metadata": {"language_info": {"name": "Python"}},
          "cells": [
            {"cell_type": "markdown", "source": ["# Title\n", "Some *text*"]},
            {"cell_type": "code", "execution_count": 3, "source": "print(1)", "outputs": [
              {"output_type": "stream", "name": "stdout", "text": ["1\n"]},
              {"output_type": "display_data", "data": {"image/png": "iVBORw0K\nGgo=", "text/plain": "<Figure>"}},
              {"output_type": "execute_result", "data": {"text/plain": ["42"]}},
              {"output_type": "error", "ename": "ValueError", "evalue": "bad", "traceback": []}
            ]}
          ]
        }"##;
        let notebook = parse(text).unwrap();
        assert_eq!(notebook.language, "python");
        assert_eq!(notebook.cells[0], NotebookCell::Markdown("# Title\nSome *text*".into()));
        let NotebookCell::Code { source, count, outputs } = &notebook.cells[1] else { panic!() };
        assert_eq!((source.as_str(), *count), ("print(1)", Some(3)));
        assert_eq!(outputs[0], CellOutput::Text("1\n".into()));
        assert_eq!(outputs[1], CellOutput::Image { png: true, data: vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] });
        assert_eq!(outputs[2], CellOutput::Text("42".into()));
        assert_eq!(outputs[3], CellOutput::Error("ValueError: bad".into()));
        assert!(parse("[1,2]").is_err());
    }
}
