//! Prompt links: `orbit://new?prompt=…` (see [`PromptLink`]). The palette's
//! Copy prompt link turns the composer's draft into one, and each sent
//! message has its own; opening one (from the OS, a second launch or
//! `orbit <link>`) fills Home's composer, picks the project, agent and model
//! it names when this Orbit has them, and never sends. The access level
//! always stays this computer's own.
//!
//! * `repo=owner/name` picks the project that is a clone of it (the one
//!   used most lately), or offers to clone it or go on without a project.
//! * `pr=owner/name/12` opens the thread already working on that pull
//!   request, or, once confirmed, checks it out in a new worktree; the
//!   prompt fills that thread's composer.
//! * `orbit://thread/<id>?prompt=…` fills that thread's composer, and asks
//!   before replacing a draft already there.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use orbit_proto::*;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose};
use gpui_kit::component::{ActiveTheme as _, h_flex};

use crate::composer::Composer;
use crate::instance::{CleanPrompt, PROMPT_LINK_MAX, PromptLink};
use crate::shell::{Route, Workspace};

/// What a link resolves to here: the project, the agent and model, and what
/// could not be matched (said to the reader).
#[derive(Debug, PartialEq)]
pub struct Resolved {
    /// `None`: the link names no project, so Home's own choice stays.
    /// `Some(None)`: it names one this Orbit doesn't have.
    pub project: Option<Option<ProjectId>>,
    /// The agent and model, when the link names any that are set up here;
    /// the rest of the config is the project's.
    pub agent: Option<(ProviderKind, String, String)>,
    pub notes: Vec<String>,
}

/// Matches a link's project, agent and model against this Orbit's.
pub fn resolve(link: &PromptLink, projects: &[Project], providers: &[ProviderInfo], usual: &ThreadConfig) -> Resolved {
    let mut notes = Vec::new();
    let project = link.project.as_deref().map(|wanted| {
        let found = find_project(wanted, projects);
        if found.is_none() {
            notes.push(format!("There’s no project “{wanted}” here: pick one before sending."));
        }
        found
    });
    let installed = || providers.iter().filter(|p| p.installed);
    let provider = match link.agent.as_deref() {
        None => None,
        Some(wanted) => {
            let found = installed()
                .find(|p| p.instance_id().eq_ignore_ascii_case(wanted))
                .or_else(|| installed().find(|p| p.kind.id().eq_ignore_ascii_case(wanted)))
                .or_else(|| installed().find(|p| p.display_name().eq_ignore_ascii_case(wanted)));
            if found.is_none() {
                notes.push(format!("“{wanted}” isn’t set up here, so the draft uses your usual agent."));
            }
            found
        }
    };
    // The model belongs to the named agent, else the usual one.
    let models_of = provider.or_else(|| providers.iter().find(|p| p.serves(usual)));
    let model = link.model.as_deref().and_then(|wanted| {
        let found = models_of.and_then(|p| {
            p.models.iter().find(|m| m.slug == wanted).or_else(|| p.models.iter().find(|m| m.name.eq_ignore_ascii_case(wanted)))
        });
        if found.is_none() {
            let agent = models_of.map_or("this agent", |p| p.display_name());
            notes.push(format!("{agent} has no model “{wanted}” here, so the draft uses its default."));
        }
        found.map(|m| m.slug.clone())
    });
    let agent = match (provider, model) {
        (Some(p), model) => Some((p.kind, own_instance(p), model.unwrap_or_default())),
        (None, Some(model)) => models_of.map(|p| (p.kind, own_instance(p), model)),
        (None, None) => None,
    };
    if link.had_hidden {
        notes.push("The prompt had invisible characters, which were taken out. Read it before sending.".into());
    }
    Resolved { project, agent, notes }
}

/// A [`ThreadConfig::instance`]: empty for a built-in instance.
fn own_instance(p: &ProviderInfo) -> String {
    if p.instance_id() == p.kind.id() { String::new() } else { p.instance.clone() }
}

/// A project by its name, its folder or its folder's name (case ignored
/// for names).
fn find_project(wanted: &str, projects: &[Project]) -> Option<ProjectId> {
    let wanted = wanted.trim().trim_end_matches(['/', '\\']);
    let expanded = match (wanted.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest).display().to_string(),
        _ => wanted.to_owned(),
    };
    let folder_name = |p: &Project| std::path::Path::new(&p.path).file_name().map(|n| n.to_string_lossy().into_owned());
    projects
        .iter()
        .find(|p| p.path.trim_end_matches(['/', '\\']) == expanded)
        .or_else(|| projects.iter().find(|p| p.name.eq_ignore_ascii_case(wanted)))
        .or_else(|| projects.iter().find(|p| folder_name(p).is_some_and(|n| n.eq_ignore_ascii_case(wanted))))
        .map(|p| p.id)
}

