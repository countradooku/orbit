//! The side chat panel: `/side` or `/btw` in a thread's composer asks a
//! question beside the thread (`Command::StartSideChat` in the engine): a
//! hidden child thread that knows the conversation, works in the same
//! folder with the same agent and access level, and never touches the
//! thread's own session. Its answer shows here, at the thread's right, with
//! a composer of its own for follow-ups; the thread keeps working.
//!
//! The panel opens by itself when a side chat starts from this thread
//! (`/side` with no question opens an empty one to ask in), again from the
//! thread menu ("Show side chat"), and from the Inbox on a side chat that
//! waits for an answer. Closing it keeps a chat something was said in; an
//! empty one is deleted. Side threads stay out of every list (sidebar,
//! Fleet, palette, search): they belong to their parent. Only their
//! requests show in the Inbox and notify, labelled with the parent's title.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::composer::{Composer, ComposerEvent};
use crate::ui;
use crate::ui::NamedTooltip as _;

/// A side chat started this recently opens its panel by itself.
const FRESH_MS: u64 = 30_000;

/// Parents whose panel should show, with the side chat to show (`None`:
/// the latest), for the thread menu's "Show side chat" and the Inbox.
#[derive(Default)]
struct ShowRequests(HashMap<ThreadId, Option<ThreadId>>);

impl Global for ShowRequests {}

/// Shows `parent`'s latest side chat in its panel.
pub fn show(parent: ThreadId, cx: &mut App) {
    cx.default_global::<ShowRequests>().0.insert(parent, None);
    cx.refresh_windows();
}

/// Shows side chat `chat` in `parent`'s panel, now or when the parent's
/// view opens.
pub fn show_chat(parent: ThreadId, chat: ThreadId, cx: &mut App) {
    cx.default_global::<ShowRequests>().0.insert(parent, Some(chat));
    cx.refresh_windows();
}

/// The side chats of `parent`, newest first.
fn chats(parent: ThreadId, state: &orbit_net::state::ClientState) -> Vec<&Thread> {
    let mut out: Vec<&Thread> = state.threads.values().filter(|t| t.side && t.parent == Some(parent)).collect();
    out.sort_by_key(|t| std::cmp::Reverse(t.created_ms));
    out
}

/// What the panel asks of its thread's view.
pub enum SideEvent {
    /// "Add to chat": the side chat becomes context in the thread's
    /// composer, a digest its agent reads.
    AddToChat { chat: ThreadId, title: String },
}

impl EventEmitter<SideEvent> for SidePanel {}

pub struct SidePanel {
    parent: ThreadId,
    app: Entity<AppState>,
    /// The side chat shown, with its composer.
    chat: Option<(ThreadId, Entity<Composer>)>,
    /// The shown chat's composer events; replaced with the chat.
    _composer_events: Option<Subscription>,
    open: bool,
    /// Side chats this panel has seen, so only new ones open it.
    known: HashSet<ThreadId>,
    scroll: ScrollHandle,
    /// The side chat whose earlier turns were asked for (a thread opens
    /// with its newest page; the panel shows all of a side chat), and the
    /// read on its way.
    paged: Option<ThreadId>,
    _paging: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl SidePanel {
    pub fn new(parent: ThreadId, app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let known = chats(parent, app.read(cx).state()).into_iter().map(|t| t.id).collect();
        let subscriptions = vec![
            cx.observe_in(&app, window, |this, _, window, cx| this.sync(window, cx)),
            cx.observe_global_in::<ShowRequests>(window, |this, window, cx| this.take_request(window, cx)),
            cx.on_release(|this, cx| {
                if let Some((id, _)) = this.chat.take() {
                    this.app.update(cx, |app, _| app.release_timeline(id));
                    // The thread's view went: an empty chat goes with it.
                    close_side_chat(&this.app, id, cx);
                }
            }),
        ];
        let mut panel = Self {
            parent,
            app,
            chat: None,
            _composer_events: None,
            open: false,
            known,
            scroll: ScrollHandle::new(),
            paged: None,
            _paging: Task::ready(()),
            _subscriptions: subscriptions,
        };
        // A request made before this thread's view opened (the Inbox opens
        // the parent, then its side chat).
        panel.take_request(window, cx);
        // Debug builds: `ORBIT_DEBUG_SIDE=1` shows the latest side chat (screenshots).
        if cfg!(debug_assertions) && std::env::var("ORBIT_DEBUG_SIDE").is_ok() {
            panel.open_latest(window, cx);
        }
        panel
    }

    /// Shows what [`show`] or [`show_chat`] asked of this panel, once.
    fn take_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = cx.try_global::<ShowRequests>().and_then(|r| r.0.get(&self.parent).copied()) else { return };
        cx.global_mut::<ShowRequests>().0.remove(&self.parent);
        let known = request.filter(|id| chats(self.parent, self.app.read(cx).state()).iter().any(|t| t.id == *id));
        match known {
            Some(id) => self.show_chat(id, window, cx),
            None => self.open_latest(window, cx),
        }
    }

