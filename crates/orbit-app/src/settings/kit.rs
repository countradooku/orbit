//! What a settings page is made of: pages, sections, rows and the field in
//! each row. Pages are rebuilt from the current values on every render, so
//! none of these hold a copy of a setting: a field reads and writes through
//! closures.
//!
//! The names follow GPUI Kit's `setting` module, whose builders the pages
//! were first written against; Orbit draws them itself (`super::anatomy`)
//! so a row can carry a reset of its own, a section an Advanced area, and a
//! page a place in search.

use std::rc::Rc;

use gpui_kit::component::Size;
use gpui_kit::*;

/// Writes a value to the settings it comes from.
pub type Setter<T> = Rc<dyn Fn(T, &mut App)>;

/// Something done on a click (a reset).
pub type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// Whether a row's value differs from its default, and how to put it back.
pub type ResetHandler = (Rc<dyn Fn(&App) -> bool>, Run);

/// What a field's renderer knows about where it is drawn.
#[derive(Clone, Copy, Debug)]
pub struct RenderOptions {
    size: Size,
    layout: Axis,
    disabled: bool,
}

impl RenderOptions {
    pub(super) fn new(layout: Axis, disabled: bool) -> Self {
        Self { size: Size::Small, layout, disabled }
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// Horizontal: the control sits at the row's end. Vertical: below the
    /// row's text, the row's full width.
    pub fn layout(&self) -> Axis {
        self.layout
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }
}

/// A number field's range and step.
#[derive(Clone, Debug)]
pub struct NumberFieldOptions {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

/// A slider's range and step, and how its badge reads a value.
#[derive(Clone)]
pub struct SliderOptions {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub(super) badge: Rc<dyn Fn(f64) -> SharedString>,
    pub(super) on_release: bool,
}

impl SliderOptions {
    pub fn new(min: f64, max: f64, step: f64) -> Self {
        Self { min, max, step, badge: Rc::new(|v| format!("{v}").into()), on_release: false }
    }

    /// The setting changes when the thumb is let go, not while it moves
    /// (interface size: the slider itself would resize under the pointer).
    pub fn on_release(mut self) -> Self {
        self.on_release = true;
        self
    }

    /// The value badge's text for a value.
    pub fn badge(mut self, badge: impl Fn(f64) -> SharedString + 'static) -> Self {
        self.badge = Rc::new(badge);
        self
    }
}

pub(super) type RenderFn = Rc<dyn Fn(&RenderOptions, &mut Window, &mut App) -> AnyElement>;

pub(super) enum FieldKind {
    Switch,
    Number(NumberFieldOptions),
    Slider(SliderOptions),
    Input { placeholder: SharedString, masked: bool },
    Dropdown { options: Vec<(SharedString, SharedString)>, scrollable: bool },
    Element(RenderFn),
}

/// The control in a row, over a value of type `T` read and written through
/// closures.
pub struct SettingField<T> {
    pub(super) kind: FieldKind,
    pub(super) value: Rc<dyn Fn(&App) -> T>,
    pub(super) set: Setter<T>,
    pub(super) default: Option<T>,
    pub(super) reset: Option<ResetHandler>,
    pub(super) fill: bool,
}

impl<T> SettingField<T> {
    fn new(kind: FieldKind, value: impl Fn(&App) -> T + 'static, set: impl Fn(T, &mut App) + 'static) -> Self {
        Self { kind, value: Rc::new(value), set: Rc::new(set), default: None, reset: None, fill: false }
    }

    /// The value the row's reset puts back. A row shows its reset only
    /// while its value differs from this.
    pub fn default_value(mut self, default: impl Into<T>) -> Self {
        self.default = Some(default.into());
        self
    }

    /// A reset of the field's own, for a value the default does not
    /// describe (a drawn field, several values at once).
    pub fn on_reset(
        mut self,
        is_dirty: impl Fn(&App) -> bool + 'static,
        reset: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.reset = Some((Rc::new(is_dirty), Rc::new(reset)));
        self
    }

