//! The composer: write, mention, attach, choose how the agent runs, send.
//!
//! * **Keyboard first.** `@` finds files, folders and threads, `$` the
//!   agent's skills, `/` commands; Up and Down in an empty composer recall
//!   earlier prompts; the send key and what sending does while a turn
//!   runs (queue or steer; the alternate key does the other) come from
//!   Settings › Composer.
//! * **Never lose a word.** The draft (text and attachments) is saved on the
//!   host shortly after typing stops, so it survives restarts, switching
//!   threads and reconnecting from another machine (see `drafts`).
//! * **No lag.** Each edit runs one bounded pass over the word under the
//!   caret; file ranking runs on the host, off the UI thread, and stale
//!   answers are dropped.
//! * **Say why before refusing.** When a message cannot be sent yet
//!   (attachments still storing, too long, offline), the reason sits next
//!   to the disabled Send button; an agent that cannot run, or usage about
//!   to run out, gets a banner on the composer's top edge (`banner`).
//! * **The button says what it does** (`send`): send, queue, steer, start
//!   in the background, resume a held queue, deny with feedback, save an
//!   edit; Stop beside it while a turn runs.
//!
//! The model list and every model option come from the provider's own
//! catalog at runtime; nothing here names a model or an effort level.

mod access;
mod annotate;
mod attach;
mod banner;
mod chips;
mod cite_edit;
mod debug;
mod drafts;
mod history;
mod images;
mod markdown;
mod menu;
mod accounts;
mod model_picker;
mod queue;
mod redirect;
mod rich;
mod send;
mod spell;
mod stash;
mod suggest;
mod tokens;
mod trigger;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::attachment::{
    Attachment as AttachmentChip, AttachmentActions, AttachmentContent, AttachmentDescription,
    AttachmentStatus, AttachmentTitle,
};
use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _, Toggle};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::input::{
    Backspace as InputBackspace, Enter as InputEnter, Escape as InputEscape, IndentInline, InlineToken, InputContent,
    InputEvent, InputToken, MoveDown, MoveUp, OutdentInline, Textarea, TextareaState,
};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use orbit_proto::*;

use crate::actions::SendAlternate;
use crate::app_state::{AppEvent, AppState};
use crate::assets::Lucide;
use crate::{settings, t, ui};

pub use attach::ContextChip;
pub use banner::Banner;
pub use attach::{ContextKind, context_kind, context_title, mime_for};
use history::Recall;
use menu::{Builtin, Suggestion};
pub use queue::QueuePanel;
pub use send::started_in_background;
use trigger::{Trigger, TriggerKind};
use crate::ui::NamedTooltip as _;

/// Home's composer: a draft, the one place a background send applies.
const DRAFT_CONTEXT: &str = "Composer draft";
/// Where keys only a draft has are bound.
const DRAFT_KEYS: &str = "Composer && draft";

/// The text field's height in rows: it starts at two and grows with the
/// message to about fifteen, then scrolls.
const MIN_ROWS: usize = 2;
const MAX_ROWS: usize = 15;

/// How wide the composer gets, Home's and a thread's alike: the reading
/// column (Settings › Appearance › Chat width). It is the composer's own
/// width, so a page that pads the column puts that padding outside it;
/// otherwise Home's composer comes out narrower than the thread's it
/// becomes.
pub fn column_max(cx: &App) -> Length {
    settings::chat_column(cx)
}

/// The narrowest box (in rem) that shows the trigger hint beside the
/// model and Send; narrower, the hint would squeeze them or be cut off.
const TRIGGER_HINT_MIN_REMS: f32 = 46.;

/// Whether a composer box `width` wide (at `rem`) has room for the
/// trigger hint ("@ files and threads · # pull requests · …").
fn shows_trigger_hint(width: Pixels, rem: Pixels) -> bool {
    width >= rem * TRIGGER_HINT_MIN_REMS
}

/// A corner radius past half of any button's side: an intentional circle
/// (Send, Stop, a tile's Remove), read from the theme's `full` tier.
fn pill(cx: &App) -> ButtonRounded {
    ButtonRounded::Size(cx.theme().radius_tokens().full)
}

pub enum ComposerEvent {
    /// `background`: Home only, start the thread without opening it and
    /// keep a fresh draft with the same workspace choices.
    Submit { text: String, attachments: Vec<Attachment>, steer: bool, background: bool },
    Stop,
    ConfigChanged(ThreadConfig),
    /// A citation chip was clicked: show the reply it quotes.
    RevealItem(ItemId),
}

gpui_kit::actions!(
    composer,
    [
        /// Paste the clipboard's text inline, however long.
        PasteAsText,
        /// Edit the latest queued message in place.
        EditLastQueued,
        /// Step the model's reasoning effort round.
        CycleEffort,
        /// One step more reasoning effort.
        IncreaseEffort,
        /// One step less reasoning effort.
        DecreaseEffort,
        /// Open the agent and model picker.
        OpenModelPicker,
        /// Home: start the thread and stay, with a fresh draft.
        SendBackground,
        /// Set the prompt aside in the stash, or bring a stashed one back.
        StashPrompt,
        /// A thread: send the message, then open a new thread in the same
        /// project.
        SendAndNewThread,
        /// Step the access level to the next one allowed.
        CycleAccess,
        /// Bold the selected text (`**…**`), or unbold it.
        ToggleBold,
        /// Italicize the selected text (`*…*`), or not.
        ToggleItalic,
        /// Strike the selected text through (`~~…~~`), or not.
        ToggleStrike,
        /// Mark the selected text as code (`` `…` ``), or not.
        ToggleCode,
    ]
);

/// Where keys only a thread's composer has are bound.
const THREAD_KEYS: &str = "Composer && !draft";

/// A thread dragged from the sidebar: dropped on a composer, it becomes a
/// thread chip the agent reads (`ContextChip::Thread`).
#[derive(Clone)]
pub struct DraggedThread {
    pub id: ThreadId,
    pub title: SharedString,
}

impl DraggedThread {
    /// What follows the pointer while the thread is dragged.
    pub fn preview(&self, cx: &mut App) -> Entity<DraggedThreadPreview> {
        let title = self.title.clone();
        cx.new(|_| DraggedThreadPreview(title))
    }
}

pub struct DraggedThreadPreview(SharedString);

impl Render for DraggedThreadPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .max_w(rems(22.))
            .px_3()
            .py_1p5()
            .gap_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.drag_border)
            .bg(theme.popover)
            .shadow_md()
            .text_sm()
            .child(Icon::new(Lucide::MessageSquare).xsmall().text_color(theme.muted_foreground))
            .child(div().truncate().child(self.0.clone()))
    }
}

/// The stash key as the user presses it.
fn stash_keys() -> &'static str {
    crate::actions::platform("⌘S", "Ctrl+S")
}

/// The composer's own keys, bound once.
fn bind_keys(cx: &mut App) {
    struct Bound;
    impl Global for Bound {}
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    use crate::actions::platform;
    cx.bind_keys([
        KeyBinding::new(platform("cmd-shift-v", "ctrl-shift-v"), PasteAsText, Some("Composer")),
        KeyBinding::new("alt-up", EditLastQueued, Some("Composer")),
        KeyBinding::new(platform("cmd-shift-e", "ctrl-shift-e"), CycleEffort, Some("Composer")),
        KeyBinding::new(platform("cmd-shift-m", "ctrl-shift-m"), OpenModelPicker, Some("Composer")),
        KeyBinding::new(platform("cmd-alt-]", "ctrl-alt-]"), IncreaseEffort, Some("Composer")),
        KeyBinding::new(platform("cmd-alt-[", "ctrl-alt-["), DecreaseEffort, Some("Composer")),
        KeyBinding::new(platform("cmd-alt-enter", "ctrl-alt-enter"), SendBackground, Some(DRAFT_KEYS)),
        KeyBinding::new(platform("cmd-s", "ctrl-s"), StashPrompt, Some("Composer")),
        KeyBinding::new(platform("cmd-alt-enter", "ctrl-alt-enter"), SendAndNewThread, Some(THREAD_KEYS)),
        // T3 Code's mod+shift+a is Orbit's "next thread that needs you".
        KeyBinding::new(platform("cmd-shift-y", "ctrl-shift-y"), CycleAccess, Some("Composer")),
        // With nothing selected these keys go on to what they do elsewhere
        // (the sidebar, Inbox, settle).
        KeyBinding::new(platform("cmd-b", "ctrl-b"), ToggleBold, Some("Composer")),
        KeyBinding::new(platform("cmd-i", "ctrl-i"), ToggleItalic, Some("Composer")),
        KeyBinding::new(platform("cmd-shift-s", "ctrl-shift-s"), ToggleStrike, Some("Composer")),
        KeyBinding::new(platform("cmd-e", "ctrl-e"), ToggleCode, Some("Composer")),
    ]);
}

/// What the send key and the alternate key do while a turn runs, as
/// (send, alternate) verbs.
fn follow_up_verbs(cx: &App) -> (&'static str, &'static str) {
    match settings::get(cx).composer.follow_up {
        FollowUp::Queue => ("queues", "sends now"),
        FollowUp::Steer => ("sends now", "queues"),
    }
}

/// The open completion list.
struct Completion {
    trigger: Trigger,
    items: Vec<Suggestion>,
    selected: usize,
    /// A file search for this trigger is on its way.
    searching: bool,
}

/// What opens over or above the composer's box. One at a time: a shortcut
/// that opens one (Mod+Shift+M, Mod+S) closes the others first, so an
/// `@` or `/` list never stays open under the model picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Popup {
    Completion,
    ModelPicker,
    Stash,
}

impl Popup {
    const ALL: [Popup; 3] = [Popup::Completion, Popup::ModelPicker, Popup::Stash];

    /// The popups that close when `self` opens.
    fn others(self) -> impl Iterator<Item = Popup> {
        Self::ALL.into_iter().filter(move |p| *p != self)
    }
}

/// Closes the completion list the way Escape does: the word's trigger is
/// remembered, so the next keystroke in it doesn't open the list again.
/// Returns that trigger's start, for `Composer::dismissed`.
fn dismiss_completion(completion: &mut Option<Completion>) -> Option<usize> {
    completion.take().map(|c| c.trigger.range.start)
}

