//! The Inbox, the app's home tab: every unanswered approval, question and
//! plan across the host's threads, oldest first, each answerable in place.

use nsh_base::theme;
use nsh_core::prelude::*;
use orbit_mobile::InboxItem;

use crate::request::request_card;
use crate::store::{Route, Store};
use crate::ui::{caption, text_button};

/// The Inbox tab.
pub fn inbox_view() -> impl IntoElement {
    let store = Store::get();
    scroll().flex_1().child(
        view()
            .p_4()
            .gap_4()
            .child(when(move || store.inbox.with(Vec::is_empty), move || {
                view()
                    .py_6()
                    .items_center()
                    .gap_1()
                    .child(text("Nothing needs you").text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).text_color(move || theme().foreground))
                    .child(caption("Approvals, questions and plans from every thread show up here."))
            }))
            .child(each(
                move || store.inbox.get(),
                |item: &InboxItem| (item.card.thread, item.card.request),
                move |item, _| {
                    let item = item.get_untracked();
                    let thread = item.card.thread;
                    let place = if item.project_name.is_empty() { item.thread_title.clone() } else { format!("{} · {}", item.project_name, item.thread_title) };
                    view()
                        .gap_1()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .child(caption(SharedString::from(place)).flex_1().number_of_lines(1))
                                .child(text_button("Open", move || store.push(Route::Thread(thread)))),
                        )
                        .child(request_card(item.card))
                },
            )),
    )
}
