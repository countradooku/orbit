//! Settings › Appearance: the color scheme tiles and the theme cards.
//!
//! **Tiles.** System, Light and Dark, each a miniature of Orbit drawn from
//! the themes in use (System: light on the left half, dark on the right).
//! The picked one has a 2px accent ring and a tinted fill; keyboard focus
//! draws a separate neutral ring inside it.
//!
//! **Cards.** One per theme file ([`family`]), one orb per variant, light
//! ones first. Clicking a card uses the family for both modes (the variant
//! of each mode already in use, else its first); clicking an orb uses that
//! variant for its own mode only, so light and dark can come from
//! different families. The orb in use for a mode has a 2px ring and a sun
//! or moon badge.
//!
//! **One rule for single-mode picks** (here and in the palette): a theme
//! for one mode becomes that mode's theme and never changes the color
//! scheme. When the window shows the other mode, a short notice says so
//! with a way to show it now ([`notice_if_hidden`]).
//!
//! **Live preview.** Hovering a card or orb, or giving it keyboard focus,
//! shows it in every window at once ([`crate::theme::preview`]); leaving the
//! cards or pressing Escape puts the stored theme back (Escape also while
//! the pointer only rests on a card, [`escape_preview`]), and only a click
//! saves. Moving between cards updates the preview in place.
//!
//! Custom themes ([`custom`]) are files of this computer's; their cards
//! offer Duplicate, Edit, Export and Remove, the others Duplicate. The theme
//! editor is [`editor`].

pub mod contrast;
pub mod custom;
mod editor;
mod openvsx;
pub mod family;
pub mod orb;
mod roles;
mod vscode;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::ColorMode;

use super::kit::{SettingGroup, SettingItem};
use crate::assets::Lucide;
use crate::theme::{self, Preview};
use crate::ui;
use family::{Family, Variant};
use orb::Swatch;

/// An orb, and the round button around it (room for the ring and badge),
/// for a family of one or two variants; more share the same row and get
/// smaller ([`orb_size`]).
const ORB_REMS: f32 = 3.5;
const ORB_SLOT_REMS: f32 = 4.25;
/// How much a hovered orb grows.
const ORB_GROW: f32 = 0.05;
const ORB_MOTION: Duration = Duration::from_millis(160);
/// The least a theme card is wide; the grid fits as many as the page has room for.
const CARD_MIN_REMS: f32 = 16.;
/// Cards a row can hold at most (the page frame is about 56rem): the grid
/// keeps this many empty slots so a short last row keeps the others' width.
const MAX_COLUMNS: usize = 4;
/// The miniature's height: 140px at a 15px rem.
const MINIATURE_REMS: f32 = 9.33;

/// The two sections, for the Appearance page.
pub(super) fn sections(cx: &App) -> Vec<SettingGroup> {
    let mut words: Vec<SharedString> =
        ["custom theme", "editor", "create", "import", "export", "vs code", "color", "palette"].into_iter().map(Into::into).collect();
    words.extend(family::families(cx).into_iter().map(|f| f.name.to_lowercase().into()));
    vec![
        SettingGroup::new().title("Color scheme").bare().item(
            SettingItem::render(|_, window, cx| views(window, cx).0)
                .keywords(["appearance", "dark mode", "light mode", "match system", "color", "theme"])
                // Reset all: back to matching the system.
                .on_reset(
                    |cx| super::get(cx).appearance.mode != ColorMode::System,
                    |_, cx| super::update(cx, |s| s.appearance.mode = ColorMode::System),
                ),
        ),
        SettingGroup::new().title("Theme").bare().item(
            SettingItem::render(|_, window, cx| views(window, cx).1)
                .keywords(words)
                // Reset all: Orbit's own themes (stored as the empty name).
                .on_reset(
                    |cx| {
                        let a = &super::get(cx).appearance;
                        !a.light_theme.is_empty() || !a.dark_theme.is_empty()
                    },
                    |_, cx| store(Some(theme::ORBIT_LIGHT), Some(theme::ORBIT_DARK), cx),
                ),
        ),
    ]
}

/// The tiles and the cards: views of their own, so hover and focus are
/// theirs to keep. Made once.
struct Views {
    tiles: Entity<SchemeTiles>,
    cards: Entity<ThemeCards>,
}

impl Global for Views {}

fn views(window: &mut Window, cx: &mut App) -> (Entity<SchemeTiles>, Entity<ThemeCards>) {
    if let Some(views) = cx.try_global::<Views>() {
        return (views.tiles.clone(), views.cards.clone());
    }
    let tiles = cx.new(SchemeTiles::new);
    let cards = cx.new(|cx| ThemeCards::new(window, cx));
    cx.set_global(Views { tiles: tiles.clone(), cards: cards.clone() });
    (tiles, cards)
}