pub struct Composer {
    app: Entity<AppState>,
    target: DraftTarget,
    /// Home only: race the prompt across several agents instead of
    /// starting one thread.
    race: Option<Entity<crate::teams::RaceControl>>,
    input: Entity<TextareaState>,
    config: ThreadConfig,
    attachments: Vec<Attachment>,
    /// Attachments on their way: read, prepared, stored, or failed.
    pending: Vec<attach::Pending>,
    next_pending: u64,
    /// Why the last attachment was refused (too big, unreadable), shown by
    /// Send until the next edit.
    attach_error: Option<SharedString>,
    /// Image previews by blob hash, for images added in this session.
    thumbnails: HashMap<String, Arc<Image>>,
    /// Text of large pastes turned into attachments, by blob hash, so they
    /// can be put back inline.
    pasted: HashMap<String, SharedString>,
    running: bool,
    /// Stop was asked for and the turn has not ended yet.
    stopping: bool,
    /// The queue lists every message, not just the first two.
    queue_expanded: bool,
    /// Whether the box was wide enough for the trigger hint when it last
    /// laid out ([`shows_trigger_hint`]).
    hint_fits: Rc<Cell<bool>>,
    /// The composer banner the user dismissed (by key), until it changes.
    dismissed_banner: Option<String>,
    /// The usage banner shows the account's name.
    account_revealed: bool,
    /// Live usage of the thread, for the meter. `None` on the home screen.
    usage: Option<Usage>,
    /// Where the agent works ("orbit", "Current checkout"), shown under the box.
    context: Option<String>,
    branch: Option<String>,
    /// Home only: where the next thread works (`project::picker`). `None`
    /// hides the choice (an existing thread's workspace is fixed).
    workspace_picker: Option<AnyView>,
    /// Home only: the project `@` mentions search.
    project: Option<ProjectId>,
    /// Derived from the text once per edit.
    chars: usize,
    has_text: bool,
    completion: Option<Completion>,
    /// The trigger the user closed with Escape (by its start), so the list
    /// stays closed until the caret leaves that word.
    dismissed: Option<usize>,
    /// Latest file search sent; older answers are dropped.
    file_search: u64,
    /// The latest file results, shown while a newer search runs.
    files: Vec<FileMatch>,
    /// Pasted chips (token ids) that did not resolve in this draft: drawn
    /// dashed (`chips.rs`).
    unresolved_chips: std::collections::HashSet<SharedString>,
    recall: Recall,
    /// Up went past the oldest prompt loaded and earlier turns are being
    /// paged in for it.
    recall_paging: bool,
    /// The last draft handed to the host.
    saved: Draft,
    save_task: Option<Task<()>>,
    queue_edit: Option<queue::QueueEdit>,
    model_picker: model_picker::ModelPicker,
    _subscriptions: Vec<Subscription>,
    /// The stash's list is open above the box (`stash`).
    stash_open: bool,
    /// The project's open pull requests for `#`, once asked for (newest
    /// first when shown); `None` until the first answer.
    pull_requests: Option<Vec<PullRequest>>,
    /// The `#` list's fetch: waits a moment, so a `#` typed in passing
    /// asks the host nothing.
    pull_request_fetch: Option<Task<()>>,
    /// Why the `#` list is empty (no host, signed out), from the last fetch.
    pull_request_note: Option<SharedString>,
    /// The suggested next prompt, shown greyed while the box is empty
    /// (`suggest`), and the request for it.
    suggestion: Option<suggest::Suggestion>,
    suggest_task: Option<Task<()>>,
    /// The text field's placeholder as last set.
    placeholder: SharedString,
    /// A paste with `@` mentions just went in: chip them on the next
    /// change (`tokens`).
    chip_after_paste: bool,
    /// Misspelt words, checked when typing pauses (`spell`).
    spell: spell::Spelling,
    /// What the field's styling was last made from (`rich`).
    looks_key: Option<rich::LooksKey>,
    /// Citations' quotes and comments, by attachment hash (`cite_edit`).
    citations: HashMap<String, (String, String)>,
    /// The citation comment open on its chip (`cite_edit`).
    citation_edit: Option<cite_edit::CitationEdit>,
}

impl EventEmitter<ComposerEvent> for Composer {}

/// The open thread composers, so other views can add context to them.
#[derive(Default)]
struct ThreadComposers(std::collections::HashMap<ThreadId, WeakEntity<Composer>>);

impl Global for ThreadComposers {}

impl Composer {
    /// The Home composer, which starts new threads.
    pub fn new(app: Entity<AppState>, config: ThreadConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(DraftTarget::Home, app, config, window, cx)
    }

    /// A thread's composer.
    pub fn for_thread(
        thread: ThreadId,
        app: Entity<AppState>,
        config: ThreadConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak = cx.entity().downgrade();
        let composers = cx.default_global::<ThreadComposers>();
        composers.0.retain(|_, c| c.upgrade().is_some());
        composers.0.insert(thread, weak);
        Self::build(DraftTarget::Thread(thread), app, config, window, cx)
    }

    /// The open composer of `thread`, if its view is open.
    pub fn of_thread(thread: ThreadId, cx: &App) -> Option<Entity<Composer>> {
        cx.try_global::<ThreadComposers>().and_then(|c| c.0.get(&thread)).and_then(|c| c.upgrade())
    }

    /// Puts context in front of `thread`'s agent from anywhere in the app
    /// (the review sheet, a terminal): a chip in that thread's composer.
    /// Returns whether the thread's composer is open to take it.
    pub fn add_context_to(thread: ThreadId, chips: Vec<ContextChip>, window: &mut Window, cx: &mut App) -> bool {
        let Some(composer) = cx.try_global::<ThreadComposers>().and_then(|c| c.0.get(&thread)).and_then(|c| c.upgrade())
        else {
            return false;
        };
        composer.update(cx, |composer, cx| {
            for chip in chips {
                composer.add_context(chip, window, cx);
            }
        });
        true
    }

