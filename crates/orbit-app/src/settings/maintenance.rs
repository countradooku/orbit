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
        cleanup(app.clone()),
        diagnostics(app.clone(), cx),
    ])
}

// ── Storage cleanup and last runs ────────────────────────────────────────

/// What the engine said about storage cleanup: each task's last run and
/// what a cleanup would delete now. Read when Settings opens and after
/// every run from here.
#[derive(Default)]
struct Upkeep {
    runs: Vec<MaintenanceRun>,
    due: Option<StorageCleanupReport>,
    _loading: Option<Task<()>>,
}

impl Global for Upkeep {}

/// Reads the last runs and the cleanup preview again.
pub fn refresh(cx: &mut App) {
    let Some(app) = cx.try_global::<super::SettingsModel>().map(|m| m.app().clone()) else { return };
    let (runs, due) = app.update(cx, |app, cx| {
        (
            app.call(Command::Maintenance(MaintenanceCommand::LastRuns), cx),
            app.call(Command::Maintenance(MaintenanceCommand::CleanStorage { dry_run: true }), cx),
        )
    });
    let loading = cx.spawn(async move |cx| {
        let (runs, due) = (runs.await, due.await);
        cx.update(|cx| {
            let upkeep = cx.default_global::<Upkeep>();
            if let Ok(Reply::MaintenanceRuns(runs)) = runs {
                upkeep.runs = runs;
            }
            if let Ok(Reply::StorageCleanup(due)) = due {
                upkeep.due = Some(due);
            }
            cx.refresh_windows();
        });
    });
    cx.default_global::<Upkeep>()._loading = Some(loading);
}

/// "Last run 3 hours ago (automatically): 12 files, 4.1 MB."
fn last_run_line(task: MaintenanceTask, cx: &App) -> String {
    let Some(run) = cx.try_global::<Upkeep>().and_then(|u| u.runs.iter().find(|r| r.task == task)) else {
        return "Not run yet.".to_owned();
    };
    describe_run(run, now_ms())
}

fn describe_run(run: &MaintenanceRun, now: u64) -> String {
    let when = match crate::format::relative_time(run.ended_ms, now) {
        now if now == "now" => "just now".to_owned(),
        ago => format!("{ago} ago"),
    };
    let how = if run.automatic { " by itself" } else { "" };
    let what = match (run.task, run.items) {
        (_, 0) => "nothing to remove".to_owned(),
        (MaintenanceTask::Checkpoints, n) => format!("{n} checkpoint{}", if n == 1 { "" } else { "s" }),
        (MaintenanceTask::Worktrees, n) => format!("{n} worktree{}", if n == 1 { "" } else { "s" }),
        (MaintenanceTask::Storage, n) => format!("{n} file{}", if n == 1 { "" } else { "s" }),
    };
    let size = if run.bytes > 0 { format!(", {}", format_bytes(run.bytes)) } else { String::new() };
    format!("Last run {when}{how}: {what}{size}.")
}

