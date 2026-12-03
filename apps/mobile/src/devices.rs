//! Devices: the iOS Simulators and Android devices running on the paired
//! computer, each screen streamed to the phone and driven from it. The
//! core asks the host (`HostCommand::Devices`, the desktop's Devices window
//! uses the same); this page draws the screen fit into its area, turns a
//! touch on it into a tap at the device's pixel, and asks for the next
//! screen once the last arrived, about three a second. A read-only pairing
//! watches only.

use std::time::Duration;

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::{ConnectionPhase, DeviceRow, DeviceScreen, next_screen_in_ms, tap_point};

use crate::files::base64;
use crate::store::{Route, Store};
use crate::ui::{caption, section_title, text_button};

/// The simulators and emulators on the computer.
pub fn devices_view() -> impl IntoElement {
    let store = Store::get();
    let list = signal(None::<Vec<DeviceRow>>);
    let error = signal(None::<String>);
    let load = move || {
        let Some(core) = store.core() else { return };
        spawn(async move {
            match core.devices().await {
                Ok(rows) => {
                    list.set(Some(rows));
                    error.set(None);
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    // Read again whenever the connection comes (back).
    effect(move || {
        if store.connection.with(|c| c.phase == ConnectionPhase::Connected) {
            load();
        }
    });
    scroll().flex_1().child(
        view()
            .pb_6()
            .child(view().px_3().py_2().child(text_button("Refresh", load)))
            .child(when(move || error.with(Option::is_some), move || caption(move || error.get().unwrap_or_default()).px_4()))
            .child(section_title("On the computer"))
            .child(dynamic(move || match list.get() {
                None => caption("Looking for devices…").px_4().into_element(),
                Some(rows) if rows.is_empty() => {
                    caption("No simulator or emulator is running on the computer. Boot one there, then Refresh.").px_4().into_element()
                }
                Some(rows) => view().child(rows.into_iter().map(device_row).collect::<Vec<_>>()).into_element(),
            })),
    )
}

fn device_row(row: DeviceRow) -> impl IntoElement {
    let store = Store::get();
    let (id, name) = (row.id.clone(), row.name.clone());
    view()
        .role(AccessibilityRole::Button)
        .label(row.name.clone())
        .px_4()
        .py_3()
        .gap_1()
        .border_b_1()
        .border_color(move || theme().border)
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.7))
        .on_press(move || store.push(Route::Device(id.clone(), name.clone())))
        .child(text(row.name.clone()).text_size(px(16.0)).text_color(move || theme().foreground))
        .child(caption(SharedString::from(if row.limit.is_empty() { row.kind.clone() } else { format!("{} · {}", row.kind, row.limit) })))
}

/// One device's screen, live, with its buttons.
pub fn device_view(device: String) -> impl IntoElement {
    let store = Store::get();
    let read_only = store.core().is_some_and(|core| core.read_only());
    let screen = signal(None::<DeviceScreen>);
    let row = signal(None::<DeviceRow>);
    let error = signal(None::<String>);
    let area = signal((0.0f32, 0.0f32));
    let typed = signal(String::new());
    let link = signal(String::new());

    // The screen, pulled: the next asked for once the last arrived. Ends
    // with the page.
    if let Some(core) = store.core() {
        let device = device.clone();
        spawn(async move {
            loop {
                // What the device takes, from the list, once.
                if row.with_untracked(Option::is_none)
                    && let Ok(rows) = core.devices().await
                {
                    row.set(rows.into_iter().find(|r| r.id == device));
                }
                let asked = nsh_core::time::unix_ms() as u64;
                match core.device_screen(device.clone()).await {
                    Ok(next) => {
                        screen.set(Some(next));
                        error.set(None);
                    }
                    Err(e) => error.set(Some(e.message)),
                }
                let took = (nsh_core::time::unix_ms() as u64).saturating_sub(asked);
                // After a failure, wait a little longer before trying again.
                let wait = if error.with_untracked(Option::is_some) { 2_000 } else { next_screen_in_ms(took) };
                timer(Duration::from_millis(wait)).await;
            }
        });
    }

    let act = move |what: &'static str, device: String, text: String| {
        let Some(core) = store.core() else { return };
        spawn(async move {
            let done = match what {
                "home" => core.device_home(device).await,
                "back" => core.device_back(device).await,
                "type" => core.device_type(device, text).await,
                _ => core.device_open(device, text).await,
            };
            if let Err(e) = done {
                store.say(e.message);
            }
        });
    };
    let tap_device = device.clone();
    let on_tap = move |event: &PressEvent| {
        if read_only || !row.with_untracked(|r| r.as_ref().is_some_and(|r| r.taps)) {
            return;
        }
        let Some((w, h)) = screen.with_untracked(|s| s.as_ref().map(|s| (s.width, s.height))) else { return };
        let (area_w, area_h) = area.get_untracked();
        let Some((x, y)) = tap_point(area_w, area_h, w, h, event.position.x.0, event.position.y.0) else { return };
        let Some(core) = store.core() else { return };
        let device = tap_device.clone();
        spawn(async move {
            if let Err(e) = core.device_tap(device, x, y).await {
                store.say(e.message);
            }
        });
    };

    let (home_device, back_device, type_device, open_device) = (device.clone(), device.clone(), device.clone(), device);
    view()
        .flex_1()
        .child(when(move || error.with(Option::is_some), move || caption(move || error.get().unwrap_or_default()).px_4().py_1()))
        .child(when(
            move || row.with(|r| r.as_ref().is_some_and(|r| !r.limit.is_empty())),
            move || caption(move || row.with(|r| r.as_ref().map(|r| r.limit.clone()).unwrap_or_default())).px_4().py_1(),
        ))
        .child(
            view()
                .test_id("device-screen")
                .role(AccessibilityRole::Image)
                .label("Device screen")
                .flex_1()
                .items_center()
                .justify_center()
                .bg(move || theme().muted)
                .on_layout(move |frame: &Bounds<Points>| area.set((frame.size.width.0, frame.size.height.0)))
                .on_press(on_tap)
                .child(dynamic(move || {
                    let Some(shot) = screen.get() else { return caption("Reading the screen…").into_element() };
                    let (area_w, area_h) = area.get();
                    let scale = (area_w / shot.width.max(1) as f32).min(area_h / shot.height.max(1) as f32).max(0.0);
                    let uri = format!("data:image/png;base64,{}", base64(&shot.png));
                    image(uri).w(px(shot.width as f32 * scale)).h(px(shot.height as f32 * scale)).fade_duration(0.0).into_element()
                })),
        )
        .child(when(move || !read_only, move || {
            let (home_device, back_device, type_device, open_device) =
                (home_device.clone(), back_device.clone(), type_device.clone(), open_device.clone());
            view()
                .px_3()
                .py_2()
                .gap_2()
                .pb_safe_area()
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(when(move || row.with(|r| r.as_ref().is_some_and(|r| r.back)), move || {
                            let device = back_device.clone();
                            text_button("Back", move || act("back", device.clone(), String::new())).label("Device back")
                        }))
                        .child(when(move || row.with(|r| r.as_ref().is_some_and(|r| r.keys)), move || {
                            let device = home_device.clone();
                            text_button("Home", move || act("home", device.clone(), String::new())).label("Device home")
                        })),
                )
                .child(when(move || row.with(|r| r.as_ref().is_some_and(|r| r.keys)), move || {
                    let device = type_device.clone();
                    field_row("Text to type", "Type", typed, move |text| act("type", device.clone(), text))
                }))
                .child({
                    let device = open_device.clone();
                    field_row("Link to open", "Open", link, move |text| act("open", device.clone(), text))
                })
        }))
}

/// An input with a button that sends what it holds and clears it.
fn field_row(label: &'static str, action: &'static str, value: Signal<String>, send: impl Fn(String) + Clone + 'static) -> impl IntoElement {
    let press = send.clone();
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            nsh_base::input()
                .label(label)
                .placeholder(label)
                .value(move || value.get())
                .on_change(move |t: &str| value.set(t.to_owned()))
                .on_submit(move |t: &str| {
                    send(t.to_owned());
                    value.set(String::new());
                })
                .flex_1()
                .px_3()
                .py(px(8.0))
                .border_1()
                .rounded(move || theme().radius)
                .border_color(move || theme().input)
                .text_color(move || theme().foreground),
        )
        .child(text_button(action, move || {
            let text = value.get_untracked();
            if !text.trim().is_empty() {
                press(text);
                value.set(String::new());
            }
        }))
}
