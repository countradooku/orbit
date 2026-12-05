//! Work that goes on after its turn ended: subagents and commands the
//! agent left running in the background. A strip over the composer counts
//! them and opens into a list; each opens its transcript or its output.
//! When one finishes, the engine wakes the agent with its result (a turn
//! the agent starts by itself).

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;
use crate::format;
use crate::ui::NamedTooltip as _;

/// One piece of background work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub item: ItemId,
    pub kind: ToolKind,
    pub title: String,
    pub started_ms: u64,
}

/// Steps still running in turns that already ended, oldest first.
pub fn jobs(items: &[Item], ended_turns: &HashSet<u32>) -> Vec<Job> {
    items
        .iter()
        .filter(|i| i.status == ItemStatus::Streaming && ended_turns.contains(&i.turn))
        .filter_map(|i| match &i.body {
            ItemBody::Tool(call) => Some(Job {
                item: i.id,
                kind: call.kind,
                title: if call.title.is_empty() { call.name.clone() } else { call.title.clone() },
                started_ms: i.id.created_ms(),
            }),
            _ => None,
        })
        .collect()
}

/// Where a task stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Done,
    Failed,
    Stopped,
}

impl TaskState {
    pub fn label(self) -> &'static str {
        match self {
            TaskState::Running => "Running",
            TaskState::Done => "Done",
            TaskState::Failed => "Failed",
            TaskState::Stopped => "Stopped",
        }
    }
}

/// One entry of the Tasks pane: a subagent or a background command, and
/// where it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub job: Job,
    pub state: TaskState,
}

/// A command the agent asked to run in the background (Claude Code's
/// `run_in_background`).
fn backgrounded(call: &ToolCall) -> bool {
    serde_json::from_str::<serde_json::Value>(&call.input).ok().and_then(|v| v.get("run_in_background")?.as_bool()).unwrap_or(false)
}

/// The thread's subagents and background commands, for the Tasks pane:
/// those still running first, oldest first, then the finished ones, newest
/// first. A step still running after its turn ended counts too.
pub fn tasks(items: &[Item], ended_turns: &HashSet<u32>) -> Vec<Task> {
    let (mut running, mut finished) = (Vec::new(), Vec::new());
    for i in items {
        let ItemBody::Tool(call) = &i.body else { continue };
        let left_running = i.status == ItemStatus::Streaming && ended_turns.contains(&i.turn);
        if !(call.kind == ToolKind::Task || backgrounded(call) || left_running) {
            continue;
        }
        let state = match i.status {
            ItemStatus::Streaming => TaskState::Running,
            ItemStatus::Failed => TaskState::Failed,
            ItemStatus::Cancelled => TaskState::Stopped,
            _ if call.exit_code.is_some_and(|c| c != 0) => TaskState::Failed,
            _ => TaskState::Done,
        };
        let job = Job {
            item: i.id,
            kind: call.kind,
            title: if call.title.is_empty() { call.name.clone() } else { call.title.clone() },
            started_ms: i.id.created_ms(),
        };
        if state == TaskState::Running { running.push(Task { job, state }) } else { finished.push(Task { job, state }) }
    }
    finished.reverse();
    running.extend(finished);
    running
}

/// `2 running · 3 finished`, for the header button's tooltip and the pane.
pub fn tally(tasks: &[Task]) -> (usize, usize) {
    let running = tasks.iter().filter(|t| t.state == TaskState::Running).count();
    (running, tasks.len() - running)
}

/// `2 subagents and 1 command running in the background`.
pub fn summary(jobs: &[Job]) -> String {
    let subagents = jobs.iter().filter(|j| j.kind == ToolKind::Task).count();
    let commands = jobs.iter().filter(|j| j.kind == ToolKind::Command).count();
    let other = jobs.len() - subagents - commands;
    let mut parts = Vec::new();
    let mut part = |n: usize, one: &str, many: &str| {
        if n > 0 {
            parts.push(format!("{n} {}", if n == 1 { one } else { many }));
        }
    };
    part(subagents, "subagent", "subagents");
    part(commands, "command", "commands");
    part(other, "step", "steps");
    let list = match parts.len() {
        0 => return String::new(),
        1 => parts[0].clone(),
        _ => format!("{} and {}", parts[..parts.len() - 1].join(", "), parts[parts.len() - 1]),
    };
    format!("{list} running in the background")
}

