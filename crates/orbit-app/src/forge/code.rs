//! A pull request's Code tab: its whole diff, a "Viewed" mark per file,
//! line comments drafted in place, and a review (comment, approve or
//! request changes) that sends them, pinned to the commit it was read at.
//!
//! One view per pull request and head commit, made when the tab first
//! opens. Viewed marks are kept on this computer (`viewed.rs`): they last
//! across restarts, and a new commit on the pull request keeps the marks of
//! files whose change reads the same, as on the host.

use std::collections::{HashMap, HashSet};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::diff::{Diff, DiffAnnotation, DiffFile, DiffHoverHighlight, DiffInlineUnit, DiffLineRange, DiffLinePosition, DiffSide, DiffState};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::ui;

/// A file's path with its added and removed lines.
type FileStat = (SharedString, usize, usize);

/// A line comment being drafted.
struct Draft {
    id: u64,
    range: DiffLineRange,
    input: Entity<TextareaState>,
}

pub struct PrCode {
    app: Entity<AppState>,
    project: ProjectId,
    pub(super) number: u64,
    pub(super) head_sha: String,
    url: String,
    diff: Entity<DiffState>,
    /// The files with their added and removed lines, in order: `None`
    /// while loading.
    files: Option<Result<Vec<FileStat>, String>>,
    viewed: HashSet<SharedString>,
    /// Each file's change, fingerprinted (`viewed::fingerprints`), once the
    /// diff is read: a mark carries over to a new head when it matches.
    changes: HashMap<String, String>,
    drafts: Vec<Draft>,
    next_id: u64,
    submitting: bool,
    /// Review comments already on the code, shown on their lines.
    threads: Vec<ReviewThread>,
    /// The pull request's commits, oldest first.
    commits: Vec<PrCommit>,
    /// One commit on show instead of the whole change.
    scope: Option<String>,
    /// The review guide's stops, shown on their lines.
    guide: Vec<GuideStop>,
    /// Drafts kept from before a restart are put back once.
    restored: bool,
    /// The repository an address beside a thread named, read through
    /// `Command::ForgeOnRepo` (not the project's own).
    via: Option<ForgeRepo>,
    /// The file an address pointed at (GitHub's `#diff-<sha256 of its
    /// path>`, GitLab's `#<sha1 of its path>_<old>_<new>`), to scroll to
    /// once the diff is read.
    reveal: Option<String>,
}

/// The file a diff anchor names: GitHub's `diff-` and the SHA-256 of its
/// path in hex, maybe followed by a line (`R12`, `L5-R7`); GitLab's line
/// code, the SHA-1 of its path and the line numbers (`<sha1>_3_4`).
pub fn file_for_anchor<'a>(paths: impl IntoIterator<Item = &'a str>, anchor: &str) -> Option<&'a str> {
    use sha2::Digest as _;
    let anchor = anchor.trim().to_ascii_lowercase();
    let hex_of = |s: &str| -> String { s.chars().take_while(|c| c.is_ascii_hexdigit()).collect() };
    let to_hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let (hex, sha256) = match anchor.strip_prefix("diff-") {
        Some(rest) => (hex_of(rest), true),
        None => (hex_of(&anchor), false),
    };
    let gitlab_code = !sha256 && hex.len() == 40 && anchor[40..].starts_with('_');
    if !(sha256 && hex.len() == 64) && !gitlab_code {
        return None;
    }
    paths.into_iter().find(|path| {
        let digest = if sha256 { to_hex(&sha2::Sha256::digest(path.as_bytes())) } else { to_hex(&sha1::Sha1::digest(path.as_bytes())) };
        digest == hex
    })
}

/// A review was submitted: the pull request's conversation changed.
pub struct ReviewSubmitted;

impl EventEmitter<ReviewSubmitted> for PrCode {}

impl PrCode {
    pub fn new(
        app: Entity<AppState>,
        project: ProjectId,
        detail: &PullRequestDetail,
        via: Option<ForgeRepo>,
        reveal: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let diff = cx.new(|cx| DiffState::new(Vec::new(), cx).with_inline_unit(Some(DiffInlineUnit::Word)));
        let viewed =
            super::viewed::on_head(&detail.pr.url, &detail.head_sha, cx).into_iter().map(SharedString::from).collect();
        let mut this = Self {
            app,
            project,
            number: detail.pr.number,
            head_sha: detail.head_sha.clone(),
            url: detail.pr.url.clone(),
            diff,
            files: None,
            viewed,
            changes: HashMap::new(),
            drafts: Vec::new(),
            next_id: 0,
            submitting: false,
            threads: detail.threads.clone(),
            commits: detail.commits.clone(),
            scope: None,
            guide: Vec::new(),
            restored: false,
            via,
            reveal,
        };
        this.load(cx);
        this.load_guide(cx);
        this
    }

