//! Usage, quota and accounts in the interface.
//!
//! * [`ring`]: the meter every surface shares: quota rings and the
//!   composer's context meter use one ring and one color ramp.
//! * [`rings`]: one ring per account in the title bar, with the accounts'
//!   windows, resets, pace, run-out time and top threads in a popover.
//! * [`page`]: the Usage page: limits, then tokens and cost over a range,
//!   by day, model, account, project and thread, with CSV export.
//! * [`failover`]: the limit banner's offer to continue on another account
//!   (or, with a warning, another agent).
//! * [`alerts`]: optional notifications at 80 % and 95 % of a window.
//! * [`settings`]: Settings › Usage: the failover policy, alerts, reading
//!   limits, account pins, model prices ([`prices`]) and external limit
//!   sources ([`sources`]), whose accounts join the rings and the page.
//!
//! The engine reads limits only while a window was in front recently, so the
//! window tells it when it comes to the front ([`front`]).

pub mod alerts;
pub mod failover;
pub mod page;
pub mod prices;
pub mod ring;
pub mod rings;
pub mod settings;
pub mod sources;

use std::time::Duration;

use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

gpui_kit::actions!(
    orbit_usage,
    [
        /// The Usage page: limits, tokens and cost.
        GoUsage,
        /// Read every account's limits now.
        RefreshUsage,
        /// The Usage page's chart shows cost per day (`c`).
        ShowUsageCost,
        /// ...or tokens per day (`t`).
        ShowUsageTokens,
        /// Scrolls the Usage page to the limits (`l`).
        ShowUsageLimits,
    ]
);

/// The Usage page's range: index into its ranges (Today, 7, 30, 90 days,
/// All time), `mod+shift+1`…`mod+shift+5`.
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = orbit_usage, no_json)]
pub struct UsagePeriod {
    pub index: usize,
}

/// The Usage page's own keys; not while typing in a field.
pub(crate) fn page_bindings() -> Vec<KeyBinding> {
    const PAGE: Option<&str> = Some("Usage && !Input");
    use crate::actions::platform;
    vec![
        KeyBinding::new("c", ShowUsageCost, PAGE),
        KeyBinding::new("t", ShowUsageTokens, PAGE),
        KeyBinding::new("l", ShowUsageLimits, PAGE),
        KeyBinding::new(platform("cmd-shift-1", "ctrl-shift-1"), UsagePeriod { index: 0 }, PAGE),
        KeyBinding::new(platform("cmd-shift-2", "ctrl-shift-2"), UsagePeriod { index: 1 }, PAGE),
        KeyBinding::new(platform("cmd-shift-3", "ctrl-shift-3"), UsagePeriod { index: 2 }, PAGE),
        KeyBinding::new(platform("cmd-shift-4", "ctrl-shift-4"), UsagePeriod { index: 3 }, PAGE),
        KeyBinding::new(platform("cmd-shift-5", "ctrl-shift-5"), UsagePeriod { index: 4 }, PAGE),
    ]
}

/// Edits wait this long before they are saved, so a run of toggles is one
/// write.
const SAVE_DELAY: Duration = Duration::from_millis(400);

/// The usage settings as the interface edits them: the engine's copy, with
/// edits applied at once and saved after a short pause.
pub struct UsageModel {
    app: Entity<AppState>,
    /// An edit not saved yet; it wins over the engine's copy.
    pending: Option<UsageSettings>,
    save: Option<Task<()>>,
    alerts: alerts::Tracker,
}

impl Global for UsageModel {}

pub fn init(app: Entity<AppState>, cx: &mut App) {
    cx.bind_keys([KeyBinding::new(crate::actions::platform("cmd-u", "ctrl-u"), GoUsage, None)]);
    cx.bind_keys(page_bindings());
    // The window opens in front: read stale limits now.
    app.read(cx).send(Command::Usage(UsageCommand::Seen));
    cx.set_global(UsageModel { app, pending: None, save: None, alerts: alerts::Tracker::default() });
}