impl ThreadView {
    /// The Tasks pane: every subagent and background command of the
    /// thread, running ones first; each opens its transcript or output.
    pub(super) fn render_tasks(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let tasks = {
            let state = self.app.read(cx).state();
            state.timeline(self.id).map(|t| tasks(t.items(), &self.ended_turns)).unwrap_or_default()
        };
        if tasks.is_empty() {
            return v_flex()
                .gap_1()
                .child(div().text_sm().child("No tasks yet"))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Subagents and commands the agent runs in the background show here while they work and after they finish."),
                )
                .into_any_element();
        }
        let now = now_ms();
        let view = cx.weak_entity();
        let can_stop = self.stops_tasks(cx);
        let mut stops: std::collections::HashMap<ItemId, AnyElement> = tasks
            .iter()
            .filter(|t| can_stop && t.state == TaskState::Running)
            .map(|t| (t.job.item, self.stop_control(("task-stop", t.job.item.0), t.job.item, &theme, cx)))
            .collect();
        let (running, finished): (Vec<Task>, Vec<Task>) = tasks.into_iter().partition(|t| t.state == TaskState::Running);
        let mut section = |label: &'static str, list: Vec<Task>, window: &mut Window| {
            (!list.is_empty()).then(|| {
                v_flex()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .h_6()
                            .gap_1()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(label)
                            .child(div().font_weight(FontWeight::NORMAL).child(list.len().to_string())),
                    )
                    .children(list.into_iter().map(|task| {
                        let (view, item, kind, state) = (view.clone(), task.job.item, task.job.kind, task.state);
                        let icon: Icon = match kind {
                            ToolKind::Task => IconName::Bot.into(),
                            ToolKind::Command => Lucide::Terminal.into(),
                            _ => Lucide::Wrench.into(),
                        };
                        super::details::link(format!("task-{}", item.0), icon, task.job.title.clone(), &theme, window, cx, move |window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if kind == ToolKind::Task {
                                    this.open_subagent(item, window, cx);
                                } else {
                                    super::inspector::open(this.app.clone(), this.id, item, false, window, cx);
                                }
                            });
                        })
                        .map(|row| match state {
                            TaskState::Running => row
                                .child(super::worklog::spinner(("task-spin", item.0), &theme))
                                .child(super::details::note(format::duration(now.saturating_sub(task.job.started_ms) / 1000 * 1000), &theme))
                                .children(stops.remove(&item)),
                            TaskState::Failed => row.child(div().flex_none().text_xs().text_color(theme.danger).child(state.label())),
                            _ => row.child(super::details::note(state.label(), &theme)),
                        })
                    }))
            })
        };
        let running = section("Running", running, window);
        let finished = section("Finished", finished, window);
        v_flex().gap_4().children(running).children(finished).into_any_element()
    }

    /// The header's Tasks button: a spinner and how many run while any
    /// does, the list icon otherwise; absent while the thread has none.
    pub(super) fn tasks_button(&self, compact: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tasks = {
            let state = self.app.read(cx).state();
            tasks(state.timeline(self.id)?.items(), &self.ended_turns)
        };
        if tasks.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let (running, finished) = tally(&tasks);
        let tip = match (running, finished) {
            (0, n) => format!("Tasks · {n} finished"),
            (r, 0) => format!("Tasks · {r} running"),
            (r, n) => format!("Tasks · {r} running, {n} finished"),
        };
        let button = Button::new("tasks")
            .ghost()
            .small()
            .selected(self.right.showing(&super::right_panel::Surface::Tasks))
            .tooltip(tip)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_tasks(window, cx)));
        Some(
            if running > 0 {
                button
                    .child(h_flex().gap_1p5().child(super::worklog::spinner("tasks-spin", &theme)).child(if compact {
                        running.to_string()
                    } else {
                        format!("{running} running")
                    }))
            } else {
                button.icon(Icon::new(Lucide::ListTodo))
            }
            .into_any_element(),
        )
    }

    /// Whether the thread's agent can stop one task on its own.
    fn stops_tasks(&self, cx: &App) -> bool {
        self.app.read(cx).state().threads.get(&self.id).is_some_and(|t| t.config.provider.stops_tasks())
    }

    /// Asks the agent to stop one running task; it reads Stopping… until
    /// the agent says it ended.
    pub(super) fn stop_task(&mut self, item: ItemId, window: &mut Window, cx: &mut Context<Self>) {
        self.stopping_tasks.insert(item);
        let task = self.app.update(cx, |app, cx| app.call(Command::StopTask { thread: self.id, item }, cx));
        // Refused: the button comes back, with the reason.
        cx.spawn_in(window, async move |this, cx| {
            if let Err(message) = task.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    use gpui_kit::component::WindowExt as _;
                    this.stopping_tasks.remove(&item);
                    window.push_notification(crate::notify::error(message), cx);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// The Stop control of a running task: a button, or "Stopping…" once
    /// pressed.
    fn stop_control(&self, id: impl Into<ElementId>, item: ItemId, theme: &gpui_kit::component::Theme, cx: &mut Context<Self>) -> AnyElement {
        if self.stopping_tasks.contains(&item) {
            return div().flex_none().text_xs().text_color(theme.muted_foreground).child("Stopping…").into_any_element();
        }
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(Icon::new(Lucide::Square))
            .named_tooltip("Stop this task")
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.stop_task(item, window, cx);
            }))
            .into_any_element()
    }

    /// Shows the Tasks pane, or closes it when it is showing.
    pub(super) fn toggle_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use super::right_panel::Surface;
        if self.right.showing(&Surface::Tasks) {
            let gone = self.right.close_surface(&Surface::Tasks);
            self.closed_surfaces(gone, window, cx);
        } else {
            self.open_surface(Surface::Tasks, window, cx);
        }
    }

    /// The strip, when anything runs in the background.
    pub(super) fn render_background(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let jobs = {
            let state = self.app.read(cx).state();
            jobs(state.timeline(self.id)?.items(), &self.ended_turns)
        };
        if jobs.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let open = self.background_open;
        let now = now_ms();
        let mut stops: std::collections::HashMap<ItemId, AnyElement> = if open && self.stops_tasks(cx) {
            jobs.iter().map(|j| (j.item, self.stop_control(("background-stop", j.item.0), j.item, &theme, cx))).collect()
        } else {
            Default::default()
        };
        Some(
            v_flex()
                .id("background-work")
                .w_full()
                .mb_1()
                .px_3()
                .py_1p5()
                .gap_1()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted.opacity(0.35))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(
                    h_flex()
                        .id("background-toggle")
                        .gap_2()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.background_open = !this.background_open;
                            cx.notify();
                        }))
                        .child(super::worklog::spinner("background-spin", &theme))
                        .child(div().flex_1().min_w_0().truncate().child(summary(&jobs)))
                        .child(Icon::new(if open { IconName::ChevronUp } else { IconName::ChevronDown }).xsmall()),
                )
                .when(open, |el| {
                    el.children(jobs.into_iter().map(|job| {
                        let item = job.item;
                        let icon = match job.kind {
                            ToolKind::Task => Icon::new(IconName::Bot),
                            ToolKind::Command => Icon::new(Lucide::Terminal),
                            _ => Icon::new(Lucide::Wrench),
                        };
                        h_flex()
                            .gap_2()
                            .pl_1()
                            .child(icon.xsmall())
                            .child(div().flex_1().min_w_0().truncate().text_color(theme.foreground).child(job.title))
                            .child(format::duration(now.saturating_sub(job.started_ms) / 1000 * 1000))
                            .children(stops.remove(&item))
                            .child(
                                Button::new(("background-open", item.0))
                                    .ghost()
                                    .xsmall()
                                    .label("Open")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if job.kind == ToolKind::Task {
                                            this.open_subagent(item, window, cx);
                                        } else {
                                            super::inspector::open(this.app.clone(), this.id, item, false, window, cx);
                                        }
                                    })),
                            )
                    }))
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use orbit_proto::*;

    use super::{TaskState, jobs, summary, tally, tasks};

    fn tool(id: u64, turn: u32, kind: ToolKind, status: ItemStatus) -> Item {
        let call = ToolCall {
            call_id: String::new(),
            kind,
            name: "Bash".into(),
            title: format!("job {id}"),
            input: String::new(),
            output: String::new(),
            output_blob: None,
            exit_code: None,
            files: Vec::new(),
        };
        Item { id: ItemId(id), turn, status, body: ItemBody::Tool(call) }
    }

    #[test]
    fn background_work_is_what_still_runs_after_its_turn() {
        let items = vec![
            tool(1, 1, ToolKind::Task, ItemStatus::Streaming),
            tool(2, 1, ToolKind::Command, ItemStatus::Streaming),
            tool(3, 1, ToolKind::Command, ItemStatus::Done),
            tool(4, 2, ToolKind::Task, ItemStatus::Streaming),
        ];
        let ended: HashSet<u32> = [1].into();
        let found = jobs(&items, &ended);
        assert_eq!(found.iter().map(|j| j.item).collect::<Vec<_>>(), vec![ItemId(1), ItemId(2)], "turn 2 still runs: not background");
        assert_eq!(summary(&found), "1 subagent and 1 command running in the background");
        let three = vec![
            tool(1, 1, ToolKind::Task, ItemStatus::Streaming),
            tool(2, 1, ToolKind::Task, ItemStatus::Streaming),
            tool(3, 1, ToolKind::Command, ItemStatus::Streaming),
            tool(5, 1, ToolKind::Mcp, ItemStatus::Streaming),
        ];
        assert_eq!(summary(&jobs(&three, &ended)), "2 subagents, 1 command and 1 step running in the background");
        assert_eq!(summary(&[]), "");
    }

    #[test]
    fn tasks_are_subagents_and_background_commands_running_first() {
        let mut background = tool(3, 1, ToolKind::Command, ItemStatus::Done);
        if let ItemBody::Tool(call) = &mut background.body {
            call.input = r#"{"command":"npm run dev","run_in_background":true}"#.into();
        }
        let mut failed = tool(6, 2, ToolKind::Command, ItemStatus::Done);
        if let ItemBody::Tool(call) = &mut failed.body {
            call.input = r#"{"command":"cargo test","run_in_background":true}"#.into();
            call.exit_code = Some(101);
        }
        let items = vec![
            tool(1, 1, ToolKind::Task, ItemStatus::Done),
            tool(2, 1, ToolKind::Command, ItemStatus::Done),
            background,
            tool(4, 2, ToolKind::Task, ItemStatus::Streaming),
            tool(5, 2, ToolKind::Task, ItemStatus::Cancelled),
            failed,
        ];
        let found = tasks(&items, &HashSet::new());
        let order: Vec<(u64, TaskState)> = found.iter().map(|t| (t.job.item.0, t.state)).collect();
        assert_eq!(
            order,
            vec![(4, TaskState::Running), (6, TaskState::Failed), (5, TaskState::Stopped), (3, TaskState::Done), (1, TaskState::Done)],
            "a foreground command is no task; running first, then the newest finished"
        );
        assert_eq!(tally(&found), (1, 4));
        let left = vec![tool(7, 1, ToolKind::Command, ItemStatus::Streaming)];
        assert_eq!(tasks(&left, &[1].into()).len(), 1, "a step still running after its turn is a task");
        assert!(tasks(&left, &HashSet::new()).is_empty(), "while its turn runs it is just a step");
    }
}
