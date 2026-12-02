//! Orbit's own agent tools: deliveries, secrets, links and answers with
//! files.

use orbit_proto::*;

use super::Harness;

fn tool(h: &Harness, command: AgentToolCommand) -> Result<Reply, String> {
    h.engine.call(Command::AgentTool(command)).recv().unwrap()
}

fn deliveries(h: &Harness) -> Vec<Delivery> {
    let mut items: Vec<&Item> = h.items.values().filter(|i| matches!(i.body, ItemBody::Delivery(_))).collect();
    items.sort_by_key(|i| i.id.0);
    items
        .into_iter()
        .map(|i| match &i.body {
            ItemBody::Delivery(d) => d.clone(),
            _ => unreachable!(),
        })
        .collect()
}

#[test]
fn messages_files_and_pages_reach_the_timeline() {
    let mut h = Harness::new();
    let id = h.new_thread();
    tool(&h, AgentToolCommand::SendToUser { thread: id, text: "The deploy is done.".into() }).unwrap();
    let file = AgentFile { name: "report.csv".into(), mime: String::new(), data: b"a,b\n1,2\n".to_vec() };
    tool(&h, AgentToolCommand::SendFiles { thread: id, title: "Results".into(), files: vec![file] }).unwrap();
    tool(&h, AgentToolCommand::RenderHtml { thread: id, title: "Load chart".into(), html: "<h1>Load</h1>".into() }).unwrap();
    h.wait("three deliveries", |h| deliveries(h).len() == 3);
    let got = deliveries(&h);
    assert_eq!(got[0].kind, DeliveryKind::Message);
    assert_eq!(got[0].text, "The deploy is done.");
    assert_eq!(got[1].kind, DeliveryKind::Files);
    assert_eq!(got[1].attachments[0].mime, "text/csv", "the type comes from the name");
    assert_eq!(got[2].kind, DeliveryKind::Html);
    assert_eq!(got[2].attachments[0].mime, "text/html");
    let Reply::Bytes(page) = h.call(Command::ReadBlob { hash: got[2].attachments[0].hash.clone() }) else { panic!() };
    assert_eq!(page, b"<h1>Load</h1>");
    // Empty calls are refused, not shown.
    assert!(tool(&h, AgentToolCommand::SendToUser { thread: id, text: "  ".into() }).is_err());
    assert!(tool(&h, AgentToolCommand::SendFiles { thread: id, title: String::new(), files: vec![] }).is_err());
}

#[test]
fn a_secret_goes_to_the_tool_call_and_never_into_the_log() {
    let mut h = Harness::new();
    let id = h.new_thread();
    let waiting = h.engine.call(Command::AgentTool(AgentToolCommand::RequestSecret {
        thread: id,
        name: "STRIPE_KEY".into(),
        prompt: "To run the payment tests".into(),
    }));
    h.wait("the request", |h| !h.thread(id).pending.is_empty());
    let pending = h.thread(id).pending[0].clone();
    assert!(matches!(&pending.request.kind, RequestKind::Secret { name, .. } if name == "STRIPE_KEY"));
    assert_eq!(h.thread(id).status, ThreadStatus::Waiting);
    // A wrong kind of answer is refused and the request stays.
    let wrong = h.engine.call(Command::Resolve { thread: id, request: pending.request.id, decision: Decision::Allow }).recv().unwrap();
    assert!(wrong.is_err());
    h.call(Command::Resolve {
        thread: id,
        request: pending.request.id,
        decision: Decision::Secret { value: "sk_test_42".into(), save: false },
    });
    assert_eq!(waiting.recv().unwrap(), Ok(Reply::Text("sk_test_42".into())));
    h.wait("the card to close", |h| h.thread(id).pending.is_empty());
    let card = h.items.get(&pending.item).unwrap();
    let ItemBody::Request(request) = &card.body else { panic!() };
    assert_eq!(request.resolution, Some(Decision::Allow), "the value is not kept");
    assert!(!format!("{:?}", h.items).contains("sk_test_42"));
    assert_eq!(h.thread(id).status, ThreadStatus::Idle);
}

