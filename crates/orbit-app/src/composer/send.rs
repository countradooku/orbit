//! What sending does: the keys (Settings › Composer's send key), and the
//! primary button, whose icon says what a click will do and changes while
//! the modifier is held.
//!
//! * **Enter, Ctrl+Enter, or Ctrl+Enter once it has several lines.** The
//!   send key comes from the setting; the other Enter starts a new line.
//! * **While a turn runs** sending queues or steers (Settings › Composer);
//!   Ctrl with the send key or a click does the other.
//! * **On a draft** (Home) Ctrl+Enter (or Ctrl+Alt+Enter with any send key)
//!   starts the thread in the background and leaves a fresh draft with the
//!   same workspace choices.
//! * **Stop** is red, says "Stopping…" until the turn ends, and stays next to
//!   Send while you type.

use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon, IconName, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::{Composer, ComposerEvent, SendAndNewThread, SendBackground};
use crate::assets::Lucide;
use crate::{settings, t};

/// What a send key asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Intent {
    /// The send key: send, or queue or steer as the follow-up setting says.
    Send,
    /// The other follow-up while a turn runs.
    Alternate,
    /// A draft started without leaving it.
    Background,
}

/// Whether `text` needs the modifier to send under `submit`.
pub(super) fn needs_modifier(submit: SubmitKey, text: &str) -> bool {
    match submit {
        SubmitKey::Enter => false,
        SubmitKey::ModEnter => true,
        SubmitKey::ModEnterMultiline => text.contains('\n'),
    }
}

/// What Enter does in the text field (`secondary`: Ctrl, or Cmd on macOS).
/// `None` is a new line (the field inserts it) or a key another action
/// owns (Ctrl+Shift+Enter is `SendAlternate` when the send key needs Ctrl).
pub(super) fn on_enter(submit: SubmitKey, text: &str, shift: bool, secondary: bool, draft: bool) -> Option<Intent> {
    let needs = needs_modifier(submit, text);
    match (secondary, shift) {
        (false, false) => (!needs).then_some(Intent::Send),
        (false, true) => None,
        (true, false) if needs => Some(Intent::Send),
        (true, true) if needs => None,
        (true, _) if draft => Some(Intent::Background),
        (true, _) => Some(Intent::Alternate),
    }
}

/// What the primary button does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Primary {
    Send,
    Queue,
    Steer,
    Background,
    /// Send what a Stop or a restart held.
    Resume,
    /// Decline the pending approval, with the message as the reason.
    Deny,
    /// Save the queued message being edited.
    SaveEdit,
}

/// What the composer holds that decides [`Primary`].
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Situation {
    pub has_content: bool,
    pub running: bool,
    pub held: bool,
    pub editing_queued: bool,
    pub approval_pending: bool,
    pub draft: bool,
    pub steer_by_default: bool,
    /// The message opens with one of the agent's own commands, which waits
    /// for the turn instead of steering it.
    pub agent_command: bool,
}

/// The primary action, with the modifier held (`secondary`) or not.
pub(super) fn primary(s: Situation, secondary: bool) -> Primary {
    if s.editing_queued {
        Primary::SaveEdit
    } else if !s.has_content && s.held {
        Primary::Resume
    } else if s.approval_pending && s.has_content && !secondary {
        Primary::Deny
    } else if s.running {
        if s.steer_by_default != secondary && !s.agent_command { Primary::Steer } else { Primary::Queue }
    } else if s.draft && secondary {
        Primary::Background
    } else {
        Primary::Send
    }
}

impl Primary {
    fn icon(self) -> Icon {
        match self {
            Primary::Send => Icon::new(IconName::ArrowUp),
            Primary::Queue => Icon::new(Lucide::ListPlus),
            Primary::Steer => Icon::new(Lucide::CornerUpRight),
            Primary::Background => Icon::new(Lucide::SendToBack),
            Primary::Resume => Icon::new(Lucide::Play),
            Primary::Deny => Icon::new(Lucide::MessageSquareX),
            Primary::SaveEdit => Icon::new(IconName::Check),
        }
    }

    /// The button's name, as its tooltip and accessible label say it.
    pub(super) fn label(self) -> &'static str {
        match self {
            Primary::Send => t!("composer.send"),
            Primary::Queue => t!("composer.queue_message"),
            Primary::Steer => t!("composer.steer"),
            Primary::Background => t!("composer.background"),
            Primary::Resume => t!("composer.resume"),
            Primary::Deny => t!("composer.deny"),
            Primary::SaveEdit => t!("composer.save_edit"),
        }
    }
}

