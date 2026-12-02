//! The open thread's screen-reader announcer: a polite live region that
//! says what changed, as much as Settings › Chat › Screen reader
//! announcements asks: the status (working, needs you, finished, failed),
//! each reply as it finishes, or also each step of the agent's work.
//!
//! One region, one text at a time: what arrives together is said as one
//! announcement, so a second write never cuts off the first unheard.

use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use super::view_prefs::Announcements;

/// The longest reply read out whole; longer ones are cut at a sentence.
const REPLY_CHARS: usize = 400;

/// What the region says now.
#[derive(Default)]
pub(crate) struct Announcer {
    text: SharedString,
    status: Option<&'static str>,
    /// Items already said, so an update doesn't say them again.
    said: std::collections::HashSet<ItemId>,
}

/// The status words for a thread, `None` when not worth saying.
pub fn status_words(status: &ThreadStatus, pending: Option<&RequestKind>) -> Option<&'static str> {
    Some(match status {
        ThreadStatus::Running | ThreadStatus::Starting => "Working",
        ThreadStatus::Waiting => match pending {
            Some(RequestKind::Question { .. }) => "Needs your answer",
            Some(RequestKind::Secret { .. }) => "Asks for a secret",
            _ => "Needs your approval",
        },
        ThreadStatus::Idle => "Finished",
        ThreadStatus::Failed { .. } => "Failed",
        ThreadStatus::RateLimited { .. } => "Hit its usage limit",
    })
}

/// What finishing `item` says at `level`, if anything.
pub fn item_words(item: &Item, level: Announcements) -> Option<String> {
    if item.status == ItemStatus::Streaming {
        return None;
    }
    match &item.body {
        ItemBody::Assistant { text } if level >= Announcements::Messages && !text.trim().is_empty() => Some(reply_words(text)),
        ItemBody::Delivery(d) if level >= Announcements::Messages => Some(match d.kind {
            DeliveryKind::Message => reply_words(&d.text),
            DeliveryKind::Files => format!("The agent sent {} file{}", d.attachments.len(), if d.attachments.len() == 1 { "" } else { "s" }),
            DeliveryKind::Html => format!("The agent sent a visual reply: {}", d.title),
        }),
        ItemBody::Tool(call) if level >= Announcements::Everything => {
            let title = if call.title.is_empty() { call.name.as_str() } else { call.title.as_str() };
            Some(if item.status == ItemStatus::Failed { format!("Failed: {title}") } else { title.to_owned() })
        }
        ItemBody::Notice { level: NoticeLevel::Error, text } if level >= Announcements::Status => Some(text.clone()),
        _ => None,
    }
}

/// A reply as it is read out: plain text, cut at a sentence when long.
fn reply_words(text: &str) -> String {
    let plain: String = text.chars().filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '>')).collect();
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if plain.chars().count() <= REPLY_CHARS {
        return plain;
    }
    let cut: String = plain.chars().take(REPLY_CHARS).collect();
    match cut.rfind(['.', '!', '?']) {
        Some(end) if end > REPLY_CHARS / 2 => cut[..=end].to_owned(),
        _ => format!("{cut}…"),
    }
}

/// Texts said together, as one announcement.
pub fn joined(texts: &[String]) -> String {
    texts
        .iter()
        .enumerate()
        .map(|(ix, t)| if ix + 1 == texts.len() || t.ends_with(['.', '!', '?', ':', '…']) { t.clone() } else { format!("{t}.") })
        .collect::<Vec<_>>()
        .join(" ")
}

impl ThreadView {
    /// Notes what changed since the last look and says it.
    pub(super) fn announce(&mut self, cx: &mut Context<Self>) {
        let level = crate::prefs::get(cx).announcements;
        if level == Announcements::Off || !self.shown {
            return;
        }
        let state = self.app.read(cx).state();
        let Some(thread) = state.threads.get(&self.id) else { return };
        let mut texts = Vec::new();
        let status = status_words(&thread.status, thread.pending.first().map(|p| &p.request.kind));
        if status != self.announcer.status {
            let first = self.announcer.status.is_none();
            self.announcer.status = status;
            if let Some(words) = status.filter(|_| !first) {
                texts.push(words.to_owned());
            }
        }
        if let Some(timeline) = state.timeline(self.id) {
            let fresh = self.announcer.said.is_empty();
            for item in timeline.items().iter().rev().take(20).collect::<Vec<_>>().into_iter().rev() {
                if item.status == ItemStatus::Streaming || self.announcer.said.contains(&item.id) {
                    continue;
                }
                self.announcer.said.insert(item.id);
                // What was there when the thread opened is not news.
                if !fresh && let Some(words) = item_words(item, level) {
                    texts.push(words);
                }
            }
        }
        if !texts.is_empty() {
            self.announcer.text = joined(&texts).into();
            cx.notify();
        }
    }

    /// The live region: invisible, read by assistive technology.
    pub(super) fn render_announcer(&self) -> AnyElement {
        #[cfg(feature = "fast")]
        {
            let text = self.announcer.text.clone();
            div()
                .id("thread-announcer")
                .absolute()
                .size_0()
                .overflow_hidden()
                .role(gpui_kit::Role::Status)
                .aria_label(text)
                .a11y_synthetic_children(|children| {
                    children.parent_node().set_live(gpui_kit::accesskit::Live::Polite);
                })
                .into_any_element()
        }
        #[cfg(not(feature = "fast"))]
        {
            div().into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Announcements, REPLY_CHARS, item_words, joined, reply_words, status_words};
    use orbit_proto::*;

    fn item(body: ItemBody, status: ItemStatus) -> Item {
        Item { id: ItemId(1), turn: 1, status, body }
    }

    #[test]
    fn each_level_says_more() {
        let reply = item(ItemBody::Assistant { text: "**Done**: the tests pass.".into() }, ItemStatus::Done);
        assert_eq!(item_words(&reply, Announcements::Status), None);
        assert_eq!(item_words(&reply, Announcements::Messages).as_deref(), Some("Done: the tests pass."));
        let step = |status| item(ItemBody::Tool(ToolCall {
            call_id: "c".into(),
            kind: ToolKind::Command,
            name: "Bash".into(),
            title: "cargo test".into(),
            input: String::new(),
            output: String::new(),
            output_blob: None,
            exit_code: None,
            files: Vec::new(),
        }), status);
        assert_eq!(item_words(&step(ItemStatus::Done), Announcements::Messages), None);
        assert_eq!(item_words(&step(ItemStatus::Failed), Announcements::Everything).as_deref(), Some("Failed: cargo test"));
        assert_eq!(item_words(&step(ItemStatus::Streaming), Announcements::Everything), None, "only once finished");
    }

    #[test]
    fn statuses_and_long_replies_read_well() {
        assert_eq!(status_words(&ThreadStatus::Waiting, Some(&RequestKind::Plan { plan: String::new() })), Some("Needs your approval"));
        assert_eq!(status_words(&ThreadStatus::Idle, None), Some("Finished"));
        let long = format!("{} Last part", "A sentence that goes on. ".repeat(30));
        let said = reply_words(&long);
        assert!(said.len() <= REPLY_CHARS && said.ends_with('.'), "{said}");
        assert_eq!(joined(&["Finished".into(), "All done".into()]), "Finished. All done");
    }
}