    /// `command` for this pull request's repository: the project's, or the
    /// one an address named.
    fn command(&self, command: ForgeCommand) -> Command {
        match &self.via {
            Some(repo) => Command::ForgeOnRepo { repo: Box::new(repo.clone()), command: Box::new(command) },
            None => Command::Forge(command),
        }
    }

    /// Scrolls to the file `anchor` names once the diff is read (now, when
    /// it is).
    pub fn reveal(&mut self, anchor: String, cx: &mut Context<Self>) {
        self.reveal = Some(anchor);
        self.apply_reveal(cx);
    }

    fn apply_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(files)) = &self.files else { return };
        let Some(anchor) = self.reveal.take() else { return };
        if let Some(path) = file_for_anchor(files.iter().map(|(p, ..)| p.as_ref()), &anchor) {
            let path = path.to_owned();
            self.diff.update(cx, |d, cx| d.scroll_to_file(&path, cx));
        }
    }

    /// The review guide written for this pull request, if any.
    fn load_guide(&mut self, cx: &mut Context<Self>) {
        let command = self.command(ForgeCommand::ReviewGuide { project: self.project, number: self.number });
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Forge(ForgeReply::Guide(stops))) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.guide = stops;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Shows one commit, or the whole change (`None`).
    fn set_scope(&mut self, scope: Option<String>, cx: &mut Context<Self>) {
        if self.scope != scope {
            self.scope = scope;
            self.files = None;
            self.load(cx);
            cx.notify();
        }
    }

    /// Puts drafts kept from before back on their lines.
    fn restore_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.restored {
            return;
        }
        self.restored = true;
        for d in super::drafts::get(&self.url, cx) {
            let side = if d.old_side { DiffSide::Original } else { DiffSide::Modified };
            let range = DiffLineRange::new(d.path.clone(), side, d.start, d.end);
            self.next_id += 1;
            let body = d.body.clone();
            let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 10).placeholder("Leave a comment").default_value(body));
            self.drafts.push(Draft { id: self.next_id, range, input });
        }
    }

    /// Keeps the drafts as written now.
    fn keep_drafts(&self, cx: &mut App) {
        let stored: Vec<super::drafts::Stored> = self
            .drafts
            .iter()
            .map(|d| super::drafts::Stored {
                path: d.range.path().to_string(),
                old_side: d.range.end_side() == DiffSide::Original,
                start: d.range.start(),
                end: d.range.end(),
                body: d.input.read(cx).value().to_string(),
            })
            .collect();
        super::drafts::set(&self.url, stored, cx);
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let command = match &self.scope {
            Some(sha) => self.command(ForgeCommand::CommitDiff { project: self.project, sha: sha.clone() }),
            None => self.command(ForgeCommand::PullRequestDiff { project: self.project, number: self.number }),
        };
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(Reply::Diff(patch)) => DiffFile::parse(&patch)
                    .map(|files| {
                        // Paired by position: one fingerprint per file, else none.
                        let prints = super::viewed::fingerprints(&patch);
                        let changes: HashMap<String, String> = if prints.len() == files.len() {
                            files.iter().zip(prints).map(|(f, print)| (f.path().to_string(), print)).collect()
                        } else {
                            HashMap::new()
                        };
                        (files, changes)
                    })
                    .map_err(|e| format!("The diff couldn’t be read: {e}")),
                Ok(_) => Err("Unexpected reply.".to_owned()),
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((files, changes)) => {
                        this.files = Some(Ok(files.iter().map(|f| (f.path().clone(), f.additions(), f.deletions())).collect()));
                        // Marks from an earlier head carry over where the change is the same.
                        let adopted = super::viewed::adopt(&this.url, &this.head_sha, &changes, cx);
                        let present: HashSet<&str> = files.iter().map(|f| f.path().as_ref()).collect();
                        this.viewed = adopted.into_iter().filter(|p| present.contains(p.as_str())).map(SharedString::from).collect();
                        this.changes = changes;
                        let viewed: Vec<SharedString> = this.viewed.iter().cloned().collect();
                        let first = files.first().map(|f| f.path().clone());
                        this.diff.update(cx, |d, cx| {
                            d.set_files(files, cx);
                            if !viewed.is_empty() {
                                d.set_files_collapsed(viewed, true, cx);
                                // Folding keeps the first line in place, which
                                // would hide the first file's header.
                                if let Some(first) = first {
                                    d.scroll_to_file(&first, cx);
                                }
                            }
                        });
                        this.apply_reveal(cx);
                    }
                    Err(message) => this.files = Some(Err(message)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_viewed(&mut self, path: SharedString, viewed: bool, cx: &mut Context<Self>) {
        if viewed {
            self.viewed.insert(path.clone());
        } else {
            self.viewed.remove(&path);
        }
        // A viewed file folds away, as on the host.
        self.diff.update(cx, |d, cx| d.set_file_collapsed(&path, viewed, cx));
        let change = self.changes.get(path.as_ref()).cloned().unwrap_or_default();
        super::viewed::set(&self.url, &self.head_sha, &path, &change, viewed, cx);
        cx.notify();
    }

    fn add_draft(&mut self, range: DiffLineRange, window: &mut Window, cx: &mut Context<Self>) {
        self.next_id += 1;
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 10).placeholder("Leave a comment"));
        crate::voice::register_field(crate::voice::Field::textarea(&input), cx);
        input.update(cx, |i, cx| i.focus(window, cx));
        self.drafts.push(Draft { id: self.next_id, range, input });
        cx.notify();
    }

    fn discard_draft(&mut self, id: u64, cx: &mut Context<Self>) {
        self.drafts.retain(|d| d.id != id);
        self.keep_drafts(cx);
        cx.notify();
    }

    /// The written line comments, as the host takes them.
    fn comments(&self, cx: &App) -> Vec<ReviewDraft> {
        self.drafts
            .iter()
            .filter_map(|d| {
                let body = d.input.read(cx).value().trim().to_owned();
                (!body.is_empty()).then(|| review_draft(&d.range, body))
            })
            .collect()
    }

    /// Asks for the verdict and a summary, then submits.
    fn open_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let summary = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 10).placeholder("Leave a summary (optional)"));
        crate::voice::register_field(crate::voice::Field::textarea(&summary), cx);
        let event = std::rc::Rc::new(std::cell::Cell::new(ReviewEvent::Comment));
        let count = self.comments(cx).len();
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (summary, event, view) = (summary.clone(), event.clone(), view.clone());
            let choice = event.clone();
            let events = [ReviewEvent::Comment, ReviewEvent::Approve, ReviewEvent::RequestChanges];
            let selected = events.iter().position(|e| *e == event.get());
            dialog
                .title("Submit review")
                .w(px(480.))
                .child(
                    v_flex()
                        .gap_3()
                        .child(Textarea::new(&summary))
                        .child(
                            RadioGroup::vertical("review-event")
                                .selected_index(selected)
                                .on_click(move |ix: &usize, window, _| {
                                    choice.set(events[*ix]);
                                    window.refresh();
                                })
                                .children(events.iter().map(|e| Radio::new(SharedString::from(format!("review-{e:?}"))).label(e.label()))),
                        )
                        .when(count > 0, |el| {
                            el.child(div().text_xs().child(if count == 1 {
                                "Sends 1 line comment with the review.".to_owned()
                            } else {
                                format!("Sends {count} line comments with the review.")
                            }))
                        }),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(DialogClose::new().child(Button::new("cancel-review").outline().label("Cancel")))
                        .child(DialogAction::new().child(Button::new("submit-review").primary().label("Submit review"))),
                )
                .on_ok(move |_, window, cx| {
                    let body = summary.read(cx).value().trim().to_owned();
                    let event = event.get();
                    view.update(cx, |this, cx| this.submit(event, body, window, cx)).unwrap_or(true)
                })
        });
    }

    /// Sends the review; `false` keeps the dialog open (nothing to send).
    fn submit(&mut self, event: ReviewEvent, body: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let comments = self.comments(cx);
        if body.is_empty() && comments.is_empty() && event != ReviewEvent::Approve {
            window.push_notification(Notification::warning("Write a summary or a line comment first."), cx);
            return false;
        }
        self.submitting = true;
        let command = ForgeCommand::SubmitReview {
            project: self.project,
            number: self.number,
            event,
            body,
            comments,
            head_sha: self.head_sha.clone(),
        };
        let command = self.command(command);
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.submitting = false;
                match result {
                    Ok(_) => {
                        this.drafts.clear();
                        cx.emit(ReviewSubmitted);
                        window.push_notification(Notification::success(match event {
                            ReviewEvent::Approve => "Approved",
                            ReviewEvent::RequestChanges => "Changes requested",
                            ReviewEvent::Comment => "Review sent",
                        }), cx);
                    }
                    Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t submit the review"), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }
}

/// A drafted range as the host's line comment: on the side of its last
/// line, spanning from its first line when both are on that side.
pub fn review_draft(range: &DiffLineRange, body: String) -> ReviewDraft {
    let side = range.end_side();
    let start = (range.side() == side && range.start() < range.end()).then_some(range.start() as u32);
    ReviewDraft {
        path: range.path().to_string(),
        line: range.end() as u32,
        start_line: start,
        old_side: side == DiffSide::Original,
        body,
    }
}

impl Render for PrCode {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.restore_drafts(window, cx);
        // Drafts are kept as they are typed.
        self.keep_drafts(cx);
        let theme = cx.theme().clone();
        let files = match &self.files {
            None => return v_flex().flex_1().items_center().justify_center().child(Spinner::new()).into_any_element(),
            Some(Err(message)) => {
                return ui::empty_state(Icon::new(IconName::CircleAlert), "Couldn’t load the changes", message.clone(), None, cx).into_any_element();
            }
            Some(Ok(files)) if files.is_empty() => {
                return ui::empty_state(Icon::new(Lucide::FileDiff), "No changes", "This pull request changes no files.", None, cx).into_any_element();
            }
            Some(Ok(files)) => files.clone(),
        };
        let viewed = files.iter().filter(|(p, _, _)| self.viewed.contains(p)).count();
        let written = self.comments(cx).len();
        let view = cx.weak_entity();

        let mut annotations: Vec<DiffAnnotation> = self
            .drafts
            .iter()
            .map(|d| {
                let position = DiffLinePosition::new(d.range.path().clone(), d.range.end_side(), d.range.end());
                DiffAnnotation::line(ElementId::from(("pr-draft", d.id)), position)
            })
            .collect();
        // Existing review threads and guide stops sit on their lines in the
        // whole change.
        if self.scope.is_none() {
            for (ix, t) in self.threads.iter().enumerate().filter(|(_, t)| t.line > 0 && !t.outdated) {
                let side = if t.old_side { DiffSide::Original } else { DiffSide::Modified };
                let position = DiffLinePosition::new(SharedString::from(t.path.clone()), side, t.line as usize);
                annotations.push(DiffAnnotation::line(ElementId::from(("pr-thread", ix as u64)), position));
            }
            for (ix, stop) in self.guide.iter().enumerate().filter(|(_, s)| s.line > 0) {
                let position = DiffLinePosition::new(SharedString::from(stop.path.clone()), DiffSide::Modified, stop.line as usize);
                annotations.push(DiffAnnotation::line(ElementId::from(("pr-stop", ix as u64)), position));
            }
        }
        let threads = self.threads.clone();
        let stops = self.guide.clone();
        let drafts: HashMap<u64, (String, Entity<TextareaState>)> =
            self.drafts.iter().map(|d| (d.id, (location(&d.range), d.input.clone()))).collect();
        let viewed_set = self.viewed.clone();

        let diff = Diff::new(&self.diff)
            .size_full()
            .hover_highlight(DiffHoverHighlight::Both)
            .annotations(annotations)
            .render_annotation({
                let view = view.clone();
                move |annotation, _, cx| {
                    let ElementId::NamedInteger(kind, id) = annotation.id() else { return div().into_any_element() };
                    if kind.as_ref() == "pr-thread" {
                        return threads.get(*id as usize).map(|t| thread_note(t, cx)).unwrap_or_else(|| div().into_any_element());
                    }
                    if kind.as_ref() == "pr-stop" {
                        return stops.get(*id as usize).map(|s| stop_note(*id as usize, s, cx)).unwrap_or_else(|| div().into_any_element());
                    }
                    let Some((location, input)) = drafts.get(id) else { return div().into_any_element() };
                    let (id, view) = (*id, view.clone());
                    let theme = cx.theme();
                    v_flex()
                        .mx_2()
                        .my_1()
                        .p_2()
                        .gap_1p5()
                        .max_w(rems(44.))
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .font_family(theme.font_family.clone())
                        .text_sm()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(Lucide::MessageSquare).xsmall())
                                .child(format!("Pending comment on {location}")),
                        )
                        .child(Textarea::new(input))
                        .child(h_flex().justify_end().child(Button::new(("pr-draft-discard", id)).xsmall().ghost().label("Discard").on_click(
                            move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| this.discard_draft(id, cx));
                            },
                        )))
                        .into_any_element()
                }
            })
            .on_add_annotation({
                let view = view.clone();
                move |range, window, cx| {
                    let range = range.clone();
                    let _ = view.update(cx, |this, cx| this.add_draft(range, window, cx));
                }
            })
            .render_header_suffix({
                let view = view.clone();
                move |file, _, _| {
                    let path = file.path().clone();
                    let checked = viewed_set.contains(&path);
                    let view = view.clone();
                    Checkbox::new(SharedString::from(format!("pr-viewed-{path}")))
                        .label("Viewed")
                        .checked(checked)
                        .on_click(move |checked: &bool, _, cx| {
                            let (path, checked) = (path.clone(), *checked);
                            let _ = view.update(cx, |this, cx| this.set_viewed(path, checked, cx));
                        })
                        .into_any_element()
                }
            });

        let (additions, deletions) = files.iter().fold((0, 0), |(a, d), (_, x, y)| (a + x, d + y));
        let bar = h_flex()
            .flex_none()
            .px_1()
            .pb_2()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!("{} file{}", files.len(), if files.len() == 1 { "" } else { "s" }))
            .child(div().text_color(theme.success).child(format!("+{additions}")))
            .child(div().text_color(theme.danger).child(format!("−{deletions}")))
            .child("·")
            .child(format!("{viewed} of {} viewed", files.len()))
            .child(div().flex_1())
            .child(self.scope_button(cx))
            .when(!self.guide.is_empty(), |el| el.child(self.guide_button(cx)))
            .when(self.drafts.is_empty(), |el| el.child("Click + beside a line to comment"))
            .child(
                Button::new("pr-submit-review")
                    .small()
                    .primary()
                    .icon(Lucide::MessageSquare)
                    .label(if written > 0 { format!("Submit review ({written})") } else { "Submit review…".to_owned() })
                    .loading(self.submitting)
                    .disabled(self.submitting || self.head_sha.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.open_submit(window, cx))),
            );
        v_flex().size_full().min_h_0().child(bar).child(div().flex_1().min_h_0().child(diff)).into_any_element()
    }
}