impl Composer {
    pub(super) fn situation(&self, cx: &App) -> Situation {
        let held = self.thread_id().is_some_and(|id| {
            self.app.read(cx).state().live.get(&id).is_some_and(|l| l.queue_held) && !self.queued(cx).is_empty()
        });
        Situation {
            has_content: self.has_text || !self.attachments.is_empty(),
            running: self.running,
            held,
            editing_queued: self.queue_edit.is_some(),
            approval_pending: self.attachments.is_empty() && self.pending_approval(cx).is_some(),
            draft: self.thread_id().is_none(),
            steer_by_default: settings::get(cx).composer.follow_up == FollowUp::Steer,
            agent_command: self.running && self.opens_with_agent_command(cx),
        }
    }

    /// Whether the text opens with one of the agent's own commands; the
    /// host queues those behind a running turn instead of steering it.
    pub(super) fn opens_with_agent_command(&self, cx: &App) -> bool {
        let text = self.input.read(cx).value();
        self.app.read(cx).state().provider_for(&self.config).is_some_and(|p| SlashCommand::opens(&text, &p.slash_commands))
    }

    /// Runs the primary action as a click does; `secondary` is the
    /// modifier held with the click.
    fn press_primary(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        match primary(self.situation(cx), secondary) {
            Primary::SaveEdit => self.save_queue_edit(window, cx),
            Primary::Resume => self.resume_queue(window, cx),
            Primary::Deny => self.deny_with_feedback(window, cx),
            Primary::Background => self.submit_background(window, cx),
            // While a turn runs, the click's modifier picks the other
            // follow-up, as the key does.
            Primary::Send | Primary::Queue | Primary::Steer => self.submit(secondary, window, cx),
        }
    }

    /// Bound in Home's composer only (`Composer && draft`).
    pub(super) fn on_send_background(&mut self, _: &SendBackground, window: &mut Window, cx: &mut Context<Self>) {
        self.submit_background(window, cx);
    }

    /// Bound in a thread's composer (`Composer && !draft`): sends as the
    /// send key does, then opens a new thread in this thread's project. In
    /// a tile the key stays the tile's (maximize).
    pub(super) fn on_send_and_new_thread(&mut self, _: &SendAndNewThread, window: &mut Window, cx: &mut Context<Self>) {
        let in_tiles = window.context_stack().iter().any(|c| c.contains("Tiles"));
        if in_tiles || self.thread_id().is_none() {
            cx.propagate();
            return;
        }
        if !self.has_text && self.attachments.is_empty() {
            return;
        }
        self.submit(false, window, cx);
        // Sent only when the composer let go of it (nothing blocked it).
        if !self.has_text && self.attachments.is_empty() {
            window.dispatch_action(Box::new(crate::actions::NewThreadHere), cx);
        }
    }