/// The link for `draft`, naming `project` and the agent and model of
/// `config` when given. An error says why there is none.
pub fn link_for(draft: &str, project: Option<&Project>, config: Option<&ThreadConfig>) -> Result<String, &'static str> {
    let prompt = draft.trim();
    if prompt.is_empty() {
        return Err("Write a prompt in the composer first: the link carries its draft.");
    }
    if prompt.chars().count() > PROMPT_LINK_MAX {
        return Err("This draft is too long for a link.");
    }
    let link = PromptLink {
        prompt: prompt.to_owned(),
        project: project.map(|p| p.name.clone()),
        agent: config.map(|c| c.instance_id().to_owned()),
        model: config.map(|c| c.model.clone()).filter(|m| !m.is_empty()),
        ..Default::default()
    };
    Ok(link.to_url())
}

/// A sent message's Copy prompt link: the message as a link that starts a
/// new thread with it, with this thread's project, agent and model when
/// `with_context`.
pub fn copy_message(text: &str, thread: &Thread, projects: &[Project], with_context: bool, window: &mut Window, cx: &mut App) {
    let project = thread.project.and_then(|id| projects.iter().find(|p| p.id == id));
    let link = if with_context { link_for(text, project, Some(&thread.config)) } else { link_for(text, None, None) };
    match link {
        Ok(url) => {
            cx.write_to_clipboard(ClipboardItem::new_string(url));
            window.push_notification(Notification::info("Copied the prompt link. Opening it fills a new thread’s composer; it never sends."), cx);
        }
        Err(message) => window.push_notification(Notification::warning(message), cx),
    }
}

/// The project that is a clone of `repo` (`owner/name`, any case), among
/// `found` (each project's hosted repository): the one with the most
/// recent thread, else the first.
pub fn project_for_repo(repo: &str, found: &[(ProjectId, String)], threads: &[(Option<ProjectId>, u64)]) -> Option<ProjectId> {
    let latest = |id: ProjectId| threads.iter().filter(|(p, _)| *p == Some(id)).map(|(_, ms)| *ms).max().unwrap_or(0);
    found
        .iter()
        .filter(|(_, path)| path.eq_ignore_ascii_case(repo))
        .map(|(id, _)| *id)
        .enumerate()
        .max_by_key(|(ix, id)| (latest(*id), std::cmp::Reverse(*ix)))
        .map(|(_, id)| id)
}

/// The thread of `project` already working on pull request `number`.
pub fn thread_for_pull_request(threads: &[&Thread], project: ProjectId, number: u64) -> Option<ThreadId> {
    let key = format!("#{number}");
    threads
        .iter()
        .filter(|t| t.project == Some(project) && !t.archived)
        .filter(|t| t.links.iter().any(|l| l.kind == LinkKind::PullRequest && l.key == key))
        .max_by_key(|t| t.updated_ms)
        .map(|t| t.id)
}

/// A link naming a repository or pull request: finds the project first
/// (asking each project's host which repository it is a clone of).
fn open_with_repository(ws: &mut Workspace, link: PromptLink, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(repo) = link.pr.as_ref().map(|(repo, _)| repo.clone()).or_else(|| link.repo.clone()) else { return };
    let app = ws.app().clone();
    let projects: Vec<ProjectId> = app.read(cx).state().projects.iter().map(|p| p.id).collect();
    let asks: Vec<(ProjectId, Task<Result<Reply, String>>)> = projects
        .into_iter()
        .map(|project| (project, app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::Info { project }), cx))))
        .collect();
    cx.spawn_in(window, async move |ws, cx| {
        let mut found = Vec::new();
        for (project, ask) in asks {
            if let Ok(Reply::Forge(ForgeReply::Info(info))) = ask.await
                && let Some(hosted) = info.repo
            {
                found.push((project, hosted.path));
            }
        }
        let _ = ws.update_in(cx, |ws, window, cx| {
            let state = ws.app().read(cx).state();
            let threads: Vec<(Option<ProjectId>, u64)> = state.threads.values().map(|t| (t.project, t.updated_ms)).collect();
            match project_for_repo(&repo, &found, &threads) {
                Some(project) => open_in_project(ws, link, project, window, cx),
                None => offer_clone(ws, link, repo, window, cx),
            }
        });
    })
    .detach();
}

