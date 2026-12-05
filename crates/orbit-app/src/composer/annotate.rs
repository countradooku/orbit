//! Annotate an attached picture before sending: draw, erase, arrows and
//! text over it (keys D, E, A, T), then Save replaces the attachment with
//! the marked-up picture. The marks are kept in the picture's own pixels;
//! Save draws them into a PNG off the UI thread (an SVG of the picture and
//! the marks, rendered with resvg), so what the agent gets is what was
//! drawn.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use super::Composer;
use crate::assets::Lucide;

/// The largest the picture shows in the editor.
const MAX_SHOWN: Size<f32> = Size { width: 760., height: 480. };
/// How close (in shown pixels) the eraser has to come to a mark.
const ERASE_REACH: f32 = 10.;

/// What a drag does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Draw,
    Erase,
    Arrow,
    Text,
}

impl Tool {
    const ALL: [Tool; 4] = [Tool::Draw, Tool::Erase, Tool::Arrow, Tool::Text];

    fn key(self) -> &'static str {
        match self {
            Tool::Draw => "d",
            Tool::Erase => "e",
            Tool::Arrow => "a",
            Tool::Text => "t",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tool::Draw => "Draw",
            Tool::Erase => "Erase",
            Tool::Arrow => "Arrow",
            Tool::Text => "Text",
        }
    }

    fn icon(self) -> Lucide {
        match self {
            Tool::Draw => Lucide::Pencil,
            Tool::Erase => Lucide::Trash,
            Tool::Arrow => Lucide::ArrowRight,
            Tool::Text => Lucide::TextQuote,
        }
    }
}

/// One mark, in the picture's pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Stroke(Vec<(f32, f32)>),
    Arrow { from: (f32, f32), to: (f32, f32) },
    Text { at: (f32, f32), text: String },
}

impl Mark {
    /// Whether the mark passes within `reach` of `p`.
    fn near(&self, p: (f32, f32), reach: f32) -> bool {
        let close = |a: (f32, f32), b: (f32, f32)| segment_distance(p, a, b) <= reach;
        match self {
            Mark::Stroke(points) => match points.as_slice() {
                [one] => close(*one, *one),
                many => many.windows(2).any(|w| close(w[0], w[1])),
            },
            Mark::Arrow { from, to } => close(*from, *to),
            Mark::Text { at, text } => {
                let (w, h) = (text.chars().count() as f32 * reach * 1.2, reach * 2.5);
                p.0 >= at.0 - reach && p.0 <= at.0 + w && p.1 >= at.1 - h && p.1 <= at.1 + reach
            }
        }
    }
}

fn segment_distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx * dx + dy * dy;
    let t = if len == 0. { 0. } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len).clamp(0., 1.) };
    let (x, y) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - x).powi(2) + (p.1 - y).powi(2)).sqrt()
}

/// The two short lines of an arrow's head at `to`.
fn arrow_head(from: (f32, f32), to: (f32, f32), size: f32) -> [(f32, f32); 2] {
    let angle = (to.1 - from.1).atan2(to.0 - from.0);
    let spread = 0.5_f32;
    [
        (to.0 - size * (angle - spread).cos(), to.1 - size * (angle - spread).sin()),
        (to.0 - size * (angle + spread).cos(), to.1 - size * (angle + spread).sin()),
    ]
}