    /// The control takes the room the row's text leaves (text fields),
    /// instead of its own width.
    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }
}

impl SettingField<bool> {
    pub fn switch(value: impl Fn(&App) -> bool + 'static, set: impl Fn(bool, &mut App) + 'static) -> Self {
        Self::new(FieldKind::Switch, value, set)
    }
}

impl SettingField<f64> {
    pub fn number_input(
        options: NumberFieldOptions,
        value: impl Fn(&App) -> f64 + 'static,
        set: impl Fn(f64, &mut App) + 'static,
    ) -> Self {
        Self::new(FieldKind::Number(options), value, set)
    }

    /// A slider with a badge showing the value.
    pub fn slider(options: SliderOptions, value: impl Fn(&App) -> f64 + 'static, set: impl Fn(f64, &mut App) + 'static) -> Self {
        Self::new(FieldKind::Slider(options), value, set)
    }
}

impl SettingField<SharedString> {
    /// A one-line text field.
    pub fn input(value: impl Fn(&App) -> SharedString + 'static, set: impl Fn(SharedString, &mut App) + 'static) -> Self {
        Self::text("", false, value, set)
    }

    /// A one-line text field with a placeholder; `masked` hides what is
    /// typed (tokens), with a button to show it.
    pub fn text(
        placeholder: impl Into<SharedString>,
        masked: bool,
        value: impl Fn(&App) -> SharedString + 'static,
        set: impl Fn(SharedString, &mut App) + 'static,
    ) -> Self {
        Self::new(FieldKind::Input { placeholder: placeholder.into(), masked }, value, set).fill()
    }

    /// A menu of `(value, label)` options.
    pub fn dropdown(
        options: Vec<(SharedString, SharedString)>,
        value: impl Fn(&App) -> SharedString + 'static,
        set: impl Fn(SharedString, &mut App) + 'static,
    ) -> Self {
        Self::new(FieldKind::Dropdown { options, scrollable: false }, value, set)
    }

    /// A menu of many options, which scrolls.
    pub fn scrollable_dropdown(
        options: Vec<(SharedString, SharedString)>,
        value: impl Fn(&App) -> SharedString + 'static,
        set: impl Fn(SharedString, &mut App) + 'static,
    ) -> Self {
        Self::new(FieldKind::Dropdown { options, scrollable: true }, value, set)
    }

    /// A control drawn by the page itself.
    pub fn render<E: IntoElement + 'static>(render: impl Fn(&RenderOptions, &mut Window, &mut App) -> E + 'static) -> Self {
        let render: RenderFn = Rc::new(move |options, window, cx| render(options, window, cx).into_any_element());
        Self::new(FieldKind::Element(render), |_| SharedString::default(), |_, _| {})
    }
}

/// Where a field is drawn: a key for state kept between frames (stable
/// across renders: the row's place by name), the row's title for
/// assistive technology, and the options.
pub struct FieldPlace {
    pub key: SharedString,
    pub title: SharedString,
    pub options: RenderOptions,
}

/// A field of any value type, as a row holds it.
pub trait AnyField {
    fn render(&self, place: &FieldPlace, window: &mut Window, cx: &mut App) -> AnyElement;
    /// The value differs from the default (and can be reset).
    fn is_dirty(&self, cx: &App) -> bool;
    fn reset(&self, window: &mut Window, cx: &mut App);
    /// Takes the room the text leaves.
    fn fills(&self) -> bool;
}

fn dirty<T: PartialEq>(field: &SettingField<T>, cx: &App) -> bool {
    if let Some((is_dirty, _)) = &field.reset {
        return is_dirty(cx);
    }
    if matches!(field.kind, FieldKind::Element(_)) {
        return false;
    }
    field.default.as_ref().is_some_and(|default| (field.value)(cx) != *default)
}

fn reset<T: Clone>(field: &SettingField<T>, window: &mut Window, cx: &mut App) {
    if let Some((_, reset)) = &field.reset {
        reset(window, cx);
    } else if let Some(default) = &field.default {
        (field.set)(default.clone(), cx);
    }
}

impl AnyField for SettingField<bool> {
    fn render(&self, place: &FieldPlace, _: &mut Window, cx: &mut App) -> AnyElement {
        let checked = (self.value)(cx);
        super::controls::switch(checked, self.set.clone(), place)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        dirty(self, cx)
    }

    fn reset(&self, window: &mut Window, cx: &mut App) {
        reset(self, window, cx)
    }

    fn fills(&self) -> bool {
        self.fill
    }
}

