//! The composer under a thread's timeline: a Markdown message (lists
//! continue and code fences close as on the desktop, with a preview),
//! photos and files attached from the system's pickers, chips for the
//! model, its options, the mode and the access level (each opens the
//! thread's settings page), the queue of messages waiting for the turn
//! (reorder, edit, Send now, remove), and Stop, then Force stop four
//! seconds later when the agent won't stop. Dictate fills the draft by
//! voice (`crate::dictation`).
//!
//! What it shows is the core's `ComposerState` for the open thread; every
//! button calls a core command.

use std::time::Duration;

use nsh_base::{input, text_view, theme};
use nsh_core::picker::{FilePickRequest, PickRequest, PickedStatus};
use nsh_core::prelude::*;
use orbit_mobile::{AttachmentRef, ComposerState, ConfigChange, QueuedRow, Upload};

use crate::store::{Route, Store};
use crate::ui::{Tone, button, caption, card, section_title, text_button};

/// What the composer holds before it is sent.
#[derive(Clone, Copy)]
struct Draft {
    text: Signal<String>,
    attached: Signal<Vec<AttachmentRef>>,
    /// Uploads still on their way.
    uploading: Signal<u32>,
    preview: Signal<bool>,
    /// Stop was pressed and the turn still runs: Force stop shows after a
    /// while.
    force: Signal<bool>,
}

/// The chips' line: "Claude Code · Sonnet", then the options, mode and
/// access.
pub fn chips(state: &ComposerState) -> Vec<String> {
    let mut chips = vec![state.model_label.clone()];
    chips.extend(state.option_labels.iter().cloned());
    chips.push(state.mode_label().to_owned());
    chips.push(state.access_label().to_owned());
    chips.retain(|c| !c.is_empty());
    chips
}

/// The composer of thread `thread`.
pub fn composer_bar(thread: u64) -> impl IntoElement {
    let store = Store::get();
    let draft = Draft { text: signal(String::new()), attached: signal(Vec::new()), uploading: signal(0), preview: signal(false), force: signal(false) };
    let state = store.composer;
    let running = move || state.with(|s| s.as_ref().is_some_and(|s| s.running));
    // Force stop is offered again only after another Stop.
    effect(move || {
        if !running() {
            draft.force.set(false);
        }
    });
    let dictation = crate::dictation::Dictation::new(draft.text);
    let can_send = move || {
        !dictation.is_on() && draft.uploading.get() == 0 && (!draft.text.with(|t| t.trim().is_empty()) || !draft.attached.with(Vec::is_empty))
    };
    let send = move || {
        if !can_send() {
            return;
        }
        let Some(core) = store.core() else { return };
        core.send(thread, draft.text.get_untracked().trim_end().to_owned(), draft.attached.get_untracked());
        draft.text.set(String::new());
        draft.attached.set(Vec::new());
        draft.preview.set(false);
    };
    // Floating chrome: glass on iOS, a surface container on Android.
    crate::look::floating(view())
        .test_id("composer")
        .border_t_1()
        .border_color(move || theme().border)
        .px_3()
        .pt_2()
        .pb_safe_area()
        .gap_2()
        .child(queue_view(thread))
        .child(attachments_row(draft))
        .child(crate::dictation::pill(dictation))
        .child(when(move || draft.preview.get(), move || {
            view()
                .max_h(px(220.0))
                .child(scroll().child(text_view().markdown(move || Some(SharedString::from(draft.text.get()))).text_color(move || theme().foreground)))
        }).otherwise(move || {
            input()
                .test_id("composer-input")
                .label("Message")
                .placeholder(move || if running() { "Queue a message" } else { "Message the agent" })
                .multiline(true)
                .value(move || draft.text.get())
                .on_change(move |next: &str| {
                    let old = draft.text.get_untracked();
                    draft.text.set(orbit_mobile::markdown::on_change(&old, next).unwrap_or_else(|| next.to_owned()));
                })
                .max_h(px(160.0))
                .px_3()
                .py(px(10.0))
                .rounded(move || theme().radius)
                .border_1()
                .border_color(move || theme().input)
                .text_size(px(16.0))
                .text_color(move || theme().foreground)
        }))
        .child(chips_row(thread))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(text_button("Photo", move || pick(draft, true)))
                .child(text_button("File", move || pick(draft, false)))
                .child(when(move || !dictation.is_on(), move || text_button("Dictate", move || dictation.start())))
                .child(
                    when(move || draft.preview.get(), move || text_button("Edit", move || draft.preview.set(false)))
                        .otherwise(move || text_button("Preview", move || draft.preview.set(true))),
                )
                .child(view().flex_1())
                .child(when(running, move || {
                    view()
                        .flex_row()
                        .gap_1()
                        .child(when(move || draft.force.get(), move || {
                            text_button("Force stop", move || {
                                if let Some(core) = store.core() {
                                    core.force_stop(thread);
                                }
                            })
                        }))
                        .child(text_button("Stop", move || {
                            if let Some(core) = store.core() {
                                core.stop(thread);
                            }
                            let force = draft.force;
                            set_timeout(Duration::from_secs(4), move || force.set(true));
                        }))
                }))
                .child(button("Send", Tone::Primary, can_send, send)),
        )
}

