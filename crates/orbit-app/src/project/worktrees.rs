//! Worktrees as the user lets them go:
//!
//! * **Deleting a thread** says what happens to its worktree: removed with
//!   it (a checkbox, on by Settings › Maintenance unless it has
//!   uncommitted changes), kept because another thread works in it, and how
//!   many uncommitted changes go with it. It names what goes with the
//!   thread: its side chats and the automations that continue it.
//! * **Settings › Maintenance** previews what the cleanup policies would
//!   remove now ("Would remove 3 worktrees, 1.2 GB"), and cleans up on
//!   request. The preview is read again when the policies change and when
//!   Settings opens.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::notification::Notification;
use crate::settings::kit::SettingItem;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::thread::display_title;

/// Candidates the preview lists by name; the rest are counted.
const LISTED: usize = 5;

// ── Delete ───────────────────────────────────────────────────────────────

/// Deletes a thread, asking first unless Settings › General turned the
/// confirmation off. A thread with a worktree says what happens to it.
pub fn confirm_delete(app: Entity<AppState>, thread: &Thread, window: &mut Window, cx: &mut App) {
    let id = thread.id;
    if !crate::settings::get(cx).general.confirm_delete {
        app.update(cx, |app, cx| app.run(Command::DeleteThread { id }, window, cx));
        return;
    }
    let title = display_title(thread).to_owned();
    let extras = delete_extras(app.read(cx).state(), &[id]);
    let Some(path) = thread.workspace.worktree.clone() else {
        open_delete(app, id, title, None, extras, window, cx);
        return;
    };
    let state = app.read(cx).state();
    let sharing = state
        .threads
        .values()
        .filter(|t| t.id != id && t.workspace.worktree.as_deref() == Some(path.as_str()))
        .max_by_key(|t| t.updated_ms)
        .map(|t| display_title(t).to_owned());
    let branch = thread.workspace.branch.clone();
    // Uncommitted changes, as the engine sees them now.
    let task = app.update(cx, |app, cx| {
        app.call(Command::Workspace(WorkspaceCommand::Status { root: WorkspaceRoot::Thread(id) }), cx)
    });
    window
        .spawn(cx, async move |cx| {
            let changed = match task.await {
                Ok(Reply::Workspace(WorkspaceReply::Status(status))) if status.repo => status.changed,
                _ => 0,
            };
            let worktree = DeleteWorktree { branch, sharing, changed };
            cx.update(|window, cx| open_delete(app, id, title, Some(worktree), extras, window, cx)).ok();
        })
        .detach();
}

/// What deleting threads takes with them: their side chats, and the
/// automations that continue them (the engine removes those, as they would
/// only skip from then on).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DeleteExtras {
    pub side_chats: Vec<String>,
    pub automations: Vec<String>,
}

impl DeleteExtras {
    pub fn is_empty(&self) -> bool {
        self.side_chats.is_empty() && self.automations.is_empty()
    }

    /// "2 side chats and 1 automation", for a dialog about several threads.
    pub fn summary(&self) -> Option<String> {
        let part = |n: usize, one: &str, many: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {many}")),
        };
        let parts: Vec<String> = [
            part(self.side_chats.len(), "side chat", "side chats"),
            part(self.automations.len(), "automation that continues them", "automations that continue them"),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(" and "))
    }
}

/// [`DeleteExtras`] for deleting `threads`, oldest side chat first.
pub(crate) fn delete_extras(state: &orbit_net::state::ClientState, threads: &[ThreadId]) -> DeleteExtras {
    let mut sides: Vec<&Thread> =
        state.threads.values().filter(|t| t.side && t.parent.is_some_and(|p| threads.contains(&p))).collect();
    sides.sort_by_key(|t| t.created_ms);
    let side_chats = sides
        .into_iter()
        .map(|t| if t.title.trim().is_empty() { "Untitled side chat".to_owned() } else { t.title.clone() })
        .collect();
    let automations = state
        .automations
        .iter()
        .filter(|a| matches!(a.spec.target, RunTarget::Thread(t) if threads.contains(&t)))
        .map(|a| a.spec.name.clone())
        .collect();
    DeleteExtras { side_chats, automations }
}

/// What the delete dialog says about the thread's worktree.
#[derive(Clone, Debug, PartialEq)]
struct DeleteWorktree {
    branch: Option<String>,
    /// The newest other thread working in it.
    sharing: Option<String>,
    changed: u32,
}

