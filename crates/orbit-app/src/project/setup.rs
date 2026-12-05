//! Settings › Projects, the parts that come from the project's setup: the
//! scope sentence ("Applying settings for {project} on {machine}"), values
//! that inherit (project, machine, checked-in file, default) with the
//! winning layer and a reset on each row, new-project defaults, the icon
//! picker, the checked-in file's state, the repositories and tracked
//! folders, and the project across machines (add it to another, remove it
//! from every one).
//!
//! Setup values apply at once: they live on the host beside the project's
//! record ([`WorkspaceCommand::SetSetup`], [`WorkspaceCommand::SetDefaults`]).

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::state::ClientState;
use orbit_proto::*;

use super::settings::{selected, update_now};
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::settings::kit::{RenderOptions, SettingField, SettingGroup, SettingItem};
use crate::ui::NamedTooltip as _;

/// Which layer the inherited rows edit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// The selected project's own override.
    #[default]
    Project,
    /// This machine's setting for all its projects.
    Machine,
    /// Every connected machine's setting at once.
    AllMachines,
}

#[derive(Default)]
struct ScopeModel {
    scope: Scope,
}

impl Global for ScopeModel {}

fn scope(cx: &App) -> Scope {
    cx.try_global::<ScopeModel>().map(|m| m.scope).unwrap_or_default()
}

fn set_scope(scope: Scope, cx: &mut App) {
    cx.default_global::<ScopeModel>().scope = scope;
    cx.refresh_windows();
}

/// "Applying settings for {project} on {machine}" or for all of them.
pub fn scope_sentence(project: Option<&str>, scope: Scope, machine: &str, machines: usize) -> String {
    match (scope, project) {
        (Scope::Project, Some(project)) => format!("Applying settings for {project} on {machine}"),
        (Scope::Project, None) | (Scope::Machine, _) => format!("Applying settings for every project on {machine}"),
        (Scope::AllMachines, _) => match machines {
            1 => format!("Applying settings for every project on {machine}"),
            n => format!("Applying settings for every project on {n} machines"),
        },
    }
}

// ── Inherited values ─────────────────────────────────────────────────────

/// A value that inherits: project, machine, checked-in file, default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    WorkspaceMode,
    Submodules,
    AutoPull,
    StartFromOrigin,
    Grouping,
}

const ON_OFF: &[(&str, &str)] = &[("on", "On"), ("off", "Off")];

impl Field {
    pub const ALL: [Field; 5] = [Field::WorkspaceMode, Field::Submodules, Field::AutoPull, Field::StartFromOrigin, Field::Grouping];

    fn title(self) -> &'static str {
        match self {
            Field::WorkspaceMode => "New threads work in",
            Field::Submodules => "Submodules",
            Field::AutoPull => "Keep the default branch current",
            Field::StartFromOrigin => "Start worktrees from the remote",
            Field::Grouping => "Group checkouts in the sidebar",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Field::WorkspaceMode => "The project folder, or a worktree and branch of each thread's own.",
            Field::Submodules => "What a new worktree checks out.",
            Field::AutoPull => "Fast-forwards the default branch after a fetch, when it is clean and has no commits of its own.",
            Field::StartFromOrigin => {
                "New worktrees branch from the remote's base branch (origin/main), not the local one. The default is Settings › Workspace & Git."
            }
            Field::Grouping => "Clones and worktrees of one repository fold under one project.",
        }
    }

    fn keywords(self) -> &'static [&'static str] {
        match self {
            Field::WorkspaceMode => &["worktree", "local", "workspace mode"],
            Field::Submodules => &["submodule", "recursive", "worktree"],
            Field::AutoPull => &["pull", "fetch", "fast-forward", "auto"],
            Field::StartFromOrigin => &["origin", "remote", "base branch"],
            Field::Grouping => &["group", "repository", "folder", "separate"],
        }
    }

    pub fn options(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Field::WorkspaceMode => &[("local", "Project folder"), ("worktree", "New worktree")],
            Field::Submodules => &[("recursive", "All, recursively"), ("top-level", "Top level only"), ("skip", "Skip")],
            Field::AutoPull | Field::StartFromOrigin => ON_OFF,
            Field::Grouping => &[("repository", "By repository"), ("repository-path", "By repository and folder"), ("separate", "Each folder apart")],
        }
    }

    fn label(self, key: &str) -> &'static str {
        self.options().iter().find(|(k, _)| *k == key).map_or("", |(_, l)| l)
    }

    /// The project's own value (a key), if set.
    pub fn project_value(self, setup: &ProjectSetup, config: &ProjectConfig) -> Option<&'static str> {
        let s = &setup.settings;
        match self {
            Field::WorkspaceMode => config.worktree_by_default.map(|w| mode_key(WorkspaceMode::of(w))),
            Field::Submodules => s.submodules.map(submodules_key),
            Field::AutoPull => s.auto_pull.map(bool_key),
            Field::StartFromOrigin => s.start_from_origin.map(bool_key),
            Field::Grouping => s.grouping.map(grouping_key),
        }
    }

    pub fn machine_value(self, defaults: &ProjectDefaults) -> Option<&'static str> {
        match self {
            Field::WorkspaceMode => defaults.workspace_mode.map(mode_key),
            Field::Submodules => defaults.submodules.map(submodules_key),
            Field::AutoPull => defaults.auto_pull.map(bool_key),
            Field::StartFromOrigin => defaults.start_from_origin.map(bool_key),
            Field::Grouping => defaults.grouping.map(grouping_key),
        }
    }

    pub fn set_machine(self, defaults: &mut ProjectDefaults, key: Option<&str>) {
        match self {
            Field::WorkspaceMode => defaults.workspace_mode = key.map(|k| WorkspaceMode::of(k == "worktree")),
            Field::Submodules => defaults.submodules = key.map(submodules_of),
            Field::AutoPull => defaults.auto_pull = key.map(|k| k == "on"),
            Field::StartFromOrigin => defaults.start_from_origin = key.map(|k| k == "on"),
            Field::Grouping => defaults.grouping = key.map(grouping_of),
        }
    }

    /// Writes the project's own value; `WorkspaceMode` lives on the
    /// project's configuration, the rest on its setup.
    fn set_project(self, app: &Entity<AppState>, project: ProjectId, key: Option<&str>, cx: &mut App) {
        if self == Field::WorkspaceMode {
            let value = key.map(|k| k == "worktree");
            update_now(app, project, cx, |_, c| c.worktree_by_default = value);
            return;
        }
        let mut settings = app.read(cx).state().project_setup(project).settings.clone();
        match self {
            Field::Submodules => settings.submodules = key.map(submodules_of),
            Field::AutoPull => settings.auto_pull = key.map(|k| k == "on"),
            Field::StartFromOrigin => settings.start_from_origin = key.map(|k| k == "on"),
            Field::Grouping => settings.grouping = key.map(grouping_of),
            Field::WorkspaceMode => {}
        }
        app.read(cx).send(Command::Workspace(WorkspaceCommand::SetSetup { project, settings: Box::new(settings) }));
    }

    /// The value in force and its layer, for the project or (no project)
    /// for the machine's projects as the checked-in file would leave them.
    pub fn resolved(self, state: &ClientState, project: Option<ProjectId>) -> Resolved<&'static str> {
        let defaults = &state.project_defaults;
        let setup = project.map(|p| state.project_setup(p).into_owned()).unwrap_or_default();
        let config = project.map(|p| state.project_config(p).into_owned()).unwrap_or_default();
        let file = setup.scan.valid_file();
        let own = project.and_then(|_| self.project_value(&setup, &config));
        let (from_file, default) = match self {
            Field::WorkspaceMode => {
                (file.and_then(|f| f.workspace_mode).map(mode_key), mode_key(WorkspaceMode::of(state.settings.workspace.worktree_by_default)))
            }
            Field::Submodules => (file.and_then(|f| f.submodules).map(submodules_key), "recursive"),
            Field::AutoPull => (None, "off"),
            // Settings › Workspace & Git's "Start worktrees from the remote".
            Field::StartFromOrigin => (None, bool_key(state.settings.new_projects.start_from_origin)),
            Field::Grouping => (None, "repository"),
        };
        resolve(own, self.machine_value(defaults), from_file, default)
    }
}

