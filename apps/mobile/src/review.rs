//! A thread's changes: the diff the core read from the host, as a
//! virtualized list of rows (only the rows near the screen exist, each read
//! from the core by its index), with the files and their counts, scopes
//! (the whole thread, uncommitted), Revert for a file or a change (after a
//! second tap to confirm), and comments on lines that go to the agent as
//! one message.

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::{DiffRow, DiffRowKind, DiffSummary, ReviewComment, ReviewScope};

use crate::store::Store;
use crate::ui::{Tone, button, caption, card, text_button};

/// The review page's own state.
#[derive(Clone, Copy)]
struct Review {
    /// The thread, or for a pull request the key its diff is kept under.
    thread: u64,
    /// A pull request's diff (project, number): read only.
    pr: Option<(u64, u64)>,
    scope: Signal<ReviewScope>,
    summary: Signal<Option<DiffSummary>>,
    loading: Signal<bool>,
    error: Signal<Option<String>>,
    /// Bumped when the diff is read again: rows read anew.
    version: Signal<u64>,
    /// The row a comment is being written on.
    commenting: Signal<Option<u32>>,
    draft: Signal<String>,
    comments: Signal<Vec<ReviewComment>>,
    /// A revert waiting for its second tap: (file, hunk).
    armed: Signal<Option<(u32, Option<u32>)>>,
}

impl Review {
    fn load(self) {
        let store = Store::get();
        let Some(core) = store.core() else { return };
        self.loading.set(true);
        let thread = self.thread;
        store.stale_diffs.update(|s| s.retain(|t| *t != thread));
        let scope = self.scope.get_untracked();
        spawn(async move {
            let result = match self.pr {
                Some((project, number)) => core.load_pr_diff(project, number).await,
                None => core.load_diff(self.thread, scope).await,
            };
            self.finish(result);
        });
    }

    fn finish(self, result: Result<DiffSummary, orbit_mobile::MobileError>) {
        self.loading.set(false);
        self.armed.set(None);
        match result {
            Ok(summary) => {
                self.summary.set(Some(summary));
                self.error.set(None);
                self.version.update(|v| *v += 1);
            }
            Err(error) => self.error.set(Some(error.message)),
        }
    }

    fn revert(self, file: u32, hunk: Option<u32>) {
        if self.armed.get_untracked() != Some((file, hunk)) {
            self.armed.set(Some((file, hunk)));
            return;
        }
        let Some(core) = Store::get().core() else { return };
        self.loading.set(true);
        spawn(async move {
            let result = match hunk {
                Some(hunk) => core.revert_hunk(self.thread, file, hunk).await,
                None => core.revert_file(self.thread, file).await,
            };
            self.finish(result);
        });
    }
}

/// The counts line: "3 files · +12 −4".
pub fn counts(summary: &DiffSummary) -> String {
    let files = summary.files.len();
    let mut text = format!("{files} file{} · +{} −{}", if files == 1 { "" } else { "s" }, summary.additions, summary.deletions);
    if summary.truncated {
        text.push_str(" · cut short");
    }
    text
}

/// The review page of `thread`.
pub fn review_view(thread: u64) -> impl IntoElement {
    diff_page(thread, None)
}

/// A pull request's changed files, read only.
pub fn pr_diff_view(project: u64, number: u64) -> impl IntoElement {
    diff_page(orbit_mobile::pr_diff_key(project, number), Some((project, number)))
}

fn diff_page(thread: u64, pr: Option<(u64, u64)>) -> impl IntoElement {
    let store = Store::get();
    let review = Review {
        thread,
        pr,
        scope: signal(ReviewScope::Thread),
        summary: signal(None),
        loading: signal(false),
        error: signal(None),
        version: signal(0),
        commenting: signal(None),
        draft: signal(String::new()),
        comments: signal(Vec::new()),
        armed: signal(None),
    };
    review.load();
    cleanup(move || {
        if let Some(core) = store.core() {
            core.close_diff(thread);
        }
    });
    let stale = move || store.stale_diffs.with(|s| s.contains(&thread));
    let count = move || review.summary.with(|s| s.as_ref().map_or(0, |s| s.rows as usize));
    view()
        .flex_1()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1()
                .px_3()
                .py_1()
                .child(pr.is_none().then(|| view().flex_row().child([ReviewScope::Thread, ReviewScope::Uncommitted].map(|scope| {
                    let label = scope.label();
                    let chosen = scope.clone();
                    text(label.clone())
                        .role(AccessibilityRole::Button)
                        .label(label)
                        .px_2()
                        .py_1()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || if review.scope.with(|s| *s == scope) { theme().primary } else { theme().muted_foreground })
                        .on_press(move || {
                            review.scope.set(chosen.clone());
                            review.load();
                        })
                }))))
                .child(view().flex_1())
                .child(text_button("Refresh", move || review.load())),
        )
        .child(when(stale, || caption("The files changed on the computer since. Refresh to see them.").px_4()))
        .child(when(move || review.loading.get(), || caption("Reading the changes…").px_4()))
        .child(when(move || review.error.with(Option::is_some), move || caption(move || review.error.get().unwrap_or_default()).px_4()))
        .child(when(move || review.summary.with(Option::is_some), move || {
            caption(move || review.summary.with(|s| s.as_ref().map(counts).unwrap_or_default())).test_id("diff-counts").px_4()
        }))
        .child(
            virtual_list(count, move |at| {
                dynamic(move || {
                    review.version.get();
                    let Some(core) = store.core() else { return view().into_element() };
                    match core.diff_rows(thread, at.index() as u32, 1).pop() {
                        Some(row) => diff_row(review, row).into_element(),
                        None => view().into_element(),
                    }
                })
            })
            .keys(move || {
                let version = review.version.get();
                (0..count() as u64).map(|i| (version << 32) | i).collect::<Vec<_>>()
            })
            .empty(view().p_6().items_center().child(when(move || review.summary.with(Option::is_some), || caption("No changes."))))
            .flex_1(),
        )
        .child(pr.is_none().then(|| comment_bar(review)))
}

