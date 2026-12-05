//! A project's own source control choices (Settings › Projects): the model
//! and style generated text is written in, agent credits on merge, the
//! merge method, and the Linear team and Jira project its issues live in.
//! More Linear workspaces and Jira sites are added in Settings ›
//! Integrations.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::integrations::{get as integ, update as set_integ};
use super::source_control::{get as scm, update as set_scm};
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};

/// Teams or projects a tracker account offers, once listed.
#[derive(Default)]
struct Teams(std::collections::HashMap<(TrackerKind, String), Result<Vec<PickerItem>, String>>);

impl Global for Teams {}

/// "Follow Settings" first, then each choice.
fn follow<T: Copy + PartialEq + 'static>(
    choices: Vec<(T, &'static str)>,
    project: ProjectId,
    value: fn(&ProjectSourceControl) -> Option<T>,
    set: fn(&mut ProjectSourceControl, Option<T>),
) -> SettingField<SharedString> {
    let mut options = vec![(SharedString::from("follow"), SharedString::from("Follow Settings"))];
    options.extend(choices.iter().enumerate().map(|(i, (_, label))| (SharedString::from(i.to_string()), SharedString::from(*label))));
    let read = choices.clone();
    SettingField::dropdown(
        options,
        move |cx| match scm(cx).project(project).and_then(value) {
            Some(v) => SharedString::from(read.iter().position(|(c, _)| *c == v).unwrap_or(0).to_string()),
            None => SharedString::from("follow"),
        },
        move |v, cx| {
            let picked = v.parse::<usize>().ok().and_then(|i| choices.get(i)).map(|(c, _)| *c);
            set_scm(cx, |s| set(s.project_mut(project), picked));
        },
    )
}

fn text(project: ProjectId, placeholder: &'static str, value: fn(&ProjectSourceControl) -> String, set: fn(&mut ProjectSourceControl, String)) -> SettingField<SharedString> {
    SettingField::text(
        placeholder,
        false,
        move |cx| SharedString::from(scm(cx).project(project).map(value).unwrap_or_default()),
        move |v, cx| set_scm(cx, |s| set(s.project_mut(project), v.to_string())),
    )
    .default_value(SharedString::default())
}

