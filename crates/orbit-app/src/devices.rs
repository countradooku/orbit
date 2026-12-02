//! Devices: the iOS Simulators and Android Emulators (or phones) running on
//! this computer, streamed into a window of Orbit's while an agent builds
//! for them. The screen is read a few times a second (`simctl io
//! screenshot`, `adb exec-out screencap`); on Android a click is a tap and
//! there are Home, Back and typed text; both open links.

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// How often the screen is read.
const FRAME_EVERY: Duration = Duration::from_millis(330);

/// A device that can be streamed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub kind: Kind,
    /// The simulator's UDID or the Android serial.
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    IosSimulator,
    Android,
}

/// The booted simulators in `xcrun simctl list devices booted -j`.
pub fn parse_simulators(json: &str) -> Vec<Device> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let Some(runtimes) = value["devices"].as_object() else { return Vec::new() };
    runtimes
        .values()
        .flat_map(|list| list.as_array().into_iter().flatten())
        .filter(|d| d["state"] == "Booted")
        .filter_map(|d| Some(Device { kind: Kind::IosSimulator, id: d["udid"].as_str()?.to_owned(), name: d["name"].as_str()?.to_owned() }))
        .collect()
}

/// The ready devices in `adb devices -l`.
pub fn parse_adb(text: &str) -> Vec<Device> {
    text.lines()
        .skip_while(|l| !l.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let (serial, state) = (words.next()?, words.next()?);
            if state != "device" {
                return None;
            }
            let model = words.find_map(|w| w.strip_prefix("model:")).unwrap_or(serial).replace('_', " ");
            Some(Device { kind: Kind::Android, id: serial.to_owned(), name: model })
        })
        .collect()
}

fn adb() -> String {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(home) = std::env::var_os(var) {
            let path = std::path::Path::new(&home).join("platform-tools").join(if cfg!(windows) { "adb.exe" } else { "adb" });
            if path.exists() {
                return path.to_string_lossy().into_owned();
            }
        }
    }
    "adb".into()
}

fn output(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new(program).args(args).stdin(std::process::Stdio::null()).output().ok()?;
    out.status.success().then_some(out.stdout)
}

/// The devices running now (slow: off the UI thread).
pub fn list() -> Vec<Device> {
    let mut devices = Vec::new();
    if cfg!(target_os = "macos")
        && let Some(json) = output("xcrun", &["simctl", "list", "devices", "booted", "-j"])
    {
        devices.extend(parse_simulators(&String::from_utf8_lossy(&json)));
    }
    if let Some(text) = output(&adb(), &["devices", "-l"]) {
        devices.extend(parse_adb(&String::from_utf8_lossy(&text)));
    }
    devices
}

/// The device's screen as a PNG (slow: off the UI thread).
pub fn screenshot(device: &Device) -> Option<Vec<u8>> {
    let png = match device.kind {
        Kind::IosSimulator => {
            // simctl writes to a file only.
            let file = std::env::temp_dir().join(format!("orbit-device-{}.png", device.id));
            output("xcrun", &["simctl", "io", &device.id, "screenshot", "--type=png", &file.to_string_lossy()])?;
            let png = std::fs::read(&file).ok();
            let _ = std::fs::remove_file(&file);
            png?
        }
        Kind::Android => output(&adb(), &["-s", &device.id, "exec-out", "screencap", "-p"])?,
    };
    png.starts_with(b"\x89PNG").then_some(png)
}

/// What a person does to the device.
#[derive(Clone, Debug, PartialEq)]
pub enum Input_ {
    Tap(u32, u32),
    Text(String),
    Home,
    Back,
    OpenUrl(String),
}

