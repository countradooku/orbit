//! What the agent hands the user with Orbit's own tools, and pages it
//! draws: a message (`send_to_user`), files (`send_attachments`), a visual
//! reply (`render_html`) and an MCP App a tool returned.
//!
//! Pages open in the preview beside the thread, sandboxed: they are written
//! to a private folder with a content security policy that allows nothing
//! from the network and no other page, so a page can draw and run its own
//! script but can't reach the host or send anything anywhere.

use gpui_kit::component::button::Button;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use super::attachments::{Blob, is_image};
use crate::assets::Lucide;
use crate::format;

/// The policy every sandboxed page gets: its own inline script and style,
/// pictures from inside it, nothing from anywhere else.
const SANDBOX_POLICY: &str =
    "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:";

/// `html` with the sandbox policy put first in its head, so it applies
/// before anything in the page loads.
pub fn sandboxed(html: &str) -> String {
    let meta = format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{SANDBOX_POLICY}\">");
    let lower = html.to_ascii_lowercase();
    if let Some(head) = lower.find("<head")
        && let Some(end) = lower[head..].find('>')
    {
        let at = head + end + 1;
        return format!("{}{meta}{}", &html[..at], &html[at..]);
    }
    format!("<!doctype html><html><head>{meta}</head><body>{html}</body></html>")
}

/// An MCP App a tool returned: its `ui://` address and its page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpApp {
    pub uri: String,
    pub html: String,
}

/// The MCP App in a tool's output: an embedded resource whose address is
/// `ui://…` and whose content is HTML (MCP Apps, SEP-1865).
pub fn mcp_app(output: &str) -> Option<McpApp> {
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
    let text = output.trim();
    if !text.contains("ui://") {
        return None;
    }
    let value: sonic_rs::Value = sonic_rs::from_str(text).ok()?;
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        if let Some(uri) = v.get("uri").and_then(|u| u.as_str()).filter(|u| u.starts_with("ui://")) {
            let mime = v.get("mimeType").and_then(|m| m.as_str()).unwrap_or("text/html");
            if let Some(html) = v.get("text").and_then(|t| t.as_str()).filter(|_| mime.contains("html")) {
                return Some(McpApp { uri: uri.to_owned(), html: html.to_owned() });
            }
        }
        if let Some(array) = v.as_array() {
            stack.extend(array.iter().cloned());
        } else if let Some(object) = v.as_object() {
            stack.extend(object.iter().map(|(_, v)| v.clone()));
        }
    }
    None
}

/// Writes a sandboxed page to this computer's private folder for pages and
/// returns its address.
fn write_page(key: &str, html: &str) -> std::io::Result<orbit_browser::Url> {
    let dir = std::env::temp_dir().join(format!("orbit-pages-{}", whoami()));
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let name: String = key.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(80).collect();
    let path = dir.join(format!("{name}.html"));
    std::fs::write(&path, sandboxed(html))?;
    orbit_browser::Url::from_file_path(&path).map_err(|_| std::io::Error::other("not an absolute path"))
}

fn whoami() -> String {
    std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default()
}

impl ThreadView {
    /// Opens a page the agent sent (a stored blob) in the preview.
    pub(crate) fn open_page(&mut self, page: Attachment, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.app.update(cx, |app, cx| app.call(Command::ReadBlob { hash: page.hash.clone() }, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Reply::Bytes(bytes)) => this.show_page(&page.hash, &String::from_utf8_lossy(&bytes), window, cx),
                Ok(_) => {}
                Err(message) => window.push_notification(gpui_kit::component::notification::Notification::error(message).title("Couldn’t read the page"), cx),
            });
        })
        .detach();
    }

    /// Shows `html` sandboxed in the preview beside the thread.
    pub(crate) fn show_page(&mut self, key: &str, html: &str, window: &mut Window, cx: &mut Context<Self>) {
        match write_page(key, html) {
            Ok(url) => self.open_preview(url, window, cx),
            Err(err) => window.push_notification(gpui_kit::component::notification::Notification::error(err.to_string()).title("Couldn’t open the page"), cx),
        }
    }
}