/// Settings is left: what the pointer and the keyboard were on goes with
/// it. The page's elements are dropped without a hover-out, so a card
/// would otherwise come back tinted and preview again on the next focus.
pub fn forget_pointer(cx: &mut App) {
    let Some((tiles, cards)) = cx.try_global::<Views>().map(|v| (v.tiles.clone(), v.cards.clone())) else { return };
    tiles.update(cx, |tiles, cx| {
        if tiles.hovered.take().is_some() {
            cx.notify();
        }
    });
    cards.update(cx, |cards, cx| {
        cards.hovered_card = None;
        cards.hovered_orb = None;
        cards.focused = None;
        cards.left_orb = None;
        cx.notify();
    });
}

/// The stored theme for a mode, as a swatch.
fn stored_swatch(dark: bool, cx: &App) -> Option<Swatch> {
    let a = &super::get(cx).appearance;
    let name = theme::resolve(if dark { &a.dark_theme } else { &a.light_theme }, dark, cx);
    theme::find(&name, cx).map(|t| Swatch::of(&t))
}

/// The stored appearance resolved: whether it shows dark now (System asks
/// the window).
fn stored_dark(window: &Window, cx: &App) -> bool {
    match super::get(cx).appearance.mode {
        ColorMode::Light => false,
        ColorMode::Dark => true,
        ColorMode::System => matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark),
    }
}

/// A selection ring, and keyboard focus as a neutral ring set inside it
/// with a gap: inset shadows over the element's own fill, later ones on top.
fn rings(selected: Option<Hsla>, fill: Hsla, focused: bool, theme: &gpui_kit::component::Theme) -> Vec<BoxShadow> {
    let band = |color: Hsla, width: f32| BoxShadow::new(px(0.), px(0.), color).spread_radius(px(width)).inset();
    let mut out = Vec::new();
    if focused {
        out.push(band(theme.foreground.opacity(0.6), 6.));
        out.push(band(fill, 4.));
    }
    if let Some(color) = selected {
        out.push(band(color, 2.));
    }
    out
}

// ── Tiles ────────────────────────────────────────────────────────────────

const MODES: [(ColorMode, &str); 3] = [(ColorMode::System, "System"), (ColorMode::Light, "Light"), (ColorMode::Dark, "Dark")];

pub struct SchemeTiles {
    focus: Vec<FocusHandle>,
    hovered: Option<usize>,
    _settings: Subscription,
}

impl SchemeTiles {
    fn new(cx: &mut Context<Self>) -> Self {
        let focus = MODES.iter().map(|_| cx.focus_handle().tab_stop(true)).collect();
        let _settings = cx.observe_global::<super::SettingsModel>(|_, cx| cx.notify());
        Self { focus, hovered: None, _settings }
    }

    fn tile(&self, ix: usize, light: Option<Swatch>, dark: Option<Swatch>, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let (mode, label) = MODES[ix];
        let selected = super::get(cx).appearance.mode == mode;
        let fill = if selected {
            theme.group_box.blend(theme.primary.opacity(0.1))
        } else if self.hovered == Some(ix) {
            theme.group_box.blend(theme.foreground.opacity(0.04))
        } else {
            theme.group_box
        };
        let radius = theme.radius_lg;
        let inner = theme.radius_tokens().sm;
        let picture = div()
            .relative()
            .w_full()
            .h(rems(MINIATURE_REMS))
            .rounded(inner)
            .border_1()
            .border_color(theme.border.opacity(0.6))
            .map(|el| match (mode, light, dark) {
                (ColorMode::System, Some(l), Some(d)) => el.child(orb::split_miniature(&l, &d, inner)),
                (ColorMode::Dark, _, Some(d)) => el.child(orb::miniature(&d, inner)),
                (_, Some(l), _) => el.child(orb::miniature(&l, inner)),
                _ => el,
            });
        let set = move |_: &mut Window, cx: &mut App| super::update(cx, |s| s.appearance.mode = mode);
        let el = div()
            .id(("scheme-tile", ix))
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1p5()
            .p_2()
            .rounded(radius)
            .border_1()
            .border_color(if selected { theme.primary.opacity(0.) } else { theme.border })
            .bg(fill)
            .shadow(rings(selected.then_some(theme.primary), fill, false, &theme))
            .child(picture)
            .child(
                div()
                    .w_full()
                    .text_center()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if selected { theme.foreground } else { theme.muted_foreground })
                    .child(label),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let now = if *hovered { Some(ix) } else { this.hovered.filter(|h| *h != ix) };
                if now != this.hovered {
                    this.hovered = now;
                    cx.notify();
                }
            }))
            .on_click(move |_, window, cx| set(window, cx));
        let focused_rings = rings(selected.then_some(theme.primary), fill, true, &theme);
        ui::focusable_row(el, &self.focus[ix], set, &theme).focus_visible(move |style| style.shadow(focused_rings.clone()))
    }
}

