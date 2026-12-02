//! Settings › Threads: settling and auto-settle, archiving, the snooze
//! menu's choices, how the sidebar orders and draws threads, hidden tags,
//! title and branch naming, settle scripts per project, and the archived
//! threads.
//!
//! These preferences live on the host beside its threads
//! (`orbit_proto::threads`), not in [`Settings`]: every client of the host
//! sees the same, and they change through `Command::Threads`.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::kit::{NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage};
use super::nav;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::row_layout::{RowItem, RowLayout, RowLine, RowToken};
use crate::thread_menu;

/// The host's thread preferences as last received.
pub(super) fn prefs(app: &Entity<AppState>, cx: &App) -> ThreadPrefs {
    app.read(cx).state().threads_state.prefs.clone()
}

/// Changes the host's thread preferences.
pub(super) fn set(app: &Entity<AppState>, cx: &mut App, edit: impl FnOnce(&mut ThreadPrefs)) {
    let mut next = prefs(app, cx);
    edit(&mut next);
    if next != prefs(app, cx) {
        let command = Command::Threads(ThreadsCommand::SetPrefs(Box::new(next)));
        app.update(cx, |app, cx| app.call(command, cx)).detach();
    }
}

pub(super) fn switch(
    app: &Entity<AppState>,
    value: impl Fn(&ThreadPrefs) -> bool + 'static,
    write: impl Fn(&mut ThreadPrefs, bool) + 'static,
    default: bool,
) -> SettingField<bool> {
    let (read, app) = (app.clone(), app.clone());
    SettingField::switch(move |cx| value(&prefs(&read, cx)), move |v, cx| set(&app, cx, |p| write(p, v))).default_value(default)
}

/// A menu over a small set of values.
pub(super) fn choice<T: Copy + PartialEq + 'static>(
    app: &Entity<AppState>,
    options: Vec<(T, &'static str)>,
    value: impl Fn(&ThreadPrefs) -> T + 'static,
    write: impl Fn(&mut ThreadPrefs, T) + 'static,
    default: T,
) -> SettingField<SharedString> {
    let values: Rc<Vec<T>> = Rc::new(options.iter().map(|(v, _)| *v).collect());
    let items = options.iter().enumerate().map(|(ix, (_, label))| (SharedString::from(ix.to_string()), SharedString::from(*label))).collect();
    let position = |values: &[T], v: T| values.iter().position(|x| *x == v).unwrap_or(0).to_string();
    let default_ix = position(&values, default);
    let (read, app, picks) = (app.clone(), app.clone(), values.clone());
    SettingField::dropdown(
        items,
        move |cx| SharedString::from(position(&values, value(&prefs(&read, cx)))),
        move |picked: SharedString, cx| {
            if let Some(&v) = picked.parse::<usize>().ok().and_then(|ix| picks.get(ix)) {
                set(&app, cx, |p| write(p, v));
            }
        },
    )
    .default_value(default_ix)
}

fn text(
    app: &Entity<AppState>,
    placeholder: &'static str,
    value: impl Fn(&ThreadPrefs) -> String + 'static,
    write: impl Fn(&mut ThreadPrefs, String) + 'static,
) -> SettingField<SharedString> {
    let (read, app) = (app.clone(), app.clone());
    SettingField::text(placeholder, false, move |cx| value(&prefs(&read, cx)).into(), move |v: SharedString, cx| {
        set(&app, cx, |p| write(p, v.to_string()))
    })
}

