//! Text generation through Settings › Source control: a model API backend,
//! a per-task model, the writing style and the Test button.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::*;

/// A loopback server answering every request with a chat completion whose
/// text is `answer`; it records the request bodies.
fn completions(answer: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut request = Vec::new();
            let mut buf = [0u8; 8192];
            while let Ok(n) = stream.read(&mut buf) {
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).into_owned();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        log.lock().unwrap().push(text[end + 4..].to_owned());
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let body = format!(r#"{{"choices":[{{"message":{{"content":{}}}}}]}}"#, sonic_rs::to_string(answer).unwrap());
            let response = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (endpoint, seen)
}

fn settings(h: &Harness) -> SourceControlSettings {
    match h.call(Command::Forge(ForgeCommand::SourceControl)) {
        Reply::Forge(ForgeReply::SourceControl(s)) => *s,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_api_backend_writes_branch_names_with_the_tasks_own_model() {
    let h = Harness::new();
    let (endpoint, seen) = completions("Sure! `feat/Remember Where People Were`");
    let mut s = settings(&h);
    assert_eq!(s.text.backend, TextBackend::Agent, "the coding agent by default");
    s.text.backend = TextBackend::Compatible;
    s.text.endpoint = format!("{endpoint}/");
    s.text.model = "llama3.2".into();
    s.text.set_own_model(TextTaskKind::BranchName, "qwen2.5-coder");
    s.text.style = WritingStyle::Conventional;
    assert_eq!(h.call(Command::Forge(ForgeCommand::SetSourceControl { settings: Box::new(s) })), Reply::Done);
    assert_eq!(settings(&h).text.endpoint, endpoint, "saved sanitized");

    let reply = h.call(Command::GenerateText { thread: None, task: TextTask::BranchName, input: "Return people to where they were".into() });
    assert_eq!(reply, Reply::Text("feat/remember-where-people-were".into()), "the name in backticks, made valid");
    let bodies = seen.lock().unwrap().clone();
    assert!(bodies[0].contains(r#""model":"qwen2.5-coder""#), "{}", bodies[0]);
    assert!(bodies[0].contains("feat/"), "Conventional Commits asks for a type prefix: {}", bodies[0]);

    // A commit message uses the shared model and the style.
    h.call(Command::GenerateText { thread: None, task: TextTask::CommitMessage, input: "diff --git a/x b/x".into() });
    let bodies = seen.lock().unwrap().clone();
    assert!(bodies[1].contains(r#""model":"llama3.2""#) && bodies[1].contains("Conventional Commits"), "{}", bodies[1]);
}

#[test]
fn test_writes_a_sample_with_unsaved_settings() {
    let h = Harness::new();
    let (endpoint, seen) = completions("fix-login-redirect");
    let mut s = SourceControlSettings::default();
    s.text.backend = TextBackend::Compatible;
    s.text.endpoint = endpoint;
    let test = Command::Forge(ForgeCommand::TestTextGeneration { task: TextTaskKind::BranchName, settings: Box::new(s) });
    assert_eq!(h.call(test), Reply::Text("fix-login-redirect".into()));
    assert!(seen.lock().unwrap()[0].contains("redirect_after_login"), "a sample diff");
    assert_eq!(settings(&h).text.backend, TextBackend::Agent, "nothing saved");

    // A backend that needs a key says so.
    let mut s = SourceControlSettings::default();
    s.text.backend = TextBackend::OpenAi;
    let test = Command::Forge(ForgeCommand::TestTextGeneration { task: TextTaskKind::CommitMessage, settings: Box::new(s) });
    let err = h.engine.call(test).recv().unwrap().unwrap_err();
    assert!(err.contains("OpenAI API key"), "{err}");
}
