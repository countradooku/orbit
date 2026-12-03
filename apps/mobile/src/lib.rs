//! Orbit's phone and tablet app: a Native Shell app written in Rust. Its
//! screens are NSH components drawn with each platform's own views (UIKit
//! on iOS, Android views on Android); its state comes from the client core,
//! `orbit-mobile`, which alone speaks to the host. See `docs/MOBILE.md`.
//!
//! Until a computer is paired the app shows pairing. Then three tabs: the
//! Inbox (home: every request across threads, answered in place), Threads,
//! and Computers (the paired hosts). Threads open as pages on a native
//! navigation stack.

pub mod composer;
pub mod devices;
pub mod dictation;
pub mod files;
pub mod forge;
pub mod hosts;
pub mod inbox;
pub mod more;
pub mod pair;
pub mod preview;
pub mod request;
pub mod review;
pub mod store;
pub mod terminal;
pub mod thread;
pub mod threads;
pub mod ui;
pub mod lifecycle;
pub mod offline;
pub mod layout;
pub mod shortcuts;
pub mod look;

use nsh_base::{nav_page, nav_stack, theme};
use nsh_core::element::desktop::window as app_window;
use nsh_core::mobile::TabBarItem;
use nsh_core::prelude::*;
use orbit_mobile::{ConnectionPhase, parse_pair_link};

use crate::hosts::hosts_view;
use crate::inbox::inbox_view;
use crate::pair::pair_view;
use crate::store::{Route, Store, Tab};
use crate::thread::thread_view;
use crate::threads::threads_view;
use crate::ui::{caption, header, is_mobile, text_button};

/// The app's UI set (`nsh.json` `"rust"`).
#[native_module("orbit/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

const TABS: [Tab; 4] = [Tab::Inbox, Tab::Threads, Tab::Computers, Tab::More];

fn tab_title(tab: Tab) -> &'static str {
    match tab {
        Tab::Inbox => "Inbox",
        Tab::Threads => "Threads",
        Tab::Computers => "Computers",
        Tab::More => "More",
    }
}

/// The root: pairing until a host is paired, then the host's screens.
#[component]
pub fn App() -> impl IntoElement {
    crate::look::apply();
    // Dictation recognizes on the device, never on a speech server.
    orbit_mobile_voice::install();
    // Before anything else can panic: reports stay on the phone.
    orbit_mobile::install_crash_reporter(&crate::store::data_folder(), crate::lifecycle::app_facts());
    let store = Store::open();
    provide_context(store);
    listen_for_links(store);
    crate::lifecycle::follow(store);
    app_window().id("main").content(move || {
        let store = Store::get();
        view()
            .flex_1()
            .bg(move || theme().background)
            .text_color(move || theme().foreground)
            .child(
                when(move || store.fatal.with(Option::is_some), move || {
                    view().flex_1().p_safe_area().p_4().justify_center().child(caption(move || store.fatal.get().unwrap_or_default()))
                })
                .otherwise(move || {
                    view().flex_1().child(
                        when(move || store.hosts.with(Vec::is_empty), move || {
                            view()
                                .flex_1()
                                .p_safe_area()
                                .child(when(|| !is_mobile(), || header("Orbit", None)))
                                .child(pair_view(store.pair, |_| {}))
                        })
                        .otherwise(main_view),
                    )
                }),
            )
            .child(banner())
    })
}

/// Opens `orbit://pair` links (the camera app scanning the host's QR code,
/// or a link tapped elsewhere) into the pairing form, on the pairing page.
fn listen_for_links(store: Store) {
    spawn(async move {
        loop {
            let link = next_url_scheme_open().await;
            if parse_pair_link(link.clone()).is_some() {
                store.pair.fill_from_link(&link);
                if !store.hosts.with_untracked(Vec::is_empty) && !store.routes.with_untracked(|r| r.contains(&Route::Pair)) {
                    store.push(Route::Pair);
                }
            }
        }
    });
}

