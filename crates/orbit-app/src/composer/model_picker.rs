//! The model pill and its picker: which agent, which model, how hard it
//! thinks.
//!
//! One pill for all of it; the picker opens with the pointer, `/model` or
//! `OpenModelPicker` (Ctrl+Shift+M). A rail on its left picks the agent
//! (or the starred models, kept per computer); typing searches every
//! agent's models. ↑↓ move the highlight, Enter picks, Ctrl+1…9 (Cmd on
//! macOS) pick one of the first nine rows, Ctrl+Shift+↑↓ step along the
//! rail. The list keeps one height whatever it holds, so the picker does
//! not jump while you type.
//!
//! An agent's older models (see [`orbit_proto::model_is_legacy`]) wait
//! behind "Show more" unless one is starred or in use; a model released in
//! the last two weeks wears a "New" badge. An agent that can't run (not
//! installed, signed out) says so with an Unavailable badge and a "Set up"
//! button that opens Settings › Agents.
//!
//! `CycleEffort` (Ctrl+Shift+E) steps the reasoning effort round, and
//! `IncreaseEffort` / `DecreaseEffort` (Ctrl+Alt+] and Ctrl+Alt+[) one
//! step up or down, without opening anything; the pill's tooltip and the
//! effort row show the keys from the live keymap.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_core::fuzzy;
use orbit_proto::*;

use super::Composer;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::prefs::FavouriteModel;
use crate::ui;

/// What the rail has picked: the starred models, or one agent's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Rail {
    Favourites,
    /// A provider instance, by its id.
    Instance(String),
}

pub(super) struct ModelPicker {
    pub(super) open: bool,
    search: Entity<InputState>,
    /// Index into the rows shown.
    selected: usize,
    rail: Rail,
    /// The rail's agent shows its older models too.
    show_older: bool,
    scroll: ScrollHandle,
    /// The Account section for the agent on the rail (`accounts.rs`).
    pub(super) accounts: super::accounts::Accounts,
    _subscriptions: Vec<Subscription>,
}

impl ModelPicker {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Composer>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search every agent’s models"));
        let sub = cx.subscribe_in(&search, window, |this: &mut Composer, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                this.model_picker.selected = 0;
                this.model_picker.scroll.scroll_to_item(0);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.pick_selected_model(window, cx),
            _ => {}
        });
        Self {
            open: false,
            search,
            selected: 0,
            rail: Rail::Favourites,
            show_older: false,
            scroll: ScrollHandle::new(),
            accounts: Default::default(),
            _subscriptions: vec![sub],
        }
    }

    pub(super) fn render_pill(
        &self,
        config: &ThreadConfig,
        app: &Entity<AppState>,
        listed: Vec<ProviderInfo>,
        ultrathink_typed: bool,
        _: &mut Window,
        cx: &mut Context<Composer>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let state = app.read(cx).state();
        let (name, extras) = model_summary(config, &state.providers, crate::settings::get(cx).chat.effort);
        let shown = shown_name(&name);
        let unavailable = shown.unavailable || not_listed(config, &state.providers);
        let tooltip = if unavailable {
            format!("{} isn’t available. Pick another model", shown.name)
        } else {
            "Agent, model and effort".to_owned()
        };
        let providers: Rc<Vec<ProviderInfo>> = Rc::new(listed);
        let favourites: Rc<Vec<FavouriteModel>> = Rc::new(crate::prefs::get(cx).favourite_models.clone());
        let config = config.clone();
        let this = cx.weak_entity();
        let icon = ui::provider_icon(config.provider, cx);
        let view = MenuView {
            query: self.search.read(cx).value().trim().to_owned(),
            search: self.search.clone(),
            selected: self.selected,
            rail: self.rail.clone(),
            show_older: self.show_older,
            scroll: self.scroll.clone(),
            ultrathink_typed,
            accounts: super::accounts::AccountsView::of(&self.accounts),
        };
        // A floating surface: the kit keeps its surface and shadow, Orbit
        // its floating corner radius.
        let radius = crate::theme::radius_float(cx);
        let search_focus = self.search.read(cx).focus_handle(cx);
        Popover::new("model-picker")
            .rounded(radius)
            .track_focus(&search_focus)
            .anchor(Anchor::BottomRight)
            .open(self.open)
            .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                if *open {
                    this.open_model_picker(window, cx);
                } else {
                    this.model_picker.open = false;
                    Composer::focus_input(this, window, cx);
                    cx.notify();
                }
            }))
            .trigger(
                Button::new("model-pill")
                    .ghost()
                    .small()
                    .tooltip_with_action(tooltip, &super::OpenModelPicker, Some("Composer"))
                    .accessibility_label(if unavailable {
                        format!("{} (unavailable)", shown.name)
                    } else {
                        shown.name.clone()
                    })
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(icon.xsmall())
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(unavailable, |el| el.text_color(theme.muted_foreground))
                                    .child(shown.name),
                            )
                            // Named in words and marked with the warning
                            // icon, not by color alone.
                            .when(unavailable, |el| {
                                el.child(
                                    h_flex()
                                        .gap_1()
                                        .text_color(theme.warning)
                                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                                        .child("Unavailable"),
                                )
                            })
                            .when_some(extras.filter(|_| !unavailable), |el, extras| {
                                el.child(div().text_color(theme.muted_foreground).child(extras))
                            }),
                    ),
            )
            .content(move |_, _, cx| render_menu(&providers, &favourites, &config, &view, &this, cx))
            .into_any_element()
    }
}

/// What the picker's content needs from [`ModelPicker`], cloned per frame.
struct MenuView {
    query: String,
    search: Entity<InputState>,
    selected: usize,
    rail: Rail,
    show_older: bool,
    scroll: ScrollHandle,
    /// The message typed asks for Ultrathink by its keyword (Claude Code).
    ultrathink_typed: bool,
    accounts: Option<super::accounts::AccountsView>,
}

/// What the effort control says while the message holds the keyword.
pub(super) const ULTRATHINK_IN_BODY_NOTE: &str = "Your message says “ultrathink”, so Claude Code thinks as long as it needs whatever the effort. Remove the word to change this.";