    fn build(
        target: DraftTarget,
        app: Entity<AppState>,
        config: ThreadConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        bind_keys(cx);
        let enter_sends = !send::needs_modifier(settings::get(cx).composer.submit, "");
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(MIN_ROWS, MAX_ROWS)
                .submit_on_enter(enter_sends)
                // One sentence; the triggers show beside Send while the box
                // has focus, is empty and wide enough (`composer.trigger_hint`).
                .placeholder(suggest::placeholder())
        });
        let input_sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift, secondary } => this.on_press_enter(*shift, *secondary, window, cx),
            InputEvent::Change => this.on_text_changed(cx),
            InputEvent::Blur => this.save_draft_now(cx),
            _ => {}
        });
        // Providers report their catalogs asynchronously; re-render when they do.
        let app_sub = cx.observe(&app, |this, _, cx| {
            this.follow_queue_edit(cx);
            cx.notify();
        });
        let draft_sub = cx.subscribe_in(&app, window, |this, _, event: &AppEvent, window, cx| {
            match event {
                AppEvent::Draft(target) if *target == this.target => this.adopt_remote_draft(window, cx),
                AppEvent::Earlier(thread) if this.target == DraftTarget::Thread(*thread) => this.continue_recall(window, cx),
                _ => {}
            }
        });
        let key_sub = cx.observe_global::<settings::SettingsModel>(|this, cx| {
            this.sync_enter_key(cx);
            cx.notify();
        });
        let model_picker = model_picker::ModelPicker::new(window, cx);
        let race = matches!(target, DraftTarget::Home).then(|| {
            let app = app.clone();
            cx.new(|cx| crate::teams::RaceControl::new(app, cx))
        });
        let mut composer = Self {
            app,
            target,
            race,
            input,
            config,
            attachments: Vec::new(),
            pending: Vec::new(),
            next_pending: 0,
            attach_error: None,
            thumbnails: HashMap::new(),
            pasted: HashMap::new(),
            running: false,
            stopping: false,
            queue_expanded: false,
            hint_fits: Rc::new(Cell::new(true)),
            dismissed_banner: None,
            account_revealed: false,
            usage: None,
            context: None,
            branch: None,
            workspace_picker: None,
            project: None,
            chars: 0,
            has_text: false,
            completion: None,
            dismissed: None,
            file_search: 0,
            files: Vec::new(),
            unresolved_chips: Default::default(),
            recall: Recall::default(),
            recall_paging: false,
            saved: Draft::default(),
            save_task: None,
            queue_edit: None,
            model_picker,
            _subscriptions: vec![input_sub, app_sub, draft_sub, key_sub],
            stash_open: false,
            pull_requests: None,
            pull_request_fetch: None,
            pull_request_note: None,
            suggestion: None,
            suggest_task: None,
            placeholder: suggest::placeholder().into(),
            chip_after_paste: false,
            spell: Default::default(),
            looks_key: None,
            citations: HashMap::new(),
            citation_edit: None,
        };
        composer._subscriptions.push(cx.on_release(|this, cx| {
            this.commit_citation_on_release(cx);
            this.flush_draft(cx);
        }));
        crate::voice::register_composer(&composer.input, cx.weak_entity(), composer.voice_scope(), cx);
        composer.restore_draft(window, cx);
        debug::schedule(window, cx);
        composer
    }

    pub fn config(&self) -> &ThreadConfig {
        &self.config
    }

    /// The draft's text, as typed (mentions as their `@` text).
    pub fn draft(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Home only: the race control, to ask at send whether this prompt races.
    pub fn race(&self) -> Option<&Entity<crate::teams::RaceControl>> {
        self.race.as_ref()
    }

    pub fn set_config(&mut self, config: ThreadConfig, cx: &mut Context<Self>) {
        if self.config != config {
            self.config = config;
            cx.notify();
        }
    }

    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        if self.running != running {
            self.running = running;
            // A turn that ended has nothing left to stop.
            self.stopping &= running;
            if running {
                self.drop_suggestion(cx);
            } else {
                self.request_suggestion(cx);
            }
            cx.notify();
        }
    }

    /// Whether plain Enter sends what is written now: always, never, or
    /// while it is one line, as Settings › Composer says.
    fn sync_enter_key(&mut self, cx: &mut Context<Self>) {
        let submit = settings::get(cx).composer.submit;
        let enter_sends = !send::needs_modifier(submit, &self.input.read(cx).value());
        self.input.update(cx, |input, cx| input.set_submit_on_enter(enter_sends, cx));
    }

    /// Sets the workspace and branch shown under the box.
    pub fn set_context(&mut self, context: Option<String>, branch: Option<String>, cx: &mut Context<Self>) {
        if self.context != context || self.branch != branch {
            self.context = context;
            self.branch = branch;
            cx.notify();
        }
    }

    pub fn set_workspace_picker(&mut self, picker: Option<AnyView>, cx: &mut Context<Self>) {
        if self.workspace_picker.as_ref().map(AnyView::entity_id) != picker.as_ref().map(AnyView::entity_id) {
            self.workspace_picker = picker;
            cx.notify();
        }
    }

    /// Home only: the project whose files `@` finds.
    pub fn set_project(&mut self, project: Option<ProjectId>, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project;
            self.files.clear();
            self.pull_requests = None;
            self.pull_request_fetch = None;
            crate::voice::set_scope(&self.input, self.voice_scope(), cx);
            cx.notify();
        }
    }

    /// What dictation into this composer draws its vocabulary from.
    fn voice_scope(&self) -> crate::voice::Scope {
        match (self.thread_id(), self.project) {
            (Some(thread), _) => crate::voice::Scope::Thread(thread),
            (None, Some(project)) => crate::voice::Scope::Project(project),
            (None, None) => crate::voice::Scope::None,
        }
    }

    /// Dictation into this composer finished after Send was pressed.
    pub(crate) fn send_dictated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit(false, window, cx);
    }

    fn voice_target(&self, cx: &Context<Self>) -> crate::voice::Target {
        crate::voice::Target {
            field: crate::voice::Field::textarea(&self.input),
            composer: Some(cx.weak_entity()),
            scope: self.voice_scope(),
            raw: false,
        }
    }

    pub fn set_usage(&mut self, usage: Option<Usage>, cx: &mut Context<Self>) {
        if self.usage != usage {
            self.usage = usage;
            cx.notify();
        }
    }

    fn thread_id(&self) -> Option<ThreadId> {
        match self.target {
            DraftTarget::Thread(id) => Some(id),
            DraftTarget::Home | DraftTarget::Stash(_) => None,
        }
    }

    /// Moves keyboard focus into the composer's text field.
    pub fn focus(composer: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let input = composer.read(cx).input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Adds `markdown` (a quotation the reader is replying to) to the end of
    /// the draft, keeps what was already written (mentions stay tokens), and
    /// puts the caret after it with focus in the box. Used by the timeline's
    /// Reply and Quote.
    pub fn append_to_draft(composer: &Entity<Self>, markdown: &str, window: &mut Window, cx: &mut App) {
        composer.update(cx, |this, cx| {
            this.input.update(cx, |input, cx| {
                let draft = input.value();
                let kept = draft.trim_end().len();
                let text = if kept == 0 { format!("{markdown}

") } else { format!("

{markdown}

") };
                // Drop trailing blank space, then append after what stays.
                input.set_selected_range(kept..draft.len(), cx);
                input.replace(text, window, cx);
                input.focus(window, cx);
            });
            this.on_text_changed(cx);
        });
    }

    /// Puts a message back (a failed send): its text and attachments. What
    /// was typed since (the next draft, after a background send) stays,
    /// below it.
    pub fn restore(composer: &Entity<Self>, text: &str, attachments: Vec<Attachment>, window: &mut Window, cx: &mut App) {
        composer.update(cx, |this, cx| {
            for a in attachments {
                if !this.attachments.iter().any(|x| x.hash == a.hash) {
                    this.attachments.push(a);
                }
            }
            let typed = this.input.read(cx).value();
            let text = if typed.trim().is_empty() { text.to_owned() } else { format!("{text}\n\n{typed}") };
            this.replace_text(&text, window, cx);
        });
    }

    /// Sets the text, showing `@` mentions as tokens, caret at the end.
    fn replace_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.unresolved_chips.clear();
        let mut content = InputContent::new(text.to_owned());
        for range in trigger::mention_ranges(text) {
            let mention = &text[range.clone()];
            let token = mention_token(trigger::mention_path(mention), mention);
            if let Ok(next) = content.clone().with_token(range, token) {
                content = next;
            }
        }
        let content = tokens::with_model_chips(&content);
        self.input.update(cx, |input, cx| {
            input.set_value(content, window, cx);
            let end = input.value().len();
            input.set_selected_range(end..end, cx);
        });
        self.on_text_changed(cx);
    }

    // ── Editing ──────────────────────────────────────────────────────────

    /// Everything derived from the text, once per edit: the counts behind
    /// Send, the completion list, the draft timer.
    fn on_text_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        self.chars = text.chars().count();
        self.has_text = !text.trim().is_empty();
        if !self.recall.is_showing(&text) {
            self.recall.reset();
        }
        if self.attaching() == 0 {
            self.attach_error = None;
        }
        if settings::get(cx).composer.submit == SubmitKey::ModEnterMultiline {
            self.sync_enter_key(cx);
        }
        if std::mem::take(&mut self.chip_after_paste) {
            self.chip_pasted_mentions(cx);
        }
        self.update_completion(&text, cx);
        self.schedule_draft_save(cx);
        self.schedule_spell_check(cx);
        cx.notify();
    }

    fn update_completion(&mut self, text: &str, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let caret = input.cursor();
        let selection_empty = input.selected_range().is_empty();
        let in_token = input.tokens().iter().any(|t| t.range().start < caret && caret <= t.range().end);
        let trigger = trigger::active_trigger(text, caret).filter(|_| selection_empty && !in_token);
        // A code fence being opened offers languages.
        let markdown_editing = crate::prefs::get(cx).markdown_editing;
        let trigger = trigger.or_else(|| {
            let (query, range) = markdown::fence_at(text, caret).filter(|_| selection_empty && markdown_editing)?;
            Some(Trigger { kind: TriggerKind::Fence, range, query })
        });
        let Some(trigger) = trigger else {
            self.completion = None;
            self.dismissed = None;
            return;
        };
        if self.dismissed == Some(trigger.range.start) {
            self.completion = None;
            return;
        }
        self.dismissed = None;
        let previous = self.completion.take();
        let same_word = previous
            .as_ref()
            .is_some_and(|c| c.trigger.range.start == trigger.range.start && c.trigger.kind == trigger.kind);
        let searching = match trigger.kind {
            TriggerKind::Mention => self.search_files(&trigger.query, cx),
            TriggerKind::PullRequest => self.fetch_pull_requests(cx),
            _ => false,
        };
        let items = self.suggestions(&trigger, cx);
        let selected = if same_word { previous.map_or(0, |p| p.selected).min(items.len().saturating_sub(1)) } else { 0 };
        self.completion = Some(Completion { trigger, items, selected, searching });
    }

    /// The rows for a trigger from what is known now; file rows come from
    /// the last search until the next answer lands.
    fn suggestions(&self, trigger: &Trigger, cx: &App) -> Vec<Suggestion> {
        let state = self.app.read(cx).state();
        let query = trigger.query.as_str();
        // Skills hidden in Settings › Agents (and the thread's project).
        let project = self.thread_id().and_then(|t| state.threads.get(&t)).and_then(|t| t.project).or(self.project);
        let hidden = |c: &SlashCommand| state.agent_prefs.prefs.skill_hidden(project, &c.name);
        match trigger.kind {
            TriggerKind::Command => {
                let mut items: Vec<Suggestion> = menu::rank_builtins(query, self.thread_id().is_some(), self.compaction(cx))
                    .into_iter()
                    .map(Suggestion::Builtin)
                    .collect();
                if let Some(provider) = state.provider_for(&self.config) {
                    // Skills too, unless Settings › Composer keeps them under `$`.
                    let skills_here = crate::prefs::get(cx).skills_in_slash_menu;
                    let listed = menu::slash_menu_commands(provider, skills_here);
                    items.extend(
                        menu::rank_commands(query, &listed, menu::MAX_ROWS)
                            .into_iter()
                            .filter(|c| !Builtin::replaces(&c.name) && !hidden(c))
                            .map(Suggestion::Command),
                    );
                }
                // Plugins' slash commands expand to prompts when sent.
                let plugin_commands = crate::plugins::slash_commands(cx);
                items.extend(
                    menu::rank_commands(query, &plugin_commands, menu::MAX_ROWS)
                        .into_iter()
                        .filter(|c| !Builtin::replaces(&c.name))
                        .map(Suggestion::Command),
                );
                items.truncate(menu::MAX_ROWS);
                items
            }
            TriggerKind::PullRequest => {
                menu::rank_pull_requests(query, self.pull_requests.as_deref().unwrap_or_default(), menu::MAX_ROWS)
            }
            // A bare fence offers "no language" first, so Enter on it just
            // opens the block.
            TriggerKind::Fence => query
                .is_empty()
                .then_some("")
                .into_iter()
                .chain(markdown::rank_languages(query, menu::MAX_ROWS - 1))
                .map(Suggestion::Language)
                .collect(),
            TriggerKind::Skill => state
                .provider_for(&self.config)
                .map(|p| menu::rank_commands(query, &menu::skill_menu_commands(p), menu::MAX_ROWS))
                .unwrap_or_default()
                .into_iter()
                .filter(|c| !hidden(c))
                .map(Suggestion::Command)
                .collect(),
            TriggerKind::Mention => {
                let mut items: Vec<Suggestion> = self
                    .files
                    .iter()
                    .filter(|f| query.is_empty() || orbit_core::fuzzy::score_path(query, &f.path).is_some())
                    .take(menu::MAX_ROWS)
                    .cloned()
                    .map(Suggestion::File)
                    .collect();
                // The pull requests and issues this thread works on.
                if let Some(thread) = self.thread_id().and_then(|id| state.threads.get(&id)) {
                    items.extend(menu::rank_links(query, &thread.links, menu::MAX_LINK_ROWS));
                }
                let projects: HashMap<ProjectId, &str> = state.projects.iter().map(|p| (p.id, p.name.as_str())).collect();
                // This thread's side chats come first ("@" links one into the
                // message); other threads' side chats belong to them.
                let me = self.thread_id();
                let threads = state.threads.values().filter(|t| !t.archived && (!t.side || t.parent == me)).map(|t| {
                    let own_side = t.side && t.parent == me;
                    let title = if own_side && t.title.trim().is_empty() { "Side chat" } else { t.title.as_str() };
                    (t.id, title, t.project.and_then(|p| projects.get(&p).copied()), if own_side { u64::MAX } else { t.updated_ms })
                });
                items.extend(menu::rank_threads(query, threads, self.thread_id(), menu::MAX_THREAD_ROWS));
                // Other projects by name: their folder's full path.
                let open_path = self.workspace_project_path(cx);
                let projects = state.projects.iter().map(|p| (p.name.as_str(), p.path.as_str()));
                items.extend(menu::rank_projects(query, projects, open_path.as_deref(), menu::MAX_PROJECT_ROWS));
                // Models to hand work to, and the user's other machines.
                items.extend(menu::rank_models(query, &state.providers, menu::MAX_MODEL_ROWS));
                let app = self.app.read(cx);
                let active = app.active_entry().id.clone();
                let machines: Vec<(String, String, String)> = app
                    .hosts()
                    .hosts
                    .iter()
                    .filter(|h| h.id != active)
                    .map(|h| (h.id.clone(), h.label(), menu::machine_detail(h)))
                    .collect();
                items.extend(menu::rank_machines(
                    query,
                    machines.iter().map(|(id, name, detail)| (id.as_str(), name.as_str(), detail.as_str())),
                    menu::MAX_MACHINE_ROWS,
                ));
                items
            }
        }
    }

    /// The folder of the project this composer works in, which `@` lists
    /// files of already.
    fn workspace_project_path(&self, cx: &App) -> Option<String> {
        let state = self.app.read(cx).state();
        let project = self.pull_request_project(cx)?;
        state.projects.iter().find(|p| p.id == project).map(|p| p.path.clone())
    }

    /// The project `#` lists pull requests of: the thread's, or Home's pick.
    fn pull_request_project(&self, cx: &App) -> Option<ProjectId> {
        match self.thread_id() {
            Some(id) => self.app.read(cx).state().threads.get(&id).and_then(|t| t.project),
            None => self.project,
        }
    }

    /// Asks the host for the project's open pull requests, once per
    /// composer and after a short pause (the host serves a recent list
    /// from its cache). Returns whether the list is on its way.
    fn fetch_pull_requests(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pull_requests.is_some() || self.pull_request_fetch.is_some() {
            return self.pull_request_fetch.is_some();
        }
        let Some(project) = self.pull_request_project(cx) else {
            self.pull_request_note = Some("Pick a project to mention its pull requests.".into());
            return false;
        };
        self.pull_request_fetch = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            let Ok(task) = this.update(cx, |this, cx| {
                let command = Command::Forge(ForgeCommand::PullRequests { project, filter: PrFilter::Open, refresh: false });
                this.app.update(cx, |app, cx| app.call(command, cx))
            }) else {
                return;
            };
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.pull_request_fetch = None;
                match result {
                    Ok(Reply::Forge(ForgeReply::PullRequests(list))) => {
                        this.pull_request_note = None;
                        this.pull_requests = Some(list.items);
                    }
                    Ok(_) => this.pull_requests = Some(Vec::new()),
                    Err(err) => {
                        this.pull_request_note = Some(err.to_string().into());
                        this.pull_requests = Some(Vec::new());
                    }
                }
                let trigger = match this.completion.as_ref() {
                    Some(c) if c.trigger.kind == TriggerKind::PullRequest => c.trigger.clone(),
                    _ => return,
                };
                let items = this.suggestions(&trigger, cx);
                if let Some(completion) = this.completion.as_mut() {
                    completion.searching = false;
                    completion.selected = completion.selected.min(items.len().saturating_sub(1));
                    completion.items = items;
                }
                cx.notify();
            });
        }));
        true
    }

    /// Asks the host for files matching `query`. Returns whether a search
    /// was sent.
    fn search_files(&mut self, query: &str, cx: &mut Context<Self>) -> bool {
        let thread = self.thread_id();
        let project = if thread.is_some() { None } else { self.project };
        if thread.is_none() && project.is_none() {
            return false;
        }
        self.file_search += 1;
        let seq = self.file_search;
        let command =
            Command::SearchFiles { thread, project, query: query.to_owned(), limit: menu::MAX_ROWS as u32 };
        let task = self.app.update(cx, |app, cx| app.call(command, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.file_search {
                    return; // a newer search is on its way
                }
                if let Ok(Reply::Files(files)) = result {
                    this.files = files;
                }
                let trigger = match this.completion.as_ref() {
                    Some(c) if c.trigger.kind == TriggerKind::Mention => c.trigger.clone(),
                    _ => return,
                };
                let items = this.suggestions(&trigger, cx);
                if let Some(completion) = this.completion.as_mut() {
                    completion.searching = false;
                    completion.selected = completion.selected.min(items.len().saturating_sub(1));
                    completion.items = items;
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(completion) = self.completion.take() else { return };
        let Some(item) = completion.items.get(completion.selected).cloned() else { return };
        let range = completion.trigger.range.clone();
        let start = range.start;
        // A command word inserted whole stays closed: the menu would offer
        // it again, and Enter would insert it again instead of sending.
        let mut keep_closed = None;
        match item {
            Suggestion::File(file) => {
                let text = trigger::mention_text(&file.path);
                let token = mention_token(&file.path, &text);
                self.insert_token(range, token, window, cx);
            }
            Suggestion::Thread { id, title, .. } => {
                self.replace_range(range, "", window, cx);
                self.add_context(ContextChip::Thread { id, title }, window, cx);
            }
            Suggestion::Link(link) => {
                self.replace_range(range, "", window, cx);
                self.add_context(ContextChip::Link(link), window, cx);
            }
            // The folder's full path; where the thread works stays.
            Suggestion::Project { path, .. } => {
                let path = format!("{}/", path.trim_end_matches(['/', '\\']));
                let text = trigger::mention_text(&path);
                let token = mention_token(&path, &text);
                self.insert_token(range, token, window, cx);
            }
            Suggestion::Model { instance, slug, .. } => {
                let token = tokens::model_chip(&menu::model_mention(&instance, &slug));
                self.insert_token(range, token, window, cx);
            }
            Suggestion::Machine { name, detail, .. } => {
                self.replace_range(range, "", window, cx);
                self.add_context(ContextChip::Machine { name, detail }, window, cx);
            }
            Suggestion::Language(language) => {
                let text = self.input.read(cx).value();
                let edit = markdown::fence_for(&text[range.clone()], language, range.start);
                self.apply_edit(edit, window, cx);
            }
            Suggestion::Command(command) if completion.trigger.kind == TriggerKind::Command => {
                self.replace_range(range, &format!("/{} ", command.name), window, cx);
            }
            Suggestion::Command(command) => {
                let text = self.skill_text(&command.name, range.start == 0);
                let token = InlineToken::new(format!("skill:{}", command.name), text).with_label(command.name.clone());
                self.insert_token(range, token, window, cx);
            }
            Suggestion::Builtin(builtin) => {
                self.replace_range(range, "", window, cx);
                match builtin {
                    Builtin::Model => self.open_model_picker(window, cx),
                    Builtin::Plan => {
                        let plan = self.config.mode != Mode::Plan;
                        self.update_config(|c| c.mode = if plan { Mode::Plan } else { Mode::Build }, cx);
                    }
                    Builtin::Clear => {
                        if let Some(thread) = self.thread_id() {
                            self.app.update(cx, |app, cx| app.run(Command::NewSession { thread }, window, cx));
                        }
                    }
                    // The question follows; sending starts the side chat.
                    Builtin::Side => self.input.update(cx, |input, cx| input.insert("/side ", window, cx)),
                    // Sent as typed; the agent, or its adapter, compacts ("Compacting…").
                    Builtin::Compact => {
                        let text = menu::compact_text(self.compaction(cx));
                        self.input.update(cx, |input, cx| input.insert(text, window, cx));
                        if !text.ends_with(' ') {
                            keep_closed = Some(start);
                        }
                    }
                    Builtin::UsageLimits => window.dispatch_action(Box::new(crate::usage::GoUsage), cx),
                }
            }
        }
        self.dismissed = keep_closed;
        self.on_text_changed(cx);
    }

    /// Replaces `range` with a token and a space after it.
    fn insert_token(&mut self, range: std::ops::Range<usize>, token: InlineToken, window: &mut Window, cx: &mut Context<Self>) {
        let plain = token.text().to_string();
        // Picked from this draft's own list: it resolves.
        self.unresolved_chips.remove(token.id());
        self.input.update(cx, |input, cx| {
            if input.replace_range_with_token(range.clone(), token, window, cx).is_ok() {
                input.insert(" ", window, cx);
            } else {
                input.set_selected_range(range, cx);
                input.replace(format!("{plain} "), window, cx);
            }
        });
    }

    /// How a skill is written for the current agent: Codex reads `$name`
    /// anywhere; Claude Code runs `/name` when it opens the message.
    fn skill_text(&self, name: &str, at_start: bool) -> String {
        match self.config.provider {
            ProviderKind::Codex => format!("${name}"),
            _ if at_start => format!("/{name}"),
            _ => format!("the /{name} skill"),
        }
    }

    fn replace_range(&mut self, range: std::ops::Range<usize>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_selected_range(range, cx);
            input.replace(text.to_owned(), window, cx);
        });
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(c) = self.completion.as_mut()
            && !c.items.is_empty()
        {
            let len = c.items.len() as isize;
            c.selected = (c.selected as isize + delta).rem_euclid(len) as usize;
            cx.notify();
        }
    }

    fn has_menu(&self) -> bool {
        self.completion.as_ref().is_some_and(|c| !c.items.is_empty())
    }

    fn input_focused(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    // ── Keys ─────────────────────────────────────────────────────────────

    fn on_move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        if !self.input_focused(window, cx) {
            return;
        }
        if self.has_menu() {
            self.move_selection(-1, cx);
            cx.stop_propagation();
            return;
        }
        let text = self.input.read(cx).value();
        if !text.trim().is_empty() && !self.recall.is_showing(&text) {
            return;
        }
        let entries = self.history_entries(cx);
        if let Some(prompt) = self.recall.older(move || entries).map(str::to_owned) {
            self.show_recalled(&prompt, window, cx);
            cx.stop_propagation();
        } else if self.page_older_prompts(cx) {
            // Past the oldest prompt loaded: the walk goes on once the
            // earlier turns are in (`continue_recall`).
            cx.stop_propagation();
        }
    }

    /// Asks for a page of earlier turns, for prompts older than the ones
    /// loaded (a thread opens on its newest turns). Returns whether there
    /// are earlier turns to wait for.
    fn page_older_prompts(&mut self, cx: &mut Context<Self>) -> bool {
        let DraftTarget::Thread(thread) = self.target else { return false };
        let state = self.app.read(cx).state();
        if state.timeline(thread).and_then(|t| t.earlier()).is_none() {
            return false;
        }
        if self.recall_paging {
            return true;
        }
        self.recall_paging = true;
        // The thread view may be paging already; its page serves us too.
        if !state.paging_earlier(thread) {
            let task = self.app.update(cx, |app, cx| app.load_earlier(thread, Reach::Page, cx));
            cx.spawn(async move |this, cx| {
                if task.await.is_err() {
                    let _ = this.update(cx, |this, _| this.recall_paging = false);
                }
            })
            .detach();
        }
        true
    }

    /// Earlier turns came in while Up was waiting for them: step back to
    /// the next older prompt, unless something was typed meanwhile or the
    /// composer was left. A page with no prompts asks for the next one.
    fn continue_recall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.recall_paging) || !self.input_focused(window, cx) {
            return;
        }
        let text = self.input.read(cx).value();
        let walking = self.recall.is_showing(&text);
        if !walking && !text.trim().is_empty() {
            return;
        }
        let entries = self.history_entries(cx);
        if walking {
            self.recall.take_older(entries.clone());
        }
        match self.recall.older(move || entries).map(str::to_owned) {
            Some(prompt) => self.show_recalled(&prompt, window, cx),
            None => {
                self.page_older_prompts(cx);
            }
        }
    }

    fn on_move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if !self.input_focused(window, cx) {
            return;
        }
        if self.has_menu() {
            self.move_selection(1, cx);
            cx.stop_propagation();
            return;
        }
        let text = self.input.read(cx).value();
        if !self.recall.is_showing(&text) {
            return;
        }
        if let Some(prompt) = self.recall.newer().map(str::to_owned) {
            self.show_recalled(&prompt, window, cx);
            cx.stop_propagation();
        }
    }

    fn show_recalled(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Showing a recalled prompt is not an edit: keep the walk going.
        let mut recall = std::mem::take(&mut self.recall);
        self.replace_text(prompt, window, cx);
        std::mem::swap(&mut self.recall, &mut recall);
    }

    /// Prompts to recall, oldest first: this thread's messages, or on Home
    /// everything sent in this session.
    fn history_entries(&self, cx: &App) -> Vec<String> {
        match self.target {
            DraftTarget::Home | DraftTarget::Stash(_) => history::session_prompts(cx),
            DraftTarget::Thread(id) => self
                .app
                .read(cx)
                .state()
                .timeline(id)
                .map(|t| {
                    t.items()
                        .iter()
                        .filter_map(|i| match &i.body {
                            ItemBody::User(m) if i.status == ItemStatus::Done => Some(m.text.clone()),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    fn on_enter_action(&mut self, action: &InputEnter, window: &mut Window, cx: &mut Context<Self>) {
        if !self.input_focused(window, cx) {
            return;
        }
        if self.has_menu() {
            self.accept_completion(window, cx);
            cx.stop_propagation();
            return;
        }
        // A new line (not a send) in Markdown: lists continue, code indents.
        let text = self.input.read(cx).value();
        let submit = settings::get(cx).composer.submit;
        let new_line = !action.secondary && (action.shift || send::needs_modifier(submit, &text));
        if new_line && self.markdown_edit(markdown::on_newline, window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_tab(&mut self, _: &IndentInline, window: &mut Window, cx: &mut Context<Self>) {
        if !self.input_focused(window, cx) {
            return;
        }
        if self.has_menu() {
            self.accept_completion(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.accept_suggestion(window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.markdown_edit(|text, caret| markdown::on_tab(text, caret, false), window, cx) {
            cx.stop_propagation();
        }
    }

    fn on_outdent(&mut self, _: &OutdentInline, window: &mut Window, cx: &mut Context<Self>) {
        if self.input_focused(window, cx) && self.markdown_edit(|text, caret| markdown::on_tab(text, caret, true), window, cx)
        {
            cx.stop_propagation();
        }
    }

    fn on_backspace(&mut self, _: &InputBackspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.input_focused(window, cx) && self.markdown_edit(markdown::on_backspace, window, cx) {
            cx.stop_propagation();
        }
    }

    /// Runs a Markdown helper at the caret (nothing selected, Markdown
    /// editing on) and applies what it returns. Returns whether it did
    /// something, so the key's own action should not run.
    fn markdown_edit(
        &mut self,
        helper: impl FnOnce(&str, usize) -> Option<markdown::Edit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !crate::prefs::get(cx).markdown_editing {
            return false;
        }
        let input = self.input.read(cx);
        if !input.selected_range().is_empty() {
            return false;
        }
        let text = input.value();
        let Some(edit) = helper(&text, input.cursor()) else { return false };
        self.apply_edit(edit, window, cx);
        true
    }

    /// The selection, when Markdown editing is on and it holds no chip: what
    /// the formatting keys and wrap-on-type work on.
    fn plain_selection(&self, cx: &App) -> Option<std::ops::Range<usize>> {
        if !crate::prefs::get(cx).markdown_editing {
            return None;
        }
        let input = self.input.read(cx);
        let selection = input.selected_range();
        let has_chip = input.tokens().iter().any(|t| t.range().start < selection.end && selection.start < t.range().end);
        (!selection.is_empty() && !has_chip).then_some(selection)
    }

    fn apply_wrap(&mut self, wrap: markdown::Wrap, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_selected_range(wrap.range, cx);
            input.replace(wrap.text, window, cx);
            input.set_selected_range(wrap.select, cx);
        });
        self.on_text_changed(cx);
    }

    /// A formatting key: toggles the style on the selection; with nothing
    /// selected the key goes on to its other use.
    fn toggle_mark(&mut self, mark: markdown::Mark, window: &mut Window, cx: &mut Context<Self>) {
        let wrap = self
            .plain_selection(cx)
            .filter(|_| self.input_focused(window, cx))
            .and_then(|selection| markdown::toggle_mark(&self.input.read(cx).value(), selection, mark));
        match wrap {
            Some(wrap) => self.apply_wrap(wrap, window, cx),
            None => cx.propagate(),
        }
    }

    fn on_toggle_bold(&mut self, _: &ToggleBold, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_mark(markdown::Mark::Bold, window, cx);
    }

    fn on_toggle_italic(&mut self, _: &ToggleItalic, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_mark(markdown::Mark::Italic, window, cx);
    }

    fn on_toggle_strike(&mut self, _: &ToggleStrike, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_mark(markdown::Mark::Strike, window, cx);
    }

    fn on_toggle_code(&mut self, _: &ToggleCode, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_mark(markdown::Mark::Code, window, cx);
    }

    /// Typing a bracket, quote or emphasis marker over selected text wraps
    /// it instead of replacing it.
    fn on_key_down_capture(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.function || !self.input_focused(window, cx) {
            return;
        }
        let Some(typed) = event.keystroke.key_char.as_deref().and_then(|k| {
            let mut chars = k.chars();
            chars.next().filter(|_| chars.next().is_none())
        }) else {
            return;
        };
        let Some(selection) = self.plain_selection(cx) else { return };
        let Some(wrap) = markdown::surround(&self.input.read(cx).value(), selection, typed) else { return };
        self.apply_wrap(wrap, window, cx);
        cx.stop_propagation();
    }

    fn apply_edit(&mut self, edit: markdown::Edit, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_selected_range(edit.range, cx);
            input.replace(edit.text, window, cx);
            input.set_selected_range(edit.caret..edit.caret, cx);
        });
        self.on_text_changed(cx);
    }

    fn on_escape(&mut self, _: &InputEscape, window: &mut Window, cx: &mut Context<Self>) {
        if !self.input_focused(window, cx) {
            return;
        }
        // Escape cancels dictation into this composer first.
        if crate::voice::pill_for(self.input.entity_id(), cx).is_some_and(|d| d.read(cx).is_running(cx)) {
            crate::voice::cancel(cx);
            cx.stop_propagation();
            return;
        }
        if let Some(start) = dismiss_completion(&mut self.completion) {
            self.dismissed = Some(start);
            cx.stop_propagation();
            cx.notify();
        } else if self.stash_open {
            self.stash_open = false;
            cx.stop_propagation();
            cx.notify();
        } else if self.suggestion.is_some() && !self.has_text {
            self.drop_suggestion(cx);
            cx.stop_propagation();
        }
    }

    fn on_paste_as_text(&mut self, _: &PasteAsText, window: &mut Window, cx: &mut Context<Self>) {
        if self.input_focused(window, cx) {
            self.paste_as_text(window, cx);
        }
    }

    fn on_edit_last_queued(&mut self, _: &EditLastQueued, window: &mut Window, cx: &mut Context<Self>) {
        if !self.input_focused(window, cx) || !self.edit_last_queued(window, cx) {
            cx.propagate();
        }
    }

    fn on_cycle_effort(&mut self, _: &CycleEffort, _: &mut Window, cx: &mut Context<Self>) {
        self.cycle_effort(cx);
    }

    fn on_increase_effort(&mut self, _: &IncreaseEffort, _: &mut Window, cx: &mut Context<Self>) {
        self.step_effort(1, false, cx);
    }

    fn on_decrease_effort(&mut self, _: &DecreaseEffort, _: &mut Window, cx: &mut Context<Self>) {
        self.step_effort(-1, false, cx);
    }

    fn on_open_model_picker(&mut self, _: &OpenModelPicker, window: &mut Window, cx: &mut Context<Self>) {
        self.open_model_picker(window, cx);
    }

    /// Closes every popup but `opening`, before it opens.
    fn close_popups_for(&mut self, opening: Popup, cx: &mut Context<Self>) {
        for popup in opening.others() {
            match popup {
                Popup::Completion => {
                    if let Some(start) = dismiss_completion(&mut self.completion) {
                        self.dismissed = Some(start);
                    }
                }
                Popup::ModelPicker => self.model_picker.open = false,
                Popup::Stash => self.stash_open = false,
            }
        }
        cx.notify();
    }

    fn drop_thread(&mut self, dragged: &DraggedThread, window: &mut Window, cx: &mut Context<Self>) {
        if Some(dragged.id) == self.thread_id() {
            return; // the agent has its own conversation already
        }
        let chip = ContextChip::Thread { id: dragged.id, title: dragged.title.to_string() };
        self.add_context(chip, window, cx);
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn on_stash(&mut self, _: &StashPrompt, window: &mut Window, cx: &mut Context<Self>) {
        self.stash_or_restore(window, cx);
    }

    fn on_press_enter(&mut self, shift: bool, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        let submit = settings::get(cx).composer.submit;
        let text = self.input.read(cx).value();
        match send::on_enter(submit, &text, shift, secondary, self.thread_id().is_none()) {
            Some(send::Intent::Send) => self.submit(false, window, cx),
            Some(send::Intent::Alternate) => self.submit(true, window, cx),
            Some(send::Intent::Background) => self.submit_background(window, cx),
            None => {} // a new line
        }
    }

    /// The alternate send key: the other follow-up while a turn runs. With
    /// nothing typed it sends the oldest queued message now.
    fn on_send_alternate(&mut self, _: &SendAlternate, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_text || !self.attachments.is_empty() {
            self.submit(true, window, cx);
        } else {
            self.steer_oldest_queued(window, cx);
        }
    }

    /// Why Send is unavailable right now, if it is.
    fn blocker(&self, cx: &App) -> Option<String> {
        let app = self.app.read(cx);
        let state = app.state();
        if let Some(orbit_net::ConnectionStatus::Disconnected { .. }) = app.connection() {
            return Some("Offline. Your message is kept; send it once reconnected.".into());
        }
        if let Some(thread) = self.thread_id().and_then(|id| state.threads.get(&id))
            && thread.archived
        {
            return Some("This thread is archived. Unarchive it to continue.".into());
        }
        if let Some((name, banner::AgentTrouble::Missing)) = banner::trouble_for(&state.providers, &self.config) {
            return Some(format!("{name} isn’t on this computer. Pick another agent."));
        }
        if let Some(provider) = state.provider_for(&self.config) {
            let checking = provider.message.as_deref() == Some("Checking…");
            if !provider.installed && !checking {
                return Some(format!("{} isn’t installed. Pick another agent.", provider.display_name()));
            }
            if provider.signed_in == Some(false) {
                return Some(format!("Sign in to {} first.", provider.display_name()));
            }
        }
        if self.attaching() > 0 {
            return Some(match self.attaching() {
                1 => "Storing 1 attachment…".into(),
                n => format!("Storing {n} attachments…"),
            });
        }
        if self.chars > MAX_MESSAGE_CHARS {
            return Some(format!("{} characters over the limit", group_digits((self.chars - MAX_MESSAGE_CHARS) as u64)));
        }
        if self.attachments.len() > MAX_ATTACHMENTS {
            return Some(format!("Remove some attachments: a message carries up to {MAX_ATTACHMENTS}."));
        }
        None
    }

    /// The message as it would be sent now, taken out of the composer: its
    /// text (a plugin's slash command expanded) and attachments. `None`
    /// when it cannot go yet, with a note saying why where one helps.
    fn take_message(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(String, Vec<Attachment>)> {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::notification::Notification;
        if self.has_menu() {
            return None;
        }
        // Dictating into this composer: send once the transcript is in.
        if crate::voice::send_after_transcript(self.input.entity_id(), cx) {
            return None;
        }
        // A comment still open on a citation chip goes with the message.
        self.commit_citation_edit(cx);
        let text = self.input.read(cx).value().trim().to_owned();
        if text.is_empty() && self.attachments.is_empty() {
            return None;
        }
        // A plugin's slash command becomes its prompt.
        let text = crate::plugins::expand_slash(&text, cx).unwrap_or(text);
        if let Some(reason) = self.blocker(cx) {
            if self.attaching() == 0 {
                window.push_notification(Notification::warning(reason), cx);
            }
            return None;
        }
        if let Err(reason) = validate_message(&text, &self.attachments) {
            window.push_notification(Notification::warning(reason), cx);
            return None;
        }
        history::remember(&text, cx);
        self.recall.reset();
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        let attachments = std::mem::take(&mut self.attachments);
        self.completion = None;
        self.on_text_changed(cx);
        self.clear_draft(cx);
        Some((text, attachments))
    }

    /// Sends the message. While a turn runs it is queued or steers the turn
    /// as the follow-up setting says; `alternate` does the opposite. While
    /// an approval waits, the send key declines it with the message as the
    /// reason.
    fn submit(&mut self, alternate: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !alternate && self.attachments.is_empty() && self.pending_approval(cx).is_some() {
            self.deny_with_feedback(window, cx);
            return;
        }
        let Some((text, attachments)) = self.take_message(window, cx) else { return };
        let steer_by_default = settings::get(cx).composer.follow_up == FollowUp::Steer;
        let steer = self.running && (steer_by_default != alternate);
        cx.emit(ComposerEvent::Submit { text, attachments, steer, background: false });
        cx.notify();
    }

    /// Home: starts the thread without opening it; the composer is a fresh
    /// draft with the same agent and workspace choices.
    pub(super) fn submit_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread_id().is_some() {
            return;
        }
        let Some((text, attachments)) = self.take_message(window, cx) else { return };
        cx.emit(ComposerEvent::Submit { text, attachments, steer: false, background: true });
        cx.notify();
    }

    /// The approval (or plan) the thread waits on, which a typed reply
    /// declines with that reply as the reason. Questions have their own
    /// panel and are answered there.
    pub(super) fn pending_approval(&self, cx: &App) -> Option<RequestId> {
        let thread = self.app.read(cx).state().threads.get(&self.thread_id()?)?;
        thread
            .pending
            .iter()
            .find(|p| {
                let class = ui::RequestClass::of(&p.request.kind);
                class.is_approval() || class == ui::RequestClass::Plan
            })
            .map(|p| p.request.id)
    }

    /// Declines the pending approval with what is typed, which the agent
    /// reads as why, and clears the composer.
    pub(super) fn deny_with_feedback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(thread), Some(request)) = (self.thread_id(), self.pending_approval(cx)) else { return };
        // A completion being picked, or dictation still arriving (it
        // declines once the transcript is in), as for a message.
        if self.has_menu() || crate::voice::send_after_transcript(self.input.entity_id(), cx) {
            return;
        }
        let feedback = self.input.read(cx).value().trim().to_owned();
        if feedback.is_empty() {
            return;
        }
        history::remember(&feedback, cx);
        self.recall.reset();
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.completion = None;
        self.on_text_changed(cx);
        self.clear_draft(cx);
        let decision = Decision::Deny { feedback };
        self.app.update(cx, |app, cx| app.run(Command::Resolve { thread, request, decision }, window, cx));
    }

    fn update_config(&mut self, f: impl FnOnce(&mut ThreadConfig), cx: &mut Context<Self>) {
        let mut config = self.config.clone();
        f(&mut config);
        if config != self.config {
            self.config = config.clone();
            cx.emit(ComposerEvent::ConfigChanged(config));
            cx.notify();
        }
    }

    // ── Rendering ────────────────────────────────────────────────────────

    fn render_completion(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let completion = self.completion.as_ref()?;
        let theme = cx.theme().clone();
        let empty_note: Option<SharedString> = if completion.items.is_empty() {
            Some(match completion.trigger.kind {
                TriggerKind::Mention if completion.searching && self.files.is_empty() => "Finding files…".into(),
                TriggerKind::Mention if self.thread_id().is_none() && self.project.is_none() => {
                    "Pick a project to mention its files.".into()
                }
                TriggerKind::Mention => {
                    format!("No files, pull requests or threads match “{}”", completion.trigger.query).into()
                }
                TriggerKind::Skill => match self.app.read(cx).state().provider_for(&self.config) {
                    Some(p) if p.slash_commands.is_empty() => {
                        format!("{} hasn’t reported any skills yet.", p.display_name()).into()
                    }
                    _ => format!("No skills match “{}”", completion.trigger.query).into(),
                },
                TriggerKind::Command => return None,
                TriggerKind::PullRequest if completion.searching => "Finding pull requests…".into(),
                TriggerKind::PullRequest => match &self.pull_request_note {
                    Some(note) => note.clone(),
                    None if completion.trigger.query.is_empty() => "No open pull requests".into(),
                    None => format!("No open pull request matches “{}”", completion.trigger.query).into(),
                },
                TriggerKind::Fence => {
                    format!("No language matches “{}”; Esc keeps what you typed", completion.trigger.query).into()
                }
            })
        } else {
            None
        };
        let selected = completion.selected;
        let mut list = v_flex().gap_0p5();
        let mut previous_section: Option<&'static str> = None;
        for (ix, item) in completion.items.iter().enumerate() {
            let section = match item {
                Suggestion::File(_) => "Files",
                Suggestion::Thread { .. } => "Threads",
                Suggestion::Link(_) => "Pull requests and issues",
                Suggestion::Command(_) | Suggestion::Builtin(_) => "Commands",
                Suggestion::Language(_) => "Languages",
                Suggestion::Project { .. } => "Projects",
                Suggestion::Model { .. } => "Models",
                Suggestion::Machine { .. } => "Machines",
            };
            if completion.trigger.kind == TriggerKind::Mention && previous_section != Some(section) {
                list = list.child(
                    div()
                        .px_2()
                        .pt_1()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(section),
                );
            }
            previous_section = Some(section);
            list = list.child(self.render_suggestion(ix, item, ix == selected, &completion.trigger, cx));
        }
        let has_items = !completion.items.is_empty();
        Some(
            v_flex()
                .id("composer-completion")
                .mb_1()
                .p_1()
                .max_h(rems(22.))
                .overflow_y_scroll()
                .map(|el| crate::ui::floating(el, cx))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .child(list)
                .when_some(empty_note, |el, note| {
                    el.child(
                        h_flex()
                            .px_2()
                            .py_1p5()
                            .gap_2()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .when(completion.searching, |el| el.child(Spinner::new().xsmall()))
                            .child(note),
                    )
                })
                .when(has_items, |el| {
                    el.child(
                        div()
                            .px_2()
                            .pt_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("↑↓ to choose · Enter or Tab to insert · Esc to close"),
                    )
                }),
        )
    }

    /// How this composer's agent compacts on `/compact`.
    fn compaction(&self, cx: &App) -> menu::Compaction {
        let state = self.app.read(cx).state();
        let listed = state.provider_for(&self.config).map(|p| p.slash_commands.as_slice()).unwrap_or_default();
        orbit_core::provider::compaction(self.config.provider, listed)
    }

    fn render_suggestion(
        &self,
        ix: usize,
        item: &Suggestion,
        selected: bool,
        trigger: &Trigger,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let highlight =
            HighlightStyle { color: Some(theme.primary), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
        let query = trigger.query.as_str();
        let muted = theme.muted_foreground;
        let row = h_flex()
            .id(SharedString::from(format!("suggestion-{ix}")))
            .px_2()
            .py_1()
            .gap_2()
            // Concentric with the list's floating corners, one step in.
            .rounded(theme.radius_lg)
            .text_sm()
            .cursor_default()
            .when(selected, |el| el.bg(theme.accent).text_color(theme.accent_foreground))
            .when(!selected, |el| el.hover(|s| s.bg(theme.muted)))
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(c) = this.completion.as_mut() {
                    c.selected = ix;
                }
                this.accept_completion(window, cx);
            }));
        match item {
            Suggestion::File(file) => {
                let (name, folder) = menu::split_path(&file.path);
                let positions = orbit_core::fuzzy::find_path(query, &file.path).map(|m| m.positions).unwrap_or_default();
                let name_start = file.path.len() - name.len();
                let marks: Vec<(std::ops::Range<usize>, HighlightStyle)> = positions
                    .iter()
                    .filter(|&&p| p >= name_start)
                    .map(|&p| (p - name_start..char_end(&file.path, p) - name_start, highlight))
                    .collect();
                row.child(Icon::new(if file.is_dir { IconName::Folder } else { IconName::File }).xsmall().text_color(muted))
                    .child(div().flex_none().child(StyledText::new(name.to_owned()).with_highlights(marks)))
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(folder.to_owned()))
            }
            Suggestion::Link(link) => row
                .child(
                    Icon::new(if link.kind == LinkKind::PullRequest { Lucide::GitPullRequest } else { Lucide::CircleDot })
                        .xsmall()
                        .text_color(muted),
                )
                .child(div().flex_none().text_color(muted).child(link.key.clone()))
                .child(div().flex_1().min_w_0().truncate().child(link.title.clone())),
            Suggestion::Thread { title, project, .. } => row
                .child(Icon::new(Lucide::MessageSquare).xsmall().text_color(muted))
                .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                .when_some(project.clone(), |el, p| el.child(div().text_xs().text_color(muted).child(p))),
            Suggestion::Command(command) => {
                let skill = trigger.kind == TriggerKind::Skill;
                row.child(Icon::new(if skill { Lucide::Sparkles } else { Lucide::Command }).xsmall().text_color(muted))
                    .child(
                        div()
                            .flex_none()
                            .font_family(theme.mono_font_family.clone())
                            .child(format!("{}{}", if skill { "$" } else { "/" }, command.name)),
                    )
                    .when(!command.argument_hint.is_empty(), |el| {
                        el.child(div().flex_none().text_xs().text_color(muted).child(command.argument_hint.clone()))
                    })
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(command.description.clone()))
            }
            Suggestion::Language(language) => row
                .child(Icon::new(Lucide::SquareCode).xsmall().text_color(muted))
                .when(language.is_empty(), |el| el.child(div().flex_1().child("No language")))
                .when(!language.is_empty(), |el| {
                    el.child(div().flex_1().font_family(theme.mono_font_family.clone()).child(*language))
                }),
            Suggestion::Builtin(builtin) => row
                .child(Icon::new(Lucide::Orbit).xsmall().text_color(muted))
                .child(div().flex_none().font_family(theme.mono_font_family.clone()).child(format!("/{}", builtin.name())))
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(builtin.description(self.compaction(cx)))),
            Suggestion::Project { name, path } => row
                .child(Icon::new(Lucide::FolderGit2).xsmall().text_color(muted))
                .child(div().flex_none().child(name.clone()))
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(path.clone())),
            Suggestion::Model { name, agent, .. } => row
                .child(Icon::new(Lucide::Bot).xsmall().text_color(muted))
                .child(div().flex_none().child(name.clone()))
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(agent.clone())),
            Suggestion::Machine { name, detail, .. } => row
                .child(Icon::new(Lucide::Server).xsmall().text_color(muted))
                .child(div().flex_none().child(name.clone()))
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(detail.clone())),
        }
    }

    fn render_plan_toggle(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.app.read(cx).state();
        let provider = state.provider_for(&self.config);
        let supports_plan = provider.is_none_or(|p| p.modes.is_empty() || p.modes.iter().any(|m| m.mode == Mode::Plan));
        if !supports_plan {
            // Said, not hidden: the agent has no plan mode.
            let agent = provider.map(|p| p.display_name().to_owned()).unwrap_or_default();
            return Some(
                Toggle::new("plan-mode")
                    .small()
                    .icon(Icon::new(Lucide::ListTodo))
                    .label(t!("composer.plan"))
                    .tooltip(access::no_plan_note(&agent))
                    .checked(false)
                    .disabled(true)
                    .into_any_element(),
            );
        }
        let planning = self.config.mode == Mode::Plan;
        Some(
            Toggle::new("plan-mode")
                .small()
                // The kit's small toggle has no gap between icon and label
                // and a tighter inset than a small button: give it the
                // button's, so Plan and Race beside it read as one set.
                .px_2()
                .gap_1()
                .icon(Icon::new(Lucide::ListTodo).small())
                .label(t!("composer.plan"))
                .tooltip(t!("composer.plan.tooltip"))
                .checked(planning)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let checked = *checked;
                    this.update_config(|c| c.mode = if checked { Mode::Plan } else { Mode::Build }, cx)
                }))
                .into_any_element(),
        )
    }

    /// Workspace, branch and access: chosen once, read often. They sit
    /// under the box, quiet, out of the way of writing.
    ///
    /// The row shares the box's spines: its padding is the box's, plus a
    /// transparent hairline where the box draws its border, and every item
    /// has an extra-small button's frame (static labels included), pulled
    /// out by that frame's inset. So the first icon sits under the text of
    /// the box and the access label ends over Send's edge, on Home (a
    /// workspace menu) and in a thread (plain labels) alike.
    fn render_context_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // A static label in a button's frame, so it lines up with one.
        let label = |icon: Icon, text: String| h_flex().h_5().px_1().gap_1().child(icon.xsmall()).child(text);
        h_flex()
            .px_3()
            .border_x_1()
            .border_color(transparent_black())
            .pt_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .mx_neg_1()
                    .gap_2()
                    .map(|el| match (self.workspace_picker.clone(), self.context.clone()) {
                        (Some(picker), _) => el.child(picker),
                        (None, Some(text)) => el.child(label(Icon::new(IconName::Folder), text)),
                        (None, None) => el,
                    })
                    .when_some(self.branch.clone(), |el, branch| el.child(label(Icon::new(Lucide::GitBranch), branch)))
                    .child(div().flex_1())
                    // The ring appears once the agent has reported a context
                    // size; before the first reply it would be an empty dash.
                    .when_some(self.usage.filter(|u| u.context_fill().is_some()), |el, usage| {
                        el.child(ui::ContextMeter::new("composer-meter", usage))
                    })
                    .child(self.render_access(cx)),
            )
    }

    /// Takes an attachment off the draft.
    fn remove_attachment(&mut self, hash: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.attachments.retain(|a| a.hash != hash);
        if self.editing_citation(hash) {
            self.citation_edit = None;
        }
        self.schedule_draft_save(cx);
        self.refocus_after_removal(window, cx);
        cx.notify();
    }

    /// The Remove button that had focus is gone with its attachment: the
    /// caret goes back to the message, so typing goes on where it was.
    fn refocus_after_removal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn render_attachments(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.attachments.is_empty() && self.pending.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let mut row = h_flex().flex_wrap().items_center().gap_2().mb_2();
        for attachment in &self.attachments {
            let hash = attachment.hash.clone();
            let remove = cx.listener({
                let hash = hash.clone();
                move |this: &mut Self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>| {
                    this.remove_attachment(&hash, window, cx)
                }
            });
            // Pictures are tiles; click one to see it whole.
            if let Some(image) = self.thumbnails.get(&hash) {
                let annotate = cx.listener({
                    let hash = hash.clone();
                    move |this: &mut Self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>| {
                        this.annotate(hash.clone(), window, cx)
                    }
                });
                row = row.child(image_tile(&hash, &attachment.name, attachment.size, image.clone(), remove, annotate, &theme));
                continue;
            }
            let kind = attach::context_kind(&attachment.mime);
            let description: SharedString = match (kind, self.pasted.get(&hash)) {
                (Some(_), Some(text)) => {
                    format!("{} lines · {}", group_digits(text.lines().count() as u64), attach::size_label(attachment.size))
                        .into()
                }
                (Some(kind), None) => kind.label().into(),
                (None, _) => attach::size_label(attachment.size).into(),
            };
            let mut chip = AttachmentChip::new()
                .id(SharedString::from(format!("att-{hash}")))
                .small()
                .content(
                    AttachmentContent::new()
                        .title(AttachmentTitle::new(match kind {
                            Some(kind) => attach::context_title(&attachment.name, kind).to_owned(),
                            None => attachment.name.clone(),
                        }))
                        .description(AttachmentDescription::new(description)),
                )
                .on_remove(remove);
            if let Some(kind) = kind {
                chip = chip.tooltip(kind.tooltip());
            }
            // A citation leads back to the reply it quotes; any other chip
            // previews what will be sent.
            if let Some((_, item)) = attach::citation_target(&attachment.mime) {
                chip = chip.on_click(cx.listener(move |_, _, _, cx| cx.emit(ComposerEvent::RevealItem(item))));
            } else {
                let (app, open) = (self.app.clone(), attachment.clone());
                let title: SharedString = match kind {
                    Some(kind) => format!("{} · {}", kind.label(), attach::context_title(&attachment.name, kind)).into(),
                    None => attachment.name.clone().into(),
                };
                chip = chip.on_click(move |_, window, cx| crate::files::preview::dialog::open(&app, open.clone(), title.clone(), window, cx));
            }
            if kind == Some(attach::ContextKind::Citation) {
                let hash = hash.clone();
                let label = if self.editing_citation(&hash) { "Editing comment" } else { "Comment" };
                chip = chip.actions(
                    AttachmentActions::new().child(
                        Button::new(SharedString::from(format!("comment-{hash}")))
                            .ghost()
                            .xsmall()
                            .label(label)
                            .tooltip(t!("composer.quote.edit"))
                            .on_click(cx.listener(move |this, _, window, cx| this.edit_citation(hash.clone(), window, cx))),
                    ),
                );
            } else if self.pasted.contains_key(&hash) {
                let hash = hash.clone();
                chip = chip.actions(
                    AttachmentActions::new().child(
                        Button::new(SharedString::from(format!("inline-{hash}")))
                            .ghost()
                            .xsmall()
                            .label(t!("composer.quote.insert"))
                            .on_click(cx.listener(move |this, _, window, cx| this.inline_pasted(&hash, window, cx))),
                    ),
                );
            }
            row = row.child(chip);
        }
        // Each attachment on its way: what is happening to it, or why it
        // failed, with Retry and Remove.
        for pending in &self.pending {
            let id = pending.id;
            let failed = matches!(pending.stage, attach::Stage::Failed(_));
            let mut chip = AttachmentChip::new()
                .id(SharedString::from(format!("att-pending-{id}")))
                .small()
                .status(if failed { AttachmentStatus::Failed } else { AttachmentStatus::Uploading })
                .content(
                    AttachmentContent::new()
                        .title(AttachmentTitle::new(pending.name.clone()))
                        .description(AttachmentDescription::new(pending.stage.label())),
                )
                .on_remove(cx.listener(move |this, _, window, cx| {
                    this.remove_pending(id, cx);
                    this.refocus_after_removal(window, cx);
                }));
            if failed {
                chip = chip
                    .tooltip(pending.stage.label())
                    .on_retry(cx.listener(move |this, _, _, cx| this.retry_pending(id, cx)));
            }
            row = row.child(chip);
        }
        Some(row)
    }

    /// The dictation button: a microphone at rest; while dictating into this
    /// composer, bars that move with the voice and stop it on click.
    fn render_mic(&self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::speech::{SpeechIndicator, SpeechStatus};
        let keys = crate::voice::shortcut_label(&crate::voice::Dictate, cx);
        let dictation = crate::voice::pill_for(self.input.entity_id(), cx);
        let status = dictation.as_ref().map(|d| d.read(cx).state().read(cx).status());
        let target = self.voice_target(cx);
        let scope = self.voice_scope();
        let button = Button::new("dictate").ghost().small();
        let button = match (status, dictation.as_ref()) {
            (Some(SpeechStatus::Recording | SpeechStatus::Connecting), Some(d)) => {
                let state = d.read(cx).state().clone();
                // As the kit's speech button does: the indicator fills a
                // small icon button's square.
                button
                    .selected(true)
                    .p_0()
                    .size_6()
                    .child(SpeechIndicator::new(&state).small())
                    .tooltip(t!("composer.stop_dictating"))
                    .accessibility_label(t!("composer.stop_dictating"))
            }
            (Some(SpeechStatus::Stopping), _) => button.icon(IconName::Mic).loading(true).tooltip(t!("composer.transcribing")),
            _ => button
                .icon(IconName::Mic)
                .tooltip(match keys {
                    Some(keys) => format!("{} ({keys})", t!("composer.dictate")),
                    None => t!("composer.dictate").to_owned(),
                })
                .accessibility_label(t!("composer.dictate")),
        };
        div()
            .id("dictate-wrap")
            .on_hover(move |hovered, _, cx| {
                if *hovered {
                    crate::voice::prewarm(scope, cx);
                }
            })
            .child(button.on_click(move |_, window, cx| crate::voice::click(target.clone(), window, cx)))
            .into_any_element()
    }

    fn render_status(&self, blocker: Option<&str>, focused: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let has_content = self.has_text || !self.attachments.is_empty();
        let agent_banner = banner::trouble_for(&self.app.read(cx).state().providers, &self.config).is_some();
        let (text, warn): (SharedString, bool) = match blocker {
            None if self.attach_error.is_some() => (self.attach_error.clone().unwrap_or_default(), true),
            // Storing is progress, not a problem.
            Some(reason) if self.attaching() > 0 => (reason.to_owned().into(), false),
            // The agent's banner says it, with what to do about it.
            Some(_) if agent_banner => return None,
            Some(reason) if has_content => (reason.to_owned().into(), true),
            None if has_content && self.attachments.is_empty() && self.pending_approval(cx).is_some() => {
                let (send_key, _) = settings::send_keys(cx);
                (format!("{send_key} declines the request; the agent reads your message as why").into(), false)
            }
            _ if self.running && has_content => {
                let (send_key, alternate_key) = settings::send_keys(cx);
                let (verb, other) = follow_up_verbs(cx);
                (format!("{send_key} {verb} · {alternate_key} {other}").into(), false)
            }
            // A running turn already shows in the timeline and by Stop; an
            // empty, focused box says what it can complete instead, quietly
            // and only where it fits beside the model and Send.
            _ if focused && !has_content && self.pending.is_empty() && self.hint_fits.get() => {
                (t!("composer.trigger_hint").into(), false)
            }
            _ if self.chars > MAX_MESSAGE_CHARS * 9 / 10 => (
                format!("{} / {}", group_digits(self.chars as u64), group_digits(MAX_MESSAGE_CHARS as u64)).into(),
                false,
            ),
            _ => return None,
        };
        Some(
            h_flex()
                .mr_1()
                .gap_1()
                .min_w_0()
                .text_xs()
                .text_color(if warn { theme.warning } else { theme.muted_foreground })
                .when(warn, |el| el.child(Icon::new(IconName::TriangleAlert).xsmall()))
                .when(self.attaching() > 0, |el| el.child(Spinner::new().xsmall()))
                .child(div().truncate().child(text))
                .into_any_element(),
        )
    }
}

