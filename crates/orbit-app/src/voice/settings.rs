//! Settings › Voice: the model, the language, the vocabulary, the
//! microphone and how the shortcut behaves.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::progress::Progress as ProgressBar;
use crate::settings::kit::{RenderOptions, SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_kit::component::speech::{SpeechState, SpeechWaveform};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_voice::catalog::{MODELS, ModelInfo};
use orbit_voice::control::Mode;
use orbit_voice::store::{Phase, Status};

use super::mic::{self, HAS_PRIVACY_SETTINGS, Mic};
use super::models::size;
use super::recognizer::LevelOnly;
use super::{VoicePrefs, update_prefs};

/// The page's name in Settings.
pub const PAGE_TITLE: &str = "Voice";

/// Opens Settings on this page.
pub fn open(window: &mut Window, cx: &mut App) {
    crate::settings::open_at(PAGE_TITLE, window, cx);
}

fn prefs(cx: &App) -> &VoicePrefs {
    &crate::prefs::get(cx).voice
}

pub fn page(cx: &App) -> SettingPage {
    let model = super::selected_model(cx);
    SettingPage::new(PAGE_TITLE).groups([
        SettingGroup::new()
            .title("Model")
            .description("Whisper runs on this computer. A model downloads from Hugging Face only when you choose it.")
            .items([
                SettingItem::new("Transcribe with", engine_field())
                    .description(if super::Engine::System.available() {
                        "Whisper, with the model below; Apple Speech: the system’s recognizer, on this Mac only, with \
                         no download, in the languages macOS has offline; or Whisper on the thread’s host: the \
                         recording goes to that host when you stop, and the model is installed there. The \
                         vocabulary’s replacements and the clean-up apply to all three."
                    } else {
                        "Whisper, with the model below, here or on the thread’s host: the recording goes to that \
                         host when you stop, and the model is installed there. Apple Speech is offered on macOS."
                    })
                    .keywords(["engine", "apple speech", "siri", "system", "recognizer", "whisper", "host", "remote"]),
                SettingItem::render(|_, window, cx| super::host::model_row(window, cx)).keywords(["host", "remote", "install"]),
                SettingItem::render(|_, window, cx| models_list(window, cx)).keywords(["whisper", "download", "model", "speech"]),
                SettingItem::new("Use a model file you have", SettingField::render(|_, _, cx| existing_file_button(cx)))
                    .description(
                        "A model file (and its tokenizer.json) from the Hugging Face cache or a folder of yours. Orbit \
                         checks it against the published SHA-256 and copies it in; anything missing is downloaded. \
                         whisper.cpp files (ggml-*.bin, as Handy keeps) are a different format.",
                    )
                    .keywords(["existing", "file", "cache", "hugging face", "handy", "offline", "import"]),
                SettingItem::render(|_, window, cx| test_model(window, cx)).keywords(["test", "model", "transcription", "raw"]),
                SettingItem::new("Language", language_field())
                    .description(if model.english_only {
                        "English-only models always transcribe English. Pick a multilingual model for other languages."
                    } else {
                        "Detect it from the first words, or always use one."
                    })
                    .disabled(model.english_only)
                    .keywords(["language", "locale"]),
                SettingItem::new(
                    "Translate to English",
                    switch(|p| p.translate, |p, v| p.translate = v, false),
                )
                .description("Speak any language; English is inserted.")
                .disabled(model.english_only),
            ]),
        SettingGroup::new().title("Dictation").items([
            SettingItem::new("Shortcut", bound_key(Box::new(super::Dictate)))
                .description("In the composer, the Home prompt, search and settings fields. Rebind voice::Dictate in keybindings.json.")
                .keywords(["shortcut", "hotkey", "push to talk"]),
            SettingItem::new("Steer an agent", bound_key(Box::new(super::SteerByVoice))).description(
                "Say the thread’s name, then the instruction: “api, run the tests”. It is sent without opening the thread.",
            ),
            SettingItem::new("Shortcut mode", mode_field())
                .description("Auto: a tap starts and stops, a hold records until you let go. The mic button always toggles.")
                .keywords(["push to talk", "hold", "toggle"]),
            SettingItem::new("Stop after silence", silence_field())
                .description("In auto and toggle modes, stop once nothing has been said for this long.")
                .keywords(["silence", "timeout", "auto stop"]),
            SettingItem::new("Live preview", switch(|p| p.live_preview, |p, v| p.live_preview = v, true))
                .description("Show the words as you speak. The final text is transcribed again from the whole recording."),
        ]),
        SettingGroup::new().title("Text").items([
            SettingItem::new("Vocabulary", vocabulary_field())
                .layout(Axis::Vertical)
                .description(
                    "Names and terms to spell your way, one per line or comma. “soccer do => sockudo” also fixes what Whisper hears.",
                )
                .keywords(["dictionary", "words", "spelling", "prompt"]),
            SettingItem::new("Add project and file names", switch(|p| p.project_terms, |p, v| p.project_terms = v, true))
                .description("The project’s name and its distinctive file names join the vocabulary."),
            SettingItem::new("Remove filler words", switch(|p| p.remove_fillers, |p, v| p.remove_fillers = v, true))
                .description("“Um”, “uh”, “erm” and the like."),
            SettingItem::new("Fix punctuation and capitals", switch(|p| p.tidy, |p, v| p.tidy = v, true)),
            SettingItem::new("Clean up with a model", switch(|p| p.llm_cleanup, |p, v| p.llm_cleanup = v, false))
                .description(
                    "Before the words go in, the model Settings › Source control uses for text tidies them: punctuation, \
                     mis-hearings, false starts. The transcript (not the audio) goes to that model; if it doesn’t \
                     answer in a few seconds, the words go in as heard.",
                )
                .keywords(["llm", "cleanup", "ai", "polish", "rewrite", "post-processing"]),
        ]),
        SettingGroup::new().title("Microphone").items([
            SettingItem::new("Input", microphone_field(cx, false)).keywords(["microphone", "input", "device", "headset"]),
            SettingItem::new("When it isn’t connected", microphone_field(cx, true))
                .description("The input to use instead (a headset left at the office), before the system default.")
                .keywords(["backup", "fallback", "priority", "microphone", "second"]),
            SettingItem::render(|_, window, cx| mic_test(window, cx)).keywords(["test", "level", "microphone"]),
        ]),
        SettingGroup::new().title("Performance").items([
            SettingItem::new("Use the GPU", switch(|p| p.gpu, |p, v| p.gpu = v, true))
                .description(if orbit_voice::whisper::HAS_GPU_BACKEND {
                    "Metal on this Mac. Off: the CPU only."
                } else {
                    "This build runs Whisper on the CPU. GPU builds use Metal on macOS, or CUDA with the cuda feature."
                })
                .disabled(!orbit_voice::whisper::HAS_GPU_BACKEND),
            SettingItem::new("Unload the model after", unload_field())
                .description("Idle time before the model leaves memory. It loads again in a moment on the next dictation."),
        ]),
        SettingGroup::new().title("Privacy").item(
            SettingItem::new("Audio", SettingField::render(|_, _, cx| muted("Stays on this computer", cx)))
                .description(
                    "Audio is held in memory while you dictate and discarded afterwards. It is never written to disk or sent anywhere.",
                )
                .keywords(["privacy", "offline", "local", "cloud"]),
        ),
    ])
}

fn muted(text: &str, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text.to_owned())
}