/// A window came to the front: the engine reads limits that are stale and
/// keeps them current while it stays there.
pub fn front(app: &Entity<AppState>, cx: &App) {
    app.read(cx).send(Command::Usage(UsageCommand::Seen));
}

/// The usage settings in force (an unsaved edit included).
pub fn settings(cx: &App) -> UsageSettings {
    let model = cx.global::<UsageModel>();
    model.pending.clone().unwrap_or_else(|| model.app.read(cx).state().quota.settings.clone())
}

/// Edits the usage settings; saved after [`SAVE_DELAY`].
pub fn update_settings(cx: &mut App, edit: impl FnOnce(&mut UsageSettings)) {
    let mut next = settings(cx);
    let before = next.clone();
    edit(&mut next);
    if next == before {
        return;
    }
    let model = cx.global_mut::<UsageModel>();
    model.pending = Some(next);
    let app = model.app.clone();
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DELAY).await;
        cx.update(|cx| {
            let model = cx.global_mut::<UsageModel>();
            model.save = None;
            if let Some(settings) = model.pending.take() {
                app.read(cx).send(Command::Usage(UsageCommand::SetSettings(settings)));
            }
        });
    });
    cx.global_mut::<UsageModel>().save = Some(task);
    cx.refresh_windows();
}

/// Saves `next` now (an edit that must reach the engine before what
/// follows it, like a new limit source before its key), replacing any
/// edit still waiting.
pub fn save_now(next: UsageSettings, cx: &mut App) -> Task<Result<Reply, String>> {
    let model = cx.global_mut::<UsageModel>();
    model.pending = Some(next.clone());
    model.save = None;
    let app = model.app.clone();
    let task = app.update(cx, |app, cx| app.call(Command::Usage(UsageCommand::SetSettings(next)), cx));
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            cx.global_mut::<UsageModel>().pending = None;
            cx.refresh_windows();
        });
        result
    })
}

/// Asks for fresh limits (one account's, or every account's).
pub fn refresh(app: &Entity<AppState>, instance: Option<String>, window: &mut Window, cx: &mut App) {
    app.update(cx, |app, cx| app.run(Command::Usage(UsageCommand::Refresh { instance }), window, cx));
}

/// `2 resets banked · next expires in 3 days`.
pub fn resets_line(resets: &ResetCredits, now_ms: u64) -> String {
    let count = if resets.available == 1 { "1 reset banked".to_owned() } else { format!("{} resets banked", resets.available) };
    match resets.next_expires_ms {
        at if at > now_ms => format!("{count} · next expires {}", time_until(at, now_ms)),
        _ => count,
    }
}

/// Asks before using one of an account's banked resets: it can't be
/// given back.
pub fn confirm_reset(instance: String, account: String, option: ResetOption, window: &mut Window, cx: &mut App) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::dialog::{DialogAction, DialogClose};
    use gpui_kit::component::h_flex;
    let app = cx.global::<UsageModel>().app.clone();
    crate::ui::open_dialog(window, cx, move |dialog, _, _| {
        let (app, instance, credit) = (app.clone(), instance.clone(), option.credit.clone());
        dialog
            .title(format!("Use a {} on {account}?", option.label.to_lowercase()))
            .w(px(440.))
            .child(div().text_sm().child(format!(
                "{} A used reset can’t be given back; {} of this kind stay banked after it.",
                option.description,
                option.available.saturating_sub(1)
            )))
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("use-reset").primary().label("Use reset"))),
            )
            .on_ok(move |_, window, cx| {
                let command = Command::Usage(UsageCommand::UseReset { instance: instance.clone(), credit: credit.clone() });
                let task = app.update(cx, |app, cx| app.call(command, cx));
                let handle = window.window_handle();
                cx.spawn(async move |cx| {
                    let note = match task.await {
                        Ok(Reply::Text(text)) => gpui_kit::component::notification::Notification::success(text).title("Reset"),
                        Ok(_) => crate::notify::error("The engine answered something unexpected."),
                        Err(message) => crate::notify::error(message).title("Couldn’t use the reset"),
                    };
                    let _ = handle.update(cx, |_, window, cx| window.push_notification(note, cx));
                })
                .detach();
                true
            })
    });
}