pub(super) fn page(app: &Entity<AppState>, cx: &App) -> SettingPage {
    let defaults = ThreadPrefs::default();
    let state = app.read(cx).state();
    let mut projects: Vec<(ProjectId, String)> = state.active_projects().map(|p| (p.id, p.name.clone())).collect();
    projects.sort_by_key(|(_, name)| name.to_lowercase());
    SettingPage::new(nav::THREADS).groups([
        SettingGroup::new().title("Settling").items([
            SettingItem::new(
                "Settle inactive threads after",
                {
                    let (read, write) = (app.clone(), app.clone());
                    SettingField::number_input(
                        NumberFieldOptions { min: 0., max: f64::from(AUTO_SETTLE_MAX_DAYS), step: 1. },
                        move |cx| f64::from(prefs(&read, cx).auto_settle_days),
                        move |v, cx| set(&write, cx, |p| p.auto_settle_days = v.clamp(0., f64::from(AUTO_SETTLE_MAX_DAYS)).round() as u16),
                    )
                    .default_value(f64::from(defaults.auto_settle_days))
                },
            )
            .description(
                "Days without activity before a thread settles by itself, 1 to 90. 0 never does. A thread that works, waits for you, is pinned or snoozed, has a watched pull request or a busy terminal stays. A thread’s menu can exempt it.",
            )
            .keywords(["auto settle", "inactive", "stale", "days", "cleanup"]),
            SettingItem::new("Settle when its pull request merges", switch(app, |p| p.settle_on_merge, |p, v| p.settle_on_merge = v, defaults.settle_on_merge))
                .description("A thread settles once the pull request Orbit watches for it is merged.")
                .keywords(["auto settle", "merge", "pull request", "pr"]),
            SettingItem::new("Settle when its pull request closes", switch(app, |p| p.settle_on_close, |p, v| p.settle_on_close = v, defaults.settle_on_close))
                .description("Also when the watched pull request is closed without merging.")
                .keywords(["auto settle", "close", "pull request", "pr"]),
            SettingItem::new(
                "Keep threads with a pull request",
                switch(app, |p| p.keep_with_pull_request, |p, v| p.keep_with_pull_request = v, defaults.keep_with_pull_request),
            )
            .description("Inactivity never settles a thread with a linked pull request. Its merge or close still does, as set above.")
            .keywords(["auto settle", "pull request", "pr", "keep", "inactive"]),
            SettingItem::new(
                "Settle inactive threads now",
                SettingField::render({
                    let app = app.clone();
                    move |_, _, _| {
                        let app = app.clone();
                        Button::new("settle-inactive").outline().small().icon(Lucide::ListChecks).label("Settle now").on_click(move |_, window, cx| {
                            app.update(cx, |app, cx| app.run(Command::Threads(ThreadsCommand::SettleInactive), window, cx))
                        })
                    }
                }),
            )
            .description("Settles every thread that could settle by itself, whatever its days. They stay in Settled, searchable.")
            .keywords(["auto settle", "cleanup", "bulk"]),
            SettingItem::new("Ask before archiving", switch(app, |p| p.confirm_archive, |p, v| p.confirm_archive = v, defaults.confirm_archive))
                .description("Off, archiving happens at once with an undo notice.")
                .keywords(["archive", "confirm", "dialog"]),
        ]),
        SettingGroup::new()
            .title("Snooze")
            .description("The snooze menu’s choices, in order. A time today that has passed isn’t offered.")
            .item(snooze_presets(app.clone()).keywords(["snooze", "presets", "later", "remind"])),
        SettingGroup::new().title("Sidebar").items([
            SettingItem::new(
                "Thread order",
                choice(
                    app,
                    vec![(ThreadSort::Created, "Newest first"), (ThreadSort::Updated, "Recently active first"), (ThreadSort::Manual, "As arranged")],
                    |p| p.thread_sort,
                    |p, v| p.thread_sort = v,
                    defaults.thread_sort,
                ),
            )
            .description(
                "With the Working section on, Recent lists threads by when they came back instead. As arranged keeps the order threads are dragged into (new ones on top); dragging a thread within Recent picks it. Pinned threads always keep the order you give them.",
            )
            .keywords(["sort", "order", "recent", "created"]),
            SettingItem::new(
                "Project order",
                choice(
                    app,
                    vec![(ProjectSort::Added, "As added"), (ProjectSort::Updated, "Recently active first"), (ProjectSort::Name, "By name")],
                    |p| p.project_sort,
                    |p, v| p.project_sort = v,
                    defaults.project_sort,
                ),
            )
            .description("When the sidebar is grouped by project. Pinned projects stay first.")
            .keywords(["sort", "order", "projects", "alphabetical"]),
            SettingItem::new(
                "Working section",
                SettingField::switch(|cx| crate::prefs::get(cx).working_section, |v, cx| crate::prefs::update(cx, |p| p.working_section = v)).default_value(true),
            )
            .description(
                "Threads at work gather in Working and come back to the top of Recent when they finish, fail or need you; Recent lists the latest to come back first, so arranging it by hand pauses. Off, working threads stay in Recent, in the order set above. This computer only.",
            )
            .keywords(["working", "shelf", "running", "sort", "return", "beta"]),
            row_layout_editor(),
            SettingItem::new("Two-line titles", switch(app, |p| p.multiline_rows, |p, v| p.multiline_rows = v, defaults.multiline_rows))
                .description("Long titles wrap to a second line instead of being cut.")
                .keywords(["multiline", "wrap", "rows", "density"]),
            SettingItem::new(
                "Hide threads tagged",
                text(app, "later, someday", |p| p.hidden_tags.join(", "), |p, v| p.hidden_tags = v.split(',').map(str::to_owned).collect()),
            )
            .description("Threads with any of these tags leave the sidebar and don’t notify. Tag a thread from its menu.")
            .keywords(["tags", "hide", "mute", "filter", "labels"]),
        ]),
        SettingGroup::new().title("Names").items([
            SettingItem::new(
                "Title instructions",
                text(app, "Start with the ticket key", |p| p.title_instructions.clone(), |p, v| p.title_instructions = v),
            )
            .description("Added to the instructions thread titles are written with. A project below can have its own.")
            .keywords(["title", "generate", "prompt", "naming"]),
            SettingItem::new(
                "Branch names",
                choice(
                    app,
                    vec![(BranchNaming::Prefix, "Prefix and a short id"), (BranchNaming::Model, "Named by the agent")],
                    |p| p.branch_naming,
                    |p, v| p.branch_naming = v,
                    defaults.branch_naming,
                ),
            )
            .description("Named by the agent, a new worktree’s branch is renamed after the thread’s title is written, while it isn’t pushed yet.")
            .keywords(["branch", "worktree", "naming", "git"]),
            SettingItem::new("Branch prefix", text(app, "orbit/", |p| p.branch_prefix.clone(), |p, v| p.branch_prefix = v))
                .description("What new worktree branches start with. Empty: no prefix.")
                .keywords(["branch", "prefix", "worktree", "git"]),
            SettingItem::new(
                "Branch instructions",
                text(app, "Use kebab-case, include the issue key", |p| p.branch_instructions.clone(), |p, v| p.branch_instructions = v),
            )
            .description("When branches are named by the agent: how to name them.")
            .keywords(["branch", "naming", "prompt", "worktree"]),
        ]),
        per_project(app, &projects),
        SettingGroup::new()
            .title("Archived threads")
            .item(archived(app.clone()).keywords(["archive", "unarchive", "restore", "delete", "archived"])),
    ])
}

