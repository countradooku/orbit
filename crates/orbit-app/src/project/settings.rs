//! Settings › Projects: one project's name, icon, base branch, the agent
//! new threads start with, worktree scripts, run targets, shared files,
//! ports and environment; importing from the repository; archive and remove.
//!
//! Edits apply at once and are saved shortly after the last keystroke
//! (`UpdateProject` for the logged record, `SetConfig` for the rest). The
//! page keeps a fixed list of items (Settings keys field state by
//! position), so the target list, which grows and shrinks, is one item.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use crate::settings::kit::{NumberFieldOptions, RenderOptions, SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::ui::NamedTooltip as _;

/// Pause after the last edit before it is saved.
const SAVE_DELAY: Duration = Duration::from_millis(400);

/// The page's name in Settings.
pub const PAGE_TITLE: &str = "Projects";

struct Draft {
    project: Project,
    config: ProjectConfig,
    /// Sent and not echoed yet: kept until the engine's copy matches.
    sent: bool,
}

#[derive(Default)]
struct Model {
    selected: Option<ProjectId>,
    drafts: HashMap<ProjectId, Draft>,
    save: Option<Task<()>>,
}

impl Global for Model {}

/// Opens Settings › Projects on `project`.
pub fn open(project: Option<ProjectId>, window: &mut Window, cx: &mut App) {
    let model = cx.default_global::<Model>();
    if project.is_some() {
        model.selected = project;
    }
    crate::settings::open_at(PAGE_TITLE, window, cx);
}

/// The project the page shows.
pub(super) fn selected_project(app: &Entity<AppState>, cx: &App) -> Option<ProjectId> {
    selected(app, cx)
}

pub(super) fn selected(app: &Entity<AppState>, cx: &App) -> Option<ProjectId> {
    let state = app.read(cx).state();
    let picked = cx.try_global::<Model>().and_then(|m| m.selected);
    picked.filter(|id| state.projects.iter().any(|p| p.id == *id)).or_else(|| state.projects.first().map(|p| p.id))
}

/// The project as edited here (a pending draft) or as the engine has it.
fn current(app: &Entity<AppState>, id: ProjectId, cx: &App) -> Option<(Project, ProjectConfig)> {
    if let Some(draft) = cx.try_global::<Model>().and_then(|m| m.drafts.get(&id)) {
        return Some((draft.project.clone(), draft.config.clone()));
    }
    let state = app.read(cx).state();
    let project = state.projects.iter().find(|p| p.id == id)?.clone();
    Some((project, state.project_config(id).into_owned()))
}

/// Edits a project here and saves it shortly.
fn edit(app: &Entity<AppState>, id: ProjectId, cx: &mut App, change: impl FnOnce(&mut Project, &mut ProjectConfig)) {
    let Some((mut project, mut config)) = current(app, id, cx) else { return };
    let before = (project.clone(), config.clone());
    change(&mut project, &mut config);
    if (project.clone(), config.clone()) == before {
        return;
    }
    cx.default_global::<Model>().drafts.insert(id, Draft { project, config, sent: false });
    cx.refresh_windows();
    let app = app.clone();
    let save = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DELAY).await;
        cx.update(|cx| flush(&app, cx));
    });
    cx.default_global::<Model>().save = Some(save);
}

/// Edits a project's configuration and sends it now (from outside the
/// page: the run target editor, the Run menu).
pub(super) fn update_now(app: &Entity<AppState>, id: ProjectId, cx: &mut App, change: impl FnOnce(&mut Project, &mut ProjectConfig)) {
    edit(app, id, cx, change);
    cx.default_global::<Model>().save = None;
    flush(app, cx);
}

/// Archives a project (hidden from the sidebar and pickers, its threads
/// and data kept) or brings it back, saved at once.
pub fn set_archived(app: &Entity<AppState>, id: ProjectId, archived: bool, cx: &mut App) {
    update_now(app, id, cx, |_, config| config.archived = archived);
}

/// A project's configuration as edited here or as the engine has it.
pub(super) fn config_of(app: &Entity<AppState>, id: ProjectId, cx: &App) -> Option<ProjectConfig> {
    current(app, id, cx).map(|(_, config)| config)
}

/// Sends every pending edit.
fn flush(app: &Entity<AppState>, cx: &mut App) {
    let mut commands = Vec::new();
    {
        let state = app.read(cx).state();
        let Some(model) = cx.try_global::<Model>() else { return };
        for (id, draft) in model.drafts.iter().filter(|(_, d)| !d.sent) {
            if state.projects.iter().find(|p| p.id == *id) != Some(&draft.project) {
                commands.push(Command::UpdateProject { project: draft.project.clone() });
            }
            if *state.project_config(*id) != draft.config {
                commands.push(Command::Workspace(WorkspaceCommand::SetConfig { project: *id, config: Box::new(draft.config.clone()) }));
            }
        }
    }
    for draft in cx.default_global::<Model>().drafts.values_mut() {
        draft.sent = true;
    }
    for command in commands {
        app.read(cx).send(command);
    }
}

