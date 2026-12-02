//! Pairing: an `orbit://pair` link (scanned with the camera, which opens
//! the app, or pasted) or the host's address and code typed in, then the
//! six digits to compare with the ones the host shows while the person at
//! the host allows this device.

use std::sync::Arc;

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::{HostInfo, Subscription, parse_pair_link};

use crate::store::{Store, device_name};
use crate::ui::{Tone, button, caption, card, field};

/// The pairing form's state, kept in the store so a link that opens the
/// app fills it.
#[derive(Clone, Copy)]
pub struct PairForm {
    pub address: Signal<String>,
    pub code: Signal<String>,
    /// The digits to compare, once the host sent its half.
    pub digits: Signal<Option<String>>,
    pub busy: Signal<bool>,
    pub error: Signal<Option<String>>,
}

impl PairForm {
    pub fn new() -> PairForm {
        PairForm {
            address: signal(String::new()),
            code: signal(String::new()),
            digits: signal(None),
            busy: signal(false),
            error: signal(None),
        }
    }

    /// Fills the form from a pairing link; false when `link` is not one.
    pub fn fill_from_link(&self, link: &str) -> bool {
        match parse_pair_link(link.to_owned()) {
            Some(parsed) => {
                self.address.set(link.trim().to_owned());
                self.code.set(parsed.code);
                self.error.set(None);
                true
            }
            None => false,
        }
    }

    fn can_pair(&self) -> bool {
        !self.busy.get() && !self.address.with(|a| a.trim().is_empty())
    }
}

impl Default for PairForm {
    fn default() -> Self {
        Self::new()
    }
}

/// Starts pairing with what the form holds. `done` gets the new host once
/// the person at the host allowed this device.
pub fn start_pairing(store: &Store, form: PairForm, done: impl Fn(HostInfo) + 'static) {
    let Some(core) = store.core.clone() else { return };
    let address = form.address.get_untracked();
    // A pasted link carries its code: keep the typed one only if the link has none.
    let code = form.code.get_untracked();
    form.busy.set(true);
    form.error.set(None);
    form.digits.set(None);
    // The digits come from the pairing thread: hand them to the engine
    // thread through a stream.
    let digits = Arc::new(Subscription::<String>::new(4));
    let heard = digits.clone();
    spawn(async move {
        while let Some(d) = heard.next().await {
            form.digits.set(Some(d));
        }
    });
    let store = store.clone();
    spawn(async move {
        let sender = digits.clone();
        let device = device_name();
        let paired = blocking(move || {
            let result = core.pair(address, code, device, move |d| {
                sender.push_event(d);
            });
            if let Ok(host) = &result {
                let _ = core.connect(host.id.clone());
            }
            result
        })
        .await;
        digits.unsubscribe();
        form.busy.set(false);
        form.digits.set(None);
        match paired {
            Ok(Ok(host)) => {
                form.address.set(String::new());
                form.code.set(String::new());
                store.refresh_hosts();
                done(host);
            }
            Ok(Err(error)) => form.error.set(Some(error.message)),
            Err(_) => form.error.set(Some("Pairing stopped unexpectedly. Try again.".to_owned())),
        }
    });
}

/// The pairing screen's content.
pub fn pair_view(form: PairForm, done: impl Fn(HostInfo) + Copy + 'static) -> impl IntoElement {
    let store = Store::get();
    scroll().flex_1().child(
        view()
            .p_4()
            .gap_4()
            .child(
                view()
                    .gap_1()
                    .child(
                        text("Pair with a computer")
                            .role(AccessibilityRole::Header)
                            .text_size(px(24.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(move || theme().foreground),
                    )
                    .child(caption(
                        "On the computer, open Orbit › Settings › Hosts › Share this computer. Scan its QR code with the camera, or type the address and code it shows.",
                    )),
            )
            .child(field("Address or pairing link", "192.168.1.20:7841 or orbit://pair?…", form.address, "pair-address"))
            .child(field("Code", "ABCD-EFGH", form.code, "pair-code"))
            .child(when(
                move || form.error.with(Option::is_some),
                move || {
                    text(move || form.error.get().unwrap_or_default())
                        .test_id("pair-error")
                        .text_size(px(14.0))
                        .text_color(move || theme().destructive)
                },
            ))
            .child(when(
                move || form.busy.get(),
                move || {
                    card()
                        .child(
                            text(move || match form.digits.get() {
                                Some(_) => "Check these digits match the ones on the computer, then allow this phone there.",
                                None => "Reaching the computer…",
                            })
                            .text_size(px(15.0))
                            .text_color(move || theme().card_foreground),
                        )
                        .child(when(
                            move || form.digits.with(Option::is_some),
                            move || {
                                text(move || spaced(&form.digits.get().unwrap_or_default()))
                                    .test_id("pair-digits")
                                    .label("Digits to compare")
                                    .self_center()
                                    .py_2()
                                    .text_size(px(34.0))
                                    .font_weight(FontWeight::BOLD)
                                    .font_family(move || theme().font_mono.clone().unwrap_or_else(|| SharedString::from("monospace")))
                                    .text_color(move || theme().card_foreground)
                            },
                        ))
                },
            ))
            .child(button("Pair", Tone::Primary, move || form.can_pair(), move || {
                // A link pasted into the address fills the code too.
                let address = form.address.get_untracked();
                if parse_pair_link(address.clone()).is_some() && form.code.with_untracked(|c| c.trim().is_empty()) {
                    form.fill_from_link(&address);
                }
                start_pairing(&store, form, done);
            })),
    )
}

/// "123456" as "123 456", easier to compare.
pub fn spaced(digits: &str) -> String {
    let chars: Vec<char> = digits.chars().collect();
    if chars.len() == 6 {
        format!("{} {}", chars[..3].iter().collect::<String>(), chars[3..].iter().collect::<String>())
    } else {
        digits.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::spaced;

    #[test]
    fn digits_read_in_two_groups() {
        assert_eq!(spaced("123456"), "123 456");
        assert_eq!(spaced("12"), "12");
    }
}
