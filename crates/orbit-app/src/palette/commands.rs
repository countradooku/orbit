//! What the palette can do: Orbit's commands, the ones that only make sense
//! for the open thread, the submenus and the search modes, and the rows of
//! each submenu.

use std::rc::Rc;

use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use super::rank::{self, Match};
use super::rows::{self, Text};
use super::{Ctx, Page, Row, Target};
use crate::actions::*;
use crate::app_state::AppState;
use crate::assets::Lucide;
use crate::project::prompt_link::LinkScope;
use crate::shell::{Route, Workspace};
use crate::ui;

/// How a query found a command: the match, and the keyword that did when
/// the label did not.
pub type Found = (Match, Option<&'static str>);

/// One command: its label, icon, the words that find it, what it does and
/// the action whose keys it shows.
pub struct Def {
    pub label: SharedString,
    pub icon: Icon,
    pub keywords: &'static str,
    pub target: Target,
    /// Shows this action's live key binding.
    keys: Option<Box<dyn Action>>,
    /// Or a literal key (a mode's prefix).
    hint: Option<&'static str>,
}

impl Def {
    /// The key the palette remembers picks of this command by.
    pub fn key(&self) -> String {
        format!("c:{}", self.label)
    }

    /// How well `query` finds it, and the keyword that did when the label
    /// did not.
    pub fn find(&self, query: &str) -> Option<Found> {
        let by_label = rank::find(query, &self.label);
        let by_word = rank::find_word(query, self.keywords).map(|(m, word)| (Match { score: m.score - 20, ranges: m.ranges }, word));
        match (by_label, by_word) {
            (Some(label), Some((word, _))) if label.score >= word.score => Some((label, None)),
            (Some(label), None) => Some((label, None)),
            (_, Some((word, reason))) => Some((word, Some(reason))),
            (None, None) => None,
        }
    }

    /// Its row, with what `query` matched.
    pub fn row(&self, found: Option<&Found>) -> Row {
        let label = match found {
            Some((m, None)) => Text::matched(self.label.clone(), Some(m)),
            _ => Text::plain(self.label.clone()),
        };
        // Found by a keyword: that word, highlighted, says why.
        let reason = match found {
            Some((m, Some(word))) => Some(Text::matched(*word, Some(m))),
            _ => None,
        };
        let icon = self.icon.clone();
        let keys = self.keys.as_ref().map(|a| a.boxed_clone());
        let hint = self.hint;
        let submenu = matches!(self.target, Target::Page(_));
        let item = gpui_kit::component::command::CommandItem::new().label(self.label.clone()).child(move |_, cx| {
            let chevron = || Icon::new(IconName::ChevronRight).size_4().text_color(cx.theme().muted_foreground).into_any_element();
            let trail = keys
                .as_ref()
                .and_then(|a| ui::keycaps(a.as_ref(), cx))
                .or_else(|| hint.map(ui::keycap))
                .or_else(|| submenu.then(chevron));
            rows::row(icon.clone().size_4().into_any_element(), &label, reason.as_ref(), trail, cx)
        });
        Row { item, target: self.target.clone(), key: Some(self.key()) }
    }
}

fn def(label: impl Into<SharedString>, icon: impl Into<Icon>, keywords: &'static str, target: Target) -> Def {
    Def { label: label.into(), icon: icon.into(), keywords, target, keys: None, hint: None }
}

/// A command that dispatches `action`, showing its keys.
fn action(label: &'static str, icon: impl Into<Icon>, keywords: &'static str, action: impl Action + Clone) -> Def {
    let keys = Some(action.boxed_clone());
    let build: Rc<dyn Fn() -> Box<dyn Action>> = Rc::new(move || action.boxed_clone());
    Def { keys, ..def(label, icon, keywords, Target::Action(build)) }
}

/// A command that runs on the workspace.
fn run(
    label: impl Into<SharedString>,
    icon: impl Into<Icon>,
    keywords: &'static str,
    f: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Def {
    def(label, icon, keywords, Target::Run(Rc::new(f)))
}

/// A command that opens a submenu.
fn submenu(label: &'static str, icon: impl Into<Icon>, keywords: &'static str, page: Page) -> Def {
    def(label, icon, keywords, Target::Page(page))
}

/// A command that switches the palette's mode.
fn mode(label: &'static str, icon: impl Into<Icon>, keywords: &'static str, prefix: &'static str, keys: Option<Box<dyn Action>>) -> Def {
    // Its own keys when it has a binding, else the prefix.
    Def { keys, hint: Some(prefix), ..def(label, icon, keywords, Target::Mode(prefix.to_owned())) }
}

/// Every command, the open thread's first.
pub fn all(ctx: &Ctx) -> Vec<Def> {
    let mut out = thread_commands(ctx);
    out.extend([
        action("New thread", Lucide::SquarePen, "start create", NewThread),
        submenu("New thread in…", Lucide::MessageSquarePlus, "start create project", Page::NewThreadIn),
        action("New thread in this project", Lucide::SquarePen, "start create here same project", NewThreadHere),
        action("New thread without a project", Lucide::SquarePen, "start create scratch folder", NewThreadWithoutProject),
        run("Copy prompt link", Lucide::Link, "share draft composer url orbit://new", |ws, window, cx| {
            crate::project::prompt_link::copy_from_draft(ws, LinkScope::Prompt, window, cx)
        }),
        run("Copy prompt link with project and model", Lucide::Link, "share draft composer url orbit://new agent", |ws, window, cx| {
            crate::project::prompt_link::copy_from_draft(ws, LinkScope::WithContext, window, cx)
        }),
        action("Inbox", IconName::Inbox, "needs you deck approvals questions", GoInbox),
        action("Next thread that needs you", Lucide::BellRing, "attention waiting", NextAttention),
        action("Fleet", IconName::LayoutDashboard, "status board all threads", GoFleet),
        action("Pull requests", Lucide::GitPullRequest, "forge github pr review", crate::forge::GoPullRequests),
        run("Issues", Lucide::CircleDot, "forge github gitlab linear jira tracker bugs triage", |ws, window, cx| {
            ws.navigate(Route::Forge, window, cx);
            ws.forge().update(cx, |forge, cx| forge.set_page(crate::forge::Page::Issues, cx));
        }),
        action("Automations", Lucide::CalendarClock, "schedule cron recurring triggers recipes", GoAutomations),
        action("New automation…", Lucide::CalendarClock, "schedule cron create recipe", crate::automations::NewAutomation),
        action("Workflows", Lucide::ListChecks, "workflow pipeline steps runs questions durable", crate::workflows::GoWorkflows),
        action("Usage", Lucide::ChartColumn, "limits quota rate tokens cost accounts export csv", crate::usage::GoUsage),
        action("Refresh usage limits", Lucide::Gauge, "quota rate limits accounts", crate::usage::RefreshUsage),
        submenu("Projects…", IconName::Folder, "project folder repository", Page::Projects),
        action("Add project…", Lucide::FolderPlus, "folder open repository import", AddProject),
        run("New project…", Lucide::FolderGit2, "create folder git init repository scratch empty", |ws, window, cx| {
            crate::project::new_project::open(ws.app().clone(), window, cx)
        }),
        run("Clone repository…", Lucide::GitFork, "clone git url github gitlab owner name repository ghq add project download", |ws, window, cx| {
            crate::project::clone::open(ws.app().clone(), crate::project::clone::Mode::Clone, window, cx)
        }),
        mode("Add project by path…", Lucide::FolderInput, "type folder path browse add project open", "~/", None),
        run("Create & clone a repository…", Lucide::FolderGit2, "create private repository github gitlab gh glab clone", |ws, window, cx| {
            crate::project::clone::open(ws.app().clone(), crate::project::clone::Mode::Create, window, cx)
        }),
        run("Import conversations…", Lucide::Import, "import claude codex pi t3 code sessions threads history migrate", |ws, window, cx| {
            crate::onboarding::conversations::open(ws.app().clone(), window, cx)
        }),
        action("Open in editor", IconName::ExternalLink, "editor vscode zed cursor folder open", OpenInEditor),
        action("Add host…", Lucide::Server, "remote ssh wsl computer machine server connect pair environment", crate::hosts::AddHost),
        action("Hosts", Lucide::Server, "remote ssh wsl switch share computer machines environments", crate::hosts::ManageHosts),
        mode("Go to file", Lucide::FileSearch, "open file find quick", "@", None),
        mode("Search project contents", Lucide::SearchCode, "find in files grep text", "%", Some(Box::new(SearchContents))),
        mode("Search messages", Lucide::ScanSearch, "find text history", "#", Some(Box::new(SearchMessages))),
        action("Open beside", Lucide::Columns2, "tile split side by side", OpenBeside),
        action("Maximize or restore the tile", Lucide::Maximize2, "tile zoom", MaximizeTile),
        action("Close the tile", Lucide::SquareX, "tile", CloseTile),
        action("Close the other tiles", Lucide::SquareX, "tile single", CloseOtherTiles),
        action("Focus the composer", Lucide::SquarePen, "type message input", FocusComposer),
        run("Focus the sidebar", IconName::PanelLeft, "threads list navigate", |ws, window, cx| {
            ws.focus_region(crate::regions::Region::Sidebar, window, cx)
        }),
        action("Show or hide files", Lucide::FolderTree, "explorer tree worktree memory", crate::files::ToggleFiles),
        action("Run or stop the first target", IconName::Play, "dev server test lint script", crate::project::runs::RunDefaultTarget),
        action("Project settings…", IconName::Settings2, "scripts targets worktree env ports orbit.toml", crate::thread::panels::ProjectSettings),
        action("Next thread", IconName::ArrowDown, "", NextThread),
        action("Previous thread", IconName::ArrowUp, "", PreviousThread),
        action("Show or hide the sidebar", IconName::PanelLeft, "toggle", ToggleSidebar),
        action("Reset sidebar width", IconName::PanelLeft, "sidebar size default narrow wide", ResetSidebarWidth),
        Def { keys: Some(Box::new(ChangeTheme)), ..submenu("Change theme…", IconName::Palette, "appearance dark light mode color colour", Page::Themes) },
        action("Cycle appearance", Lucide::Monitor, "color scheme dark light system mode toggle", CycleAppearance),
        action("Theme editor…", Lucide::Paintbrush, "custom theme colors create edit import vs code", ToggleThemeEditor),
        action("Keyboard shortcuts", Lucide::Keyboard, "keys cheat sheet help", ShowShortcuts),
        action("Edit keybindings…", Lucide::Keyboard, "keymap shortcuts json", OpenKeybindings),
        action("Reload keybindings", IconName::RefreshCw, "keymap", ReloadKeybindings),
        action("Settings…", IconName::Settings, "preferences", OpenSettings),
        action("Voice settings…", IconName::Mic, "dictation speech microphone whisper model", crate::voice::OpenVoiceSettings),
        action("Plugins", Lucide::Puzzle, "extensions add-ons themes agents install catalog", crate::plugins::ManagePlugins),
        action("Zoom in", IconName::Plus, "bigger", ZoomIn),
        action("Zoom out", IconName::Minus, "smaller", ZoomOut),
        action("Install the orbit command", Lucide::SquareTerminal, "cli command line tool path shell terminal", InstallCli),
        action("Remove the orbit command", Lucide::SquareTerminal, "cli command line tool path uninstall", UninstallCli),
        action("Minimize window", IconName::Minus, "hide dock", MinimizeWindow),
        action("Zoom window", IconName::Maximize, "fill screen size", ZoomWindow),
        action("Full screen", IconName::Maximize, "enter exit fullscreen", ToggleFullScreen),
        action("Actual size", IconName::Frame, "zoom reset", ResetZoom),
        action("Check for updates", Lucide::CircleArrowUp, "upgrade version release", crate::update::CheckForUpdates),
        action("What’s new", IconName::Info, "release notes changelog", crate::update::ShowWhatsNew),
        action("About Orbit", IconName::Info, "version build commit help", crate::diagnostics::ShowAbout),
        action("Collect diagnostics…", Lucide::LifeBuoy, "logs crash report support bug help", crate::diagnostics::CollectDiagnostics),
        action("Triage a problem with Orbit…", Lucide::Bug, "bug report triage problem logs source help", crate::forge::triage::TriageProblem),
        action("Run setup again…", Lucide::ListChecks, "onboarding welcome first run guide", crate::onboarding::RunSetup),
        action("Quit Orbit", IconName::WindowClose, "exit", Quit),
    ]);
    out.extend(unarchive_commands(ctx));
    out
}

/// Commands for the open thread.
fn thread_commands(ctx: &Ctx) -> Vec<Def> {
    let Some(thread) = ctx.thread else { return Vec::new() };
    let id = thread.id;
    let mut out = vec![
        action("Find in thread", Lucide::FileSearch, "search text messages", crate::thread::FindInThread),
        action("Rename thread…", Lucide::Pencil, "title", RenameThread),
        action("Settle thread", Lucide::ListChecks, "done", SettleThread),
        action(if thread.pinned { "Unpin thread" } else { "Pin thread" }, Lucide::Pin, "", PinThread),
        action(if thread.archived { "Unarchive thread" } else { "Archive thread" }, Lucide::Archive, "restore", ArchiveThread),
        action("Review changes", Lucide::FileDiff, "diff", ToggleReview),
        action("Terminal", Lucide::Terminal, "shell console", ToggleTerminal),
        run("Focus the terminal", Lucide::Terminal, "shell console", |ws, window, cx| {
            if let Some(view) = ws.current_thread_view().cloned() {
                view.update(cx, |view, cx| view.focus_terminal(window, cx));
            }
        }),
        action("Open file…", Lucide::FileSearch, "quick open find file go to", crate::files::QuickOpen),
        action("Stop the running turn", Lucide::CircleStop, "interrupt cancel", StopTurn),
    ];
    if !thread.archived {
        let app = ctx.app.clone();
        let running = thread.status == ThreadStatus::Running;
        out.push(run("Restart agent session…", Lucide::RotateCcw, "reload reset agent process skills plugins mcp", move |_, window, cx| {
            confirm_restart(app.clone(), id, running, window, cx)
        }));
    }
    // A pull request the thread is linked to is the reference to share;
    // otherwise the thread's own link.
    let pr = thread.links.iter().find(|l| l.kind == LinkKind::PullRequest).map(|l| (l.url.clone(), l.key.clone()));
    if pr.is_some() {
        out.push(action("Copy pull request number", Lucide::Hash, "copy pr number #", CopyPullRequestNumber));
    }
    out.push(match pr {
        Some((url, key)) => run(format!("Copy pull request link ({key})"), Lucide::Link, "copy reference url share pr", move |_, window, cx| {
            copy(url.clone(), "Copied the pull request’s link.", window, cx)
        }),
        None => run("Copy thread link", Lucide::Link, "copy reference url share orbit://", move |_, window, cx| {
            copy(format!("orbit://thread/{id}"), "Copied the thread’s link. Opening it shows this thread in Orbit.", window, cx)
        }),
    });
    if thread.project.is_some() || !thread.links.is_empty() {
        let app = ctx.app.clone();
        out.push(run("Link a pull request…", Lucide::Link, "attach stack pr issue", move |_, window, cx| {
            crate::forge::links::open(&app, id, window, cx)
        }));
    }
    if !thread.links.is_empty() {
        let app = ctx.app.clone();
        out.push(run("Show linked pull requests and issues", Lucide::GitPullRequest, "links linked items", move |_, window, cx| {
            crate::forge::links::open(&app, id, window, cx)
        }));
    }
    out.extend(target_commands(ctx, id));
    out
}

/// The thread's run targets (`Run Dev`, `Stop Dev`), its project's quick
/// actions and what plugins add.
fn target_commands(ctx: &Ctx, thread: ThreadId) -> Vec<Def> {
    crate::project::runs::palette_commands(ctx.state, thread)
        .into_iter()
        .chain(crate::project::picker::palette_commands(ctx.state, thread))
        .map(|(label, icon, action)| {
            let build: Rc<dyn Fn() -> Box<dyn Action>> = Rc::new(move || action.boxed_clone());
            def(label, icon, "", Target::Action(build))
        })
        .collect()
}

/// "Open in Cursor", "Open in Zed"…: the installed editors other than the
/// one in use (that one is Open in editor), for the open thread's folder.
/// Picking one keeps it for next time.
pub fn editor_commands(ctx: &Ctx, cx: &App) -> Vec<Def> {
    let Some(folder) = ctx.thread.and_then(|t| crate::files::editor::thread_folder(t, &ctx.state.projects)) else { return Vec::new() };
    editor_defs(&folder, cx)
}

fn editor_defs(folder: &std::path::Path, cx: &App) -> Vec<Def> {
    let in_use = crate::files::editor::preferred_id(cx);
    crate::files::editor::installed(cx)
        .iter()
        .filter(|e| Some(e.id) != in_use)
        .map(|e| {
            let (id, folder) = (e.id, folder.to_path_buf());
            run(format!("Open in {}", e.label), Lucide::SquareCode, "editor open with ide folder", move |_, _, cx| {
                crate::files::editor::open_folder_with(id, &folder, cx)
            })
        })
        .collect()
}

/// What plugins add: their commands, panels and snippets.
pub fn plugin_commands(cx: &App) -> Vec<Def> {
    crate::plugins::palette_commands(cx)
        .into_iter()
        .map(|(label, icon, action)| {
            let build: Rc<dyn Fn() -> Box<dyn Action>> = Rc::new(move || action.boxed_clone());
            def(label, icon, "plugin", Target::Action(build))
        })
        .collect()
}


fn copy(text: String, done: &'static str, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    window.push_notification(Notification::info(done), cx);
}

/// Asks before restarting a thread's agent.
fn confirm_restart(app: Entity<AppState>, thread: ThreadId, running: bool, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let app = app.clone();
        let description = if running {
            "The running turn stops. The agent starts again with your next message and keeps this conversation, \
             picking up changed skills, plugins and MCP servers."
        } else {
            "The agent’s process stops now and starts again with your next message. It keeps this conversation, \
             and picks up changed skills, plugins and MCP servers."
        };
        alert.title("Restart the agent session?").description(description).confirm().ok_text("Restart").on_ok(move |_, window, cx| {
            app.update(cx, |app, cx| app.run(Command::RestartSession { thread }, window, cx));
            true
        })
    });
}

