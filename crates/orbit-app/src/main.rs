#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! Orbit: a native control surface for coding agents.
//!
//! Where the engine runs:
//!
//! * On the host the window showed last: another computer over SSH, a WSL
//!   distro or a direct `orbitd` (`docs/REMOTE.md`). `ORBIT_HOST` and
//!   `ORBIT_TOKEN` name a direct host for one run.
//! * On this computer, in the background host, `orbitd --local` next to
//!   this executable, which this app starts when it is not running and
//!   which outlives the window (`docs/HOST.md`).
//! * In this process when the host cannot start (a notice says why), or
//!   with `--in-process` / `ORBIT_IN_PROCESS=1`.
//!
//! `ORBIT_DATA` moves the data folder.

mod actions;
mod app_state;
mod assets;
mod automations;
mod badge;
mod bots;
mod composer;
mod copy_keys;
mod debug_input;
mod drag_out;
mod files;
#[cfg(debug_assertions)]
mod demo;
mod devices;
mod host_browser;
mod diagnostics;
mod display;
mod emoji;
mod fleet;
mod forge;
mod format;
mod home;
mod i18n;
mod host_themes;
mod host;
mod host_mark;
mod hosts;
mod inbox;
mod instance;
mod keymap;
mod notify;
mod onboarding;
mod palette;
mod plugins;
mod prefs;
mod project;
mod review;
mod settings;
mod shortcuts;
mod shell;
mod sidebar;
mod snapshot;
mod sounds;
mod teams;
mod terminal_shell;
mod theme;
mod thread;
mod thread_menu;
mod tiles;
mod undo;
mod nav_history;
mod search_files;
mod quit_key;
mod recovery;
mod regions;
mod row_layout;
mod ui;
mod usage;
mod cli_install;
mod update;
mod url_scheme;
mod video;
mod voice;
mod workflows;

use gpui_kit::component::TitleBar;
use gpui_kit::*;
use orbit_core::EngineOptions;
use orbit_net::Backend;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The host the window opens on, and the list it switches between.
///
/// `ORBIT_HOST` (and `ORBIT_TOKEN`) name a direct host for this run only;
/// otherwise the window opens on the host it showed last (`hosts.json`,
/// see `docs/REMOTE.md`), this computer by default. The single remote host
/// older versions kept in `<data>/connection` joins the list once.
fn startup() -> std::io::Result<(app_state::Connection, orbit_net::remote::HostsFile, settings::Startup)> {
    use orbit_net::remote::{HostEntry, HostsFile, Tools};
    let data_dir: std::path::PathBuf =
        std::env::var_os("ORBIT_DATA").map(Into::into).unwrap_or_else(EngineOptions::default_data_dir);
    let mut hosts = HostsFile::load(&data_dir);
    let legacy = settings::read_connection(&data_dir);
    if legacy.is_remote()
        && let Some(id) = hosts.adopt_connection(&legacy.host, &legacy.token)
    {
        hosts.active = id;
        if let Err(err) = hosts.save(&data_dir) {
            log::warn!("couldn’t save the hosts: {err}");
        }
    }
    let env_host = std::env::var("ORBIT_HOST").ok().filter(|h| !h.trim().is_empty());
    let entry = match &env_host {
        Some(url) => {
            let mut entry = HostEntry::url(url, &std::env::var("ORBIT_TOKEN").unwrap_or_default());
            entry.id = format!("env:{}", url.trim());
            entry
        }
        None => hosts.get(&hosts.active).cloned().unwrap_or_else(HostEntry::local),
    };
    let startup = settings::Startup { data_dir: data_dir.clone(), host_from_env: env_host.is_some() };
    let connection = app_state::connect(&entry, &data_dir, &Tools::default())?;
    Ok((connection, hosts, startup))
}

/// Serves the in-process engine to the `orbit` CLI on loopback.
fn control_endpoint(backend: &Backend, data_dir: &std::path::Path) -> Option<orbit_net::endpoint::LocalEndpoint> {
    let Backend::Local(engine) = backend else { return None };
    orbit_net::endpoint::start(engine.clone(), data_dir, "desktop")
        .inspect_err(|err| log::warn!("no local control endpoint: {err}"))
        .ok()
}

