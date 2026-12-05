//! A reply's Markdown beyond what the text view draws by itself. The source
//! is first rewritten by [`orbit_markdown::prepare`]; the nodes that leaves
//! are drawn here, as plugins of the reply's `TextView`:
//!
//! * Math: `$…$` inline on the line of text, display math (`$$`, `\[…\]`,
//!   ```` ```math ````) centred in a block that scrolls sideways, both laid
//!   out by TeX's rules ([`orbit_markdown::math`]); a block shows its TeX
//!   on request, and TeX that can't be drawn stays as written.
//! * Mermaid diagrams, laid out off the UI thread, with "Show code" /
//!   "Show diagram" and a click that opens the diagram in the viewer.
//! * Markdown fences that can be shown rendered; `<details>` disclosures;
//!   Codex artifact templates with "Use template"; blocks written right to
//!   left aligned that way.
//! * Chips for file links (icon, name, folder, lines), thread links,
//!   footnote numbers and back-links, follow-up suggestions, `<kbd>` keys,
//!   `<sup>` and `<sub>`; reply images that open in the gallery viewer.
//! * Callouts for GitHub alerts and `★ Insight` blocks.

use std::collections::HashMap;
use std::hash::{Hash as _, Hasher as _};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, TextView, markdown_ast as mdast,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Theme, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_markdown as om;
use orbit_proto::ItemId;

use super::ThreadView;
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

const MATH: &str = "orbit-math";
const MERMAID: &str = "orbit-mermaid";
const PREVIEW: &str = "orbit-preview";
const DETAILS: &str = "orbit-details";
const ARTIFACT: &str = "orbit-artifact";
const RTL: &str = "orbit-rtl";
const MEDIA: &str = "orbit-media";
const INLINE_MATH: &str = "orbit-inline-math";
const KEY: &str = "orbit-key";
const SUP: &str = "orbit-sup";
const SUB: &str = "orbit-sub";
const FOOTNOTE: &str = "orbit-footnote";
const FOOTNOTE_BACK: &str = "orbit-footnote-back";
const FOLLOWUP: &str = "orbit-followup";
const THREAD: &str = "orbit-thread";
const FILE: &str = "orbit-file";
const IMAGE: &str = "orbit-image";

const INLINE_KINDS: [&str; 10] = [INLINE_MATH, KEY, SUP, SUB, FOOTNOTE, FOOTNOTE_BACK, FOLLOWUP, THREAD, FILE, IMAGE];

/// What a reply's custom nodes need to draw and act.
#[derive(Clone)]
pub(crate) struct Reply {
    pub weak: WeakEntity<ThreadView>,
    pub item: ItemId,
    /// The reply is still being written: diagrams wait for their fence to
    /// close.
    pub streaming: bool,
    /// Settings › Chat › Render math.
    pub math: bool,
    /// A view inside another (an RTL block, a disclosure, a preview): it
    /// doesn't split right-to-left blocks out again.
    pub nested: bool,
}

/// TeX source.
struct Tex(String);
/// A fence's code and language.
struct Fence {
    code: String,
    lang: String,
}
struct Disclosure {
    open: bool,
    summary: String,
    body: String,
}
/// A block written right to left, as Markdown.
struct RightToLeft(String);
/// A link the reply draws as a chip.
struct Chip {
    url: String,
    text: String,
    title: Option<String>,
}
struct Picture {
    url: String,
    alt: String,
}

// ── Parsing (no window, may run on a background task) ─────────────────

fn plain(nodes: &[mdast::Node]) -> String {
    let mut out = String::new();
    for n in nodes {
        match n {
            mdast::Node::Text(t) => out.push_str(&t.value),
            mdast::Node::InlineCode(c) => out.push_str(&c.value),
            mdast::Node::InlineMath(m) => out.push_str(&m.value),
            mdast::Node::Break(_) => out.push(' '),
            other => {
                if let Some(children) = other.children() {
                    out.push_str(&plain(children));
                }
            }
        }
    }
    out
}

/// Inline math the way Pandoc reads dollars: no space inside the
/// delimiters and no digit right after the closing one, so "$5 and $10"
/// stays money.
fn is_math(node: &mdast::Node, cx: &MarkdownParseContext) -> bool {
    let (Some(source), Some(pos)) = (cx.node_source(node), node.position()) else { return false };
    pandoc_math(source, &cx.source()[pos.end.offset..])
}

/// Whether `source` (`$…$` with its dollars), followed by `after`, is math.
fn pandoc_math(source: &str, after: &str) -> bool {
    let inner = source.trim_matches('$');
    !inner.is_empty() && !inner.starts_with(char::is_whitespace) && !inner.ends_with(char::is_whitespace) && !after.starts_with(|c: char| c.is_ascii_digit())
}

fn parse_inline(math: bool, node: &mdast::Node, cx: &MarkdownParseContext) -> Option<MarkdownNode> {
    match node {
        mdast::Node::InlineMath(m) if math && is_math(node, cx) => Some(MarkdownNode::new(INLINE_MATH, Tex(m.value.clone())).text(m.value.clone())),
        mdast::Node::Link(link) => {
            let url = link.url.as_str();
            let name = match url {
                "orbit:kbd" => KEY,
                "orbit:sup" => SUP,
                "orbit:sub" => SUB,
                _ if url.starts_with("orbit:footnote/") => FOOTNOTE,
                _ if url.starts_with("orbit:footnote-ref/") => FOOTNOTE_BACK,
                _ if url.starts_with("orbit:followup?") => FOLLOWUP,
                _ if url.to_ascii_lowercase().starts_with("orbit://thread/") => THREAD,
                _ if om::paths::file_link(url).is_some() => FILE,
                _ => return None,
            };
            let text = plain(&link.children);
            let chip = Chip { url: link.url.clone(), text: text.clone(), title: link.title.clone() };
            // The text find searches: what the chip shows.
            let shown = match name {
                FOOTNOTE_BACK => "↩".to_owned(),
                FILE => file_chip_label(url, link.title.as_deref()).unwrap_or(text),
                _ => text,
            };
            Some(MarkdownNode::new(name, chip).text(shown))
        }
        mdast::Node::Image(image) => Some(MarkdownNode::new(IMAGE, Picture { url: image.url.clone(), alt: image.alt.clone() }).text(image.alt.clone())),
        _ => None,
    }
}

/// A file chip's label (`index.ts · L42`), from its link and title.
fn file_chip_label(url: &str, title: Option<&str>) -> Option<String> {
    let link = om::paths::file_link(url)?;
    let suffix = title.and_then(om::prepare::parent_from_title);
    Some(om::paths::label(&link, suffix))
}

