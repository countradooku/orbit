//! How a settings page is drawn: a frame about 56rem wide, then sections
//! 32px apart. A section is a heading over a rounded card; its rows are
//! divided by hairlines and padded 16px across and 12px down, with the
//! title and description on the leading side and the control 32px away on
//! the trailing side (under the text when the page is narrower than about
//! 32rem). A row whose value differs from its default shows a reset before
//! its control. Rows marked advanced fold into the section's Advanced area.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::kit::{FieldPlace, ItemBody, RenderOptions, Run, SettingGroup, SettingItem, SettingPage};
use super::search::{item_key, row_id, section_id, section_key};
use crate::assets::Lucide;

/// The page frame's width.
pub(super) const FRAME_REMS: f32 = 56.;
/// The text column's width.
const TEXT_REMS: f32 = 42.;
/// The least a row's text gets beside its control; a wider control wraps
/// under the text.
const TEXT_MIN_REMS: f32 = 16.;
/// Below this row width the control goes under the text.
pub(super) const STACK_REMS: f32 = 32.;
/// One search-hit pulse: two rings, in and out.
pub(super) const PULSE: Duration = Duration::from_millis(1400);

/// What drawing a page needs from the view around it.
pub(super) struct Frame {
    /// Controls go under their text.
    pub stacked: bool,
    /// Sections whose Advanced area is open, by section id.
    pub expanded: HashSet<SharedString>,
    /// Opens or closes a section's Advanced area.
    pub toggle: super::kit::Setter<SharedString>,
    /// The row or section being scrolled to: it reports its bounds here.
    pub target: Option<(SharedString, BoundsCell)>,
    /// The row ringed after a jump, and which jump (so a second jump to the
    /// same row rings again).
    pub pulse: Option<(SharedString, usize)>,
}

/// Where an element was laid out last frame.
pub(super) type BoundsCell = Rc<Cell<Option<Bounds<Pixels>>>>;

/// A row's reset (rows drawn whole have none).
fn resetter(item: &SettingItem) -> Run {
    match &item.body {
        ItemBody::Field(field) => {
            let field = field.clone();
            Rc::new(move |window, cx| field.reset(window, cx))
        }
        ItemBody::Element(_) => match &item.drawn_reset {
            Some((_, reset)) => reset.clone(),
            None => Rc::new(|_, _| {}),
        },
    }
}

pub(super) fn page(page: &SettingPage, frame: &Frame, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let items = page.groups.iter().flat_map(|g| g.items.iter());
    let dirty: Vec<Run> = items.filter(|i| i.is_dirty(cx)).map(resetter).collect();
    let any_dirty = !dirty.is_empty();
    let header = h_flex()
        .w_full()
        .items_start()
        .justify_between()
        .gap_4()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).child(page.title.clone()))
                .when_some(page.description.clone(), |el, d| {
                    el.child(div().max_w(rems(TEXT_REMS)).text_sm().text_color(theme.muted_foreground).child(d))
                }),
        )
        .when(page.resettable, |el| {
            // Centered on the title's line (text_xl's 1.75rem), not on the
            // top of its box, whether or not a description follows.
            el.child(
                h_flex().flex_none().h(rems(1.75)).items_center().child(
                    Button::new("reset-page")
                        .ghost()
                        .small()
                        .icon(Icon::new(Lucide::Undo2))
                        .label("Reset all")
                        .tooltip("Reset every setting on this page")
                        .disabled(!any_dirty)
                        .on_click(move |_, window, cx| {
                            for reset in &dirty {
                                reset(window, cx);
                            }
                        }),
                ),
            )
        });
    let mut body = v_flex().w_full().max_w(rems(FRAME_REMS)).mx_auto().px_8().pt_6().pb_12().gap_8().child(header);
    // A managed policy says so on every page, and what it couldn't apply.
    if let Some(policy) = super::policy(cx) {
        let mut text = format!("{} manages some of these settings: locked ones show a lock.", policy.organization);
        if !policy.problems.is_empty() {
            text.push_str(&format!(" {} part{} of its policy could not be applied ({}).", policy.problems.len(), if policy.problems.len() == 1 { "" } else { "s" }, policy.problems.join("; ")));
        }
        if !policy.support_url.is_empty() {
            text.push_str(&format!(" Questions: {}", policy.support_url));
        }
        body = body.child(
            h_flex()
                .gap_2()
                .items_start()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .bg(theme.muted)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Lock).xsmall().mt_0p5())
                .child(div().flex_1().min_w_0().child(text)),
        );
    }
    for (gx, group) in page.groups.iter().enumerate() {
        // A section whose rows a filter hides goes too, gap and all.
        if !group.items.is_empty() && group.items.iter().all(|i| i.hidden) {
            continue;
        }
        body = body.child(section(&page.title, gx, group, frame, window, cx));
    }
    body.into_any_element()
}

