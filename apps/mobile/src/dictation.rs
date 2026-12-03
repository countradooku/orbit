//! Dictation in the composer: Dictate starts the microphone, a pill shows
//! the time, the words heard so far and a warning thirty seconds before the
//! five-minute cap, and Done puts the words into the draft (Cancel drops
//! them).
//!
//! Where the words are recognized is the user's choice (More › Dictation):
//! on the phone by default, with its on-device recognizer
//! (`orbit-mobile-voice` behind nsh-extra's `Speech`), so no audio leaves
//! the phone; or on the paired computer, which gets the recording and
//! transcribes it with Whisper (`OrbitCore::transcribe_on_host`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::storage::Storage;
use nsh_extra::speech::{SpeechEvent, SpeechRecognition, SpeechRequest};
use orbit_mobile::{CapState, DictationEngine, HostSpeechModel, cap_state, clock_label, place_transcript, to_host_audio};
use orbit_mobile_voice::Recording;

use crate::store::Store;
use crate::ui::{caption, card, section_title, text_button};

/// The storage key of where dictation is recognized.
const ENGINE_ENTRY: &str = "orbit.dictation";

/// Where dictation is recognized, as the user last picked.
pub fn engine() -> DictationEngine {
    Storage::get_item(ENGINE_ENTRY).map(|s| DictationEngine::from_storage(&s)).unwrap_or_default()
}

