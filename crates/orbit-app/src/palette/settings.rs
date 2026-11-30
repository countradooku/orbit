//! Settings as palette rows: the pages of Settings and the groups on them,
//! so typing "worktree cleanup" or "dark theme" opens Settings there.
//!
//! The list is written out by hand and mirrors `crate::settings::page`'s
//! page and group order. When Settings grows its own search index, replace
//! [`entries`] with it; the palette only needs a label, where it lives and
//! words to match.

use gpui_kit::component::setting::SelectIndex;
use gpui_kit::*;

/// A place in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub label: &'static str,
    /// The page it is on (its own label for a page).
    pub page: &'static str,
    pub page_ix: usize,
    /// `None` for the page itself.
    pub group_ix: Option<usize>,
    /// More words that find it.
    pub keywords: &'static str,
}

const fn page(label: &'static str, page_ix: usize, keywords: &'static str) -> Entry {
    Entry { label, page: label, page_ix, group_ix: None, keywords }
}

const fn group(label: &'static str, page: &'static str, page_ix: usize, group_ix: usize, keywords: &'static str) -> Entry {
    Entry { label, page, page_ix, group_ix: Some(group_ix), keywords }
}

/// Every place the palette can open Settings at.
pub fn entries() -> Vec<Entry> {
    vec![
        page("General", 0, "preferences access permission default"),
        group("Confirm before deleting a thread", "General", 0, 1, "confirmations delete"),
        group("Stop idle agents", "General", 0, 2, "agent processes idle memory session"),
        page("Appearance", 1, "look"),
        group("Theme", "Appearance", 1, 0, "dark light mode color colour"),
        group("Text size and fonts", "Appearance", 1, 1, "font zoom scale code terminal"),
        group("Chat width", "Appearance", 1, 2, "layout wide narrow"),
        group("Clock", "Appearance", 1, 3, "time 24-hour format"),
        group("Reduce motion", "Appearance", 1, 4, "animation motion"),
        page("Composer", 2, "send enter queue steer keys"),
        page("Voice", 3, "dictation speech microphone whisper"),
        page("Agents", 4, "providers models binary environment claude codex opencode pi"),
        page("Workspace & Git", 5, "git"),
        group("Worktrees", "Workspace & Git", 5, 0, "branch folder location"),
        group("Worktree cleanup", "Workspace & Git", 5, 1, "remove delete inactive merged"),
        group("Review", "Workspace & Git", 5, 2, "diff side by side wrap tests"),
        group("Git", "Workspace & Git", 5, 3, "commit push pull request"),
        page("Projects", 6, "scripts setup run targets env orbit.toml"),
        page("Integrations", 7, "gitlab linear jira tracker issues"),
        page("Bots", 8, "telegram slack discord chat guard"),
        page("Usage", 9, "limits quota accounts failover"),
        page("Notifications", 10, "sounds alerts toast"),
        page("Keyboard", 11, "shortcuts keybindings keymap"),
        page("Hosts", 12, "remote ssh wsl computers"),
        page("Plugins", 13, "extensions add-ons themes"),
        page("Data & Privacy", 14, "storage folder telemetry"),
        group("Maintenance", "Data & Privacy", 14, 1, "checkpoints prune clean storage"),
        page("Updates", 15, "version release channel"),
        page("About", 16, "version build"),
    ]
}

/// Where the next opening of Settings should land.
#[derive(Default)]
struct Request(Option<SelectIndex>);

impl Global for Request {}

/// Opens Settings at `entry`.
pub fn open(entry: &Entry, window: &mut Window, cx: &mut App) {
    cx.default_global::<Request>().0 = Some(SelectIndex { page_ix: entry.page_ix, group_ix: entry.group_ix });
    window.dispatch_action(Box::new(crate::actions::OpenSettings), cx);
}

/// Where Settings was asked to open from the palette (consumed).
pub fn take_request(cx: &mut App) -> Option<SelectIndex> {
    cx.try_global::<Request>()?;
    cx.global_mut::<Request>().0.take()
}

#[cfg(test)]
mod tests {
    use super::entries;

    #[test]
    fn every_entry_names_a_page_that_is_listed() {
        let entries = entries();
        for entry in &entries {
            let page = entries.iter().find(|e| e.label == entry.page && e.group_ix.is_none());
            let page = page.unwrap_or_else(|| panic!("{} is on an unlisted page", entry.label));
            assert_eq!(page.page_ix, entry.page_ix, "{}", entry.label);
        }
    }
}