    /// A side chat longer than a page reads its earlier turns, once.
    fn read_earlier(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.chat.as_ref().map(|(id, _)| *id) else { return };
        if self.paged == Some(id) || !self.app.read(cx).state().timeline(id).is_some_and(|t| t.earlier().is_some()) {
            return;
        }
        self.paged = Some(id);
        let read = self.app.update(cx, |app, cx| app.load_earlier(id, Reach::All, cx));
        self._paging = cx.spawn(async move |_, _| {
            if let Err(err) = read.await {
                log::warn!("couldn’t read a side chat’s earlier turns: {err}");
            }
        });
    }

    /// A new side chat of this thread opens the panel on it.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_earlier(cx);
        let now = now_ms();
        let state = self.app.read(cx).state();
        let fresh = chats(self.parent, state)
            .into_iter()
            .find(|t| !self.known.contains(&t.id) && now.saturating_sub(t.created_ms) < FRESH_MS)
            .map(|t| t.id);
        let all: Vec<ThreadId> = chats(self.parent, state).into_iter().map(|t| t.id).collect();
        self.known.extend(all.iter().copied());
        if let Some(id) = fresh {
            self.show_chat(id, window, cx);
        } else if self.chat.as_ref().is_some_and(|(id, _)| !all.contains(id)) {
            // Deleted with its parent.
            self.close(cx);
        }
    }

    fn open_latest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let latest = chats(self.parent, self.app.read(cx).state()).first().map(|t| t.id);
        if let Some(id) = latest {
            self.show_chat(id, window, cx);
        }
    }

    /// The thread shown, while the panel is open.
    pub fn shown(&self) -> Option<ThreadId> {
        self.chat.as_ref().filter(|_| self.open).map(|(id, _)| *id)
    }

    /// Shows thread `id` (a side chat, or any linked thread) with its
    /// composer.
    pub fn show_thread(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.show_chat(id, window, cx);
    }

    /// Its tab closed: stop showing `id`.
    pub fn let_go(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if self.chat.as_ref().is_some_and(|(shown, _)| *shown == id) {
            self.close(cx);
        }
    }

    fn show_chat(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        if self.chat.as_ref().is_some_and(|(shown, _)| *shown == id) {
            cx.notify();
            return;
        }
        if let Some((old, _)) = self.chat.take() {
            self.app.update(cx, |app, _| app.release_timeline(old));
            close_side_chat(&self.app, old, cx);
        }
        self.app.update(cx, |app, cx| app.retain_timeline(id, cx));
        let config = self.app.read(cx).state().threads.get(&id).map(|t| t.config.clone()).unwrap_or_default();
        let app = self.app.clone();
        let composer = cx.new(|cx| Composer::for_thread(id, app, config, window, cx));
        let sub = cx.subscribe_in(&composer, window, move |this, _, event: &ComposerEvent, window, cx| {
            let command = match event {
                ComposerEvent::Submit { text, attachments, steer, .. } => {
                    Command::Send { thread: id, text: text.clone(), attachments: attachments.clone(), steer: *steer }
                }
                ComposerEvent::Stop => Command::Interrupt { thread: id },
                ComposerEvent::ConfigChanged(config) => {
                    Command::UpdateThread { id, patch: ThreadPatch { config: Some(config.clone()), ..Default::default() } }
                }
                // A side chat has no citations of its own.
                ComposerEvent::RevealItem(_) => return,
            };
            this.app.update(cx, |app, cx| app.run(command, window, cx));
            this.scroll.scroll_to_bottom();
        });
        self._composer_events = Some(sub);
        // An empty chat is there to be asked in.
        if self.app.read(cx).state().threads.get(&id).is_some_and(|t| t.turns == 0) {
            Composer::focus(&composer, window, cx);
        }
        self.chat = Some((id, composer));
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self._composer_events = None;
        if let Some((id, _)) = self.chat.take() {
            self.app.update(cx, |app, _| app.release_timeline(id));
            close_side_chat(&self.app, id, cx);
        }
        cx.notify();
    }

    fn render_item(&self, item: &Item, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let el = match &item.body {
            ItemBody::User(message) if !message.text.trim().is_empty() => h_flex()
                .justify_end()
                .child(
                    div()
                        .max_w(rems(18.))
                        .px_3()
                        .py_1p5()
                        .rounded(theme.radius_lg)
                        .bg(theme.muted)
                        .text_sm()
                        .child(message.text.trim().to_owned()),
                )
                .into_any_element(),
            ItemBody::Assistant { text } if !text.trim().is_empty() => div()
                .text_sm()
                .child(TextView::markdown(ElementId::NamedInteger("side-md".into(), item.id.0), text.clone()).selectable(true))
                .into_any_element(),
            ItemBody::Tool(call) => h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Wrench).xsmall())
                .child(div().min_w_0().truncate().child(if call.title.is_empty() { call.name.clone() } else { call.title.clone() }))
                .into_any_element(),
            ItemBody::Notice { text, .. } => {
                div().text_xs().text_color(theme.muted_foreground).child(text.clone()).into_any_element()
            }
            _ => return None,
        };
        Some(el)
    }

    /// The pending request of the side chat, with its answers.
    fn render_request(&self, thread: &Thread, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = thread.pending.first()?;
        let theme = cx.theme().clone();
        let (thread_id, request) = (thread.id, pending.request.id);
        let decide = |id: &'static str, label: &'static str, decision: Decision| {
            let app = self.app.clone();
            Button::new(id).xsmall().label(label).on_click(move |_, window, cx| {
                let decision = decision.clone();
                app.update(cx, |app, cx| app.run(Command::Resolve { thread: thread_id, request, decision }, window, cx));
            })
        };
        let buttons = match &pending.request.kind {
            RequestKind::Question { .. } => None,
            _ => Some(
                h_flex()
                    .gap_1()
                    .child(decide("side-allow", "Allow", Decision::Allow).primary())
                    .child(decide("side-deny", "Deny", Decision::Deny { feedback: String::new() }).outline()),
            ),
        };
        let line = match &pending.request.kind {
            RequestKind::Question { question, .. } => crate::inbox::clip(question, 240),
            kind => ui::request_line(kind),
        };
        Some(
            v_flex()
                .gap_1p5()
                .p_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.warning.opacity(0.5))
                .text_sm()
                .child(line)
                .children(buttons)
                .into_any_element(),
        )
    }
}

