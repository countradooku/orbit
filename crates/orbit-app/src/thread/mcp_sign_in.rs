//! MCP servers that wait for a sign-in, as banners on the composer's top
//! edge: one per server, with the step that moves it on.
//!
//! * Needs a sign-in (or the last try failed): Sign in, Dismiss.
//! * The page is ready: Open sign-in page (the browser), Copy link (for a
//!   browser on another device), and a field for the address the browser
//!   ended on after approving, with Finish.
//! * Asking the agent, finishing: what Orbit waits for.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::assets::Lucide;

/// The open "paste the address" field, for one server's sign-in.
pub(crate) struct PasteField {
    server: String,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// What a sign-in banner says.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Copy {
    pub title: String,
    pub detail: Option<String>,
}

pub(crate) fn copy(sign_in: &McpSignIn) -> Copy {
    let server = &sign_in.server;
    let (title, detail) = match &sign_in.state {
        McpSignInState::Needed => (
            format!("The MCP server {server} needs a sign-in"),
            Some("The agent can’t use its tools until you sign in.".to_owned()),
        ),
        McpSignInState::Starting => (format!("Asking the agent for {server}’s sign-in page…"), None),
        McpSignInState::Open { .. } => (
            format!("Sign in to {server}"),
            Some("Approve in your browser, then paste the address the browser ended on (it may say it can’t be reached).".to_owned()),
        ),
        McpSignInState::Finishing => (format!("Finishing the sign-in to {server}…"), None),
        McpSignInState::Failed { message } => (format!("Signing in to {server} didn’t work"), Some(message.clone())),
    };
    Copy { title, detail }
}

impl ThreadView {
    fn mcp_sign_ins(&self, cx: &App) -> Vec<McpSignIn> {
        self.app.read(cx).state().live.get(&self.id).map(|l| l.mcp_sign_ins.clone()).unwrap_or_default()
    }

    fn mcp_step(&mut self, server: String, step: McpSignInStep, window: &mut Window, cx: &mut Context<Self>) {
        let thread = self.id;
        self.app.update(cx, |app, cx| app.run(Command::McpSignIn { thread, server, step }, window, cx));
    }

    fn finish_mcp_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = &self.mcp_paste else { return };
        let callback_url = field.input.read(cx).value().trim().to_owned();
        if callback_url.is_empty() {
            return;
        }
        let server = field.server.clone();
        field.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.mcp_step(server, McpSignInStep::Finish { callback_url }, window, cx);
    }

    /// The paste field for the server whose sign-in page is open, made
    /// once per sign-in.
    fn paste_field(&mut self, server: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(field) = self.mcp_paste.as_ref().filter(|f| f.server == server) {
            return field.input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("http://localhost:…/callback?code=…"));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.finish_mcp_sign_in(window, cx);
            }
        });
        self.mcp_paste = Some(PasteField { server: server.to_owned(), input: input.clone(), _subscription: subscription });
        input
    }

    pub(crate) fn render_mcp_sign_ins(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sign_ins = self.mcp_sign_ins(cx);
        if !sign_ins.iter().any(|s| self.mcp_paste.as_ref().is_some_and(|f| f.server == s.server && matches!(s.state, McpSignInState::Open { .. }))) {
            self.mcp_paste = None;
        }
        let theme = cx.theme().clone();
        let mut out = Vec::new();
        for (i, sign_in) in sign_ins.into_iter().enumerate() {
            let Copy { title, detail } = copy(&sign_in);
            let server = sign_in.server.clone();
            let color = if matches!(sign_in.state, McpSignInState::Failed { .. }) { theme.danger } else { theme.warning };
            let mut banner = crate::composer::Banner::new(SharedString::from(format!("mcp-sign-in-{server}")), Lucide::KeyRound, color)
                .title(title);
            if let Some(detail) = detail {
                banner = banner.detail(detail);
            }
            let id = |name: &str| SharedString::from(format!("mcp-{name}-{i}"));
            let actions = match &sign_in.state {
                McpSignInState::Needed | McpSignInState::Failed { .. } => {
                    let (dismiss, start) = (server.clone(), server.clone());
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new(id("dismiss"))
                                .small()
                                .ghost()
                                .label("Dismiss")
                                .tooltip("Hide this until the agent reports the server again")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.mcp_step(dismiss.clone(), McpSignInStep::Dismiss, window, cx)
                                })),
                        )
                        .child(
                            Button::new(id("start"))
                                .small()
                                .primary()
                                .icon(Lucide::KeyRound)
                                .label(if matches!(sign_in.state, McpSignInState::Failed { .. }) { "Try again" } else { "Sign in" })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.mcp_step(start.clone(), McpSignInStep::Start, window, cx)
                                })),
                        )
                        .into_any_element()
                }
                McpSignInState::Open { url } => {
                    let input = self.paste_field(&server, window, cx);
                    let open = url.clone();
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .justify_end()
                        .child(
                            Button::new(id("open"))
                                .small()
                                .outline()
                                .icon(IconName::ExternalLink)
                                .label("Open sign-in page")
                                .on_click(move |_, _, cx| cx.open_url(&open)),
                        )
                        .child(Clipboard::new(id("copy")).value(url.clone()))
                        .child(div().w(rems(16.)).child(Input::new(&input).small()))
                        .child(
                            Button::new(id("finish"))
                                .small()
                                .primary()
                                .label("Finish")
                                .on_click(cx.listener(|this, _, window, cx| this.finish_mcp_sign_in(window, cx))),
                        )
                        .into_any_element()
                }
                McpSignInState::Starting | McpSignInState::Finishing => div().into_any_element(),
            };
            out.push(banner.action(actions).into_any_element());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::copy;
    use orbit_proto::*;

    #[test]
    fn each_state_says_what_happens_next() {
        let at = |state| copy(&McpSignIn { server: "linear".into(), state });
        assert_eq!(at(McpSignInState::Needed).title, "The MCP server linear needs a sign-in");
        assert!(at(McpSignInState::Open { url: "https://a".into() }).detail.unwrap().contains("paste the address"));
        let failed = at(McpSignInState::Failed { message: "Start again.".into() });
        assert_eq!(failed.detail.as_deref(), Some("Start again."));
        assert!(at(McpSignInState::Finishing).title.starts_with("Finishing"));
        assert!(at(McpSignInState::Starting).detail.is_none());
    }
}
