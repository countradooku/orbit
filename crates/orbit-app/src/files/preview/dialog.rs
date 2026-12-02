//! An attachment's preview in a dialog: a file attached in the composer
//! (before sending) or sent with a message. Its bytes come from the host's
//! blob store; the preview's own toolbar sits under the title and Save as…
//! in the footer.

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::FilePreview;
use crate::app_state::AppState;

/// The name a preview goes by: context chips and pastes are Markdown or
/// text even when their names don't say so.
pub fn preview_name(attachment: &Attachment) -> String {
    let mime = attachment.mime.split(';').next().unwrap_or_default().trim();
    let has_extension = attachment.name.rsplit_once('.').is_some_and(|(_, e)| !e.is_empty() && e.len() <= 5 && !e.contains(' '));
    match mime {
        "text/markdown" if !has_extension => format!("{}.md", attachment.name),
        "text/plain" if !has_extension => format!("{}.txt", attachment.name),
        _ => attachment.name.clone(),
    }
}

/// Opens `attachment` in a preview dialog titled `title`.
pub fn open(app: &Entity<AppState>, attachment: Attachment, title: SharedString, window: &mut Window, cx: &mut App) {
    let preview = cx.new(|cx| FilePreview::loading(preview_name(&attachment), cx));
    let read = app.update(cx, |app, cx| app.call(Command::ReadBlob { hash: attachment.hash.clone() }, cx));
    let target = preview.downgrade();
    window
        .spawn(cx, async move |cx| {
            let result = read.await;
            let _ = cx.update(|window, cx| {
                let _ = target.update(cx, |preview, cx| match result {
                    Ok(Reply::Bytes(bytes)) => preview.set_bytes(bytes.into(), window, cx),
                    Ok(_) => preview.fail("The host sent something unexpected.", cx),
                    Err(message) => preview.fail(format!("Couldn’t read it: {message}"), cx),
                });
            });
        })
        .detach();
    let app = app.clone();
    let width = (window.viewport_size().width * 0.8).min(px(980.)).max(px(520.));
    let height = (window.viewport_size().height * 0.62).max(px(260.));
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let toolbar = preview.update(cx, |p, cx| p.render_toolbar(cx));
        let (save, app) = (attachment.clone(), app.clone());
        let details = format!("{} · {}", save.mime.split(';').next().unwrap_or(""), crate::format::bytes(save.size));
        dialog
            .title(title.clone())
            .w(width)
            .child(
                v_flex()
                    .gap_2()
                    .child(h_flex().justify_end().child(toolbar))
                    .child(
                        div()
                            .h(height)
                            .w_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(theme.border)
                            .child(preview.clone()),
                    ),
            )
            .footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().text_xs().text_color(theme.muted_foreground).child(details))
                    .child(div().flex_1())
                    .child(
                        Button::new("save-attachment")
                            .outline()
                            .small()
                            .icon(IconName::ArrowDown)
                            .label("Save as…")
                            .on_click(move |_, window, cx| crate::thread::save_attachment_as(&app, save.clone(), window, cx)),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::preview_name;
    use orbit_proto::Attachment;

    #[test]
    fn context_and_pastes_preview_as_markdown_or_text() {
        let a = |name: &str, mime: &str| Attachment { name: name.into(), mime: mime.into(), hash: "h".into(), size: 1 };
        assert_eq!(preview_name(&a("#12 Fix the login", "text/markdown; orbit-context=pr")), "#12 Fix the login.md");
        assert_eq!(preview_name(&a("terminal-selection.md", "text/markdown; orbit-context=terminal")), "terminal-selection.md");
        assert_eq!(preview_name(&a("paste", "text/plain; orbit-context=paste")), "paste.txt");
        assert_eq!(preview_name(&a("report.pdf", "application/pdf")), "report.pdf");
    }
}
