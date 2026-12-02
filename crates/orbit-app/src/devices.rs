//! Devices: the iOS Simulators and Android Emulators (or phones) running on
//! the host the window shows, streamed into a window of Orbit's while an
//! agent builds for them. Everything goes through the host
//! (`HostCommand::Devices`), so a remote host's simulators show the same
//! way as this computer's: the list every few seconds, the screen a few
//! times a second (the next one asked for once the last arrived), and input
//! back. A click is a tap on Android, and on a simulator when the host has
//! `idb`; Android also has Home, Back and typed text; both open links.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::{Command, DeviceCommand, DeviceInfo, DeviceInput, DeviceKind, DeviceReply, HostCommand, HostReply, Reply};

use crate::app_state::AppState;

/// How often the screen is asked for (at most; a slow link asks less often).
const FRAME_EVERY: Duration = Duration::from_millis(330);
/// How many frames go by between reading the device list again.
const LIST_EVERY: u32 = 15;

/// The Devices window's view.
pub struct DevicesView {
    app: Entity<AppState>,
    /// The host's name when it isn't this computer.
    host: Option<SharedString>,
    devices: Vec<DeviceInfo>,
    selected: Option<DeviceInfo>,
    frame: Option<(Arc<Image>, (u32, u32))>,
    /// Why the last input or screen failed.
    error: Option<SharedString>,
    field: Entity<InputState>,
    /// Where the screen is drawn, as last laid out.
    screen_bounds_cell: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    _stream: Task<()>,
}

impl DevicesView {
    fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Text to type, or a link to open"));
        let entry = app.read(cx).active_entry();
        let host = (!entry.is_local()).then(|| SharedString::from(entry.label()));
        let stream = cx.spawn(async move |this, cx| {
            let mut ticks = 0u32;
            loop {
                if ticks.is_multiple_of(LIST_EVERY) {
                    let Ok(call) = this.update(cx, |this, cx| this.call(DeviceCommand::List, cx)) else { break };
                    let devices = match call.await {
                        Ok(Reply::Host(HostReply::Devices(DeviceReply::List(devices)))) => devices,
                        _ => Vec::new(),
                    };
                    if this.update(cx, |this, cx| this.set_devices(devices, cx)).is_err() {
                        break;
                    }
                }
                ticks += 1;
                let Ok(selected) = this.update(cx, |this, _| this.selected.clone()) else { break };
                if let Some(device) = selected {
                    let Ok(call) = this.update(cx, |this, cx| this.call(DeviceCommand::Screen { device: device.id.clone() }, cx))
                    else {
                        break;
                    };
                    let frame = match call.await {
                        Ok(Reply::Host(HostReply::Devices(DeviceReply::Screen { png, width, height }))) => {
                            Some((Arc::new(Image::from_bytes(ImageFormat::Png, png)), (width, height)))
                        }
                        _ => None,
                    };
                    let shown = this.update(cx, |this, cx| {
                        // The device may have changed while the screen was read.
                        if this.selected.as_ref().is_some_and(|s| s.id == device.id) {
                            this.frame = frame;
                            cx.notify();
                        }
                    });
                    if shown.is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(FRAME_EVERY).await;
            }
        });
        Self {
            app,
            host,
            devices: Vec::new(),
            selected: None,
            frame: None,
            error: None,
            field,
            screen_bounds_cell: Default::default(),
            _stream: stream,
        }
    }

    fn call(&self, command: DeviceCommand, cx: &mut Context<Self>) -> Task<Result<Reply, String>> {
        self.app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Devices(command)), cx))
    }

    fn set_devices(&mut self, devices: Vec<DeviceInfo>, cx: &mut Context<Self>) {
        if self.selected.as_ref().is_none_or(|s| !devices.iter().any(|d| d.id == s.id)) {
            self.selected = devices.first().cloned();
            self.frame = None;
        }
        self.devices = devices;
        cx.notify();
    }

    fn send(&mut self, input: DeviceInput, cx: &mut Context<Self>) {
        let Some(device) = self.selected.clone() else { return };
        let call = self.call(DeviceCommand::Input { device: device.id, input }, cx);
        cx.spawn(async move |this, cx| {
            let error = call.await.err().map(SharedString::from);
            let _ = this.update(cx, |this, cx| {
                this.error = error;
                cx.notify();
            });
        })
        .detach();
    }
}

/// Where a click at `point` (relative to the area) lands on a screen of
/// `size` pixels drawn fit into an area of `area` (centred, aspect kept),
/// in the screen's pixels; `None` outside the screen.
pub fn fit_point(point: (f32, f32), area: (f32, f32), size: (u32, u32)) -> Option<(u32, u32)> {
    let (w, h) = (size.0 as f32, size.1 as f32);
    if w <= 0. || h <= 0. {
        return None;
    }
    let scale = (area.0 / w).min(area.1 / h);
    let (ox, oy) = ((area.0 - w * scale) / 2., (area.1 - h * scale) / 2.);
    let (x, y) = ((point.0 - ox) / scale, (point.1 - oy) / scale);
    (x >= 0. && y >= 0. && x < w && y < h).then_some((x as u32, y as u32))
}

