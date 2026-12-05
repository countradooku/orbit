//! Import review: conversations Claude Code, Codex and Pi had in the last
//! month, and T3 Code's own threads, listed by repository for the user to
//! bring in as threads. Everything not imported yet starts checked; Select
//! all and Select none change every row; a repository's box changes its
//! rows. Imported threads keep up to 200 messages in their timeline, and a
//! Claude Code thread continues a fork of the whole session.

use std::collections::{BTreeMap, HashSet};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogClose;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;

/// A conversation's key in the review: where it comes from and its id.
fn key(session: &FoundSession) -> String {
    format!("{:?}:{}", session.source, session.id)
}

/// Conversations grouped by repository, the newest repository first; the
/// sessions in a group keep their order (newest first).
pub fn grouped(sessions: &[FoundSession]) -> Vec<(String, Vec<FoundSession>)> {
    let mut groups: BTreeMap<String, Vec<FoundSession>> = BTreeMap::new();
    for session in sessions {
        groups.entry(session.repo.clone()).or_default().push(session.clone());
    }
    let mut groups: Vec<(String, Vec<FoundSession>)> = groups.into_iter().collect();
    groups.sort_by_key(|(_, s)| std::cmp::Reverse(s.iter().map(|s| s.last_ms).max().unwrap_or(0)));
    groups
}

/// What starts checked: everything not imported yet.
pub fn prechecked(sessions: &[FoundSession]) -> HashSet<String> {
    sessions.iter().filter(|s| !s.imported).map(key).collect()
}

enum Found {
    Loading,
    Ready(Vec<FoundSession>),
    Failed(String),
}

pub struct ConversationImport {
    app: Entity<AppState>,
    found: Found,
    picked: HashSet<String>,
    importing: bool,
    error: Option<String>,
    _load: Option<Task<()>>,
}

impl ConversationImport {
    fn new(app: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let mut this = Self { app, found: Found::Loading, picked: HashSet::new(), importing: false, error: None, _load: None };
        this.load(None, cx);
        this
    }

