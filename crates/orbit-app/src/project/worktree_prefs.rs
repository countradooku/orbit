//! Settings › Projects › Worktree overrides: one project's own branch
//! naming, start from the remote, automatic cleanup (Inherit, Off or its own
//! rules), submodules and sparse patterns, the repositories a new worktree
//! checks out in a folder holding several, and the approval of its checked-in
//! worktree commands.
//!
//! These live on the host beside its threads (`ThreadPrefs::worktrees`), not
//! in the project's logged configuration; they change through
//! `ThreadsCommand::SetProjectWorktrees` and `ApproveLayout`.

use std::collections::{HashMap, HashSet};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::settings::kit::{RenderOptions, SettingField, SettingGroup, SettingItem};

/// What each project's folder and checked-in file say, as last read.
#[derive(Default)]
struct Found {
    info: HashMap<ProjectId, ProjectWorktreeInfo>,
    asked: HashSet<ProjectId>,
}

impl Global for Found {}

/// The project's worktree facts, read from the host once per session (and
/// again after an approval).
fn found(app: &Entity<AppState>, project: ProjectId, cx: &mut App) -> Option<ProjectWorktreeInfo> {
    let model = cx.default_global::<Found>();
    if let Some(info) = model.info.get(&project) {
        return Some(info.clone());
    }
    if !model.asked.insert(project) {
        return None;
    }
    let task = app.update(cx, |app, cx| app.call(Command::Git(GitCommand::ProjectWorktree { project }), cx));
    cx.spawn(async move |cx| {
        if let Ok(Reply::Git(GitReply::ProjectWorktree(info))) = task.await {
            let _ = cx.update(|cx| {
                cx.default_global::<Found>().info.insert(project, *info);
                cx.refresh_windows();
            });
        }
    })
    .detach();
    None
}

fn forget(project: ProjectId, cx: &mut App) {
    let model = cx.default_global::<Found>();
    model.info.remove(&project);
    model.asked.remove(&project);
}

fn overrides(app: &Entity<AppState>, project: ProjectId, cx: &App) -> ProjectWorktrees {
    app.read(cx).state().threads_state.prefs.worktrees.project(Some(project))
}

fn set(app: &Entity<AppState>, project: ProjectId, cx: &mut App, edit: impl FnOnce(&mut ProjectWorktrees)) {
    let mut next = overrides(app, project, cx);
    let before = next.clone();
    edit(&mut next);
    if next != before {
        let command = Command::Threads(ThreadsCommand::SetProjectWorktrees { project, overrides: Box::new(next) });
        app.update(cx, |app, cx| app.call(command, cx)).detach();
    }
}

/// A menu bound to one override of the selected project.
fn choice(
    app: &Entity<AppState>,
    options: Vec<(&'static str, &'static str)>,
    value: impl Fn(&ProjectWorktrees) -> &'static str + 'static,
    write: impl Fn(&mut ProjectWorktrees, &str) + 'static,
) -> SettingField<SharedString> {
    let (read, app) = (app.clone(), app.clone());
    let items = options.into_iter().map(|(k, l)| (SharedString::from(k), SharedString::from(l))).collect();
    SettingField::dropdown(
        items,
        move |cx| SharedString::from(super::settings::selected_project(&read, cx).map_or("inherit", |id| value(&overrides(&read, id, cx)))),
        move |picked: SharedString, cx| {
            if let Some(id) = super::settings::selected_project(&app, cx) {
                set(&app, id, cx, |o| write(o, &picked));
            }
        },
    )
    .default_value("inherit")
}

/// The project's branch prefix; empty follows Settings › Threads.
fn prefix_field(app: &Entity<AppState>) -> SettingField<SharedString> {
    let (read, app) = (app.clone(), app.clone());
    SettingField::text(
        "As in Settings › Threads",
        false,
        move |cx| {
            super::settings::selected_project(&read, cx)
                .and_then(|id| overrides(&read, id, cx).branch_prefix)
                .unwrap_or_default()
                .into()
        },
        move |v: SharedString, cx| {
            if let Some(id) = super::settings::selected_project(&app, cx) {
                let v = v.trim().to_owned();
                set(&app, id, cx, |o| o.branch_prefix = (!v.is_empty()).then_some(v));
            }
        },
    )
}

