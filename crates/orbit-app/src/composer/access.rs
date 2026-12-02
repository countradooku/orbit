//! The access level under the composer: what the agent may do without
//! asking.
//!
//! The menu lists every level the organization's managed policy allows
//! (the rest show, disabled, with who decided), and says in one line what
//! the thread's agent does instead when it can't run a level as asked (an
//! agent without an automatic review asks at Auto; Pi has no approval
//! step). `CycleAccess` (Ctrl+Shift+Y, Cmd on macOS) steps to the next
//! allowed level without opening anything.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::{Composer, CycleAccess};
use crate::assets::Lucide;

impl Composer {
    /// The managed policy the engine reported, if any.
    fn policy(&self, cx: &App) -> Option<ManagedPolicy> {
        self.app.read(cx).state().provider_extras.as_ref().and_then(|s| s.policy.clone())
    }

    pub(super) fn on_cycle_access(&mut self, _: &CycleAccess, _: &mut Window, cx: &mut Context<Self>) {
        let next = next_level(self.config.access, self.policy(cx).as_ref());
        self.update_config(|c| c.access = next, cx);
    }

    /// The access button and its menu.
    pub(super) fn render_access(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let access = self.config.access;
        let warn = access == Access::Full;
        let policy = self.policy(cx);
        let state = self.app.read(cx).state();
        let agent = state.provider_for(&self.config).map(|p| p.display_name().to_owned()).unwrap_or_else(|| self.config.provider.label().to_owned());
        let fallback = access.fallback(self.config.provider).map(|(_, why)| why);
        let this = cx.weak_entity();
        let tooltip = match fallback {
            Some(why) => format!("{}: {why}", access.label()),
            None => format!("What {agent} may do without asking"),
        };
        Button::new("access")
            .ghost()
            .xsmall()
            .icon(Icon::new(if warn { Lucide::ShieldAlert } else { Lucide::ShieldCheck }))
            .label(access.label())
            .tooltip_with_action(tooltip, &CycleAccess, Some("Composer"))
            .when(warn, |b| b.text_color(theme.warning))
            .dropdown_menu(move |mut menu, _, _| {
                for level in Access::ALL {
                    let this = this.clone();
                    let forbidden = policy.as_ref().is_some_and(|p| p.forbids(level));
                    menu = menu.item(
                        PopupMenuItem::new(access_description(level))
                            .checked(level == access)
                            .disabled(forbidden)
                            .on_click(move |_, _, cx| {
                                let _ = this.update(cx, |this, cx| this.update_config(|c| c.access = level, cx));
                            }),
                    );
                }
                if let Some(why) = fallback {
                    menu = menu.separator().item(PopupMenuItem::label(format!("{agent}: {why}")));
                }
                if let Some(policy) = policy.as_ref().filter(|p| p.max_access.is_some()) {
                    menu = menu.separator().item(PopupMenuItem::label(policy_note(policy)));
                    if let Some(url) = &policy.support_url {
                        menu = menu.item(PopupMenuItem::link("Ask for an exception", url.clone()));
                    }
                }
                menu
            })
            .into_any_element()
    }
}

/// The next level after `access` that the policy allows, round to the
/// first.
pub(super) fn next_level(access: Access, policy: Option<&ManagedPolicy>) -> Access {
    let allowed: Vec<Access> = Access::ALL.into_iter().filter(|a| policy.is_none_or(|p| !p.forbids(*a))).collect();
    let at = allowed.iter().position(|a| *a == access);
    match at {
        Some(at) => allowed[(at + 1) % allowed.len()],
        None => allowed.first().copied().unwrap_or(Access::Ask),
    }
}

/// Who limits the levels, and to what.
pub(super) fn policy_note(policy: &ManagedPolicy) -> String {
    let org = if policy.organization.is_empty() { "Your organization" } else { policy.organization.as_str() };
    let cap = policy.max_access.unwrap_or(Access::Ask).label();
    match &policy.problem {
        Some(problem) => format!("Managed policy can’t be read ({problem}); at most {cap} until it is fixed."),
        None => format!("{org} allows at most {cap} on this computer."),
    }
}

pub(super) fn access_description(level: Access) -> &'static str {
    match level {
        Access::Readonly => "Readonly — reads files, changes nothing",
        Access::Ask => "Ask first — asks before commands and edits",
        Access::AutoEdit => "Auto-edit — edits freely, asks before commands",
        Access::Auto => "Auto — the agent’s own review approves routine work, asks about risky",
        Access::Full => "Full access — never asks",
    }
}

/// Why the Plan toggle is off for an agent without a plan mode.
pub(super) fn no_plan_note(agent: &str) -> String {
    format!("{agent} has no plan mode: it acts on each message. Ask it for a plan in words, or pick an agent with Plan.")
}

#[cfg(test)]
mod tests {
    use orbit_proto::{Access, ManagedPolicy};

    use super::{next_level, policy_note};

    #[test]
    fn cycling_goes_round_the_levels_the_policy_allows() {
        assert_eq!(next_level(Access::Readonly, None), Access::Ask);
        assert_eq!(next_level(Access::AutoEdit, None), Access::Auto);
        assert_eq!(next_level(Access::Auto, None), Access::Full);
        assert_eq!(next_level(Access::Full, None), Access::Readonly);
        let policy = ManagedPolicy { organization: "Example".into(), max_access: Some(Access::AutoEdit), ..Default::default() };
        assert_eq!(next_level(Access::AutoEdit, Some(&policy)), Access::Readonly, "never past the ceiling");
        assert_eq!(next_level(Access::Full, Some(&policy)), Access::Readonly, "from a forbidden level to the first");
    }

    #[test]
    fn the_policy_note_names_who_decided() {
        let policy = ManagedPolicy { organization: "Example".into(), max_access: Some(Access::Auto), ..Default::default() };
        assert_eq!(policy_note(&policy), "Example allows at most Auto on this computer.");
        let broken = ManagedPolicy { max_access: Some(Access::Ask), problem: Some("bad JSON".into()), ..Default::default() };
        assert_eq!(policy_note(&broken), "Managed policy can’t be read (bad JSON); at most Ask first until it is fixed.");
    }
}
