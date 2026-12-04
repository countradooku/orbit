//! A plan card's menu: copy the plan, download it as a Markdown file, or
//! save it into the thread's workspace (by default as `<its title>.md`, a
//! path the user can change).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

/// The file name a plan is saved under: its first heading (or line) in
/// lowercase words joined by dashes, `plan.md` when that leaves nothing.
pub(crate) fn plan_file_name(plan: &str) -> String {
    let title = plan.lines().map(|l| l.trim().trim_start_matches('#').trim()).find(|l| !l.is_empty()).unwrap_or("");
    let mut slug = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if matches!(c, '`' | '\'' | '"' | '.' | ',' | '!' | '?' | '(' | ')' | '[' | ']' | '{' | '}') {
            continue;
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(80).collect();
    let slug = slug.trim_end_matches('-');
    format!("{}.md", if slug.is_empty() { "plan" } else { slug })
}

/// The plan as a file holds it: its text with one final newline.
pub(crate) fn plan_export(plan: &str) -> String {
    format!("{}\n", plan.trim_end())
}

/// The ⋯ button of a plan card.
pub(crate) fn menu_button(request: RequestId, plan: String, thread: ThreadId, app: Entity<AppState>) -> impl IntoElement {
    Button::new(("plan-menu", request.0))
        .ghost()
        .xsmall()
        .icon(IconName::Ellipsis)
        .tooltip("Copy, download or save the plan")
        .accessibility_label("Plan actions")
        .dropdown_menu(move |menu, _, _| {
            let (copy, download, save) = (plan.clone(), plan.clone(), plan.clone());
            let app = app.clone();
            menu.item(PopupMenuItem::new("Copy plan").icon(Icon::new(IconName::Copy)).on_click(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(plan_export(&copy)));
                window.push_notification(Notification::success("Plan copied"), cx);
            }))
            .item(PopupMenuItem::new("Download as Markdown…").icon(Icon::new(crate::assets::Lucide::Download)).on_click(
                move |_, window, cx| download_plan(&download, window, cx),
            ))
            .item(PopupMenuItem::new("Save to workspace…").icon(Icon::new(IconName::Folder)).on_click(move |_, window, cx| {
                save_to_workspace(app.clone(), thread, save.clone(), window, cx)
            }))
        })
}

/// Asks where on this computer to put the plan, then writes it there.
fn download_plan(plan: &str, window: &mut Window, cx: &mut App) {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(std::path::PathBuf::from);
    let dir = home
        .as_ref()
        .map(|h| h.join("Downloads"))
        .filter(|d| d.is_dir())
        .or(home)
        .unwrap_or_else(std::env::temp_dir);
    let picked = cx.prompt_for_new_path(&dir, Some(&plan_file_name(plan)));
    let contents = plan_export(plan);
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(path))) = picked.await else { return };
        let target = path.clone();
        let written = cx.background_executor().spawn(async move { std::fs::write(&target, contents) }).await;
        let _ = handle.update(cx, |_, window, cx| match written {
            Ok(()) => window.push_notification(Notification::success(format!("Plan saved to {}", path.display())), cx),
            Err(e) => window.push_notification(crate::notify::error(format!("Couldn’t write {}: {e}", path.display())), cx),
        });
    })
    .detach();
}

/// Asks for a path in the thread's workspace, then saves the plan there
/// (asking before replacing a file).
fn save_to_workspace(app: Entity<AppState>, thread: ThreadId, plan: String, window: &mut Window, cx: &mut App) {
    let input = cx.new(|cx| InputState::new(window, cx).default_value(plan_file_name(&plan)));
    let focus = input.clone();
    window.defer(cx, move |window, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (input, app, plan) = (input.clone(), app.clone(), plan.clone());
        let muted = cx.theme().muted_foreground;
        dialog
            .title("Save the plan to the workspace")
            .w(px(460.))
            .child(
                v_flex()
                    .gap_1p5()
                    .child(Input::new(&input))
                    .child(div().text_xs().text_color(muted).child("A path inside the thread’s workspace; folders are made as needed.")),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("plan-save-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("plan-save").primary().label("Save"))),
            )
            .on_ok(move |_, window, cx| {
                let path = input.read(cx).value().trim().to_owned();
                if path.is_empty() {
                    return false;
                }
                write(app.clone(), thread, path, plan_export(&plan), false, window, cx);
                true
            })
    });
}

/// Sends the write; a file already there is replaced only after asking.
fn write(app: Entity<AppState>, thread: ThreadId, path: String, contents: String, overwrite: bool, window: &mut Window, cx: &mut App) {
    let command = WorkspaceCommand::WriteFile { root: WorkspaceRoot::Thread(thread), path: path.clone(), contents: contents.clone(), overwrite };
    let task = app.update(cx, |app, cx| app.call(Command::Workspace(command), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = handle.update(cx, |_, window, cx| match result {
            Ok(Reply::Workspace(WorkspaceReply::Saved { path })) => {
                window.push_notification(Notification::success(format!("Plan saved to {path}")), cx)
            }
            Ok(_) => {}
            Err(message) if !overwrite && message.contains("already exists") => {
                let (app, path, contents) = (app.clone(), path.clone(), contents.clone());
                crate::ui::open_dialog(window, cx, move |dialog, _, _| {
                    let (app, path, contents) = (app.clone(), path.clone(), contents.clone());
                    dialog
                        .title(format!("Replace {path}?"))
                        .w(px(420.))
                        .child(div().text_sm().child("A file with that name is already in the workspace."))
                        .footer(
                            h_flex()
                                .gap_2()
                                .justify_end()
                                .child(DialogClose::new().child(Button::new("plan-replace-cancel").outline().label("Cancel")))
                                .child(DialogAction::new().child(Button::new("plan-replace").danger().label("Replace"))),
                        )
                        .on_ok(move |_, window, cx| {
                            write(app.clone(), thread, path.clone(), contents.clone(), true, window, cx);
                            true
                        })
                });
            }
            Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t save the plan"), cx),
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{plan_export, plan_file_name};

    #[test]
    fn a_plan_is_named_by_its_title() {
        assert_eq!(plan_file_name("# Fix the parser's `lexer` (v2)\n\n1. Read it"), "fix-the-parsers-lexer-v2.md");
        assert_eq!(plan_file_name("\n\n  Plain first line!  \nmore"), "plain-first-line.md");
        assert_eq!(plan_file_name("# ???"), "plan.md");
        assert_eq!(plan_file_name(""), "plan.md");
        assert_eq!(plan_export("# Plan\n\n- one\n\n\n"), "# Plan\n\n- one\n");
    }
}
