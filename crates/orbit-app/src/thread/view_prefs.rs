//! This computer's choices for the thread view (Settings › Chat): where
//! linked threads open, what the screen reader hears, and the thread
//! details card's items and their order.

use serde::{Deserialize, Serialize};

/// Where a subagent's transcript, a side chat and a linked thread (a fork,
/// a thread the agent started, its parent) open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SideThreadTarget {
    /// A tab of the right panel, beside the thread.
    #[default]
    SidePanel,
    /// In place of the thread (a subagent's transcript in a dialog).
    MainView,
}

impl SideThreadTarget {
    pub const ALL: [SideThreadTarget; 2] = [SideThreadTarget::SidePanel, SideThreadTarget::MainView];

    pub fn label(self) -> &'static str {
        match self {
            SideThreadTarget::SidePanel => "Side panel",
            SideThreadTarget::MainView => "Main view",
        }
    }
}

/// What the screen reader is told about the open thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Announcements {
    Off,
    /// Status changes: working, needs you, finished, failed.
    #[default]
    Status,
    /// Status and each finished reply.
    Messages,
    /// Status, replies and each step of the agent's work.
    Everything,
}

impl Announcements {
    pub const ALL: [Announcements; 4] = [Announcements::Off, Announcements::Status, Announcements::Messages, Announcements::Everything];

    pub fn label(self) -> &'static str {
        match self {
            Announcements::Off => "Off",
            Announcements::Status => "Status",
            Announcements::Messages => "Status and messages",
            Announcements::Everything => "Everything",
        }
    }
}

/// One item of the thread details card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DetailItem {
    Environment,
    OpenIn,
    Scripts,
    Branch,
    GitActions,
    Changes,
    Servers,
    Automations,
    Lineage,
    SideChats,
    Tasks,
    Usage,
    Context,
    MachineLoad,
    Connectors,
    Outputs,
    BackgroundTasks,
}

impl DetailItem {
    /// Every item, in the default order.
    pub const ALL: [DetailItem; 17] = [
        DetailItem::Environment,
        DetailItem::Context,
        DetailItem::Connectors,
        DetailItem::Outputs,
        DetailItem::Changes,
        DetailItem::BackgroundTasks,
        DetailItem::Branch,
        DetailItem::GitActions,
        DetailItem::OpenIn,
        DetailItem::Scripts,
        DetailItem::Servers,
        DetailItem::Automations,
        DetailItem::Lineage,
        DetailItem::SideChats,
        DetailItem::Tasks,
        DetailItem::Usage,
        DetailItem::MachineLoad,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DetailItem::Environment => "Environment",
            DetailItem::OpenIn => "Open in",
            DetailItem::Scripts => "Scripts",
            DetailItem::Branch => "Branch",
            DetailItem::GitActions => "Git actions",
            DetailItem::Changes => "Changes",
            DetailItem::Servers => "Servers",
            DetailItem::Automations => "Automations",
            DetailItem::Lineage => "Lineage",
            DetailItem::SideChats => "Side chats",
            DetailItem::Tasks => "Tasks",
            DetailItem::Usage => "Usage",
            DetailItem::Context => "Context",
            DetailItem::MachineLoad => "Machine load",
            DetailItem::Connectors => "Connectors",
            DetailItem::Outputs => "Outputs",
            DetailItem::BackgroundTasks => "Background tasks",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            DetailItem::Environment => "Where the thread works: the checkout or its worktree, and the host",
            DetailItem::OpenIn => "Open the folder in your editor or file manager",
            DetailItem::Scripts => "The project's scripts, to run from the card",
            DetailItem::Branch => "The branch and how far it is from its upstream",
            DetailItem::GitActions => "Commit, push and open a pull request",
            DetailItem::Changes => "Files changed and lines added and removed",
            DetailItem::Servers => "Local servers the thread started",
            DetailItem::Automations => "Automations that post into this thread",
            DetailItem::Lineage => "Parent, forks, subagents and previous agents",
            DetailItem::SideChats => "The thread's side chats, with how many run",
            DetailItem::Tasks => "The agent's plan and its progress",
            DetailItem::Usage => "Tokens and cost so far",
            DetailItem::Context => "How full the context window is",
            DetailItem::MachineLoad => "The host's processor and memory use",
            DetailItem::Connectors => "The MCP servers the thread's agent gets",
            DetailItem::Outputs => "Files, pages and messages the agent sent you",
            DetailItem::BackgroundTasks => "Subagents and commands still running after their turn",
        }
    }

    /// Off unless chosen (it is read every few seconds).
    fn on_by_default(self) -> bool {
        self != DetailItem::MachineLoad
    }
}

