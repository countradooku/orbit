//! Debug builds: `ORBIT_DEBUG_COMPOSER` puts a thread's composer in a state
//! that needs a live agent or a slow host, for screenshots. Steps, `;`
//! separated, run a moment after the composer opens:
//!
//! * `running`: the thread is mid-turn (Stop shows).
//! * `stopping`: Stop was pressed and the turn has not ended.
//! * `approval`: the agent waits for an approval (the send key denies).
//! * `type:<text>`: text in the box (`\n` for a new line).
//! * `image`: a picture attachment (a 64 px tile).
//! * `storing`, `failed`: an attachment on its way, or one that failed.
//! * `picker`: the model picker, open.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::*;
use orbit_proto::*;

use super::Composer;
use super::attach::{Pending, Stage};

pub(super) fn schedule(window: &mut Window, cx: &mut Context<Composer>) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Ok(steps) = std::env::var("ORBIT_DEBUG_COMPOSER") else { return };
    cx.spawn_in(window, async move |this, cx| {
        cx.background_executor().timer(Duration::from_millis(1500)).await;
        for step in steps.split(';') {
            let step = step.trim().to_owned();
            let _ = this.update_in(cx, |this, window, cx| this.debug_step(&step, window, cx));
            cx.background_executor().timer(Duration::from_millis(200)).await;
        }
    })
    .detach();
}

impl Composer {
    fn debug_step(&mut self, step: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_id() else { return };
        match step.split_once(':').unwrap_or((step, "")) {
            ("running", _) => self.debug_thread(thread, |t| t.status = ThreadStatus::Running, cx),
            ("stopping", _) => self.set_stopping(true, cx),
            ("approval", _) => self.debug_thread(
                thread,
                |t| {
                    t.status = ThreadStatus::Waiting;
                    t.pending = vec![PendingRequest {
                        item: ItemId::new(),
                        request: AgentRequest {
                            id: RequestId::new(),
                            provider_ref: String::new(),
                            kind: RequestKind::Command {
                                command: "rm -rf node_modules && npm install".into(),
                                cwd: "~/code/mailer".into(),
                                reason: "Reinstall the dependencies".into(),
                            },
                            resolution: None,
                            choices: Vec::new(),
                        },
                        created_ms: now_ms(),
                    }];
                },
                cx,
            ),
            ("type", text) => {
                let text = text.replace("\\n", "\n");
                self.replace_text(&text, window, cx);
            }
            ("image", _) => {
                let png = debug_png();
                let attachment = Attachment {
                    name: "checkout-screenshot.png".into(),
                    mime: "image/png".into(),
                    size: png.len() as u64,
                    hash: "debug-image".into(),
                };
                self.thumbnails.insert(attachment.hash.clone(), Arc::new(Image::from_bytes(ImageFormat::Png, png)));
                self.attachments.push(attachment);
                cx.notify();
            }
            ("storing", _) => self.debug_pending("IMG_2041.HEIC", Stage::Preparing, cx),
            ("failed", _) => {
                self.debug_pending("build-log.txt", Stage::Failed("The host went away while storing it.".into()), cx)
            }
            ("picker", _) => self.open_model_picker(window, cx),
            _ => log::warn!("ORBIT_DEBUG_COMPOSER: unknown step {step}"),
        }
    }

    fn debug_thread(&mut self, thread: ThreadId, edit: impl FnOnce(&mut Thread), cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        self.app.update(cx, |app, cx| {
            app.debug_edit_threads(
                |threads| {
                    if let Some(t) = threads.get_mut(&thread) {
                        edit(t);
                    }
                },
                cx,
            )
        });
        #[cfg(not(debug_assertions))]
        let _ = (thread, edit, cx);
    }

    fn debug_pending(&mut self, name: &str, stage: Stage, cx: &mut Context<Self>) {
        self.next_pending += 1;
        self.pending.push(Pending::debug(self.next_pending, name.into(), stage));
        cx.notify();
    }
}

/// A small striped picture, made here so no file is needed.
fn debug_png() -> Vec<u8> {
    let picture = image::RgbImage::from_fn(160, 120, |x, y| {
        if (x / 20 + y / 20) % 2 == 0 { image::Rgb([99, 102, 241]) } else { image::Rgb([236, 238, 255]) }
    });
    let mut out = Vec::new();
    let _ = image::DynamicImage::ImageRgb8(picture).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png);
    out
}
