//! Dictation preferences, kept with this computer's shell preferences
//! (`shell.json`): the model and microphone belong to the machine, not to
//! the host the client is connected to.

use orbit_voice::control::Mode;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoicePrefs {
    /// A catalog id (`orbit_voice::catalog`).
    pub model: String,
    pub mode: Mode,
    /// A Whisper language code, or `auto` to detect it.
    pub language: String,
    pub translate: bool,
    /// The user's vocabulary: terms, and `heard => written` replacements.
    pub vocabulary: String,
    /// Add the project's name and file names to the vocabulary.
    pub project_terms: bool,
    pub remove_fillers: bool,
    /// Fix spacing and capitalisation.
    pub tidy: bool,
    pub live_preview: bool,
    /// The input device's name; empty for the system default.
    pub microphone: String,
    /// Stop after this many seconds of silence (auto and toggle modes); 0
    /// never stops.
    pub silence_timeout: u32,
    /// Use the GPU where the build has a backend for it.
    pub gpu: bool,
    /// Unload the model after this many idle minutes.
    pub unload_minutes: u32,
    /// The input used when `microphone` isn't connected (a headset left at
    /// the office); empty falls back to the system default.
    pub backup_microphone: String,
    /// A model tidies the transcript before it goes in (Settings › Voice).
    /// Off by default: the words leave this computer for the host's text
    /// generation model.
    pub llm_cleanup: bool,
    /// Vocabulary for one project (by its folder), set in its settings: its
    /// entries win over `vocabulary`, 100 in all.
    pub project_vocabulary: Vec<ProjectVocabulary>,
    /// What turns speech into text (Settings › Voice).
    pub engine: Engine,
}

/// What transcribes dictation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// Whisper, in this app.
    #[default]
    Whisper,
    /// The system's own recognizer, on the device only: Apple Speech on
    /// macOS. No model to download.
    System,
    /// Whisper on the host the thread runs on: the recording is sent there
    /// when the user stops speaking (`VoiceCommand::Transcribe`), and the
    /// host keeps the model.
    Host,
}

impl Engine {
    /// Whether this computer has it.
    pub fn available(self) -> bool {
        match self {
            Engine::Whisper | Engine::Host => true,
            Engine::System => cfg!(target_os = "macos"),
        }
    }
}

/// A project's own dictation vocabulary, written as `vocabulary` is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectVocabulary {
    /// The project's folder.
    pub project: String,
    pub text: String,
}

impl VoicePrefs {
    /// The vocabulary written for the project in `folder`.
    pub fn project_vocabulary(&self, folder: &str) -> &str {
        self.project_vocabulary.iter().find(|v| v.project == folder).map_or("", |v| v.text.as_str())
    }

    #[cfg(test)]
    fn project_vocabulary_len(&self) -> usize {
        self.project_vocabulary.len()
    }

    /// Sets it; empty text removes the entry.
    pub fn set_project_vocabulary(&mut self, folder: &str, text: String) {
        self.project_vocabulary.retain(|v| v.project != folder);
        if !text.trim().is_empty() {
            self.project_vocabulary.push(ProjectVocabulary { project: folder.to_owned(), text });
        }
    }
}

impl Default for VoicePrefs {
    fn default() -> Self {
        Self {
            model: orbit_voice::catalog::DEFAULT_MODEL.to_owned(),
            mode: Mode::Auto,
            language: "auto".to_owned(),
            translate: false,
            vocabulary: String::new(),
            project_terms: true,
            remove_fillers: true,
            tidy: true,
            live_preview: true,
            microphone: String::new(),
            backup_microphone: String::new(),
            silence_timeout: 30,
            gpu: true,
            unload_minutes: 5,
            llm_cleanup: false,
            project_vocabulary: Vec::new(),
            engine: Engine::Whisper,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_project_keeps_its_own_vocabulary() {
        let mut prefs = VoicePrefs::default();
        prefs.set_project_vocabulary("/code/api", "Sockudo".into());
        prefs.set_project_vocabulary("/code/web", "Remix".into());
        assert_eq!(prefs.project_vocabulary("/code/api"), "Sockudo");
        prefs.set_project_vocabulary("/code/api", "  ".into());
        assert_eq!((prefs.project_vocabulary("/code/api"), prefs.project_vocabulary_len()), ("", 1), "emptied: gone");
    }

    #[test]
    fn missing_fields_take_defaults() {
        let prefs: VoicePrefs = sonic_rs::from_str(r#"{"model":"tiny.en","mode":"hold"}"#).unwrap();
        assert_eq!(prefs.model, "tiny.en");
        assert_eq!(prefs.mode, Mode::Hold);
        assert_eq!(prefs.silence_timeout, 30);
        assert!(prefs.live_preview);
        assert_eq!(prefs.engine, Engine::Whisper, "Whisper unless chosen");
        let apple: VoicePrefs = sonic_rs::from_str(r#"{"engine":"system"}"#).unwrap();
        assert_eq!(apple.engine, Engine::System);
        let host: VoicePrefs = sonic_rs::from_str(r#"{"engine":"host"}"#).unwrap();
        assert_eq!(host.engine, Engine::Host);
        assert!(Engine::Host.available());
        assert!(Engine::Whisper.available());
    }
}