impl AnyField for SettingField<f64> {
    fn render(&self, place: &FieldPlace, window: &mut Window, cx: &mut App) -> AnyElement {
        let value = (self.value)(cx);
        match &self.kind {
            FieldKind::Slider(options) => super::controls::slider(options, value, self.set.clone(), place, window, cx),
            FieldKind::Number(options) => super::controls::number(options, value, self.set.clone(), place, window, cx),
            _ => super::controls::number(
                &NumberFieldOptions { min: f64::MIN, max: f64::MAX, step: 1. },
                value,
                self.set.clone(),
                place,
                window,
                cx,
            ),
        }
    }

    fn is_dirty(&self, cx: &App) -> bool {
        dirty(self, cx)
    }

    fn reset(&self, window: &mut Window, cx: &mut App) {
        reset(self, window, cx)
    }

    fn fills(&self) -> bool {
        self.fill
    }
}

impl AnyField for SettingField<SharedString> {
    fn render(&self, place: &FieldPlace, window: &mut Window, cx: &mut App) -> AnyElement {
        match &self.kind {
            FieldKind::Element(render) => render(&place.options, window, cx),
            FieldKind::Dropdown { options, scrollable } => {
                let value = (self.value)(cx);
                super::controls::dropdown(options, *scrollable, value, self.set.clone(), place)
            }
            FieldKind::Input { placeholder, masked } => {
                let value = self.value.clone();
                super::controls::text_input(place, placeholder.clone(), *masked, move |cx| value(cx).to_string(), {
                    let set = self.set.clone();
                    move |text, cx| set(text.into(), cx)
                })
                .render(window, cx)
            }
            _ => div().into_any_element(),
        }
    }

    fn is_dirty(&self, cx: &App) -> bool {
        dirty(self, cx)
    }

    fn reset(&self, window: &mut Window, cx: &mut App) {
        reset(self, window, cx)
    }

    fn fills(&self) -> bool {
        self.fill
    }
}

pub(super) enum ItemBody {
    Field(Rc<dyn AnyField>),
    /// A row the page draws whole (a list, a preview).
    Element(RenderFn),
}

/// One row of a section.
pub struct SettingItem {
    /// Drawn under the row's text and control, the row's full width (a
    /// live sample of what the row sets).
    pub(super) footer: Option<RenderFn>,
    pub(super) title: Option<SharedString>,
    pub(super) description: Option<SharedString>,
    pub(super) keywords: Vec<SharedString>,
    pub(super) layout: Axis,
    pub(super) disabled: bool,
    pub(super) advanced: bool,
    /// Left out of the page for now (a filter on the page), but still in
    /// search.
    pub(super) hidden: bool,
    pub(super) body: ItemBody,
    /// A drawn row's own reset, for the page's Reset all.
    pub(super) drawn_reset: Option<ResetHandler>,
    /// The settings path a managed policy can lock (`orbit_proto::policy`).
    pub(super) managed: Option<&'static str>,
    /// What tells the row apart in its section, when its title may not
    /// (rows made per project): its state and search target hang on it.
    pub(super) key: Option<SharedString>,
}

impl SettingItem {
    /// A titled row with a control.
    pub fn new(title: impl Into<SharedString>, field: impl AnyField + 'static) -> Self {
        Self {
            footer: None,
            title: Some(title.into()),
            description: None,
            keywords: Vec::new(),
            layout: Axis::Horizontal,
            disabled: false,
            advanced: false,
            hidden: false,
            body: ItemBody::Field(Rc::new(field)),
            drawn_reset: None,
            managed: None,
            key: None,
        }
    }

