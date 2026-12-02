//! The suggested next prompt: after a turn ends, one quick model call
//! (`TextTask::NextPrompt`, the same cheap writer as thread titles) guesses
//! what the user asks next. It shows greyed in the empty composer, where
//! the placeholder sits; Tab takes it, typing or Escape sets it aside, and
//! the next turn drops it. Off by default (Settings › Composer): it spends
//! a little of the agent's usage after every turn.

use gpui_kit::*;
use orbit_proto::*;

use super::Composer;

/// The composer's resting placeholder.
pub(super) const PLACEHOLDER: &str = "Describe a change, a fix or a question  ·  @ files  ·  # pull requests  ·  $ skills  ·  / commands";

/// How much of each side of the conversation the guess reads.
const SIDE_CHARS: usize = 3_000;

/// A guess at the next prompt.
pub(super) struct Suggestion {
    pub text: SharedString,
}

/// The end of the conversation for the guess: the latest message and the
/// reply to it, each cut to a few thousand characters.
pub(super) fn conversation_tail(items: &[Item]) -> Option<String> {
    let user = items.iter().rev().find_map(|i| match &i.body {
        ItemBody::User(m) if i.status == ItemStatus::Done && !m.text.trim().is_empty() => Some(m.text.trim()),
        _ => None,
    })?;
    let reply = items.iter().rev().find_map(|i| match &i.body {
        ItemBody::Assistant { text } if !text.trim().is_empty() => Some(text.trim()),
        _ => None,
    })?;
    let cut = |s: &str| -> String {
        if s.chars().count() <= SIDE_CHARS {
            return s.to_owned();
        }
        // Keep the end of a long reply: its conclusion leads to the next step.
        let skip = s.chars().count() - SIDE_CHARS;
        format!("…{}", s.chars().skip(skip).collect::<String>())
    };
    Some(format!("Developer: {}\n\nAgent: {}", cut(user), cut(reply)))
}

/// The placeholder while `suggestion` is offered.
pub(super) fn placeholder_for(suggestion: Option<&Suggestion>) -> SharedString {
    match suggestion {
        Some(s) => format!("{}   ·  Tab to use it", s.text).into(),
        None => PLACEHOLDER.into(),
    }
}

impl Composer {
    /// A turn ended: ask for a guess when the setting is on and nothing is
    /// written yet.
    pub(super) fn request_suggestion(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_id() else { return };
        if !crate::prefs::get(cx).suggest_prompts || self.has_text || !self.attachments.is_empty() {
            return;
        }
        let state = self.app.read(cx).state();
        let Some(turns) = state.threads.get(&thread).map(|t| t.turns) else { return };
        let Some(input) = state.timeline(thread).and_then(|t| conversation_tail(t.items())) else { return };
        let command = Command::GenerateText { thread: Some(thread), task: TextTask::NextPrompt, input };
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        self.suggest_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.suggest_task = None;
                let Ok(Reply::Text(text)) = result else { return };
                let current = this.thread_id().and_then(|id| this.app.read(cx).state().threads.get(&id).map(|t| t.turns));
                // Too late: a turn started, or the user began writing.
                if text.trim().is_empty() || this.running || current != Some(turns) || this.has_text {
                    return;
                }
                this.suggestion = Some(Suggestion { text: text.trim().to_owned().into() });
                cx.notify();
            });
        }));
    }

    /// Drops the guess (a turn started, Escape, it was taken).
    pub(super) fn drop_suggestion(&mut self, cx: &mut Context<Self>) {
        self.suggest_task = None;
        if self.suggestion.take().is_some() {
            cx.notify();
        }
    }

    /// Tab in an empty composer takes the guess. Returns whether it did.
    pub(super) fn accept_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.has_text || self.suggestion.is_none() {
            return false;
        }
        let Some(suggestion) = self.suggestion.take() else { return false };
        self.replace_text(&suggestion.text, window, cx);
        true
    }

    /// Keeps the text field's placeholder on the guess while there is one.
    pub(super) fn sync_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = placeholder_for(self.suggestion.as_ref());
        if self.placeholder != wanted {
            self.placeholder = wanted.clone();
            self.input.update(cx, |input, cx| input.set_placeholder(wanted, window, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PLACEHOLDER, Suggestion, conversation_tail, placeholder_for};
    use orbit_proto::{Item, ItemBody, ItemId, ItemStatus, UserMessage};

    fn user(id: u64, text: &str) -> Item {
        Item {
            id: ItemId(id),
            turn: 1,
            status: ItemStatus::Done,
            body: ItemBody::User(UserMessage { text: text.into(), attachments: vec![], steer: false }),
        }
    }

    fn reply(id: u64, text: &str) -> Item {
        Item { id: ItemId(id), turn: 1, status: ItemStatus::Done, body: ItemBody::Assistant { text: text.into() } }
    }

    #[test]
    fn the_guess_reads_the_latest_message_and_reply() {
        let items = [user(1, "first"), reply(2, "one"), user(3, "Fix the parser"), reply(4, "Fixed; tests pass.")];
        assert_eq!(conversation_tail(&items).unwrap(), "Developer: Fix the parser\n\nAgent: Fixed; tests pass.");
        assert!(conversation_tail(&[user(1, "hi")]).is_none(), "no reply yet");
        let long = reply(2, &format!("{}END", "x".repeat(10_000)));
        let tail = conversation_tail(&[user(1, "go"), long]).unwrap();
        assert!(tail.ends_with("END") && tail.len() < 3_200, "the end of a long reply is kept");
    }

    #[test]
    fn the_placeholder_offers_the_guess() {
        assert_eq!(placeholder_for(None).as_ref(), PLACEHOLDER);
        let s = Suggestion { text: "Run the tests".into() };
        assert!(placeholder_for(Some(&s)).starts_with("Run the tests"));
    }
}