/// The tabs with pages pushed over them, and the tab bar.
fn main_view() -> impl IntoElement {
    let store = Store::get();
    crate::layout::follow(store);
    crate::shortcuts::bind(store);
    view()
        .flex_1()
        .child(
            nav_stack().flex_1().child(each(
                move || store.routes.get(),
                |route: &Route| format!("{route:?}"),
                move |route, index| {
                    let page = match route.get_untracked() {
                        Route::Home => home_page(),
                        Route::Thread(id) => thread_page(id),
                        Route::Pair => pair_page(),
                        Route::Settings(id) => settings_page(id),
                        Route::Review(id) => review_page(id),
                        Route::Terminals(id) => simple_page("Terminals", crate::terminal::terminals_view(id).into_element()),
                        Route::Terminal(term) => simple_page("Terminal", crate::terminal::terminal_view(term).into_element()),
                        Route::Workflows => simple_page("Workflows", crate::more::workflows_view().into_element()),
                        Route::Usage => simple_page("Usage", crate::more::usage_view().into_element()),
                        Route::PullRequests => simple_page("Pull requests", crate::forge::pull_requests_view().into_element()),
                        Route::PullRequest(project, number) => {
                            simple_page(format!("#{number}"), crate::forge::pull_request_view(project, number).into_element())
                        }
                        Route::PullRequestDiff(project, number) => {
                            simple_page(format!("#{number} changes"), crate::review::pr_diff_view(project, number).into_element())
                        }
                        Route::Issues => simple_page("Issues", crate::forge::issues_view().into_element()),
                        Route::Issue(project, tracker, key) => simple_page(key.clone(), crate::forge::issue_view(project, tracker, key).into_element()),
                        Route::Files(id, path) => {
                            let title = if path.is_empty() { "Files".to_owned() } else { path.clone() };
                            simple_page(title, crate::files::folder_view(id, path).into_element())
                        }
                        Route::File(id, path) => {
                            let title = path.rsplit('/').next().unwrap_or(&path).to_owned();
                            simple_page(title, crate::files::file_view(id, path).into_element())
                        }
                        Route::Outbox => simple_page("Waiting to send", crate::offline::outbox_view().into_element()),
                        Route::Diagnostics => simple_page("Diagnostics", crate::offline::diagnostics_view().into_element()),
                        Route::Devices => simple_page("Devices", crate::devices::devices_view().into_element()),
                        Route::Device(id, name) => simple_page(name, crate::devices::device_view(id).into_element()),
                        Route::Dictation => simple_page("Dictation", crate::dictation::settings_view().into_element()),
                        Route::Previews => simple_page("Preview", crate::preview::ports_view().into_element()),
                        Route::Preview(typed) => simple_page("Preview", crate::preview::page_view(typed).into_element()),
                    };
                    // The user went back natively: drop this page and those above.
                    page.on_dismiss(move || store.truncate(index.get_untracked()))
                },
            )),
        )
        .child(tab_bar())
        .child(crate::shortcuts::shortcuts_sheet())
}

fn back_header(title: impl IntoReactive<SharedString>) -> impl IntoElement {
    let store = Store::get();
    header(title, Some(Box::new(move || store.pop())))
}

fn home_page() -> NavPage {
    let store = Store::get();
    let title = move || tab_title(store.tab.get());
    nav_page()
        .title(move || SharedString::from(title()))
        .header(view().child(header(move || SharedString::from(title()), None)).child(connection_strip()))
        .child(
            view()
                .flex_1()
                .child(when(is_mobile, connection_strip))
                .child(crate::offline::outbox_strip())
                .child(dynamic(move || {
                    if store.layout.get().is_split() {
                        crate::layout::split_home(tab_content).into_element()
                    } else {
                        tab_content()
                    }
                })),
        )
}

/// The current tab's screen.
fn tab_content() -> AnyElement {
    let store = Store::get();
    match store.tab.get() {
        Tab::Inbox => inbox_view().into_element(),
        Tab::Threads => threads_view().into_element(),
        Tab::Computers => hosts_view().into_element(),
        Tab::More => crate::more::more_view().into_element(),
    }
}

fn thread_page(id: u64) -> NavPage {
    let store = Store::get();
    let title = move || {
        store.threads.with(|t| t.iter().find(|r| r.id == id).map(|r| r.title.clone())).unwrap_or_else(|| "Thread".to_owned())
    };
    nav_page()
        .title(move || SharedString::from(title()))
        .hides_bottom_bar_when_pushed(true)
        .header(back_header(move || SharedString::from(title())))
        .child(view().flex_1().child(thread_tools(id)).child(thread_view(id)).child(crate::composer::composer_bar(id)))
}

/// The thread's code surfaces, a tap away from its timeline.
fn thread_tools(id: u64) -> impl IntoElement {
    let store = Store::get();
    view()
        .flex_row()
        .flex_wrap()
        .gap_1()
        .px_2()
        .border_b_1()
        .border_color(move || theme().border)
        .child(text_button("Changes", move || store.push(Route::Review(id))))
        .child(text_button("Files", move || store.push(Route::Files(id, String::new()))))
        .child(text_button("Terminal", move || store.push(Route::Terminals(id))))
}

fn simple_page(title: impl Into<SharedString>, content: AnyElement) -> NavPage {
    let title: SharedString = title.into();
    nav_page().title(title.clone()).hides_bottom_bar_when_pushed(true).header(back_header(title)).child(content)
}

fn review_page(id: u64) -> NavPage {
    nav_page()
        .title("Changes")
        .hides_bottom_bar_when_pushed(true)
        .header(back_header("Changes"))
        .child(crate::review::review_view(id))
}

fn settings_page(id: u64) -> NavPage {
    nav_page()
        .title("Thread settings")
        .hides_bottom_bar_when_pushed(true)
        .header(back_header("Thread settings"))
        .child(crate::composer::settings_view(id))
}

fn pair_page() -> NavPage {
    let store = Store::get();
    nav_page()
        .title("Pair a computer")
        .hides_bottom_bar_when_pushed(true)
        .header(back_header("Pair a computer"))
        .child(pair_view(store.pair, move |_| store.pop()))
}

