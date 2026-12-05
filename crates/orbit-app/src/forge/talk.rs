//! The conversation's controls on a pull request or issue page: reactions
//! and editing on each comment, review threads with Reply and Resolve, and
//! the threads in Orbit that work on it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::ForgeView;
use super::edit::{Edit, Subject};
use crate::assets::Lucide;
use crate::format;
use crate::shell::Route;
use crate::ui::NamedTooltip as _;

/// Reaction counts, then React and (for one's own) Edit.
pub(crate) fn comment_controls(view: &ForgeView, subject: Subject, comment: &Comment, cx: &mut Context<ForgeView>) -> Option<Div> {
    if comment.id.is_empty() {
        return None;
    }
    let theme = cx.theme().clone();
    let busy = view.busy.is_some();
    let id = comment.id.clone();
    let handle = cx.weak_entity();
    let react = {
        let (handle, id) = (handle.clone(), id.clone());
        Button::new(SharedString::from(format!("react-{id}")))
            .ghost()
            .xsmall()
            .icon(Lucide::FaceSlightlySmilingPlus)
            .named_tooltip("React")
            .disabled(busy)
            .dropdown_menu(move |mut menu, _, _| {
                for reaction in Reaction::ALL {
                    let (handle, id) = (handle.clone(), id.clone());
                    menu = menu.item(PopupMenuItem::new(reaction.emoji()).on_click(move |_, window, cx| {
                        let edit = match subject {
                            Subject::Pr => Edit::Pr(PrEdit::ReactComment { id: id.clone(), reaction }),
                            Subject::Issue => Edit::Issue(IssueEdit::ReactComment { id: id.clone(), reaction }),
                        };
                        let _ = handle.update(cx, |this, cx| this.send_edit(subject, "react", edit, window, cx));
                    }));
                }
                menu
            })
    };
    Some(
        h_flex()
            .gap_1()
            .children(comment.reactions.iter().map(|r| {
                div()
                    .px_1p5()
                    .rounded_full()
                    .border_1()
                    .border_color(if r.mine { theme.primary } else { theme.border })
                    .text_xs()
                    .child(format!("{} {}", r.reaction.emoji(), r.count))
            }))
            .child(react)
            .when(comment.editable, |row| {
                let (body, id) = (comment.body.clone(), id.clone());
                row.child(
                    Button::new(SharedString::from(format!("edit-comment-{id}")))
                        .ghost()
                        .xsmall()
                        .icon(Lucide::Pencil)
                        .named_tooltip("Edit your comment")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| this.open_text(subject, TextKind::EditComment(id.clone()), body.clone(), window, cx))),
                )
            }),
    )
}

/// What a text dialog writes.
#[derive(Clone)]
pub(crate) enum TextKind {
    EditComment(String),
    Reply(String),
    /// A Jira Service Management note only the team sees.
    InternalNote,
}

impl ForgeView {
    /// A dialog for a reply, an edited comment or an internal note.
    pub(crate) fn open_text(&mut self, subject: Subject, kind: TextKind, start: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 14).placeholder("Markdown").default_value(start));
        crate::voice::register_field(crate::voice::Field::textarea(&input), cx);
        let (title, action) = match kind {
            TextKind::EditComment(_) => ("Edit comment", "Save"),
            TextKind::Reply(_) => ("Reply", "Reply"),
            TextKind::InternalNote => ("Internal note", "Add note"),
        };
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, input, kind) = (view.clone(), input.clone(), kind.clone());
            dialog
                .title(title)
                .w(px(560.))
                .child(Textarea::new(&input))
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(DialogClose::new().child(Button::new("cancel").outline().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("save-text").primary().label(action))),
                )
                .on_ok(move |_, window, cx| {
                    let body = input.read(cx).value().trim().to_owned();
                    if body.is_empty() {
                        return false;
                    }
                    let edit = match (subject, kind.clone()) {
                        (Subject::Pr, TextKind::EditComment(id)) => Edit::Pr(PrEdit::EditComment { id, body }),
                        (Subject::Pr, TextKind::Reply(thread)) => Edit::Pr(PrEdit::Reply { thread, body }),
                        (Subject::Issue, TextKind::EditComment(id)) => Edit::Issue(IssueEdit::EditComment { id, body }),
                        (Subject::Pr, TextKind::InternalNote) => return true,
                        (_, TextKind::InternalNote) | (Subject::Issue, TextKind::Reply(_)) => Edit::Issue(IssueEdit::InternalNote { body }),
                    };
                    let _ = view.update(cx, |this, cx| this.send_edit(subject, "comment", edit, window, cx));
                    true
                })
        });
    }
}

