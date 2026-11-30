//! Continuing turns a restart cut off (Settings › `sessions.resume_after_restart`).
//!
//! When Orbit (or its background host) stops while an agent works, the turn
//! stops with it: the store finds those threads still marked running when it
//! opens ([`crate::store::Store::take_cut_off`]). On start, each one gets a
//! notice in its timeline and, with the setting on, a message that asks the
//! agent to continue in the same session. With the setting off nothing is
//! sent; the notice says how to continue.
//!
//! A turn that was itself such a continuation is not continued again, so a
//! turn that keeps bringing Orbit down cannot restart it in a loop. Archived,
//! settled and snoozed threads are left alone.

use orbit_proto::*;

use super::Orchestrator;

/// What the agent is told when its turn is continued.
pub const CONTINUE_PROMPT: &str = "Orbit restarted while you were working, so your last turn stopped partway. \
Continue where you left off. A command you started may have finished or may still be running: check before you \
repeat anything that changes files or state, and say so if you can't tell.";

/// What happened to a cut-off thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Continue,
    /// The setting is off.
    Off,
    /// The cut-off turn was a continuation already.
    Again,
    /// Archived, settled or snoozed.
    Skip,
}

impl Orchestrator {
    /// Continues (or reports) the turns the last process's end cut off.
    /// Called once from [`Orchestrator::recover`].
    pub(crate) fn resume_cut_off(&mut self) {
        let enabled = self.store.settings().sessions.resume_after_restart;
        for id in self.store.take_cut_off() {
            let Some(thread) = self.store.thread(id).cloned() else { continue };
            let fate = if thread.archived || thread.settled_ms.is_some() || thread.snoozed_until.is_some() {
                Fate::Skip
            } else if !enabled {
                Fate::Off
            } else if self.last_turn_prompt(id).as_deref() == Some(CONTINUE_PROMPT) {
                Fate::Again
            } else {
                Fate::Continue
            };
            let notice = match fate {
                Fate::Skip => continue,
                Fate::Continue => "Orbit restarted while this thread was working, which stopped its turn. Continuing it.",
                Fate::Off => "Orbit restarted while this thread was working, which stopped its turn. Send a message to continue.",
                Fate::Again => {
                    "Orbit restarted again before the continued turn finished, so it isn’t continued a second time. \
                     Send a message to continue."
                }
            };
            self.notice(id, NoticeLevel::Info, notice.into());
            if fate == Fate::Continue
                && let Err(err) = self.send(id, CONTINUE_PROMPT.into(), Vec::new(), false)
            {
                self.notice(id, NoticeLevel::Error, format!("Couldn’t continue the turn: {err}"));
            }
        }
    }

    /// The message that started the thread's last turn.
    fn last_turn_prompt(&mut self, id: ThreadId) -> Option<String> {
        let turn = self.store.thread(id)?.turns;
        let timeline = self.store.load_timeline(id).ok()?;
        timeline.items().iter().find_map(|item| match &item.body {
            ItemBody::User(message) if item.turn == turn && !message.steer => Some(message.text.clone()),
            _ => None,
        })
    }
}
