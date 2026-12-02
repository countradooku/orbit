//! Threads related to this one: its parent, the forks made from it, the
//! threads its agent started, and its side chats. Each opens beside the
//! thread or in its place (Settings › Chat › Open subagents and linked
//! threads), and a tool call that started a thread links to it.

use orbit_proto::*;

use super::ThreadView;
use super::view_prefs::SideThreadTarget;

/// How a related thread relates to this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Parent,
    /// A copy of this thread up to a point.
    Fork,
    /// A thread this thread's agent started (`orbit new`, a team worker).
    Started,
    SideChat,
}

impl Relation {
    pub fn label(self) -> &'static str {
        match self {
            Relation::Parent => "Parent",
            Relation::Fork => "Fork",
            Relation::Started => "Started here",
            Relation::SideChat => "Side chat",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Related {
    pub thread: ThreadId,
    pub relation: Relation,
    pub label: String,
    /// It works now (or waits on you).
    pub running: bool,
}

/// The threads related to `id`: its parent first, then forks, started
/// threads and side chats, newest first in each.
pub fn related_threads(id: ThreadId, threads: &std::collections::HashMap<ThreadId, Thread>, forks: &[ThreadId]) -> Vec<Related> {
    let mut out = Vec::new();
    let Some(me) = threads.get(&id) else { return out };
    if let Some(parent) = me.parent.filter(|_| !me.side).and_then(|p| threads.get(&p)) {
        out.push(Related { thread: parent.id, relation: Relation::Parent, label: super::display_title(parent).to_owned(), running: parent.status.is_busy() });
    }
    let mut children: Vec<&Thread> = threads.values().filter(|t| t.parent == Some(id) && !t.archived).collect();
    children.sort_by_key(|t| std::cmp::Reverse(t.created_ms));
    for relation in [Relation::Fork, Relation::Started, Relation::SideChat] {
        for t in &children {
            let of = if t.side {
                Relation::SideChat
            } else if forks.contains(&t.id) {
                Relation::Fork
            } else {
                Relation::Started
            };
            if of == relation {
                let label = if t.side && t.title.trim().is_empty() { "Side chat".to_owned() } else { super::display_title(t).to_owned() };
                out.push(Related { thread: t.id, relation, label, running: t.status.is_busy() });
            }
        }
    }
    out
}

/// The threads related to the view's thread.
pub fn related(this: &ThreadView, cx: &gpui_kit::App) -> Vec<Related> {
    let state = this.app.read(cx).state();
    let forks: Vec<ThreadId> = state
        .timeline(this.id)
        .map(|t| {
            t.items()
                .iter()
                .filter_map(|i| match &i.body {
                    ItemBody::Lifecycle(Lifecycle::ForkedInto { thread, .. }) => Some(*thread),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    related_threads(this.id, &state.threads, &forks)
}

/// The thread a tool call started, by the id in its output: Orbit's
/// `start_thread` tool, or `orbit new` / `orbit spawn` run as a command.
pub fn created_thread_id(call: &ToolCall) -> Option<ThreadId> {
    let tool = call.name.ends_with("start_thread") || call.name.ends_with("open_side_chat");
    let command = call.kind == ToolKind::Command && {
        let text = format!("{} {}", call.title, call.input);
        text.contains("orbit new") || text.contains("orbit spawn")
    };
    if !(tool || command) {
        return None;
    }
    let at = call.output.find("thr_")?;
    let hex: String = call.output[at + 4..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    if hex.is_empty() {
        return None;
    }
    format!("thr_{hex}").parse().ok()
}

impl ThreadView {
    /// Opens a related thread where Settings › Chat says: beside this one,
    /// or in its place.
    pub(crate) fn open_linked(&mut self, id: ThreadId, window: &mut gpui_kit::Window, cx: &mut gpui_kit::Context<Self>) {
        match crate::prefs::get(cx).side_thread_target {
            SideThreadTarget::SidePanel => self.open_surface(super::right_panel::Surface::Thread(id), window, cx),
            SideThreadTarget::MainView => cx.emit(super::ThreadViewEvent::Open(id)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: u64, parent: Option<u64>, side: bool, title: &str) -> Thread {
        Thread { id: ThreadId(id), parent: parent.map(ThreadId), side, title: title.into(), created_ms: id, ..Default::default() }
    }

    #[test]
    fn lineage_lists_the_parent_forks_started_threads_and_side_chats() {
        let threads: std::collections::HashMap<ThreadId, Thread> = [
            thread(1, None, false, "Root"),
            thread(2, Some(1), false, "Me"),
            thread(3, Some(2), false, "A fork"),
            thread(4, Some(2), false, "A worker"),
            thread(5, Some(2), true, ""),
            thread(6, Some(3), false, "Grandchild"),
        ]
        .into_iter()
        .map(|t| (t.id, t))
        .collect();
        let found = related_threads(ThreadId(2), &threads, &[ThreadId(3)]);
        let got: Vec<(u64, Relation, &str)> = found.iter().map(|r| (r.thread.0, r.relation, r.label.as_str())).collect();
        assert_eq!(got, [(1, Relation::Parent, "Root"), (3, Relation::Fork, "A fork"), (4, Relation::Started, "A worker"), (5, Relation::SideChat, "Side chat")]);
        // A side chat has no parent row: it belongs to its thread.
        assert!(related_threads(ThreadId(5), &threads, &[]).is_empty());
    }

    #[test]
    fn a_call_that_started_a_thread_names_it() {
        let call = |name: &str, kind: ToolKind, title: &str, output: &str| ToolCall {
            call_id: "c".into(),
            kind,
            name: name.into(),
            title: title.into(),
            input: String::new(),
            output: output.into(),
            output_blob: None,
            exit_code: Some(0),
            files: Vec::new(),
        };
        let tool = call("mcp__orbit__start_thread", ToolKind::Mcp, "", r#"{"thread":"thr_1a2b","title":"Fix"}"#);
        assert_eq!(created_thread_id(&tool), Some(ThreadId(0x1a2b)));
        let shell = call("Bash", ToolKind::Command, "orbit new \"Fix the tests\" --worktree", "thr_ff  Fix the tests\n");
        assert_eq!(created_thread_id(&shell), Some(ThreadId(0xff)));
        let other = call("Bash", ToolKind::Command, "grep thr_ logs", "thr_12 seen");
        assert_eq!(created_thread_id(&other), None, "only calls that start threads");
    }
}