/// The chips that open the thread's settings.
fn chips_row(thread: u64) -> impl IntoElement {
    let store = Store::get();
    when(move || store.composer.with(Option::is_some), move || {
        view()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .role(AccessibilityRole::Button)
            .label("Thread settings")
            .on_press(move || store.push(Route::Settings(thread)))
            .child(each(
                move || store.composer.with(|s| s.as_ref().map(chips).unwrap_or_default()),
                |chip: &String| chip.clone(),
                |chip, _| {
                    text(move || chip.get())
                        .px_2()
                        .py(px(3.0))
                        .rounded(px(10.0))
                        .bg(move || theme().secondary)
                        .text_size(px(12.0))
                        .text_color(move || theme().secondary_foreground)
                },
            ))
    })
}

fn attachments_row(draft: Draft) -> impl IntoElement {
    view()
        .flex_row()
        .flex_wrap()
        .gap_1()
        .child(each(
            move || draft.attached.get(),
            |a: &AttachmentRef| a.hash.clone(),
            move |a, _| {
                let file = a.get_untracked();
                let hash = file.hash.clone();
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .rounded(px(10.0))
                    .bg(move || theme().secondary)
                    .child(text(file.name.clone()).text_size(px(12.0)).text_color(move || theme().secondary_foreground))
                    .child(text_button(format!("Remove {}", file.name), move || {
                        let hash = hash.clone();
                        draft.attached.update(|list| list.retain(|x| x.hash != hash));
                    }))
            },
        ))
        .child(when(move || draft.uploading.get() > 0, || caption("Uploading…")))
}

/// Shows the system's picker for photos (`images`) or files and uploads
/// what the user picks to the host.
fn pick(draft: Draft, images: bool) {
    let store = Store::get();
    spawn(async move {
        let picked = if images {
            let mut request = PickRequest::new(true, 10);
            request.max_dimension = Some(DevicePixels(2048));
            pick_images(request).await
        } else {
            pick_files(FilePickRequest::new(true, 10).max_size(orbit_mobile::MAX_UPLOAD_BYTES as u64)).await
        };
        for file in picked {
            if file.status != PickedStatus::Read {
                store.say(format!("{} is too large to send from the phone.", file.name));
                continue;
            }
            let Some(core) = store.core() else { return };
            draft.uploading.update(|n| *n += 1);
            let upload = Upload { name: file.name.clone(), mime: file.mime.clone(), data: file.data.bytes().to_vec() };
            match core.upload(upload).await {
                Ok(attachment) => draft.attached.update(|list| list.push(attachment)),
                Err(error) => store.say(error.message),
            }
            draft.uploading.update(|n| *n -= 1);
        }
    });
}

/// The messages waiting for the turn to end.
fn queue_view(thread: u64) -> impl IntoElement {
    let store = Store::get();
    let queue = move || store.composer.with(|s| s.as_ref().map(|s| s.queue.clone()).unwrap_or_default());
    when(move || !queue().is_empty(), move || {
        card()
            .test_id("queue")
            .child(caption(move || format!("Queued · {}", queue().len())))
            .child(each(queue, |q: &QueuedRow| format!("{}:{}:{}", q.id, q.attachments, q.text), move |q, index| queued_row(thread, q.get_untracked(), index)))
    })
}

