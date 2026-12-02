//! The app's own small components, drawn with the theme's tokens so they
//! follow light and dark mode.

use nsh_base::{input, theme};
use nsh_core::platform::Os;
use nsh_core::prelude::*;

/// How a button reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Primary,
    Secondary,
    Destructive,
}

/// A button with `label`, pressed with `on_press`. Disabled while
/// `enabled` is false.
pub fn button(
    label: impl IntoReactive<SharedString> + Clone,
    tone: Tone,
    enabled: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .role(AccessibilityRole::Button)
        .label(label.clone())
        .px_4()
        .py(px(11.0))
        .rounded(move || theme().radius)
        .items_center()
        .justify_center()
        .bg(move || match tone {
            Tone::Primary => theme().primary,
            Tone::Secondary => theme().secondary,
            Tone::Destructive => theme().destructive,
        })
        .opacity(move || if enabled() { 1.0_f32 } else { 0.45_f32 })
        .hover(|s| s.opacity(0.85))
        .active(|s| s.opacity(0.7))
        .on_press(move || {
            if enabled() {
                on_press();
            }
        })
        .child(
            text(label)
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || match tone {
                    Tone::Primary => theme().primary_foreground,
                    Tone::Secondary => theme().secondary_foreground,
                    Tone::Destructive => theme().primary_foreground,
                }),
        )
}

/// A small text button (a link-like action in a row or a header).
pub fn text_button(label: impl IntoReactive<SharedString> + Clone, on_press: impl Fn() + 'static) -> Text {
    text(label.clone())
        .role(AccessibilityRole::Button)
        .label(label)
        .px_2()
        .py_1()
        .text_size(px(15.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().primary)
        .rounded(move || theme().radius)
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.6))
        .on_press(on_press)
}

/// A labelled one-line field bound to `value`.
pub fn field(
    label: &'static str,
    placeholder: &'static str,
    value: Signal<String>,
    test_id: &'static str,
) -> impl IntoElement {
    view()
        .gap_1()
        .child(text(label).text_size(px(13.0)).text_color(move || theme().muted_foreground))
        .child(
            input()
                .test_id(test_id)
                .label(label)
                .value(move || value.get())
                .on_change(move |t: &str| value.set(t.to_owned()))
                .placeholder(placeholder)
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .px_3()
                .py(px(10.0))
                .rounded(move || theme().radius)
                .border_1()
                .border_color(move || theme().input)
                .text_size(px(16.0))
                .text_color(move || theme().foreground),
        )
}

/// A grouped surface.
pub fn card() -> View {
    view()
        .p_4()
        .gap_2()
        .rounded(move || theme().radius)
        .bg(move || theme().card)
        .border_1()
        .border_color(move || theme().border)
}

/// Secondary text.
pub fn caption(content: impl IntoReactive<SharedString>) -> Text {
    text(content).text_size(px(13.0)).text_color(move || theme().muted_foreground)
}

/// A section heading in a list.
pub fn section_title(content: impl Into<SharedString>) -> impl IntoElement {
    text(content.into())
        .role(AccessibilityRole::Header)
        .px_4()
        .pt_4()
        .pb_1()
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().muted_foreground)
}

/// The page header the desktops and tests show (iOS and Android show the
/// system's, from the page's title).
pub fn header(title: impl IntoReactive<SharedString>, back: Option<Box<dyn Fn()>>) -> impl IntoElement {
    let back = back.map(std::rc::Rc::from);
    view()
        .min_h(px(48.0))
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .border_b_1()
        .border_color(move || theme().border)
        .child(back.map(|back: std::rc::Rc<dyn Fn()>| text_button("Back", move || back())))
        .child(
            text(title)
                .role(AccessibilityRole::Header)
                .text_size(px(17.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().foreground),
        )
}

/// True on the phones and tablets, whose system draws page headers and the
/// tab bar.
pub fn is_mobile() -> bool {
    matches!(os(), Os::Ios | Os::Android)
}
