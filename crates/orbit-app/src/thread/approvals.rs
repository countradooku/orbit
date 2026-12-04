//! Request cards: what the agent wants to do and the buttons that answer it.
//!
//! * The buttons are the provider's own when it offers them (Claude Code's
//!   permission suggestions, Codex's answers, an ACP agent's options): the
//!   deny, the session-wide allow and the plain allow show; the rest
//!   ("Always allow …", "Deny and stop") wait in More.
//! * Without the provider's own buttons Orbit offers Allow, Allow for this
//!   session, Deny and Deny and stop, and Always allow too except for Claude
//!   Code: its lasting rules come only from its own suggestions, so Orbit
//!   never writes Claude's settings files by itself.
//! * "Deny with feedback…" opens a field in the card; anything typed in the
//!   composer while an approval waits denies it with those words too.
//! * Once a decision is on its way every button of the card is disabled, so
//!   a double click can't answer twice.
//! * A plan to approve is Markdown in a card that asks to carry it out,
//!   clipped until expanded; once answered it folds to one line that opens
//!   again.

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;
use crate::format;

/// A plan longer than this many lines is clipped until expanded.
const PLAN_LINES: usize = 14;
const PLAN_CLIPPED: Rems = Rems(18.);

/// The field "Deny with feedback…" opens in a card.
pub(crate) struct Feedback {
    pub request: RequestId,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// One button of a card: its label, what it sends and how it reads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Answer {
    pub label: String,
    pub decision: Decision,
    pub kind: ChoiceKind,
}

/// Whether Orbit's own "Always allow" is offered for a request of
/// `provider` that brings no choices of its own: not for Claude Code, whose
/// "always" is only ever one of its permission suggestions (which come as
/// choices), applied as it suggested them.
pub(crate) fn offers_always(provider: Option<ProviderKind>) -> bool {
    provider != Some(ProviderKind::Claude)
}

/// The answers a request offers, split into the buttons shown (deny,
/// allow for the session, allow; in that order) and the rest, for More.
/// `always`: whether Orbit's own "Always allow" is among them when the
/// request brings no choices ([`offers_always`]).
pub(crate) fn answers(request: &AgentRequest, always: bool) -> (Vec<Answer>, Vec<Answer>) {
    let all: Vec<Answer> = if request.choices.is_empty() {
        let mut all = vec![
            Answer { label: "Allow".into(), decision: Decision::Allow, kind: ChoiceKind::Allow },
            Answer { label: "Allow for this session".into(), decision: Decision::AllowForSession, kind: ChoiceKind::AllowForSession },
        ];
        if always {
            all.push(Answer { label: "Always allow".into(), decision: Decision::AllowAlways, kind: ChoiceKind::AllowAlways });
        }
        all.push(Answer { label: "Deny".into(), decision: Decision::Deny { feedback: String::new() }, kind: ChoiceKind::Deny });
        all.push(Answer { label: "Deny and stop".into(), decision: Decision::Cancel, kind: ChoiceKind::Cancel });
        all
    } else {
        request
            .choices
            .iter()
            .map(|c| Answer { label: c.label.clone(), decision: Decision::Choose { id: c.id.clone() }, kind: c.kind })
            .collect()
    };
    let mut shown = Vec::new();
    let mut more = Vec::new();
    let mut taken = [false; 3];
    for answer in all {
        let slot = match answer.kind {
            ChoiceKind::Deny => Some(0),
            ChoiceKind::AllowForSession => Some(1),
            ChoiceKind::Allow => Some(2),
            _ => None,
        };
        match slot {
            Some(s) if !taken[s] => {
                taken[s] = true;
                shown.push((s, answer));
            }
            _ => more.push(answer),
        }
    }
    shown.sort_by_key(|(s, _)| *s);
    (shown.into_iter().map(|(_, a)| a).collect(), more)
}