fn main() {
    let data_dir: std::path::PathBuf =
        std::env::var_os("ORBIT_DATA").map(Into::into).unwrap_or_else(EngineOptions::default_data_dir);
    // Owner-only before anything else writes there: it will hold every
    // conversation (the log file below would otherwise create it first,
    // with the umask's permissions).
    if let Err(err) = orbit_core::private_fs::create_dir_all(&data_dir) {
        eprintln!("couldn't create Orbit's data folder {}: {err}", data_dir.display());
    }
    // The login service's sign-in item (Windows): start the background host
    // detached and leave, with no window.
    if std::env::args().any(|a| a == orbit_net::service::START_HOST_FLAG) {
        match orbit_net::host::locate_binary() {
            Some(host) => {
                if let Err(err) = orbit_net::host::spawn_service(&host, &data_dir) {
                    eprintln!("couldn't start Orbit's background host: {err}");
                }
            }
            None => eprintln!("Orbit's background host ({}) isn't next to Orbit.", orbit_net::host::BINARY),
        }
        return;
    }
    // The log file and the crash reporter, before anything can fail.
    diagnostics::install(&data_dir);
    // The update installer runs as this program; a just-updated Orbit that
    // never got going is rolled back here.
    if update::handle_launch(&data_dir) {
        return;
    }
    // One Orbit per data folder: a second launch hands over and exits.
    let launch = instance::this_launch();
    // Restarted for an update: the previous window is still closing.
    host::wait_for_previous(&launch.args);
    let instance = match instance::claim(&data_dir, &launch) {
        Ok(instance::Claim::Primary(instance)) => instance,
        Ok(instance::Claim::Forwarded) => return,
        Err(err) => {
            eprintln!("Orbit is already running for {}, but did not answer: {err}", data_dir.display());
            std::process::exit(1);
        }
    };
    // Last run's crash report, if it left one (only the running Orbit looks).
    let crash = diagnostics::startup(&data_dir);
    // Reaching the engine (starting the background host and waiting for it)
    // overlaps with the interface's own setup; it is joined just before the
    // first view needs it.
    let starting = std::thread::Builder::new().name("orbit-start".into()).spawn(startup).expect("spawn the startup thread");
    let quit_data_dir = data_dir.clone();

    // Linux: natively on Wayland when the session has it, unless the user
    // chose X11 for the built-in preview (`display`).
    #[cfg(target_os = "linux")]
    let app = display::application(&data_dir);
    #[cfg(not(target_os = "linux"))]
    let app = gpui_kit::application();

    // macOS hands `orbit://` links to the running app rather than to a new
    // process: they join the launches handed over.
    app.on_open_urls(instance.url_opener());
    app.with_assets(assets::OrbitAssets).run(move |cx| {
        gpui_kit::init(cx);
        display::init(cx);
        orbit_browser::init(cx);
        // System notifications need an identity on Windows; harmless elsewhere.
        cx.set_app_identity("dev.orbit.Orbit", "Orbit");
        orbit_terminal::init(cx);
        theme::install(cx);
        prefs::init(&data_dir, cx);
        // The interface language, before anything is drawn.
        i18n::apply(&prefs::get(cx).language.clone());
        emoji::init();
        // Viewed marks of pull request files, this computer's (Code tab).
        forge::viewed::init(&data_dir, cx);
        forge::drafts::init(&data_dir, cx);
        // The preview's engine is this computer's choice (Settings › General › Preview).
        thread::browser::configure_engine(&data_dir, cx);
        // SnapShot's global shortcut and captures a crash left waiting.
        snapshot::init(&data_dir, cx);
        // `orbit browser …` (agents' MCP tools) drive threads' previews here.
        thread::automation::start(&data_dir, cx);
        // This computer's own themes (Settings › Appearance › Theme).
        theme::load_custom(&data_dir, cx);
        // Themes the shown host publishes, cached here.
        host_themes::init(&data_dir, cx);
        host::init(&data_dir, cx);
        keymap::install(&data_dir, cx);
        thread::init(cx);
        files::init(cx);
        project::init(cx);
        // The user's bindings go last so they win over every default.
        keymap::reload(cx);
        // Quit asks first while agents would stop (`shell::quit`).
        cx.on_action(|_: &actions::Quit, cx| match cx.active_window().or_else(|| cx.windows().first().copied()) {
            Some(window) => {
                let _ = window.update(cx, |_, window, cx| shell::quit(window, cx));
            }
            None => cx.quit(),
        });
        // The shortcut first goes through its gesture (`quit_key`).
        cx.on_action(|_: &actions::QuitShortcut, cx| match cx.active_window().or_else(|| cx.windows().first().copied()) {
            Some(window) => {
                let _ = window.update(cx, |_, window, cx| quit_key::pressed(window, cx));
            }
            None => cx.quit(),
        });
        cx.on_action(|_: &actions::HideApp, cx| cx.hide());
        cx.on_action(|_: &actions::HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &actions::ShowAll, cx| cx.unhide_other_apps());
        cx.on_action(|_: &actions::BringAllToFront, cx| cx.activate(true));
        // Orbit is one window. Windows quits when its last window closes;
        // macOS and Linux keep the process alive with nothing to show, so
        // quit there too (and shut the engine down via `on_app_quit`).
        #[cfg(not(windows))]
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        // The window commands the Window menu and the palette run.
        cx.on_action(|_: &actions::MinimizeWindow, cx| on_active_window(cx, |window| window.minimize_window()));
        cx.on_action(|_: &actions::ZoomWindow, cx| on_active_window(cx, |window| window.zoom_window()));
        cx.on_action(|_: &actions::ToggleFullScreen, cx| on_active_window(cx, |window| window.toggle_fullscreen()));
        cx.on_action(|_: &actions::InstallCli, cx| {
            let result = cli_install::install();
            notify_active_window(cx, match result {
                Ok(text) => gpui_kit::component::notification::Notification::success(text).title("Command line tool installed"),
                Err(message) => notify::error(message).title("Couldn’t install the command line tool"),
            });
        });
        cx.on_action(|_: &actions::UninstallCli, cx| {
            let note = match cli_install::uninstall() {
                Ok(()) => gpui_kit::component::notification::Notification::info("The orbit command is no longer on PATH."),
                Err(message) => notify::error(message).title("Couldn’t remove the command line tool"),
            };
            notify_active_window(cx, note);
        });
        // macOS has a menu bar: Orbit (About, Settings, updates, the command
        // line tool, Services, Hide, Quit), File (new threads, projects, the
        // editor), Edit (with Paste as Text), View (zoom, sidebar, full
        // screen), Go (back, forward, the app's pages), Window and Help. Windows and Linux
        // draw their own title bar with no menu bar (see docs/DESIGN.md);
        // every one of these commands is in the palette and has a key.
        #[cfg(target_os = "macos")]
        cx.set_menus([
            Menu::new("Orbit").items([
                MenuItem::action("About Orbit", diagnostics::ShowAbout),
                MenuItem::action("Check for Updates…", update::CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Settings…", actions::OpenSettings),
                MenuItem::action("Install Command Line Tool", actions::InstallCli),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", gpui_kit::SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide Orbit", actions::HideApp),
                MenuItem::action("Hide Others", actions::HideOthers),
                MenuItem::action("Show All", actions::ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Orbit", actions::Quit),
            ]),
            Menu::new("File").items([
                MenuItem::action("New Thread", actions::NewThread),
                MenuItem::action("New Thread in This Project", actions::NewThreadHere),
                MenuItem::action("New Thread Without a Project", actions::NewThreadWithoutProject),
                MenuItem::separator(),
                MenuItem::action("Add Project…", actions::AddProject),
                MenuItem::action("Open in Editor", actions::OpenInEditor),
                MenuItem::separator(),
                MenuItem::action("Reopen Closed Tile", actions::ReopenClosedView),
            ]),
            Menu::new("Edit").items([
                MenuItem::os_action("Undo", gpui_kit::component::input::Undo, gpui_kit::OsAction::Undo),
                MenuItem::os_action("Redo", gpui_kit::component::input::Redo, gpui_kit::OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", gpui_kit::component::input::Cut, gpui_kit::OsAction::Cut),
                MenuItem::os_action("Copy", gpui_kit::component::input::Copy, gpui_kit::OsAction::Copy),
                MenuItem::os_action("Paste", gpui_kit::component::input::Paste, gpui_kit::OsAction::Paste),
                MenuItem::action("Paste as Text", composer::PasteAsText),
                MenuItem::os_action("Select All", gpui_kit::component::input::SelectAll, gpui_kit::OsAction::SelectAll),
            ]),
            Menu::new("View").items([
                MenuItem::action("Zoom In", actions::ZoomIn),
                MenuItem::action("Zoom Out", actions::ZoomOut),
                MenuItem::action("Actual Size", actions::ResetZoom),
                MenuItem::separator(),
                MenuItem::action("Toggle Sidebar", actions::ToggleSidebar),
                MenuItem::action("Command Palette", actions::OpenPalette),
                // No full screen item: macOS adds one to a View menu itself,
                // reading Enter or Exit as the window is.
            ]),
            Menu::new("Go").items([
                MenuItem::action("Back", actions::GoBack),
                MenuItem::action("Forward", actions::GoForward),
                MenuItem::separator(),
                MenuItem::action("Inbox", actions::GoInbox),
                MenuItem::action("Fleet", actions::GoFleet),
                MenuItem::action("Pull Requests", forge::GoPullRequests),
                MenuItem::action("Automations", actions::GoAutomations),
                MenuItem::action("Workflows", workflows::GoWorkflows),
                MenuItem::separator(),
                MenuItem::action("Next Thread That Needs You", actions::NextAttention),
            ]),
            Menu::new("Window").items([
                MenuItem::action("Minimize", actions::MinimizeWindow),
                MenuItem::action("Zoom", actions::ZoomWindow),
                MenuItem::separator(),
                MenuItem::action("Bring All to Front", actions::BringAllToFront),
            ]),
            Menu::new("Help").items([
                MenuItem::action("Keyboard Shortcuts", actions::ShowShortcuts),
                MenuItem::action("What’s New", update::ShowWhatsNew),
                MenuItem::action("Run Setup Again…", onboarding::RunSetup),
                MenuItem::separator(),
                MenuItem::action("Collect Diagnostics…", diagnostics::CollectDiagnostics),
                MenuItem::action("Triage a Problem…", forge::triage::TriageProblem),
            ]),
        ]);
        // An engine that can't start opens the recovery window instead
        // (`recovery`): why, and the ways out.
        let (connection, hosts, startup) = match starting.join() {
            Ok(Ok(started)) => started,
            Ok(Err(err)) => {
                eprintln!("Orbit couldn’t start its engine: {err}");
                recovery::open(err.to_string(), quit_data_dir.clone(), cx);
                return;
            }
            Err(_) => {
                recovery::open("The startup thread stopped unexpectedly.".to_owned(), quit_data_dir.clone(), cx);
                return;
            }
        };
        let fallback = connection.fallback.clone();
        let endpoint = control_endpoint(&connection.backend, &startup.data_dir);
        // Chat bots run beside the engine they drive: only with an
        // in-process one (the background host runs its own).
        let chat_bots = match &connection.backend {
            Backend::Local(engine) => orbit_bots::Bots::start(engine.clone(), &startup.data_dir)
                .inspect_err(|err| log::warn!("no chat bots: {err}"))
                .ok(),
            Backend::Remote(_) => None,
        };
        let chat_bots = std::sync::Mutex::new(chat_bots);
        let quit_data_dir = quit_data_dir.clone();
        let app_data_dir = startup.data_dir.clone();
        let app = cx.new(|cx| app_state::AppState::new(connection, hosts, app_data_dir, cx));
        let quitting = app.downgrade();
        cx.on_app_quit(move |cx| {
            // Terminals stay in the background host; start no host again.
            let backends = quitting.update(cx, |app, _| {
                app.detach();
                app.backends()
            });
            diagnostics::note_clean_exit(&quit_data_dir);
            endpoint.iter().for_each(orbit_net::endpoint::LocalEndpoint::close);
            if let Some(bots) = chat_bots.lock().ok().and_then(|mut b| b.take()) {
                bots.stop();
            }
            instance::remove_endpoint_file(&quit_data_dir);
            settings::flush(cx);
            // The window's place and a display server just chosen, which a
            // restart reads at once.
            display::flush(cx);
            async move {
                for backend in backends.into_iter().flatten() {
                    backend.shutdown();
                }
            }
        })
        .detach();

        diagnostics::init(crash, cx);
        update::init(&startup.data_dir, app.clone(), cx);
        // With the background host, an update restarts the window only.
        host::install_restart(&app, cx);
        onboarding::init(&startup.data_dir, app.clone(), cx);
        voice::init(&startup.data_dir, app.clone(), cx);
        settings::init(app.clone(), startup, cx);
        forge::init(app.clone(), cx);
        terminal_shell::init(app.clone(), cx);
        bots::init(app.clone(), cx);
        usage::init(app.clone(), cx);
        // Last of the defaults: a focused terminal gets its keys back from
        // every context-free binding above; the user's file still wins.
        thread::terminal::bind_keys(cx);
        keymap::reload(cx);
        let options = WindowOptions {
            // Where it was last time (the position only where the platform
            // lets an app place its windows).
            window_bounds: Some(display::initial_bounds(cx)),
            window_min_size: Some(size(px(display::MIN_SIZE.0), px(display::MIN_SIZE.1))),
            // Wayland: Orbit's own title bar draws the window controls, so the
            // compositor doesn't stack its title bar above it.
            window_decorations: display::on_wayland().then_some(WindowDecorations::Client),
            app_id: Some("dev.orbit.Orbit".into()),
            ..TitleBar::window_options()
        };
        let host_app = app.clone();
        let opened = gpui_kit::open_window(options, cx, |window, cx| {
            settings::reapply_appearance(window, cx);
            window.set_window_title("Orbit");
            // Closing the window leaves its terminals running in the host
            // (on Windows the window closes before the app quits).
            let closing = app.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                // Closing the window quits: ask first while agents would stop.
                if shell::quit_needs_asking(cx) {
                    shell::quit(window, cx);
                    return false;
                }
                let _ = closing.update(cx, |app, _| app.detach());
                true
            });
            cx.new(|cx| hosts::HostFrame::new(app, window, cx))
        });
        match opened {
            Ok((window, frame)) => {
                // What the window should know about the background host.
                if let Some(reason) = fallback {
                    let _ = window.update(cx, |_, window, cx| host::show_fallback(&reason, window, cx));
                }
                cx.subscribe(&host_app, move |app, event: &app_state::AppEvent, cx| match event {
                    app_state::AppEvent::Host(notice) => {
                        let _ = window.update(cx, |_, window, cx| host::show(notice, &app, window, cx));
                    }
                    app_state::AppEvent::PluginNotice { title, body } => {
                        let _ = window.update(cx, |_, window, cx| {
                            use gpui_kit::component::WindowExt as _;
                            let note = gpui_kit::component::notification::Notification::info(body.clone()).title(title.clone());
                            window.push_notification(note, cx);
                        });
                    }
                    _ => {}
                })
                .detach();
                // This launch's own arguments, then later launches' as they come.
                let mut instance = instance;
                let _ = window.update(cx, |_, window, cx| {
                    frame.update(cx, |frame, cx| frame.handle_launch(launch, window, cx));
                    if let Some(workspace) = frame.read(cx).workspace() {
                        onboarding::on_window_open(window, workspace.downgrade(), cx);
                    }
                    diagnostics::on_window_open(window, cx);
                    update::on_window_open(window, cx);
                    url_scheme::on_start(cx);
                    voice::on_window_open(window, cx);
                });
                cx.spawn(async move |cx| {
                    use futures::StreamExt as _;
                    while let Some(launch) = instance.launches.next().await {
                        let frame = frame.clone();
                        let _ = window.update(cx, |_, window, cx| {
                            frame.update(cx, |frame, cx| frame.handle_launch(launch, window, cx))
                        });
                    }
                })
                .detach();
            }
            Err(err) => {
                eprintln!("Orbit couldn’t open its window: {err}");
                cx.quit();
            }
        }
    });
}

/// Runs `f` on the window in front (or the first one).
fn on_active_window(cx: &mut App, f: impl FnOnce(&mut Window)) {
    if let Some(handle) = cx.active_window().or_else(|| cx.windows().first().copied()) {
        let _ = handle.update(cx, |_, window, _| f(window));
    }
}

/// Shows a notification in the window in front.
fn notify_active_window(cx: &mut App, note: gpui_kit::component::notification::Notification) {
    if let Some(handle) = cx.active_window().or_else(|| cx.windows().first().copied()) {
        let _ = handle.update(cx, |_, window, cx| {
            use gpui_kit::component::WindowExt as _;
            window.push_notification(note, cx);
        });
    }
}
