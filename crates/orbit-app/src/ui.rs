//! Small, value-like components shared by every surface.
//!
//! They carry Orbit's domain language (thread status, context fill) so the
//! sidebar, inbox, fleet and thread views show the same state the same way.
//!
//! It also holds the few rules every surface follows the same way:
//!
//! * **Motion**: every animation Orbit draws goes through [`animate`], which
//!   draws a still frame when motion is reduced (Settings › Motion, or the
//!   system's setting under "Match system"). A test fails on any
//!   `with_animation` outside it.
//! * **Keyboard focus**: rows and cards that act on Enter and Space use
//!   [`focusable_row`]; any other focusable region draws [`focus_ring`].
//! * **Floating surfaces**: [`floating`] for surfaces Orbit draws itself,
//!   [`open_dialog`] for dialogs, both from the theme's
//!   [`crate::theme::radius_float`] and [`crate::theme::elevation`].
//! * **Icon-only buttons** say what they do through [`NamedTooltip`]: the
//!   tooltip is also the name VoiceOver reads (the kit reads a tooltip only
//!   as a description). A test fails on an icon button with neither.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_net::ConnectionStatus;
use orbit_net::state::ClientState;
use orbit_proto::*;

use crate::assets::Lucide;
use crate::format;

/// A tooltip that is also the button's accessible name.
///
/// A button is named by its label; an icon-only one has none, and the kit
/// passes its tooltip on as a description only, so VoiceOver would announce
/// a nameless "button". Use this wherever a button shows an icon and no text.
pub trait NamedTooltip: Sized {
    fn named_tooltip(self, text: impl Into<SharedString>) -> Self;
    /// As [`Self::named_tooltip`], showing the action's shortcut too.
    fn named_tooltip_with_action(self, text: impl Into<SharedString>, action: &dyn Action, context: Option<&str>) -> Self;
}

impl NamedTooltip for gpui_kit::component::button::Button {
    fn named_tooltip(self, text: impl Into<SharedString>) -> Self {
        let text = text.into();
        self.accessibility_label(text.clone()).tooltip(text)
    }

    fn named_tooltip_with_action(self, text: impl Into<SharedString>, action: &dyn Action, context: Option<&str>) -> Self {
        let text = text.into();
        self.accessibility_label(text.clone()).tooltip_with_action(text, action, context)
    }
}

/// What a thread's status lane shows, in priority order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attention {
    /// Blocked on the user. Never drawn like `Working`.
    Waiting,
    Failed,
    RateLimited,
    Working,
    /// Finished with a result the user has not seen.
    Unread,
    Idle,
}

impl Attention {
    pub fn of(thread: &Thread) -> Self {
        match &thread.status {
            ThreadStatus::Waiting => Attention::Waiting,
            _ if !thread.pending.is_empty() => Attention::Waiting,
            ThreadStatus::Failed { .. } => Attention::Failed,
            ThreadStatus::RateLimited { .. } => Attention::RateLimited,
            ThreadStatus::Running | ThreadStatus::Starting => Attention::Working,
            ThreadStatus::Idle if thread.unread => Attention::Unread,
            ThreadStatus::Idle => Attention::Idle,
        }
    }

}

/// The one status vocabulary. Every state has its own shape as well as its
/// own color, so it reads in grayscale and for color-blind users, and it is
/// drawn the same way on rows, cards, tiles and the title bar.
///
/// | Glyph       | Shape                         | Color   |
/// | ----------- | ----------------------------- | ------- |
/// | Approval    | shield with `!`               | warning |
/// | Question    | filled disc with `?`          | warning |
/// | Failed      | octagon with `!`              | danger  |
/// | RateLimited | hourglass                     | warning |
/// | SettingUp   | hammer                        | neutral |
/// | Working     | rotating open arc             | neutral |
/// | Quiet       | still open arc, faded         | neutral |
/// | Unverified  | dashed ring (no live signal)  | neutral |
/// | Unread      | small filled dot              | primary |
/// | Settled     | check                         | neutral |
/// | Idle        | nothing                       |         |
///
/// Working has no hue on purpose: color always means "look" or "act".
/// A state Orbit only guessed (an agent in a terminal read from its screen,
/// not its hooks) is drawn faded: it is a guess, and looks like one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Glyph {
    Approval,
    Question,
    Failed,
    RateLimited,
    /// A worktree being made or its setup script running.
    SettingUp,
    Working,
    /// Working, but nothing heard for a while ("No output for 4m").
    Quiet,
    Unverified,
    Unread,
    Settled,
    Idle,
}

impl Glyph {
    /// The glyph for a thread, telling approvals from questions.
    pub fn of(thread: &Thread) -> Self {
        match Attention::of(thread) {
            Attention::Waiting => match thread.pending.first().map(|p| &p.request.kind) {
                Some(RequestKind::Question { .. }) | None => Glyph::Question,
                Some(_) => Glyph::Approval,
            },
            Attention::Idle if thread.settled_ms.is_some() => Glyph::Settled,
            other => Glyph::from(other),
        }
    }

    /// The glyph from the thread's record and its live evidence (see
    /// `docs/STATUS.md`): quiet or unverified sessions, and agents running
    /// in its terminals. A working thread whose host is not connected is
    /// unverified: Orbit never claims work it cannot see.
    pub fn live(thread: &Thread, state: &ClientState) -> Self {
        Look::of(thread, state).glyph
    }

