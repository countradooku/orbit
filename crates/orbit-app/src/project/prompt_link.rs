//! Prompt links: `orbit://new?prompt=…` (see [`PromptLink`]). The palette's
//! Copy prompt link turns the composer's draft into one; opening one (from
//! the OS, a second launch or `orbit <link>`) fills Home's composer, picks
//! the project, agent and model it names when this Orbit has them, and
//! never sends. The access level always stays this computer's own.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use orbit_proto::*;

use crate::instance::{PROMPT_LINK_MAX, PromptLink};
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
        had_hidden: false,
    };
    Ok(link.to_url())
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
        Ok(link) => {
            ws.navigate(Route::Home, window, cx);
            ws.home().clone().update(cx, |home, cx| home.open_prompt_link(link, window, cx));
        }
        Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t open the prompt link"), cx),
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::{PromptLink, Resolved, link_for, resolve};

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
            had_hidden: false,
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