impl Render for SchemeTiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (light, dark) = (stored_swatch(false, cx), stored_swatch(true, cx));
        let tiles: Vec<Stateful<Div>> = (0..MODES.len()).map(|ix| self.tile(ix, light, dark, cx)).collect();
        h_flex().w_full().gap_3().children(tiles)
    }
}

// ── Cards ────────────────────────────────────────────────────────────────

/// What the pointer or keyboard is on.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// A card, by family key.
    Card(SharedString),
    /// An orb, by theme name.
    Orb(SharedString),
}

pub struct ThemeCards {
    focus: HashMap<SharedString, FocusHandle>,
    hovered_card: Option<SharedString>,
    hovered_orb: Option<SharedString>,
    /// Keyboard focus only: a click does not preview what it just saved.
    focused: Option<Target>,
    /// The orb the pointer just left, shrinking back, and which time.
    left_orb: Option<(SharedString, usize)>,
    hovers: usize,
    syncing: bool,
    _subs: Vec<Subscription>,
}

impl ThemeCards {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![cx.observe_global::<super::SettingsModel>(|_, cx| cx.notify())];
        if cfg!(debug_assertions) {
            debug_start(window, cx);
        }
        Self {
            focus: HashMap::new(),
            hovered_card: None,
            hovered_orb: None,
            focused: None,
            left_orb: None,
            hovers: 0,
            syncing: false,
            _subs: subs,
        }
    }

    /// The tab stop of a card or orb, made on first sight with listeners
    /// that preview what keyboard focus lands on.
    fn handle(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        let key: SharedString = match &target {
            Target::Card(name) => format!("card:{name}").into(),
            Target::Orb(name) => format!("orb:{name}").into(),
        };
        if let Some(handle) = self.focus.get(&key) {
            return handle.clone();
        }
        let handle = cx.focus_handle().tab_stop(true);
        let on = target.clone();
        self._subs.push(cx.on_focus(&handle, window, move |this, window, cx| {
            if window.last_input_was_keyboard() {
                this.focused = Some(on.clone());
                this.sync(window, cx);
            }
        }));
        let off = target;
        self._subs.push(cx.on_blur(&handle, window, move |this, window, cx| {
            if this.focused.as_ref() == Some(&off) {
                this.focused = None;
                this.sync(window, cx);
            }
        }));
        self.focus.insert(key, handle.clone());
        handle
    }

    fn target(&self) -> Option<Target> {
        self.hovered_orb.clone().map(Target::Orb).or_else(|| self.hovered_card.clone().map(Target::Card)).or_else(|| self.focused.clone())
    }

    /// Shows what the pointer or focus is on, once this event is over (a
    /// move from one card to the next leaves one and enters the other).
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The editor shows the theme it edits; the cards behind it don't
        // take that over.
        if editor::is_open(cx) || std::mem::replace(&mut self.syncing, true) {
            return;
        }
        cx.defer_in(window, |this, _, cx| {
            this.syncing = false;
            match this.target().and_then(|t| preview_of(&t, &family::families(cx), cx)) {
                Some(preview) => theme::preview(preview, cx),
                None => theme::end_preview(cx),
            }
        });
    }

    /// Escape: back to the stored theme. True when a preview was showing.
    fn restore(&mut self, cx: &mut Context<Self>) -> bool {
        let was = theme::previewing(cx);
        self.focused = None;
        self.hovered_card = None;
        self.hovered_orb = None;
        theme::end_preview(cx);
        was
    }

    fn card(&mut self, family: &Family, in_use: &(SharedString, SharedString), showing_dark: bool, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let name = family.name.clone();
        let key = family.key.clone();
        let active = family.holds(if showing_dark { &in_use.1 } else { &in_use.0 });
        let hovered = self.hovered_card.as_ref() == Some(&key);
        let fill = if active {
            theme.group_box.blend(theme.primary.opacity(0.08))
        } else if hovered {
            theme.group_box.blend(theme.foreground.opacity(0.03))
        } else {
            theme.group_box
        };
        let (orb_rems, slot_rems, gap_rems) = orb_size(family.variants.len());
        let orbs: Vec<Stateful<Div>> = family.variants.iter().map(|v| self.orb(v, in_use, fill, orb_rems, slot_rems, window, cx)).collect();
        let what = family.modes_text();
        let source = match family.source {
            family::Source::Custom(_) => " · Yours",
            family::Source::Plugin => " · Plugin",
            _ => "",
        };
        let tooltip: SharedString = match family.single_mode() {
            None => "Use for light and dark".into(),
            Some(false) => "Use for light mode".into(),
            Some(true) => "Use for dark mode".into(),
        };
        let handle = self.handle(Target::Card(key.clone()), window, cx);
        let pick = family.clone();
        let activate = move |window: &mut Window, cx: &mut App| use_family(&pick, window, cx);
        let pick = family.clone();
        let el = div()
            .id(SharedString::from(format!("theme-card:{key}")))
            .flex_1()
            .flex_basis(rems(CARD_MIN_REMS))
            .min_w(rems(CARD_MIN_REMS))
            .flex()
            .flex_col()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(fill)
            // One height for every card's orbs, however many it has.
            .child(h_flex().w_full().h(rems(ORB_SLOT_REMS)).justify_center().gap(rems(gap_rems)).mx_3().mt_3().children(orbs))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .px_3()
                    .pt_2()
                    .pb_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(name.clone()))
                            .child(div().truncate().text_xs().text_color(theme.muted_foreground).child(format!("{what}{source}"))),
                    )
                    .child(card_actions(family)),
            )
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_hover(cx.listener({
                let key = key.clone();
                move |this, hovered: &bool, window, cx| {
                    if *hovered {
                        this.hovered_card = Some(key.clone());
                    } else if this.hovered_card.as_ref() == Some(&key) {
                        this.hovered_card = None;
                    }
                    this.sync(window, cx);
                    cx.notify();
                }
            }))
            .on_click(move |_, window, cx| use_family(&pick, window, cx))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.restore(cx) {
                    cx.stop_propagation();
                }
            }));
        ui::focusable_row(el, &handle, activate, &theme)
    }

    #[allow(clippy::too_many_arguments)]
    fn orb(
        &mut self,
        variant: &Variant,
        in_use: &(SharedString, SharedString),
        fill: Hsla,
        orb_rems: f32,
        slot_rems: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let name = variant.name().clone();
        let dark = variant.dark();
        let picked = if dark { in_use.1 == name } else { in_use.0 == name };
        let swatch = Swatch::of(&variant.theme);
        let base = orb::orb(&swatch, rems(orb_rems), theme.background);
        // A hovered orb grows a little (not the picked one: it is already
        // marked), and the one just left shrinks back.
        let grows = !picked && self.hovered_orb.as_ref() == Some(&name);
        let shrinks = self.left_orb.as_ref().filter(|(n, _)| *n == name && !picked).map(|(_, n)| *n);
        let size = move |scale: f32| rems(orb_rems * scale);
        let disc = if grows {
            let id = SharedString::from(format!("orb-grow:{name}:{}", self.hovers));
            ui::animate(base, id, Animation::new(ORB_MOTION).with_easing(ease_out_quint()), 1., move |el, t| el.size(size(1. + ORB_GROW * t)), cx)
        } else if let Some(n) = shrinks {
            let id = SharedString::from(format!("orb-shrink:{name}:{n}"));
            ui::animate(base, id, Animation::new(ORB_MOTION).with_easing(ease_out_quint()), 1., move |el, t| el.size(size(1. + ORB_GROW * (1. - t))), cx)
        } else {
            base.into_any_element()
        };
        let badge = picked.then(|| {
            div()
                .absolute()
                .bottom_0p5()
                .right_0p5()
                .size_5()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .text_color(theme.foreground)
                .child(Icon::new(if dark { IconName::Moon } else { IconName::Sun }).size_3())
        });
        // The theme's name first: it is the orb's only label.
        let tooltip: SharedString = if dark { format!("{name} · for dark mode") } else { format!("{name} · for light mode") }.into();
        let handle = self.handle(Target::Orb(name.clone()), window, cx);
        let pick = variant.clone();
        let activate = move |window: &mut Window, cx: &mut App| use_variant(&pick, window, cx);
        let pick = variant.clone();
        let ring = picked.then_some(theme.ring);
        let focused_rings = rings(ring, fill, true, &theme);
        let el = div()
            .id(SharedString::from(format!("theme-orb:{name}")))
            .relative()
            .flex_none()
            .size(rems(slot_rems))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .aria_label(name.clone())
            .shadow(rings(ring, fill, false, &theme))
            .child(disc)
            .children(badge)
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_hover(cx.listener({
                let name = name.clone();
                move |this, hovered: &bool, window, cx| {
                    if *hovered {
                        this.hovers += 1;
                        this.hovered_orb = Some(name.clone());
                    } else if this.hovered_orb.as_ref() == Some(&name) {
                        this.hovered_orb = None;
                        this.left_orb = Some((name.clone(), this.hovers));
                    }
                    this.sync(window, cx);
                    cx.notify();
                }
            }))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                use_variant(&pick, window, cx);
            });
        ui::focusable_row(el, &handle, activate, &theme).focus_visible(move |style| style.shadow(focused_rings.clone()))
    }
}

