//! The projects' manual order: Move up and Move down in a project's menu
//! and the palette, and dragging a project's sidebar row onto another.
//! The order lives in the host's record (`Project::order`, set by
//! [`Command::ReorderProjects`]), so every window and client shows it;
//! pinned projects still come first, each group in this order.

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;

/// A project's sidebar row being dragged.
#[derive(Clone)]
pub struct DraggedProject {
    pub id: ProjectId,
    pub name: SharedString,
}

/// What a dragged project row looks like under the pointer.
pub struct DraggedProjectPreview(pub SharedString);

impl Render for DraggedProjectPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .max_w(rems(20.))
            .px_3()
            .py_1p5()
            .gap_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.drag_border)
            .bg(theme.popover)
            .shadow_md()
            .text_sm()
            .child(Icon::new(IconName::Folder).xsmall().text_color(theme.muted_foreground))
            .child(div().truncate().child(self.0.clone()))
    }
}

/// `project` taken out of `all` and put just before (or after) `neighbor`;
/// `None` when either is missing or they are the same.
pub fn placed(all: &[ProjectId], project: ProjectId, neighbor: ProjectId, after: bool) -> Option<Vec<ProjectId>> {
    if project == neighbor || !all.contains(&project) || !all.contains(&neighbor) {
        return None;
    }
    let mut order: Vec<ProjectId> = all.iter().copied().filter(|p| *p != project).collect();
    let at = order.iter().position(|p| *p == neighbor)? + usize::from(after);
    order.insert(at, project);
    Some(order)
}

/// The neighbor `project` moves past by one step (`by` is -1 or 1) in the
/// order shown, and so the new order of `all`.
pub fn stepped(all: &[ProjectId], shown: &[ProjectId], project: ProjectId, by: isize) -> Option<Vec<ProjectId>> {
    let ix = shown.iter().position(|p| *p == project)?;
    let neighbor = *shown.get(ix.checked_add_signed(by)?)?;
    placed(all, project, neighbor, by > 0)
}

/// Every project in the host's order, and the ones shown beside `project`
/// in the sidebar: active ones, pinned or not as it is.
fn orders(app: &Entity<AppState>, project: ProjectId, cx: &App) -> (Vec<ProjectId>, Vec<ProjectId>) {
    let state = app.read(cx).state();
    let prefs = crate::prefs::get(cx);
    let pinned = prefs.is_pinned(project.0);
    let all: Vec<ProjectId> = state.projects.iter().map(|p| p.id).collect();
    let shown = state.active_projects().filter(|p| prefs.is_pinned(p.id.0) == pinned).map(|p| p.id).collect();
    (all, shown)
}

/// Whether `project` can move up (`by` -1) or down (1) in the sidebar.
pub fn can_step(app: &Entity<AppState>, project: ProjectId, by: isize, cx: &App) -> bool {
    let (all, shown) = orders(app, project, cx);
    stepped(&all, &shown, project, by).is_some()
}

/// Moves `project` up (`by` -1) or down (1) one place in the sidebar.
pub fn step(app: &Entity<AppState>, project: ProjectId, by: isize, window: &mut Window, cx: &mut App) {
    let (all, shown) = orders(app, project, cx);
    if let Some(order) = stepped(&all, &shown, project, by) {
        app.update(cx, |app, cx| app.run(Command::ReorderProjects { order }, window, cx));
    }
}

/// Move up and Move down, added to a project's menu (each disabled where
/// the project can't go further).
pub fn with_moves(menu: PopupMenu, app: &Entity<AppState>, project: ProjectId, cx: &App) -> PopupMenu {
    let (up_app, down_app) = (app.clone(), app.clone());
    menu.separator()
        .item(
            PopupMenuItem::new("Move up")
                .icon(Lucide::ArrowUp)
                .disabled(!can_step(app, project, -1, cx))
                .on_click(move |_, window, cx| step(&up_app, project, -1, window, cx)),
        )
        .item(
            PopupMenuItem::new("Move down")
                .icon(Lucide::ArrowDown)
                .disabled(!can_step(app, project, 1, cx))
                .on_click(move |_, window, cx| step(&down_app, project, 1, window, cx)),
        )
}

/// A project row dropped on another's: it takes that row's place.
pub fn drop_on(app: &Entity<AppState>, dragged: ProjectId, target: ProjectId, window: &mut Window, cx: &mut App) {
    let all: Vec<ProjectId> = app.read(cx).state().projects.iter().map(|p| p.id).collect();
    let (Some(from), Some(to)) = (all.iter().position(|p| *p == dragged), all.iter().position(|p| *p == target)) else { return };
    // Dragged down, it lands below the target; dragged up, above it.
    if let Some(order) = placed(&all, dragged, target, from < to) {
        app.update(cx, |app, cx| app.run(Command::ReorderProjects { order }, window, cx));
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::ProjectId;

    use super::{placed, stepped};

    #[test]
    fn a_project_moves_past_its_shown_neighbor() {
        let [a, b, c, d] = [ProjectId(1), ProjectId(2), ProjectId(3), ProjectId(4)];
        let all = [a, b, c, d];
        // `b` is archived: not shown, but it keeps its place in the order.
        let shown = [a, c, d];
        assert_eq!(stepped(&all, &shown, c, -1), Some(vec![c, a, b, d]));
        assert_eq!(stepped(&all, &shown, a, 1), Some(vec![b, c, a, d]));
        assert_eq!(stepped(&all, &shown, a, -1), None, "already first");
        assert_eq!(stepped(&all, &shown, d, 1), None, "already last");
        assert_eq!(placed(&all, d, a, false), Some(vec![d, a, b, c]));
        assert_eq!(placed(&all, a, d, true), Some(vec![b, c, d, a]));
        assert_eq!(placed(&all, a, a, true), None);
    }
}
