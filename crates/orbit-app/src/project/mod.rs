//! Projects: their settings page, run targets and live git status.
//!
//! * [`settings`] is Settings › Projects: name, icon, base branch, the agent
//!   new threads start with, worktree scripts, run targets, shared files,
//!   ports, environment, import from the repository, archive and remove.
//! * [`runs`] runs a project's targets in a thread's workspace: the header's
//!   Run control, the palette's rows and the terminal dock's tabs.
//! * [`scripts`] is the run target editor (with Test and a key of its
//!   own) and binds the targets' keys.
//! * [`picker`] is where a new thread works (checkout, new worktree from a
//!   base, a previous worktree), under Home's composer.
//! * [`worktrees`] says what deleting a thread does to its worktree, and
//!   previews and runs the worktree cleanup policies.
//! * [`new_project`] makes a project from scratch: a folder, git init.
//! * [`prompt_link`] copies a draft as `orbit://new?prompt=…` and opens
//!   such links in Home's composer.
//! * [`GitBadge`] is a checkout's branch, ahead/behind, changes and
//!   conflicts, as the sidebar and the thread header show them.

pub mod clone;
pub mod new_project;
pub mod order;
pub mod picker;
pub mod prompt_link;
pub mod runs;
pub mod scripts;
pub mod settings;
pub mod setup;
pub mod worktrees;
pub mod worktree_prefs;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::assets::Lucide;

pub use runs::{RunDock, RunDockEvent};

/// Binds the projects' keys.
pub fn init(cx: &mut App) {
    runs::init(cx);
    scripts::init(cx);
    worktrees::init(cx);
}

/// Folders dropped on the sidebar become projects (each opens Home on it);
/// files are left alone.
pub fn add_dropped_folders(
    app: &Entity<crate::app_state::AppState>,
    workspace: &WeakEntity<crate::shell::Workspace>,
    paths: &[std::path::PathBuf],
    window: &mut Window,
    cx: &mut App,
) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::notification::Notification;
    if !app.read(cx).active_entry().is_local() {
        let message = "Projects on another computer are added from its own folders: use Add project….";
        window.push_notification(Notification::info(message).title("Folders from this computer can’t be added there"), cx);
        return;
    }
    let folders: Vec<String> = paths.iter().filter(|p| p.is_dir()).map(|p| p.display().to_string()).collect();
    if folders.is_empty() {
        window.push_notification(Notification::info("Drop a folder to add it as a project."), cx);
        return;
    }
    for folder in folders {
        let _ = workspace.update(cx, |workspace, cx| workspace.add_project_path(folder, window, cx));
    }
}

/// What a new thread in `project` starts with: the project's agent and
/// access level, else the last used agent at Settings › Agents' level, never
/// Full ([`orbit_proto::new_thread_config`]). Reads this window's settings,
/// which apply before the host echoes them.
pub fn new_thread_config(app: &Entity<crate::app_state::AppState>, project: Option<ProjectId>, cx: &App) -> ThreadConfig {
    let state = app.read(cx).state();
    // The host's default model for new threads, else the last used.
    orbit_proto::new_thread_config(
        state.agent_prefs.prefs.default_model.as_ref().unwrap_or(&state.defaults),
        project.and_then(|p| state.project_configs.get(&p)),
        project.and_then(|p| state.project_access.get(&p).copied()),
        crate::settings::get(cx).agents.default_access,
    )
}

/// Whether new threads in `project` start on their own worktree: the
/// project's choice, this machine's, the checked-in file's, else Settings ›
/// Workspace's.
pub fn worktree_by_default(app: &Entity<crate::app_state::AppState>, project: Option<ProjectId>, cx: &App) -> bool {
    let state = app.read(cx).state();
    let Some(project) = project else { return crate::settings::get(cx).workspace.worktree_by_default };
    let own = state.project_configs.get(&project);
    let setup = state.project_setup(project);
    setup.workspace_mode(own, &state.project_defaults, crate::settings::get(cx).workspace.worktree_by_default).value == WorkspaceMode::Worktree
}

/// A checkout's git status in one line: branch, commits ahead and behind,
/// changed files and conflicts. Words carry the meaning; color repeats it.
#[derive(IntoElement)]
pub struct GitBadge {
    id: ElementId,
    summary: Option<GitSummary>,
    /// Shown while no status has arrived (a worktree's own branch).
    fallback_branch: Option<String>,
    compact: bool,
}

impl GitBadge {
    pub fn new(id: impl Into<ElementId>, summary: Option<&GitSummary>) -> Self {
        Self { id: id.into(), summary: summary.cloned(), fallback_branch: None, compact: false }
    }

    pub fn fallback_branch(mut self, branch: Option<String>) -> Self {
        self.fallback_branch = branch;
        self
    }

    /// Counts only, for dense rows (the sidebar).
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }
}

/// Shown for folders that are not git repositories.
pub const NOT_A_REPO: &str = "Not a git repository: checkpoints are kept by Orbit.";