/// The line width and text size for a picture of this size.
fn stroke_width(width: u32, height: u32) -> f32 {
    (width.max(height) as f32 / 250.).clamp(2., 12.)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The picture with its marks, as an SVG the renderer draws. `color` is
/// `#rrggbb`.
pub fn svg(picture: &[u8], mime: &str, width: u32, height: u32, marks: &[Mark], color: &str) -> String {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(picture);
    let line = stroke_width(width, height);
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{width}\" \
         height=\"{height}\" viewBox=\"0 0 {width} {height}\"><image width=\"{width}\" height=\"{height}\" \
         xlink:href=\"data:{mime};base64,{data}\"/>"
    );
    let path = |points: &[(f32, f32)]| {
        let mut d = String::new();
        for (ix, (x, y)) in points.iter().enumerate() {
            d.push_str(&format!("{}{x:.1} {y:.1} ", if ix == 0 { "M" } else { "L" }));
        }
        format!(
            "<path d=\"{}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{line:.1}\" stroke-linecap=\"round\" \
             stroke-linejoin=\"round\"/>",
            d.trim_end()
        )
    };
    for mark in marks {
        match mark {
            Mark::Stroke(points) if points.len() == 1 => out.push_str(&path(&[points[0], points[0]])),
            Mark::Stroke(points) => out.push_str(&path(points)),
            Mark::Arrow { from, to } => {
                let [left, right] = arrow_head(*from, *to, line * 5.);
                out.push_str(&path(&[*from, *to]));
                out.push_str(&path(&[left, *to, right]));
            }
            Mark::Text { at, text } => out.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-weight=\"600\" font-size=\"{:.1}\" \
                 fill=\"{color}\">{}</text>",
                at.0,
                at.1,
                line * 8.,
                escape(text)
            )),
        }
    }
    out.push_str("</svg>");
    out
}

/// Draws the picture and its marks into a PNG. Off the UI thread: it loads
/// the system's fonts for the text.
pub fn render_png(picture: &[u8], mime: &str, width: u32, height: u32, marks: &[Mark], color: &str) -> Result<Vec<u8>, String> {
    use resvg::{tiny_skia, usvg};
    let svg = svg(picture, mime, width, height, marks, color);
    let mut options = usvg::Options::default();
    if marks.iter().any(|m| matches!(m, Mark::Text { .. })) {
        options.fontdb_mut().load_system_fonts();
    }
    let tree = usvg::Tree::from_str(&svg, &options).map_err(|e| format!("Couldn’t draw the picture: {e}"))?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or("The picture is too large to draw.")?;
    resvg::render(&tree, tiny_skia::Transform::default(), &mut pixmap.as_mut());
    pixmap.encode_png().map_err(|e| format!("Couldn’t save the picture: {e}"))
}

/// `#rrggbb` of a theme color.
fn hex(color: Hsla) -> String {
    let rgba = Rgba::from(color);
    format!("#{:02x}{:02x}{:02x}", (rgba.r * 255.) as u8, (rgba.g * 255.) as u8, (rgba.b * 255.) as u8)
}

/// The size a `width`×`height` picture shows at in the editor.
fn shown_size(width: u32, height: u32) -> Size<f32> {
    let scale = (MAX_SHOWN.width / width.max(1) as f32).min(MAX_SHOWN.height / height.max(1) as f32).min(1.);
    size(width as f32 * scale, height as f32 * scale)
}

/// The editor: the picture, the marks over it, and the tools.
pub struct Annotator {
    image: Arc<Image>,
    width: u32,
    height: u32,
    marks: Vec<Mark>,
    /// The mark being drawn.
    drawing: Option<Mark>,
    tool: Tool,
    /// Where the next text goes, picked with the Text tool.
    text_at: Option<(f32, f32)>,
    text: Entity<InputState>,
    /// Where the picture was drawn last frame, for pointer positions.
    shown: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
    _text_events: Subscription,
}

