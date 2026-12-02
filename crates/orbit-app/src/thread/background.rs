//! Work that goes on after its turn ended: subagents and commands the
//! agent left running in the background. A strip over the composer counts
//! them and opens into a list; each opens its transcript or its output.
//! When one finishes, the engine wakes the agent with its result (a turn
//! the agent starts by itself).

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;
use crate::format;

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

    use super::{jobs, summary};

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
}