fn bool_key(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn mode_key(mode: WorkspaceMode) -> &'static str {
    match mode {
        WorkspaceMode::Local => "local",
        WorkspaceMode::Worktree => "worktree",
    }
}

fn submodules_key(s: Submodules) -> &'static str {
    match s {
        Submodules::Recursive => "recursive",
        Submodules::TopLevel => "top-level",
        Submodules::Skip => "skip",
    }
}

fn submodules_of(key: &str) -> Submodules {
    match key {
        "top-level" => Submodules::TopLevel,
        "skip" => Submodules::Skip,
        _ => Submodules::Recursive,
    }
}

fn grouping_key(g: ProjectGrouping) -> &'static str {
    match g {
        ProjectGrouping::Repository => "repository",
        ProjectGrouping::RepositoryPath => "repository-path",
        ProjectGrouping::Separate => "separate",
    }
}

fn grouping_of(key: &str) -> ProjectGrouping {
    match key {
        "repository-path" => ProjectGrouping::RepositoryPath,
        "separate" => ProjectGrouping::Separate,
        _ => ProjectGrouping::Repository,
    }
}

/// What every connected machine says for a field: one value, or `None`
/// when they disagree (shown as Mixed).
pub fn agreed(values: &[Option<&'static str>]) -> Option<Option<&'static str>> {
    let first = *values.first()?;
    values.iter().all(|v| *v == first).then_some(first)
}

/// The row's dropdown key now, in the current scope.
fn current_key(app: &Entity<AppState>, field: Field, cx: &App) -> &'static str {
    let app_state = app.read(cx);
    match scope(cx) {
        Scope::Project => match selected(app, cx) {
            Some(id) => {
                let state = app_state.state();
                field.project_value(&state.project_setup(id), &state.project_config(id)).unwrap_or("inherit")
            }
            None => "inherit",
        },
        Scope::Machine => field.machine_value(&app_state.state().project_defaults).unwrap_or("inherit"),
        Scope::AllMachines => {
            let values: Vec<_> = app_state.connected_hosts().iter().map(|(_, _, s)| field.machine_value(&s.project_defaults)).collect();
            match agreed(&values) {
                Some(value) => value.unwrap_or("inherit"),
                None => "mixed",
            }
        }
    }
}

/// Sets the row's value in the current scope (`None`: inherit).
fn set_key(app: &Entity<AppState>, field: Field, key: Option<&str>, cx: &mut App) {
    match scope(cx) {
        Scope::Project => {
            if let Some(id) = selected(app, cx) {
                field.set_project(app, id, key, cx);
            }
        }
        Scope::Machine => {
            let mut defaults = app.read(cx).state().project_defaults.clone();
            field.set_machine(&mut defaults, key);
            app.read(cx).send(Command::Workspace(WorkspaceCommand::SetDefaults { defaults: Box::new(defaults) }));
        }
        Scope::AllMachines => {
            let hosts: Vec<(String, ProjectDefaults)> =
                app.read(cx).connected_hosts().into_iter().map(|(id, _, s)| (id, s.project_defaults.clone())).collect();
            for (host, mut defaults) in hosts {
                field.set_machine(&mut defaults, key);
                let call = app.update(cx, |app, cx| app.call_on(&host, Command::Workspace(WorkspaceCommand::SetDefaults { defaults: Box::new(defaults) }), cx));
                call.detach();
            }
        }
    }
}

/// The row of one inherited value: a dropdown with Inherit first, the
/// winning layer in the description, and a reset back to inherit.
fn inherited_item(app: &Entity<AppState>, field: Field, cx: &App) -> SettingItem {
    let state = app.read(cx).state();
    let project = selected(app, cx);
    let scope = scope(cx);
    let shown = if scope == Scope::Project { project } else { None };
    let won = field.resolved(state, shown);
    // Inherit names what it would fall back to.
    let below = match scope {
        Scope::Project => {
            let defaults = &state.project_defaults;
            let file = project.map(|p| state.project_setup(p).into_owned()).unwrap_or_default();
            let probe = Field::resolved_without_project(field, state, defaults, file.scan.valid_file());
            format!("Inherit ({}, {})", field.label(probe.value), layer_word(probe.layer))
        }
        _ => "Inherit (checked-in file or default)".to_owned(),
    };
    let mut items: Vec<(SharedString, SharedString)> = vec![("inherit".into(), below.into())];
    items.extend(field.options().iter().map(|(k, l)| (SharedString::from(*k), SharedString::from(*l))));
    if current_key(app, field, cx) == "mixed" {
        items.push(("mixed".into(), "Mixed".into()));
    }
    let (read, write, dirty, reset) = (app.clone(), app.clone(), app.clone(), app.clone());
    let layer = if scope == Scope::Project { won.layer.label().to_owned() } else { "Applies to projects that don’t set their own".to_owned() };
    SettingItem::new(
        field.title(),
        SettingField::dropdown(
            items,
            move |cx| SharedString::from(current_key(&read, field, cx)),
            move |picked: SharedString, cx| {
                if picked.as_ref() == "mixed" {
                    return;
                }
                let key = (picked.as_ref() != "inherit").then_some(picked.as_ref());
                set_key(&write, field, key, cx);
            },
        )
        .default_value("inherit")
        .on_reset(move |cx| current_key(&dirty, field, cx) != "inherit", move |_, cx| set_key(&reset, field, None, cx)),
    )
    .description(format!("{} {layer}.", field.about()))
    .keywords(field.keywords().iter().copied())
    .disabled(scope == Scope::Project && project.is_none())
}

fn layer_word(layer: SettingLayer) -> &'static str {
    match layer {
        SettingLayer::Project => "this project",
        SettingLayer::Environment => "this machine",
        SettingLayer::File => "checked-in file",
        SettingLayer::Default => "default",
    }
}

