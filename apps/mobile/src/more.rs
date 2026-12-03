//! The More tab and its pages: workflows and schedules (the run feed with
//! what needs you first, answered, paused, resumed and cancelled in place;
//! workflows to start; schedules to run now or pause) and usage (each
//! account's limit windows, then tokens and cost by day, model and
//! project). Devices (the computer's simulators and emulators) live in
//! `devices.rs`.
//!
//! Each list is keyed by its rows' content, so a row that changes is
//! drawn again and the others stay.

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::{AccountRow, ScheduleRow, UsageLine, UsageSummary, WorkflowDefRow, WorkflowRunRow, cost_label, tokens_label};

use crate::store::{Route, Store};
use crate::ui::{Tone, button, caption, card, section_title, text_button};

/// A row of the More tab that opens a page.
fn link(label: &'static str, detail: impl Fn() -> String + 'static, route: Route) -> impl IntoElement {
    let store = Store::get();
    view()
        .role(AccessibilityRole::Button)
        .label(label)
        .flex_row()
        .items_center()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(move || theme().border)
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.7))
        .on_press(move || store.push(route.clone()))
        .child(text(label).flex_1().text_size(px(16.0)).text_color(move || theme().foreground))
        .child(caption(detail))
}

/// The More tab.
pub fn more_view() -> impl IntoElement {
    let store = Store::get();
    scroll().flex_1().child(
        view()
            .child(link(
                "Workflows",
                move || {
                    let waiting = store.workflow_runs.with(|r| r.iter().filter(|r| r.needs_you).count());
                    if waiting > 0 { format!("{waiting} need you") } else { String::new() }
                },
                Route::Workflows,
            ))
            .child(link("Pull requests", String::new, Route::PullRequests))
            .child(link("Issues", String::new, Route::Issues))
            .child(link("Usage", String::new, Route::Usage))
            .child(link("Devices", String::new, Route::Devices))
            .child(link(
                "Preview",
                move || {
                    let open = store.core().map_or(0, |core| core.preview_forwards().len());
                    if open > 0 { format!("{open} open") } else { String::new() }
                },
                Route::Previews,
            ))
            .child(link(
                "Dictation",
                || if crate::dictation::engine().is_host() { "On the computer".to_owned() } else { "On this phone".to_owned() },
                Route::Dictation,
            ))
            .child(link("Diagnostics", String::new, Route::Diagnostics))
            .child(
                view()
                    .role(AccessibilityRole::Button)
                    .label("Keyboard shortcuts")
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(move || theme().border)
                    .hover(|s| s.bg(move || theme().accent))
                    .active(|s| s.opacity(0.7))
                    .on_press(move || store.shortcuts_open.set(true))
                    .child(text("Keyboard shortcuts").text_size(px(16.0)).text_color(move || theme().foreground)),
            ),
    )
}

/// Workflows and schedules.
pub fn workflows_view() -> impl IntoElement {
    let store = Store::get();
    store.refresh_workflows();
    if let Some(core) = store.core() {
        spawn(async move {
            if core.refresh_workflows().await.is_ok() {
                store.refresh_workflows();
            }
        });
    }
    scroll().flex_1().child(
        view()
            .pb_6()
            .child(section_title("Runs"))
            .child(when(move || store.workflow_runs.with(Vec::is_empty), || caption("No workflow has run yet.").px_4()))
            .child(each(move || store.workflow_runs.get(), |r: &WorkflowRunRow| format!("{}:{}:{}", r.id, r.status, r.updated_ms), |run, _| run_card(run.get_untracked())))
            .child(section_title("Start"))
            .child(when(move || store.workflow_defs.with(Vec::is_empty), || caption("No workflows on the computer.").px_4()))
            .child(each(move || store.workflow_defs.get(), |d: &WorkflowDefRow| format!("{d:?}"), |def, _| def_row(def.get_untracked())))
            .child(section_title("Schedules"))
            .child(when(move || store.schedules.with(Vec::is_empty), || caption("No schedules.").px_4()))
            .child(each(move || store.schedules.get(), |s: &ScheduleRow| format!("{s:?}"), |s, _| schedule_row(s.get_untracked()))),
    )
}

