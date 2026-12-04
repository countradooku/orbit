//! Search in files (`mod-shift-h`): finds text in the open thread's folder
//! (its worktree, or its project's checkout), or a project's when no thread
//! is open, as a dialog of matching lines grouped by file. Up and Down pick
//! a line, Enter opens it: in the thread's file viewer when a thread is
//! open, otherwise in the user's editor.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;

/// Waits this long after a keystroke before searching.
const DEBOUNCE: Duration = Duration::from_millis(180);

/// What opening a match does: the path is relative to the searched folder.
pub type OpenMatch = Rc<dyn Fn(&str, u32, &mut Window, &mut App)>;

/// Opens the dialog for `thread`'s folder, or for the most recently used
/// project's when there is none. `open` shows a match.
pub fn open(app: Entity<AppState>, thread: Option<Thread>, open: OpenMatch, window: &mut Window, cx: &mut App) {
    let state = app.read(cx).state();
    let (root, place) = match &thread {
        Some(t) => {
            let project = t.project.and_then(|p| state.projects.iter().find(|x| x.id == p)).map(|p| p.name.clone());
            let place = match (&project, &t.workspace.branch) {
                (Some(p), Some(b)) if t.workspace.worktree.is_some() => format!("{p} · worktree {b}"),
                (Some(p), _) => p.clone(),
                (None, _) => "this thread’s folder".to_owned(),
            };
            (WorkspaceRoot::Thread(t.id), place)
        }
        None => {
            let project = state
                .threads
                .values()
                .filter(|t| t.project.is_some() && !t.side)
                .max_by_key(|t| t.updated_ms)
                .and_then(|t| t.project)
                .or_else(|| state.projects.first().map(|p| p.id));
            let Some(project) = project.and_then(|p| state.projects.iter().find(|x| x.id == p)) else {
                use gpui_kit::component::WindowExt as _;
                window.push_notification(
                    gpui_kit::component::notification::Notification::info("Add a project to search its files."),
                    cx,
                );
                return;
            };
            (WorkspaceRoot::Project(project.id), project.name.clone())
        }
    };
    let view = cx.new(|cx| SearchFiles::new(app, root, place, open, window, cx));
    let width = window.rem_size() * 44.;
    crate::ui::open_dialog(window, cx, move |dialog, _, _| {
        dialog.w(width).p_0().child(view.clone())
    });
}