impl Field {
    fn resolved_without_project(self, state: &ClientState, defaults: &ProjectDefaults, file: Option<&ProjectFile>) -> Resolved<&'static str> {
        let (from_file, default) = match self {
            Field::WorkspaceMode => {
                (file.and_then(|f| f.workspace_mode).map(mode_key), mode_key(WorkspaceMode::of(state.settings.workspace.worktree_by_default)))
            }
            Field::Submodules => (file.and_then(|f| f.submodules).map(submodules_key), "recursive"),
            Field::AutoPull => (None, "off"),
            // Settings › Workspace & Git's "Start worktrees from the remote".
            Field::StartFromOrigin => (None, bool_key(state.settings.new_projects.start_from_origin)),
            Field::Grouping => (None, "repository"),
        };
        resolve(None, self.machine_value(defaults), from_file, default)
    }
}

/// Clears every inherited value in the current scope.
fn reset_all(app: &Entity<AppState>, cx: &mut App) {
    for field in Field::ALL {
        if current_key(app, field, cx) != "inherit" {
            set_key(app, field, None, cx);
        }
    }
}

fn scope_item(app: &Entity<AppState>) -> SettingItem {
    let app = app.clone();
    SettingItem::render(move |_: &RenderOptions, _, cx| {
        let theme = cx.theme().clone();
        let state = app.read(cx).state();
        let project = selected(&app, cx).and_then(|id| state.projects.iter().find(|p| p.id == id)).map(|p| p.name.clone());
        let machine = app.read(cx).active_entry().label().to_string();
        let machines = app.read(cx).connected_hosts().len();
        let current = scope(cx);
        let sentence = scope_sentence(project.as_deref(), current, &machine, machines);
        let any_set = Field::ALL.iter().any(|f| current_key(&app, *f, cx) != "inherit");
        let reset_app = app.clone();
        let label = match current {
            Scope::Project => "This project",
            Scope::Machine => "This machine",
            Scope::AllMachines => "All machines",
        };
        h_flex()
            .w_full()
            .gap_2()
            .child(Icon::new(Lucide::Layers).small().text_color(theme.muted_foreground))
            .child(div().flex_1().min_w_0().text_sm().child(sentence))
            .child(
                Button::new("setup-scope")
                    .outline()
                    .small()
                    .label(label)
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu
                            .item(PopupMenuItem::new("This project").checked(current == Scope::Project).on_click(|_, _, cx| set_scope(Scope::Project, cx)))
                            .item(PopupMenuItem::new("This machine").checked(current == Scope::Machine).on_click(|_, _, cx| set_scope(Scope::Machine, cx)));
                        if machines > 1 {
                            menu = menu.item(
                                PopupMenuItem::new(format!("All {machines} machines"))
                                    .checked(current == Scope::AllMachines)
                                    .on_click(|_, _, cx| set_scope(Scope::AllMachines, cx)),
                            );
                        }
                        menu
                    }),
            )
            .child(
                Button::new("setup-reset-all")
                    .ghost()
                    .small()
                    .label("Reset all")
                    .disabled(!any_set)
                    .tooltip("Every value below inherits again")
                    .on_click(move |_, _, cx| reset_all(&reset_app, cx)),
            )
            .into_any_element()
    })
}