    /// A row drawn whole by the page, the section's full width.
    pub fn render<E: IntoElement + 'static>(render: impl Fn(&RenderOptions, &mut Window, &mut App) -> E + 'static) -> Self {
        Self {
            footer: None,
            title: None,
            description: None,
            keywords: Vec::new(),
            layout: Axis::Vertical,
            disabled: false,
            advanced: false,
            hidden: false,
            body: ItemBody::Element(Rc::new(move |options, window, cx| render(options, window, cx).into_any_element())),
            drawn_reset: None,
            managed: None,
            key: None,
        }
    }

    /// Names a row drawn whole ([`Self::render`]), which draws its own
    /// title: search lists it, and a jump lands on it.
    pub fn titled(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Keys the row by `key` instead of its title, for rows whose titles
    /// can repeat (two projects of one name).
    pub fn key(mut self, key: impl Into<SharedString>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// The row's key in its section: its own key, else its title, else
    /// its place.
    pub(super) fn row_key(&self, ix: usize) -> String {
        match &self.key {
            Some(key) => key.to_string(),
            None => super::search::item_key(self.title.as_ref(), ix),
        }
    }

    /// Words that find the row in search besides its title and page.
    pub fn keywords<S: Into<SharedString>>(mut self, keywords: impl IntoIterator<Item = S>) -> Self {
        self.keywords = keywords.into_iter().map(Into::into).collect();
        self
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Vertical puts the control under the text, the row's full width
    /// (lists, multi-line fields).
    pub fn layout(mut self, layout: Axis) -> Self {
        self.layout = layout;
        self
    }

    /// Something drawn under the row, its full width: a live sample.
    pub fn footer<E: IntoElement + 'static>(mut self, render: impl Fn(&mut Window, &mut App) -> E + 'static) -> Self {
        self.footer = Some(Rc::new(move |_, window, cx| render(window, cx).into_any_element()));
        self
    }

    /// Leaves the row off the page while `hidden` (a filter on the page);
    /// search still finds it.
    pub fn hidden(mut self, hidden: bool) -> Self {
        self.hidden = hidden;
        self
    }

    /// What the page's Reset all does for a drawn row: whether its values
    /// differ from their defaults, and how to put them back. A drawn row
    /// shows no reset of its own.
    pub fn on_reset(mut self, is_dirty: impl Fn(&App) -> bool + 'static, reset: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.drawn_reset = Some((Rc::new(is_dirty), Rc::new(reset)));
        self
    }

    /// The settings path behind the row, which a managed policy can lock:
    /// locked, the row shows a lock and can't be changed.
    pub fn managed(mut self, path: &'static str) -> Self {
        self.managed = Some(path);
        self
    }

    /// The row goes in its section's collapsible Advanced area.
    pub fn advanced(mut self) -> Self {
        self.advanced = true;
        self
    }

    pub(super) fn is_dirty(&self, cx: &App) -> bool {
        match &self.body {
            ItemBody::Field(field) => field.is_dirty(cx),
            ItemBody::Element(_) => self.drawn_reset.as_ref().is_some_and(|(is_dirty, _)| is_dirty(cx)),
        }
    }
}

/// A section: a heading over a card of rows.
#[derive(Default)]
pub struct SettingGroup {
    pub(super) title: Option<SharedString>,
    pub(super) description: Option<SharedString>,
    pub(super) items: Vec<SettingItem>,
    /// Rows drawn straight on the page, without the card (rows that are
    /// cards themselves: the theme tiles and cards).
    pub(super) bare: bool,
    /// Rows padded 8px down instead of 12px: long lists of one-line rows
    /// (shortcuts).
    pub(super) dense: bool,
}

impl SettingGroup {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn item(mut self, item: SettingItem) -> Self {
        self.items.push(item);
        self
    }

    pub fn items(mut self, items: impl IntoIterator<Item = SettingItem>) -> Self {
        self.items.extend(items);
        self
    }

    /// Draws the rows on the page itself, without the card around them and
    /// their padding: for rows that are cards of their own.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    /// Tighter rows, for a long list of one-line rows that is scanned
    /// rather than read.
    pub fn dense(mut self) -> Self {
        self.dense = true;
        self
    }
}

/// A page of Settings, found by its title. Its icon and its place in the
/// navigation are the navigation's (`super::nav`), so no two pages share one.
pub struct SettingPage {
    pub(super) title: SharedString,
    pub(super) description: Option<SharedString>,
    pub(super) resettable: bool,
    pub(super) groups: Vec<SettingGroup>,
}

impl SettingPage {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self { title: title.into(), description: None, resettable: true, groups: Vec::new() }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Whether the page offers Reset all (pages of lists and actions don't).
    pub fn resettable(mut self, resettable: bool) -> Self {
        self.resettable = resettable;
        self
    }

    pub fn group(mut self, group: SettingGroup) -> Self {
        self.groups.push(group);
        self
    }

    pub fn groups(mut self, groups: impl IntoIterator<Item = SettingGroup>) -> Self {
        self.groups.extend(groups);
        self
    }

    pub fn title(&self) -> &SharedString {
        &self.title
    }
}
