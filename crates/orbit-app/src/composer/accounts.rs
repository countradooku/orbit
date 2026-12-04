//! The model picker's Account section: which account a Claude Code or
//! Codex configuration folder is signed in to, the other accounts saved
//! for it, switching between them, and signing in to one more.
//!
//! The engine keeps the credentials (`ProvidersCommand::Accounts` and its
//! siblings); this only shows labels. Switching ends the folder's idle
//! agents so their next message starts on the new account, which the
//! tooltip says before the click.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::Composer;
use crate::assets::Lucide;

/// The accounts the picker shows, for the agent on the rail.
#[derive(Default)]
pub(super) struct Accounts {
    /// The instance they belong to.
    pub instance: Option<String>,
    pub list: Option<AccountList>,
    /// A switch, forget or add is on its way.
    pub busy: bool,
    pub error: Option<String>,
    _task: Option<Task<()>>,
}

/// Whether `kind` keeps one sign-in per configuration folder that Orbit
/// can switch.
pub(super) fn switchable(kind: ProviderKind) -> bool {
    matches!(kind, ProviderKind::Claude | ProviderKind::Codex)
}

impl Composer {
    /// Reads the accounts of `instance` when it is Claude Code or Codex.
    pub(super) fn load_accounts(&mut self, instance: Option<String>, cx: &mut Context<Self>) {
        let kind = instance
            .as_deref()
            .and_then(|id| self.app.read(cx).state().providers.iter().find(|p| p.instance_id() == id).map(|p| p.kind));
        let accounts = &mut self.model_picker.accounts;
        if !kind.is_some_and(switchable) {
            *accounts = Accounts::default();
            return;
        }
        if accounts.instance != instance {
            *accounts = Accounts { instance: instance.clone(), ..Default::default() };
        }
        let id = instance.unwrap_or_default();
        self.accounts_command(ProvidersCommand::Accounts { instance: id }, cx);
    }

    fn accounts_command(&mut self, command: ProvidersCommand, cx: &mut Context<Self>) {
        let instance = self.model_picker.accounts.instance.clone();
        let task = self.app.update(cx, |app, cx| app.call(Command::Providers(command), cx));
        self.model_picker.accounts.busy = true;
        self.model_picker.accounts._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let accounts = &mut this.model_picker.accounts;
                if accounts.instance != instance {
                    return;
                }
                accounts.busy = false;
                match result {
                    Ok(Reply::Providers(ProvidersReply::Accounts(list))) => {
                        accounts.list = Some(*list);
                        accounts.error = None;
                    }
                    Ok(_) => {}
                    Err(message) => accounts.error = Some(message),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn switch_account(&mut self, account: String, cx: &mut Context<Self>) {
        let Some(instance) = self.model_picker.accounts.instance.clone() else { return };
        self.accounts_command(ProvidersCommand::SwitchAccount { instance, account }, cx);
    }

    fn forget_account(&mut self, account: String, cx: &mut Context<Self>) {
        let Some(instance) = self.model_picker.accounts.instance.clone() else { return };
        self.accounts_command(ProvidersCommand::ForgetAccount { instance, account }, cx);
    }

    fn add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(instance) = self.model_picker.accounts.instance.clone() else { return };
        let name = self
            .app
            .read(cx)
            .state()
            .providers
            .iter()
            .find(|p| p.instance_id() == instance)
            .map(|p| p.display_name().to_owned())
            .unwrap_or_default();
        let app = self.app.clone();
        let task = app.update(cx, |app, cx| app.call(Command::Providers(ProvidersCommand::AddAccount { instance }), cx));
        self.model_picker.open = false;
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(Reply::Providers(ProvidersReply::SigningIn { term, command })) => {
                    crate::settings::open_sign_in(app, term, command, &name, window, cx)
                }
                Ok(_) => {}
                Err(message) => {
                    use gpui_kit::component::WindowExt as _;
                    window.push_notification(crate::notify::error(message), cx)
                }
            });
        })
        .detach();
        cx.notify();
    }
}

/// What the picker draws, cloned per frame.
#[derive(Clone, Default)]
pub(super) struct AccountsView {
    pub list: Option<AccountList>,
    pub busy: bool,
    pub error: Option<String>,
}

impl AccountsView {
    pub fn of(accounts: &Accounts) -> Option<Self> {
        accounts.instance.as_ref()?;
        Some(Self { list: accounts.list.clone(), busy: accounts.busy, error: accounts.error.clone() })
    }
}

/// One line about the account, for its row.
pub(super) fn describe(account: &SavedAccount) -> String {
    match &account.plan {
        Some(plan) => format!("{} · {plan}", account.label),
        None => account.label.clone(),
    }
}

