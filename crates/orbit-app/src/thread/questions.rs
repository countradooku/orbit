//! The question panel: the agent's questions, answered where you type.
//!
//! * Every pending question of the thread is one step of a questionnaire:
//!   "2 of 3", Previous and Next, one Submit at the end that answers them
//!   all at once (the agent waits for the whole set).
//! * Choices take a number key (1–9); a single choice confirms itself and
//!   moves on; several choices are checkboxes when the agent allows it.
//!   The agent's explanation of a choice is shown under its label.
//! * Every question also takes your own words, so a reply is never limited
//!   to the agent's guesses.
//! * Skip tells the agent you chose not to answer, instead of leaving it
//!   waiting.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::questionnaire::*;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;

/// One pending question.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub request: RequestId,
    /// A short label for the question ("Layout"); empty when none.
    pub header: String,
    pub text: String,
    pub options: Vec<QuestionOption>,
    pub multi: bool,
}

impl Question {
    fn name(&self) -> SharedString {
        self.request.0.to_string().into()
    }
}

/// The thread's unanswered questions, oldest first, with blank and repeated
/// options dropped (by label; the first one's description is kept).
pub fn pending(thread: &Thread) -> Vec<Question> {
    thread
        .pending
        .iter()
        .filter_map(|p| match &p.request.kind {
            RequestKind::Question { header, question, options, multi_select } => {
                let mut unique: Vec<QuestionOption> = Vec::with_capacity(options.len());
                for option in options {
                    let label = option.label.trim();
                    if !label.is_empty() && !unique.iter().any(|o| o.label == label) {
                        unique.push(QuestionOption {
                            label: label.to_owned(),
                            description: option.description.trim().to_owned(),
                            preview: option.preview.trim_end().to_owned(),
                        });
                    }
                }
                Some(Question {
                    request: p.request.id,
                    header: header.trim().to_owned(),
                    text: question.clone(),
                    options: unique,
                    multi: *multi_select,
                })
            }
            _ => None,
        })
        .collect()
}

/// The option whose preview shows: the chosen one with a preview, else
/// the first that has one.
pub fn previewed<'a>(question: &'a Question, chosen: &[SharedString]) -> Option<&'a QuestionOption> {
    let with_preview = |o: &&QuestionOption| !o.preview.trim().is_empty();
    chosen
        .iter()
        .rev()
        .find_map(|c| question.options.iter().filter(with_preview).find(|o| o.label == c.as_ref()))
        .or_else(|| question.options.iter().find(with_preview))
}

/// The answer the agent receives: chosen labels one per line (the protocol's
/// multi-select form), then your own words.
pub fn answer_text(choices: &[SharedString], freeform: Option<&str>) -> String {
    let mut lines: Vec<&str> = choices.iter().map(|c| c.as_ref()).collect();
    if let Some(own) = freeform.map(str::trim).filter(|t| !t.is_empty()) {
        lines.push(own);
    }
    lines.join("\n")
}

pub struct Questions {
    pub questions: Vec<Question>,
    state: Entity<QuestionnaireState>,
    /// Files attached to each question's answer, stored on the host.
    pub files: std::collections::HashMap<RequestId, Vec<Attachment>>,
    _subscription: Subscription,
}

/// The decision for an answer: with its files when it has any.
pub fn decision(text: String, files: Option<&Vec<Attachment>>) -> Decision {
    match files.filter(|f| !f.is_empty()) {
        Some(files) => Decision::answer_with(text, files.clone()),
        None => Decision::Answer { text },
    }
}

/// Files read for an answer: at most this many bytes each.
const FILE_MAX: u64 = 25 * 1024 * 1024;

impl ThreadView {
    /// Picks files and attaches them to `request`'s answer.
    fn attach_to_answer(&mut self, request: RequestId, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        let app = self.app.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            for path in paths {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                let too_big = std::fs::metadata(&path).map(|m| m.len() > FILE_MAX).unwrap_or(true);
                let Ok(data) = (if too_big { Err(std::io::Error::other("too big")) } else { std::fs::read(&path) }) else { continue };
                let mime = crate::composer::mime_for(&name).to_owned();
                let Ok(task) = cx.update(|_, cx| app.update(cx, |app, cx| app.call(Command::PutBlob { name, mime, data }, cx))) else { return };
                if let Ok(Reply::Blob(attachment)) = task.await {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(q) = this.questions.as_mut() {
                            q.files.entry(request).or_default().push(attachment);
                            cx.notify();
                        }
                    });
                }
            }
        })
        .detach();
    }
}