    pub fn label(self) -> &'static str {
        match self {
            Glyph::Approval => "Needs approval",
            Glyph::Question => "Has a question",
            Glyph::Failed => "Failed",
            Glyph::RateLimited => "Waiting for quota",
            Glyph::SettingUp => "Setting up",
            Glyph::Working => "Working",
            Glyph::Quiet => "No recent output",
            Glyph::Unverified => "Unverified",
            Glyph::Unread => "New result",
            Glyph::Settled => "Settled",
            Glyph::Idle => "Idle",
        }
    }

    /// Work going on now: setting up, working, gone quiet or unverified.
    /// Every "N working" count (the title bar, Fleet, the live agents map)
    /// counts these.
    pub fn is_working(self) -> bool {
        matches!(self, Glyph::SettingUp | Glyph::Working | Glyph::Quiet | Glyph::Unverified)
    }

    /// Calls for the user: these pulse once when they appear.
    pub fn is_call(self) -> bool {
        matches!(self, Glyph::Approval | Glyph::Question | Glyph::Failed)
    }

    fn color(self, theme: &gpui_kit::component::Theme) -> Hsla {
        match self {
            Glyph::Approval | Glyph::Question | Glyph::RateLimited => theme.warning,
            Glyph::Failed => theme.danger,
            Glyph::Unread => theme.primary,
            Glyph::SettingUp | Glyph::Working | Glyph::Quiet | Glyph::Unverified | Glyph::Settled | Glyph::Idle => {
                theme.muted_foreground
            }
        }
    }
}

/// How a thread's status looks: its glyph, whether that is only a guess,
/// and the lines its hover explains it with.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub glyph: Glyph,
    /// The glyph comes from a terminal agent Orbit only read from its
    /// screen (no hook, no report).
    pub guess: bool,
    /// "No output for 4m · cargo test", "Claude Code · probably working".
    pub lines: Vec<String>,
}

impl Look {
    pub fn of(thread: &Thread, state: &ClientState) -> Self {
        let live = state.live.get(&thread.id);
        let connected = state.connection.as_ref().is_none_or(|c| *c == ConnectionStatus::Connected);
        Self::from_evidence(thread, live, connected, now_ms())
    }

    fn from_evidence(thread: &Thread, live: Option<&ThreadLive>, connected: bool, now: u64) -> Self {
        let status = LiveStatus::of(thread, live);
        let own = LiveStatus::of(thread, live.map(|l| ThreadLive { terminals: Vec::new(), ..l.clone() }).as_ref());
        // A terminal agent decided the glyph: a guess when every agent in
        // that state was only read from the screen.
        let deciding: Vec<&TerminalAgent> = live
            .into_iter()
            .flat_map(|l| l.terminals.iter())
            .filter(|a| LiveStatus::of_agent(a.state) == status)
            .collect();
        let guess = status != own && !deciding.is_empty() && deciding.iter().all(|a| a.evidence.is_guess());
        let glyph = match status {
            LiveStatus::Permission => Glyph::Approval,
            LiveStatus::NeedsYou => Glyph::Question,
            LiveStatus::Failed => Glyph::Failed,
            LiveStatus::RateLimited => Glyph::RateLimited,
            LiveStatus::Working | LiveStatus::Quiet | LiveStatus::Unverified if !connected && status == own => {
                Glyph::Unverified
            }
            LiveStatus::SettingUp => Glyph::SettingUp,
            LiveStatus::Working => Glyph::Working,
            LiveStatus::Quiet => Glyph::Quiet,
            LiveStatus::Unverified => Glyph::Unverified,
            LiveStatus::DoneUnread => Glyph::Unread,
            LiveStatus::Idle if thread.settled_ms.is_some() => Glyph::Settled,
            LiveStatus::Idle => Glyph::Idle,
        };
        let mut lines = Vec::new();
        if !connected && glyph == Glyph::Unverified && status == own {
            lines.push("No signal from the host".to_owned());
        }
        if let Some(line) = live.and_then(|l| liveness_line(&l.liveness, now)) {
            lines.push(line);
        }
        lines.extend(live.into_iter().flat_map(|l| l.terminals.iter()).map(agent_line));
        Self { glyph, guess, lines }
    }
}

impl From<Attention> for Glyph {
    fn from(attention: Attention) -> Self {
        match attention {
            Attention::Waiting => Glyph::Question,
            Attention::Failed => Glyph::Failed,
            Attention::RateLimited => Glyph::RateLimited,
            Attention::Working => Glyph::Working,
            Attention::Unread => Glyph::Unread,
            Attention::Idle => Glyph::Idle,
        }
    }
}

// ── Motion ───────────────────────────────────────────────────────────────

/// Whether Orbit's own animations may run: false when the user reduces
/// motion in Settings › Motion, or the system does and the setting follows
/// it ([`gpui_kit::base::set_reduce_motion_preference`] keeps the flag).
pub fn motion(cx: &App) -> bool {
    !cx.reduce_motion()
}

/// `element` animated by `animator` over `animation`, or, with motion
/// reduced, drawn once at `rest`: the value whose frame says the same thing
/// standing still (1.0 for an entrance, 0.0 for a spinner at rest).
///
/// Every Orbit animation goes through here, so none can forget reduced
/// motion; `tests::every_animation_goes_through_animate` keeps it so.
pub fn animate<E: IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
    animation: Animation,
    rest: f32,
    animator: impl Fn(E, f32) -> E + 'static,
    cx: &App,
) -> AnyElement {
    if motion(cx) {
        element.with_animation(id, animation, animator).into_any_element()
    } else {
        animator(element, rest).into_any_element()
    }
}

/// An icon turning once per `period`, for work in progress (a
/// `LoaderCircle`, sized and colored by the caller). With motion reduced it
/// stands still. Built without a context, so any helper can return one.
#[derive(IntoElement)]
pub struct SpinningIcon {
    id: ElementId,
    icon: Icon,
    period: Duration,
}

impl SpinningIcon {
    pub fn new(id: impl Into<ElementId>, icon: Icon, period: Duration) -> Self {
        Self { id: id.into(), icon, period }
    }
}

impl RenderOnce for SpinningIcon {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let spin = Animation::new(self.period).repeat();
        animate(self.icon, self.id, spin, 0., |icon, t| icon.transform(Transformation::rotate(percentage(t))), cx)
    }
}

// ── Keyboard focus ───────────────────────────────────────────────────────

/// How far inside its edge a focused row, card or region draws its ring.
const FOCUS_RING_WIDTH: Pixels = px(2.);