struct Area {
    input: Entity<TextareaState>,
    _change: Subscription,
}

/// The sparse patterns, one per line.
fn sparse_field(app: &Entity<AppState>) -> SettingField<SharedString> {
    let app = app.clone();
    SettingField::render(move |options: &RenderOptions, window, cx| {
        let id = super::settings::selected_project(&app, cx).unwrap_or_default();
        let current = overrides(&app, id, cx).sparse.join("\n");
        let state = window.use_keyed_state(SharedString::from(format!("project-{}-sparse", id.0)), cx, {
            let (app, current) = (app.clone(), current.clone());
            move |window, cx| {
                let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 10).placeholder("/docs/\n/packages/web/").default_value(current));
                let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let lines: Vec<String> = input.read(cx).value().lines().map(str::to_owned).collect();
                        set(&app, id, cx, |o| o.sparse = lines);
                    }
                });
                Area { input, _change }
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

/// The project's own cleanup rules, when it has them.
fn custom_rules(app: &Entity<AppState>) -> SettingItem {
    let app = app.clone();
    SettingItem::render(move |_, _, cx| {
        let Some(id) = super::settings::selected_project(&app, cx) else { return div().into_any_element() };
        let CleanupOverride::Custom(rules) = overrides(&app, id, cx).cleanup else { return div().into_any_element() };
        let rule = |key: &'static str, label: &'static str, on: bool, write: fn(&mut WorktreeCleanup, bool)| {
            let app = app.clone();
            Checkbox::new(SharedString::from(format!("project-cleanup-{key}"))).label(label).checked(on).on_click(move |checked: &bool, _, cx| {
                let checked = *checked;
                set(&app, id, cx, |o| {
                    if let CleanupOverride::Custom(rules) = &mut o.cleanup {
                        write(rules, checked);
                    }
                });
            })
        };
        let days = window_days(&app, id, rules.inactive_days, cx);
        v_flex()
            .w_full()
            .gap_1p5()
            .child(rule("with-thread", "With its thread (archived or deleted)", rules.with_thread, |r, v| r.with_thread = v))
            .child(rule("settled", "When settled", rules.after_settle, |r, v| r.after_settle = v))
            .child(rule("unchanged", "Settled with no changes", rules.unchanged_settled, |r, v| r.unchanged_settled = v))
            .child(rule("merged", "After the branch is merged", rules.after_merge, |r, v| r.after_merge = v))
            .child(days)
            .into_any_element()
    })
}

/// "After N days without activity" for the project's own rules.
fn window_days(app: &Entity<AppState>, project: ProjectId, days: u16, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let step = |delta: i32| {
        let app = app.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            set(&app, project, cx, |o| {
                if let CleanupOverride::Custom(rules) = &mut o.cleanup {
                    rules.inactive_days = (i32::from(rules.inactive_days) + delta).clamp(0, 365) as u16;
                }
            })
        }
    };
    h_flex()
        .gap_2()
        .text_sm()
        .child(Button::new("project-cleanup-days-less").outline().xsmall().label("−").on_click(step(-1)))
        .child(div().min_w_8().text_center().child(days.to_string()))
        .child(Button::new("project-cleanup-days-more").outline().xsmall().label("+").on_click(step(1)))
        .child(div().text_color(theme.muted_foreground).child(if days == 0 { "days without activity: never" } else { "days without activity" }))
        .into_any_element()
}