/// The scope sentence and the inherited values.
pub(super) fn inherited_group(app: &Entity<AppState>, cx: &App) -> SettingGroup {
    let mut items = vec![scope_item(app)];
    items.extend(Field::ALL.into_iter().map(|f| inherited_item(app, f, cx)));
    SettingGroup::new()
        .title("Inherited settings")
        .description("Each value comes from the project, then this machine, then the checked-in file, then Orbit’s default.")
        .items(items)
}

// ── New-project defaults ─────────────────────────────────────────────────

struct BaseInput {
    input: Entity<InputState>,
    _change: Subscription,
}

/// Where new projects go, the ghq layout: this machine's, for every
/// project made or cloned on it.
pub(super) fn new_project_group(app: &Entity<AppState>) -> SettingGroup {
    let base_app = app.clone();
    let (ghq_read, ghq_write) = (app.clone(), app.clone());
    SettingGroup::new().title("New projects on this machine").items([
        SettingItem::new(
            "Base folder",
            SettingField::render(move |options: &RenderOptions, window, cx| {
                let current = base_app.read(cx).state().project_defaults.base_directory.clone();
                let app = base_app.clone();
                let state = window.use_keyed_state(SharedString::from("project-defaults-base"), cx, move |window, cx| {
                    let input = cx.new(|cx| InputState::new(window, cx).placeholder(ProjectDefaults::BASE_DIRECTORY).default_value(current));
                    let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                            let value = input.read(cx).value().trim().to_owned();
                            let mut defaults = app.read(cx).state().project_defaults.clone();
                            if defaults.base_directory != value {
                                defaults.base_directory = value;
                                app.read(cx).send(Command::Workspace(WorkspaceCommand::SetDefaults { defaults: Box::new(defaults) }));
                            }
                        }
                    });
                    BaseInput { input, _change }
                });
                let input = state.read(cx).input.clone();
                Input::new(&input).with_size(options.size()).w_full().into_any_element()
            })
            .fill(),
        )
        .description("New projects and clones go here unless you pick another folder.")
        .keywords(["base directory", "clone", "location"]),
        SettingItem::new(
            "ghq layout",
            SettingField::switch(
                move |cx| ghq_read.read(cx).state().project_defaults.ghq_layout,
                move |on, cx| {
                    let mut defaults = ghq_write.read(cx).state().project_defaults.clone();
                    defaults.ghq_layout = on;
                    ghq_write.read(cx).send(Command::Workspace(WorkspaceCommand::SetDefaults { defaults: Box::new(defaults) }));
                },
            ),
        )
        .description("Clones go in host/owner/name under the base folder (github.com/acme/shop).")
        .keywords(["ghq", "clone", "layout"]),
    ])
}

// ── Icon ─────────────────────────────────────────────────────────────────

fn set_icon(app: &Entity<AppState>, project: ProjectId, icon: Option<ProjectIcon>, cx: &mut App) {
    let mut settings = app.read(cx).state().project_setup(project).settings.clone();
    settings.icon = icon;
    app.read(cx).send(Command::Workspace(WorkspaceCommand::SetSetup { project, settings: Box::new(settings) }));
}

/// What the mark shows and why, in words.
pub fn icon_source(setup: &ProjectSetup, config: &ProjectConfig, root: &str) -> String {
    match (&setup.settings.icon, setup.icon(Some(config))) {
        (Some(ProjectIcon::Monogram), _) => "The monogram of its name.".into(),
        (Some(ProjectIcon::Lucide(name)), _) => format!("The {name} icon."),
        (Some(ProjectIcon::Image(path)), _) => format!("The picture {}.", crate::format::tilde(path)),
        (None, ShownIcon::Text(_)) => "The emoji or letters below.".into(),
        (None, ShownIcon::Image(path)) => {
            let rel = std::path::Path::new(&path).strip_prefix(root).map(|r| r.display().to_string()).unwrap_or(path.clone());
            format!("Found in the folder: {rel}.")
        }
        _ => "The monogram of its name: no icon was found in the folder.".into(),
    }
}