/// Old logs and preview caches (`core/engine/storage.rs`).
fn cleanup(app: Entity<AppState>) -> SettingGroup {
    let defaults = StorageCleanup::default();
    SettingGroup::new()
        .title("Storage cleanup")
        .description("Files Orbit deletes once they are old enough; it checks every few hours. 0 keeps them.")
        .items([
            SettingItem::new(
                "Delete logs after",
                SettingField::number_input(
                    NumberFieldOptions { min: 0., max: 3650., step: 1. },
                    |cx| f64::from(get(cx).storage.logs_days),
                    |v, cx| update(cx, |s| s.storage.logs_days = v.clamp(0., 3650.).round() as u16),
                )
                .default_value(f64::from(defaults.logs_days)),
            )
            .description("Days before older log files and crash reports are deleted. The log being written is kept.")
            .managed("storage.logs_days")
            .keywords(["logs", "crash reports", "retention", "disk", "cleanup"]),
            SettingItem::new(
                "Delete preview caches after",
                SettingField::number_input(
                    NumberFieldOptions { min: 0., max: 3650., step: 1. },
                    |cx| f64::from(get(cx).storage.browser_artifacts_days),
                    |v, cx| update(cx, |s| s.storage.browser_artifacts_days = v.clamp(0., 3650.).round() as u16),
                )
                .default_value(f64::from(defaults.browser_artifacts_days)),
            )
            .description("Days before cached files of the preview browser are deleted. Its sign-ins and site data stay; nothing is deleted while the preview is open.")
            .managed("storage.browser_artifacts_days")
            .keywords(["browser", "cache", "preview", "artifacts", "chrome", "disk", "cleanup"]),
            SettingItem::new(
                "Delete now",
                SettingField::render(move |_, _, cx| {
                    let app = app.clone();
                    let due = cx.try_global::<Upkeep>().and_then(|u| u.due.clone());
                    let summary = match &due {
                        None => "Checking…".to_owned(),
                        Some(d) if d.logs + d.artifacts == 0 => "Nothing is old enough.".to_owned(),
                        Some(d) => format!("Would delete {} file{}, {}.", d.logs + d.artifacts, if d.logs + d.artifacts == 1 { "" } else { "s" }, format_bytes(d.bytes)),
                    };
                    h_flex().gap_2().child(muted_value(summary, cx)).child(
                        Button::new("clean-storage")
                            .outline()
                            .small()
                            .icon(IconName::Delete)
                            .label("Delete now")
                            .on_click(move |_, window, cx| clean_now(&app, window, cx)),
                    )
                }),
            )
            .keywords(["logs", "cache", "cleanup", "disk", "last run"]),
            SettingItem::new(
                "Last runs",
                SettingField::render(|_, _, cx| {
                    let lines = [MaintenanceTask::Checkpoints, MaintenanceTask::Worktrees, MaintenanceTask::Storage]
                        .map(|task| (task, last_run_line(task, cx)));
                    gpui_kit::component::v_flex().gap_0p5().children(lines.into_iter().map(|(task, line)| {
                        let name = match task {
                            MaintenanceTask::Checkpoints => "Checkpoints",
                            MaintenanceTask::Worktrees => "Worktrees",
                            MaintenanceTask::Storage => "Storage",
                        };
                        muted_value(format!("{name}: {line}"), cx)
                    }))
                }),
            )
            .description("When checkpoint pruning, worktree cleanup and storage cleanup last ran, by themselves or from here, and what they removed.")
            .keywords(["stats", "history", "last run", "maintenance"]),
        ])
}

fn clean_now(app: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Maintenance(MaintenanceCommand::CleanStorage { dry_run: false }), cx));
    window
        .spawn(cx, async move |cx| {
            let note = match task.await {
                Ok(Reply::StorageCleanup(r)) if r.logs + r.artifacts == 0 => Notification::info("Nothing is old enough to delete.").title("Storage"),
                Ok(Reply::StorageCleanup(r)) => Notification::success(format!(
                    "Deleted {} file{}, {}.",
                    r.logs + r.artifacts,
                    if r.logs + r.artifacts == 1 { "" } else { "s" },
                    format_bytes(r.bytes)
                ))
                .title("Storage cleaned up"),
                Ok(_) => crate::notify::error("The engine answered something unexpected."),
                Err(message) => crate::notify::error(message).title("Couldn’t clean up storage"),
            };
            cx.update(|window, cx| window.push_notification(note, cx)).ok();
            // The engine records the run just after it answers.
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            // Also reads the runs again (`refresh`).
            cx.update(|_, cx| super::measure_storage(cx)).ok();
        })
        .detach();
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
        .managed("maintenance.prune_checkpoints_days")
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
        .managed("maintenance.keep_checkpoints")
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
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            cx.update(|_, cx| refresh(cx)).ok();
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
            .managed("maintenance.worktrees.with_thread")
            .keywords(["archive", "delete", "cleanup", "disk"]),
            SettingItem::new(
                "When settled",
                switch(|s| s.maintenance.worktrees.after_settle, |s, v| s.maintenance.worktrees.after_settle = v, defaults.after_settle),
            )
            .description("Settling a thread removes its worktree.")
            .managed("maintenance.worktrees.after_settle")
            .keywords(["settle", "cleanup", "disk"]),
            SettingItem::new("Days after settling", {
                let (read, write) = (app.clone(), app.clone());
                SettingField::number_input(
                    NumberFieldOptions { min: 0., max: 365., step: 1. },
                    move |cx| f64::from(super::threads::prefs(&read, cx).worktrees.settled_after_days),
                    move |v, cx| super::threads::set(&write, cx, |p| p.worktrees.settled_after_days = v.clamp(0., 365.).round() as u16),
                )
                .default_value(0.)
            })
            .description("With When settled on: how many days a settled thread keeps its worktree. 0 removes it on the next cleanup.")
            .keywords(["settle", "days", "delay", "cleanup"]),
            SettingItem::new(
                "Settled with no changes",
                switch(
                    |s| s.maintenance.worktrees.unchanged_settled,
                    |s, v| s.maintenance.worktrees.unchanged_settled = v,
                    defaults.unchanged_settled,
                ),
            )
            .description("Settled threads whose worktree holds no commits and no uncommitted changes of its own.")
            .managed("maintenance.worktrees.unchanged_settled")
            .keywords(["settle", "unchanged", "cleanup", "disk"]),
            SettingItem::new(
                "After the branch is merged",
                switch(|s| s.maintenance.worktrees.after_merge, |s, v| s.maintenance.worktrees.after_merge = v, defaults.after_merge),
            )
            .description("Once every commit on the thread’s branch is in the base branch. Squash merges aren’t recognized. Never while the thread is open.")
            .managed("maintenance.worktrees.after_merge")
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
            .managed("maintenance.worktrees.inactive_days")
            .keywords(["inactive", "stale", "age", "cleanup", "disk"]),
            SettingItem::new(
                "Keep worktrees with local changes",
                super::threads::choice(
                    &app,
                    KeepWorktrees::ALL.iter().map(|k| (*k, k.label())).collect(),
                    |p| p.worktrees.keep,
                    |p, v| p.worktrees.keep = v,
                    KeepWorktrees::default(),
                ),
            )
            .description(
                "What spares a worktree from every rule above. Uncommitted changes: edited and new files, not ignored ones like .env or build output. Any local files: ignored files too, except node_modules. Edited tracked files: only edits to files in the repository.",
            )
            .keywords(["keep", "uncommitted", "ignored", "local changes", "safety"]),
            SettingItem::new(
                "Scratch folders too",
                super::threads::switch(&app, |p| p.worktrees.scratch, |p, v| p.worktrees.scratch = v, false),
            )
            .description(
                "The inactive and settled rules also remove the folders of threads without a project. Never one holding a git repository. Their files aren’t in git, so they can’t be brought back.",
            )
            .keywords(["scratch", "no project", "cleanup", "disk"]),
            crate::project::worktrees::preview_item(app).keywords(["clean up now", "worktrees", "disk", "preview"]),
        ])
}

