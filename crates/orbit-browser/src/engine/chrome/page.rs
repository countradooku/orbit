//! The page in the window: its frames as a texture, and GPUI's input turned
//! into DevTools input.
//!
//! * **Pixels.** Each decoded frame is uploaded to a GPUI Fast dynamic
//!   texture (updated in place, outside the sprite atlas), or, without one,
//!   drawn as an image. The frame is drawn at its CSS size from the page's
//!   top left corner, so a frame that lags a resize is never stretched.
//! * **Pointer.** Moves, presses (with their click counts), releases and the
//!   wheel go to the page in CSS pixels, with their modifiers and buttons.
//!   A press focuses the page; a drag keeps reaching it outside its bounds.
//! * **Keyboard.** Keys Orbit has no binding for in the page reach it as key
//!   events ([`super::keys`]); text from an input method arrives through the
//!   platform input handler as `Input.insertText` and composition updates.
//!   Copy, cut and paste use the system clipboard, not headless Chrome's own.

use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::{
    AnyElement, App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, Element, ElementId,
    ElementInputHandler, EntityInputHandler, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    InteractiveElement as _, IntoElement, KeyDownEvent, KeyUpEvent, LayoutId, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, NavigationDirection, ParentElement as _, Pixels, Point, RenderImage, ScrollDelta,
    ScrollEvent, Style, Styled as _, UTF16Selection, Window, div, fill, outline, point, px, relative, size,
};
use serde_json::json;

use super::frames::{Frame, FrameMetadata};
use super::{Shared, keys};
use crate::{CaptureMode, PAGE_CONTEXT, PageTab, PageTabBack};

/// CSS pixels a wheel line scrolls (a notch is three lines: 100 pixels).
const LINE_PIXELS: f32 = 100. / 3.;

/// The page, ready to be a child of the browser view.
pub(crate) fn render(shared: Rc<Shared>) -> AnyElement {
    let down = shared.clone();
    let up = shared.clone();
    let tab = shared.clone();
    let tab_back = shared.clone();
    div()
        .id("browser-page")
        .key_context(PAGE_CONTEXT)
        .track_focus(&shared.focus)
        .size_full()
        .on_key_down(move |event, window, cx| down.key_down(event, window, cx))
        .on_key_up(move |event, _, cx| up.key_up(event, cx))
        .on_action(move |_: &PageTab, _, _| tab.press_tab(false))
        .on_action(move |_: &PageTabBack, _, _| tab_back.press_tab(true))
        .child(PageElement { shared })
        .into_any_element()
}

/// What the page shows: its newest frame, on the GPU.
#[derive(Default)]
pub(crate) struct Texture {
    #[cfg(feature = "fast")]
    dynamic: Option<(gpui_kit::DynamicTexture, (u32, u32))>,
    image: Option<Arc<RenderImage>>,
    /// Images replaced since the last paint, to drop from the sprite atlas.
    stale: Vec<Arc<RenderImage>>,
    metadata: FrameMetadata,
}