fn switch(
    value: impl Fn(&VoicePrefs) -> bool + 'static,
    set: impl Fn(&mut VoicePrefs, bool) + 'static,
    default: bool,
) -> SettingField<bool> {
    SettingField::switch(move |cx| value(prefs(cx)), move |v, cx| update_prefs(cx, |p| set(p, v))).default_value(default)
}

/// A dropdown over values stored as strings.
fn dropdown(
    options: Vec<(SharedString, SharedString)>,
    value: impl Fn(&VoicePrefs) -> String + 'static,
    set: impl Fn(&mut VoicePrefs, String) + 'static,
    default: &str,
    scrollable: bool,
) -> SettingField<SharedString> {
    let read = move |cx: &App| SharedString::from(value(prefs(cx)));
    let write = move |v: SharedString, cx: &mut App| update_prefs(cx, |p| set(p, v.to_string()));
    let field = if scrollable {
        SettingField::scrollable_dropdown(options, read, write)
    } else {
        SettingField::dropdown(options, read, write)
    };
    field.default_value(SharedString::from(default.to_owned()))
}

fn language_field() -> SettingField<SharedString> {
    let mut options = vec![("auto".into(), "Detect automatically".into())];
    options.extend(orbit_voice::languages::LANGUAGES.iter().map(|(code, name)| (SharedString::from(*code), SharedString::from(*name))));
    dropdown(options, |p| p.language.clone(), |p, v| p.language = v, "auto", true)
}