fn open_delete(
    app: Entity<AppState>,
    id: ThreadId,
    title: String,
    worktree: Option<DeleteWorktree>,
    extras: DeleteExtras,
    window: &mut Window,
    cx: &mut App,
) {
    let remove = Rc::new(Cell::new(remove_by_default(crate::settings::get(cx).maintenance.worktrees.with_thread, worktree.as_ref())));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (app, remove, worktree) = (app.clone(), remove.clone(), worktree.clone());
        let theme = cx.theme().clone();
        // What goes with it, named: side chats, then automations.
        let goes = |icon: Lucide, kind: &str, name: &str| {
            h_flex()
                .gap_2()
                .child(Icon::new(icon).xsmall().text_color(theme.muted_foreground))
                .child(div().flex_1().min_w_0().truncate().child(format!("{kind} “{name}”")))
        };
        let also = (!extras.is_empty()).then(|| {
            v_flex()
                .gap_1()
                .child("Also deleted:")
                .child(
                    v_flex()
                        .gap_1()
                        .pl_3()
                        .border_l_2()
                        .border_color(theme.border)
                        .children(extras.side_chats.iter().map(|name| goes(Lucide::MessagesSquare, "Side chat", name)))
                        .children(extras.automations.iter().map(|name| goes(Lucide::CalendarClock, "Automation", name))),
                )
                .when(!extras.automations.is_empty(), |el| {
                    el.child(div().text_sm().text_color(theme.muted_foreground).child(if extras.automations.len() == 1 {
                        "The automation continues this thread, so it would have nothing left to run in."
                    } else {
                        "The automations continue this thread, so they would have nothing left to run in."
                    }))
                })
        });
        let body = v_flex()
            .gap_3()
            .child("Its messages, attachments and checkpoints are removed from this computer.")
            .children(also)
            .map(|el| match &worktree {
                None => el.child("Files in your project are not touched."),
                Some(DeleteWorktree { sharing: Some(other), .. }) => {
                    el.child(format!("Its worktree stays: “{other}” works in it too."))
                }
                Some(DeleteWorktree { branch, changed, .. }) => {
                    let label = match branch {
                        Some(branch) => format!("Also remove its worktree ({branch})"),
                        None => "Also remove its worktree".to_owned(),
                    };
                    let checked = remove.get();
                    let toggle = remove.clone();
                    el.child(
                        Checkbox::new("delete-worktree").label(label).checked(checked).on_click(move |value, window, _| {
                            toggle.set(*value);
                            window.refresh();
                        }),
                    )
                    .child(div().text_sm().text_color(if checked && *changed > 0 { theme.danger } else { theme.muted_foreground }).child(
                        worktree_consequence(checked, *changed),
                    ))
                }
            });
        let worktree = worktree.clone();
        alert
            .title(format!("Delete “{title}”?"))
            .description(body)
            .confirm()
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let command = match &worktree {
                    Some(DeleteWorktree { sharing: None, .. }) => Command::DeleteThreadWith { id, worktree: remove.get() },
                    _ => Command::DeleteThread { id },
                };
                app.update(cx, |app, cx| app.run(command, window, cx));
                true
            })
    });
}

/// Whether the dialog's checkbox starts ticked: as the "With its thread"
/// policy would do it, which never takes uncommitted changes. Losing them
/// takes a tick of the user's own.
fn remove_by_default(with_thread: bool, worktree: Option<&DeleteWorktree>) -> bool {
    with_thread && worktree.is_some_and(|w| w.changed == 0)
}

/// The line under the checkbox: what removing (or keeping) means.
fn worktree_consequence(remove: bool, changed: u32) -> String {
    match (remove, changed) {
        (false, _) => "The worktree and its branch stay on disk.".into(),
        (true, 0) => "Its branch stays if it has commits the base branch doesn’t.".into(),
        (true, 1) => "1 uncommitted change in it is lost.".into(),
        (true, n) => format!("{n} uncommitted changes in it are lost."),
    }
}

// ── Cleanup preview ──────────────────────────────────────────────────────

#[derive(Default)]
struct CleanupPreview {
    /// The policies the report was made for.
    policy: Option<WorktreeCleanup>,
    report: Option<WorktreeCleanupReport>,
    error: Option<String>,
    loading: Option<Task<()>>,
    cleaning: bool,
}

impl Global for CleanupPreview {}

