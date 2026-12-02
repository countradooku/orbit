//! Orbit's own tools for the agent ([`AgentToolCommand`], served by
//! `orbit mcp` inside a thread): a message, files or a visual reply handed
//! to the user as a timeline row, and requests the user answers in the
//! thread (a secret, a machine to link) whose answer goes back to the tool
//! call that asked.
//!
//! Requests raised here carry a `provider_ref` starting with
//! [`REF_PREFIX`]: their answer never goes to the agent's session, it goes
//! to the waiting tool call. A secret's value and a pairing code travel in
//! the answer only: the timeline records them as allowed
//! ([`Decision::for_log`]).
//!
//! Also here: who a request really comes from when a subagent raised it
//! ([`crate::provider::AgentEvent::RequestFrom`]), published on the
//! thread's live state.

use std::collections::HashMap;
use std::path::Path;

use orbit_proto::*;

use super::orchestrator::{CommandResult, Outcome, Orchestrator};

/// `provider_ref` of requests the engine raised for an agent tool.
pub(crate) const REF_PREFIX: &str = "orbit:";
/// Files one `send_attachments` call may carry, and their size.
const FILES_MAX: usize = 20;
const FILE_BYTES_MAX: usize = 50 * 1024 * 1024;
/// A visual reply's page.
const HTML_BYTES_MAX: usize = 5 * 1024 * 1024;
/// The choice that answers a secret request with the value saved before.
pub const USE_SAVED: &str = "saved";
/// Where saved secrets live in the keychain: per project.
const SECRET_SCOPE: &str = "agent-requests";
/// The linked machines file in the data folder.
pub const LINKED_FILE: &str = "linked-machines.json";

#[derive(Default)]
pub(crate) struct AgentToolsState {
    next: u64,
    /// Tool calls waiting for the user's answer, by request.
    waits: HashMap<RequestId, Waiting>,
    /// Requests subagents raised, per thread.
    origins: HashMap<ThreadId, Vec<RequestOrigin>>,
    /// Threads the user agreed to move, once their turn ends: the machine.
    pub(crate) moves: Vec<(ThreadId, String)>,
}

struct Waiting {
    kind: Asked,
    reply: tokio::sync::oneshot::Sender<CommandResult>,
}

#[derive(Clone)]
enum Asked {
    Secret { scope: String, name: String },
    Link,
    Continue { machine: String },
}