fn parse_block(math: bool, nested: bool, node: &mdast::Node, cx: &MarkdownParseContext) -> Option<MarkdownNode> {
    match node {
        mdast::Node::Math(m) if math => Some(MarkdownNode::new(MATH, Tex(m.value.clone())).text(m.value.clone())),
        mdast::Node::Code(code) => {
            let lang = code.lang.as_deref().unwrap_or("").to_ascii_lowercase();
            let fence = || Fence { code: code.value.clone(), lang: lang.clone() };
            match lang.as_str() {
                "math" if math => Some(MarkdownNode::new(MATH, Tex(code.value.clone())).text(code.value.clone())),
                "mermaid" => Some(MarkdownNode::new(MERMAID, fence()).text(code.value.clone())),
                "markdown" | "md" => Some(MarkdownNode::new(PREVIEW, fence()).text(code.value.clone())),
                "orbit-details" => {
                    let (open, summary) = om::prepare::details_parts(code.meta.as_deref().unwrap_or(""));
                    let text = format!("{summary}\n{}", code.value);
                    Some(MarkdownNode::new(DETAILS, Disclosure { open, summary, body: code.value.clone() }).text(text))
                }
                "orbit-artifact" => {
                    let template = om::directives::Template::decode(&code.value)?;
                    let text = format!("{} ({})", template.display_name, template.kind.label());
                    Some(MarkdownNode::new(ARTIFACT, template).text(text))
                }
                _ => None,
            }
        }
        // A picture, recording or video on its own line is a block: it
        // can take the reply's width (a line of text measures what it
        // holds at its natural size) and keeps the reply's paragraph rhythm.
        mdast::Node::Paragraph(p) if let Some(picture) = lone_picture(&p.children) => {
            let alt = picture.alt.clone();
            Some(MarkdownNode::new(MEDIA, picture).text(alt))
        }
        mdast::Node::Paragraph(_) | mdast::Node::Heading(_) | mdast::Node::List(_) if !nested => {
            let source = cx.node_source(node)?;
            (om::direction::detect(source) == om::direction::Direction::Rtl)
                .then(|| MarkdownNode::new(RTL, RightToLeft(source.to_owned())).text(plain(node.children().map(Vec::as_slice).unwrap_or(&[]))))
        }
        _ => None,
    }
}

/// The one image of a paragraph that holds nothing else.
fn lone_picture(children: &[mdast::Node]) -> Option<Picture> {
    let mut shown = children.iter().filter(|n| !matches!(n, mdast::Node::Text(t) if t.value.trim().is_empty()));
    match (shown.next(), shown.next()) {
        (Some(mdast::Node::Image(image)), None) => Some(Picture { url: image.url.clone(), alt: image.alt.clone() }),
        _ => None,
    }
}

/// One plugin per inline kind: the view looks renderers up by name.
struct InlinePlugin {
    name: &'static str,
    reply: Reply,
}

impl MarkdownPlugin for InlinePlugin {
    fn name(&self) -> &str {
        self.name
    }

    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        parse_inline(self.reply.math, node, cx).filter(|n| n.name() == self.name)
    }

    fn render_inline(&self, node: &MarkdownNode, context: &InlineRenderContext, window: &mut Window, cx: &mut App) -> Option<InlineElement> {
        render_inline(&self.reply, node, context, window, cx)
    }
}

/// The extensions a reply's text view draws with.
pub(crate) fn extensions(reply: &Reply) -> MarkdownExtensions {
    let (math, nested) = (reply.math, reply.nested);
    let mut ext = MarkdownExtensions::default()
        .parser_revision(1 + u64::from(math) + 2 * u64::from(nested))
        .block_parser(move |node, cx| parse_block(math, nested, node, cx));
    for name in [MATH, MERMAID, PREVIEW, DETAILS, ARTIFACT, RTL, MEDIA] {
        let reply = reply.clone();
        ext = ext.block_renderer(name, move |node, window, cx| render_block(&reply, node, window, cx));
    }
    for name in INLINE_KINDS {
        ext = ext.plugin(InlinePlugin { name, reply: reply.clone() });
    }
    for alert in om::alerts::Alert::ALL {
        ext = ext.block_surface(alert.name(), move |_, cx| callout(alert, cx.theme()));
    }
    ext
}

// ── Drawing ───────────────────────────────────────────────────────────

/// A formula drawn: its TeX, whether it is display math, its size ×4 and colour.
type FormulaKey = (String, bool, u32, [u8; 3]);

/// Formulas and diagrams drawn so far, by source, size and colour.
#[derive(Default)]
struct Drawn {
    formulas: HashMap<FormulaKey, Result<Shown, SharedString>>,
    diagrams: HashMap<(u64, [u8; 3]), DiagramState>,
}

impl Global for Drawn {}

#[derive(Clone)]
struct Shown {
    image: Arc<Image>,
    width: f32,
    height: f32,
    baseline: f32,
}

#[derive(Clone)]
enum DiagramState {
    Laying,
    Ready(Shown),
    Failed(SharedString),
}

fn rgb(color: Hsla) -> om::svg::Rgb {
    let c = color.to_rgb();
    let b = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    om::svg::Rgb::new(b(c.r), b(c.g), b(c.b))
}

fn hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

fn svg_image(svg: String) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
}

fn formula(tex: &str, mode: om::math::Mode, size: f32, color: Hsla, cx: &mut App) -> Result<Shown, SharedString> {
    let color = rgb(color);
    let key = (tex.to_owned(), mode == om::math::Mode::Display, (size * 4.0) as u32, [color.r, color.g, color.b]);
    if let Some(hit) = cx.default_global::<Drawn>().formulas.get(&key) {
        return hit.clone();
    }
    let drawn = om::math::render(tex, mode, size, color)
        .map(|f| Shown { image: svg_image(f.svg), width: f.width, height: f.height, baseline: f.baseline })
        .map_err(SharedString::from);
    let cache = &mut cx.default_global::<Drawn>().formulas;
    if cache.len() > 4000 {
        cache.clear();
    }
    cache.insert(key, drawn.clone());
    drawn
}

fn palette(theme: &Theme) -> om::mermaid::Palette {
    om::mermaid::Palette {
        background: rgb(theme.background),
        foreground: rgb(theme.foreground),
        muted: rgb(theme.muted_foreground),
        border: rgb(theme.border),
        accent: rgb(theme.primary),
    }
}

