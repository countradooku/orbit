//! Orbit's Markdown pipeline, with no UI in it.
//!
//! A reply goes through [`prepare`] before a Markdown view parses it: the
//! source rewrites that turn what agents write into what CommonMark and GFM
//! read the way T3 Code shows it (math delimiters, Codex directives, `★
//! Insight` blocks, footnotes, raw HTML, bare file paths, CJK emphasis).
//! The view then hands the blocks it can't draw itself to [`math`] (TeX laid
//! out as SVG) and [`mermaid`] (diagrams as SVG), and uses the helpers here
//! for file link chips, tables, heading anchors and text direction.
//!
//! Everything is plain data in and out (strings and SVG), so the desktop
//! draws it with GPUI and the mobile app can draw the same output.
//!
//! Crates chosen (2026-12-02, see `README.md` in this crate):
//! [`latex_rust`] for TeX layout and [`mermaid_rs_renderer`] for diagrams.

pub mod alerts;
pub mod anchors;
pub mod direction;
pub mod directives;
pub mod fence;
pub mod math;
pub mod mermaid;
pub mod paths;
pub mod prepare;
mod scan;
pub mod svg;
pub mod table;

pub use prepare::{Options, prepare};