/// A picture in the attachment strip: a square tile on the rem scale (it
/// grows with zoom, as the chips beside it do), Remove in its corner, and
/// a click that shows the picture whole.
fn image_tile(
    hash: &str,
    name: &str,
    size: u64,
    image: Arc<Image>,
    remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    annotate: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &gpui_kit::component::Theme,
) -> AnyElement {
    let title: SharedString = format!("{name} · {}", attach::size_label(size)).into();
    let zoom = (image.clone(), title.clone());
    div()
        .id(SharedString::from(format!("att-tile-{hash}")))
        .relative()
        .flex_none()
        .size_16()
        .rounded(theme.radius_lg)
        .overflow_hidden()
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .cursor_default()
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(title.clone()).build(window, cx))
        .on_click(move |_, window, cx| show_image(zoom.0.clone(), zoom.1.clone(), window, cx))
        .child(img(image).size_full().object_fit(ObjectFit::Cover))
        .child(
            div().absolute().bottom_1().right_1().child(
                Button::new(SharedString::from(format!("att-annotate-{hash}")))
                    .xsmall()
                    .icon(Lucide::Pencil)
                    .rounded(ButtonRounded::Size(px(999.)))
                    .tooltip(t!("composer.mark_up"))
                    .accessibility_label(format!("Mark up {name}"))
                    .on_click(move |event, window, cx| {
                        cx.stop_propagation();
                        annotate(event, window, cx)
                    }),
            ),
        )
        .child(
            div().absolute().top_1().right_1().child(
                Button::new(SharedString::from(format!("att-remove-{hash}")))
                    .xsmall()
                    .icon(IconName::Close)
                    .rounded(ButtonRounded::Size(theme.radius_tokens().full))
                    .tooltip(t!("composer.remove"))
                    .accessibility_label(format!("Remove {name}"))
                    // Removing is not zooming: the tile keeps the click.
                    .on_click(move |event, window, cx| {
                        cx.stop_propagation();
                        remove(event, window, cx)
                    }),
            ),
        )
        .into_any_element()
}

