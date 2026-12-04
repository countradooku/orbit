//! Mermaid diagrams laid out and drawn as SVG by [`mermaid_rs_renderer`]:
//! flowcharts, sequence, class, state, ER, Gantt, pie, mind maps, git
//! graphs, timelines and more, with no browser. Colours come from the
//! app's theme, so a diagram reads in light and dark alike.

use mermaid_rs_renderer::{RenderOptions, Theme};

use crate::svg::Rgb;

/// The theme colours a diagram is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Palette {
    pub background: Rgb,
    pub foreground: Rgb,
    pub muted: Rgb,
    pub border: Rgb,
    pub accent: Rgb,
}

/// A diagram drawn as SVG.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagram {
    /// A standalone SVG document, `width` × `height` pixels.
    pub svg: String,
    pub width: f32,
    pub height: f32,
}

/// What kind of diagram `source` is, from its header (`flowchart`,
/// `sequenceDiagram`), for labels; `None` when it has no Mermaid header.
pub fn kind(source: &str) -> Option<&'static str> {
    let first = source.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("%%"))?;
    let word = first.split(|c: char| c.is_whitespace() || c == ';').next()?;
    Some(match word {
        "flowchart" | "graph" => "Flowchart",
        "sequenceDiagram" => "Sequence diagram",
        "classDiagram" | "classDiagram-v2" => "Class diagram",
        "stateDiagram" | "stateDiagram-v2" => "State diagram",
        "erDiagram" => "Entity relationship diagram",
        "gantt" => "Gantt chart",
        "pie" => "Pie chart",
        "journey" => "User journey",
        "mindmap" => "Mind map",
        "timeline" => "Timeline",
        "gitGraph" => "Git graph",
        "quadrantChart" => "Quadrant chart",
        "xychart" | "xychart-beta" => "XY chart",
        "sankey" | "sankey-beta" => "Sankey diagram",
        "requirementDiagram" => "Requirement diagram",
        "C4Context" | "C4Container" | "C4Component" | "C4Dynamic" | "C4Deployment" => "C4 diagram",
        "block" | "block-beta" => "Block diagram",
        "packet" | "packet-beta" => "Packet diagram",
        "architecture" | "architecture-beta" => "Architecture diagram",
        "kanban" => "Kanban board",
        "radar" | "radar-beta" => "Radar chart",
        "treemap" | "treemap-beta" => "Treemap",
        _ => return None,
    })
}

fn theme(palette: &Palette) -> Theme {
    let dark = palette.background.lightness() < 0.5;
    let mut t = if dark { Theme::dark() } else { Theme::modern() };
    let surface = palette.background.mix(palette.foreground, if dark { 0.08 } else { 0.04 });
    let note = palette.background.mix(palette.accent, if dark { 0.22 } else { 0.12 });
    t.background = palette.background.hex();
    t.text_color = palette.foreground.hex();
    t.primary_text_color = palette.foreground.hex();
    t.primary_color = surface.hex();
    t.primary_border_color = palette.border.hex();
    t.line_color = palette.muted.hex();
    t.secondary_color = palette.background.mix(palette.foreground, 0.12).hex();
    t.edge_label_background = palette.background.hex();
    t.cluster_background = palette.background.mix(palette.foreground, 0.03).hex();
    t.cluster_border = palette.border.hex();
    t.sequence_actor_fill = surface.hex();
    t.sequence_actor_border = palette.border.hex();
    t.sequence_actor_line = palette.muted.hex();
    t.sequence_note_fill = note.hex();
    t.sequence_note_border = palette.accent.mix(palette.background, 0.4).hex();
    t.sequence_activation_fill = palette.background.mix(palette.foreground, 0.12).hex();
    t.sequence_activation_border = palette.border.hex();
    t.pie_title_text_color = palette.foreground.hex();
    t.pie_legend_text_color = palette.foreground.hex();
    t.pie_section_text_color = palette.foreground.hex();
    t.pie_stroke_color = palette.background.hex();
    t.pie_outer_stroke_color = palette.border.hex();
    // Mid-tone slices that stand apart from each other and from the page in
    // either look (the renderer's dark theme has slices close to black).
    t.pie_colors = PIE.map(str::to_owned);
    t
}

