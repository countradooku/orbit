//! The controls rows hold: switches, menus, number and text fields, sliders
//! with a value badge, and the font family picker with its live sample.
//!
//! Controls that keep state between frames (text, numbers, sliders, the
//! font picker) key it by the row's place by name ([`FieldPlace::key`]),
//! so a row keeps its state while rows around it come and go.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::kit::{FieldPlace, NumberFieldOptions, Setter, SliderOptions};

/// A switch, for a setting that takes effect at once.
pub(super) fn switch(checked: bool, set: Setter<bool>, place: &FieldPlace) -> AnyElement {
    Switch::new("switch")
        .accessibility_label(place.title.clone())
        .checked(checked)
        .disabled(place.options.is_disabled())
        .with_size(place.options.size())
        .on_click(move |checked: &bool, _, cx| set(*checked, cx))
        .into_any_element()
}

/// A button showing the current choice, with a menu of the others.
pub(super) fn dropdown(
    options: &[(SharedString, SharedString)],
    scrollable: bool,
    value: SharedString,
    set: Setter<SharedString>,
    place: &FieldPlace,
) -> AnyElement {
    let label = options.iter().find(|(v, _)| *v == value).map(|(_, label)| label.clone()).unwrap_or_else(|| value.clone());
    let options = options.to_vec();
    Button::new("menu")
        .accessibility_label(format!("{}: {label}", place.title))
        .label(label)
        .dropdown_caret(true)
        .outline()
        .disabled(place.options.is_disabled())
        .with_size(place.options.size())
        .when(place.options.layout() == Axis::Vertical, |b| b.w_full())
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let menu = options.iter().fold(menu, |menu, (option, label)| {
                let (option, set) = (option.clone(), set.clone());
                menu.item(PopupMenuItem::new(label.clone()).checked(option == value).on_click(move |_, _, cx| set(option.clone(), cx)))
            });
            menu.scrollable(scrollable)
        })
        .into_any_element()
}

struct NumberState {
    input: Entity<InputState>,
    shown: f64,
    _change: Subscription,
}

/// A number field with − and + and the arrow keys stepping it.
pub(super) fn number(
    options: &NumberFieldOptions,
    value: f64,
    set: Setter<f64>,
    place: &FieldPlace,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let opts = options.clone();
    let state = window.use_keyed_state(SharedString::from(format!("number:{}", place.key)), cx, |window, cx| {
        let input = cx.new(|cx| {
            InputState::new(window, cx).default_value(value.to_string()).step(opts.step).min(opts.min).max(opts.max)
        });
        // Text that does not parse yet ("", "-") waits for the next key;
        // out-of-range text is clamped by the field on blur, and the
        // setting only ever gets a value inside the range.
        let _change = cx.subscribe(&input, move |state: &mut NumberState, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let text = input.read(cx).value();
            if let Ok(parsed) = text.parse::<f64>()
                && parsed != state.shown
            {
                let clamped = parsed.clamp(opts.min, opts.max);
                state.shown = clamped;
                set(clamped, cx);
            }
        });
        NumberState { input, shown: value, _change }
    });
    let input = state.read(cx).input.clone();
    if state.read(cx).shown != value {
        state.update(cx, |state, _| state.shown = value);
        input.update(cx, |input, cx| input.set_value(SharedString::from(value.to_string()), window, cx));
    }
    NumberInput::new(&input)
        .accessibility_label(place.title.clone())
        .disabled(place.options.is_disabled())
        .with_size(place.options.size())
        .map(|el| if place.options.layout() == Axis::Horizontal { el.w(rems(8.)) } else { el.w_full() })
        .into_any_element()
}

struct SliderField {
    slider: Entity<SliderState>,
    /// The value last set or shown, to tell the setting's own changes
    /// from outside ones.
    shown: f64,
    _change: Subscription,
}

