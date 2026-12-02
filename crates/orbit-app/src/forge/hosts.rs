//! Settings › Source control: each host's account, token and on/off, the
//! hosts offered in pickers, a host added by hand, signing gh in with a
//! one-time code, pull request routing between machines, named text
//! generators with their model lists, and the default merge method.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use orbit_proto::*;
use serde::{Deserialize, Serialize};

use super::integrations::{get as integ, update as set_integ};
use super::source_control::{get as scm, update as set_scm};
use crate::settings::kit::{SettingField, SettingGroup, SettingItem};

/// What another machine may do through this one's sign-in to a host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Routing {
    #[default]
    Off,
    /// Read pull requests and issues.
    Read,
    /// Read, and merge, comment, review and change them.
    ReadWrite,
}

impl Routing {
    pub const ALL: [Routing; 3] = [Routing::Off, Routing::Read, Routing::ReadWrite];

    pub fn label(self) -> &'static str {
        match self {
            Routing::Off => "Off",
            Routing::Read => "Read PRs",
            Routing::ReadWrite => "Read and act",
        }
    }
}

/// The permission set for machine `host` on this device.
pub fn routing(host: &str, cx: &App) -> Routing {
    crate::prefs::get(cx).pr_routing.iter().find(|(h, _)| h == host).map(|(_, r)| *r).unwrap_or_default()
}

/// A host being added by hand, and models listed per generator.
#[derive(Default)]
struct Draft {
    kind: ForgeKind,
    host: String,
    models: std::collections::HashMap<String, Result<Vec<String>, String>>,
}

impl Global for Draft {}

fn draft(cx: &mut App) -> &mut Draft {
    cx.default_global::<Draft>()
}

/// The hosts to show: what a rescan found, then hosts kept in Settings.
fn known(scan: &[DetectedHost], cx: &App) -> Vec<(ForgeKind, String, Vec<String>)> {
    let mut hosts: Vec<(ForgeKind, String, Vec<String>)> = scan.iter().map(|h| (h.kind, h.host.clone(), h.accounts.clone())).collect();
    for h in &integ(cx).hosts {
        if !hosts.iter().any(|(k, host, _)| *k == h.kind && host == &h.host) {
            hosts.push((h.kind, h.host.clone(), Vec::new()));
        }
    }
    hosts
}

/// A group per host: account (several gh logins), token, Atlassian email
/// (Bitbucket), on/off and, for GitHub, a sign-in with a one-time code.
pub fn host_groups(scan: &[DetectedHost], cx: &App) -> Vec<SettingGroup> {
    known(scan, cx)
        .into_iter()
        .map(|(kind, host, accounts)| {
            let (k, h) = (kind, host.clone());
            let mut items = vec![SettingItem::new(
                "Use this host",
                SettingField::switch(
                    move |cx| !integ(cx).host(k, &h).is_some_and(|s| s.disabled),
                    {
                        let h = host.clone();
                        move |on, cx| set_integ(cx, |s| s.host_mut(k, &h).disabled = !on)
                    },
                )
                .default_value(true),
            )
            .description("Off: Orbit doesn’t ask this host for pull requests or issues.")
            .keywords(["disable", "turn off", "host"])];
            if kind == ForgeKind::GitHub && accounts.len() > 1 {
                let mut options = vec![(SharedString::default(), SharedString::from("gh’s active account"))];
                options.extend(accounts.iter().map(|a| (SharedString::from(a.clone()), SharedString::from(a.clone()))));
                let (h1, h2) = (host.clone(), host.clone());
                items.push(
                    SettingItem::new(
                        "Account",
                        SettingField::dropdown(
                            options,
                            move |cx| SharedString::from(integ(cx).host(k, &h1).map(|s| s.account.clone()).unwrap_or_default()),
                            move |v, cx| set_integ(cx, |s| s.host_mut(k, &h2).account = v.to_string()),
                        ),
                    )
                    .description("gh is signed in with several accounts here; Orbit uses this one for this host.")
                    .keywords(["account", "login", "gh auth", "switch"]),
                );
            }
            let (h1, h2) = (host.clone(), host.clone());
            items.push(
                SettingItem::new(
                    "Token",
                    SettingField::text(
                        if matches!(kind, ForgeKind::GitHub | ForgeKind::GitLab) { "Optional: used instead of the CLI’s sign-in" } else { "Token" },
                        true,
                        move |cx| SharedString::from(integ(cx).host(k, &h1).map(|s| s.token.clone()).unwrap_or_default()),
                        move |v, cx| set_integ(cx, |s| s.host_mut(k, &h2).token = v.to_string()),
                    )
                    .default_value(SharedString::default()),
                )
                .description(token_help(kind))
                .keywords(["token", "pat", "api key", "secret", "op://"]),
            );
            if kind == ForgeKind::Bitbucket {
                let (h1, h2) = (host.clone(), host.clone());
                items.push(
                    SettingItem::new(
                        "Atlassian email",
                        SettingField::text(
                            "you@company.com",
                            false,
                            move |cx| SharedString::from(integ(cx).host(k, &h1).map(|s| s.email.clone()).unwrap_or_default()),
                            move |v, cx| set_integ(cx, |s| s.host_mut(k, &h2).email = v.to_string()),
                        )
                        .default_value(SharedString::default()),
                    )
                    .description("With an Atlassian API token. Leave empty for a repository or workspace access token.")
                    .keywords(["bitbucket", "atlassian", "email"]),
                );
            }
            if kind == ForgeKind::GitHub {
                let h = host.clone();
                items.push(
                    SettingItem::render(move |_, _, _| {
                        let h = h.clone();
                        Button::new(SharedString::from(format!("sign-in-{h}")))
                            .small()
                            .outline()
                            .label("Sign in with a code…")
                            .on_click(move |_, window, cx| sign_in(&h, window, cx))
                    })
                    .titled("Sign in")
                    .description("Signs gh in to this host with a one-time code you enter in the browser; the sign-in stays gh’s.")
                    .keywords(["device", "sign in", "login", "oauth", "github app"]),
                );
            }
            SettingGroup::new().title(format!("{} · {host}", kind.label())).items(items)
        })
        .collect()
}

