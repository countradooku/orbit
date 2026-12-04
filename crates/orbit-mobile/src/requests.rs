//! Approvals, questions and plans as the app shows them: one
//! [`RequestCard`] shape for the timeline's inline cards and the Inbox,
//! with the buttons already chosen and labelled, so the app never decides
//! what a provider's request offers.
//!
//! The Inbox is every unanswered request across the host's threads, read
//! from the thread records (`Thread::pending`), so it needs no timeline
//! loaded. It is the app's home tab.

use orbit_proto::{AgentRequest, ChoiceKind, Decision, ProviderKind, RequestKind, Thread};
use serde::{Deserialize, Serialize};

/// What a request asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestType {
    /// Run a command.
    Command,
    /// Change a file.
    FileChange,
    /// Use another tool.
    Tool,
    /// A question with suggested answers or free text.
    Question,
    /// Leave plan mode and carry out a plan.
    Plan,
}

/// How a button reads (its colour and place).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChoiceTone {
    Allow,
    AllowForSession,
    AllowAlways,
    Deny,
    Cancel,
    Other,
}

impl From<ChoiceKind> for ChoiceTone {
    fn from(kind: ChoiceKind) -> Self {
        match kind {
            ChoiceKind::Allow => ChoiceTone::Allow,
            ChoiceKind::AllowForSession => ChoiceTone::AllowForSession,
            ChoiceKind::AllowAlways => ChoiceTone::AllowAlways,
            ChoiceKind::Deny => ChoiceTone::Deny,
            ChoiceKind::Cancel => ChoiceTone::Cancel,
            ChoiceKind::Other => ChoiceTone::Other,
        }
    }
}

/// An answer to a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Allow,
    AllowForSession,
    AllowAlways,
    /// Deny, telling the agent what to do instead (may be empty).
    Deny { feedback: String },
    /// Deny and stop the turn.
    Cancel,
    /// A question's answer: an option's label or free text; several
    /// options one per line.
    Text { text: String },
    /// One of the provider's own choices, by its id.
    Choose { id: String },
}

impl From<Answer> for Decision {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Allow => Decision::Allow,
            Answer::AllowForSession => Decision::AllowForSession,
            Answer::AllowAlways => Decision::AllowAlways,
            Answer::Deny { feedback } => Decision::Deny { feedback },
            Answer::Cancel => Decision::Cancel,
            Answer::Text { text } => Decision::Answer { text },
            Answer::Choose { id } => Decision::Choose { id },
        }
    }
}

/// One button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestChoiceRow {
    pub label: String,
    pub tone: ChoiceTone,
    pub answer: Answer,
}

/// A question's suggested answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOptionRow {
    pub label: String,
    pub description: String,
}

/// A request, ready to draw and answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestCard {
    pub thread: u64,
    /// The timeline item that holds it.
    pub item: u64,
    /// What `answer` takes.
    pub request: u64,
    pub kind: RequestType,
    /// "Run this command?", "Change main.rs?", a question's header.
    pub title: String,
    /// The command, the change's diff, the tool's input, the question or
    /// the plan (Markdown for a plan).
    pub detail: String,
    /// A command's folder or a changed file's path; empty otherwise.
    pub path: String,
    pub options: Vec<QuestionOptionRow>,
    pub multi_select: bool,
    /// The buttons shown, in order (deny first, allow last).
    pub choices: Vec<RequestChoiceRow>,
    /// The rest, for a "More" menu.
    pub more: Vec<RequestChoiceRow>,
    /// Answered already: how ("Allowed", "Denied: …"). Empty while waiting.
    pub resolution: String,
    pub created_ms: u64,
}

/// An Inbox entry: a request and the thread it waits in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItem {
    pub card: RequestCard,
    pub thread_title: String,
    pub project: Option<u64>,
    pub project_name: String,
}

