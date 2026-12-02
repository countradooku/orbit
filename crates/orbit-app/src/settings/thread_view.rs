//! Settings › Chat rows for the thread view, over this computer's
//! preferences: where linked threads open, what the screen reader hears,
//! and the thread details card's items and order (each row a switch; drag
//! a row by its handle, or use its menu, to move it).

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::kit::{SettingField, SettingItem};
use crate::assets::Lucide;
use crate::thread::view_prefs::{Announcements, DetailItem, SideThreadTarget};

fn choice<T: Copy + PartialEq + Default + 'static>(
    all: &'static [T],
    label: fn(T) -> &'static str,
    get: fn(&crate::prefs::ShellPrefs) -> T,
    set: fn(&mut crate::prefs::ShellPrefs, T),
) -> SettingField<SharedString> {
    let index = move |v: T| all.iter().position(|t| *t == v).unwrap_or(0);
    let items = all.iter().enumerate().map(|(ix, v)| (SharedString::from(ix.to_string()), label(*v).into())).collect();
    SettingField::dropdown(
        items,
        move |cx| SharedString::from(index(get(crate::prefs::get(cx))).to_string()),
        move |picked: SharedString, cx| {
            if let Some(&v) = picked.parse::<usize>().ok().and_then(|ix| all.get(ix)) {
                crate::prefs::update(cx, |p| set(p, v));
            }
        },
    )
    .default_value(SharedString::from(index(T::default()).to_string()))
}

/// The rows, for the Chat page.
pub(super) fn items() -> Vec<SettingItem> {
    vec![
        SettingItem::new(
            "Open subagents and linked threads",
            choice(&SideThreadTarget::ALL, SideThreadTarget::label, |p| p.side_thread_target, |p, v| p.side_thread_target = v),
        )
        .description("A subagent's transcript, a side chat, a fork or a thread the agent started: as a tab of the right panel beside the thread, or in its place.")
        .keywords(["side panel", "main view", "subagent", "linked thread", "fork", "open"]),
        SettingItem::new(
            "Screen reader announcements",
            choice(&Announcements::ALL, Announcements::label, |p| p.announcements, |p, v| p.announcements = v),
        )
        .description("What a screen reader says about the thread you are in: its status (working, needs you, finished), each reply as it finishes, or also each step of the agent's work.")
        .keywords(["accessibility", "voiceover", "narrator", "orca", "screen reader", "announce", "live region"]),
        SettingItem::new("Thread details", SettingField::render(|_, _, cx| details_list(cx)))
            .description("What the details card in the right panel shows (Mod+Alt+D), in this order. Drag a row by its handle, or right-click it, to move it.")
            .keywords(["details", "card", "lineage", "side chats", "usage", "context", "machine load", "order"]),
    ]
}

/// A row of the details list being dragged.
#[derive(Clone)]
struct DraggedItem(DetailItem);

struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div().px_3().py_1().rounded(theme.radius).border_1().border_color(theme.border).bg(theme.background).text_sm().child(self.0.clone())
    }
}

fn details_list(cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    let items = crate::prefs::get(cx).thread_details.normalized();
    let count = items.len();
    v_flex()
        .w(rems(26.))
        .gap_0p5()
        .children(items.into_iter().enumerate().map(|(ix, (item, shown))| {
            let label: SharedString = item.label().into();
            h_flex()
                .id(SharedString::from(format!("details-item-{item:?}")))
                .gap_2()
                .px_1()
                .py_0p5()
                .rounded(theme.radius)
                .hover(|s| s.bg(theme.muted))
                .on_drag(DraggedItem(item), move |drag: &DraggedItem, _, _, cx| cx.new(|_| DragPreview(drag.0.label().into())))
                .drag_over::<DraggedItem>(|style, _, _, cx| style.bg(cx.theme().muted))
                .on_drop(move |drag: &DraggedItem, _, cx| {
                    crate::prefs::update(cx, |p| p.thread_details.move_to(drag.0, ix));
                })
                .context_menu(move |menu, _, _| {
                    menu.item(PopupMenuItem::new("Move up").icon(Lucide::ArrowUp).on_click(move |_, _, cx| {
                        crate::prefs::update(cx, |p| p.thread_details.step(item, -1))
                    }))
                    .item(PopupMenuItem::new("Move down").icon(Lucide::ArrowDown).on_click(move |_, _, cx| {
                        crate::prefs::update(cx, |p| p.thread_details.step(item, 1))
                    }))
                    .item(PopupMenuItem::new("Move to the top").on_click(move |_, _, cx| crate::prefs::update(cx, |p| p.thread_details.move_to(item, 0))))
                })
                .child(div().cursor_grab().child(Icon::new(Lucide::GripVertical).xsmall().text_color(theme.muted_foreground)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().child(label))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(item.description())),
                )
                .child(
                    Button::new(SharedString::from(format!("details-up-{item:?}")))
                        .ghost()
                        .xsmall()
                        .icon(Lucide::ArrowUp)
                        .tooltip("Move up")
                        .when(ix == 0, |b| b.invisible())
                        .on_click(move |_, _, cx| crate::prefs::update(cx, |p| p.thread_details.step(item, -1))),
                )
                .child(
                    Button::new(SharedString::from(format!("details-down-{item:?}")))
                        .ghost()
                        .xsmall()
                        .icon(Lucide::ArrowDown)
                        .tooltip("Move down")
                        .when(ix + 1 == count, |b| b.invisible())
                        .on_click(move |_, _, cx| crate::prefs::update(cx, |p| p.thread_details.step(item, 1))),
                )
                .child(
                    Switch::new(SharedString::from(format!("details-switch-{item:?}")))
                        .checked(shown)
                        .small()
                        .on_click(move |on: &bool, _, cx| crate::prefs::update(cx, |p| p.thread_details.set_shown(item, *on))),
                )
        }))
        .into_any_element()
}
