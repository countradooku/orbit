//! The composer of an open thread, UI-shaped: what the pickers offer and
//! show (model, its options such as effort, mode, access), whether a turn
//! runs (Stop, then Force stop), and the queue of messages waiting for the
//! turn to end. The core sends a [`ComposerState`] on
//! [`OrbitCore::code_updates`](crate::OrbitCore::code_updates) whenever one
//! of these changes, and [`OrbitCore::composer`](crate::OrbitCore::composer)
//! reads it at any time.
//!
//! The commands (send, queue edits, stop, the pickers) are methods on
//! [`OrbitCore`](crate::OrbitCore) in this module; they map to the same
//! protocol commands the desktop composer sends.

use orbit_proto::{
    Access, Command, Item, ItemBody, ItemId, ItemStatus, Mode, OptionKind, OptionSetting, OptionValue, ProviderInfo,
    Thread, ThreadConfig, ThreadId, ThreadPatch,
};

use crate::core::OrbitCore;
use crate::model::MobileError;

/// A message waiting for the running turn to end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedRow {
    /// The timeline item's id: what queue edits name.
    pub id: u64,
    pub text: String,
    pub attachments: u32,
}

/// One entry of a picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerChoice {
    /// What [`ConfigChange`] names it by.
    pub id: String,
    pub label: String,
    /// A second line (a model's description, an access level's meaning).
    pub detail: String,
    pub selected: bool,
}

/// A model to pick: its provider instance and slug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub instance: String,
    pub provider: String,
    pub slug: String,
    pub label: String,
    pub selected: bool,
}

/// One of the model's own options (reasoning effort, fast mode…), as the
/// provider reports it: a choice of values, or on / off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionPicker {
    pub id: String,
    pub label: String,
    /// The values of a choice; empty for a toggle.
    pub choices: Vec<PickerChoice>,
    /// A toggle's state; `None` for a choice.
    pub toggle: Option<bool>,
}

/// The composer of one thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerState {
    pub thread: u64,
    /// A turn is running (or starting, or waiting on the user): sending
    /// queues, and Stop shows.
    pub running: bool,
    /// "Claude Code · Sonnet".
    pub model_label: String,
    /// The chosen values of the model's choice options, short ("High").
    pub option_labels: Vec<String>,
    pub models: Vec<ModelChoice>,
    pub options: Vec<OptionPicker>,
    pub modes: Vec<PickerChoice>,
    pub accesses: Vec<PickerChoice>,
    pub queue: Vec<QueuedRow>,
}

impl ComposerState {
    /// The selected mode's and access level's labels, for the chips.
    pub fn mode_label(&self) -> &str {
        self.modes.iter().find(|m| m.selected).map_or("", |m| m.label.as_str())
    }

    pub fn access_label(&self) -> &str {
        self.accesses.iter().find(|m| m.selected).map_or("", |m| m.label.as_str())
    }
}

/// A change the pickers make to the thread's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigChange {
    Model { instance: String, slug: String },
    /// A choice option's value (`option` and the value's id).
    Choice { option: String, value: String },
    Toggle { option: String, on: bool },
    /// `build` or `plan`.
    Mode(String),
    /// An access level's id (`readonly`, `ask`, `auto-edit`, `auto`, `full`).
    Access(String),
}

/// A file to attach, read on the phone (a photo, a picked file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
}

/// An attachment the host has stored, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentRef {
    pub name: String,
    pub mime: String,
    pub hash: String,
    pub size: u64,
}

impl From<orbit_proto::Attachment> for AttachmentRef {
    fn from(a: orbit_proto::Attachment) -> Self {
        AttachmentRef { name: a.name, mime: a.mime, hash: a.hash, size: a.size }
    }
}

impl From<AttachmentRef> for orbit_proto::Attachment {
    fn from(a: AttachmentRef) -> Self {
        orbit_proto::Attachment { name: a.name, mime: a.mime, hash: a.hash, size: a.size }
    }
}

/// The largest file the phone uploads: the host keeps blobs whole.
pub const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

const MODES: [Mode; 2] = [Mode::Build, Mode::Plan];
const ACCESSES: [Access; 5] = [Access::Readonly, Access::Ask, Access::AutoEdit, Access::Auto, Access::Full];

fn mode_id(mode: Mode) -> &'static str {
    match mode {
        Mode::Build => "build",
        Mode::Plan => "plan",
    }
}

fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Build => "Build",
        Mode::Plan => "Plan",
    }
}

fn access_detail(access: Access) -> &'static str {
    match access {
        Access::Readonly => "Reads only; changes nothing.",
        Access::Ask => "Asks before commands and edits.",
        Access::AutoEdit => "Edits files; asks before commands.",
        Access::Auto => "The agent’s own review approves routine actions.",
        Access::Full => "Runs anything without asking.",
    }
}

/// The composer of `thread` from the host's records.
pub fn composer_of(thread: &Thread, providers: &[ProviderInfo], items: Option<&[Item]>) -> ComposerState {
    let config = &thread.config;
    let provider = providers.iter().find(|p| p.serves(config));
    let model = provider.and_then(|p| {
        p.models.iter().find(|m| m.slug == config.model).or_else(|| p.models.iter().find(|m| m.is_default))
    });
    let provider_name = provider.map_or(config.provider.label(), |p| p.display_name());
    let model_label = match model {
        Some(m) => format!("{provider_name} · {}", m.name),
        None if !config.model.is_empty() => format!("{provider_name} · {}", config.model),
        None => provider_name.to_owned(),
    };
    let models = providers
        .iter()
        .filter(|p| p.installed)
        .flat_map(|p| {
            p.models.iter().map(move |m| ModelChoice {
                instance: p.instance_id().to_owned(),
                provider: p.display_name().to_owned(),
                slug: m.slug.clone(),
                label: m.name.clone(),
                selected: p.serves(config) && model.is_some_and(|chosen| chosen.slug == m.slug),
            })
        })
        .collect();
    let mut option_labels = Vec::new();
    let options = model
        .map(|m| {
            m.options
                .iter()
                .map(|option| {
                    let set = config.options.iter().find(|v| v.id == option.id).map(|v| v.value.clone());
                    let value = set.unwrap_or_else(|| option.default_setting());
                    match &option.kind {
                        OptionKind::Select { choices } => {
                            let chosen = match &value {
                                OptionSetting::Choice(id) => id.clone(),
                                OptionSetting::Toggle(_) => String::new(),
                            };
                            let choices: Vec<PickerChoice> = choices
                                .iter()
                                .map(|c| PickerChoice {
                                    id: c.id.clone(),
                                    label: c.label.clone(),
                                    detail: c.description.clone().unwrap_or_default(),
                                    selected: c.id == chosen,
                                })
                                .collect();
                            if let Some(c) = choices.iter().find(|c| c.selected) {
                                option_labels.push(c.label.clone());
                            }
                            OptionPicker { id: option.id.clone(), label: option.label.clone(), choices, toggle: None }
                        }
                        OptionKind::Toggle { default } => {
                            let on = match value {
                                OptionSetting::Toggle(on) => on,
                                OptionSetting::Choice(_) => *default,
                            };
                            if on {
                                option_labels.push(option.label.clone());
                            }
                            OptionPicker { id: option.id.clone(), label: option.label.clone(), choices: vec![], toggle: Some(on) }
                        }
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let reported: Vec<Mode> = provider.map(|p| p.modes.iter().map(|m| m.mode).collect()).unwrap_or_default();
    let modes = MODES
        .iter()
        .filter(|m| **m == Mode::Build || reported.is_empty() || reported.contains(m))
        .map(|m| PickerChoice {
            id: mode_id(*m).to_owned(),
            label: mode_label(*m).to_owned(),
            detail: String::new(),
            selected: config.mode == *m,
        })
        .collect();
    let accesses = ACCESSES
        .iter()
        .map(|a| PickerChoice { id: a.id().to_owned(), label: a.label().to_owned(), detail: access_detail(*a).to_owned(), selected: config.access == *a })
        .collect();
    let queue = items
        .map(|items| {
            items
                .iter()
                .filter(|i| i.status == ItemStatus::Queued)
                .filter_map(|i| match &i.body {
                    ItemBody::User(m) => Some(QueuedRow { id: i.id.0, text: m.text.clone(), attachments: m.attachments.len() as u32 }),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    ComposerState {
        thread: thread.id.0,
        running: thread.status.is_busy(),
        model_label,
        option_labels,
        models,
        options,
        modes,
        accesses,
        queue,
    }
}

/// `config` with `change` made, or `None` when it names nothing known.
pub fn changed_config(config: &ThreadConfig, providers: &[ProviderInfo], change: &ConfigChange) -> Option<ThreadConfig> {
    let mut next = config.clone();
    match change {
        ConfigChange::Model { instance, slug } => {
            let provider = providers.iter().find(|p| p.instance_id() == instance)?;
            let model = provider.models.iter().find(|m| &m.slug == slug)?;
            next.provider = provider.kind;
            next.instance = if provider.instance.is_empty() { String::new() } else { provider.instance.clone() };
            next.model = model.slug.clone();
            // Values the new model doesn't report are dropped (they would be
            // ignored anyway).
            next.options.retain(|v| model.options.iter().any(|o| o.id == v.id));
        }
        ConfigChange::Choice { option, value } => set_option(&mut next, option, OptionSetting::Choice(value.clone())),
        ConfigChange::Toggle { option, on } => set_option(&mut next, option, OptionSetting::Toggle(*on)),
        ConfigChange::Mode(id) => next.mode = MODES.into_iter().find(|m| mode_id(*m) == id)?,
        ConfigChange::Access(id) => next.access = Access::from_id(id)?,
    }
    Some(next)
}

fn set_option(config: &mut ThreadConfig, id: &str, value: OptionSetting) {
    match config.options.iter_mut().find(|v| v.id == id) {
        Some(existing) => existing.value = value,
        None => config.options.push(OptionValue { id: id.to_owned(), value }),
    }
}

impl OrbitCore {
    /// The composer of `thread` now (`None` when the thread isn't known).
    /// The queue is filled for open timelines.
    pub fn composer(&self, thread: u64) -> Option<ComposerState> {
        let shared = self.inner.lock();
        let state = &shared.view.state;
        let record = state.threads.get(&ThreadId(thread))?;
        Some(composer_of(record, &state.providers, state.timeline(ThreadId(thread)).map(|t| t.items())))
    }

    /// Sends a message, or queues it while a turn runs. A failure arrives
    /// as a notice.
    pub fn send(&self, thread: u64, text: String, attachments: Vec<AttachmentRef>) {
        let command = Command::Send {
            thread: ThreadId(thread),
            text,
            attachments: attachments.into_iter().map(Into::into).collect(),
            steer: false,
        };
        self.inner.send_command(command, "Couldn’t send the message");
    }

    /// Changes a queued message's text; empty text removes it.
    pub fn edit_queued(&self, thread: u64, item: u64, text: String) {
        let command = Command::EditQueued { thread: ThreadId(thread), item: ItemId(item), text };
        self.inner.send_command(command, "Couldn’t change the queued message");
    }

    /// Removes a queued message.
    pub fn remove_queued(&self, thread: u64, item: u64) {
        self.edit_queued(thread, item, String::new());
    }

    /// Moves a queued message to position `to` (0 is next).
    pub fn move_queued(&self, thread: u64, item: u64, to: u32) {
        let command = Command::MoveQueued { thread: ThreadId(thread), item: ItemId(item), to };
        self.inner.send_command(command, "Couldn’t reorder the queue");
    }

    /// Sends a queued message now, into the running turn.
    pub fn send_now(&self, thread: u64, item: u64) {
        let command = Command::SteerQueued { thread: ThreadId(thread), item: ItemId(item) };
        self.inner.send_command(command, "Couldn’t send the message now");
    }

    /// Asks the agent to stop its turn.
    pub fn stop(&self, thread: u64) {
        self.inner.send_command(Command::Interrupt { thread: ThreadId(thread) }, "Couldn’t stop the agent");
    }

    /// Ends the agent's process when it won't stop.
    pub fn force_stop(&self, thread: u64) {
        self.inner.send_command(Command::ForceStop { thread: ThreadId(thread) }, "Couldn’t stop the agent’s process");
    }

    /// Changes the thread's model, an option, its mode or its access.
    pub fn set_config(&self, thread: u64, change: ConfigChange) {
        let config = {
            let mut shared = self.inner.lock();
            let view = &mut shared.view;
            let Some(record) = view.state.threads.get(&ThreadId(thread)) else { return };
            let base = view.code.pending_config.get(&ThreadId(thread)).unwrap_or(&record.config);
            let config = changed_config(base, &view.state.providers, &change);
            if let Some(config) = &config {
                view.code.pending_config.insert(ThreadId(thread), config.clone());
            }
            config
        };
        let Some(config) = config else {
            self.inner.events.notice("That choice isn’t offered any more.".into());
            return;
        };
        let patch = ThreadPatch { config: Some(config), ..Default::default() };
        self.inner.send_command(Command::UpdateThread { id: ThreadId(thread), patch }, "Couldn’t change the setting");
    }

    /// Stores a file on the host to attach to a message.
    pub async fn upload(&self, file: Upload) -> Result<AttachmentRef, MobileError> {
        if file.data.len() > MAX_UPLOAD_BYTES {
            return Err(MobileError::invalid(format!(
                "{} is larger than {} MB, the most the phone sends.",
                file.name,
                MAX_UPLOAD_BYTES / (1024 * 1024)
            )));
        }
        match self.inner.ask(Command::PutBlob { name: file.name, mime: file.mime, data: file.data }).await? {
            orbit_proto::Reply::Blob(attachment) => Ok(attachment.into()),
            _ => Err(MobileError::host("The host answered something else.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_proto::{ModelInfo, OptionChoice, OptionDescriptor, ProviderKind, ThreadStatus};

    fn providers() -> Vec<ProviderInfo> {
        let effort = OptionDescriptor {
            id: "effort".into(),
            label: "Effort".into(),
            description: None,
            kind: OptionKind::Select {
                choices: vec![
                    OptionChoice { id: "low".into(), label: "Low".into(), description: None, is_default: false },
                    OptionChoice { id: "high".into(), label: "High".into(), description: None, is_default: true },
                ],
            },
        };
        let fast = OptionDescriptor { id: "fast".into(), label: "Fast".into(), description: None, kind: OptionKind::Toggle { default: false } };
        let model = |slug: &str, name: &str, default: bool, options: Vec<OptionDescriptor>| ModelInfo {
            slug: slug.into(),
            name: name.into(),
            description: None,
            context_window: 0,
            is_default: default,
            options,
        };
        vec![
            ProviderInfo {
                kind: ProviderKind::Claude,
                installed: true,
                models: vec![model("sonnet", "Sonnet", true, vec![effort.clone(), fast]), model("opus", "Opus", false, vec![effort])],
                ..Default::default()
            },
            ProviderInfo { kind: ProviderKind::Codex, installed: false, models: vec![model("gpt", "GPT", true, vec![])], ..Default::default() },
        ]
    }

    #[test]
    fn the_pickers_show_the_threads_model_options_mode_and_access() {
        let mut thread = Thread { id: ThreadId(7), status: ThreadStatus::Running, ..Default::default() };
        thread.config.provider = ProviderKind::Claude;
        let state = composer_of(&thread, &providers(), None);
        assert!(state.running);
        assert_eq!(state.model_label, "Claude Code · Sonnet");
        // Uninstalled providers offer nothing.
        assert_eq!(state.models.iter().map(|m| (m.slug.as_str(), m.selected)).collect::<Vec<_>>(), vec![("sonnet", true), ("opus", false)]);
        assert_eq!(state.option_labels, vec!["High".to_owned()]);
        assert_eq!(state.options[1].toggle, Some(false));
        assert_eq!(state.mode_label(), "Build");
        assert_eq!(state.access_label(), "Ask first");
    }

    #[test]
    fn changes_switch_models_and_set_options() {
        let mut config = ThreadConfig { provider: ProviderKind::Claude, model: "sonnet".into(), ..Default::default() };
        config.options.push(OptionValue { id: "fast".into(), value: OptionSetting::Toggle(true) });
        let providers = providers();
        let opus = changed_config(&config, &providers, &ConfigChange::Model { instance: "claude".into(), slug: "opus".into() }).unwrap();
        assert_eq!(opus.model, "opus");
        assert!(opus.options.is_empty(), "opus has no fast mode");
        let low = changed_config(&config, &providers, &ConfigChange::Choice { option: "effort".into(), value: "low".into() }).unwrap();
        assert!(low.options.contains(&OptionValue { id: "effort".into(), value: OptionSetting::Choice("low".into()) }));
        assert_eq!(changed_config(&config, &providers, &ConfigChange::Mode("plan".into())).unwrap().mode, Mode::Plan);
        assert_eq!(changed_config(&config, &providers, &ConfigChange::Access("full".into())).unwrap().access, Access::Full);
        assert!(changed_config(&config, &providers, &ConfigChange::Access("root".into())).is_none());
        assert!(changed_config(&config, &providers, &ConfigChange::Model { instance: "nope".into(), slug: "x".into() }).is_none());
    }
}