/// Drops drafts the engine has caught up with.
fn prune(app: &Entity<AppState>, cx: &mut App) {
    let state = app.read(cx).state();
    let done: Vec<ProjectId> = cx
        .try_global::<Model>()
        .map(|m| {
            m.drafts
                .iter()
                .filter(|(id, d)| {
                    let gone = !state.projects.iter().any(|p| p.id == **id);
                    let caught_up = d.sent
                        && state.projects.iter().find(|p| p.id == **id) == Some(&d.project)
                        && *state.project_config(**id) == d.config.clone().sanitized();
                    gone || caught_up
                })
                .map(|(id, _)| *id)
                .collect()
        })
        .unwrap_or_default();
    if !done.is_empty() {
        let model = cx.default_global::<Model>();
        for id in done {
            model.drafts.remove(&id);
        }
    }
}

// ── The page ─────────────────────────────────────────────────────────────

pub fn page(app: &Entity<AppState>, cx: &mut App) -> SettingPage {
    prune(app, cx);
    let id = selected(app, cx);
    let none = id.is_none();
    let description = match id.and_then(|id| current(app, id, cx)) {
        Some((project, _)) => project.path.clone(),
        None => "Add a project to set it up here.".to_owned(),
    };
    let is_repo = id.is_none_or(|id| app.read(cx).state().git.get(&WorkspaceRoot::Project(id)).is_none_or(|g| g.repo));
    let a = app.clone();
    SettingPage::new(PAGE_TITLE).resettable(false).groups([
        SettingGroup::new().title("Project").items([
            SettingItem::new("Project", picker_field(app.clone())).description(description).disabled(none),
            SettingItem::new("Status", status_field(app.clone()))
                .description(if is_repo {
                    "Live from the checkout: branch, commits ahead and behind, uncommitted changes and conflicts."
                } else {
                    "Not a git repository: checkpoints are kept by Orbit. Branches, commits and worktrees need git."
                })
                .disabled(none),
        ]),
        super::setup::inherited_group(app, cx),
        SettingGroup::new().title("General").items([
            SettingItem::new("Name", name_field(app))
                .description("Shown in the sidebar, pickers and thread headers. Reset to use the folder’s name.")
                .disabled(none),
            super::setup::icon_item(app, cx).disabled(none),
            SettingItem::new("Emoji or letters", text(app, "icon", "🚀 or two letters", |_, c| c.icon.clone(), |_, c, v| c.icon = v))
                .description("Drawn as the icon unless another is picked above. Leave empty to use an icon found in the folder or the initials.")
                .disabled(none),
            SettingItem::new(
                "Base branch",
                text(app, "base", "main", |p, _| p.base_branch.clone().unwrap_or_default(), |p, _, v| {
                    p.base_branch = Some(v.trim().to_owned()).filter(|b| !b.is_empty())
                }),
            )
            .description("New worktrees branch from it, and ahead and behind count against it when a branch has no upstream.")
            .disabled(none || !is_repo),
        ]),
        SettingGroup::new().title("New threads").items([
            SettingItem::new("Start on a worktree", worktree_field(app.clone()))
                .description("Each thread gets its own branch and folder, so parallel agents never edit the same files.")
                .keywords(["worktree", "local", "workspace mode"])
                .disabled(none || !is_repo),
            SettingItem::new("Agent and model", agent_field(app.clone()))
                .description("New threads in this project start with this agent and model, from Home, the palette, issues, pull requests and chat bots.")
                .keywords(["model", "provider", "default"])
                .disabled(none),
            SettingItem::new("Access", access_field(app.clone(), crate::settings::get(cx).agents.default_access))
                .description("What an agent may do without asking in a new thread here. Full access is always chosen per thread.")
                .keywords(["permission", "approval", "default"])
                .disabled(none),
        ]),
        SettingGroup::new().title("Voice").items([{
            let app = app.clone();
            SettingItem::new(
                "Dictation vocabulary",
                crate::voice::settings::project_vocabulary_field(move |cx| {
                    selected(&app, cx).and_then(|id| current(&app, id, cx)).map(|(project, _)| project.path)
                }),
            )
            .layout(Axis::Vertical)
            .description(
                "Names and terms to spell your way when dictating in this project, as in Settings › Voice. They come \
                 first and win over the vocabulary there; 100 entries in all. Kept on this computer.",
            )
            .keywords(["voice", "dictation", "vocabulary", "dictionary", "words"])
            .disabled(none)
        }]),
        crate::settings::agent_prefs::project_group(app, id, cx),
        SettingGroup::new().title("Worktree scripts").items([
            SettingItem::new(
                "Setup",
                script(app, "setup", "npm ci", |p| p.scripts.setup.clone().unwrap_or_default(), |p, v| {
                    p.scripts.setup = Some(v).filter(|s| !s.trim().is_empty())
                }),
            )
            .layout(Axis::Vertical)
            .description("Runs in each new worktree before the agent starts; messages wait for it. Gets PORT and the ORBIT_* variables.")
            .disabled(none || !is_repo),
            SettingItem::new(
                "Teardown",
                script(app, "teardown", "docker compose down", |p| p.scripts.teardown.clone().unwrap_or_default(), |p, v| {
                    p.scripts.teardown = Some(v).filter(|s| !s.trim().is_empty())
                }),
            )
            .layout(Axis::Vertical)
            .description("Runs in a worktree before it is removed.")
            .disabled(none || !is_repo),
        ]),
        SettingGroup::new()
            .title("Run targets")
            .description("Dev servers, tests and linters, run in a thread’s folder from its header, the palette or Ctrl+Shift+R.")
            .item(SettingItem::render(move |_, window, cx| targets_list(&a, window, cx))),
        SettingGroup::new().title("Worktrees").items([
            SettingItem::new("Shared files", lines(app, "include", ".env\nconfig/local.json", |c| c.include.join("\n"), |c, v| {
                c.include = v.lines().map(str::to_owned).collect()
            }))
            .layout(Axis::Vertical)
            .description("Untracked files copied from the main checkout into each new worktree, one per line (gitignore patterns). Added to the repository’s .worktreeinclude.")
            .keywords(["worktreeinclude", "env", "copy"])
            .disabled(none || !is_repo),
            SettingItem::new("Ports per worktree", ports_field(app.clone()))
                .description("Each worktree reserves this many ports; scripts get the first as PORT, so parallel dev servers never collide.")
                .disabled(none || !is_repo),
            SettingItem::new("Environment", lines(app, "env", "API_URL=http://localhost:8080", |c| format_env(&c.env), |c, v| {
                c.env = parse_env(&v)
            }))
            .layout(Axis::Vertical)
            .description("NAME=value lines, for the setup and teardown scripts and the run targets.")
            .keywords(["variables", "env"])
            .disabled(none),
        ]),
        super::setup::repositories_group(app),
        super::worktree_prefs::group(app, none, is_repo),
        SettingGroup::new().title("Configuration in the repository").item(super::setup::file_item(app).disabled(none)).item(
            SettingItem::new("Import", import_field(app.clone()))
                .description(
                    "Reads orbit.toml, conductor.json, Codex environments, devcontainer.json and package.json, and shows what would change.",
                )
                .keywords(["orbit.toml", "conductor", "codex", "devcontainer"])
                .disabled(none),
        ),
        super::setup::new_project_group(app),
        super::setup::machines_group(app),
    ])
    .groups(crate::forge::project_prefs::groups(id, cx))
    .groups([
        SettingGroup::new().title("Archive or remove").items([
            SettingItem::new(
                "Archived",
                SettingField::switch(
                    {
                        let app = app.clone();
                        move |cx| selected(&app, cx).and_then(|id| current(&app, id, cx)).is_some_and(|(_, c)| c.archived)
                    },
                    {
                        let app = app.clone();
                        move |v, cx| {
                            if let Some(id) = selected(&app, cx) {
                                edit(&app, id, cx, |_, c| c.archived = v);
                            }
                        }
                    },
                ),
            )
            .description("Hidden from the sidebar and pickers, and no longer watched. Its threads are kept.")
            .disabled(none),
            SettingItem::new("Remove", remove_field(app.clone()))
                .description("Removes the project and its threads from this machine. Files in the folder are not touched.")
                .disabled(none),
        ]),
    ])
}