fn run_card(run: WorkflowRunRow) -> impl IntoElement {
    let store = Store::get();
    let id = run.id;
    let core = move || store.core();
    let reply = signal(String::new());
    let mut status = run.status.clone();
    if !run.reason.is_empty() {
        status = format!("{status}: {}", run.reason);
    }
    let steps = run.steps.iter().map(|s| format!("{} · {}", s.id, s.status)).collect::<Vec<_>>().join("\n");
    card()
        .mx_3()
        .mt_2()
        .test_id("workflow-run")
        .child(text(run.title.clone()).font_weight(FontWeight::SEMIBOLD).text_size(px(16.0)).text_color(move || theme().card_foreground))
        .child(caption(SharedString::from(status)))
        .child((!steps.is_empty()).then(|| caption(SharedString::from(steps))))
        .child(run.question.clone().map(|q| {
            let free = q.choices.is_empty();
            view()
                .gap_2()
                .child(text(q.title.clone()).text_size(px(15.0)).text_color(move || theme().card_foreground))
                .child(
                    q.choices
                        .into_iter()
                        .map(|choice| {
                            let answer = choice.clone();
                            button(choice, Tone::Secondary, || true, move || {
                                if let Some(core) = core() {
                                    core.answer_workflow(id, answer.clone());
                                }
                            })
                        })
                        .collect::<Vec<_>>(),
                )
                .child(free.then(|| {
                    view()
                        .gap_2()
                        .child(
                            nsh_base::input()
                                .label("Your answer")
                                .placeholder("Your answer")
                                .value(move || reply.get())
                                .on_change(move |t: &str| reply.set(t.to_owned()))
                                .px_3()
                                .py(px(8.0))
                                .border_1()
                                .rounded(move || theme().radius)
                                .border_color(move || theme().input)
                                .text_color(move || theme().foreground),
                        )
                        .child(button("Answer", Tone::Primary, move || !reply.with(|r| r.trim().is_empty()), move || {
                            if let Some(core) = core() {
                                core.answer_workflow(id, reply.get_untracked().trim().to_owned());
                            }
                        }))
                }))
        }))
        .child(run.open.then(|| {
            view()
                .flex_row()
                .flex_wrap()
                .child(match (run.paused, run.question.is_some()) {
                    (true, _) => text_button("Resume", move || {
                        if let Some(core) = core() {
                            core.resume_workflow(id);
                        }
                    })
                    .into_element(),
                    (false, false) => text_button("Pause", move || {
                        if let Some(core) = core() {
                            core.pause_workflow(id);
                        }
                    })
                    .into_element(),
                    (false, true) => view().into_element(),
                })
                .child(text_button("Cancel run", move || {
                    if let Some(core) = core() {
                        core.cancel_workflow(id);
                    }
                }))
        }))
        .child(
            run.steps
                .iter()
                .filter_map(|s| s.thread.map(|t| (s.id.clone(), t)))
                .map(|(step, thread)| text_button(format!("Open {step}"), move || store.push(Route::Thread(thread))))
                .collect::<Vec<_>>(),
        )
}

fn def_row(def: WorkflowDefRow) -> impl IntoElement {
    let store = Store::get();
    let name = def.name.clone();
    let broken = !def.error.is_empty();
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(move || theme().border)
        .child(
            view()
                .flex_1()
                .child(text(def.title.clone()).text_size(px(15.0)).text_color(move || theme().foreground))
                .child(caption(SharedString::from(if broken { def.error.clone() } else { def.description.clone() }))),
        )
        .child((!broken).then(|| {
            text_button(format!("Start {}", def.title), move || {
                let Some(core) = store.core() else { return };
                let name = name.clone();
                spawn(async move {
                    match core.start_workflow(name, String::new()).await {
                        Ok(_) => store.say("Started the workflow"),
                        Err(e) => store.say(e.message),
                    }
                });
            })
        }))
}

fn when_label(ms: u64) -> String {
    let now = nsh_core::time::unix_ms() as u64;
    let minutes = ms.saturating_sub(now) / 60_000;
    match minutes {
        0 => "next run any moment".into(),
        m if m < 60 => format!("next in {m} min"),
        m if m < 48 * 60 => format!("next in {} h", m / 60),
        m => format!("next in {} days", m / (24 * 60)),
    }
}

fn schedule_row(row: ScheduleRow) -> impl IntoElement {
    let store = Store::get();
    let id = row.id;
    let paused = row.paused;
    let mut detail = Vec::new();
    if paused {
        detail.push("paused".to_owned());
    } else if let Some(next) = row.next_ms {
        detail.push(when_label(next));
    }
    if !row.last.is_empty() {
        detail.push(format!("last {}", row.last));
    }
    view()
        .px_4()
        .py_2()
        .gap_1()
        .border_b_1()
        .border_color(move || theme().border)
        .child(text(row.name.clone()).text_size(px(15.0)).text_color(move || theme().foreground))
        .child(caption(SharedString::from(detail.join(" · "))))
        .child(
            view()
                .flex_row()
                .child(text_button(format!("Run {} now", row.name), move || {
                    if let Some(core) = store.core() {
                        core.run_schedule_now(id);
                    }
                }))
                .child(text_button(if paused { "Resume schedule" } else { "Pause schedule" }, move || {
                    if let Some(core) = store.core() {
                        core.pause_schedule(id, !paused);
                    }
                }))
                .child(row.last_thread.map(|thread| text_button("Open last run", move || store.push(Route::Thread(thread))))),
        )
}

