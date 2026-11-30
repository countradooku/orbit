//! Pi adapter against a scripted fake `pi --mode rpc`.

#[path = "support/agent.rs"]
mod support;

use orbit_core::provider::{self, AgentEvent, BlockKind, Launch, SessionInput, TurnOutcome};
use orbit_proto::*;
use sonic_rs::{JsonValueTrait, Value, json};
use support::*;

fn handlers() -> Value {
    json!({
        "get_available_models": {"models": [
            {"provider": "anthropic", "id": "claude-sonnet", "name": "Claude Sonnet", "contextWindow": 200000},
            {"provider": "openai", "id": "gpt-5", "contextWindow": 400000}
        ]},
        "get_state": {"sessionFile": "/home/u/.pi/sessions/s1.jsonl", "model": {"provider": "anthropic", "id": "claude-sonnet"},
                      "thinkingLevel": "medium", "isStreaming": false},
        "get_session_stats": {"contextUsage": {"tokens": 4200, "contextWindow": 200000}},
        "set_model": {}, "set_thinking_level": {}, "abort": {}
    })
}

fn pi_config() -> ThreadConfig {
    ThreadConfig {
        provider: ProviderKind::Pi,
        model: "openai/gpt-5".into(),
        options: vec![OptionValue { id: "thinking".into(), value: OptionSetting::Choice("high".into()) }],
        access: Access::Full,
        ..Default::default()
    }
}

fn text_delta(index: u64, delta: &str) -> Value {
    json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "contentIndex": index, "delta": delta}})
}

#[tokio::test]
async fn a_turn_streams_text_and_tools_and_reports_usage() {
    let fake = Fake::new(
        "pi",
        json!({"protocol": "pi", "handlers": handlers(), "steps": [
            {"expect": "prompt", "result": {}},
            {"send": {"type": "agent_start"}},
            {"send": {"type": "message_start", "message": {"role": "assistant"}}},
            {"send": text_delta(0, "Running ")},
            {"send": text_delta(0, "tests")},
            {"send": {"type": "message_update", "assistantMessageEvent": {"type": "text_end", "contentIndex": 0, "content": "Running tests"}}},
            {"send": {"type": "tool_execution_start", "toolCallId": "t1", "toolName": "bash", "args": {"command": "cargo test"}}},
            {"send": {"type": "tool_execution_update", "toolCallId": "t1", "partialResult": {"content": [{"type": "text", "text": "ok 1"}]}}},
            {"send": {"type": "tool_execution_update", "toolCallId": "t1", "partialResult": {"content": [{"type": "text", "text": "ok 1\nok 2"}]}}},
            {"send": {"type": "tool_execution_end", "toolCallId": "t1", "result": {"content": [{"type": "text", "text": "ok 1\nok 2\ndone"}]}, "isError": false}},
            {"send": {"type": "message_end", "message": {"role": "assistant", "stopReason": "stop",
                       "usage": {"input": 300, "output": 40, "cacheRead": 10, "cacheWrite": 0, "totalTokens": 350, "cost": {"total": 0.002}}}}},
            {"send": {"type": "agent_end"}}
        ]}),
    );
    let (session, rx) = fake.start(ProviderKind::Pi, fake.spec(pi_config()));
    session.send(SessionInput::Prompt { uuid: "u1".into(), text: "test it".into(), attachments: vec![], steer: false });
    let events = until(&rx, finished).await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Ready { session_id, .. } if session_id == "/home/u/.pi/sessions/s1.jsonl")));
    let catalog = events.iter().find_map(|e| match e { AgentEvent::Catalog(info) => Some(info.clone()), _ => None }).unwrap();
    assert_eq!(catalog.models[0].slug, "anthropic/claude-sonnet");
    assert!(catalog.models[0].is_default);
    assert!(events.iter().any(|e| matches!(e, AgentEvent::BlockDone { kind: BlockKind::Text, text, .. } if text == "Running tests")));
    let outputs: Vec<&str> = events.iter().filter_map(|e| match e { AgentEvent::ToolOutput { text, .. } => Some(text.as_str()), _ => None }).collect();
    assert_eq!(outputs, ["ok 1", "\nok 2"], "only what is new is forwarded");
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolFinished { output, .. } if output.ends_with("done"))));
    let AgentEvent::TurnFinished { outcome, usage, .. } = events.last().unwrap() else { panic!() };
    assert_eq!(*outcome, TurnOutcome::Completed);
    assert_eq!((usage.input_tokens, usage.output_tokens, usage.cost_micros), (300, 40, 2_000));

    // Model and thinking level were set live, before the prompt.
    let set = &fake.sent("type", "set_model")[0];
    assert_eq!((str_at(set, &["provider"]), str_at(set, &["modelId"])), (Some("openai"), Some("gpt-5")));
    assert_eq!(str_at(&fake.sent("type", "set_thinking_level")[0], &["level"]), Some("high"));
    assert_eq!(fake.args()[..2], ["--mode", "rpc"]);
    session.send(SessionInput::Shutdown);
}

