//! Projects from a repository: clone one (a URL, `owner/name`, a folder on
//! the host, or picked from the user's GitHub or GitLab), or create a
//! private repository on the host and clone it ("Create and clone"). The
//! destination is shown in full before anything runs; the machine's base
//! folder and ghq layout decide it unless the user changes it. The host
//! clones ([`WorkspaceCommand::Clone`]), so it works on another computer
//! too; a toast follows it with git's own progress, says when it stalls,
//! and offers Cancel, then Retry when it failed, or Open when it is a
//! project.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::{AppEvent, AppState};
use crate::assets::Lucide;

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
            return Err("Type an address (https://…, git@…), owner/name or a folder.");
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Clone,
    Create,
}

/// The folder a clone goes in and its name, for the confirmation line.
pub fn destination(defaults: &ProjectDefaults, source: &str, parent: &str, name: &str) -> Option<(String, String)> {
    let name = if name.trim().is_empty() { repo_folder(source)? } else { name.trim().to_owned() };
    let parent = if parent.trim().is_empty() { defaults.clone_parent(source) } else { parent.trim().to_owned() };
    Some((parent, name))
}

/// The folder name a repository is cloned into.
pub fn repo_folder(source: &str) -> Option<String> {
    if let Some(remote) = parse_remote(source) {
        return Some(remote.name);
    }
    let last = source.trim().trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next()?;
    let last = last.strip_suffix(".git").unwrap_or(last);
    (!last.is_empty()).then(|| last.to_owned())
}

enum Picker {
    Idle,
    Loading,
    Ready(Vec<RemoteRepo>),
    Failed(String),
}

pub struct CloneForm {
    app: Entity<AppState>,
    mode: Mode,
    source: Entity<InputState>,
    parent: Entity<InputState>,
    name: Entity<InputState>,
    forge: ForgeKind,
    public: bool,
    picker: Picker,
    /// The parent was typed: it no longer follows the source.
    parent_edited: bool,
    /// The folder can be picked in the system's dialog (this computer only).
    local: bool,
    _subscriptions: Vec<Subscription>,
    _load: Option<Task<()>>,
}