impl Composer {
    /// The agents and models the picker lists: agents switched off for the
    /// thread's project left out, and each agent's models in the order
    /// Settings › Agents › Models in the picker gives, without the hidden
    /// ones. The thread's own agent and model always stay.
    pub(super) fn picker_providers(&self, cx: &App) -> Vec<ProviderInfo> {
        let state = self.app.read(cx).state();
        let project = self.thread_id().and_then(|t| state.threads.get(&t)).and_then(|t| t.project).or(self.project);
        shown_providers(&state.providers, &state.agent_prefs.prefs, project, &self.config)
    }

    fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Opens the picker on the current agent, with the current model
    /// highlighted and an empty search, focused.
    pub(super) fn open_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let providers = self.picker_providers(cx);
        let rail = providers
            .iter()
            .find(|p| p.serves(&self.config))
            .map(|p| Rail::Instance(p.instance_id().to_owned()))
            .unwrap_or(Rail::Favourites);
        // An `@` or `/` list (or the stash) closes first: they never stack.
        self.close_popups_for(super::Popup::ModelPicker, cx);
        let picker = &mut self.model_picker;
        picker.open = true;
        picker.rail = rail;
        picker.show_older = false;
        // The popover gives the search field focus as it opens
        // (`track_focus`), so typing and the arrow keys reach it.
        picker.search.update(cx, |search, cx| search.set_value("", window, cx));
        self.highlight_current(cx);
        self.load_rail_accounts(cx);
        cx.notify();
    }

    /// Highlights the current model when it is among the rows shown, else
    /// the first row.
    fn highlight_current(&mut self, cx: &mut Context<Self>) {
        let providers = self.picker_providers(cx);
        let favourites = crate::prefs::get(cx).favourite_models.clone();
        let query = self.model_picker.search.read(cx).value().trim().to_owned();
        let rows = rows(&providers, &favourites, &query, &self.model_picker.rail, &self.config, self.model_picker.show_older);
        let current = rows.iter().position(|(p, m)| is_current(&self.config, p, m)).unwrap_or(0);
        self.model_picker.selected = current;
        self.model_picker.scroll.scroll_to_item(row_child_index(current));
    }

    /// Picks the highlighted model of the rows shown.
    fn pick_selected_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.model_picker.search.read(cx).value().trim().to_owned();
        let providers = self.picker_providers(cx);
        let favourites = crate::prefs::get(cx).favourite_models.clone();
        let rows = rows(&providers, &favourites, &query, &self.model_picker.rail, &self.config, self.model_picker.show_older);
        if let Some((provider, model)) = rows.get(self.model_picker.selected) {
            let (kind, instance, slug) = (provider.kind, instance_of(provider), model.slug.clone());
            self.choose_model(kind, instance, slug, cx);
            self.model_picker.open = false;
            self.focus_input(window, cx);
        }
    }

    /// Picking a model picks the provider instance that serves it (a
    /// runtime, or a second account of it).
    fn choose_model(&mut self, kind: ProviderKind, instance: String, slug: String, cx: &mut Context<Self>) {
        self.update_config(
            |c| {
                if c.provider != kind || c.instance != instance {
                    c.options.clear();
                }
                c.provider = kind;
                c.instance = instance;
                c.model = slug;
            },
            cx,
        );
    }

    fn move_model_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let query = self.model_picker.search.read(cx).value().trim().to_owned();
        let favourites = crate::prefs::get(cx).favourite_models.clone();
        let picker = &self.model_picker;
        let count = rows(&self.picker_providers(cx), &favourites, &query, &picker.rail, &self.config, picker.show_older).len();
        if count > 0 {
            let next = (self.model_picker.selected as isize + delta).rem_euclid(count as isize) as usize;
            self.model_picker.selected = next;
            self.model_picker.scroll.scroll_to_item(row_child_index(next));
            cx.notify();
        }
    }

    /// Steps the rail: the starred models, then each agent.
    fn step_rail(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rails = rails(&self.picker_providers(cx));
        let at = rails.iter().position(|r| *r == self.model_picker.rail).unwrap_or(0) as isize;
        self.set_rail(rails[(at + delta).rem_euclid(rails.len() as isize) as usize].clone(), cx);
    }

    fn set_rail(&mut self, rail: Rail, cx: &mut Context<Self>) {
        self.model_picker.rail = rail;
        self.model_picker.show_older = false;
        self.highlight_current(cx);
        self.load_rail_accounts(cx);
        cx.notify();
    }

    /// Shows or hides the rail's agent's older models.
    fn toggle_older(&mut self, cx: &mut Context<Self>) {
        self.model_picker.show_older = !self.model_picker.show_older;
        cx.notify();
    }

    /// Picks row `ix` of the rows shown (Ctrl+1…9).
    fn pick_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.model_picker.search.read(cx).value().trim().to_owned();
        let favourites = crate::prefs::get(cx).favourite_models.clone();
        let picker = &self.model_picker;
        let count = rows(&self.picker_providers(cx), &favourites, &query, &picker.rail, &self.config, picker.show_older).len();
        if ix < count {
            self.model_picker.selected = ix;
            self.pick_selected_model(window, cx);
        }
    }
    /// The accounts of the agent on the rail (none for the starred models).
    fn load_rail_accounts(&mut self, cx: &mut Context<Self>) {
        let instance = match &self.model_picker.rail {
            Rail::Instance(id) => Some(id.clone()),
            Rail::Favourites => None,
        };
        self.load_accounts(instance, cx);
    }

    fn toggle_favourite(instance: String, model: String, cx: &mut App) {
        crate::prefs::update(cx, move |prefs| {
            let favourite = FavouriteModel { instance, model };
            match prefs.favourite_models.iter().position(|f| *f == favourite) {
                Some(at) => {
                    prefs.favourite_models.remove(at);
                }
                None => prefs.favourite_models.push(favourite),
            }
        });
    }

    /// Steps the model's reasoning effort round, past the last back to the
    /// first.
    pub(super) fn cycle_effort(&mut self, cx: &mut Context<Self>) {
        self.step_effort(1, true, cx);
    }

    /// Moves the reasoning effort `delta` steps along the choices as the
    /// picker shows them; `wrap` goes round, else it stops at the ends.
    pub(super) fn step_effort(&mut self, delta: isize, wrap: bool, cx: &mut Context<Self>) {
        let providers = self.picker_providers(cx);
        let Some(model) = selected_model(&self.config, &providers) else { return };
        let Some((option, choices)) = effort_option(model) else { return };
        let current = chosen(&self.config, option);
        // The cycle goes through every choice; up and down only through
        // the levels: a "Default" choice (Claude's) names no level, so
        // stepping from it starts at the middle one.
        let ladder: Vec<&OptionChoice> =
            choices.iter().filter(|c| wrap || c.id != DEFAULT_CHOICE).collect();
        let at = ladder.iter().position(|c| OptionSetting::Choice(c.id.clone()) == current);
        let Some(next) = step(at, ladder.len(), delta, wrap) else { return };
        let (id, next) = (option.id.clone(), ladder[next].id.clone());
        self.update_config(|c| set_option(c, id, OptionSetting::Choice(next)), cx);
    }
}