/// The diagram for `source` in the theme, laying it out off the UI thread
/// the first time.
fn diagram(source: &str, theme: &Theme, cx: &mut App) -> DiagramState {
    let palette = palette(theme);
    let bg = palette.background;
    let key = (hash(source), [bg.r, bg.g, bg.b]);
    if let Some(state) = cx.default_global::<Drawn>().diagrams.get(&key) {
        return state.clone();
    }
    cx.default_global::<Drawn>().diagrams.insert(key, DiagramState::Laying);
    let source = source.to_owned();
    let task = cx.background_spawn(async move { om::mermaid::render(&source, &palette) });
    cx.spawn(async move |cx| {
        let result = task.await;
        let state = match result {
            Ok(d) => DiagramState::Ready(Shown { image: svg_image(d.svg), width: d.width, height: d.height, baseline: d.height }),
            Err(e) => DiagramState::Failed(e.into()),
        };
        cx.update(|cx| {
            cx.default_global::<Drawn>().diagrams.insert(key, state);
            cx.refresh_windows();
        });
    })
    .detach();
    DiagramState::Laying
}

/// A keyed toggle kept with the element (which view of a block shows).
fn toggle_state(key: String, initial: bool, window: &mut Window, cx: &mut App) -> Entity<bool> {
    window.use_keyed_state(ElementId::Name(key.into()), cx, move |_, _| initial)
}

fn flip(state: &Entity<bool>, cx: &mut App) {
    state.update(cx, |v, cx| {
        *v = !*v;
        cx.notify();
    });
}

/// A block's frame: a header with its label and actions, then its body.
fn framed(id: String, label: impl Into<SharedString>, icon: Lucide, actions: Vec<AnyElement>, body: AnyElement, theme: &Theme) -> AnyElement {
    v_flex()
        .id(ElementId::Name(id.into()))
        .w_full()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .child(
            h_flex()
                .h_7()
                .pl_2()
                .pr_1()
                .gap_1()
                .bg(theme.muted)
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(icon).xsmall())
                .child(div().flex_1().truncate().child(label.into()))
                .children(actions),
        )
        .child(body)
        .into_any_element()
}

/// A fence as Markdown, whatever backticks its code holds.
fn fenced(lang: &str, code: &str) -> String {
    let fence = "`".repeat(code.split(|c| c != '`').map(str::len).max().unwrap_or(0).max(2) + 1);
    format!("{fence}{lang}\n{code}\n{fence}")
}

/// A fence's code as the reply's code blocks draw it (highlighted), on the
/// reply's own edge.
fn code_view(id: String, lang: &str, code: &str) -> AnyElement {
    TextView::markdown(ElementId::Name(id.into()), fenced(lang, code)).selectable(true).into_any_element()
}

/// A fence's code as the body of a [`framed`] block: the frame is its box,
/// so the code draws no second border or corners, and no language in its
/// corner (the header names what it is).
fn framed_code(id: String, lang: &str, code: &str) -> AnyElement {
    let flat = StyleRefinement::default().border_0().rounded_none();
    TextView::markdown(ElementId::Name(id.into()), fenced(lang, code))
        .selectable(true)
        .style(gpui_kit::component::text::TextViewStyle::default().code_block(flat))
        .code_block_actions(|_, _, _| div())
        .into_any_element()
}

/// `what` failed, then why, as sentences: the reason may be a library's
/// own words, without a capital or a full stop.
fn failure_text(what: &str, why: &str) -> String {
    let why = why.trim();
    let mut chars = why.chars();
    let why = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
        None => return format!("{what}."),
    };
    let stop = if why.ends_with(['.', '!', '?']) { "" } else { "." };
    format!("{what}. {why}{stop}")
}

/// Why a formula or diagram is shown as its source: under the block's code,
/// quiet, with a warning mark.
fn failure_note(text: String, theme: &Theme) -> AnyElement {
    h_flex()
        .gap_1p5()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(Icon::new(Lucide::TriangleAlert).xsmall().text_color(theme.warning))
        .child(div().flex_1().min_w_0().child(text))
        .into_any_element()
}

/// A display formula's actions: Show TeX (or Show formula) and Copy.
fn tex_actions(base: &str, source: &Entity<bool>, tex: &str, show_source: bool) -> AnyElement {
    let toggle = source.clone();
    h_flex()
        .gap_0p5()
        .child(
            Button::new(ElementId::Name(format!("{base}-toggle").into()))
                .ghost()
                .xsmall()
                .icon(if show_source { Lucide::Sigma } else { Lucide::Code })
                .named_tooltip(if show_source { "Show formula" } else { "Show TeX" })
                .on_click(move |_, _, cx| flip(&toggle, cx)),
        )
        .child(Clipboard::new(ElementId::Name(format!("{base}-copy").into())).value(SharedString::from(tex.to_owned())))
        .into_any_element()
}

fn icon_button(id: String, icon: Lucide, tooltip: &'static str, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    Button::new(ElementId::Name(id.into())).ghost().xsmall().icon(icon).named_tooltip(tooltip).on_click(on_click).into_any_element()
}