/// The keyboard focus ring for Orbit's own rows, cards and regions: a 2px
/// band of the theme's ring color just inside the edge, following its
/// corners. Drawn inside, so a list that clips its rows never cuts it, and
/// only for keyboard focus (a click does not leave a ring behind).
/// `el` must be focusable (`track_focus`, or `tab_index` on an element with
/// an id).
pub fn focus_ring<E: InteractiveElement>(el: E, theme: &gpui_kit::component::Theme) -> E {
    let ring = theme.ring;
    el.focus_visible(move |style| style.shadow(vec![BoxShadow::new(px(0.), px(0.), ring).spread_radius(FOCUS_RING_WIDTH).inset()]))
}

/// The key context of a [`focusable_row`]; Enter and Space run
/// [`crate::actions::ActivateRow`] in it.
pub const ROW_CONTEXT: &str = "FocusRow";

/// Makes a row or card reachable with Tab and F6: a tab stop on `focus`
/// with the shared [`focus_ring`], where Enter and Space do what a click
/// does (`activate`: open, expand or toggle).
///
/// Only the row itself answers them: a control inside it (a button) that
/// has focus keeps Enter and Space, and they press it. `focus` is a tab
/// stop the caller keeps ([`row_focus`] for rows drawn afresh each frame).
pub fn focusable_row(
    el: Stateful<Div>,
    focus: &FocusHandle,
    activate: impl Fn(&mut Window, &mut App) + 'static,
    theme: &gpui_kit::component::Theme,
) -> Stateful<Div> {
    let own = focus.clone();
    focus_ring(el.track_focus(focus).tab_index(0).key_context(ROW_CONTEXT), theme).on_action(
        move |_: &crate::actions::ActivateRow, window, cx| {
            if own.is_focused(window) {
                activate(window, cx);
            } else {
                cx.propagate();
            }
        },
    )
}

/// The tab stop of the row `id`, kept in the window's element state for as
/// long as the row is drawn: for [`focusable_row`]s a view does not keep
/// handles for, such as timeline rows. Call it while rendering the row.
pub fn row_focus(id: impl Into<ElementId>, window: &mut Window, cx: &App) -> FocusHandle {
    window.with_global_id(id.into(), |id, window| {
        window.with_element_state(id, |handle: Option<FocusHandle>, _| {
            let handle = handle.unwrap_or_else(|| cx.focus_handle().tab_index(0).tab_stop(true));
            (handle.clone(), handle)
        })
    })
}

// ── Floating surfaces ────────────────────────────────────────────────────

/// The corners and elevation of a surface Orbit draws itself that floats
/// over the window (the composer, its own popups, a floating bar).
/// Background and border stay the caller's. A GPUI Kit `Popover` takes only
/// the radius (`.rounded(theme::radius_float(cx))`): its own shadow carries
/// its hairline edge.
pub fn floating<E: Styled>(el: E, cx: &App) -> E {
    el.rounded(crate::theme::radius_float(cx)).shadow(crate::theme::elevation(cx))
}

/// Opens a dialog with the floating corner radius. GPUI Kit's dialog keeps
/// its own two-layer shadow, the strongest elevation in the window.
pub fn open_dialog(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(gpui_kit::component::dialog::Dialog, &mut Window, &mut App) -> gpui_kit::component::dialog::Dialog + 'static,
) {
    use gpui_kit::component::WindowExt as _;
    window.open_dialog(cx, move |dialog, window, cx| {
        let radius = crate::theme::radius_float(cx);
        build(dialog, window, cx).rounded(radius)
    });
}

/// One spin of the working arc.
const SPIN: Duration = Duration::from_millis(1200);
/// A glyph that changes eases in over this long.
const GLYPH_ENTER: Duration = Duration::from_millis(180);
/// A call for attention rings once, over this long.
const GLYPH_PULSE: Duration = Duration::from_millis(600);

/// What a glyph slot remembers between frames: the glyph it last drew and
/// when that changed, so a change animates and a first sight does not.
struct GlyphMemory {
    glyph: Glyph,
    generation: u32,
    changed_at: Option<Instant>,
}

/// A fixed-width status slot. Every row reserves it, so titles never shift
/// when a status appears or clears.
///
/// [`Glyph::Idle`] draws nothing: an idle thread has no status to show, and
/// an empty lane keeps a list of idle threads quiet. The slot still takes
/// its full width (`size_4`, `flex_none`), so a caller can use it as a
/// status lane and every row stays aligned whatever it shows.
#[derive(IntoElement)]
pub struct StatusGlyph {
    id: ElementId,
    glyph: Glyph,
    guess: bool,
    tooltip: Option<SharedString>,
}

impl StatusGlyph {
    /// The glyph for `thread` from its record and live evidence, with a
    /// tooltip naming the state, why (quiet, unverified, terminal agents),
    /// its age and the tokens spent.
    pub fn new(id: impl Into<ElementId>, thread: &Thread, state: &ClientState) -> Self {
        let look = Look::of(thread, state);
        let tooltip = (look.glyph != Glyph::Idle || !look.lines.is_empty()).then(|| glyph_tooltip(&look, thread));
        Self { id: id.into(), glyph: look.glyph, guess: look.guess, tooltip }
    }

    pub fn attention(id: impl Into<ElementId>, attention: Attention) -> Self {
        Self { id: id.into(), glyph: attention.into(), guess: false, tooltip: None }
    }

    pub fn glyph(id: impl Into<ElementId>, glyph: Glyph) -> Self {
        Self { id: id.into(), glyph, guess: false, tooltip: None }
    }
}

fn glyph_tooltip(look: &Look, thread: &Thread) -> SharedString {
    let age = format::relative_time(thread.updated_ms, now_ms());
    let age = if age == "now" { "just now".to_owned() } else { format!("{age} ago") };
    let tokens = thread.usage.input_tokens + thread.usage.output_tokens;
    let label = if look.guess { format!("Probably: {}", look.glyph.label().to_lowercase()) } else { look.glyph.label().to_owned() };
    let mut text = if tokens > 0 { format!("{label} · {age} · {} tokens", format::tokens(tokens)) } else { format!("{label} · {age}") };
    for line in &look.lines {
        text.push('\n');
        text.push_str(line);
    }
    text.into()
}

