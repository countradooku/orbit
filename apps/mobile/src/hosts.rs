//! The Computers tab: every paired host with what waits there, how it is
//! reached (local network, Tailscale), the connection's problem and its
//! fix, and switching, forgetting and unpairing.

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::{ConnectionPhase, HostSummary};

use crate::store::{Route, Store};
use crate::ui::{Tone, button, caption, card, text_button};

/// The hosts list.
pub fn hosts_view() -> impl IntoElement {
    let store = Store::get();
    scroll().flex_1().child(
        view()
            .p_4()
            .gap_3()
            .child(each(move || store.hosts.get(), |s: &HostSummary| s.host.id.clone(), |summary, _| host_card(summary)))
            .child(button("Pair another computer", Tone::Secondary, || true, move || store.push(Route::Pair))),
    )
}

fn host_card(summary: ReadSignal<HostSummary>) -> impl IntoElement {
    let store = Store::get();
    let id = move || summary.with(|s| s.host.id.clone());
    let current = move || summary.with(|s| s.current);
    let busy = signal(false);
    // The connection's state, for the current host.
    let connection_line = move || {
        let c = store.connection.get();
        match c.phase {
            ConnectionPhase::Connected => "Connected".to_owned(),
            ConnectionPhase::Connecting => "Connecting…".to_owned(),
            ConnectionPhase::Disconnected if c.reason.is_empty() => "Can’t reach it".to_owned(),
            ConnectionPhase::Disconnected => c.reason,
            ConnectionPhase::Offline => "Offline".to_owned(),
        }
    };
    card()
        .test_id("host-card")
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    text(move || summary.with(|s| s.host.name.clone()))
                        .flex_1()
                        .text_size(px(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().card_foreground),
                )
                .child(caption(move || summary.with(|s| s.route_label.clone()))),
        )
        .child(text(move || summary.with(|s| s.summary.clone())).text_size(px(15.0)).text_color(move || theme().card_foreground))
        .child(when(current, move || {
            view()
                .gap_1()
                .child(caption(connection_line))
                .child(when(
                    move || store.connection.with(|c| !c.fix.is_empty()),
                    move || {
                        text(move || store.connection.get().fix)
                            .test_id("host-fix")
                            .text_size(px(14.0))
                            .text_color(move || theme().destructive)
                    },
                ))
        }))
        .child(when(
            move || summary.with(|s| !s.fingerprint.is_empty()),
            move || caption(move || format!("Key {}", summary.with(|s| s.fingerprint.clone()))),
        ))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(when(move || !current(), move || {
                    text_button("Switch to this computer", move || {
                        if let Some(core) = &store.core()
                            && let Err(e) = core.connect(id())
                        {
                            store.say(e.message);
                        }
                        store.refresh_hosts();
                    })
                }))
                .child(when(current, move || {
                    text_button("Reconnect", move || {
                        if let Some(core) = &store.core() {
                            core.reconnect_now();
                        }
                    })
                }))
                .child(text_button("Forget on this phone", move || {
                    if let Some(core) = &store.core()
                        && let Err(e) = core.remove_host(id())
                    {
                        store.say(e.message);
                    }
                    store.refresh_hosts();
                }))
                .child(text_button("Remove from both", move || {
                    if busy.get_untracked() {
                        return;
                    }
                    let Some(core) = store.core() else { return };
                    let host = id();
                    busy.set(true);

                    spawn(async move {
                        let result = blocking(move || core.unpair_host(host)).await;
                        busy.set(false);
                        match result {
                            Ok(Ok(())) => store.say("Removed: the computer forgot this phone too."),
                            Ok(Err(e)) => store.say(e.message),
                            Err(_) => store.say("Couldn’t remove the computer. Try again."),
                        }
                        store.refresh_hosts();
                    });
                })),
        )
}
