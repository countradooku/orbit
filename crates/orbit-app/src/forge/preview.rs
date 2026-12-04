//! Previews of the pull requests and issues a reply mentions: a chip per
//! link under the reply, whose hover card shows the state, checks, review
//! and author, read through this machine's sign-in whichever repository the
//! link is in (`Command::ForgeOnRepo`).

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::component::hover_card::HoverCard;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::app_state::AppState;
use crate::assets::Lucide;

/// What a hover card shows for one address.
#[derive(Clone, Debug)]
enum Preview {
    Loading,
    Pr(Box<PullRequestDetail>),
    Issue(Box<IssueDetail>),
    Failed(String),
}

#[derive(Default)]
struct Previews(HashMap<String, Preview>);

impl Global for Previews {}

/// The repository and the number or key a pull request or issue address
/// names: `https://github.com/o/r/pull/12`, `…/-/merge_requests/7`,
/// `…/issues/3`, `…/pulls/4` (Forgejo).
pub fn parse(url: &str) -> Option<(ForgeRepo, LinkKind, String)> {
    let clean = url.split(['?', '#']).next()?.trim_end_matches('/');
    let (base, rest) = clean.split_once("/-/").or_else(|| {
        ["/pull/", "/pulls/", "/issues/", "/pull-requests/"].iter().find_map(|m| clean.find(m).map(|i| (&clean[..i], &clean[i + 1..])))
    })?;
    let mut parts = rest.split('/');
    let (kind, number) = match (parts.next()?, parts.next()?) {
        ("pull" | "pulls" | "merge_requests" | "pull-requests", n) => (LinkKind::PullRequest, n),
        ("issues", n) => (LinkKind::Issue, n),
        _ => return None,
    };
    if parts.next().is_some() || number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let repo = orbit_core::forge::remote::parse_remote("origin", base)?;
    Some((repo, kind, number.to_owned()))
}

