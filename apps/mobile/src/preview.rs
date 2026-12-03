//! Preview: pages the paired computer serves on its own `localhost` (a dev
//! server), shown in the phone's web view (WKWebView on iOS, WebView on
//! Android) through the localhost tunnel. The list is the computer's
//! listening ports; opening one serves it on the phone's own loopback
//! (`orbit_mobile::preview`), and the web view loads it there, every
//! request carried over the paired, encrypted connection the app already
//! has. The address bar shows the computer's address, Back and Reload
//! drive the web view, and another port or path can be typed. A read-only
//! pairing can't open previews.

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::{ConnectionPhase, PreviewPort};

use crate::store::{Route, Store};
use crate::ui::{caption, section_title, text_button};

/// The computer's ports, and an address to type.
pub fn ports_view() -> impl IntoElement {
    let store = Store::get();
    let read_only = store.core().is_some_and(|core| core.read_only());
    let list = signal(None::<Vec<PreviewPort>>);
    let error = signal(None::<String>);
    let typed = signal(String::new());
    let load = move || {
        let Some(core) = store.core() else { return };
        spawn(async move {
            match core.preview_ports().await {
                Ok(rows) => {
                    list.set(Some(rows));
                    error.set(None);
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    effect(move || {
        if !read_only && store.connection.with(|c| c.phase == ConnectionPhase::Connected) {
            load();
        }
    });
    let open = move |address: String| {
        let address = address.trim().to_owned();
        if address.is_empty() {
            return;
        }
        // Checked here, so a wrong address says why on this page.
        match orbit_mobile::preview_address(&address) {
            Ok(_) => store.push(Route::Preview(address)),
            Err(e) => error.set(Some(e.message)),
        }
    };
    if read_only {
        return view()
            .flex_1()
            .p_4()
            .child(caption("This phone may only read on this computer: previews need full access. Pair again with full access to open them."))
            .into_element();
    }
    scroll()
        .flex_1()
        .child(
            view()
                .pb_6()
                .child(
                    view()
                        .px_3()
                        .py_2()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            nsh_base::input()
                                .test_id("preview-address")
                                .label("Port or localhost address")
                                .placeholder("5173 or localhost:3000/path")
                                .value(move || typed.get())
                                .on_change(move |t: &str| typed.set(t.to_owned()))
                                .on_submit(move |t: &str| open(t.to_owned()))
                                .auto_capitalize(AutoCapitalize::None)
                                .auto_correct(false)
                                .flex_1()
                                .px_3()
                                .py(px(8.0))
                                .border_1()
                                .rounded(move || theme().radius)
                                .border_color(move || theme().input)
                                .text_color(move || theme().foreground),
                        )
                        .child(text_button("Open", move || open(typed.get_untracked())).label("Open address")),
                )
                .child(when(move || error.with(Option::is_some), move || caption(move || error.get().unwrap_or_default()).px_4()))
                .child(view().flex_row().items_center().child(section_title("Listening on the computer")).child(view().flex_1()).child(
                    view().px_3().pt_3().child(text_button("Refresh", load)),
                ))
                .child(dynamic(move || match list.get() {
                    None => caption("Reading the computer’s ports…").px_4().into_element(),
                    Some(rows) if rows.is_empty() => {
                        caption("Nothing listens on the computer’s localhost. Start a dev server there, then Refresh.").px_4().into_element()
                    }
                    Some(rows) => view().child(rows.into_iter().map(port_row).collect::<Vec<_>>()).into_element(),
                }))
                .child(
                    caption("Pages open on this phone through the paired connection, encrypted, with no service in between. The computer only connects to its own localhost.")
                        .px_4()
                        .pt_4(),
                ),
        )
        .into_element()
}

fn port_row(row: PreviewPort) -> impl IntoElement {
    let store = Store::get();
    let address = row.title.clone();
    let mut detail = row.detail.clone();
    if row.forwarded.is_some() {
        detail = if detail.is_empty() { "Open on this phone".to_owned() } else { format!("{detail} · open on this phone") };
    }
    view()
        .role(AccessibilityRole::Button)
        .label(row.title.clone())
        .px_4()
        .py_3()
        .gap_1()
        .border_b_1()
        .border_color(move || theme().border)
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.opacity(0.7))
        .on_press(move || store.push(Route::Preview(address.clone())))
        .child(text(row.title.clone()).text_size(px(16.0)).text_color(move || theme().foreground))
        .child((!detail.is_empty()).then(|| caption(SharedString::from(detail))))
}

/// One page of the computer, in the phone's web view.
pub fn page_view(typed: String) -> impl IntoElement {
    let store = Store::get();
    // What the web view loads (the phone's loopback), what the bar shows
    // (the computer's address), and where it is served on the phone.
    let url = signal(String::new());
    let address = signal(String::new());
    let served = signal(None::<u16>);
    let error = signal(None::<String>);
    let can_go_back = signal(false);
    let editing = signal(String::new());
    let web = element_ref();

    let open = move |typed: String| {
        let Some(core) = store.core() else {
            error.set(Some("Not connected to the computer.".to_owned()));
            return;
        };
        match core.preview_open(&typed) {
            Ok(page) => {
                error.set(None);
                address.set(page.address.clone());
                served.set(Some(page.local));
                if url.get_untracked() == page.url {
                    web.reload();
                } else {
                    url.set(page.url);
                }
            }
            Err(e) => error.set(Some(e.message)),
        }
    };
    open(typed);

    let follow = move |nav: &WebNavigation| {
        can_go_back.set(nav.can_go_back);
        let shown = store.core().and_then(|core| core.preview_address_of(&nav.url)).unwrap_or_else(|| nav.url.clone());
        address.set(shown);
    };

    view()
        .flex_1()
        .child(
            view()
                .px_3()
                .py_2()
                .gap_1()
                .border_b_1()
                .border_color(move || theme().border)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(when(move || can_go_back.get(), move || text_button("Back", move || web.go_back()).label("Page back")))
                        .child(
                            nsh_base::input()
                                .test_id("preview-bar")
                                .label("Address on the computer")
                                .placeholder(move || address.get())
                                .value(move || editing.get())
                                .on_change(move |t: &str| editing.set(t.to_owned()))
                                .on_submit(move |t: &str| {
                                    open(t.to_owned());
                                    editing.set(String::new());
                                })
                                .auto_capitalize(AutoCapitalize::None)
                                .auto_correct(false)
                                .flex_1()
                                .px_3()
                                .py(px(6.0))
                                .border_1()
                                .rounded(move || theme().radius)
                                .border_color(move || theme().input)
                                .text_color(move || theme().foreground),
                        )
                        .child(text_button("Reload", move || web.reload()).label("Reload page")),
                )
                .child(caption(move || match served.get() {
                    Some(port) => SharedString::from(format!("{} · through the tunnel, at localhost:{port} on this phone", address.get())),
                    None => SharedString::from(address.get()),
                })),
        )
        .child(when(move || error.with(Option::is_some), move || caption(move || error.get().unwrap_or_default()).px_4().py_2()))
        .child(when(
            move || store.connection.with(|c| c.phase != ConnectionPhase::Connected),
            || caption("Not connected to the computer: the page loads again once it is back.").px_4().py_1(),
        ))
        .child(when(
            move || !url.with(String::is_empty),
            move || {
                web_view(move || url.get())
                    .test_id("preview-page")
                    .label("Preview")
                    .element_ref(&web)
                    .flex_1()
                    .on_navigation_state_change(follow)
                    .on_error(move |message: &str| error.set(Some(format!("Couldn’t load the page: {message}"))))
                    .on_load(move |nav: &WebNavigation| {
                        error.set(None);
                        follow(nav);
                    })
            },
        ))
}