fn engine_field() -> SettingField<SharedString> {
    let mut options = vec![("whisper".into(), "Whisper (in Orbit)".into())];
    if super::Engine::System.available() {
        options.push(("system".into(), "Apple Speech (on this Mac)".into()));
    }
    options.push(("host".into(), "Whisper on the thread’s host".into()));
    dropdown(
        options,
        |p| match p.engine {
            super::Engine::Whisper => "whisper",
            super::Engine::System => "system",
            super::Engine::Host => "host",
        }
        .to_owned(),
        |p, v| {
            p.engine = match v.as_str() {
                "system" => super::Engine::System,
                "host" => super::Engine::Host,
                _ => super::Engine::Whisper,
            }
        },
        "whisper",
        false,
    )
}

fn mode_field() -> SettingField<SharedString> {
    let options = vec![("auto".into(), "Auto".into()), ("hold".into(), "Hold to talk".into()), ("toggle".into(), "Toggle".into())];
    dropdown(
        options,
        |p| match p.mode {
            Mode::Auto => "auto",
            Mode::Hold => "hold",
            Mode::Toggle => "toggle",
        }
        .to_owned(),
        |p, v| {
            p.mode = match v.as_str() {
                "hold" => Mode::Hold,
                "toggle" => Mode::Toggle,
                _ => Mode::Auto,
            }
        },
        "auto",
        false,
    )
}

fn silence_field() -> SettingField<SharedString> {
    let options = [0u32, 5, 10, 30, 60, 120]
        .iter()
        .map(|s| (SharedString::from(s.to_string()), SharedString::from(if *s == 0 { "Never".to_owned() } else { format!("{s} seconds") })))
        .collect();
    dropdown(options, |p| p.silence_timeout.to_string(), |p, v| p.silence_timeout = v.parse().unwrap_or(30), "30", false)
}

fn unload_field() -> SettingField<SharedString> {
    let options = [1u32, 5, 15, 60]
        .iter()
        .map(|m| (SharedString::from(m.to_string()), SharedString::from(if *m == 1 { "1 minute".to_owned() } else { format!("{m} minutes") })))
        .collect();
    dropdown(options, |p| p.unload_minutes.to_string(), |p, v| p.unload_minutes = v.parse().unwrap_or(5), "5", false)
}

fn bound_key(action: Box<dyn Action>) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| match crate::ui::keycaps(action.as_ref(), cx) {
        Some(keys) => keys,
        None => muted("Not bound", cx).into_any_element(),
    })
}

// ── Models ───────────────────────────────────────────────────────────────

/// Onboarding's optional dictation step: download the default model in the
/// background while setup continues.
pub fn onboarding_control(cx: &App) -> AnyElement {
    let Some(voice) = super::voice(cx) else { return div().into_any_element() };
    let theme = cx.theme().clone();
    let model = super::selected_model(cx);
    let models = voice.models.clone();
    let m = models.read(cx);
    let keys = super::shortcut_label(&super::Dictate, cx).unwrap_or_else(|| "Ctrl+M".into());
    if m.is_installed(model) {
        return muted(&format!("Ready. Press {keys} to speak instead of typing."), cx).into_any_element();
    }
    if let Some(p) = m.progress(model) {
        return h_flex()
            .gap_3()
            .child(div().w_32().child(ProgressBar::new("onboarding-voice-progress").value(p.fraction() * 100.0)))
            .child(muted(&format!("Downloading {}… you can continue.", super::setup::describe(model)), cx))
            .into_any_element();
    }
    h_flex()
        .gap_3()
        .child(
            Button::new("onboarding-voice")
                .outline()
                .icon(IconName::Mic)
                .label(format!("Download {} · {}", super::setup::describe(model), size(model.download_bytes())))
                .on_click(move |_, _, cx| models.update(cx, |m, cx| m.install(model, cx))),
        )
        .child(div().text_sm().text_color(theme.muted_foreground).child("Optional. Runs on this computer."))
        .into_any_element()
}

/// An element id for a model's row or control, from the model's id.
fn item_id(part: &str, model: &str) -> ElementId {
    ElementId::Name(format!("{part}-{model}").into())
}

