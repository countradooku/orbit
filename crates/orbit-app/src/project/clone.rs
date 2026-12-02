//! Clone repository: an address, `host/owner/name` or `owner/name`, a
//! folder to clone into and an optional name, confirmed in the dialog
//! ("Clones … into …") before anything runs. The host clones
//! ([`WorkspaceCommand::Clone`]), so it works on another computer too; a
//! toast follows it with git's own progress, says when it stalls, and
//! offers Cancel, then Retry when it failed, or Open when it is a project.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::{AppEvent, AppState};

/// What a clone was asked for, kept for Retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneRequest {
    pub source: String,
    pub parent: String,
    pub name: String,
}

impl CloneRequest {
    /// The address git gets and the folder it fills, or what is wrong.
    pub fn plan(&self) -> Result<(String, String), &'static str> {
        let Some(found) = clone_source(&self.source) else {
            return Err("Type an address (https://…, git@…) or owner/name.");
        };
        let name = if self.name.trim().is_empty() { found.name } else { self.name.trim().to_owned() };
        if let Some(problem) = new_project_name_error(&name) {
            return Err(problem);
        }
        if self.parent.trim().is_empty() {
            return Err("Pick the folder to clone into.");
        }
        Ok((found.url, Path::new(self.parent.trim()).join(name).display().to_string()))
    }
}

/// The dialog's fields.
struct CloneForm {
    source: Entity<InputState>,
    parent: Entity<InputState>,
    name: Entity<InputState>,
    /// The folder can be picked in the system's dialog (this computer only).
    local: bool,
    _subscriptions: Vec<Subscription>,
}

impl CloneForm {
    fn new(source: String, parent: String, local: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = cx.new(|cx| InputState::new(window, cx).placeholder("owner/name or https://github.com/owner/name").default_value(source));
        let parent = cx.new(|cx| InputState::new(window, cx).placeholder("/home/me/Code").default_value(parent));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("The repository’s name"));
        let subscriptions = [&source, &parent, &name]
            .into_iter()
            .map(|input| {
                cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
            })
            .collect();
        let focus = source.clone();
        window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
        Self { source, parent, name, local, _subscriptions: subscriptions }
    }

    fn request(&self, cx: &App) -> CloneRequest {
        CloneRequest {
            source: self.source.read(cx).value().trim().to_owned(),
            parent: self.parent.read(cx).value().trim().to_owned(),
            name: self.name.read(cx).value().trim().to_owned(),
        }
    }

    fn choose_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Clone into".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.parent.update(cx, |input, cx| input.set_value(path.display().to_string(), window, cx));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for CloneForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let label = |text: &'static str| div().text_sm().font_weight(FontWeight::MEDIUM).child(text);
        let request = self.request(cx);
        // The destination, confirmed before anything runs.
        let (line, color) = match request.plan() {
            Ok((url, folder)) => (format!("Clones {url} into {}.", crate::format::tilde(&folder)), theme.muted_foreground),
            Err(_) if request.source.is_empty() => {
                ("With your own git and its credentials; private repositories work as they do in a terminal.".to_owned(), theme.muted_foreground)
            }
            Err(why) => (why.to_owned(), theme.danger),
        };
        v_flex()
            .gap_3()
            .child(v_flex().gap_1p5().child(label("Repository")).child(Input::new(&self.source)))
            .child(
                v_flex().gap_1p5().child(label("Clone into")).child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(Input::new(&self.parent)))
                        .when(self.local, |el| {
                            el.child(
                                Button::new("clone-choose")
                                    .outline()
                                    .small()
                                    .label("Choose…")
                                    .on_click(cx.listener(|this, _, window, cx| this.choose_parent(window, cx))),
                            )
                        }),
                ),
            )
            .child(v_flex().gap_1p5().child(label("Folder name (optional)")).child(Input::new(&self.name)))
            .child(div().text_xs().text_color(color).child(line))
    }
}

