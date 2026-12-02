//! A subagent's transcript: what it was asked and the steps it reported,
//! read-only, following it while it runs. It opens as a tab of the right
//! panel, or in a dialog when Settings › Chat › Open subagents and linked
//! threads says Main view.
//!
//! A subagent asked to run a workflow script (one opening with `export
//! const meta`) opens with the workflow's block: its name and what it does
//! from the script's `meta`, its phases, and the script itself folded.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use super::rows::subagent_steps;
use super::view_prefs::SideThreadTarget;
use crate::assets::Lucide;

/// What the agent asked the subagent: its prompt, or its description, from
/// the call's input.
pub fn brief(input: &str) -> Option<String> {
    use sonic_rs::JsonValueTrait as _;
    let value: sonic_rs::Value = sonic_rs::from_str(input).ok()?;
    let text = value.get("prompt").or_else(|| value.get("description")).and_then(|v| v.as_str())?;
    (!text.trim().is_empty()).then(|| text.trim().to_owned())
}

/// A workflow script's opening: its name, description and phases, read
/// from its `meta` export.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkflowOpening {
    pub name: Option<String>,
    pub description: Option<String>,
    pub phases: Vec<String>,
    pub script: String,
}

/// The workflow a subagent was asked to run, when its prompt is a workflow
/// script: leading comments, then `export const meta`.
pub fn workflow_opening(input: &str) -> Option<WorkflowOpening> {
    let script = brief(input)?;
    let mut rest = script.trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("//") {
            rest = after.split_once('\n').map(|(_, r)| r).unwrap_or("").trim_start();
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map(|(_, r)| r)?.trim_start();
        } else {
            break;
        }
    }
    let meta = rest.strip_prefix("export")?.trim_start().strip_prefix("const")?.trim_start().strip_prefix("meta")?;
    if meta.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    // The `meta` object, up to its matching brace.
    let body = meta.find('{').map(|at| &meta[at..]).unwrap_or("");
    let mut depth = 0usize;
    let mut end = body.len();
    for (ix, c) in body.char_indices() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end = ix + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    let meta = &body[..end];
    let field = |name: &str| -> Option<String> {
        let at = meta.find(&format!("{name}:")).or_else(|| meta.find(&format!("\"{name}\":")))?;
        let after = meta[at..].split_once(':')?.1.trim_start();
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
        let value = &after[1..];
        value.find(quote).map(|end| value[..end].trim().to_owned()).filter(|v| !v.is_empty())
    };
    let phases = meta
        .find("phases")
        .and_then(|at| meta[at..].find('[').map(|open| at + open))
        .map(|open| {
            let list = &meta[open..];
            let close = list.find(']').unwrap_or(list.len());
            list[..close]
                .split(['"', '\'', '`'])
                .enumerate()
                .filter(|(ix, part)| ix % 2 == 1 && !part.trim().is_empty())
                .map(|(_, part)| part.trim().to_owned())
                .collect()
        })
        .unwrap_or_default();
    Some(WorkflowOpening { name: field("name"), description: field("description"), phases, script })
}

/// The workflow's block, at the top of its subagent's card and transcript.
pub(crate) fn workflow_block(id: u64, opening: &WorkflowOpening, open_script: bool, toggle: impl Fn(&mut App) + 'static, theme: &gpui_kit::component::Theme) -> AnyElement {
    let title = opening.name.clone().or_else(|| opening.description.clone()).unwrap_or_else(|| "Workflow".into());
    let lines = opening.script.lines().count();
    v_flex()
        .gap_1p5()
        .child(
            h_flex()
                .gap_2()
                .items_start()
                .child(Icon::new(Lucide::Workflow).small().mt_0p5().text_color(theme.muted_foreground))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_xs().text_color(theme.muted_foreground).child("Workflow started"))
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(title))
                        .when_some(opening.description.clone().filter(|_| opening.name.is_some()), |el, d| {
                            el.child(div().text_xs().text_color(theme.muted_foreground).child(d))
                        }),
                ),
        )
        .when(!opening.phases.is_empty(), |el| {
            el.child(h_flex().gap_1().flex_wrap().pl_6().children(opening.phases.iter().enumerate().map(|(ix, phase)| {
                div()
                    .px_1p5()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{}. {phase}", ix + 1))
            })))
        })
        .child(
            h_flex().pl_6().child(
                Button::new(("workflow-script", id))
                    .ghost()
                    .xsmall()
                    .icon(if open_script { IconName::ChevronDown } else { IconName::ChevronRight })
                    .label(format!("Script · {lines} lines"))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        toggle(cx)
                    }),
            ),
        )
        .when(open_script, |el| {
            el.child(div().pl_6().text_xs().child(TextView::markdown(("workflow-md", id), format!("```javascript\n{}\n```", opening.script.trim_end())).selectable(true)))
        })
        .into_any_element()
}