/// The model's effort option and its choices, when it has one.
fn effort_option(model: &ModelInfo) -> Option<(&OptionDescriptor, &Vec<OptionChoice>)> {
    model.options.iter().find_map(|o| match &o.kind {
        OptionKind::Select { choices } if is_effort(o) && !choices.is_empty() => Some((o, choices)),
        _ => None,
    })
}

fn is_effort(option: &OptionDescriptor) -> bool {
    option.id.to_lowercase().contains("effort")
}

/// The id of a choice that leaves the option to the agent ("Default").
const DEFAULT_CHOICE: &str = "default";

/// The index `delta` steps from `at` among `len` choices. `at` is `None`
/// when the current choice is not among them: the cycle then starts at the
/// first, and up or down step from the middle one. `None` when it does not
/// move.
fn step(at: Option<usize>, len: usize, delta: isize, wrap: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let len = len as isize;
    let next = match (at, wrap) {
        (Some(at), true) => (at as isize + delta).rem_euclid(len),
        (None, true) => (delta - 1).rem_euclid(len),
        (Some(at), false) => (at as isize + delta).clamp(0, len - 1),
        (None, false) => ((len - 1) / 2 + delta).clamp(0, len - 1),
    };
    (Some(next as usize) != at).then_some(next as usize)
}

/// [`Composer::picker_providers`] for given preferences.
fn shown_providers(providers: &[ProviderInfo], prefs: &AgentPrefs, project: Option<ProjectId>, config: &ThreadConfig) -> Vec<ProviderInfo> {
    providers
        .iter()
        .filter(|p| p.serves(config) || prefs.provider_enabled(project, p.instance_id()))
        .map(|p| {
            let mut models = crate::settings::agent_prefs::arranged_models(p, prefs);
            models.retain(|m| !crate::settings::agent_prefs::model_hidden(prefs, p.instance_id(), &m.slug) || is_current(config, p, m));
            ProviderInfo { models, ..p.clone() }
        })
        .collect()
}

/// The rail's entries: the starred models, then each agent once.
fn rails(providers: &[ProviderInfo]) -> Vec<Rail> {
    let mut out = vec![Rail::Favourites];
    for provider in providers {
        let rail = Rail::Instance(provider.instance_id().to_owned());
        if !out.contains(&rail) {
            out.push(rail);
        }
    }
    out
}

/// The rows the picker lists: search results across agents while there is
/// a query, else the rail's choice. An agent's older models come last, and
/// only with `show_older` unless starred or in use.
fn rows<'a>(
    providers: &'a [ProviderInfo],
    favourites: &[FavouriteModel],
    query: &str,
    rail: &Rail,
    config: &ThreadConfig,
    show_older: bool,
) -> Vec<(&'a ProviderInfo, &'a ModelInfo)> {
    if !query.is_empty() {
        return filtered(providers, query);
    }
    match rail {
        Rail::Favourites => favourites
            .iter()
            .filter_map(|f| {
                let provider = providers.iter().find(|p| p.instance_id() == f.instance)?;
                Some((provider, provider.models.iter().find(|m| m.slug == f.model)?))
            })
            .collect(),
        Rail::Instance(id) => {
            let (current, older) = split_older(providers, favourites, id, config);
            if show_older { current.into_iter().chain(older).collect() } else { current }
        }
    }
}

/// One row of the list: a model and the agent that serves it.
type Row<'a> = (&'a ProviderInfo, &'a ModelInfo);

/// An agent's models, split into the ones listed first and the older ones
/// behind "Show more". A starred or in-use older model stays in front.
fn split_older<'a>(
    providers: &'a [ProviderInfo],
    favourites: &[FavouriteModel],
    instance: &str,
    config: &ThreadConfig,
) -> (Vec<Row<'a>>, Vec<Row<'a>>) {
    providers.iter().filter(|p| p.instance_id() == instance).flat_map(|p| p.models.iter().map(move |m| (p, m))).partition(|(p, m)| {
        let starred = favourites.iter().any(|f| f.instance == p.instance_id() && f.model == m.slug);
        !model_is_legacy(p.kind, &m.slug) || starred || is_current(config, p, m)
    })
}

/// How many older models "Show more" holds for the rail's agent.
fn older_count(providers: &[ProviderInfo], favourites: &[FavouriteModel], query: &str, rail: &Rail, config: &ThreadConfig) -> usize {
    match rail {
        Rail::Instance(id) if query.is_empty() => split_older(providers, favourites, id, config).1.len(),
        _ => 0,
    }
}

/// Models matching `query` across agents, best match first.
fn filtered<'a>(providers: &'a [ProviderInfo], query: &str) -> Vec<(&'a ProviderInfo, &'a ModelInfo)> {
    let all = providers.iter().flat_map(|p| p.models.iter().map(move |m| (p, m)));
    if query.is_empty() {
        return all.collect();
    }
    let scored = all.filter_map(|(p, m)| {
        let haystack = format!("{} {} {}", m.name, m.slug, p.display_name());
        fuzzy::score(query, &haystack)
            // Descriptions match words, not scattered letters.
            .or_else(|| m.description.as_deref().filter(|d| d.to_lowercase().contains(&query.to_lowercase())).map(|_| -200))
            .map(|s| (s, (p, m)))
    });
    fuzzy::top(scored, 200)
}