fn section(page: &str, gx: usize, group: &SettingGroup, frame: &Frame, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let skey = section_key(group.title.as_ref(), gx);
    let sid = section_id(page, &skey);
    type Rows<'a> = Vec<(usize, &'a SettingItem)>;
    let (advanced, normal): (Rows, Rows) =
        group.items.iter().enumerate().filter(|(_, item)| !item.hidden).partition(|(_, item)| item.advanced);
    if advanced.is_empty() && normal.is_empty() {
        return div().into_any_element();
    }
    let open = frame.expanded.contains(&sid);
    if group.bare {
        // Rows that are cards themselves sit on the page, one under another.
        let mut rows = v_flex().w_full().gap_3();
        for (ix, item) in normal.iter().chain(advanced.iter()) {
            let id = row_id(page, &skey, &item_key(item.title.as_ref(), *ix));
            let options = RenderOptions::new(Axis::Vertical, item.disabled);
            if let ItemBody::Element(render) = &item.body {
                rows = rows.child(div().id(id.clone()).w_full().child(render(&options, window, cx)).map(|el| report_bounds(el, &id, frame)));
            }
        }
        return heading(group, &sid, &theme).child(rows).map(|el| report_bounds(el, &sid, frame)).into_any_element();
    }
    let mut card = v_flex().w_full().rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.group_box);
    for (n, (ix, item)) in normal.iter().enumerate() {
        card = card.child(row(page, &skey, *ix, item, n == 0, group.dense, frame, window, cx));
    }
    if !advanced.is_empty() {
        let (toggle, id) = (frame.toggle.clone(), sid.clone());
        let any_dirty = advanced.iter().any(|(_, item)| item.is_dirty(cx));
        card = card.child(
            h_flex()
                .w_full()
                .px_2()
                .py_1p5()
                .when(!normal.is_empty(), |el| el.border_t_1().border_color(theme.border))
                .child(
                    Button::new("advanced")
                        .ghost()
                        .small()
                        .icon(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }))
                        .label("Advanced")
                        .on_click(move |_, _, cx| toggle(id.clone(), cx)),
                )
                // Changed settings stay visible while folded away.
                .when(any_dirty && !open, |el| {
                    el.child(div().text_xs().text_color(theme.muted_foreground).child("Some differ from their defaults"))
                }),
        );
        if open {
            for (ix, item) in &advanced {
                card = card.child(row(page, &skey, *ix, item, false, group.dense, frame, window, cx));
            }
        }
    }
    heading(group, &sid, &theme).child(card).map(|el| report_bounds(el, &sid, frame)).into_any_element()
}

/// A section's frame: its title and description, the rows to follow.
/// The title and its description are one unit (4px apart); the card
/// follows 12px below them.
fn heading(group: &SettingGroup, sid: &SharedString, theme: &gpui_kit::component::Theme) -> Stateful<Div> {
    let has_heading = group.title.is_some() || group.description.is_some();
    v_flex().id(sid.clone()).relative().w_full().gap_3().when(has_heading, |el| {
        el.child(
            v_flex()
                .w_full()
                .gap_1()
                .when_some(group.title.clone(), |el, title| {
                    el.child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).child(title))
                })
                .when_some(group.description.clone(), |el, d| {
                    el.child(div().max_w(rems(TEXT_REMS)).text_xs().text_color(theme.muted_foreground).child(d))
                }),
        )
    })
}

/// The row's title and description.
fn text(item: &SettingItem, theme: &gpui_kit::component::Theme) -> Div {
    v_flex()
        .gap_0p5()
        .when_some(item.title.clone(), |el, title| {
            el.child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(title))
        })
        .when_some(item.description.clone(), |el, d| {
            el.child(div().max_w(rems(TEXT_REMS)).text_xs().text_color(theme.muted_foreground).child(d))
        })
}

fn reset_button(item: &SettingItem) -> Button {
    let reset = resetter(item);
    Button::new("reset")
        .ghost()
        .xsmall()
        .icon(Icon::new(Lucide::Undo2))
        .tooltip("Reset to default")
        .on_click(move |_, window, cx| reset(window, cx))
}