impl Annotator {
    fn new(image: Arc<Image>, width: u32, height: u32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| InputState::new(window, cx).placeholder("Text, then Enter"));
        let events = cx.subscribe_in(&text, window, |this: &mut Self, input, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let value = input.read(cx).value().trim().to_owned();
                if let (Some(at), false) = (this.text_at, value.is_empty()) {
                    this.marks.push(Mark::Text { at, text: value });
                    this.text_at = None;
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    this.focus.focus(window, cx);
                    cx.notify();
                }
            }
        });
        Self {
            image,
            width,
            height,
            marks: Vec::new(),
            drawing: None,
            tool: Tool::Draw,
            text_at: None,
            text,
            shown: Rc::new(Cell::new(Bounds::default())),
            focus: cx.focus_handle(),
            _text_events: events,
        }
    }

    /// A pointer position as the picture's pixels.
    fn to_picture(&self, position: Point<Pixels>) -> (f32, f32) {
        let bounds = self.shown.get();
        let (w, h) = (f32::from(bounds.size.width).max(1.), f32::from(bounds.size.height).max(1.));
        let x = (f32::from(position.x - bounds.origin.x) / w).clamp(0., 1.) * self.width as f32;
        let y = (f32::from(position.y - bounds.origin.y) / h).clamp(0., 1.) * self.height as f32;
        (x, y)
    }

    /// How many picture pixels one shown pixel is.
    fn picture_per_shown(&self) -> f32 {
        self.width as f32 / f32::from(self.shown.get().size.width).max(1.)
    }

    fn set_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        self.tool = tool;
        if tool != Tool::Text {
            self.text_at = None;
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn erase_at(&mut self, p: (f32, f32)) -> bool {
        let reach = ERASE_REACH * self.picture_per_shown();
        let before = self.marks.len();
        self.marks.retain(|m| !m.near(p, reach));
        before != self.marks.len()
    }

    fn down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let p = self.to_picture(event.position);
        match self.tool {
            Tool::Draw => self.drawing = Some(Mark::Stroke(vec![p])),
            Tool::Arrow => self.drawing = Some(Mark::Arrow { from: p, to: p }),
            Tool::Erase => {
                self.erase_at(p);
            }
            Tool::Text => {
                self.text_at = Some(p);
                self.text.update(cx, |input, cx| input.focus(window, cx));
            }
        }
        cx.notify();
    }

    fn moved(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let p = self.to_picture(event.position);
        match (&mut self.drawing, self.tool) {
            (Some(Mark::Stroke(points)), _) => points.push(p),
            (Some(Mark::Arrow { to, .. }), _) => *to = p,
            (None, Tool::Erase) => {
                if !self.erase_at(p) {
                    return;
                }
            }
            _ => return,
        }
        cx.notify();
    }

    fn up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(mark) = self.drawing.take() {
            let tiny = matches!(&mark, Mark::Arrow { from, to } if segment_distance(*from, *to, *to) < 2.);
            if !tiny {
                self.marks.push(mark);
            }
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
            if k.key == "z" && (k.modifiers.platform || k.modifiers.control) && self.marks.pop().is_some() {
                cx.notify();
            }
            return;
        }
        if let Some(tool) = Tool::ALL.into_iter().find(|t| t.key() == k.key) {
            self.set_tool(tool, window, cx);
            cx.stop_propagation();
        }
    }

    pub fn marks(&self) -> &[Mark] {
        &self.marks
    }
}

