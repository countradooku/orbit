//! The card a thread shows when the folder it works in is gone (a moved or
//! deleted checkout, an unplugged drive): its messages wait, and the card
//! offers where to work instead. Change project folder (the checkout moved),
//! Choose folder (a missing worktree), Continue without project (an empty
//! scratch folder) and Check again.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::app_state::AppState;

/// Asks the host where to work from now on.
fn relocate(app: &Entity<AppState>, thread: ThreadId, to: Relocation, window: &mut Window, cx: &mut App) {
    let task = app.update(cx, |app, cx| app.call(Command::Threads(ThreadsCommand::Relocate { thread, to }), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        if let Err(message) = task.await {
            let _ = handle.update(cx, |_, window, cx| window.push_notification(crate::notify::error(message).title("Still nowhere to work"), cx));
        }
    })
    .detach();
}

/// Picks a folder on the host (the system's chooser for this computer, the
/// host's browser for a remote one), then relocates with it.
fn choose(app: Entity<AppState>, thread: ThreadId, worktree: bool, window: &mut Window, cx: &mut App) {
    let to = move |path: String| if worktree { Relocation::Worktree(path) } else { Relocation::ProjectFolder(path) };
    if !app.read(cx).active_entry().is_local() {
        let picked = app.clone();
        crate::hosts::browse::open(app, move |path, window, cx| relocate(&picked, thread, to(path), window, cx), window, cx);
        return;
    }
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(if worktree { "Use this worktree".into() } else { "Use this folder".into() }),
    });
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = paths.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        let _ = handle.update(cx, |_, window, cx| relocate(&app, thread, to(path.display().to_string()), window, cx));
    })
    .detach();
}

/// The card, when the thread's folder is gone.
pub fn render(thread: &Thread, folder: &str, app: &Entity<AppState>, cx: &mut Context<ThreadView>) -> AnyElement {
    let id = thread.id;
    let worktree = thread.workspace.worktree.as_deref() == Some(folder);
    let queued = thread.queued;
    let detail = match queued {
        0 => format!("{folder} isn’t there any more. Choose where this thread works; nothing is lost."),
        1 => format!("{folder} isn’t there any more. Your message waits until you choose where this thread works."),
        n => format!("{folder} isn’t there any more. Your {n} messages wait until you choose where this thread works."),
    };
    let button = |id: &'static str, label: &'static str| Button::new(id).small().label(label);
    let actions = h_flex()
        .gap_1()
        .flex_wrap()
        .justify_end()
        .child(button("missing-check", "Check again").ghost().icon(IconName::RefreshCw).on_click({
            let app = app.clone();
            move |_, window, cx| relocate(&app, id, Relocation::CheckAgain, window, cx)
        }))
        .child(button("missing-scratch", "Continue without project").ghost().on_click({
            let app = app.clone();
            move |_, window, cx| relocate(&app, id, Relocation::Scratch, window, cx)
        }))
        .when(worktree, |el| {
            let app = app.clone();
            el.child(button("missing-worktree", "Choose folder…").outline().on_click(move |_, window, cx| choose(app.clone(), id, true, window, cx)))
        })
        .when(!worktree, |el| {
            let app = app.clone();
            el.child(
                button("missing-project", "Change project folder…")
                    .primary()
                    .on_click(move |_, window, cx| choose(app.clone(), id, false, window, cx)),
            )
        });
    let title = if worktree { "This thread’s worktree is gone" } else { "This project’s folder is gone" };
    crate::composer::Banner::new("thread-missing-folder", IconName::FolderOpen, cx.theme().warning)
        .title(title)
        .detail(detail)
        .action(actions)
        .into_any_element()
}