// ── Fields ───────────────────────────────────────────────────────────────

fn picker_field(app: Entity<AppState>) -> SettingField<SharedString> {
    SettingField::render(move |options: &RenderOptions, _, cx| {
        let state = app.read(cx).state();
        let id = selected(&app, cx);
        let label = id
            .and_then(|id| state.projects.iter().find(|p| p.id == id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "No projects".into());
        // The menu names a project's folder too when another has its name.
        let projects: Vec<(ProjectId, String, bool)> = crate::format::project_choices(&state.projects)
            .into_iter()
            .map(|(id, name)| (id, name, state.project_config(id).archived))
            .collect();
        let mark = id.and_then(|id| state.projects.iter().find(|p| p.id == id)).map(|p| super::mark(p, state, app.read(cx).active_entry().is_local()));
        let menu_app = app.clone();
        h_flex()
            .gap_2()
            .children(mark)
            .child(
                Button::new("project-picker")
                    .outline()
                    .small()
                    .label(label)
                    .dropdown_caret(true)
                    .disabled(options.is_disabled())
                    .dropdown_menu(move |mut menu, _, _| {
                        for (pid, name, archived) in &projects {
                            let pid = *pid;
                            let label = if *archived { format!("{name} (archived)") } else { name.clone() };
                            menu = menu.item(PopupMenuItem::new(label).checked(Some(pid) == id).on_click(move |_, window, cx| {
                                cx.default_global::<Model>().selected = Some(pid);
                                window.refresh();
                            }));
                        }
                        let app = menu_app.clone();
                        menu.separator()
                            .item(PopupMenuItem::new("Add project…").icon(Lucide::FolderPlus).on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::actions::AddProject), cx)
                            }))
                            .item(PopupMenuItem::new("New project…").icon(Lucide::FolderGit2).on_click({
                                let app = app.clone();
                                move |_, window, cx| super::new_project::open(app.clone(), window, cx)
                            }))
                            .item(PopupMenuItem::new("Clone repository…").icon(Lucide::Download).on_click({
                                let app = app.clone();
                                move |_, window, cx| super::clone::open(app.clone(), super::clone::Mode::Clone, window, cx)
                            }))
                            .item(PopupMenuItem::new("Create & clone…").icon(Lucide::FolderGit2).on_click({
                                let app = app.clone();
                                move |_, window, cx| super::clone::open(app.clone(), super::clone::Mode::Create, window, cx)
                            }))
                            .item(PopupMenuItem::new("Import conversations…").icon(Lucide::Import).on_click(move |_, window, cx| {
                                crate::onboarding::conversations::open(app.clone(), window, cx)
                            }))
                    }),
            )
            .into_any_element()
    })
}