/// The repositories a new worktree checks out, in a folder holding several.
fn repositories(app: &Entity<AppState>) -> SettingItem {
    let app = app.clone();
    SettingItem::render(move |_, _, cx| {
        let theme = cx.theme().clone();
        let Some(id) = super::settings::selected_project(&app, cx) else { return div().into_any_element() };
        let Some(info) = found(&app, id, cx) else {
            return div().text_sm().text_color(theme.muted_foreground).child("Looking for repositories…").into_any_element();
        };
        if info.repo || info.repos.is_empty() {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(if info.repo {
                    "The project folder is one repository: a new worktree checks it out whole."
                } else {
                    "No repositories in the project folder."
                })
                .into_any_element();
        }
        let remembered = overrides(&app, id, cx).repos;
        let (all, chosen) = chosen_now(&info, remembered.as_deref());
        v_flex()
            .w_full()
            .gap_1p5()
            .children(info.repos.iter().map(|repo| {
                let (app, path, all, chosen) = (app.clone(), repo.path.clone(), all.clone(), chosen.clone());
                let ignored = info.ignored.contains(&repo.path);
                let on = chosen.contains(&repo.path);
                let label = match (&repo.branch, ignored) {
                    (_, true) => format!("{}  ·  left out by the checked-in file", repo.path),
                    (Some(branch), _) => format!("{}  ·  {branch}", repo.path),
                    (None, _) => repo.path.clone(),
                };
                Checkbox::new(SharedString::from(format!("project-repo-{}", repo.path)))
                    .label(label)
                    .checked(on)
                    .disabled(ignored)
                    .on_click(move |checked: &bool, _, cx| {
                        let mut next: Vec<String> = all.iter().filter(|r| if **r == path { *checked } else { chosen.contains(r) }).cloned().collect();
                        next.sort();
                        set(&app, id, cx, |o| o.repos = Some(next));
                    })
            }))
            .when(remembered.is_some(), |el| {
                let app = app.clone();
                el.child(
                    h_flex().pt_1().child(
                        Button::new("project-repos-default")
                            .ghost()
                            .xsmall()
                            .label("Back to the default")
                            .tooltip("All repositories when there are eight or fewer, none when more")
                            .on_click(move |_, _, cx| set(&app, id, cx, |o| o.repos = None)),
                    ),
                )
            })
            .into_any_element()
    })
}

/// The repositories a new worktree of `project` checks out, by the rules
/// [`repositories`] shows: the remembered choice, else all of up to eight.
fn chosen_now(info: &ProjectWorktreeInfo, remembered: Option<&[String]>) -> (Vec<String>, Vec<String>) {
    let all: Vec<String> = info.repos.iter().map(|r| r.path.clone()).filter(|p| !info.ignored.contains(p)).collect();
    let chosen = match remembered {
        Some(list) => all.iter().filter(|r| list.contains(r)).cloned().collect(),
        None if all.len() <= 8 => all.clone(),
        None => Vec::new(),
    };
    (all, chosen)
}

/// Home's "Repositories" menu beside the workspace picker, for a new
/// worktree of a project folder holding several repositories: a checklist,
/// remembered for the project. `None` for a single repository.
pub fn repo_control(app: &Entity<AppState>, project: ProjectId, cx: &mut App) -> Option<AnyElement> {
    use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
    let info = found(app, project, cx)?;
    if info.repo || info.repos.is_empty() {
        return None;
    }
    let remembered = overrides(app, project, cx).repos;
    let (all, chosen) = chosen_now(&info, remembered.as_deref());
    let label = match chosen.len() {
        0 => "No repositories".to_owned(),
        n if n == all.len() => "All repositories".to_owned(),
        1 => chosen[0].clone(),
        n => format!("{n} repositories"),
    };
    let app = app.clone();
    Some(
        Button::new("worktree-repositories")
            .ghost()
            .xsmall()
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for path in &all {
                    let (app, path, all, chosen) = (app.clone(), path.clone(), all.clone(), chosen.clone());
                    let on = chosen.contains(&path);
                    menu = menu.item(PopupMenuItem::new(path.clone()).checked(on).on_click(move |_, _, cx| {
                        let next: Vec<String> = all.iter().filter(|r| if **r == path { !on } else { chosen.contains(r) }).cloned().collect();
                        set(&app, project, cx, |o| o.repos = Some(next));
                    }));
                }
                menu
            })
            .into_any_element(),
    )
}