fn render_block(reply: &Reply, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let base = format!("md-{}-{:x}", reply.item.0, hash(node.as_text()));
    match node.name() {
        MATH => {
            let Some(Tex(tex)) = node.data::<Tex>() else { return div().into_any_element() };
            let source = toggle_state(format!("{base}-src"), false, window, cx);
            let show_source = *source.read(cx);
            let size = f32::from(window.rem_size()) * 1.05;
            let drawn = formula(tex, om::math::Mode::Display, size, theme.foreground, cx);
            let group: SharedString = format!("{base}-g").into();
            let body: AnyElement = match (&drawn, show_source) {
                (Ok(shown), false) => div()
                    .id(ElementId::Name(format!("{base}-scroll").into()))
                    .w_full()
                    .overflow_x_scroll()
                    .py_2()
                    .child(h_flex().child(div().mx_auto().flex_none().child(img(shown.image.clone()).w(px(shown.width)).h(px(shown.height)))))
                    .into_any_element(),
                // The TeX a formula is drawn from: the toggle back and Copy
                // sit in the code block's own corner, where a reply's code
                // block keeps its actions.
                (Ok(_), true) => {
                    let (base, toggle, tex) = (base.clone(), source.clone(), tex.clone());
                    TextView::markdown(ElementId::Name(format!("{base}-tex").into()), fenced("latex", &tex))
                        .selectable(true)
                        .code_block_actions(move |_, window, cx| {
                            let (top, right) = super::rows::code_actions_offset(cx.theme().mono_font_size, window.rem_size());
                            div().mt(top).mr(right).child(tex_actions(&base, &toggle, &tex, true))
                        })
                        .into_any_element()
                }
                // What failed above the source it leaves, as a diagram's does.
                (Err(err), _) => v_flex()
                    .gap_2()
                    .child(failure_note(failure_text("Couldn’t draw the formula", err), &theme))
                    .child(code_view(format!("{base}-tex"), "latex", tex))
                    .into_any_element(),
            };
            div()
                .relative()
                .w_full()
                .group(group.clone())
                .child(body)
                .when(drawn.is_ok() && !show_source, |el| {
                    el.child(div().absolute().top_0().right_0().opacity(0.).group_hover(group, |s| s.opacity(1.)).child(tex_actions(&base, &source, tex, false)))
                })
                .into_any_element()
        }
        MERMAID => {
            let Some(fence) = node.data::<Fence>() else { return div().into_any_element() };
            let kind = om::mermaid::kind(&fence.code).unwrap_or("Diagram");
            if reply.streaming {
                return framed(base.clone(), kind, Lucide::Workflow, vec![], framed_code(format!("{base}-code"), "mermaid", &fence.code), &theme);
            }
            let source = toggle_state(format!("{base}-src"), false, window, cx);
            let show_code = *source.read(cx);
            let state = diagram(&fence.code, &theme, cx);
            let body: AnyElement = match (&state, show_code) {
                (_, true) => framed_code(format!("{base}-code"), "mermaid", &fence.code),
                (DiagramState::Laying, _) => h_flex().h(rems(6.)).justify_center().child(Spinner::new().small()).into_any_element(),
                (DiagramState::Failed(err), _) => v_flex()
                    .gap_1()
                    .pt_2()
                    .child(div().px_2().child(failure_note(failure_text("Couldn’t draw the diagram", err), &theme)))
                    .child(framed_code(format!("{base}-code"), "mermaid", &fence.code))
                    .into_any_element(),
                (DiagramState::Ready(shown), false) => {
                    let (image, name) = (shown.image.clone(), kind.to_owned());
                    div()
                        .id(ElementId::Name(format!("{base}-scroll").into()))
                        .w_full()
                        .overflow_x_scroll()
                        .p_2()
                        .child(
                            h_flex().child(
                                div()
                                    .id(ElementId::Name(format!("{base}-open").into()))
                                    .mx_auto()
                                    .flex_none()
                                    .cursor_pointer()
                                    .tooltip(|window, cx| Tooltip::new("Open the diagram in the viewer").build(window, cx))
                                    .on_click(move |_, window, cx| {
                                        super::media::open(vec![super::media::Media::image(name.clone(), super::media::Source::Image(image.clone()))], 0, window, cx)
                                    })
                                    .child(img(shown.image.clone()).w(px(shown.width)).h(px(shown.height))),
                            ),
                        )
                        .into_any_element()
                }
            };
            let toggle = source.clone();
            let actions = vec![
                icon_button(format!("{base}-toggle"), if show_code { Lucide::Workflow } else { Lucide::Code }, if show_code { "Show diagram" } else { "Show code" }, move |_, _, cx| {
                    flip(&toggle, cx)
                }),
                Clipboard::new(ElementId::Name(format!("{base}-copy").into())).value(SharedString::from(fence.code.clone())).into_any_element(),
            ];
            framed(base, kind, Lucide::Workflow, actions, body, &theme)
        }
        PREVIEW => {
            let Some(fence) = node.data::<Fence>() else { return div().into_any_element() };
            let rendered = toggle_state(format!("{base}-rendered"), false, window, cx);
            let show = *rendered.read(cx);
            let body = if show {
                let nested = Reply { nested: true, ..reply.clone() };
                let text = om::prepare(&fence.code, &om::Options::reply(reply.math));
                div()
                    .p_3()
                    .text_sm()
                    .child(TextView::markdown(ElementId::Name(format!("{base}-md").into()), text).selectable(true).markdown_extensions(extensions(&nested)))
                    .into_any_element()
            } else {
                framed_code(format!("{base}-code"), &fence.lang, &fence.code)
            };
            let toggle = rendered.clone();
            let actions = vec![
                icon_button(
                    format!("{base}-toggle"),
                    if show { Lucide::Code } else { Lucide::Eye },
                    if show { "Show Markdown source" } else { "Show rendered Markdown" },
                    move |_, _, cx| flip(&toggle, cx),
                ),
                Clipboard::new(ElementId::Name(format!("{base}-copy").into())).value(SharedString::from(fence.code.clone())).into_any_element(),
            ];
            framed(base, "Markdown", Lucide::FileText, actions, body, &theme)
        }
        DETAILS => {
            let Some(d) = node.data::<Disclosure>() else { return div().into_any_element() };
            let open_state = toggle_state(format!("{base}-open"), d.open, window, cx);
            let open = *open_state.read(cx);
            let nested = Reply { nested: true, ..reply.clone() };
            let (toggle, key) = (open_state.clone(), open_state.clone());
            let focus = crate::ui::row_focus(ElementId::Name(format!("{base}-summary-focus").into()), window, cx);
            let summary = h_flex()
                .id(ElementId::Name(format!("{base}-summary").into()))
                .self_start()
                .gap_1()
                .px_1()
                // The text stays on the reply's edge; the hover and the
                // focus ring reach past it.
                .mx_neg_1()
                .rounded(theme.radius)
                .font_weight(FontWeight::MEDIUM)
                .hover(|s| s.bg(theme.muted))
                .on_click(move |_, _, cx| flip(&toggle, cx))
                .child(Icon::new(if open { Lucide::ChevronDown } else { Lucide::ChevronRight }).xsmall().text_color(theme.muted_foreground))
                .child(d.summary.clone());
            v_flex()
                .w_full()
                .child(crate::ui::focusable_row(summary, &focus, move |_, cx| flip(&key, cx), &theme))
                .when(open, |el| {
                    let text = om::prepare(&d.body, &om::Options::reply(reply.math));
                    el.child(
                        div()
                            .pl_4()
                            .pt_1()
                            .child(TextView::markdown(ElementId::Name(format!("{base}-body").into()), text).selectable(true).markdown_extensions(extensions(&nested))),
                    )
                })
                .into_any_element()
        }
        ARTIFACT => {
            let Some(template) = node.data::<om::directives::Template>() else { return div().into_any_element() };
            let (weak, prompt) = (reply.weak.clone(), template.use_prompt());
            h_flex()
                .w_full()
                .p_3()
                .gap_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(Icon::new(Lucide::LayoutTemplate).small().text_color(theme.muted_foreground))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(template.display_name.clone()))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(template.kind.label())),
                )
                .child(
                    Button::new(ElementId::Name(format!("{base}-use").into()))
                        .outline()
                        .small()
                        .label("Use template")
                        .tooltip(SharedString::from(format!("Puts “{prompt}” in the composer")))
                        .on_click(move |_, window, cx| {
                            let prompt = prompt.clone();
                            let _ = weak.update(cx, |this, cx| this.draft_prompt(&prompt, window, cx));
                        }),
                )
                .into_any_element()
        }
        RTL => {
            let Some(RightToLeft(source)) = node.data::<RightToLeft>() else { return div().into_any_element() };
            let nested = Reply { nested: true, ..reply.clone() };
            div()
                .w_full()
                .text_right()
                .child(TextView::markdown(ElementId::Name(format!("{base}-rtl").into()), source.clone()).selectable(true).markdown_extensions(extensions(&nested)))
                .into_any_element()
        }
        MEDIA => {
            let Some(picture) = node.data::<Picture>() else { return div().into_any_element() };
            // A row, so a picture or chip keeps its own width.
            h_flex().w_full().child(super::media::reply_media_block(reply, &base, &picture.url, &picture.alt, window, cx)).into_any_element()
        }
        _ => div().into_any_element(),
    }
}