impl Texture {
    /// Shows `frame`: in place when the size is unchanged.
    pub(crate) fn upload(&mut self, frame: Frame, window: &mut Window) {
        self.metadata = frame.metadata;
        #[cfg(feature = "fast")]
        {
            use gpui_kit::DevicePixels;
            let pixels = size(DevicePixels(frame.width as i32), DevicePixels(frame.height as i32));
            let stride = frame.width * 4;
            if let Some((texture, current)) = self.dynamic {
                if current == (frame.width, frame.height) {
                    let whole = Bounds { origin: point(DevicePixels(0), DevicePixels(0)), size: pixels };
                    // Refused while earlier uploads wait for the window to draw:
                    // this frame is skipped, the next one lands.
                    if let Err(err) = window.update_dynamic_texture(texture, whole, &frame.bgra, stride) {
                        log::trace!("preview frame skipped: {err:#}");
                    }
                    return;
                }
                window.remove_dynamic_texture(texture);
                self.dynamic = None;
            }
            if self.image.is_none() {
                match window.create_dynamic_texture(pixels, &frame.bgra, stride) {
                    Ok(texture) => {
                        log::debug!("preview: drawing {}×{} frames into a dynamic texture", frame.width, frame.height);
                        self.dynamic = Some((texture, (frame.width, frame.height)));
                        window.refresh();
                        return;
                    }
                    Err(err) => log::debug!("no dynamic texture for the preview, drawing images: {err:#}"),
                }
            }
        }
        let Some(buffer) = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra) else { return };
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        if let Some(old) = self.image.replace(image) {
            self.stale.push(old);
        }
        window.refresh();
    }

    /// Lets go of the GPU memory.
    pub(crate) fn release(&mut self) {
        #[cfg(feature = "fast")]
        if let Some((texture, _)) = self.dynamic.take() {
            texture.remove();
        }
        self.image = None;
    }

    fn has_frame(&self) -> bool {
        #[cfg(feature = "fast")]
        if self.dynamic.is_some() {
            return true;
        }
        self.image.is_some()
    }

    /// Paints the frame in `bounds` (the page's area), `factor` window
    /// pixels per CSS pixel.
    fn paint(&mut self, bounds: Bounds<Pixels>, factor: f32, window: &mut Window) {
        for image in self.stale.drain(..) {
            let _ = window.drop_image(image);
        }
        // The frame at its own CSS size, from the top left: never stretched.
        let css = size(px(self.metadata.css_width * factor), px(self.metadata.css_height * factor));
        let frame = if css.width > px(0.) && css.height > px(0.) { Bounds { origin: bounds.origin, size: css } } else { bounds };
        #[cfg(feature = "fast")]
        if let Some((texture, _)) = self.dynamic {
            if let Err(err) = window.paint_dynamic_texture(frame, texture) {
                log::debug!("painting the preview: {err:#}");
            }
            return;
        }
        if let Some(image) = &self.image {
            let _ = window.paint_image(frame, frame, Default::default(), image.clone(), 0, false);
        }
    }
}

/// How fast frames reach the screen, logged now and then.
#[derive(Default)]
pub(crate) struct FrameStats {
    frames: u32,
    /// Chrome's swap to Orbit's upload, summed, in milliseconds.
    latency: f64,
    worst: f64,
    decode: f64,
}

impl FrameStats {
    const EVERY: u32 = 120;

    pub(crate) fn record(&mut self, frame: &Frame, shown: Instant) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or_default();
        let latency = if frame.metadata.timestamp > 0. { (now - frame.metadata.timestamp) * 1000. } else { 0. };
        self.frames += 1;
        self.latency += latency;
        self.worst = self.worst.max(latency);
        self.decode += frame.decoded.duration_since(frame.received).as_secs_f64() * 1000.;
        let _ = shown;
        if self.frames == Self::EVERY {
            let n = f64::from(self.frames);
            log::debug!(
                "preview: {} frames ({}×{}), swap to upload {:.1} ms on average ({:.1} worst), decoding {:.1} ms",
                self.frames,
                frame.width,
                frame.height,
                self.latency / n,
                self.worst,
                self.decode / n
            );
            *self = Self::default();
        }
    }
}

impl Shared {
    fn mouse_button(&self, kind: &str, button: MouseButton, position: Point<Pixels>, modifiers: Modifiers, clicks: usize) {
        let pressed = buttons_after(kind, self.pressed.get(), button);
        self.pressed.set(pressed);
        if self.recorder.borrow().is_some() {
            self.note_pointer(Some(self.css_point(position)), pressed != 0);
        }
        if kind == "mousePressed"
            && let Some(target) = self.target.borrow().as_ref()
        {
            target.browser().pressed_in(target.id());
        }
        let (x, y) = self.css_point(position);
        self.notify(
            "Input.dispatchMouseEvent",
            json!({
                "type": kind,
                "x": x,
                "y": y,
                "button": button_name(button),
                "buttons": pressed,
                "clickCount": clicks.max(1),
                "modifiers": keys::modifier_bits(&modifiers),
            }),
        );
    }