/// The section under the models: the signed-in account first, then the
/// others to switch to, then Add account.
pub(super) fn render(view: &AccountsView, this: &WeakEntity<Composer>, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let mut section = v_flex().gap_0p5().px_1().pb_1().child(
        h_flex()
            .px_1()
            .pt_1()
            .gap_2()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .child(div().flex_1().child("Account"))
            .when_some(view.list.as_ref().map(|l| l.config_dir.clone()), |el, dir| {
                el.child(div().max_w(rems(12.)).truncate().font_weight(FontWeight::NORMAL).child(home_relative(&dir)))
            }),
    );
    let Some(list) = &view.list else {
        let note = view.error.clone().unwrap_or_else(|| "Reading the accounts…".into());
        return section.child(div().px_1().text_xs().text_color(theme.muted_foreground).child(note)).into_any_element();
    };
    let current = list.current.clone();
    let mut accounts: Vec<&SavedAccount> = list.saved.iter().collect();
    accounts.sort_by_key(|a| Some(&a.id) != current.as_ref());
    for account in accounts {
        let is_current = Some(&account.id) == current.as_ref();
        let (switch, forget) = (this.clone(), this.clone());
        let (id, forget_id) = (account.id.clone(), account.id.clone());
        let row_id = SharedString::from(format!("account-{}", account.id));
        section = section.child(
            h_flex()
                .id(row_id.clone())
                .group("account-row")
                .px_1()
                .py_1()
                .gap_2()
                .rounded(theme.radius)
                .text_sm()
                .when(!is_current && !view.busy, |el| {
                    el.cursor_pointer().hover(|s| s.bg(theme.muted)).on_click(move |_, _, cx| {
                        let id = id.clone();
                        let _ = switch.update(cx, |this, cx| this.switch_account(id, cx));
                    })
                })
                .child(Icon::new(Lucide::User).xsmall().text_color(theme.muted_foreground))
                .child(div().flex_1().min_w_0().truncate().child(describe(account)))
                .when(is_current, |el| el.child(Icon::new(IconName::Check).xsmall().text_color(theme.primary)))
                .when(!is_current, |el| {
                    el.child(
                        div().opacity(0.).group_hover("account-row", |s| s.opacity(1.)).child(
                            Button::new(SharedString::from(format!("forget-{row_id}")))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip("Forget this account (its sign-in is kept in Orbit’s backups)")
                                .accessibility_label("Forget this account")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let id = forget_id.clone();
                                    let _ = forget.update(cx, |this, cx| this.forget_account(id, cx));
                                }),
                        ),
                    )
                })
                .when(!is_current, |el| {
                    el.tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(
                            "Switch to this account: idle agents using this folder restart on it with your next message",
                        )
                        .build(window, cx)
                    })
                }),
        );
    }
    if list.saved.is_empty() {
        section = section.child(div().px_1().text_xs().text_color(theme.muted_foreground).child("Not signed in here yet."));
    }
    if let Some(problem) = view.error.as_ref().or(list.problem.as_ref()) {
        section = section.child(div().px_1().text_xs().text_color(theme.danger).whitespace_normal().child(problem.clone()));
    }
    let add = this.clone();
    section
        .child(
            div().px_0p5().child(
                Button::new("add-account")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .label("Add account")
                    .disabled(view.busy)
                    .tooltip("Saves this account, then runs the agent’s own sign-in in a terminal")
                    .on_click(move |_, window, cx| {
                        let _ = add.update(cx, |this, cx| this.add_account(window, cx));
                    }),
            ),
        )
        .into_any_element()
}

/// A folder under the home folder as `~/…`, for a short label.
fn home_relative(dir: &str) -> String {
    match std::env::var("HOME").ok().filter(|h| !h.is_empty()).and_then(|home| dir.strip_prefix(&home).map(str::to_owned)) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => dir.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{describe, switchable};
    use orbit_proto::*;

    #[test]
    fn only_folder_based_agents_switch_and_rows_name_the_plan() {
        assert!(switchable(ProviderKind::Claude) && switchable(ProviderKind::Codex));
        assert!(!switchable(ProviderKind::Acp) && !switchable(ProviderKind::OpenCode) && !switchable(ProviderKind::Pi));
        let a = SavedAccount { id: "1".into(), label: "me@x.io".into(), plan: Some("Max 20x".into()), saved_ms: 0 };
        assert_eq!(describe(&a), "me@x.io · Max 20x");
        assert_eq!(describe(&SavedAccount { plan: None, ..a }), "me@x.io");
    }
}