/// Superscripts, subscripts and footnote numbers, against the line's text.
const SMALL: f32 = 0.75;

/// The geometry of raised text (a superscript, a footnote number) on a line
/// of `font`-pixel text. The text view only draws an inline element whose
/// baseline lies inside its box, so the box reaches from the small text
/// down to the line's baseline: its bottom is the baseline, and padding
/// below the text lifts it by `raise`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Raised {
    size: f32,
    line: f32,
    raise: f32,
    height: f32,
}

impl Raised {
    fn at(font: f32) -> Self {
        let size = font * SMALL;
        let line = size * 1.2;
        let raise = font * 0.15;
        Self { size, line, raise, height: line + raise }
    }
}

/// A chip on the line of text: an icon and a label.
fn chip(id: String, icon: Option<Lucide>, label: SharedString, context: &InlineRenderContext, theme: &Theme) -> Stateful<Div> {
    let line = f32::from(context.line_height());
    let font = f32::from(context.font_size());
    h_flex()
        .id(ElementId::Name(id.into()))
        .gap_1()
        .h(px((line - 2.).max(font + 2.)))
        .px_1p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .text_size(px(font * 0.9))
        .text_color(theme.foreground)
        .cursor_pointer()
        .hover(|s| s.border_color(theme.ring))
        .when_some(icon, |el, icon| el.child(Icon::new(icon).xsmall().text_color(theme.muted_foreground)))
        .child(div().max_w(rems(22.)).truncate().child(label))
}

fn file_icon(kind: om::paths::FileKind) -> Lucide {
    use om::paths::FileKind;
    match kind {
        FileKind::Code => Lucide::FileCode,
        FileKind::Image => Lucide::FileImage,
        FileKind::Text => Lucide::FileText,
        FileKind::Data => Lucide::FileSpreadsheet,
        FileKind::Config => Lucide::FileCog,
        FileKind::Archive => Lucide::FileArchive,
        FileKind::Folder => Lucide::Folder,
        FileKind::Other => Lucide::File,
    }
}

fn render_inline(reply: &Reply, node: &MarkdownNode, context: &InlineRenderContext, window: &mut Window, cx: &mut App) -> Option<InlineElement> {
    let theme = cx.theme().clone();
    let base = format!("mdi-{}-{:x}-{}", reply.item.0, hash(node.as_text()), node.source_range().map_or(0, |r| r.start));
    let font = f32::from(context.font_size());
    match node.name() {
        INLINE_MATH => {
            let Tex(tex) = node.data::<Tex>()?;
            let color = context.text_style().color;
            match formula(tex, om::math::Mode::Inline, font, color, cx) {
                Ok(shown) => Some(InlineElement::new(img(shown.image).w(px(shown.width)).h(px(shown.height))).with_baseline(px(shown.baseline))),
                // Drawn as written, so nothing is lost.
                Err(_) => None,
            }
        }
        KEY => {
            let chip = node.data::<Chip>()?;
            Some(InlineElement::new(
                div()
                    .px_1()
                    .rounded_sm()
                    .border_1()
                    .border_b_2()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(font * 0.85))
                    .child(chip.text.clone()),
            ))
        }
        SUP => {
            let chip = node.data::<Chip>()?;
            let r = Raised::at(font);
            Some(InlineElement::new(div().h(px(r.height)).pb(px(r.raise)).text_size(px(r.size)).line_height(px(r.line)).child(chip.text.clone())).with_baseline(px(r.height)))
        }
        SUB => {
            let chip = node.data::<Chip>()?;
            let size = font * SMALL;
            let height = size * 1.2;
            Some(InlineElement::new(div().h(px(height)).text_size(px(size)).line_height(px(height)).child(chip.text.clone())).with_baseline(px(height * 0.55)))
        }
        FOOTNOTE | FOOTNOTE_BACK => {
            let chip = node.data::<Chip>()?;
            let back = node.name() == FOOTNOTE_BACK;
            let n: usize = chip.url.rsplit('/').next()?.parse().ok()?;
            let (weak, item) = (reply.weak.clone(), reply.item);
            let label = if back { "↩".to_owned() } else { chip.text.clone() };
            let tooltip = if back { "Back to the reference" } else { "Go to the note" };
            let element = div()
                .id(ElementId::Name(base.into()))
                // A reference number sits right against its word, as in print.
                .when(back, |el| el.px_0p5())
                .text_color(theme.link)
                .cursor_pointer()
                .hover(|s| s.underline())
                .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| this.jump_to_footnote(item, n, back, cx));
                })
                .child(label);
            Some(if back {
                InlineElement::new(element.text_size(px(font)).line_height(px(font * 1.2)))
            } else {
                // A superscript number, as in print.
                let r = Raised::at(font);
                InlineElement::new(element.h(px(r.height)).pb(px(r.raise)).text_size(px(r.size)).line_height(px(r.line))).with_baseline(px(r.height))
            })
        }
        FOLLOWUP => {
            let chip_data = node.data::<Chip>()?;
            let prompt = om::directives::followup_prompt(&chip_data.url)?;
            let weak = reply.weak.clone();
            let tip: SharedString = format!("Ask: {prompt}").into();
            Some(InlineElement::new(
                chip(base, Some(Lucide::CornerUpRight), chip_data.text.clone().into(), context, &theme)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(move |_, window, cx| {
                        let prompt = prompt.clone();
                        let _ = weak.update(cx, |this, cx| this.draft_prompt(&prompt, window, cx));
                    }),
            ))
        }
        THREAD => {
            let chip_data = node.data::<Chip>()?;
            let url = chip_data.url.clone();
            let weak = reply.weak.clone();
            let title = weak
                .upgrade()
                .and_then(|view| match super::file_links::target(&url, None) {
                    super::file_links::Target::Thread(id) => {
                        view.read(cx).app.read(cx).state().threads.get(&id).map(|t| super::display_title(t).to_owned())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| if chip_data.text.trim().is_empty() || chip_data.text == url { "Thread".to_owned() } else { chip_data.text.clone() });
            Some(InlineElement::new(link_chip(base, Some(Lucide::MessagesSquare), title.into(), url.clone(), url, weak, context, &theme)))
        }
        FILE => {
            let chip_data = node.data::<Chip>()?;
            let link = om::paths::file_link(&chip_data.url)?;
            let label = file_chip_label(&chip_data.url, chip_data.title.as_deref())?;
            let icon = file_icon(om::paths::file_kind(&link.path));
            let tooltip = match link.line {
                Some(line) => format!("{}:{line}", link.path),
                None => link.path.clone(),
            };
            let chip = link_chip(base, Some(icon), label.into(), tooltip, chip_data.url.clone(), reply.weak.clone(), context, &theme);
            // Dragged: onto the composer, or out of the window as the file.
            let root = reply.weak.upgrade().and_then(|view| view.read(cx).root.clone());
            let chip = match super::file_links::dragged(&chip_data.url, root.as_deref()) {
                Some((drag, file)) => {
                    let weak = reply.weak.clone();
                    let local = move |cx: &App| {
                        let local_host = weak.upgrade().is_some_and(|view| view.read(cx).app.read(cx).active_entry().is_local());
                        file.clone().filter(|_| local_host)
                    };
                    crate::drag_out::file_drag(chip, drag, local)
                }
                None => chip,
            };
            Some(InlineElement::new(chip))
        }
        IMAGE => {
            let picture = node.data::<Picture>()?;
            Some(InlineElement::new(super::media::reply_image(reply, &base, &picture.url, &picture.alt, window, cx)))
        }
        _ => None,
    }
}