/// The glyph's shape, at rest.
fn glyph_shape(glyph: Glyph, id: &ElementId, window: &Window, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let color = glyph.color(theme);
    match glyph {
        Glyph::Working => {
            // All arcs turn in phase, and slowly when the window is in the
            // background, so many working rows never read as noise. With
            // motion reduced the open arc stands still (Quiet is the faded
            // one).
            let mut spin = Animation::new(SPIN).repeat_synced();
            if !window.is_window_active() {
                spin = spin.with_max_fps(10.);
            }
            let arc = Icon::new(IconName::LoaderCircle).size_3p5().text_color(color);
            animate(arc, id.clone(), spin, 0., |icon, t| icon.transform(Transformation::rotate(percentage(t))), cx)
        }
        // Still and faded: work that has gone silent, not work in motion.
        Glyph::Quiet => Icon::new(IconName::LoaderCircle).size_3p5().text_color(color.opacity(0.6)).into_any_element(),
        Glyph::Unverified => Icon::new(Lucide::CircleDashed).size_3p5().text_color(color).into_any_element(),
        Glyph::Question => h_flex()
            .size_3p5()
            .justify_center()
            .rounded_full()
            .bg(color)
            .text_color(theme.warning_foreground)
            .text_size(rems(0.6875))
            .line_height(rems(0.6875))
            .font_weight(FontWeight::BLACK)
            .child("?")
            .into_any_element(),
        Glyph::Approval => Icon::new(Lucide::ShieldAlert).size_3p5().text_color(color).into_any_element(),
        Glyph::Failed => Icon::new(Lucide::OctagonAlert).size_3p5().text_color(color).into_any_element(),
        Glyph::RateLimited => Icon::new(Lucide::Hourglass).size_3p5().text_color(color).into_any_element(),
        Glyph::SettingUp => Icon::new(Lucide::Hammer).size_3p5().text_color(color).into_any_element(),
        Glyph::Unread => div().size_2().rounded_full().bg(color).into_any_element(),
        Glyph::Settled => Icon::new(IconName::Check).size_3().text_color(color).into_any_element(),
        Glyph::Idle => div().into_any_element(),
    }
}

impl RenderOnce for StatusGlyph {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let memory_id = ElementId::NamedChild(Arc::new(self.id.clone()), "memory".into());
        let glyph = self.glyph;
        let memory = window.use_keyed_state(memory_id, cx, |_, _| GlyphMemory { glyph, generation: 0, changed_at: None });
        let (generation, changed_at) = memory.update(cx, |memory, _| {
            if memory.glyph != glyph {
                memory.glyph = glyph;
                memory.generation += 1;
                memory.changed_at = Some(Instant::now());
            }
            (memory.generation, memory.changed_at)
        });
        let shape = glyph_shape(glyph, &self.id, window, cx);
        // A guess is drawn faded, so it never reads like a report.
        let shape = if self.guess { div().flex().opacity(0.5).child(shape).into_any_element() } else { shape };
        // With motion reduced a change simply shows: no fade, no ring.
        let fresh = changed_at.filter(|at| at.elapsed() < GLYPH_PULSE && motion(cx));
        let color = glyph.color(cx.theme());

        let slot = h_flex().id(self.id.clone()).relative().size_4().flex_none().justify_center();
        let slot = match fresh {
            // A change eases in (scale and fade); a call also rings once.
            Some(_) => {
                let key = |part: &'static str| {
                    ElementId::NamedChild(Arc::new(self.id.clone()), SharedString::from(format!("{part}-{generation}")))
                };
                let entering = animate(
                    div().flex().justify_center().items_center().size_4().child(shape),
                    key("enter"),
                    Animation::new(GLYPH_ENTER).with_easing(ease_out_quint()),
                    1.,
                    |el, t| el.opacity(t),
                    cx,
                );
                let ring = glyph.is_call().then(|| {
                    animate(
                        div().absolute().rounded_full().border_1().border_color(color),
                        key("pulse"),
                        Animation::new(GLYPH_PULSE).with_easing(ease_out_quint()),
                        1.,
                        |ring, t| {
                            let size = 0.75 + 0.75 * t;
                            let inset = (1.0 - size) / 2.0;
                            ring.size(rems(size)).top(rems(inset)).left(rems(inset)).opacity(0.7 * (1.0 - t))
                        },
                        cx,
                    )
                });
                slot.children(ring).child(entering)
            }
            None => slot.child(shape),
        };
        slot.when_some(self.tooltip, |slot, text| {
            slot.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx))
        })
    }
}

/// Context-window fill as a ring and a percentage, with token counts in the
/// tooltip. Never hidden behind a setting; until the first reply says how
/// full the context is it draws nothing (no empty ring, no "–"), so callers
/// need no case of their own for a thread that has not answered yet.
#[derive(IntoElement)]
pub struct ContextMeter {
    id: ElementId,
    usage: Usage,
}

impl ContextMeter {
    pub fn new(id: impl Into<ElementId>, usage: Usage) -> Self {
        Self { id: id.into(), usage }
    }
}

impl RenderOnce for ContextMeter {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Some(fill) = self.usage.context_fill() else {
            return div().into_any_element();
        };
        let tooltip: SharedString = format!(
            "Context {} of {} tokens{}",
            format::tokens(self.usage.context_tokens),
            format::tokens(self.usage.context_window),
            match format::cost(self.usage.cost_micros) {
                c if c.is_empty() => String::new(),
                c => format!(" · {c} so far"),
            }
        )
        .into();
        // The same ring and color ramp as the quota rings in the title bar.
        div()
            .id(self.id.clone())
            .px_1()
            .rounded_md()
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx))
            .child(crate::usage::ring::Meter::new(ElementId::NamedChild(std::sync::Arc::new(self.id), "meter".into()), Some(fill)))
            .into_any_element()
    }
}

