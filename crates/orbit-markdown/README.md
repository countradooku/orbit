# orbit-markdown

Orbit's Markdown pipeline with no UI in it: the source rewrites a reply goes
through before a Markdown view parses it, TeX math and Mermaid diagrams laid
out as SVG, and the helpers a renderer needs (file link chips, table export,
heading anchors, text direction, callout kinds). It does not depend on GPUI:
the desktop draws its output with GPUI Kit's `TextView` and `img()`, and the
NSH mobile app can draw the same SVG and the same prepared Markdown.

The conformance fixture, `tests/fixtures/conformance.md`, holds every
construct T3 Code's chat Markdown renders; `tests/conformance.rs` prepares
it, parses it with markdown-rs as the reply view does, checks each construct
and lays out every formula and diagram in it.

## Crates evaluated (2026-12-02)

### Math

| Crate | What it is | Verdict |
|---|---|---|
| **latex-rust 3.0** | Pure Rust parser and TeX box layout (Appendix G), STIX Two Math built in, SVG with glyph outlines (no installed font), MIT/Apache | **Chosen.** Lays out every construct T3 shows with KaTeX: stacked fractions, big operators with limits, radicals over expressions, accents, `\mathbf`/`\mathcal`/`\mathfrak`/`\mathbb`, `aligned`, `align`, `matrix`/`pmatrix`/`bmatrix`, `cases`, `array`. One dependency (skrifa). Errors are honest, so unknown TeX falls back to its source. |
| pulldown-latex 0.8 | LaTeX to MathML events | No layout: needs a MathML renderer, which GPUI and UIKit don't have. |
| latex2mathml | LaTeX to a MathML string | Same: no layout. |
| ReX / rex | TeX layout engine with OpenType MATH fonts | Unmaintained; needs a font file and a drawing backend of our own. |
| katex (crate) | KaTeX in an embedded JS engine | A JavaScript runtime in a native app; output is HTML, which GPUI can't draw. |
| typst | Full typesetting system | Far too large for chat math. |

### Mermaid

| Crate | What it is | Verdict |
|---|---|---|
| **mermaid-rs-renderer 0.3** | Pure Rust parser, layout and SVG for 23 diagram types (flowchart, sequence, class, state, ER, Gantt, pie, mind map, git graph, timeline, …), MIT | **Chosen.** Flowchart, sequence and class (the first three the plan asked for) and the rest come in one crate; themable, so diagrams follow light and dark. With default features off it has no CLI and no PNG backend. |
| merman 0.11 | Parity-focused headless Mermaid | Larger (40 features on by default) and needs Rust 1.95+; similar output. A fallback if mermaid-rs-renderer stalls. |
| flowmaid 0.40 | Mermaid-like engine in pure std Rust | GPL-3.0: can't be linked into Orbit (MIT). |
| mermaid-text | Mermaid as box-drawing text | Text art, not diagrams. |
| Building our own | Sugiyama layout for flowchart, sequence and class | Months of work for less coverage than the chosen crate. |

## Output

* `math::render` returns an SVG document sized in pixels at the requested em,
  in the requested colour, with the baseline, so inline formulas sit on the
  line of text.
* `mermaid::render` returns an SVG document in the app's palette.
* `table::Table::svg` draws a table for "Copy as PNG".

All three are standalone SVG documents: GPUI rasterizes them through its own
SVG renderer at twice the scale, and a mobile client can hand them to resvg
or a platform SVG view.