/// The picture at full size, in a dialog (Escape closes it).
fn show_image(image: Arc<Image>, title: SharedString, window: &mut Window, cx: &mut App) {
    let size = window.viewport_size();
    let (width, height) = (size.width * 0.8, size.height * 0.75);
    crate::ui::open_dialog(window, cx, move |dialog, _, _| {
        dialog.title(title.clone()).w(width).child(
            div().h(height).w_full().child(img(image.clone()).size_full().object_fit(ObjectFit::Contain)),
        )
    });
}

/// Where the completion list floats: over what is above the box (banners,
/// the end of the timeline) instead of pushing it up, and painted after the
/// rest of the window, so the shell's floating mini player (drawn after the
/// page it floats over) never covers the suggestions. It takes the pointer
/// too: a click on a suggestion never reaches what is beneath it.
fn completion_layer(list: impl IntoElement) -> Deferred {
    deferred(div().absolute().left_0().right_0().bottom(relative(1.)).occlude().child(list)).with_priority(1)
}

/// The icon an inline chip shows, by its token id: a skill, a model, a
/// folder or a file.
fn chip_icon(id: &str) -> Icon {
    if id.starts_with("skill:") {
        Icon::new(Lucide::Sparkles)
    } else if id.starts_with("model:") {
        Icon::new(Lucide::Bot)
    } else if id.ends_with('/') {
        Icon::new(IconName::Folder)
    } else {
        Icon::new(IconName::File)
    }
}

