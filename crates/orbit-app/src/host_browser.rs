//! A page of a remote host's own browser, in a window of Orbit's.
//!
//! On a remote host, `localhost` in the preview is this computer's, not the
//! host's, where the agent's dev server runs. The preview's tab strip then
//! offers "Open on <host>": the host runs the page in its headless Chrome
//! (`HostCommand::Browser`) and this window shows its screencast, asking
//! for the next frame as soon as one is drawn, and sends the mouse, wheel
//! and keyboard back. The page follows the window's size and scale.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::{
    Command, HostBrowserCommand, HostBrowserFrame, HostBrowserInput, HostBrowserReply, HostCommand, HostReply, MouseKind,
    PointerButton, Reply,
};

use crate::app_state::AppState;

/// The page's size before the window has laid it out, in CSS pixels.
const FIRST_SIZE: (u32, u32) = (1024, 720);
/// How long to wait before asking again after a failed frame.
const RETRY: Duration = Duration::from_millis(500);

pub struct HostBrowserView {
    app: Entity<AppState>,
    host: SharedString,
    page: Option<u64>,
    frame: Option<(Arc<Image>, HostBrowserFrame)>,
    error: Option<SharedString>,
    address: Entity<InputState>,
    focus: FocusHandle,
    /// Where the page is drawn, as last laid out.
    bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    /// The size and scale last sent to the host.
    sent_size: (u32, u32, u16),
    _stream: Task<()>,
    _address: Subscription,
}