// ── Submenus ─────────────────────────────────────────────────────────────

/// The rows of a submenu, filtered by `query`, in titled groups.
pub fn page_groups(page: Page, query: &str, ctx: &Ctx, cx: &App) -> Vec<(SharedString, Vec<Row>)> {
    match page {
        Page::Themes => theme_groups(query, ctx, cx),
        Page::NewThreadIn => vec![("Projects".into(), project_rows(query, ctx, Target::NewThreadIn, "n", cx))],
        Page::Projects => {
            let mut rows = project_rows(query, ctx, |id| Target::Page(Page::Project(id)), "p", cx);
            let add = action("Add project…", Lucide::FolderPlus, "folder open repository import", AddProject);
            let new = run("New project…", Lucide::FolderGit2, "create folder git init repository scratch empty", |ws, window, cx| {
                crate::project::new_project::open(ws.app().clone(), window, cx)
            });
            let clone = run("Clone repository…", Lucide::GitFork, "clone git url github owner name", |ws, window, cx| {
                crate::project::clone::open(ws.app().clone(), crate::project::clone::Mode::Clone, window, cx)
            });
            for def in [add, new, clone] {
                if let Some(found) = def.find(query) {
                    rows.push(def.row(Some(&found)));
                }
            }
            vec![("Projects".into(), rows)]
        }
        Page::Project(id) => {
            let Some(project) = ctx.state.projects.iter().find(|p| p.id == id) else { return Vec::new() };
            let rows = project_commands(project, ctx, cx)
                .into_iter()
                .filter_map(|d| d.find(query).map(|found| d.row(Some(&found))))
                .collect();
            // The header already names the project.
            vec![("Actions".into(), rows)]
        }
    }
}

