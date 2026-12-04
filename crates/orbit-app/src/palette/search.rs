//! The palette's searches that run on the engine: messages (`#`), file
//! names (`@`) and file contents (`%`). Each waits a moment after the last
//! key, so typing fast sends one request, and a newer query makes older
//! answers stale.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::command::CommandState;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

/// Typing pauses this long before a search goes out.
const DEBOUNCE: Duration = Duration::from_millis(140);

/// One kind of search: the query its answer belongs to, and the answer.
pub struct Slot<T> {
    /// What `answer` is for (the text after the mode's prefix).
    pub query: String,
    pub answer: Option<Result<T, String>>,
    /// The query a request is out for, if one is.
    pending: Option<String>,
    generation: u64,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self { query: String::new(), answer: None, pending: None, generation: 0 }
    }
}

impl<T> Slot<T> {
    /// The answer, when it is for `query`.
    pub fn answer_for(&self, query: &str) -> Option<&Result<T, String>> {
        self.answer.as_ref().filter(|_| self.query == query)
    }
}

/// What a search talks to: the engine, and the palette whose spinner it
/// drives.
pub struct Fields<'a> {
    pub app: &'a Entity<AppState>,
    pub state: &'a Entity<CommandState>,
}

/// Sends `command` for `query` after a pause, unless a newer query comes
/// first, and keeps the reply `read` makes of it in `slot`. An empty query
/// clears the slot.
pub fn run<T: 'static>(
    fields: Fields,
    slot: &Rc<RefCell<Slot<T>>>,
    query: &str,
    command: Option<Command>,
    read: fn(Reply) -> Option<T>,
    window: &mut Window,
    cx: &mut App,
) {
    let Fields { app, state } = fields;
    let generation = {
        let mut slot = slot.borrow_mut();
        if slot.pending.as_deref() == Some(query) || (slot.pending.is_none() && slot.answer.is_some() && slot.query == query) {
            return;
        }
        slot.generation += 1;
        slot.pending = command.as_ref().map(|_| query.to_owned());
        slot.generation
    };
    let Some(command) = command else {
        let mut slot = slot.borrow_mut();
        slot.query = query.to_owned();
        slot.answer = None;
        state.update(cx, |s, cx| s.set_loading(false, window, cx));
        return;
    };
    state.update(cx, |s, cx| s.set_loading(true, window, cx));
    let (app, slot, state, query) = (app.clone(), slot.clone(), state.downgrade(), query.to_owned());
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            if slot.borrow().generation != generation {
                return;
            }
            let Ok(task) = cx.update(|_, cx| app.update(cx, |app, cx| app.call(command, cx))) else { return };
            let result = task.await;
            let _ = cx.update(|window, cx| {
                {
                    let mut slot = slot.borrow_mut();
                    if slot.generation != generation {
                        return;
                    }
                    slot.pending = None;
                    slot.query = query;
                    slot.answer = Some(result.and_then(|reply| read(reply).ok_or_else(|| "Orbit got an answer it can’t read. Try again.".to_owned())));
                }
                if let Some(state) = state.upgrade() {
                    state.update(cx, |s, cx| s.set_loading(false, window, cx));
                }
                window.refresh();
            });
        })
        .detach();
}

pub fn read_hits(reply: Reply) -> Option<Vec<SearchHit>> {
    match reply {
        Reply::SearchHits(hits) => Some(hits),
        _ => None,
    }
}

pub fn read_files(reply: Reply) -> Option<Vec<FileMatch>> {
    match reply {
        Reply::Files(files) => Some(files),
        _ => None,
    }
}

pub fn read_contents(reply: Reply) -> Option<ContentResults> {
    match reply {
        Reply::Workspace(WorkspaceReply::Contents(found)) => Some(*found),
        _ => None,
    }
}

pub fn read_paths(reply: Reply) -> Option<PathCompletion> {
    match reply {
        Reply::Workspace(WorkspaceReply::Paths(found)) => Some(*found),
        _ => None,
    }
}