/// The project's groups; none without a project.
pub fn groups(project: Option<ProjectId>, cx: &App) -> Vec<SettingGroup> {
    let Some(p) = project else { return Vec::new() };
    let styles: Vec<(WritingStyle, &'static str)> = WritingStyle::ALL.iter().map(|w| (*w, w.label())).collect();
    let methods: Vec<(MergeMethod, &'static str)> = MergeMethod::ALL.iter().map(|m| (*m, m.label())).collect();
    let custom = scm(cx).project(p).and_then(|o| o.style) == Some(WritingStyle::Custom);
    vec![
        SettingGroup::new().title("Source control").items([
            SettingItem::new("Writer model", text(p, "Same as Settings", |o| o.writer_model.clone(), |o, v| o.writer_model = v))
                .description("The model for this project’s commit messages, pull requests and branch names (codex, claude/sonnet, or generator:model).")
                .keywords(["model", "writer", "commit", "text generation"]),
            SettingItem::new("Title model", text(p, "Same as Settings", |o| o.text_model.clone(), |o, v| o.text_model = v))
                .description("The model for this project’s thread titles.")
                .keywords(["model", "title"]),
            SettingItem::new("Writing style", follow(styles, p, |o| o.style, |o, v| o.style = v)).keywords(["conventional commits", "style"]),
            SettingItem::new("Instructions", text(p, "Mention the ticket number.", |o| o.instructions.clone(), |o, v| o.instructions = v))
                .hidden(!custom)
                .keywords(["custom", "instructions"]),
            SettingItem::new(
                "Remove agent credits when merging",
                follow(vec![(true, "On"), (false, "Off")], p, |o| o.remove_agent_credits, |o, v| o.remove_agent_credits = v),
            )
            .keywords(["co-authored-by", "credits", "merge"]),
            SettingItem::new("Merge method", follow(methods, p, |o| o.merge_method, |o, v| o.merge_method = v)).keywords(["merge", "squash", "rebase"]),
        ]),
        SettingGroup::new()
            .title("Issue trackers")
            .description("Which Linear workspace and team, and which Jira site and project, this project’s issues list and new issues go to.")
            .items(binding_items(p, TrackerKind::Linear, cx).into_iter().chain(binding_items(p, TrackerKind::Jira, cx))),
    ]
}

fn binding_items(p: ProjectId, tracker: TrackerKind, cx: &App) -> Vec<SettingItem> {
    let i = integ(cx);
    let extra = if tracker == TrackerKind::Linear { &i.linear_accounts } else { &i.jira_sites };
    let first = if tracker == TrackerKind::Linear { "First Linear key" } else { "First Jira site" };
    let mut options = vec![(SharedString::default(), SharedString::from(first))];
    options.extend(extra.iter().map(|a| (SharedString::from(a.id.clone()), SharedString::from(if a.name.is_empty() { a.id.clone() } else { a.name.clone() }))));
    let account_item = SettingItem::new(
        format!("{} account", tracker.label()),
        SettingField::dropdown(
            options,
            move |cx| SharedString::from(integ(cx).binding(p, tracker).map(|b| b.account.clone()).unwrap_or_default()),
            move |v, cx| set_integ(cx, |s| binding_mut(s, p, tracker).account = v.to_string()),
        ),
    )
    .hidden(extra.is_empty())
    .keywords(["account", "workspace", "site"]);
    let team_item = SettingItem::new(
        if tracker == TrackerKind::Linear { "Linear team" } else { "Jira project" },
        SettingField::text(
            if tracker == TrackerKind::Linear { "ENG" } else { "PROJ" },
            false,
            move |cx| SharedString::from(integ(cx).binding(p, tracker).map(|b| b.team.clone()).unwrap_or_default()),
            move |v, cx| set_integ(cx, |s| binding_mut(s, p, tracker).team = v.trim().to_owned()),
        )
        .default_value(SharedString::default()),
    )
    .description("Its key. Find teams lists them.")
    .keywords(["team", "project", "binding"])
    .footer(move |_, cx| teams_row(p, tracker, cx));
    vec![account_item, team_item]
}

fn binding_mut(s: &mut IntegrationSettings, project: ProjectId, tracker: TrackerKind) -> &mut TrackerBinding {
    if let Some(ix) = s.bindings.iter().position(|b| b.project == project && b.tracker == tracker) {
        return &mut s.bindings[ix];
    }
    s.bindings.push(TrackerBinding { project, tracker, ..Default::default() });
    s.bindings.last_mut().expect("pushed above")
}

/// Find teams, then a button per team that binds it.
fn teams_row(p: ProjectId, tracker: TrackerKind, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let account = integ(cx).binding(p, tracker).map(|b| b.account.clone()).unwrap_or_default();
    let listed = cx.try_global::<Teams>().and_then(|t| t.0.get(&(tracker, account.clone())).cloned());
    let find = {
        let account = account.clone();
        Button::new(SharedString::from(format!("find-teams-{tracker:?}"))).xsmall().outline().label("Find teams").on_click(move |_, _, cx| find_teams(tracker, account.clone(), cx))
    };
    v_flex()
        .gap_1()
        .child(h_flex().child(find))
        .children(listed.map(|r| match r {
            Err(e) => div().text_xs().text_color(theme.danger).child(e).into_any_element(),
            Ok(teams) => h_flex()
                .flex_wrap()
                .gap_1()
                .children(teams.into_iter().map(|t| {
                    let key = t.name.clone();
                    Button::new(SharedString::from(format!("team-{tracker:?}-{key}")))
                        .xsmall()
                        .ghost()
                        .label(format!("{} · {}", t.name, t.detail))
                        .on_click(move |_, _, cx| set_integ(cx, |s| binding_mut(s, p, tracker).team = key.clone()))
                }))
                .into_any_element(),
        }))
        .into_any_element()
}

fn find_teams(tracker: TrackerKind, account: String, cx: &mut App) {
    let app = cx.global::<super::source_control::SourceControl>().app();
    let task = app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::Teams { tracker, account: account.clone() }), cx));
    cx.spawn(async move |cx| {
        let result = match task.await {
            Ok(Reply::Forge(ForgeReply::Candidates(teams))) => Ok(teams),
            Ok(_) => Err("Unexpected reply.".to_owned()),
            Err(e) => Err(e),
        };
        cx.update(|cx| {
            cx.default_global::<Teams>().0.insert((tracker, account), result);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Settings › Integrations: more Linear workspaces or Jira sites, each
/// with a name, its key or site, email and token, and Remove.
pub fn accounts_group(tracker: TrackerKind, cx: &App) -> SettingGroup {
    let list = |s: &IntegrationSettings| if tracker == TrackerKind::Linear { s.linear_accounts.clone() } else { s.jira_sites.clone() };
    fn list_mut(s: &mut IntegrationSettings, tracker: TrackerKind) -> &mut Vec<TrackerAccount> {
        if tracker == TrackerKind::Linear { &mut s.linear_accounts } else { &mut s.jira_sites }
    }
    let mut items = Vec::new();
    for account in list(integ(cx)) {
        let id = account.id.clone();
        let field = |label: &'static str, masked: bool, read: fn(&TrackerAccount) -> String, write: fn(&mut TrackerAccount, String)| {
            let (r, w) = (id.clone(), id.clone());
            SettingField::text(
                label,
                masked,
                move |cx| {
                    let s = integ(cx);
                    let l = if tracker == TrackerKind::Linear { &s.linear_accounts } else { &s.jira_sites };
                    SharedString::from(l.iter().find(|a| a.id == r).map(read).unwrap_or_default())
                },
                move |v, cx| {
                    set_integ(cx, |s| {
                        if let Some(a) = list_mut(s, tracker).iter_mut().find(|a| a.id == w) {
                            write(a, v.to_string());
                        }
                    })
                },
            )
            .default_value(SharedString::default())
        };
        let title = if account.name.is_empty() { account.id.clone() } else { account.name.clone() };
        items.push(SettingItem::new(format!("{title}: name"), field("Name", false, |a| a.name.clone(), |a, v| a.name = v)));
        if tracker == TrackerKind::Jira {
            items.push(SettingItem::new(format!("{title}: site"), field("https://other.atlassian.net", false, |a| a.url.clone(), |a, v| a.url = v)));
            items.push(SettingItem::new(format!("{title}: email"), field("you@company.com", false, |a| a.email.clone(), |a, v| a.email = v)));
        }
        items.push(
            SettingItem::new(format!("{title}: {}", if tracker == TrackerKind::Linear { "API key" } else { "API token" }), field("Token or op://…", true, |a| a.token.clone(), |a, v| a.token = v))
                .footer({
                    let id = id.clone();
                    move |_, _| {
                        let id = id.clone();
                        Button::new(SharedString::from(format!("remove-account-{id}"))).xsmall().ghost().label("Remove").on_click(move |_, _, cx| {
                            let id = id.clone();
                            set_integ(cx, |s| {
                                list_mut(s, tracker).retain(|a| a.id != id);
                                s.bindings.retain(|b| !(b.tracker == tracker && b.account == id));
                            })
                        })
                    }
                }),
        );
    }
    items.push(
        // As wide as its label, like Add host…, not the row's full width.
        SettingItem::render(move |_, _, _| {
            let add = Button::new(SharedString::from(format!("add-account-{tracker:?}")))
                .small()
                .outline()
                .icon(IconName::Plus)
                .label(if tracker == TrackerKind::Linear { "Add a Linear workspace" } else { "Add a Jira site" })
                .on_click(move |_, _, cx| {
                    set_integ(cx, |s| {
                        let l = list_mut(s, tracker);
                        let id = format!("{}{}", if tracker == TrackerKind::Linear { "linear" } else { "jira" }, l.len() + 2);
                        l.push(TrackerAccount { id, ..Default::default() });
                    })
                });
            h_flex().child(add)
        })
        .titled("Add")
        .description("Projects choose which one their issues come from in Settings › Projects."),
    );
    SettingGroup::new().title(if tracker == TrackerKind::Linear { "More Linear workspaces" } else { "More Jira sites" }).items(items)
}