/// What a summary says in words, for tooltips and accessible names.
pub fn describe(summary: &GitSummary) -> String {
    let mut parts = Vec::new();
    match &summary.branch {
        Some(branch) => parts.push(format!("On {branch}")),
        None => parts.push(format!("Detached at {}", summary.head.as_deref().unwrap_or("HEAD"))),
    }
    if let Some(base) = &summary.compared_to {
        let commits = |n: u32| if n == 1 { "1 commit".to_owned() } else { format!("{n} commits") };
        match (summary.ahead, summary.behind) {
            (0, 0) => parts.push(format!("up to date with {base}")),
            (a, 0) => parts.push(format!("{} ahead of {base}", commits(a))),
            (0, b) => parts.push(format!("{} behind {base}", commits(b))),
            (a, b) => parts.push(format!("{} ahead of {base}, {b} behind", commits(a))),
        }
    }
    match summary.changed {
        0 => parts.push("no uncommitted changes".into()),
        1 => parts.push(format!("1 changed file (+{} −{})", summary.additions, summary.deletions)),
        n => parts.push(format!("{n} changed files (+{} −{})", summary.additions, summary.deletions)),
    }
    match summary.conflicts {
        0 => {}
        1 => parts.push("1 file with merge conflicts".into()),
        n => parts.push(format!("{n} files with merge conflicts")),
    }
    let mut text = parts.join(", ");
    text.push('.');
    text
}

impl RenderOnce for GitBadge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().clone();
        if self.summary.as_ref().is_some_and(|s| !s.repo) {
            // Checkpoints still work, kept by Orbit; say so calmly.
            return h_flex()
                .id(self.id)
                .flex_none()
                .gap_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::Folder).xsmall())
                .child("No git")
                .tooltip(|window, cx| Tooltip::new(NOT_A_REPO).build(window, cx));
        }
        let summary = self.summary.filter(|s| s.repo);
        let branch = summary
            .as_ref()
            .and_then(|s| s.branch.clone().or_else(|| s.head.as_ref().map(|h| format!("({h})"))))
            .or(self.fallback_branch);
        let Some(branch) = branch else { return h_flex().id(self.id) };
        let tip = summary.as_ref().map(describe);
        let numbers = |el: Stateful<Div>, s: &GitSummary| {
            el.when(s.ahead > 0, |el| el.child(div().flex_none().child(format!("↑{}", s.ahead))))
                .when(s.behind > 0, |el| el.child(div().flex_none().child(format!("↓{}", s.behind))))
                .when(s.changed > 0, |el| {
                    el.child(
                        h_flex()
                            .flex_none()
                            .gap_0p5()
                            .child(div().size_1p5().rounded_full().bg(theme.warning))
                            .child(if self.compact { s.changed.to_string() } else { format!("{} changed", s.changed) }),
                    )
                })
                .when(s.conflicts > 0, |el| {
                    el.child(
                        h_flex()
                            .flex_none()
                            .gap_0p5()
                            .text_color(theme.danger)
                            .child(Icon::new(IconName::TriangleAlert).xsmall())
                            .child(if self.compact { s.conflicts.to_string() } else { format!("{} in conflict", s.conflicts) }),
                    )
                })
        };
        h_flex()
            .id(self.id)
            .min_w_0()
            .overflow_hidden()
            .gap_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(Lucide::GitBranch).xsmall().flex_none())
            .child(div().min_w(rems(2.5)).max_w(rems(16.)).flex_shrink(1.).truncate().font_family(theme.mono_font_family.clone()).child(branch))
            .when_some(summary.as_ref(), numbers)
            .when_some(tip, |el, tip| el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
    }
}

/// Lucide icons a project can pick, by the kebab-case name it is kept
/// under ([`ProjectIcon::Lucide`]).
pub const PROJECT_ICONS: &[(&str, Lucide)] = &[
    ("rocket", Lucide::Rocket),
    ("code", Lucide::Code),
    ("globe", Lucide::Globe),
    ("database", Lucide::Database),
    ("smartphone", Lucide::Smartphone),
    ("gamepad-2", Lucide::Gamepad2),
    ("shopping-cart", Lucide::ShoppingCart),
    ("book-open", Lucide::BookOpen),
    ("cpu", Lucide::Cpu),
    ("cloud", Lucide::Cloud),
    ("box", Lucide::Box),
    ("leaf", Lucide::Leaf),
    ("flame", Lucide::Flame),
    ("heart", Lucide::Heart),
    ("music", Lucide::Music),
    ("camera", Lucide::Camera),
    ("palette", Lucide::Palette),
    ("briefcase", Lucide::Briefcase),
    ("graduation-cap", Lucide::GraduationCap),
    ("shield", Lucide::Shield),
    ("wallet", Lucide::Wallet),
    ("map", Lucide::Map),
    ("coffee", Lucide::Coffee),
    ("terminal", Lucide::Terminal),
    ("server", Lucide::Server),
    ("bot", Lucide::Bot),
    ("package", Lucide::Package),
];

/// A picked Lucide icon by name; `None` for a name Orbit doesn't carry.
pub fn project_icon(name: &str) -> Option<Lucide> {
    PROJECT_ICONS.iter().find(|(n, _)| *n == name).map(|(_, icon)| *icon)
}