#[tokio::test]
async fn steering_is_native_and_stop_waits_for_pi() {
    let fake = Fake::new(
        "pi",
        json!({"protocol": "pi", "handlers": handlers(), "steps": [
            {"expect": "prompt", "result": {}},
            {"send": {"type": "agent_start"}},
            {"expect": "prompt", "result": {}},
            {"expect": "abort", "result": {}},
            {"send": {"type": "agent_end", "aborted": true}}
        ]}),
    );
    let (session, rx) = fake.start(ProviderKind::Pi, fake.spec(pi_config()));
    session.send(SessionInput::Prompt { uuid: "u1".into(), text: "start".into(), attachments: vec![], steer: false });
    until(&rx, |e| matches!(e, AgentEvent::TurnStarted { .. })).await;
    session.send(SessionInput::Prompt { uuid: "u2".into(), text: "also this".into(), attachments: vec![], steer: true });
    until(&rx, |e| matches!(e, AgentEvent::PromptAccepted { uuid } if uuid == "u2")).await;
    let steer = &fake.sent("type", "prompt")[1];
    assert_eq!(str_at(steer, &["streamingBehavior"]), Some("steer"));
    session.send(SessionInput::Interrupt);
    let events = until(&rx, finished).await;
    assert!(matches!(events.last(), Some(AgentEvent::TurnFinished { outcome: TurnOutcome::Interrupted, .. })));
    session.send(SessionInput::Shutdown);
}

#[tokio::test]
async fn extension_questions_become_requests() {
    let fake = Fake::new(
        "pi",
        json!({"protocol": "pi", "handlers": handlers(), "steps": [
            {"expect": "prompt", "result": {}},
            {"send": {"type": "extension_ui_request", "id": "q1", "method": "confirm", "title": "Allow bash?", "message": "rm -rf build"}},
            {"awaitResponse": "q1"},
            {"send": {"type": "agent_end"}}
        ]}),
    );
    let (session, rx) = fake.start(ProviderKind::Pi, fake.spec(pi_config()));
    session.send(SessionInput::Prompt { uuid: "u1".into(), text: "clean".into(), attachments: vec![], steer: false });
    let events = until(&rx, |e| matches!(e, AgentEvent::Request { .. })).await;
    let AgentEvent::Request { provider_ref, kind, .. } = events.last().unwrap().clone() else { panic!() };
    assert_eq!(kind, RequestKind::Tool { name: "Allow bash?".into(), input: "rm -rf build".into() });
    session.send(SessionInput::Resolve { provider_ref, decision: Decision::Allow });
    until(&rx, finished).await;
    let answer = &fake.sent("type", "extension_ui_response")[0];
    assert_eq!(str_at(answer, &["id"]), Some("q1"));
    assert_eq!(answer.get("confirmed").and_then(|v| v.as_bool()), Some(true));
    session.send(SessionInput::Shutdown);
}

fn consent_script() -> Value {
    json!({"protocol": "pi", "handlers": handlers(), "steps": [
        {"expect": "prompt", "result": {}},
        {"send": {"type": "agent_start"}},
        {"send": {"type": "agent_end"}}
    ]})
}

fn ask_config(access: Access) -> ThreadConfig {
    ThreadConfig { access, ..pi_config() }
}

/// The session's first request: Orbit's consent card.
async fn consent_request(rx: &Events) -> (Vec<AgentEvent>, String, RequestKind) {
    let events = until(rx, |e| matches!(e, AgentEvent::Request { .. })).await;
    let AgentEvent::Request { provider_ref, kind, .. } = events.last().unwrap().clone() else { panic!() };
    (events, provider_ref, kind)
}

#[tokio::test]
async fn ask_holds_the_prompt_until_the_user_accepts_full_access() {
    let fake = Fake::new("pi", consent_script());
    let (session, rx) = fake.start(ProviderKind::Pi, fake.spec(ask_config(Access::Ask)));
    session.send(SessionInput::Prompt { uuid: "u1".into(), text: "deploy".into(), attachments: vec![], steer: false });
    let (events, provider_ref, kind) = consent_request(&rx).await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::TurnStarted { prompt: Some(u) } if u == "u1")));
    let RequestKind::Tool { input, .. } = &kind else { panic!("{kind:?}") };
    assert!(input.contains("Ask first") && input.contains("without asking"), "{input}");
    // Give a prompt that skipped the consent time to arrive; none may.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(fake.sent("type", "prompt").is_empty(), "no prompt before consent: {:#?}", fake.received());
    // A steer while waiting must not slip past the card either.
    session.send(SessionInput::Prompt { uuid: "u2".into(), text: "and this".into(), attachments: vec![], steer: true });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(fake.sent("type", "prompt").is_empty(), "a steer waits for consent too");

    session.send(SessionInput::Resolve { provider_ref, decision: Decision::AllowForSession });
    until(&rx, finished).await;
    let prompts = fake.sent("type", "prompt");
    assert_eq!(str_at(&prompts[0], &["message"]), Some("deploy"));
    session.send(SessionInput::Shutdown);
}