impl Render for ThemeCards {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let a = super::get(cx).appearance.clone();
        let in_use = (theme::resolve(&a.light_theme, false, cx), theme::resolve(&a.dark_theme, true, cx));
        let showing_dark = stored_dark(window, cx);
        let families = family::families(cx);
        let mut cards: Vec<Stateful<Div>> = Vec::with_capacity(families.len());
        for family in &families {
            cards.push(self.card(family, &in_use, showing_dark, window, cx));
        }
        // Empty slots that keep a short last row's cards as wide as the rest.
        let fillers = (1..MAX_COLUMNS).map(|ix| div().id(("theme-card-filler", ix)).flex_1().flex_basis(rems(CARD_MIN_REMS)).min_w(rems(CARD_MIN_REMS)).h_0());
        let toolbar = h_flex()
            .w_full()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Click a card to use it for light and dark, or an orb for one mode. Hover to preview."),
            )
            .child(
                Button::new("theme-import")
                    .outline()
                    .small()
                    .icon(Icon::new(Lucide::Import))
                    .label("Import…")
                    .tooltip("Add a GPUI Kit or VS Code theme file")
                    .on_click(|_, window, cx| import_files(window, cx)),
            )
            .child(
                Button::new("theme-open-vsx")
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::Search))
                    .label("Open VSX…")
                    .tooltip("Find VS Code themes on open-vsx.org and add them")
                    .on_click(|_, window, cx| openvsx::open(window, cx)),
            )
            .child(
                Button::new("theme-create")
                    .outline()
                    .small()
                    .icon(Icon::new(Lucide::Paintbrush))
                    .label("Create theme…")
                    .on_click(|_, window, cx| editor::open_new(window, cx)),
            );
        v_flex()
            .id("theme-cards")
            .w_full()
            .gap_3()
            .child(toolbar)
            .child(
                div()
                    .id("theme-grid")
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(cards)
                    .children(fillers)
                    // Leaving the grid puts the stored theme back.
                    .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                        if !*hovered {
                            this.hovered_card = None;
                            this.hovered_orb = None;
                            this.sync(window, cx);
                        }
                    })),
            )
    }
}