/// A file or folder mention as an inline token: the text the agent reads
/// (`@src/main.rs`) shown as a labelled chip.
fn mention_token(path: &str, text: &str) -> InlineToken {
    let trimmed = path.trim_end_matches('/');
    let name = trimmed.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(trimmed);
    let label = if path.ends_with('/') { format!("{name}/") } else { name.to_owned() };
    InlineToken::new(format!("path:{path}"), text.to_owned()).with_label(label)
}

/// End of the character starting at byte `p`.
fn char_end(s: &str, p: usize) -> usize {
    s[p..].chars().next().map_or(p + 1, |c| p + c.len_utf8())
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_placeholder(window, cx);
        self.sync_looks(cx);
        // The field reads the way the block being written does (Arabic,
        // Hebrew: from the right).
        let rtl = {
            let input = self.input.read(cx);
            let text = input.value();
            text.chars().any(|c| c > '\u{058F}')
                && markdown::direction_at(&text, input.cursor()) == markdown::Direction::Rtl
        };
        let theme = cx.theme().clone();
        let blocker = self.blocker(cx);
        let token_muted = theme.muted_foreground;
        let token_warning = theme.warning;
        let unresolved = self.unresolved_chips.clone();
        let this = cx.weak_entity();
        let listed = self.picker_providers(cx);
        let ultrathink_typed =
            self.config.provider == ProviderKind::Claude && orbit_core::provider::claude::catalog::has_ultrathink_keyword(&self.input.read(cx).value());
        let pill = self.model_picker.render_pill(&self.config, &self.app, listed, ultrathink_typed, window, cx);
        let composer_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let completion = self.render_completion(cx).map(completion_layer);
        // Measures the box: crossing the hint's width redraws it with or
        // without the hint.
        let measure = {
            let (fits, view) = (self.hint_fits.clone(), cx.entity().downgrade());
            canvas(
                move |bounds, window, cx| {
                    let now = shows_trigger_hint(bounds.size.width, window.rem_size());
                    if fits.get() != now {
                        fits.set(now);
                        let view = view.clone();
                        window.defer(cx, move |_, cx| {
                            let _ = view.update(cx, |_, cx| cx.notify());
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };
        let surface = v_flex()
            .id("composer-box")
            .relative()
            .w_full()
            // It floats over the end of the timeline.
            .map(|el| crate::ui::floating(el, cx))
            .border_1()
            // A soft ring while typing, so the active box is obvious.
            .border_color(if composer_focused { theme.ring.opacity(0.55) } else { theme.input })
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.border_color(cx.theme().drag_border).bg(cx.theme().drop_target))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| this.drop_paths(paths.paths().to_vec(), window, cx)))
            // A thread dragged from the sidebar comes along as context.
            .drag_over::<DraggedThread>(|style, _, _, cx| style.border_color(cx.theme().drag_border).bg(cx.theme().drop_target))
            .on_drop(cx.listener(|this, dragged: &DraggedThread, window, cx| this.drop_thread(dragged, window, cx)))
            .bg(theme.popover)
            // One inset on every side, so Send sits evenly in the bottom
            // corner and the text's spine is the same at top and side. The
            // row under the box and the banners above it start at the same
            // inset (`p_3`/`px_3`/`pl_3`): change them together.
            .p_3()
            .child(measure)
            .children(self.render_attachments(cx))
            .children(self.render_citation_edit(cx))
            .children(crate::voice::pill_for(self.input.entity_id(), cx))
            .child(
                Textarea::new(&self.input)
                    .appearance(false)
                    .when(rtl, |t| t.text_right())
                    .context_menu({
                        let this = this.clone();
                        move |menu, _, cx| Composer::spelling_menu(&this, menu, cx)
                    })
                    .on_paste(move |item, window, cx| this.update(cx, |this, cx| this.paste(item, window, cx)).unwrap_or(false))
                    .token(move |token, _, _| {
                        let id = token.token().id();
                        // A pasted mention this workspace doesn't have: dashed.
                        if id.starts_with(tokens::MISSING) {
                            return InputToken::new(token)
                                .icon(Icon::new(IconName::TriangleAlert).text_color(token_warning))
                                .border_dashed()
                                .border_color(token_warning)
                                .text_color(token_muted);
                        }
                        let icon = chip_icon(id);
                        // Not found in this draft (a pasted chip): dashed.
                        InputToken::new(token)
                            .icon(icon.text_color(token_muted))
                            .when(unresolved.contains(id), |chip| chip.border_dashed().text_color(token_muted))
                    }),
            )
            .child(
                h_flex()
                    .mt_2()
                    // Optical alignment: the paperclip's stroke, not its
                    // button's frame, sits on the text's leading edge. A
                    // small icon button insets its glyph by about 0.31rem,
                    // and the glyph's own margin adds the rest; on the rem
                    // scale so it holds at every zoom.
                    .ml(-rems(0.375))
                    .gap_1()
                    .child(
                        Button::new("attach")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::Paperclip))
                            .named_tooltip(t!("composer.attach"))
                            .dropdown_menu({
                                let this = cx.weak_entity();
                                move |menu, _, _| {
                                    let (files, folder) = (this.clone(), this.clone());
                                    menu.item(PopupMenuItem::new(t!("composer.attach.files")).icon(Icon::new(IconName::File)).on_click(
                                        move |_, window, cx| {
                                            let _ = files.update(cx, |this, cx| this.attach_files(window, cx));
                                        },
                                    ))
                                    .item(PopupMenuItem::new(t!("composer.attach.folder")).icon(Icon::new(IconName::Folder)).on_click(
                                        move |_, window, cx| {
                                            let _ = folder.update(cx, |this, cx| this.attach_folder(window, cx));
                                        },
                                    ))
                                    .separator()
                                    .item(PopupMenuItem::label(t!("composer.attach.folder_note")))
                                }
                            }),
                    )
                    .children(self.render_plan_toggle(cx))
                    .children(self.render_stash_button(cx))
                    .children(self.race.clone())
                    .child(div().flex_1())
                    .children(self.render_status(blocker.as_deref(), composer_focused, cx))
                    .child(pill)
                    .child(self.render_mic(cx))
                    .child(self.render_send(blocker.as_deref(), window, cx)),
            );
        v_flex()
            .w_full()
            // `draft`: Home's composer, the only one a background send
            // applies to, so its key stays free elsewhere (a tile's
            // maximize, in a thread).
            // `composerEmpty` while nothing is typed or attached, for `when`.
            .key_context({
                let mut context = KeyContext::parse(if self.thread_id().is_none() { DRAFT_CONTEXT } else { "Composer" }).unwrap_or_default();
                if self.attachments.is_empty() && self.input.read(cx).value().trim().is_empty() {
                    context.add("composerEmpty");
                }
                context
            })
            .capture_action(cx.listener(Self::on_move_up))
            .capture_action(cx.listener(Self::on_move_down))
            .capture_action(cx.listener(Self::on_enter_action))
            .capture_action(cx.listener(Self::on_tab))
            .capture_action(cx.listener(Self::on_outdent))
            .capture_action(cx.listener(Self::on_backspace))
            .capture_action(cx.listener(Self::on_escape))
            .capture_action(cx.listener(Self::on_copy))
            .capture_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_paste_as_text))
            .on_action(cx.listener(Self::on_edit_last_queued))
            .on_action(cx.listener(Self::on_cycle_effort))
            .on_action(cx.listener(Self::on_increase_effort))
            .on_action(cx.listener(Self::on_decrease_effort))
            .on_action(cx.listener(Self::on_open_model_picker))
            .on_action(cx.listener(Self::on_send_alternate))
            .on_action(cx.listener(Self::on_send_background))
            .on_action(cx.listener(Self::on_stash))
            .on_action(cx.listener(Self::on_send_and_new_thread))
            .on_action(cx.listener(Self::on_cycle_access))
            .on_action(cx.listener(Self::on_toggle_bold))
            .on_action(cx.listener(Self::on_toggle_italic))
            .on_action(cx.listener(Self::on_toggle_strike))
            .on_action(cx.listener(Self::on_toggle_code))
            .capture_key_down(cx.listener(Self::on_key_down_capture))
            .on_action(cx.listener(Self::on_replace_misspelling))
            .on_action(cx.listener(Self::on_learn_spelling))
            // The primary button shows what a click does with the modifier
            // held, so it redraws when the modifier changes.
            .on_modifiers_changed(cx.listener(|_, _: &ModifiersChangedEvent, _, cx| cx.notify()))
            .children(self.render_own_banners(cx))
            .children(self.render_stash(cx))
            .child(div().relative().w_full().child(surface).children(completion))
            .child(self.render_context_bar(cx))
    }
}

