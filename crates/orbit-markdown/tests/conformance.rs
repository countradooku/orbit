//! The Markdown conformance fixture: every construct T3 Code's chat
//! renders, prepared and parsed the way Orbit's reply view does (GFM with
//! math, markdown-rs), with each construct checked, and every formula and
//! diagram in it laid out.

use markdown::mdast::Node;
use orbit_markdown::{alerts::Alert, anchors, direction, fence, math, mermaid, paths, prepare, svg::Rgb};

const FIXTURE: &str = include_str!("fixtures/conformance.md");

fn parse(text: &str) -> Node {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    markdown::to_mdast(text, &options).expect("markdown parses")
}

fn walk<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
    out.push(node);
    if let Some(children) = node.children() {
        for child in children {
            walk(child, out);
        }
    }
}

fn text_of(node: &Node) -> String {
    match node {
        Node::Text(t) => t.value.clone(),
        Node::InlineCode(c) => c.value.clone(),
        _ => node.children().map(|c| c.iter().map(text_of).collect()).unwrap_or_default(),
    }
}

fn prepared() -> String {
    prepare(FIXTURE, &orbit_markdown::Options::reply(true))
}

fn nodes(tree: &Node) -> Vec<&Node> {
    let mut all = Vec::new();
    walk(tree, &mut all);
    all
}

#[test]
fn inline_text_and_cjk_emphasis() {
    let text = prepared();
    let tree = parse(&text);
    let all = nodes(&tree);
    assert!(all.iter().any(|n| matches!(n, Node::Emphasis(_))));
    assert!(all.iter().any(|n| matches!(n, Node::Strong(s) if text_of(&Node::Strong(s.clone())).contains("「強調」"))), "CJK emphasis closes");
    assert!(all.iter().any(|n| matches!(n, Node::Delete(d) if text_of(&Node::Delete(d.clone())) == "削除")), "CJK strikethrough closes");
    assert!(all.iter().any(|n| matches!(n, Node::Break(_))), "hard break");
    // `$5 and $10` parses as inline math; the reply view's math plugin
    // claims only what Pandoc reads as math, so it stays money.
    let money = all.iter().filter_map(|n| match n {
        Node::InlineMath(m) => Some(m.value.as_str()),
        _ => None,
    });
    assert!(money.clone().any(|m| m.starts_with("5 and")), "the view, not prepare, keeps prices");
}

#[test]
fn links_files_threads_and_anchors() {
    let text = prepared();
    let tree = parse(&text);
    let links: Vec<(String, Option<String>, String)> = nodes(&tree)
        .into_iter()
        .filter_map(|n| match n {
            Node::Link(l) => Some((l.url.clone(), l.title.clone(), text_of(n))),
            _ => None,
        })
        .collect();
    let url = |u: &str| links.iter().find(|l| l.0 == u).unwrap_or_else(|| panic!("no link to {u}: {links:#?}"));
    assert_eq!(url("https://example.com").1.as_deref(), Some("Example"));
    url("https://example.com/a");
    url("orbit://thread/thr_2a");
    // Files of one name get their folder; others none.
    assert_eq!(url("apps/web/index.ts").1.as_deref(), Some("orbit-parent:web"));
    assert_eq!(url("apps/server/index.ts#L4").1.as_deref(), Some("orbit-parent:server"));
    assert_eq!(url("src/parser.rs:12-20").1, None);
    // Paths written without a link.
    url("crates/core/src/lib.rs");
    url("/Users/me/repo/README.md");
    assert_eq!(url("C:\\repo\\src\\main.rs").2, "C:\\repo\\src\\main.rs", "Windows paths keep their backslashes");
    let chip = paths::file_link("src/parser.rs:12-20").unwrap();
    assert_eq!(paths::label(&chip, None), "parser.rs · L12–20");
    // The anchor link finds its heading.
    assert!(anchors::find(&text, "#tables").is_some());
}

#[test]
fn lists_tasks_quotes_alerts_and_insights() {
    let text = prepared();
    let tree = parse(&text);
    let all = nodes(&tree);
    let tasks: Vec<Option<bool>> = all
        .iter()
        .filter_map(|n| match n {
            Node::ListItem(i) if i.checked.is_some() => Some(i.checked),
            _ => None,
        })
        .collect();
    assert_eq!(tasks, [Some(false), Some(true)]);
    let markers: Vec<String> = all
        .iter()
        .filter_map(|n| match n {
            Node::Blockquote(q) => q.children.first().map(text_of),
            _ => None,
        })
        .filter_map(|t| t.strip_prefix("[!").and_then(|r| r.split(']').next()).map(str::to_owned))
        .collect();
    let kinds: Vec<Alert> = markers.iter().filter_map(|m| Alert::parse(m)).collect();
    assert_eq!(kinds, Alert::ALL, "every alert and the insight become callouts: {markers:?}");
    assert!(!text.contains("★ Insight"));
}

