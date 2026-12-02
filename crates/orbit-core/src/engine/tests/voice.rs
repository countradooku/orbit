//! Dictation transcribed on the host, through the engine's commands.

use orbit_proto::*;

use super::Harness;

#[test]
fn the_host_lists_its_models_and_says_what_is_missing() {
    let h = Harness::new();
    let call = |command: VoiceCommand| h.engine.call(Command::Voice(command)).recv().unwrap();
    let empty = Transcription { model: "base.en".into(), ..Default::default() };
    assert_eq!(call(VoiceCommand::Transcribe(Box::new(empty))), Err("Nothing was recorded.".into()));
    let recording = Transcription { model: "base.en".into(), audio: vec![0; 16_000], ..Default::default() };
    let answer = call(VoiceCommand::Transcribe(Box::new(recording)));
    if cfg!(feature = "voice") {
        let Ok(Reply::Voice(VoiceReply::Models(models))) = call(VoiceCommand::Models) else { panic!("the catalog") };
        assert!(models.iter().any(|m| m.id == "base.en"));
        assert!(models.iter().all(|m| !m.installed), "a fresh host has none");
        assert!(answer.unwrap_err().contains("isn’t installed on this host"));
        let unknown = call(VoiceCommand::Install { model: "huge.xl".into() });
        assert!(unknown.unwrap_err().contains("isn’t a speech model"));
    } else {
        assert!(answer.unwrap_err().contains("no speech recognition"));
    }
}