fn speed(model: &ModelInfo) -> &'static str {
    match model.speed {
        4 => "fastest",
        3 => "fast",
        2 => "moderate",
        _ => "slow on a CPU",
    }
}

fn quality(model: &ModelInfo) -> &'static str {
    match model.quality {
        1 => "basic accuracy",
        2 => "good accuracy",
        3 => "better accuracy",
        _ => "best accuracy",
    }
}

fn models_list(_: &mut Window, cx: &mut App) -> AnyElement {
    let Some(voice) = super::voice(cx) else { return div().into_any_element() };
    let models = voice.models.clone();
    let selected = super::selected_model(cx).id;
    let theme = cx.theme().clone();
    let rows = MODELS.iter().enumerate().map(|(ix, model)| {
        let m = models.read(cx);
        let status = m.status(model);
        let progress = m.progress(model);
        let error = m.error(model).map(str::to_owned);
        let in_use = model.id == selected;
        // The name says English or 99 languages (two models share a size).
        let detail = format!(
            "{} download, {} on disk · {}, {}",
            size(model.download_bytes()),
            size(model.installed_bytes),
            speed(model),
            quality(model)
        );
        let id = model.id;
        // Every row's buttons read the same; to VoiceOver they name the model.
        let name = super::setup::describe(model).to_string();
        let actions = h_flex().gap_1().flex_shrink_0().map(|el| {
            let models = models.clone();
            if let Some(p) = progress.clone() {
                let label = match p.phase() {
                    Phase::Downloading => format!("{} %", (p.fraction() * 100.0).round()),
                    Phase::Verifying => "Checking…".to_owned(),
                    Phase::Converting => "Preparing…".to_owned(),
                };
                return el
                    .child(div().w_24().child(ProgressBar::new(item_id("voice-model-progress", id)).value(p.fraction() * 100.0)))
                    .child(div().w_16().text_xs().text_color(theme.muted_foreground).child(label))
                    .child(
                        Button::new(item_id("voice-model-cancel", id))
                            .ghost()
                            .small()
                            .label("Cancel")
                            .accessibility_label(format!("Cancel {name}"))
                            .on_click(move |_, _, cx| models.update(cx, |m, cx| m.cancel(model, cx))),
                    );
            }
            match status {
                Status::Installed => {
                    let delete = models.clone();
                    el.when(!in_use, |el| {
                        el.child(
                            Button::new(item_id("voice-model-use", id))
                                .small()
                                .label("Use")
                                .accessibility_label(format!("Use {name}"))
                                .on_click(move |_, _, cx| update_prefs(cx, |p| p.model = id.to_owned())),
                        )
                    })
                    .child(
                        Button::new(item_id("voice-model-delete", id))
                            .ghost()
                            .small()
                            .label("Delete")
                            .accessibility_label(format!("Delete {name}"))
                            .tooltip(format!("Frees {}", size(model.installed_bytes)))
                            .on_click(move |_, window, cx| {
                                if let Err(e) = delete.update(cx, |m, cx| m.delete(model, cx)) {
                                    use gpui_kit::component::WindowExt as _;
                                    window.push_notification(crate::notify::error(e), cx);
                                }
                            }),
                    )
                }
                Status::Partial(_) | Status::Missing => {
                    let label = if matches!(status, Status::Partial(_)) { "Resume" } else { "Download" };
                    // A copy another tool downloaded: checked, then used.
                    let cached = models.read(cx).cached(model);
                    let from_cache = models.clone();
                    el.when(!cached.is_empty(), |el| {
                        el.child(
                            Button::new(item_id("voice-model-cached", id))
                                .small()
                                .label("Use cached copy")
                                .tooltip("Found in the Hugging Face cache on this computer; checked before it is used")
                                .on_click(move |_, _, cx| {
                                    update_prefs(cx, |p| p.model = id.to_owned());
                                    let files = cached.clone();
                                    from_cache.update(cx, |m, cx| m.install_from(model, files, cx));
                                }),
                        )
                    })
                    .child(Button::new(item_id("voice-model-download", id)).small().ghost().label(label).accessibility_label(format!("{label} {name}")).on_click(move |_, _, cx| {
                        update_prefs(cx, |p| p.model = id.to_owned());
                        models.update(cx, |m, cx| m.install(model, cx));
                    }))
                }
            }
        });
        h_flex()
            .id(item_id("voice-model", id))
            .when(ix > 0, |el| el.border_t_1().border_color(theme.border))
            .w_full()
            .gap_3()
            .py_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(super::setup::describe(model)))
                            .when(in_use && status == Status::Installed, |el| {
                                el.child(div().text_xs().text_color(theme.muted_foreground).child("In use"))
                            })
                            .when(in_use && status != Status::Installed, |el| {
                                el.child(div().text_xs().text_color(theme.muted_foreground).child("Selected, not downloaded"))
                            }),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(detail))
                    .when_some(error, |el, e| el.child(div().text_xs().text_color(theme.danger).child(e))),
            )
            .child(actions)
    });
    v_flex().w_full().children(rows).into_any_element()
}