fn token_help(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "A personal access token Orbit hands gh as GH_TOKEN; empty uses gh’s own sign-in. A secret reference (op://…) works too.",
        ForgeKind::GitLab => "A personal access token Orbit hands glab as GITLAB_TOKEN; empty uses glab’s own sign-in.",
        ForgeKind::Gitea => "An access token from the server’s Settings › Applications; empty uses the one tea keeps for it.",
        ForgeKind::AzureDevOps => "A personal access token (Code, Work items); empty uses your az sign-in.",
        ForgeKind::Bitbucket => "An Atlassian API token (with your email) or an access token.",
    }
}

/// Starts gh's device sign-in and shows the code to enter.
pub(crate) fn sign_in(host: &str, window: &mut Window, cx: &mut App) {
    let app = cx.global::<super::source_control::SourceControl>().app();
    let task = app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::SignIn { kind: ForgeKind::GitHub, host: host.to_owned() }), cx));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = handle.update(cx, |_, window, cx| match result {
            Ok(Reply::Forge(ForgeReply::SignIn(code))) => {
                cx.open_url(&code.url);
                let (shown, url) = (SharedString::from(code.code.clone()), code.url.clone());
                window.open_dialog(cx, move |dialog, _, cx| {
                    let theme = cx.theme();
                    let url = url.clone();
                    dialog.title("Enter this code in your browser").w(px(440.)).child(
                        v_flex()
                            .gap_3()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .px_3()
                                    .py_2()
                                    .rounded(theme.radius)
                                    .bg(theme.muted)
                                    .font_family(theme.mono_font_family.clone())
                                    .text_lg()
                                    .child(shown.clone())
                                    .child(Clipboard::new("copy-device-code").value(shown.clone())),
                            )
                            .child(div().text_sm().text_color(theme.muted_foreground).child(format!(
                                "Orbit opened {url}. Paste the code there and approve; then Rescan shows the account."
                            )))
                            .child(Button::new("open-device-page").small().outline().label("Open the page again").on_click(move |_, _, cx| cx.open_url(&url))),
                    )
                });
            }
            Ok(_) => {}
            Err(message) => window.push_notification(crate::notify::error(message).title("Couldn’t start the sign-in"), cx),
        });
    })
    .detach();
}

