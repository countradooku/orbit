//! MCP Apps drawn inline under the tool call that made them.
//!
//! When an MCP tool call has finished, the thread asks the engine once for
//! its app (`McpAppCommand::Open`); a tool without one stays a plain step.
//! An app is a card under its step (and under its work group's line while
//! the group is closed): a sandboxed web view ([`orbit_browser::AppFrame`])
//! whose messages go through Orbit's side of the bridge
//! ([`orbit_core::mcp_apps::bridge`]); what it asks of its server goes to the
//! engine (`McpAppCommand::Request`), which reaches only that server.

use std::collections::HashMap;

use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_browser::{AppFrame, AppFrameEvent};
use orbit_core::mcp_apps::app::DEFAULT_HEIGHT;
use orbit_core::mcp_apps::bridge::{Action, Bridge};
use orbit_proto::*;

use super::ThreadView;
use crate::app_state::AppState;
use crate::assets::Lucide;

/// A call's app, as far as the thread knows.
pub(crate) enum AppSlot {
    /// Asked for; no answer yet.
    Loading,
    /// The tool has no app (or its server can't be reached).
    Absent,
    Ready(Entity<AppCard>),
}

/// The app changed its height: its row is measured again.
pub(crate) struct AppResized;

pub(crate) struct AppCard {
    thread: ThreadId,
    call_id: String,
    app: Entity<AppState>,
    bridge: Bridge,
    frame: Entity<AppFrame>,
    height: f32,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AppResized> for AppCard {}

impl AppCard {
    fn new(thread: ThreadId, call_id: String, view: McpAppView, app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dark = cx.theme().mode.is_dark();
        let frame = cx.new(|cx| AppFrame::new(&view.html, window, cx));
        let subscriptions = vec![
            cx.subscribe(&frame, |this, _, event: &AppFrameEvent, cx| {
                let AppFrameEvent::Message(text) = event;
                this.on_message(text, cx);
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
                if let Some(json) = this.bridge.set_dark(dark) {
                    AppFrame::post(&this.frame, &json, cx);
                }
            }),
        ];
        Self { thread, call_id, app, bridge: Bridge::new(view, dark), frame, height: DEFAULT_HEIGHT, _subscriptions: subscriptions }
    }

    pub(crate) fn frame(&self) -> &Entity<AppFrame> {
        &self.frame
    }

    fn on_message(&mut self, text: &str, cx: &mut Context<Self>) {
        for action in self.bridge.on_message(text) {
            match action {
                Action::Post(json) => AppFrame::post(&self.frame, &json, cx),
                Action::OpenLink(url) => cx.open_url(&url),
                Action::Resize(height) => {
                    if (height - self.height).abs() >= 1. {
                        self.height = height;
                        cx.emit(AppResized);
                        cx.notify();
                    }
                }
                Action::Forward { id, method, params } => {
                    let command = Command::McpApp(McpAppCommand::Request {
                        thread: self.thread,
                        call_id: self.call_id.clone(),
                        method,
                        params,
                    });
                    let task = self.app.update(cx, |app, cx| app.call(command, cx));
                    cx.spawn(async move |this, cx| {
                        let outcome = match task.await {
                            Ok(Reply::McpApp(McpAppReply::Result(result))) => Ok(result),
                            Ok(_) => Err("The engine answered something else.".to_owned()),
                            Err(e) => Err(e),
                        };
                        let _ = this.update(cx, |this, cx| {
                            let json = this.bridge.answer(&id, outcome);
                            AppFrame::post(&this.frame, &json, cx);
                        });
                    })
                    .detach();
                }
            }
        }
    }
}

impl Render for AppCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let view = self.bridge.view();
        let name: SharedString = view.title.clone().unwrap_or_else(|| view.tool.clone()).into();
        let server: SharedString = view.server.clone().into();
        let unavailable = self.frame.read(cx).unavailable().cloned();
        v_flex()
            .ml_6()
            .mt_1()
            .mb_2()
            .gap_1()
            .child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::AppWindow).xsmall())
                    .child(name)
                    .child(div().child("·"))
                    .child(server),
            )
            .child(match unavailable {
                Some(reason) => div()
                    .p_3()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(reason)
                    .into_any_element(),
                None => div()
                    .w_full()
                    .h(px(self.height))
                    .rounded(theme.radius)
                    .overflow_hidden()
                    .when(view.prefers_border, |el| el.border_1().border_color(theme.border))
                    .child(self.frame.clone())
                    .into_any_element(),
            })
    }
}