impl CloneForm {
    fn new(app: Entity<AppState>, mode: Mode, source: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let base = app.read(cx).state().project_defaults.base_directory().to_owned();
        let local = app.read(cx).active_entry().is_local();
        let source =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://github.com/owner/name or owner/name").default_value(source.unwrap_or_default()));
        let parent = cx.new(|cx| InputState::new(window, cx).default_value(base));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("my-app"));
        let mut subscriptions = vec![cx.subscribe(&source, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.follow_source(cx);
            }
        })];
        subscriptions.push(cx.subscribe(&parent, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.parent_edited = true;
                cx.notify();
            }
        }));
        subscriptions.push(cx.subscribe(&name, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        }));
        let focus = if mode == Mode::Clone { source.clone() } else { name.clone() };
        window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
        Self {
            app,
            mode,
            source,
            parent,
            name,
            forge: ForgeKind::GitHub,
            public: false,
            picker: Picker::Idle,
            parent_edited: false,
            local,
            _subscriptions: subscriptions,
            _load: None,
        }
    }

    /// The parent follows the source (the ghq layout) until it is typed.
    fn follow_source(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    fn parent_value(&self, cx: &App) -> String {
        let typed = self.parent.read(cx).value().trim().to_owned();
        if self.parent_edited || self.mode == Mode::Create {
            return typed;
        }
        let source = self.source.read(cx).value().to_string();
        self.app.read(cx).state().project_defaults.clone_parent(&source)
    }

    /// The command to run, or what is missing.
    fn request(&self, cx: &App) -> Result<WorkspaceCommand, String> {
        let parent = self.parent_value(cx);
        if parent.is_empty() {
            return Err("Pick the folder to put it in.".into());
        }
        match self.mode {
            Mode::Clone => {
                let source = self.source.read(cx).value().trim().to_owned();
                if source.is_empty() {
                    return Err("Enter a URL or owner/name.".into());
                }
                let name = self.name.read(cx).value().trim().to_owned();
                if !name.is_empty()
                    && let Some(problem) = new_project_name_error(&name)
                {
                    return Err(problem.into());
                }
                Ok(WorkspaceCommand::Clone { source, parent, name, files: Vec::new() })
            }
            Mode::Create => {
                let name = self.name.read(cx).value().trim().to_owned();
                let folder = name.rsplit('/').next().unwrap_or_default();
                if let Some(problem) = new_project_name_error(folder) {
                    return Err(problem.into());
                }
                Ok(WorkspaceCommand::CreateRepo { forge: self.forge, name, public: self.public, parent })
            }
        }
    }

    /// Says exactly where it goes, before anything runs.
    fn confirmation(&self, cx: &App) -> Result<String, String> {
        match self.request(cx)? {
            WorkspaceCommand::Clone { source, parent, name, .. } => {
                let defaults = &self.app.read(cx).state().project_defaults;
                let (parent, name) = destination(defaults, &source, &parent, &name).ok_or("Give the folder a name.")?;
                Ok(format!("Clones {source} into {}.", crate::format::tilde(&format!("{}/{name}", parent.trim_end_matches('/')))))
            }
            WorkspaceCommand::CreateRepo { forge, name, public, parent } => {
                let folder = name.rsplit('/').next().unwrap_or_default();
                Ok(format!(
                    "Creates the {} repository {name} on {} with your own {}, then clones it into {}.",
                    if public { "public" } else { "private" },
                    forge.label(),
                    if forge == ForgeKind::GitLab { "glab" } else { "gh" },
                    crate::format::tilde(&format!("{}/{folder}", parent.trim_end_matches('/')))
                ))
            }
            _ => Err(String::new()),
        }
    }

    fn load_repos(&mut self, forge: ForgeKind, cx: &mut Context<Self>) {
        self.forge = forge;
        self.picker = Picker::Loading;
        let call = self.app.update(cx, |app, cx| app.call(Command::Workspace(WorkspaceCommand::RemoteRepos { forge, query: String::new() }), cx));
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |this, cx| {
                this.picker = match result {
                    Ok(Reply::Workspace(WorkspaceReply::RemoteRepos(repos))) => Picker::Ready(repos),
                    Ok(_) => Picker::Failed("No answer from the host.".into()),
                    Err(message) => Picker::Failed(message),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn choose_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Put it in".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.parent.update(cx, |input, cx| input.set_value(path.display().to_string(), window, cx));
                this.parent_edited = true;
                cx.notify();
            });
        })
        .detach();
    }

    fn pick(&mut self, repo: &RemoteRepo, window: &mut Window, cx: &mut Context<Self>) {
        let source = if repo.url.is_empty() { repo.name.clone() } else { repo.url.clone() };
        self.source.update(cx, |input, cx| input.set_value(source, window, cx));
        cx.notify();
    }
}