pub(super) fn icon_item(app: &Entity<AppState>, cx: &App) -> SettingItem {
    let description = selected(app, cx)
        .and_then(|id| {
            let state = app.read(cx).state();
            let project = state.projects.iter().find(|p| p.id == id)?;
            Some(icon_source(&state.project_setup(id), &state.project_config(id), &project.path))
        })
        .unwrap_or_default();
    let app = app.clone();
    SettingItem::new(
        "Icon",
        SettingField::render(move |options: &RenderOptions, _, cx| {
            let Some(id) = selected(&app, cx) else { return div().into_any_element() };
            let local = app.read(cx).active_entry().is_local();
            let state = app.read(cx).state();
            let Some(project) = state.projects.iter().find(|p| p.id == id).cloned() else { return div().into_any_element() };
            let mark = super::mark(&project, state, local);
            let menu_app = app.clone();
            let root = project.path.clone();
            h_flex()
                .gap_2()
                .child(mark)
                .child(
                    Button::new("project-icon-picker")
                        .outline()
                        .small()
                        .label("Change")
                        .dropdown_caret(true)
                        .disabled(options.is_disabled())
                        .dropdown_menu(move |mut menu, _, _| {
                            let (auto, mono) = (menu_app.clone(), menu_app.clone());
                            menu = menu
                                .item(PopupMenuItem::new("Automatic").on_click(move |_, _, cx| set_icon(&auto, id, None, cx)))
                                .item(
                                    PopupMenuItem::new("Monogram")
                                        .on_click(move |_, _, cx| set_icon(&mono, id, Some(ProjectIcon::Monogram), cx)),
                                )
                                .separator();
                            for (name, icon) in super::PROJECT_ICONS {
                                let app = menu_app.clone();
                                let label: String = name.replace('-', " ");
                                menu = menu.item(
                                    PopupMenuItem::new(label)
                                        .icon(*icon)
                                        .on_click(move |_, _, cx| set_icon(&app, id, Some(ProjectIcon::Lucide((*name).to_owned())), cx)),
                                );
                            }
                            if local {
                                let (app, root) = (menu_app.clone(), root.clone());
                                menu = menu.separator().item(PopupMenuItem::new("Image…").icon(Lucide::Image).on_click(move |_, window, cx| {
                                    pick_image(app.clone(), id, root.clone(), window, cx)
                                }));
                            }
                            menu
                        }),
                )
                .into_any_element()
        }),
    )
    .description(description)
    .keywords(["icon", "emoji", "monogram", "image", "favicon", "lucide"])
}

fn pick_image(app: Entity<AppState>, project: ProjectId, root: String, window: &mut Window, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Use as icon".into()) });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            // Inside the project it is kept relative, so it follows the folder.
            let kept = path.strip_prefix(&root).map(|r| r.display().to_string()).unwrap_or_else(|_| path.display().to_string());
            let _ = cx.update(|_, cx| set_icon(&app, project, Some(ProjectIcon::Image(kept)), cx));
        })
        .detach();
}

// ── The checked-in file ──────────────────────────────────────────────────

/// What the checked-in file declares or why it can't be read.
pub fn file_summary(file: Option<&ProjectFile>) -> (String, bool) {
    let Some(file) = file else { return ("No orbit.toml or t3.json in the project folder.".into(), false) };
    if let Some(error) = &file.error {
        return (format!("{} can’t be read: {error}. {PROJECT_FILE_HINT}", file.source), true);
    }
    let mut parts = Vec::new();
    match file.scripts.len() {
        0 => {}
        1 => parts.push("1 action".to_owned()),
        n => parts.push(format!("{n} actions")),
    }
    if file.icon_path.is_some() {
        parts.push("an icon".into());
    }
    if let Some(mode) = file.workspace_mode {
        parts.push(format!("new threads in {}", mode.label().to_lowercase()));
    }
    if let Some(s) = file.submodules {
        parts.push(format!("submodules: {}", s.label().to_lowercase()));
    }
    if !file.ignore_repositories.is_empty() {
        parts.push(format!("{} ignored repositories", file.ignore_repositories.len()));
    }
    if file.worktree_layout.is_some() {
        parts.push("a custom worktree layout".into());
    }
    if file.sparse_patterns.is_some() {
        parts.push("sparse checkout".into());
    }
    let what = if parts.is_empty() { "nothing Orbit uses yet".to_owned() } else { parts.join(", ") };
    (format!("{} declares {what}.", file.source), false)
}

pub(super) fn file_item(app: &Entity<AppState>) -> SettingItem {
    let app = app.clone();
    SettingItem::new(
        "Checked-in file",
        SettingField::render(move |_: &RenderOptions, _, cx| {
            let theme = cx.theme().clone();
            let Some(id) = selected(&app, cx) else { return div().into_any_element() };
            let setup = app.read(cx).state().project_setup(id).into_owned();
            let (text, broken) = file_summary(setup.scan.file.as_ref());
            let rescan = app.clone();
            h_flex()
                .w_full()
                .gap_2()
                .when(broken, |el| el.child(Icon::new(IconName::TriangleAlert).small().text_color(theme.danger)))
                .child(div().flex_1().min_w_0().text_sm().text_color(if broken { theme.danger } else { theme.muted_foreground }).child(text))
                .child(
                    Button::new("project-rescan")
                        .ghost()
                        .small()
                        .icon(Lucide::RefreshCw)
                        .named_tooltip("Read the project folder again")
                        .on_click(move |_, _, cx| rescan.read(cx).send(Command::Workspace(WorkspaceCommand::Rescan { project: id }))),
                )
                .into_any_element()
        })
        .fill(),
    )
    .description("orbit.toml, else T3 Code’s t3.json. Changes are read as they happen.")
    .keywords(["t3.json", "orbit.toml", "checked-in", "config"])
}

// ── Repositories and tracked folders ─────────────────────────────────────

fn set_tracked(app: &Entity<AppState>, project: ProjectId, change: impl FnOnce(&mut Vec<String>), cx: &mut App) {
    let mut settings = app.read(cx).state().project_setup(project).settings.clone();
    change(&mut settings.tracked_folders);
    app.read(cx).send(Command::Workspace(WorkspaceCommand::SetSetup { project, settings: Box::new(settings) }));
}