fn status_field(app: Entity<AppState>) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| {
        let Some(id) = selected(&app, cx) else { return div().into_any_element() };
        let state = app.read(cx).state();
        match state.git.get(&WorkspaceRoot::Project(id)) {
            Some(summary) if !summary.repo => {
                div().text_sm().text_color(cx.theme().muted_foreground).child("No git").into_any_element()
            }
            summary => super::GitBadge::new(("project-status", id.0), summary).into_any_element(),
        }
    })
}

struct TextState {
    input: Entity<InputState>,
    /// The value last seen from the project: when it changes from outside
    /// the field (a reset, another window), the field follows even while
    /// focused.
    synced: SharedString,
    _change: Subscription,
}

/// A one-line text field bound to the selected project.
fn text(
    app: &Entity<AppState>,
    key: &'static str,
    placeholder: &'static str,
    value: impl Fn(&Project, &ProjectConfig) -> String + 'static,
    set: impl Fn(&mut Project, &mut ProjectConfig, String) + 'static,
) -> SettingField<SharedString> {
    let (app, value, set) = (app.clone(), Rc::new(value), Rc::new(set));
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let Some(id) = selected(&app, cx) else { return Input::new(&dummy_input(window, cx)).disabled(true).w_full().into_any_element() };
        let current: SharedString = current(&app, id, cx).map(|(p, c)| value(&p, &c)).unwrap_or_default().into();
        let state = window.use_keyed_state(SharedString::from(format!("project-{}-{key}", id.0)), cx, {
            let (app, set, current) = (app.clone(), set.clone(), current.clone());
            move |window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(current.clone()));
                let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        let set = set.clone();
                        edit(&app, id, cx, move |p, c| set(p, c, text));
                    }
                });
                TextState { input, synced: current, _change }
            }
        });
        let input = state.read(cx).input.clone();
        // Typing changes the value too, but then the field already shows it
        // (or more: a trailing space the saved value trims).
        let changed_elsewhere = state.read(cx).synced != current;
        let focused = input.read(cx).presentation().focus_handle().is_focused(window);
        if (changed_elsewhere || !focused) && input.read(cx).value() != current {
            input.update(cx, |input, cx| input.set_value(current.clone(), window, cx));
        }
        if changed_elsewhere {
            state.update(cx, |state, _| state.synced = current.clone());
        }
        Input::new(&input).with_size(options.size()).disabled(options.is_disabled()).w_full().into_any_element()
    })
    .fill()
}

fn dummy_input(window: &mut Window, cx: &mut App) -> Entity<InputState> {
    window.use_keyed_state(SharedString::from("project-none"), cx, |window, cx| cx.new(|cx| InputState::new(window, cx))).read(cx).clone()
}

struct AreaState {
    input: Entity<TextareaState>,
    _change: Subscription,
}

/// A multi-line field bound to the selected project's configuration.
fn lines(
    app: &Entity<AppState>,
    key: &'static str,
    placeholder: &'static str,
    value: impl Fn(&ProjectConfig) -> String + 'static,
    set: impl Fn(&mut ProjectConfig, String) + 'static,
) -> SettingField<SharedString> {
    let (value, set) = (Rc::new(value), Rc::new(set));
    area(app, key, placeholder, move |_, c| value(c), move |_, c, v| set(c, v))
}

/// A script field bound to the selected project's record.
fn script(
    app: &Entity<AppState>,
    key: &'static str,
    placeholder: &'static str,
    value: impl Fn(&Project) -> String + 'static,
    set: impl Fn(&mut Project, String) + 'static,
) -> SettingField<SharedString> {
    let (value, set) = (Rc::new(value), Rc::new(set));
    area(app, key, placeholder, move |p, _| value(p), move |p, _, v| set(p, v))
}

