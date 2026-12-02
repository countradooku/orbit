//! Settings › Maintenance: how much Orbit keeps on disk and how it cleans
//! up: storage used, turn checkpoint pruning, worktree cleanup with its
//! preview, and diagnostics.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::kit::{NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage};
use super::pages::{format_bytes, muted_value, reveal_button, switch};
use super::{get, nav, update};
use crate::app_state::AppState;

pub(super) fn page(app: &Entity<AppState>, cx: &App) -> SettingPage {
    SettingPage::new(nav::MAINTENANCE).groups([
        SettingGroup::new().title("Storage").item(
            SettingItem::new(
                "Storage used",
                SettingField::render(|_, _, cx| {
                    let text = match super::storage(cx) {
                        Some(bytes) => format_bytes(bytes),
                        None => "Measuring…".to_owned(),
                    };
                    h_flex().gap_2().child(muted_value(text, cx)).child(
                        Button::new("measure-storage")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Measure again")
                            .on_click(|_, _, cx| super::measure_storage(cx)),
                    )
                }),
            )
            .description("Threads, attachments, checkpoints and the worktrees Orbit created, in its data folder.")
            .keywords(["disk", "size", "space"]),
        ),
        checkpoints(app.clone()),
        worktrees(app.clone()),
        SettingGroup::new().title("Scratch folders").item(
            SettingItem::new(
                "Clean up scratch folders",
                SettingField::render({
                    let app = app.clone();
                    move |_, _, _| {
                        let app = app.clone();
                        Button::new("clean-scratch")
                            .outline()
                            .small()
                            .icon(IconName::Delete)
                            .label("Clean up")
                            .on_click(move |_, window, cx| clean_scratch(&app, window, cx))
                    }
                }),
            )
            .description(
                "Threads without a project work in a scratch folder in Orbit’s data folder. A deleted thread’s folder is kept, in case it held something; this removes those. A thread’s menu can turn its folder into a project.",
            )
            .keywords(["scratch", "cleanup", "disk", "no project", "folders"]),
        ),
        diagnostics(cx),
    ])
}

/// Checkpoint pruning (`core/engine/maintenance.rs`).
fn checkpoints(app: Entity<AppState>) -> SettingGroup {
    SettingGroup::new().title("Checkpoints").items([
        SettingItem::new(
            "Prune checkpoints after",
            SettingField::number_input(
                NumberFieldOptions { min: 0., max: 3650., step: 1. },
                |cx| f64::from(get(cx).maintenance.prune_checkpoints_days),
                |v, cx| update(cx, |s| s.maintenance.prune_checkpoints_days = v.clamp(0., 3650.).round() as u16),
            )
            .default_value(f64::from(MaintenanceSettings::default().prune_checkpoints_days)),
        )
        .description(
            "Days after a thread is settled or archived before its turn checkpoints are pruned. Its first checkpoint and the newest ones stay, so the thread’s whole diff still opens; undoing older turns no longer can. 0 never prunes.",
        )
        .keywords(["checkpoints", "disk", "git", "refs", "cleanup"]),
        SettingItem::new(
            "Checkpoints to keep",
            SettingField::number_input(
                NumberFieldOptions { min: 0., max: 100., step: 1. },
                |cx| f64::from(get(cx).maintenance.keep_checkpoints),
                |v, cx| update(cx, |s| s.maintenance.keep_checkpoints = v.clamp(0., 100.).round() as u16),
            )
            .default_value(f64::from(MaintenanceSettings::default().keep_checkpoints)),
        )
        .description("Newest checkpoints a pruned thread keeps besides its first one.")
        .keywords(["checkpoints", "undo"]),
        SettingItem::new(
            "Prune now",
            SettingField::render(move |_, _, _| {
                let app = app.clone();
                Button::new("prune-checkpoints")
                    .outline()
                    .small()
                    .icon(IconName::Delete)
                    .label("Prune now")
                    .on_click(move |_, window, cx| prune_now(&app, window, cx))
            }),
        )
        .description(
            "Prunes the threads due now, and removes checkpoints left behind by threads that no longer exist. Orbit also does the first part by itself every few hours.",
        )
        .keywords(["checkpoints", "cleanup", "disk"]),
    ])
}

fn prune_now(app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Maintenance(MaintenanceCommand::PruneCheckpoints { all: false }), cx));
    window
        .spawn(cx, async move |cx| {
            let note = match task.await {
                Ok(Reply::Maintenance(r)) if r.checkpoints == 0 => Notification::info("Nothing to prune.").title("Checkpoints"),
                Ok(Reply::Maintenance(r)) => Notification::success(format!(
                    "Removed {} checkpoint{} from {} thread{}.",
                    r.checkpoints,
                    if r.checkpoints == 1 { "" } else { "s" },
                    r.threads,
                    if r.threads == 1 { "" } else { "s" },
                ))
                .title("Checkpoints pruned"),
                Ok(_) => crate::notify::error("The engine answered something unexpected."),
                Err(message) => crate::notify::error(message).title("Couldn’t prune checkpoints"),
            };
            cx.update(|window, cx| window.push_notification(note, cx)).ok();
        })
        .detach();
}