fn add_folder(app: Entity<AppState>, project: ProjectId, window: &mut Window, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: true, prompt: Some("Track".into()) });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let _ = cx.update(|_, cx| {
                set_tracked(&app, project, |folders| folders.extend(paths.iter().map(|p| p.display().to_string())), cx)
            });
        })
        .detach();
}

pub(super) fn repositories_group(app: &Entity<AppState>) -> SettingGroup {
    let app = app.clone();
    SettingGroup::new()
        .title("Repositories")
        .description("Repositories one or two levels down are found on their own; add folders anywhere on this machine to cover them too.")
        .item(SettingItem::render(move |_, _, cx| repositories_list(&app, cx)))
}

fn repositories_list(app: &Entity<AppState>, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let Some(id) = selected(app, cx) else { return div().into_any_element() };
    let local = app.read(cx).active_entry().is_local();
    let setup = app.read(cx).state().project_setup(id).into_owned();
    let tracked = setup.settings.tracked_folders.len();
    let full = tracked >= MAX_TRACKED_FOLDERS;
    let rows = setup.scan.repositories.iter().map(|repo| {
        let state_color = match repo.state {
            RepositoryState::Git => theme.muted_foreground,
            RepositoryState::Folder => theme.muted_foreground,
            RepositoryState::Missing => theme.warning,
        };
        let path = repo.path.clone();
        let remove = app.clone();
        h_flex()
            .id(SharedString::from(format!("repo-{}", repo.path)))
            .w_full()
            .gap_2()
            .py_1()
            .child(Icon::new(if repo.state == RepositoryState::Git { Lucide::FolderGit2 } else { IconName::Folder.into() }).small().text_color(theme.muted_foreground))
            .child(div().flex_1().min_w_0().truncate().text_sm().font_family(theme.mono_font_family.clone()).child(repo.label.clone()))
            .child(div().flex_none().text_xs().text_color(state_color).child(repo.state.label()))
            .when(repo.tracked, |el| {
                el.child(
                    Button::new(SharedString::from(format!("untrack-{}", repo.path)))
                        .ghost()
                        .xsmall()
                        .label("Stop tracking")
                        .tooltip("Leaves the folder and its files as they are")
                        .on_click(move |_, _, cx| set_tracked(&remove, id, |f| f.retain(|x| *x != path), cx)),
                )
            })
            .tooltip({
                let path = repo.path.clone();
                move |window, cx| Tooltip::new(path.clone()).build(window, cx)
            })
    });
    let suggestions = setup.scan.suggestions.iter().map(|folder| {
        let (track, folder_text) = (app.clone(), folder.clone());
        let folder = folder.clone();
        h_flex()
            .w_full()
            .gap_2()
            .py_1()
            .child(div().flex_1().min_w_0().truncate().text_sm().text_color(theme.muted_foreground).child(format!("Suggested by a .code-workspace file: {}", crate::format::tilde(&folder_text))))
            .child(
                Button::new(SharedString::from(format!("track-{folder}")))
                    .outline()
                    .xsmall()
                    .label("Track")
                    .disabled(full)
                    .on_click(move |_, _, cx| {
                        let folder = folder.clone();
                        set_tracked(&track, id, move |f| f.push(folder), cx)
                    }),
            )
    });
    let add = app.clone();
    v_flex()
        .w_full()
        .gap_1()
        .when(setup.scan.repositories.is_empty(), |el| {
            el.child(div().text_sm().text_color(theme.muted_foreground).child("No repositories inside the project folder, and no tracked folders."))
        })
        .children(rows)
        .children(suggestions)
        .child(
            h_flex()
                .gap_2()
                .pt_1()
                .child(
                    Button::new("project-track-folder")
                        .outline()
                        .small()
                        .icon(Lucide::FolderPlus)
                        .label("Add folder…")
                        .disabled(full || !local)
                        .when(!local, |b| b.tooltip("Folders on another machine are added with `orbit project add --track` there"))
                        .on_click(move |_, window, cx| add_folder(add.clone(), id, window, cx)),
                )
                .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{tracked} of {MAX_TRACKED_FOLDERS} folders tracked"))),
        )
        .into_any_element()
}

// ── Across machines ──────────────────────────────────────────────────────

/// The same project on each connected machine: the host, its project.
/// Matched by repository (its remote), else by folder.
pub fn same_project_everywhere(app: &AppState, project: &Project, setup: &ProjectSetup) -> Vec<(String, String, ProjectId)> {
    let remote = setup.scan.identity.as_ref().and_then(|i| i.remote.as_deref()).and_then(parse_remote).map(|r| r.key());
    app.connected_hosts()
        .into_iter()
        .flat_map(|(host, label, state)| {
            let remote = remote.clone();
            state
                .projects
                .iter()
                .filter(move |p| {
                    let theirs = state.project_setup(p.id);
                    let their_remote = theirs.scan.identity.as_ref().and_then(|i| i.remote.as_deref()).and_then(parse_remote).map(|r| r.key());
                    match (&remote, their_remote) {
                        (Some(mine), Some(theirs)) => *mine == theirs,
                        _ => p.path == project.path && p.id == project.id,
                    }
                })
                .map(move |p| (host.clone(), label.clone(), p.id))
                .collect::<Vec<_>>()
        })
        .collect()
}