/// `Claude Code · Opus 5.5`, from the provider's own catalog.
pub fn model_label(config: &ThreadConfig, providers: &[ProviderInfo]) -> String {
    let provider = providers.iter().find(|p| p.serves(config));
    let model = listed_model(config, providers);
    let name = match model {
        // A provider's "default" entry names the model it resolves to in its
        // description ("Opus 5.5 · Best for…"); show that model.
        Some(model) if model.slug == "default" => model
            .description
            .as_deref()
            .and_then(|d| d.split(" · ").next())
            .filter(|n| !n.is_empty() && n.len() < 40)
            .map(str::to_owned)
            .unwrap_or_else(|| model.name.clone()),
        // A catalog that names a model by its id ("claude-opus-4-5
        // (Unavailable)") still reads as a name.
        Some(model) => readable_model(&model.name),
        // A saved model the agent no longer lists stays, marked, once the
        // agent has answered with its list.
        None if !config.model.is_empty() && provider.is_some_and(lists_models) => {
            readable_model(&format!("{} (Unavailable)", config.model))
        }
        // A model the catalog does not list (yet): its id, made readable.
        None if !config.model.is_empty() => readable_model(&config.model),
        None => provider.map(|p| p.display_name()).unwrap_or(config.provider.label()).to_owned(),
    };
    // The speed goes wherever the model shows ("Opus 5.5 · Fast").
    match model.and_then(|m| speed_of(config, m)) {
        Some(speed) => format!("{name} · {}", speed.label()),
        None => name,
    }
}

/// The model `config` runs, as its agent lists it: by slug, by an alias
/// (`opus` for `claude-opus-5-5`, see [`orbit_proto::resolve_model`]), or
/// the agent's default for an empty slug.
pub fn listed_model<'a>(config: &ThreadConfig, providers: &'a [ProviderInfo]) -> Option<&'a ModelInfo> {
    let provider = providers.iter().find(|p| p.serves(config))?;
    if config.model.is_empty() {
        return provider.models.iter().find(|m| m.is_default);
    }
    resolve_model(provider.kind, &config.model, &provider.models)
}

/// Whether `provider` has answered with its model list (it is not still
/// being checked, and lists some).
fn lists_models(provider: &ProviderInfo) -> bool {
    !provider.models.is_empty() && provider.message.as_deref() != Some("Checking…")
}

/// A model id made readable, the way a catalog names it: "claude-opus-4-5"
/// reads "Opus 4.5", "gpt-5-codex" reads "GPT-5 Codex", and a release date
/// is dropped. A note the provider appends in parentheses stays, in
/// sentence case: "Opus 4.5 (unavailable)". Names that already read as
/// names (they have a space or a capital before any note) are kept.
pub fn readable_model(name: &str) -> String {
    let (base, note) = match name.split_once(" (") {
        Some((base, note)) => (base.trim(), Some(note.trim_end_matches(')').trim())),
        None => (name.trim(), None),
    };
    let is_id = !base.is_empty() && !base.contains(' ') && base.chars().all(|c| !c.is_uppercase());
    let readable = if is_id { readable_id(base) } else { base.to_owned() };
    match note.filter(|n| !n.is_empty()) {
        Some(note) => format!("{readable} ({})", note.to_lowercase()),
        None => readable,
    }
}

fn readable_id(id: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut parts = id.split(['-', '_']).filter(|p| !p.is_empty()).peekable();
    // The vendor is the product the model belongs to, not its name.
    if parts.peek().is_some_and(|p| *p == "claude") {
        parts.next();
    }
    for part in parts {
        // A release date ("20250929") says nothing a person picks by.
        if part.len() == 8 && part.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let numeric = part.chars().all(|c| c.is_ascii_digit() || c == '.');
        match words.last_mut() {
            // "4", "5" after a number: a version, "4.5".
            Some(last) if numeric && last.ends_with(|c: char| c.is_ascii_digit()) => {
                last.push('.');
                last.push_str(part);
            }
            // "gpt", "5": "GPT-5" ("GPT-4o"), as its maker writes it.
            Some(last) if last == "GPT" && part.starts_with(|c: char| c.is_ascii_digit()) => {
                last.push('-');
                last.push_str(part);
            }
            _ if part.eq_ignore_ascii_case("gpt") => words.push("GPT".to_owned()),
            // A plain word is capitalized; one with digits ("o3") is a
            // name already.
            _ if part.chars().all(|c| c.is_alphabetic()) => {
                let mut chars = part.chars();
                let word = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
                words.push(word);
            }
            _ => words.push(part.to_owned()),
        }
    }
    if words.is_empty() { id.to_owned() } else { words.join(" ") }
}

/// What an agent asks for, in one short line: rows, cards, peeks and
/// notifications all say it the same way.
pub fn request_line(kind: &RequestKind) -> String {
    match kind {
        RequestKind::Command { command, .. } => {
            format!("Wants to run {}", command.lines().next().unwrap_or_default().trim())
        }
        RequestKind::FileChange { path, .. } => {
            format!("Wants to change {}", path.rsplit(['/', '\\']).next().unwrap_or(path))
        }
        RequestKind::Tool { name, .. } => format!("Wants to use {name}"),
        RequestKind::Question { question, .. } => {
            let line = question.lines().find(|l| !l.trim().is_empty()).unwrap_or("Has a question").trim();
            line.to_owned()
        }
        RequestKind::Plan { .. } => "Has a plan for you to approve".into(),
        RequestKind::Secret { name, .. } => format!("Asks for the secret {name}"),
        RequestKind::Link { machine, .. } if machine.is_empty() => "Asks to link a machine".into(),
        RequestKind::Link { machine, .. } => format!("Asks to link {machine}"),
    }
}

/// The kinds of request. "Approve all of this kind" groups by these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RequestClass {
    Command,
    FileChange,
    Tool,
    Question,
    Plan,
    /// A secret value or a machine to link: answered in the thread only.
    Secret,
    Link,
}

impl RequestClass {
    pub fn of(kind: &RequestKind) -> Self {
        match kind {
            RequestKind::Command { .. } => RequestClass::Command,
            RequestKind::FileChange { .. } => RequestClass::FileChange,
            RequestKind::Tool { .. } => RequestClass::Tool,
            RequestKind::Question { .. } => RequestClass::Question,
            RequestKind::Plan { .. } => RequestClass::Plan,
            RequestKind::Secret { .. } => RequestClass::Secret,
            RequestKind::Link { .. } => RequestClass::Link,
        }
    }

