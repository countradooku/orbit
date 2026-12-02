//! UI integration tests: a real `TerminalView` in a headless window, driven
//! through GPUI's key dispatch and text input.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::test::{TestEventExt, TestWindowExt};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Focusable as _, KeyBinding, Modifiers, MouseButton, Pixels,
    TestAppContext, WindowBounds, WindowOptions, point, px, size,
};
use orbit_terminal::{Paste, ScrollPageUp, ScrollToTop, SelectAll, TerminalEvent, TerminalView};

gpui_kit::actions!(test_app, [Stolen]);

type Events = Rc<RefCell<Vec<TerminalEvent>>>;

fn open(cx: &mut TestAppContext) -> (gpui_kit::AnyWindowHandle, Entity<TerminalView>, Events) {
    open_with(cx, |view| view)
}

fn open_with(
    cx: &mut TestAppContext,
    build: impl FnOnce(TerminalView) -> TerminalView + 'static,
) -> (gpui_kit::AnyWindowHandle, Entity<TerminalView>, Events) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        orbit_terminal::init(cx);
    });
    let events: Events = Rc::default();
    let (handle, view) = cx.update(|cx| {
        let events = events.clone();
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(Default::default(), size(px(800.), px(480.))))),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                let view = cx.new(|cx| build(TerminalView::new(window, cx)));
                cx.subscribe(&view, move |_, event: &TerminalEvent, _| events.borrow_mut().push(event.clone()))
                    .detach();
                view.focus_handle(cx).focus(window, cx);
                view
            },
        )
        .expect("open test window")
    });
    (handle, view, events)
}

fn inputs(events: &Events) -> Vec<Vec<u8>> {
    events
        .borrow_mut()
        .drain(..)
        .filter_map(|event| match event {
            TerminalEvent::Input(bytes) => Some(bytes),
            _ => None,
        })
        .collect()
}

#[gpui_kit::test]
fn lays_out_to_the_window_and_reports_its_size(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    let (cols, rows) = cx.update(|cx| view.read(cx).grid_size());
    assert!(cols > 40 && rows > 10, "{cols}x{rows}");
    assert!(events.borrow().contains(&TerminalEvent::Resize { cols, rows }));
}

#[gpui_kit::test]
fn keys_reach_the_shell_with_terminal_encodings(cx: &mut TestAppContext) {
    // Alt as Meta explicitly: macOS defaults to Option typing characters.
    let (handle, _view, events) = open_with(cx, |view| view.alt_is_meta(true));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("enter", cx);
        window.press("up", cx);
        window.press("ctrl-right", cx);
        // Root binds Tab (focus) and Ctrl+C (copy); in a terminal they are the shell's.
        window.press("tab", cx);
        window.press("ctrl-c", cx);
        window.press("escape", cx);
        window.press("f5", cx);
        window.press("alt-b", cx);
    })
    .unwrap();
    assert_eq!(
        inputs(&events),
        vec![
            b"\r".to_vec(),
            b"\x1b[A".to_vec(),
            b"\x1b[1;5C".to_vec(),
            b"\t".to_vec(),
            b"\x03".to_vec(),
            b"\x1b".to_vec(),
            b"\x1b[15~".to_vec(),
            b"\x1bb".to_vec(),
        ]
    );
}

#[gpui_kit::test]
fn alt_is_meta_by_default_except_on_macos(cx: &mut TestAppContext) {
    let (handle, _view, events) = open(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("alt-b", cx);
    })
    .unwrap();
    let meta = inputs(&events).contains(&b"\x1bb".to_vec());
    assert_eq!(meta, !cfg!(target_os = "macos"), "Option types characters on macOS; Alt is Meta elsewhere");
}

#[gpui_kit::test]
fn text_arrives_through_text_input(cx: &mut TestAppContext) {
    let (handle, _view, events) = open(cx);
    cx.update_window(handle, |_, window, cx| window.input("ls é中", cx)).unwrap();
    let typed: Vec<u8> = inputs(&events).concat();
    assert_eq!(String::from_utf8(typed).unwrap(), "ls é中");
}

#[gpui_kit::test]
fn application_cursor_mode_changes_arrow_keys(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    view.update(cx, |view, cx| view.feed(b"\x1b[?1h", cx));
    cx.update_window(handle, |_, window, cx| window.press("up", cx)).unwrap();
    assert_eq!(inputs(&events), vec![b"\x1bOA".to_vec()]);
}

