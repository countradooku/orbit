//! Banners above the composer: one surface each, the composer's width and
//! corner radius, stacked with the same gap as the queue above them, so
//! nothing is drawn under anything else. Each fades in over 150 ms when it
//! appears (drawn still with motion reduced).
//!
//! The thread's own banners (a failed turn, a usage limit, Stop that did
//! not take, a changed branch) and the composer's (the agent cannot run,
//! usage running out) use the same [`Banner`], so they stack as one.
//!
//! A banner is quiet: the window's floating surface and hairline, with the
//! banner's color on its icon only, so a stack of two does not read as a
//! wall of tinted boxes. Severity is carried by the icon's shape and color
//! together, never by color alone.
//!
//! The composer's banners:
//! * **The agent cannot run** (not installed, signed out, broken): what is
//!   wrong, Check again, and Settings or another agent.
//! * **Usage is running out** on the account the composer sends with:
//!   how much is left, when it resets, the account (hidden until asked),
//!   Manage usage at the provider and Orbit's Usage page.
//! * **A fresh session is next** (`/clear`, until something is sent): the
//!   agent won't see the conversation above; Keep the current session
//!   takes it back (`Command::KeepSession`).
//! * **This host runs another orbitd** than this app: Update orbitd… or
//!   Later.
//! * **Auto-balanced machines need an update** (Home, when load balancing
//!   can start the thread on another computer): how many, which, and the
//!   way to Settings › Updates.
//! * **A repository is being cloned** (Home): its progress and Cancel;
//!   when it fails, Retry; when done, Open.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::link::Link;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::Composer;
use crate::assets::Lucide;

/// How long a banner takes to fade in.
const FADE: Duration = Duration::from_millis(150);

/// One banner above the composer: an icon in the banner's color, a title,
/// a detail line, and the actions that resolve it.
#[derive(IntoElement)]
pub struct Banner {
    id: ElementId,
    icon: Icon,
    color: Hsla,
    title: SharedString,
    detail: Option<SharedString>,
    actions: Vec<AnyElement>,
}

impl Banner {
    /// `id` names what the banner is about; a new id fades in again.
    pub fn new(id: impl Into<ElementId>, icon: impl Into<Icon>, color: Hsla) -> Self {
        Self { id: id.into(), icon: icon.into(), color, title: SharedString::default(), detail: None, actions: Vec::new() }
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = title.into();
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    pub fn actions(mut self, actions: impl IntoIterator<Item = AnyElement>) -> Self {
        self.actions.extend(actions);
        self
    }
}

impl RenderOnce for Banner {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().clone();
        let radius = crate::theme::radius_float(cx);
        let color = self.color;
        let fade_id = ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "fade".into());
        // The composer's silhouette (width, radius, hairline, surface), so a
        // banner reads as part of the same stack, one gap (`mb_2`, as the
        // queue and the stash) from the next card. Both insets match the
        // composer's (`p_3`): the icon sits on its text's spine and the last
        // action ends where Send does.
        let surface = div()
            .id(self.id)
            .w_full()
            .mb_2()
            .rounded(radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_start()
                    // In a narrow composer (beside the preview or the
                    // files) the actions wrap under the text instead of
                    // squeezing it to a letter a line.
                    .flex_wrap()
                    .child(div().pt_0p5().child(self.icon.small().text_color(color)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(rems(12.))
                            .py_0p5()
                            .gap_0p5()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).line_clamp(2).child(self.title))
                            .when_some(self.detail, |el, detail| {
                                el.child(div().text_xs().text_color(theme.muted_foreground).line_clamp(3).child(detail))
                            }),
                    )
                    .when(!self.actions.is_empty(), |el| {
                        el.child(h_flex().gap_1().flex_none().ml_auto().flex_wrap().justify_end().children(self.actions))
                    }),
            );
        crate::ui::animate(surface, fade_id, Animation::new(FADE).with_easing(ease_out_quint()), 1.0, |el, t| el.opacity(t), cx)
    }
}

