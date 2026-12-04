//! The navigation: every page by name, its group and its icon. Pages are
//! found by name, never by position, so adding one moves nothing else.

use gpui_kit::component::Icon;

use crate::assets::Lucide;

/// The navigation's groups, in order. A group's name never repeats a page's
/// (an "Agents" group over an "Agents" page reads twice), and none is a
/// catch-all like "More".
pub(super) const GROUPS: [&str; 5] = ["Preferences", "AI", "Code", "Connections", "App"];

pub(super) struct NavPage {
    pub title: &'static str,
    pub group: &'static str,
    icon: Lucide,
}

impl NavPage {
    pub fn icon(&self) -> Icon {
        Icon::new(self.icon)
    }
}

const fn page(title: &'static str, group: &'static str, icon: Lucide) -> NavPage {
    NavPage { title, group, icon }
}

pub(super) const GENERAL: &str = "General";
pub(super) const APPEARANCE: &str = "Appearance";
pub(super) const CHAT: &str = "Chat";
pub(super) const COMPOSER: &str = "Composer";
pub(super) const NOTIFICATIONS: &str = "Notifications";
pub(super) const KEYBOARD: &str = "Keyboard";
pub(super) const AGENTS: &str = "Agents";
pub(super) const THREADS: &str = "Threads";
pub(super) const WORKSPACE: &str = "Workspace & Git";
pub(super) const DIFFS: &str = "Diffs";
pub(super) const INTEGRATIONS: &str = "Integrations";
pub(super) const MAINTENANCE: &str = "Maintenance";
pub(super) const DATA: &str = "Data & Privacy";
pub(super) const ABOUT: &str = "About";

/// Every page, in the order the navigation lists them.
pub(super) const PAGES: &[NavPage] = &[
    page(GENERAL, "Preferences", Lucide::Settings2),
    page(APPEARANCE, "Preferences", Lucide::Palette),
    page(CHAT, "Preferences", Lucide::MessageSquareText),
    page(COMPOSER, "Preferences", Lucide::SquarePen),
    page(crate::voice::settings::PAGE_TITLE, "Preferences", Lucide::Mic),
    page(NOTIFICATIONS, "Preferences", Lucide::Bell),
    page(THREADS, "Preferences", Lucide::ListTodo),
    page(KEYBOARD, "Preferences", Lucide::Keyboard),
    page(AGENTS, "AI", Lucide::Bot),
    page(crate::usage::settings::PAGE_TITLE, "AI", Lucide::Gauge),
    page(crate::project::settings::PAGE_TITLE, "Code", Lucide::Folder),
    page(WORKSPACE, "Code", Lucide::GitBranch),
    page(crate::forge::source_control::PAGE_TITLE, "Code", Lucide::GitMerge),
    page(DIFFS, "Code", Lucide::FileDiff),
    page(crate::hosts::page::PAGE_TITLE, "Connections", Lucide::Server),
    page(INTEGRATIONS, "Connections", Lucide::Plug),
    page(crate::bots::page::PAGE_TITLE, "Connections", Lucide::MessagesSquare),
    page(super::outside::PAGE_TITLE, "Connections", Lucide::KeyRound),
    page(crate::plugins::page::PAGE_TITLE, "App", Lucide::Puzzle),
    page(MAINTENANCE, "App", Lucide::Wrench),
    page(DATA, "App", Lucide::HardDrive),
    page(crate::update::SETTINGS_PAGE_TITLE, "App", Lucide::CircleArrowUp),
    page(ABOUT, "App", Lucide::Info),
];

#[cfg(test)]
mod tests {
    use super::{GROUPS, PAGES};

    #[test]
    fn every_page_has_its_own_name_and_icon_and_a_known_group() {
        for (ix, page) in PAGES.iter().enumerate() {
            assert!(GROUPS.contains(&page.group), "{} is in no group", page.title);
            for other in &PAGES[ix + 1..] {
                assert_ne!(page.title, other.title);
                assert_ne!(page.icon, other.icon, "{} and {} share an icon", page.title, other.title);
            }
            assert!(!page.title.contains('/'), "{}: a slash would break row ids", page.title);
            assert!(!GROUPS.contains(&page.title), "{} is also a group's name", page.title);
        }
    }

    #[test]
    fn groups_are_contiguous_and_in_order() {
        let order: Vec<usize> = PAGES.iter().map(|p| GROUPS.iter().position(|g| *g == p.group).unwrap()).collect();
        assert!(order.windows(2).all(|w| w[0] <= w[1]), "{order:?}");
    }
}