/// Rows are the list's children after its heading, one each: the row's
/// child index, for scrolling it into view.
fn row_child_index(row: usize) -> usize {
    row + 1
}

fn is_current(config: &ThreadConfig, provider: &ProviderInfo, model: &ModelInfo) -> bool {
    provider.serves(config)
        && (same_model(provider.kind, &config.model, &model.slug) || (config.model.is_empty() && model.is_default))
}

/// The `instance` a config stores for a provider entry: empty for the
/// built-in instance of a runtime.
fn instance_of(provider: &ProviderInfo) -> String {
    if provider.instance_id() == provider.kind.id() { String::new() } else { provider.instance_id().to_owned() }
}

pub(super) fn selected_model<'a>(config: &ThreadConfig, providers: &'a [ProviderInfo]) -> Option<&'a ModelInfo> {
    ui::listed_model(config, providers)
}

fn chosen(config: &ThreadConfig, option: &OptionDescriptor) -> OptionSetting {
    config.options.iter().find(|v| v.id == option.id).map(|v| v.value.clone()).unwrap_or_else(|| option.default_setting())
}

fn set_option(config: &mut ThreadConfig, id: String, value: OptionSetting) {
    match config.options.iter_mut().find(|o| o.id == id) {
        Some(slot) => slot.value = value,
        None => config.options.push(OptionValue { id, value }),
    }
}

/// The current model and its non-default options, read from the provider's
/// catalog: ("Opus 5.5", "High").
fn model_summary(config: &ThreadConfig, providers: &[ProviderInfo], effort: EffortDisplay) -> (String, Option<String>) {
    let name = ui::model_label(config, providers);
    let Some(model) = selected_model(config, providers) else { return (name, None) };
    let mut extras = Vec::new();
    // The speed is in the name already ("Opus 5.5 · Fast").
    let speed = speed_of(config, model).is_some();
    for option in &model.options {
        let id = option.id.to_ascii_lowercase();
        if speed && (id.contains("fast") || id.contains("tier") || id.contains("speed")) {
            continue;
        }
        match (&option.kind, chosen(config, option)) {
            (OptionKind::Select { choices }, OptionSetting::Choice(id)) if id != DEFAULT_CHOICE => {
                if let Some(ix) = choices.iter().position(|c| c.id == id) {
                    // Settings › Chat › Effort: its name, or bars.
                    extras.push(match effort {
                        EffortDisplay::Bars if is_effort(option) => effort_bars(ix, choices.len()),
                        _ => choices[ix].label.clone(),
                    });
                }
            }
            (OptionKind::Toggle { default }, OptionSetting::Toggle(on)) if on != *default && on => {
                extras.push(option.label.clone());
            }
            _ => {}
        }
    }
    (name, (!extras.is_empty()).then(|| extras.join(" · ")))
}

/// The effort at `ix` of `count` levels as bars that rise to it, the
/// levels above it flat: "▂▄▆▁" is the third of four.
fn effort_bars(ix: usize, count: usize) -> String {
    const RISING: [char; 7] = ['▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let count = count.clamp(1, RISING.len());
    (0..count)
        .map(|k| if k <= ix { RISING[k * (RISING.len() - 1) / (count - 1).max(1)] } else { '▁' })
        .collect()
}

/// A model's name as people read it, and whether its agent marked it
/// unavailable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ShownName {
    pub name: String,
    pub unavailable: bool,
}

/// The name to show for a catalog name. Agents mark a model the account
/// cannot use by appending "(Unavailable)" to its name, and name one they
/// do not know by its raw id ("claude-opus-4-5"): the marker becomes a
/// state, and a raw id a name ("Opus 4.5").
pub(super) fn shown_name(raw: &str) -> ShownName {
    let trimmed = raw.trim();
    let (base, unavailable) = match trimmed.rfind('(') {
        Some(at) if trimmed[at..].eq_ignore_ascii_case("(unavailable)") => (trimmed[..at].trim_end(), true),
        _ => (trimmed, false),
    };
    let name = if looks_like_id(base) { pretty_model_id(base) } else { base.to_owned() };
    ShownName { name, unavailable }
}

/// A raw model id: one lowercase word of letters, digits, dots and
/// hyphens, with at least one hyphen ("claude-opus-4-5", "gpt-5-codex").
fn looks_like_id(name: &str) -> bool {
    name.contains('-')
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_'))
}

/// "claude-opus-4-5-20251101" → "Opus 4.5"; "gpt-5-codex" → "GPT 5 Codex".
/// The vendor prefix and a trailing date go; version numbers join with dots.
fn pretty_model_id(id: &str) -> String {
    let mut parts: Vec<&str> = id.split(['-', '_']).filter(|p| !p.is_empty()).collect();
    if parts.len() > 1 && parts[0] == "claude" {
        parts.remove(0);
    }
    if parts.len() > 1 && parts.last().is_some_and(|p| p.len() == 8 && p.chars().all(|c| c.is_ascii_digit())) {
        parts.pop();
    }
    let mut words: Vec<String> = Vec::new();
    let mut previous_number = false;
    for part in parts {
        let number = part.chars().all(|c| c.is_ascii_digit() || c == '.');
        if number && previous_number {
            if let Some(last) = words.last_mut() {
                last.push('.');
                last.push_str(part);
            }
        } else if part == "gpt" {
            words.push("GPT".to_owned());
        } else {
            let mut chars = part.chars();
            words.push(chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default());
        }
        previous_number = number;
    }
    words.join(" ")
}

/// The config names a model its agent's catalog does not list (retired, or
/// from another account), once the catalog has arrived.
fn not_listed(config: &ThreadConfig, providers: &[ProviderInfo]) -> bool {
    let Some(provider) = providers.iter().find(|p| p.serves(config)) else { return false };
    !config.model.is_empty() && !provider.models.is_empty() && !provider.models.iter().any(|m| m.slug == config.model)
}

/// Why an agent cannot be picked right now, if it cannot.
fn unavailable(provider: &ProviderInfo) -> Option<&'static str> {
    if provider.message.as_deref() == Some("Checking…") {
        None
    } else if !provider.installed {
        Some("Not installed")
    } else if provider.signed_in == Some(false) {
        Some("Signed out")
    } else {
        None
    }
}