/// Review threads on the code: where, whether resolved, the comments, and
/// Reply and Resolve.
pub(crate) fn review_threads(view: &ForgeView, detail: &PullRequestDetail, cx: &mut Context<ForgeView>) -> Option<Div> {
    if detail.threads.is_empty() {
        return None;
    }
    let theme = cx.theme().clone();
    let now = now_ms();
    let busy = view.busy.is_some();
    let open = detail.threads.iter().filter(|t| !t.resolved).count();
    let mut list = v_flex().gap_3().child(
        h_flex()
            .gap_2()
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .child("Review threads")
            .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{open} open of {}", detail.threads.len()))),
    );
    for thread in &detail.threads {
        let tid = thread.id.clone();
        let comments = thread.comments.iter().map(|c| {
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_sm()
                        .child(div().font_weight(FontWeight::MEDIUM).child(c.author.clone()))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(format::relative_time(c.created_ms, now))),
                )
                .child(TextView::markdown(SharedString::from(format!("thread-note-{}", c.id)), c.body.clone()).selectable(true))
                .children(comment_controls(view, Subject::Pr, c, cx))
        });
        let comments: Vec<Div> = comments.collect();
        let resolved = thread.resolved;
        list = list.child(
            v_flex()
                .gap_2()
                .p_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .when(resolved, |el| el.opacity(0.75))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(if thread.line > 0 { format!("{}:{}", thread.path, thread.line) } else { thread.path.clone() }),
                        )
                        .when(thread.outdated, |el| el.child(Tag::secondary().small().child("Outdated")))
                        .when(resolved, |el| el.child(Tag::secondary().small().child("Resolved"))),
                )
                .children(comments)
                .child(
                    h_flex()
                        .gap_1()
                        .child({
                            let tid = tid.clone();
                            Button::new(SharedString::from(format!("reply-{tid}")))
                                .xsmall()
                                .outline()
                                .icon(Lucide::Reply)
                                .label("Reply…")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_text(Subject::Pr, TextKind::Reply(tid.clone()), String::new(), window, cx)
                                }))
                        })
                        .child(
                            Button::new(SharedString::from(format!("resolve-{tid}")))
                                .xsmall()
                                .ghost()
                                .icon(if resolved { Icon::new(Lucide::RotateCcw) } else { Icon::new(Lucide::CheckCheck) })
                                .label(if resolved { "Unresolve" } else { "Resolve" })
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let edit = Edit::Pr(PrEdit::Resolve { thread: tid.clone(), resolved: !resolved });
                                    this.send_edit(Subject::Pr, "resolve", edit, window, cx)
                                })),
                        ),
                ),
        );
    }
    Some(list)
}

/// The threads in Orbit linked to `url`, with a way into each.
pub(crate) fn linked_threads(view: &ForgeView, url: &str, cx: &mut Context<ForgeView>) -> Option<Div> {
    if url.is_empty() {
        return None;
    }
    let theme = cx.theme().clone();
    let threads: Vec<(ThreadId, String, bool)> = view
        .app
        .read(cx)
        .state()
        .threads
        .values()
        .filter(|t| t.links.iter().any(|l| l.url == url))
        .map(|t| (t.id, crate::thread::display_title(t).to_owned(), t.archived))
        .collect();
    if threads.is_empty() {
        return None;
    }
    Some(
        v_flex()
            .gap_1()
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Threads working on it"))
            .children(threads.into_iter().map(|(id, title, archived)| {
                h_flex()
                    .id(("linked-thread", id.0))
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .cursor_default()
                    .hover(|s| s.bg(theme.list_hover))
                    .text_sm()
                    .child(Icon::new(Lucide::MessageSquare).xsmall().text_color(theme.muted_foreground))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .when(archived, |el| el.child(div().text_xs().text_color(theme.muted_foreground).child("Archived")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let _ = this.workspace.update(cx, |ws, cx| ws.navigate(Route::Thread(id), window, cx));
                    }))
            })),
    )
}

/// Who or what the host offers for a list, under its input: the names
/// matching what is typed after the last comma; a click adds one.
pub(crate) struct Suggestions {
    input: Entity<gpui_kit::component::input::InputState>,
    items: Vec<PickerItem>,
    state: Option<String>,
    _watch: Subscription,
}

impl Suggestions {
    pub(crate) fn new(input: Entity<gpui_kit::component::input::InputState>, load: Task<Result<Reply, String>>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Reply::Forge(ForgeReply::Candidates(items))) => {
                        this.items = items;
                        this.state = None;
                    }
                    Ok(_) => this.state = None,
                    Err(e) => this.state = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        let watch = cx.observe(&input, |_, _, cx| cx.notify());
        Self { input, items: Vec::new(), state: Some("Loading suggestions…".into()), _watch: watch }
    }

    /// Replaces what is typed after the last comma with a name.
    fn pick(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().to_string();
        let head = value.rsplit_once(',').map(|(h, _)| format!("{h}, ")).unwrap_or_default();
        let next = format!("{head}{name}, ");
        self.input.update(cx, |input, cx| input.set_value(next, window, cx));
    }
}

/// The part after the last comma, trimmed and lower-cased.
pub(crate) fn typed(value: &str) -> String {
    value.rsplit(',').next().unwrap_or_default().trim().to_lowercase()
}

impl Render for Suggestions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let value = self.input.read(cx).value().to_string();
        let chosen: Vec<String> = super::edit::names(&value).into_iter().map(|n| n.to_lowercase()).collect();
        let needle = typed(&value);
        let shown: Vec<PickerItem> = self
            .items
            .iter()
            .filter(|i| !chosen.contains(&i.name.to_lowercase()))
            .filter(|i| needle.is_empty() || i.name.to_lowercase().contains(&needle) || i.detail.to_lowercase().contains(&needle))
            .take(24)
            .cloned()
            .collect();
        let mut row = h_flex().flex_wrap().gap_1().pt_2();
        if let Some(state) = &self.state {
            return row.child(div().text_xs().text_color(theme.muted_foreground).child(state.clone()));
        }
        for item in shown {
            let name = item.name.clone();
            let color = gpui_kit::Rgba::try_from(format!("#{}", item.color).as_str()).ok().map(gpui_kit::Hsla::from);
            row = row.child(
                Button::new(SharedString::from(format!("suggest-{name}")))
                    .xsmall()
                    .outline()
                    .when_some(color, |b, c| b.child(div().size_2().rounded_full().bg(c)))
                    .label(name.clone())
                    .when(!item.detail.is_empty(), |b| b.tooltip(item.detail.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.pick(&name, window, cx))),
            );
        }
        row
    }
}