impl Render for DevicesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let selected = self.selected.clone();
        let android = selected.as_ref().is_some_and(|d| d.kind == DeviceKind::Android);
        let taps = selected.as_ref().is_some_and(|d| d.taps);
        let list = v_flex().w(px(200.)).flex_none().gap_0p5().p_2().border_r_1().border_color(theme.border).children(
            self.devices.iter().map(|device| {
                let chosen = device.clone();
                let is_selected = selected.as_ref().is_some_and(|s| s.id == device.id);
                h_flex()
                    .id(SharedString::from(format!("device-{}", device.id)))
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .text_sm()
                    .cursor_pointer()
                    .when(is_selected, |row| row.bg(theme.secondary))
                    .hover(|row| row.bg(theme.list_hover))
                    .child(device.name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(chosen.clone());
                        this.frame = None;
                        this.error = None;
                        cx.notify();
                    }))
            }),
        );
        let screen: AnyElement = match &self.frame {
            Some((image, size)) => {
                let size = *size;
                div()
                    .id("device-screen")
                    .size_full()
                    .child(img(ImageSource::Image(image.clone())).size_full().object_fit(ObjectFit::Contain))
                    .when(taps, |screen| {
                        screen.cursor_pointer().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                let Some(bounds) = this.screen_bounds_cell.get() else { return };
                                let point = (
                                    f32::from(event.position.x - bounds.origin.x),
                                    f32::from(event.position.y - bounds.origin.y),
                                );
                                let area = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                                if let Some((x, y)) = fit_point(point, area, size) {
                                    this.send(DeviceInput::Tap { x, y }, cx);
                                }
                            }),
                        )
                    })
                    .into_any_element()
            }
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(match (&self.host, self.devices.is_empty()) {
                    (None, true) => "No simulator or emulator is running. Boot one in Xcode or Android Studio.".into(),
                    (Some(host), true) => format!("No simulator or emulator is running on {host}."),
                    (_, false) => "Reading the screen…".into(),
                })
                .into_any_element(),
        };
        let bounds_cell = self.screen_bounds_cell.clone();
        let controls = h_flex()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .child(div().flex_1().child(Input::new(&self.field).small()))
            .child(Button::new("device-type").small().label("Type").disabled(!taps).on_click(cx.listener(|this, _, _, cx| {
                let text = this.field.read(cx).value().to_string();
                this.send(DeviceInput::Text(text), cx);
            })))
            .child(Button::new("device-open").small().label("Open link").on_click(cx.listener(|this, _, _, cx| {
                let url = this.field.read(cx).value().trim().to_string();
                this.send(DeviceInput::OpenUrl(url), cx);
            })))
            .child(
                Button::new("device-home")
                    .ghost()
                    .small()
                    .label("Home")
                    .disabled(!taps)
                    .on_click(cx.listener(|this, _, _, cx| this.send(DeviceInput::Home, cx))),
            )
            .child(
                Button::new("device-back")
                    .ghost()
                    .small()
                    .label("Back")
                    .disabled(!android)
                    .on_click(cx.listener(|this, _, _, cx| this.send(DeviceInput::Back, cx))),
            );
        let note = match (&self.error, &selected) {
            (Some(error), _) => Some(error.clone()),
            (None, Some(device)) if !device.taps => {
                Some("This simulator takes links only: install idb on its computer for taps and typing.".into())
            }
            _ => None,
        };
        h_flex().size_full().bg(theme.background).text_color(theme.foreground).child(list).child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .p_2()
                        .child(canvas(move |b, _, _| bounds_cell.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
                        .child(screen),
                )
                .when_some(note, |column, note| {
                    column.child(div().px_2().pt_1().text_xs().text_color(theme.muted_foreground).child(note))
                })
                .child(controls),
        )
    }
}

/// Opens the Devices window for the host `app` shows.
pub fn open(app: Entity<AppState>, cx: &mut App) {
    let entry = app.read(cx).active_entry();
    let title = if entry.is_local() { "Devices".to_owned() } else { format!("Devices on {}", entry.label()) };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(760.), px(820.)), cx))),
        titlebar: Some(TitlebarOptions { title: Some(title.into()), ..Default::default() }),
        ..Default::default()
    };
    let _ = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| DevicesView::new(app, window, cx)));
}

#[cfg(test)]
mod tests {
    use super::fit_point;

    #[test]
    fn clicks_map_to_the_screen_drawn_fit_into_its_area() {
        // A 1000×2000 screen in a 500×500 area: drawn 250×500, centred.
        assert_eq!(fit_point((124.9, 0.), (500., 500.), (1000, 2000)), None, "left of the screen");
        assert_eq!(fit_point((125., 0.), (500., 500.), (1000, 2000)), Some((0, 0)));
        assert_eq!(fit_point((125.25, 0.), (500., 500.), (1000, 2000)), Some((1, 0)));
        assert_eq!(fit_point((250., 250.), (500., 500.), (1000, 2000)), Some((500, 1000)));
        assert_eq!(fit_point((380., 499.), (500., 500.), (1000, 2000)), None, "right of the screen");
        assert_eq!(fit_point((1., 1.), (500., 500.), (0, 0)), None);
    }
}