fn diagnostics(app: Entity<AppState>, cx: &App) -> SettingGroup {
    let logs = crate::diagnostics::logging::logs_dir(&super::data_dir(cx));
    let log = logs.join(crate::diagnostics::logging::LOG_FILE);
    SettingGroup::new().title("Diagnostics").items([
        SettingItem::new(
            "Processes",
            SettingField::render(move |_, _, _| {
                let app = app.clone();
                Button::new("open-processes")
                    .outline()
                    .small()
                    .icon(gpui_kit::component::Icon::new(crate::assets::Lucide::Gauge))
                    .label("Show processes…")
                    .on_click(move |_, window, cx| crate::diagnostics::processes::open(app.clone(), window, cx))
            }),
        )
        .description("The engine, the agents it started, their tools and the terminals’ shells, with CPU and memory and their recent history. Any of them but the engine can be interrupted, terminated or killed.")
        .keywords(["process", "cpu", "memory", "kill", "signal", "tree", "resources", "task manager"]),
        SettingItem::new(
            "Open the log",
            SettingField::render(move |_, _, _| {
                let log = log.clone();
                Button::new("open-log")
                    .outline()
                    .small()
                    .icon(IconName::File)
                    .label("Open log")
                    .on_click(move |_, _, cx| cx.open_with_system(&log))
            }),
        )
        .description("This app’s current log file, in the system’s app for text files.")
        .keywords(["logs", "debug", "open"]),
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

#[cfg(test)]
mod tests {
    use orbit_proto::{MaintenanceRun, MaintenanceTask};

    #[test]
    fn last_runs_say_when_and_what() {
        let hour = 60 * 60 * 1000;
        let run = MaintenanceRun { task: MaintenanceTask::Storage, ended_ms: 0, automatic: true, items: 12, bytes: 4 * 1024 * 1024 };
        assert_eq!(super::describe_run(&run, 3 * hour), "Last run 3h ago by itself: 12 files, 4.0 MB.");
        let run = MaintenanceRun { task: MaintenanceTask::Worktrees, ended_ms: 0, automatic: false, items: 0, bytes: 0 };
        assert!(super::describe_run(&run, hour).ends_with(": nothing to remove."));
    }
}