/// Asks what to clone and where, then clones it on the host.
pub fn open(app: Entity<AppState>, source: Option<String>, window: &mut Window, cx: &mut App) {
    let local = app.read(cx).active_entry().is_local();
    let parent = super::new_project::default_parent(&app.read(cx).state().projects);
    let form = cx.new(|cx| CloneForm::new(source.unwrap_or_default(), parent, local, window, cx));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (submit, app) = (form.clone(), app.clone());
        let valid = form.read(cx).request(cx).plan().is_ok();
        dialog
            .title("Clone repository")
            .w(px(520.))
            .child(form.clone())
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("clone").primary().label("Clone").disabled(!valid))),
            )
            .on_ok(move |_, window, cx| {
                let request = submit.read(cx).request(cx);
                if request.plan().is_err() {
                    return false;
                }
                start(&app, request, window, cx);
                true
            })
    });
}

/// Starts the clone and shows its toast.
pub(crate) fn start(app: &Entity<AppState>, request: CloneRequest, window: &mut Window, cx: &mut App) {
    let command = WorkspaceCommand::Clone { source: request.source.clone(), parent: request.parent.clone(), name: request.name.clone() };
    let task = app.update(cx, |app, cx| app.call(Command::Workspace(command), cx));
    let app = app.clone();
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                Ok(Reply::Workspace(WorkspaceReply::CloneStarted(id))) => show_toast(app, id, request, window, cx),
                Ok(_) => {}
                Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t start the clone"), cx),
            });
        })
        .detach();
}

/// Marks the toast of one clone.
struct CloneToast;

/// A toast that follows clone `id` until it ends: its stage and progress,
/// a stall, then the result with what can be done about it.
fn show_toast(app: Entity<AppState>, id: u64, request: CloneRequest, window: &mut Window, cx: &mut App) {
    let watching = Rc::new(Cell::new(false));
    let note = Notification::new()
        .id1::<CloneToast>(("clone", id))
        .autohide(false)
        .content(move |note, _, cx| {
            // Redrawn whenever this clone's state changes on the host.
            if !watching.replace(true) {
                cx.subscribe(&app, move |_, _, event: &AppEvent, cx| {
                    if matches!(event, AppEvent::Clone(changed) if *changed == id) {
                        cx.notify();
                    }
                })
                .detach();
            }
            let state = app.read(cx).state().clones.get(&id).cloned();
            toast_body(&app, id, &request, state, note, cx)
        });
    window.push_notification(note, cx);
}

/// What the toast says: a heading and a line, as [`describe`] words them.
fn toast_body(
    app: &Entity<AppState>,
    id: u64,
    request: &CloneRequest,
    state: Option<CloneState>,
    _: &mut Notification,
    cx: &mut Context<Notification>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let name = request.plan().map(|(_, folder)| folder).unwrap_or_default();
    let name = Path::new(&name).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| request.source.clone());
    let (title, line) = describe(&name, state.as_ref());
    let phase = state.as_ref().map(|s| s.phase.clone()).unwrap_or(ClonePhase::Running);
    let percent = state.as_ref().and_then(|s| s.percent);
    let stalled = state.as_ref().is_some_and(|s| s.stalled);
    let buttons = match phase {
        ClonePhase::Running => vec![
            Button::new(("clone-cancel", id)).small().outline().label("Cancel").on_click(cx.listener({
                let app = app.clone();
                move |note, _, window, cx| {
                    app.update(cx, |app, cx| app.run(Command::Workspace(WorkspaceCommand::CancelClone { clone: id }), window, cx));
                    note.dismiss(window, cx);
                }
            })),
        ],
        ClonePhase::Done(project) => vec![Button::new(("clone-open", id)).small().primary().label("Open").on_click(cx.listener(
            move |note, _, window, cx| {
                window.dispatch_action(Box::new(crate::sidebar::NewThreadIn { project: project.0 }), cx);
                note.dismiss(window, cx);
            },
        ))],
        ClonePhase::Failed(_) => vec![
            Button::new(("clone-retry", id)).small().primary().label("Retry").on_click(cx.listener({
                let (app, request) = (app.clone(), request.clone());
                move |note, _, window, cx| {
                    start(&app, request.clone(), window, cx);
                    note.dismiss(window, cx);
                }
            })),
            Button::new(("clone-edit", id)).small().outline().label("Edit…").on_click(cx.listener({
                let (app, source) = (app.clone(), request.source.clone());
                move |note, _, window, cx| {
                    open(app.clone(), Some(source.clone()), window, cx);
                    note.dismiss(window, cx);
                }
            })),
        ],
        ClonePhase::Cancelled => Vec::new(),
    };
    v_flex()
        .gap_1p5()
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().text_sm().text_color(if stalled { theme.warning } else { theme.muted_foreground }).child(line))
        .when_some(percent.filter(|_| matches!(phase, ClonePhase::Running)), |el, percent| {
            el.child(Progress::new(("clone-progress", id)).value(percent as f32).accessibility_label("Clone progress"))
        })
        .when(!buttons.is_empty(), |el| el.child(h_flex().pt_1().gap_2().children(buttons)))
        .into_any_element()
}

