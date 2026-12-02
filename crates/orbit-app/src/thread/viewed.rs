//! Images the agent looked at (a screenshot it read, a mock-up, a chart it
//! drew and checked) stay in sight: a work group shows them as a row of
//! thumbnails under its line, open or closed, and a click opens one in the
//! viewer. They are read from the thread's folder on its host once.

use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use super::attachments::Blob;
use crate::assets::Lucide;

/// The largest image read for a thumbnail.
const MAX_BYTES: u32 = 8 * 1024 * 1024;

/// The image file a tool call looked at: Claude Code's `Read`, Codex's
/// `view_image`, any read of a picture.
pub fn viewed_image_path(call: &ToolCall) -> Option<String> {
    use sonic_rs::JsonValueTrait as _;
    let viewing = call.kind == ToolKind::Read || call.name == "view_image" || call.name.ends_with("ViewImage");
    if !viewing {
        return None;
    }
    let input: sonic_rs::Value = sonic_rs::from_str(&call.input).ok()?;
    let path = input.get("file_path").or_else(|| input.get("path")).and_then(|v| v.as_str())?.trim().to_owned();
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp").then_some(path)
}

/// The key a viewed image is kept under in the view's blobs.
fn key(path: &str) -> String {
    format!("file:{path}")
}

impl ThreadView {
    /// Opens an image the agent viewed in the viewer.
    pub(crate) fn open_image(&mut self, name: SharedString, image: Arc<Image>, window: &mut Window, cx: &mut Context<Self>) {
        let zoom = std::rc::Rc::new(std::cell::Cell::new(0.0_f32));
        crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
            let theme = cx.theme().clone();
            dialog.title(name.clone()).w(px(840.)).child(super::attachments::viewer(image.clone(), zoom.clone(), &theme))
        });
    }

    /// Reads the images the agent viewed that aren't read yet.
    pub(crate) fn read_viewed(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        for path in paths {
            let key = key(&path);
            if self.blobs.contains_key(&key) {
                continue;
            }
            self.blobs.insert(key.clone(), Blob::Loading);
            // Relative to the thread's folder when inside it.
            let relative = self
                .root
                .as_ref()
                .and_then(|root| std::path::Path::new(&path).strip_prefix(root).ok())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or(path);
            let command = Command::Workspace(WorkspaceCommand::ReadFile { root: WorkspaceRoot::Thread(self.id), path: relative, max_bytes: MAX_BYTES });
            let task = self.app.update(cx, |app, cx| app.call(command, cx));
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    let blob = match result {
                        Ok(Reply::Workspace(WorkspaceReply::File(file))) => match file.body {
                            FileBody::Image { mime, data } => {
                                let format = match mime.as_str() {
                                    "image/jpeg" => ImageFormat::Jpeg,
                                    "image/gif" => ImageFormat::Gif,
                                    "image/webp" => ImageFormat::Webp,
                                    _ => ImageFormat::Png,
                                };
                                Blob::Image(Arc::new(Image::from_bytes(format, data)))
                            }
                            _ => Blob::Failed("Not an image".into()),
                        },
                        Ok(_) => Blob::Failed("Unexpected reply".into()),
                        Err(message) => Blob::Failed(message.into()),
                    };
                    this.blobs.insert(key, blob);
                    this.scroller.update(cx, |s, cx| s.remeasure(cx));
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

/// The thumbnails of the images a work group's calls viewed; `None` when
/// they viewed none.
pub(crate) fn render(this: &ThreadView, weak: &WeakEntity<ThreadView>, calls: &[&Item], theme: &gpui_kit::component::Theme) -> Option<AnyElement> {
    let mut seen: Vec<(ItemId, String)> = Vec::new();
    for item in calls {
        if let ItemBody::Tool(call) = &item.body
            && let Some(path) = viewed_image_path(call)
            && !seen.iter().any(|(_, p)| *p == path)
        {
            seen.push((item.id, path));
        }
    }
    if seen.is_empty() {
        return None;
    }
    let count = seen.len();
    let thumbs = seen.into_iter().map(|(id, path)| {
        let name: SharedString = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_owned().into();
        let (image, failed) = match this.blobs.get(&key(&path)) {
            Some(Blob::Image(image)) => (Some(image.clone()), false),
            Some(Blob::Failed(_)) => (None, true),
            _ => (None, false),
        };
        let open = {
            let (weak, image, name) = (weak.clone(), image.clone(), name.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                if let Some(image) = image.clone() {
                    let _ = weak.update(cx, |this, cx| this.open_image(name.clone(), image, window, cx));
                }
            }
        };
        div()
            .id(SharedString::from(format!("viewed-{}-{}", id.0, name)))
            .size(rems(3.5))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .cursor_pointer()
            .hover(|s| s.border_color(theme.ring))
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx))
            .on_click(open)
            .map(|el| match image {
                Some(image) => el.child(img(image).size_full().object_fit(ObjectFit::Cover)),
                None => el.child(Icon::new(if failed { Lucide::ImageOff } else { Lucide::Image }).small().text_color(theme.muted_foreground)),
            })
    });
    Some(
        v_flex()
            .pl_1()
            .pt_1()
            .gap_1()
            .child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::Images).xsmall())
                    .child(format!("Viewed {count} image{}", if count == 1 { "" } else { "s" })),
            )
            .child(h_flex().gap_1().flex_wrap().children(thumbs))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::viewed_image_path;
    use orbit_proto::*;

    fn read(name: &str, kind: ToolKind, input: &str) -> ToolCall {
        ToolCall {
            call_id: "c".into(),
            kind,
            name: name.into(),
            title: String::new(),
            input: input.into(),
            output: String::new(),
            output_blob: None,
            exit_code: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn reads_of_pictures_are_viewed_images() {
        assert_eq!(viewed_image_path(&read("Read", ToolKind::Read, r#"{"file_path":"/repo/shot.PNG"}"#)).as_deref(), Some("/repo/shot.PNG"));
        assert_eq!(viewed_image_path(&read("view_image", ToolKind::Other, r#"{"path":"ui/mock.webp"}"#)).as_deref(), Some("ui/mock.webp"));
        assert_eq!(viewed_image_path(&read("Read", ToolKind::Read, r#"{"file_path":"/repo/main.rs"}"#)), None);
        assert_eq!(viewed_image_path(&read("Bash", ToolKind::Command, r#"{"command":"cat a.png"}"#)), None);
    }
}
