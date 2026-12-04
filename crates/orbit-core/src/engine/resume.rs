//! Continuing turns a restart cut off (Settings › `sessions.resume_after_restart`).
//!
//! When Orbit (or its background host) stops while an agent works, the turn
//! stops with it: the store finds those threads still marked running when it
//! opens ([`crate::store::Store::take_cut_off`]). On start, each one is
//! marked idle in the log, so the next start doesn't find it again, and
//! gets one short notice in its timeline. With the setting on and the turn
//! active within the last hour ([`CONTINUE_WITHIN_MS`]), a message asks the
//! agent to continue in the same session, and the thread's queue sends
//! after it as usual. Otherwise nothing is sent: [`Orchestrator::recover`]
//! posts the notice, with what waits for the user (a message, or the held
//! queue) in the same line.
//!
//! A turn that was itself such a continuation is not continued again, so a
//! turn that keeps bringing Orbit down cannot restart it in a loop. Archived,
//! settled and snoozed threads are left alone.

use std::collections::{HashMap, HashSet};

use orbit_proto::*;

use super::Orchestrator;

/// What the agent is told when its turn is continued.
pub const CONTINUE_PROMPT: &str = "Orbit restarted while you were working, so your last turn stopped partway. \
Continue where you left off. A command you started may have finished or may still be running: check before you \
repeat anything that changes files or state, and say so if you can't tell.";

/// A turn last active longer ago than this is not continued: the work around
/// it has likely moved on, and an agent picking it up unasked would surprise.
pub const CONTINUE_WITHIN_MS: u64 = 60 * 60 * 1000;

/// The first words of the notice for a turn a restart stopped.
pub const STOPPED: &str = "Orbit restarted; this turn stopped.";

/// What [`Orchestrator::resume_cut_off`] did with the turns a restart cut
/// off.
#[derive(Debug, Default)]
pub(crate) struct CutOff {
    /// Threads whose turn it continued; their queues are not held.
    pub continued: HashSet<ThreadId>,
    /// Threads whose stopped turn waits for the user, with the notice's
    /// first sentence; [`Orchestrator::recover`] says what waits after it.
    pub stopped: HashMap<ThreadId, String>,
}

/// What happened to a cut-off thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Continue,
    /// The setting is off.
    Off,
    /// The cut-off turn was a continuation already.
    Again,
    /// The turn was last active this long ago, past [`CONTINUE_WITHIN_MS`].
    Old { ago_ms: u64 },
    /// Archived, settled or snoozed.
    Skip,
}

impl Orchestrator {
    /// Continues the turns the last process's end cut off, or says which
    /// wait for the user. Called once from [`Orchestrator::recover`].
    pub(crate) fn resume_cut_off(&mut self) -> CutOff {
        let enabled = self.store.settings().sessions.resume_after_restart;
        let now = self.restart_clock.unwrap_or_else(now_ms);
        let mut cut = CutOff::default();
        for id in self.store.take_cut_off() {
            let Some(thread) = self.store.thread(id).cloned() else { continue };
            // The store marked it idle in memory only: log that, or every
            // later start would find the same turn cut off and say so again.
            self.emit(Event::ThreadUpserted(Box::new(thread.clone())));
            let fate = if thread.archived || thread.settled_ms.is_some() || thread.snoozed_until.is_some() {
                Fate::Skip
            } else if !enabled {
                Fate::Off
            } else if self.last_turn_prompt(id).as_deref() == Some(CONTINUE_PROMPT) {
                Fate::Again
            } else {
                match now.saturating_sub(self.last_active_ms(&thread)) {
                    ago_ms if ago_ms > CONTINUE_WITHIN_MS => Fate::Old { ago_ms },
                    _ => Fate::Continue,
                }
            };
            let stopped = match fate {
                Fate::Skip => continue,
                Fate::Continue => {
                    self.notice(id, NoticeLevel::Info, format!("{STOPPED} Continuing it."));
                    match self.send(id, CONTINUE_PROMPT.into(), Vec::new(), false) {
                        Ok(_) => {
                            cut.continued.insert(id);
                        }
                        Err(err) => self.notice(id, NoticeLevel::Error, format!("Couldn’t continue the turn: {err}")),
                    }
                    continue;
                }
                Fate::Off => STOPPED.to_owned(),
                // Why it isn't continued: once is the limit.
                Fate::Again => "Orbit restarted again; this turn stopped.".to_owned(),
                Fate::Old { ago_ms } => format!("Orbit restarted {} after this turn stopped.", ago_words(ago_ms)),
            };
            cut.stopped.insert(id, stopped);
        }
        cut
    }

    /// When the cut-off turn last did anything, as near as the log tells.
    /// No event carries a timestamp, so this is the later of the thread's
    /// `updated_ms` (bumped by every change to the thread: its status, a
    /// turn's start, usage) and the creation time of its newest timeline item
    /// (each tool call, message and notice is a new item, so a long turn that
    /// changes nothing on the thread itself still shows when it last moved).
    /// A tool call that ran for a long time without output is the one case
    /// this dates too early. Neither is touched between the store opening and
    /// this check, so neither is the restart's own time.
    fn last_active_ms(&mut self, thread: &Thread) -> u64 {
        let newest_item =
            self.store.load_timeline(thread.id).ok().and_then(|t| t.items().iter().map(|i| i.id.created_ms()).max());
        thread.updated_ms.max(newest_item.unwrap_or(0))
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

/// "5 hours", "2 days": how long ago, in the largest whole unit.
fn ago_words(ms: u64) -> String {
    const HOUR: u64 = 60 * 60 * 1000;
    let hours = ms / HOUR;
    let (n, unit) = if hours < 48 { (hours.max(1), "hour") } else { (hours / 24, "day") };
    match n {
        1 => format!("1 {unit}"),
        n => format!("{n} {unit}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::ago_words;

    #[test]
    fn ages_read_in_whole_hours_then_days() {
        const HOUR: u64 = 60 * 60 * 1000;
        assert_eq!(ago_words(HOUR + 1), "1 hour");
        assert_eq!(ago_words(5 * HOUR + HOUR / 2), "5 hours");
        assert_eq!(ago_words(47 * HOUR), "47 hours");
        assert_eq!(ago_words(48 * HOUR), "2 days");
        assert_eq!(ago_words(24 * 9 * HOUR), "9 days");
    }
}
