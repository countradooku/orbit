//! Commands and their default key bindings. Every command here is reachable
//! from the command palette, and the important ones from a visible control
//! too. Users override bindings in `<data folder>/keybindings.json`
//! ([`crate::keymap`]).
//!
//! Bindings are written with `mod`, the platform's command modifier: Cmd on
//! macOS, Ctrl elsewhere.

use gpui_kit::*;

gpui_kit::actions!(
    orbit,
    [
        NewThread,
        OpenPalette,
        GoInbox,
        GoFleet,
        GoHome,
        /// The Automations page: scheduled and triggered runs.
        GoAutomations,
        ToggleSidebar,
        ToggleReview,
        OpenSettings,
        AddProject,
        /// Opens the thread's folder in the preferred editor.
        OpenInEditor,
        StopTurn,
        NextThread,
        PreviousThread,
        FocusComposer,
        ToggleTerminal,
        ToggleBrowser,
        Quit,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        CloseSettings,
        SendAlternate,
        /// Opens the next thread that needs you.
        NextAttention,
        /// The keyboard shortcuts sheet.
        ShowShortcuts,
        /// Re-reads `keybindings.json`.
        ReloadKeybindings,
        /// Opens `keybindings.json` in the system editor, creating it first.
        OpenKeybindings,
        /// The palette in command mode (`>`).
        RunCommand,
        /// The palette in message-search mode (`#`).
        SearchMessages,
        /// The palette searching the text of the project's files (`%`).
        SearchContents,
        // The current thread.
        RenameThread,
        SettleThread,
        PinThread,
        ArchiveThread,
        /// Opens the current thread beside the others, as a tile.
        OpenBeside,
        CloseTile,
        CloseOtherTiles,
        MaximizeTile,
        FocusTileLeft,
        FocusTileRight,
        FocusTileUp,
        FocusTileDown,
        /// Clears the sidebar's multi-selection.
        ClearSelection,
        // The Needs-you deck.
        DeckNext,
        DeckPrevious,
        DeckApprove,
        DeckApproveAllOfKind,
        DeckDeny,
        DeckReply,
        DeckSnooze,
        DeckSettle,
        DeckOpen,
        /// Moves focus to the next region: the sidebar, the timeline, the
        /// composer, then each open side panel (F6).
        FocusNextRegion,
        /// Moves focus to the previous region (Shift+F6).
        FocusPreviousRegion,
        /// Opens, expands or toggles the focused row or card (Enter, Space).
        ActivateRow,
        /// Undoes the latest settle, snooze, archive, unpin or discarded
        /// draft while its notice shows.
        UndoLast,
        /// Back and forward through the places visited (threads, Inbox,
        /// Fleet, Settings…).
        GoBack,
        GoForward,
        /// A new thread in the open thread's project.
        NewThreadHere,
        /// A new thread without a project, in a scratch folder.
        NewThreadWithoutProject,
        /// The focused sidebar row's menu (Shift+F10, the Menu key).
        ShowRowMenu,
        /// Moves focus to the sidebar's next or previous row.
        NextRow,
        PreviousRow,
        /// Finds text in the files of the open thread's project.
        SearchInFiles,
        /// Focuses the search box of Settings (`/`, mod+F).
        FocusSettingsSearch,
        /// The palette's theme list, previewing the highlighted theme.
        ChangeTheme,
        /// The color scheme in turn: System, Light, Dark.
        CycleAppearance,
        /// Opens or closes the theme editor on the theme showing.
        ToggleThemeEditor,
        /// Copies the open pull request's link, else the thread's
        /// (`crate::copy_keys::reference`).
        CopyReference,
        /// Copies the open pull request's number (`#123`).
        CopyPullRequestNumber,
        /// Home's composer: where the next thread works, in turn: the
        /// current checkout, then a new worktree.
        CycleWorkspacePlace,
        /// Home's composer: the worktree used last, directly.
        UsePreviousWorktree,
        /// Home's composer: a new worktree, with its base branch list focused.
        PickBaseBranch,
        /// Home's composer: run the next thread on the next host.
        CycleHost,
        /// Hides the thread's right-hand panels (files, preview), or brings
        /// back the ones hidden.
        ToggleRightPanel,
        /// Copies the current thread's pull request address, or its
        /// `orbit://` link when it has none.
        CopyThreadReference,
        /// Puts the sidebar back to its default width.
        ResetSidebarWidth,
        /// Opens the latest closed tile again (up to 20 back).
        ReopenClosedView,
        /// Puts the `orbit` command on PATH ([`crate::cli_install`]).
        InstallCli,
        /// Removes the `orbit` command Orbit put on PATH.
        UninstallCli,
        /// The window: minimize, zoom (fill the screen's free space), and
        /// full screen, as the Window menu offers them.
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        /// The quit shortcut: quits through the gesture Settings › General
        /// picks (hold, press twice, or at once; [`crate::quit_key`]).
        QuitShortcut,
        /// macOS: Hide Orbit, Hide Others, Show All, and Bring All to Front,
        /// as the app and Window menus offer them.
        HideApp,
        HideOthers,
        ShowAll,
        BringAllToFront,
    ]
);