    fn mouse_moved(&self, position: Point<Pixels>, modifiers: Modifiers) {
        let (x, y) = self.css_point(position);
        if self.recorder.borrow().is_some() {
            self.note_pointer(Some((x, y)), self.pressed.get() != 0);
        }
        self.notify(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseMoved",
                "x": x,
                "y": y,
                "button": "none",
                "buttons": self.pressed.get(),
                "modifiers": keys::modifier_bits(&modifiers),
            }),
        );
    }

    fn wheel(&self, event: &ScrollEvent) {
        let delta = match event.delta {
            ScrollDelta::Pixels(delta) => point(f32::from(delta.x), f32::from(delta.y)),
            ScrollDelta::Lines(delta) => point(delta.x * LINE_PIXELS, delta.y * LINE_PIXELS),
        };
        let (x, y) = self.css_point(event.position);
        // GPUI's deltas move the content; the page's scroll it the other way.
        self.notify(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel",
                "x": x,
                "y": y,
                "deltaX": -delta.x,
                "deltaY": -delta.y,
                "modifiers": keys::modifier_bits(&event.modifiers),
            }),
        );
    }

    /// A window position in the page's CSS pixels.
    fn css_point(&self, position: Point<Pixels>) -> (f32, f32) {
        let origin = self.bounds.get().origin;
        self.layout().to_css(f32::from(position.x - origin.x), f32::from(position.y - origin.y))
    }

    pub(crate) fn key_down(&self, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
        let keystroke = &event.keystroke;
        let mode = self.mode.get();
        if mode != CaptureMode::None {
            match keystroke.key.as_str() {
                "escape" => self.set_mode(CaptureMode::None),
                "enter" if mode == CaptureMode::Region => self.capture_region(None, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        let m = &keystroke.modifiers;
        let primary = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
        if primary && !m.alt {
            match (keystroke.key.as_str(), m.shift) {
                ("c", false) => self.copy(false, cx),
                ("x", false) => self.copy(true, cx),
                ("v", _) => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.notify("Input.insertText", json!({ "text": text }));
                    }
                }
                // Find on page and zoom are the preview's own (its key bindings).
                ("f", false) | ("=", _) | ("+", _) | ("-", false) | ("0", false) => return,
                _ => return self.forward_key(event, window, cx),
            }
            cx.stop_propagation();
            return;
        }
        self.forward_key(event, window, cx);
    }

    fn forward_key(&self, event: &KeyDownEvent, _: &mut Window, cx: &mut App) {
        let keystroke = &event.keystroke;
        // AltGr and dead keys: the character arrives through text input.
        if event.prefer_character_input && keystroke.key_char.is_some() {
            return;
        }
        // An input method is composing: keys are its own.
        if self.composing.borrow().is_some() {
            return;
        }
        if let Some(params) = keys::key_down(keystroke, event.is_held) {
            self.notify("Input.dispatchKeyEvent", params);
            self.keys_down.borrow_mut().insert(keystroke.key.clone(), keystroke.clone());
            // Handled: the platform must not type the character again.
            cx.stop_propagation();
        }
    }

    pub(crate) fn key_up(&self, event: &KeyUpEvent, cx: &mut App) {
        if self.keys_down.borrow_mut().remove(&event.keystroke.key).is_some()
            && let Some(params) = keys::key_up(&event.keystroke)
        {
            self.notify("Input.dispatchKeyEvent", params);
            cx.stop_propagation();
        }
    }

    /// Tab and Shift+Tab move through the page's fields, not Orbit's.
    fn press_tab(&self, back: bool) {
        let keystroke = gpui_kit::Keystroke::parse(if back { "shift-tab" } else { "tab" }).expect("a valid keystroke");
        if let Some(params) = keys::key_down(&keystroke, false) {
            self.notify("Input.dispatchKeyEvent", params);
        }
        if let Some(params) = keys::key_up(&keystroke) {
            self.notify("Input.dispatchKeyEvent", params);
        }
    }

    /// Puts the page's selection on the system clipboard (and deletes it for a cut).
    fn copy(&self, cut: bool, cx: &mut App) {
        const SELECTION: &str = "(() => {
            const a = document.activeElement;
            if (a && (a.tagName === 'TEXTAREA' || a.tagName === 'INPUT') && typeof a.selectionStart === 'number')
                return a.value.substring(a.selectionStart, a.selectionEnd);
            return String(getSelection());
        })()";
        let Some(session) = self.session_handle() else { return };
        cx.spawn(async move |cx| {
            let reply = session
                .call("Runtime.evaluate", json!({ "expression": SELECTION, "returnByValue": true }))
                .await;
            let Some(text) = reply.ok().and_then(|r| r["result"]["value"].as_str().map(str::to_owned)) else { return };
            if text.is_empty() {
                return;
            }
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            if cut {
                session.send("Runtime.evaluate", json!({ "expression": "document.execCommand('delete')" }));
            }
        })
        .detach();
    }
}