#[gpui_kit::test]
fn answers_device_queries(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    inputs(&events);
    // Primary device attributes (fish waits for this) and a cursor position report.
    view.update(cx, |view, cx| view.feed(b"ab\x1b[c\x1b[6n", cx));
    assert_eq!(inputs(&events), vec![b"\x1b[?6c".to_vec(), b"\x1b[1;3R".to_vec()]);
}

#[gpui_kit::test]
fn scrollback_is_bounded(cx: &mut TestAppContext) {
    let (handle, view, _events) = open_with(cx, |view| view.scrollback(100));
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    let output: String = (0..1000).map(|i| format!("line {i}\r\n")).collect();
    view.update(cx, |view, cx| view.feed(output.as_bytes(), cx));
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(ScrollToTop), cx);
        window.render_frame(cx);
    })
    .unwrap();
    let (offset, text) = cx.update(|cx| (view.read(cx).display_offset(), view.read(cx).visible_text()));
    assert_eq!(offset, 100);
    let (_, rows) = cx.update(|cx| view.read(cx).grid_size());
    // 1000 lines and the empty line after them; the oldest ones are gone.
    let first = 1001 - rows as usize - 100;
    assert_eq!(text.lines().next(), Some(format!("line {first}").as_str()));
    // Typing returns to the live screen.
    cx.update_window(handle, |_, window, cx| window.input("x", cx)).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).display_offset()), 0);
}

#[gpui_kit::test]
fn ctrl_c_copies_a_selection_instead_of_interrupting(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    view.update(cx, |view, cx| view.feed(b"hello terminal", cx));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(SelectAll), cx);
    })
    .unwrap();
    // Dispatched actions run at the end of the update.
    assert!(cx.update(|cx| view.read(cx).has_selection()));
    cx.update_window(handle, |_, window, cx| window.press("ctrl-c", cx)).unwrap();
    let sent = inputs(&events);
    assert!(sent.is_empty(), "{sent:?}");
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert!(copied.starts_with("hello terminal"), "{copied:?}");
    // The selection is gone, so the next Ctrl+C interrupts.
    assert!(!cx.update(|cx| view.read(cx).has_selection()));
    cx.update_window(handle, |_, window, cx| window.press("ctrl-c", cx)).unwrap();
    assert_eq!(inputs(&events), vec![b"\x03".to_vec()]);
}

#[gpui_kit::test]
fn paste_is_bracketed_when_the_shell_asks(cx: &mut TestAppContext) {
    let (_handle, view, events) = open(cx);
    view.update(cx, |view, cx| {
        view.paste_text("a\nb", cx);
        view.feed(b"\x1b[?2004h", cx);
        view.paste_text("a\nb", cx);
    });
    assert_eq!(inputs(&events), vec![b"a\rb".to_vec(), b"\x1b[200~a\nb\x1b[201~".to_vec()]);
}

#[gpui_kit::test]
fn every_shell_key_reaches_the_shell_even_when_the_app_binds_it_everywhere(cx: &mut TestAppContext) {
    let (handle, _view, events) = open_with(cx, |view| view.alt_is_meta(true));
    // An app binds all of them without a context, after the terminal's own
    // bindings (as Orbit's `mod-n`, `mod-k`, `mod-b`… are off macOS), then
    // gives the terminal its keys back.
    let stolen = Rc::new(RefCell::new(Vec::<String>::new()));
    cx.update(|cx| {
        let keys = orbit_terminal::shell_keys();
        cx.bind_keys(keys.iter().map(|key| KeyBinding::new(key, Stolen, None)));
        orbit_terminal::bind_shell_keys(cx);
        let stolen = stolen.clone();
        cx.on_action(move |_: &Stolen, _| stolen.borrow_mut().push("stolen".into()));
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    inputs(&events);
    let mut silent = Vec::new();
    for key in orbit_terminal::shell_keys() {
        cx.update_window(handle, |_, window, cx| window.press(key, cx)).unwrap();
        let sent = inputs(&events);
        if sent.len() != 1 || sent[0].is_empty() {
            silent.push(format!("{key}: {sent:?}"));
        }
    }
    assert!(stolen.borrow().is_empty(), "an app binding took {} keys", stolen.borrow().len());
    assert!(silent.is_empty(), "keys that sent nothing (or more than one write): {silent:#?}");
}

/// Ctrl+click (Cmd+click on macOS) at a window-local position.
fn link_click(cx: &mut TestAppContext, handle: AnyWindowHandle, x: Pixels, y: Pixels) {
    let modifiers = if cfg!(target_os = "macos") {
        Modifiers { platform: true, ..Default::default() }
    } else {
        Modifiers { control: true, ..Default::default() }
    };
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.change_modifiers(modifiers, cx);
        window.pointer_move(point(x, y), None, cx);
        window.pointer_down(point(x, y), MouseButton::Left, cx);
        window.pointer_up(point(x, y), MouseButton::Left, cx);
        window.change_modifiers(Modifiers::default(), cx);
    })
    .unwrap();
}