/// The picker: the agents' rail on the left; on the right a search field,
/// the rows at a fixed height, then the selected model's options.
fn render_menu(
    providers: &[ProviderInfo],
    favourites: &[FavouriteModel],
    config: &ThreadConfig,
    view: &MenuView,
    this: &WeakEntity<Composer>,
    cx: &mut App,
) -> Div {
    let theme = cx.theme().clone();
    let query = view.query.as_str();
    let rows = rows(providers, favourites, query, &view.rail, config, view.show_older);
    let older = older_count(providers, favourites, query, &view.rail, config);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    // The rail's agent, when it can't run now.
    let blocked = match (&view.rail, query.is_empty()) {
        (Rail::Instance(id), true) => providers.iter().find(|p| p.instance_id() == id).filter(|p| unavailable(p).is_some()),
        _ => None,
    };
    let highlighted = (!rows.is_empty()).then(|| view.selected.min(rows.len() - 1));
    // Search results and starred models mix agents: each row says whose.
    let mixed = !query.is_empty() || view.rail == Rail::Favourites;

    // The heading: what the list holds.
    let heading: AnyElement = match (&view.rail, query.is_empty()) {
        (_, false) => list_heading(format!("Every agent · “{query}”"), None, cx),
        (Rail::Favourites, true) => list_heading("Starred models".into(), None, cx),
        (Rail::Instance(id), true) => match providers.iter().find(|p| p.instance_id() == id) {
            Some(p) => list_heading(p.display_name().to_owned(), unavailable(p).map(|why| unavailable_badge(why, cx)), cx),
            None => list_heading("Models".into(), None, cx),
        },
    };
    let mut list = v_flex().id("model-list").h(rems(18.)).overflow_y_scroll().track_scroll(&view.scroll).gap_0p5().child(heading);
    for (ix, (provider, model)) in rows.iter().enumerate() {
        let current = is_current(config, provider, model);
        let is_highlighted = highlighted == Some(ix);
        let favourite = FavouriteModel { instance: provider.instance_id().to_owned(), model: model.slug.clone() };
        let starred = favourites.contains(&favourite);
        let (kind, instance, slug, pick) = (provider.kind, instance_of(provider), model.slug.clone(), this.clone());
        let row_id = SharedString::from(format!("model-{}-{}", provider.instance_id(), model.slug));
        let new = model_is_new(provider.kind, &model.slug, now);
        let jump = jump_key(ix);
        let star = {
            let (instance, model) = (favourite.instance.clone(), favourite.model.clone());
            Button::new(SharedString::from(format!("star-{row_id}")))
                .ghost()
                .xsmall()
                .icon(Icon::new(Lucide::Star).when(starred, |i| i.text_color(theme.warning)))
                .tooltip(if starred { "Unstar" } else { "Star it to keep it under ★ on the left" })
                .accessibility_label(if starred { "Unstar this model" } else { "Star this model" })
                // Starring is not picking: the row under it keeps the click.
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    Composer::toggle_favourite(instance.clone(), model.clone(), cx)
                })
        };
        list = list.child(
            h_flex()
                .id(row_id)
                .group("model-row")
                .px_2()
                .py_1p5()
                .gap_2()
                .rounded(theme.radius)
                .cursor_default()
                .when(is_highlighted, |el| el.bg(theme.accent).text_color(theme.accent_foreground))
                .when(!is_highlighted, |el| el.hover(|s| s.bg(theme.muted)))
                .on_click(move |_, window, cx| {
                    let (instance, slug) = (instance.clone(), slug.clone());
                    let _ = pick.update(cx, |this, cx| {
                        this.choose_model(kind, instance, slug, cx);
                        this.model_picker.open = false;
                        this.focus_input(window, cx);
                    });
                })
                .when(mixed, |el| el.child(ui::provider_icon(provider.kind, cx).xsmall()))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child({
                            let shown = shown_name(&model.name);
                            h_flex()
                                .gap_1p5()
                                .min_w_0()
                                .child(div().text_sm().truncate().child(shown.name))
                                .when(shown.unavailable, |el| {
                                    el.child(
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .text_color(if is_highlighted {
                                                theme.accent_foreground.opacity(0.75)
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .child("Unavailable"),
                                    )
                                })
                                .when(new, |el| el.child(badge("New", theme.primary)))
                        })
                        .when_some(model.description.clone(), |el, d| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(if is_highlighted { theme.accent_foreground.opacity(0.75) } else { theme.muted_foreground })
                                    .truncate()
                                    .child(d),
                            )
                        }),
                )
                // The star shows on starred rows, the highlighted one and
                // under the pointer.
                .child(
                    div()
                        .when(!starred && !is_highlighted, |el| el.opacity(0.).group_hover("model-row", |s| s.opacity(1.)))
                        .child(star),
                )
                .child(
                    div()
                        .w_4()
                        .when(current, |el| el.child(Icon::new(IconName::Check).xsmall().text_color(theme.primary))),
                )
                .when_some(jump, |el, key| el.child(div().flex_none().opacity(0.7).child(Kbd::new(key).appearance(false)))),
        );
    }
    if older > 0 {
        let this = this.clone();
        list = list.child(
            h_flex()
                .id("model-older")
                .px_2()
                .py_1()
                .gap_1()
                .rounded(theme.radius)
                .text_sm()
                .text_color(theme.muted_foreground)
                .cursor_default()
                .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.toggle_older(cx));
                })
                .child(Icon::new(if view.show_older { IconName::ChevronUp } else { IconName::ChevronDown }).xsmall())
                .child(if view.show_older { "Show less".to_owned() } else { format!("Show more ({older} older)") }),
        );
    }
    if let Some(provider) = blocked {
        let name = provider.display_name().to_owned();
        list = list.child(
            div().px_2().py_1().child(
                Button::new("model-setup")
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::Settings))
                    .label(format!("Set up {name}"))
                    .on_click(|_, window, cx| crate::settings::open_at("Agents", window, cx)),
            ),
        );
    }
    if rows.is_empty() {
        let note: String = match (&view.rail, query.is_empty()) {
            (_, false) => format!("No models match “{query}”"),
            (Rail::Favourites, true) => "No starred models yet. Star one (☆ on its row) to keep it here, for every agent.".into(),
            (Rail::Instance(id), true) => providers
                .iter()
                .find(|p| p.instance_id() == id)
                .and_then(|p| p.message.clone())
                .unwrap_or_else(|| "This agent hasn’t listed its models yet.".into()),
        };
        list = list.child(div().px_2().py_2().text_sm().text_color(theme.muted_foreground).whitespace_normal().child(note));
    }

    // A search spans every agent: no rail entry is the one shown.
    let rail = render_rail(providers, (query.is_empty()).then_some(&view.rail), this, cx);
    let (up, down, keys) = (this.clone(), this.clone(), this.clone());
    let visible = rows.len();
    let mut pane = v_flex()
        .w(rems(22.))
        .min_w_0()
        .child(div().p_1().child(Input::new(&view.search).small().prefix(Icon::new(IconName::Search).xsmall())))
        .child(list);
    if let Some(accounts) = view.accounts.as_ref().filter(|_| query.is_empty()) {
        pane = pane.child(div().my_1().h_px().bg(theme.border)).child(super::accounts::render(accounts, this, cx));
    }
    h_flex()
        .items_start()
        .key_context("ModelPicker")
        .capture_action(move |_: &MoveUp, _, cx| {
            let _ = up.update(cx, |this, cx| this.move_model_selection(-1, cx));
            cx.stop_propagation();
        })
        .capture_action(move |_: &MoveDown, _, cx| {
            let _ = down.update(cx, |this, cx| this.move_model_selection(1, cx));
            cx.stop_propagation();
        })
        // Ctrl+Shift+↑↓ (Cmd on macOS) step along the rail, before the
        // search field reads them as selection keys.
        .capture_key_down(move |event: &KeyDownEvent, window, cx| {
            let stroke = &event.keystroke;
            let secondary = stroke.modifiers.secondary(cx);
            // Ctrl+1…9 (Cmd on macOS) pick one of the first nine rows.
            if secondary && !stroke.modifiers.shift && !stroke.modifiers.alt
                && let Some(n) = stroke.key.parse::<usize>().ok().filter(|n| (1..=9).contains(n) && *n <= visible)
            {
                let _ = keys.update(cx, |this, cx| this.pick_row(n - 1, window, cx));
                cx.stop_propagation();
                return;
            }
            let delta = match stroke.key.as_str() {
                "up" if secondary && stroke.modifiers.shift => -1,
                "down" if secondary && stroke.modifiers.shift => 1,
                _ => return,
            };
            let _ = keys.update(cx, |this, cx| this.step_rail(delta, cx));
            cx.stop_propagation();
        })
        .child(rail)
        .child(pane)
        .when_some(options_column(config, providers, view.ultrathink_typed, this, cx), |el, col| el.child(col))
}