/// The toast's heading and line for a clone of `name` in `state`.
pub fn describe(name: &str, state: Option<&CloneState>) -> (String, String) {
    let Some(state) = state else { return (format!("Cloning {name}"), "Starting…".into()) };
    match &state.phase {
        ClonePhase::Running if state.stalled => (
            format!("Cloning {name}"),
            format!("No progress for {CLONE_STALL_SECONDS} seconds. The network or the server may be slow; it keeps trying until you cancel."),
        ),
        ClonePhase::Running => {
            let line = match state.percent {
                Some(percent) => format!("{} · {percent}%", state.stage),
                None => format!("{}…", state.stage),
            };
            (format!("Cloning {name}"), line)
        }
        ClonePhase::Done(_) => (format!("Cloned {name}"), format!("Added as a project from {}.", crate::format::tilde(&state.folder))),
        ClonePhase::Failed(message) => (format!("Couldn’t clone {name}"), format!("{message} Nothing was left behind.")),
        ClonePhase::Cancelled => (format!("Stopped cloning {name}"), "What it had downloaded was removed.".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use orbit_proto::{ClonePhase, CloneState};

    use super::{CloneRequest, describe};

    #[test]
    fn the_dialog_names_the_destination_before_anything_runs() {
        let request = |source: &str, name: &str| CloneRequest { source: source.into(), parent: "/code".into(), name: name.into() };
        let (url, folder) = request("rust-lang/rust", "").plan().unwrap();
        assert_eq!(url, "https://github.com/rust-lang/rust.git");
        assert_eq!(Path::new(&folder), Path::new("/code").join("rust"));
        assert_eq!(Path::new(&request("rust-lang/rust", "compiler").plan().unwrap().1), Path::new("/code").join("compiler"));
        assert!(request("", "").plan().is_err());
        assert!(request("me/app", "a/b").plan().is_err());
        assert!(CloneRequest { parent: String::new(), ..request("me/app", "") }.plan().is_err());
    }

    #[test]
    fn the_toast_says_where_a_clone_is() {
        let mut state = CloneState {
            id: 1,
            url: "https://github.com/a/app.git".into(),
            folder: "/code/app".into(),
            phase: ClonePhase::Running,
            stage: "Receiving objects".into(),
            percent: Some(42),
            stalled: false,
        };
        assert_eq!(describe("app", Some(&state)), ("Cloning app".into(), "Receiving objects · 42%".into()));
        state.stalled = true;
        assert!(describe("app", Some(&state)).1.starts_with("No progress for 20 seconds"));
        state.phase = ClonePhase::Failed("git clone failed: repository not found".into());
        assert_eq!(describe("app", Some(&state)).0, "Couldn’t clone app");
        assert_eq!(describe("app", None).1, "Starting…");
    }
}