/// Twelve distinct mid tones, readable under light or dark labels.
const PIE: [&str; 12] = [
    "#5B8DEF", "#E0815E", "#4FB39A", "#C7A33F", "#A07BE0", "#D9668F", "#4EA8C4", "#8FB35A", "#C98A5A", "#7A8BD6", "#C46FC4", "#6FA88F",
];

/// `source` laid out and drawn in `palette`. An error says what Mermaid
/// could not read; show the source with it.
pub fn render(source: &str, palette: &Palette) -> Result<Diagram, String> {
    let source = source.trim();
    if source.is_empty() {
        return Err("The diagram is empty.".into());
    }
    if kind(source).is_none() {
        return Err("This isn’t a Mermaid diagram: it needs a type on its first line, such as flowchart or sequenceDiagram.".into());
    }
    let options = RenderOptions { theme: theme(palette), ..RenderOptions::default() };
    let svg = std::panic::catch_unwind(|| mermaid_rs_renderer::render_strict(source, options))
        .map_err(|_| "Mermaid can’t lay out this diagram.".to_owned())?
        .map_err(|e| e.to_string())?;
    let (width, height) = crate::svg::size(&svg).ok_or("The diagram has no size.")?;
    Ok(Diagram { svg: crate::svg::with_size(&svg, width, height), width, height })
}

#[cfg(test)]
mod tests {
    #[test]
    fn pie_slices_never_sink_into_the_page() {
        for hex in super::PIE {
            let v = u32::from_str_radix(&hex[1..], 16).unwrap();
            let (r, g, b) = ((v >> 16) & 255, (v >> 8) & 255, v & 255);
            let luma = (299 * r + 587 * g + 114 * b) / 1000;
            assert!((90..=190).contains(&luma), "{hex} is a mid tone");
        }
    }

    use super::*;

    fn palette(dark: bool) -> Palette {
        let (bg, fg) = if dark { (Rgb::new(24, 24, 27), Rgb::new(240, 240, 240)) } else { (Rgb::new(255, 255, 255), Rgb::new(20, 20, 20)) };
        Palette { background: bg, foreground: fg, muted: fg.mix(bg, 0.4), border: fg.mix(bg, 0.7), accent: Rgb::new(59, 130, 246) }
    }

    #[test]
    fn the_first_diagram_types_render_in_both_themes() {
        for dark in [false, true] {
            for src in [
                "flowchart LR\n A[Start] --> B{Decide}\n B -->|Yes| C[OK]\n B -->|No| D[Cancel]",
                "sequenceDiagram\n Alice->>Bob: Hi\n Bob-->>Alice: Hello",
                "classDiagram\n class Animal {\n +name: String\n +speak()\n }\n Animal <|-- Dog",
                "stateDiagram-v2\n [*] --> Still\n Still --> Moving",
                "pie title Pets\n \"Dogs\" : 386\n \"Cats\" : 85",
                "erDiagram\n CUSTOMER ||--o{ ORDER : places",
                "gantt\n title Plan\n dateFormat YYYY-MM-DD\n section A\n Task :a1, 2024-01-01, 3d",
            ] {
                let d = render(src, &palette(dark)).unwrap_or_else(|e| panic!("{src}: {e}"));
                assert!(d.width > 10.0 && d.height > 10.0, "{src}");
                assert!(d.svg.contains(&palette(dark).background.hex()), "the background follows the theme");
            }
        }
    }

    #[test]
    fn what_is_not_a_diagram_says_so() {
        assert!(render("not a diagram", &palette(false)).unwrap_err().contains("first line"));
        assert!(render("", &palette(false)).is_err());
        assert_eq!(kind("%% comment\ngraph TD; A-->B"), Some("Flowchart"));
    }
}