fn set_engine(engine: &DictationEngine) {
    if Storage::set_item(ENGINE_ENTRY, engine.to_storage()).is_err() {
        Store::get().say("This device has no room to keep the setting.");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    /// The microphone is on (or the system is asking for it).
    Listening,
    /// Done was pressed: the last words are on their way.
    Finishing,
}

/// What is listening.
enum Active {
    Phone(Rc<RefCell<SpeechRecognition>>),
    Computer { recording: Recording, model: String },
}

/// One composer's dictation. Cheap to copy: signals and handles.
#[derive(Clone, Copy)]
pub struct Dictation {
    pub phase: Signal<Phase>,
    /// The words heard so far (the phone shows them as they come).
    pub heard: Signal<String>,
    pub elapsed: Signal<Duration>,
    /// Where this one is recognized, for the pill's words.
    on_host: Signal<bool>,
    active: Stored<Option<Active>>,
    ticker: Stored<Option<Spawned<()>>>,
    /// Bumped for each dictation: an old one's late events change nothing.
    serial: Signal<u64>,
    draft: Signal<String>,
    /// The composer's owner: tasks outlive the button that started them
    /// (Dictate hides while dictating) and end with the composer.
    owner: Owner,
}

impl Dictation {
    pub fn new(draft: Signal<String>) -> Dictation {
        Dictation {
            phase: signal(Phase::Idle),
            heard: signal(String::new()),
            elapsed: signal(Duration::ZERO),
            on_host: signal(false),
            active: stored(None),
            ticker: stored(None),
            serial: signal(0),
            draft,
            owner: Owner::current(),
        }
    }

    pub fn is_on(&self) -> bool {
        self.phase.get() != Phase::Idle
    }

    /// Runs `task` under the composer.
    fn run(self, task: impl std::future::Future<Output = ()> + 'static) {
        self.owner.run(|| {
            spawn(task);
        });
    }

    /// Starts listening where the user picked.
    pub fn start(self) {
        if self.phase.get_untracked() != Phase::Idle {
            return;
        }
        let serial = self.serial.get_untracked() + 1;
        self.serial.set(serial);
        self.heard.set(String::new());
        self.elapsed.set(Duration::ZERO);
        self.phase.set(Phase::Listening);
        let engine = engine();
        self.on_host.set(engine.is_host());
        match engine {
            DictationEngine::Phone => self.listen_on_phone(serial),
            DictationEngine::Host { model } => {
                self.active.replace(Some(Active::Computer { recording: orbit_mobile_voice::record(), model }));
            }
        }
        let started = Instant::now();
        let ticker = self.owner.run(|| set_interval(Duration::from_millis(250), move || self.tick(serial, started)));
        self.ticker.replace(Some(ticker));
    }

    fn listen_on_phone(self, serial: u64) {
        let mut request = SpeechRequest::default();
        request.interim = true;
        let recognition = Rc::new(RefCell::new(nsh_extra::speech::recognize(request)));
        self.active.replace(Some(Active::Phone(recognition.clone())));
        self.run(async move {
            let mut last = String::new();
            loop {
                let event = std::future::poll_fn(|cx| recognition.borrow_mut().poll_next(cx)).await;
                if self.serial.get_untracked() != serial {
                    return;
                }
                match event {
                    Some(SpeechEvent::Result { text, .. }) => {
                        last = text.clone();
                        self.heard.set(text);
                    }
                    Some(SpeechEvent::End { error }) => {
                        let cancelled = self.phase.get_untracked() == Phase::Idle;
                        self.end(serial);
                        if cancelled {
                            return;
                        }
                        match error {
                            None => self.land(&last),
                            Some(error) => Store::get().say(orbit_mobile_voice::explain(error).0),
                        }
                        return;
                    }
                    Some(_) => {}
                    None => {
                        self.end(serial);
                        return;
                    }
                }
            }
        });
    }

    /// Each quarter second while listening: the timer, the cap, and a
    /// recording that ended on its own (refused, the microphone lost).
    fn tick(self, serial: u64, started: Instant) {
        if self.serial.get_untracked() != serial || self.phase.get_untracked() != Phase::Listening {
            return;
        }
        let elapsed = started.elapsed();
        self.elapsed.set(elapsed);
        let ended = self.active.with(|a| matches!(a, Some(Active::Computer { recording, .. }) if recording.has_ended()));
        if ended || cap_state(elapsed) == CapState::Reached {
            self.done();
        }
    }

    /// Done: the words go into the draft once the recognizer (or the
    /// computer) has them all.
    pub fn done(self) {
        if self.phase.get_untracked() != Phase::Listening {
            return;
        }
        self.phase.set(Phase::Finishing);
        let serial = self.serial.get_untracked();
        match self.active.replace(None) {
            Some(Active::Phone(recognition)) => {
                recognition.borrow().stop();
                self.active.replace(Some(Active::Phone(recognition)));
            }
            Some(Active::Computer { recording, model }) => {
                self.run(async move {
                    let captured = recording.finish().await;
                    if self.serial.get_untracked() != serial {
                        return;
                    }
                    let store = Store::get();
                    let audio = match captured {
                        Ok(captured) => to_host_audio(&captured.samples, captured.rate),
                        Err(error) => {
                            self.end(serial);
                            store.say(orbit_mobile_voice::explain(error).0);
                            return;
                        }
                    };
                    let Some(core) = store.core() else {
                        self.end(serial);
                        return;
                    };
                    let words = core.transcribe_on_host(model, audio, None).await;
                    if self.serial.get_untracked() != serial {
                        return;
                    }
                    self.end(serial);
                    match words {
                        Ok(words) => self.land(&words),
                        Err(error) => store.say(error.message),
                    }
                });
            }
            None => self.end(serial),
        }
    }

    /// Cancel: the microphone stops and nothing reaches the draft.
    pub fn cancel(self) {
        let serial = self.serial.get_untracked();
        self.phase.set(Phase::Idle);
        match self.active.replace(None) {
            Some(Active::Phone(recognition)) => recognition.borrow().abort(),
            Some(Active::Computer { recording, .. }) => recording.abort(),
            None => {}
        }
        self.end(serial);
        // Late answers of this one are dropped.
        self.serial.set(serial + 1);
    }

    fn end(self, serial: u64) {
        if self.serial.get_untracked() != serial {
            return;
        }
        self.phase.set(Phase::Idle);
        self.heard.set(String::new());
        self.active.replace(None);
        if let Some(ticker) = self.ticker.replace(None) {
            ticker.cancel();
        }
    }

    fn land(self, words: &str) {
        if words.trim().is_empty() {
            Store::get().say("Nothing was heard.");
            return;
        }
        self.draft.update(|draft| *draft = place_transcript(draft, words));
    }
}

/// What the pill says under the timer.
pub fn status_line(phase: Phase, on_host: bool, heard: &str, elapsed: Duration) -> String {
    match phase {
        Phase::Idle => String::new(),
        Phase::Finishing if on_host => "Transcribing on the computer…".to_owned(),
        Phase::Finishing => "Finishing…".to_owned(),
        Phase::Listening => match cap_state(elapsed) {
            CapState::Ending { seconds_left } => format!("Stops in {seconds_left} s"),
            _ if !heard.is_empty() => heard.to_owned(),
            _ if on_host => "Recording for the computer…".to_owned(),
            _ => "Listening…".to_owned(),
        },
    }
}

/// The pill above the composer's field while dictating.
pub fn pill(dictation: Dictation) -> impl IntoElement {
    when(move || dictation.is_on(), move || {
        card()
            .test_id("dictation")
            .accessibility_live_region(|| nsh_core::LiveRegion::Polite)
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                text(move || clock_label(dictation.elapsed.get()))
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || theme().destructive),
            )
            .child(
                text(move || status_line(dictation.phase.get(), dictation.on_host.get(), &dictation.heard.get(), dictation.elapsed.get()))
                    .test_id("dictation-words")
                    .flex_1()
                    .number_of_lines(3)
                    .text_size(px(14.0))
                    .text_color(move || theme().card_foreground),
            )
            .child(text_button("Cancel dictation", move || dictation.cancel()))
            .child(when(move || dictation.phase.get() == Phase::Listening, move || text_button("Done", move || dictation.done())))
    })
}