/// How an answered request reads in the timeline.
pub(crate) fn resolution_label(request: &AgentRequest, decision: &Decision) -> String {
    // Orbit's own reason, not the user's words: no quotes.
    if let Some(reason) = decision.unanswered_reason() {
        return reason.summary().into();
    }
    if let Decision::Choose { id } = decision
        && let Some(choice) = request.choice(id)
    {
        return match choice.kind {
            ChoiceKind::Deny => "Denied".into(),
            ChoiceKind::Cancel => "Denied and stopped".into(),
            _ => format!("Chose “{}”", choice.label),
        };
    }
    match decision {
        Decision::Allow => "Allowed".into(),
        Decision::AllowForSession => "Allowed for this session".into(),
        Decision::AllowAlways => "Always allowed".into(),
        Decision::Deny { feedback } if feedback.trim().is_empty() => "Denied".into(),
        Decision::Deny { feedback } => format!("Denied: “{}”", feedback.trim()),
        Decision::Cancel => "Denied and stopped".into(),
        Decision::Answer { .. } | Decision::AnswerWith { .. } | Decision::Choose { .. } => "Answered".into(),
        Decision::Secret { .. } => "Shared".into(),
        Decision::Link { .. } => "Linked".into(),
    }
}

impl ThreadView {
    /// Sends `decision` for `request`; the card's buttons are disabled
    /// until the engine has it.
    pub(crate) fn decide(&mut self, request: RequestId, decision: Decision, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sending.insert(request) {
            return;
        }
        if self.feedback.as_ref().is_some_and(|f| f.request == request) {
            self.feedback = None;
        }
        let task = self.app.update(cx, |app, cx| app.call(Command::Resolve { thread: self.id, request, decision }, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.sending.remove(&request);
                if let Err(message) = result {
                    window.push_notification(crate::notify::error(message).title("Couldn’t send the answer"), cx);
                }
                this.remeasure_request(request, cx);
                cx.notify();
            });
        })
        .detach();
        self.remeasure_request(request, cx);
        cx.notify();
    }

    fn remeasure_request(&mut self, request: RequestId, cx: &mut Context<Self>) {
        let item = self.thread(cx).and_then(|t| t.pending.iter().find(|p| p.request.id == request)).map(|p| p.item);
        if let Some(item) = item {
            self.remeasure_item(item, cx);
        } else {
            self.scroller.update(cx, |s, cx| s.remeasure(cx));
        }
    }

    /// Opens the card's "Deny with feedback" field.
    pub(crate) fn open_feedback(&mut self, request: RequestId, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match self.thread(cx).and_then(|t| t.pending.iter().find(|p| p.request.id == request)) {
            Some(p) if matches!(p.request.kind, RequestKind::Plan { .. }) => "What should change in the plan?",
            _ => "Tell the agent what to do instead",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let text = input.read(cx).value().trim().to_owned();
                this.decide(request, Decision::Deny { feedback: text }, window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.feedback = Some(Feedback { request, input, _subscription: subscription });
        self.remeasure_request(request, cx);
        cx.notify();
    }

    fn close_feedback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = self.feedback.take() {
            self.remeasure_request(f.request, cx);
            crate::composer::Composer::focus(&self.composer.clone(), window, cx);
            cx.notify();
        }
    }
}