/// Adding a self-hosted server by hand, and which hosts pickers offer.
pub fn add_group() -> SettingGroup {
    let kinds: Vec<(SharedString, SharedString)> =
        ForgeKind::ALL.iter().enumerate().map(|(i, k)| (SharedString::from(i.to_string()), SharedString::from(k.label()))).collect();
    SettingGroup::new().title("Other hosts").items(
        [
            SettingItem::new(
                "Kind",
                SettingField::dropdown(
                    kinds,
                    |cx| {
                        let kind = cx.try_global::<Draft>().map(|d| d.kind).unwrap_or_default();
                        SharedString::from(ForgeKind::ALL.iter().position(|k| *k == kind).unwrap_or(0).to_string())
                    },
                    |v, cx| {
                        if let Some(kind) = v.parse::<usize>().ok().and_then(|i| ForgeKind::ALL.get(i)) {
                            draft(cx).kind = *kind;
                        }
                    },
                ),
            )
            .description("A self-hosted server whose name doesn’t say what it runs (git.acme.dev): pick its kind, type its address, then Add.")
            .keywords(["self-hosted", "forgejo", "gitea", "enterprise", "add host"]),
            SettingItem::new(
                "Address",
                SettingField::text(
                    "git.example.com",
                    false,
                    |cx| SharedString::from(cx.try_global::<Draft>().map(|d| d.host.clone()).unwrap_or_default()),
                    |v, cx| draft(cx).host = v.to_string(),
                )
                .default_value(SharedString::default()),
            ),
            SettingItem::render(|_, _, _| {
                Button::new("add-host").small().outline().label("Add host").on_click(|_, _, cx| {
                    let d = draft(cx);
                    let (kind, host) = (d.kind, d.host.trim().trim_start_matches("https://").trim_end_matches('/').to_owned());
                    if host.is_empty() {
                        return;
                    }
                    d.host.clear();
                    set_integ(cx, |s| {
                        s.host_mut(kind, &host);
                    });
                })
            })
            .titled("Add"),
        ]
        .into_iter()
        .chain(ForgeKind::ALL.into_iter().filter(|k| *k != ForgeKind::GitHub).map(|k| {
            SettingItem::new(
                format!("Offer {} in pickers", k.label()),
                SettingField::switch(move |cx| integ(cx).offers(k), move |on, cx| {
                    set_integ(cx, |s| {
                        s.offered.retain(|x| *x != k);
                        if on {
                            s.offered.push(k);
                        }
                    })
                })
                .default_value(false),
            )
            .description("List it beside GitHub where Orbit asks which host to use (cloning, publishing).")
            .keywords(["offer", "picker", "providers"])
        })),
    )
}

/// Pull request routing: for each other machine connected, what it may
/// do through this one's sign-in. Kept on this device.
pub fn routing_group(app: &Entity<AppState>, cx: &App) -> Option<SettingGroup> {
    let machines: Vec<(String, String)> = app.read(cx).connected_hosts().into_iter().skip(1).map(|(id, name, _)| (id, name)).collect();
    if machines.is_empty() {
        return None;
    }
    let options: Vec<(SharedString, SharedString)> =
        Routing::ALL.iter().enumerate().map(|(i, r)| (SharedString::from(i.to_string()), SharedString::from(r.label()))).collect();
    Some(
        SettingGroup::new()
            .title("Pull request routing")
            .description(
                "When this machine can’t reach a project’s host (not signed in, no CLI), it can read pull requests through \
                 another machine you trust. Read and act also lets it merge, comment and review there. This applies to this \
                 device only.",
            )
            .items(machines.into_iter().map(|(id, name)| {
                let (read, write) = (id.clone(), id.clone());
                SettingItem::new(
                    name,
                    SettingField::dropdown(
                        options.clone(),
                        move |cx| SharedString::from(Routing::ALL.iter().position(|r| *r == routing(&read, cx)).unwrap_or(0).to_string()),
                        move |v, cx| {
                            let Some(r) = v.parse::<usize>().ok().and_then(|i| Routing::ALL.get(i)).copied() else { return };
                            let id = write.clone();
                            crate::prefs::update(cx, |p| {
                                p.pr_routing.retain(|(h, _)| *h != id);
                                if r != Routing::Off {
                                    p.pr_routing.push((id.clone(), r));
                                }
                            });
                        },
                    ),
                )
                .keywords(["routing", "machines", "environments", "read prs"])
            })),
    )
}

use crate::app_state::AppState;

/// The default merge method.
pub fn merge_method_item() -> SettingItem {
    let mut options = vec![(SharedString::from("last"), SharedString::from("The last one used in the repository"))];
    options.extend(MergeMethod::ALL.iter().map(|m| (SharedString::from(format!("{m:?}")), SharedString::from(m.label()))));
    SettingItem::new(
        "Merge method",
        SettingField::dropdown(
            options,
            |cx| SharedString::from(scm(cx).merge_method.map(|m| format!("{m:?}")).unwrap_or_else(|| "last".into())),
            |v, cx| {
                let method = MergeMethod::ALL.into_iter().find(|m| format!("{m:?}") == v.as_ref());
                set_scm(cx, |s| s.merge_method = method);
            },
        ),
    )
    .description("Offered first when merging. A project can choose its own in its settings.")
    .keywords(["merge", "squash", "rebase", "default"])
}

