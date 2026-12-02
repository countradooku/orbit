//! "Link to thread" on an issue: a picker of the project's threads. The
//! chosen thread gets the issue in its links (`ForgeCommand::LinkIssue`);
//! closing the picker, by choosing or not, puts focus back on the button
//! that opened it.

use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogClose;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

/// A thread the picker offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: ThreadId,
    pub title: String,
    /// It already has the issue.
    pub linked: bool,
}

/// The project's threads, newest first, that match every word of `query`;
/// side chats and archived threads are left out.
pub fn rows<'a>(threads: impl IntoIterator<Item = &'a Thread>, project: Option<ProjectId>, issue_url: &str, query: &str) -> Vec<Row> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut found: Vec<&Thread> = threads
        .into_iter()
        .filter(|t| !t.archived && !t.side && (project.is_none() || t.project == project))
        .filter(|t| {
            let title = crate::thread::display_title(t).to_lowercase();
            words.iter().all(|w| title.contains(w.as_str()))
        })
        .collect();
    found.sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
    found
        .into_iter()
        .map(|t| Row {
            id: t.id,
            title: crate::thread::display_title(t).to_owned(),
            linked: !issue_url.is_empty() && t.links.iter().any(|l| l.url == issue_url),
        })
        .collect()
}

/// What linking needs from the issue page.
#[derive(Clone)]
pub struct Target {
    pub project: Option<ProjectId>,
    pub tracker: TrackerKind,
    pub key: String,
    pub url: String,
}

struct Picker {
    app: Entity<AppState>,
    target: Target,
    query: Entity<InputState>,
    /// The button that opened the picker; focus goes back to it.
    trigger: FocusHandle,
    _subscription: Subscription,
}

impl Picker {
    fn choose(&mut self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.target.clone();
        let command = ForgeCommand::LinkIssue { thread, project: t.project, tracker: t.tracker, key: t.key.clone() };
        let task = self.app.update(cx, |app, cx| app.call(Command::Forge(command), cx));
        let key = t.key.clone();
        window
            .spawn(cx, async move |cx| {
                let result = task.await;
                let _ = cx.update(|window, cx| match result {
                    Ok(_) => window.push_notification(
                        gpui_kit::component::notification::Notification::success(format!("Linked {key} to the thread")),
                        cx,
                    ),
                    Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t link the issue"), cx),
                });
            })
            .detach();
        window.close_dialog(cx);
        self.trigger.focus(window, cx);
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let query = self.query.read(cx).value().to_string();
        let rows = rows(self.app.read(cx).state().threads.values(), self.target.project, &self.target.url, &query);
        let list = if rows.is_empty() {
            div()
                .py_6()
                .text_sm()
                .text_center()
                .text_color(theme.muted_foreground)
                .child(if query.trim().is_empty() { "This project has no threads yet." } else { "No thread matches." })
                .into_any_element()
        } else {
            v_flex()
                .id("forge-link-thread-rows")
                .max_h(px(320.))
                .overflow_y_scroll()
                .children(rows.into_iter().map(|row| {
                    let id = row.id;
                    h_flex()
                        .id(SharedString::from(format!("forge-link-thread-{id}")))
                        .px_2()
                        .py_1p5()
                        .gap_2()
                        .rounded(theme.radius)
                        .text_sm()
                        .when(row.linked, |el| el.text_color(theme.muted_foreground))
                        .when(!row.linked, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .on_click(cx.listener(move |this, _, window, cx| this.choose(id, window, cx)))
                        })
                        .child(div().flex_1().min_w_0().truncate().child(row.title))
                        .when(row.linked, |el| el.child(Icon::new(IconName::Check).xsmall()).child(div().text_xs().child("Linked")))
                }))
                .into_any_element()
        };
        v_flex().gap_2().child(Input::new(&self.query).small().prefix(Icon::new(IconName::Search).xsmall())).child(list)
    }
}

/// Opens the picker for `target`. `trigger` is the button's focus handle.
pub fn open(app: Entity<AppState>, target: Target, trigger: FocusHandle, window: &mut Window, cx: &mut App) {
    let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search threads"));
    let picker = cx.new(|cx| {
        let subscription = cx.subscribe(&query, |_, _, _: &InputEvent, cx| cx.notify());
        Picker { app, target: target.clone(), query: query.clone(), trigger: trigger.clone(), _subscription: subscription }
    });
    // The search field takes the keyboard as the picker opens.
    let focus = query.clone();
    window.defer(cx, move |window, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    });
    let title = format!("Link {} to a thread", target.key);
    crate::ui::open_dialog(window, cx, move |dialog, _, _| {
        let trigger = trigger.clone();
        dialog
            .title(title.clone())
            .w(px(440.))
            .child(picker.clone())
            .footer(h_flex().justify_end().child(DialogClose::new().child(Button::new("forge-link-thread-cancel").outline().label("Cancel"))))
            // Escape, Cancel or a click outside: back to "Link to thread".
            .on_close(move |_, window, cx| trigger.focus(window, cx))
    });
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::rows;

    fn thread(title: &str, project: Option<ProjectId>, updated_ms: u64) -> Thread {
        Thread { id: ThreadId::new(), title: title.into(), project, updated_ms, ..Default::default() }
    }

    #[test]
    fn the_picker_offers_the_projects_live_threads_newest_first() {
        let p = ProjectId::new();
        let url = "https://github.com/acme/widgets/issues/42";
        let mut linked = thread("Search is slow", Some(p), 30);
        linked.links.push(ThreadLink { kind: LinkKind::Issue, url: url.into(), key: "#42".into(), title: String::new(), manual: true });
        let mut archived = thread("Old search work", Some(p), 50);
        archived.archived = true;
        let mut side = thread("Side search", Some(p), 60);
        side.side = true;
        let threads = [thread("Fix the parser", Some(p), 10), linked, archived, side, thread("Search ranking", Some(p), 40), thread("Elsewhere", None, 70)];

        let all = rows(&threads, Some(p), url, "");
        assert_eq!(all.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Search ranking", "Search is slow", "Fix the parser"]);
        assert_eq!(all.iter().map(|r| r.linked).collect::<Vec<_>>(), [false, true, false]);
        let search = rows(&threads, Some(p), url, "SEARCH slow");
        assert_eq!(search.len(), 1);
        assert_eq!(search[0].title, "Search is slow");
        // Linear and Jira issues aren't tied to one project: every thread.
        assert_eq!(rows(&threads, None, url, "").len(), 4);
    }
}
