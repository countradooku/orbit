//! Debug builds: `ORBIT_DEBUG_INPUT` plays pointer moves, clicks and keys
//! into the window once it is up, for screenshots of menus, dialogs and
//! hover states that a capture tool can't reach:
//!
//! `ORBIT_DEBUG_INPUT="wait:2000;click:478,428;wait:600;move:560,490;key:escape;type:hello"`
//! (`dblclick:x,y` and `rclick:x,y` double-click and right-click,
//! `mods:ctrl` / `mods:none` hold or release modifiers,
//! `scroll:x,y,dy` scrolls the region under `x,y` by `dy` pixels (negative
//! shows what is further down: `scroll:700,400,-1200` reaches the middle
//! of a long reply), and `hscroll:x,y,dx` swipes sideways by `dx` pixels,
//! as on a trackpad)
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
    let steps = parse(&script);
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

/// The script's steps: `kind:value` pairs split on `;`.
fn parse(script: &str) -> Vec<(String, String)> {
    script.split(';').filter_map(|s| s.trim().split_once(':').map(|(k, v)| (k.trim().to_owned(), v.to_owned()))).collect()
}

/// `x,y,d`: where a scroll happens and by how many pixels.
fn scroll_args(value: &str) -> Option<(f32, f32, f32)> {
    let mut parts = value.split(',').map(|p| p.trim().parse::<f32>().ok());
    let (x, y, d) = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some((x, y, d))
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
        // A scroll of the region under the pointer: `scroll:x,y,dy` up or
        // down (negative moves the content up, showing what is below), and
        // `hscroll:x,y,dx` sideways as a trackpad swipe (negative moves the
        // content left, showing what is to the right).
        "scroll" | "hscroll" => {
            if let Some((x, y, d)) = scroll_args(value) {
                let position = gpui_kit::point(px(x), px(y));
                window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }), cx);
                let delta = if kind == "scroll" { gpui_kit::point(px(0.), px(d)) } else { gpui_kit::point(px(d), px(0.)) };
                window.dispatch_event(PlatformInput::Scroll(ScrollEvent { position, delta: ScrollDelta::Pixels(delta), ..Default::default() }), cx);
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

#[cfg(test)]
mod tests {
    use super::{parse, scroll_args};

    #[test]
    fn a_debug_script_reads_as_steps() {
        let steps = parse("wait:2000; click:478,428 ;scroll:700,400,-1200;type:a:b;bogus");
        let pairs: Vec<(&str, &str)> = steps.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        // A step without a colon is skipped; a value keeps its own colons.
        assert_eq!(pairs, [("wait", "2000"), ("click", "478,428"), ("scroll", "700,400,-1200"), ("type", "a:b")]);
    }

    #[test]
    fn a_debug_scroll_step_takes_a_place_and_a_distance() {
        assert_eq!(scroll_args("700, 400, -1200"), Some((700., 400., -1200.)));
        assert_eq!(scroll_args("10,20,3.5"), Some((10., 20., 3.5)));
        assert_eq!(scroll_args("10,20"), None, "no distance");
        assert_eq!(scroll_args("10,20,x"), None);
        assert_eq!(scroll_args("10,20,30,40"), None, "one distance only");
    }
}