/// A request in the timeline: a card while it waits, a line once answered.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    item: ItemId,
    request: &AgentRequest,
    always: bool,
    diff: Option<AnyElement>,
    hits: &[(Range<usize>, bool)],
    full_access: Option<String>,
    from: Option<String>,
    theme: &gpui_kit::component::Theme,
) -> AnyElement {
    let resolution = request.resolution.as_ref().filter(|_| !this.debug_pending);
    if let Some(card) = super::agent_requests::render(this, weak, request, from.as_deref(), theme) {
        return card;
    }
    if let RequestKind::Question { header, question, .. } = &request.kind {
        return render_question(header, question, resolution, hits, theme);
    }
    if let RequestKind::Plan { plan } = &request.kind {
        return render_plan(this, weak, item, request, plan, resolution, theme);
    }
    let (title, body): (String, Option<String>) = match &request.kind {
        RequestKind::Command { command, cwd, reason } => (
            if reason.is_empty() { "Run this command?".into() } else { reason.clone() },
            Some(if cwd.is_empty() { command.clone() } else { format!("{command}\n  in {cwd}") }),
        ),
        RequestKind::FileChange { path, diff: patch } => (
            format!("Change {}?", path.replace('\\', "/").rsplit('/').next().unwrap_or(path)),
            // Shown as a diff when it parses; as text otherwise.
            (diff.is_none() && !patch.is_empty()).then(|| patch.lines().take(24).collect::<Vec<_>>().join("\n")),
        ),
        RequestKind::Tool { name, input } => (format!("Use {name}?"), Some(format::pretty_json(input))),
        RequestKind::Question { .. } | RequestKind::Plan { .. } | RequestKind::Secret { .. } | RequestKind::Link { .. } => {
            unreachable!("handled above")
        }
    };
    if let Some(decision) = resolution {
        // One line in the activity's style: the icon names what was asked,
        // the label says how it ended.
        let icon = match &request.kind {
            RequestKind::Command { .. } => Icon::new(Lucide::Terminal),
            RequestKind::FileChange { .. } => Icon::new(Lucide::FilePen),
            _ => Icon::new(Lucide::Wrench),
        };
        let denied = decision.unanswered_reason().is_none() && matches!(decision.kind(request), ChoiceKind::Deny | ChoiceKind::Cancel);
        return h_flex()
            .min_h_6()
            .gap_1p5()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(icon.xsmall().when(denied, |icon| icon.text_color(theme.danger)))
            .child(div().flex_none().child(resolution_label(request, decision)))
            .child("·")
            .child(div().min_w_0().truncate().child(title))
            .into_any_element();
    }
    v_flex()
        .mt_3()
        .p_3()
        .gap_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.warning.opacity(0.55))
        .bg(theme.warning.opacity(0.06))
        .child(
            h_flex()
                .gap_2()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(Icon::new(Lucide::Hand).small().text_color(theme.warning))
                .child(div().min_w_0().child(super::rows::marked(title.into(), hits, theme)))
                // Who really asks, when a subagent does.
                .when_some(from, |el, from| {
                    el.child(div().flex_none().text_xs().font_weight(FontWeight::NORMAL).text_color(theme.muted_foreground).child(format!("from {from}")))
                }),
        )
        .when_some(body, |el, body| {
            el.child(
                div()
                    .id(("request-body", request.id.0))
                    .p_2()
                    .max_h(rems(16.))
                    .overflow_y_scroll()
                    .rounded(theme.radius)
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .child(body),
            )
        })
        .children(diff)
        .when_some(full_access, |el, why| {
            el.child(
                h_flex()
                    .gap_1p5()
                    .items_start()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::Info).xsmall().mt_0p5())
                    .child(div().min_w_0().whitespace_normal().child(why)),
            )
        })
        .child(actions(this, weak, request, always, theme))
        .into_any_element()
}

/// How an answered plan reads: approved, kept planning, or closed by Orbit
/// before anyone answered (a restart), which is neither.
fn plan_outcome(request: &AgentRequest, decision: &Decision) -> &'static str {
    match decision.unanswered_reason() {
        Some(reason) => reason.summary(),
        None if decision.kind(request).allows() => "Plan approved",
        None => "Kept planning",
    }
}