/// Whether `name` can name a secret: letters, digits, `_`, `-` and `.`,
/// 1 to 100 of them.
pub fn valid_secret_name(name: &str) -> bool {
    (1..=100).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// A mime type for a file by its extension.
pub fn mime_of(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "html" | "htm" => "text/html",
        "md" => "text/markdown",
        "json" => "application/json",
        "csv" => "text/csv",
        "txt" | "log" => "text/plain",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

/// The text an agent receives for an answer with files: the answer, then
/// where each file is on the host.
pub fn answer_with_files(text: &str, files: &[(String, String)]) -> String {
    if files.is_empty() {
        return text.to_owned();
    }
    let mut out = text.trim_end().to_owned();
    out.push_str("\n\nThe user attached these files to the answer (read them from these paths):");
    for (name, path) in files {
        out.push_str(&format!("\n- {name}: {path}"));
    }
    out.trim().to_owned()
}

/// Reads the linked machines (`orbit --host <name>` resolves them).
pub fn read_linked(dir: &Path) -> Vec<LinkedRecord> {
    std::fs::read_to_string(dir.join(LINKED_FILE)).ok().and_then(|t| sonic_rs::from_str(&t).ok()).unwrap_or_default()
}

/// One linked machine, as `linked-machines.json` keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LinkedRecord {
    pub name: String,
    pub address: String,
    pub token: String,
    pub linked_ms: u64,
}

pub(crate) fn save_linked(dir: &Path, machines: &[LinkedRecord]) -> Result<(), String> {
    let text = sonic_rs::to_string_pretty(machines).map_err(|e| e.to_string())?;
    let path = dir.join(LINKED_FILE);
    let tmp = path.with_extension("json.tmp");
    crate::private_fs::write(&tmp, text.as_bytes()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

impl Orchestrator {
    pub(crate) fn agent_tool(&mut self, command: AgentToolCommand) -> Outcome {
        let thread = command.thread();
        let Some(t) = self.store.thread(thread).cloned() else {
            return Outcome::Ready(Err("That thread no longer exists.".into()));
        };
        if t.archived {
            return Outcome::Ready(Err("That thread is archived.".into()));
        }
        match command {
            AgentToolCommand::SendToUser { text, .. } => {
                if text.trim().is_empty() {
                    return Outcome::Ready(Err("Write the message to send.".into()));
                }
                let delivery = Delivery { kind: DeliveryKind::Message, title: String::new(), text, attachments: Vec::new() };
                Outcome::Ready(self.deliver_to_user(thread, delivery))
            }
            AgentToolCommand::SendFiles { title, files, .. } => {
                if files.is_empty() {
                    return Outcome::Ready(Err("Name at least one file to send.".into()));
                }
                if files.len() > FILES_MAX {
                    return Outcome::Ready(Err(format!("Send at most {FILES_MAX} files at a time.")));
                }
                let mut attachments = Vec::new();
                for file in files {
                    if file.data.len() > FILE_BYTES_MAX {
                        return Outcome::Ready(Err(format!("{} is larger than 50 MB.", file.name)));
                    }
                    let mime = if file.mime.is_empty() { mime_of(&file.name).to_owned() } else { file.mime };
                    match self.store.put_blob(file.name.clone(), mime, &file.data) {
                        Ok(a) => attachments.push(a),
                        Err(e) => return Outcome::Ready(Err(format!("Couldn’t store {}: {e}", file.name))),
                    }
                }
                let delivery = Delivery { kind: DeliveryKind::Files, title, text: String::new(), attachments };
                Outcome::Ready(self.deliver_to_user(thread, delivery))
            }
            AgentToolCommand::RenderHtml { title, html, .. } => {
                if html.trim().is_empty() {
                    return Outcome::Ready(Err("Give the page's HTML.".into()));
                }
                if html.len() > HTML_BYTES_MAX {
                    return Outcome::Ready(Err("The page is larger than 5 MB.".into()));
                }
                let title = if title.trim().is_empty() { "Visual reply".to_owned() } else { title.trim().to_owned() };
                let page = match self.store.put_blob(format!("{}.html", file_stem(&title)), "text/html".into(), html.as_bytes()) {
                    Ok(page) => page,
                    Err(e) => return Outcome::Ready(Err(format!("Couldn’t store the page: {e}"))),
                };
                let delivery = Delivery { kind: DeliveryKind::Html, title, text: String::new(), attachments: vec![page] };
                Outcome::Ready(self.deliver_to_user(thread, delivery))
            }
            AgentToolCommand::RequestSecret { name, prompt, .. } => {
                let name = name.trim().to_owned();
                if !valid_secret_name(&name) {
                    return Outcome::Ready(Err("Name the secret with letters, digits, _, - or . (at most 100).".into()));
                }
                let scope = format!("{SECRET_SCOPE}:{}", t.project.map(|p| p.to_string()).unwrap_or_default());
                let saved = self.providers_extra.secrets().has(&scope, &name);
                let choices = if saved { vec![RequestChoice::new(USE_SAVED, "Use the saved value", ChoiceKind::Allow)] } else { Vec::new() };
                let kind = RequestKind::Secret { name: name.clone(), prompt: prompt.trim().to_owned() };
                self.ask_user(thread, kind, choices, Asked::Secret { scope, name })
            }
            AgentToolCommand::RequestLink { .. } | AgentToolCommand::ProposeContinue { .. } if !self.linked_on() => {
                Outcome::Ready(Err(super::guests::LINKED_OFF.into()))
            }
            AgentToolCommand::RequestLink { machine, reason, .. } => {
                let kind = RequestKind::Link { machine: machine.trim().to_owned(), reason: reason.trim().to_owned() };
                self.ask_user(thread, kind, Vec::new(), Asked::Link)
            }
            AgentToolCommand::ProposeContinue { machine, reason, .. } => {
                if machine.trim().is_empty() {
                    return Outcome::Ready(Err("Name the linked machine to continue on.".into()));
                }
                if !read_linked(self.store.dir()).iter().any(|m| m.name.eq_ignore_ascii_case(machine.trim())) {
                    return Outcome::Ready(Err(format!("No machine is linked as “{}”: ask for one with request_link first.", machine.trim())));
                }
                let kind = self.propose_continue(thread, &machine, &reason);
                self.ask_user(thread, kind, Vec::new(), Asked::Continue { machine: machine.trim().to_owned() })
            }
        }
    }

    /// Adds a delivery row and marks the thread for the user.
    fn deliver_to_user(&mut self, thread: ThreadId, delivery: Delivery) -> CommandResult {
        self.store.load_timeline(thread).map_err(|e| e.to_string())?;
        let turn = self.active_turn_number(thread).unwrap_or_else(|| self.store.thread(thread).map(|t| t.turns).unwrap_or(0));
        self.put_item(thread, Item { id: ItemId::new(), turn, status: ItemStatus::Done, body: ItemBody::Delivery(delivery) });
        self.wake(thread);
        if !self.open.contains(&thread) {
            self.update_thread(thread, |t| t.unread = true);
        }
        Ok(Reply::Done)
    }

    /// Raises a request in `thread` and waits for its answer.
    fn ask_user(&mut self, thread: ThreadId, kind: RequestKind, choices: Vec<RequestChoice>, asked: Asked) -> Outcome {
        if let Err(e) = self.store.load_timeline(thread) {
            return Outcome::Ready(Err(e.to_string()));
        }
        self.agent_tools.next += 1;
        let provider_ref = format!("{REF_PREFIX}{}", self.agent_tools.next);
        let turn = self.active_turn_number(thread).unwrap_or_else(|| self.store.thread(thread).map(|t| t.turns).unwrap_or(0));
        let request = AgentRequest { id: RequestId::new(), provider_ref, kind, resolution: None, choices };
        let item = Item { id: ItemId::new(), turn, status: ItemStatus::Streaming, body: ItemBody::Request(request.clone()) };
        let pending = PendingRequest { item: item.id, request: request.clone(), created_ms: now_ms() };
        self.put_item(thread, item);
        self.wake(thread);
        self.update_thread(thread, |t| {
            t.pending.push(pending);
            t.status = ThreadStatus::Waiting;
            t.unread = true;
        });
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.agent_tools.waits.insert(request.id, Waiting { kind: asked, reply: tx });
        Outcome::Deferred(Box::pin(async move {
            rx.await.unwrap_or_else(|_| Err("The request was closed before it was answered.".into()))
        }))
    }

    /// Whether `request` is one of the engine's own (answered here, not by
    /// the agent's session).
    pub(crate) fn is_tool_request(request: &AgentRequest) -> bool {
        request.provider_ref.starts_with(REF_PREFIX)
    }

    /// Answers one of the engine's own requests: the waiting tool call
    /// gets the value (or the refusal), the timeline the logged decision.
    pub(crate) fn resolve_tool_request(&mut self, thread: ThreadId, pending: PendingRequest, decision: Decision) -> CommandResult {
        let request = pending.request.id;
        let Some(waiting) = self.agent_tools.waits.remove(&request) else {
            // The engine restarted, or the tool call gave up: nothing waits.
            self.settle_request(thread, request, Decision::Deny { feedback: "The agent stopped waiting.".into() });
            return Err("The agent stopped waiting for this answer.".into());
        };
        let declined = |what: &str, decision: &Decision| match decision {
            Decision::Deny { feedback } if !feedback.trim().is_empty() => format!("The user declined {what} and said: {}", feedback.trim()),
            _ => format!("The user declined {what}."),
        };
        let secrets = self.providers_extra.secrets();
        let data_dir = self.store.dir().to_path_buf();
        match (waiting.kind, &decision) {
            (Asked::Secret { name, .. }, Decision::Deny { .. } | Decision::Cancel) => {
                let _ = waiting.reply.send(Err(declined(&format!("to share {name}"), &decision)));
            }
            (Asked::Secret { scope, name }, Decision::Secret { value, save }) => {
                if value.is_empty() {
                    self.agent_tools.waits.insert(request, Waiting { kind: Asked::Secret { scope, name }, reply: waiting.reply });
                    return Err("Enter the value, or decline.".into());
                }
                let (value, save) = (value.clone(), *save);
                let _ = waiting.reply.send(Ok(Reply::Text(value.clone())));
                if save {
                    tokio::task::spawn_blocking(move || {
                        if let Err(e) = secrets.set(&scope, &name, &value) {
                            log::warn!("couldn’t save the secret {name}: {e}");
                        }
                    });
                }
            }
            (Asked::Secret { scope, name }, Decision::Choose { id }) if id == USE_SAVED => {
                let reply = waiting.reply;
                tokio::task::spawn_blocking(move || {
                    let value = match secrets.get(&scope, &name) {
                        Ok(Some(value)) => Ok(Reply::Text(value)),
                        Ok(None) => Err(format!("The saved value of {name} is gone; ask again.")),
                        Err(e) => Err(format!("Couldn’t read the saved value of {name}: {e}")),
                    };
                    let _ = reply.send(value);
                });
            }
            (Asked::Continue { .. }, Decision::Deny { .. } | Decision::Cancel) => {
                let _ = waiting.reply.send(Err(declined("to continue on another machine", &decision)));
            }
            (Asked::Continue { machine }, Decision::Allow | Decision::AllowAlways) => {
                // The turn that asked must end before the thread can move:
                // the move starts once it has.
                let reply = waiting.reply;
                let _ = reply.send(Ok(Reply::Text(format!(
                    "The user agreed. End your turn now: the thread then moves to {machine} with its work, and continues there."
                ))));
                self.agent_tools.moves.push((thread, machine));
            }
            (Asked::Link, Decision::Deny { .. } | Decision::Cancel) => {
                let _ = waiting.reply.send(Err(declined("to link a machine", &decision)));
            }
            (Asked::Link, Decision::Link(link)) => {
                let name = link.machine.trim();
                let address = link.address.trim();
                let code = &link.code;
                if name.is_empty() || address.is_empty() {
                    self.agent_tools.waits.insert(request, Waiting { kind: Asked::Link, reply: waiting.reply });
                    return Err("Choose a machine, or give its address.".into());
                }
                let mut machines = read_linked(&data_dir);
                machines.retain(|m| m.name != name);
                machines.push(LinkedRecord { name: name.to_owned(), address: address.to_owned(), token: code.trim().to_owned(), linked_ms: now_ms() });
                if let Err(e) = save_linked(&data_dir, &machines) {
                    self.agent_tools.waits.insert(request, Waiting { kind: Asked::Link, reply: waiting.reply });
                    return Err(format!("Couldn’t save the link: {e}"));
                }
                let _ = waiting.reply.send(Ok(Reply::Text(format!(
                    "Linked {name}. Use `orbit --host {name} …` (or the Orbit tools with host \"{name}\") to start, message and wait on threads there."
                ))));
            }
            (kind, _) => {
                self.agent_tools.waits.insert(request, Waiting { kind, reply: waiting.reply });
                return Err("That answer doesn’t fit this request.".into());
            }
        }
        self.settle_request(thread, request, decision);
        Ok(Reply::Done)
    }

    // ── Who a request comes from ─────────────────────────────────────────

    /// A subagent's request: remember which subagent, by its task's title.
    pub(crate) fn note_request_from(&mut self, thread: ThreadId, provider_ref: &str, task: &str) {
        let Some(request) =
            self.store.thread(thread).and_then(|t| t.pending.iter().find(|p| p.request.provider_ref == provider_ref)).map(|p| p.request.id)
        else {
            return;
        };
        let from = self
            .tool_item(thread, task)
            .and_then(|id| self.item(thread, id))
            .and_then(|item| match item.body {
                ItemBody::Tool(call) if !call.title.trim().is_empty() => Some(call.title.trim().to_owned()),
                _ => None,
            })
            .unwrap_or_else(|| "subagent".to_owned());
        let origins = self.agent_tools.origins.entry(thread).or_default();
        origins.retain(|o| o.request != request);
        origins.push(RequestOrigin { request, from });
        self.publish_live(thread);
    }

    /// Forgets the origin of an answered request.
    pub(crate) fn forget_request_origin(&mut self, thread: ThreadId, request: RequestId) {
        let Some(origins) = self.agent_tools.origins.get_mut(&thread) else { return };
        let before = origins.len();
        origins.retain(|o| o.request != request);
        let changed = origins.len() != before;
        if origins.is_empty() {
            self.agent_tools.origins.remove(&thread);
        }
        if changed {
            self.publish_live(thread);
        }
    }

    pub(crate) fn request_origins(&self, thread: ThreadId) -> Vec<RequestOrigin> {
        self.agent_tools.origins.get(&thread).cloned().unwrap_or_default()
    }

    /// An answer with files as the agent's session receives it.
    pub(crate) fn session_decision(&self, decision: Decision) -> Decision {
        match decision {
            Decision::AnswerWith(answer) => {
                let FilesAnswer { text, attachments } = *answer;
                let files: Vec<(String, String)> = attachments
                    .iter()
                    .filter(|a| a.hash.len() > 2)
                    .map(|a| (a.name.clone(), self.store.blob_path(&a.hash).display().to_string()))
                    .collect();
                Decision::Answer { text: answer_with_files(&text, &files) }
            }
            d => d,
        }
    }
}

fn file_stem(title: &str) -> String {
    let stem: String = title.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '-' }).take(60).collect();
    let stem = stem.trim_matches('-').to_owned();
    if stem.is_empty() { "page".into() } else { stem }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_names_are_plain() {
        assert!(valid_secret_name("OPENAI_API_KEY"));
        assert!(valid_secret_name("stripe.test-key"));
        assert!(!valid_secret_name(""));
        assert!(!valid_secret_name("two words"));
        assert!(!valid_secret_name(&"x".repeat(101)));
    }

    #[test]
    fn answers_name_where_their_files_are() {
        assert_eq!(answer_with_files("Yes", &[]), "Yes");
        let files = [("shot.png".to_owned(), "/data/blobs/ab/abc".to_owned())];
        let text = answer_with_files("Like this", &files);
        assert!(text.starts_with("Like this\n\n"));
        assert!(text.ends_with("- shot.png: /data/blobs/ab/abc"));
    }

    #[test]
    fn files_get_their_type_from_the_extension() {
        assert_eq!(mime_of("Chart.PNG"), "image/png");
        assert_eq!(mime_of("report.html"), "text/html");
        assert_eq!(mime_of("data"), "application/octet-stream");
    }
}