pub(super) fn machines_group(app: &Entity<AppState>) -> SettingGroup {
    let (add_app, remove_app) = (app.clone(), app.clone());
    SettingGroup::new().title("Other machines").items([
        SettingItem::new(
            "Add to another machine",
            SettingField::render(move |options: &RenderOptions, _, cx| {
                let app = add_app.clone();
                let others = app.read(cx).connected_hosts().len().saturating_sub(1);
                Button::new("project-add-machine")
                    .outline()
                    .small()
                    .icon(Lucide::Laptop)
                    .label("Add to machine…")
                    .disabled(options.is_disabled() || others == 0)
                    .when(others == 0, |b| b.tooltip("Connect another machine from the host switcher first"))
                    .on_click(move |_, window, cx| {
                        if let Some(id) = selected(&app, cx) {
                            open_add_to_machine(app.clone(), id, window, cx)
                        }
                    })
                    .into_any_element()
            }),
        )
        .description(format!("Clones it there from its remote and copies up to {MAX_COPIED_FILES} ignored files (.env and the like).")),
        SettingItem::new(
            "Remove everywhere",
            SettingField::render(move |options: &RenderOptions, _, _| {
                let app = remove_app.clone();
                Button::new("project-remove-everywhere")
                    .danger()
                    .small()
                    .label("Remove from every machine…")
                    .disabled(options.is_disabled())
                    .on_click(move |_, window, cx| confirm_remove_everywhere(&app, window, cx))
                    .into_any_element()
            }),
        )
        .description("Removes the project and its threads from every connected machine. Files are not touched."),
    ])
}

fn confirm_remove_everywhere(app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    let Some(id) = selected(app, cx) else { return };
    let state = app.read(cx).state();
    let Some(project) = state.projects.iter().find(|p| p.id == id).cloned() else { return };
    let setup = state.project_setup(id).into_owned();
    let everywhere = same_project_everywhere(app.read(cx), &project, &setup);
    let machines: Vec<String> = {
        let mut names: Vec<String> = everywhere.iter().map(|(_, label, _)| label.clone()).collect();
        names.dedup();
        names
    };
    let app = app.clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (app, everywhere) = (app.clone(), everywhere.clone());
        alert
            .title(format!("Remove “{}” from every machine?", project.name))
            .description(format!(
                "Removes it, with its threads, from {}. Files in its folders are not touched.",
                if machines.len() == 1 { machines[0].clone() } else { format!("{} machines: {}", machines.len(), machines.join(", ")) }
            ))
            .confirm()
            .ok_text("Remove everywhere")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                for (host, _, project) in &everywhere {
                    let call = app.update(cx, |app, cx| app.call_on(host, Command::RemoveProject { id: *project }, cx));
                    window
                        .spawn(cx, async move |cx| {
                            if let Err(message) = call.await {
                                let _ = cx.update(|window, cx| window.push_notification(crate::notify::error(message), cx));
                            }
                        })
                        .detach();
                }
                true
            })
    });
}

struct AddToMachine {
    target: Option<String>,
    parent: Entity<InputState>,
    _change: Subscription,
}

/// Picks a machine and a folder, then clones the project there from its
/// remote and writes its ignored files.
fn open_add_to_machine(app: Entity<AppState>, project: ProjectId, window: &mut Window, cx: &mut App) {
    let state = app.read(cx).state();
    let Some(remote) = state.project_setup(project).scan.identity.as_ref().and_then(|i| i.remote.clone()) else {
        window.push_notification(crate::notify::error("This project has no remote to clone from. Publish it first.").title("Can’t add it to another machine"), cx);
        return;
    };
    let name = state.projects.iter().find(|p| p.id == project).map(|p| p.name.clone()).unwrap_or_default();
    let active = app.read(cx).active_entry().id.clone();
    let others: Vec<(String, String, String)> = app
        .read(cx)
        .connected_hosts()
        .into_iter()
        .filter(|(id, _, _)| *id != active)
        .map(|(id, label, s)| (id, label, s.project_defaults.clone_parent(&remote)))
        .collect();
    let Some(first) = others.first().cloned() else { return };
    let form = cx.new(|cx| {
        let parent = cx.new(|cx| InputState::new(window, cx).default_value(first.2.clone()));
        let _change = cx.subscribe(&parent, |_, _, _: &InputEvent, cx| cx.notify());
        AddToMachine { target: Some(first.0.clone()), parent, _change }
    });
    let others = Rc::new(others);
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (submit, app, remote, name) = (form.clone(), app.clone(), remote.clone(), name.clone());
        let target = form.read(cx).target.clone();
        let target_label = others.iter().find(|(id, _, _)| Some(id) == target.as_ref()).map(|(_, l, _)| l.clone()).unwrap_or_default();
        let (pick_form, pick_others) = (form.clone(), others.clone());
        dialog
            .title(format!("Add “{name}” to another machine"))
            .w(px(480.))
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        v_flex().gap_1p5().child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Machine")).child(
                            Button::new("add-machine-target").outline().small().label(target_label).dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
                                for (id, label, parent) in pick_others.iter().cloned() {
                                    let form = pick_form.clone();
                                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                        form.update(cx, |form, cx| {
                                            form.target = Some(id.clone());
                                            form.parent.update(cx, |input, cx| input.set_value(parent.clone(), window, cx));
                                            cx.notify();
                                        });
                                    }));
                                }
                                menu
                            }),
                        ),
                    )
                    .child(v_flex().gap_1p5().child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Folder there")).child(Input::new(&form.read(cx).parent)))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(format!(
                        "Clones {remote} there, then copies up to {MAX_COPIED_FILES} ignored files from this checkout."
                    ))),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("add").primary().label("Add"))),
            )
            .on_ok(move |_, window, cx| {
                let form = submit.read(cx);
                let Some(target) = form.target.clone() else { return false };
                let parent = form.parent.read(cx).value().trim().to_owned();
                add_to_machine(&app, project, target, remote.clone(), parent, name.clone(), window, cx);
                true
            })
    });
}