/// The connection's state under the title when it isn't connected, with
/// the fix.
fn connection_strip() -> impl IntoElement {
    let store = Store::get();
    when(move || store.connection.with(|c| c.phase != ConnectionPhase::Connected), move || {
        view()
            .px_4()
            .py_2()
            .gap(px(2.0))
            .bg(move || theme().muted)
            .child(
                text(move || {
                    let c = store.connection.get();
                    match c.phase {
                        ConnectionPhase::Connecting => "Connecting…".to_owned(),
                        ConnectionPhase::Disconnected => {
                            if c.reason.is_empty() { "Can’t reach the computer".to_owned() } else { c.reason }
                        }
                        _ => "Offline".to_owned(),
                    }
                })
                .test_id("connection")
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().foreground),
            )
            .child(when(move || store.connection.with(|c| !c.fix.is_empty()), move || caption(move || store.connection.get().fix)))
    })
}

/// The system tab bar on iOS and Android; a row of tabs elsewhere (the
/// desktops and headless tests, which have no system tab bar).
fn tab_bar() -> impl IntoElement {
    let store = Store::get();
    let items = move || {
        let waiting = store.inbox.with(Vec::len);
        TABS.iter()
            .map(|tab| {
                let item = TabBarItem::new(tab_title(*tab)).icon(match (os(), tab) {
                    (nsh_core::platform::Os::Ios, Tab::Inbox) => "tray",
                    (nsh_core::platform::Os::Ios, Tab::Threads) => "bubble.left.and.bubble.right",
                    (nsh_core::platform::Os::Ios, Tab::Computers) => "desktopcomputer",
                    (nsh_core::platform::Os::Ios, Tab::More) => "ellipsis.circle",
                    (_, Tab::Inbox) => "android:ic_menu_agenda",
                    (_, Tab::Threads) => "android:ic_menu_view",
                    (_, Tab::Computers) => "android:ic_menu_manage",
                    (_, Tab::More) => "android:ic_menu_more",
                });
                if *tab == Tab::Inbox && waiting > 0 { item.badge(waiting.to_string()) } else { item }
            })
            .collect::<Vec<_>>()
    };
    let hidden = move || store.routes.with(|r| r.len() > 1);
    if is_mobile() {
        nsh_core::mobile::tab_bar()
            .items(items)
            .selected_index(move || TABS.iter().position(|t| *t == store.tab.get()).unwrap_or(0) as u32)
            .hidden(hidden)
            .on_change(move |index: &u32| store.tab.set(TABS[(*index as usize).min(TABS.len() - 1)]))
            .into_element()
    } else {
        when(move || !hidden(), move || {
            view()
                .flex_row()
                .border_t_1()
                .border_color(move || theme().border)
                .p_safe_area()
                .child(TABS.map(|tab| {
                    view()
                        .flex_1()
                        .items_center()
                        .py_2()
                        .role(AccessibilityRole::Tab)
                        .label(tab_title(tab))
                        .on_press(move || store.tab.set(tab))
                        .child(
                            text(move || {
                                let waiting = store.inbox.with(Vec::len);
                                if tab == Tab::Inbox && waiting > 0 { format!("Inbox ({waiting})") } else { tab_title(tab).to_owned() }
                            })
                            .text_size(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || if store.tab.get() == tab { theme().primary } else { theme().muted_foreground }),
                        )
                }))
        })
        .into_element()
    }
}

/// The Undo offer after a thread action, and notices of failures.
fn banner() -> impl IntoElement {
    let store = Store::get();
    view()
        .absolute()
        .left(px(16.0))
        .right(px(16.0))
        .bottom(px(96.0))
        .gap_2()
        .pointer_events(PointerEvents::BoxNone)
        .child(when(move || store.notice.with(Option::is_some), move || {
            let notice = store.notice;
            set_timeout(std::time::Duration::from_secs(4), move || notice.set(None));
            snackbar(move || store.notice.get().unwrap_or_default(), None)
        }))
        .child(when(move || store.undo.with(Option::is_some), move || {
            snackbar(move || store.undo.get().map(|u| u.label).unwrap_or_default(), Some(Box::new(move || store.undo_last())))
        }))
}

fn snackbar(message: impl Fn() -> String + 'static, undo: Option<Box<dyn Fn()>>) -> impl IntoElement {
    // iOS: Liquid Glass over the content; elsewhere the inverse surface
    // Material's snackbar uses.
    let glass = crate::look::look_for(os()) == crate::look::Look::Hig;
    let bar = view().test_id("snackbar").accessibility_live_region(|| nsh_core::LiveRegion::Polite);
    let bar = if glass { crate::look::floating(bar) } else { bar.bg(move || theme().foreground) };
    bar.flex_row()
        .items_center()
        .gap_2()
        .px_4()
        .py_3()
        .rounded(move || theme().radius)
        .child(text(message).flex_1().text_size(px(14.0)).text_color(move || if glass { theme().foreground } else { theme().background }))
        .child(undo.map(|undo| text_button("Undo", undo)))
}