/// A chip that follows its link on a click and offers the link's menu on
/// a right click.
#[allow(clippy::too_many_arguments)]
fn link_chip(
    id: String,
    icon: Option<Lucide>,
    label: SharedString,
    tooltip: String,
    url: String,
    weak: WeakEntity<ThreadView>,
    context: &InlineRenderContext,
    theme: &Theme,
) -> Stateful<Div> {
    let tooltip: SharedString = tooltip.into();
    let (open, menu, menu_url) = (weak.clone(), weak, url.clone());
    chip(id, icon, label, context, theme)
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .on_click(move |_, window, cx| {
            let _ = open.update(cx, |this, cx| this.open_link(&url, window, cx));
        })
        .on_mouse_up(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            let _ = menu.update(cx, |this, cx| this.open_link_menu(&menu_url, event.position, window, cx));
        })
}

/// The container of a callout: a tinted panel with a coloured edge, its
/// icon and its label.
fn callout(alert: om::alerts::Alert, theme: &Theme) -> Div {
    use om::alerts::Alert;
    let (color, icon) = match alert {
        Alert::Note => (theme.info, Lucide::Info),
        Alert::Tip => (theme.success, Lucide::Lightbulb),
        Alert::Important => (theme.primary, Lucide::MessageSquareWarning),
        Alert::Warning => (theme.warning, Lucide::TriangleAlert),
        Alert::Caution => (theme.danger, Lucide::OctagonAlert),
        Alert::Insight => (theme.chart_4, Lucide::Sparkle),
    };
    // The kind's colour marks the edge and the icon; the label reads as a
    // label, so colour, weight and tint don't all shout at once.
    v_flex()
        .w_full()
        .gap_1()
        .py_2()
        .pl_3()
        .pr_2()
        .border_l_2()
        .border_color(color)
        .rounded_r(theme.radius)
        .bg(color.opacity(0.06))
        .child(
            h_flex()
                .gap_1p5()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(Icon::new(icon).small().text_color(color))
                .child(alert.label()),
        )
}

// ── Tables ────────────────────────────────────────────────────────────

/// The copy menu under a reply's table.
pub(crate) fn table_actions(table: &gpui_kit::component::text::TableData, cx: &App) -> AnyElement {
    use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
    let theme = cx.theme().clone();
    let data = om::table::Table::new(table.headers.clone(), table.rows.clone());
    let markdown = table.markdown.clone();
    let copy = |text: String| move |_: &ClickEvent, _: &mut Window, cx: &mut App| cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    let (csv, html, chat) = (data.csv(), data.html(), data.chat());
    let (png, ink, paper) = (data.clone(), rgb(theme.foreground), rgb(theme.background));
    h_flex()
        .w_full()
        .justify_end()
        .child(Button::new("table-copy").ghost().xsmall().icon(Lucide::Copy).named_tooltip("Copy table").dropdown_menu(move |menu, _, _| {
            let png = png.clone();
            menu.item(PopupMenuItem::new("Copy as Markdown").on_click(copy(markdown.clone())))
                .item(PopupMenuItem::new("Copy as CSV").on_click(copy(csv.clone())))
                .item(PopupMenuItem::new("Copy as HTML").on_click({
                    let (html, text) = (html.clone(), markdown.clone());
                    move |_, _, cx| copy_html(&html, &text, cx)
                }))
                .item(PopupMenuItem::new("Copy for chat apps").on_click(copy(chat.clone())))
                .item(PopupMenuItem::new("Copy as PNG").on_click(move |_, window, cx| copy_png(png.svg(ink, paper, 14.), window, cx)))
        }))
        .into_any_element()
}

/// Puts HTML on the clipboard. On macOS it goes as HTML (with the text
/// beside it), so mail and documents paste a real table; elsewhere as text.
fn copy_html(html: &str, text: &str, cx: &mut App) {
    #[cfg(target_os = "macos")]
    if html_pasteboard(html, text) {
        return;
    }
    let _ = text;
    cx.write_to_clipboard(ClipboardItem::new_string(html.to_owned()));
}

/// The general pasteboard holding `html` as HTML and `text` as text.
#[cfg(target_os = "macos")]
fn html_pasteboard(html: &str, text: &str) -> bool {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeHTML, NSPasteboardTypeString};
    use objc2_foundation::NSString;
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    // SAFETY: the pasteboard type constants are immutable statics AppKit
    // defines for the life of the process.
    let (html_type, text_type) = unsafe { (NSPasteboardTypeHTML, NSPasteboardTypeString) };
    board.setString_forType(&NSString::from_str(html), html_type) && board.setString_forType(&NSString::from_str(text), text_type)
}

/// Draws `svg` (a table) at twice its size and puts it on the clipboard
/// as a PNG.
fn copy_png(svg: String, window: &mut Window, cx: &mut App) {
    let task = cx.background_spawn(async move { rasterize(&svg, 2.0) });
    window
        .spawn(cx, async move |cx| {
            let png = task.await;
            let _ = cx.update(|window, cx| match png {
                Ok(bytes) => {
                    cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, bytes)));
                    window.push_notification("Copied the table as a picture", cx);
                }
                Err(e) => window.push_notification(gpui_kit::component::notification::Notification::error(e).title("Couldn’t copy the table"), cx),
            });
        })
        .detach();
}

