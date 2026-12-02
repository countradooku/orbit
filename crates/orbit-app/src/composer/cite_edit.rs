//! A citation's comment, edited on its chip.
//!
//! A citation chip carries the quote and the comment in one attachment
//! (`attach::citation_digest`). Comment on the chip opens a field under the
//! chips; Enter or Save puts the comment in, Escape or Cancel leaves it as
//! it was. Saving stores a new attachment in the chip's place, keyed by the
//! hash of its bytes, so the draft can name it at once while the host stores
//! the bytes.
//!
//! A comment being written is never lost: leaving the thread (the composer
//! goes), sending, or opening another chip's comment puts it in first, as
//! T3 Code keeps an unsaved citation comment across thread switches.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::*;
use orbit_proto::*;

use super::Composer;
use super::attach::{citation_digest, parse_citation_digest};

/// The comment being written on a citation chip.
pub(super) struct CitationEdit {
    /// The citation's attachment, by its blob hash.
    pub hash: String,
    pub quote: String,
    /// The comment as the attachment holds it.
    pub saved: String,
    pub input: Entity<InputState>,
    _events: Subscription,
}

/// The attachment a citation becomes with `comment`, and its bytes; `None`
/// when the comment is unchanged.
pub(super) fn recite(old: &Attachment, quote: &str, saved: &str, comment: &str) -> Option<(Attachment, Vec<u8>)> {
    if comment.trim() == saved.trim() {
        return None;
    }
    let body = citation_digest(quote, comment).into_bytes();
    let attachment = Attachment {
        name: old.name.clone(),
        mime: old.mime.clone(),
        hash: orbit_core::store::blob_hash(&body),
        size: body.len() as u64,
    };
    Some((attachment, body))
}

impl Composer {
    /// Remembers a citation's quote and comment by the hash its attachment
    /// will have, so its comment can be edited without asking the host.
    pub(super) fn remember_citation(&mut self, quote: &str, comment: &str) {
        let body = citation_digest(quote, comment);
        self.citations.insert(orbit_core::store::blob_hash(body.as_bytes()), (quote.trim().to_owned(), comment.trim().to_owned()));
    }

    /// Whether the comment of citation `hash` is open on its chip.
    pub(super) fn editing_citation(&self, hash: &str) -> bool {
        self.citation_edit.as_ref().is_some_and(|e| e.hash == hash)
    }