fn area(
    app: &Entity<AppState>,
    key: &'static str,
    placeholder: &'static str,
    value: impl Fn(&Project, &ProjectConfig) -> String + 'static,
    set: impl Fn(&mut Project, &mut ProjectConfig, String) + 'static,
) -> SettingField<SharedString> {
    let (app, value, set) = (app.clone(), Rc::new(value), Rc::new(set));
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let id = selected(&app, cx).unwrap_or_default();
        let current = current(&app, id, cx).map(|(p, c)| value(&p, &c)).unwrap_or_default();
        let state = window.use_keyed_state(SharedString::from(format!("project-{}-{key}", id.0)), cx, {
            let (app, set, current) = (app.clone(), set.clone(), current.clone());
            move |window, cx| {
                let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 12).placeholder(placeholder).default_value(current));
                let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        let set = set.clone();
                        edit(&app, id, cx, move |p, c| set(p, c, text));
                    }
                });
                AreaState { input, _change }
            }
        });
        let input = state.read(cx).input.clone();
        let focused = input.read(cx).presentation().focus_handle().is_focused(window);
        if !focused && input.read(cx).value().as_ref() != current {
            input.update(cx, |input, cx| input.set_value(current.clone(), window, cx));
        }
        div()
            .w_full()
            .font_family(cx.theme().mono_font_family.clone())
            .child(Textarea::new(&input).disabled(options.is_disabled()))
            .into_any_element()
    })
}

fn worktree_field(app: Entity<AppState>) -> SettingField<SharedString> {
    let items = vec![
        (SharedString::from("follow"), SharedString::from("As in Settings › Workspace")),
        ("on".into(), "Always".into()),
        ("off".into(), "Never".into()),
    ];
    let read = app.clone();
    SettingField::dropdown(
        items,
        move |cx| {
            let value = selected(&read, cx).and_then(|id| current(&read, id, cx)).and_then(|(_, c)| c.worktree_by_default);
            SharedString::from(match value {
                None => "follow",
                Some(true) => "on",
                Some(false) => "off",
            })
        },
        move |picked: SharedString, cx| {
            if let Some(id) = selected(&app, cx) {
                edit(&app, id, cx, |_, c| {
                    c.worktree_by_default = match picked.as_ref() {
                        "on" => Some(true),
                        "off" => Some(false),
                        _ => None,
                    }
                });
            }
        },
    )
    .default_value("follow")
}

/// The project's name, with a reset to its folder's name.
fn name_field(app: &Entity<AppState>) -> SettingField<SharedString> {
    let (dirty_app, reset_app) = (app.clone(), app.clone());
    text(app, "name", "Project name", |p, _| p.name.clone(), |p, _, v| {
        if !v.trim().is_empty() {
            p.name = v.trim().to_owned();
        }
    })
    .on_reset(
        move |cx| {
            selected(&dirty_app, cx).and_then(|id| current(&dirty_app, id, cx)).is_some_and(|(p, _)| folder_name(&p) != Some(p.name.as_str()))
        },
        move |_, cx| {
            if let Some(id) = selected(&reset_app, cx) {
                edit(&reset_app, id, cx, |p, _| {
                    if let Some(name) = folder_name(p) {
                        p.name = name.to_owned();
                    }
                });
            }
        },
    )
}

/// The name a project gets when it is added: its folder's.
fn folder_name(project: &Project) -> Option<&str> {
    std::path::Path::new(&project.path).file_name().and_then(|n| n.to_str())
}

/// The project's access level for new threads, or Settings › General's.
/// Applied at once: it lives beside the project's record on the host.
fn access_field(app: Entity<AppState>, global: Access) -> SettingField<SharedString> {
    let mut items = vec![(SharedString::from("follow"), SharedString::from(format!("As in Settings › General ({})", global.label())))];
    items.extend(Access::ALL.into_iter().filter(|a| *a != Access::Full).map(|a| (SharedString::from(access_key(a)), SharedString::from(a.label()))));
    let read = app.clone();
    SettingField::dropdown(
        items,
        move |cx| {
            let level = selected(&read, cx).and_then(|id| read.read(cx).state().project_access.get(&id).copied());
            SharedString::from(level.map_or("follow", access_key))
        },
        move |picked: SharedString, cx| {
            let Some(project) = selected(&app, cx) else { return };
            let access = Access::ALL.into_iter().find(|a| access_key(*a) == picked.as_ref());
            app.read(cx).send(Command::Workspace(WorkspaceCommand::SetAccess { project, access }));
        },
    )
    .default_value("follow")
}

fn access_key(access: Access) -> &'static str {
    access.id()
}

fn ports_field(app: Entity<AppState>) -> SettingField<f64> {
    let read = app.clone();
    SettingField::number_input(
        NumberFieldOptions { min: 0., max: 100., step: 1. },
        move |cx| {
            let ports = selected(&read, cx).and_then(|id| current(&read, id, cx)).map_or(0, |(_, c)| c.ports);
            f64::from(if ports == 0 { 10 } else { ports })
        },
        move |v, cx| {
            if let Some(id) = selected(&app, cx) {
                edit(&app, id, cx, |_, c| c.ports = (v.round().clamp(1., 100.)) as u16);
            }
        },
    )
    .default_value(10.)
}

/// An installed agent for the model menu: its runtime, instance (empty for
/// a built-in one), name, and its models' slugs and labels.
type AgentModels = (ProviderKind, String, String, Vec<(String, String)>);

