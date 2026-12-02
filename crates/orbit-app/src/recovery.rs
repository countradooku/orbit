//! The startup recovery window: when Orbit can't start its engine (a
//! corrupt data folder, a host that refuses, a broken update), a small
//! window says why instead of the app vanishing, and offers a way out:
//!
//! * **Check for an update**: reads this channel's manifest and, when a
//!   newer build exists for this platform, opens its download.
//! * **Reinstall the last working version**: when the updater kept the
//!   version this one replaced, puts it back and starts it.
//! * **Releases**: the release notes page, once Orbit publishes one.
//! * **Copy details**: the error and this build, for a bug report.
//! * **Quit**.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::assets::Lucide;
use crate::update::{install, manifest};

/// The release notes page. A placeholder (`.invalid` never resolves) until
/// releases are published, as `update::MANIFEST_URL` is; the button stays
/// hidden while it is one. See `docs/RELEASING.md`.
pub const RELEASES_URL: &str = "https://orbit.invalid/releases";

fn releases_url() -> Option<&'static str> {
    (!RELEASES_URL.contains(".invalid")).then_some(RELEASES_URL)
}

/// The report Copy details puts on the clipboard.
pub fn details(error: &str) -> String {
    let build = crate::diagnostics::build::VERSION;
    format!(
        "Orbit couldn’t start.\n\nError: {error}\nVersion: {build}\nCommit: {}\nPlatform: {}\nSystem: {}",
        crate::diagnostics::build::COMMIT,
        crate::diagnostics::build::TARGET,
        crate::diagnostics::build::system()
    )
}

/// What Check for an update found.
#[derive(Clone, Debug, PartialEq)]
enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    /// A newer version and where to download it.
    Available { version: String, url: String },
    Failed(String),
}

struct Recovery {
    error: String,
    data_dir: PathBuf,
    update: UpdateState,
    /// Why Reinstall didn't work, or that it did.
    reinstall: Option<Result<(), String>>,
    copied: bool,
}

