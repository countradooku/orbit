//! Triage a problem with Orbit itself: say what went wrong, and an agent
//! reads Orbit's recent logs and source in a folder of its own (no project)
//! and drafts a bug report there, following a playbook. Nothing is sent
//! anywhere; the report is the user's to file.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::shell::{Route, Workspace};

gpui_kit::actions!(orbit_forge, [
    /// Opens the triage dialog.
    TriageProblem
]);

/// Asks what went wrong, then starts the triage thread and opens it.
pub fn open(app: Entity<AppState>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(5, 14).placeholder("What happened, what you expected, and what you were doing."));
    crate::voice::register_field(crate::voice::Field::textarea(&input), cx);
    window.open_dialog(cx, move |dialog, _, cx| {
        let (input, app, workspace) = (input.clone(), app.clone(), workspace.clone());
        dialog
            .title("Triage a problem with Orbit")
            .w(px(560.))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("An agent reads Orbit’s recent logs and source in a folder of its own and drafts a bug report there. Nothing is sent anywhere."),
                    )
                    .child(Textarea::new(&input)),
            )
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("start-triage").primary().label("Start triage"))),
            )
            .on_ok(move |_, window, cx| {
                let report = input.read(cx).value().trim().to_owned();
                if report.is_empty() {
                    return false;
                }
                let config = crate::project::new_thread_config(&app, None, cx);
                let task = app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::Triage { report, config }), cx));
                let (workspace, handle) = (workspace.clone(), window.window_handle());
                cx.spawn(async move |cx| {
                    let result = task.await;
                    let _ = handle.update(cx, |_, window, cx| match result {
                        Ok(Reply::Thread(id)) => {
                            let _ = workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(id), window, cx));
                        }
                        Ok(_) => {}
                        Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t start the triage"), cx),
                    });
                })
                .detach();
                true
            })
    });
}