/// How old (minutes) and how long (tokens) an idle Claude Code session is,
/// when it is worth compacting before the next message: the mode is When
/// you return, its cache (an hour) has expired, and its context is long.
pub(super) fn stale_session(thread: &Thread, mode: IdleCompaction, now_ms: u64) -> Option<(u64, u64)> {
    let age = now_ms.saturating_sub(thread.updated_ms);
    let tokens = thread.usage.context_tokens;
    let idle = thread.status == ThreadStatus::Idle && thread.turns > 0 && !thread.archived;
    (mode == IdleCompaction::OnReturn
        && idle
        && thread.config.provider == ProviderKind::Claude
        && tokens >= IDLE_COMPACTION_MIN_TOKENS
        && age >= 60 * 60_000)
        .then_some((age / 60_000, tokens))
}

/// `1234567` as `1,234,567`.
fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (ix, c) in digits.chars().enumerate() {
        if ix > 0 && (digits.len() - ix).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Where the provider's own usage page is, for "Manage usage".
pub(super) fn usage_url(kind: ProviderKind) -> Option<&'static str> {
    match kind {
        ProviderKind::Claude => Some("https://claude.ai/settings/usage"),
        ProviderKind::Codex => Some("https://chatgpt.com/codex/settings/usage"),
        _ => None,
    }
}

/// What the composer's agent banner says, if the agent cannot run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AgentTrouble {
    /// The host lists no such agent: it was not found when the host looked.
    Missing,
    NotInstalled,
    SignedOut,
    /// Installed, but its check failed; the provider's message says why.
    Broken(String),
}

pub(super) fn agent_trouble(provider: &ProviderInfo) -> Option<AgentTrouble> {
    let message = provider.message.as_deref();
    if message == Some("Checking…") {
        return None;
    }
    if !provider.installed {
        Some(AgentTrouble::NotInstalled)
    } else if provider.signed_in == Some(false) {
        Some(AgentTrouble::SignedOut)
    } else {
        message.filter(|m| !m.trim().is_empty()).map(|m| AgentTrouble::Broken(m.to_owned()))
    }
}

/// What keeps the agent `config` names from running, with its name; `None`
/// while the host is still looking for agents.
pub(super) fn trouble_for(providers: &[ProviderInfo], config: &ThreadConfig) -> Option<(String, AgentTrouble)> {
    match providers.iter().find(|p| p.serves(config)) {
        Some(provider) => agent_trouble(provider).map(|t| (provider.display_name().to_owned(), t)),
        None if providers.is_empty() || providers.iter().any(|p| p.message.as_deref() == Some("Checking…")) => None,
        None => Some((config.provider.label().to_owned(), AgentTrouble::Missing)),
    }
}

/// A goal's banner title, and what it used so far ("120k / 200k tokens ·
/// 12 min · 3 checks"), as T3 Code words them. An active goal while the
/// agent is idle is only "set".
pub(super) fn goal_presentation(goal: &Goal, working: bool) -> (&'static str, Option<String>) {
    let title = match goal.status {
        GoalStatus::Active if !working => "Goal set",
        GoalStatus::Active => "Pursuing goal",
        GoalStatus::Paused => "Goal paused",
        GoalStatus::Blocked => "Goal blocked",
        GoalStatus::UsageLimited => "Goal hit a usage limit",
        GoalStatus::BudgetLimited => "Goal reached its token budget",
        GoalStatus::Complete => "Goal complete",
    };
    let mut usage = Vec::new();
    if goal.tokens_used > 0 {
        usage.push(match goal.token_budget {
            Some(budget) => format!("{} / {} tokens", goal_tokens(goal.tokens_used), goal_tokens(budget)),
            None => format!("{} tokens", goal_tokens(goal.tokens_used)),
        });
    }
    if goal.time_used_secs >= 60 {
        let minutes = goal.time_used_secs / 60;
        usage.push(if minutes >= 60 { format!("{} h {} min", minutes / 60, minutes % 60) } else { format!("{minutes} min") });
    }
    match goal.checks {
        0 => {}
        1 => usage.push("1 check".into()),
        n => usage.push(format!("{n} checks")),
    }
    (title, (!usage.is_empty()).then(|| usage.join(" · ")))
}