/// Each project's own title instructions and settle script.
fn per_project(app: &Entity<AppState>, projects: &[(ProjectId, String)]) -> SettingGroup {
    let mut group = SettingGroup::new()
        .title("Per project")
        .description("A project’s title instructions replace the ones above. Its settle script runs in a thread’s folder, in a terminal, when the thread settles.");
    for (project, name) in projects {
        let project = *project;
        group = group.items([
            SettingItem::new(
                format!("{name}: title instructions"),
                text(
                    app,
                    "As above",
                    move |p| p.project_title_instructions.iter().find(|(id, _)| *id == project).map(|(_, t)| t.clone()).unwrap_or_default(),
                    move |p, v| {
                        p.project_title_instructions.retain(|(id, _)| *id != project);
                        p.project_title_instructions.push((project, v));
                    },
                ),
            )
            .keywords(["title", "project", "instructions"]),
            SettingItem::new(
                format!("{name}: settle script"),
                text(
                    app,
                    "docker compose down",
                    move |p| p.settle_script(Some(project)).unwrap_or_default().to_owned(),
                    move |p, v| {
                        p.settle_scripts.retain(|(id, _)| *id != project);
                        p.settle_scripts.push((project, v));
                    },
                ),
            )
            .keywords(["settle", "script", "cleanup", "project", "teardown"]),
        ]);
    }
    group
}

