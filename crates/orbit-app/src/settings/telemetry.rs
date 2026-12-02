//! Settings › Data & Privacy › Telemetry export: traces, metrics and logs
//! sent to the user's own OTLP/HTTP receiver, with Test. Off (no URL) by
//! default; Orbit sends nothing of its own.
//!
//! The settings are the engine's (`telemetry.json` on the host), read when
//! the page first shows and saved a moment after an edit, once every
//! address is valid.

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::kit::{SettingField, SettingGroup, SettingItem};
use super::pages::text_field;

const SAVE_DELAY: Duration = Duration::from_millis(600);

/// What a Test says for an address.
#[derive(Clone, Debug, PartialEq)]
enum Check {
    Running,
    Done(EndpointCheck),
    Failed(String),
}

#[derive(Default)]
struct TelemetryModel {
    /// `None` until read from the engine.
    settings: Option<TelemetrySettings>,
    loading: bool,
    /// Why the edit isn't saved (an address that isn't valid), or why
    /// saving failed.
    error: Option<String>,
    checks: HashMap<String, Check>,
    save: Option<Task<()>>,
}

impl Global for TelemetryModel {}

fn app(cx: &App) -> Option<Entity<crate::app_state::AppState>> {
    cx.try_global::<super::SettingsModel>().map(|m| m.app().clone())
}

/// The settings shown; asks the engine for them the first time.
fn current(cx: &App) -> TelemetrySettings {
    cx.try_global::<TelemetryModel>().and_then(|m| m.settings.clone()).unwrap_or_default()
}

fn load(cx: &mut App) {
    if !cx.has_global::<TelemetryModel>() {
        cx.set_global(TelemetryModel::default());
    }
    let model = cx.global_mut::<TelemetryModel>();
    if model.settings.is_some() || model.loading {
        return;
    }
    model.loading = true;
    let Some(app) = app(cx) else { return };
    let task = app.update(cx, |app, cx| app.call(Command::Telemetry(TelemetryCommand::Get), cx));
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let model = cx.global_mut::<TelemetryModel>();
            model.loading = false;
            match result {
                Ok(Reply::Telemetry(TelemetryReply::Settings(s))) => model.settings = Some(s),
                Ok(_) => model.error = Some("This host’s engine is older and can’t export telemetry.".into()),
                Err(e) => model.error = Some(e),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// `http(s)://` with a host; plain http only to this computer (the engine
/// checks again).
pub fn validate(url: &str) -> Result<(), String> {
    orbit_core::telemetry::check_url(url.trim())
}

fn edit(cx: &mut App, change: impl FnOnce(&mut TelemetrySettings)) {
    let mut next = current(cx);
    change(&mut next);
    let error = [&next.traces_url, &next.metrics_url, &next.logs_url].into_iter().find_map(|u| validate(u).err());
    if !cx.has_global::<TelemetryModel>() {
        cx.set_global(TelemetryModel::default());
    }
    let model = cx.global_mut::<TelemetryModel>();
    model.settings = Some(next.clone());
    model.error = error.clone();
    model.save = None;
    if error.is_some() {
        cx.refresh_windows();
        return;
    }
    let Some(app) = app(cx) else { return };
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DELAY).await;
        let send = cx.update(|cx| app.update(cx, |app, cx| app.call(Command::Telemetry(TelemetryCommand::Set(next)), cx)));
        let result = send.await;
        cx.update(|cx| {
            let model = cx.global_mut::<TelemetryModel>();
            model.error = result.err();
            cx.refresh_windows();
        });
    });
    cx.global_mut::<TelemetryModel>().save = Some(task);
    cx.refresh_windows();
}

