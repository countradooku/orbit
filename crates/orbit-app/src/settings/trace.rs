//! Settings › Data & Privacy › Trace diagnostics: the engine's latest and
//! most common failures, slowest spans, top span names, and recent
//! warnings and errors with each failure's logs (`TelemetryCommand::Summary`,
//! the same as `orbit trace summary`). Read when the page shows and on
//! Refresh; nothing here leaves the computer.

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::kit::{SettingField, SettingGroup, SettingItem};

/// Rows per list.
const LIMIT: u32 = 8;

#[derive(Default)]
struct TraceModel {
    summary: Option<TraceSummary>,
    loading: bool,
    error: Option<String>,
}

impl Global for TraceModel {}

fn app(cx: &App) -> Option<Entity<crate::app_state::AppState>> {
    cx.try_global::<super::SettingsModel>().map(|m| m.app().clone())
}

fn load(force: bool, cx: &mut App) {
    let model = cx.default_global::<TraceModel>();
    if model.loading || (model.summary.is_some() && !force) {
        return;
    }
    model.loading = true;
    let Some(app) = app(cx) else { return };
    let task = app.update(cx, |app, cx| app.call(Command::Telemetry(TelemetryCommand::Summary { since_ms: 0, limit: LIMIT }), cx));
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let model = cx.global_mut::<TraceModel>();
            model.loading = false;
            match result {
                Ok(Reply::Telemetry(TelemetryReply::Summary(s))) => {
                    model.summary = Some(*s);
                    model.error = None;
                }
                Ok(_) => model.error = Some("This host’s engine is older and can’t summarize traces.".into()),
                Err(e) => model.error = Some(e),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn seconds(ms: u64) -> String {
    if ms >= 60_000 { format!("{}m {:02}s", ms / 60_000, (ms / 1000) % 60) } else { format!("{:.1}s", ms as f64 / 1000.) }
}

fn section(title: &'static str, rows: Vec<AnyElement>, cx: &App) -> Option<AnyElement> {
    (!rows.is_empty()).then(|| {
        v_flex()
            .gap_1()
            .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(cx.theme().muted_foreground).child(title))
            .children(rows)
            .into_any_element()
    })
}

fn line(text: String, _: &App) -> AnyElement {
    div().text_sm().truncate().child(text).into_any_element()
}

fn detail(text: String, cx: &App) -> AnyElement {
    div().pl_4().text_xs().text_color(cx.theme().muted_foreground).truncate().child(text).into_any_element()
}

fn title_of(app: &Entity<crate::app_state::AppState>, thread: ThreadId, cx: &App) -> String {
    app.read(cx).state().threads.get(&thread).map_or_else(|| thread.to_string(), |t| crate::thread::display_title(t).to_owned())
}

fn render(cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let model = cx.try_global::<TraceModel>();
    if let Some(error) = model.and_then(|m| m.error.clone()) {
        return div().text_sm().text_color(theme.danger).child(error).into_any_element();
    }
    let Some(s) = model.and_then(|m| m.summary.clone()) else {
        return div().text_sm().text_color(theme.muted_foreground).child("Reading…").into_any_element();
    };
    if s.spans == 0 && s.recent_logs.is_empty() {
        return div()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child("No turns have finished since the engine started.")
            .into_any_element();
    }
    let Some(app) = app(cx) else { return div().into_any_element() };
    let mut failures = Vec::new();
    for f in &s.latest_failures {
        failures.push(line(format!("{} · turn {} · {}", title_of(&app, f.thread, cx), f.turn, f.error.clone().unwrap_or_default()), cx));
        for log in f.logs.iter().take(3) {
            failures.push(detail(log.clone(), cx));
        }
    }
    let common = s.common_failures.iter().map(|(m, n)| line(format!("{n}× {m}"), cx)).collect();
    let slowest = s.slowest.iter().map(|sp| line(format!("{} · {} · {} turn {}", seconds(sp.duration_ms), sp.name, title_of(&app, sp.thread, cx), sp.turn), cx)).collect();
    let names = s
        .top_names
        .iter()
        .map(|n| line(format!("{}× {} · average {}, slowest {}, {} failed", n.count, n.name, seconds(n.average_ms), seconds(n.slowest_ms), n.failures), cx))
        .collect();
    let logs = s
        .recent_logs
        .iter()
        .map(|l| {
            let place = l.thread.map(|t| format!(" · {}", title_of(&app, t, cx))).unwrap_or_default();
            h_flex()
                .gap_2()
                .text_sm()
                .child(div().text_color(if l.error { theme.danger } else { theme.warning }).child(if l.error { "Error" } else { "Warning" }))
                .child(div().min_w_0().truncate().child(format!("{}{place}", l.text)))
                .into_any_element()
        })
        .collect();
    v_flex()
        .w_full()
        .gap_3()
        .child(div().text_sm().child(format!("{} turns, {} failed, since the engine started.", s.spans, s.failures)))
        .children(section("Latest failures", failures, cx))
        .children(section("Most common failures", common, cx))
        .children(section("Slowest spans", slowest, cx))
        .children(section("Top span names", names, cx))
        .children(section("Recent warnings and errors", logs, cx))
        .into_any_element()
}

pub(super) fn group() -> SettingGroup {
    SettingGroup::new()
        .title("Trace diagnostics")
        .description("What went wrong and what was slow, from the engine’s own spans (one per finished turn) and warnings, kept in memory since it started. `orbit trace summary` prints the same.")
        .item(
            SettingItem::new(
                "Summary",
                SettingField::<SharedString>::render(|_, _, cx| {
                    load(false, cx);
                    let loading = cx.try_global::<TraceModel>().is_some_and(|m| m.loading);
                    v_flex()
                        .w_full()
                        .gap_2()
                        .child(render(cx))
                        .child(
                            h_flex().child(
                                Button::new("trace-refresh")
                                    .outline()
                                    .small()
                                    .label("Refresh")
                                    .loading(loading)
                                    .on_click(|_, _, cx| load(true, cx)),
                            ),
                        )
                }),
            )
            .layout(Axis::Vertical)
            .keywords(["trace", "spans", "failures", "slow", "errors", "warnings", "diagnostics", "logs"]),
        )
}
