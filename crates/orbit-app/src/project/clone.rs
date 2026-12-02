//! Projects from a repository: clone one (a URL, `owner/name`, or picked
//! from the user's GitHub or GitLab), or create a private repository on
//! the host and clone it ("Create & Clone"). The destination is shown in
//! full before anything runs; the machine's base folder and ghq layout
//! decide it unless the user changes it.

use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;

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
    _subscriptions: Vec<Subscription>,
    _load: Option<Task<()>>,
}

impl CloneForm {
    fn new(app: Entity<AppState>, mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let base = app.read(cx).state().project_defaults.base_directory().to_owned();
        let source = cx.new(|cx| InputState::new(window, cx).placeholder("https://github.com/owner/name or owner/name"));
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
        Self { app, mode, source, parent, name, forge: ForgeKind::GitHub, public: false, picker: Picker::Idle, parent_edited: false, _subscriptions: subscriptions, _load: None }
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
            .child(Button::new("clone-mode-create").label("Create & Clone").selected(self.mode == Mode::Create))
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
                .child(
                    Checkbox::new("create-public")
                        .label("Public repository")
                        .checked(self.public)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.public = *checked;
                            cx.notify();
                        })),
                )
            })
            .child(
                v_flex()
                    .gap_1p5()
                    .child(label("Put it in"))
                    .child(Input::new(&self.parent))
                    .when(!self.parent_edited && self.mode == Mode::Clone && parent_shown != self.parent.read(cx).value().as_ref(), |el| {
                        el.child(div().text_xs().text_color(theme.muted_foreground).child(format!("ghq layout: {}", crate::format::tilde(&parent_shown))))
                    }),
            )
            .child(div().text_xs().text_color(color).child(line))
    }
}

/// Opens the dialog; the project opens on Home once it is cloned.
pub fn open(app: Entity<AppState>, mode: Mode, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| CloneForm::new(app.clone(), mode, window, cx));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (submit, app) = (form.clone(), app.clone());
        let valid = form.read(cx).request(cx).is_ok();
        let label = if form.read(cx).mode == Mode::Create { "Create & Clone" } else { "Clone" };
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
    let what = match &command {
        WorkspaceCommand::Clone { source, .. } => source.clone(),
        WorkspaceCommand::CreateRepo { name, .. } => name.clone(),
        _ => String::new(),
    };
    let progress = SharedString::from(format!("Cloning {what}…"));
    window.push_notification(gpui_kit::component::notification::Notification::info(progress), cx);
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

#[cfg(test)]
mod tests {
    use super::{destination, repo_folder};
    use orbit_proto::ProjectDefaults;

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