/// The snooze presets: each with a remove button, a field to add one, and
/// a reset to Orbit's.
fn snooze_presets(app: Entity<AppState>) -> SettingItem {
    SettingItem::render(move |_, window, cx| {
        let theme = cx.theme().clone();
        let presets = prefs(&app, cx).snooze_presets;
        let input = window.use_keyed_state("snooze-preset-input", cx, |window, cx| {
            cx.new(|cx| InputState::new(window, cx).placeholder("2h, 18:00, tomorrow 9:00, fri 16:00"))
        });
        let input = input.read(cx).clone();
        let typed = input.read(cx).value().to_string();
        let parsed = thread_menu::parse_preset(&typed);
        let add = {
            let (app, input) = (app.clone(), input.clone());
            move |window: &mut Window, cx: &mut App| {
                let Some(preset) = thread_menu::parse_preset(&input.read(cx).value()) else { return };
                set(&app, cx, |p| {
                    p.snooze_presets.retain(|x| *x != preset);
                    p.snooze_presets.push(preset);
                });
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
        };
        let rows = presets.iter().enumerate().map(|(ix, preset)| {
            let app = app.clone();
            let preset = preset.clone();
            h_flex()
                .gap_2()
                .h_8()
                .text_sm()
                .child(div().flex_1().child(thread_menu::preset_label(&preset)))
                .child(
                    Button::new(("remove-preset", ix))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Remove")
                        .on_click(move |_, _, cx| set(&app, cx, |p| p.snooze_presets.retain(|x| *x != preset))),
                )
        });
        let at_default = presets == SnoozePreset::defaults();
        let reset_app = app.clone();
        v_flex()
            .w_full()
            .gap_1()
            .children(rows)
            .when(presets.is_empty(), |el| {
                el.child(div().text_sm().text_color(theme.muted_foreground).child("No presets: the menu offers Custom only."))
            })
            .child(
                h_flex()
                    .gap_2()
                    .pt_1()
                    .child(div().flex_1().child(Input::new(&input).small()))
                    .child(Button::new("add-preset").small().outline().label("Add").disabled(parsed.is_none()).on_click(move |_, window, cx| add(window, cx)))
                    .child(
                        Button::new("reset-presets")
                            .small()
                            .ghost()
                            .label("Reset")
                            .disabled(at_default)
                            .on_click(move |_, _, cx| set(&reset_app, cx, |p| p.snooze_presets = SnoozePreset::defaults())),
                    ),
            )
            .when(!typed.trim().is_empty() && parsed.is_none(), |el| {
                el.child(div().text_xs().text_color(theme.muted_foreground).child("Write a length (2h), a time (18:00), tomorrow 9:00 or a weekday and time."))
            })
            .when_some(parsed, |el, preset| {
                el.child(div().text_xs().text_color(theme.muted_foreground).child(format!("Adds “{}”", thread_menu::preset_label(&preset))))
            })
    })
}

/// The archived threads, newest first, each with Unarchive and Delete.
fn archived(app: Entity<AppState>) -> SettingItem {
    SettingItem::render(move |_, _, cx| {
        let theme = cx.theme().clone();
        let state = app.read(cx).state();
        let mut threads: Vec<Thread> = state.threads.values().filter(|t| t.archived && !t.side).cloned().collect();
        threads.sort_by_key(|t| (std::cmp::Reverse(t.updated_ms), t.id));
        let project_name = |t: &Thread| {
            t.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.name.clone()).unwrap_or_else(|| "No project".into())
        };
        let now = now_ms();
        let rows: Vec<AnyElement> = threads
            .iter()
            .map(|thread| {
                let id = thread.id;
                let (unarchive, delete, record) = (app.clone(), app.clone(), thread.clone());
                h_flex()
                    .gap_2()
                    .h_9()
                    .text_sm()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(crate::thread::display_title(thread).to_owned()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(format!("{} · {}", project_name(thread), crate::format::relative_time(thread.updated_ms, now))),
                            ),
                    )
                    .child(Button::new(("unarchive", id.0)).ghost().xsmall().label("Unarchive").on_click(move |_, window, cx| {
                        let patch = ThreadPatch { archived: Some(false), ..Default::default() };
                        unarchive.update(cx, |app, cx| app.run(Command::UpdateThread { id, patch }, window, cx));
                    }))
                    .child(
                        Button::new(("delete-archived", id.0))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Trash)
                            .tooltip("Delete")
                            .on_click(move |_, window, cx| thread_menu::confirm_delete(delete.clone(), &record, window, cx)),
                    )
                    .into_any_element()
            })
            .collect();
        v_flex().w_full().gap_0p5().children(rows).when(threads.is_empty(), |el| {
            el.child(div().text_sm().text_color(theme.muted_foreground).child("No archived threads."))
        })
    })
}