#[cfg(test)]
mod popup_tests {
    use super::{Completion, Popup, dismiss_completion};

    #[test]
    fn the_trigger_hint_shows_only_where_it_fits() {
        use super::shows_trigger_hint;
        use gpui_kit::px;
        let rem = px(16.);
        assert!(shows_trigger_hint(px(52. * 16.), rem), "a thread's comfortable column");
        assert!(!shows_trigger_hint(px(44. * 16.), rem), "the narrow column keeps the model and Send clear");
        assert!(!shows_trigger_hint(px(420.), rem), "beside the preview");
    }
    use crate::composer::trigger::{Trigger, TriggerKind};

    #[test]
    fn opening_one_popup_closes_the_others() {
        let others: Vec<Popup> = Popup::ModelPicker.others().collect();
        assert_eq!(others, vec![Popup::Completion, Popup::Stash], "the model picker closes an open @ or / list");
        let others: Vec<Popup> = Popup::Stash.others().collect();
        assert_eq!(others, vec![Popup::Completion, Popup::ModelPicker]);
    }

    #[test]
    fn a_closed_list_stays_closed_in_its_word() {
        let trigger = Trigger { kind: TriggerKind::Mention, range: 6..9, query: "sr".into() };
        let mut completion = Some(Completion { trigger, items: Vec::new(), selected: 0, searching: false });
        assert_eq!(dismiss_completion(&mut completion), Some(6), "the trigger's start is remembered");
        assert!(completion.is_none());
        assert_eq!(dismiss_completion(&mut completion), None, "nothing open, nothing remembered");
    }
}

