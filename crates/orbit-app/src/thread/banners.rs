//! The banner above the composer: one at a time, the most urgent first, each
//! with the action that resolves it.
//!
//! * Stop did not take: after a few seconds, say so and offer Force stop
//!   (ends the agent's process; the thread resumes on the next message).
//! * A usage limit: when it resets, that Orbit resumes the turn then, and
//!   Resume now, Snooze until then (Wake now once snoozed) and Cancel
//!   auto-resume.
//! * A failed turn: "This turn failed", the error under it, then Retry,
//!   Dismiss and Copy.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;
use crate::format;

/// How long Stop may take before Force stop is offered.
pub const STOP_GRACE: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, PartialEq)]
pub enum Banner {
    /// Stop was sent this long ago and the turn is still running.
    Unresponsive(Duration),
    /// The provider's usage limit; resets at this Unix time (0 = unknown).
    Limit(u64),
    Failed(String),
}

impl Banner {
    /// A key that changes when the banner means something new, so a
    /// dismissed banner comes back for a new failure.
    pub fn key(&self) -> String {
        match self {
            Banner::Unresponsive(_) => "stop".into(),
            Banner::Limit(at) => format!("limit-{at}"),
            Banner::Failed(message) => format!("failed-{message}"),
        }
    }
}

/// The banner a thread needs now, if any.
pub fn banner(status: &ThreadStatus, stop_waited: Option<Duration>) -> Option<Banner> {
    match status {
        s if s.is_busy() => stop_waited.filter(|w| *w >= STOP_GRACE).map(Banner::Unresponsive),
        ThreadStatus::RateLimited { resets_ms } => Some(Banner::Limit(*resets_ms)),
        ThreadStatus::Failed { message } => Some(Banner::Failed(message.clone())),
        _ => None,
    }
}

/// How long Claude keeps a conversation's prompt cache after its last use.
pub const PROMPT_CACHE_TTL_MS: u64 = 5 * 60 * 1000;

/// Context below this is cheap to read again: no chip.
pub const CACHE_CHIP_MIN_TOKENS: u64 = 20_000;

/// The tokens the next message reads again without the cache, when the
/// chip should ask whether to compact first: a Claude thread, idle, whose
/// last turn ended longer ago than the cache lives, with a big context.
pub fn cache_expired(provider: ProviderKind, idle: bool, last_end_ms: Option<u64>, now: u64, context_tokens: u64) -> Option<u64> {
    let ended = last_end_ms?;
    (provider == ProviderKind::Claude
        && idle
        && now.saturating_sub(ended) > PROMPT_CACHE_TTL_MS
        && context_tokens >= CACHE_CHIP_MIN_TOKENS)
        .then_some(context_tokens)
}

/// The chip: what the next message costs, Compact (sends `/compact`) or
/// Keep (dismisses it until the next turn). Never compacts by itself.
pub fn render_cache_chip(key: String, tokens: u64, cx: &mut Context<ThreadView>) -> AnyElement {
    let theme = cx.theme().clone();
    let dismiss = key.clone();
    crate::composer::Banner::new(SharedString::from(format!("thread-banner-{key}")), Icon::new(Lucide::Clock), theme.muted_foreground)
        .title("Prompt cache expired")
        .detail(format!("Your next message rereads about {} tokens. Compact first to send less.", format::tokens(tokens)))
        .action(
            h_flex()
                .gap_1()
                .child(
                    Button::new("cache-keep")
                        .small()
                        .ghost()
                        .label("Keep")
                        .tooltip("Send the next message with the conversation as it is")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dismissed = Some(dismiss.clone());
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("cache-compact")
                        .small()
                        .outline()
                        .icon(Lucide::ListCollapse)
                        .label("Compact")
                        .tooltip("Summarize the conversation now (/compact)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let thread = this.id;
                            this.app.read(cx).send(Command::Send { thread, text: "/compact".into(), attachments: Vec::new(), steer: false });
                        })),
                ),
        )
        .into_any_element()
}