/// With the project known: a pull request's thread (or a checkout of it),
/// else Home with that project.
fn open_in_project(ws: &mut Workspace, mut link: PromptLink, project: ProjectId, window: &mut Window, cx: &mut Context<Workspace>) {
    let state = ws.app().read(cx).state();
    let Some(path) = state.projects.iter().find(|p| p.id == project).map(|p| p.path.clone()) else { return };
    let Some((repo, number)) = link.pr.clone() else {
        link.project = Some(path);
        ws.navigate(Route::Home, window, cx);
        ws.home().clone().update(cx, |home, cx| home.open_prompt_link(link, window, cx));
        return;
    };
    let prompt = CleanPrompt { text: link.prompt.clone(), had_hidden: link.had_hidden };
    let threads: Vec<&Thread> = state.threads.values().collect();
    if let Some(thread) = thread_for_pull_request(&threads, project, number) {
        fill_thread(ws, thread, Ok(prompt), window, cx);
        return;
    }
    let app = ws.app().clone();
    let workspace = cx.weak_entity();
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (app, workspace, prompt) = (app.clone(), workspace.clone(), prompt.clone());
        let muted = cx.theme().muted_foreground;
        dialog
            .title(format!("Check out pull request #{number}?"))
            .w(px(440.))
            .child(div().text_sm().text_color(muted).child(format!(
                "No thread works on {repo}#{number} yet. Orbit checks out its branch in a new worktree and opens a thread \
                 there with the link’s prompt in the composer. Nothing is sent."
            )))
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("pr-link-cancel").outline().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("pr-link-checkout").primary().label("Check out"))),
            )
            .on_ok(move |_, window, cx| {
                let config = crate::project::new_thread_config(&app, Some(project), cx);
                let task = app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::Checkout { project, number, config }), cx));
                let (workspace, prompt) = (workspace.clone(), prompt.clone());
                window
                    .spawn(cx, async move |cx| {
                        let result = task.await;
                        let _ = workspace.update_in(cx, |ws, window, cx| match result {
                            Ok(Reply::Thread(thread)) => fill_thread(ws, thread, Ok(prompt), window, cx),
                            Ok(_) => {}
                            Err(why) => window.push_notification(crate::notify::error(why).title("Couldn’t check out the pull request"), cx),
                        });
                    })
                    .detach();
                true
            })
    });
}

/// No project is a clone of `repo`: clone it, or use the prompt without a
/// project.
fn offer_clone(ws: &mut Workspace, mut link: PromptLink, repo: String, window: &mut Window, cx: &mut Context<Workspace>) {
    link.pr = None;
    link.repo = None;
    let app = ws.app().clone();
    let workspace = cx.weak_entity();
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (app, workspace, link, repo) = (app.clone(), workspace.clone(), link.clone(), repo.clone());
        let without = (workspace.clone(), link.clone());
        let muted = cx.theme().muted_foreground;
        dialog
            .title(format!("No project here is a clone of {repo}"))
            .w(px(460.))
            .child(div().text_sm().text_color(muted).child(
                "The prompt link names a repository none of your projects comes from. Clone it to add it as a \
                 project, or use the prompt without one. Nothing is sent either way.",
            ))
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("repo-link-without").outline().label("Use without project").on_click(
                        move |_, window, cx| {
                            let (workspace, link) = (without.0.clone(), without.1.clone());
                            let _ = workspace.update(cx, |ws, cx| open_home(ws, link, window, cx));
                        },
                    )))
                    .child(DialogAction::new().child(Button::new("repo-link-clone").primary().label("Clone…"))),
            )
            .on_ok(move |_, window, cx| {
                let _ = workspace.update(cx, |ws, cx| open_home(ws, link.clone(), window, cx));
                crate::project::clone::open_with(app.clone(), crate::project::clone::Mode::Clone, Some(repo.clone()), window, cx);
                true
            })
    });
}

fn open_home(ws: &mut Workspace, link: PromptLink, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.navigate(Route::Home, window, cx);
    ws.home().clone().update(cx, |home, cx| home.open_prompt_link(link, window, cx));
}

