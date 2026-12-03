//! What each platform's recognizer errors mean to the app, apart from the
//! platform code so they are tested on every machine.

use nsh_extra::speech::SpeechError;

/// iOS and macOS: what the Speech framework's error `domain` / `code` means; `None` for the end
/// of a stop.
#[cfg_attr(not(any(target_os = "ios", target_os = "macos")), allow(dead_code))]
pub(crate) fn apple(domain: &str, code: isize, stopping: bool) -> Option<SpeechError> {
    match (domain, code) {
        // Nothing said (1110), or too little to recognize (203).
        ("kAFAssistantErrorDomain", 1110 | 203) if !stopping => Some(SpeechError::NoSpeech),
        // Siri and Dictation are off, or speech recognition is restricted.
        ("kAFAssistantErrorDomain", 1700) | ("kLSRErrorDomain", 300) => Some(SpeechError::NotAllowed),
        // The on-device model isn't there (and the request forbids the
        // server).
        ("kLSRErrorDomain", 201) | ("kAFAssistantErrorDomain", 1101) => Some(SpeechError::Unavailable),
        _ if stopping => None,
        _ => Some(SpeechError::Failed),
    }
}

/// Android: what `SpeechRecognizer`'s error `code` means; `None` for a stop that
/// heard something.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn android(code: i32, stopping: bool, heard: bool) -> Option<SpeechError> {
    match code {
        // ERROR_SPEECH_TIMEOUT, ERROR_NO_MATCH, ERROR_CLIENT after a stop.
        5..=7 if stopping && heard => None,
        6 | 7 => Some(SpeechError::NoSpeech),
        3 => Some(SpeechError::AudioCapture),
        9 => Some(SpeechError::NotAllowed),
        // Busy, throttled, or (on-device) a network error: nothing here
        // goes online, so the model isn't usable now.
        1 | 2 | 4 | 8 | 10 | 11 => Some(SpeechError::Unavailable),
        // ERROR_LANGUAGE_NOT_SUPPORTED, ERROR_LANGUAGE_UNAVAILABLE.
        12 | 13 => Some(SpeechError::LanguageNotSupported),
        _ if stopping => None,
        _ => Some(SpeechError::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_errors_mean_what_the_user_can_do() {
        assert_eq!(apple("kAFAssistantErrorDomain", 1110, false), Some(SpeechError::NoSpeech));
        // A stop's cancel ends the session with what it heard.
        assert_eq!(apple("kAFAssistantErrorDomain", 216, true), None);
        assert_eq!(apple("kAFAssistantErrorDomain", 1110, true), None);
        assert_eq!(apple("kAFAssistantErrorDomain", 1700, false), Some(SpeechError::NotAllowed));
        // No on-device model: unavailable, never a server.
        assert_eq!(apple("kLSRErrorDomain", 201, false), Some(SpeechError::Unavailable));
        assert_eq!(apple("NSOSStatusErrorDomain", -1, false), Some(SpeechError::Failed));
    }

    #[test]
    fn android_errors_mean_what_the_user_can_do() {
        assert_eq!(android(7, false, false), Some(SpeechError::NoSpeech));
        assert_eq!(android(7, true, true), None);
        assert_eq!(android(7, true, false), Some(SpeechError::NoSpeech));
        // The on-device service never goes online: a network error means
        // its model can't be used now.
        assert_eq!(android(2, false, false), Some(SpeechError::Unavailable));
        assert_eq!(android(9, false, false), Some(SpeechError::NotAllowed));
        assert_eq!(android(3, false, false), Some(SpeechError::AudioCapture));
        assert_eq!(android(13, false, false), Some(SpeechError::LanguageNotSupported));
        assert_eq!(android(99, false, false), Some(SpeechError::Failed));
        assert_eq!(android(99, true, false), None);
    }
}