/// A slider with a badge reading its value. The setting follows the thumb
/// as it moves, or changes when it is let go
/// ([`SliderOptions::on_release`]); the badge follows it either way.
pub(super) fn slider(
    options: &SliderOptions,
    value: f64,
    set: Setter<f64>,
    place: &FieldPlace,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let (min, max, step, on_release) = (options.min, options.max, options.step, options.on_release);
    let state = window.use_keyed_state(SharedString::from(format!("slider:{}", place.key)), cx, |_, cx| {
        let slider =
            cx.new(|_| SliderState::new().min(min as f32).max(max as f32).step(step as f32).default_value(value as f32));
        let _change = cx.subscribe(&slider, move |field: &mut SliderField, _, event: &SliderEvent, cx| {
            let v = match event {
                SliderEvent::Change(v) if !on_release => v,
                SliderEvent::Release(v) => v,
                _ => return,
            };
            let v = snap(f64::from(v.start()), min, max, step);
            if v != field.shown {
                field.shown = v;
                set(v, cx);
            }
        });
        SliderField { slider, shown: value, _change }
    });
    let slider = state.read(cx).slider.clone();
    if state.read(cx).shown != value {
        state.update(cx, |state, _| state.shown = value);
        slider.update(cx, |slider, cx| slider.set_value(value as f32, window, cx));
    }
    let shown = snap(f64::from(slider.read(cx).value().start()), min, max, step);
    let badge = (options.badge)(shown);
    h_flex()
        .gap_3()
        .flex_none()
        .child(
            div().w(rems(9.)).child(
                Slider::new(&slider).accessibility_label(place.title.clone()).disabled(place.options.is_disabled()),
            ),
        )
        .child(value_badge(badge, &theme))
        .into_any_element()
}

/// The value next to a slider: small, on a muted chip, wide enough for
/// "100 %" so the slider does not move as the value changes.
pub(super) fn value_badge(text: SharedString, theme: &gpui_kit::component::Theme) -> Div {
    div()
        .flex_none()
        .min_w(rems(4.))
        .px_1p5()
        .py_0p5()
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_xs()
        .text_center()
        .text_color(theme.foreground)
        .child(text)
}

/// `value` on the slider's grid, inside its range.
pub(super) fn snap(value: f64, min: f64, max: f64, step: f64) -> f64 {
    let stepped = if step > 0. { min + ((value - min) / step).round() * step } else { value };
    stepped.clamp(min, max)
}

struct TextState {
    input: Entity<InputState>,
    _change: Subscription,
}

/// A one-line text field writing on every change. While it is not focused
/// it follows changes made elsewhere.
pub(super) struct TextInput {
    key: SharedString,
    title: SharedString,
    placeholder: SharedString,
    masked: bool,
    disabled: bool,
    value: Rc<dyn Fn(&App) -> String>,
    set: Setter<String>,
}

pub(super) fn text_input(
    place: &FieldPlace,
    placeholder: SharedString,
    masked: bool,
    value: impl Fn(&App) -> String + 'static,
    set: impl Fn(String, &mut App) + 'static,
) -> TextInput {
    TextInput {
        key: place.key.clone(),
        title: place.title.clone(),
        placeholder,
        masked,
        disabled: place.options.is_disabled(),
        value: Rc::new(value),
        set: Rc::new(set),
    }
}

impl TextInput {
    pub(super) fn render(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let current: SharedString = (self.value)(cx).into();
        let (set, masked, placeholder) = (self.set.clone(), self.masked, self.placeholder.clone());
        let state = window.use_keyed_state(SharedString::from(format!("text:{}", self.key)), cx, {
            let current = current.clone();
            move |window, cx| {
                let input =
                    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(current).masked(masked));
                if !masked {
                    crate::voice::register_field(crate::voice::Field::input(&input), cx);
                }
                let _change = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        set(text, cx);
                    }
                });
                TextState { input, _change }
            }
        });
        let input = state.read(cx).input.clone();
        let presentation = input.read(cx).presentation();
        if !presentation.focus_handle().is_focused(window) && input.read(cx).value() != current {
            input.update(cx, |input, cx| input.set_value(current.clone(), window, cx));
        }
        if presentation.placeholder() != &self.placeholder {
            let placeholder = self.placeholder.clone();
            input.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
        }
        Input::new(&input)
            .aria_label(self.title)
            .small()
            .disabled(self.disabled)
            .when(self.masked, |input| input.mask_toggle())
            .w_full()
            .into_any_element()
    }
}

// ── Fonts ────────────────────────────────────────────────────────────────

/// The first entry of a font list: the theme's own family.
pub(super) const THEME_FONT: &str = "Theme default";

type FontSelect = SelectState<SearchableVec<SharedString>>;

struct FontPickerState {
    select: Entity<FontSelect>,
    shown: SharedString,
    _confirm: Subscription,
}