/// The command for an input, or `None` where the device can't take it
/// (taps and keys on a simulator).
pub fn input_command(device: &Device, input: &Input_) -> Option<(String, Vec<String>)> {
    let adb = |args: &[&str]| {
        let mut all = vec!["-s".to_owned(), device.id.clone()];
        all.extend(args.iter().map(|a| (*a).to_owned()));
        Some((adb(), all))
    };
    match (device.kind, input) {
        (Kind::IosSimulator, Input_::OpenUrl(url)) => Some(("xcrun".into(), vec!["simctl".into(), "openurl".into(), device.id.clone(), url.clone()])),
        (Kind::IosSimulator, _) => None,
        (Kind::Android, Input_::Tap(x, y)) => adb(&["shell", "input", "tap", &x.to_string(), &y.to_string()]),
        // `input text` takes %s for spaces.
        (Kind::Android, Input_::Text(text)) => adb(&["shell", "input", "text", &text.replace(' ', "%s")]),
        (Kind::Android, Input_::Home) => adb(&["shell", "input", "keyevent", "3"]),
        (Kind::Android, Input_::Back) => adb(&["shell", "input", "keyevent", "4"]),
        (Kind::Android, Input_::OpenUrl(url)) => adb(&["shell", "am", "start", "-a", "android.intent.action.VIEW", "-d", url]),
    }
}

/// The Devices window's view.
pub struct DevicesView {
    devices: Vec<Device>,
    selected: Option<Device>,
    frame: Option<(Arc<Image>, (u32, u32))>,
    field: Entity<InputState>,
    /// Where the screen is drawn, as last laid out.
    screen_bounds_cell: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    _stream: Task<()>,
}

impl DevicesView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Text to type, or a link to open"));
        let stream = cx.spawn(async move |this, cx| {
            let mut ticks = 0u32;
            loop {
                if ticks.is_multiple_of(15) {
                    let devices = cx.background_spawn(async { list() }).await;
                    if this.update(cx, |this, cx| this.set_devices(devices, cx)).is_err() {
                        break;
                    }
                }
                ticks += 1;
                let selected = this.update(cx, |this, _| this.selected.clone()).ok().flatten();
                if let Some(device) = selected {
                    let png = cx.background_spawn(async move { screenshot(&device) }).await;
                    let frame = png.and_then(|png| {
                        let size = image_size(&png)?;
                        Some((Arc::new(Image::from_bytes(ImageFormat::Png, png)), size))
                    });
                    if this.update(cx, |this, cx| { this.frame = frame; cx.notify(); }).is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(FRAME_EVERY).await;
            }
        });
        Self { devices: Vec::new(), selected: None, frame: None, field, screen_bounds_cell: Default::default(), _stream: stream }
    }

    fn set_devices(&mut self, devices: Vec<Device>, cx: &mut Context<Self>) {
        if self.selected.as_ref().is_none_or(|s| !devices.contains(s)) {
            self.selected = devices.first().cloned();
            self.frame = None;
        }
        self.devices = devices;
        cx.notify();
    }

    fn send(&self, input: Input_, cx: &mut Context<Self>) {
        let Some(device) = self.selected.clone() else { return };
        let Some((program, args)) = input_command(&device, &input) else { return };
        cx.background_spawn(async move {
            let _ = Command::new(program).args(args).status();
        })
        .detach();
    }
}

/// A PNG's size, from its header.
fn image_size(png: &[u8]) -> Option<(u32, u32)> {
    let w = u32::from_be_bytes(png.get(16..20)?.try_into().ok()?);
    let h = u32::from_be_bytes(png.get(20..24)?.try_into().ok()?);
    Some((w, h))
}

