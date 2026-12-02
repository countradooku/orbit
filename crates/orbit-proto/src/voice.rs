//! Dictation on the host: the client records, the host transcribes.
//!
//! Settings › Voice › Transcribe with: On the thread's host sends the
//! recording (16 kHz mono, 16-bit) to the host the thread runs on, which
//! runs Whisper there from a model store of its own. Nothing is sent
//! anywhere else; a host without speech recognition says so.

use bitcode::{Decode, Encode};

/// The longest recording a host transcribes: the five-minute cap of a
/// dictation and a little slack, at 16 kHz.
pub const MAX_TRANSCRIBE_SAMPLES: usize = 16_000 * (5 * 60 + 10);

/// What [`crate::Command::Voice`] asks.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum VoiceCommand {
    /// The speech models the host's catalog offers and which are installed.
    /// Replies [`VoiceReply::Models`].
    Models,
    /// Downloads catalog model `model` into the host's store (verified
    /// against the catalog's SHA-256, resumed after a failure). Replies
    /// [`VoiceReply::Models`] once it is installed.
    Install { model: String },
    /// Transcribes a recording with an installed model. Replies
    /// [`VoiceReply::Transcript`].
    Transcribe(Box<Transcription>),
}

/// A recording to transcribe.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct Transcription {
    /// A catalog model id (`base.en`).
    pub model: String,
    /// 16 kHz mono samples, at most [`MAX_TRANSCRIBE_SAMPLES`].
    pub audio: Vec<i16>,
    /// A Whisper language code, or `None` to detect it.
    pub language: Option<String>,
    /// Translate to English instead of transcribing.
    pub translate: bool,
    /// The vocabulary prompt that conditions the decoder.
    pub prompt: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub enum VoiceReply {
    Models(Vec<HostVoiceModel>),
    /// The words heard, before the client's clean-up.
    Transcript { text: String },
}

/// A model of the host's catalog.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub struct HostVoiceModel {
    pub id: String,
    pub installed: bool,
}