    /// A yes or no: allow, allow for the session, or deny.
    pub fn is_approval(self) -> bool {
        matches!(self, RequestClass::Command | RequestClass::FileChange | RequestClass::Tool)
    }

    /// "commands", "file changes": for "Approve all 3 commands".
    pub fn plural(self) -> &'static str {
        match self {
            RequestClass::Command => "commands",
            RequestClass::FileChange => "file changes",
            RequestClass::Tool => "tool uses",
            RequestClass::Question => "questions",
            RequestClass::Plan => "plans",
            RequestClass::Secret => "secrets",
            RequestClass::Link => "machine links",
        }
    }
}

/// The keys that run `action`, as keycaps, read from the live keymap so the
/// user's own bindings show everywhere.
pub fn keycaps(action: &dyn Action, cx: &App) -> Option<AnyElement> {
    let strokes = crate::keymap::keystrokes_for(action, cx)?;
    Some(
        h_flex()
            .gap_0p5()
            .children(strokes.into_iter().map(|s| gpui_kit::component::kbd::Kbd::new(s).into_any_element()))
            .into_any_element(),
    )
}

/// A literal keycap (`"j"`, `"shift-a"`), for keys that are not one
/// action's binding, such as 1–9.
pub fn keycap(keys: &'static str) -> AnyElement {
    match Keystroke::parse(keys) {
        Ok(stroke) => gpui_kit::component::kbd::Kbd::new(stroke).into_any_element(),
        Err(_) => div().child(keys.to_owned()).into_any_element(),
    }
}

/// A section label in a sidebar or list: small, muted, sentence case.
pub fn section_label(text: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .px_2()
        .pt_3()
        .pb_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground.opacity(0.9))
        .child(text.into())
}

/// An empty state: icon, title, one line of help, and an optional action.
pub fn empty_state(
    icon: impl Into<Icon>,
    title: impl Into<SharedString>,
    help: impl Into<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .p_8()
        // The icon alone, muted, above the title: no tile around it, so the
        // empty page holds one quiet mark and not a box inside the page.
        .child(div().mb_1().child(icon.into().with_size(Size::Large).text_color(theme.muted_foreground)))
        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(title.into()))
        .child(div().max_w(rems(26.)).text_sm().text_center().text_color(theme.muted_foreground).child(help.into()))
        .when_some(action, |el, action| el.child(div().mt_2().child(action)))
}

use gpui_kit::component::Size;

/// A project's two-letter mark on a soft tint. The color is derived from the
/// project id, so each project keeps one recognizable color everywhere.
#[derive(IntoElement)]
pub struct Monogram {
    name: SharedString,
    seed: u64,
    small: bool,
}

impl Monogram {
    pub fn new(name: impl Into<SharedString>, seed: u64) -> Self {
        Self { name: name.into(), seed, small: false }
    }

    /// The size that sits in a line of small text.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
}

pub fn initials(name: &str) -> String {
    let mut words = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let first = words.next().unwrap_or("?");
    match words.next() {
        Some(second) => first.chars().take(1).chain(second.chars().take(1)).collect::<String>(),
        None => first.chars().take(2).collect(),
    }
    .to_uppercase()
}

impl RenderOnce for Monogram {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let palette = [theme.blue, theme.magenta, theme.cyan, theme.green, theme.yellow, theme.red, theme.chart_2, theme.chart_4];
        let color = palette[(self.seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 61) as usize % palette.len()];
        h_flex()
            .flex_none()
            .map(|el| if self.small { el.size_4() } else { el.size_5() })
            .justify_center()
            .rounded(theme.radius * if self.small { 0.5 } else { 0.75 })
            // A soft tint and no outline: the project's color identifies it
            // without competing with status colors.
            .bg(color.opacity(0.16))
            .text_color(color.opacity(0.9))
            .text_size(rems(if self.small { 0.5 } else { 0.6 }))
            .font_weight(FontWeight::BOLD)
            .child(initials(&self.name))
    }
}

/// The mark of an agent runtime. Each has its own shape and takes the color
/// of the text beside it: status colors (warning, success, info) mean "look"
/// or "act", so a runtime's mark never borrows one.
pub fn provider_icon(kind: ProviderKind, _cx: &App) -> Icon {
    match kind {
        ProviderKind::Claude => Icon::new(IconName::Asterisk),
        ProviderKind::Codex => Icon::new(IconName::Bot),
        ProviderKind::Acp => Icon::new(Lucide::Plug),
        ProviderKind::OpenCode => Icon::new(Lucide::Terminal),
        ProviderKind::Pi => Icon::new(Lucide::Sparkle),
    }
}

#[cfg(test)]
mod monogram_tests {
    use super::initials;

    #[test]
    fn initials_read_like_names() {
        assert_eq!(initials("Silver Orchard"), "SO");
        assert_eq!(initials("storefront-web"), "SW");
        assert_eq!(initials("orbit"), "OR");
    }
}

#[cfg(test)]
mod model_name_tests {
    use super::readable_model;