/// The model's options, in a column of their own beside the list: each
/// choice on its own row (the effort levels first), then the switches. It
/// stays while searching, so the picker keeps its size.
fn options_column(
    config: &ThreadConfig,
    providers: &[ProviderInfo],
    ultrathink_typed: bool,
    this: &WeakEntity<Composer>,
    cx: &mut App,
) -> Option<Stateful<Div>> {
    let model = selected_model(config, providers).filter(|m| !m.options.is_empty())?;
    let theme = cx.theme().clone();
    let (selects, toggles): (Vec<&OptionDescriptor>, Vec<&OptionDescriptor>) =
        model.options.iter().partition(|o| matches!(o.kind, OptionKind::Select { .. }));
    let mut column = v_flex().id("model-options").w(rems(11.)).flex_none().self_stretch().overflow_y_scroll().p_1().gap_1().border_l_1().border_color(theme.border);
    for option in &selects {
        column = column.child(render_option(option, config, this, cx));
        if ultrathink_typed && is_effort(option) {
            column = column.child(div().px_2().text_xs().text_color(theme.muted_foreground).whitespace_normal().child(ULTRATHINK_IN_BODY_NOTE));
        }
    }
    if !toggles.is_empty() {
        if !selects.is_empty() {
            column = column.child(div().mx_2().h_px().bg(theme.border));
        }
        for option in &toggles {
            column = column.child(render_option(option, config, this, cx));
        }
    }
    Some(column)
}

/// The rail: starred models, then one button per agent.
fn render_rail(providers: &[ProviderInfo], picked: Option<&Rail>, this: &WeakEntity<Composer>, cx: &mut App) -> Div {
    let theme = cx.theme().clone();
    let mut rail = v_flex().gap_1().p_1().mr_1().border_r_1().border_color(theme.border).self_stretch();
    for entry in rails(providers) {
        let (id, icon, tooltip, dim): (SharedString, Icon, String, bool) = match &entry {
            Rail::Favourites => ("rail-starred".into(), Icon::new(Lucide::Star), "Starred models".into(), false),
            Rail::Instance(instance) => {
                let Some(provider) = providers.iter().find(|p| p.instance_id() == instance) else { continue };
                let why = unavailable(provider);
                let tooltip = match why {
                    Some(why) => format!("{} · {why}", provider.display_name()),
                    None => provider.display_name().to_owned(),
                };
                (format!("rail-{instance}").into(), ui::provider_icon(provider.kind, cx), tooltip, why.is_some())
            }
        };
        let this = this.clone();
        let selected = picked == Some(&entry);
        rail = rail.child(
            div().when(dim, |el| el.opacity(0.55)).child(
                // A 26px button draws its icon at about 20px: an agent's
                // mark reads at a glance.
                Button::new(id)
                    .ghost()
                    .with_size(px(26.))
                    .icon(icon)
                    .selected(selected)
                    .tooltip(tooltip.clone())
                    .accessibility_label(tooltip)
                    .on_click(move |_, _, cx| {
                        let entry = entry.clone();
                        let _ = this.update(cx, |this, cx| this.set_rail(entry, cx));
                    }),
            ),
        );
    }
    rail
}

/// A small outlined label beside a model or an agent ("New",
/// "Unavailable").
fn badge(text: &'static str, color: Hsla) -> Div {
    div()
        .flex_none()
        .px_1()
        .rounded_sm()
        .border_1()
        .border_color(color.opacity(0.4))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(text)
}