/// Picks option `index` (0-based) of the focused deck card: keys 1–9.
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = orbit, no_json)]
pub struct DeckPick {
    pub index: usize,
}

/// Opens the `index`-th (0-based) thread in the sidebar's order: `mod-1`…`mod-9`.
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = orbit, no_json)]
pub struct JumpToThread {
    pub index: usize,
}

/// Opens a given thread beside the others, as a tile (the thread menu's
/// "Open beside").
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = orbit, no_json)]
pub struct OpenThreadBeside {
    pub thread: u64,
}

/// Opens a given thread in the main view (a fork just made, the thread a
/// fork merged back into).
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = orbit, no_json)]
pub struct OpenThread {
    pub thread: u64,
}

/// Where a binding applies. Deck letters and `?` never fire while a text
/// field, the terminal or a preview page (`orbit_browser::PAGE_CONTEXT`,
/// which types into its own fields) has focus.
pub const IN_WORKSPACE: Option<&str> = Some("Workspace");
const OUTSIDE_TEXT: Option<&str> = Some("Workspace && !Input && !Terminal && !BrowserPage");
const IN_DECK: Option<&str> = Some("Deck && !Input");
const IN_TILES: Option<&str> = Some("Tiles");
/// A focused row or card ([`crate::ui::focusable_row`]).
const ON_ROW: Option<&str> = Some(crate::ui::ROW_CONTEXT);
/// A focused row of the sidebar.
const ON_SIDEBAR_ROW: Option<&str> = Some("Sidebar > FocusRow");
const OUTSIDE_TERMINAL: Option<&str> = Some("Workspace && !Terminal");
/// Home's composer, the only draft.
const IN_DRAFT: Option<&str> = Some("Composer && draft");

/// One default binding: keystrokes (with `mod`), command and context.
pub struct DefaultBinding {
    pub keys: &'static str,
    pub action: Box<dyn Action>,
    pub context: Option<&'static str>,
}

fn bind(keys: &'static str, action: impl Action, context: Option<&'static str>) -> DefaultBinding {
    DefaultBinding { keys, action: Box::new(action), context }
}