/// Reads the preview again when the policies changed since the last one.
pub fn init(cx: &mut App) {
    cx.set_global(CleanupPreview::default());
    cx.observe_global::<crate::settings::SettingsModel>(|cx| {
        let policy = crate::settings::get(cx).maintenance.worktrees.clone();
        let stale = cx.try_global::<CleanupPreview>().is_some_and(|p| p.policy.is_some() && p.policy.as_ref() != Some(&policy));
        if stale {
            refresh_preview(cx);
        }
    })
    .detach();
}

/// Asks the engine what the policies would remove now (Settings opened, or
/// the policies changed).
pub fn refresh_preview(cx: &mut App) {
    let Some(app) = cx.try_global::<crate::settings::SettingsModel>().map(|m| m.app().clone()) else { return };
    if !cx.has_global::<CleanupPreview>() {
        return;
    }
    let policy = crate::settings::get(cx).maintenance.worktrees.clone();
    let task = app.update(cx, |app, cx| app.call(Command::Maintenance(MaintenanceCommand::CleanWorktrees { dry_run: true }), cx));
    let loading = cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let preview = cx.global_mut::<CleanupPreview>();
            preview.loading = None;
            match result {
                Ok(Reply::WorktreeCleanup(report)) => {
                    preview.report = Some(*report);
                    preview.error = None;
                }
                Ok(_) => preview.error = Some("The engine answered something unexpected.".into()),
                Err(message) => preview.error = Some(message),
            }
            cx.refresh_windows();
        });
    });
    let preview = cx.global_mut::<CleanupPreview>();
    preview.policy = Some(policy);
    preview.loading = Some(loading);
}

/// "Would remove 3 worktrees, 1.2 GB".
pub fn preview_line(report: &WorktreeCleanupReport) -> String {
    match report.worktrees.len() {
        0 => "Nothing to remove now.".into(),
        1 => format!("Would remove 1 worktree, {}", crate::format::bytes(report.bytes)),
        n => format!("Would remove {n} worktrees, {}", crate::format::bytes(report.bytes)),
    }
}

/// Settings › Maintenance: what the policies would remove now, and
/// Clean up now.
pub fn preview_item(app: Entity<AppState>) -> SettingItem {
    SettingItem::render(move |_, _, cx| {
        let theme = cx.theme().clone();
        let preview = cx.try_global::<CleanupPreview>();
        let report = preview.and_then(|p| p.report.clone());
        let loading = preview.is_some_and(|p| p.loading.is_some());
        let cleaning = preview.is_some_and(|p| p.cleaning);
        let error = preview.and_then(|p| p.error.clone());
        let titles: Vec<String> = report
            .iter()
            .flat_map(|r| r.worktrees.iter())
            .take(LISTED)
            .map(|c| {
                let state = app.read(cx).state();
                let name = c
                    .threads
                    .first()
                    .and_then(|t| state.threads.get(t))
                    .map(|t| display_title(t).to_owned())
                    .or_else(|| c.branch.clone())
                    .unwrap_or_else(|| c.path.clone());
                format!("{name} · {} · {}", c.reason.label(), crate::format::bytes(c.bytes))
            })
            .collect();
        let more = report.as_ref().map_or(0, |r| r.worktrees.len().saturating_sub(LISTED));
        let empty = report.as_ref().is_none_or(|r| r.worktrees.is_empty());
        let headline = match (&error, &report) {
            (Some(error), _) => format!("Couldn’t check: {error}"),
            (None, Some(report)) => preview_line(report),
            (None, None) => "Checking…".into(),
        };
        let app = app.clone();
        v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_3()
                    // Laid out like the setting items above it: the same
                    // title and description sizes, and width.
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .max_w_3_5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .text_sm()
                                    .when(loading, |el| el.child(Spinner::new().xsmall()))
                                    .child(headline),
                            )
                            .child(div().text_sm().text_color(theme.muted_foreground).child(
                                "Never a worktree with uncommitted changes, one a running thread works in, or one shared with a thread the policies keep. Orbit also checks every six hours.",
                            )),
                    )
                    .child(
                        Button::new("clean-worktrees")
                            .outline()
                            .small()
                            .icon(IconName::Delete)
                            .label("Clean up now")
                            .loading(cleaning)
                            .disabled(empty || cleaning || loading)
                            .on_click(move |_, window, cx| clean_now(&app, window, cx)),
                    ),
            )
            .when(!titles.is_empty(), |el| {
                el.child(
                    v_flex()
                        .gap_0p5()
                        .pl_3()
                        .border_l_2()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .children(titles.into_iter().map(|t| div().truncate().child(t)))
                        .when(more > 0, |el| el.child(format!("and {more} more"))),
                )
            })
    })
}