fn goal_tokens(tokens: u64) -> String {
    match tokens {
        t if t < 1_000 => t.to_string(),
        t if t < 1_000_000 => format!("{}k", (t as f64 / 1_000.0).round() as u64),
        t => format!("{:.1}M", t as f64 / 1_000_000.0),
    }
}

/// What the host update banner says under its title.
fn host_update_detail() -> String {
    let this = crate::update::VERSION;
    format!("This app is {this}. Update orbitd so the two match; features either side added may not work until then.")
}

/// The names of the machines load balancing may pick (not `active`, not
/// Manual only) whose `orbitd` is behind; `None` when there are none.
/// `pool` is every host's (id, balance weight key); `behind` (id, name).
fn balanced_behind(pool: &[(String, String)], active: &str, behind: &[(String, String)]) -> Option<Vec<String>> {
    if pool.len() < 2 {
        return None;
    }
    let manual = orbit_net::balance::Weight::ManualOnly.key();
    let names: Vec<String> = behind
        .iter()
        .filter(|(id, _)| id != active)
        .filter(|(id, _)| pool.iter().any(|(p, weight)| p == id && weight != manual))
        .map(|(_, name)| name.clone())
        .collect();
    (!names.is_empty()).then_some(names)
}

/// A clone phase, for the key a dismissal remembers.
fn clone_phase_key(phase: &ClonePhase) -> &'static str {
    match phase {
        ClonePhase::Running => "running",
        ClonePhase::Done(_) => "done",
        ClonePhase::Failed(_) => "failed",
        ClonePhase::Cancelled => "cancelled",
    }
}

/// Retry's request for a clone: the same address into the same folder.
fn retry_request(clone: &CloneState) -> crate::project::clone::CloneRequest {
    let folder = std::path::Path::new(&clone.folder);
    crate::project::clone::CloneRequest {
        source: clone.url.clone(),
        parent: folder.parent().map(|p| p.display().to_string()).unwrap_or_default(),
        name: folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
    }
}

/// The share of the tightest window at which the composer says usage is
/// running out.
const RUNNING_OUT: f32 = 0.9;

/// The usage window the banner is about: refused, or nearly used up.
pub(super) fn usage_warning(account: &AccountQuota, now_ms: u64) -> Option<&QuotaWindowState> {
    if account.status != QuotaStatus::Ok {
        return None;
    }
    let window = account.tightest()?;
    // A window whose reset has passed starts empty, whatever the last
    // reading said; the next reading tells again.
    if window.window.resets_ms != 0 && window.window.resets_ms <= now_ms {
        return None;
    }
    let used = window.window.utilization.unwrap_or(0.0).clamp(0.0, 1.0);
    (window.window.rejected || used >= RUNNING_OUT).then_some(window)
}