fn queued_row(thread: u64, row: QueuedRow, index: ReadSignal<usize>) -> impl IntoElement {
    let store = Store::get();
    let editing = signal(false);
    let text_now = signal(row.text.clone());
    let id = row.id;
    let core = move || store.core();
    view()
        .gap_1()
        .child(when(move || editing.get(), move || {
            view()
                .gap_1()
                .child(
                    input()
                        .test_id("queued-edit")
                        .label("Queued message")
                        .multiline(true)
                        .value(move || text_now.get())
                        .on_change(move |t: &str| text_now.set(t.to_owned()))
                        .px_2()
                        .py_1()
                        .border_1()
                        .rounded(move || theme().radius)
                        .border_color(move || theme().input)
                        .text_color(move || theme().foreground),
                )
                .child(view().flex_row().gap_1().child(text_button("Save", move || {
                    if let Some(core) = core() {
                        core.edit_queued(thread, id, text_now.get_untracked());
                    }
                    editing.set(false);
                })).child(text_button("Cancel", move || editing.set(false))))
        }).otherwise(move || {
            let text_shown = row.text.clone();
            let files = row.attachments;
            view()
                .gap_1()
                .child(text(text_shown).number_of_lines(3).text_size(px(14.0)).text_color(move || theme().card_foreground))
                .child((files > 0).then(|| caption(SharedString::from(format!("{files} attachment{}", if files == 1 { "" } else { "s" })))))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .child(text_button("Send now", move || {
                            if let Some(core) = core() {
                                core.send_now(thread, id);
                            }
                        }))
                        .child(when(move || index.get() > 0, move || {
                            text_button("Move up", move || {
                                if let Some(core) = core() {
                                    core.move_queued(thread, id, index.get_untracked().saturating_sub(1) as u32);
                                }
                            })
                        }))
                        .child(text_button("Edit", move || editing.set(true)))
                        .child(text_button("Remove", move || {
                            if let Some(core) = core() {
                                core.remove_queued(thread, id);
                            }
                        })),
                )
        }))
}

/// The thread's settings page: model, its options, mode and access.
pub fn settings_view(thread: u64) -> impl IntoElement {
    let store = Store::get();
    let set = move |change: ConfigChange| {
        if let Some(core) = store.core() {
            core.set_config(thread, change);
        }
    };
    scroll().flex_1().child(dynamic(move || {
        let Some(state) = store.composer.get() else {
            return view().p_4().child(caption("Loading the thread…")).into_element();
        };
        let mut page = view().pb_6();
        if !state.models.is_empty() {
            page = page.child(section_title("Model")).child(
                state
                    .models
                    .iter()
                    .map(|m| {
                        let change = ConfigChange::Model { instance: m.instance.clone(), slug: m.slug.clone() };
                        choice_row(format!("{} · {}", m.provider, m.label), String::new(), m.selected, move || set(change.clone()))
                    })
                    .collect::<Vec<_>>(),
            );
        }
        for option in &state.options {
            page = page.child(section_title(option.label.clone()));
            match option.toggle {
                Some(on) => {
                    let id = option.id.clone();
                    page = page.child(choice_row(if on { "On" } else { "Off" }.to_owned(), "Tap to turn it ".to_owned() + if on { "off" } else { "on" }, on, move || {
                        set(ConfigChange::Toggle { option: id.clone(), on: !on })
                    }));
                }
                None => {
                    page = page.child(
                        option
                            .choices
                            .iter()
                            .map(|c| {
                                let change = ConfigChange::Choice { option: option.id.clone(), value: c.id.clone() };
                                choice_row(c.label.clone(), c.detail.clone(), c.selected, move || set(change.clone()))
                            })
                            .collect::<Vec<_>>(),
                    );
                }
            }
        }
        page = page.child(section_title("Mode")).child(
            state
                .modes
                .iter()
                .map(|m| {
                    let change = ConfigChange::Mode(m.id.clone());
                    choice_row(m.label.clone(), m.detail.clone(), m.selected, move || set(change.clone()))
                })
                .collect::<Vec<_>>(),
        );
        page = page.child(section_title("Access")).child(
            state
                .accesses
                .iter()
                .map(|a| {
                    let change = ConfigChange::Access(a.id.clone());
                    choice_row(a.label.clone(), a.detail.clone(), a.selected, move || set(change.clone()))
                })
                .collect::<Vec<_>>(),
        );
        page.into_element()
    }))
}

fn choice_row(label: String, detail: String, selected: bool, on_press: impl Fn() + 'static) -> impl IntoElement {
    view()
        .role(AccessibilityRole::Button)
        .label(if selected { format!("{label}, selected") } else { label.clone() })
        .flex_row()
        .items_center()
        .gap_3()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(move || theme().border)
        .active(|s| s.opacity(0.7))
        .on_press(on_press)
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(text(label).text_size(px(16.0)).text_color(move || theme().foreground))
                .child((!detail.is_empty()).then(|| caption(SharedString::from(detail)))),
        )
        .child(selected.then(|| text("✓").text_size(px(16.0)).text_color(move || theme().primary)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_name_the_model_its_options_mode_and_access() {
        let state = ComposerState {
            thread: 1,
            running: false,
            model_label: "Claude Code · Sonnet".into(),
            option_labels: vec!["High".into()],
            models: vec![],
            options: vec![],
            modes: vec![orbit_mobile::PickerChoice { id: "plan".into(), label: "Plan".into(), detail: String::new(), selected: true }],
            accesses: vec![],
            queue: vec![],
        };
        assert_eq!(chips(&state), vec!["Claude Code · Sonnet", "High", "Plan"]);
    }
}