/// One row per project, the best matches first.
fn project_rows(query: &str, ctx: &Ctx, target: impl Fn(ProjectId) -> Target, key: &str, cx: &App) -> Vec<Row> {
    let mut found: Vec<(i32, &Project, Match)> = ctx
        .state
        .projects
        .iter()
        .filter_map(|p| {
            let m = rank::find(query, &p.name)?;
            Some((m.score + ctx.memory.frecency(&format!("{key}:{}", p.id.0), ctx.now), p, m))
        })
        .collect();
    // Pinned projects first; then the best match, then sidebar order.
    let prefs = crate::prefs::get(cx);
    found.sort_by_key(|(score, p, _)| (prefs.pin_rank(p.id.0), std::cmp::Reverse(*score), p.order));
    found
        .into_iter()
        .map(|(_, p, m)| {
            let (name, seed, id) = (p.name.clone(), p.id.0, p.id);
            let label = Text::matched(name.clone(), Some(&m));
            let path = Text::plain(crate::format::tilde(&p.path));
            let opens_menu = matches!(target(id), Target::Page(_));
            let pinned = prefs.is_pinned(id.0);
            let item = gpui_kit::component::command::CommandItem::new().label(name.clone()).child(move |_, cx| {
                let muted = cx.theme().muted_foreground;
                let trail = match (pinned, opens_menu) {
                    (false, false) => None,
                    (pinned, opens_menu) => Some(
                        gpui_kit::component::h_flex()
                            .gap_1()
                            .when(pinned, |el| el.child(Icon::new(Lucide::Pin).size_3p5().text_color(muted)))
                            .when(opens_menu, |el| el.child(Icon::new(IconName::ChevronRight).size_4().text_color(muted)))
                            .into_any_element(),
                    ),
                };
                rows::row(ui::Monogram::new(name.clone(), seed).into_any_element(), &label, Some(&path), trail, cx)
            });
            Row { item, target: target(id), key: Some(format!("{key}:{}", id.0)) }
        })
        .collect()
}