/// `orbit://thread/<id>?prompt=…`: opens the thread and puts the prompt
/// in its composer, asking first when a different draft is there.
pub fn fill_thread(
    ws: &mut Workspace,
    thread: ThreadId,
    prompt: Result<CleanPrompt, &'static str>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let prompt = match prompt {
        Ok(prompt) => prompt,
        Err(message) => {
            window.push_notification(crate::notify::error(message).title("Couldn’t open the prompt link"), cx);
            return;
        }
    };
    ws.navigate(Route::Thread(thread), window, cx);
    let Some(composer) = Composer::of_thread(thread, cx) else { return };
    let draft = composer.read(cx).draft(cx);
    let nothing_to_lose = draft.trim().is_empty() || draft.trim() == prompt.text.trim();
    let fill = move |composer: &Entity<Composer>, window: &mut Window, cx: &mut App| {
        Composer::restore(composer, &prompt.text, Vec::new(), window, cx);
        Composer::focus(composer, window, cx);
        if prompt.had_hidden {
            window.push_notification(
                Notification::info("The prompt had invisible characters, which were taken out. Read it before sending."),
                cx,
            );
        }
    };
    if nothing_to_lose {
        fill(&composer, window, cx);
        return;
    }
    let title = ws.app().read(cx).state().threads.get(&thread).map(|t| crate::thread::display_title(t).to_owned()).unwrap_or_default();
    let fill = std::rc::Rc::new(fill);
    crate::ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (composer, fill) = (composer.clone(), fill.clone());
        let muted = cx.theme().muted_foreground;
        dialog
            .title("Replace your draft?")
            .w(px(420.))
            .child(div().text_sm().text_color(muted).child(format!(
                "“{title}” has a draft you haven’t sent. The link’s prompt replaces it; the draft is not kept."
            )))
            .footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(DialogClose::new().child(Button::new("thread-link-keep").outline().label("Keep my draft")))
                    .child(DialogAction::new().child(Button::new("thread-link-replace").primary().label("Replace"))),
            )
            .on_ok(move |_, window, cx| {
                fill(&composer, window, cx);
                true
            })
    });
}

/// What a copied prompt link names besides the prompt.
#[derive(Clone, Copy, PartialEq)]
pub enum LinkScope {
    /// The prompt alone.
    Prompt,
    /// The open project, agent and model too.
    WithContext,
    /// This project (the palette's project submenu).
    Project(ProjectId),
}

/// Copies the open composer's draft (the thread's, else Home's) as a prompt
/// link.
pub fn copy_from_draft(ws: &mut Workspace, scope: LinkScope, window: &mut Window, cx: &mut Context<Workspace>) {
    let home = ws.home().clone();
    let (composer, open_project) = match (ws.route(), ws.current_thread_view()) {
        (Route::Thread(id), Some(view)) => {
            let project = ws.app().read(cx).state().threads.get(id).and_then(|t| t.project);
            (view.read(cx).composer().clone(), project)
        }
        _ => (home.read(cx).composer().clone(), home.read(cx).project(cx)),
    };
    let draft = composer.read(cx).draft(cx);
    let config = composer.read(cx).config().clone();
    let state = ws.app().read(cx).state();
    let project_named = |id: ProjectId| state.projects.iter().find(|p| p.id == id);
    let link = match scope {
        LinkScope::Prompt => link_for(&draft, None, None),
        LinkScope::WithContext => link_for(&draft, open_project.and_then(project_named), Some(&config)),
        LinkScope::Project(id) => link_for(&draft, project_named(id), None),
    };
    match link {
        Ok(url) => {
            cx.write_to_clipboard(ClipboardItem::new_string(url));
            let done = "Copied the prompt link. Opening it fills a new thread’s composer; it never sends.";
            window.push_notification(Notification::info(done), cx);
        }
        Err(message) => window.push_notification(Notification::warning(message), cx),
    }
}