fn clean_scratch(app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Maintenance(MaintenanceCommand::ScratchFolders { clean: true }), cx));
    window
        .spawn(cx, async move |cx| {
            let note = match task.await {
                Ok(Reply::ScratchFolders(r)) if r.removed == 0 => {
                    let live = r.folders.iter().filter(|f| f.live).count();
                    Notification::info(format!("Nothing to remove. {live} scratch folder{} belong to threads.", if live == 1 { "" } else { "s" }))
                        .title("Scratch folders")
                }
                Ok(Reply::ScratchFolders(r)) => Notification::success(format!(
                    "Removed {} folder{} of deleted threads ({}).",
                    r.removed,
                    if r.removed == 1 { "" } else { "s" },
                    format_bytes(r.removed_bytes),
                ))
                .title("Scratch folders cleaned"),
                Ok(_) => crate::notify::error("The engine answered something unexpected."),
                Err(message) => crate::notify::error(message).title("Couldn’t clean the scratch folders"),
            };
            cx.update(|window, cx| window.push_notification(note, cx)).ok();
        })
        .detach();
}

/// When Orbit removes a thread's worktree by itself, what that would remove
/// now, and Clean up now.
fn worktrees(app: Entity<AppState>) -> SettingGroup {
    let defaults = WorktreeCleanup::default();
    SettingGroup::new()
        .title("Worktree cleanup")
        .description(
            "When Orbit removes a thread’s worktree by itself. Its branch stays if it has commits the base branch doesn’t, and the thread makes the folder again on its next message.",
        )
        .items([
            SettingItem::new(
                "With its thread",
                switch(|s| s.maintenance.worktrees.with_thread, |s, v| s.maintenance.worktrees.with_thread = v, defaults.with_thread),
            )
            .description("Archiving or deleting a thread removes its worktree, unless another thread works in it or it has uncommitted changes. The delete dialog can remove one with changes too.")
            .keywords(["archive", "delete", "cleanup", "disk"]),
            SettingItem::new(
                "When settled",
                switch(|s| s.maintenance.worktrees.after_settle, |s, v| s.maintenance.worktrees.after_settle = v, defaults.after_settle),
            )
            .description("Settling a thread removes its worktree.")
            .keywords(["settle", "cleanup", "disk"]),
            SettingItem::new(
                "Settled with no changes",
                switch(
                    |s| s.maintenance.worktrees.unchanged_settled,
                    |s, v| s.maintenance.worktrees.unchanged_settled = v,
                    defaults.unchanged_settled,
                ),
            )
            .description("Settled threads whose worktree holds no commits and no uncommitted changes of its own.")
            .keywords(["settle", "unchanged", "cleanup", "disk"]),
            SettingItem::new(
                "After the branch is merged",
                switch(|s| s.maintenance.worktrees.after_merge, |s, v| s.maintenance.worktrees.after_merge = v, defaults.after_merge),
            )
            .description("Once every commit on the thread’s branch is in the base branch. Squash merges aren’t recognized. Never while the thread is open.")
            .keywords(["merge", "pull request", "cleanup", "disk"]),
            SettingItem::new(
                "After days without activity",
                SettingField::number_input(
                    NumberFieldOptions { min: 0., max: 365., step: 1. },
                    |cx| f64::from(get(cx).maintenance.worktrees.inactive_days),
                    |v, cx| update(cx, |s| s.maintenance.worktrees.inactive_days = v.clamp(0., 365.).round() as u16),
                )
                .default_value(f64::from(defaults.inactive_days)),
            )
            .description("Days since a thread last did anything before its worktree goes. 0 never removes one for inactivity.")
            .keywords(["inactive", "stale", "age", "cleanup", "disk"]),
            crate::project::worktrees::preview_item(app).keywords(["clean up now", "worktrees", "disk", "preview"]),
        ])
}

fn diagnostics(cx: &App) -> SettingGroup {
    let logs = crate::diagnostics::logging::logs_dir(&super::data_dir(cx));
    SettingGroup::new().title("Diagnostics").items([
        SettingItem::new(
            "Diagnostics bundle",
            SettingField::render(|_, _, _| {
                Button::new("collect-diagnostics")
                    .outline()
                    .small()
                    .icon(IconName::Inbox)
                    .label("Collect…")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::diagnostics::CollectDiagnostics), cx))
            }),
        )
        .description("A zip of the logs, crash reports and versions, with tokens and other secrets taken out and your home folder shortened to ~. Saved where you choose; nothing is uploaded.")
        .keywords(["logs", "bug report", "support", "zip", "crash"]),
        SettingItem::new("Log files", reveal_button("reveal-logs", logs))
            .description("This app’s log. Past 2 MB it starts a new file, keeping one older one.")
            .keywords(["logs", "debug"]),
    ])
}