    /// Opens the comment of citation `hash` on its chip. A citation restored
    /// from a draft is read from the host first.
    pub(super) fn edit_citation(&mut self, hash: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = &self.citation_edit
            && edit.hash == hash
        {
            edit.input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        self.commit_citation_edit(cx);
        if let Some((quote, comment)) = self.citations.get(&hash).cloned() {
            self.open_citation_edit(hash, quote, comment, window, cx);
            return;
        }
        let task = self.app.update(cx, |app, cx| app.call(Command::ReadBlob { hash: hash.clone() }, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Reply::Bytes(bytes)) => {
                    let (quote, comment) = parse_citation_digest(&String::from_utf8_lossy(&bytes));
                    this.citations.insert(hash.clone(), (quote.clone(), comment.clone()));
                    if this.attachments.iter().any(|a| a.hash == hash) {
                        this.open_citation_edit(hash, quote, comment, window, cx);
                    }
                }
                Ok(_) | Err(_) => {
                    this.attach_error = Some("The quote couldn’t be read from the host.".into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_citation_edit(&mut self, hash: String, quote: String, comment: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("What about it? (optional)").default_value(comment.clone()));
        input.update(cx, |input, cx| input.focus(window, cx));
        let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.save_citation_edit(window, cx);
            }
        });
        self.citation_edit = Some(CitationEdit { hash, quote, saved: comment, input, _events: events });
        cx.notify();
    }

    /// Save: the comment goes in and the caret goes back to the message.
    pub(super) fn save_citation_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_citation_edit(cx);
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Cancel: the comment stays as it was.
    pub(super) fn cancel_citation_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.citation_edit = None;
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Puts the comment being written into its citation; the host stores
    /// the new bytes, and a failure says so.
    pub(super) fn commit_citation_edit(&mut self, cx: &mut Context<Self>) {
        let Some((attachment, data)) = self.apply_citation_edit(cx) else { return };
        let command = Command::PutBlob { name: attachment.name, mime: attachment.mime, data };
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn(async move |this, cx| {
            if let Err(err) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.attach_error = Some(format!("The comment couldn’t be saved: {err}").into());
                    cx.notify();
                });
            }
        })
        .detach();
        self.schedule_draft_save(cx);
        cx.notify();
    }

    /// The composer is going (another thread was opened): the comment
    /// being written goes into the draft it leaves.
    pub(super) fn commit_citation_on_release(&mut self, cx: &mut App) {
        if let Some((attachment, data)) = self.apply_citation_edit(cx) {
            self.app.read(cx).send(Command::PutBlob { name: attachment.name, mime: attachment.mime, data });
        }
    }

    /// Swaps the edited citation's attachment for one with the new comment,
    /// in the same place. Returns it and its bytes when the comment changed.
    fn apply_citation_edit(&mut self, cx: &App) -> Option<(Attachment, Vec<u8>)> {
        let edit = self.citation_edit.take()?;
        let comment = edit.input.read(cx).value().to_string();
        let at = self.attachments.iter().position(|a| a.hash == edit.hash)?;
        let (attachment, data) = recite(&self.attachments[at], &edit.quote, &edit.saved, &comment)?;
        self.citations.insert(attachment.hash.clone(), (edit.quote, comment.trim().to_owned()));
        self.attachments[at] = attachment.clone();
        Some((attachment, data))
    }

    /// The comment field under the chips, while one is open.
    pub(super) fn render_citation_edit(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.citation_edit.as_ref()?;
        let theme = cx.theme();
        Some(
            h_flex()
                .id("citation-comment")
                .key_context("CitationComment")
                .mb_2()
                .gap_2()
                .items_center()
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.cancel_citation_edit(window, cx);
                    }
                }))
                .child(div().text_xs().text_color(theme.muted_foreground).child("Comment"))
                .child(div().flex_1().child(Input::new(&edit.input).small()))
                .child(
                    Button::new("citation-comment-cancel")
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, window, cx| this.cancel_citation_edit(window, cx))),
                )
                .child(
                    Button::new("citation-comment-save")
                        .primary()
                        .xsmall()
                        .label("Save")
                        .on_click(cx.listener(|this, _, window, cx| this.save_citation_edit(window, cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::Attachment;

    use super::{citation_digest, parse_citation_digest, recite};

    #[test]
    fn a_changed_comment_is_a_new_attachment_in_the_old_ones_name() {
        let quote = "Use the v2 API";
        let old_body = citation_digest(quote, "why?");
        let old = Attachment {
            name: "“Use the v2 API”".into(),
            mime: "text/markdown; orbit-context=citation; orbit-thread=1; orbit-item=2".into(),
            hash: orbit_core::store::blob_hash(old_body.as_bytes()),
            size: old_body.len() as u64,
        };
        assert!(recite(&old, quote, "why?", " why? ").is_none(), "unchanged: nothing to store");
        let (new, data) = recite(&old, quote, "why?", "Is it stable?").unwrap();
        assert_eq!((new.name.as_str(), new.mime.as_str()), (old.name.as_str(), old.mime.as_str()));
        assert_eq!(new.hash, orbit_core::store::blob_hash(&data));
        assert_eq!(new.size, data.len() as u64);
        assert_eq!(parse_citation_digest(&String::from_utf8(data).unwrap()), (quote.to_owned(), "Is it stable?".to_owned()));
    }
}

#[cfg(test)]
mod ui_tests {
    //! A citation comment written on its chip survives the composer going
    //! away (another thread opened), on a real engine.
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, TestAppContext, Window, WindowOptions, div};
    use orbit_core::{EngineHandle, EngineOptions};
    use orbit_net::Backend;
    use orbit_net::remote::{HostEntry, HostsFile};
    use orbit_proto::*;

    use super::super::{Composer, ContextChip};
    use super::parse_citation_digest;
    use crate::app_state::{AppState, Connection};

    struct Host {
        composer: Option<Entity<Composer>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().children(self.composer.clone())
        }
    }

    /// Runs the app until `done` holds; the engine answers on threads of its own.
    fn until(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
        for _ in 0..500 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    #[gpui_kit::test]
    fn an_unsaved_citation_comment_is_kept_when_the_composer_goes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().unwrap();
        let engine = EngineHandle::start(EngineOptions { data_dir: dir.path().join("engine"), probe_providers: false }).unwrap();
        let first = Connection { entry: HostEntry::local(), backend: Backend::Local(engine), host: None, link: None, fallback: None };
        let app = cx.new(|cx| AppState::new(first, HostsFile::default(), dir.path().join("client"), cx));
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |window, cx| {
                let composer = cx.new(|cx| Composer::new(app.clone(), ThreadConfig::default(), window, cx));
                cx.new(|_| Host { composer: Some(composer) })
            })
            .unwrap()
        });
        cx.run_until_parked();
        let composer = window.update(cx, |host, _, _| host.composer.clone().unwrap()).unwrap();
        let chip = ContextChip::Citation { thread: ThreadId(3), item: ItemId(9), quote: "Use the v2 API".into(), comment: "why?".into() };
        window.update(cx, |_, window, cx| composer.update(cx, |c, cx| c.add_context(chip, window, cx))).unwrap();
        until(cx, "the citation to be stored", |cx| composer.read_with(cx, |c, _| !c.attachments.is_empty()));
        let hash = composer.read_with(cx, |c, _| c.attachments[0].hash.clone());

        // Comment, type, and leave without saving.
        window.update(cx, |_, window, cx| composer.update(cx, |c, cx| c.edit_citation(hash.clone(), window, cx))).unwrap();
        let input = composer.read_with(cx, |c, _| c.citation_edit.as_ref().map(|e| e.input.clone()).expect("the comment is open"));
        window.update(cx, |_, window, cx| input.update(cx, |i, cx| i.set_value("Is it stable yet?", window, cx))).unwrap();
        drop(input);
        drop(composer);
        window.update(cx, |host, _, _| host.composer = None).unwrap();
        // The next frame lets go of the composer's view.
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
        until(cx, "the draft", |cx| app.read_with(cx, |app, _| app.state().drafts.get(&DraftTarget::Home).is_some_and(|d| d.attachments.first().is_some_and(|a| a.hash != hash))));

        // The draft it left holds the comment.
        let draft = app.read_with(cx, |app, _| app.state().drafts.get(&DraftTarget::Home).cloned()).expect("a draft was saved");
        assert_eq!(draft.attachments.len(), 1);
        assert_ne!(draft.attachments[0].hash, hash, "a new attachment in the chip's place");
        let read = app.update(cx, |app, cx| app.call(Command::ReadBlob { hash: draft.attachments[0].hash.clone() }, cx));
        let got = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = got.clone();
        cx.update(|cx| cx.spawn(async move |_| *sink.borrow_mut() = Some(read.await)).detach());
        until(cx, "the blob", |_| got.borrow().is_some());
        let Some(Ok(Reply::Bytes(bytes))) = got.borrow_mut().take() else { panic!("the host stored the new citation") };
        assert_eq!(parse_citation_digest(&String::from_utf8(bytes).unwrap()).1, "Is it stable yet?");

        // Coming back: the chip opens with the comment that was written.
        let back = window
            .update(cx, |host, window, cx| {
                let composer = cx.new(|cx| Composer::new(app.clone(), ThreadConfig::default(), window, cx));
                host.composer = Some(composer.clone());
                composer
            })
            .unwrap();
        until(cx, "the draft restored", |cx| back.read_with(cx, |c, _| !c.attachments.is_empty()));
        let restored = back.read_with(cx, |c, _| c.attachments[0].hash.clone());
        window.update(cx, |_, window, cx| back.update(cx, |c, cx| c.edit_citation(restored, window, cx))).unwrap();
        until(cx, "the quote read back", |cx| back.read_with(cx, |c, _| c.citation_edit.is_some()));
        back.read_with(cx, |c, cx| {
            let edit = c.citation_edit.as_ref().expect("open on the restored chip");
            assert_eq!(edit.input.read(cx).value().to_string(), "Is it stable yet?");
            assert_eq!(edit.quote, "Use the v2 API");
        });
    }
}