/// The trailing buttons of a card: Duplicate for every theme; Edit, Export
/// and Remove for this computer's own.
fn card_actions(family: &Family) -> impl IntoElement {
    let key = family.name.clone();
    let icon_button = |id: &str, icon: Icon, tooltip: &'static str| {
        Button::new(SharedString::from(format!("{id}:{key}"))).ghost().xsmall().icon(icon).tooltip(tooltip)
    };
    let mut row = h_flex().flex_none().gap_0p5();
    let copy = family.clone();
    row = row.child(icon_button("theme-duplicate", Icon::new(IconName::Copy), "Duplicate…").on_click(move |_, window, cx| {
        editor::open_copy(&copy, window, cx);
    }));
    if family.is_custom() {
        let (edit, export, remove) = (family.clone(), family.clone(), family.clone());
        row = row
            .child(icon_button("theme-edit", Icon::new(Lucide::Pencil), "Edit…").on_click(move |_, window, cx| editor::open_edit(&edit, window, cx)))
            .child(icon_button("theme-export", Icon::new(Lucide::Upload), "Export…").on_click(move |_, window, cx| export_family(&export, window, cx)))
            .child(icon_button("theme-remove", Icon::new(Lucide::Trash), "Remove…").on_click(move |_, window, cx| confirm_remove(&remove, window, cx)));
    }
    row
}

/// The theme editor (mod+alt+shift+t): closes it when open, else opens
/// Settings › Appearance with the editor on the theme showing (a copy of
/// it when it isn't one of this computer's).
pub fn toggle_editor(window: &mut Window, cx: &mut App) {
    if editor::is_open(cx) {
        // Unsaved changes are asked about first.
        editor::request_close(window, cx);
        return;
    }
    let dark = cx.theme().mode.is_dark();
    let a = &super::get(cx).appearance;
    let showing = theme::resolve(if dark { &a.dark_theme } else { &a.light_theme }, dark, cx);
    let family = family::families(cx).into_iter().find(|f| f.holds(&showing));
    super::open_at(format!("{}/Theme", super::nav::APPEARANCE), window, cx);
    window.defer(cx, move |window, cx| match family {
        Some(family) => editor::open_edit(&family, window, cx),
        None => editor::open_new(window, cx),
    });
}

/// What a card or orb looks like in the window, without saving it.
fn preview_of(target: &Target, families: &[Family], cx: &App) -> Option<Preview> {
    match target {
        Target::Card(key) => {
            let family = families.iter().find(|f| &f.key == key)?;
            Some(family_preview(family, cx))
        }
        Target::Orb(name) => {
            let variant = families.iter().flat_map(|f| f.variants.iter()).find(|v| v.name() == name)?;
            Some(Preview::of(variant.theme.clone()))
        }
    }
}

/// A family shown as a click on its card would use it, for both modes; one
/// that has a single mode shows it.
pub fn family_preview(family: &Family, cx: &App) -> Preview {
    let (light_in_use, dark_in_use) = in_use(cx);
    let (light, dark) = family.pick(&light_in_use, &dark_in_use);
    Preview { light: light.map(|v| v.theme.clone()), dark: dark.map(|v| v.theme.clone()), dark_mode: family.single_mode() }
}

