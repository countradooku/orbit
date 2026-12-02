//! The process monitor (Settings › Maintenance › Processes): the engine's
//! process tree with CPU and memory, the tree's recent history, and
//! Interrupt, Terminate or Kill for a process the engine started.
//!
//! It reads the tree every [`EVERY`] while it is open; the engine keeps
//! sampling a few minutes longer, so reopening it shows the history in
//! between.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::chart::BarChart;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

/// How often the open monitor reads the tree.
const EVERY: Duration = Duration::from_secs(2);
/// History bars shown: the last ten minutes at the engine's pace.
const BARS: usize = 120;

/// `12.5%` from tenths of a percent.
pub fn cpu_label(permille: u32) -> String {
    format!("{}.{}%", permille / 10, permille % 10)
}

/// `512 KB`, `81.2 MB`, `1.3 GB`.
pub fn memory_label(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 { format!("{value:.0} {}", UNITS[0]) } else { format!("{value:.1} {}", UNITS[unit]) }
}

/// Each process's depth in the tree (the engine is 0), in list order.
pub fn depths(processes: &[ProcessInfo]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::with_capacity(processes.len());
    for (ix, p) in processes.iter().enumerate() {
        let depth = p
            .parent
            .and_then(|parent| processes[..ix].iter().rposition(|q| q.pid == parent))
            .map_or(0, |at| out[at] + 1);
        out.push(depth);
    }
    out
}

pub struct ProcessMonitor {
    app: Entity<AppState>,
    report: Option<ProcessReport>,
    error: Option<String>,
    _poll: Task<()>,
}

impl ProcessMonitor {
    fn new(app: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            loop {
                let Ok(task) = this.update(cx, |this, cx| this.app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Processes), cx)))
                else {
                    return;
                };
                let result = task.await;
                let alive = this.update(cx, |this, cx| {
                    match result {
                        Ok(Reply::Host(HostReply::Processes(report))) => {
                            this.report = Some(report);
                            this.error = None;
                        }
                        Ok(_) => this.error = Some("This host’s engine is older and can’t list its processes.".into()),
                        Err(message) => this.error = Some(message),
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(EVERY).await;
            }
        });
        Self { app, report: None, error: None, _poll: poll }
    }

    fn signal(&self, pid: u32, signal: ProcessSignal, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.app.update(cx, |app, cx| app.call(Command::Host(HostCommand::Signal { pid, signal }), cx));
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            if let Err(message) = task.await {
                let _ = handle.update(cx, |_, window, cx| window.push_notification(crate::notify::error(message), cx));
            }
        })
        .detach();
    }

    fn render_history(&self, history: &[ResourceSample], cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let start = history.len().saturating_sub(BARS);
        let samples: Vec<ResourceSample> = history[start..].to_vec();
        let fill = theme.chart_2;
        div()
            .h(rems(6.))
            .w_full()
            .child(
                BarChart::new(samples)
                    .id("process-history")
                    .band(|s: &ResourceSample| SharedString::from(crate::format::timestamp(s.at_ms, now_ms())))
                    .value(|s: &ResourceSample| f64::from(s.cpu_permille) / 10.)
                    .fill(move |_, _, _, _| fill)
                    .corner_radii(Corners::all(px(1.)))
                    .value_axis(true)
                    .value_tick_count(3)
                    .value_tick_format(|v| format!("{v:.0}%"))
                    .band_tick_count(2)
                    .tooltip_value(|s: &ResourceSample, _| {
                        SharedString::from(format!(
                            "{} CPU · {} · {} processes",
                            cpu_label(s.cpu_permille),
                            memory_label(s.memory),
                            s.processes
                        ))
                    }),
            )
            .into_any_element()
    }
}