/// The usage page: limits, then the last week's tokens and cost.
pub fn usage_view() -> impl IntoElement {
    let store = Store::get();
    let summary = signal(None::<UsageSummary>);
    let error = signal(None::<String>);
    store.refresh_usage();
    if let Some(core) = store.core() {
        core.refresh_usage();
        spawn(async move {
            match core.usage_summary(7).await {
                Ok(s) => summary.set(Some(s)),
                Err(e) => error.set(Some(e.message)),
            }
        });
    }
    scroll().flex_1().child(
        view()
            .pb_6()
            .child(section_title("Limits"))
            .child(when(move || store.usage.with(Vec::is_empty), || caption("No account on the computer reports limits.").px_4()))
            .child(each(move || store.usage.get(), |a: &AccountRow| format!("{a:?}"), |a, _| account_card(a.get_untracked())))
            .child(section_title("Last 7 days"))
            .child(when(move || error.with(Option::is_some), move || caption(move || error.get().unwrap_or_default()).px_4()))
            .child(dynamic(move || match summary.get() {
                None => caption("Reading usage…").px_4().into_element(),
                Some(s) => view()
                    .child(usage_line(&s.total))
                    .child(section_title("By day"))
                    .child(s.days.iter().filter(|d| d.turns > 0).map(usage_line).collect::<Vec<_>>())
                    .child(section_title("By model"))
                    .child(s.models.iter().map(usage_line).collect::<Vec<_>>())
                    .child(section_title("By project"))
                    .child(s.projects.iter().map(usage_line).collect::<Vec<_>>())
                    .into_element(),
            })),
    )
}

fn usage_line(line: &UsageLine) -> impl IntoElement + use<> {
    view()
        .flex_row()
        .px_4()
        .py_2()
        .gap_2()
        .child(text(line.label.clone()).flex_1().text_size(px(15.0)).text_color(move || theme().foreground))
        .child(caption(SharedString::from(format!("{} · {}", tokens_label(line.tokens), cost_label(line.cost_micros)))))
}

fn account_card(account: AccountRow) -> impl IntoElement {
    let title = if account.plan.is_empty() { account.name.clone() } else { format!("{} · {}", account.name, account.plan) };
    card()
        .mx_3()
        .mt_2()
        .child(text(title).font_weight(FontWeight::SEMIBOLD).text_color(move || theme().card_foreground))
        .child((!account.problem.is_empty()).then(|| caption(SharedString::from(account.problem.clone()))))
        .child(account.limited.then(|| caption("Limited until a window resets").text_color(move || theme().destructive)))
        .child(
            account
                .windows
                .iter()
                .map(|w| {
                    let used = w.used.clamp(0.0, 1.0);
                    let mut detail = format!("{}% used", (used * 100.0).round() as u32);
                    if let Some(out) = w.runs_out_ms {
                        detail.push_str(&format!(" · runs out {}", clock(out)));
                    } else if w.resets_ms > 0 {
                        detail.push_str(&format!(" · resets {}", clock(w.resets_ms)));
                    }
                    let refused = w.refused;
                    view()
                        .gap_1()
                        .child(view().flex_row().child(text(w.label.clone()).flex_1().text_size(px(14.0)).text_color(move || theme().card_foreground)).child(caption(SharedString::from(detail))))
                        .child(
                            view().h(px(6.0)).rounded(px(3.0)).bg(move || theme().muted).child(
                                view()
                                    .h_full()
                                    .w(relative(used))
                                    .rounded(px(3.0))
                                    .bg(move || if refused || used > 0.9 { theme().destructive } else { theme().primary }),
                            ),
                        )
                })
                .collect::<Vec<_>>(),
        )
}

/// "in 2 h 5 min", from now.
fn clock(ms: u64) -> String {
    let now = nsh_core::time::unix_ms() as u64;
    let minutes = ms.saturating_sub(now) / 60_000;
    match minutes {
        0 => "now".into(),
        m if m < 60 => format!("in {m} min"),
        m if m < 48 * 60 => format!("in {} h {} min", m / 60, m % 60),
        m => format!("in {} days", m / (24 * 60)),
    }
}