/// Why an agent asks although its thread has Full access: its own rules or
/// checks still apply. `None` below Full access, where asking is expected.
pub(crate) fn full_access_note(config: &ThreadConfig, agent: &str) -> Option<String> {
    if config.access != Access::Full {
        return None;
    }
    let why = match config.provider {
        ProviderKind::Claude => {
            "an ask rule in Claude Code’s own settings covers this, or it checks this kind of action (such as removing files outside the project) whatever the mode"
        }
        ProviderKind::Codex => "Codex’s managed network rules or its own safety checks can still ask, unless this was allowed for the session",
        ProviderKind::Pi => "Orbit asks once before Pi’s first prompt, because Pi itself never asks",
        ProviderKind::Acp | ProviderKind::OpenCode => "the agent decides some approvals itself, whatever access it was given",
    };
    Some(format!("This thread has Full access, but {agent} still asked: {why}. A command on your guard list asks too."))
}

/// The answered or pending question's one-line record (the question panel
/// above the composer asks it).
fn render_question(
    header: &str,
    question: &str,
    resolution: Option<&Decision>,
    hits: &[(Range<usize>, bool)],
    theme: &gpui_kit::component::Theme,
) -> AnyElement {
    let answer = match resolution {
        Some(Decision::Answer { text }) => Some(format!("Answered: {}", text.replace('\n', ", "))),
        Some(d) => Some(d.unanswered_reason().map_or("Not answered", |r| r.summary()).to_owned()),
        None => None,
    };
    let pending = answer.is_none();
    v_flex()
        .gap_0p5()
        .text_sm()
        .child(
            h_flex()
                .min_h_6()
                .gap_1p5()
                .text_color(if pending { theme.warning } else { theme.muted_foreground })
                .child(Icon::new(Lucide::MessageSquare).xsmall())
                .when(!header.is_empty(), |el| el.child(div().flex_none().font_weight(FontWeight::MEDIUM).child(format!("{header} ·"))))
                .child(div().min_w_0().child(super::rows::marked(question.to_owned().into(), hits, theme))),
        )
        .child(div().pl_5().text_color(theme.muted_foreground).child(match answer {
            Some(answer) => answer,
            None => "Waiting for your answer below".to_owned(),
        }))
        .into_any_element()
}

/// The buttons of a waiting card, or its feedback field.
fn actions(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    request: &AgentRequest,
    always: bool,
    theme: &gpui_kit::component::Theme,
) -> AnyElement {
    let id = request.id;
    let sending = this.sending.contains(&id);
    if let Some(feedback) = this.feedback.as_ref().filter(|f| f.request == id) {
        let (send, cancel) = (weak.clone(), weak.clone());
        let input = feedback.input.clone();
        let escape = weak.clone();
        return h_flex()
            .gap_2()
            .pt_1()
            // Esc closes the field, as it closes the message editor.
            .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    let _ = escape.update(cx, |this, cx| this.close_feedback(window, cx));
                }
            })
            .child(div().flex_1().min_w_0().child(Input::new(&feedback.input).small()))
            .child(Button::new(("feedback-cancel", id.0)).ghost().small().label("Cancel").on_click(move |_, window, cx| {
                let _ = cancel.update(cx, |this, cx| this.close_feedback(window, cx));
            }))
            .child(Button::new(("feedback-deny", id.0)).outline().small().label("Deny").disabled(sending).on_click(move |_, window, cx| {
                let text = input.read(cx).value().trim().to_owned();
                let _ = send.update(cx, |this, cx| this.decide(id, Decision::Deny { feedback: text }, window, cx));
            }))
            .into_any_element();
    }
    let decide = |decision: Decision| {
        let weak = weak.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let decision = decision.clone();
            let _ = weak.update(cx, |this, cx| this.decide(id, decision, window, cx));
        }
    };
    let (shown, more) = answers(request, always);
    let more_weak = weak.clone();
    h_flex()
        .gap_2()
        .pt_1()
        .child(div().text_xs().text_color(theme.muted_foreground).child("Or reply in the composer to deny with feedback"))
        .child(div().flex_1())
        .child(
            Button::new(("request-more", id.0))
                .ghost()
                .small()
                .label("More")
                .icon(IconName::ChevronDown)
                .disabled(sending)
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu;
                    for answer in &more {
                        let (weak, decision) = (more_weak.clone(), answer.decision.clone());
                        menu = menu.item(PopupMenuItem::new(answer.label.clone()).on_click(move |_, window, cx| {
                            let decision = decision.clone();
                            let _ = weak.update(cx, |this, cx| this.decide(id, decision, window, cx));
                        }));
                    }
                    let weak = more_weak.clone();
                    menu.separator().item(PopupMenuItem::new("Deny with feedback…").on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| this.open_feedback(id, window, cx));
                    }))
                }),
        )
        .children(shown.into_iter().map(|answer| {
            let button = Button::new(SharedString::from(format!("answer-{}-{}", id.0, answer.label)))
                .small()
                .label(answer.label.clone())
                .disabled(sending)
                .on_click(decide(answer.decision.clone()));
            match answer.kind {
                ChoiceKind::Allow => button.primary(),
                ChoiceKind::Deny => button.outline(),
                _ => button,
            }
        }))
        .into_any_element()
}