    fn load(&mut self, t3_database: Option<String>, cx: &mut Context<Self>) {
        self.found = Found::Loading;
        let call = self.app.update(cx, |app, cx| app.call(Command::Workspace(WorkspaceCommand::FindSessions { t3_database }), cx));
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |this, cx| {
                this.found = match result {
                    Ok(Reply::Workspace(WorkspaceReply::Sessions(sessions))) => {
                        this.picked = prechecked(&sessions);
                        Found::Ready(sessions)
                    }
                    Ok(_) => Found::Failed("No answer from the host.".into()),
                    Err(message) => Found::Failed(message),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn sessions(&self) -> &[FoundSession] {
        match &self.found {
            Found::Ready(sessions) => sessions,
            _ => &[],
        }
    }

    fn set_all(&mut self, on: bool, cx: &mut Context<Self>) {
        self.picked = if on { self.sessions().iter().filter(|s| !s.imported).map(key).collect() } else { HashSet::new() };
        cx.notify();
    }

    fn toggle(&mut self, keys: Vec<String>, on: bool, cx: &mut Context<Self>) {
        for k in keys {
            if on {
                self.picked.insert(k);
            } else {
                self.picked.remove(&k);
            }
        }
        cx.notify();
    }

    fn choose_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Read T3 Code’s threads".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| this.load(Some(path.display().to_string()), cx));
        })
        .detach();
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen: Vec<FoundSession> = self.sessions().iter().filter(|s| self.picked.contains(&key(s))).cloned().collect();
        if chosen.is_empty() || self.importing {
            return;
        }
        self.importing = true;
        self.error = None;
        let count = chosen.len();
        let call = self.app.update(cx, |app, cx| app.call(Command::Workspace(WorkspaceCommand::ImportSessions { sessions: chosen }), cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.importing = false;
                match result {
                    Ok(Reply::Workspace(WorkspaceReply::ImportedThreads(threads))) => {
                        let text = match threads.len() {
                            1 => "1 conversation is a thread now.".to_owned(),
                            n => format!("{n} conversations are threads now."),
                        };
                        window.push_notification(gpui_kit::component::notification::Notification::success(text).title("Imported"), cx);
                        if let Found::Ready(sessions) = &mut this.found {
                            for s in sessions.iter_mut().filter(|s| this.picked.contains(&key(s))) {
                                s.imported = true;
                            }
                        }
                        this.picked.clear();
                    }
                    Ok(_) => {}
                    Err(message) => this.error = Some(format!("Couldn’t import {count}: {message}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ConversationImport {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let local = self.app.read(cx).active_entry().is_local();
        let sessions = match &self.found {
            Found::Loading => {
                return h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().small())
                    .child("Reading Claude Code, Codex, Pi and T3 Code history…")
                    .into_any_element();
            }
            Found::Failed(message) => return div().text_sm().text_color(theme.danger).child(message.clone()).into_any_element(),
            Found::Ready(sessions) => sessions.clone(),
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let count = self.picked.len();
        let groups = grouped(&sessions);
        let rows = groups.into_iter().map(|(repo, members)| {
            let keys: Vec<String> = members.iter().filter(|s| !s.imported).map(key).collect();
            let all_on = !keys.is_empty() && keys.iter().all(|k| self.picked.contains(k));
            let group_keys = keys.clone();
            let header = h_flex()
                .gap_2()
                .pt_2()
                .child(
                    Checkbox::new(SharedString::from(format!("conv-repo-{repo}")))
                        .accessibility_label(format!("All conversations in {}", crate::format::tilde(&repo)))
                        .checked(all_on)
                        .disabled(keys.is_empty() || self.importing)
                        .on_click(cx.listener(move |this, on: &bool, _, cx| this.toggle(group_keys.clone(), *on, cx))),
                )
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(crate::format::tilde(&repo)))
                .child(div().text_xs().text_color(theme.muted_foreground).child(match members.len() {
                    1 => "1 conversation".to_owned(),
                    n => format!("{n} conversations"),
                }));
            let items = members.into_iter().map(|session| {
                let k = key(&session);
                let picked = self.picked.contains(&k);
                let age = match crate::format::relative_time(session.last_ms, now) {
                    n if n == "now" => "just now".to_owned(),
                    age => format!("{age} ago"),
                };
                let messages = if session.messages > IMPORTED_MESSAGES as u32 {
                    format!("{} messages, the latest {IMPORTED_MESSAGES} copied", session.messages)
                } else {
                    format!("{} messages", session.messages)
                };
                let detail = format!("{} · {messages} · {age}", session.source.label());
                let toggle_key = k.clone();
                h_flex()
                    .id(SharedString::from(format!("conv-{k}")))
                    .gap_3()
                    .pl_6()
                    .py_1()
                    .child(
                        Checkbox::new(SharedString::from(format!("conv-pick-{k}")))
                            .accessibility_label(if session.title.is_empty() { "Untitled".to_owned() } else { session.title.clone() })
                            .checked(picked || session.imported)
                            .disabled(session.imported || self.importing)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| this.toggle(vec![toggle_key.clone()], *on, cx))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(if session.title.is_empty() { "Untitled".to_owned() } else { session.title.clone() }))
                            .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(if session.imported {
                                format!("{detail} · imported")
                            } else {
                                detail
                            })),
                    )
            });
            v_flex().child(header).children(items)
        });
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("conv-all").ghost().xsmall().label("Select all").on_click(cx.listener(|this, _, _, cx| this.set_all(true, cx))))
                    .child(Button::new("conv-none").ghost().xsmall().label("Select none").on_click(cx.listener(|this, _, _, cx| this.set_all(false, cx))))
                    .child(div().flex_1())
                    .when(local, |el| {
                        el.child(
                            Button::new("conv-t3-db")
                                .ghost()
                                .xsmall()
                                .label("T3 Code database…")
                                .tooltip("Read threads from a statev2.sqlite elsewhere (read only)")
                                .on_click(cx.listener(|this, _, window, cx| this.choose_database(window, cx))),
                        )
                    }),
            )
            .when(sessions.is_empty(), |el| {
                el.child(div().text_sm().text_color(theme.muted_foreground).child("No conversations from the last month were found."))
            })
            .child(v_flex().id("conv-list").max_h(px(360.)).overflow_y_scrollbar().children(rows))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("conv-import")
                            .primary()
                            .icon(Lucide::Import)
                            .label(match count {
                                1 => "Import 1 conversation".to_owned(),
                                n => format!("Import {n} conversations"),
                            })
                            .loading(self.importing)
                            .disabled(count == 0 || self.importing)
                            .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child("Read only: the original histories are never changed.")),
            )
            .when_some(self.error.clone(), |el, error| el.child(div().text_xs().text_color(theme.danger).child(error)))
            .into_any_element()
    }
}

/// Opens the import review.
pub fn open(app: Entity<AppState>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| ConversationImport::new(app, cx));
    crate::ui::open_dialog(window, cx, move |dialog, _, _| {
        dialog
            .title("Import conversations")
            .w(px(600.))
            .child(view.clone())
            .footer(h_flex().justify_end().child(DialogClose::new().child(Button::new("done").outline().label("Done"))))
    });
}

#[cfg(test)]
mod tests {
    use super::{grouped, key, prechecked};
    use orbit_proto::FoundSession;

    fn session(repo: &str, id: &str, last_ms: u64, imported: bool) -> FoundSession {
        FoundSession { repo: repo.into(), id: id.into(), last_ms, imported, ..Default::default() }
    }

    #[test]
    fn conversations_group_by_repository_newest_first_and_start_checked() {
        let sessions = vec![session("/a", "1", 10, false), session("/b", "2", 30, false), session("/a", "3", 5, true)];
        let groups = grouped(&sessions);
        assert_eq!(groups.iter().map(|(r, s)| (r.as_str(), s.len())).collect::<Vec<_>>(), vec![("/b", 1), ("/a", 2)]);
        let checked = prechecked(&sessions);
        assert_eq!(checked.len(), 2, "what was imported already stays unchecked");
        assert!(!checked.contains(&key(&sessions[2])));
    }
}