fn clean_now(app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    cx.global_mut::<CleanupPreview>().cleaning = true;
    let task = app.update(cx, |app, cx| app.call(Command::Maintenance(MaintenanceCommand::CleanWorktrees { dry_run: false }), cx));
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            cx.update(|window, cx| {
                cx.global_mut::<CleanupPreview>().cleaning = false;
                let note = match result {
                    Ok(Reply::WorktreeCleanup(report)) if report.removed == 0 => {
                        Notification::info("Nothing was removed: the worktrees changed meanwhile.").title("Worktrees")
                    }
                    Ok(Reply::WorktreeCleanup(report)) => Notification::success(format!(
                        "Removed {} worktree{}, {}.",
                        report.removed,
                        if report.removed == 1 { "" } else { "s" },
                        crate::format::bytes(report.bytes),
                    ))
                    .title("Worktrees cleaned up"),
                    Ok(_) => crate::notify::error("The engine answered something unexpected."),
                    Err(message) => crate::notify::error(message).title("Couldn’t clean up worktrees"),
                };
                window.push_notification(note, cx);
                refresh_preview(cx);
            })
            .ok();
        })
        .detach();
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` attribute would shadow the built-in one.
    use super::{DeleteWorktree, delete_extras, preview_line, remove_by_default, worktree_consequence};
    use orbit_net::state::ClientState;
    use orbit_proto::{Automation, AutomationId, AutomationSpec, CleanupCandidate, CleanupReason, RunTarget, Thread, ThreadId, WorktreeCleanupReport};

    #[test]
    fn the_dialog_names_the_side_chats_and_automations_that_go_too() {
        let mut state = ClientState::default();
        let parent = Thread { id: ThreadId::new(), title: "Fix the parser".into(), ..Default::default() };
        let other = Thread { id: ThreadId::new(), ..Default::default() };
        let side = |title: &str, created_ms| Thread {
            id: ThreadId::new(),
            title: title.into(),
            side: true,
            parent: Some(parent.id),
            created_ms,
            ..Default::default()
        };
        for t in [parent.clone(), other.clone(), side("Why so slow?", 2), side("", 1)] {
            state.threads.insert(t.id, t);
        }
        let automation = |name: &str, target| Automation {
            id: AutomationId::new(),
            spec: AutomationSpec { name: name.into(), target, ..Default::default() },
            state: Default::default(),
            paused: false,
            created_ms: 0,
            updated_ms: 0,
        };
        state.automations = vec![
            automation("Nightly check", RunTarget::Thread(parent.id)),
            automation("Elsewhere", RunTarget::Thread(other.id)),
            automation("New worktree", RunTarget::Worktree),
        ];
        let extras = delete_extras(&state, &[parent.id]);
        assert_eq!(extras.side_chats, vec!["Untitled side chat".to_owned(), "Why so slow?".to_owned()]);
        assert_eq!(extras.automations, vec!["Nightly check".to_owned()]);
        assert_eq!(extras.summary().as_deref(), Some("2 side chats and 1 automation that continues them"));
        assert!(delete_extras(&state, &[other.id]).side_chats.is_empty());
        assert_eq!(delete_extras(&state, &[ThreadId::new()]).summary(), None);
    }

    #[test]
    fn the_preview_and_the_dialog_say_what_goes() {
        let candidate = |bytes| CleanupCandidate {
            path: "/w".into(),
            project: None,
            branch: None,
            threads: Vec::new(),
            reason: CleanupReason::Settled,
            bytes,
        };
        let report = WorktreeCleanupReport { worktrees: vec![candidate(1_000_000), candidate(500_000)], bytes: 1_500_000, removed: 0 };
        assert_eq!(preview_line(&report), format!("Would remove 2 worktrees, {}", crate::format::bytes(1_500_000)));
        assert_eq!(preview_line(&WorktreeCleanupReport::default()), "Nothing to remove now.");
        assert_eq!(worktree_consequence(true, 3), "3 uncommitted changes in it are lost.");
        assert_eq!(worktree_consequence(false, 3), "The worktree and its branch stay on disk.");
    }

    #[test]
    fn the_dialog_never_offers_to_lose_uncommitted_changes_by_default() {
        let worktree = |changed| DeleteWorktree { branch: None, sharing: None, changed };
        assert!(remove_by_default(true, Some(&worktree(0))));
        assert!(!remove_by_default(true, Some(&worktree(2))), "losing changes takes the user's own tick");
        assert!(!remove_by_default(false, Some(&worktree(0))));
    }
}