/// A plan to approve: Markdown under a Plan badge, clipped until expanded.
fn render_plan(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    item: ItemId,
    request: &AgentRequest,
    plan: &str,
    resolution: Option<&Decision>,
    theme: &gpui_kit::component::Theme,
) -> AnyElement {
    let id = request.id;
    let open = this.expanded.contains(&item);
    let long = plan.lines().count() > PLAN_LINES;
    let toggle = {
        let weak = weak.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.toggle_expanded(item, cx));
        }
    };
    let heading = plan_heading(plan);
    if let Some(decision) = resolution {
        let outcome = plan_outcome(request, decision);
        return v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .id(("plan-line", id.0))
                            .min_w_0()
                            .min_h_6()
                            .gap_1p5()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .cursor_default()
                            .hover(|s| s.text_color(theme.foreground))
                            .on_click(toggle)
                            .child(Icon::new(Lucide::ListChecks).xsmall())
                            .child(div().flex_none().child(outcome))
                            .child("·")
                            .child(div().min_w_0().truncate().child(heading))
                            .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall()),
                    )
                    // Beside the line, not in it: opening the menu doesn't
                    // fold the plan.
                    .child(super::plan_menu::menu_button(id, plan.to_owned(), this.id, this.app.clone())),
            )
            .when(open, |el| {
                el.child(div().pl_5().text_sm().child(TextView::markdown(("plan-done", id.0), plan.to_owned()).selectable(true)))
            })
            .into_any_element();
    }
    let markdown = TextView::markdown(("plan", id.0), plan.to_owned()).selectable(true);
    // The timeline's card (see the plan row): a hairline on the page's
    // background, no fill of its own.
    v_flex()
        .mt_3()
        .p_3()
        .gap_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .gap_2()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(Icon::new(Lucide::ListChecks).small().text_color(theme.primary))
                .child(div().flex_1().min_w_0().truncate().child("Carry out this plan?"))
                .child(super::plan_menu::menu_button(id, plan.to_owned(), this.id, this.app.clone())),
        )
        .child(if long && !open {
            div()
                .relative()
                .max_h(PLAN_CLIPPED)
                .overflow_hidden()
                .text_sm()
                .child(markdown)
                .child(div().absolute().left_0().right_0().bottom_0().h_12().bg(linear_gradient(
                    180.,
                    linear_color_stop(theme.background.opacity(0.), 0.),
                    linear_color_stop(theme.background, 1.),
                )))
        } else {
            div().text_sm().child(markdown)
        })
        .when(long, |el| {
            el.child(
                div().child(
                    Button::new(("plan-expand", id.0))
                        .ghost()
                        .xsmall()
                        .icon(if open { IconName::ChevronUp } else { IconName::ChevronDown })
                        .label(if open { "Collapse plan" } else { "Expand plan" })
                        .on_click(toggle),
                ),
            )
        })
        .child(plan_actions(this, weak, request, theme))
        .into_any_element()
}