fn agent_field(app: Entity<AppState>) -> SettingField<SharedString> {
    let (dirty_app, reset_app) = (app.clone(), app.clone());
    SettingField::render(move |options: &RenderOptions, _, cx| {
        let Some(id) = selected(&app, cx) else { return div().into_any_element() };
        let own = current(&app, id, cx).and_then(|(_, c)| c.default_config);
        let state = app.read(cx).state();
        let label = match &own {
            Some(config) => format!("{} · {}", provider_name(config, &state.providers), crate::ui::model_label(config, &state.providers)),
            None => format!("Last used · {}", crate::ui::model_label(&state.defaults, &state.providers)),
        };
        // Installed agents and their models, as the composer's picker lists them.
        let agents: Vec<AgentModels> = state
            .providers
            .iter()
            .filter(|p| p.installed && !p.models.is_empty())
            .map(|p| {
                let instance = if p.instance_id() == p.kind.id() { String::new() } else { p.instance.clone() };
                let models = p.models.iter().map(|m| (m.slug.clone(), crate::ui::model_label(&ThreadConfig { provider: p.kind, instance: instance.clone(), model: m.slug.clone(), ..Default::default() }, &state.providers))).collect();
                (p.kind, instance, p.display_name().to_owned(), models)
            })
            .collect();
        let last_used = state.defaults.clone();
        let app = app.clone();
        Button::new("project-agent")
            .outline()
            .small()
            .label(label)
            .dropdown_caret(true)
            .disabled(options.is_disabled())
            .dropdown_menu(move |menu, window, cx| {
                let follow = app.clone();
                let mut menu = menu.item(PopupMenuItem::new("Last used").checked(own.is_none()).on_click(move |_, _, cx| {
                    edit(&follow, id, cx, |_, c| c.default_config = None);
                }));
                menu = menu.separator();
                for (kind, instance, name, models) in &agents {
                    let (kind, instance, models, own, app) = (*kind, instance.clone(), models.clone(), own.clone(), app.clone());
                    menu = menu.submenu(name.clone(), window, cx, move |mut sub, _, _| {
                        for (slug, label) in &models {
                            let picked = ThreadConfig { provider: kind, instance: instance.clone(), model: slug.clone(), ..Default::default() };
                            let checked = own.as_ref().is_some_and(|o| o.same_instance(&picked) && o.model == *slug);
                            let (app, own) = (app.clone(), own.clone());
                            sub = sub.item(PopupMenuItem::new(label.clone()).checked(checked).on_click(move |_, _, cx| {
                                // The same model keeps its options (effort) and mode.
                                let config = match own.clone() {
                                    Some(o) if o.same_instance(&picked) && o.model == picked.model => o,
                                    Some(o) => ThreadConfig { mode: o.mode, ..picked.clone() },
                                    None => picked.clone(),
                                };
                                edit(&app, id, cx, |_, c| c.default_config = Some(config));
                            }));
                        }
                        sub
                    });
                }
                let snapshot = (app.clone(), last_used.clone());
                menu.separator().item(PopupMenuItem::new("Use the last used model and options").on_click(move |_, _, cx| {
                    // Access is the project's own setting, not part of the agent.
                    let config = ThreadConfig { access: Access::default(), ..snapshot.1.clone() };
                    edit(&snapshot.0, id, cx, |_, c| c.default_config = Some(config));
                }))
            })
            .into_any_element()
    })
    .on_reset(
        move |cx| selected(&dirty_app, cx).and_then(|id| current(&dirty_app, id, cx)).is_some_and(|(_, c)| c.default_config.is_some()),
        move |_, cx| {
            if let Some(id) = selected(&reset_app, cx) {
                edit(&reset_app, id, cx, |_, c| c.default_config = None);
            }
        },
    )
}

/// The agent a config runs on, by its display name.
fn provider_name(config: &ThreadConfig, providers: &[ProviderInfo]) -> String {
    providers.iter().find(|p| p.serves(config)).map_or_else(|| config.provider.label().to_owned(), |p| p.display_name().to_owned())
}

fn import_field(app: Entity<AppState>) -> SettingField<SharedString> {
    SettingField::render(move |options: &RenderOptions, _, cx| {
        let app = app.clone();
        let sources = selected(&app, cx).and_then(|id| current(&app, id, cx)).map(|(_, c)| c.imported_from).unwrap_or_default();
        h_flex()
            .gap_2()
            .when(!sources.is_empty(), |el| {
                el.child(div().text_xs().text_color(cx.theme().muted_foreground).child(format!("Last from {}", sources.join(", "))))
            })
            .child(
                Button::new("project-import")
                    .outline()
                    .small()
                    .icon(IconName::ArrowDown)
                    .label("Import…")
                    .disabled(options.is_disabled())
                    .on_click(move |_, window, cx| import(&app, window, cx)),
            )
            .into_any_element()
    })
}

fn remove_field(app: Entity<AppState>) -> SettingField<SharedString> {
    SettingField::render(move |options: &RenderOptions, _, _| {
        let app = app.clone();
        Button::new("project-remove")
            .danger()
            .small()
            .label("Remove project…")
            .disabled(options.is_disabled())
            .on_click(move |_, window, cx| confirm_remove(&app, window, cx))
            .into_any_element()
    })
}

