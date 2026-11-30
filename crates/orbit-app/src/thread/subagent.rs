//! A subagent's transcript: what it was asked and the steps it reported,
//! read-only, in a dialog that follows it while it runs.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use super::rows::subagent_steps;
use crate::assets::Lucide;

/// What the agent asked the subagent: its prompt, or its description, from
/// the call's input.
pub fn brief(input: &str) -> Option<String> {
    use sonic_rs::JsonValueTrait as _;
    let value: sonic_rs::Value = sonic_rs::from_str(input).ok()?;
    let text = value.get("prompt").or_else(|| value.get("description")).and_then(|v| v.as_str())?;
    (!text.trim().is_empty()).then(|| text.trim().to_owned())
}

impl ThreadView {
    /// Opens the transcript of the subagent `item` started.
    pub(crate) fn open_subagent(&mut self, item: ItemId, window: &mut Window, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let (thread, view) = (self.id, cx.weak_entity());
        crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
            let theme = cx.theme().clone();
            let state = app.read(cx).state();
            let found = state.timeline(thread).and_then(|t| t.get(item)).cloned();
            let Some(Item { body: ItemBody::Tool(call), status, turn, .. }) = found else {
                return dialog.title("Subagent").child(div().text_sm().text_color(theme.muted_foreground).child("This subagent is no longer in the thread."));
            };
            let revive = view.upgrade().is_some_and(|v| v.read(cx).debug_revive);
            let status = if revive && status == ItemStatus::Cancelled { ItemStatus::Streaming } else { status };
            let running = status == ItemStatus::Streaming;
            let background = running && view.upgrade().is_some_and(|v| v.read(cx).ended_turns.contains(&turn));
            let steps: Vec<String> = if running { subagent_steps(&call).into_iter().map(str::to_owned).collect() } else { Vec::new() };
            let state_label = match status {
                ItemStatus::Streaming if background => "Running in the background",
                ItemStatus::Streaming => "Running",
                ItemStatus::Failed => "Failed",
                ItemStatus::Cancelled => "Stopped",
                _ => "Done",
            };
            let title = if call.title.is_empty() { "Subagent".to_owned() } else { call.title.clone() };
            let inspect = view.clone();
            dialog
                .title(title)
                .w(px(720.))
                .child(
                    v_flex()
                        .id("subagent-transcript")
                        .max_h(rems(34.))
                        .overflow_y_scroll()
                        .gap_3()
                        .text_sm()
                        .child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(IconName::Bot).xsmall())
                                .child(state_label)
                                .when(running, |el| el.child(super::worklog::spinner("subagent-spin", &theme))),
                        )
                        .when_some(brief(&call.input), |el, brief| {
                            el.child(
                                v_flex()
                                    .gap_1()
                                    .child(crate::ui::section_label("Asked", cx))
                                    .child(div().p_3().rounded(theme.radius).bg(theme.muted).child(TextView::markdown("subagent-brief", brief).selectable(true))),
                            )
                        })
                        .when(running, |el| {
                            el.child(
                                v_flex()
                                    .gap_1()
                                    .child(crate::ui::section_label(format!("Steps so far · {}", steps.len()), cx))
                                    .children(steps.iter().enumerate().map(|(ix, step)| {
                                        h_flex()
                                            .gap_2()
                                            .text_xs()
                                            .font_family(theme.mono_font_family.clone())
                                            .child(div().w(rems(1.5)).text_color(theme.muted_foreground).child(format!("{}", ix + 1)))
                                            .child(div().min_w_0().child(step.clone()))
                                    })),
                            )
                        })
                        .when(!running && !call.output.trim().is_empty(), |el| {
                            el.child(
                                v_flex()
                                    .gap_1()
                                    .child(crate::ui::section_label("Its report", cx))
                                    .child(TextView::markdown("subagent-report", call.output.clone()).selectable(true)),
                            )
                        }),
                )
                .footer(
                    h_flex().w_full().justify_end().child(
                        Button::new("subagent-inspect").ghost().small().icon(Lucide::ScanSearch).label("Inspect the call").on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let _ = inspect.update(cx, |this, cx| this.inspect(item, false, window, cx));
                        }),
                    ),
                )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::brief;

    #[test]
    fn the_brief_is_the_prompt_or_the_description() {
        assert_eq!(brief(r#"{"description":"Audit","prompt":"List outdated packages."}"#).as_deref(), Some("List outdated packages."));
        assert_eq!(brief(r#"{"description":"Audit"}"#).as_deref(), Some("Audit"));
        assert_eq!(brief("not json"), None);
        assert_eq!(brief(r#"{"prompt":"  "}"#), None);
    }
}