/// A failed turn's title and detail: the title names what happened, the
/// detail line under it carries the agent's error (its first line, as the
/// agent wrote it) and then what Retry does. The whole error is in the
/// timeline and on the banner's Copy.
pub fn failed_copy(message: &str) -> (&'static str, String) {
    const RETRY: &str = "Retry sends your message again; this attempt stays in the thread.";
    let first = message.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let detail = match first {
        "" => RETRY.to_owned(),
        // A sentence of its own, so the note after it reads as the next one.
        line if line.ends_with(['.', '!', '?', '…']) => format!("{line} {RETRY}"),
        line => format!("{line}. {RETRY}"),
    };
    ("This turn failed", detail)
}

/// `offer` holds extra actions for a usage limit: continuing on another
/// account (`crate::usage::failover`). `snoozed`: the thread is snoozed.
pub fn render(banner: &Banner, offer: Option<AnyElement>, snoozed: bool, cx: &mut Context<ThreadView>) -> AnyElement {
    let theme = cx.theme().clone();
    let (icon, color, title, detail): (Icon, Hsla, String, Option<String>) = match banner {
        Banner::Unresponsive(waited) => (
            Icon::new(Lucide::OctagonX),
            theme.warning,
            "The agent hasn’t stopped yet".into(),
            Some(format!(
                "Stop was sent {} ago. Force stop ends the agent’s process; your next message resumes the thread.",
                format::duration(waited.as_millis() as u64 / 1000 * 1000)
            )),
        ),
        Banner::Limit(resets) => (
            Icon::new(Lucide::Hourglass),
            theme.warning,
            "Usage limit reached".into(),
            Some(if *resets == 0 {
                "The provider didn’t say when it resets. Retry when you’re ready.".into()
            } else {
                format!(
                    "{} ({}). Orbit resumes this turn then, and sends anything you queue after it.",
                    format::resets_at(*resets, now_ms()),
                    format::timestamp(*resets, now_ms())
                )
            }),
        ),
        // Only the workspace's admin can lift this one.
        Banner::Failed(message) if is_chatgpt_workspace_limit(message) => (
            Icon::new(Lucide::Hourglass),
            theme.warning,
            "Your ChatGPT workspace’s limit for other apps is reached".into(),
            Some("Your workspace admin sets it. Copy a request to send them; Retry once they’ve raised it.".into()),
        ),
        Banner::Failed(message) => {
            let (title, detail) = failed_copy(message);
            (Icon::new(IconName::CircleAlert), theme.danger, title.into(), Some(detail))
        }
    };
    let actions = match banner {
        Banner::Unresponsive(_) => h_flex().gap_1().child(
            Button::new("force-stop")
                .small()
                .danger()
                .icon(Lucide::OctagonX)
                .label("Force stop")
                .on_click(cx.listener(|this, _, window, cx| this.force_stop(window, cx))),
        ),
        Banner::Limit(resets) => {
            let resets = *resets;
            h_flex()
                .gap_1()
                .flex_wrap()
                .justify_end()
                // Without a reset time nothing resumes by itself.
                .when(resets > 0, |el| {
                    el.child(
                        Button::new("cancel-auto-resume")
                            .small()
                            .ghost()
                            .label("Cancel auto-resume")
                            .tooltip("Don’t resume at the reset; your queued messages wait for you")
                            .on_click(cx.listener(|this, _, window, cx| this.cancel_auto_resume(window, cx))),
                    )
                })
                .when(snoozed, |el| {
                    el.child(
                        Button::new("wake-now")
                            .small()
                            .ghost()
                            .label("Wake now")
                            .tooltip("Show this thread again now; it still resumes at the reset")
                            .on_click(cx.listener(|this, _, window, cx| this.wake(window, cx))),
                    )
                })
                .when(!snoozed && resets > now_ms(), |el| {
                    el.child(
                        Button::new("snooze-reset")
                            .small()
                            .ghost()
                            .label("Snooze until reset")
                            .tooltip("Hide this thread until the limit resets; it comes back when it resumes")
                            .on_click(cx.listener(move |this, _, window, cx| this.snooze_until(resets, window, cx))),
                    )
                })
                .child(
                    Button::new("resume-now")
                        .small()
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label("Resume now")
                        .tooltip("Send the limited turn again now")
                        .on_click(cx.listener(|this, _, window, cx| this.retry(window, cx))),
                )
                .children(offer)
        }
        Banner::Failed(message) => h_flex()
            .gap_1()
            .when(is_chatgpt_workspace_limit(message), |el| {
                el.child(
                    Button::new("copy-admin-request")
                        .small()
                        .outline()
                        .icon(IconName::Copy)
                        .label("Copy request for admin")
                        .tooltip("A short note asking your workspace admin to raise the limit")
                        .on_click(|_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(CHATGPT_ADMIN_REQUEST.to_owned()))),
                )
            })
            .when(!is_chatgpt_workspace_limit(message), |el| el.child(Clipboard::new("copy-error").value(message.clone())))
            .child(
                Button::new("dismiss-banner")
                    .small()
                    .ghost()
                    .label("Dismiss")
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_banner(cx))),
            )
            .child(
                Button::new("retry")
                    .small()
                    .primary()
                    .icon(IconName::RefreshCw)
                    .label("Retry")
                    .on_click(cx.listener(|this, _, window, cx| this.retry(window, cx))),
            ),
    };
    // Attached to the composer's top edge, like the composer's own.
    let id = SharedString::from(format!("thread-banner-{}", banner.key()));
    crate::composer::Banner::new(id, icon, color)
        .title(title)
        .when_some(detail, |b, detail| b.detail(detail))
        .action(actions)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Banner, banner};
    use orbit_proto::*;
    use std::time::Duration;

    #[test]
    fn the_most_urgent_banner_wins_and_stop_waits_its_grace() {
        let running = ThreadStatus::Running;
        assert_eq!(banner(&running, None), None);
        assert_eq!(banner(&running, Some(Duration::from_secs(1))), None, "Stop gets a moment first");
        assert_eq!(banner(&running, Some(Duration::from_secs(5))), Some(Banner::Unresponsive(Duration::from_secs(5))));
        assert_eq!(banner(&ThreadStatus::RateLimited { resets_ms: 9 }, None), Some(Banner::Limit(9)));
        assert_eq!(banner(&ThreadStatus::Failed { message: "boom".into() }, None), Some(Banner::Failed("boom".into())));
        assert_eq!(banner(&ThreadStatus::Idle, Some(Duration::from_secs(9))), None, "a stopped turn needs no banner");
    }

    #[test]
    fn the_cache_chip_asks_only_when_a_big_claude_context_went_cold() {
        use super::{PROMPT_CACHE_TTL_MS, cache_expired};
        let ended = 1_000_000;
        let cold = ended + PROMPT_CACHE_TTL_MS + 1;
        assert_eq!(cache_expired(ProviderKind::Claude, true, Some(ended), cold, 80_000), Some(80_000));
        assert_eq!(cache_expired(ProviderKind::Claude, true, Some(ended), ended + 60_000, 80_000), None, "still warm");
        assert_eq!(cache_expired(ProviderKind::Claude, true, Some(ended), cold, 5_000), None, "cheap to read again");
        assert_eq!(cache_expired(ProviderKind::Claude, false, Some(ended), cold, 80_000), None, "a turn runs");
        assert_eq!(cache_expired(ProviderKind::Codex, true, Some(ended), cold, 80_000), None, "Claude's cache only");
        assert_eq!(cache_expired(ProviderKind::Claude, true, None, cold, 80_000), None, "no turn yet");
    }

    #[test]
    fn a_failed_turn_titles_the_failure_and_details_the_error() {
        use super::failed_copy;
        let (title, detail) = failed_copy("The agent exited unexpectedly: out of memory\nstack…");
        assert_eq!(title, "This turn failed");
        assert_eq!(
            detail,
            "The agent exited unexpectedly: out of memory. Retry sends your message again; this attempt stays in the thread."
        );
        let (_, detail) = failed_copy("\n  Rate limited.  \n");
        assert!(detail.starts_with("Rate limited. Retry"), "{detail}");
        let (_, detail) = failed_copy("");
        assert!(detail.starts_with("Retry sends"), "{detail}");
    }

    #[test]
    fn a_workspace_cap_is_told_apart_from_other_failures() {
        let capped = format!("You've hit your usage limit ({CHATGPT_WORKSPACE_LIMIT})");
        assert!(is_chatgpt_workspace_limit(&capped));
        assert!(!is_chatgpt_workspace_limit("You've hit your usage limit"));
        assert!(CHATGPT_ADMIN_REQUEST.contains("admin.openai.com"));
    }
}