/// A delivery row.
pub(crate) fn render(this: &ThreadView, weak: &WeakEntity<ThreadView>, item: &Item, delivery: &Delivery, theme: &gpui_kit::component::Theme) -> AnyElement {
    let label = |icon: Lucide, text: String| {
        h_flex()
            .gap_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(icon).xsmall())
            .child(div().min_w_0().truncate().child(text))
    };
    match delivery.kind {
        DeliveryKind::Message => v_flex()
            .pt_3()
            .gap_1()
            .child(label(Lucide::Send, "Sent to you by the agent".into()))
            .child(div().text_sm().child(TextView::markdown(("delivery-md", item.id.0), delivery.text.clone()).selectable(true)))
            .into_any_element(),
        DeliveryKind::Files => {
            let what = if delivery.title.is_empty() {
                format!("The agent sent {} file{}", delivery.attachments.len(), if delivery.attachments.len() == 1 { "" } else { "s" })
            } else {
                format!("The agent sent: {}", delivery.title)
            };
            let mut row = h_flex().gap_1().flex_wrap();
            for a in &delivery.attachments {
                let open = {
                    let (weak, a) = (weak.clone(), a.clone());
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        let _ = weak.update(cx, |this, cx| this.open_attachment(a.clone(), window, cx));
                    }
                };
                let id = SharedString::from(format!("delivery-{}-{}", item.id.0, a.hash));
                row = row.child(if is_image(a) {
                    let thumb: AnyElement = match this.blobs.get(&a.hash) {
                        Some(Blob::Image(image)) => img(image.clone()).size_full().object_fit(ObjectFit::Cover).into_any_element(),
                        _ => Icon::new(Lucide::Image).small().text_color(theme.muted_foreground).into_any_element(),
                    };
                    div()
                        .id(id)
                        .size(rems(5.))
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
                        .on_click(open)
                        .child(thumb)
                        .into_any_element()
                } else {
                    Button::new(id)
                        .outline()
                        .small()
                        .icon(Lucide::Paperclip)
                        .label(format!("{} · {}", a.name, format::bytes(a.size)))
                        .tooltip(format!("Open {}", a.name))
                        .on_click(open)
                        .into_any_element()
                });
            }
            v_flex().pt_3().gap_1p5().child(label(Lucide::Paperclip, what)).child(row).into_any_element()
        }
        DeliveryKind::Html => {
            let page = delivery.attachments.first().cloned();
            page_card(("delivery-page", item.id.0), "Visual reply", &delivery.title, theme, {
                let weak = weak.clone();
                move |window: &mut Window, cx: &mut App| {
                    if let Some(page) = page.clone() {
                        let _ = weak.update(cx, |this, cx| this.open_page(page, window, cx));
                    }
                }
            })
        }
    }
}

/// A card for a page (a visual reply, an MCP App) with Open.
pub(crate) fn page_card(
    id: impl Into<ElementId>,
    kind: &'static str,
    title: &str,
    theme: &gpui_kit::component::Theme,
    open: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = id.into();
    h_flex()
        .id(id.clone())
        .mt_2()
        .p_2()
        .gap_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.group_box)
        .child(Icon::new(Lucide::AppWindow).small().text_color(theme.muted_foreground))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_xs().text_color(theme.muted_foreground).child(kind))
                .child(div().text_sm().truncate().child(if title.is_empty() { "Untitled page".to_owned() } else { title.to_owned() })),
        )
        .child(
            Button::new(ElementId::NamedChild(std::sync::Arc::new(id), "open".into()))
                .small()
                .outline()
                .icon(Lucide::AppWindow)
                .label("Open")
                .tooltip("Opens beside the thread, sandboxed: no network, nothing from this computer")
                .on_click(move |_, window, cx| open(window, cx)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{mcp_app, sandboxed};

    #[test]
    fn pages_get_the_policy_first_in_their_head() {
        let page = sandboxed("<html><head><title>x</title></head><body>hi</body></html>");
        assert!(page.starts_with("<html><head><meta http-equiv=\"Content-Security-Policy\""));
        assert!(page.contains("default-src 'none'"));
        let bare = sandboxed("<h1>Load</h1>");
        assert!(bare.starts_with("<!doctype html><html><head><meta"));
        assert!(bare.ends_with("<body><h1>Load</h1></body></html>"));
    }

    #[test]
    fn an_mcp_app_is_found_in_a_tools_output() {
        let output = r#"[{"type":"text","text":"Here is the chart"},{"type":"resource","resource":{"uri":"ui://charts/load","mimeType":"text/html;profile=mcp-app","text":"<div id=chart></div>"}}]"#;
        let app = mcp_app(output).unwrap();
        assert_eq!(app.uri, "ui://charts/load");
        assert_eq!(app.html, "<div id=chart></div>");
        assert_eq!(mcp_app(r#"{"uri":"file:///a","text":"<p>"}"#), None);
        assert_eq!(mcp_app("plain output"), None);
    }
}