/// The themes the stored settings use for light and dark mode.
fn in_use(cx: &App) -> (SharedString, SharedString) {
    let a = &super::get(cx).appearance;
    (theme::resolve(&a.light_theme, false, cx), theme::resolve(&a.dark_theme, true, cx))
}

/// The size of a family's orbs, of the round buttons around them and of
/// the gap between: two fit at full size, more get smaller and closer so a
/// card at its narrowest keeps one row of up to five.
fn orb_size(variants: usize) -> (f32, f32, f32) {
    match variants {
        0..=2 => (ORB_REMS, ORB_SLOT_REMS, 0.625),
        3 => (3., 3.625, 0.5),
        4 => (2.75, 3.25, 0.375),
        _ => (2.25, 2.625, 0.25),
    }
}

/// Escape while the pointer rests on a theme card or orb, with keyboard
/// focus elsewhere: the stored theme comes back and Settings stays open.
/// True when there was a preview to put back.
pub fn escape_preview(cx: &mut App) -> bool {
    let Some(cards) = cx.try_global::<Views>().map(|v| v.cards.clone()) else { return false };
    let hovering = {
        let cards = cards.read(cx);
        cards.hovered_card.is_some() || cards.hovered_orb.is_some()
    };
    if !hovering || !theme::previewing(cx) || editor::is_open(cx) {
        return false;
    }
    cards.update(cx, |cards, cx| {
        let restored = cards.restore(cx);
        cx.notify();
        restored
    })
}

/// Saves light and dark themes by name (`None` leaves that mode alone).
/// Orbit's own are stored as the empty name, the default.
pub fn store(light: Option<&str>, dark: Option<&str>, cx: &mut App) {
    let stored = |name: &str, orbit: &str| if name == orbit { String::new() } else { name.to_owned() };
    super::update(cx, |s| {
        if let Some(light) = light {
            s.appearance.light_theme = stored(light, theme::ORBIT_LIGHT);
        }
        if let Some(dark) = dark {
            s.appearance.dark_theme = stored(dark, theme::ORBIT_DARK);
        }
    });
}

/// A card's click (and a family picked in the palette): the family for
/// every mode it has, keeping the variant of a mode already in use. A
/// family with only the mode not showing says where it went.
pub fn use_family(family: &Family, window: &mut Window, cx: &mut App) {
    let (light_in_use, dark_in_use) = in_use(cx);
    let (light, dark) = family.pick(&light_in_use, &dark_in_use);
    let (light, dark) = (light.map(|v| v.name().clone()), dark.map(|v| v.name().clone()));
    store(light.as_deref(), dark.as_deref(), cx);
    match (light, dark) {
        (Some(light), None) => notice_if_hidden(&light, false, window, cx),
        (None, Some(dark)) => notice_if_hidden(&dark, true, window, cx),
        _ => {}
    }
}

/// An orb's click (and a theme picked in the palette): that theme for its
/// own mode only.
pub fn use_variant(variant: &Variant, window: &mut Window, cx: &mut App) {
    let dark = variant.dark();
    if dark { store(None, Some(variant.name()), cx) } else { store(Some(variant.name()), None, cx) }
    notice_if_hidden(variant.name(), dark, window, cx);
}

/// The notice for a theme that became the theme of the mode not showing:
/// "Catppuccin Mocha is your dark theme", with a way to show that mode now.
/// The color scheme itself is never changed by a pick.
struct ThemeNotice;

/// What [`notice_if_hidden`] says, when it says anything: the window shows
/// the other mode.
fn hidden_notice(name: &str, dark: bool, showing_dark: bool) -> Option<(String, &'static str)> {
    (dark != showing_dark).then(|| {
        if dark { (format!("{name} is your dark theme."), "Use dark now") } else { (format!("{name} is your light theme."), "Use light now") }
    })
}

fn notice_if_hidden(name: &str, dark: bool, window: &mut Window, cx: &mut App) {
    let Some((message, action)) = hidden_notice(name, dark, theme::stored_dark(cx)) else {
        // A pick that shows needs no word; an older notice is out of date.
        window.remove_notification::<ThemeNotice>(cx);
        return;
    };
    let mode = if dark { ColorMode::Dark } else { ColorMode::Light };
    let note = Notification::new()
        .message(message)
        .icon(Icon::new(if dark { IconName::Moon } else { IconName::Sun }))
        .id::<ThemeNotice>()
        .action(move |_, _, cx| {
            Button::new("theme-notice-show").small().label(action).on_click(cx.listener(move |note, _, window, cx| {
                super::update(cx, |s| s.appearance.mode = mode);
                note.dismiss(window, cx);
            }))
        })
        // Short-lived: it explains, it doesn't wait for an answer.
        .autohide(true);
    window.push_notification(note, cx);
}