impl Recovery {
    fn check_update(&mut self, cx: &mut Context<Self>) {
        self.update = UpdateState::Checking;
        cx.notify();
        let url = std::env::var("ORBIT_UPDATE_URL")
            .ok()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| crate::update::MANIFEST_URL.to_owned())
            .trim()
            .replace("{channel}", manifest::Channel::default().id());
        let read = cx.background_executor().spawn(async move {
            if url.contains(".invalid") {
                return Err("This build doesn’t know where updates are published.".to_owned());
            }
            let text = crate::update::download::fetch_text(&url)?;
            let platform = manifest::platform_key(crate::diagnostics::build::TARGET, std::env::var_os("APPIMAGE").is_some());
            manifest::evaluate(manifest::parse(&text)?, manifest::Channel::default(), crate::update::VERSION, &platform)
        });
        cx.spawn(async move |this, cx| {
            let found = read.await;
            let _ = this.update(cx, |this, cx| {
                this.update = match found {
                    Ok(manifest::Check::UpToDate) => UpdateState::UpToDate,
                    Ok(manifest::Check::Available(release)) => {
                        // Its download opens in the browser.
                        cx.open_url(&release.artifact.url);
                        UpdateState::Available { version: release.version.to_string(), url: release.artifact.url.clone() }
                    }
                    Err(e) => UpdateState::Failed(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn reinstall(&mut self, cx: &mut Context<Self>) {
        let result = install::reinstall_previous(&self.data_dir, crate::update::VERSION);
        let done = result.is_ok();
        self.reinstall = Some(result);
        cx.notify();
        if done {
            // The kept version was started: this one makes way.
            cx.quit();
        }
    }
}

impl Render for Recovery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let can_reinstall = install::previous_kept(&self.data_dir, crate::update::VERSION);
        let update_line = match &self.update {
            UpdateState::Idle => None,
            UpdateState::Checking => Some(("Looking for an update…".to_owned(), theme.muted_foreground)),
            UpdateState::UpToDate => Some(("No newer version is published for this computer.".to_owned(), theme.muted_foreground)),
            UpdateState::Available { version, .. } => Some((format!("Orbit {version} is available: its download opened in your browser."), theme.success)),
            UpdateState::Failed(e) => Some((e.clone(), theme.danger)),
        };
        let reinstall_line = match &self.reinstall {
            Some(Err(e)) => Some((e.clone(), theme.danger)),
            Some(Ok(())) => Some(("Starting the last working version…".to_owned(), theme.success)),
            None => None,
        };
        let checking = self.update == UpdateState::Checking;
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(TitleBar::new().child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Orbit")))
            .child(
                v_flex()
                    .flex_1()
                    .p_6()
                    .gap_4()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(Icon::new(Lucide::TriangleAlert).large().text_color(theme.warning))
                            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Orbit couldn’t start")),
                    )
                    .child(div().text_sm().text_color(theme.muted_foreground).child(
                        "Its engine stopped while starting. Your threads and settings are kept as they were. One of these may get you going again.",
                    ))
                    .child(
                        div()
                            .p_3()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .whitespace_normal()
                            .child(self.error.clone()),
                    )
                    .children(update_line.map(|(text, color)| div().text_sm().text_color(color).child(text)))
                    .children(reinstall_line.map(|(text, color)| div().text_sm().text_color(color).child(text)))
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("recovery-update")
                                    .outline()
                                    .small()
                                    .icon(Lucide::CircleArrowUp)
                                    .label("Check for an update")
                                    .loading(checking)
                                    .on_click(cx.listener(|this, _, _, cx| this.check_update(cx))),
                            )
                            .child(
                                Button::new("recovery-reinstall")
                                    .outline()
                                    .small()
                                    .icon(Lucide::RotateCcw)
                                    .label("Reinstall the last working version")
                                    .disabled(!can_reinstall)
                                    .tooltip(if can_reinstall {
                                        "Puts back the version this one replaced, and starts it"
                                    } else {
                                        "No earlier version is kept on this computer"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| this.reinstall(cx))),
                            )
                            .when_some(releases_url(), |el, url| {
                                el.child(
                                    Button::new("recovery-releases")
                                        .ghost()
                                        .small()
                                        .icon(IconName::ExternalLink)
                                        .label("Releases")
                                        .on_click(move |_, _, cx| cx.open_url(url)),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                Button::new("recovery-copy")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Copy)
                                    .label(if self.copied { "Copied" } else { "Copy details" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(details(&this.error)));
                                        this.copied = true;
                                        cx.notify();
                                    })),
                            )
                            .child(Button::new("recovery-quit").primary().small().label("Quit").on_click(|_, _, cx| cx.quit())),
                    ),
            )
    }
}

/// Opens the recovery window for `error`. The app quits when it closes.
pub fn open(error: String, data_dir: PathBuf, cx: &mut App) {
    log::error!("Orbit couldn’t start: {error}");
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(560.), px(380.)), cx)),
        app_id: Some("dev.orbit.Orbit".into()),
        ..TitleBar::window_options()
    };
    let opened = gpui_kit::open_window(options, cx, |window, cx| {
        window.set_window_title("Orbit couldn’t start");
        cx.new(|_| Recovery { error, data_dir, update: UpdateState::Idle, reinstall: None, copied: false })
    });
    if opened.is_err() {
        eprintln!("Orbit couldn’t start, and couldn’t open a window to say so.");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::{details, releases_url};

    #[test]
    fn details_name_the_error_and_the_build() {
        let text = details("the data folder is locked");
        assert!(text.contains("Error: the data folder is locked"));
        assert!(text.contains(crate::diagnostics::build::VERSION));
        assert!(text.contains(crate::diagnostics::build::TARGET));
    }

    #[test]
    fn a_placeholder_releases_page_is_never_offered() {
        assert_eq!(releases_url(), None);
    }
}