/// The project's mark: its chosen icon (Lucide, an image), its emoji or
/// letters, an icon found in its folder, else the monogram of its name.
/// Images are drawn from this computer's disk, so another computer's
/// project shows its monogram instead.
pub fn mark(project: &Project, state: &orbit_net::state::ClientState, local: bool) -> AnyElement {
    let config = state.project_config(project.id);
    let monogram = || crate::ui::Monogram::new(project.name.clone(), project.id.0).into_any_element();
    match state.project_setup(project.id).icon(Some(&config)) {
        ShownIcon::Monogram => monogram(),
        ShownIcon::Lucide(name) => match project_icon(&name) {
            Some(icon) => h_flex().flex_none().size_5().justify_center().child(Icon::new(icon).small()).into_any_element(),
            None => monogram(),
        },
        ShownIcon::Image(path) if local => {
            let full = std::path::Path::new(&project.path).join(&path);
            let (name, seed) = (project.name.clone(), project.id.0);
            img(full)
                .flex_none()
                .size_5()
                .rounded_sm()
                .object_fit(ObjectFit::Contain)
                .with_fallback(move || crate::ui::Monogram::new(name.clone(), seed).into_any_element())
                .into_any_element()
        }
        ShownIcon::Image(_) => monogram(),
        ShownIcon::Text(icon) => {
            let letters = icon.chars().all(|c| c.is_alphanumeric());
            // An emoji the system can't draw would leave a blank square.
            if !letters && !crate::emoji::drawable() {
                return monogram();
            }
            h_flex()
                .flex_none()
                .size_5()
                .justify_center()
                .text_size(if letters { rems(0.6) } else { rems(0.8) })
                .font_weight(FontWeight::BOLD)
                .child(if letters { icon.to_uppercase() } else { icon })
                .into_any_element()
        }
    }
}

/// Pins a project to the top of the sidebar and the pickers, or unpins it
/// (this computer's choice).
pub fn set_pinned(project: ProjectId, pinned: bool, cx: &mut App) {
    crate::prefs::update(cx, |p| p.set_pinned(project.0, pinned));
}

/// "Pin project" or "Unpin project", for menus and the palette.
pub fn pin_label(project: ProjectId, cx: &App) -> &'static str {
    if crate::prefs::get(cx).is_pinned(project.0) { "Unpin project" } else { "Pin project" }
}

/// A project's menu (its sidebar row): new thread, settings, pin, open it
/// in the user's tools.
pub fn project_menu(menu: PopupMenu, project: &Project, cx: &App) -> PopupMenu {
    let (id, path) = (project.id, std::path::PathBuf::from(&project.path));
    let (editor_path, reveal_path, terminal_path) = (path.clone(), path.clone(), path);
    let pinned = crate::prefs::get(cx).is_pinned(id.0);
    menu.item(PopupMenuItem::new("New thread").icon(Lucide::SquarePen).on_click(move |_, window, cx| {
        window.dispatch_action(Box::new(crate::sidebar::NewThreadIn { project: id.0 }), cx)
    }))
    .item(PopupMenuItem::new("Project settings…").icon(IconName::Settings2).on_click(move |_, window, cx| {
        settings::open(Some(id), window, cx)
    }))
    .item(
        PopupMenuItem::new(pin_label(id, cx))
            .icon(if pinned { Lucide::PinOff } else { Lucide::Pin })
            .on_click(move |_, _, cx| set_pinned(id, !pinned, cx)),
    )
    .separator()
    .item(
        PopupMenuItem::new(crate::files::editor::open_label(cx))
            .icon(IconName::ExternalLink)
            .on_click(move |_, _, cx| crate::files::editor::open_folder(&editor_path, cx)),
    )
    .item(
        PopupMenuItem::new(format!("Reveal in {}", crate::files::editor::file_manager()))
            .icon(IconName::FolderOpen)
            .on_click(move |_, _, cx| crate::files::editor::reveal(&reveal_path, cx)),
    )
    .item(
        PopupMenuItem::new("Open in terminal")
            .icon(Lucide::Terminal)
            .on_click(move |_, _, cx| crate::files::editor::open_terminal(&terminal_path, cx)),
    )
}

#[cfg(test)]
mod tests {
    use super::describe;
    use orbit_proto::GitSummary;

    #[test]
    fn summaries_read_as_sentences() {
        let summary = GitSummary {
            repo: true,
            branch: Some("topic".into()),
            compared_to: Some("main".into()),
            ahead: 2,
            behind: 1,
            changed: 3,
            additions: 12,
            deletions: 4,
            conflicts: 1,
            ..Default::default()
        };
        assert_eq!(
            describe(&summary),
            "On topic, 2 commits ahead of main, 1 behind, 3 changed files (+12 −4), 1 file with merge conflicts."
        );
        let clean = GitSummary { repo: true, head: Some("abc1234".into()), ..Default::default() };
        assert_eq!(describe(&clean), "Detached at abc1234, no uncommitted changes.");
    }
}