/// What can be done with one project.
fn project_commands(project: &Project, ctx: &Ctx, cx: &App) -> Vec<Def> {
    let id = project.id;
    let path = std::path::PathBuf::from(&project.path);
    let reveal = path.clone();
    let open = path.clone();
    let app = ctx.app.clone();
    let other_editors = editor_defs(&path, cx);
    let mut out = vec![
        def("New thread", Lucide::SquarePen, "start create", Target::NewThreadIn(id)),
        run("New thread in a new worktree", Lucide::GitBranch, "start create branch worktree", move |_, window, cx| {
            let place = ThreadPlace::NewWorktree { base: None };
            // The project's agent and access level, as Home starts threads.
            let config = crate::project::new_thread_config(&app, Some(id), cx);
            let task = app.update(cx, |app, cx| app.call(Command::CreateThreadAt { project: id, config, place }, cx));
            let approver = app.clone();
            cx.spawn_in(window, async move |ws, cx| match task.await {
                Ok(Reply::Thread(thread)) => {
                    let _ = ws.update_in(cx, |ws, window, cx| ws.navigate(Route::Thread(thread), window, cx));
                }
                Ok(_) => {}
                Err(message) if message.contains(LAYOUT_NOT_APPROVED) => {
                    let _ = cx.update(|window, cx| crate::project::worktree_prefs::approve_dialog(approver, id, window, cx));
                }
                Err(message) => {
                    let _ = cx.update(|window, cx| window.push_notification(Notification::error(message), cx));
                }
            })
            .detach();
        }),
        def("Go to file", Lucide::FileSearch, "open file find quick", Target::ModeIn("@", id)),
        def("Search contents", Lucide::SearchCode, "find in files grep text", Target::ModeIn("%", id)),
        run("Pull requests", Lucide::GitPullRequest, "forge github pr", move |ws, window, cx| {
            ws.navigate(Route::Forge, window, cx);
            ws.forge().update(cx, |forge, cx| {
                forge.select_project(id, cx);
                forge.set_page(crate::forge::Page::PullRequests, cx);
            });
        }),
        run("Issues", Lucide::CircleDot, "forge tracker bugs", move |ws, window, cx| {
            ws.navigate(Route::Forge, window, cx);
            ws.forge().update(cx, |forge, cx| {
                forge.select_project(id, cx);
                forge.set_page(crate::forge::Page::Issues, cx);
            });
        }),
        run("Project settings…", IconName::Settings2, "scripts targets worktree env ports orbit.toml", move |_, window, cx| {
            crate::project::settings::open(Some(id), window, cx)
        }),
        run("Copy prompt link for this project", Lucide::Link, "share draft composer url orbit://new", move |ws, window, cx| {
            crate::project::prompt_link::copy_from_draft(ws, LinkScope::Project(id), window, cx)
        }),
        run(crate::project::pin_label(id, cx), if crate::prefs::get(cx).is_pinned(id.0) { Lucide::PinOff } else { Lucide::Pin }, "pin unpin top favourite favorite", move |_, _, cx| {
            let pinned = crate::prefs::get(cx).is_pinned(id.0);
            crate::project::set_pinned(id, !pinned, cx)
        }),
        run(crate::files::editor::open_label(cx), IconName::ExternalLink, "editor code folder", move |_, _, cx| {
            crate::files::editor::open_folder(&open, cx)
        }),
        run(format!("Show in {}", crate::files::editor::file_manager()), IconName::FolderOpen, "reveal finder explorer folder", move |_, _, cx| {
            crate::files::editor::reveal(&reveal, cx)
        }),
    ];
    out.extend(other_editors);
    out.extend(project_order_and_archive(project, ctx, cx));
    out
}