/// The checked-in worktree commands, each with Approve or Revoke.
fn layout(app: &Entity<AppState>) -> SettingItem {
    let app = app.clone();
    SettingItem::render(move |_, _, cx| {
        let theme = cx.theme().clone();
        let Some(id) = super::settings::selected_project(&app, cx) else { return div().into_any_element() };
        let Some(info) = found(&app, id, cx) else { return div().into_any_element() };
        let commands: Vec<(LayoutKind, String)> =
            [(LayoutKind::Create, info.create.clone()), (LayoutKind::Remove, info.remove.clone())].into_iter().filter_map(|(k, c)| Some((k, c?))).collect();
        if commands.is_empty() {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("The repository has no worktree commands of its own ([worktree_layout] in orbit.toml, worktreeLayout in t3.json).")
                .into_any_element();
        }
        let prefs = app.read(cx).state().threads_state.prefs.worktrees.clone();
        v_flex()
            .w_full()
            .gap_2()
            .children(commands.into_iter().map(|(kind, command)| {
                let approved = prefs.approved(id, kind, &command);
                let app = app.clone();
                let text = command.clone();
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(kind.label()))
                            .child(div().text_xs().text_color(if approved { theme.success } else { theme.warning }).child(if approved {
                                "Approved"
                            } else {
                                "Not approved: worktrees can’t be made until it is"
                            }))
                            .child(div().flex_1())
                            .child(
                                Button::new(SharedString::from(format!("layout-{}", kind.label())))
                                    .xsmall()
                                    .map(|b| if approved { b.ghost().label("Revoke") } else { b.outline().label("Approve") })
                                    .on_click(move |_, window, cx| {
                                        let command = Command::Threads(ThreadsCommand::ApproveLayout { project: id, kind, command: text.clone(), approve: !approved });
                                        app.update(cx, |app, cx| app.run(command, window, cx));
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .p_2()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .child(command),
                    )
            }))
            .into_any_element()
    })
}

/// Opens a dialog that shows a project's checked-in create command and
/// approves it, after a worktree was refused for it.
pub fn approve_dialog(app: Entity<AppState>, project: ProjectId, window: &mut Window, cx: &mut App) {
    forget(project, cx);
    let task = app.update(cx, |app, cx| app.call(Command::Git(GitCommand::ProjectWorktree { project }), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Reply::Git(GitReply::ProjectWorktree(info))) = task.await else { return };
        let Some(command) = info.create.clone() else { return };
        let _ = handle.update(cx, |_, window, cx| {
            crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
                let theme = cx.theme().clone();
                let (app, text) = (app.clone(), command.clone());
                dialog
                    .title("Run this project’s worktree command?")
                    .w(px(520.))
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().text_sm().text_color(theme.muted_foreground).child(
                                "The repository makes its worktrees with this command instead of Orbit. It runs in the project folder for up to 10 minutes. Approve it only if you trust what it does; a change to it asks again.",
                            ))
                            .child(div().p_2().rounded(theme.radius).bg(theme.muted).font_family(theme.mono_font_family.clone()).text_xs().child(command.clone())),
                    )
                    .footer(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("layout-cancel").outline().label("Cancel")))
                            .child(gpui_kit::component::dialog::DialogAction::new().child(Button::new("layout-approve").primary().label("Approve"))),
                    )
                    .on_ok(move |_, window, cx| {
                        let command = Command::Threads(ThreadsCommand::ApproveLayout { project, kind: LayoutKind::Create, command: text.clone(), approve: true });
                        app.update(cx, |app, cx| app.run(command, window, cx));
                        true
                    })
            });
        });
    })
    .detach();
}