/// The part of the page a drag from `start` to `end` (window pixels)
/// selected, in CSS pixels from the page's top left; `None` for a click,
/// which takes the whole view. A drag past the page's edges stops at them.
fn drag_region(start: Point<Pixels>, end: Point<Pixels>, page: Bounds<Pixels>) -> Option<Bounds<f32>> {
    let (left, top) = (start.x.min(end.x).max(page.left()), start.y.min(end.y).max(page.top()));
    let (right, bottom) = (start.x.max(end.x).min(page.right()), start.y.max(end.y).min(page.bottom()));
    let (width, height) = (f32::from(right - left), f32::from(bottom - top));
    (width >= 4. && height >= 4.).then(|| Bounds {
        origin: point(f32::from(left - page.left()), f32::from(top - page.top())),
        size: size(width, height),
    })
}

/// The buttons down after a press or release of `button` (DevTools bits):
/// what `Input.dispatchMouseEvent` reports as `buttons`. A release no longer
/// counts the button released, as in a browser's own `MouseEvent.buttons`.
fn buttons_after(kind: &str, before: u8, button: MouseButton) -> u8 {
    let bit = button_bit(button);
    if kind == "mousePressed" { before | bit } else { before & !bit }
}

fn button_bit(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1,
        MouseButton::Right => 2,
        MouseButton::Middle => 4,
        MouseButton::Navigate(NavigationDirection::Back) => 8,
        MouseButton::Navigate(NavigationDirection::Forward) => 16,
    }
}

fn button_name(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
        MouseButton::Navigate(NavigationDirection::Back) => "back",
        MouseButton::Navigate(NavigationDirection::Forward) => "forward",
    }
}

/// The page's side of the platform's text input: what an input method
/// commits or composes goes to the page.
pub(crate) struct PageInput {
    shared: Weak<Shared>,
}

impl PageInput {
    pub(crate) fn new(shared: Weak<Shared>) -> Self {
        Self { shared }
    }
}