/// Move up, Move down, and Archive or Unarchive, for a project's submenu.
fn project_order_and_archive(project: &Project, ctx: &Ctx, cx: &App) -> Vec<Def> {
    let id = project.id;
    let mut out = Vec::new();
    for (label, icon, by) in [("Move up", Lucide::ArrowUp, -1), ("Move down", Lucide::ArrowDown, 1)] {
        if crate::project::order::can_step(ctx.app, id, by, cx) {
            let app = ctx.app.clone();
            out.push(run(label, icon, "order reorder sidebar position", move |_, window, cx| {
                crate::project::order::step(&app, id, by, window, cx)
            }));
        }
    }
    let archived = ctx.state.project_config(id).archived;
    let app = ctx.app.clone();
    out.push(if archived {
        run("Unarchive project", Lucide::ArchiveRestore, "restore show sidebar", move |_, _, cx| {
            crate::project::settings::set_archived(&app, id, false, cx)
        })
    } else {
        run("Archive project", Lucide::Archive, "hide sidebar keep threads", move |_, _, cx| {
            crate::project::settings::set_archived(&app, id, true, cx)
        })
    });
    out
}

/// "Unarchive {project}" for each archived project, so one comes back
/// without opening Settings.
fn unarchive_commands(ctx: &Ctx) -> Vec<Def> {
    ctx.state
        .projects
        .iter()
        .filter(|p| ctx.state.project_config(p.id).archived)
        .map(|p| {
            let (id, app) = (p.id, ctx.app.clone());
            run(format!("Unarchive {}", p.name), Lucide::ArchiveRestore, "unarchive restore project show sidebar", move |_, _, cx| {
                crate::project::settings::set_archived(&app, id, false, cx)
            })
        })
        .collect()
}