/// Every theme name in use anywhere: a new theme takes none of them.
fn name_taken(cx: &App) -> impl Fn(&str) -> bool + 'static {
    let mut names: Vec<String> = theme::all(cx).iter().map(|t| t.name.to_lowercase()).collect();
    names.extend(theme::custom(cx).iter().map(|f| f.name.to_lowercase()));
    move |name: &str| names.contains(&name.trim().to_lowercase())
}

// ── Import, export, remove ───────────────────────────────────────────────

/// Asks for theme files and adds each to this computer's themes.
fn import_files(window: &mut Window, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Import".into()),
    });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let _ = cx.update(|window, cx| import_paths(&paths, window, cx));
        })
        .detach();
}

/// Adds theme files to this computer's themes and says what happened.
pub(super) fn import_paths(paths: &[PathBuf], window: &mut Window, cx: &mut App) {
    let dir = theme::custom_dir(cx);
    let mut added = Vec::new();
    let mut problems = Vec::new();
    for path in paths {
        let taken = name_taken(cx);
        let result = std::fs::read_to_string(path)
            .map_err(|e| format!("Couldn’t read {}: {e}", path.display()))
            .and_then(|text| custom::import(&text, &taken))
            .and_then(|(set, kind)| custom::write(&custom::free_path(&dir, &set.name), &set).map(|_| (set, kind)));
        match result {
            Ok((set, kind)) => {
                added.push((set.name.clone(), kind));
                theme::reload_custom(cx);
            }
            Err(err) => problems.push(format!("{}: {err}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())),
        }
    }
    if !added.is_empty() {
        let names: Vec<String> = added.iter().map(|(n, _)| format!("“{n}”")).collect();
        let from_vscode = added.iter().any(|(_, k)| *k == custom::ImportKind::VsCode);
        let message = format!(
            "Added {}.{}",
            names.join(", "),
            if from_vscode { " VS Code colors were mapped to Orbit’s; the rest were solved for contrast." } else { "" }
        );
        window.push_notification(Notification::success(message), cx);
    }
    for problem in problems {
        window.push_notification(Notification::error(problem), cx);
    }
}

/// Asks where to save a family's file, then writes it there.
fn export_family(family: &Family, window: &mut Window, cx: &mut App) {
    let set = custom::set_of(family);
    let name = format!("{}.json", custom::slug(&family.name));
    let dir = std::env::home_dir().map(|h| h.join("Downloads")).filter(|d| d.is_dir()).or_else(std::env::home_dir).unwrap_or_else(std::env::temp_dir);
    let picked = cx.prompt_for_new_path(&dir, Some(&name));
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(path))) = picked.await else { return };
            let result = custom::write(&path, &set);
            let _ = cx.update(|window, cx| match result {
                Ok(()) => window.push_notification(Notification::success(format!("Exported “{}” to {}.", set.name, path.display())), cx),
                Err(err) => window.push_notification(Notification::error(err), cx),
            });
        })
        .detach();
}

/// Asks before deleting a custom theme's file.
fn confirm_remove(family: &Family, window: &mut Window, cx: &mut App) {
    let family::Source::Custom(path) = family.source.clone() else { return };
    let family = family.clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (path, family) = (path.clone(), family.clone());
        alert
            .title(format!("Remove “{}”?", family.name))
            .description("Its file is deleted from this computer. Where it is in use, Orbit’s own theme takes its place.")
            .confirm()
            .ok_text("Remove")
            .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                match custom::remove(&path) {
                    Ok(()) => {
                        // Modes that used it go back to Orbit's.
                        let light = family.light().filter(|v| super::get(cx).appearance.light_theme == v.name().as_ref()).map(|_| theme::ORBIT_LIGHT);
                        let dark = family.dark().filter(|v| super::get(cx).appearance.dark_theme == v.name().as_ref()).map(|_| theme::ORBIT_DARK);
                        theme::reload_custom(cx);
                        store(light, dark, cx);
                    }
                    Err(err) => window.push_notification(Notification::error(err), cx),
                }
                true
            })
    });
}