// ── Thread card layout ───────────────────────────────────────────────────

/// A card item being dragged to another line or place.
#[derive(Clone)]
struct DraggedRowToken {
    from: (RowLine, usize),
    label: SharedString,
}

impl Render for DraggedRowToken {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .h_6()
            .px_2()
            .gap_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.drag_border)
            .bg(theme.popover)
            .shadow_md()
            .text_xs()
            .child(Icon::new(Lucide::GripVertical).xsmall().text_color(theme.muted_foreground))
            .child(self.label.clone())
    }
}

/// Changes this computer's card layout.
fn edit_layout(cx: &mut App, edit: impl FnOnce(&mut RowLayout)) {
    let mut layout = RowLayout::resolve(&crate::prefs::get(cx).row_layout);
    edit(&mut layout);
    let stored = layout.stored();
    crate::prefs::update(cx, move |p| p.row_layout = stored);
}

/// Settings › Threads › Thread card: what each sidebar card shows on which
/// line. Items are dragged between lines (or moved from their menu); those
/// with two looks switch on a click.
fn row_layout_editor() -> SettingItem {
    SettingItem::render(move |_, _, cx| {
        let theme = cx.theme().clone();
        let layout = RowLayout::resolve(&crate::prefs::get(cx).row_layout);
        let at_default = layout == RowLayout::default();
        let line = |line: RowLine| {
            let tokens = layout.line(line).to_vec();
            let count = tokens.len();
            let chip_theme = theme.clone();
            let chips = tokens.into_iter().enumerate().map(move |(ix, token)| {
                let theme = chip_theme.clone();
                let label: SharedString = token.label().into();
                let forms = token.item.forms();
                let id = SharedString::from(format!("row-token-{}-{ix}", line.label()));
                h_flex()
                    .id(id)
                    .h_6()
                    .px_2()
                    .gap_1()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(if line == RowLine::Hidden { theme.muted } else { theme.background })
                    .text_xs()
                    .when(line == RowLine::Hidden, |el| el.text_color(theme.muted_foreground))
                    .cursor_grab()
                    .child(Icon::new(Lucide::GripVertical).xsmall().text_color(theme.muted_foreground))
                    .child(label.clone())
                    .when(forms.len() > 1, |el| {
                        el.hover(|s| s.border_color(theme.ring)).on_click(move |_, _, cx| edit_layout(cx, |l| l.cycle_form((line, ix))))
                    })
                    .tooltip({
                        let hint: SharedString = if forms.len() > 1 {
                            format!("Click for {}; drag to another line", next_form(token).to_lowercase()).into()
                        } else {
                            "Drag to another line or place".into()
                        };
                        move |window, cx| gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
                    })
                    .on_drag(DraggedRowToken { from: (line, ix), label }, |drag: &DraggedRowToken, _, _, cx| cx.new(|_| drag.clone()))
                    .drag_over::<DraggedRowToken>(|style, _, _, cx| style.border_color(cx.theme().primary))
                    .on_drop(move |drag: &DraggedRowToken, _, cx| {
                        let from = drag.from;
                        edit_layout(cx, |l| l.move_token(from, (line, ix)))
                    })
                    // The same moves from the keyboard and for screen readers.
                    .context_menu(move |mut menu, _, _| {
                        for to in RowLine::ALL.into_iter().filter(|to| *to != line) {
                            if token.item == RowItem::Title && to == RowLine::Hidden {
                                continue;
                            }
                            let label = if to == RowLine::Hidden { "Hide".to_owned() } else { format!("Move to the {}", to.label().to_lowercase()) };
                            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                edit_layout(cx, |l| {
                                    let end = l.line(to).len();
                                    l.move_token((line, ix), (to, end))
                                })
                            }));
                        }
                        if ix > 0 {
                            menu = menu.item(PopupMenuItem::new("Move left").on_click(move |_, _, cx| edit_layout(cx, |l| l.move_token((line, ix), (line, ix - 1)))));
                        }
                        if ix + 1 < count {
                            menu = menu.item(PopupMenuItem::new("Move right").on_click(move |_, _, cx| edit_layout(cx, |l| l.move_token((line, ix), (line, ix + 2)))));
                        }
                        for form in forms.iter().copied().filter(|f| Some(*f) != token.form) {
                            menu = menu.item(PopupMenuItem::new(form.label()).on_click(move |_, _, cx| edit_layout(cx, |l| l.cycle_form((line, ix)))));
                        }
                        menu
                    })
            });
            let empty = layout.line(line).is_empty();
            v_flex()
                .gap_1()
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(line.label()))
                .child(
                    h_flex()
                        .id(SharedString::from(format!("row-line-{}", line.label())))
                        .min_h_9()
                        .p_1p5()
                        .gap_1()
                        .flex_wrap()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .when(line == RowLine::Hidden, |el| el.border_dashed())
                        .drag_over::<DraggedRowToken>(|style, _, _, cx| style.bg(cx.theme().drop_target).border_color(cx.theme().drag_border))
                        .on_drop(move |drag: &DraggedRowToken, _, cx| {
                            let from = drag.from;
                            edit_layout(cx, |l| {
                                let end = l.line(line).len();
                                l.move_token(from, (line, end))
                            })
                        })
                        .children(chips)
                        .when(empty, |el| {
                            el.child(div().px_1().text_xs().text_color(theme.muted_foreground).child(if line == RowLine::Hidden {
                                "Drag items here to hide them"
                            } else {
                                "Empty: the card leaves this line out"
                            }))
                        })
                        .when(line != RowLine::Hidden, |el| {
                            el.child(div().flex_1()).child(
                                Button::new(SharedString::from(format!("add-spacer-{}", line.label())))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("Spacer")
                                    .tooltip("A spacer pushes what follows it to the line’s end")
                                    .on_click(move |_, _, cx| edit_layout(cx, |l| l.add_spacer(line))),
                            )
                        }),
                )
        };
        v_flex()
            .w_full()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_0p5()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Thread card"))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                "What each card in the sidebar shows, line by line, on this computer. Drag items between lines or right-click one to move it; click Branch, Computer or the title to switch between their looks. The status always ends the title’s line.",
                            )),
                    )
                    .child(
                        Button::new("reset-row-layout")
                            .small()
                            .ghost()
                            .label("Reset")
                            .disabled(at_default)
                            .on_click(|_, _, cx| crate::prefs::update(cx, |p| p.row_layout = Default::default())),
                    ),
            )
            .children(RowLine::ALL.into_iter().map(line))
    })
    .titled("Thread card")
    .keywords(["row layout", "card", "sidebar", "customize", "branch", "worktree", "compact", "items", "lines"])
}

/// The look a click switches an item to.
fn next_form(token: RowToken) -> &'static str {
    let forms = token.item.forms();
    let ix = forms.iter().position(|f| Some(*f) == token.form).unwrap_or(0);
    forms.get((ix + 1) % forms.len().max(1)).map_or("", |f| f.label())
}