/// Orbs a theme row shows at most, overlapping in a lane of their own so
/// every label starts on the same line.
const LANE_ORBS: usize = 4;
const LANE_ORB_REMS: f32 = 1.25;
/// How far each orb in the lane sits from the one before.
const LANE_STEP_REMS: f32 = 0.75;

/// The theme families, one row per theme file with an orb per variant: the
/// one showing first, under its own heading, with a Current tag;
/// single-mode families say which mode they are for. A search also lists
/// the variants it finds ("mocha" finds Catppuccin Mocha), each picked on
/// its own. Highlighting a row previews it (`super::preview_row`); picking
/// a family uses it for every mode it has, a variant for its own mode
/// (`apply_theme`).
fn theme_groups(query: &str, ctx: &Ctx, cx: &App) -> Vec<(SharedString, Vec<Row>)> {
    use crate::settings::themes::{family, orb};
    let appearance = &crate::settings::get(cx).appearance;
    let showing = crate::theme::resolve(if ctx.dark { &appearance.dark_theme } else { &appearance.light_theme }, ctx.dark, cx);
    let searching = !query.trim().is_empty();
    let for_mode = |dark: bool| Text::plain(if dark { "For dark mode" } else { "For light mode" });
    let row = |swatches: Vec<orb::Swatch>, label: Text, meta: Option<Text>, current: bool, target: Target, name: SharedString| {
        let item = gpui_kit::component::command::CommandItem::new().label(name).child(move |_, cx| {
            let ring = cx.theme().popover;
            let orbs = gpui_kit::component::h_flex()
                .flex_none()
                .relative()
                .w(rems(LANE_ORB_REMS + LANE_STEP_REMS * (LANE_ORBS - 1) as f32))
                .h(rems(LANE_ORB_REMS))
                .children(
                    swatches.iter().enumerate().map(|(ix, s)| orb::orb(s, rems(LANE_ORB_REMS), ring).absolute().top_0().left(rems(LANE_STEP_REMS * ix as f32))),
                )
                .into_any_element();
            let trail = current.then(|| rows::tag("Current", cx));
            rows::wide_row(orbs, &label, meta.as_ref(), trail, cx)
        });
        Row { item, target, key: None }
    };
    let (mut current, mut others) = (Vec::new(), Vec::new());
    for family in family::families(cx) {
        let named = rank::find(query, &family.name);
        // With a search, the variants it finds by their full names, when
        // the family has more than one to choose from.
        let variants: Vec<(&family::Variant, Match)> = if searching && family.variants.len() > 1 {
            family.variants.iter().filter_map(|v| rank::find(query, v.name()).map(|m| (v, m))).collect()
        } else {
            Vec::new()
        };
        if named.is_none() && variants.is_empty() {
            continue;
        }
        let is_current = family.holds(&showing);
        let mut rows_here = Vec::new();
        // The family's own row: always, unless only a variant was found.
        if named.is_some() || variants.len() > 1 {
            let label = Text::matched(family.name.clone(), named.as_ref());
            let meta = family.single_mode().map(for_mode);
            let swatches = family.variants.iter().take(LANE_ORBS).map(|v| orb::Swatch::of(&v.theme)).collect();
            let target = Target::Theme { family: family.key.clone(), variant: None };
            // Its group heading (In use) already says it is current.
            rows_here.push(row(swatches, label, meta, false, target, family.name.clone()));
        }
        for (variant, found) in variants {
            let label = Text::matched(variant.name().clone(), Some(&found));
            let target = Target::Theme { family: family.key.clone(), variant: Some(variant.name().clone()) };
            let swatches = vec![orb::Swatch::of(&variant.theme)];
            rows_here.push(row(swatches, label, Some(for_mode(variant.dark())), *variant.name() == showing, target, variant.name().clone()));
        }
        if is_current { current.extend(rows_here) } else { others.extend(rows_here) }
    }
    let mut groups = Vec::new();
    if !current.is_empty() {
        groups.push(("In use".into(), current));
    }
    if !others.is_empty() {
        groups.push(("Themes".into(), others));
    }
    groups
}

/// Uses a theme picked in the palette as the cards do: a family for every
/// mode it has, a variant for its own mode. Neither changes the color
/// scheme; a pick for the mode not showing says so, with a way to show it.
pub fn apply_theme(family: &SharedString, variant: Option<&SharedString>, window: &mut Window, cx: &mut App) {
    use crate::settings::themes;
    crate::theme::end_preview(cx);
    let Some(family) = themes::family::families(cx).into_iter().find(|f| &f.key == family) else { return };
    match variant.and_then(|name| family.variants.iter().find(|v| v.name() == name)) {
        Some(variant) => themes::use_variant(variant, window, cx),
        None => themes::use_family(&family, window, cx),
    }
}