fn opened(events: &Events) -> Vec<TerminalEvent> {
    events.borrow().iter().filter(|e| matches!(e, TerminalEvent::OpenPath { .. })).cloned().collect()
}

#[gpui_kit::test]
fn ctrl_click_on_a_path_asks_to_open_it_at_its_position(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    view.update(cx, |view, cx| view.feed(b"src/main.rs:12:5: error\r\n", cx));
    // A plain click selects; it opens nothing.
    cx.update_window(handle, |_, window, cx| {
        window.pointer_down(point(px(14.), px(10.)), MouseButton::Left, cx);
        window.pointer_up(point(px(14.), px(10.)), MouseButton::Left, cx);
    })
    .unwrap();
    assert!(opened(&events).is_empty());
    link_click(cx, handle, px(14.), px(10.));
    assert_eq!(
        opened(&events),
        vec![TerminalEvent::OpenPath { path: "src/main.rs".into(), line: Some(12), column: Some(5) }]
    );
}

#[gpui_kit::test]
fn a_path_wrapped_over_two_rows_is_one_link(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    let (cols, rows) = cx.update(|cx| view.read(cx).grid_size());
    // The path starts near the end of the first row and wraps onto the next.
    let lead = " ".repeat(cols as usize - 6);
    let line = format!("{lead}crates/orbit/src/lib.rs:7");
    view.update(cx, |view, cx| view.feed(line.as_bytes(), cx));
    // A click on the second row's part (the grid starts 4px in).
    let row = (px(480.) - px(8.)) / rows as f32;
    link_click(cx, handle, px(14.), px(4.) + row * 1.5);
    assert_eq!(
        opened(&events),
        vec![TerminalEvent::OpenPath { path: "crates/orbit/src/lib.rs".into(), line: Some(7), column: None }]
    );
}

#[gpui_kit::test]
fn finds_in_the_scrollback_and_steps_through_matches(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    let output: String = (0..300).map(|i| if i % 100 == 7 { format!("Needle {i}\r\n") } else { format!("line {i}\r\n") }).collect();
    view.update(cx, |view, cx| view.feed(output.as_bytes(), cx));
    // Smart case: lower case matches any case; the latest match is shown.
    view.update(cx, |view, cx| view.find("needle", cx));
    let status = cx.update(|cx| view.read(cx).find_status()).unwrap();
    assert_eq!((status.current, status.total), (Some(2), 3));
    // The first match is far up in the scrollback: stepping wraps to it and scrolls there.
    view.update(cx, |view, cx| view.find_step(true, cx));
    let (status, offset) = cx.update(|cx| (view.read(cx).find_status().unwrap(), view.read(cx).display_offset()));
    assert_eq!(status.current, Some(0));
    assert!(offset > 0, "the view scrolled back to the match");
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    assert!(cx.update(|cx| view.read(cx).visible_text().contains("Needle 7")));
    view.update(cx, |view, cx| view.find_step(false, cx));
    assert_eq!(cx.update(|cx| view.read(cx).find_status()).unwrap().current, Some(2));
    // A capital letter matches case exactly.
    view.update(cx, |view, cx| view.find("Line 1", cx));
    assert_eq!(cx.update(|cx| view.read(cx).find_status()).unwrap().total, 0);
    // New output is counted again.
    view.update(cx, |view, cx| {
        view.find("needle", cx);
        view.feed(b"one more needle\r\n", cx);
    });
    cx.executor().advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| view.read(cx).find_status()).unwrap().total, 4);
    view.update(cx, |view, cx| view.clear_find(cx));
    assert_eq!(cx.update(|cx| view.read(cx).find_status()), None);
    assert!(events.borrow().contains(&TerminalEvent::FindChanged));
}