/// Orbit's default bindings, in the order they are registered. When an
/// action has several, the last one is the one menus and hints show.
pub fn defaults() -> Vec<DefaultBinding> {
    let mut out = vec![
        bind("mod-n", NewThread, None),
        bind("mod-shift-p", OpenPalette, None),
        bind("mod-k", OpenPalette, None),
        bind("mod-i", GoInbox, None),
        bind("mod-alt-f", GoFleet, None),
        bind("mod-shift-f", SearchContents, None),
        bind("mod-shift-u", GoAutomations, None),
        bind("mod-b", ToggleSidebar, None),
        bind("mod-r", ToggleReview, IN_WORKSPACE),
        bind("mod-,", OpenSettings, None),
        // `mod-o` opens the thread in the editor, as in T3 Code and most
        // editors' "open"; `mod-shift-o` adds a project (inside the preview
        // browser the same chord opens the page in the system browser: the
        // deeper context wins there).
        bind("mod-o", OpenInEditor, IN_WORKSPACE),
        bind("mod-shift-o", AddProject, IN_WORKSPACE),
        bind("mod-.", StopTurn, IN_WORKSPACE),
        bind("ctrl-tab", NextThread, None),
        bind("ctrl-shift-tab", PreviousThread, None),
        bind("mod-shift-]", NextThread, None),
        bind("mod-shift-[", PreviousThread, None),
        bind("mod-shift-a", NextAttention, None),
        bind("mod-l", FocusComposer, IN_WORKSPACE),
        bind("ctrl-`", ToggleTerminal, None),
        bind("mod-j", ToggleTerminal, IN_WORKSPACE),
        bind("mod-q", QuitShortcut, None),
        bind("mod-+", ZoomIn, None),
        bind("mod-=", ZoomIn, None),
        bind("mod--", ZoomOut, None),
        bind("mod-0", ResetZoom, None),
        bind("escape", CloseSettings, Some("SettingsPage")),
        bind("/", FocusSettingsSearch, Some("SettingsPage && !Input")),
        bind("mod-f", FocusSettingsSearch, Some("SettingsPage")),
        bind("mod-shift-enter", SendAlternate, Some("Composer")),
        bind("shift-/", ShowShortcuts, OUTSIDE_TEXT),
        bind("mod-/", ShowShortcuts, None),
        bind("f2", RenameThread, OUTSIDE_TEXT),
        bind("mod-shift-s", SettleThread, IN_WORKSPACE),
        bind("mod-alt-p", PinThread, IN_WORKSPACE),
        bind("mod-shift-\\", OpenBeside, IN_WORKSPACE),
        bind("escape", ClearSelection, OUTSIDE_TEXT),
        bind("mod-z", UndoLast, OUTSIDE_TEXT),
        bind("mod-shift-n", NewThreadHere, None),
        bind("mod-alt-n", NewThreadWithoutProject, None),
        bind("alt-left", GoBack, OUTSIDE_TEXT),
        bind("alt-right", GoForward, OUTSIDE_TEXT),
        bind("mod-[", GoBack, OUTSIDE_TERMINAL),
        bind("mod-]", GoForward, OUTSIDE_TERMINAL),
        // In the workspace, not everywhere: a context-free binding outranks
        // every contextual one, and Home's draft takes mod+shift+h.
        bind("mod-shift-h", SearchInFiles, IN_WORKSPACE),
        bind("mod-alt-a", ChangeTheme, None),
        bind("mod-alt-shift-a", CycleAppearance, None),
        bind("mod-alt-shift-t", ToggleThemeEditor, None),
        // Not in a terminal, where Ctrl+Shift+C copies and Ctrl+Shift+K clears.
        bind("mod-shift-c", CopyReference, OUTSIDE_TERMINAL),
        bind("mod-shift-k", CopyPullRequestNumber, OUTSIDE_TERMINAL),
        // Home's composer (a draft): the controls under it, as in T3 Code.
        // mod+shift+g and mod+shift+h keep their meaning everywhere else.
        bind("mod-shift-x", CycleWorkspacePlace, IN_DRAFT),
        bind("mod-shift-l", UsePreviousWorktree, IN_DRAFT),
        bind("mod-shift-g", PickBaseBranch, IN_DRAFT),
        bind("mod-shift-h", CycleHost, IN_DRAFT),
        bind("mod-alt-b", ToggleRightPanel, Some("Thread")),
        // The right panel: its tabs, the details card and the preview.
        bind("mod-t", crate::thread::right_panel::NewRightTab, Some("RightPanel")),
        bind("mod-w", crate::thread::right_panel::CloseRightTab, Some("RightPanel")),
        bind("mod-alt-d", crate::thread::right_panel::ToggleThreadDetails, Some("Thread")),
        bind("mod-shift-b", ToggleBrowser, Some("Thread")),
        // The sidebar's rows.
        bind("shift-f10", ShowRowMenu, ON_SIDEBAR_ROW),
        bind("menu", ShowRowMenu, ON_SIDEBAR_ROW),
        bind("down", NextRow, ON_SIDEBAR_ROW),
        bind("up", PreviousRow, ON_SIDEBAR_ROW),
        // Regions and focused rows.
        bind("f6", FocusNextRegion, None),
        bind("shift-f6", FocusPreviousRegion, None),
        bind("enter", ActivateRow, ON_ROW),
        bind("space", ActivateRow, ON_ROW),
        // Tiles.
        bind("mod-w", CloseTile, IN_TILES),
        bind("mod-shift-t", ReopenClosedView, IN_WORKSPACE),
        bind("mod-alt-enter", MaximizeTile, IN_TILES),
        bind("mod-alt-left", FocusTileLeft, IN_TILES),
        bind("mod-alt-right", FocusTileRight, IN_TILES),
        bind("mod-alt-up", FocusTileUp, IN_TILES),
        bind("mod-alt-down", FocusTileDown, IN_TILES),
        // The deck: one key per decision.
        bind("down", DeckNext, IN_DECK),
        bind("j", DeckNext, IN_DECK),
        bind("up", DeckPrevious, IN_DECK),
        bind("k", DeckPrevious, IN_DECK),
        bind("a", DeckApprove, IN_DECK),
        bind("shift-a", DeckApproveAllOfKind, IN_DECK),
        bind("d", DeckDeny, IN_DECK),
        bind("r", DeckReply, IN_DECK),
        bind("s", DeckSnooze, IN_DECK),
        bind("e", DeckSettle, IN_DECK),
        bind("enter", DeckOpen, IN_DECK),
    ];
    const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
    const JUMPS: [&str; 9] = ["mod-1", "mod-2", "mod-3", "mod-4", "mod-5", "mod-6", "mod-7", "mod-8", "mod-9"];
    for (index, keys) in DIGITS.into_iter().enumerate() {
        out.push(bind(keys, DeckPick { index }, IN_DECK));
    }
    for (index, keys) in JUMPS.into_iter().enumerate() {
        out.push(bind(keys, JumpToThread { index }, IN_WORKSPACE));
    }
    // The standard macOS keys of the app menu's Hide items.
    if cfg!(target_os = "macos") {
        out.push(bind("cmd-h", HideApp, None));
        out.push(bind("cmd-alt-h", HideOthers, None));
    }
    out
}