/// A searchable list of the installed font families, with the theme's
/// own first. `value` is the chosen family, empty for the theme's.
pub(super) fn font_picker(
    key: &str,
    title: &str,
    value: SharedString,
    set: Setter<String>,
    disabled: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let selected = if value.is_empty() { SharedString::from(THEME_FONT) } else { value.clone() };
    let state = window.use_keyed_state(SharedString::from(format!("font:{key}")), cx, |window, cx| {
        let mut names = vec![SharedString::from(THEME_FONT)];
        names.extend(crate::theme::installed_families(cx));
        if !names.contains(&selected) {
            // A family chosen on another computer: keep it listed.
            names.insert(1, selected.clone());
        }
        let ix = names.iter().position(|n| *n == selected);
        let select = cx.new(|cx| {
            FontSelect::new(SearchableVec::new(names), ix.map(|row| gpui_kit::component::IndexPath::default().row(row)), window, cx).searchable(true)
        });
        let _confirm = cx.subscribe(&select, move |state: &mut FontPickerState, _, event: &SelectEvent<SearchableVec<SharedString>>, cx| {
            let SelectEvent::Confirm(Some(picked)) = event else { return };
            state.shown = picked.clone();
            set(if picked.as_ref() == THEME_FONT { String::new() } else { picked.to_string() }, cx);
        });
        FontPickerState { select, shown: selected.clone(), _confirm }
    });
    if state.read(cx).shown != selected {
        let select = state.read(cx).select.clone();
        state.update(cx, |state, _| state.shown = selected.clone());
        select.update(cx, |select, cx| select.set_selected_value(&selected, window, cx));
    }
    let select = state.read(cx).select.clone();
    Select::new(&select)
        .small()
        .w(rems(13.))
        .flex_shrink_0()
        .menu_width(rems(18.))
        .search_placeholder("Find a font")
        .accessibility_label(title.to_owned())
        .disabled(disabled)
        .into_any_element()
}

/// A few lines of code and a small diff in the code font, at its size, so
/// a change of family or size shows at once.
pub(super) fn code_sample(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let colorblind = super::get(cx).review.colorblind;
    let (added, removed) = if colorblind { (theme.info, theme.warning) } else { (theme.success, theme.danger) };
    let line = |sign: &'static str, text: &'static str, bg: Option<Hsla>| {
        h_flex()
            .px_3()
            .when_some(bg, |el, bg| el.bg(bg))
            .child(div().w(rems(1.)).flex_none().text_color(theme.muted_foreground).child(sign))
            .child(div().min_w_0().truncate().child(text))
    };
    v_flex()
        .w_full()
        .py_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .font_family(theme.mono_font_family.clone())
        .text_size(theme.mono_font_size)
        .text_color(theme.foreground)
        .child(line(" ", "fn greet(name: &str) -> String {", None))
        .child(line("-", "    format!(\"Hello {}\", name)", Some(removed.opacity(0.13))))
        .child(line("+", "    format!(\"Hello, {name}! 0O 1lI {{}} => !=\")", Some(added.opacity(0.16))))
        .child(line(" ", "}", None))
        .into_any_element()
}

/// A prompt and output in the terminal's font and size.
pub(super) fn terminal_sample(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let font = cx.try_global::<orbit_terminal::TerminalFont>();
    let family = font.and_then(|f| f.family.clone()).unwrap_or_else(|| theme.mono_font_family.clone());
    let size = font.and_then(|f| f.size).unwrap_or(theme.mono_font_size);
    v_flex()
        .w_full()
        .px_3()
        .py_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .font_family(family)
        .text_size(size)
        .text_color(theme.foreground)
        .child(h_flex().gap_2().child(div().text_color(theme.success).child("~/orbit")).child("$ cargo test --quiet"))
        .child(div().text_color(theme.muted_foreground).child("test result: ok. 412 passed; 0 failed"))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::snap;

    #[test]
    fn slider_values_land_on_the_grid_inside_the_range() {
        assert_eq!(snap(12.4, 10., 20., 1.), 12.);
        assert_eq!(snap(12.6, 10., 20., 1.), 13.);
        assert_eq!(snap(99., 75., 150., 5.), 100.);
        assert_eq!(snap(9., 10., 20., 1.), 10.);
        assert_eq!(snap(21., 10., 20., 1.), 20.);
        assert_eq!(snap(1.6, 0., 3., 1.), 2.);
    }
}