impl HostBrowserView {
    fn new(app: Entity<AppState>, url: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let host = SharedString::from(app.read(cx).active_entry().label());
        let address = cx.new(|cx| InputState::new(window, cx).placeholder("Address on the host").default_value(url.clone()));
        let subscription = cx.subscribe_in(&address, window, |this, input, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let search = orbit_browser::page_defaults(cx).search;
                let url = orbit_browser::resolve_address(input.read(cx).value().trim(), &search).ok();
                if let (Some(page), Some(url)) = (this.page, url) {
                    this.command(HostBrowserCommand::Navigate { page, url: url.to_string() }, cx);
                }
            }
        });
        let scale_percent = (window.scale_factor() * 100.).round() as u16;
        let sent_size = (FIRST_SIZE.0, FIRST_SIZE.1, scale_percent);
        let stream = cx.spawn(async move |this, cx| {
            let open = HostBrowserCommand::Open { url, width: FIRST_SIZE.0, height: FIRST_SIZE.1, scale_percent };
            let Ok(call) = this.update(cx, |this, cx| this.call(open, cx)) else { return };
            let page = match call.await {
                Ok(Reply::Host(HostReply::Browser(HostBrowserReply::Opened { page }))) => page,
                Ok(_) => return,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(error.into());
                        cx.notify();
                    });
                    return;
                }
            };
            if this.update(cx, |this, _| this.page = Some(page)).is_err() {
                // The window closed while the page opened.
                return;
            }
            let mut seq = 0;
            loop {
                let Ok(call) = this.update(cx, |this, cx| this.call(HostBrowserCommand::Frame { page, after: seq }, cx)) else {
                    return;
                };
                match call.await {
                    Ok(Reply::Host(HostReply::Browser(HostBrowserReply::Frame(Some(frame))))) => {
                        seq = frame.seq;
                        let image = Arc::new(Image::from_bytes(ImageFormat::Jpeg, frame.jpeg.clone()));
                        let alive = this.update(cx, |this, cx| {
                            this.error = None;
                            this.frame = Some((image, *frame));
                            cx.notify();
                        });
                        if alive.is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let _ = this.update(cx, |this, cx| {
                            this.error = Some(error.into());
                            cx.notify();
                        });
                        cx.background_executor().timer(RETRY).await;
                    }
                }
            }
        });
        // The page goes with the window (the host also closes pages nobody
        // has looked at for a minute).
        cx.on_release(|this: &mut Self, cx: &mut App| {
            if let Some(page) = this.page {
                let close = Command::Host(HostCommand::Browser(HostBrowserCommand::Close { page }));
                this.app.update(cx, |app, cx| app.call(close, cx)).detach();
            }
        })
        .detach();
        Self {
            app,
            host,
            page: None,
            frame: None,
            error: None,
            address,
            focus: cx.focus_handle(),
            bounds: Default::default(),
            sent_size,
            _stream: stream,
            _address: subscription,
        }
    }

    fn call(&self, command: HostBrowserCommand, cx: &mut Context<Self>) -> Task<Result<Reply, String>> {
        self.app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Browser(command)), cx))
    }

    /// Sends a command whose reply only matters when it fails.
    fn command(&self, command: HostBrowserCommand, cx: &mut Context<Self>) {
        let call = self.call(command, cx);
        cx.spawn(async move |this, cx| {
            if let Err(error) = call.await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(error.into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn input(&self, input: HostBrowserInput, cx: &mut Context<Self>) {
        if let Some(page) = self.page {
            self.command(HostBrowserCommand::Input { page, input }, cx);
        }
    }

    /// A window position as the page's CSS pixels.
    fn page_point(&self, position: Point<Pixels>, window: &Window) -> Option<(i32, i32)> {
        let bounds = self.bounds.get()?;
        let (_, frame) = self.frame.as_ref()?;
        let point = (f32::from(position.x - bounds.origin.x), f32::from(position.y - bounds.origin.y));
        let area = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let (x, y) = crate::devices::fit_point(point, area, (frame.width, frame.height))?;
        let scale = f32::from(self.sent_size.2) / 100.;
        let _ = window;
        Some(((x as f32 / scale) as i32, (y as f32 / scale) as i32))
    }

    fn mouse(&self, kind: MouseKind, position: Point<Pixels>, button: PointerButton, clicks: usize, modifiers: &Modifiers, window: &Window, cx: &mut Context<Self>) {
        let Some((x, y)) = self.page_point(position, window) else { return };
        let modifiers = modifier_bits(modifiers);
        self.input(HostBrowserInput::Mouse { kind, x, y, button, clicks: clicks.min(3) as u8, modifiers }, cx);
    }

    /// Asks the host to lay the page out for the area it is drawn in.
    fn follow_size(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some(page), Some(bounds)) = (self.page, self.bounds.get()) else { return };
        let scale_percent = (window.scale_factor() * 100.).round() as u16;
        let size = (f32::from(bounds.size.width) as u32, f32::from(bounds.size.height) as u32, scale_percent);
        if size.0 < 64 || size.1 < 64 || size == self.sent_size {
            return;
        }
        self.sent_size = size;
        self.command(HostBrowserCommand::Resize { page, width: size.0, height: size.1, scale_percent }, cx);
    }
}

/// The DevTools modifier bits: Alt 1, Ctrl 2, Meta 4, Shift 8.
fn modifier_bits(modifiers: &Modifiers) -> u8 {
    (modifiers.alt as u8) | (modifiers.control as u8) << 1 | (modifiers.platform as u8) << 2 | (modifiers.shift as u8) << 3
}

fn button(button: MouseButton) -> PointerButton {
    match button {
        MouseButton::Left => PointerButton::Left,
        MouseButton::Middle => PointerButton::Middle,
        MouseButton::Right => PointerButton::Right,
        MouseButton::Navigate(_) => PointerButton::None,
    }
}

/// A wheel turn as the page scrolls it: GPUI's deltas move the content,
/// the page's scroll it the other way.
pub fn wheel_delta(delta: ScrollDelta) -> (i32, i32) {
    const LINE: f32 = 40.;
    let (x, y) = match delta {
        ScrollDelta::Pixels(delta) => (f32::from(delta.x), f32::from(delta.y)),
        ScrollDelta::Lines(delta) => (delta.x * LINE, delta.y * LINE),
    };
    (-x.round() as i32, -y.round() as i32)
}

impl Render for HostBrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_size(window, cx);
        let theme = cx.theme();
        let state = self.frame.as_ref().map(|(_, f)| (f.can_go_back, f.can_go_forward, f.loading));
        let (back, forward, loading) = state.unwrap_or_default();
        let page = self.page;
        let toolbar = h_flex()
            .gap_1()
            .p_1()
            .border_b_1()
            .border_color(theme.border)
            .child(Button::new("host-back").ghost().small().icon(IconName::ArrowLeft).disabled(!back || page.is_none()).on_click(
                cx.listener(|this, _, _, cx| {
                    if let Some(page) = this.page {
                        this.command(HostBrowserCommand::Back { page }, cx);
                    }
                }),
            ))
            .child(
                Button::new("host-forward").ghost().small().icon(IconName::ArrowRight).disabled(!forward || page.is_none()).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(page) = this.page {
                            this.command(HostBrowserCommand::Forward { page }, cx);
                        }
                    }),
                ),
            )
            .child(Button::new("host-reload").ghost().small().icon(IconName::RotateCw).loading(loading).disabled(page.is_none()).on_click(
                cx.listener(|this, _, _, cx| {
                    if let Some(page) = this.page {
                        this.command(HostBrowserCommand::Reload { page }, cx);
                    }
                }),
            ))
            .child(div().flex_1().child(Input::new(&self.address).small()))
            .child(div().text_xs().text_color(theme.muted_foreground).px_1().child(format!("on {}", self.host)));
        let screen: AnyElement = match &self.frame {
            Some((image, _)) => img(ImageSource::Image(image.clone())).size_full().object_fit(ObjectFit::Contain).into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(match &self.error {
                    Some(error) => error.to_string(),
                    None => format!("Opening the page on {}…", self.host),
                })
                .into_any_element(),
        };
        let bounds = self.bounds.clone();
        let area = div()
            .id("host-page")
            .relative()
            .flex_1()
            .min_h_0()
            .track_focus(&self.focus)
            .child(canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
            .child(screen)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.mouse(MouseKind::Press, e.position, button(e.button), e.click_count, &e.modifiers, window, cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, e: &MouseDownEvent, window, cx| {
                this.mouse(MouseKind::Press, e.position, button(e.button), e.click_count, &e.modifiers, window, cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, e: &MouseUpEvent, window, cx| {
                this.mouse(MouseKind::Release, e.position, button(e.button), e.click_count, &e.modifiers, window, cx);
            }))
            .on_mouse_up(MouseButton::Right, cx.listener(|this, e: &MouseUpEvent, window, cx| {
                this.mouse(MouseKind::Release, e.position, button(e.button), e.click_count, &e.modifiers, window, cx);
            }))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                let pressed = e.pressed_button.map(button).unwrap_or(PointerButton::None);
                this.mouse(MouseKind::Move, e.position, pressed, 0, &e.modifiers, window, cx);
            }))
            .on_scroll(cx.listener(|this, e: &ScrollEvent, window, cx| {
                let Some((x, y)) = this.page_point(e.position, window) else { return };
                let (dx, dy) = wheel_delta(e.delta);
                this.input(HostBrowserInput::Wheel { x, y, dx, dy, modifiers: modifier_bits(&e.modifiers) }, cx);
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if let Some(key) = orbit_browser::page_key(&e.keystroke) {
                    this.input(
                        HostBrowserInput::Key {
                            down: true,
                            key: key.key,
                            code: key.code,
                            key_code: key.key_code,
                            text: key.text,
                            modifiers: key.modifiers,
                        },
                        cx,
                    );
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(|this, e: &KeyUpEvent, _, cx| {
                if let Some(key) = orbit_browser::page_key(&e.keystroke) {
                    this.input(
                        HostBrowserInput::Key {
                            down: false,
                            key: key.key,
                            code: key.code,
                            key_code: key.key_code,
                            text: String::new(),
                            modifiers: key.modifiers,
                        },
                        cx,
                    );
                }
            }));
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(toolbar)
            .when_some(self.error.clone().filter(|_| self.frame.is_some()), |column, error| {
                column.child(div().px_2().py_0p5().text_xs().text_color(theme.danger).child(error))
            })
            .child(area)
    }
}

/// Opens `url` (or a blank page) in the browser of the host `app` shows,
/// in a window of its own.
pub fn open(app: Entity<AppState>, url: Option<String>, cx: &mut App) {
    let title = format!("Browser on {}", app.read(cx).active_entry().label());
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1040.), px(800.)), cx))),
        titlebar: Some(TitlebarOptions { title: Some(title.into()), ..Default::default() }),
        ..Default::default()
    };
    let url = url.unwrap_or_else(|| "about:blank".to_owned());
    let _ = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| HostBrowserView::new(app, url, window, cx)));
}

#[cfg(test)]
mod tests {
    use super::{PointerButton, button, modifier_bits, wheel_delta};
    use gpui_kit::{Modifiers, MouseButton, ScrollDelta, point, px};

    #[test]
    fn wheel_turns_scroll_the_page_the_other_way() {
        assert_eq!(wheel_delta(ScrollDelta::Pixels(point(px(0.), px(30.)))), (0, -30));
        assert_eq!(wheel_delta(ScrollDelta::Lines(point(1., -2.))), (-40, 80));
        let shift = Modifiers { shift: true, control: true, ..Default::default() };
        assert_eq!(modifier_bits(&shift), 10);
        assert_eq!(button(MouseButton::Right), PointerButton::Right);
    }
}
