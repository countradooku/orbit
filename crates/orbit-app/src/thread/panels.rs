//! The thread's workspace panels: the file tree and viewer on the trailing
//! side, and the dock at the bottom that holds the shell and the project's
//! run targets. The thread view only mounts them; they live here.

use gpui_kit::component::resizable::{ResizableState, resizable_panel, v_resizable};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::*;
use orbit_proto::*;

use super::ThreadView;
use crate::composer::{Composer, ContextChip};
use crate::files::{DraggedPath, FilesDock, FilesEvent, QuickOpen, ToggleFiles};
use crate::project::runs::{RunDefaultTarget, RunTarget, StopTarget};
use crate::project::scripts::{RunProjectTarget, RunScript, script_id};
use crate::project::{RunDock, RunDockEvent};

gpui_kit::actions!(
    thread,
    [
        /// Opens Settings › Projects on the thread's project.
        ProjectSettings,
    ]
);

pub(super) struct Panels {
    pub dock: Entity<RunDock>,
    /// The dock as an F6 region (`focus.rs`).
    pub dock_focus: FocusHandle,
    pub files: Entity<FilesDock>,
}

impl Panels {
    pub fn new(app: &Entity<crate::app_state::AppState>, thread: ThreadId, window: &mut Window, cx: &mut Context<ThreadView>) -> Self {
        let dock = cx.new(|cx| RunDock::new(app.clone(), thread, window, cx));
        let files = cx.new(|cx| FilesDock::new(app.clone(), thread, window, cx));
        Self { dock, dock_focus: cx.focus_handle(), files }
    }

    /// Subscriptions that connect the panels to the thread view.
    pub fn subscribe(&self, window: &mut Window, cx: &mut Context<ThreadView>) -> Vec<Subscription> {
        vec![
            cx.subscribe_in(&self.dock, window, |this, _, event: &RunDockEvent, window, cx| match event {
                RunDockEvent::Urls(urls) => this.offer_urls(urls.clone(), cx),
                RunDockEvent::Preview(url) => this.open_preview(url.clone(), window, cx),
                // The dock opened by itself (a run started): lay it out.
                RunDockEvent::Opened => cx.notify(),
                RunDockEvent::CloseShell => this.hide_terminal(window, cx),
                RunDockEvent::OpenPath { path, line, column, cwd } => {
                    this.open_printed_path(path, *line, *column, cwd, window, cx)
                }
            }),
            cx.subscribe_in(&self.files, window, |this, _, event: &FilesEvent, window, cx| match event {
                FilesEvent::Mention(path) => this.mention(path.clone(), window, cx),
                FilesEvent::OpenInBrowser(path) => match orbit_browser::Url::from_file_path(path) {
                    Ok(url) => this.open_preview(url, window, cx),
                    Err(()) => log::warn!("can't make a file address of {path}"),
                },
                FilesEvent::Shown => cx.notify(),
                FilesEvent::Comment { path, line, quote, comment } => {
                    let chip = ContextChip::ReviewComment { path: path.clone(), line: *line, quote: quote.clone(), comment: comment.clone() };
                    let composer = this.composer.clone();
                    composer.update(cx, |composer, cx| composer.add_context(chip, window, cx));
                    window.push_notification(Notification::success("Added the comment to the composer"), cx);
                }
            }),
        ]
    }

    /// The conversation with the bottom dock (unless the right panel shows
    /// it). The files show in the right panel.
    pub fn wrap(&self, conversation: AnyElement, terminal_split: &Entity<ResizableState>, dock_here: bool, cx: &mut Context<ThreadView>) -> AnyElement {
        if dock_here && self.dock.read(cx).visible() {
            v_resizable("thread-split")
                .with_state(terminal_split)
                .child(resizable_panel().child(conversation))
                .child(resizable_panel().size(px(300.)).size_range(px(120.)..px(900.)).child(crate::ui::focus_ring(
                    div().size_full().track_focus(&self.dock_focus).child(self.dock.clone()),
                    cx.theme(),
                )))
                .into_any_element()
        } else {
            conversation
        }
    }
}