    #[test]
    fn model_ids_read_as_names() {
        assert_eq!(readable_model("claude-opus-4-5"), "Opus 4.5");
        assert_eq!(readable_model("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(readable_model("gpt-5-codex"), "GPT-5 Codex");
        assert_eq!(readable_model("gpt-4o"), "GPT-4o");
        assert_eq!(readable_model("o3-mini"), "o3 Mini");
        assert_eq!(readable_model("claude-opus-4-5 (Unavailable)"), "Opus 4.5 (unavailable)");
    }

    #[test]
    fn names_that_already_read_are_kept() {
        assert_eq!(readable_model("Opus 5.5"), "Opus 5.5");
        assert_eq!(readable_model("GPT-5"), "GPT-5");
        assert_eq!(readable_model("default"), "Default");
    }
}

#[cfg(test)]
mod look_tests {
    use super::{Glyph, Look};
    use orbit_proto::*;

    fn running() -> Thread {
        Thread { id: ThreadId(1), status: ThreadStatus::Running, ..Default::default() }
    }

    fn agent(state: AgentState, evidence: Evidence) -> TerminalAgent {
        TerminalAgent { term: TermId(2), agent: "claude".into(), state, evidence, since_ms: 0, last_signal_ms: 0, detail: String::new() }
    }

    #[test]
    fn a_quiet_turn_says_what_it_is_waiting_on() {
        let live = ThreadLive { liveness: Liveness::Quiet { since_ms: 0, tool: Some("cargo test".into()) }, ..Default::default() };
        let look = Look::from_evidence(&running(), Some(&live), true, 4 * 60_000);
        assert_eq!(look.glyph, Glyph::Quiet);
        assert!(!look.guess);
        assert_eq!(look.lines, vec!["No output for 4m · cargo test".to_owned()]);
    }

    #[test]
    fn terminal_agents_read_from_the_screen_look_like_guesses() {
        let idle = Thread { id: ThreadId(1), ..Default::default() };
        let guessed = ThreadLive { terminals: vec![agent(AgentState::Working, Evidence::Heuristic)], ..Default::default() };
        let look = Look::from_evidence(&idle, Some(&guessed), true, 0);
        assert_eq!((look.glyph, look.guess), (Glyph::Working, true));
        assert_eq!(look.lines, vec!["Claude Code · probably working".to_owned()]);
        let hooked =
            ThreadLive { terminals: vec![agent(AgentState::NeedsYou(NeedKind::Permission), Evidence::Hook)], ..Default::default() };
        let look = Look::from_evidence(&idle, Some(&hooked), true, 0);
        assert_eq!((look.glyph, look.guess), (Glyph::Approval, false));
    }

    #[test]
    fn work_on_a_host_out_of_reach_is_unverified() {
        let look = Look::from_evidence(&running(), None, false, 0);
        assert_eq!(look.glyph, Glyph::Unverified);
        assert_eq!(look.lines, vec!["No signal from the host".to_owned()]);
        assert_eq!(Look::from_evidence(&running(), None, true, 0).glyph, Glyph::Working);
    }
}

#[cfg(test)]
mod motion_tests {
    use std::path::Path;

    /// Frame loops that are not animations the user sees, with why.
    const FRAME_LOOPS: &[(&str, &str)] = &[
        ("review/mod.rs", "the frame-time meter behind ORBIT_REVIEW_PERF, not a visible animation"),
        ("settings/view.rs", "a jump waiting a few frames for its row's layout, then scrolling once; its ring goes through animate"),
    ];

    fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
                let name = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
                out.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }

    /// Lists every animation that does not go through [`super::animate`],
    /// which draws a still frame when motion is reduced. Route a new one
    /// through it (or [`super::SpinningIcon`]) instead of calling `with_animation`.
    #[test]
    fn every_animation_goes_through_animate() {
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        assert!(files.len() > 50, "the source walk found too little");
        let mut ungated = Vec::new();
        for (name, text) in &files {
            // This test names the patterns it looks for.
            let text = if name == "ui.rs" { text.split("mod motion_tests").next().unwrap_or_default() } else { text.as_str() };
            for (ix, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or_default();
                let animates = ["with_animation(", "with_animations(", "with_spring(", "AnimationElement"].iter().any(|p| code.contains(p));
                let loops = code.contains("request_animation_frame(") && !FRAME_LOOPS.iter().any(|(file, _)| file == name);
                // The one call inside `animate` itself.
                let gate = name == "ui.rs" && code.trim_start().starts_with("element.with_animation(id, animation, animator)");
                if (animates || loops) && !gate {
                    ungated.push(format!("{name}:{}: {}", ix + 1, line.trim()));
                }
            }
        }
        assert!(ungated.is_empty(), "animations that ignore reduced motion (use ui::animate):\n{}", ungated.join("\n"));
    }

    /// The text of a builder chain starting at `from`: up to the `,` or `;`
    /// that ends it, or the bracket that closes around it.
    fn chain(code: &str, from: usize) -> &str {
        let (mut depth, mut quoted, mut comment, mut prev) = (0i32, false, false, ' ');
        for (ix, c) in code[from..].char_indices() {
            match c {
                '\n' if comment => comment = false,
                _ if comment => {}
                '"' if prev != '\\' => quoted = !quoted,
                _ if quoted => {}
                '/' if prev == '/' => comment = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => {
                    depth -= 1;
                    if depth < 0 {
                        return &code[from..from + ix];
                    }
                }
                ',' | ';' if depth == 0 => return &code[from..from + ix],
                _ => {}
            }
            prev = c;
        }
        &code[from..]
    }

    #[test]
    fn chain_stops_where_the_builder_does() {
        let code = r#"row.child(Button::new("x").icon(IconName::Close).tooltip("Close, now")).child(other);"#;
        let from = code.find("Button::new").unwrap();
        assert_eq!(chain(code, from), r#"Button::new("x").icon(IconName::Close).tooltip("Close, now")"#);
        let commented = "Button::new(\"x\")\n    // red, so it reads\n    .icon(IconName::Square);";
        assert!(chain(commented, 0).ends_with(".icon(IconName::Square)"), "a comma in a comment does not end the chain");
    }

    /// Lists buttons with no accessible name, icon-only or drawing their words
    /// as children, whether their tooltip is their only words or they have none: VoiceOver would read them as a
    /// nameless "button" (the kit passes a tooltip on as a description only).
    /// Use `ui::NamedTooltip`, or `accessibility_label`.
    #[test]
    fn every_icon_button_has_a_name() {
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let mut nameless = Vec::new();
        for (name, text) in &files {
            let text = if name == "ui.rs" { text.split("mod motion_tests").next().unwrap_or_default() } else { text.as_str() };
            for (at, _) in text.match_indices("Button::new(") {
                let built = chain(text, at);
                let named = [".label(", "accessibility_label", "named_tooltip"].iter().any(|p| built.contains(p));
                // Words drawn as children are not read as the name either.
                let wordless = built.contains(".icon(") || built.contains(".child(");
                // A chain that may set its label in `.map` or `.when` is left
                // to that code, unless its tooltip says it has none.
                let elsewhere = [".map(", ".when(", ".when_some("].iter().any(|p| built.contains(p));
                if wordless && !named && (built.contains(".tooltip") || !elsewhere) {
                    nameless.push(format!("{name}:{}", text[..at].lines().count()));
                }
            }
        }
        // A switch or checkbox beside its row's text is not named by it.
        for (name, text) in &files {
            let text = if name == "ui.rs" { text.split("mod motion_tests").next().unwrap_or_default() } else { text.as_str() };
            for control in ["Switch::new(", "Checkbox::new(", "Radio::new("] {
                for (at, _) in text.match_indices(control) {
                    let built = chain(text, at);
                    if ![".label(", "accessibility_label"].iter().any(|p| built.contains(p)) {
                        nameless.push(format!("{name}:{}", text[..at].lines().count()));
                    }
                }
            }
        }
        assert!(nameless.is_empty(), "controls with no accessible name (use ui::NamedTooltip or accessibility_label):\n{}", nameless.join("\n"));
    }
}

#[cfg(test)]
mod ui_tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
    use gpui_kit::component::button::Button;
    use gpui_kit::component::{Icon, IconName};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Animation, AppContext as _, Context, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render,
        Styled as _, TestAppContext, Window, WindowHandle, WindowOptions, div,
    };

