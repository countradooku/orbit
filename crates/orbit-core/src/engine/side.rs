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
//!   in the parent's folder with the parent's agent, model, access level
//!   and mode: a side question never gets more access than the thread it
//!   comes from. Side threads stay out of every list.
//! * **Their lifecycle.** `/side` with no question opens an empty one
//!   ([`Command::OpenSideChat`]); its first message continues from the
//!   parent's latest finished turn at that moment. Closing the panel on a
//!   side chat nothing was said in deletes it ([`Command::CloseSideChat`]),
//!   and one left over by a crash goes at the next start. Archiving the
//!   parent archives its side chats and unarchiving brings them back;
//!   deleting it deletes them. When the parent's access is lowered, or it
//!   enters plan mode, its side chats follow; what the parent is granted
//!   later does not reach them.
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

/// A side chat nothing was said in: no turn, nothing queued or running.
fn is_unused(thread: &Thread) -> bool {
    thread.turns == 0 && thread.queued == 0 && !thread.status.is_busy()
}

/// How much an access level lets an agent do, least first.
fn rank(access: Access) -> u8 {
    match access {
        Access::Readonly => 0,
        Access::Ask => 1,
        Access::AutoEdit => 2,
        Access::Full => 3,
    }
}

/// A side chat's config after its parent's became `parent`: never more
/// access than the parent, and in plan mode while the parent is.
fn restricted(side: &ThreadConfig, parent: &ThreadConfig) -> ThreadConfig {
    let mut out = side.clone();
    if rank(parent.access) < rank(side.access) {
        out.access = parent.access;
    }
    if parent.mode == Mode::Plan {
        out.mode = Mode::Plan;
    }
    out
}

/// The first line of the message that opened each turn, oldest first.
fn turn_prompts(items: &[Item]) -> Vec<TurnPrompt> {
    let mut out: Vec<TurnPrompt> = Vec::new();
    for item in items {
        let ItemBody::User(message) = &item.body else { continue };
        if message.steer || item.turn == 0 || out.last().is_some_and(|p| p.turn >= item.turn) {
            continue;
        }
        let text = message.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
        out.push(TurnPrompt { turn: item.turn, text: text.chars().take(200).collect() });
    }
    out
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
        if text.trim().is_empty() && attachments.is_empty() {
            return Err("Write your side question first.".into());
        }
        validate_message(&text, &attachments)?;
        let id = self.new_side_chat(parent)?;
        if let Err(message) = self.send(id, text, attachments, false) {
            let _ = self.delete_thread_with(id, super::workspaces::worktrees::WorktreeFate::Keep);
            return Err(message);
        }
        Ok(Reply::Thread(id))
    }

    /// `Command::OpenSideChat`.
    pub(crate) fn open_side_chat(&mut self, parent: ThreadId) -> CommandResult {
        let id = self.new_side_chat(parent)?;
        Ok(Reply::Thread(id))
    }

    /// A side chat of `parent` with nothing said in it yet, set to continue
    /// from the parent's latest finished turn.
    fn new_side_chat(&mut self, parent: ThreadId) -> Result<ThreadId, String> {
        let source = self.store.thread(parent).cloned().ok_or("That thread no longer exists.")?;
        if source.side {
            return Err("A side chat can’t have side chats of its own.".into());
        }
        if source.archived {
            return Err("This thread is archived. Unarchive it to continue.".into());
        }
        let cursor = self.latest_cursor(parent)?;
        let now = now_ms();
        let side = Thread {
            id: ThreadId::new(),
            project: source.project,
            title: String::new(),
            // The parent's agent, model, access level and mode, never more.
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
        Ok(id)
    }

    /// The provider cursor of `thread`'s latest finished turn: a running
    /// turn's half is left out.
    fn latest_cursor(&mut self, thread: ThreadId) -> Result<Option<String>, String> {
        let timeline = self.store.load_timeline(thread).map_err(|e| e.to_string())?;
        Ok(timeline.items().iter().rev().find_map(|i| match &i.body {
            ItemBody::TurnEnd(summary) => summary.provider_cursor.clone(),
            _ => None,
        }))
    }

    /// Before the first message of a side chat opened empty: it continues
    /// from where the parent is now, not where it was when the chat opened.
    pub(crate) fn catch_up_side_chat(&mut self, id: ThreadId) {
        let Some(record) = self.store.thread(id).cloned() else { return };
        let Some(parent) = record.parent.filter(|_| record.side && is_unused(&record)) else { return };
        if self.runtimes.get(&id).is_some_and(|r| r.session.is_some()) {
            return;
        }
        let Some(source) = self.store.thread(parent).cloned() else { return };
        let Ok(cursor) = self.latest_cursor(parent) else { return };
        let session = cursor.as_ref().and(source.session.clone());
        if record.session != session {
            self.update_thread(id, |t| t.session = session);
        }
        self.runtimes.entry(id).or_default().resume_at = cursor;
    }

    /// `Command::CloseSideChat`.
    pub(crate) fn close_side_chat(&mut self, thread: ThreadId) -> CommandResult {
        let record = self.store.thread(thread).ok_or("That side chat no longer exists.")?;
        if !record.side {
            return Err("Only a side chat closes this way.".into());
        }
        if is_unused(record) {
            self.delete_thread_with(thread, super::workspaces::worktrees::WorktreeFate::Keep)?;
        }
        Ok(Reply::Done)
    }

    /// Side chats nothing was said in, left by a panel that never closed
    /// (Orbit stopped first): called once at start.
    pub(crate) fn drop_unused_side_chats(&mut self) {
        let unused: Vec<ThreadId> = self.store.threads().filter(|t| t.side && is_unused(t)).map(|t| t.id).collect();
        for id in unused {
            let _ = self.delete_thread_with(id, super::workspaces::worktrees::WorktreeFate::Keep);
        }
    }

    /// Archiving or unarchiving a thread takes its side chats along.
    pub(crate) fn archive_side_chats(&mut self, parent: ThreadId, archived: bool) {
        for id in self.side_chats(parent) {
            if self.store.thread(id).is_some_and(|t| t.archived != archived) {
                self.update_thread(id, |t| t.archived = archived);
            }
        }
    }

    /// The parent's access was lowered or it entered plan mode: its side
    /// chats follow, so a side question never has more freedom than the
    /// thread it comes from. Nothing the parent is granted reaches them.
    pub(crate) fn restrict_side_chats(&mut self, parent: ThreadId, config: &ThreadConfig) {
        for id in self.side_chats(parent) {
            let Some(old) = self.store.thread(id).map(|t| t.config.clone()) else { continue };
            let new = restricted(&old, config);
            if new != old {
                self.update_thread(id, |t| t.config = new.clone());
                self.apply_config_change(id, &old, &new);
            }
        }
    }

    /// `Command::TurnPrompts`: the first line of each turn's opening
    /// message, from the whole log.
    pub(crate) fn turn_prompts(&mut self, thread: ThreadId) -> CommandResult {
        if self.store.thread(thread).is_none() {
            return Err("That thread no longer exists.".into());
        }
        let was_loaded = self.store.timeline(thread).is_some();
        let prompts = turn_prompts(self.store.load_timeline(thread).map_err(|e| e.to_string())?.items());
        if !was_loaded && !self.open.contains(&thread) {
            self.unload_timeline(thread);
        }
        Ok(Reply::TurnPrompts(prompts))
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
        // No question yet: an empty side chat, asked in its panel.
        if question.is_empty() && attachments.is_empty() {
            return Some(self.open_side_chat(thread));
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