/// `Resets 15:40` today, `Resets Mon 10:00` later, from the reader's clock.
pub fn reset_time(resets_ms: u64, now_ms: u64) -> String {
    if resets_ms == 0 {
        return "Reset time unknown".into();
    }
    format!("Resets {}", crate::format::timestamp(resets_ms, now_ms))
}

/// `in 2h 10m`, `in 3 days`, for a moment ahead.
pub fn time_until(at_ms: u64, now_ms: u64) -> String {
    let mins = at_ms.saturating_sub(now_ms) / 60_000;
    match mins {
        0 => "in under a minute".into(),
        1..=59 => format!("in {mins} min"),
        60..=1_439 => format!("in {}h {:02}m", mins / 60, mins % 60),
        1_440..=2_879 => "in 1 day".into(),
        _ => format!("in {} days", mins / 1_440),
    }
}

/// What a window's pace says, in one line: `At 25%/h, runs out at 14:55
/// (in 1h 30m)`, `At 5%/h, lasts until the reset`, or nothing to project.
pub fn pace_line(window: &QuotaWindowState, now_ms: u64) -> Option<String> {
    let rate = window.burn_per_hour?;
    let per_hour = (rate * 100.0).round();
    Some(match window.runs_out_ms {
        _ if window.window.rejected => return None,
        Some(at) => format!(
            "At {per_hour:.0}%/h, runs out at {} ({})",
            crate::format::timestamp(at, now_ms),
            time_until(at, now_ms)
        ),
        None if rate > 0.0 => format!("At {per_hour:.0}%/h, lasts until the reset"),
        None => "Unused in the last hour".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::{pace_line, time_until};
    use orbit_proto::*;

    fn window(used: f32, rejected: bool, burn: Option<f32>, runs_out: Option<u64>) -> QuotaWindowState {
        QuotaWindowState {
            window: QuotaWindow { window: "five_hour".into(), utilization: Some(used), resets_ms: 0, rejected },
            label: "5-hour".into(),
            span_ms: 0,
            burn_per_hour: burn,
            runs_out_ms: runs_out,
        }
    }

    #[test]
    fn pace_reads_as_one_line() {
        let now = 1_000_000_000_000;
        assert_eq!(pace_line(&window(0.4, false, None, None), now), None, "no history, no claim");
        let lasts = pace_line(&window(0.4, false, Some(0.05), None), now).unwrap();
        assert_eq!(lasts, "At 5%/h, lasts until the reset");
        let out = pace_line(&window(0.4, false, Some(0.3), Some(now + 2 * 3_600_000 + 5 * 60_000)), now).unwrap();
        assert!(out.starts_with("At 30%/h, runs out at "), "{out}");
        assert!(out.ends_with("(in 2h 05m)"), "{out}");
        assert_eq!(pace_line(&window(0.4, false, Some(0.0), None), now).as_deref(), Some("Unused in the last hour"));
        assert_eq!(pace_line(&window(1.0, true, Some(0.3), Some(now)), now), None, "a refused window says so elsewhere");
    }

    #[test]
    fn banked_resets_read_as_one_line() {
        let now = 1_000_000_000_000;
        let resets = ResetCredits { available: 2, next_expires_ms: now + 3 * 86_400_000, options: vec![] };
        assert_eq!(super::resets_line(&resets, now), "2 resets banked · next expires in 3 days");
        let one = ResetCredits { available: 1, next_expires_ms: 0, options: vec![] };
        assert_eq!(super::resets_line(&one, now), "1 reset banked");
    }

    #[test]
    fn time_until_reads_naturally() {
        assert_eq!(time_until(30_000, 0), "in under a minute");
        assert_eq!(time_until(45 * 60_000, 0), "in 45 min");
        assert_eq!(time_until(130 * 60_000, 0), "in 2h 10m");
        assert_eq!(time_until(3 * 86_400_000, 0), "in 3 days");
    }
}