impl PrCode {
    /// Which commits the diff shows: all, or one.
    fn scope_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
        let label = match &self.scope {
            Some(sha) => self.commits.iter().find(|c| &c.sha == sha).map(|c| format!("{} {}", &c.sha[..7.min(c.sha.len())], c.title)).unwrap_or_else(|| sha.clone()),
            None => format!("All commits ({})", self.commits.len()),
        };
        let (view, commits, current) = (cx.weak_entity(), self.commits.clone(), self.scope.clone());
        Button::new("pr-scope")
            .xsmall()
            .ghost()
            .icon(Lucide::GitCommitHorizontal)
            .label(label.chars().take(40).collect::<String>())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.min_w(px(320.)).max_h(px(420.)).scrollable(true);
                let all = view.clone();
                menu = menu.item(PopupMenuItem::new(format!("All commits ({})", commits.len())).checked(current.is_none()).on_click(move |_, _, cx| {
                    let _ = all.update(cx, |this, cx| this.set_scope(None, cx));
                }));
                menu = menu.separator();
                for c in &commits {
                    let (view, sha) = (view.clone(), c.sha.clone());
                    let label = format!("{}  {} · {}", &c.sha[..7.min(c.sha.len())], c.title, c.author);
                    menu = menu.item(PopupMenuItem::new(label).checked(current.as_ref() == Some(&c.sha)).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| this.set_scope(Some(sha.clone()), cx));
                    }));
                }
                menu
            })
    }

    /// The review guide's stops, in order; picking one shows its file.
    fn guide_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
        let (view, stops) = (cx.weak_entity(), self.guide.clone());
        Button::new("pr-guide")
            .xsmall()
            .ghost()
            .icon(Lucide::Signpost)
            .label(format!("Guide · {} stops", stops.len()))
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.min_w(px(320.));
                for (ix, stop) in stops.iter().enumerate() {
                    let (view, path) = (view.clone(), stop.path.clone());
                    menu = menu.item(PopupMenuItem::new(format!("{}. {} — {}:{}", ix + 1, stop.title, stop.path, stop.line)).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.set_scope(None, cx);
                            let path = SharedString::from(path.clone());
                            this.diff.update(cx, |d, cx| d.scroll_to_file(&path, cx));
                        });
                    }));
                }
                menu
            })
    }
}