impl Composer {
    /// The banners the composer itself raises, most urgent first.
    pub(super) fn render_own_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        out.extend(self.agent_banner(cx));
        out.extend(self.usage_banner(cx));
        out.extend(self.fresh_session_banner(cx));
        out.extend(self.goal_banner(cx));
        out.extend(self.host_update_banner(cx));
        out.extend(self.balance_update_banner(cx));
        out.extend(self.clone_banners(cx));
        out.extend(self.stale_session_banner(cx));
        out
    }

    /// The goal the agent works toward (`/goal`): where it stands, what it
    /// used, and Resume when it stopped short.
    fn goal_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.thread_id()?;
        let goal = self.app.read(cx).state().live.get(&thread).and_then(|l| l.goal.clone())?;
        let (title, usage) = goal_presentation(&goal, self.running);
        let theme = cx.theme().clone();
        let color = match goal.status {
            GoalStatus::Active => theme.info,
            GoalStatus::Complete => theme.success,
            GoalStatus::Paused => theme.muted_foreground,
            GoalStatus::Blocked | GoalStatus::UsageLimited | GoalStatus::BudgetLimited => theme.warning,
        };
        let mut detail = goal.objective.clone();
        if let Some(usage) = usage {
            detail = format!("{detail} · {usage}");
        }
        if let Some(missing) = goal.last_check.as_deref().filter(|_| goal.status == GoalStatus::Active) {
            detail = format!("{detail}\nLast check: {missing}");
        }
        let resume = goal.status.resumable().then(|| {
            Button::new("goal-resume")
                .small()
                .outline()
                .icon(Lucide::Play)
                .label("Resume")
                .tooltip("Sends /goal resume: the agent carries on toward it")
                .on_click(cx.listener(move |this, _, window, cx| {
                    let command = Command::Send { thread, text: "/goal resume".into(), attachments: Vec::new(), steer: false };
                    this.app.update(cx, |app, cx| app.run(command, window, cx));
                }))
                .into_any_element()
        });
        let key = format!("goal-{}-{:?}", thread.0, goal.status);
        Some(
            Banner::new(SharedString::from(key), Icon::new(Lucide::Crosshair), color)
                .title(title)
                .detail(detail)
                .actions(resume)
                .into_any_element(),
        )
    }

    /// Whether the banner `key` was put away (Dismiss).
    fn put_away(&self, key: &str) -> bool {
        self.dismissed_banner.as_deref() == Some(key)
    }

    fn dismiss_button(&self, id: &str, key: String, cx: &mut Context<Self>) -> AnyElement {
        Button::new(SharedString::from(format!("{id}-dismiss")))
            .small()
            .ghost()
            .label("Dismiss")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dismissed_banner = Some(key.clone());
                cx.notify();
            }))
            .into_any_element()
    }

    /// The host this composer's thread runs on has another `orbitd` than
    /// this app.
    fn host_update_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let behind = crate::update::everything::hosts_behind(&self.app, cx);
        let item = behind.into_iter().find(|p| matches!(p, crate::update::everything::Pending::Host { active: true, .. }))?;
        let crate::update::everything::Pending::Host { label, version, .. } = item.clone() else { return None };
        let theme = cx.theme().clone();
        let app = self.app.clone();
        let update = Button::new("host-update")
            .small()
            .outline()
            .icon(Lucide::Download)
            .label("Update orbitd…")
            .on_click(move |_, window, cx| crate::hosts::install::open(&app, window, cx));
        let later = Button::new("host-update-later")
            .small()
            .ghost()
            .label("Later")
            .tooltip("Hide this until a newer version is out")
            .on_click(move |_, _, cx| crate::update::everything::put_off(&item, cx));
        Some(
            Banner::new(SharedString::from(format!("host-update-{label}-{version}")), Icon::new(Lucide::CircleArrowUp), theme.info)
                .title(format!("{label} runs orbitd from Orbit {version}"))
                .detail(host_update_detail())
                .action(later)
                .action(update)
                .into_any_element(),
        )
    }

    /// Home, with load balancing able to start the thread elsewhere: the
    /// machines it can pick whose `orbitd` needs an update.
    fn balance_update_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.thread_id().is_some() {
            return None;
        }
        let app = self.app.read(cx);
        let active = app.active_entry().id.clone();
        let pool: Vec<(String, String)> =
            app.hosts().hosts.iter().map(|h| (h.id.clone(), h.balance.clone())).collect();
        let behind: Vec<(String, String)> = crate::update::everything::hosts_behind(&self.app, cx)
            .into_iter()
            .filter_map(|p| match p {
                crate::update::everything::Pending::Host { id, label, .. } => Some((id, label)),
                _ => None,
            })
            .collect();
        let names = balanced_behind(&pool, &active, &behind)?;
        let key = format!("balance-update-{}", names.join(","));
        if self.put_away(&key) {
            return None;
        }
        let theme = cx.theme().clone();
        let count = names.len();
        let title = if count == 1 { "Update available for 1 machine".to_owned() } else { format!("Update available for {count} machines") };
        let show = Button::new("balance-update-show")
            .small()
            .outline()
            .label("Show updates")
            .on_click(|_, window, cx| crate::settings::open_at(crate::update::SETTINGS_PAGE_TITLE, window, cx));
        Some(
            Banner::new(SharedString::from(key.clone()), Icon::new(Lucide::CircleArrowUp), theme.info)
                .title(title)
                .detail(format!(
                    "Load balancing can start threads on {}, whose orbitd is another version than this app.",
                    names.join(", ")
                ))
                .action(self.dismiss_button("balance-update", key, cx))
                .action(show)
                .into_any_element(),
        )
    }

    /// Home: each repository being cloned, or that just failed to.
    fn clone_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.thread_id().is_some() {
            return Vec::new();
        }
        let theme = cx.theme().clone();
        let mut clones: Vec<CloneState> = self.app.read(cx).state().clones.values().cloned().collect();
        clones.sort_by_key(|c| c.id);
        let mut out = Vec::new();
        for clone in clones {
            let key = format!("clone-{}-{}", clone.id, clone_phase_key(&clone.phase));
            if self.put_away(&key) || matches!(clone.phase, ClonePhase::Done(_) | ClonePhase::Cancelled) {
                continue;
            }
            let name = std::path::Path::new(&clone.folder)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| clone.url.clone());
            let (title, line) = crate::project::clone::describe(&name, Some(&clone));
            let id = clone.id;
            let banner = match &clone.phase {
                ClonePhase::Running => {
                    let app = self.app.clone();
                    Banner::new(SharedString::from(key.clone()), Icon::new(Lucide::Download), if clone.stalled { theme.warning } else { theme.info })
                        .title(title)
                        .detail(line)
                        .action(Button::new(("clone-banner-cancel", id)).small().ghost().label("Cancel").on_click(move |_, window, cx| {
                            app.update(cx, |app, cx| app.run(Command::Workspace(WorkspaceCommand::CancelClone { clone: id }), window, cx));
                        }))
                }
                _ => {
                    let app = self.app.clone();
                    let request = retry_request(&clone);
                    Banner::new(SharedString::from(key.clone()), Icon::new(Lucide::Download), theme.danger)
                        .title(title)
                        .detail(line)
                        .action(self.dismiss_button(&format!("clone-banner-{id}"), key.clone(), cx))
                        .action(Button::new(("clone-banner-retry", id)).small().outline().label("Retry").on_click(move |_, window, cx| {
                            crate::project::clone::start(&app, request.clone(), window, cx);
                        }))
                }
            };
            out.push(banner.into_any_element());
        }
        out
    }

    /// A long Claude Code session left idle past its cache (Settings ›
    /// Agents › Claude Code › Compaction › When idle, set to When you
    /// return): compact it first.
    fn stale_session_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread_id = self.thread_id()?;
        let state = self.app.read(cx).state();
        let thread = state.threads.get(&thread_id)?;
        let (age_minutes, tokens) = stale_session(thread, state.agent_prefs.prefs.idle_compaction, now_ms())?;
        if self.has_text {
            return None;
        }
        let theme = cx.theme().clone();
        let compact = Button::new("stale-session-compact")
            .small()
            .ghost()
            .label("Compact first")
            .tooltip("Sends /compact: the agent summarizes the conversation so far")
            .on_click(cx.listener(move |this, _, window, cx| {
                let command = Command::Send { thread: thread_id, text: "/compact".into(), attachments: vec![], steer: false };
                this.app.update(cx, |app, cx| app.run(command, window, cx));
            }))
            .into_any_element();
        let age = if age_minutes >= 60 { format!("{}h {}m", age_minutes / 60, age_minutes % 60) } else { format!("{age_minutes}m") };
        Some(
            Banner::new(SharedString::from(format!("stale-session-{}", thread_id.0)), Icon::new(Lucide::Hourglass), theme.info)
                .title(format!("This session is {age} old and uses {} tokens", group_thousands(tokens)))
                .detail("Its prompt cache has expired: compacting first makes the next message cheaper.")
                .action(compact)
                .into_any_element(),
        )
    }

    fn fresh_session_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.thread_id()?;
        let fresh = self.app.read(cx).state().live.get(&thread).is_some_and(|l| l.fresh_session);
        if !fresh {
            return None;
        }
        let theme = cx.theme().clone();
        let keep = Button::new("fresh-session-keep")
            .small()
            .ghost()
            .icon(Lucide::Undo2)
            .label("Keep the current session")
            .tooltip("Undo /clear: the agent keeps the conversation above")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.app.update(cx, |app, cx| app.run(Command::KeepSession { thread }, window, cx));
            }))
            .into_any_element();
        Some(
            Banner::new(SharedString::from(format!("fresh-session-{}", thread.0)), Icon::new(Lucide::RefreshCw), theme.info)
                .title("Your next message starts a fresh session")
                .detail("The agent won’t see the earlier messages in this thread.")
                .action(keep)
                .into_any_element(),
        )
    }

    fn agent_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let state = self.app.read(cx).state();
        let (name, trouble) = trouble_for(&state.providers, &self.config)?;
        let provider = state.provider_for(&self.config).cloned().unwrap_or_default();
        let (title, detail, color) = match &trouble {
            AgentTrouble::Missing => (
                format!("{name} isn’t on this computer"),
                "Install it, then check again, or pick another agent.".to_owned(),
                theme.warning,
            ),
            AgentTrouble::NotInstalled => (
                format!("{name} isn’t installed"),
                provider.message.clone().unwrap_or_else(|| "Install its command-line tool, or pick another agent.".into()),
                theme.warning,
            ),
            AgentTrouble::SignedOut => (
                format!("Sign in to {name}"),
                "Sign in with its command-line tool in a terminal, then check again.".to_owned(),
                theme.warning,
            ),
            AgentTrouble::Broken(message) => (format!("{name} isn’t working"), message.clone(), theme.danger),
        };
        let app = self.app.clone();
        let check = Button::new("agent-check")
            .small()
            .outline()
            .icon(IconName::RefreshCw)
            .label("Check again")
            .on_click(move |_, window, cx| app.update(cx, |app, cx| app.run(Command::RefreshProviders, window, cx)));
        let other = Button::new("agent-other")
            .small()
            .ghost()
            .label("Pick another agent…")
            .on_click(cx.listener(|this, _, window, cx| this.open_model_picker(window, cx)));
        let settings = Button::new("agent-settings")
            .small()
            .ghost()
            .label("Settings…")
            .tooltip("Settings › Agents says where Orbit looks for it, and with what environment")
            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::OpenSettings), cx));
        let key = format!("agent-banner-{}-{:?}", self.config.instance_id(), trouble);
        Some(
            Banner::new(SharedString::from(key), Icon::new(Lucide::Plug), color)
                .title(title)
                .detail(detail)
                .action(other)
                .action(settings)
                .action(check)
                .into_any_element(),
        )
    }

    fn usage_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let now = now_ms();
        let state = self.app.read(cx).state();
        // A thread waiting out its limit has the thread's own banner.
        if let Some(thread) = self.thread_id().and_then(|id| state.threads.get(&id))
            && matches!(thread.status, ThreadStatus::RateLimited { .. })
        {
            return None;
        }
        let provider = state.provider_for(&self.config)?.clone();
        let account = state.quota.account(provider.instance_id())?.clone();
        let window = usage_warning(&account, now)?.clone();
        let key = format!("usage-{}-{}-{}", account.instance, window.window.resets_ms, window.window.rejected);
        if self.dismissed_banner.as_deref() == Some(key.as_str()) {
            return None;
        }
        let refused = window.window.rejected && (window.window.resets_ms == 0 || window.window.resets_ms > now);
        let title = if refused {
            format!("{} usage limit reached", window.label)
        } else {
            format!("{:.0}% of the {} limit used", window.window.utilization.unwrap_or(0.0) * 100.0, window.label)
        };
        let resets = (window.window.resets_ms > 0)
            .then(|| format!("resets {}", crate::format::timestamp(window.window.resets_ms, now)));
        // The account names a person: shown on request, like T3's. Hidden,
        // it is left out rather than named as hidden; Show account says so.
        let who = match (&provider.account, self.account_revealed) {
            (Some(account), true) => Some(account.clone()),
            (Some(_), false) => None,
            (None, _) => Some(account.name.clone()).filter(|n| !n.is_empty()),
        };
        let detail = usage_detail(who, account.plan.clone(), resets);
        let reveal = (provider.account.is_some()).then(|| {
            Button::new("usage-reveal")
                .small()
                .ghost()
                .label(if self.account_revealed { "Hide account" } else { "Show account" })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.account_revealed = !this.account_revealed;
                    cx.notify();
                }))
                .into_any_element()
        });
        let manage = usage_url(provider.kind).map(|url| {
            Link::new("usage-manage").href(url).child("Manage usage").text_sm().into_any_element()
        });
        let page = Button::new("usage-page")
            .small()
            .ghost()
            .icon(Lucide::ChartColumn)
            .label("Usage")
            .tooltip_with_action("Orbit’s Usage page", &crate::usage::GoUsage, None)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::usage::GoUsage), cx))
            .into_any_element();
        let dismiss = Button::new("usage-dismiss")
            .small()
            .ghost()
            .icon(IconName::Close)
            .tooltip("Dismiss until it changes")
            .accessibility_label("Dismiss the usage banner")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dismissed_banner = Some(key.clone());
                cx.notify();
            }))
            .into_any_element();
        Some(
            Banner::new(
                SharedString::from(format!("usage-banner-{}", account.instance)),
                Icon::new(Lucide::Gauge),
                if refused { theme.danger } else { theme.warning },
            )
            .title(title)
            .detail(detail)
            .actions(reveal)
            .actions(manage)
            .action(page)
            .action(dismiss)
            .into_any_element(),
        )
    }
}

