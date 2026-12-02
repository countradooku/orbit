//! The code surfaces' stream: what changed in the composers of open
//! threads, the terminals, the workflow runs and the usage board, on one
//! [`Subscription`](crate::Subscription) ([`OrbitCore::code_updates`]).
//! Composers and terminal output carry their new state; the rest say what
//! changed and the app reads the snapshot again (they are small).
//!
//! [`OrbitCore::code_updates`]: crate::OrbitCore::code_updates

use std::collections::HashMap;

use orbit_net::state::Changes;
use orbit_proto::ThreadId;

use crate::composer::{ComposerState, composer_of};
use crate::core::View;

/// One change on the code surfaces' stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeUpdate {
    /// An open thread's composer changed (or was read first).
    Composer(ComposerState),
    /// Output of a terminal (raw bytes for its emulator).
    TerminalOutput { term: u64, data: Vec<u8> },
    /// A terminal's program ended.
    TerminalExited { term: u64, code: Option<i32> },
    /// Terminals opened, closed or changed program: read the list again.
    Terminals,
    /// Workflow runs or definitions, or schedules, changed: read them
    /// again.
    Workflows,
    /// The usage board (quota windows) changed: read it again.
    Usage,
    /// A thread's working-tree changes moved: its diff is stale.
    Workspace { thread: u64 },
}

/// What was last sent, so only changes go out.
#[derive(Default)]
pub(crate) struct Sent {
    composers: HashMap<ThreadId, ComposerState>,
    /// Settings asked for and not on the host's record yet: the next
    /// change builds on them, so two quick changes don't undo each other.
    pub(crate) pending_config: HashMap<ThreadId, orbit_proto::ThreadConfig>,
    /// Diffs read for review, by thread.
    pub(crate) diffs: crate::review::Diffs,
}

fn composer(view: &View, thread: ThreadId) -> Option<ComposerState> {
    let state = &view.state;
    let record = state.threads.get(&thread)?;
    Some(composer_of(record, &state.providers, state.timeline(thread).map(|t| t.items())))
}

/// The composer of `thread` when it differs from what was sent (its
/// timeline was installed outside a batch, by a fetch's reply).
pub(crate) fn refresh(view: &mut View, thread: ThreadId) -> Option<CodeUpdate> {
    let state = composer(view, thread)?;
    if view.code.composers.get(&thread) == Some(&state) {
        return None;
    }
    view.code.composers.insert(thread, state.clone());
    Some(CodeUpdate::Composer(state))
}

/// What a new subscriber starts with: the open threads' composers.
pub(crate) fn initial(view: &View) -> Vec<CodeUpdate> {
    let mut open: Vec<ThreadId> = view.open.iter().copied().collect();
    open.sort_unstable_by_key(|t| t.0);
    open.into_iter().filter_map(|t| composer(view, t)).map(CodeUpdate::Composer).collect()
}

/// The updates a batch of host changes makes.
pub(crate) fn collect(view: &mut View, changes: &Changes, out: &mut Vec<CodeUpdate>) {
    view.code.composers.retain(|t, _| view.open.contains(t));
    let threads = &view.state.threads;
    view.code.pending_config.retain(|t, config| threads.get(t).is_some_and(|r| r.config != *config) && !changes.reset);
    let mut open: Vec<ThreadId> = view.open.iter().copied().collect();
    open.sort_unstable_by_key(|t| t.0);
    for thread in open {
        let touched = changes.reset
            || changes.providers
            || changes.threads.contains(&thread)
            || changes.timelines.contains_key(&thread)
            || changes.loaded.contains(&thread)
            || changes.earlier.contains(&thread)
            || !view.code.composers.contains_key(&thread);
        if !touched {
            continue;
        }
        let Some(state) = composer(view, thread) else { continue };
        if view.code.composers.get(&thread) != Some(&state) {
            view.code.composers.insert(thread, state.clone());
            out.push(CodeUpdate::Composer(state));
        }
    }
    for (term, data) in &changes.terminals {
        out.push(CodeUpdate::TerminalOutput { term: term.0, data: data.clone() });
    }
    for (term, code) in &changes.exited_terminals {
        out.push(CodeUpdate::TerminalExited { term: term.0, code: *code });
    }
    if !changes.terminal_agents.is_empty() || !changes.exited_terminals.is_empty() || !changes.terminal_processes.is_empty() {
        out.push(CodeUpdate::Terminals);
    }
    if changes.workflows || changes.automations || changes.reset {
        out.push(CodeUpdate::Workflows);
    }
    if changes.quota {
        out.push(CodeUpdate::Usage);
    }
    let mut workspace: Vec<u64> = changes.workspace.iter().map(|t| t.0).collect();
    workspace.sort_unstable();
    out.extend(workspace.into_iter().map(|thread| CodeUpdate::Workspace { thread }));
}