/// The buttons a request offers, split into those shown (deny, allow for
/// the session, allow) and the rest; the same rules as the desktop's cards.
/// `always`: whether Orbit's own "Always allow" is offered when the
/// provider brings no choices (not for Claude Code, whose "always" only
/// ever comes as its own suggestions).
pub fn choices(request: &AgentRequest, always: bool) -> (Vec<RequestChoiceRow>, Vec<RequestChoiceRow>) {
    let row = |label: &str, tone, answer| RequestChoiceRow { label: label.into(), tone, answer };
    let all: Vec<RequestChoiceRow> = match &request.kind {
        RequestKind::Question { .. } => Vec::new(),
        RequestKind::Plan { .. } if request.choices.is_empty() => vec![
            row("Keep planning", ChoiceTone::Deny, Answer::Deny { feedback: String::new() }),
            row("Start building", ChoiceTone::Allow, Answer::Allow),
        ],
        _ if request.choices.is_empty() => {
            let mut all = vec![
                row("Allow", ChoiceTone::Allow, Answer::Allow),
                row("Allow for this session", ChoiceTone::AllowForSession, Answer::AllowForSession),
            ];
            if always {
                all.push(row("Always allow", ChoiceTone::AllowAlways, Answer::AllowAlways));
            }
            all.push(row("Deny", ChoiceTone::Deny, Answer::Deny { feedback: String::new() }));
            all.push(row("Deny and stop", ChoiceTone::Cancel, Answer::Cancel));
            all
        }
        _ => request
            .choices
            .iter()
            .map(|c| RequestChoiceRow { label: c.label.clone(), tone: c.kind.into(), answer: Answer::Choose { id: c.id.clone() } })
            .collect(),
    };
    let mut shown: Vec<(usize, RequestChoiceRow)> = Vec::new();
    let mut more = Vec::new();
    let mut taken = [false; 3];
    for choice in all {
        let slot = match choice.tone {
            ChoiceTone::Deny => Some(0),
            ChoiceTone::AllowForSession => Some(1),
            ChoiceTone::Allow => Some(2),
            _ => None,
        };
        match slot {
            Some(s) if !taken[s] => {
                taken[s] = true;
                shown.push((s, choice));
            }
            _ => more.push(choice),
        }
    }
    shown.sort_by_key(|(s, _)| *s);
    (shown.into_iter().map(|(_, c)| c).collect(), more)
}

/// How an answered request reads.
pub fn resolution_label(request: &AgentRequest, decision: &Decision) -> String {
    // A request Orbit closed itself (a restart, the agent took it back)
    // was never denied by anyone.
    if let Some(reason) = decision.unanswered_reason() {
        return reason.summary().to_owned();
    }
    if let Decision::Choose { id } = decision
        && let Some(choice) = request.choice(id)
    {
        return match choice.kind {
            ChoiceKind::Deny => "Denied".into(),
            ChoiceKind::Cancel => "Denied and stopped".into(),
            _ => format!("Chose “{}”", choice.label),
        };
    }
    match (decision, &request.kind) {
        (Decision::Allow, RequestKind::Plan { .. }) => "Approved".into(),
        (Decision::Deny { .. }, RequestKind::Plan { .. }) => "Kept planning".into(),
        (Decision::Allow, _) => "Allowed".into(),
        (Decision::AllowForSession, _) => "Allowed for this session".into(),
        (Decision::AllowAlways, _) => "Always allowed".into(),
        (Decision::Deny { feedback }, _) if feedback.trim().is_empty() => "Denied".into(),
        (Decision::Deny { feedback }, _) => format!("Denied: “{}”", feedback.trim()),
        (Decision::Cancel, _) => "Denied and stopped".into(),
        (Decision::Answer { text }, _) => format!("Answered: {}", text.replace('\n', ", ")),
        (Decision::Choose { .. }, _) => "Answered".into(),
        (Decision::Secret { save: true, .. }, _) => "Provided and saved".into(),
        (Decision::Secret { .. }, _) => "Provided".into(),
        (Decision::Link(link), _) => format!("Linked {}", link.machine),
        (Decision::AnswerWith(answer), _) => format!("Answered: {}", answer.text.replace('\n', ", ")),
    }
}