/// "Unavailable" with why (not installed, signed out) in its tooltip.
fn unavailable_badge(why: &'static str, cx: &App) -> AnyElement {
    let color = cx.theme().warning;
    badge("Unavailable", color)
        .id("model-unavailable")
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(why).build(window, cx))
        .into_any_element()
}

/// The jump key of row `ix`: Ctrl+1…9 (Cmd on macOS) for the first nine.
fn jump_key(ix: usize) -> Option<Keystroke> {
    const MAC: [&str; 9] = ["cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9"];
    const OTHER: [&str; 9] = ["ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8", "ctrl-9"];
    let keys = if cfg!(target_os = "macos") { MAC } else { OTHER };
    Keystroke::parse(keys.get(ix)?).ok()
}

fn list_heading(title: String, note: Option<AnyElement>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .px_2()
        .pt_1()
        .pb_0p5()
        .gap_2()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground)
        .child(div().flex_1().min_w_0().truncate().child(title))
        .when_some(note, |el, note| el.child(note))
        .into_any_element()
}

fn render_option(option: &OptionDescriptor, config: &ThreadConfig, this: &WeakEntity<Composer>, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let current = chosen(config, option);
    let option_id = option.id.clone();
    match &option.kind {
        OptionKind::Select { choices } => {
            // The effort heading names its keys: down and up.
            let keys = is_effort(option).then(|| {
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .children(ui::keycaps(&super::DecreaseEffort, cx))
                    .children(ui::keycaps(&super::IncreaseEffort, cx))
            });
            let mut group = v_flex()
                .gap_0p5()
                .child(
                    h_flex()
                        .px_2()
                        .pt_1()
                        .pb_0p5()
                        .gap_2()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(div().flex_1().min_w_0().truncate().child(option.label.clone()))
                        .when_some(keys, |el, keys| el.child(keys)),
                );
            for choice in choices {
                let selected = current == OptionSetting::Choice(choice.id.clone());
                // A choice called Default needs no marker saying so.
                let marked_default = choice.is_default && !choice.label.eq_ignore_ascii_case("default");
                let (this, option_id, id) = (this.clone(), option_id.clone(), choice.id.clone());
                group = group.child(
                    h_flex()
                        .id(SharedString::from(format!("choice-{}-{}", option.id, choice.id)))
                        .h_7()
                        .px_2()
                        .gap_2()
                        .rounded(theme.radius)
                        .text_sm()
                        .cursor_default()
                        .hover(|s| s.bg(theme.muted))
                        .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                        .when_some(choice.description.clone(), |el, d| {
                            el.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(d.clone()).build(window, cx))
                        })
                        .on_click(move |_, _, cx| {
                            let (option_id, id) = (option_id.clone(), id.clone());
                            let _ = this.update(cx, |this, cx| {
                                this.update_config(|c| set_option(c, option_id, OptionSetting::Choice(id)), cx)
                            });
                        })
                        .child(div().flex_1().min_w_0().truncate().child(choice.label.clone()))
                        .when(marked_default && !selected, |el| {
                            el.child(div().flex_none().text_xs().text_color(theme.muted_foreground).child("Default"))
                        })
                        .when(selected, |el| el.child(Icon::new(IconName::Check).xsmall().text_color(theme.primary))),
                );
            }
            group.into_any_element()
        }
        OptionKind::Toggle { .. } => {
            let on = current == OptionSetting::Toggle(true);
            let this = this.clone();
            h_flex()
                .h_8()
                .px_2()
                .gap_2()
                .child(
                    div()
                        .id(SharedString::from(format!("toggle-label-{}", option.id)))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(option.label.clone())
                        // The column is narrow: what it does shows on hover.
                        .when_some(option.description.clone(), |el, d| {
                            el.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(d.clone()).build(window, cx))
                        }),
                )
                .child(Switch::new(SharedString::from(format!("switch-{}", option.id))).small().accessibility_label(option.label.clone()).checked(on).on_click(
                    move |checked: &bool, _, cx| {
                        let (option_id, checked) = (option_id.clone(), *checked);
                        let _ = this.update(cx, |this, cx| {
                            this.update_config(|c| set_option(c, option_id, OptionSetting::Toggle(checked)), cx)
                        });
                    },
                ))
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::{ModelInfo, ProviderInfo, ProviderKind};

    use orbit_proto::ThreadConfig;

    use super::{Rail, ShownName, filtered, older_count, rails, rows, shown_name, shown_providers, step};
    use orbit_proto::{AgentPrefs, ProjectId};
    use crate::prefs::FavouriteModel;

    #[test]
    fn a_raw_id_or_an_unavailable_marker_reads_as_a_name_and_a_state() {
        let shown = |name: &str, unavailable: bool| ShownName { name: name.into(), unavailable };
        assert_eq!(shown_name("claude-opus-4-5 (Unavailable)"), shown("Opus 4.5", true));
        assert_eq!(shown_name("claude-sonnet-4-5-20250929"), shown("Sonnet 4.5", false));
        assert_eq!(shown_name("gpt-5.1-codex-mini"), shown("GPT 5.1 Codex Mini", false));
        assert_eq!(shown_name("Opus 5.5"), shown("Opus 5.5", false), "a catalog name stays as it is");
        assert_eq!(shown_name("Opus 5.5 (unavailable)"), shown("Opus 5.5", true));
        assert_eq!(shown_name("o3"), shown("o3", false), "one word is not an id to rewrite");
    }

    fn model(slug: &str, name: &str) -> ModelInfo {
        ModelInfo { slug: slug.into(), name: name.into(), description: None, context_window: 0, is_default: false, options: vec![] }
    }

    fn providers() -> Vec<ProviderInfo> {
        vec![
            ProviderInfo { kind: ProviderKind::Claude, models: vec![model("opus", "Opus 5.5"), model("haiku", "Haiku 5.5")], ..Default::default() },
            ProviderInfo { kind: ProviderKind::Codex, models: vec![model("gpt-6", "GPT-6 Astra")], ..Default::default() },
        ]
    }

    #[test]
    fn hidden_models_and_agents_off_for_the_project_leave_the_picker() {
        let providers = providers();
        let project = ProjectId(4);
        let mut prefs = AgentPrefs::default();
        let claude = providers[0].instance_id().to_owned();
        let first = providers[0].models[0].slug.clone();
        let second = providers[0].models[1].slug.clone();
        prefs.model_prefs_mut(&claude).hidden = vec![first.clone()];
        prefs.model_prefs_mut(&claude).order = vec![second.clone()];
        prefs.project_mut(project).disabled_providers = vec![providers[1].instance_id().to_owned()];
        let on_codex = ThreadConfig { provider: providers[1].kind, ..Default::default() };
        let shown = shown_providers(&providers, &prefs, Some(project), &ThreadConfig { model: second.clone(), ..Default::default() });
        assert_eq!(shown.len(), 1, "the agent switched off here is left out");
        assert_eq!(shown[0].models.iter().map(|m| m.slug.clone()).collect::<Vec<_>>(), std::slice::from_ref(&second));
        let in_use = shown_providers(&providers, &prefs, Some(project), &ThreadConfig { model: first.clone(), ..Default::default() });
        assert!(in_use[0].models.iter().any(|m| m.slug == first), "the model in use stays");
        assert_eq!(shown_providers(&providers, &prefs, Some(project), &on_codex).len(), 2, "the thread's own agent stays");
        assert_eq!(shown_providers(&providers, &prefs, None, &on_codex).len(), 2);
    }

    #[test]
    fn search_spans_agents_and_ranks_names_first() {
        let providers = providers();
        assert_eq!(filtered(&providers, "").len(), 3);
        let names = |q: &str| filtered(&providers, q).into_iter().map(|(_, m)| m.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("haiku"), vec!["Haiku 5.5"]);
        assert_eq!(names("codex"), vec!["GPT-6 Astra"], "the agent's name finds its models");
        assert!(names("zzz").is_empty());
    }

    #[test]
    fn the_rail_picks_an_agent_or_the_starred_models_and_search_spans_them_all() {
        let providers = providers();
        assert_eq!(rails(&providers), vec![Rail::Favourites, Rail::Instance("claude".into()), Rail::Instance("codex".into())]);
        let names = |favourites: &[FavouriteModel], query: &str, rail: &Rail| {
            rows(&providers, favourites, query, rail, &ThreadConfig::default(), false).into_iter().map(|(_, m)| m.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(&[], "", &Rail::Instance("codex".into())), vec!["GPT-6 Astra"]);
        assert_eq!(names(&[], "", &Rail::Instance("claude".into())), vec!["Opus 5.5", "Haiku 5.5"]);
        // Starred models keep the order they were starred in; ones an agent
        // no longer lists drop out.
        let starred = [
            FavouriteModel { instance: "codex".into(), model: "gpt-6".into() },
            FavouriteModel { instance: "claude".into(), model: "haiku".into() },
            FavouriteModel { instance: "claude".into(), model: "retired".into() },
        ];
        assert_eq!(names(&starred, "", &Rail::Favourites), vec!["GPT-6 Astra", "Haiku 5.5"]);
        // A query searches every agent whatever the rail shows.
        assert_eq!(names(&starred, "opus", &Rail::Instance("codex".into())), vec!["Opus 5.5"]);
    }

    #[test]
    fn older_models_wait_behind_show_more_unless_starred_or_in_use() {
        let providers = vec![ProviderInfo {
            kind: ProviderKind::Claude,
            models: vec![model("opus", "Opus 5.5"), model("claude-opus-4-6", "Opus 4.6"), model("claude-haiku-4-5", "Haiku 4.5")],
            ..Default::default()
        }];
        let rail = Rail::Instance("claude".into());
        let names = |config: &ThreadConfig, favourites: &[FavouriteModel], older: bool| {
            rows(&providers, favourites, "", &rail, config, older).into_iter().map(|(_, m)| m.name.clone()).collect::<Vec<_>>()
        };
        let config = ThreadConfig::default();
        assert_eq!(names(&config, &[], false), vec!["Opus 5.5"]);
        assert_eq!(older_count(&providers, &[], "", &rail, &config), 2);
        assert_eq!(names(&config, &[], true), vec!["Opus 5.5", "Opus 4.6", "Haiku 4.5"]);
        // In use (by an alias) or starred: in front.
        let using = ThreadConfig { model: "haiku-4.5".into(), ..Default::default() };
        assert_eq!(names(&using, &[], false), vec!["Opus 5.5", "Haiku 4.5"]);
        let starred = [FavouriteModel { instance: "claude".into(), model: "claude-opus-4-6".into() }];
        assert_eq!(names(&config, &starred, false), vec!["Opus 5.5", "Opus 4.6"]);
        // A search lists everything.
        assert_eq!(older_count(&providers, &[], "opus", &rail, &config), 0);
    }

    #[test]
    fn the_first_nine_rows_have_jump_keys() {
        assert!(super::jump_key(0).is_some() && super::jump_key(8).is_some());
        assert!(super::jump_key(9).is_none());
        assert_eq!(super::jump_key(2).unwrap().key, "3");
    }

    #[test]
    fn effort_bars_rise_to_the_level() {
        assert_eq!(super::effort_bars(2, 4), "▂▄▆▁");
        assert_eq!(super::effort_bars(3, 4), "▂▄▆█");
        assert_eq!(super::effort_bars(0, 3), "▂▁▁");
        assert_eq!(super::effort_bars(0, 1), "▂");
    }

    #[test]
    fn effort_steps_up_and_down_and_cycles_round() {
        // Up and down stop at the ends.
        assert_eq!(step(Some(1), 4, 1, false), Some(2));
        assert_eq!(step(Some(3), 4, 1, false), None);
        assert_eq!(step(Some(0), 4, -1, false), None);
        assert_eq!(step(Some(2), 4, -1, false), Some(1));
        // From a choice off the levels (Claude's "Default"), up and down
        // step from the middle level, never to the far end.
        assert_eq!(step(None, 5, 1, false), Some(3));
        assert_eq!(step(None, 5, -1, false), Some(1));
        assert_eq!(step(None, 3, 1, false), Some(2));
        assert_eq!(step(None, 1, -1, false), Some(0));
        // The cycle goes round, from the first when nothing matches.
        assert_eq!(step(Some(3), 4, 1, true), Some(0));
        assert_eq!(step(None, 4, 1, true), Some(0));
        assert_eq!(step(None, 0, 1, true), None);
    }
}