    /// Sends the held queue.
    pub(super) fn resume_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_id() else { return };
        self.app.update(cx, |app, cx| app.run(Command::ResumeQueue { thread }, window, cx));
    }

    /// The tooltip of the primary button: what it does, and the keys.
    fn primary_tooltip(&self, action: Primary, situation: Situation, cx: &App) -> String {
        let (_, alternate_key) = settings::send_keys(cx);
        let send_key = self.send_key_label(cx);
        let m = settings::mod_key();
        match action {
            Primary::Queue | Primary::Steer => {
                let other = if action == Primary::Queue { "steer" } else { "queue" };
                format!("{} ({send_key}) · {m}+click or {alternate_key} to {other}", action.label())
            }
            Primary::Send if situation.draft => {
                format!("Send ({send_key}) · {m}+click to start it in the background · right-click to change the send key")
            }
            Primary::Send => {
                format!("Send ({send_key}) · {m}+Alt+Enter sends and starts a new thread · right-click to change the send key")
            }
            Primary::Background => format!("{} and keep a fresh draft here", action.label()),
            Primary::Resume => "Resume: send the messages held after Stop, in order".to_owned(),
            Primary::Deny => format!("{} ({send_key}): the agent reads why and carries on", action.label()),
            Primary::SaveEdit => format!("{} (Enter)", action.label()),
        }
    }

    /// The send key for what is written now ("Enter", "Ctrl+Enter").
    pub(super) fn send_key_label(&self, cx: &App) -> String {
        let submit = settings::get(cx).composer.submit;
        if needs_modifier(submit, &self.input.read(cx).value()) {
            format!("{}+Enter", settings::mod_key())
        } else {
            "Enter".to_owned()
        }
    }

    /// Stop (while a turn runs) and the primary button.
    pub(super) fn render_send(&self, blocker: Option<&str>, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let situation = self.situation(cx);
        let secondary = window.modifiers().secondary(cx);
        let action = primary(situation, secondary);
        // Stop stays while it is pending, even with a message typed.
        let stop = (self.running || self.stopping).then(|| {
            let stopping = self.stopping;
            Button::new("stop")
                .danger()
                .icon(Icon::new(IconName::Square))
                // Loading is as inert as disabled but keeps the red, so a
                // pending stop still reads as Stop.
                .loading(stopping)
                .rounded(ButtonRounded::Size(px(999.)))
                .map(|b| {
                    if stopping {
                        b.label(t!("composer.stopping"))
                            .tooltip(t!("composer.stopping.tooltip"))
                            .accessibility_label(t!("composer.stopping"))
                    } else {
                        b.tooltip_with_action(t!("composer.stop"), &crate::actions::StopTurn, Some("Workspace")).accessibility_label(t!("composer.stop"))
                    }
                })
                .on_click(cx.listener(|this, _, _, cx| this.request_stop(cx)))
        });
        // With nothing typed while a turn runs, Stop is the only action.
        let show_primary = !(self.running && !situation.has_content && !situation.held && !situation.editing_queued);
        let enabled = match action {
            Primary::Resume | Primary::SaveEdit => true,
            _ => situation.has_content && blocker.is_none(),
        };
        let tooltip: SharedString = match blocker {
            Some(reason) if !enabled && situation.has_content => reason.to_owned().into(),
            _ => self.primary_tooltip(action, situation, cx).into(),
        };
        let submit = settings::get(cx).composer.submit;
        let mod_key = settings::mod_key();
        let primary_button = show_primary.then(|| {
            div()
                .id("send-wrap")
                .child(
                    Button::new("send")
                        .primary()
                        .icon(action.icon())
                        .rounded(ButtonRounded::Size(px(999.)))
                        .tooltip(tooltip)
                        .accessibility_label(action.label())
                        .disabled(!enabled)
                        .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                            let secondary = event.modifiers().secondary(cx);
                            this.press_primary(secondary, window, cx)
                        })),
                )
                // A quick switch for the send key; Settings › Composer has it too.
                .context_menu(move |menu, _, _| {
                    let item = |label: String, key: SubmitKey| {
                        PopupMenuItem::new(label)
                            .checked(submit == key)
                            .on_click(move |_, _, cx| settings::update(cx, |s| s.composer.submit = key))
                    };
                    menu.label(t!("composer.send_with"))
                        .item(item(t!("composer.send_with.enter").into(), SubmitKey::Enter))
                        .item(item(crate::i18n::fill(t!("composer.send_with.mod_enter"), &[("key", &mod_key)]), SubmitKey::ModEnter))
                        .item(item(
                            crate::i18n::fill(t!("composer.send_with.multiline"), &[("key", &mod_key)]),
                            SubmitKey::ModEnterMultiline,
                        ))
                })
        });
        h_flex().gap_1().children(stop).children(primary_button).into_any_element()
    }

    /// Asks the thread to stop and shows "Stopping…" until it has.
    fn request_stop(&mut self, cx: &mut Context<Self>) {
        if self.stopping {
            return;
        }
        self.set_stopping(true, cx);
        cx.emit(ComposerEvent::Stop);
    }

    /// Stop was asked for (by the button or the Stop key); the button says
    /// "Stopping…" until the turn ends.
    pub fn set_stopping(&mut self, stopping: bool, cx: &mut Context<Self>) {
        let stopping = stopping && self.running;
        if self.stopping != stopping {
            self.stopping = stopping;
            cx.notify();
        }
    }
}

/// Says that a draft started in the background, and where it went: a
/// click on the note opens the thread.
pub fn started_in_background(
    thread: ThreadId,
    title: String,
    workspace: WeakEntity<crate::shell::Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::notification::Notification;
    let note = Notification::success(format!("“{title}” is running. Click to open it."))
        .title("Started in the background")
        .on_click(move |_, window, cx| {
            let _ = workspace.update(cx, |ws, cx| ws.navigate(crate::shell::Route::Thread(thread), window, cx));
        });
    window.push_notification(note, cx);
}

#[cfg(test)]
mod tests {
    use orbit_proto::SubmitKey;

    use super::{Intent, Primary, Situation, needs_modifier, on_enter, primary};