impl EntityInputHandler for PageInput {
    fn text_for_range(&mut self, _: std::ops::Range<usize>, _: &mut Option<std::ops::Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<std::ops::Range<usize>> {
        let shared = self.shared.upgrade()?;
        let composing = shared.composing.borrow();
        composing.as_ref().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        let Some(shared) = self.shared.upgrade() else { return };
        let composed = shared.composing.borrow_mut().take();
        if let Some(text) = composed.filter(|t| !t.is_empty()) {
            shared.notify("Input.insertText", json!({ "text": text }));
        }
    }

    fn replace_text_in_range(&mut self, _: Option<std::ops::Range<usize>>, text: &str, _: &mut Window, _: &mut Context<Self>) {
        let Some(shared) = self.shared.upgrade() else { return };
        shared.composing.borrow_mut().take();
        if !text.is_empty() {
            shared.notify("Input.insertText", json!({ "text": text }));
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        selected: Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        let Some(shared) = self.shared.upgrade() else { return };
        let length = text.encode_utf16().count();
        let selected = selected.unwrap_or(length..length);
        *shared.composing.borrow_mut() = (!text.is_empty()).then(|| text.to_owned());
        shared.notify(
            "Input.imeSetComposition",
            json!({ "text": text, "selectionStart": selected.start, "selectionEnd": selected.end }),
        );
    }

    fn bounds_for_range(&mut self, _: std::ops::Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        // The page's caret isn't known: the candidates open where the page was last clicked.
        let shared = self.shared.upgrade()?;
        Some(Bounds { origin: shared.last_press.get(), size: size(px(1.), px(18.)) })
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

/// Draws the page and routes the pointer to it.
struct PageElement {
    shared: Rc<Shared>,
}

impl Element for PageElement {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut App,
    ) -> Hitbox {
        self.shared.bounds.set(bounds);
        self.shared.window_scale.set(window.scale_factor());
        self.shared.sync_metrics();
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let shared = &self.shared;
        let theme_primary = gpui_kit::component::ActiveTheme::theme(cx).primary;
        let theme_muted = gpui_kit::component::ActiveTheme::theme(cx).muted;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut texture = shared.texture.borrow_mut();
            let page = shared.page_bounds();
            if page != bounds {
                // A device's screen inside the panel: the rest is backdrop.
                window.paint_quad(fill(bounds, theme_muted));
            }
            if !texture.has_frame() {
                // Before the first frame: the page's usual white, not a flash of the theme.
                window.paint_quad(fill(page, gpui_kit::white()));
            }
            window.with_content_mask(Some(ContentMask { bounds: page }), |window| {
                texture.paint(page, shared.layout().factor, window);
            });
            if let Some((start, end)) = shared.region.get() {
                let selection = Bounds::from_corners(
                    point(start.x.min(end.x), start.y.min(end.y)),
                    point(start.x.max(end.x), start.y.max(end.y)),
                );
                window.paint_quad(fill(selection, theme_primary.opacity(0.18)));
                window.paint_quad(outline(selection, theme_primary, gpui_kit::BorderStyle::Solid));
            }
        });

        if let Some(input) = shared.input.borrow().clone() {
            window.handle_input(&shared.focus, ElementInputHandler::new(bounds, input), cx);
        }
        // Switching to another app takes the keyboard too (GPUI repaints then).
        shared.sync_focus(shared.focus.is_focused(window) && window.is_window_active());
        let cursor = match shared.mode.get() {
            CaptureMode::None => shared.cursor.get(),
            CaptureMode::Element | CaptureMode::Region => CursorStyle::Crosshair,
        };
        window.set_cursor_style(cursor, hitbox);
        register_mouse(shared.clone(), hitbox.clone(), window);
    }
}

fn register_mouse(shared: Rc<Shared>, hitbox: Hitbox, window: &mut Window) {
    {
        let shared = shared.clone();
        let hitbox = hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            shared.focus.focus(window, cx);
            shared.last_press.set(event.position);
            if shared.mode.get() == CaptureMode::Region {
                shared.region.set(Some((event.position, event.position)));
                window.refresh();
            } else {
                shared.mouse_button("mousePressed", event.button, event.position, event.modifiers, event.click_count);
            }
        });
    }
    {
        let shared = shared.clone();
        let hitbox = hitbox.clone();
        let hovered = Cell::new(hitbox.is_hovered(window));
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if let Some((start, _)) = shared.region.get() {
                shared.region.set(Some((start, event.position)));
                window.refresh();
                return;
            }
            let over = hitbox.is_hovered(window);
            if over || shared.pressed.get() != 0 {
                shared.mouse_moved(event.position, event.modifiers);
            } else if hovered.get() {
                // Left the page: it drops its hover state.
                shared.mouse_moved(point(px(-1.), px(-1.)) + shared.bounds.get().origin, event.modifiers);
            }
            hovered.set(over);
        });
    }
    {
        let shared = shared.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if let Some((start, end)) = shared.region.take() {
                window.refresh();
                let factor = shared.layout().factor;
                let region = drag_region(start, end, shared.page_bounds()).map(|r| Bounds {
                    origin: point(r.origin.x / factor, r.origin.y / factor),
                    size: size(r.size.width / factor, r.size.height / factor),
                });
                shared.capture_region(region, cx);
                return;
            }
            if shared.pressed.get() & button_bit(event.button) != 0 {
                shared.mouse_button("mouseReleased", event.button, event.position, event.modifiers, event.click_count);
            }
        });
    }
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
            return;
        }
        if shared.mode.get() != CaptureMode::Region {
            shared.wheel(event);
        }
        cx.stop_propagation();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_reports_the_buttons_still_down() {
        let pressed = buttons_after("mousePressed", 0, MouseButton::Left);
        assert_eq!(pressed, 1);
        let both = buttons_after("mousePressed", pressed, MouseButton::Right);
        assert_eq!(both, 3);
        assert_eq!(buttons_after("mouseReleased", both, MouseButton::Left), 2, "the right button is still down");
        assert_eq!(buttons_after("mouseReleased", 2, MouseButton::Right), 0);
        assert_eq!(buttons_after("mouseReleased", 0, MouseButton::Middle), 0);
    }

    #[test]
    fn a_drag_selects_inside_the_page_and_a_click_takes_the_view() {
        let page = Bounds { origin: point(px(100.), px(50.)), size: size(px(400.), px(300.)) };
        let region = |a: (f32, f32), b: (f32, f32)| drag_region(point(px(a.0), px(a.1)), point(px(b.0), px(b.1)), page);
        let bounds = |x, y, w, h| Some(Bounds { origin: point(x, y), size: size(w, h) });
        assert_eq!(region((110., 60.), (160., 90.)), bounds(10., 10., 50., 30.));
        // Dragged up and left: the same box.
        assert_eq!(region((160., 90.), (110., 60.)), bounds(10., 10., 50., 30.));
        // Past the page's left and bottom edges: cut at them.
        assert_eq!(region((150., 300.), (20., 500.)), bounds(0., 250., 50., 50.));
        assert_eq!(region((110., 60.), (112., 61.)), None, "a click");
    }
}