impl Questions {
    pub fn new(questions: Vec<Question>, window: &mut Window, cx: &mut Context<ThreadView>) -> Option<Self> {
        let items: Vec<QuestionnaireItemDefinition> = questions
            .iter()
            .map(|q| {
                let placeholder = if q.options.is_empty() { "Your answer" } else { "Or answer in your own words" };
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                QuestionnaireItemDefinition::new(q.name(), q.text.clone())
                    .with_required(true)
                    .with_multiple(q.multi)
                    .with_choices(q.options.iter().map(|o| {
                        let choice = QuestionnaireChoiceDefinition::new(o.label.clone(), o.label.clone());
                        if o.description.is_empty() { choice } else { choice.with_description(o.description.clone()) }
                    }))
                    .with_input(QuestionnaireInputDefinition::new(input, "Your own answer"))
            })
            .collect();
        let state = cx.new(|cx| match QuestionnaireState::new(items, cx) {
            Ok(state) => state.with_shortcuts(QuestionnaireShortcutMode::Numbers),
            Err(err) => {
                log::warn!("question panel: {err:?}");
                QuestionnaireState::new(Vec::new(), cx).expect("an empty questionnaire is valid")
            }
        });
        if state.read(cx).total() == 0 {
            return None;
        }
        let subscription = cx.subscribe_in(&state, window, |this, _, event: &QuestionnaireEvent, window, cx| {
            if let QuestionnaireEvent::Submit(submission) = event {
                this.answer_questions(submission, window, cx);
            }
        });
        Some(Self { questions, state, files: Default::default(), _subscription: subscription })
    }

    /// Each question's answer, ready to send.
    pub fn answers(&self, submission: &QuestionnaireSubmission) -> Vec<(RequestId, String)> {
        self.questions
            .iter()
            .map(|q| {
                let answer = submission.answer(&q.name());
                let text = answer.map(|a| answer_text(a.choices(), a.freeform().map(|s| s.as_ref()))).unwrap_or_default();
                (q.request, text)
            })
            .collect()
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let state = self.state.read(cx);
        let target = state.current_item().and_then(|item| state.item_focus_handle(item)).cloned();
        if let Some(handle) = target {
            handle.focus(window, cx);
        }
    }

    pub fn render(&self, cx: &mut Context<ThreadView>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = &self.state;
        let count = self.questions.len();
        let header = h_flex()
            .gap_2()
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .child(Icon::new(Lucide::MessageSquare).small().text_color(theme.warning))
            .child(if count == 1 { "The agent has a question".to_owned() } else { format!("The agent has {count} questions") })
            .child(div().flex_1())
            .when(count > 1, |el| el.child(QuestionnaireProgress::new(state).xsmall()))
            .child(
                Button::new("skip-questions")
                    .ghost()
                    .xsmall()
                    .label(if count == 1 { "Skip" } else { "Skip all" })
                    .tooltip("Tell the agent you’d rather not answer")
                    .on_click(cx.listener(|this, _, window, cx| this.skip_questions(window, cx))),
            );
        let mut questionnaire = Questionnaire::new(state).small();
        for q in &self.questions {
            let name = q.name();
            let chosen: Vec<SharedString> = state.read(cx).answer(&name).map(|a| a.choices().to_vec()).unwrap_or_default();
            let preview = previewed(q, &chosen).map(|o| {
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("Preview · {}", o.label)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("question-preview-{}", q.request.0)))
                            .max_h(rems(16.))
                            .overflow_y_scroll()
                            .text_sm()
                            .child(TextView::markdown(SharedString::from(format!("preview-{}-{}", q.request.0, o.label)), o.preview.clone())),
                    )
            });
            questionnaire = questionnaire.child(
                QuestionnaireItem::new(state, name.clone())
                    .when(!q.header.is_empty(), |el| {
                        el.child(
                            div().flex().child(
                                div()
                                    .px_1p5()
                                    .rounded(theme.radius)
                                    .bg(theme.warning.opacity(0.12))
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.warning)
                                    .child(q.header.clone()),
                            ),
                        )
                    })
                    .child(QuestionnaireTitle::new(state, name.clone()))
                    .child(QuestionnaireChoices::new(state, name.clone()).children(
                        // Label and description come from the definition.
                        q.options.iter().map(|o| QuestionnaireChoice::new(state, name.clone(), o.label.clone())),
                    ))
                    .children(preview)
                    .child(QuestionnaireInput::new(state, name.clone()))
                    .child({
                        // Files for this answer (a screenshot, a log).
                        let request = q.request;
                        let files = self.files.get(&request).cloned().unwrap_or_default();
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .children(files.into_iter().map(|a| {
                                let hash = a.hash.clone();
                                h_flex()
                                    .gap_1()
                                    .h_6()
                                    .pl_2()
                                    .rounded(theme.radius)
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_xs()
                                    .child(Icon::new(Lucide::Paperclip).xsmall())
                                    .child(div().max_w(rems(12.)).truncate().child(a.name.clone()))
                                    .child(
                                        Button::new(SharedString::from(format!("answer-file-{}-{}", request.0, a.hash)))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .named_tooltip("Remove")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(q) = this.questions.as_mut()
                                                    && let Some(files) = q.files.get_mut(&request)
                                                {
                                                    files.retain(|f| f.hash != hash);
                                                    cx.notify();
                                                }
                                            })),
                                    )
                            }))
                            .child(
                                Button::new(("answer-attach", request.0))
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::Paperclip)
                                    .label("Attach files")
                                    .tooltip("Send files with this answer; the agent reads them")
                                    .on_click(cx.listener(move |this, _, window, cx| this.attach_to_answer(request, window, cx))),
                            )
                    })
                    .child(QuestionnaireError::new(state, name)),
            );
        }
        questionnaire = questionnaire.child(
            QuestionnaireActions::new(state)
                .child(QuestionnairePrevious::new(state))
                .child(QuestionnaireNext::new(state))
                .child(QuestionnaireSubmit::new(state)),
        );
        v_flex()
            .mb_2()
            .p_3()
            .gap_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.warning.opacity(0.55))
            .bg(theme.background)
            .child(header)
            .child(questionnaire)
            .into_any_element()
    }
}