/// Reads the repository's configuration and shows what would change.
fn import(app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    let Some(id) = selected(app, cx) else { return };
    let Some((project, config)) = current(app, id, cx) else { return };
    let task = app.update(cx, |app, cx| app.call(Command::Workspace(WorkspaceCommand::Import { project: id }), cx));
    let app = app.clone();
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let (imported, imported_config, sources) = match result {
                    Ok(Reply::Workspace(WorkspaceReply::Imported { project, config, sources })) => (*project, *config, sources),
                    Ok(_) => return,
                    Err(message) => {
                        window.push_notification(crate::notify::error(message), cx);
                        return;
                    }
                };
                let changes = describe_import(&project, &config, &imported, &imported_config);
                if sources.is_empty() || changes.is_empty() {
                    let text = if sources.is_empty() {
                        "No orbit.toml, conductor.json, Codex environment, dev container or package.json was found."
                    } else {
                        "The project already matches what its files configure."
                    };
                    window.push_notification(gpui_kit::component::notification::Notification::info(text), cx);
                    return;
                }
                window.open_dialog(cx, move |dialog, _, cx| {
                    let theme = cx.theme().clone();
                    let (app, imported, imported_config) = (app.clone(), imported.clone(), imported_config.clone());
                    dialog
                        .title("Import project configuration?")
                        .w(px(520.))
                        .child(
                            v_flex()
                                .gap_2()
                                .text_sm()
                                .child(div().text_color(theme.muted_foreground).child(format!("From {}:", sources.join(", "))))
                                .children(changes.iter().map(|c| {
                                    h_flex()
                                        .gap_2()
                                        .items_start()
                                        .child(Icon::new(IconName::Check).xsmall().mt_0p5().text_color(theme.muted_foreground))
                                        .child(div().flex_1().child(c.clone()))
                                })),
                        )
                        .footer(
                            h_flex()
                                .gap_2()
                                .justify_end()
                                .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                                .child(DialogAction::new().child(Button::new("apply").primary().label("Import"))),
                        )
                        .on_ok(move |_, _, cx| {
                            let (imported, imported_config) = (imported.clone(), imported_config.clone());
                            edit(&app, id, cx, move |p, c| {
                                *p = imported;
                                *c = imported_config;
                            });
                            true
                        })
                });
            });
        })
        .detach();
}