/// Use a model file you have: pick it (and its tokenizer), have it
/// identified by size and checksum, install that model from it.
fn existing_file_button(cx: &App) -> AnyElement {
    let busy = cx.try_global::<Identifying>().is_some();
    Button::new("voice-model-existing")
        .small()
        .label(if busy { "Checking…" } else { "Choose files…" })
        .disabled(busy)
        .on_click(|_, window, cx| choose_existing(window, cx))
        .into_any_element()
}

/// Files being identified (hashing a large model takes a moment).
struct Identifying;

impl Global for Identifying {}

fn choose_existing(window: &mut Window, cx: &mut App) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::notification::Notification;
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Use".into()),
    });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let _ = cx.update(|_, cx| cx.set_global(Identifying));
            let found = cx
                .background_spawn(async move {
                    paths.into_iter().map(|p| (orbit_voice::local::identify(&p), p)).collect::<Vec<_>>()
                })
                .await;
            let _ = cx.update(|window, cx| {
                cx.remove_global::<Identifying>();
                let Some(voice) = super::voice(cx) else { return };
                let models = voice.models.clone();
                match pick_existing(&found) {
                    Some((model, files)) => {
                        update_prefs(cx, |p| p.model = model.id.to_owned());
                        models.update(cx, |m, cx| m.install_from(model, files, cx));
                        let note = format!("Using your copy of {}. It is checked before it is installed.", super::setup::describe(model));
                        window.push_notification(Notification::info(note), cx);
                    }
                    None => window.push_notification(
                        Notification::warning(
                            "Those files aren’t a model Orbit lists: their size and SHA-256 match none of them. \
                             Download one instead, or choose the .gguf file the list names.",
                        ),
                        cx,
                    ),
                }
                cx.refresh_windows();
            });
        })
        .detach();
}

/// The model the identified files are, and its files by URL: the one whose
/// weights are among them.
/// A chosen file and what it was identified as (`orbit_voice::local::identify`).
type Identified = (Option<(Vec<&'static ModelInfo>, &'static str)>, std::path::PathBuf);

fn pick_existing(
    found: &[Identified],
) -> Option<(&'static ModelInfo, std::collections::HashMap<&'static str, std::path::PathBuf>)> {
    let known: Vec<(&Vec<&'static ModelInfo>, &'static str, &std::path::PathBuf)> =
        found.iter().filter_map(|(id, path)| id.as_ref().map(|(models, url)| (models, *url, path))).collect();
    let model = known.iter().flat_map(|(models, url, _)| models.iter().filter(move |m| m.weights.file().url == *url)).next()?;
    let files = known
        .iter()
        .filter(|(_, url, _)| *url == model.weights.file().url || *url == model.tokenizer.url)
        .map(|(_, url, path)| (*url, (*path).clone()))
        .collect();
    Some((model, files))
}

/// Test model: dictate a few words and see what Whisper hears, with no
/// vocabulary, clean-up or replacements.
struct TestModel {
    output: Entity<TextareaState>,
}

