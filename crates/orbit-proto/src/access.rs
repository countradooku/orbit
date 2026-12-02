//! What a read-only connection may do: read, and triage threads.
//!
//! A shared host can let a paired device read and triage only
//! ([`crate::ShareCommand::SetReadOnly`]): it follows threads, opens them,
//! reads diffs, files, pull requests and usage, and settles, snoozes, wakes
//! and marks threads read or unread. Anything else is refused at the host,
//! and the device's menus leave it out. Commands are allowed by name, so a
//! command added later is refused until it is listed here.

use crate::git::GitCommand;
use crate::review::ReviewCommand;
use crate::threads::ThreadsCommand;
use crate::*;

/// What the host answers a read-only device's refused command.
pub const READ_ONLY_REFUSAL: &str = "This device can only read and triage threads on that computer. Ask there for full access.";

impl ThreadPatch {
    /// Whether the patch only triages: settles or brings back, snoozes or
    /// wakes, marks read or unread.
    pub fn is_triage(&self) -> bool {
        self.title.is_none() && self.config.is_none() && self.archived.is_none() && self.pinned.is_none()
    }
}

impl Command {
    /// Whether a read-only connection may send this command.
    pub fn allowed_read_only(&self) -> bool {
        match self {
            Command::UpdateThread { patch, .. } => patch.is_triage(),
            Command::OpenThread { .. }
            | Command::CloseThread { .. }
            | Command::OpenThreadTail { .. }
            | Command::ReadEarlier { .. }
            | Command::ReadTimeline { .. }
            | Command::Diff { .. }
            | Command::Branches { .. }
            | Command::Search { .. }
            | Command::ReadBlob { .. }
            | Command::SearchFiles { .. }
            | Command::ExportThread { .. }
            | Command::TurnPrompts { .. }
            | Command::ListTerminals
            | Command::ReadTerminal { .. }
            | Command::Policy => true,
            Command::Threads(command) => matches!(command, ThreadsCommand::State),
            Command::Theme(command) => matches!(command, crate::theme::ThemeCommand::List | crate::theme::ThemeCommand::Get { .. }),
            Command::Workspace(command) => matches!(
                command,
                WorkspaceCommand::ReadFile { .. }
                    | WorkspaceCommand::ListDir { .. }
                    | WorkspaceCommand::Status { .. }
                    | WorkspaceCommand::MemoryFiles { .. }
                    | WorkspaceCommand::Worktrees { .. }
                    | WorkspaceCommand::SearchContents { .. }
                    | WorkspaceCommand::WorktreeSize { .. }
                    | WorkspaceCommand::CompletePath { .. }
            ),
            Command::Forge(command) => matches!(
                command,
                ForgeCommand::Info { .. }
                    | ForgeCommand::PullRequests { .. }
                    | ForgeCommand::PullRequest { .. }
                    | ForgeCommand::Issues { .. }
                    | ForgeCommand::Issue { .. }
                    | ForgeCommand::Integrations
                    | ForgeCommand::Links { .. }
                    | ForgeCommand::PullRequestDiff { .. }
                    | ForgeCommand::CheckLog { .. }
                    | ForgeCommand::SourceControl
            ),
            Command::Usage(command) => matches!(command, UsageCommand::Board | UsageCommand::Stats { .. }),
            Command::Git(command) => {
                matches!(command, GitCommand::Branches { .. } | GitCommand::Status { .. } | GitCommand::Progress { .. } | GitCommand::FileContext { .. })
            }
            Command::Review(command) => {
                matches!(**command, ReviewCommand::Diff { .. } | ReviewCommand::Commits { .. } | ReviewCommand::FileContext { .. })
            }
            Command::Host(command) => matches!(
                command,
                HostCommand::Activity
                    | HostCommand::AttachUi
                    | HostCommand::Hold { .. }
                    | HostCommand::Ping
                    | HostCommand::Resources
                    | HostCommand::Servers
                    | HostCommand::Processes
                    | HostCommand::Terminals
                    // Watching a terminal: no input, no resize, no wake.
                    | HostCommand::ObserveTerminal { .. }
                    | HostCommand::TerminalReady { .. }
                    | HostCommand::Devices(DeviceCommand::List | DeviceCommand::Screen { .. })
            ),
            Command::Maintenance(command) => matches!(command, MaintenanceCommand::LastRuns),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_and_triage_pass_everything_else_is_refused() {
        let thread = ThreadId(1);
        let triage = |patch: ThreadPatch| Command::UpdateThread { id: thread, patch }.allowed_read_only();
        assert!(triage(ThreadPatch { settled: Some(true), ..Default::default() }));
        assert!(triage(ThreadPatch { snooze_until: Some(Some(5)), ..Default::default() }));
        assert!(triage(ThreadPatch { unread: Some(false), ..Default::default() }));
        assert!(!triage(ThreadPatch { pinned: Some(true), ..Default::default() }), "pinning arranges, it isn't triage");
        assert!(!triage(ThreadPatch { title: Some("x".into()), ..Default::default() }));
        assert!(!triage(ThreadPatch { archived: Some(true), settled: Some(true), ..Default::default() }));
        assert!(Command::OpenThread { id: thread }.allowed_read_only());
        assert!(Command::Threads(ThreadsCommand::State).allowed_read_only());
        assert!(!Command::Threads(ThreadsCommand::Reorder { list: ThreadList::Pinned, order: vec![] }).allowed_read_only());
        assert!(!Command::Send { thread, text: "hi".into(), attachments: vec![], steer: false }.allowed_read_only());
        assert!(!Command::DeleteThread { id: thread }.allowed_read_only());
        assert!(!Command::Interrupt { thread }.allowed_read_only());
    }

    #[test]
    fn a_read_only_device_watches_terminals_but_cannot_type_into_them() {
        let term = TermId(7);
        assert!(Command::Host(HostCommand::ObserveTerminal { term }).allowed_read_only());
        assert!(Command::Host(HostCommand::TerminalReady { term }).allowed_read_only());
        assert!(Command::Host(HostCommand::Terminals).allowed_read_only());
        assert!(Command::ReadTerminal { term, max_bytes: 10 }.allowed_read_only());
        // Typing, pasting, resizing, waking and taking a terminal over are refused.
        assert!(!Command::TerminalInput { term, data: b"ls\r".to_vec() }.allowed_read_only());
        assert!(!Command::ResizeTerminal { term, cols: 80, rows: 24 }.allowed_read_only());
        assert!(!Command::CloseTerminal { term }.allowed_read_only());
        assert!(!Command::Host(HostCommand::WakeTerminal { term }).allowed_read_only());
        assert!(!Command::Host(HostCommand::ReattachTerminal { term, cols: 80, rows: 24, wake: false }).allowed_read_only());
        let thread = ThreadId(1);
        assert!(!Command::Host(HostCommand::AttachTerminal { thread, cwd: "/".into(), cols: 80, rows: 24, wake: false }).allowed_read_only());
        assert!(!Command::Host(HostCommand::NewTerminal { thread, cwd: "/".into(), cols: 80, rows: 24 }).allowed_read_only());
        assert!(!Command::RunInTerminal { cwd: "/".into(), command: "ls".into(), cols: 80, rows: 24 }.allowed_read_only());
    }
}
