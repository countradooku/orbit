//! Request cards: what the agent wants to do and the buttons that answer it.
//!
//! * The buttons are the provider's own when it offers them (Claude Code's
//!   permission suggestions, Codex's answers, an ACP agent's options): the
//!   deny, the session-wide allow and the plain allow show; the rest
//!   ("Always allow …", "Deny and stop") wait in More.
//! * "Deny with feedback…" opens a field in the card; anything typed in the
//!   composer while an approval waits denies it with those words too.
//! * Once a decision is on its way every button of the card is disabled, so
//!   a double click can't answer twice.
//! * A plan to approve is Markdown with a Plan badge, clipped until
//!   expanded; once answered it folds to one line that opens again.

use std::collections::HashSet;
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

/// The answers a request offers, split into the buttons shown (deny,
/// allow for the session, allow; in that order) and the rest, for More.
pub(crate) fn answers(request: &AgentRequest) -> (Vec<Answer>, Vec<Answer>) {
    let all: Vec<Answer> = if request.choices.is_empty() {
        vec![
            Answer { label: "Allow".into(), decision: Decision::Allow, kind: ChoiceKind::Allow },
            Answer { label: "Allow for this session".into(), decision: Decision::AllowForSession, kind: ChoiceKind::AllowForSession },
            Answer { label: "Always allow".into(), decision: Decision::AllowAlways, kind: ChoiceKind::AllowAlways },
            Answer { label: "Deny".into(), decision: Decision::Deny { feedback: String::new() }, kind: ChoiceKind::Deny },
            Answer { label: "Deny and stop".into(), decision: Decision::Cancel, kind: ChoiceKind::Cancel },
        ]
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
        Decision::Answer { .. } | Decision::Choose { .. } => "Answered".into(),
    }
}

/// The approval (not a question) the thread waits on, oldest first,
/// leaving out those whose answer is already on its way (`sending`).
pub(crate) fn pending_approval<'a>(thread: &'a Thread, sending: &HashSet<RequestId>) -> Option<&'a PendingRequest> {
    thread.pending.iter().find(|p| !matches!(p.request.kind, RequestKind::Question { .. }) && !sending.contains(&p.request.id))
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
                    window.push_notification(gpui_kit::component::notification::Notification::error(message).title("Couldn’t answer"), cx);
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

    /// What you sent from the composer while an approval waits: it denies
    /// the approval with your words. Returns false when nothing waits; an
    /// approval answered a moment ago (its answer still on its way) doesn't
    /// count, so the message is sent instead of being dropped.
    pub(crate) fn deny_pending_with(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(request) = self.thread(cx).and_then(|t| pending_approval(t, &self.sending)).map(|p| p.request.id) else {
            return false;
        };
        self.decide(request, Decision::Deny { feedback: text.trim().to_owned() }, window, cx);
        true
    }
}