fn test(url: String, cx: &mut App) {
    let Some(app) = app(cx) else { return };
    cx.global_mut::<TelemetryModel>().checks.insert(url.clone(), Check::Running);
    let task = app.update(cx, |app, cx| app.call(Command::Telemetry(TelemetryCommand::Test { url: url.clone() }), cx));
    cx.spawn(async move |cx| {
        let check = match task.await {
            Ok(Reply::Telemetry(TelemetryReply::Check(check))) => Check::Done(check),
            Ok(_) => Check::Failed("The engine answered something unexpected.".into()),
            Err(e) => Check::Failed(e),
        };
        cx.update(|cx| {
            cx.global_mut::<TelemetryModel>().checks.insert(url, check);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The status line under the addresses: each tested one's answer.
fn status(cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let s = current(cx);
    let model = cx.try_global::<TelemetryModel>();
    let mut lines: Vec<AnyElement> = Vec::new();
    if let Some(error) = model.and_then(|m| m.error.clone()) {
        lines.push(div().text_xs().text_color(theme.danger).child(error).into_any_element());
    }
    for (name, url) in [("Traces", &s.traces_url), ("Metrics", &s.metrics_url), ("Logs", &s.logs_url)] {
        if url.is_empty() {
            continue;
        }
        let (text, color) = match model.and_then(|m| m.checks.get(url)) {
            None => ("Not checked".to_owned(), theme.muted_foreground),
            Some(Check::Running) => ("Checking…".to_owned(), theme.muted_foreground),
            Some(Check::Done(c)) if c.ok() => (c.label(), theme.success),
            Some(Check::Done(c)) => (c.label(), theme.danger),
            Some(Check::Failed(e)) => (e.clone(), theme.danger),
        };
        lines.push(div().text_xs().text_color(color).child(format!("{name}: {text}")).into_any_element());
    }
    v_flex().gap_1().children(lines).into_any_element()
}

pub(super) fn group() -> SettingGroup {
    let field = |placeholder: &'static str, get: fn(&TelemetrySettings) -> &String, set: fn(&mut TelemetrySettings, String)| {
        text_field(placeholder, false, move |cx| get(&current(cx)).clone(), move |v, cx| edit(cx, |s| set(s, v)))
            .default_value(SharedString::default())
    };
    SettingGroup::new()
        .title("Telemetry export")
        .description(
            "Send traces (a span per turn), metrics (turns, tokens and cost) and logs (failed turns and warnings) to \
             your own OpenTelemetry receiver over OTLP/HTTP. Nothing is sent while these are empty. Plain http:// \
             only reaches this computer; use https:// for anything else.",
        )
        .items([
            SettingItem::new("Traces", field("http://localhost:4318/v1/traces", |s| &s.traces_url, |s, v| s.traces_url = v))
                .keywords(["otlp", "opentelemetry", "otel", "traces", "spans", "telemetry"]),
            SettingItem::new("Metrics", field("http://localhost:4318/v1/metrics", |s| &s.metrics_url, |s, v| s.metrics_url = v))
                .keywords(["otlp", "opentelemetry", "otel", "metrics", "telemetry"]),
            SettingItem::new("Logs", field("http://localhost:4318/v1/logs", |s| &s.logs_url, |s, v| s.logs_url = v))
                .keywords(["otlp", "opentelemetry", "otel", "logs", "telemetry"]),
            SettingItem::new(
                "Check the receiver",
                SettingField::render(|_, _, cx| {
                    load(cx);
                    let urls: Vec<String> = {
                        let s = current(cx);
                        [s.traces_url, s.metrics_url, s.logs_url].into_iter().filter(|u| !u.is_empty() && validate(u).is_ok()).collect()
                    };
                    let none = urls.is_empty();
                    h_flex().gap_3().items_start().child(status(cx)).child(
                        Button::new("telemetry-test")
                            .outline()
                            .small()
                            .label("Test")
                            .disabled(none)
                            .on_click(move |_, _, cx| {
                                for url in &urls {
                                    test(url.clone(), cx);
                                }
                            }),
                    )
                }),
            )
            .description("Sends an empty export to each address and says how the receiver answered.")
            .keywords(["otlp", "test", "endpoint", "telemetry"]),
        ])
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[test]
    fn addresses_are_checked_as_the_engine_checks_them() {
        assert!(validate("").is_ok());
        assert!(validate(" http://localhost:4318/v1/traces ").is_ok());
        assert!(validate("http://collector.lan:4318/v1/traces").is_err());
        assert!(validate("https://otel.example.com/v1/logs").is_ok());
    }
}