/// The last part of a path.
fn file_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The card for `request` in `thread`'s item `item`.
pub fn card(thread: u64, item: u64, request: &AgentRequest, provider: ProviderKind, created_ms: u64) -> RequestCard {
    let (kind, title, detail, path, options, multi_select) = match &request.kind {
        RequestKind::Command { command, cwd, reason } => {
            let title = if reason.trim().is_empty() { "Run this command?".to_owned() } else { reason.trim().to_owned() };
            (RequestType::Command, title, command.clone(), cwd.clone(), Vec::new(), false)
        }
        RequestKind::FileChange { path, diff } => {
            (RequestType::FileChange, format!("Change {}?", file_name(path)), diff.clone(), path.clone(), Vec::new(), false)
        }
        RequestKind::Tool { name, input } => (RequestType::Tool, format!("Use {name}?"), input.clone(), String::new(), Vec::new(), false),
        RequestKind::Question { header, question, options, multi_select } => {
            let title = if header.trim().is_empty() { "Question".to_owned() } else { header.trim().to_owned() };
            let options = options.iter().map(|o| QuestionOptionRow { label: o.label.clone(), description: o.description.clone() }).collect();
            (RequestType::Question, title, question.clone(), String::new(), options, *multi_select)
        }
        RequestKind::Plan { plan } => (RequestType::Plan, "Carry out this plan?".into(), plan.clone(), String::new(), Vec::new(), false),
        // Answered on the desktop (a secret's value, a machine's address);
        // here they read as a tool request with its own words.
        RequestKind::Secret { name, prompt } => (RequestType::Tool, format!("Provide {name}?"), prompt.clone(), String::new(), Vec::new(), false),
        RequestKind::Link { machine, reason } => {
            let title = if machine.trim().is_empty() { "Link a machine?".to_owned() } else { format!("Link {}?", machine.trim()) };
            (RequestType::Tool, title, reason.clone(), String::new(), Vec::new(), false)
        }
    };
    let (choices, more) = choices(request, provider != ProviderKind::Claude);
    RequestCard {
        thread,
        item,
        request: request.id.0,
        kind,
        title,
        detail,
        path,
        options,
        multi_select,
        choices,
        more,
        resolution: request.resolution.as_ref().map(|d| resolution_label(request, d)).unwrap_or_default(),
        created_ms,
    }
}

/// A thread's unanswered requests as Inbox entries.
pub fn inbox_items(thread: &Thread, project_name: &str) -> Vec<InboxItem> {
    if thread.archived {
        return Vec::new();
    }
    thread
        .pending
        .iter()
        .filter(|p| p.request.resolution.is_none())
        .map(|p| InboxItem {
            card: card(thread.id.0, p.item.0, &p.request, thread.config.provider, p.created_ms),
            thread_title: if thread.title.trim().is_empty() { "New thread".into() } else { thread.title.clone() },
            project: thread.project.map(|p| p.0),
            project_name: project_name.to_owned(),
        })
        .collect()
}