#[test]
fn a_declined_secret_or_link_fails_the_tool_call() {
    let mut h = Harness::new();
    let mut settings = Settings::default();
    settings.labs.linked_environments = true;
    h.call(Command::UpdateSettings { settings: Box::new(settings) });
    let id = h.new_thread();
    let secret = h.engine.call(Command::AgentTool(AgentToolCommand::RequestSecret { thread: id, name: "TOKEN".into(), prompt: String::new() }));
    h.wait("the request", |h| !h.thread(id).pending.is_empty());
    let request = h.thread(id).pending[0].request.id;
    h.call(Command::Resolve { thread: id, request, decision: Decision::Deny { feedback: "Use the sandbox".into() } });
    let refused = secret.recv().unwrap().unwrap_err();
    assert!(refused.contains("declined") && refused.contains("Use the sandbox"), "{refused}");
    assert!(tool(&h, AgentToolCommand::RequestSecret { thread: id, name: "two words".into(), prompt: String::new() }).is_err());

    let link = h.engine.call(Command::AgentTool(AgentToolCommand::RequestLink { thread: id, machine: String::new(), reason: "Run the GPU tests there".into() }));
    h.wait("the link request", |h| h.thread(id).pending.iter().any(|p| matches!(p.request.kind, RequestKind::Link { .. })));
    let request = h.thread(id).pending[0].request.id;
    h.call(Command::Resolve { thread: id, request, decision: Decision::Cancel });
    assert!(link.recv().unwrap().is_err());
}

#[test]
fn a_linked_machine_is_kept_for_the_cli() {
    let mut h = Harness::new();
    let mut settings = Settings::default();
    settings.labs.linked_environments = true;
    h.call(Command::UpdateSettings { settings: Box::new(settings) });
    let id = h.new_thread();
    let dir = h._dir.as_ref().unwrap().path().to_owned();
    let link = h.engine.call(Command::AgentTool(AgentToolCommand::RequestLink { thread: id, machine: "studio".into(), reason: String::new() }));
    h.wait("the link request", |h| !h.thread(id).pending.is_empty());
    let pending = h.thread(id).pending[0].clone();
    assert!(matches!(&pending.request.kind, RequestKind::Link { machine, .. } if machine == "studio"));
    h.call(Command::Resolve {
        thread: id,
        request: pending.request.id,
        decision: Decision::link("studio", "ws://studio.local:7420", "tok-1"),
    });
    let Ok(Reply::Text(text)) = link.recv().unwrap() else { panic!() };
    assert!(text.contains("orbit --host studio"), "{text}");
    let saved = crate::engine::agent_tools_linked(&dir);
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].name.as_str(), saved[0].address.as_str(), saved[0].token.as_str()), ("studio", "ws://studio.local:7420", "tok-1"));
    h.wait("the card to close", |h| h.thread(id).pending.is_empty());
    let ItemBody::Request(request) = &h.items[&pending.item].body else { panic!() };
    assert_eq!(request.resolution, Some(Decision::Allow), "the code is not kept in the timeline");
}

#[test]
fn an_answer_with_files_tells_the_agent_where_they_are() {
    let mut h = Harness::new();
    let id = h.new_thread();
    h.send(id, "ask");
    h.wait("the request", |h| !h.thread(id).pending.is_empty());
    let request = h.thread(id).pending[0].request.id;
    let Reply::Blob(file) = h.call(Command::PutBlob { name: "mock.png".into(), mime: "image/png".into(), data: vec![1, 2, 3] }) else { panic!() };
    h.call(Command::Resolve { thread: id, request, decision: Decision::answer_with("Like this", vec![file]) });
    h.wait("the answer", |h| h.thread(id).pending.is_empty());
    let resolution = h.items.values().find_map(|i| match &i.body {
        ItemBody::Request(r) if r.id == request => r.resolution.clone(),
        _ => None,
    });
    assert_eq!(resolution, Some(Decision::Answer { text: "Like this\n\nAttached: mock.png".into() }));
}