fn test_model(window: &mut Window, cx: &mut App) -> AnyElement {
    let state = window.use_keyed_state("voice-test-model", cx, |window, cx| TestModel {
        output: cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6).placeholder("What the model hears shows here.")),
    });
    let output = state.read(cx).output.clone();
    let installed = super::voice(cx).is_some_and(|v| v.models.read(cx).is_installed(super::selected_model(cx)));
    let running = super::pill_for(output.entity_id(), cx).is_some_and(|d| d.read(cx).is_running(cx));
    let button = Button::new("voice-test-model")
        .small()
        .label(if running { "Stop" } else { "Test model" })
        .tooltip("Speak, then stop: the transcript shows as Whisper hears it, before any clean-up")
        .disabled(!installed)
        .on_click({
            let output = output.clone();
            move |_, window, cx| {
                if !running {
                    output.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                        input.focus(window, cx);
                    });
                }
                let target = super::Target { field: super::Field::textarea(&output), composer: None, scope: super::Scope::None, raw: true };
                super::click(target, window, cx);
            }
        });
    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .gap_3()
                .child(button)
                .child(muted(if installed { "Raw transcription, nothing changed." } else { "Download a model first." }, cx)),
        )
        .child(Textarea::new(&output).readonly(true))
        .into_any_element()
}

// ── Vocabulary ───────────────────────────────────────────────────────────

struct VocabularyState {
    input: Entity<TextareaState>,
    _change: Subscription,
}

fn vocabulary_field() -> SettingField<SharedString> {
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let current = prefs(cx).vocabulary.clone();
        let state = window.use_keyed_state("voice-vocabulary", cx, {
            let current = current.clone();
            move |window, cx| {
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(3, 10)
                        .placeholder("GPUI, crossfire, keymap.rs\nsoccer do => sockudo")
                        .default_value(current)
                });
                super::register_field(super::Field::textarea(&input), cx);
                let _change = cx.subscribe(&input, |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        update_prefs(cx, |p| p.vocabulary = text);
                    }
                });
                VocabularyState { input, _change }
            }
        });
        let input = state.read(cx).input.clone();
        let focused = input.read(cx).presentation().focus_handle().is_focused(window);
        if !focused && input.read(cx).value().as_ref() != current {
            input.update(cx, |input, cx| input.set_value(current.clone(), window, cx));
        }
        div().w_full().child(Textarea::new(&input).disabled(options.is_disabled()))
    })
}

/// A project's own dictation vocabulary (its settings page): `folder`
/// names the project shown. Its entries win over Settings › Voice's.
pub fn project_vocabulary_field(folder: impl Fn(&App) -> Option<String> + 'static) -> SettingField<SharedString> {
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let folder = folder(cx).unwrap_or_default();
        let current = prefs(cx).project_vocabulary(&folder).to_owned();
        let key = SharedString::from(format!("voice-project-vocabulary-{folder}"));
        let state = window.use_keyed_state(key, cx, {
            let (current, folder) = (current.clone(), folder.clone());
            move |window, cx| {
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(2, 8)
                        .placeholder("Terms this project uses\nheard => written")
                        .default_value(current)
                });
                super::register_field(super::Field::textarea(&input), cx);
                let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) && !folder.is_empty() {
                        let text = input.read(cx).value().to_string();
                        update_prefs(cx, |p| p.set_project_vocabulary(&folder, text));
                    }
                });
                VocabularyState { input, _change }
            }
        });
        let input = state.read(cx).input.clone();
        let focused = input.read(cx).presentation().focus_handle().is_focused(window);
        if !focused && input.read(cx).value().as_ref() != current {
            input.update(cx, |input, cx| input.set_value(current.clone(), window, cx));
        }
        div().w_full().child(Textarea::new(&input).disabled(options.is_disabled() || folder.is_empty()))
    })
}

// ── Microphone ───────────────────────────────────────────────────────────

/// The device list, read off the UI thread and refreshed at most every
/// few seconds, and the level test.
#[derive(Default)]
struct MicPage {
    devices: Vec<String>,
    read_at: Option<Instant>,
    reading: bool,
    test: Option<Entity<SpeechState>>,
}

impl Global for MicPage {}

/// Refreshes the device list in the background when it is stale.
fn device_names(cx: &mut App) {
    let page = cx.default_global::<MicPage>();
    let stale = page.read_at.is_none_or(|t| t.elapsed() > Duration::from_secs(5));
    if stale && !page.reading {
        page.reading = true;
        let task = cx.background_spawn(async { mic::devices() });
        cx.spawn(async move |cx| {
            let devices = task.await;
            cx.update(|cx| {
                let page = cx.default_global::<MicPage>();
                page.devices = devices;
                page.read_at = Some(Instant::now());
                page.reading = false;
                cx.refresh_windows();
            });
        })
        .detach();
    }
}