/// `mod-` as this platform spells it.
pub fn expand_mod(keys: &str) -> String {
    keys.replace("mod-", if cfg!(target_os = "macos") { "cmd-" } else { "ctrl-" })
}

/// The macOS or the other platforms' spelling of a binding. `KeyBinding::new`
/// parses statically, so it does not accept the `secondary-` alias.
pub const fn platform(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { mac } else { other }
}

#[cfg(test)]
mod tests {
    use super::{defaults, expand_mod};
    use gpui_kit::{KeyBindingContextPredicate, Keystroke};

    #[test]
    fn mod_is_the_platform_modifier() {
        let expected = if cfg!(target_os = "macos") { "cmd-shift-p" } else { "ctrl-shift-p" };
        assert_eq!(expand_mod("mod-shift-p"), expected);
        // `mod--` is zoom out: the trailing `-` is the key.
        assert!(expand_mod("mod--").ends_with("--"));
        assert_eq!(expand_mod("ctrl-tab"), "ctrl-tab");
    }

    #[test]
    fn plain_keys_stay_out_of_preview_pages() {
        // `?`, Escape, F2 and Ctrl+Z belong to a page's own fields while it has the keyboard.
        let page = format!("!{}", orbit_browser::PAGE_CONTEXT);
        assert!(super::OUTSIDE_TEXT.is_some_and(|context| context.contains(&page)));
    }

    #[test]
    fn every_default_parses() {
        for binding in defaults() {
            let keys: &'static str = Box::leak(expand_mod(binding.keys).into_boxed_str());
            for stroke in keys.split_whitespace() {
                assert!(Keystroke::parse(stroke).is_ok(), "{} does not parse", binding.keys);
            }
            if let Some(context) = binding.context {
                assert!(KeyBindingContextPredicate::parse(context).is_ok(), "{context} does not parse");
            }
        }
    }
}