/// An existing review thread under its line.
fn thread_note(thread: &ReviewThread, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .mx_2()
        .my_1()
        .p_2()
        .gap_1p5()
        .max_w(rems(44.))
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .font_family(theme.font_family.clone())
        .text_sm()
        .when(thread.resolved, |el| el.opacity(0.7))
        .children(thread.comments.iter().map(|c| {
            v_flex()
                .gap_0p5()
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(c.author.clone()))
                .child(div().child(c.body.clone()))
        }))
        .when(thread.resolved, |el| el.child(div().text_xs().text_color(theme.muted_foreground).child("Resolved")))
        .into_any_element()
}

/// A review guide stop under its line.
fn stop_note(ix: usize, stop: &GuideStop, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .mx_2()
        .my_1()
        .p_2()
        .gap_1()
        .max_w(rems(44.))
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.primary)
        .bg(theme.background)
        .font_family(theme.font_family.clone())
        .text_sm()
        .child(
            h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(theme.primary)
                .child(Icon::new(Lucide::Signpost).xsmall())
                .child(format!("Stop {}: {}", ix + 1, stop.title)),
        )
        .child(div().child(stop.note.clone()))
        .into_any_element()
}

/// "src/lib.rs:12" or "src/lib.rs:12–14".
fn location(range: &DiffLineRange) -> String {
    if range.start() == range.end() {
        format!("{}:{}", range.path(), range.end())
    } else {
        format!("{}:{}–{}", range.path(), range.start(), range.end())
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::diff::{DiffLineRange, DiffSide};

    use super::{file_for_anchor, review_draft};

    #[test]
    fn a_diff_anchor_names_its_file_by_the_hash_of_its_path() {
        let paths = ["README.md", "src/lib.rs"];
        let anchor = "diff-b1a35a68f14e696205874893c07fd24fdb88882b47c23cc0e0c80a30c7d53759";
        assert_eq!(file_for_anchor(paths, anchor), Some("src/lib.rs"));
        assert_eq!(file_for_anchor(paths, &format!("{}R12", anchor.to_uppercase())), Some("src/lib.rs"), "with a line, any case");
        assert_eq!(file_for_anchor(paths, "diff-abc123"), None, "not a whole hash");
        assert_eq!(file_for_anchor(paths, "b24749917179fb5e3e613ed2a703fcdcc6cdf9da_10_12"), Some("src/lib.rs"), "a GitLab line code");
        assert_eq!(file_for_anchor(paths, "b24749917179fb5e3e613ed2a703fcdcc6cdf9da"), None, "a bare hash is no line code");
        assert_eq!(file_for_anchor(paths, "discussion_r5"), None);
    }

    #[test]
    fn a_drafted_range_becomes_a_host_line_comment() {
        let one = review_draft(&DiffLineRange::new("src/a.rs", DiffSide::Modified, 12, 12), "nit".into());
        assert_eq!((one.line, one.start_line, one.old_side), (12, None, false));
        let span = review_draft(&DiffLineRange::new("src/a.rs", DiffSide::Modified, 10, 14), "why?".into());
        assert_eq!((span.line, span.start_line), (14, Some(10)));
        let removed = review_draft(&DiffLineRange::new("src/a.rs", DiffSide::Original, 3, 3), "keep this".into());
        assert!(removed.old_side);
        // A range that starts on the other side comments on its last line.
        let mixed = review_draft(&DiffLineRange::new("src/a.rs", DiffSide::Original, 3, 5).with_end_side(DiffSide::Modified), "x".into());
        assert_eq!((mixed.line, mixed.start_line, mixed.old_side), (5, None, false));
    }
}