#[allow(clippy::too_many_arguments)]
fn add_to_machine(app: &Entity<AppState>, project: ProjectId, target: String, remote: String, parent: String, name: String, window: &mut Window, cx: &mut App) {
    let files = app.update(cx, |app, cx| app.call(Command::Workspace(WorkspaceCommand::IgnoredFiles { project }), cx));
    let app = app.clone();
    window
        .spawn(cx, async move |cx| {
            // Without the ignored files the clone is still worth having.
            let files = match files.await {
                Ok(Reply::Workspace(WorkspaceReply::IgnoredFiles(files))) => files,
                _ => Vec::new(),
            };
            let copied = files.len();
            let Ok(clone) = cx.update(|_, cx| {
                app.update(cx, |app, cx| {
                    app.call_on(&target, Command::Workspace(WorkspaceCommand::Clone { source: remote, parent, name: String::new(), files }), cx)
                })
            }) else {
                return;
            };
            let result = clone.await;
            let _ = cx.update(|window, cx| match result {
                Ok(_) => {
                    // The other machine clones in the background and adds
                    // the project when it is done.
                    let text = match copied {
                        0 => format!("“{name}” is being cloned there."),
                        1 => format!("“{name}” is being cloned there, with 1 ignored file."),
                        n => format!("“{name}” is being cloned there, with {n} ignored files."),
                    };
                    window.push_notification(gpui_kit::component::notification::Notification::success(text).title("Adding to the other machine"), cx)
                }
                Err(message) => window.push_notification(crate::notify::error(message).title(format!("Couldn’t add “{name}” there")), cx),
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::{Field, Scope, agreed, file_summary, icon_source, scope_sentence};
    use orbit_net::state::ClientState;
    use orbit_proto::*;

    #[test]
    fn the_scope_sentence_names_the_project_and_the_machines() {
        assert_eq!(scope_sentence(Some("shop"), Scope::Project, "This Mac", 1), "Applying settings for shop on This Mac");
        assert_eq!(scope_sentence(Some("shop"), Scope::Machine, "This Mac", 2), "Applying settings for every project on This Mac");
        assert_eq!(scope_sentence(None, Scope::AllMachines, "This Mac", 3), "Applying settings for every project on 3 machines");
    }

    #[test]
    fn machines_that_disagree_read_as_mixed() {
        assert_eq!(agreed(&[Some("on"), Some("on")]), Some(Some("on")));
        assert_eq!(agreed(&[None, None]), Some(None));
        assert_eq!(agreed(&[Some("on"), None]), None);
    }

    #[test]
    fn each_value_shows_the_layer_it_comes_from() {
        let mut state = ClientState::default();
        let project = ProjectId(1);
        let mut setup = ProjectSetup::default();
        setup.scan.file = Some(ProjectFile { source: "t3.json".into(), submodules: Some(Submodules::Skip), ..Default::default() });
        state.project_setup.insert(project, setup.clone());
        assert_eq!(Field::Submodules.resolved(&state, Some(project)), Resolved { value: "skip", layer: SettingLayer::File });
        state.project_defaults.submodules = Some(Submodules::TopLevel);
        assert_eq!(Field::Submodules.resolved(&state, Some(project)).layer, SettingLayer::Environment);
        setup.settings.submodules = Some(Submodules::Recursive);
        state.project_setup.insert(project, setup);
        assert_eq!(Field::Submodules.resolved(&state, Some(project)), Resolved { value: "recursive", layer: SettingLayer::Project });
        assert_eq!(Field::AutoPull.resolved(&state, Some(project)), Resolved { value: "off", layer: SettingLayer::Default });
        let mut defaults = ProjectDefaults::default();
        Field::Grouping.set_machine(&mut defaults, Some("separate"));
        assert_eq!(Field::Grouping.machine_value(&defaults), Some("separate"));
    }

    #[test]
    fn the_file_summary_reports_errors_with_the_hint() {
        let (text, broken) = file_summary(Some(&ProjectFile { source: "t3.json".into(), error: Some("not valid JSON".into()), ..Default::default() }));
        assert!(broken && text.contains("t3.json can’t be read: not valid JSON") && text.contains("Fix its syntax"));
        let (text, broken) = file_summary(Some(&ProjectFile { source: "orbit.toml".into(), scripts: vec![ProjectTarget::default()], ..Default::default() }));
        assert_eq!((text.as_str(), broken), ("orbit.toml declares 1 action.", false));
        assert!(!file_summary(None).1);
    }

    #[test]
    fn icons_say_where_they_come_from() {
        let mut setup = ProjectSetup::default();
        setup.scan.icon = Some("/code/shop/public/favicon.svg".into());
        assert_eq!(icon_source(&setup, &ProjectConfig::default(), "/code/shop"), "Found in the folder: public/favicon.svg.");
        setup.settings.icon = Some(ProjectIcon::Lucide("rocket".into()));
        assert_eq!(icon_source(&setup, &ProjectConfig::default(), "/code/shop"), "The rocket icon.");
        assert!(super::super::PROJECT_ICONS.iter().all(|(name, _)| super::super::project_icon(name).is_some()));
    }
}