#[allow(clippy::too_many_arguments)]
fn row(
    page: &str,
    skey: &str,
    ix: usize,
    item: &SettingItem,
    first: bool,
    dense: bool,
    frame: &Frame,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let id = row_id(page, skey, &item_key(item.title.as_ref(), ix));
    let horizontal = item.layout == Axis::Horizontal && !frame.stacked;
    // A row a managed policy locks: read-only, with a lock saying by whom.
    let locked_by = item
        .managed
        .and_then(|path| super::policy(cx).filter(|p| p.is_locked(path)))
        .map(|p| p.organization.clone());
    let options =
        RenderOptions::new(if horizontal { Axis::Horizontal } else { Axis::Vertical }, item.disabled || locked_by.is_some());
    let reset = (item.is_dirty(cx) && locked_by.is_none()).then(|| reset_button(item));
    let lock = locked_by.map(|org| {
        div()
            .id("managed-lock")
            .child(Icon::new(Lucide::Lock).xsmall().text_color(theme.muted_foreground))
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(format!("Set by {org}’s policy")).build(window, cx))
    });
    let reset = reset.map(|r| r.into_any_element()).or(lock.map(|l| l.into_any_element()));
    let body = match &item.body {
        ItemBody::Field(field) => {
            let place = FieldPlace { key: id.clone(), title: item.title.clone().unwrap_or_default(), options };
            let control = field.render(&place, window, cx);
            if horizontal {
                // The text keeps room to read; a control too wide to sit
                // beside it (fonts, a row of keys) wraps under it instead,
                // still at the trailing edge.
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_x_8()
                    .gap_y_2()
                    .child(text(item, &theme).flex_1().min_w(rems(TEXT_MIN_REMS)))
                    .child(
                        h_flex()
                            .ml_auto()
                            .gap_2()
                            .justify_end()
                            .map(|el| {
                                if field.fills() { el.flex_1().min_w(rems(12.)).max_w(rems(24.)) } else { el.flex_none() }
                            })
                            .children(reset)
                            .child(control),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(h_flex().w_full().gap_2().items_start().child(text(item, &theme).flex_1().min_w_0()).children(reset))
                    .child(div().w_full().child(control))
                    .into_any_element()
            }
        }
        ItemBody::Element(render) => render(&options, window, cx),
    };
    let footer = item.footer.as_ref().map(|footer| footer(&options, window, cx));
    let pulse = frame.pulse.as_ref().filter(|(target, _)| *target == id).map(|(_, n)| *n);
    div()
        .id(id.clone())
        .relative()
        .w_full()
        .px_4()
        .map(|el| if dense { el.py_2() } else { el.py_3() })
        .when(!first, |el| el.border_t_1().border_color(theme.border))
        .when(item.disabled, |el| el.opacity(0.5))
        .child(body)
        .when_some(footer, |el, footer| el.child(div().w_full().pt_3().child(footer)))
        .when_some(pulse, |el, n| el.child(pulse_ring(n, cx)))
        .map(|el| report_bounds(el, &id, frame))
        .into_any_element()
}

/// The element being scrolled to reports where it was laid out.
fn report_bounds<E: ParentElement>(el: E, id: &SharedString, frame: &Frame) -> E {
    match &frame.target {
        Some((target, cell)) if target == id => {
            let cell = cell.clone();
            el.child(canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
        }
        _ => el,
    }
}

/// How strong the ring is `t` of the way through a pulse: up and down
/// twice, ending clear.
pub(super) fn pulse_strength(t: f32) -> f32 {
    (std::f32::consts::PI * (t * 2.).fract()).sin().max(0.)
}

/// A 2px ring that pulses twice over the row just jumped to. With motion
/// reduced there is none: the row is simply scrolled into view.
fn pulse_ring(n: usize, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let ring = theme.ring;
    let el = div().absolute().inset_0().rounded(theme.radius).border_2().border_color(ring.opacity(0.));
    crate::ui::animate(el, ("settings-pulse", n), Animation::new(PULSE), 0., move |el, t| el.border_color(ring.opacity(pulse_strength(t))), cx)
}

#[cfg(test)]
mod tests {
    use super::pulse_strength;

    #[test]
    fn the_pulse_rings_twice_and_ends_clear() {
        assert!(pulse_strength(0.) < 0.01);
        assert!(pulse_strength(0.25) > 0.99);
        assert!(pulse_strength(0.5) < 0.01);
        assert!(pulse_strength(0.75) > 0.99);
        assert!(pulse_strength(1.) < 0.01);
    }
}