/// Opens a link (or says why it can't be): Home, its composer filled.
pub fn open(ws: &mut Workspace, link: Result<PromptLink, &'static str>, window: &mut Window, cx: &mut Context<Workspace>) {
    match link {
        Ok(link) if link.repo.is_some() || link.pr.is_some() => open_with_repository(ws, link, window, cx),
        Ok(link) => open_home(ws, link, window, cx),
        Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t open the prompt link"), cx),
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::{PromptLink, Resolved, link_for, project_for_repo, resolve};

    #[test]
    fn a_repository_finds_the_clone_used_most_lately() {
        let (a, b, c) = (ProjectId(1), ProjectId(2), ProjectId(3));
        let found = [(a, "o/r".to_owned()), (b, "other/x".to_owned()), (c, "O/R".to_owned())];
        let threads = [(Some(a), 10), (Some(c), 50), (None, 99)];
        assert_eq!(project_for_repo("o/r", &found, &threads), Some(c), "the clone with the newest thread");
        assert_eq!(project_for_repo("o/r", &found, &[]), Some(a), "else the first");
        assert_eq!(project_for_repo("nobody/none", &found, &threads), None);
    }

    #[test]
    fn a_pull_request_finds_the_thread_working_on_it() {
        let link = |key: &str| ThreadLink { kind: LinkKind::PullRequest, url: format!("https://x/pull/{key}"), key: key.into(), title: String::new(), manual: false };
        let mut working = Thread { id: ThreadId(1), project: Some(ProjectId(1)), updated_ms: 5, ..Default::default() };
        working.links.push(link("#12"));
        let other = Thread { id: ThreadId(2), project: Some(ProjectId(1)), updated_ms: 9, ..Default::default() };
        let threads = [&working, &other];
        assert_eq!(super::thread_for_pull_request(&threads, ProjectId(1), 12), Some(ThreadId(1)));
        assert_eq!(super::thread_for_pull_request(&threads, ProjectId(1), 13), None);
        assert_eq!(super::thread_for_pull_request(&threads, ProjectId(2), 12), None, "another project's");
    }

    fn project(id: u64, name: &str, path: &str) -> Project {
        Project { id: ProjectId(id), name: name.into(), path: path.into(), order: 0, scripts: Default::default(), base_branch: None }
    }

    fn provider(kind: ProviderKind, instance: &str, name: &str, models: &[(&str, &str)]) -> ProviderInfo {
        ProviderInfo {
            kind,
            installed: true,
            instance: instance.into(),
            name: name.into(),
            models: models
                .iter()
                .map(|(slug, name)| ModelInfo {
                    slug: (*slug).into(),
                    name: (*name).into(),
                    description: None,
                    context_window: 0,
                    is_default: false,
                    options: Vec::new(),
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn links_find_projects_agents_and_models_or_say_what_is_missing() {
        let projects = [project(1, "Storefront", "/home/me/code/shop-web"), project(2, "api", "/home/me/code/api")];
        let providers = [
            provider(ProviderKind::Claude, "", "", &[("opus", "Opus"), ("sonnet", "Sonnet")]),
            provider(ProviderKind::Claude, "claude-work", "Claude (work)", &[("opus", "Opus")]),
            provider(ProviderKind::Codex, "", "", &[("gpt-5.5", "GPT-5.5")]),
        ];
        let usual = ThreadConfig { provider: ProviderKind::Claude, ..Default::default() };
        let link = |project: Option<&str>, agent: Option<&str>, model: Option<&str>| PromptLink {
            prompt: "x".into(),
            project: project.map(Into::into),
            agent: agent.map(Into::into),
            model: model.map(Into::into),
            ..Default::default()
        };
        // By name (any case), folder or folder name.
        for name in ["storefront", "/home/me/code/shop-web/", "shop-web"] {
            assert_eq!(resolve(&link(Some(name), None, None), &projects, &providers, &usual).project, Some(Some(ProjectId(1))), "{name}");
        }
        let missing = resolve(&link(Some("nope"), None, None), &projects, &providers, &usual);
        assert_eq!((missing.project, missing.notes.len()), (Some(None), 1));
        assert_eq!(resolve(&link(None, None, None), &projects, &providers, &usual), Resolved { project: None, agent: None, notes: vec![] });
        // An instance, a runtime or a display name; models by slug or name.
        let work = resolve(&link(None, Some("claude-work"), Some("Opus")), &projects, &providers, &usual);
        assert_eq!(work.agent, Some((ProviderKind::Claude, "claude-work".into(), "opus".into())));
        let codex = resolve(&link(None, Some("codex"), None), &projects, &providers, &usual);
        assert_eq!(codex.agent, Some((ProviderKind::Codex, String::new(), String::new())));
        // A model alone is the usual agent's.
        let model = resolve(&link(None, None, Some("sonnet")), &projects, &providers, &usual);
        assert_eq!(model.agent, Some((ProviderKind::Claude, String::new(), "sonnet".into())));
        // Unknown ones are said, and leave the usual choice.
        let unknown = resolve(&link(None, Some("gemini"), Some("flash")), &projects, &providers, &usual);
        assert_eq!((unknown.agent, unknown.notes.len()), (None, 2));
    }

    #[test]
    fn a_draft_becomes_a_link_that_reads_back() {
        let p = project(1, "Storefront", "/x");
        let config = ThreadConfig { provider: ProviderKind::Codex, model: "gpt-5.5".into(), ..Default::default() };
        let url = link_for("  Fix the build \n", Some(&p), Some(&config)).unwrap();
        let back = PromptLink::parse(&url).unwrap().unwrap();
        assert_eq!((back.prompt.as_str(), back.project.as_deref(), back.agent.as_deref(), back.model.as_deref()), ("Fix the build", Some("Storefront"), Some("codex"), Some("gpt-5.5")));
        assert_eq!(link_for("Hi", None, None).unwrap(), "orbit://new?prompt=Hi");
        assert!(link_for("   ", None, None).is_err());
    }
}
