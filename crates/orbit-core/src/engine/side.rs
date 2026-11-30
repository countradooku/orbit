//! Starting threads from the composer in one step, side chats, and titles
//! written again on request.
//!
//! * **Begin** ([`Command::BeginThread`]): the thread is made where the
//!   user chose and its first message sent in the same command. A message
//!   that can't be sent removes the thread again, so a failed start never
//!   leaves an empty thread behind.
//! * **Side chats** ([`Command::StartSideChat`], or `/side` and `/btw` sent
//!   to a thread): a hidden child thread that continues from the parent's
//!   latest finished turn in a new provider session, so the agent knows the
//!   conversation and the parent's own session is never touched. It works
//!   in the parent's folder with the parent's agent, model and access
//!   level: a side question never gets more access than the thread it
//!   comes from. Side threads stay out of every list and go with their
//!   parent.
//! * **Regenerated titles** ([`Command::RegenerateTitle`]).

use crossfire::BlockingTxTrait;
use orbit_proto::*;

use super::orchestrator::{CommandResult, Internal, Orchestrator};
use super::textgen::{clean, regenerate_input};

/// The words that open a side chat from a thread's composer.
const SIDE_COMMANDS: [&str; 2] = ["/side", "/btw"];

/// The question after `/side` or `/btw`, when `text` starts with one.
pub(crate) fn side_question(text: &str) -> Option<&str> {
    let text = text.trim_start();
    SIDE_COMMANDS.iter().find_map(|command| {
        let head = text.get(..command.len())?;
        let rest = &text[command.len()..];
        (head.eq_ignore_ascii_case(command) && (rest.is_empty() || rest.starts_with(char::is_whitespace))).then(|| rest.trim())
    })
}

impl Orchestrator {
    /// `Command::BeginThread`.
    pub(crate) fn begin_thread(&mut self, begin: ThreadBegin) -> CommandResult {
        let ThreadBegin { project, config, place, text, attachments } = begin;
        // Refuse what `send` would refuse before anything exists.
        if text.trim().is_empty() && attachments.is_empty() {
            return Err("Write a message first.".into());
        }
        validate_message(&text, &attachments)?;
        // A side chat asks beside a conversation; a new thread has none, and
        // would be left empty with a hidden chat.
        if side_question(&text).is_some() {
            return Err("A side chat asks beside a thread: start the thread first, then use /side in it.".into());
        }
        let reply = match project {
            Some(project) => self.create_thread_at(project, config, place)?,
            None => self.create_thread(None, config, false)?,
        };
        let Reply::Thread(id) = reply else { return Ok(reply) };
        if let Err(message) = self.send(id, text, attachments, false) {
            // Nothing was said in it yet: it goes, worktree and all.
            let _ = self.delete_thread_with(id, super::workspaces::worktrees::WorktreeFate::Remove);
            return Err(message);
        }
        Ok(Reply::Thread(id))
    }

    /// `Command::StartSideChat`.
    pub(crate) fn start_side_chat(&mut self, parent: ThreadId, text: String, attachments: Vec<Attachment>) -> CommandResult {
        let source = self.store.thread(parent).cloned().ok_or("That thread no longer exists.")?;
        if source.side {
            return Err("A side chat can’t have side chats of its own.".into());
        }
        if text.trim().is_empty() && attachments.is_empty() {
            return Err("Write your side question first.".into());
        }
        validate_message(&text, &attachments)?;
        // The latest finished turn: a running turn's half is left out.
        let cursor = self.store.load_timeline(parent).map_err(|e| e.to_string())?.items().iter().rev().find_map(|i| match &i.body {
            ItemBody::TurnEnd(summary) => summary.provider_cursor.clone(),
            _ => None,
        });
        let now = now_ms();
        let side = Thread {
            id: ThreadId::new(),
            project: source.project,
            title: String::new(),
            // The parent's agent, model and access level, never more.
            config: source.config.clone(),
            workspace: source.workspace.clone(),
            created_ms: now,
            updated_ms: now,
            parent: Some(parent),
            side: true,
            session: cursor.as_ref().and(source.session.clone()),
            ..Default::default()
        };
        let id = side.id;
        self.emit(Event::ThreadUpserted(Box::new(side)));
        if cursor.is_some() {
            self.runtimes.entry(id).or_default().resume_at = cursor;
        }
        if let Err(message) = self.send(id, text, attachments, false) {
            let _ = self.delete_thread_with(id, super::workspaces::worktrees::WorktreeFate::Keep);
            return Err(message);
        }
        Ok(Reply::Thread(id))
    }

    /// A message sent to a thread that starts with `/side` or `/btw`: a side
    /// chat of the thread instead (of its parent, sent from a side chat).
    pub(crate) fn intercept_side(&mut self, thread: ThreadId, text: &str, attachments: &[Attachment]) -> Option<CommandResult> {
        let question = side_question(text)?;
        let record = self.store.thread(thread)?;
        if record.side {
            // Already in one: the words are the question.
            let question = question.to_owned();
            return Some(self.send(thread, question, attachments.to_vec(), false));
        }
        Some(self.start_side_chat(thread, question.to_owned(), attachments.to_vec()))
    }

    /// The side chats of `parent`, oldest first.
    pub(crate) fn side_chats(&self, parent: ThreadId) -> Vec<ThreadId> {
        let mut out: Vec<&Thread> = self.store.threads().filter(|t| t.side && t.parent == Some(parent)).collect();
        out.sort_by_key(|t| t.created_ms);
        out.into_iter().map(|t| t.id).collect()
    }

    /// `Command::RegenerateTitle`.
    pub(crate) fn regenerate_title(&mut self, thread: ThreadId) -> CommandResult {
        let record = self.store.thread(thread).cloned().ok_or("That thread no longer exists.")?;
        let input = {
            let timeline = self.store.load_timeline(thread).map_err(|e| e.to_string())?;
            regenerate_input(timeline.items())
        };
        if input.trim().is_empty() {
            return Err("This thread has no conversation to title yet.".into());
        }
        let future = self.generate_text(Some(thread), TextTask::ThreadTitle, input);
        let tx = self.internal_tx.clone();
        let seed = record.title;
        tokio::spawn(async move {
            match future.await {
                Ok(Reply::Text(title)) => {
                    let title = clean(&TextTask::ThreadTitle, &title);
                    let _ = tx.send(Internal::TitleGenerated { thread, seed, title });
                }
                Ok(_) => {}
                Err(err) => log::debug!("no regenerated title for {thread}: {err}"),
            }
        });
        Ok(Reply::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::side_question;

    #[test]
    fn side_questions_follow_their_command_word() {
        assert_eq!(side_question("/btw what is this?"), Some("what is this?"));
        assert_eq!(side_question("  /SIDE  check the logs "), Some("check the logs"));
        assert_eq!(side_question("/side"), Some(""));
        assert_eq!(side_question("/sidebar is broken"), None, "another word");
        assert_eq!(side_question("by the way /btw"), None, "only at the start");
    }
}