/// A request in the timeline: a card while it waits, a line once answered.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render(
    this: &ThreadView,
    weak: &WeakEntity<ThreadView>,
    item: ItemId,
    request: &AgentRequest,
    diff: Option<AnyElement>,
    hits: &[(Range<usize>, bool)],
    theme: &gpui_kit::component::Theme,
) -> AnyElement {
    let resolution = request.resolution.as_ref().filter(|_| !this.debug_pending);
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
        RequestKind::Question { .. } | RequestKind::Plan { .. } => unreachable!("handled above"),
    };
    if let Some(decision) = resolution {
        let denied = matches!(decision.kind(request), ChoiceKind::Deny | ChoiceKind::Cancel);
        return h_flex()
            .mt_1()
            .gap_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(if denied { IconName::Close } else { IconName::Check }).xsmall())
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
                .child(div().min_w_0().child(super::rows::marked(title.into(), hits, theme))),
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
        .child(actions(this, weak, request, theme))
        .into_any_element()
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
        Some(_) => Some("Not answered".to_owned()),
        None => None,
    };
    let pending = answer.is_none();
    v_flex()
        .mt_2()
        .gap_0p5()
        .text_xs()
        .child(
            h_flex()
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
fn actions(this: &ThreadView, weak: &WeakEntity<ThreadView>, request: &AgentRequest, theme: &gpui_kit::component::Theme) -> AnyElement {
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
    let (shown, more) = answers(request);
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
    let badge = |text: &'static str, color: Hsla| {
        div()
            .flex_none()
            .px_1p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(color.opacity(0.4))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(color)
            .child(text)
    };
    let heading = plan.lines().map(|l| l.trim().trim_start_matches('#').trim()).find(|l| !l.is_empty()).unwrap_or("Plan").to_owned();
    if let Some(decision) = resolution {
        let approved = decision.kind(request).allows();
        return v_flex()
            .mt_2()
            .gap_1()
            .child(
                h_flex()
                    .id(("plan-line", id.0))
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme.foreground))
                    .on_click(toggle)
                    .child(Icon::new(Lucide::ListChecks).xsmall())
                    .child(badge("Plan", theme.muted_foreground))
                    .child(div().flex_none().child(if approved { "Approved" } else { "Kept planning" }))
                    .child("·")
                    .child(div().min_w_0().truncate().child(heading))
                    .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall()),
            )
            .when(open, |el| {
                el.child(div().pl_5().text_sm().child(TextView::markdown(("plan-done", id.0), plan.to_owned()).selectable(true)))
            })
            .into_any_element();
    }
    let markdown = TextView::markdown(("plan", id.0), plan.to_owned()).selectable(true);
    v_flex()
        .mt_3()
        .p_3()
        .gap_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.group_box)
        .child(
            h_flex()
                .gap_2()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(Icon::new(Lucide::ListChecks).small().text_color(theme.primary))
                .child(badge("Plan", theme.primary))
                .child(div().min_w_0().truncate().child("Carry out this plan?")),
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
                    linear_color_stop(theme.group_box.opacity(0.), 0.),
                    linear_color_stop(theme.group_box, 1.),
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

fn plan_actions(this: &ThreadView, weak: &WeakEntity<ThreadView>, request: &AgentRequest, theme: &gpui_kit::component::Theme) -> AnyElement {
    let id = request.id;
    let sending = this.sending.contains(&id);
    if this.feedback.as_ref().is_some_and(|f| f.request == id) {
        return actions(this, weak, request, theme);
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
    use super::{answers, pending_approval, resolution_label};
    use orbit_proto::*;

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
        let (shown, more) = answers(&r);
        assert_eq!(shown.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["No", "Allow all edits this session", "Yes"]);
        assert_eq!(more.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Always allow npm test", "Deny and stop"]);
        assert_eq!(shown[2].decision, Decision::Choose { id: "allow".into() });
    }

    #[test]
    fn without_choices_orbit_offers_its_own() {
        let (shown, more) = answers(&request(Vec::new()));
        assert_eq!(shown.iter().map(|a| a.decision.clone()).collect::<Vec<_>>(), [
            Decision::Deny { feedback: String::new() },
            Decision::AllowForSession,
            Decision::Allow
        ]);
        assert_eq!(more.iter().map(|a| a.decision.clone()).collect::<Vec<_>>(), [Decision::AllowAlways, Decision::Cancel]);
    }

    #[test]
    fn an_answer_reads_as_what_was_chosen() {
        let r = request(vec![RequestChoice::new("s0", "Always allow npm test", ChoiceKind::AllowAlways), RequestChoice::new("no", "No", ChoiceKind::Deny)]);
        assert_eq!(resolution_label(&r, &Decision::Choose { id: "s0".into() }), "Chose “Always allow npm test”");
        assert_eq!(resolution_label(&r, &Decision::Choose { id: "no".into() }), "Denied");
        assert_eq!(resolution_label(&r, &Decision::Deny { feedback: " use pnpm ".into() }), "Denied: “use pnpm”");
        assert_eq!(resolution_label(&r, &Decision::Cancel), "Denied and stopped");
    }

    #[test]
    fn the_composer_denies_approvals_not_questions() {
        let pending = |kind| PendingRequest {
            item: ItemId(1),
            request: AgentRequest { id: RequestId::new(), provider_ref: String::new(), kind, resolution: None, choices: Vec::new() },
            created_ms: 0,
        };
        let question = RequestKind::Question { header: String::new(), question: "?".into(), options: vec![], multi_select: false };
        let none = std::collections::HashSet::new();
        let thread = Thread { pending: vec![pending(question.clone())], ..Default::default() };
        assert!(pending_approval(&thread, &none).is_none());
        let thread = Thread { pending: vec![pending(question), pending(RequestKind::Plan { plan: "x".into() })], ..Default::default() };
        assert!(matches!(pending_approval(&thread, &none).unwrap().request.kind, RequestKind::Plan { .. }));
        // Its answer is on its way: what you type is a message again, not
        // a second answer that would be dropped.
        let answering = std::collections::HashSet::from([thread.pending[1].request.id]);
        assert!(pending_approval(&thread, &answering).is_none());
    }
}