impl Render for DevicesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let android = self.selected.as_ref().is_some_and(|d| d.kind == Kind::Android);
        let list = v_flex().w(px(200.)).flex_none().gap_0p5().p_2().border_r_1().border_color(theme.border).children(
            self.devices.iter().map(|device| {
                let chosen = device.clone();
                let selected = self.selected.as_ref() == Some(device);
                h_flex()
                    .id(SharedString::from(format!("device-{}", device.id)))
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .text_sm()
                    .cursor_pointer()
                    .when(selected, |row| row.bg(theme.secondary))
                    .hover(|row| row.bg(theme.list_hover))
                    .child(device.name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(chosen.clone());
                        this.frame = None;
                        cx.notify();
                    }))
            }),
        );
        let screen: AnyElement = match &self.frame {
            Some((image, (w, h))) => {
                let (w, h) = (*w, *h);
                div()
                    .id("device-screen")
                    .size_full()
                    .child(img(ImageSource::Image(image.clone())).size_full().object_fit(ObjectFit::Contain))
                    .when(android, |screen| {
                        screen.on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            // The image is fit into the area: map the click back to device pixels.
                            if let Some(bounds) = this.screen_bounds_cell.get() {
                                let (sx, sy) = (f32::from(event.position.x - bounds.origin.x), f32::from(event.position.y - bounds.origin.y));
                                let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                                let scale = (bw / w as f32).min(bh / h as f32);
                                let (ox, oy) = ((bw - w as f32 * scale) / 2., (bh - h as f32 * scale) / 2.);
                                let (x, y) = ((sx - ox) / scale, (sy - oy) / scale);
                                if x >= 0. && y >= 0. && x < w as f32 && y < h as f32 {
                                    this.send(Input_::Tap(x as u32, y as u32), cx);
                                }
                            }
                        }))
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
                .child(if self.devices.is_empty() {
                    "No simulator or emulator is running. Boot one in Xcode or Android Studio."
                } else {
                    "Reading the screen…"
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
            .child(Button::new("device-type").small().label("Type").disabled(!android).on_click(cx.listener(|this, _, _, cx| {
                let text = this.field.read(cx).value().to_string();
                this.send(Input_::Text(text), cx);
            })))
            .child(Button::new("device-open").small().label("Open link").on_click(cx.listener(|this, _, _, cx| {
                let url = this.field.read(cx).value().trim().to_string();
                this.send(Input_::OpenUrl(url), cx);
            })))
            .child(Button::new("device-home").ghost().small().label("Home").disabled(!android).on_click(cx.listener(|this, _, _, cx| this.send(Input_::Home, cx))))
            .child(Button::new("device-back").ghost().small().label("Back").disabled(!android).on_click(cx.listener(|this, _, _, cx| this.send(Input_::Back, cx))));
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
                .child(controls),
        )
    }
}

/// Opens the Devices window.
pub fn open(cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(760.), px(820.)), cx))),
        titlebar: Some(TitlebarOptions { title: Some("Devices".into()), ..Default::default() }),
        ..Default::default()
    };
    let _ = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| DevicesView::new(window, cx)));
}

#[cfg(test)]
mod tests {
    use super::{Device, Input_, Kind, image_size, input_command, parse_adb, parse_simulators};

    #[test]
    fn devices_are_read_from_simctl_and_adb() {
        let simctl = r#"{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-26-0":[{"udid":"AB-12","name":"iPhone 17","state":"Booted"},{"udid":"X","name":"Old","state":"Shutdown"}]}}"#;
        assert_eq!(parse_simulators(simctl), vec![Device { kind: Kind::IosSimulator, id: "AB-12".into(), name: "iPhone 17".into() }]);
        let adb = "* daemon started *\nList of devices attached\nemulator-5554  device product:sdk model:Pixel_8 device:emu\nR58M  unauthorized usb:1\n\n";
        assert_eq!(parse_adb(adb), vec![Device { kind: Kind::Android, id: "emulator-5554".into(), name: "Pixel 8".into() }]);
        let android = Device { kind: Kind::Android, id: "emulator-5554".into(), name: String::new() };
        assert_eq!(input_command(&android, &Input_::Text("a b".into())).unwrap().1.last().unwrap(), "a%sb");
        assert_eq!(input_command(&android, &Input_::Tap(10, 20)).unwrap().1[2..], ["shell", "input", "tap", "10", "20"]);
        let ios = Device { kind: Kind::IosSimulator, id: "AB".into(), name: String::new() };
        assert!(input_command(&ios, &Input_::Tap(1, 1)).is_none());
        assert_eq!(input_command(&ios, &Input_::OpenUrl("myapp://x".into())).unwrap().1, ["simctl", "openurl", "AB", "myapp://x"]);
        let png = [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), &640u32.to_be_bytes(), &480u32.to_be_bytes()].concat();
        assert_eq!(image_size(&png), Some((640, 480)));
    }
}