#[test]
fn tables_and_code_blocks() {
    let text = prepared();
    let tree = parse(&text);
    let all = nodes(&tree);
    assert!(all.iter().any(|n| matches!(n, Node::Table(t) if t.children.len() == 3)));
    let codes: Vec<(Option<String>, Option<String>)> = all
        .iter()
        .filter_map(|n| match n {
            Node::Code(c) => Some((c.lang.clone(), c.meta.clone())),
            _ => None,
        })
        .collect();
    let meta = |lang: &str| codes.iter().find(|c| c.0.as_deref() == Some(lang)).and_then(|c| c.1.clone()).unwrap_or_default();
    assert_eq!(fence::title(&meta("ts")).as_deref(), Some("src/a.ts"));
    assert_eq!(fence::title(&meta("rust")).as_deref(), Some("src/main.rs"));
    for lang in ["markdown", "math", "orbit-details", "orbit-artifact"] {
        assert!(codes.iter().any(|c| c.0.as_deref() == Some(lang)), "a ```{lang} block: {codes:?}");
    }
    assert_eq!(codes.iter().filter(|c| c.0.as_deref() == Some("mermaid")).count(), 3);
}

#[test]
fn every_diagram_lays_out() {
    let text = prepared();
    let tree = parse(&text);
    let palette = mermaid::Palette {
        background: Rgb::new(255, 255, 255),
        foreground: Rgb::new(20, 20, 20),
        muted: Rgb::new(110, 110, 110),
        border: Rgb::new(200, 200, 200),
        accent: Rgb::new(59, 130, 246),
    };
    let mut kinds = Vec::new();
    for n in nodes(&tree) {
        if let Node::Code(c) = n
            && c.lang.as_deref() == Some("mermaid")
        {
            let d = mermaid::render(&c.value, &palette).unwrap_or_else(|e| panic!("{}: {e}", c.value));
            assert!(d.width > 0.0 && d.height > 0.0);
            kinds.push(mermaid::kind(&c.value).unwrap());
        }
    }
    assert_eq!(kinds, ["Flowchart", "Sequence diagram", "Class diagram"]);
}

#[test]
fn every_formula_lays_out() {
    let text = prepared();
    assert!(!text.contains("\\("), "\\( … \\) became $ … $");
    let tree = parse(&text);
    let ink = Rgb::new(0, 0, 0);
    let (mut inline, mut display) = (0, 0);
    for n in nodes(&tree) {
        let (tex, mode) = match n {
            Node::InlineMath(m) if !m.value.starts_with("5 and") => (m.value.as_str(), math::Mode::Inline),
            Node::Math(m) => (m.value.as_str(), math::Mode::Display),
            Node::Code(c) if c.lang.as_deref() == Some("math") => (c.value.as_str(), math::Mode::Display),
            _ => continue,
        };
        math::render(tex, mode, 16.0, ink).unwrap_or_else(|e| panic!("{tex}: {e}"));
        match mode {
            math::Mode::Inline => inline += 1,
            math::Mode::Display => display += 1,
        }
    }
    assert_eq!(inline, 2, "$…$ and \\(…\\)");
    assert_eq!(display, 7, "$$ blocks, \\[ \\], a one-line $$, ```math and the environments");
}

#[test]
fn footnotes_html_media_codex_and_direction() {
    let text = prepared();
    let tree = parse(&text);
    let all = nodes(&tree);
    assert!(!all.iter().any(|n| matches!(n, Node::FootnoteDefinition(_) | Node::FootnoteReference(_))), "footnotes became links and a section");
    let urls: Vec<String> = all
        .iter()
        .filter_map(|n| match n {
            Node::Link(l) => Some(l.url.clone()),
            Node::Image(i) => Some(i.url.clone()),
            _ => None,
        })
        .collect();
    for u in [
        "orbit:footnote/1",
        "orbit:footnote/2",
        "orbit:footnote-ref/1",
        "orbit:kbd",
        "orbit:sub",
        "orbit:sup",
        "https://example.com/shot.png",
        "clips/demo.mp3",
        "clips/demo.mp4",
        "src/lib.rs#L10-L12",
        "orbit:followup?Run%20the%20test%20suite%20and%20fix%20failures",
    ] {
        assert!(urls.iter().any(|x| x == u), "{u} in {urls:#?}");
    }
    // The first footnote is the one referenced first.
    let first = orbit_markdown::prepare::footnote_note(&text, 1).map(|r| text[r].to_owned()).unwrap();
    assert!(first.contains("From the docs."), "{first}");
    assert_eq!(paths::media_kind("clips/demo.mp3"), Some(paths::MediaKind::Audio));
    assert_eq!(paths::media_kind("clips/demo.mp4"), Some(paths::MediaKind::Video));
    let rtl: Vec<String> = all
        .iter()
        .filter_map(|n| match n {
            Node::Paragraph(_) => Some(text_of(n)),
            _ => None,
        })
        .filter(|t| direction::detect(t) == direction::Direction::Rtl)
        .collect();
    assert_eq!(rtl.len(), 2, "{rtl:?}");
    let template = all
        .iter()
        .find_map(|n| match n {
            Node::Code(c) if c.lang.as_deref() == Some("orbit-artifact") => orbit_markdown::directives::Template::decode(&c.value),
            _ => None,
        })
        .unwrap();
    assert_eq!(template.display_name, "Quarterly review");
}