/// A plan's name for its one-line record: its first line, without the
/// Markdown heading marks or a leading "Plan:" the line beside it already
/// says.
pub(crate) fn plan_heading(plan: &str) -> String {
    let first = plan.lines().map(|l| l.trim().trim_start_matches('#').trim()).find(|l| !l.is_empty()).unwrap_or("Plan");
    let named = first.split_once(':').filter(|(lead, rest)| lead.trim().eq_ignore_ascii_case("plan") && !rest.trim().is_empty());
    named.map_or(first, |(_, rest)| rest.trim()).to_owned()
}

fn plan_actions(this: &ThreadView, weak: &WeakEntity<ThreadView>, request: &AgentRequest, theme: &gpui_kit::component::Theme) -> AnyElement {
    let id = request.id;
    let sending = this.sending.contains(&id);
    if this.feedback.as_ref().is_some_and(|f| f.request == id) {
        // Only the feedback field shows, so `always` doesn't matter.
        return actions(this, weak, request, false, theme);
    }
    let (keep, build) = (weak.clone(), weak.clone());
    h_flex()
        .gap_2()
        .justify_end()
        .pt_1()
        .child(
            Button::new(("plan-keep", id.0))
                .outline()
                .small()
                .label("Keep planning…")
                .tooltip("Tell the agent what to change")
                .disabled(sending)
                .on_click(move |_, window, cx| {
                    let _ = keep.update(cx, |this, cx| this.open_feedback(id, window, cx));
                }),
        )
        .child(Button::new(("plan-build", id.0)).primary().small().label("Start building").disabled(sending).on_click(move |_, window, cx| {
            let _ = build.update(cx, |this, cx| this.decide(id, Decision::Allow, window, cx));
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{answers, full_access_note, offers_always, plan_outcome, resolution_label};
    use orbit_proto::*;

    #[test]
    fn a_full_access_thread_that_asks_says_why() {
        let mut config = ThreadConfig { access: Access::AutoEdit, ..Default::default() };
        assert_eq!(full_access_note(&config, "Claude Code"), None, "asking below Full access needs no reason");
        config.access = Access::Full;
        let note = full_access_note(&config, "Claude Code").unwrap();
        assert!(note.starts_with("This thread has Full access, but Claude Code still asked: an ask rule"), "{note}");
        config.provider = ProviderKind::Codex;
        assert!(full_access_note(&config, "Codex").unwrap().contains("network rules"));
    }

    fn request(choices: Vec<RequestChoice>) -> AgentRequest {
        AgentRequest {
            id: RequestId(1),
            provider_ref: String::new(),
            kind: RequestKind::Command { command: "npm test".into(), cwd: String::new(), reason: String::new() },
            resolution: None,
            choices,
        }
    }

    #[test]
    fn the_providers_choices_show_deny_session_and_allow_and_keep_the_rest_in_more() {
        let r = request(vec![
            RequestChoice::new("allow", "Yes", ChoiceKind::Allow),
            RequestChoice::new("s0", "Always allow npm test", ChoiceKind::AllowAlways),
            RequestChoice::new("s1", "Allow all edits this session", ChoiceKind::AllowForSession),
            RequestChoice::new("deny", "No", ChoiceKind::Deny),
            RequestChoice::new("cancel", "Deny and stop", ChoiceKind::Cancel),
        ]);
        let (shown, more) = answers(&r, offers_always(Some(ProviderKind::Claude)));
        assert_eq!(shown.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["No", "Allow all edits this session", "Yes"]);
        assert_eq!(more.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Always allow npm test", "Deny and stop"]);
        assert_eq!(shown[2].decision, Decision::Choose { id: "allow".into() });
    }

    #[test]
    fn without_choices_orbit_offers_its_own() {
        let (shown, more) = answers(&request(Vec::new()), offers_always(Some(ProviderKind::Codex)));
        assert_eq!(shown.iter().map(|a| a.decision.clone()).collect::<Vec<_>>(), [
            Decision::Deny { feedback: String::new() },
            Decision::AllowForSession,
            Decision::Allow
        ]);
        assert_eq!(more.iter().map(|a| a.decision.clone()).collect::<Vec<_>>(), [Decision::AllowAlways, Decision::Cancel]);
    }

    #[test]
    fn claude_code_without_a_suggestion_gets_no_always() {
        assert!(!offers_always(Some(ProviderKind::Claude)));
        let (shown, more) = answers(&request(Vec::new()), offers_always(Some(ProviderKind::Claude)));
        assert_eq!(shown.iter().map(|a| a.decision.clone()).collect::<Vec<_>>(), [
            Decision::Deny { feedback: String::new() },
            Decision::AllowForSession,
            Decision::Allow
        ]);
        assert_eq!(more.iter().map(|a| a.decision.clone()).collect::<Vec<_>>(), [Decision::Cancel]);
        // Claude's own suggestion still shows, in More.
        let suggested = request(vec![
            RequestChoice::new("allow", "Allow", ChoiceKind::Allow),
            RequestChoice::new("s0", "Always allow Bash(npm test:*) in this project", ChoiceKind::AllowAlways),
            RequestChoice::new("deny", "Deny", ChoiceKind::Deny),
        ]);
        let (_, more) = answers(&suggested, false);
        assert_eq!(more.iter().map(|a| a.decision.clone()).collect::<Vec<_>>(), [Decision::Choose { id: "s0".into() }]);
    }

    #[test]
    fn an_answer_reads_as_what_was_chosen() {
        let r = request(vec![RequestChoice::new("s0", "Always allow npm test", ChoiceKind::AllowAlways), RequestChoice::new("no", "No", ChoiceKind::Deny)]);
        assert_eq!(resolution_label(&r, &Decision::Choose { id: "s0".into() }), "Chose “Always allow npm test”");
        assert_eq!(resolution_label(&r, &Decision::Choose { id: "no".into() }), "Denied");
        assert_eq!(resolution_label(&r, &Decision::Deny { feedback: " use pnpm ".into() }), "Denied: “use pnpm”");
        assert_eq!(resolution_label(&r, &Decision::Cancel), "Denied and stopped");
        let restarted = Decision::unanswered(UnansweredReason::Restarted);
        assert_eq!(resolution_label(&r, &restarted), "Not answered: Orbit restarted");
        // Not the user's words, so not quoted as a denial.
        let withdrawn = Decision::unanswered(UnansweredReason::Withdrawn);
        assert_eq!(resolution_label(&r, &withdrawn), "Withdrawn by the agent");
    }

    #[test]
    fn a_plan_a_restart_closed_was_neither_approved_nor_kept() {
        let plan = AgentRequest {
            id: RequestId::new(),
            provider_ref: String::new(),
            kind: RequestKind::Plan { plan: "1. Do it".into() },
            resolution: None,
            choices: Vec::new(),
        };
        assert_eq!(plan_outcome(&plan, &Decision::Allow), "Plan approved");
        assert_eq!(plan_outcome(&plan, &Decision::Deny { feedback: "smaller".into() }), "Kept planning");
        assert_eq!(plan_outcome(&plan, &Decision::unanswered(UnansweredReason::Restarted)), "Not answered: Orbit restarted");
    }

    #[test]
    fn a_plan_is_named_by_its_first_line_without_saying_plan_twice() {
        use super::plan_heading;
        assert_eq!(plan_heading("# Plan: passkeys for sign-in\n\n1. Add the table"), "passkeys for sign-in");
        assert_eq!(plan_heading("\n## Move the parser to streaming\n- a"), "Move the parser to streaming");
        assert_eq!(plan_heading("Planning: later"), "Planning: later", "only a lead of exactly \"Plan\"");
        assert_eq!(plan_heading("Plan:"), "Plan:");
        assert_eq!(plan_heading(""), "Plan");
    }
}