/// The details card's items in their order, each shown or hidden.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetailsPrefs {
    pub items: Vec<(DetailItem, bool)>,
}

impl Default for DetailsPrefs {
    fn default() -> Self {
        Self { items: DetailItem::ALL.iter().map(|i| (*i, i.on_by_default())).collect() }
    }
}

impl DetailsPrefs {
    /// Every item once, in the saved order, with items this build added
    /// at the end (an older file, an edited one).
    pub fn normalized(&self) -> Vec<(DetailItem, bool)> {
        let mut out: Vec<(DetailItem, bool)> = Vec::new();
        for (item, shown) in &self.items {
            if !out.iter().any(|(i, _)| i == item) {
                out.push((*item, *shown));
            }
        }
        for item in DetailItem::ALL {
            if !out.iter().any(|(i, _)| *i == item) {
                out.push((item, item.on_by_default()));
            }
        }
        out
    }

    /// The items shown, in order.
    pub fn shown(&self) -> Vec<DetailItem> {
        self.normalized().into_iter().filter(|(_, on)| *on).map(|(i, _)| i).collect()
    }

    pub fn set_shown(&mut self, item: DetailItem, shown: bool) {
        let mut items = self.normalized();
        if let Some(entry) = items.iter_mut().find(|(i, _)| *i == item) {
            entry.1 = shown;
        }
        self.items = items;
    }

    /// Moves `item` to position `to` (clamped).
    pub fn move_to(&mut self, item: DetailItem, to: usize) {
        let mut items = self.normalized();
        let Some(from) = items.iter().position(|(i, _)| *i == item) else { return };
        let entry = items.remove(from);
        items.insert(to.min(items.len()), entry);
        self.items = items;
    }

    /// Moves `item` one place up (`-1`) or down (`1`).
    pub fn step(&mut self, item: DetailItem, by: isize) {
        let Some(at) = self.normalized().iter().position(|(i, _)| *i == item) else { return };
        let to = (at as isize + by).max(0) as usize;
        self.move_to(item, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_keep_every_item_once_in_the_chosen_order() {
        let mut prefs = DetailsPrefs { items: vec![(DetailItem::Usage, true), (DetailItem::Usage, false), (DetailItem::Branch, false)] };
        let items = prefs.normalized();
        assert_eq!(items.len(), DetailItem::ALL.len());
        assert_eq!(items[0], (DetailItem::Usage, true), "the first entry wins");
        assert_eq!(items[1], (DetailItem::Branch, false));
        assert!(!prefs.shown().contains(&DetailItem::Branch));
        assert!(!prefs.shown().contains(&DetailItem::MachineLoad), "off unless chosen");
        prefs.set_shown(DetailItem::Branch, true);
        prefs.move_to(DetailItem::Branch, 0);
        assert_eq!(prefs.shown()[0], DetailItem::Branch);
        prefs.step(DetailItem::Branch, 1);
        assert_eq!(prefs.shown()[..2], [DetailItem::Usage, DetailItem::Branch]);
        prefs.step(DetailItem::Usage, -1);
        assert_eq!(prefs.shown()[0], DetailItem::Usage, "already first");
    }

    #[test]
    fn an_empty_file_gets_the_defaults() {
        let prefs: DetailsPrefs = sonic_rs::from_str("{}").unwrap();
        assert_eq!(prefs, DetailsPrefs::default());
        assert_eq!(sonic_rs::from_str::<Announcements>("\"Everything\"").unwrap(), Announcements::Everything);
    }
}