#[tokio::test]
async fn denying_consent_leaves_the_prompt_unsent() {
    let fake = Fake::new("pi", consent_script());
    let (session, rx) = fake.start(ProviderKind::Pi, fake.spec(ask_config(Access::AutoEdit)));
    session.send(SessionInput::Prompt { uuid: "u1".into(), text: "rm -rf".into(), attachments: vec![], steer: false });
    let (_, provider_ref, _) = consent_request(&rx).await;
    session.send(SessionInput::Resolve { provider_ref, decision: Decision::Deny { feedback: String::new() } });
    let events = until(&rx, finished).await;
    assert!(matches!(events.last(), Some(AgentEvent::TurnFinished { outcome: TurnOutcome::Interrupted, .. })));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(fake.sent("type", "prompt").is_empty(), "a denied prompt never reaches Pi: {:#?}", fake.received());
    session.send(SessionInput::Shutdown);
}

#[tokio::test]
async fn stopping_while_consent_is_pending_leaves_the_prompt_unsent() {
    let fake = Fake::new("pi", consent_script());
    let (session, rx) = fake.start(ProviderKind::Pi, fake.spec(ask_config(Access::Ask)));
    session.send(SessionInput::Prompt { uuid: "u1".into(), text: "go".into(), attachments: vec![], steer: false });
    let (_, provider_ref, _) = consent_request(&rx).await;
    session.send(SessionInput::Interrupt);
    let events = until(&rx, finished).await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::RequestWithdrawn { provider_ref: r } if *r == provider_ref)));
    assert!(matches!(events.last(), Some(AgentEvent::TurnFinished { outcome: TurnOutcome::Interrupted, .. })));
    assert!(fake.sent("type", "prompt").is_empty());
    assert!(fake.sent("type", "abort").is_empty(), "Pi had nothing to abort");
    session.send(SessionInput::Shutdown);
}

#[tokio::test]
async fn allowing_once_asks_again_for_the_next_prompt() {
    let fake = Fake::new(
        "pi",
        json!({"protocol": "pi", "handlers": handlers(), "steps": [
            {"expect": "prompt", "result": {}},
            {"send": {"type": "agent_end"}}
        ]}),
    );
    let (session, rx) = fake.start(ProviderKind::Pi, fake.spec(ask_config(Access::Ask)));
    session.send(SessionInput::Prompt { uuid: "u1".into(), text: "one".into(), attachments: vec![], steer: false });
    let (_, provider_ref, _) = consent_request(&rx).await;
    session.send(SessionInput::Resolve { provider_ref, decision: Decision::Allow });
    until(&rx, finished).await;
    session.send(SessionInput::Prompt { uuid: "u2".into(), text: "two".into(), attachments: vec![], steer: false });
    consent_request(&rx).await;
    assert_eq!(fake.sent("type", "prompt").len(), 1, "the second prompt waits for its own consent");
    session.send(SessionInput::Shutdown);
}

#[tokio::test]
async fn readonly_limits_pi_to_its_read_only_tools_without_asking() {
    let fake = Fake::new("pi", consent_script());
    let (session, rx) = fake.start(ProviderKind::Pi, fake.spec(ask_config(Access::Readonly)));
    session.send(SessionInput::Prompt { uuid: "u1".into(), text: "review".into(), attachments: vec![], steer: false });
    let events = until(&rx, finished).await;
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::Request { .. })), "enforced, so nothing to consent to");
    let args = fake.args();
    let at = args.iter().position(|a| a == "--tools").expect("--tools passed");
    assert_eq!(args[at + 1], provider::pi::READONLY_TOOLS);
    assert_eq!(fake.sent("type", "prompt").len(), 1);
    session.send(SessionInput::Shutdown);
}

#[tokio::test]
async fn readonly_asks_when_the_users_arguments_choose_the_tools() {
    let fake = Fake::new("pi", consent_script());
    let mut spec = fake.spec(ask_config(Access::Readonly));
    spec.args = vec!["--tools".into(), "read,bash".into()];
    let (session, rx) = fake.start(ProviderKind::Pi, spec);
    session.send(SessionInput::Prompt { uuid: "u1".into(), text: "review".into(), attachments: vec![], steer: false });
    let (_, _, kind) = consent_request(&rx).await;
    let RequestKind::Tool { input, .. } = &kind else { panic!() };
    assert!(input.contains("Readonly"), "{input}");
    assert_eq!(fake.args().iter().filter(|a| *a == "--tools").count(), 1, "the user's choice is not overridden");
    assert!(fake.sent("type", "prompt").is_empty());
    session.send(SessionInput::Shutdown);
}

#[tokio::test]
async fn probe_lists_models_without_a_session() {
    let fake = Fake::new("pi", json!({"protocol": "pi", "handlers": handlers(), "steps": []}));
    let info = provider::probe(Launch::builtin(ProviderKind::Pi, Some(fake.exe.clone()), Vec::new())).await;
    assert!(info.installed, "{info:?}");
    assert_eq!(info.models.len(), 2);
    assert_eq!(info.signed_in, Some(true));
    assert!(fake.args().contains(&"--no-session".to_owned()));
}
