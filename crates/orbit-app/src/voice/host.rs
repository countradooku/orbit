//! Settings › Voice with Whisper on the thread's host: whether the chosen
//! model is installed there, and Install to download it on the host
//! (`VoiceCommand::Models`, `VoiceCommand::Install`).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::Engine;
use super::models::size;

/// What the shown host said about its models.
#[derive(Default)]
struct HostModels {
    /// The host's catalog with what is installed, once it answered.
    models: Option<Vec<HostVoiceModel>>,
    asked: bool,
    /// A model being installed on the host.
    installing: Option<String>,
    error: Option<String>,
}

impl Global for HostModels {}

/// What the row says for `model`, from the host's answer.
#[derive(Debug, PartialEq, Eq)]
enum Shown {
    Checking,
    Installing,
    Ready,
    Missing,
    Failed(String),
}

fn shown(state: &HostModels, model: &str) -> Shown {
    if state.installing.as_deref() == Some(model) {
        return Shown::Installing;
    }
    if let Some(error) = &state.error {
        return Shown::Failed(error.clone());
    }
    match &state.models {
        None => Shown::Checking,
        Some(models) if models.iter().any(|m| m.id == model && m.installed) => Shown::Ready,
        Some(_) => Shown::Missing,
    }
}

/// Takes in the host's answer to `Models` or `Install`.
fn apply(state: &mut HostModels, reply: Result<Reply, String>) {
    state.installing = None;
    match reply {
        Ok(Reply::Voice(VoiceReply::Models(models))) => {
            state.models = Some(models);
            state.error = None;
        }
        Ok(_) => state.error = Some("The host answered something else.".into()),
        Err(message) => state.error = Some(message),
    }
}

fn ask(command: VoiceCommand, cx: &mut App) {
    let Some(app) = super::voice(cx).map(|v| v.app.clone()) else { return };
    let task = app.update(cx, |app, cx| app.call(Command::Voice(command), cx));
    cx.spawn(async move |cx| {
        let reply = task.await;
        cx.update(|cx| {
            apply(cx.default_global::<HostModels>(), reply);
            cx.refresh_windows();
        });
    })
    .detach();
}

fn refresh(cx: &mut App) {
    let state = cx.default_global::<HostModels>();
    state.asked = true;
    state.error = None;
    ask(VoiceCommand::Models, cx);
}

fn install(model: &'static str, cx: &mut App) {
    let state = cx.default_global::<HostModels>();
    state.installing = Some(model.to_owned());
    state.error = None;
    cx.refresh_windows();
    ask(VoiceCommand::Install { model: model.to_owned() }, cx);
}

/// The row under Transcribe with, while it is set to the host.
pub fn model_row(_: &mut Window, cx: &mut App) -> AnyElement {
    if crate::prefs::get(cx).voice.engine != Engine::Host {
        return div().into_any_element();
    }
    if !cx.default_global::<HostModels>().asked {
        refresh(cx);
    }
    let model = super::selected_model(cx);
    let theme = cx.theme().clone();
    let note = |text: String| div().text_sm().text_color(theme.muted_foreground).child(text);
    let check = Button::new("voice-host-check").ghost().small().label("Check again").on_click(|_, _, cx| refresh(cx));
    let state = cx.default_global::<HostModels>();
    let row = h_flex().gap_3().items_center();
    match shown(state, model.id) {
        Shown::Checking => row.child(note("Asking the host which models it has…".into())),
        Shown::Installing => row.child(note(format!("Installing {} on the host ({})…", model.name, size(model.download_bytes())))),
        Shown::Ready => row.child(note(format!("{} is installed on the host.", model.name))).child(check),
        Shown::Missing => row
            .child(
                Button::new("voice-host-install")
                    .outline()
                    .small()
                    .label(format!("Install {} on the host · {}", model.name, size(model.download_bytes())))
                    .on_click(move |_, _, cx| install(model.id, cx)),
            )
            .child(note("The host downloads it from Hugging Face and checks it.".into())),
        Shown::Failed(error) => row.child(div().text_sm().text_color(theme.danger).child(error)).child(check),
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use orbit_proto::{HostVoiceModel, Reply, VoiceReply};

    use super::{HostModels, Shown, apply, shown};

    #[test]
    fn the_row_follows_the_hosts_answers() {
        let mut state = HostModels::default();
        assert_eq!(shown(&state, "base.en"), Shown::Checking);
        let models = vec![HostVoiceModel { id: "base.en".into(), installed: false }, HostVoiceModel { id: "tiny.en".into(), installed: true }];
        apply(&mut state, Ok(Reply::Voice(VoiceReply::Models(models))));
        assert_eq!(shown(&state, "base.en"), Shown::Missing);
        assert_eq!(shown(&state, "tiny.en"), Shown::Ready);
        state.installing = Some("base.en".into());
        assert_eq!(shown(&state, "base.en"), Shown::Installing);
        apply(&mut state, Err("Couldn’t reach huggingface.co".into()));
        assert_eq!(shown(&state, "base.en"), Shown::Failed("Couldn’t reach huggingface.co".into()));
        assert_eq!(state.installing, None, "an answer ends the install");
    }
}