/// The group, on the project page.
pub fn group(app: &Entity<AppState>, none: bool, is_repo: bool) -> SettingGroup {
    SettingGroup::new()
        .title("Worktree overrides")
        .description("This project’s own choices. Inherit follows Settings › Threads, Settings › Source control and Settings › Maintenance.")
        .items([
            SettingItem::new(
                "Branch names",
                choice(
                    app,
                    vec![("inherit", "Inherit"), ("prefix", "Prefix and a short id"), ("model", "Named by the agent")],
                    |o| match o.branch_naming {
                        None => "inherit",
                        Some(BranchNaming::Prefix) => "prefix",
                        Some(BranchNaming::Model) => "model",
                    },
                    |o, v| {
                        o.branch_naming = match v {
                            "prefix" => Some(BranchNaming::Prefix),
                            "model" => Some(BranchNaming::Model),
                            _ => None,
                        }
                    },
                ),
            )
            .keywords(["branch", "naming", "worktree"])
            .disabled(none || !is_repo),
            SettingItem::new("Branch prefix", prefix_field(app))
                .description("What this project’s worktree branches start with.")
                .keywords(["branch", "prefix"])
                .disabled(none || !is_repo),
            SettingItem::new(
                "Start new worktrees from the remote",
                choice(
                    app,
                    vec![("inherit", "Inherit"), ("on", "Yes"), ("off", "No")],
                    |o| match o.start_from_origin {
                        None => "inherit",
                        Some(true) => "on",
                        Some(false) => "off",
                    },
                    |o, v| {
                        o.start_from_origin = match v {
                            "on" => Some(true),
                            "off" => Some(false),
                            _ => None,
                        }
                    },
                ),
            )
            .description("A new worktree branches from the remote’s copy of the base branch, fetched first.")
            .keywords(["origin", "remote", "fetch", "base"])
            .disabled(none),
            SettingItem::new(
                "Automatic cleanup",
                choice(
                    app,
                    vec![("inherit", "Inherit"), ("off", "Off"), ("custom", "Custom")],
                    |o| match o.cleanup {
                        CleanupOverride::Inherit => "inherit",
                        CleanupOverride::Off => "off",
                        CleanupOverride::Custom(_) => "custom",
                    },
                    |o, v| {
                        o.cleanup = match v {
                            "off" => CleanupOverride::Off,
                            "custom" => match &o.cleanup {
                                CleanupOverride::Custom(rules) => CleanupOverride::Custom(rules.clone()),
                                _ => CleanupOverride::Custom(WorktreeCleanup::default()),
                            },
                            _ => CleanupOverride::Inherit,
                        }
                    },
                ),
            )
            .description("Off keeps every worktree of this project until you remove it. Custom uses the rules below.")
            .keywords(["cleanup", "disk", "remove"])
            .disabled(none),
            custom_rules(app),
            SettingItem::new(
                "Submodules",
                choice(
                    app,
                    vec![("inherit", "Inherit (the checked-in file, else recursive)"), ("recursive", "Recursive"), ("top", "Top level only"), ("skip", "Skip")],
                    |o| match o.submodules {
                        None => "inherit",
                        Some(Submodules::Recursive) => "recursive",
                        Some(Submodules::TopLevel) => "top",
                        Some(Submodules::Skip) => "skip",
                    },
                    |o, v| {
                        o.submodules = match v {
                            "recursive" => Some(Submodules::Recursive),
                            "top" => Some(Submodules::TopLevel),
                            "skip" => Some(Submodules::Skip),
                            _ => None,
                        }
                    },
                ),
            )
            .description("How a new worktree checks out submodules. Skip for repositories with heavy nested ones.")
            .keywords(["submodule", "recursive"])
            .disabled(none || !is_repo),
            SettingItem::new("Sparse checkout", sparse_field(app))
                .layout(Axis::Vertical)
                .description("Git sparse-checkout patterns (non-cone), one per line: new worktrees hold only these paths. Empty follows the checked-in file, else everything.")
                .keywords(["sparse", "monorepo", "patterns"])
                .disabled(none || !is_repo),
            repositories(app).keywords(["multi-repo", "repositories", "monorepo", "folders"]),
            layout(app).keywords(["worktree layout", "approve", "create", "remove", "orbit.toml", "t3.json"]),
        ])
}