    #[test]
    fn each_send_key_mode_sends_with_its_key() {
        let one = "one line";
        let two = "two\nlines";
        // (mode, text, shift, ctrl) → what happens in a thread.
        let cases = [
            (SubmitKey::Enter, one, false, false, Some(Intent::Send)),
            (SubmitKey::Enter, two, false, false, Some(Intent::Send)),
            (SubmitKey::Enter, one, true, false, None),
            (SubmitKey::Enter, one, false, true, Some(Intent::Alternate)),
            (SubmitKey::ModEnter, one, false, false, None),
            (SubmitKey::ModEnter, one, false, true, Some(Intent::Send)),
            (SubmitKey::ModEnter, one, true, true, None),
            (SubmitKey::ModEnterMultiline, one, false, false, Some(Intent::Send)),
            (SubmitKey::ModEnterMultiline, two, false, false, None),
            (SubmitKey::ModEnterMultiline, two, false, true, Some(Intent::Send)),
            (SubmitKey::ModEnterMultiline, one, false, true, Some(Intent::Alternate)),
        ];
        for (mode, text, shift, ctrl, expected) in cases {
            assert_eq!(on_enter(mode, text, shift, ctrl, false), expected, "{mode:?} {text:?} shift={shift} ctrl={ctrl}");
        }
        assert!(needs_modifier(SubmitKey::ModEnterMultiline, two));
        assert!(!needs_modifier(SubmitKey::ModEnterMultiline, one));
    }

    #[test]
    fn ctrl_enter_on_a_draft_starts_it_in_the_background_unless_it_is_the_send_key() {
        assert_eq!(on_enter(SubmitKey::Enter, "x", false, true, true), Some(Intent::Background));
        assert_eq!(on_enter(SubmitKey::ModEnterMultiline, "x", false, true, true), Some(Intent::Background));
        // Ctrl+Enter is how these send: it sends in the foreground.
        assert_eq!(on_enter(SubmitKey::ModEnter, "x", false, true, true), Some(Intent::Send));
        assert_eq!(on_enter(SubmitKey::ModEnterMultiline, "a\nb", false, true, true), Some(Intent::Send));
    }

    #[test]
    fn the_background_key_is_bound_in_a_draft_only() {
        use gpui_kit::{KeyBindingContextPredicate, KeyContext};
        let keys = KeyBindingContextPredicate::parse(super::super::DRAFT_KEYS).unwrap();
        let draft = KeyContext::parse(super::super::DRAFT_CONTEXT).unwrap();
        let thread = KeyContext::parse("Composer").unwrap();
        let tiles = KeyContext::parse("Tiles").unwrap();
        assert!(keys.eval(&[draft]));
        // A thread's composer leaves the key to what is around it (a tile's
        // maximize).
        assert!(!keys.eval(&[tiles.clone(), thread.clone()]));
        // Send and open a new thread: a thread's composer only.
        let thread_keys = KeyBindingContextPredicate::parse(super::super::THREAD_KEYS).unwrap();
        assert!(thread_keys.eval(&[thread]));
        assert!(!thread_keys.eval(&[KeyContext::parse(super::super::DRAFT_CONTEXT).unwrap()]));
    }

    #[test]
    fn the_primary_button_says_what_a_click_does() {
        let typed = Situation { has_content: true, ..Default::default() };
        assert_eq!(primary(typed, false), Primary::Send);
        let draft = Situation { draft: true, ..typed };
        assert_eq!(primary(draft, true), Primary::Background, "Ctrl on a draft starts it in the background");
        let running = Situation { running: true, ..typed };
        assert_eq!(primary(running, false), Primary::Queue);
        assert_eq!(primary(running, true), Primary::Steer, "the modifier flips the follow-up");
        let steering = Situation { steer_by_default: true, ..running };
        assert_eq!(primary(steering, false), Primary::Steer);
        assert_eq!(primary(steering, true), Primary::Queue);
        let held = Situation { held: true, ..Default::default() };
        assert_eq!(primary(held, false), Primary::Resume);
        assert_eq!(primary(Situation { has_content: true, ..held }, false), Primary::Send, "a typed message goes first");
        let approval = Situation { approval_pending: true, ..running };
        assert_eq!(primary(approval, false), Primary::Deny);
        assert_eq!(primary(approval, true), Primary::Steer, "the modifier sends it as a message instead");
        assert_eq!(primary(Situation { editing_queued: true, ..approval }, false), Primary::SaveEdit);
        let command = Situation { agent_command: true, ..steering };
        assert_eq!(primary(command, false), Primary::Queue, "an agent's command waits for the turn");
        assert_eq!(primary(command, true), Primary::Queue);
    }
}