    /// A row that logs activations, with a button inside it that logs its
    /// presses, beside a spinner and an entrance.
    struct Host {
        row: FocusHandle,
        button: FocusHandle,
        log: Rc<RefCell<usize>>,
        pressed: Rc<RefCell<usize>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let (log, pressed) = (self.log.clone(), self.pressed.clone());
            let theme = gpui_kit::component::ActiveTheme::theme(&**cx).clone();
            let button = Button::new("inside").label("Inside").track_focus(&self.button).on_click(move |_, _, _| *pressed.borrow_mut() += 1);
            div()
                .size_full()
                .child(super::focusable_row(div().id("row").child(button), &self.row, move |_, _| *log.borrow_mut() += 1, &theme))
                .child(super::SpinningIcon::new("spin", Icon::new(IconName::LoaderCircle), Duration::from_millis(900)))
                .child(super::animate(div().size_4(), "enter", Animation::new(Duration::from_millis(200)), 1., |el, t| el.opacity(t), cx))
        }
    }

    fn open(cx: &mut TestAppContext, motion: ReduceMotionPreference) -> WindowHandle<Host> {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::keymap::install(dir.path(), cx);
            set_reduce_motion_preference(motion, cx);
        });
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), move |_, cx| {
                cx.new(|cx| Host { row: cx.focus_handle(), button: cx.focus_handle(), log: Rc::default(), pressed: Rc::default() })
            })
            .unwrap()
        });
        cx.run_until_parked();
        window
    }

    /// Focuses `pick` and presses Enter and Space; returns the row's
    /// activations and the button's presses.
    fn press_on(cx: &mut TestAppContext, pick: fn(&Host) -> FocusHandle) -> (usize, usize) {
        let window = open(cx, ReduceMotionPreference::Reduce);
        let (target, log, pressed) = window.update(cx, |host, _, _| (pick(host), host.log.clone(), host.pressed.clone())).unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            target.focus(window, cx);
            window.render_frame(cx);
            window.press("enter", cx);
            window.press("space", cx);
        })
        .unwrap();
        (*log.borrow(), *pressed.borrow())
    }

    #[gpui_kit::test]
    fn enter_and_space_activate_a_focused_row(cx: &mut TestAppContext) {
        assert_eq!(press_on(cx, |host| host.row.clone()), (2, 0));
    }

    #[gpui_kit::test]
    fn a_focused_button_inside_a_row_keeps_enter_and_space(cx: &mut TestAppContext) {
        assert_eq!(press_on(cx, |host| host.button.clone()), (0, 2), "the button is pressed, the row left alone");
    }

    #[gpui_kit::test]
    fn reduced_motion_draws_still_frames(cx: &mut TestAppContext) {
        let window = open(cx, ReduceMotionPreference::Reduce);
        let frames = window.update(cx, |_, window, cx| window.simulate_next_frame(cx)).unwrap();
        assert_eq!(frames, 0, "nothing asks for another frame");
    }

    #[gpui_kit::test]
    fn allowed_motion_animates(cx: &mut TestAppContext) {
        let window = open(cx, ReduceMotionPreference::Allow);
        let frames = window.update(cx, |_, window, cx| window.simulate_next_frame(cx)).unwrap();
        assert!(frames > 0, "the spinner and the entrance ask for frames");
    }
}

#[cfg(test)]
mod model_label_tests {
    use orbit_proto::*;

    use super::model_label;

    fn model(slug: &str, name: &str) -> ModelInfo {
        ModelInfo { slug: slug.into(), name: name.into(), description: None, context_window: 0, is_default: false, options: vec![] }
    }

    #[test]
    fn a_saved_model_shows_by_alias_unavailable_or_with_its_speed() {
        let mut opus = model("claude-opus-5-5", "Opus 5.5");
        opus.options.push(OptionDescriptor {
            id: "fast".into(),
            label: "Fast mode".into(),
            description: None,
            kind: OptionKind::Toggle { default: false },
        });
        let providers = vec![ProviderInfo { kind: ProviderKind::Claude, models: vec![opus], ..Default::default() }];
        let mut config = ThreadConfig { model: "opus".into(), ..Default::default() };
        assert_eq!(model_label(&config, &providers), "Opus 5.5", "an alias finds the listed model");
        config.options.push(OptionValue { id: "fast".into(), value: OptionSetting::Toggle(true) });
        assert_eq!(model_label(&config, &providers), "Opus 5.5 · Fast");
        let gone = ThreadConfig { model: "claude-opus-4-1".into(), ..Default::default() };
        assert_eq!(model_label(&gone, &providers), "Opus 4.1 (unavailable)", "the slug reads as a name, marked");
        // Before the agent has listed its models, the slug shows unmarked.
        let checking = vec![ProviderInfo { kind: ProviderKind::Claude, message: Some("Checking…".into()), ..Default::default() }];
        assert_eq!(model_label(&gone, &checking), "Opus 4.1");
    }
}