impl ThreadView {
    pub(super) fn toggle_files(&mut self, _: &ToggleFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.panels.files.update(cx, |f, cx| f.toggle(window, cx));
        cx.notify();
    }

    pub(super) fn quick_open(&mut self, _: &QuickOpen, window: &mut Window, cx: &mut Context<Self>) {
        self.panels.files.update(cx, |f, cx| f.quick_open(window, cx));
    }

    pub(super) fn run_target(&mut self, action: &RunTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.panels.dock.update(cx, |d, cx| d.run(&action.name, window, cx));
    }

    /// A target's own key: runs it here if this thread is in its project,
    /// else the key goes on to another project's binding.
    pub(super) fn run_project_target(&mut self, action: &RunProjectTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread(cx).and_then(|t| t.project) != Some(ProjectId(action.project)) {
            cx.propagate();
            return;
        }
        self.run_target(&RunTarget { name: action.name.clone() }, window, cx);
    }

    /// `script.<id>.run` from keybindings.json: runs this project's target
    /// with that id, else the key goes on.
    pub(super) fn run_script(&mut self, action: &RunScript, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.app.read(cx).state().targets_of(self.id);
        match targets.into_iter().find(|(t, _)| script_id(&t.name) == action.id) {
            Some((target, _)) => self.run_target(&RunTarget { name: target.name }, window, cx),
            None => cx.propagate(),
        }
    }

    pub(super) fn stop_target(&mut self, action: &StopTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.panels.dock.update(cx, |d, cx| d.stop(&action.name, window, cx));
    }

    pub(super) fn run_default_target(&mut self, _: &RunDefaultTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.panels.dock.update(cx, |d, cx| d.toggle_default(window, cx));
    }

    pub(super) fn project_settings(&mut self, _: &ProjectSettings, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.thread(cx).and_then(|t| t.project);
        crate::project::settings::open(project, window, cx);
    }

    /// Puts `@path` in the composer.
    pub(super) fn mention(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let composer = self.composer.clone();
        composer.update(cx, |composer, cx| composer.add_context(ContextChip::Path(path), window, cx));
        Composer::focus(&composer, window, cx);
    }

    /// A file dropped from the tree onto the composer.
    pub(super) fn drop_path(&mut self, dragged: &DraggedPath, window: &mut Window, cx: &mut Context<Self>) {
        let mut path = dragged.path.clone();
        if dragged.is_dir && !path.ends_with('/') {
            path.push('/');
        }
        self.mention(path, window, cx);
    }

    /// The terminal toggle: also brings back the targets' tabs.
    pub(super) fn sync_dock_shell(&mut self, cx: &mut Context<Self>) {
        let shell = self.terminal.clone().filter(|t| t.read(cx).is_open());
        self.panels.dock.update(cx, |d, cx| d.set_shell(shell, cx));
    }
}

impl ThreadView {
    /// Debug builds: screenshot steps for the panels (see `run_debug_steps`).
    pub(super) fn panels_debug_step(&mut self, step: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match step.split_once(':') {
            _ if step == "files" => self.toggle_files(&ToggleFiles, window, cx),
            _ if step == "quickopen" => self.quick_open(&QuickOpen, window, cx),
            _ if step == "project" => self.project_settings(&ProjectSettings, window, cx),
            Some(("open", path)) => {
                let (path, line) = match path.rsplit_once(':') {
                    Some((p, l)) if l.chars().all(|c| c.is_ascii_digit()) => (p, l.parse().ok()),
                    _ => (path, None),
                };
                let path = path.to_owned();
                self.panels.files.update(cx, |f, cx| f.open_file(&path, line, window, cx));
            }
            Some(("run", target)) => self.run_target(&RunTarget { name: target.to_owned() }, window, cx),
            _ => return false,
        }
        true
    }
}

/// Shows that a dragged file can be dropped on the composer.
pub(super) fn drop_target(el: Div, cx: &mut Context<ThreadView>) -> Div {
    el.drag_over::<DraggedPath>(|style, _, _, cx| style.bg(cx.theme().drag_border.opacity(0.08)))
        .on_drop(cx.listener(|this, dragged: &DraggedPath, window, cx| this.drop_path(dragged, window, cx)))
}