/// `svg` drawn at `scale` as PNG bytes, with the system's fonts.
pub(crate) fn rasterize(svg: &str, scale: f32) -> Result<Vec<u8>, String> {
    use resvg::{tiny_skia, usvg};
    static FONTS: std::sync::OnceLock<Arc<usvg::fontdb::Database>> = std::sync::OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    });
    let options = usvg::Options { fontdb: fonts.clone(), ..usvg::Options::default() };
    let tree = usvg::Tree::from_str(svg, &options).map_err(|e| e.to_string())?;
    let size = tree.size();
    let (w, h) = ((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32);
    let mut pixmap = tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or("The table is too large to draw.")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    pixmap.encode_png().map_err(|e| e.to_string())
}

// ── The thread's side ─────────────────────────────────────────────────

impl ThreadView {
    /// Puts `prompt` (a follow-up or a template's) in the composer, after
    /// what is already written, with the caret at its end.
    pub(crate) fn draft_prompt(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        crate::composer::Composer::append_to_draft(&self.composer, prompt, window, cx);
    }

    /// Brings `range` of reply `item`'s prepared source into view and
    /// flashes it.
    ///
    /// Two steps: the timeline first scrolls to an estimate (the share of
    /// the reply's text before the target, of its height), which lays the
    /// reply's row out even when it was far off screen; then the reply
    /// reveals the target's own line, measured where it was laid out
    /// (`reveal_range`), so tall blocks before it (videos, diagrams,
    /// pictures) that throw the estimate off don't leave it out of view.
    pub(crate) fn jump_in_reply(&mut self, item: ItemId, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let Some(md) = self.markdown.get(&item).cloned() else { return };
        let rendered = md.read(cx).rendered_text();
        let Some(target) = rendered.range_for_source(range) else { return };
        let flash = cx.theme().warning.opacity(0.35);
        md.update(cx, |md, cx| {
            let _ = md.set_range_highlights(vec![gpui_kit::component::text::RangeHighlight::new(target.clone(), flash)], cx);
            let _ = md.reveal_range(target.clone(), cx);
        });
        if let Some(&row) = self.item_row.get(&item) {
            let height = md.read(cx).bounds().size.height;
            let len = rendered.len().max(1);
            let within = height * (target.start as f32 / len as f32);
            let offset = (within - px(72.)).max(px(0.));
            self.scroller.update(cx, |s, cx| s.scroll_to_offset(ListOffset { item_ix: row, offset_in_item: offset }, cx));
        }
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1600)).await;
            md.update(cx, |md, cx| md.clear_range_highlights(cx));
        })
        .detach();
        cx.notify();
    }

    /// Follows footnote `n` of reply `item` to its note, or back to where
    /// it is referenced.
    pub(crate) fn jump_to_footnote(&mut self, item: ItemId, n: usize, back: bool, cx: &mut Context<Self>) {
        let Some(md) = self.markdown.get(&item) else { return };
        let source = md.read(cx).rendered_text().source().to_owned();
        let range = if back { om::prepare::footnote_reference(&source, n) } else { om::prepare::footnote_note(&source, n) };
        if let Some(range) = range {
            self.jump_in_reply(item, range, cx);
        }
    }

    /// Follows `#anchor` to its heading in reply `item`.
    pub(crate) fn jump_to_anchor(&mut self, item: ItemId, anchor: &str, cx: &mut Context<Self>) {
        let Some(md) = self.markdown.get(&item) else { return };
        let source = md.read(cx).rendered_text().source().to_owned();
        if let Some(range) = om::anchors::find(&source, anchor) {
            self.jump_in_reply(item, range, cx);
        }
    }

    /// A clicked task box in reply `item`: kept with the view (a reply is
    /// the agent's, so its text isn't changed).
    pub(crate) fn toggle_task(&mut self, item: ItemId, marker: std::ops::Range<usize>, checked: bool, cx: &mut Context<Self>) {
        self.task_marks.entry(item).or_default().insert(marker.start, checked);
        let text = self.app.read(cx).state().timeline(self.id).and_then(|t| t.get(item)).and_then(|i| match &i.body {
            orbit_proto::ItemBody::Assistant { text } => Some(super::shown_reply(i, text, self.task_marks.get(&item), cx)),
            _ => None,
        });
        if let Some(text) = text {
            self.sync_markdown(item, &text, cx);
            cx.notify();
        }
    }

    /// Opens the menu of a link right-clicked in a reply.
    pub(crate) fn open_link_menu(&mut self, url: &str, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
        let weak = cx.weak_entity();
        let target = super::file_links::target(url, self.root.as_deref());
        let url = url.to_owned();
        let embeds = orbit_browser::embeds_pages(cx);
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let copy = |label: &'static str, text: String| PopupMenuItem::new(label).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())));
            match target {
                super::file_links::Target::Web(web) => {
                    let (a, b) = (weak.clone(), web.clone());
                    menu.when(embeds, |menu| {
                        menu.item(PopupMenuItem::new("Open in integrated browser").on_click(move |_, window, cx| {
                            let _ = a.update(cx, |this, cx| this.open_web(&b, true, window, cx));
                        }))
                    })
                    .item(PopupMenuItem::new("Open in system browser").on_click(move |_, _, cx| cx.open_url(&web)))
                    .separator()
                    .item(copy("Copy link", url.clone()))
                }
                super::file_links::Target::Thread(_) => {
                    let a = weak.clone();
                    let u = url.clone();
                    menu.item(PopupMenuItem::new("Open thread").on_click(move |_, window, cx| {
                        let _ = a.update(cx, |this, cx| this.open_link(&u, window, cx));
                    }))
                    .item(copy("Copy link", url.clone()))
                }
                super::file_links::Target::Workspace { path, .. } => {
                    let a = weak.clone();
                    let u = url.clone();
                    menu.item(PopupMenuItem::new("Open file").on_click(move |_, window, cx| {
                        let _ = a.update(cx, |this, cx| this.open_link(&u, window, cx));
                    }))
                    .item(copy("Copy path", path))
                }
                super::file_links::Target::Elsewhere(path) => {
                    let p = path.clone();
                    menu.item(PopupMenuItem::new("Open with the system").on_click(move |_, _, cx| cx.open_url(&format!("file://{p}"))))
                        .item(copy("Copy path", path))
                }
            }
        });
        self.show_menu(menu, position, window, cx);
    }

    /// Shows `menu` at `position` (a right click), until it is dismissed.
    pub(crate) fn show_menu(&mut self, menu: Entity<gpui_kit::component::menu::PopupMenu>, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let dismissed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, _, cx| {
            this.link_menu = None;
            cx.notify();
        });
        menu.focus_handle(cx).focus(window, cx);
        self.link_menu = Some((position, menu, dismissed));
        cx.notify();
    }

    /// Opens a web address from a reply where Settings › Chat › Open links
    /// says, or in the preview when `preview` asks for it.
    pub(crate) fn open_web(&mut self, url: &str, preview: bool, window: &mut Window, cx: &mut Context<Self>) {
        if preview
            && orbit_browser::embeds_pages(cx)
            && let Ok(parsed) = orbit_browser::parse_address(url)
        {
            self.open_preview(parsed, window, cx);
            return;
        }
        cx.open_url(url);
    }
}

