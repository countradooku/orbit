//! Debug builds: `ORBIT_DEBUG_INPUT` plays pointer moves, clicks and keys
//! into the window once it is up, for screenshots of menus, dialogs and
//! hover states that a capture tool can't reach:
//!
//! `ORBIT_DEBUG_INPUT="wait:2000;click:478,428;wait:600;move:560,490;key:escape;type:hello"`
//! (`dblclick:x,y` and `rclick:x,y` double-click and right-click,
//! `mods:ctrl` / `mods:none` hold or release modifiers, and
//! `hscroll:x,y,dx` swipes sideways by `dx` pixels, as on a trackpad)
//!
//! Positions are window pixels; each step waits 250 ms after it.

use std::time::Duration;

use gpui_kit::*;

/// Starts the script, if one is set.
pub fn schedule(window: &mut Window, cx: &mut App) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Ok(script) = std::env::var("ORBIT_DEBUG_INPUT") else { return };
    let steps: Vec<(String, String)> = script
        .split(';')
        .filter_map(|s| s.trim().split_once(':').map(|(k, v)| (k.to_owned(), v.to_owned())))
        .collect();
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            for (kind, value) in steps {
                if kind == "wait" {
                    let ms = value.parse().unwrap_or(500);
                    cx.background_executor().timer(Duration::from_millis(ms)).await;
                    continue;
                }
                let _ = cx.update(|window, cx| play(&kind, &value, window, cx));
                cx.background_executor().timer(Duration::from_millis(250)).await;
            }
        })
        .detach();
}

fn play(kind: &str, value: &str, window: &mut Window, cx: &mut App) {
    let point = || {
        let (x, y) = value.split_once(',')?;
        Some(point(px(x.trim().parse().ok()?), px(y.trim().parse().ok()?)))
    };
    match kind {
        "move" => {
            if let Some(position) = point() {
                window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }), cx);
            }
        }
        "click" => {
            if let Some(position) = point() {
                let modifiers = Modifiers::default();
                window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers }), cx);
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position, modifiers, click_count: 1, first_mouse: false }),
                    cx,
                );
                window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers, click_count: 1 }), cx);
            }
        }
        // A double click (two presses, the second counted 2) and a right click.
        "dblclick" | "rclick" => {
            if let Some(position) = point() {
                let modifiers = Modifiers::default();
                window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers }), cx);
                let (button, counts) = if kind == "rclick" { (MouseButton::Right, 1) } else { (MouseButton::Left, 2) };
                for click_count in 1..=counts {
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count, first_mouse: false }),
                        cx,
                    );
                    window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count }), cx);
                }
            }
        }
        // A sideways trackpad swipe: `hscroll:x,y,dx` (negative moves the
        // content left, showing what is to the right).
        "hscroll" => {
            let mut parts = value.split(',').map(|p| p.trim().parse::<f32>().ok());
            if let (Some(Some(x)), Some(Some(y)), Some(Some(dx))) = (parts.next(), parts.next(), parts.next()) {
                let position = gpui_kit::point(px(x), px(y));
                window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }), cx);
                let delta = ScrollDelta::Pixels(gpui_kit::point(px(dx), px(0.)));
                window.dispatch_event(PlatformInput::Scroll(ScrollEvent { position, delta, ..Default::default() }), cx);
            }
        }
        // Modifiers held (`mods:ctrl`) or released (`mods:none`).
        "mods" => {
            let modifiers = Modifiers { control: value.contains("ctrl"), shift: value.contains("shift"), alt: value.contains("alt"), ..Default::default() };
            window.dispatch_event(PlatformInput::ModifiersChanged(ModifiersChangedEvent { modifiers, capslock: Default::default() }), cx);
        }
        "key" => {
            if let Ok(keystroke) = Keystroke::parse_with_os(value, OperatingSystem::Linux) {
                window.dispatch_keystroke(keystroke, cx);
            }
        }
        "type" => {
            for ch in value.chars() {
                let key = if ch == ' ' { "space".to_owned() } else { ch.to_string() };
                if let Ok(mut keystroke) = Keystroke::parse_with_os(&key, OperatingSystem::Linux) {
                    keystroke.key_char = Some(ch.to_string());
                    window.dispatch_keystroke(keystroke, cx);
                }
            }
        }
        _ => log::warn!("ORBIT_DEBUG_INPUT: unknown step {kind}"),
    }
    window.refresh();
}