/// The usage banner's detail line: whose account, its plan, when it
/// resets; what is hidden or unknown is left out. A line that starts with
/// the reset reads as a sentence.
fn usage_detail(who: Option<String>, plan: Option<String>, resets: Option<String>) -> String {
    let starts_with_reset = who.is_none() && plan.is_none();
    let line = [who, plan, resets].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    if !starts_with_reset {
        return line;
    }
    let mut chars = line.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::{AgentTrouble, agent_trouble, balanced_behind, goal_presentation, retry_request, trouble_for, usage_detail, usage_warning};

    #[test]
    fn a_goal_says_where_it_stands_and_what_it_used() {
        let goal = Goal { objective: "x".into(), status: GoalStatus::Active, tokens_used: 120_400, token_budget: Some(200_000), time_used_secs: 3_900, checks: 3, last_check: None };
        assert_eq!(goal_presentation(&goal, true), ("Pursuing goal", Some("120k / 200k tokens · 1 h 5 min · 3 checks".into())));
        assert_eq!(goal_presentation(&goal, false).0, "Goal set", "active while idle");
        let bare = Goal { objective: "x".into(), status: GoalStatus::BudgetLimited, time_used_secs: 59, ..Default::default() };
        assert_eq!(goal_presentation(&bare, false), ("Goal reached its token budget", None));
        assert!(GoalStatus::Paused.resumable() && !GoalStatus::Complete.resumable() && !GoalStatus::Active.resumable());
    }

    #[test]
    fn the_balance_banner_names_machines_balancing_can_pick_that_are_behind() {
        let s = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        let pool = [s("local", ""), s("ssh:box", ""), s("ssh:old", "manual"), s("url:x", "prefer")];
        let behind = [s("ssh:box", "Build box"), s("ssh:old", "Old box"), s("local", "This Mac")];
        assert_eq!(balanced_behind(&pool, "local", &behind), Some(vec!["Build box".to_owned()]), "not Manual only, not the shown one");
        assert_eq!(balanced_behind(&pool, "local", &[]), None);
        assert_eq!(balanced_behind(&pool[..1], "x", &behind), None, "one machine: nothing to balance");
    }

    #[test]
    fn a_failed_clone_retries_into_the_same_folder() {
        let clone = CloneState { id: 1, url: "https://github.com/o/r.git".into(), folder: "/code/r".into(), phase: ClonePhase::Failed("x".into()), stage: String::new(), percent: None, stalled: false };
        let request = retry_request(&clone);
        assert_eq!((request.source.as_str(), request.parent.as_str(), request.name.as_str()), ("https://github.com/o/r.git", "/code", "r"));
    }

    #[test]
    fn a_long_idle_claude_session_offers_to_compact_on_return() {
        let hour = 60 * 60_000;
        let thread = Thread {
            turns: 3,
            updated_ms: 1_000,
            usage: Usage { context_tokens: 250_000, ..Default::default() },
            ..Default::default()
        };
        assert_eq!(super::stale_session(&thread, IdleCompaction::OnReturn, 1_000 + 2 * hour), Some((120, 250_000)));
        assert_eq!(super::stale_session(&thread, IdleCompaction::OnReturn, 1_000 + hour / 2), None, "the cache is still warm");
        assert_eq!(super::stale_session(&thread, IdleCompaction::Off, 1_000 + 2 * hour), None);
        let short = Thread { usage: Usage { context_tokens: 50_000, ..Default::default() }, ..thread.clone() };
        assert_eq!(super::stale_session(&short, IdleCompaction::OnReturn, 1_000 + 2 * hour), None);
        assert_eq!(super::group_thousands(1_234_567), "1,234,567");
        assert_eq!(super::group_thousands(999), "999");
    }

    #[test]
    fn the_usage_detail_leaves_out_what_is_hidden_or_unknown() {
        let s = |v: &str| Some(v.to_owned());
        assert_eq!(usage_detail(s("ada@example.com"), s("Max"), s("resets in 2 h")), "ada@example.com · Max · resets in 2 h");
        assert_eq!(usage_detail(None, s("Max"), s("resets in 2 h")), "Max · resets in 2 h");
        assert_eq!(usage_detail(None, None, s("resets in 2 h")), "Resets in 2 h");
        assert_eq!(usage_detail(None, None, None), "");
    }

    #[test]
    fn the_agent_banner_says_what_keeps_the_agent_from_running() {
        let ready = ProviderInfo { installed: true, signed_in: Some(true), ..Default::default() };
        assert_eq!(agent_trouble(&ready), None);
        assert_eq!(agent_trouble(&ProviderInfo::default()), Some(AgentTrouble::NotInstalled));
        let checking = ProviderInfo { message: Some("Checking…".into()), ..Default::default() };
        assert_eq!(agent_trouble(&checking), None, "no banner while it is being checked");
        let out = ProviderInfo { installed: true, signed_in: Some(false), ..Default::default() };
        assert_eq!(agent_trouble(&out), Some(AgentTrouble::SignedOut));
        let broken = ProviderInfo { installed: true, message: Some("Codex didn't answer within 10 seconds.".into()), ..Default::default() };
        assert_eq!(agent_trouble(&broken), Some(AgentTrouble::Broken("Codex didn't answer within 10 seconds.".into())));
    }

    #[test]
    fn an_agent_the_host_does_not_list_is_missing_once_the_host_has_looked() {
        let pi = ThreadConfig { provider: ProviderKind::Pi, ..Default::default() };
        assert_eq!(trouble_for(&[], &pi), None, "nothing listed yet: still looking");
        let claude = ProviderInfo { kind: ProviderKind::Claude, installed: true, ..Default::default() };
        assert_eq!(trouble_for(std::slice::from_ref(&claude), &pi), Some(("Pi".into(), AgentTrouble::Missing)));
        let checking = ProviderInfo { message: Some("Checking…".into()), ..claude.clone() };
        assert_eq!(trouble_for(&[checking], &pi), None);
        assert_eq!(trouble_for(&[claude], &ThreadConfig::default()), None);
    }

    #[test]
    fn the_usage_banner_shows_near_the_limit_and_at_it() {
        let window = |utilization: f32, rejected: bool, resets_ms: u64| QuotaWindowState {
            window: QuotaWindow { window: "five_hour".into(), utilization: Some(utilization), resets_ms, rejected },
            label: "5-hour".into(),
            span_ms: 0,
            burn_per_hour: None,
            runs_out_ms: None,
        };
        let account = |w: QuotaWindowState| AccountQuota { windows: vec![w], status: QuotaStatus::Ok, ..Default::default() };
        assert!(usage_warning(&account(window(0.5, false, 0)), 10).is_none());
        assert!(usage_warning(&account(window(0.93, false, 0)), 10).is_some());
        assert!(usage_warning(&account(window(0.2, true, 100)), 10).is_some(), "refused until the reset");
        assert!(usage_warning(&account(window(0.2, true, 5)), 10).is_none(), "the reset has passed");
        assert!(usage_warning(&account(window(0.97, false, 5)), 10).is_none(), "a reading from before the reset");
        assert!(usage_warning(&account(window(0.97, false, 100)), 10).is_some());
        let unknown = AccountQuota { status: QuotaStatus::Unknown, ..account(window(1.0, true, 0)) };
        assert!(usage_warning(&unknown, 10).is_none());
    }
}