impl ThreadView {
    /// Opens the transcript of the subagent `item` started: a tab of the
    /// right panel, or a dialog (Settings › Chat).
    pub(crate) fn open_subagent(&mut self, item: ItemId, window: &mut Window, cx: &mut Context<Self>) {
        if crate::prefs::get(cx).side_thread_target == SideThreadTarget::SidePanel {
            self.open_surface(super::right_panel::Surface::Subagent(item), window, cx);
            return;
        }
        let (view, inspect) = (cx.weak_entity(), cx.weak_entity());
        crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
            let Some(view) = view.upgrade() else { return dialog };
            let (title, body) = view.update(cx, |this, cx| (this.subagent_title(item, cx), this.subagent_transcript(item, window, cx)));
            let inspect = inspect.clone();
            dialog.title(title).w(px(720.)).child(div().id("subagent-transcript").max_h(rems(34.)).overflow_y_scroll().child(body)).footer(
                h_flex().w_full().justify_end().child(
                    Button::new("subagent-inspect").ghost().small().icon(Lucide::ScanSearch).label("Inspect the call").on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = inspect.update(cx, |this, cx| this.inspect(item, false, window, cx));
                    }),
                ),
            )
        });
    }

    pub(crate) fn subagent_title(&self, item: ItemId, cx: &App) -> String {
        match self.app.read(cx).state().timeline(self.id).and_then(|t| t.get(item)).map(|i| &i.body) {
            Some(ItemBody::Tool(call)) if !call.title.is_empty() => call.title.clone(),
            _ => "Subagent".into(),
        }
    }

    /// The transcript of the subagent `item` started.
    pub(crate) fn subagent_transcript(&mut self, item: ItemId, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let found = self.app.read(cx).state().timeline(self.id).and_then(|t| t.get(item)).cloned();
        let Some(Item { body: ItemBody::Tool(call), status, turn, .. }) = found else {
            return div().text_sm().text_color(theme.muted_foreground).child("This subagent is no longer in the thread.").into_any_element();
        };
        let status = if self.debug_revive && status == ItemStatus::Cancelled { ItemStatus::Streaming } else { status };
        let running = status == ItemStatus::Streaming;
        let background = running && self.ended_turns.contains(&turn);
        let steps: Vec<String> = if running { subagent_steps(&call).into_iter().map(str::to_owned).collect() } else { Vec::new() };
        let state_label = match status {
            ItemStatus::Streaming if background => "Running in the background",
            ItemStatus::Streaming => "Running",
            ItemStatus::Failed => "Failed",
            ItemStatus::Cancelled => "Stopped",
            _ => "Done",
        };
        let workflow = workflow_opening(&call.input);
        let script_open = self.expanded.contains(&item);
        let weak = cx.weak_entity();
        v_flex()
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
            .when_some(workflow.as_ref(), |el, opening| {
                el.child(workflow_block(item.0, opening, script_open, move |cx| {
                    let _ = weak.update(cx, |this, cx| this.toggle_expanded(item, cx));
                }, &theme))
            })
            .when_some(brief(&call.input).filter(|_| workflow.is_none()), |el, brief| {
                el.child(
                    v_flex()
                        .gap_1()
                        .child(crate::ui::section_label("Asked", cx))
                        .child(div().p_3().rounded(theme.radius).bg(theme.muted).child(TextView::markdown(("subagent-brief", item.0), brief).selectable(true))),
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
                        .child(TextView::markdown(("subagent-report", item.0), call.output.clone()).selectable(true)),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{brief, workflow_opening};

    #[test]
    fn the_brief_is_the_prompt_or_the_description() {
        assert_eq!(brief(r#"{"description":"Audit","prompt":"List outdated packages."}"#).as_deref(), Some("List outdated packages."));
        assert_eq!(brief(r#"{"description":"Audit"}"#).as_deref(), Some("Audit"));
        assert_eq!(brief("not json"), None);
        assert_eq!(brief(r#"{"prompt":"  "}"#), None);
    }

    #[test]
    fn a_workflow_script_opens_with_its_meta() {
        let script = "// Release check\\n/* owners: web */\\nexport const meta = { name: 'Release check', description: \\\"Audit then fix\\\", phases: ['Audit', 'Fix'] };\\nawait agent('a');";
        let input = format!(r#"{{"prompt":"{script}"}}"#);
        let opening = workflow_opening(&input).unwrap();
        assert_eq!(opening.name.as_deref(), Some("Release check"));
        assert_eq!(opening.description.as_deref(), Some("Audit then fix"));
        assert_eq!(opening.phases, ["Audit", "Fix"]);
        assert!(opening.script.ends_with("await agent('a');"));
        assert_eq!(workflow_opening(r#"{"prompt":"export const metadata = {}"}"#), None);
        assert_eq!(workflow_opening(r#"{"prompt":"Fix the login bug"}"#), None);
    }
}