/// Reads the preview of `url` once.
fn load(app: &Entity<AppState>, url: &str, cx: &mut App) {
    if cx.try_global::<Previews>().is_some_and(|p| matches!(p.0.get(url), Some(Preview::Loading | Preview::Pr(_) | Preview::Issue(_)))) {
        return;
    }
    let Some((repo, kind, number)) = parse(url) else { return };
    cx.default_global::<Previews>().0.insert(url.to_owned(), Preview::Loading);
    let command = match kind {
        LinkKind::PullRequest => ForgeCommand::PullRequest { project: ProjectId(0), number: number.parse().unwrap_or(0), refresh: false },
        LinkKind::Issue => {
            let tracker = TrackerKind::of_host(repo.kind).unwrap_or(TrackerKind::GitHub);
            ForgeCommand::Issue { project: Some(ProjectId(0)), tracker, key: format!("#{number}"), refresh: false }
        }
    };
    let task = app.update(cx, |app, cx| app.call(Command::ForgeOnRepo { repo: Box::new(repo), command: Box::new(command) }, cx));
    let url = url.to_owned();
    cx.spawn(async move |cx| {
        let preview = match task.await {
            Ok(Reply::Forge(ForgeReply::PullRequest(d))) => Preview::Pr(d),
            Ok(Reply::Forge(ForgeReply::Issue(d))) => Preview::Issue(d),
            Ok(_) => Preview::Failed("Unexpected reply.".into()),
            Err(e) => Preview::Failed(e),
        };
        cx.update(|cx| {
            cx.default_global::<Previews>().0.insert(url, preview);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Chips for the pull requests and issues among `links`, each with its
/// preview on hover; `open` follows a chip's link.
pub fn chips(app: &Entity<AppState>, links: &[String], open: impl Fn(&str, &mut Window, &mut App) + Clone + 'static, cx: &App) -> Option<AnyElement> {
    let found: Vec<(String, LinkKind, String)> =
        links.iter().filter_map(|url| parse(url).map(|(repo, kind, n)| (url.clone(), kind, format!("{}{n}", sigil(repo.kind, kind))))).take(6).collect();
    if found.is_empty() {
        return None;
    }
    let theme = cx.theme();
    let row = h_flex().flex_wrap().gap_1().children(found.into_iter().map(|(url, kind, key)| {
        let icon = if kind == LinkKind::Issue { Lucide::CircleDot } else { Lucide::GitPullRequest };
        let trigger = h_flex()
            .id(SharedString::from(format!("link-chip-{url}")))
            .gap_1()
            .px_1p5()
            .py_0p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .child(Icon::new(icon).xsmall())
            .child(key)
            .on_click({
                let (open, url) = (open.clone(), url.clone());
                move |_, window, cx| open(&url, window, cx)
            });
        let (app, hover_url, card_url) = (app.clone(), url.clone(), url.clone());
        HoverCard::new(SharedString::from(format!("link-card-{url}")))
            .anchor(Anchor::TopLeft)
            .open_delay(Duration::from_millis(350))
            .trigger(trigger)
            .on_open_change(move |open, _, cx| {
                if *open {
                    load(&app, &hover_url, cx);
                }
            })
            .content(move |_, _, cx| card(&card_url, cx))
            .into_any_element()
    }));
    Some(row.into_any_element())
}

fn sigil(forge: ForgeKind, kind: LinkKind) -> &'static str {
    if kind == LinkKind::PullRequest { forge.review_sigil() } else { "#" }
}

/// The card for `url`: what is known so far.
fn card(url: &str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let preview = cx.try_global::<Previews>().and_then(|p| p.0.get(url).cloned()).unwrap_or(Preview::Loading);
    let body = v_flex().w(rems(21.)).gap_1p5().text_sm();
    let muted = |text: String| div().text_xs().text_color(theme.muted_foreground).child(text);
    match preview {
        Preview::Loading => body.child(muted("Loading…".into())),
        Preview::Failed(why) => body.child(muted(why)),
        Preview::Pr(d) => {
            let pr = &d.pr;
            let checks = match pr.checks.overall().or_else(|| {
                let mut s = ChecksSummary::default();
                d.checks.iter().for_each(|c| s.add(c.state));
                s.overall()
            }) {
                Some(CheckState::Failed) => ("Checks failing", theme.danger),
                Some(CheckState::Running | CheckState::Queued) => ("Checks running", theme.warning),
                Some(CheckState::Passed) => ("Checks pass", theme.success),
                _ => ("No checks", theme.muted_foreground),
            };
            let review = match pr.review {
                ReviewDecision::Approved => "Approved",
                ReviewDecision::ChangesRequested => "Changes requested",
                ReviewDecision::ReviewRequired => "Review required",
                ReviewDecision::None => "No review yet",
            };
            body.child(div().font_weight(FontWeight::MEDIUM).line_clamp(2).child(pr.title.clone()))
                .child(muted(format!("{} · {} → {} · {} · +{} −{}", pr.state.label(), pr.head, pr.base, pr.author, pr.additions, pr.deletions)))
                .child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .child(h_flex().gap_1().text_color(checks.1).child(Icon::new(IconName::CircleCheck).xsmall()).child(checks.0))
                        .child(div().text_color(theme.muted_foreground).child(review))
                        .when(pr.state.is_open(), |el| el.child(div().text_color(theme.muted_foreground).child(d.mergeable.label()))),
                )
        }
        Preview::Issue(d) => {
            let i = &d.issue;
            body.child(div().font_weight(FontWeight::MEDIUM).line_clamp(2).child(i.title.clone())).child(muted(format!(
                "{} · opened by {}{}{}",
                if i.status.is_empty() { "Open" } else { &i.status },
                i.author,
                i.assignee.as_ref().map(|a| format!(" · assigned to {a}")).unwrap_or_default(),
                if i.comments > 0 { format!(" · {} comments", i.comments) } else { String::new() }
            )))
        }
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::parse;

    #[test]
    fn addresses_name_their_repository_and_number() {
        let (repo, kind, n) = parse("https://github.com/acme/app/pull/12").unwrap();
        assert_eq!((repo.kind, repo.path.as_str(), kind, n.as_str()), (ForgeKind::GitHub, "acme/app", LinkKind::PullRequest, "12"));
        let (repo, kind, n) = parse("https://gitlab.com/g/sub/p/-/merge_requests/7").unwrap();
        assert_eq!((repo.kind, repo.path.as_str(), kind, n.as_str()), (ForgeKind::GitLab, "g/sub/p", LinkKind::PullRequest, "7"));
        let (repo, kind, _) = parse("https://codeberg.org/o/r/issues/3?x=1").unwrap();
        assert_eq!((repo.kind, kind), (ForgeKind::Gitea, LinkKind::Issue));
        assert!(parse("https://github.com/acme/app/pull/12/files").is_none());
        assert!(parse("https://example.com/a/b/pull/1").is_none());
    }
}