fn mono(content: String) -> Text {
    text(content)
        .font_family(move || theme().font_mono.clone().unwrap_or_else(|| SharedString::from("monospace")))
        .text_size(px(12.0))
}

fn line_number(n: Option<u32>) -> String {
    n.map(|n| n.to_string()).unwrap_or_default()
}

fn diff_row(review: Review, row: DiffRow) -> impl IntoElement {
    let index = row.index;
    let file = row.file;
    match row.kind {
        DiffRowKind::File => view()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(move || theme().muted)
            .child(text(row.text.clone()).flex_1().font_weight(FontWeight::SEMIBOLD).text_size(px(14.0)).text_color(move || theme().foreground))
            .child(review.pr.is_none().then(|| {
                view().flex_row().child(text_button("Comment", move || review.commenting.set(Some(index)))).child(text_button(
                    move || if review.armed.get() == Some((file, None)) { "Confirm revert" } else { "Revert file" },
                    move || review.revert(file, None),
                ))
            }))
            .into_element(),
        DiffRowKind::Hunk => {
            let hunk = row.hunk;
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .child(mono(row.text.clone()).flex_1().number_of_lines(1).text_color(move || theme().muted_foreground))
                .child(review.pr.is_none().then(|| {
                    text_button(
                        move || if review.armed.get() == Some((file, hunk)) { "Confirm revert" } else { "Revert change" },
                        move || review.revert(file, hunk),
                    )
                }))
                .into_element()
        }
        kind => {
            let (marker, tint) = match kind {
                DiffRowKind::Added => ("+", Some(true)),
                DiffRowKind::Removed => ("−", Some(false)),
                _ => (" ", None),
            };
            let label = format!("{} {marker}{}", line_number(row.new_no.or(row.old_no)), row.text);
            view()
                .flex_row()
                .px_2()
                .role(AccessibilityRole::Button)
                .label(label)
                .bg(move || match tint {
                    Some(true) => theme().chart_2.opacity(0.18),
                    Some(false) => theme().destructive.opacity(0.15),
                    None => theme().background,
                })
                .on_press(move || {
                    if review.pr.is_none() {
                        review.commenting.set(Some(index));
                    }
                })
                .child(mono(line_number(row.old_no)).w(px(36.0)).text_color(move || theme().muted_foreground))
                .child(mono(line_number(row.new_no)).w(px(36.0)).text_color(move || theme().muted_foreground))
                .child(mono(format!("{marker}{}", row.text)).flex_1().text_color(move || theme().foreground))
                .into_element()
        }
    }
}

/// The comment being written, and the comments ready to send.
fn comment_bar(review: Review) -> impl IntoElement {
    let store = Store::get();
    view()
        .px_3()
        .pb_safe_area()
        .gap_2()
        .child(when(move || review.commenting.with(Option::is_some), move || {
            card()
                .child(caption(move || {
                    let Some(at) = review.commenting.get() else { return String::new() };
                    let row = store.core().and_then(|c| c.diff_rows(review.thread, at, 1).pop());
                    match row {
                        Some(row) if row.kind == DiffRowKind::File => format!("Comment on {}", row.text),
                        Some(row) => format!("Comment on line {}", line_number(row.new_no.or(row.old_no))),
                        None => String::new(),
                    }
                }))
                .child(
                    nsh_base::input()
                        .test_id("review-comment")
                        .label("Comment")
                        .placeholder("What should change?")
                        .multiline(true)
                        .value(move || review.draft.get())
                        .on_change(move |t: &str| review.draft.set(t.to_owned()))
                        .px_2()
                        .py_1()
                        .border_1()
                        .rounded(move || theme().radius)
                        .border_color(move || theme().input)
                        .text_color(move || theme().foreground),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(text_button("Cancel", move || review.commenting.set(None)))
                        .child(view().flex_1())
                        .child(button("Add comment", Tone::Secondary, move || !review.draft.with(|d| d.trim().is_empty()), move || {
                            let (Some(core), Some(at)) = (store.core(), review.commenting.get_untracked()) else { return };
                            if let Some(comment) = core.comment_at(review.thread, at, at, review.draft.get_untracked()) {
                                review.comments.update(|c| c.push(comment));
                            }
                            review.draft.set(String::new());
                            review.commenting.set(None);
                        })),
                )
        }))
        .child(when(move || !review.comments.with(Vec::is_empty), move || {
            button(
                move || {
                    let n = review.comments.with(Vec::len);
                    if n == 1 { "Send 1 comment".to_owned() } else { format!("Send {n} comments") }
                },
                Tone::Primary,
                || true,
                move || {
                    if let Some(core) = store.core() {
                        core.send_comments(review.thread, &review.comments.get_untracked());
                    }
                    let n = review.comments.with_untracked(Vec::len);
                    review.comments.set(Vec::new());
                    store.say(if n == 1 { "Sent 1 comment to the agent".to_owned() } else { format!("Sent {n} comments to the agent") });
                },
            )
        }))
}