/// Named text generators beside the main backend: enable each, its
/// backend, address and key (or a secret reference), and its model list.
pub fn generators_group(cx: &App) -> SettingGroup {
    let generators = scm(cx).text.generators.clone();
    let mut items: Vec<SettingItem> = Vec::new();
    for g in generators {
        let id = g.id.clone();
        let edit = |id: String, change: fn(&mut TextGenerator, String)| {
            move |v: SharedString, cx: &mut App| {
                set_scm(cx, |s| {
                    if let Some(g) = s.text.generators.iter_mut().find(|g| g.id == id) {
                        change(g, v.to_string());
                    }
                })
            }
        };
        let read = |id: String, field: fn(&TextGenerator) -> String| {
            move |cx: &App| SharedString::from(scm(cx).text.generators.iter().find(|g| g.id == id).map(field).unwrap_or_default())
        };
        let (on_id, set_id) = (id.clone(), id.clone());
        items.push(
            SettingItem::new(
                format!("{} ({})", if g.name.is_empty() { &g.id } else { &g.name }, g.backend.label()),
                SettingField::switch(
                    move |cx| scm(cx).text.generators.iter().any(|g| g.id == on_id && g.enabled),
                    move |on, cx| {
                        set_scm(cx, |s| {
                            if let Some(g) = s.text.generators.iter_mut().find(|g| g.id == set_id) {
                                g.enabled = on;
                            }
                        })
                    },
                ),
            )
            .description(format!("Pick its models as {id}:model in the model fields above."))
            .keywords(["generator", "model", "llm"]),
        );
        items.push(
            SettingItem::new(format!("{id} address"), SettingField::text(g.backend.default_endpoint(), false, read(id.clone(), |g| g.endpoint.clone()), edit(id.clone(), |g, v| g.endpoint = v)).default_value(SharedString::default()))
                .keywords(["endpoint", "url"]),
        );
        items.push(
            SettingItem::new(format!("{id} key"), SettingField::text("Key or op://vault/item/field", true, read(id.clone(), |g| g.api_key.clone()), edit(id.clone(), |g, v| g.api_key = v)).default_value(SharedString::default()))
                .description("Kept in Orbit’s data folder, never in logs; a secret reference is read when it is used.")
                .keywords(["api key", "secret", "1password"]),
        );
        let (list_id, remove_id) = (id.clone(), id.clone());
        items.push(
            SettingItem::render(move |_, _, cx| {
                let (list_id, remove_id) = (list_id.clone(), remove_id.clone());
                let theme = cx.theme();
                let listed = cx.try_global::<Draft>().and_then(|d| d.models.get(&list_id).cloned());
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new(SharedString::from(format!("models-{list_id}"))).xsmall().outline().label("Show models").on_click({
                                let id = list_id.clone();
                                move |_, _, cx| list_models(id.clone(), cx)
                            }))
                            .child(Button::new(SharedString::from(format!("remove-{remove_id}"))).xsmall().ghost().label("Remove").on_click(move |_, _, cx| {
                                let id = remove_id.clone();
                                set_scm(cx, |s| s.text.generators.retain(|g| g.id != id));
                            })),
                    )
                    .children(listed.map(|r| match r {
                        Ok(models) if models.is_empty() => div().text_xs().text_color(theme.muted_foreground).child("It lists no models."),
                        Ok(models) => div().text_xs().text_color(theme.muted_foreground).child(models.join(", ")),
                        Err(e) => div().text_xs().text_color(theme.danger).child(e),
                    }))
            })
            .titled(format!("{id} models")),
        );
    }
    items.push(
        SettingItem::render(|_, _, _| {
            h_flex().gap_2().children(TextBackend::ALL.into_iter().filter(|b| *b != TextBackend::Agent).map(|backend| {
                Button::new(SharedString::from(format!("add-generator-{backend:?}"))).xsmall().outline().label(format!("Add {}", backend.label())).on_click(move |_, _, cx| {
                    set_scm(cx, |s| {
                        let base = format!("{backend:?}").to_lowercase();
                        let mut id = base.clone();
                        let mut n = 2;
                        while s.text.generators.iter().any(|g| g.id == id) {
                            id = format!("{base}{n}");
                            n += 1;
                        }
                        s.text.generators.push(TextGenerator { id: id.clone(), name: backend.label().to_owned(), enabled: true, backend, ..Default::default() });
                    })
                })
            }))
        })
        .titled("Add a generator"),
    );
    SettingGroup::new()
        .title("More text generators")
        .description("Generators beside the one above, each with its own address and key. Name a model as <generator>:<model> to use it.")
        .items(items)
}

/// Lists a generator's models with the settings as they are on the page.
fn list_models(id: String, cx: &mut App) {
    let app = cx.global::<super::source_control::SourceControl>().app();
    let settings = Box::new(scm(cx).clone());
    let task = app.update(cx, |app, cx| app.call(Command::Forge(ForgeCommand::TextModels { generator: id.clone(), settings }), cx));
    cx.spawn(async move |cx| {
        let result = match task.await {
            Ok(Reply::Forge(ForgeReply::Models(models))) => Ok(models),
            Ok(_) => Err("Unexpected reply.".to_owned()),
            Err(e) => Err(e),
        };
        cx.update(|cx| {
            draft(cx).models.insert(id, result);
            cx.refresh_windows();
        });
    })
    .detach();
}