/// The Inbox in order: the oldest request first (it has waited longest).
pub fn sort_inbox(items: &mut [InboxItem]) {
    items.sort_by(|a, b| a.card.created_ms.cmp(&b.card.created_ms).then(a.card.thread.cmp(&b.card.thread)).then(a.card.request.cmp(&b.card.request)));
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    use super::*;

    fn request(kind: RequestKind, choices: Vec<RequestChoice>) -> AgentRequest {
        AgentRequest { id: RequestId(7), provider_ref: String::new(), kind, resolution: None, choices }
    }

    #[test]
    fn buttons_follow_the_desktop_rules() {
        let command = request(RequestKind::Command { command: "npm test".into(), cwd: "/w".into(), reason: String::new() }, vec![]);
        let card = card(1, 2, &command, ProviderKind::Codex, 5);
        assert_eq!((card.kind, card.title.as_str(), card.detail.as_str(), card.path.as_str()), (RequestType::Command, "Run this command?", "npm test", "/w"));
        let labels = |rows: &[RequestChoiceRow]| rows.iter().map(|r| r.label.clone()).collect::<Vec<_>>();
        assert_eq!(labels(&card.choices), ["Deny", "Allow for this session", "Allow"]);
        assert_eq!(labels(&card.more), ["Always allow", "Deny and stop"]);
        // Claude brings its own "always"; Orbit doesn't add one.
        let claude = super::card(1, 2, &command, ProviderKind::Claude, 5);
        assert_eq!(labels(&claude.more), ["Deny and stop"]);

        let own = request(
            RequestKind::Tool { name: "Edit".into(), input: "{}".into() },
            vec![
                RequestChoice { id: "yes".into(), label: "Yes".into(), kind: ChoiceKind::Allow },
                RequestChoice { id: "s1".into(), label: "Always allow npm test".into(), kind: ChoiceKind::AllowAlways },
                RequestChoice { id: "no".into(), label: "No".into(), kind: ChoiceKind::Deny },
            ],
        );
        let card = super::card(1, 2, &own, ProviderKind::Claude, 5);
        assert_eq!(labels(&card.choices), ["No", "Yes"]);
        assert_eq!(card.choices[1].answer, Answer::Choose { id: "yes".into() });
        assert_eq!(labels(&card.more), ["Always allow npm test"]);

        let plan = request(RequestKind::Plan { plan: "# Do it".into() }, vec![]);
        let card = super::card(1, 2, &plan, ProviderKind::Claude, 5);
        assert_eq!(labels(&card.choices), ["Keep planning", "Start building"]);

        let mut question = request(
            RequestKind::Question { header: "Pick".into(), question: "Which?".into(), options: vec!["A".into(), "B".into()], multi_select: true },
            vec![],
        );
        let card = super::card(1, 2, &question, ProviderKind::Claude, 5);
        assert!(card.choices.is_empty() && card.more.is_empty());
        assert_eq!((card.options.len(), card.multi_select, card.title.as_str()), (2, true, "Pick"));
        question.resolution = Some(Decision::Answer { text: "A\nB".into() });
        assert_eq!(super::card(1, 2, &question, ProviderKind::Claude, 5).resolution, "Answered: A, B");
        assert_eq!(Decision::from(Answer::Text { text: "x".into() }), Decision::Answer { text: "x".into() });
    }

    #[test]
    fn the_inbox_lists_unanswered_requests_oldest_first() {
        let pending = |id: u64, created_ms: u64, resolved: bool| PendingRequest {
            item: ItemId(id),
            request: AgentRequest {
                id: RequestId(id),
                provider_ref: String::new(),
                kind: RequestKind::FileChange { path: "src/main.rs".into(), diff: "+x".into() },
                resolution: resolved.then_some(Decision::Allow),
                choices: vec![],
            },
            created_ms,
        };
        let thread = Thread {
            id: ThreadId(3),
            title: "Fix".into(),
            pending: vec![pending(1, 50, false), pending(2, 10, false), pending(3, 5, true)],
            ..Default::default()
        };
        let mut items = inbox_items(&thread, "orbit");
        sort_inbox(&mut items);
        assert_eq!(items.iter().map(|i| i.card.request).collect::<Vec<_>>(), [2, 1]);
        assert_eq!(items[0].card.title, "Change main.rs?");
        assert_eq!(items[0].project_name, "orbit");
        let archived = Thread { archived: true, ..thread };
        assert!(inbox_items(&archived, "").is_empty());
    }
}
