//! A request card: an approval, a question or a plan, answered in place,
//! in the timeline and in the Inbox. The core chose and labelled the
//! buttons (`RequestCard::choices`), the same rules as the desktop's cards.

use nsh_base::{text_view, theme};
use nsh_core::prelude::*;
use orbit_mobile::{Answer, ChoiceTone, RequestCard, RequestType};

use crate::store::Store;
use crate::ui::{Tone, button, caption, card};

fn tone(choice: ChoiceTone) -> Tone {
    match choice {
        ChoiceTone::Allow | ChoiceTone::AllowForSession | ChoiceTone::AllowAlways => Tone::Primary,
        ChoiceTone::Cancel => Tone::Destructive,
        ChoiceTone::Deny | ChoiceTone::Other => Tone::Secondary,
    }
}

/// The card for `request`, answered with the core's `answer`.
pub fn request_card(request: RequestCard) -> impl IntoElement {
    let store = Store::get();
    let answered = signal(!request.resolution.is_empty());
    let reply = signal(String::new());
    let RequestCard { thread, request: id, kind, title, detail, path, options, choices, more, resolution, .. } = request;
    let send = move |answer: Answer| {
        if answered.get_untracked() {
            return;
        }
        answered.set(true);
        if let Some(core) = &store.core() {
            core.answer(thread, id, answer);
        }
    };
    let detail_view = match kind {
        RequestType::Plan => text_view().markdown(detail).text_color(move || theme().card_foreground).into_element(),
        _ if detail.is_empty() => view().into_element(),
        RequestType::Question => text(detail).text_size(px(15.0)).text_color(move || theme().card_foreground).into_element(),
        _ => text(detail)
            .number_of_lines(12)
            .font_family(move || theme().font_mono.clone().unwrap_or_else(|| SharedString::from("monospace")))
            .text_size(px(13.0))
            .text_color(move || theme().card_foreground)
            .into_element(),
    };
    card()
        .test_id("request-card")
        .child(text(title).font_weight(FontWeight::SEMIBOLD).text_size(px(16.0)).text_color(move || theme().card_foreground))
        .child((!path.is_empty()).then(|| caption(SharedString::from(path))))
        .child(detail_view)
        .child(when(move || answered.get(), {
            let resolution = if resolution.is_empty() { "Answered".to_owned() } else { resolution };
            move || caption(SharedString::from(resolution.clone()))
        })
        .otherwise(move || {
            let options = options.clone();
            let choices = choices.clone();
            let more = more.clone();
            view()
                .gap_2()
                // A question: its suggested answers, then free text.
                .child(options.into_iter().map(move |option| {
                    let label = option.label.clone();
                    view()
                        .gap_1()
                        .child(button(option.label.clone(), Tone::Secondary, || true, move || send(Answer::Text { text: label.clone() })))
                        .child((!option.description.is_empty()).then(|| caption(SharedString::from(option.description))))
                }).collect::<Vec<_>>())
                .child((kind == RequestType::Question).then(|| {
                    view()
                        .gap_2()
                        .child(
                            nsh_base::input()
                                .test_id("request-reply")
                                .label("Your answer")
                                .placeholder("Your answer")
                                .value(move || reply.get())
                                .on_change(move |t: &str| reply.set(t.to_owned()))
                                .px_3()
                                .py(px(10.0))
                                .rounded(move || theme().radius)
                                .border_1()
                                .border_color(move || theme().input)
                                .text_color(move || theme().foreground),
                        )
                        .child(button("Send answer", Tone::Primary, move || !reply.with(|r| r.trim().is_empty()), move || {
                            send(Answer::Text { text: reply.get_untracked().trim().to_owned() })
                        }))
                }))
                .child(choices.into_iter().chain(more).map(move |choice| {
                    let answer = choice.answer.clone();
                    button(choice.label, tone(choice.tone), || true, move || send(answer.clone()))
                }).collect::<Vec<_>>())
        }))
}
