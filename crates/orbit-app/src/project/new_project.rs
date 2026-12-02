//! New project: a folder made from scratch (a name in a parent folder), set
//! up as a git repository and added as a project, with Home ready for its
//! first thread. The host does the work ([`WorkspaceCommand::NewProject`]),
//! so it works on another computer too, where the parent is typed.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

/// The dialog's fields.
struct NewProjectForm {
    name: Entity<InputState>,
    parent: Entity<InputState>,
    /// The parent can be picked in the system's folder dialog (this
    /// computer's folders only).
    local: bool,
    _subscriptions: Vec<Subscription>,
}

impl NewProjectForm {
    fn new(parent: String, local: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("my-app"));
        let parent = cx.new(|cx| InputState::new(window, cx).placeholder("/home/me/Code").default_value(parent));
        let subscriptions = [&name, &parent]
            .into_iter()
            .map(|input| {
                cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
            })
            .collect();
        let focus = name.clone();
        window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
        Self { name, parent, local, _subscriptions: subscriptions }
    }

    /// The parent folder and the name, or what is wrong with them.
    fn request(&self, cx: &App) -> Result<(String, String), &'static str> {
        let name = self.name.read(cx).value().trim().to_owned();
        let parent = self.parent.read(cx).value().trim().to_owned();
        if let Some(problem) = new_project_name_error(&name) {
            return Err(problem);
        }
        if parent.is_empty() {
            return Err("Pick the folder to make it in.");
        }
        Ok((parent, name))
    }

    fn choose_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Make the project in".into()),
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

impl Render for NewProjectForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let label = |text: &'static str| div().text_sm().font_weight(FontWeight::MEDIUM).child(text);
        // Says what will happen, or what is missing, under the fields.
        let (line, color) = match self.request(cx) {
            Ok((parent, name)) => {
                let folder = Path::new(&parent).join(&name);
                (format!("Makes {} and runs git init in it.", crate::format::tilde(&folder.display().to_string())), theme.muted_foreground)
            }
            // Nothing typed yet is not an error.
            Err(_) if self.name.read(cx).value().trim().is_empty() => {
                ("A new folder, set up as a git repository.".to_owned(), theme.muted_foreground)
            }
            Err(why) => (why.to_owned(), theme.danger),
        };
        v_flex()
            .gap_3()
            .child(v_flex().gap_1p5().child(label("Name")).child(Input::new(&self.name)))
            .child(
                v_flex().gap_1p5().child(label("Location")).child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(Input::new(&self.parent)))
                        .when(self.local, |el| {
                            el.child(
                                Button::new("new-project-choose")
                                    .outline()
                                    .small()
                                    .label("Choose…")
                                    .on_click(cx.listener(|this, _, window, cx| this.choose_parent(window, cx))),
                            )
                        }),
                ),
            )
            .child(div().text_xs().text_color(color).child(line))
    }
}

/// Where a new project goes by default: beside the projects there are
/// (the folder most of them share), else the home folder.
pub(super) fn default_parent(projects: &[Project]) -> String {
    let mut parents: Vec<PathBuf> = projects.iter().filter_map(|p| Path::new(&p.path).parent().map(Path::to_path_buf)).collect();
    parents.sort();
    let mut best: Option<(PathBuf, usize)> = None;
    for parent in parents.chunk_by(|a, b| a == b) {
        if best.as_ref().is_none_or(|(_, n)| parent.len() > *n) {
            best = Some((parent[0].clone(), parent.len()));
        }
    }
    match best {
        Some((parent, _)) => parent.display().to_string(),
        None => std::env::home_dir().map(|h| h.display().to_string()).unwrap_or_default(),
    }
}

/// Asks for a name and a place, then makes the project and opens Home on
/// it, ready for its first thread.
pub fn open(app: Entity<AppState>, window: &mut Window, cx: &mut App) {
    let local = app.read(cx).active_entry().is_local();
    // Settings › Projects › New projects: the base folder, else beside the
    // other projects.
    let base = &crate::settings::get(cx).new_projects;
    let parent = match (base.base_dir.is_empty(), local, std::env::home_dir()) {
        (true, ..) => default_parent(&app.read(cx).state().projects),
        (false, true, Some(home)) => base.base(&home).display().to_string(),
        (false, ..) => base.base_dir.clone(),
    };
    let form = cx.new(|cx| NewProjectForm::new(parent, local, window, cx));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (submit, app) = (form.clone(), app.clone());
        let valid = form.read(cx).request(cx).is_ok();
        dialog
            .title("New project")
            .w(px(480.))
            .child(form.clone())
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("create").primary().label("Create project").disabled(!valid))),
            )
            .on_ok(move |_, window, cx| {
                let Ok((parent, name)) = submit.read(cx).request(cx) else { return false };
                create(&app, parent, name, window, cx);
                true
            })
    });
}

fn create(app: &Entity<AppState>, parent: String, name: String, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Workspace(WorkspaceCommand::NewProject { parent, name: name.clone() }), cx));
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                // Home on the new project: its first thread is one message away.
                Ok(Reply::Project(id)) => window.dispatch_action(Box::new(crate::sidebar::NewThreadIn { project: id.0 }), cx),
                Ok(_) => {}
                Err(message) => window.push_notification(crate::notify::error(message).title(format!("Couldn’t make “{name}”")), cx),
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::default_parent;
    use orbit_proto::{Project, ProjectId};

    #[test]
    fn new_projects_go_where_most_projects_are() {
        let project = |path: &str| Project {
            id: ProjectId::new(),
            name: String::new(),
            path: path.into(),
            order: 0,
            scripts: Default::default(),
            base_branch: None,
        };
        let projects = vec![project("/home/me/Code/a"), project("/home/me/work/b"), project("/home/me/Code/c")];
        assert_eq!(default_parent(&projects), "/home/me/Code");
        assert!(!default_parent(&[]).is_empty() || std::env::home_dir().is_none(), "else the home folder");
    }
}
