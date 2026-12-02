//! Settings › About › Open source licences: every crate Orbit is built
//! from, with its version, licence and repository, searchable. The list is
//! `assets/licenses.tsv`, written by `scripts/licenses.sh` from
//! `cargo metadata` (`--check` says when it is out of date).

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogClose;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const LIST: &str = include_str!("../../assets/licenses.tsv");

/// One crate of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Licence {
    pub name: &'static str,
    pub version: &'static str,
    pub licence: &'static str,
    pub repository: &'static str,
}

/// The list, in name order.
pub fn all() -> Vec<Licence> {
    LIST.lines()
        .filter_map(|line| {
            let mut cells = line.split('\t');
            Some(Licence {
                name: cells.next().filter(|n| !n.is_empty())?,
                version: cells.next()?,
                licence: cells.next()?,
                repository: cells.next().unwrap_or(""),
            })
        })
        .collect()
}

/// The crates whose name or licence holds `query` (any case).
pub fn matching(list: &[Licence], query: &str) -> Vec<Licence> {
    let query = query.trim().to_lowercase();
    list.iter().filter(|l| query.is_empty() || l.name.to_lowercase().contains(&query) || l.licence.to_lowercase().contains(&query)).cloned().collect()
}

/// How many crates use each licence, most used first.
pub fn summary(list: &[Licence]) -> Vec<(&'static str, usize)> {
    let mut counts: Vec<(&'static str, usize)> = Vec::new();
    for l in list {
        match counts.iter_mut().find(|(name, _)| *name == l.licence) {
            Some((_, n)) => *n += 1,
            None => counts.push((l.licence, 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    counts
}

struct LicencesView {
    all: Vec<Licence>,
    shown: Vec<Licence>,
    search: Entity<InputState>,
    _search: Subscription,
}

impl LicencesView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let all = all();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search by crate or licence"));
        let sub = cx.subscribe(&search, |this: &mut Self, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.shown = matching(&this.all, &input.read(cx).value());
                cx.notify();
            }
        });
        Self { shown: all.clone(), all, search, _search: sub }
    }

    fn render_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        range
            .filter_map(|ix| self.shown.get(ix).cloned())
            .map(|l| {
                let repo = l.repository;
                h_flex()
                    .id(SharedString::from(format!("licence-{}-{}", l.name, l.version)))
                    .h(px(30.))
                    .gap_3()
                    .px_2()
                    .text_sm()
                    .child(div().flex_1().min_w_0().truncate().child(format!("{} {}", l.name, l.version)))
                    .child(div().w(rems(13.)).flex_shrink_0().truncate().text_color(theme.muted_foreground).text_xs().child(l.licence))
                    .child(
                        Button::new(SharedString::from(format!("licence-open-{}-{}", l.name, l.version)))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .tooltip("Open its repository")
                            .when(repo.is_empty(), |b| b.invisible())
                            .on_click(move |_, _, cx| cx.open_url(repo)),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for LicencesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let common: Vec<String> = summary(&self.all).into_iter().take(4).map(|(l, n)| format!("{l} ({n})")).collect();
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!("Orbit is built from {} open source crates, mostly {}.", self.all.len(), common.join(", "))),
            )
            .child(Input::new(&self.search).small().prefix(gpui_kit::component::Icon::new(IconName::Search).xsmall()))
            .child(
                div()
                    .h(px(360.))
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .child(uniform_list("licence-rows", self.shown.len(), cx.processor(Self::render_rows)).size_full()),
            )
            .when(self.shown.is_empty(), |el| el.child(div().text_sm().text_color(theme.muted_foreground).child("No crate matches.")))
    }
}

/// Opens the list.
pub fn open(window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| LicencesView::new(window, cx));
    let focus = view.read(cx).search.read(cx).focus_handle(cx);
    crate::ui::open_dialog(window, cx, move |dialog, _, _| {
        dialog
            .title("Open source licences")
            .w(px(620.))
            .child(view.clone())
            .footer(h_flex().w_full().justify_end().child(DialogClose::new().child(Button::new("licences-done").primary().small().label("Done"))))
    });
    window.focus(&focus, cx);
}

/// What Orbit sends where, in its own words (Settings › About › Privacy).
pub const PRIVACY: &str = "Orbit sends nothing about you or your work to its makers: no telemetry, accounts or analytics. \
Your agents talk to their own providers as they always do. Orbit itself reaches the network only for what you can see it do: \
update checks (Settings › Updates), new agent versions and the ACP registry (Settings › Agents), your git remotes and forge CLIs, \
usage limits from your providers, and telemetry to a receiver only if you set one in Data & Privacy.";

#[cfg(test)]
mod tests {
    use super::{all, matching, summary};

    #[test]
    fn the_list_is_read_whole_and_in_order() {
        let list = all();
        assert!(list.len() > 100, "the list covers Orbit's crates");
        assert!(list.iter().all(|l| !l.version.is_empty() && !l.licence.is_empty()));
        let names: Vec<String> = list.iter().map(|l| l.name.to_lowercase()).collect();
        assert!(names.windows(2).all(|w| w[0] <= w[1]), "sorted by name");
        assert!(list.iter().any(|l| l.name == "serde"));
        assert!(!list.iter().any(|l| l.name.starts_with("orbit-")), "Orbit's own crates are left out");
    }

    #[test]
    fn search_matches_names_and_licences() {
        let list = all();
        assert!(matching(&list, "SERDE").iter().all(|l| l.name.contains("serde") || l.licence.to_lowercase().contains("serde")));
        assert!(matching(&list, "mpl-2").iter().all(|l| l.licence.contains("MPL-2")));
        assert!(!matching(&list, "mpl-2").is_empty());
        assert_eq!(matching(&list, "").len(), list.len());
        let counts = summary(&list);
        assert_eq!(counts.iter().map(|(_, n)| n).sum::<usize>(), list.len());
        assert!(counts.windows(2).all(|w| w[0].1 >= w[1].1));
    }
}
