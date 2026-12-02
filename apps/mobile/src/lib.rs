//! Orbit's phone and tablet app: a Native Shell app written in Rust. Its
//! screens are NSH components drawn with each platform's own views (UIKit
//! on iOS, Android views on Android); its state comes from the client core,
//! `orbit-mobile`, which alone speaks to the host. See `docs/MOBILE.md`.

pub mod pair;
pub mod store;
pub mod ui;

use nsh_base::theme;
use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;
use orbit_mobile::{ConnectionPhase, parse_pair_link};

use crate::pair::pair_view;
use crate::store::Store;
use crate::ui::{Tone, button, caption, card, header, is_mobile};

/// The app's UI set (`nsh.json` `"rust"`).
#[native_module("orbit/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// The root: pairing until a host is paired, then the host's screens.
#[component]
pub fn App() -> impl IntoElement {
    let store = Store::open();
    provide_context(store.clone());
    listen_for_links(&store);
    app_window().id("main").content(move || {
        let store = Store::get();
        view()
            .flex_1()
            .bg(move || theme().background)
            .text_color(move || theme().foreground)
            .child(
                view().flex_1().p_safe_area().child(
                    when(move || store.fatal.with(Option::is_some), move || {
                        let store = Store::get();
                        view().flex_1().p_4().justify_center().child(caption(move || store.fatal.get().unwrap_or_default()))
                    })
                    .otherwise(move || {
                        let store = Store::get();
                        view().flex_1().child(
                            when(move || store.hosts.with(Vec::is_empty), move || {
                                let store = Store::get();
                                view()
                                    .flex_1()
                                    .child(when(|| !is_mobile(), || header("Orbit", None)))
                                    .child(pair_view(store.pair, |_| {}))
                            })
                            .otherwise(connected_view),
                        )
                    }),
                ),
            )
    })
}

/// Opens `orbit://pair` links (the camera app scanning the host's QR code,
/// or a link tapped elsewhere) into the pairing form.
fn listen_for_links(store: &Store) {
    let store = store.clone();
    spawn(async move {
        loop {
            let link = next_url_scheme_open().await;
            if parse_pair_link(link.clone()).is_some() {
                store.pair.fill_from_link(&link);
            }
        }
    });
}

/// The selected host's connection and its threads (M0's placeholder, which
/// the hosts and thread screens replace).
fn connected_view() -> impl IntoElement {
    let store = Store::get();
    let core = store.core();
    let status = move || {
        let c = store.connection.get();
        let name = store.hosts.with(|h| h.iter().find(|s| s.current).map(|s| s.host.name.clone())).unwrap_or_default();
        match c.phase {
            ConnectionPhase::Connected => format!("Connected to {name}"),
            ConnectionPhase::Connecting => format!("Connecting to {name}…"),
            ConnectionPhase::Disconnected => format!("Can’t reach {name}"),
            ConnectionPhase::Offline => "Offline".to_owned(),
        }
    };
    view()
        .flex_1()
        .child(when(|| !is_mobile(), || header("Orbit", None)))
        .child(
            scroll().flex_1().child(
                view()
                    .p_4()
                    .gap_3()
                    .child(
                        card()
                            .child(text(move || status()).test_id("connection").text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD))
                            .child(when(
                                move || store.connection.with(|c| !c.fix.is_empty()),
                                move || caption(move || store.connection.get().fix),
                            ))
                            .child(caption(move || {
                                let n = store.threads.with(Vec::len);
                                format!("{n} thread{}", if n == 1 { "" } else { "s" })
                            })),
                    )
                    .child(each(
                        move || store.threads.get(),
                        |row| row.id,
                        |row, _| text(move || row.with(|r| r.title.clone())).py_1().text_size(px(16.0)),
                    ))
                    .child(button("Reconnect", Tone::Secondary, || true, move || core.reconnect_now())),
            ),
        )
}