#[gpui_kit::test]
fn past_the_match_limit_the_latest_matches_are_kept(cx: &mut TestAppContext) {
    let (handle, view, _events) = open(cx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    let max = orbit_terminal::MAX_FIND_MATCHES;
    let output: String = (0..max + 500).map(|i| format!("hit {i}\r\n")).collect();
    view.update(cx, |view, cx| view.feed(output.as_bytes(), cx));
    view.update(cx, |view, cx| view.find("hit", cx));
    let (status, offset) = cx.update(|cx| (view.read(cx).find_status().unwrap(), view.read(cx).display_offset()));
    assert_eq!((status.current, status.total), (Some(max - 1), max));
    // The current match is the latest output, already on screen.
    assert_eq!(offset, 0);
    // The next one wraps to the oldest kept: the 1000th from the end.
    view.update(cx, |view, cx| view.find_step(true, cx));
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).find_status()).unwrap().current, Some(0));
    let text = cx.update(|cx| view.read(cx).visible_text());
    assert!(text.contains("hit 500\n"), "{text}");
}

#[gpui_kit::test]
fn says_when_it_stops_and_starts_following_the_output(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    let output: String = (0..200).map(|i| format!("line {i}\r\n")).collect();
    view.update(cx, |view, cx| view.feed(output.as_bytes(), cx));
    let following = |events: &Events| -> Vec<bool> {
        events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                TerminalEvent::Following(f) => Some(*f),
                _ => None,
            })
            .collect()
    };
    assert!(following(&events).is_empty());
    cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(ScrollPageUp), cx)).unwrap();
    cx.run_until_parked();
    assert!(!cx.update(|cx| view.read(cx).is_following()));
    // More output keeps the view where the reader is.
    view.update(cx, |view, cx| view.feed(b"more\r\n", cx));
    assert!(!cx.update(|cx| view.read(cx).is_following()));
    // "Jump to latest".
    view.update(cx, |view, cx| view.scroll_to_bottom(cx));
    assert!(cx.update(|cx| view.read(cx).is_following()));
    assert_eq!(following(&events), vec![false, true]);
}

#[gpui_kit::test]
fn an_observer_sends_nothing_to_the_program(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    view.update(cx, |view, cx| view.set_read_only(true, cx));
    inputs(&events);
    // Keys, text, pastes (the action and the call), and replies to the
    // program's queries: the owner's view answers those.
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("make clean\n".into()));
    cx.update_window(handle, |_, window, cx| {
        window.press("enter", cx);
        window.press("ctrl-c", cx);
        window.input("ls", cx);
        window.dispatch_action(Box::new(Paste), cx);
    })
    .unwrap();
    view.update(cx, |view, cx| {
        view.paste_text("echo hi\n", cx);
        view.feed(b"ab\x1b[c\x1b[6n", cx);
    });
    let sent = inputs(&events);
    assert!(sent.is_empty(), "{sent:?}");
    assert!(cx.update(|cx| view.read(cx).is_read_only()));
}

#[gpui_kit::test]
fn an_observer_selects_where_the_program_wants_the_mouse(cx: &mut TestAppContext) {
    let (handle, view, events) = open(cx);
    view.update(cx, |view, cx| {
        view.set_read_only(true, cx);
        // The program asks for mouse reports (as vim or htop do).
        view.feed(b"hello observer\x1b[?1000h\x1b[?1006h", cx);
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.pointer_down(point(px(6.), px(6.)), MouseButton::Left, cx);
        window.pointer_move(point(px(80.), px(6.)), Some(MouseButton::Left), cx);
        window.pointer_up(point(px(80.), px(6.)), MouseButton::Left, cx);
    })
    .unwrap();
    assert!(inputs(&events).is_empty());
    assert!(cx.update(|cx| view.read(cx).has_selection()), "the pointer selects text instead");
    // Ctrl+C copies the selection, as it does for the owner.
    cx.update_window(handle, |_, window, cx| window.press("ctrl-c", cx)).unwrap();
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert!(copied.starts_with("hello"), "{copied:?}");
    // Back to read-write, input flows again.
    view.update(cx, |view, cx| view.set_read_only(false, cx));
    cx.update_window(handle, |_, window, cx| window.input("x", cx)).unwrap();
    assert_eq!(inputs(&events), vec![b"x".to_vec()]);
}
