//! The first-run guide's import: repositories Claude Code, Codex and Pi
//! worked in during the last month (read from their history by the engine,
//! never changed), listed for the user to pick and add as projects.
//!
//! Nothing shows when no agent history is found, and nothing is picked
//! until the user picks it.

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;

pub enum ImportEvent {
    /// Projects were added, in the order they were listed.
    Added(Vec<ProjectId>),
}

enum Found {
    Loading { _task: Task<()> },
    Ready(Vec<FoundRepo>),
    /// The history couldn't be read: the card stays away.
    Unavailable,
}

pub struct RepoImport {
    app: Entity<AppState>,
    found: Found,
    picked: HashSet<String>,
    adding: bool,
    error: Option<String>,
}

impl EventEmitter<ImportEvent> for RepoImport {}

impl RepoImport {
    pub fn new(app: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let call = app.update(cx, |app, cx| app.call(Command::Workspace(WorkspaceCommand::FindRepos), cx));
        let task = cx.spawn(async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |this, cx| {
                this.found = match result {
                    Ok(Reply::Workspace(WorkspaceReply::Repos(repos))) => Found::Ready(repos),
                    _ => Found::Unavailable,
                };
                cx.notify();
            });
        });
        Self { app, found: Found::Loading { _task: task }, picked: HashSet::new(), adding: false, error: None }
    }

    fn toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.picked.remove(path) {
            self.picked.insert(path.to_owned());
        }
        cx.notify();
    }

    /// Adds the picked repositories, one after another, in list order.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Found::Ready(repos) = &self.found else { return };
        let paths: Vec<String> = repos.iter().filter(|r| self.picked.contains(&r.path)).map(|r| r.path.clone()).collect();
        if paths.is_empty() || self.adding {
            return;
        }
        self.adding = true;
        self.error = None;
        cx.notify();
        let app = self.app.clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut added = Vec::new();
            let mut failed = Vec::new();
            for path in paths {
                let Ok(call) = cx.update(|_, cx| app.update(cx, |app, cx| app.call(Command::AddProject { path: path.clone() }, cx))) else {
                    return;
                };
                match call.await {
                    Ok(Reply::Project(id)) => added.push(id),
                    Ok(_) => {}
                    Err(message) => failed.push(format!("{path}: {message}")),
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.adding = false;
                if let Found::Ready(repos) = &mut this.found {
                    // What was added is a project now, not a suggestion.
                    repos.retain(|r| !this.picked.contains(&r.path));
                }
                this.picked.clear();
                this.error = (!failed.is_empty()).then(|| format!("Couldn’t add {}", failed.join("; ")));
                if !added.is_empty() {
                    cx.emit(ImportEvent::Added(added));
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for RepoImport {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let repos = match &self.found {
            Found::Loading { .. } => {
                return h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().xsmall())
                    .child("Looking for repositories in Claude Code, Codex and Pi history…")
                    .into_any_element();
            }
            Found::Ready(repos) if !repos.is_empty() => repos.clone(),
            Found::Ready(_) | Found::Unavailable => return div().into_any_element(),
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let count = self.picked.len();
        v_flex()
            .gap_3()
            .p_4()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(Lucide::FolderClock).small().text_color(theme.muted_foreground))
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Pick up where your agents worked"))
                    .child(div().text_xs().text_color(theme.muted_foreground).child("repositories from the last month")),
            )
            .child(
                v_flex().id("onboarding-repos").max_h(px(232.)).overflow_y_scrollbar().children(repos.into_iter().map(|repo| {
                    let picked = self.picked.contains(&repo.path);
                    let path = repo.path.clone();
                    let agents = repo.agents.iter().map(|a| a.label()).collect::<Vec<_>>().join(", ");
                    let age = match crate::format::relative_time(repo.last_ms, now) {
                        now if now == "now" => "just now".to_owned(),
                        age => format!("{age} ago"),
                    };
                    let detail = format!("{agents} · {age}");
                    h_flex()
                        .id(SharedString::from(format!("repo-{}", repo.path)))
                        .gap_3()
                        .py_1p5()
                        .child(
                            Checkbox::new(SharedString::from(format!("repo-pick-{}", repo.path)))
                                .accessibility_label(repo.name.clone())
                                .checked(picked)
                                .disabled(self.adding)
                                .on_click(cx.listener(move |this, _: &bool, _, cx| this.toggle(&path, cx))),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().child(repo.name.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .truncate()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_color(theme.muted_foreground)
                                        .child(repo.path.clone()),
                                ),
                        )
                        .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(detail))
                })),
            )
            .child(
                h_flex().gap_2().child(
                    Button::new("onboarding-import")
                        .icon(Lucide::FolderPlus)
                        .label(match count {
                            0 => "Add projects".to_owned(),
                            1 => "Add 1 project".to_owned(),
                            n => format!("Add {n} projects"),
                        })
                        .loading(self.adding)
                        .disabled(count == 0 || self.adding)
                        .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                ).child(
                    Button::new("onboarding-import-conversations")
                        .ghost()
                        .icon(Lucide::Import)
                        .label("Import conversations…")
                        .on_click(cx.listener(|this, _, window, cx| crate::onboarding::conversations::open(this.app.clone(), window, cx))),
                ),
            )
            .when_some(self.error.clone(), |el, error| el.child(div().text_xs().text_color(theme.danger).child(error)))
            .into_any_element()
    }
}