/// The dialog's content.
pub struct SearchFiles {
    app: Entity<AppState>,
    root: WorkspaceRoot,
    /// Where it searches, in words.
    place: String,
    input: Entity<InputState>,
    found: Option<Result<ContentResults, String>>,
    /// The query `found` answers.
    answered: String,
    searching: bool,
    selected: usize,
    open: OpenMatch,
    scroll: ScrollHandle,
    _search: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SearchFiles {
    fn new(app: Entity<AppState>, root: WorkspaceRoot, place: String, open: OpenMatch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(format!("Find text in {place}")));
        let subscription = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                let query = input.read(cx).value().to_string();
                this.search(query, cx);
            }
            InputEvent::PressEnter { .. } => this.open_selected(window, cx),
            _ => {}
        });
        let focus = input.clone();
        window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
        Self {
            app,
            root,
            place,
            input,
            found: None,
            answered: String::new(),
            searching: false,
            selected: 0,
            open,
            scroll: ScrollHandle::new(),
            _search: None,
            _subscriptions: vec![subscription],
        }
    }

    fn search(&mut self, query: String, cx: &mut Context<Self>) {
        let query = query.trim().to_owned();
        if query.is_empty() {
            self.found = None;
            self.answered.clear();
            self.searching = false;
            self._search = None;
            cx.notify();
            return;
        }
        self.searching = true;
        let (app, root) = (self.app.clone(), self.root);
        self._search = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let command = Command::Workspace(WorkspaceCommand::SearchContents { root, query: query.clone(), limit: 200 });
            let task = app.update(cx, |app, cx| app.call(command, cx));
            let result = match task.await {
                Ok(Reply::Workspace(WorkspaceReply::Contents(found))) => Ok(*found),
                Ok(_) => Err("Orbit got an answer it can’t read. Try again.".to_owned()),
                Err(message) => Err(message),
            };
            let _ = this.update(cx, |this, cx| {
                this.found = Some(result);
                this.answered = query;
                this.searching = false;
                this.selected = 0;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn matches(&self) -> &[ContentMatch] {
        match &self.found {
            Some(Ok(found)) => &found.matches,
            _ => &[],
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.matches().len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + by).clamp(0, n as isize - 1) as usize;
        self.scroll.scroll_to_item(self.row_of(self.selected));
        cx.notify();
    }

    /// The child index of match `ix` in the list (file headers come first).
    fn row_of(&self, ix: usize) -> usize {
        let matches = self.matches();
        let headers = matches[..=ix.min(matches.len().saturating_sub(1))]
            .iter()
            .enumerate()
            .filter(|(i, m)| *i == 0 || matches[i - 1].path != m.path)
            .count();
        ix + headers
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = self.matches().get(self.selected).cloned() else { return };
        self.open_match(&found, window, cx);
    }

    fn open_match(&mut self, found: &ContentMatch, window: &mut Window, cx: &mut Context<Self>) {
        (self.open)(&found.path, found.line, window, cx);
        use gpui_kit::component::WindowExt as _;
        window.close_dialog(cx);
    }
}

impl Render for SearchFiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let status: String = match (&self.found, self.searching) {
            (_, true) if self.answered.is_empty() => "Searching…".into(),
            (None, _) => format!("Searching {}. Ignored and binary files are left out.", self.place),
            (Some(Err(message)), _) => format!("Couldn’t search the files. {message}"),
            (Some(Ok(found)), _) if found.matches.is_empty() => format!("No line contains “{}”.", self.answered),
            (Some(Ok(found)), _) => {
                let files = {
                    let mut paths: Vec<&str> = found.matches.iter().map(|m| m.path.as_str()).collect();
                    paths.dedup();
                    paths.len()
                };
                let lines = found.matches.len();
                let (first, more) = if found.truncated { ("First ", " · Narrow the search to see the rest") } else { ("", "") };
                format!(
                    "{first}{lines} line{} in {files} file{}{more}",
                    if lines == 1 { "" } else { "s" },
                    if files == 1 { "" } else { "s" }
                )
            }
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let matches = self.matches().to_vec();
        for (ix, found) in matches.iter().enumerate() {
            if ix == 0 || matches[ix - 1].path != found.path {
                rows.push(
                    h_flex()
                        .id(SharedString::from(format!("file-{}", found.path)))
                        .gap_1p5()
                        .px_4()
                        .pt_2()
                        .pb_0p5()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(crate::files::file_icon(&found.path, false, false).xsmall())
                        .child(div().min_w_0().truncate().child(found.path.clone()))
                        .into_any_element(),
                );
            }
            let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = found
                .ranges
                .iter()
                .filter(|(a, b)| a < b && (*b as usize) <= found.text.len() && found.text.is_char_boundary(*a as usize) && found.text.is_char_boundary(*b as usize))
                .map(|(a, b)| {
                    (
                        *a as usize..*b as usize,
                        // As the palette's `%` rows mark the same matches.
                        HighlightStyle { color: Some(theme.list_highlight_foreground), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() },
                    )
                })
                .collect();
            let selected = ix == self.selected;
            let item = found.clone();
            rows.push(
                h_flex()
                    .id(("match", ix))
                    // Margin and padding together land on the dialog's
                    // leading spine, as the file headers do.
                    .mx_2()
                    .px_2()
                    .py_0p5()
                    .gap_2()
                    .rounded(theme.radius)
                    .text_sm()
                    .cursor_default()
                    .when(selected, |el| el.bg(theme.list_active))
                    .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_match(&item, window, cx)))
                    .child(
                        div()
                            .flex_none()
                            .w(rems(2.75))
                            .text_right()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .font_family(theme.mono_font_family.clone())
                            .child(found.line.to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .child(StyledText::new(found.text.clone()).with_highlights(highlights)),
                    )
                    .into_any_element(),
            );
        }
        let hint = |keys: &[&'static str], label: &'static str| {
            h_flex().gap_1().children(keys.iter().map(|k| crate::ui::keycap(k))).child(label)
        };
        v_flex()
            .key_context("SearchFiles")
            // Up and Down pick a line while the field keeps the focus.
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .child(
                h_flex()
                    .px_4()
                    .pt_4()
                    .pb_2()
                    .gap_2()
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("Search in files"))
                    .child(div().min_w_0().truncate().text_xs().text_color(theme.muted_foreground).child(self.place.clone())),
            )
            .child(
                div().px_4().child(
                    Input::new(&self.input)
                        .prefix(Icon::new(IconName::Search).xsmall().text_color(theme.muted_foreground))
                        .cleanable(true),
                ),
            )
            .child(
                h_flex()
                    .px_4()
                    .py_2()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when(self.searching, |el| {
                        el.child(crate::ui::SpinningIcon::new("search-spin", Icon::new(IconName::LoaderCircle).xsmall(), Duration::from_millis(900)))
                    })
                    .child(status),
            )
            .when(!rows.is_empty(), |el| {
                el.child(
                    div()
                        .id("search-results")
                        .max_h(rems(24.))
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .border_t_1()
                        .border_color(theme.border)
                        .pb_2()
                        .children(rows),
                )
            })
            .child(
                h_flex()
                    .px_4()
                    .py_2()
                    .gap_4()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint(&["up", "down"], "Move"))
                    .when(!matches.is_empty(), |el| el.child(hint(&["enter"], "Open")))
                    .child(hint(&["escape"], "Close")),
            )
    }
}