/// What importing would change, one line each.
fn describe_import(project: &Project, config: &ProjectConfig, new: &Project, new_config: &ProjectConfig) -> Vec<String> {
    let mut out = Vec::new();
    if new.name != project.name {
        out.push(format!("Name: {}", new.name));
    }
    if new.base_branch != project.base_branch {
        out.push(format!("Base branch: {}", new.base_branch.as_deref().unwrap_or("none")));
    }
    if new.scripts.setup != project.scripts.setup {
        out.push(format!("Setup: {}", new.scripts.setup.as_deref().unwrap_or("none")));
    }
    if new.scripts.teardown != project.scripts.teardown {
        out.push(format!("Teardown: {}", new.scripts.teardown.as_deref().unwrap_or("none")));
    }
    for target in &new_config.targets {
        match config.targets.iter().find(|t| t.name == target.name) {
            None => out.push(format!("New target {}: {}", target.name, target.command)),
            Some(old) if old != target => out.push(format!("Target {}: {}", target.name, target.command)),
            _ => {}
        }
    }
    if new_config.icon != config.icon {
        out.push(format!("Icon: {}", new_config.icon));
    }
    if new_config.include != config.include {
        out.push(format!("Shared files: {}", new_config.include.join(", ")));
    }
    if new_config.env != config.env {
        out.push(format!("Environment: {}", new_config.env.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if new_config.ports != config.ports {
        out.push(format!("Ports per worktree: {}", new_config.ports));
    }
    if new_config.worktree_by_default != config.worktree_by_default {
        out.push(format!("New threads on a worktree: {}", if new_config.worktree_by_default == Some(true) { "always" } else { "never" }));
    }
    if new_config.default_config != config.default_config {
        out.push("The agent for new threads".into());
    }
    out
}

fn confirm_remove(app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    let Some(id) = selected(app, cx) else { return };
    let state = app.read(cx).state();
    let Some(project) = state.projects.iter().find(|p| p.id == id).cloned() else { return };
    let threads = state.threads.values().filter(|t| t.project == Some(id)).count();
    let app = app.clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (remove_app, archive_app) = (app.clone(), app.clone());
        let threads_text = match threads {
            0 => "It has no threads.".to_owned(),
            1 => "Its thread, with its history, checkpoints and worktree, is deleted.".to_owned(),
            n => format!("Its {n} threads, with their history, checkpoints and worktrees, are deleted."),
        };
        alert
            .title(format!("Remove “{}”?", project.name))
            .description(format!("{threads_text} Files in {} are not touched. Archive it instead to keep its threads.", project.path))
            .confirm()
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("Archive instead")
            .on_cancel(move |_, _, cx| {
                edit(&archive_app, id, cx, |_, c| c.archived = true);
                true
            })
            .on_ok(move |_, window, cx| {
                remove_app.update(cx, |app, cx| app.run(Command::RemoveProject { id }, window, cx));
                true
            })
    });
}

// ── Run targets ──────────────────────────────────────────────────────────

fn targets_list(app: &Entity<AppState>, _: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let Some(id) = selected(app, cx) else { return div().into_any_element() };
    let config = current(app, id, cx).map(|(_, c)| c);
    let scripts = super::scripts::script_prefs(app, cx);
    // A project without targets of its own runs the environment's defaults.
    let defaults = scripts.uses_defaults(id, config.as_ref());
    let owner = (!defaults).then_some(id);
    let targets = scripts.targets(id, config.as_ref()).to_vec();
    let add_app = app.clone();
    let switch_app = app.clone();
    let intro = if defaults {
        "This project runs the default targets, shared by every project without its own list. Editing them here changes them for all of those projects."
    } else {
        "This project’s own targets."
    };
    v_flex()
        .w_full()
        .gap_1()
        .child(div().pb_1().text_xs().text_color(theme.muted_foreground).child(intro))
        .when(targets.is_empty(), |el| {
            el.child(
                div()
                    .py_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No targets yet. Add the commands you run while working: a dev server, the tests, the linter."),
            )
        })
        .children(targets.into_iter().enumerate().map(|(ix, target)| {
            let (edit_app, remove_app, edit_target, name) = (app.clone(), app.clone(), target.clone(), target.name.clone());
            let flags = scripts.flags_in(owner, &target.name);
            let chips: Vec<&'static str> = [
                (flags.run_on_settle, "Runs on settle"),
                (flags.stop_on_settle, "Stops on settle"),
                (flags.open_preview, "Opens the preview"),
            ]
            .into_iter()
            .filter_map(|(on, label)| on.then_some(label))
            .collect();
            h_flex()
                .id(SharedString::from(format!("target-{}", target.name)))
                .w_full()
                .min_h_10()
                .px_2()
                .gap_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(super::runs::kind_icon(target.kind).small().text_color(theme.muted_foreground))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .py_1p5()
                        .child(h_flex().gap_2().text_sm().child(target.name.clone()).when(
                            // "Test · Tests" says nothing twice.
                            !target.kind.label().to_lowercase().starts_with(&target.name.to_lowercase()),
                            |el| el.child(div().text_xs().text_color(theme.muted_foreground).child(target.kind.label())),
                        ).children(super::scripts::key_of(id, &target.name, cx).map(Kbd::new)))
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(target.command.clone()),
                        )
                        .when(!target.url.is_empty(), |el| {
                            el.child(div().truncate().text_xs().text_color(theme.muted_foreground).child(target.url.clone()))
                        })
                        .when(!chips.is_empty(), |el| el.child(div().text_xs().text_color(theme.muted_foreground).child(chips.join(" · ")))),
                )
                .child(
                    Button::new(("target-edit", ix))
                        .ghost()
                        .xsmall()
                        .label("Edit…")
                        .on_click(move |_, window, cx| super::scripts::open_editor_in(&edit_app, id, defaults, Some(edit_target.clone()), window, cx)),
                )
                .child(
                    Button::new(("target-remove", ix))
                        .ghost()
                        .xsmall()
                        .icon(Lucide::Trash)
                        .named_tooltip(format!("Remove {name}"))
                        .on_click(move |_, _, cx| {
                            if defaults {
                                super::scripts::delete_default(&remove_app, &name, cx)
                            } else {
                                super::scripts::delete(&remove_app, id, &name, cx)
                            }
                        }),
                )
        }))
        .child(
            h_flex()
                .pt_1()
                .gap_2()
                .child(
                    Button::new("target-add")
                        .outline()
                        .small()
                        .icon(IconName::Plus)
                        .label(if defaults { "Add default target…" } else { "Add target…" })
                        .on_click(move |_, window, cx| super::scripts::open_editor_in(&add_app, id, defaults, None, window, cx)),
                )
                .child(if defaults {
                    Button::new("targets-customize")
                        .ghost()
                        .small()
                        .label("Use a list of its own")
                        .tooltip("Starts this project’s own list from the defaults; the defaults stay as they are")
                        .on_click(move |_, _, cx| super::scripts::customize(&switch_app, id, cx))
                } else {
                    Button::new("targets-reset")
                        .ghost()
                        .small()
                        .label("Reset to the defaults")
                        .tooltip("Removes this project’s own targets; it runs the default ones again")
                        .on_click(move |_, _, cx| super::scripts::reset_to_defaults(&switch_app, id, cx))
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::describe_import;
    use orbit_proto::*;

    #[test]
    fn imports_are_described_line_by_line() {
        let project = Project {
            id: ProjectId(1),
            name: "app".into(),
            path: String::new(),
            order: 0,
            scripts: ProjectScripts::default(),
            base_branch: Some("main".into()),
        };
        let mut new = project.clone();
        new.scripts.setup = Some("pnpm i".into());
        let config = ProjectConfig::default();
        let new_config = ProjectConfig {
            targets: vec![ProjectTarget { name: "Dev".into(), command: "pnpm dev".into(), ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(describe_import(&project, &config, &new, &new_config), vec!["Setup: pnpm i", "New target Dev: pnpm dev"]);
        assert!(describe_import(&project, &config, &project, &config).is_empty());
    }
}