impl Render for CloneForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let label = |text: &'static str| div().text_sm().font_weight(FontWeight::MEDIUM).child(text);
        let (line, color) = match self.confirmation(cx) {
            Ok(line) => (line, theme.muted_foreground),
            Err(_) if self.source.read(cx).value().trim().is_empty() && self.name.read(cx).value().trim().is_empty() => (
                match self.mode {
                    Mode::Clone => "Over SSH, then HTTPS if SSH isn’t set up.".to_owned(),
                    Mode::Create => "A new repository on the host, private unless you say otherwise.".to_owned(),
                },
                theme.muted_foreground,
            ),
            Err(why) => (why, theme.danger),
        };
        let this = cx.weak_entity();
        let mode_tabs = ButtonGroup::new("clone-mode")
            .outline()
            .small()
            .child(Button::new("clone-mode-clone").label("Clone").selected(self.mode == Mode::Clone))
            .child(Button::new("clone-mode-create").label("Create and clone").selected(self.mode == Mode::Create))
            .on_click(move |picked: &Vec<usize>, _, cx| {
                if let Some(&ix) = picked.first() {
                    let _ = this.update(cx, |this, cx| {
                        this.mode = if ix == 0 { Mode::Clone } else { Mode::Create };
                        cx.notify();
                    });
                }
            });
        let parent_shown = self.parent_value(cx);
        let picker = match &self.picker {
            Picker::Ready(repos) if !repos.is_empty() => {
                let repos = repos.clone();
                let form = cx.weak_entity();
                Some(
                    Button::new("clone-pick-repo")
                        .outline()
                        .small()
                        .label(format!("{} repositories", repos.len()))
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, _, _| {
                            for repo in repos.iter().take(100).cloned() {
                                let form = form.clone();
                                let label = if repo.private { format!("{} (private)", repo.name) } else { repo.name.clone() };
                                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                    let _ = form.update(cx, |form, cx| form.pick(&repo, window, cx));
                                }));
                            }
                            menu
                        })
                        .into_any_element(),
                )
            }
            Picker::Ready(_) => Some(div().text_xs().text_color(theme.muted_foreground).child("No repositories found.").into_any_element()),
            Picker::Failed(message) => Some(div().text_xs().text_color(theme.danger).child(message.clone()).into_any_element()),
            Picker::Loading => Some(div().text_xs().text_color(theme.muted_foreground).child("Loading…").into_any_element()),
            Picker::Idle => None,
        };
        v_flex()
            .gap_3()
            .child(mode_tabs)
            .when(self.mode == Mode::Clone, |el| {
                el.child(
                    v_flex().gap_1p5().child(label("Repository")).child(Input::new(&self.source)).child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("clone-from-github")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::Download)
                                    .label("Pick from GitHub")
                                    .on_click(cx.listener(|this, _, _, cx| this.load_repos(ForgeKind::GitHub, cx))),
                            )
                            .child(
                                Button::new("clone-from-gitlab")
                                    .ghost()
                                    .xsmall()
                                    .label("Pick from GitLab")
                                    .on_click(cx.listener(|this, _, _, cx| this.load_repos(ForgeKind::GitLab, cx))),
                            )
                            .children(picker),
                    ),
                )
                .child(v_flex().gap_1p5().child(label("Folder name")).child(Input::new(&self.name)))
            })
            .when(self.mode == Mode::Create, |el| {
                let host = self.forge;
                el.child(
                    v_flex().gap_1p5().child(label("Host")).child(
                        ButtonGroup::new("create-host")
                            .outline()
                            .small()
                            .child(Button::new("create-github").label("GitHub").selected(host == ForgeKind::GitHub))
                            .child(Button::new("create-gitlab").label("GitLab").selected(host == ForgeKind::GitLab))
                            .on_click(cx.listener(|this, picked: &Vec<usize>, _, cx| {
                                this.forge = if picked.first() == Some(&1) { ForgeKind::GitLab } else { ForgeKind::GitHub };
                                cx.notify();
                            })),
                    ),
                )
                .child(v_flex().gap_1p5().child(label("Name")).child(Input::new(&self.name)))
                .child(Checkbox::new("create-public").label("Public repository").checked(self.public).on_click(cx.listener(
                    |this, checked: &bool, _, cx| {
                        this.public = *checked;
                        cx.notify();
                    },
                )))
            })
            .child(
                v_flex()
                    .gap_1p5()
                    .child(label("Put it in"))
                    .child(h_flex().gap_2().child(div().flex_1().min_w_0().child(Input::new(&self.parent))).when(self.local, |el| {
                        el.child(
                            Button::new("clone-choose")
                                .outline()
                                .small()
                                .label("Choose…")
                                .on_click(cx.listener(|this, _, window, cx| this.choose_parent(window, cx))),
                        )
                    }))
                    .when(!self.parent_edited && self.mode == Mode::Clone && parent_shown != self.parent.read(cx).value().as_ref(), |el| {
                        el.child(div().text_xs().text_color(theme.muted_foreground).child(format!("ghq layout: {}", crate::format::tilde(&parent_shown))))
                    }),
            )
            .child(div().text_xs().text_color(color).child(line))
    }
}

/// Opens the dialog; the project opens on Home once it is cloned.
pub fn open(app: Entity<AppState>, mode: Mode, window: &mut Window, cx: &mut App) {
    open_with(app, mode, None, window, cx)
}