impl Render for Annotator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let shown = shown_size(self.width, self.height);
        let color = theme.danger;
        let marks: Vec<Mark> = self.marks.iter().cloned().chain(self.drawing.clone()).collect();
        let (shown_cell, picture) = (self.shown.clone(), (self.width as f32, self.height as f32));
        let line = stroke_width(self.width, self.height);
        let text_marks: Vec<(f32, f32, String)> = marks
            .iter()
            .filter_map(|m| match m {
                Mark::Text { at, text } => Some((at.0 / picture.0, at.1 / picture.1, text.clone())),
                _ => None,
            })
            .collect();
        let scale = shown.width / picture.0.max(1.);
        let tools = h_flex().gap_1().children(Tool::ALL.into_iter().map(|tool| {
            Button::new(SharedString::from(format!("annotate-{}", tool.key())))
                .small()
                .ghost()
                .icon(tool.icon())
                .label(tool.label())
                .selected(self.tool == tool)
                .tooltip(format!("{} ({})", tool.label(), tool.key().to_uppercase()))
                .on_click(cx.listener(move |this, _, window, cx| this.set_tool(tool, window, cx)))
        }));
        let undo = Button::new("annotate-undo")
            .small()
            .ghost()
            .icon(Lucide::Undo2)
            .named_tooltip("Undo the last mark")
            .disabled(self.marks.is_empty())
            .on_click(cx.listener(|this, _, _, cx| {
                this.marks.pop();
                cx.notify();
            }));
        v_flex()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .gap_3()
            .child(h_flex().gap_2().child(tools).child(div().flex_1()).child(undo))
            .child(
                h_flex().w_full().justify_center().child(
                    div()
                        .id("annotate-picture")
                        .relative()
                        .w(px(shown.width))
                        .h(px(shown.height))
                        .cursor_crosshair()
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
                        .on_mouse_move(cx.listener(Self::moved))
                        .on_mouse_up(MouseButton::Left, cx.listener(Self::up))
                        .child(img(self.image.clone()).size_full())
                        .child(
                            canvas(
                                move |bounds, _, _| shown_cell.set(bounds),
                                move |bounds, _, window, _| {
                                    let to_shown = |p: (f32, f32)| {
                                        point(bounds.origin.x + px(p.0 * scale), bounds.origin.y + px(p.1 * scale))
                                    };
                                    let width = px((line * scale).max(2.));
                                    let mut stroke = |points: &[(f32, f32)]| {
                                        let mut path = PathBuilder::stroke(width);
                                        path.move_to(to_shown(points[0]));
                                        for p in &points[1..] {
                                            path.line_to(to_shown(*p));
                                        }
                                        if let Ok(path) = path.build() {
                                            window.paint_path(path, color);
                                        }
                                    };
                                    for mark in &marks {
                                        match mark {
                                            Mark::Stroke(points) if points.len() > 1 => stroke(points),
                                            Mark::Stroke(_) => {}
                                            Mark::Arrow { from, to } => {
                                                let [left, right] = arrow_head(*from, *to, line * 5.);
                                                stroke(&[*from, *to]);
                                                stroke(&[left, *to, right]);
                                            }
                                            Mark::Text { .. } => {}
                                        }
                                    }
                                },
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                        .children(text_marks.into_iter().enumerate().map(|(ix, (x, y, text))| {
                            let size = line * 8. * scale;
                            div()
                                .id(("annotate-text", ix))
                                .absolute()
                                .left(px(x * shown.width))
                                .top(px(y * shown.height - size))
                                .text_size(px(size))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .whitespace_nowrap()
                                .child(text)
                        }))
                        .when_some(self.text_at, |el, at| {
                            el.child(
                                div()
                                    .absolute()
                                    .left(px(at.0 * scale - 4.))
                                    .top(px(at.1 * scale - 4.))
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(color),
                            )
                        }),
                ),
            )
            .when(self.tool == Tool::Text, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(div().text_sm().text_color(theme.muted_foreground).child(if self.text_at.is_some() {
                            "Type the text and press Enter."
                        } else {
                            "Click where the text goes."
                        }))
                        .child(div().flex_1().child(Input::new(&self.text).small())),
                )
            })
    }
}

use gpui_kit::prelude::FluentBuilder as _;
use crate::ui::NamedTooltip as _;