/// The panel let go of side chat `id`: the engine deletes it if nothing was
/// said in it ([`Command::CloseSideChat`]). Its own rule decides, so a chat
/// whose first message is on its way is kept.
fn close_side_chat(app: &Entity<AppState>, id: ThreadId, cx: &mut App) {
    if !app.read(cx).state().threads.get(&id).is_some_and(|t| t.side && t.turns == 0) {
        return;
    }
    let task = app.update(cx, |app, cx| app.call(Command::CloseSideChat { thread: id }, cx));
    cx.spawn(async move |_| {
        if let Err(err) = task.await {
            log::debug!("closing side chat {id}: {err}");
        }
    })
    .detach();
}

impl Render for SidePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((id, composer)) = self.chat.clone().filter(|_| self.open) else { return div().into_any_element() };
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let Some(thread) = state.threads.get(&id).cloned() else { return div().into_any_element() };
        let timeline: Vec<Item> = state.timeline(id).map(|t| t.items().to_vec()).unwrap_or_default();
        let count = chats(self.parent, state).len();
        let is_side = thread.side && thread.parent == Some(self.parent);
        let items: Vec<AnyElement> = timeline.iter().filter_map(|item| self.render_item(item, cx)).collect();
        let working = thread.status.is_busy();
        let empty = thread.turns == 0 && !working;
        let request = self.render_request(&thread, cx);
        let add = is_side && thread.turns > 0;
        let (chat_id, chat_title) = (thread.id, crate::thread::display_title(&thread).to_owned());
        v_flex()
            .id("side-chat")
            .size_full()
            .bg(theme.background)
            .child(
                h_flex()
                    .h_10()
                    .px_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(Icon::new(Lucide::MessagesSquare).small().text_color(theme.muted_foreground))
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(if is_side { "Side chat" } else { "Thread" }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if is_side && count > 1 {
                                format!("{} · {count} side chats", crate::thread::display_title(&thread))
                            } else {
                                crate::thread::display_title(&thread).to_owned()
                            }),
                    )
                    // The side chat's conversation, as context the thread's
                    // agent reads (also `@` in the thread's composer).
                    .when(add, |el| {
                        el.child(
                            Button::new("side-add-to-chat")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Plus)
                                .label("Add to chat")
                                .tooltip("Add this side chat to the thread’s next message")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(SideEvent::AddToChat { chat: chat_id, title: chat_title.clone() })
                                })),
                        )
                    })
                    .child(
                        Button::new("side-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .named_tooltip(if !is_side {
                                "Close"
                            } else if empty {
                                "Close (nothing was asked, so the chat is deleted)"
                            } else {
                                "Close (the chat is kept: Show side chat brings it back)"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
            .child(
                div()
                    .id("side-messages")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        v_flex()
                            .p_3()
                            .gap_3()
                            .when(empty && is_side, |el| {
                                el.child(
                                    div()
                                        .pt_2()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child("Ask about this thread without adding to it. The agent knows the conversation so far."),
                                )
                            })
                            .children(items)
                            .children(request)
                            .when(working, |el| {
                                el.child(
                                    h_flex()
                                        .gap_1p5()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(ui::SpinningIcon::new(
                                            "side-working",
                                            Icon::new(IconName::LoaderCircle).xsmall(),
                                            Duration::from_millis(1200),
                                        ))
                                        .child("Working…"),
                                )
                            }),
                    ),
            )
            .child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(composer)
                    .child(
                        div()
                            .px_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if is_side {
                                "Same folder, agent and access as the thread; the thread keeps going."
                            } else {
                                "Messages go to this thread; yours keeps going."
                            }),
                    ),
            )
            .into_any_element()
    }
}