#[cfg(test)]
mod ui_tests {
    //! Home's composer in a window, on an engine of its own.
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Action as _, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _,
        Render, Styled as _, TestAppContext, Window, WindowHandle, WindowOptions, div,
    };
    use orbit_core::{EngineHandle, EngineOptions};
    use orbit_net::Backend;
    use orbit_net::remote::{HostEntry, HostsFile};
    use orbit_proto::*;

    use super::{Composer, OpenModelPicker};
    use crate::app_state::{AppState, Connection};

    struct Host {
        composer: Entity<Composer>,
        elsewhere: FocusHandle,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(div().track_focus(&self.elsewhere).size_4()).child(self.composer.clone())
        }
    }

    fn open(cx: &mut TestAppContext, dir: &std::path::Path) -> (WindowHandle<Host>, Entity<Composer>) {
        // The engine answers on threads of its own.
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let engine = EngineHandle::start(EngineOptions { data_dir: dir.join("engine"), probe_providers: false }).unwrap();
        let first = Connection { entry: HostEntry::local(), backend: Backend::Local(engine), host: None, link: None, fallback: None };
        let data_dir = dir.join("client");
        let app = cx.new(|cx| AppState::new(first, HostsFile::default(), data_dir, cx));
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |window, cx| {
                let composer = cx.new(|cx| Composer::new(app.clone(), ThreadConfig::default(), window, cx));
                cx.new(|cx| Host { composer, elsewhere: cx.focus_handle() })
            })
            .unwrap()
        });
        cx.run_until_parked();
        let composer = window.update(cx, |host, _, _| host.composer.clone()).unwrap();
        (window, composer)
    }

    #[gpui_kit::test]
    fn the_model_picker_shortcut_closes_an_open_suggestion_list(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (window, composer) = open(cx, dir.path());
        cx.update_window(window.into(), |_, window, cx| {
            Composer::focus(&composer, window, cx);
            window.input("/", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(composer.read_with(cx, |c, _| c.has_menu()), "the / list is open");
        cx.update_window(window.into(), |_, window, cx| window.dispatch_action(OpenModelPicker.boxed_clone(), cx)).unwrap();
        cx.run_until_parked();
        composer.read_with(cx, |c, _| {
            assert!(c.model_picker.open, "the picker opened");
            assert!(c.completion.is_none(), "the / list closed first");
            assert_eq!(c.dismissed, Some(0), "and stays closed in its word");
        });
    }

    #[gpui_kit::test]
    fn removing_an_attachment_gives_the_message_its_caret_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (window, composer) = open(cx, dir.path());
        let attachment = Attachment { name: "notes.txt".into(), mime: "text/plain".into(), hash: "ab12".into(), size: 4 };
        composer.update(cx, |c, _| c.attachments.push(attachment));
        // The Remove button had focus (the click gave it).
        window.update(cx, |host, window, cx| host.elsewhere.focus(window, cx)).unwrap();
        cx.update_window(window.into(), |_, window, cx| composer.update(cx, |c, cx| c.remove_attachment("ab12", window, cx)))
            .unwrap();
        let focused = cx.update_window(window.into(), |_, window, cx| composer.read(cx).input_focused(window, cx)).unwrap();
        assert!(focused, "typing goes on in the message");
        assert!(composer.read_with(cx, |c, _| c.attachments.is_empty()));
    }
}

#[cfg(test)]
mod layer_tests {
    //! The completion list against the shell's floating mini player: the
    //! player is drawn after the page, right where a bottom-anchored
    //! composer's list opens.
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::test::{TestSupportExt as _, TestWindowExt as _};
    use gpui_kit::{
        AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
        StatefulInteractiveElement as _, Styled as _, TestAppContext, Window, WindowOptions, div, px, relative,
    };

    struct Host {
        clicks: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (menu, player) = (self.clicks.clone(), self.clicks.clone());
            let list = div().id("menu").h(px(160.)).w_full().on_click(move |_, _, _| menu.borrow_mut().push("menu")).test_support();
            div()
                .size_full()
                .relative()
                // The composer, at the bottom, with its list open above it.
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(80.))
                        .child(div().relative().size_full().child(super::completion_layer(list))),
                )
                // The mini player, drawn after the page, over that corner.
                .child(
                    div()
                        .id("player")
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w(relative(1.))
                        .h(px(400.))
                        .occlude()
                        .on_click(move |_, _, _| player.borrow_mut().push("player")),
                )
        }
    }

    #[gpui_kit::test]
    fn the_completion_list_is_over_the_mini_player(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let clicks: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let window = cx.update(|cx| {
            let clicks = clicks.clone();
            cx.open_window(WindowOptions::default(), move |_, cx| cx.new(|_| Host { clicks })).unwrap()
        });
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.click("menu", cx)).unwrap();
        assert_eq!(*clicks.borrow(), vec!["menu"], "the suggestion under the pointer takes the click");
    }
}