impl Composer {
    /// Opens the editor for the attached picture `hash`; Save replaces it
    /// with the marked-up one.
    pub(super) fn annotate(&mut self, hash: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(image) = self.thumbnails.get(&hash).cloned() else { return };
        let Some(attachment) = self.attachments.iter().find(|a| a.hash == hash).cloned() else { return };
        let Ok(decoded) = ::image::load_from_memory(image.bytes()) else {
            use gpui_kit::component::WindowExt as _;
            window.push_notification(crate::notify::error("Orbit can’t open this picture to mark it up."), cx);
            return;
        };
        let (width, height) = (decoded.width(), decoded.height());
        let mime = attachment.mime.clone();
        let editor = cx.new(|cx| Annotator::new(image.clone(), width, height, window, cx));
        let focus = editor.read(cx).focus.clone();
        focus.focus(window, cx);
        let composer = cx.weak_entity();
        let name = attachment.name.clone();
        crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
            let (editor, composer, hash, mime, name) = (editor.clone(), composer.clone(), hash.clone(), mime.clone(), name.clone());
            let color = hex(cx.theme().danger);
            let has_marks = !editor.read(cx).marks().is_empty();
            dialog
                .title(format!("Mark up “{name}”"))
                .w(px(MAX_SHOWN.width + 48.))
                .child(editor.clone())
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(DialogClose::new().child(Button::new("annotate-cancel").outline().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("annotate-save").primary().label("Save").disabled(!has_marks))),
                )
                .on_ok(move |_, _, cx| {
                    let marks = editor.read(cx).marks().to_vec();
                    if marks.is_empty() {
                        return true;
                    }
                    let picture = editor.read(cx).image.bytes().to_vec();
                    let (mime, hash, name, color) = (mime.clone(), hash.clone(), name.clone(), color.clone());
                    let _ = composer.update(cx, |composer, cx| composer.save_annotated(hash, name, picture, mime, width, height, marks, color, cx));
                    true
                })
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn save_annotated(
        &mut self,
        hash: String,
        name: String,
        picture: Vec<u8>,
        mime: String,
        width: u32,
        height: u32,
        marks: Vec<Mark>,
        color: String,
        cx: &mut Context<Self>,
    ) {
        let drawn = cx.background_spawn(async move { render_png(&picture, &mime, width, height, &marks, &color) });
        cx.spawn(async move |this, cx| {
            let result = drawn.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(png) => {
                    // The marked-up picture takes the original's place.
                    this.attachments.retain(|a| a.hash != hash);
                    this.thumbnails.remove(&hash);
                    let stem = name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s);
                    this.store_png(format!("{stem}-marked.png"), &png, cx);
                }
                Err(why) => {
                    this.attach_error = Some(why.into());
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Mark, arrow_head, render_png, svg};

    #[test]
    fn the_eraser_finds_strokes_arrows_and_text_near_it() {
        let stroke = Mark::Stroke(vec![(0., 0.), (100., 0.)]);
        assert!(stroke.near((50., 4.), 5.));
        assert!(!stroke.near((50., 20.), 5.));
        let arrow = Mark::Arrow { from: (0., 0.), to: (0., 100.) };
        assert!(arrow.near((3., 50.), 5.) && !arrow.near((30., 50.), 5.));
        let text = Mark::Text { at: (10., 50.), text: "Here".into() };
        assert!(text.near((15., 45.), 5.));
        assert!(!text.near((200., 200.), 5.));
    }

    #[test]
    fn the_svg_draws_each_mark_over_the_picture() {
        let marks = [
            Mark::Stroke(vec![(1., 2.), (3., 4.)]),
            Mark::Arrow { from: (0., 0.), to: (50., 0.) },
            Mark::Text { at: (5., 20.), text: "a < b".into() },
        ];
        let svg = svg(b"png", "image/png", 100, 80, &marks, "#ff0000");
        assert!(svg.contains("data:image/png;base64,cG5n"));
        assert!(svg.contains("M1.0 2.0 L3.0 4.0"));
        assert_eq!(svg.matches("<path").count(), 3, "a stroke, and an arrow's line and head");
        assert!(svg.contains(">a &lt; b</text>"), "text is escaped");
    }

    #[test]
    fn marks_are_drawn_into_a_png_of_the_same_size() {
        let mut picture = Vec::new();
        ::image::RgbaImage::from_pixel(40, 30, ::image::Rgba([255, 255, 255, 255]))
            .write_to(&mut std::io::Cursor::new(&mut picture), ::image::ImageFormat::Png)
            .unwrap();
        let marks = [Mark::Stroke(vec![(0., 15.), (40., 15.)])];
        let png = render_png(&picture, "image/png", 40, 30, &marks, "#ff0000").unwrap();
        let out = ::image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(out.dimensions(), (40, 30));
        let middle = out.get_pixel(20, 15);
        assert!(middle[0] > 200 && middle[1] < 80, "the stroke is drawn: {middle:?}");
        assert_eq!(out.get_pixel(20, 2)[1], 255, "the rest is the picture");
        assert_eq!(arrow_head((0., 0.), (10., 0.), 5.).len(), 2);
    }
}