/// Debug builds: `ORBIT_DEBUG_THEME_EDITOR` opens the editor once
/// (`new`, a family's name, or `advanced:` before either), and
/// `ORBIT_DEBUG_THEME_IMPORT` imports a file, for screenshots.
fn debug_start(window: &mut Window, cx: &mut Context<ThemeCards>) {
    let editor = std::env::var("ORBIT_DEBUG_THEME_EDITOR").ok();
    let import = std::env::var("ORBIT_DEBUG_THEME_IMPORT").ok();
    if editor.is_none() && import.is_none() {
        return;
    }
    cx.defer_in(window, move |_, window, cx| {
        if let Some(path) = import {
            import_paths(&[PathBuf::from(path)], window, cx);
        }
        if let Some(what) = editor {
            let (advanced, name) = match what.strip_prefix("advanced:") {
                Some(rest) => (true, rest.to_owned()),
                None => (false, what),
            };
            let family = family::families(cx).into_iter().find(|f| f.name.as_ref() == name);
            match family {
                Some(f) if f.is_custom() => editor::open_edit(&f, window, cx),
                Some(f) => editor::open_copy(&f, window, cx),
                None => editor::open_new(window, cx),
            }
            if advanced {
                editor::debug_advanced(window, cx);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Bounds, TestAppContext, WindowBounds, WindowOptions, px, size};

    use super::{ThemeCards, hidden_notice, orb_size, rings};

    #[test]
    fn a_pick_for_the_mode_not_showing_says_so_and_offers_it() {
        assert_eq!(
            hidden_notice("Catppuccin Mocha", true, false),
            Some(("Catppuccin Mocha is your dark theme.".to_owned(), "Use dark now"))
        );
        assert_eq!(hidden_notice("Aurora Light", false, true), Some(("Aurora Light is your light theme.".to_owned(), "Use light now")));
        assert_eq!(hidden_notice("Ayu Dark", true, true), None, "a pick that shows needs no word");
    }

    #[test]
    fn a_card_keeps_its_orbs_in_one_row() {
        // The narrowest card's room for orbs, in rems: 16 less its padding.
        let room = 16. - 1.5;
        for n in 1..=5 {
            let (orb, slot, gap) = orb_size(n);
            assert!(orb < slot, "room for the ring");
            let width = slot * n as f32 + gap * (n - 1) as f32;
            assert!(width <= room, "{n} orbs take {width}rem of {room}");
        }
    }

    #[gpui_kit::test]
    fn keyboard_focus_previews_an_orb_and_escape_puts_the_stored_theme_back(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        let (handle, cards) = cx.update(|cx| {
            let bounds = Bounds::new(Default::default(), size(px(1100.), px(900.)));
            gpui_kit::open_window(WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() }, cx, |window, cx| {
                cx.new(|cx| ThemeCards::new(window, cx))
            })
            .expect("open test window")
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        // The orb of the mode not showing, so its preview is plain to see.
        let (dark_before, stored_name) = cx.update(|cx| (cx.theme().mode.is_dark(), cx.theme().theme_name().clone()));
        let other = if dark_before { crate::theme::ORBIT_LIGHT } else { crate::theme::ORBIT_DARK };
        let orb = cx.update(|cx| cards.read(cx).focus.get(&gpui_kit::SharedString::from(format!("orb:{other}"))).cloned()).expect("every orb is a tab stop");
        cx.update_window(handle, |_, window, cx| {
            // A key first: focus that follows the keyboard previews, a click does not.
            window.activate_window();
            window.press("shift", cx);
            orb.focus(window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(crate::theme::previewing(cx));
            assert_eq!(cx.theme().theme_name().as_ref(), other, "the focused orb's theme shows");
            assert_ne!(cx.theme().mode.is_dark(), dark_before, "in its own mode");
        });
        cx.update_window(handle, |_, window, cx| {
            window.press("escape", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(!crate::theme::previewing(cx));
            assert_eq!(cx.theme().theme_name(), &stored_name, "Escape puts the stored theme back");
            assert_eq!(cx.theme().mode.is_dark(), dark_before);
        });
    }

    #[gpui_kit::test]
    fn a_preview_in_the_other_mode_leaves_the_stored_mode_known(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            crate::settings::reapply_theme(cx);
            let stored = cx.theme().mode.is_dark();
            assert_eq!(crate::theme::stored_dark(cx), stored);
            let other = if stored { crate::theme::ORBIT_LIGHT } else { crate::theme::ORBIT_DARK };
            let theme = crate::theme::find(other, cx).expect("Orbit's themes are installed");
            crate::theme::preview(crate::theme::Preview::of(theme), cx);
            assert_ne!(cx.theme().mode.is_dark(), stored, "the preview shows its own mode");
            assert_eq!(crate::theme::stored_dark(cx), stored, "what is in use is still read from the stored mode");
            crate::theme::end_preview(cx);
            assert_eq!(cx.theme().mode.is_dark(), stored);
        });
    }

    #[gpui_kit::test]
    fn the_focus_ring_sits_inside_the_selection_ring_with_a_gap(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            let theme = cx.theme().clone();
            let fill = theme.group_box;
            let rest = rings(Some(theme.primary), fill, false, &theme);
            assert_eq!(rest.len(), 1);
            let focused = rings(Some(theme.primary), fill, true, &theme);
            // Neutral band, then the fill over its outer part, then the
            // selection ring on top: neutral shows 4–6px in, after a gap.
            let widths: Vec<f32> = focused.iter().map(|s| f32::from(s.spread_radius)).collect();
            assert_eq!(widths, [6., 4., 2.]);
            assert_eq!(focused[1].color, fill);
            assert_eq!(focused[2].color, theme.primary);
            assert!(rings(None, fill, false, &theme).is_empty());
        });
    }
}
