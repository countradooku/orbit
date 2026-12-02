//! The quit shortcut (mod+Q) and how it guards against a slip of the
//! finger (Settings › General › Confirmations › Quit shortcut):
//!
//! * **Hold to quit** (the default): the shortcut must be held for
//!   [`HOLD`]; a pill at the bottom of the window fills while it is, and
//!   letting go before it is full cancels.
//! * **Press twice to quit**: the first press shows the pill; a second
//!   press within [`DOUBLE`] quits.
//! * **Quit at once**: the shortcut quits.
//!
//! Every mode then goes through [`crate::shell::quit`], which still asks
//! while quitting would stop working agents. Orbit › Quit in the menu and
//! closing the window quit without the gesture: they can't be a slip.

use std::time::{Duration, Instant};

use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::prefs;

/// How long Hold to quit must be held.
pub const HOLD: Duration = Duration::from_millis(1_000);
/// How soon the second press of Press twice to quit must come.
pub const DOUBLE: Duration = Duration::from_millis(1_500);

/// What the quit shortcut does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuitKey {
    /// Quits (still asking while agents would stop).
    Direct,
    /// Quits once held for [`HOLD`].
    #[default]
    Hold,
    /// Quits on a second press within [`DOUBLE`].
    DoublePress,
}

impl QuitKey {
    pub const ALL: [QuitKey; 3] = [QuitKey::Hold, QuitKey::DoublePress, QuitKey::Direct];

    pub fn label(self) -> &'static str {
        match self {
            QuitKey::Direct => "Quit at once",
            QuitKey::Hold => "Hold to quit",
            QuitKey::DoublePress => "Press twice to quit",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            QuitKey::Direct => "direct",
            QuitKey::Hold => "hold",
            QuitKey::DoublePress => "double",
        }
    }

    pub fn from_key(key: &str) -> Self {
        Self::ALL.into_iter().find(|k| k.key() == key).unwrap_or_default()
    }
}

/// A gesture under way.
#[derive(Default)]
struct Gesture {
    /// When the shortcut was pressed (held, or pressed once).
    since: Option<Instant>,
    mode: Option<QuitKey>,
    _timer: Option<Task<()>>,
}

impl Global for Gesture {}

/// What a press of the shortcut does now.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Quit now.
    Quit,
    /// Start the gesture (show the pill).
    Start,
    /// Nothing: a key repeat while held.
    Ignore,
}

/// The step for a press in `mode`, the gesture having started at `since`.
pub fn step(mode: QuitKey, since: Option<Instant>, now: Instant) -> Step {
    match (mode, since) {
        (QuitKey::Direct, _) => Step::Quit,
        (QuitKey::Hold, Some(_)) => Step::Ignore,
        (QuitKey::Hold, None) => Step::Start,
        (QuitKey::DoublePress, Some(at)) if now.duration_since(at) < DOUBLE => Step::Quit,
        (QuitKey::DoublePress, _) => Step::Start,
    }
}

fn clear(cx: &mut App) {
    cx.set_global(Gesture::default());
}

/// The shortcut was pressed.
pub fn pressed(window: &mut Window, cx: &mut App) {
    let mode = prefs::get(cx).quit_key;
    let since = cx.try_global::<Gesture>().and_then(|g| g.since.filter(|_| g.mode == Some(mode)));
    match step(mode, since, Instant::now()) {
        Step::Ignore => {}
        Step::Quit => {
            clear(cx);
            window.refresh();
            crate::shell::quit(window, cx);
        }
        Step::Start => {
            let wait = if mode == QuitKey::Hold { HOLD } else { DOUBLE };
            let timer = window.spawn(cx, async move |cx| {
                cx.background_executor().timer(wait).await;
                let _ = cx.update(|window, cx| {
                    let still = cx.try_global::<Gesture>().is_some_and(|g| g.since.is_some() && g.mode == Some(mode));
                    clear(cx);
                    window.refresh();
                    // Held all the way: quit. A single press just expires.
                    if still && mode == QuitKey::Hold {
                        crate::shell::quit(window, cx);
                    }
                });
            });
            cx.set_global(Gesture { since: Some(Instant::now()), mode: Some(mode), _timer: Some(timer) });
            window.refresh();
        }
    }
}

/// A key was let go: letting go of Q or the modifier cancels a hold.
pub fn key_up(event: &KeyUpEvent, window: &mut Window, cx: &mut App) {
    let holding = cx.try_global::<Gesture>().is_some_and(|g| g.since.is_some() && g.mode == Some(QuitKey::Hold));
    if holding && (event.keystroke.key.eq_ignore_ascii_case("q") || !event.keystroke.modifiers.secondary(cx)) {
        clear(cx);
        window.refresh();
    }
}

/// The shortcut as the platform writes it.
fn shortcut() -> &'static str {
    if cfg!(target_os = "macos") { "⌘Q" } else { "Ctrl+Q" }
}

/// The pill shown while a gesture is under way.
pub fn overlay(cx: &App) -> Option<AnyElement> {
    let gesture = cx.try_global::<Gesture>()?;
    let mode = gesture.mode.filter(|_| gesture.since.is_some())?;
    let theme = cx.theme();
    let text = match mode {
        QuitKey::Hold => format!("Hold {} to quit Orbit", shortcut()),
        _ => format!("Press {} again to quit Orbit", shortcut()),
    };
    let bar = (mode == QuitKey::Hold).then(|| {
        let fill = div().h(px(3.)).rounded_full().bg(theme.primary);
        let filled =
            crate::ui::animate(fill, "quit-hold-fill", Animation::new(HOLD), 1., |el, delta| el.w(relative(delta)), cx);
        div().w_full().h(px(3.)).rounded_full().bg(theme.muted).child(filled)
    });
    Some(
        h_flex()
            .absolute()
            .bottom(px(48.))
            .left_0()
            .right_0()
            .justify_center()
            .child(
                v_flex()
                    .id("quit-key-pill")
                    .w(rems(18.))
                    .gap_2()
                    .px_4()
                    .py_3()
                    .rounded(crate::theme::radius_float(cx))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .shadow_lg()
                    .text_sm()
                    .text_color(theme.popover_foreground)
                    .child(div().text_center().child(text))
                    .children(bar),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{DOUBLE, QuitKey, Step, step};
    use std::time::{Duration, Instant};

    #[test]
    fn each_mode_quits_on_its_own_gesture() {
        let now = Instant::now();
        assert_eq!(step(QuitKey::Direct, None, now), Step::Quit);
        assert_eq!(step(QuitKey::Hold, None, now), Step::Start);
        assert_eq!(step(QuitKey::Hold, Some(now), now), Step::Ignore, "a key repeat while held");
        assert_eq!(step(QuitKey::DoublePress, None, now), Step::Start);
        assert_eq!(step(QuitKey::DoublePress, Some(now), now + Duration::from_millis(400)), Step::Quit);
        assert_eq!(step(QuitKey::DoublePress, Some(now), now + DOUBLE + Duration::from_millis(1)), Step::Start, "too late: starts again");
    }

    #[test]
    fn modes_round_trip_through_their_keys() {
        for mode in QuitKey::ALL {
            assert_eq!(QuitKey::from_key(mode.key()), mode);
        }
        assert_eq!(QuitKey::from_key("nonsense"), QuitKey::Hold);
    }
}