/// More › Dictation: where the words are recognized, and the computer's
/// models.
pub fn settings_view() -> impl IntoElement {
    let store = Store::get();
    let chosen = signal(engine());
    let models: Signal<Option<Result<Vec<HostSpeechModel>, String>>> = signal(None);
    let installing: Signal<Option<String>> = signal(None);
    let load = move || {
        let Some(core) = store.core() else { return };
        spawn(async move {
            let answer = core.host_speech_models().await.map_err(|e| e.message);
            models.set(Some(answer));
        });
    };
    let pick = move |engine: DictationEngine| {
        set_engine(&engine);
        if engine.is_host() && models.get_untracked().is_none() {
            load();
        }
        chosen.set(engine);
    };
    if chosen.get_untracked().is_host() {
        load();
    }
    scroll().flex_1().child(
        view()
            .pb_6()
            .child(section_title("Recognize speech"))
            .child(choice(
                "On this phone",
                "The phone’s own recognizer, on the device. Audio stays on the phone.",
                move || !chosen.get().is_host(),
                move || pick(DictationEngine::Phone),
            ))
            .child(choice(
                "On the computer",
                "The recording goes to the paired computer, which transcribes it with Whisper. Nothing is sent anywhere else.",
                move || chosen.get().is_host(),
                move || {
                    let model = match chosen.get_untracked() {
                        DictationEngine::Host { model } => model,
                        DictationEngine::Phone => orbit_mobile::DEFAULT_HOST_MODEL.to_owned(),
                    };
                    pick(DictationEngine::Host { model });
                },
            ))
            .child(when(move || chosen.get().is_host(), move || {
                view().child(section_title("The computer’s model")).child(dynamic(move || match models.get() {
                    None => view().px_4().py_3().child(caption("Asking the computer…")).into_element(),
                    Some(Err(message)) => view().px_4().py_3().child(caption(SharedString::from(message))).into_element(),
                    Some(Ok(list)) => view()
                        .child(
                            list.into_iter()
                                .map(|m| {
                                    let id = m.id.clone();
                                    let selected = move || matches!(chosen.get(), DictationEngine::Host { model } if model == id);
                                    let detail = if m.installed { "Installed" } else { "Not installed on the computer" };
                                    let id = m.id.clone();
                                    let install = (!m.installed).then(|| {
                                        let id = m.id.clone();
                                        let busy = id.clone();
                                        when(move || installing.get().as_deref() != Some(busy.as_str()), {
                                            let id = id.clone();
                                            move || {
                                                let id = id.clone();
                                                text_button(format!("Install {id}"), move || {
                                                    let Some(core) = store.core() else { return };
                                                    let id = id.clone();
                                                    installing.set(Some(id.clone()));
                                                    spawn(async move {
                                                        let answer = core.install_host_speech_model(id).await.map_err(|e| e.message);
                                                        installing.set(None);
                                                        match answer {
                                                            Ok(list) => models.set(Some(Ok(list))),
                                                            Err(message) => store.say(message),
                                                        }
                                                    });
                                                })
                                            }
                                        })
                                        .otherwise(|| caption("Installing…"))
                                    });
                                    view()
                                        .child(choice(m.id.clone(), detail, selected, move || pick(DictationEngine::Host { model: id.clone() })))
                                        .child(install.map(|i| view().px_4().child(i)))
                                })
                                .collect::<Vec<_>>(),
                        )
                        .into_element(),
                }))
            })),
    )
}

fn choice(
    label: impl Into<String>,
    detail: &'static str,
    selected: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label: String = label.into();
    let spoken = label.clone();
    let selected = Rc::new(selected);
    let check = selected.clone();
    view()
        .role(AccessibilityRole::Button)
        .label(move || if selected() { format!("{spoken}, selected") } else { spoken.clone() })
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
                .child(caption(detail)),
        )
        .child(when(move || check(), || text("✓").text_size(px(16.0)).text_color(move || theme().primary)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pill_says_what_is_happening() {
        let second = Duration::from_secs(1);
        assert_eq!(status_line(Phase::Listening, false, "", second), "Listening…");
        assert_eq!(status_line(Phase::Listening, true, "", second), "Recording for the computer…");
        assert_eq!(status_line(Phase::Listening, false, "fix the", second), "fix the");
        assert_eq!(status_line(Phase::Listening, false, "fix the", Duration::from_secs(290)), "Stops in 10 s");
        assert_eq!(status_line(Phase::Finishing, true, "", second), "Transcribing on the computer…");
        assert_eq!(status_line(Phase::Finishing, false, "x", second), "Finishing…");
        assert_eq!(status_line(Phase::Idle, false, "x", second), "");
    }
}