use gpui_kit::prelude::FluentBuilder as _;
use crate::ui::NamedTooltip as _;

#[cfg(test)]
mod tests {
    use super::{Question, answer_text, pending, previewed};
    use gpui_kit::SharedString;
    use orbit_proto::*;

    #[test]
    fn answers_put_each_choice_on_its_own_line_then_your_words() {
        let choices: Vec<SharedString> = vec!["Red, warm".into(), "Blue".into()];
        assert_eq!(answer_text(&choices, Some("  and green ")), "Red, warm\nBlue\nand green");
        assert_eq!(answer_text(&[], Some("just this")), "just this");
        assert_eq!(answer_text(&choices[..1], Some("   ")), "Red, warm");
    }

    #[test]
    fn pending_questions_drop_blank_and_repeated_options() {
        let request = |kind| PendingRequest {
            item: ItemId(1),
            request: AgentRequest { id: RequestId::new(), provider_ref: String::new(), kind, resolution: None, choices: Vec::new() },
            created_ms: 0,
        };
        let thread = Thread {
            pending: vec![
                request(RequestKind::Command { command: "ls".into(), cwd: String::new(), reason: String::new() }),
                request(RequestKind::Question {
                    header: String::new(),
                    question: "Which?".into(),
                    options: vec![
                        QuestionOption::new("A", " The first "),
                        " ".into(),
                        QuestionOption::new("A", "A repeat"),
                        "B".into(),
                    ],
                    multi_select: true,
                }),
            ],
            ..Default::default()
        };
        let questions = pending(&thread);
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].options, vec![QuestionOption::new("A", "The first"), QuestionOption::new("B", "")]);
        assert!(questions[0].multi);
    }

    #[test]
    fn the_preview_follows_the_choice() {
        let q = Question {
            request: RequestId(1),
            header: "Layout".into(),
            text: "Which?".into(),
            options: vec![
                QuestionOption::new("Plain", ""),
                QuestionOption { label: "Sidebar".into(), description: String::new(), preview: "| a |".into() },
                QuestionOption { label: "Tabs".into(), description: String::new(), preview: "[ a | b ]".into() },
            ],
            multi: false,
        };
        assert_eq!(previewed(&q, &[]).unwrap().label, "Sidebar", "the first with a preview");
        assert_eq!(previewed(&q, &["Tabs".into()]).unwrap().label, "Tabs");
        assert_eq!(previewed(&q, &["Plain".into()]).unwrap().label, "Sidebar", "a choice without one keeps the first");
    }
}