impl Render for ProcessMonitor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(report) = self.report.clone() else {
            let text = self.error.clone().unwrap_or_else(|| "Reading processes…".into());
            return v_flex().h(rems(20.)).items_center().justify_center().text_sm().text_color(theme.muted_foreground).child(text);
        };
        let total_cpu: u32 = report.processes.iter().map(|p| p.cpu_permille).sum();
        let total_memory: u64 = report.processes.iter().map(|p| p.memory).sum();
        let depths = depths(&report.processes);
        let summary = format!(
            "{} processes · {} CPU · {}",
            report.processes.len(),
            cpu_label(total_cpu),
            memory_label(total_memory)
        );
        let header = |text: &'static str| div().text_xs().text_color(theme.muted_foreground).child(text);
        let history = self.render_history(&report.history, cx);
        let entity = cx.entity().downgrade();
        let rows = report.processes.iter().zip(depths).map(|(p, depth)| {
            let pid = p.pid;
            let root = p.parent.is_none();
            let menu = entity.clone();
            let command = p.command.clone();
            h_flex()
                .id(SharedString::from(format!("process-{pid}")))
                .w_full()
                .gap_3()
                .py_1()
                .text_sm()
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(command.clone()).build(window, cx))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .pl(rems(depth.min(8) as f32))
                        .gap_2()
                        .child(div().truncate().child(if root { format!("{} (engine)", p.name) } else { p.name.clone() }))
                        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(p.command.clone())),
                )
                .child(div().w(rems(4.)).text_right().text_color(theme.muted_foreground).child(pid.to_string()))
                .child(div().w(rems(4.5)).text_right().child(cpu_label(p.cpu_permille)))
                .child(div().w(rems(5.5)).text_right().child(memory_label(p.memory)))
                .child(div().w(rems(2.)).child(if root {
                    div().into_any_element()
                } else {
                    Button::new(SharedString::from(format!("signal-{pid}")))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Ellipsis)
                        .tooltip("Send a signal")
                        .dropdown_menu(move |mut popup, _, _| {
                            for signal in ProcessSignal::ALL {
                                let menu = menu.clone();
                                popup = popup.item(PopupMenuItem::new(signal.label()).on_click(move |_, window, cx| {
                                    let _ = menu.update(cx, |this, cx| this.signal(pid, signal, window, cx));
                                }));
                            }
                            popup
                        })
                        .into_any_element()
                }))
        });
        v_flex()
            .gap_3()
            .child(div().text_sm().child(summary))
            .child(history)
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .pb_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().flex_1().child(header("Process")))
                    .child(div().w(rems(4.)).text_right().child(header("PID")))
                    .child(div().w(rems(4.5)).text_right().child(header("CPU")))
                    .child(div().w(rems(5.5)).text_right().child(header("Memory")))
                    .child(div().w(rems(2.))),
            )
            .child(div().id("process-rows").max_h(rems(22.)).overflow_y_scrollbar().child(v_flex().children(rows)))
            .children(self.error.clone().map(|e| div().text_xs().text_color(theme.danger).child(e)))
    }
}

/// Opens the monitor in a dialog.
pub fn open(app: Entity<AppState>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| ProcessMonitor::new(app, cx));
    crate::ui::open_dialog(window, cx, move |dialog, _, _| dialog.title("Processes").w(px(760.)).child(view.clone()));
}

#[cfg(test)]
mod tests {
    use super::{cpu_label, depths, memory_label};
    use orbit_proto::ProcessInfo;

    #[test]
    fn labels_and_depths_read_plainly() {
        assert_eq!(cpu_label(1234), "123.4%");
        assert_eq!(cpu_label(0), "0.0%");
        assert_eq!(memory_label(512 * 1024), "512 KB");
        assert_eq!(memory_label(81 * 1024 * 1024 + 300 * 1024), "81.3 MB");
        let p = |pid, parent| ProcessInfo { pid, parent, ..Default::default() };
        let list = [p(1, None), p(5, Some(1)), p(6, Some(5)), p(7, Some(1)), p(9, Some(42))];
        assert_eq!(depths(&list), [0, 1, 2, 1, 0]);
    }
}