/// Opens the dialog with the repository filled in.
pub fn open_with(app: Entity<AppState>, mode: Mode, source: Option<String>, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| CloneForm::new(app.clone(), mode, source, window, cx));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (submit, app) = (form.clone(), app.clone());
        let valid = form.read(cx).request(cx).is_ok();
        let label = if form.read(cx).mode == Mode::Create { "Create and clone" } else { "Clone" };
        dialog
            .title("Add from a repository")
            .w(px(520.))
            .child(form.clone())
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("clone").primary().label(label).disabled(!valid))),
            )
            .on_ok(move |_, window, cx| {
                let Ok(command) = submit.read(cx).request(cx) else { return false };
                run(&app, command, window, cx);
                true
            })
    });
}

fn run(app: &Entity<AppState>, command: WorkspaceCommand, window: &mut Window, cx: &mut App) {
    match command {
        WorkspaceCommand::Clone { source, parent, name, .. } => start(app, CloneRequest { source, parent, name }, window, cx),
        command => create(app, command, window, cx),
    }
}

/// Create and clone: one call that creates the repository, clones it and
/// adds it.
fn create(app: &Entity<AppState>, command: WorkspaceCommand, window: &mut Window, cx: &mut App) {
    let what = match &command {
        WorkspaceCommand::CreateRepo { name, .. } => name.clone(),
        _ => String::new(),
    };
    let progress = SharedString::from(format!("Creating and cloning {what}…"));
    window.push_notification(Notification::info(progress), cx);
    let task = app.update(cx, |app, cx| app.call(Command::Workspace(command), cx));
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                Ok(Reply::Project(id)) => window.dispatch_action(Box::new(crate::sidebar::NewThreadIn { project: id.0 }), cx),
                Ok(_) => {}
                Err(message) => window.push_notification(crate::notify::error(message).title(format!("Couldn’t add {what}")), cx),
            });
        })
        .detach();
}

/// Starts the clone and shows its toast.
pub(crate) fn start(app: &Entity<AppState>, request: CloneRequest, window: &mut Window, cx: &mut App) {
    let command = WorkspaceCommand::Clone { source: request.source.clone(), parent: request.parent.clone(), name: request.name.clone(), files: Vec::new() };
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
    let note = Notification::new().id1::<CloneToast>(("clone", id)).autohide(false).content(move |note, _, cx| {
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
    let name = request.plan().map(|(_, folder)| folder).ok().or_else(|| state.as_ref().map(|s| s.folder.clone())).unwrap_or_default();
    let name = Path::new(&name).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| request.source.clone());
    let (title, line) = describe(&name, state.as_ref());
    let phase = state.as_ref().map(|s| s.phase.clone()).unwrap_or(ClonePhase::Running);
    let percent = state.as_ref().and_then(|s| s.percent);
    let stalled = state.as_ref().is_some_and(|s| s.stalled);
    let buttons = match phase {
        ClonePhase::Running => vec![Button::new(("clone-cancel", id)).small().outline().label("Cancel").on_click(cx.listener({
            let app = app.clone();
            move |note, _, window, cx| {
                app.update(cx, |app, cx| app.run(Command::Workspace(WorkspaceCommand::CancelClone { clone: id }), window, cx));
                note.dismiss(window, cx);
            }
        }))],
        ClonePhase::Done(project) => vec![Button::new(("clone-open", id)).small().primary().label("Open").on_click(cx.listener(move |note, _, window, cx| {
            window.dispatch_action(Box::new(crate::sidebar::NewThreadIn { project: project.0 }), cx);
            note.dismiss(window, cx);
        }))],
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
                    open_with(app.clone(), Mode::Clone, Some(source.clone()), window, cx);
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

    use super::{CloneRequest, describe, destination, repo_folder};
    use orbit_proto::ProjectDefaults;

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

    #[test]
    fn the_destination_follows_the_base_folder_and_ghq_layout() {
        let plain = ProjectDefaults::default();
        assert_eq!(destination(&plain, "acme/shop", "", ""), Some(("~/Code".into(), "shop".into())));
        let ghq = ProjectDefaults { ghq_layout: true, ..Default::default() };
        assert_eq!(destination(&ghq, "git@github.com:acme/shop.git", "", "store"), Some(("~/Code/github.com/acme".into(), "store".into())));
        assert_eq!(destination(&ghq, "acme/shop", "/tmp", ""), Some(("/tmp".into(), "shop".into())));
        assert_eq!(repo_folder("/srv/app.git").as_deref(), Some("app"));
        assert_eq!(destination(&plain, "", "", ""), None);
    }
}