#[cfg(test)]
mod tests {
    use super::{DiagramState, Drawn, Raised, Reply, extensions, failure_text, lone_picture, om, pandoc_math, table_actions};
    use gpui_kit::component::text::TextView;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, WeakEntity, Window, WindowBounds, WindowOptions, div, px, size};
    use orbit_proto::ItemId;
    use gpui_kit::component::text::TextViewState;

    const FIXTURE: &str = include_str!("../../../orbit-markdown/tests/fixtures/conformance.md");

    /// A reply's text view alone, drawn with the reply extensions.
    struct Harness {
        state: Entity<TextViewState>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let reply = Reply { weak: WeakEntity::new_invalid(), item: ItemId(7), streaming: false, math: true, nested: false };
            div().w(px(900.)).child(
                TextView::new(&self.state)
                    .markdown_extensions(extensions(&reply))
                    .table_actions(|table, _, cx| table_actions(table, cx)),
            )
        }
    }

    #[gpui_kit::test]
    fn the_conformance_fixture_draws_every_construct(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let text = om::prepare(FIXTURE, &om::Options::reply(true));
        let (window, view) = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(Default::default(), size(px(960.), px(8000.))))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| {
                let state = cx.new(|cx| TextViewState::markdown(&text, cx));
                cx.new(|_| Harness { state })
            })
            .expect("open a test window")
        });
        let draw = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| window.render_frame(cx)).unwrap();
            cx.run_until_parked();
        };
        // Parse, then lay out the diagrams off the UI thread, then draw them.
        for _ in 0..4 {
            draw(cx);
        }
        cx.update(|cx| {
            let drawn = cx.default_global::<Drawn>();
            assert_eq!(drawn.diagrams.len(), 3, "the three Mermaid diagrams");
            assert!(drawn.diagrams.values().all(|d| matches!(d, DiagramState::Ready(_))), "every diagram laid out");
            assert!(drawn.formulas.len() >= 9, "inline and display formulas: {}", drawn.formulas.len());
            assert!(drawn.formulas.values().all(Result::is_ok), "every formula laid out");
        });
        let rendered = cx.update(|cx| view.read(cx).state.read(cx).rendered_text().as_str().to_owned());
        for shown in ["Useful information.", "Explanatory output styles", "Hidden", "Quarterly review", "From the docs.", "parser.rs · L12–20", "Ctrl"] {
            assert!(rendered.contains(shown), "{shown} is drawn: {rendered}");
        }
        assert!(!rendered.contains("[!NOTE]"), "callout markers are not text");
    }

    #[gpui_kit::test]
    fn find_reads_a_file_chip_by_its_label(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let reply = "See <code>./src/index.ts:42</code>. Also `/tmp/inline-example.ts:42`.\n\n[See <code>./src/main.rs:3</code>](https://example.com)";
        let text = om::prepare(reply, &om::Options::reply(true));
        let (window, view) = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                let state = cx.new(|cx| TextViewState::markdown(&text, cx));
                cx.new(|_| Harness { state })
            })
            .expect("open a test window")
        });
        for _ in 0..2 {
            cx.update_window(window, |_, window, cx| window.render_frame(cx)).unwrap();
            cx.run_until_parked();
        }
        let rendered = cx.update(|cx| view.read(cx).state.read(cx).rendered_text().as_str().to_owned());
        let needle = crate::thread::find::Needle::new("index.ts · L42").unwrap();
        assert_eq!(needle.find_all(&rendered).len(), 1, "the raw <code> path is a chip find sees: {rendered}");
        assert!(rendered.contains("inline-example.ts · L42"), "inline code too: {rendered}");
        assert!(!rendered.contains("./src/index.ts"), "the hidden path isn't searched: {rendered}");
        assert!(!rendered.contains("main.rs · L3"), "code in a link's label stays text: {rendered}");
    }

    #[test]
    fn raised_text_keeps_its_baseline_inside_its_box() {
        // The text view drops an inline element whose baseline is below
        // its box and shows the bare text: "claim1" instead of "claim¹".
        for font in [12., 15., 20.] {
            let r = Raised::at(font);
            assert_eq!(r.height, r.line + r.raise);
            assert!(r.raise > 0. && r.size < font, "smaller and lifted: {r:?}");
        }
    }

    #[test]
    fn a_failure_reads_as_sentences() {
        assert_eq!(failure_text("Couldn’t draw the formula", "unknown command \\foo"), "Couldn’t draw the formula. Unknown command \\foo.");
        assert_eq!(failure_text("Couldn’t draw the diagram", "The diagram is empty."), "Couldn’t draw the diagram. The diagram is empty.");
        assert_eq!(failure_text("Couldn’t draw the diagram", "  "), "Couldn’t draw the diagram.");
    }

    #[test]
    fn a_picture_alone_on_its_line_is_a_block() {
        use gpui_kit::component::text::markdown_ast as mdast;
        let text = |v: &str| mdast::Node::Text(mdast::Text { value: v.into(), position: None });
        let image = || mdast::Node::Image(mdast::Image { url: "clips/demo.mp4".into(), alt: "A screen capture".into(), title: None, position: None });
        let alone = lone_picture(&[image(), text("\n")]).expect("a lone picture");
        assert_eq!((alone.url.as_str(), alone.alt.as_str()), ("clips/demo.mp4", "A screen capture"));
        assert!(lone_picture(&[text("See "), image()]).is_none(), "a picture in a sentence stays on its line");
        assert!(lone_picture(&[image(), image()]).is_none());
    }

    #[test]
    fn dollars_open_math_only_where_pandoc_reads_math() {
        assert!(pandoc_math("$x^2$", " here"));
        assert!(pandoc_math("$$x$$", ""));
        assert!(!pandoc_math("$5 and $", "10"), "prices stay money");
        assert!(!pandoc_math("$ x$", " b"));
        assert!(!pandoc_math("$x$", "5"));
    }
}