/// Finished MCP tool calls whose app hasn't been asked for yet.
pub(crate) fn unasked(items: &[Item], known: &HashMap<String, AppSlot>) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Tool(call)
                if call.kind == ToolKind::Mcp
                    && call.name.starts_with("mcp__")
                    && item.status == ItemStatus::Done
                    && !known.contains_key(&call.call_id) =>
            {
                Some(call.call_id.clone())
            }
            _ => None,
        })
        .collect()
}

impl ThreadView {
    /// Asks for the apps of finished MCP calls not asked about yet.
    pub(crate) fn request_mcp_apps(&mut self, cx: &mut Context<Self>) {
        let calls = {
            let state = self.app.read(cx).state();
            let Some(timeline) = state.timeline(self.id) else { return };
            unasked(timeline.items(), &self.mcp_apps)
        };
        for call_id in calls {
            self.mcp_apps.insert(call_id.clone(), AppSlot::Loading);
            let command = Command::McpApp(McpAppCommand::Open { thread: self.id, call_id: call_id.clone() });
            let task = self.app.update(cx, |app, cx| app.call(command, cx));
            let window = self.window;
            cx.spawn(async move |this, cx| {
                let view = match task.await {
                    Ok(Reply::McpApp(McpAppReply::App(view))) => Some(*view),
                    Ok(Reply::McpApp(McpAppReply::NoApp(reason))) => {
                        log::debug!("mcp app for {call_id}: {reason}");
                        None
                    }
                    Ok(_) => None,
                    Err(e) => {
                        log::info!("mcp app for {call_id}: {e}");
                        None
                    }
                };
                let _ = cx.update_window(window, |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.show_mcp_app(call_id, view, window, cx));
                });
            })
            .detach();
        }
    }

    fn show_mcp_app(&mut self, call_id: String, view: Option<McpAppView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = view else {
            self.mcp_apps.insert(call_id, AppSlot::Absent);
            return;
        };
        let (thread, app) = (self.id, self.app.clone());
        let card = cx.new(|cx| AppCard::new(thread, call_id.clone(), view, app, window, cx));
        self._subscriptions.push(cx.subscribe(&card, |this, _, _: &AppResized, cx| this.remeasure_all(cx)));
        self.mcp_apps.insert(call_id, AppSlot::Ready(card));
        self.remeasure_all(cx);
    }

    /// The row heights changed (an app appeared or resized).
    fn remeasure_all(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows.len();
        self.scroller.update(cx, |scroller, cx| {
            let _ = scroller.remeasure_items(0..rows, cx);
        });
        cx.notify();
    }

    /// The app of a call, when it has one to draw.
    pub(crate) fn mcp_app(&self, call_id: &str) -> Option<Entity<AppCard>> {
        match self.mcp_apps.get(call_id) {
            Some(AppSlot::Ready(card)) => Some(card.clone()),
            _ => None,
        }
    }

    /// Every app frame, to hide before the timeline draws the visible ones.
    pub(crate) fn mcp_app_frames(&self, cx: &App) -> Vec<Entity<AppFrame>> {
        self.mcp_apps
            .values()
            .filter_map(|slot| match slot {
                AppSlot::Ready(card) => Some(card.read(cx).frame().clone()),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{AppSlot, unasked};
    use orbit_proto::*;
    use std::collections::HashMap;

    fn tool(call_id: &str, kind: ToolKind, name: &str, status: ItemStatus) -> Item {
        Item {
            id: ItemId::new(),
            turn: 1,
            status,
            body: ItemBody::Tool(ToolCall {
                call_id: call_id.into(),
                kind,
                name: name.into(),
                title: String::new(),
                input: String::new(),
                output: String::new(),
                output_blob: None,
                exit_code: None,
                files: vec![],
            }),
        }
    }

    #[test]
    fn only_finished_mcp_calls_are_asked_about_once() {
        let items = vec![
            tool("a", ToolKind::Mcp, "mcp__charts__plot", ItemStatus::Done),
            tool("b", ToolKind::Mcp, "mcp__charts__plot", ItemStatus::Streaming),
            tool("c", ToolKind::Command, "Bash", ItemStatus::Done),
            tool("d", ToolKind::Mcp, "mcp__charts__plot", ItemStatus::Done),
        ];
        let mut known = HashMap::new();
        known.insert("d".to_owned(), AppSlot::Absent);
        assert_eq!(unasked(&items, &known), ["a"]);
    }
}