/// The input picker, over the devices last read (the test row below keeps
/// the list fresh while the page is open).
fn microphone_field(cx: &App, backup: bool) -> SettingField<SharedString> {
    let devices = cx.try_global::<MicPage>().map(|p| p.devices.clone()).unwrap_or_default();
    let current = if backup { prefs(cx).backup_microphone.clone() } else { prefs(cx).microphone.clone() };
    let mut items: Vec<(SharedString, SharedString)> = vec![("".into(), "System default".into())];
    items.extend(devices.iter().map(|d| (SharedString::from(d.clone()), SharedString::from(d.clone()))));
    if !current.is_empty() && !devices.contains(&current) {
        items.push((current.clone().into(), format!("{current} (not connected)").into()));
    }
    if backup {
        dropdown(items, |p| p.backup_microphone.clone(), |p, v| p.backup_microphone = v, "", true)
    } else {
        dropdown(items, |p| p.microphone.clone(), |p, v| p.microphone = v, "", true)
    }
}

fn mic_test(_: &mut Window, cx: &mut App) -> AnyElement {
    device_names(cx);
    let theme = cx.theme().clone();
    let blocked = mic::is_blocked();
    let test = cx.default_global::<MicPage>().test.clone();
    let running = test.as_ref().is_some_and(|t| t.read(cx).status().is_active());
    let button = Button::new("voice-mic-test")
        .small()
        .label(if running { "Stop test" } else { "Test microphone" })
        .disabled(blocked)
        .on_click(move |_, _, cx| toggle_test(cx));
    let level: AnyElement = match test.filter(|_| running) {
        Some(state) => SpeechWaveform::new(&state).w_full().text_color(theme.primary).into_any_element(),
        None => muted(if blocked { "" } else { "Speak to see the level. Nothing is recorded." }, cx).into_any_element(),
    };
    v_flex()
        .w_full()
        .gap_2()
        .child(h_flex().w_full().gap_3().child(button).child(div().flex_1().min_w_0().child(level)))
        .when(blocked, |el| {
            el.child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(IconName::TriangleAlert).small().text_color(theme.warning))
                    .child(div().text_sm().child("The system blocks Orbit from the microphone."))
                    .when(HAS_PRIVACY_SETTINGS, |el| {
                        el.child(
                            Button::new("voice-open-privacy")
                                .ghost()
                                .small()
                                .label("Open privacy settings")
                                .on_click(|_, _, cx| super::open_privacy_settings(cx)),
                        )
                    }),
            )
        })
        .into_any_element()
}

fn toggle_test(cx: &mut App) {
    let page = cx.default_global::<MicPage>();
    if let Some(test) = page.test.take() {
        test.update(cx, |s, cx| s.cancel(cx));
        cx.refresh_windows();
        return;
    }
    let mic = Mic::from_prefs(prefs(cx));
    let state = cx.new(|cx| SpeechState::new(cx).recognizer(LevelOnly).input(mic).system_fallback(false));
    state.update(cx, |s, cx| s.start(cx));
    // Redraw as levels arrive; stop on its own after half a minute.
    let observe = Rc::new(cx.observe(&state, |_, cx| cx.refresh_windows()));
    let weak = state.downgrade();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(30)).await;
        let _keep = observe;
        if let Some(state) = weak.upgrade() {
            cx.update(|cx| state.update(cx, |s, cx| s.cancel(cx)));
        }
    })
    .detach();
    cx.default_global::<MicPage>().test = Some(state);
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use orbit_voice::catalog::MODELS;

    #[test]
    fn chosen_files_install_the_model_whose_weights_they_hold() {
        let model = &MODELS[0];
        let weights = (Some((vec![model], model.weights.file().url)), PathBuf::from("/m/w.gguf"));
        let sharing: Vec<_> = MODELS.iter().filter(|m| m.tokenizer.url == model.tokenizer.url).collect();
        let tokenizer = (Some((sharing, model.tokenizer.url)), PathBuf::from("/m/tokenizer.json"));
        let stray = (None, PathBuf::from("/m/notes.txt"));
        let (picked, files) = super::pick_existing(&[stray.clone(), tokenizer.clone(), weights]).unwrap();
        assert_eq!(picked.id, model.id);
        assert_eq!(files.len(), 2, "weights and tokenizer");
        assert!(super::pick_existing(&[tokenizer, stray]).is_none(), "a tokenizer alone names no model");
    }
}
