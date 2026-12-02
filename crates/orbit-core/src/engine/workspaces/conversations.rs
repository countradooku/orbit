//! Conversations from other tools, imported as threads: Claude Code, Codex
//! and Pi sessions of the last month, and T3 Code's own threads.
//!
//! * **Reading** never changes anything: transcripts are read as files, and
//!   T3 Code's `statev2.sqlite` through `sqlite3 -readonly`.
//! * **Importing** makes one thread per conversation in the project of its
//!   repository (added when it is not a project yet), with its last
//!   [`IMPORTED_MESSAGES`] messages in the timeline.
//! * **Continuing**: an imported Claude Code thread keeps the session id,
//!   and its first turn forks that session (`--fork-session`), so the agent
//!   has the whole conversation natively and the user's own transcript is
//!   never written to. Other agents' and T3 Code's threads get a portable
//!   handoff of the copied messages instead. Which threads still wait for
//!   that first turn is kept in `<data>/imported-sessions.bin`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use orbit_proto::*;

use super::super::orchestrator::{CommandResult, Orchestrator, Outcome};
use super::history::{self, HistoryDirs};

pub(crate) const FILE: &str = "imported-sessions.bin";
const VERSION: u8 = 1;
/// Conversations listed at most, newest first.
const MAX_LISTED: usize = 300;
/// Bytes of one transcript read at most.
const MAX_TRANSCRIPT: u64 = 32 * 1024 * 1024;

/// A thread made from another tool's conversation.
#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
#[derive(wincode::SchemaWrite, wincode::SchemaRead)]
pub(crate) struct Imported {
    pub(crate) thread: ThreadId,
    pub(crate) source: SessionSource,
    /// The conversation's id where it came from.
    pub(crate) id: String,
    /// Its first turn here forked the session or handed the context off.
    pub(crate) continued: bool,
}

pub(crate) fn load(path: &Path) -> Vec<Imported> {
    let Ok(bytes) = std::fs::read(path) else { return Vec::new() };
    match bytes.split_first() {
        Some((&VERSION, rest)) => decode(rest).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn save(path: &Path, all: &[Imported]) -> std::io::Result<()> {
    let mut bytes = vec![VERSION];
    encode_into(&all.to_vec(), &mut bytes);
    let tmp = path.with_extension("bin.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// One message of a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Message {
    pub(crate) user: bool,
    pub(crate) text: String,
}

/// A conversation read whole.
#[derive(Clone, Debug, Default)]
pub(crate) struct Conversation {
    pub(crate) id: String,
    pub(crate) cwd: String,
    pub(crate) title: String,
    pub(crate) model: String,
    pub(crate) messages: Vec<Message>,
}

fn source_kind(source: SessionSource) -> ProviderKind {
    match source {
        SessionSource::Codex => ProviderKind::Codex,
        SessionSource::Pi => ProviderKind::Pi,
        SessionSource::Claude | SessionSource::T3Code => ProviderKind::Claude,
    }
}

/// The text of a message's `content`: a string, or the text parts of a
/// list (`text`, `input_text`, `output_text`); tool calls and results are
/// left out.
fn content_text(content: &sonic_rs::Value) -> String {
    use sonic_rs::{JsonContainerTrait as _, JsonValueTrait as _};
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    let Some(parts) = content.as_array() else { return String::new() };
    let texts: Vec<&str> = parts
        .iter()
        .filter(|p| matches!(p.get("type").and_then(|t| t.as_str()), Some("text" | "input_text" | "output_text")))
        .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
        .collect();
    texts.join("\n\n")
}

/// Messages the agent wrote for itself, not the user's words.
fn is_scaffolding(text: &str) -> bool {
    let text = text.trim_start();
    text.is_empty()
        || ["<command-", "<local-command", "<environment_context>", "<user_instructions>", "<system-reminder>", "# AGENTS.md instructions", "Caveat: The messages below"]
            .iter()
            .any(|p| text.starts_with(p))
}

/// Reads a transcript of `source` (JSON lines).
pub(crate) fn read_transcript(source: SessionSource, file: &Path) -> Option<Conversation> {
    use std::io::Read as _;
    use sonic_rs::JsonValueTrait as _;
    let mut bytes = Vec::new();
    std::fs::File::open(file).ok()?.take(MAX_TRANSCRIPT).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Conversation { id: file.file_stem()?.to_string_lossy().into_owned(), ..Default::default() };
    let mut summary = None;
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(value) = sonic_rs::from_str::<sonic_rs::Value>(line) else { continue };
        let kind = value.get("type").and_then(|t| t.as_str()).unwrap_or_default();
        let str_of = |v: Option<&sonic_rs::Value>| v.and_then(|v| v.as_str()).map(str::to_owned);
        let mut push = |user: bool, text: String| {
            if !is_scaffolding(&text) {
                out.messages.push(Message { user, text: text.trim().to_owned() });
            }
        };
        match source {
            SessionSource::Claude => {
                if out.cwd.is_empty()
                    && let Some(cwd) = str_of(value.get("cwd"))
                {
                    out.cwd = cwd;
                }
                if let Some(id) = str_of(value.get("sessionId")) {
                    out.id = id;
                }
                match kind {
                    "summary" => summary = str_of(value.get("summary")),
                    "user" | "assistant" if value.get("isMeta").and_then(|m| m.as_bool()) != Some(true) => {
                        let Some(message) = value.get("message") else { continue };
                        if kind == "assistant"
                            && let Some(model) = str_of(message.get("model")).filter(|m| !m.starts_with('<'))
                        {
                            out.model = model;
                        }
                        if let Some(content) = message.get("content") {
                            push(kind == "user", content_text(content));
                        }
                    }
                    _ => {}
                }
            }
            SessionSource::Codex => {
                let Some(payload) = value.get("payload") else { continue };
                match kind {
                    "session_meta" => {
                        out.id = str_of(payload.get("id")).unwrap_or(out.id.clone());
                        out.cwd = str_of(payload.get("cwd")).unwrap_or_default();
                    }
                    "turn_context" => out.model = str_of(payload.get("model")).unwrap_or(out.model.clone()),
                    "response_item" if payload.get("type").and_then(|t| t.as_str()) == Some("message") => {
                        let role = payload.get("role").and_then(|r| r.as_str()).unwrap_or_default();
                        if matches!(role, "user" | "assistant")
                            && let Some(content) = payload.get("content")
                        {
                            push(role == "user", content_text(content));
                        }
                    }
                    _ => {}
                }
            }
            SessionSource::Pi => match kind {
                "session" => {
                    out.id = str_of(value.get("id")).unwrap_or(out.id.clone());
                    out.cwd = str_of(value.get("cwd")).unwrap_or_default();
                }
                "message" => {
                    let Some(message) = value.get("message") else { continue };
                    let role = message.get("role").and_then(|r| r.as_str()).unwrap_or_default();
                    if role == "assistant"
                        && let Some(model) = str_of(message.get("model"))
                    {
                        out.model = model;
                    }
                    if matches!(role, "user" | "assistant")
                        && let Some(content) = message.get("content")
                    {
                        push(role == "user", content_text(content));
                    }
                }
                _ => {}
            },
            SessionSource::T3Code => return None,
        }
    }
    if out.cwd.is_empty() || out.messages.is_empty() {
        return None;
    }
    out.title = summary.unwrap_or_else(|| out.messages.iter().find(|m| m.user).map(|m| title_of(&m.text)).unwrap_or_default());
    Some(out)
}

/// A title from a first message: its first line, cut at a word.
fn title_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    if line.chars().count() <= 80 {
        return line.to_owned();
    }
    let cut: String = line.chars().take(80).collect();
    format!("{}…", cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head).trim_end())
}

/// The repository folder a conversation belongs under.
fn repo_of(cwd: &str) -> String {
    history::repo_root(Path::new(cwd)).map_or_else(|| cwd.to_owned(), |root| root.display().to_string())
}

fn found(source: SessionSource, file: &Path, conversation: &Conversation, last_ms: u64) -> FoundSession {
    FoundSession {
        source,
        id: conversation.id.clone(),
        file: file.display().to_string(),
        cwd: conversation.cwd.clone(),
        repo: repo_of(&conversation.cwd),
        title: conversation.title.clone(),
        messages: conversation.messages.len() as u32,
        last_ms,
        provider: source_kind(source),
        model: conversation.model.clone(),
        imported: false,
    }
}

/// The agents' conversations of the last month, newest first.
pub(crate) fn find_agent_sessions(dirs: &HistoryDirs, now: SystemTime) -> Vec<FoundSession> {
    let mut files: Vec<(SessionSource, PathBuf, SystemTime)> = Vec::new();
    for (source, dir, depth) in [(SessionSource::Claude, &dirs.claude, 1), (SessionSource::Codex, &dirs.codex, 3), (SessionSource::Pi, &dirs.pi, 1)] {
        let Some(dir) = dir else { continue };
        files.extend(history::transcripts(dir, depth, now).into_iter().map(|(f, m)| (source, f, m)));
    }
    files.sort_by_key(|(_, _, modified)| std::cmp::Reverse(*modified));
    files
        .into_iter()
        .filter_map(|(source, file, modified)| {
            let conversation = read_transcript(source, &file)?;
            let ms = modified.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
            Some(found(source, &file, &conversation, ms))
        })
        .take(MAX_LISTED)
        .collect()
}

// ── T3 Code's database ──────────────────────────────────────────────────

/// T3 Code's database where it keeps it by default.
pub(crate) fn default_t3_database(home: Option<&Path>) -> Option<PathBuf> {
    let base = std::env::var_os("T3CODE_HOME").map(PathBuf::from).or_else(|| home.map(|h| h.join(".t3")))?;
    Some(base.join("userdata").join("statev2.sqlite"))
}

/// Runs a query on a database, read only, through the `sqlite3` command;
/// the rows as JSON objects.
fn query(db: &Path, sql: &str) -> Result<Vec<sonic_rs::Value>, String> {
    let out = std::process::Command::new("sqlite3")
        .arg("-readonly")
        .arg("-json")
        .arg(db)
        .arg(sql)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Reading T3 Code’s threads needs the sqlite3 command ({e})."))?;
    if !out.status.success() {
        return Err(format!("Couldn’t read {}: {}", db.display(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let value: sonic_rs::Value = sonic_rs::from_str(&text).map_err(|e| format!("sqlite3 answered something unexpected: {e}"))?;
    use sonic_rs::JsonContainerTrait as _;
    Ok(value.as_array().map(|a| a.iter().cloned().collect()).unwrap_or_default())
}

fn sql_text(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// T3 Code's tables: V2's, else V1's (an older copy).
struct T3Tables {
    threads: &'static str,
    messages: &'static str,
    /// The message text column (V2 keeps it in its JSON payload).
    text: &'static str,
    /// The thread's model.
    model: &'static str,
}

fn t3_tables(db: &Path) -> Result<T3Tables, String> {
    let names = query(db, "SELECT name FROM sqlite_master WHERE type = 'table'")?;
    use sonic_rs::JsonValueTrait as _;
    let has = |table: &str| names.iter().any(|row| row.get("name").and_then(|n| n.as_str()) == Some(table));
    if has("orchestration_v2_projection_threads") && has("orchestration_v2_projection_messages") {
        return Ok(T3Tables {
            threads: "orchestration_v2_projection_threads",
            messages: "orchestration_v2_projection_messages",
            text: "json_extract(m.payload_json, '$.text')",
            model: "COALESCE(json_extract(t.payload_json, '$.model'), json_extract(t.payload_json, '$.modelSelection.model'), '')",
        });
    }
    if has("projection_threads") && has("projection_thread_messages") {
        return Ok(T3Tables { threads: "projection_threads", messages: "projection_thread_messages", text: "m.text", model: "t.model" });
    }
    Err("That file doesn’t hold T3 Code’s threads.".into())
}

fn t3_time(text: &str) -> u64 {
    text.parse::<jiff::Timestamp>().map(|t| t.as_millisecond().max(0) as u64).unwrap_or(0)
}

/// T3 Code's threads (not deleted), newest first.
pub(crate) fn find_t3_threads(db: &Path) -> Result<Vec<FoundSession>, String> {
    use sonic_rs::JsonValueTrait as _;
    let tables = t3_tables(db)?;
    let sql = format!(
        "SELECT t.thread_id AS id, t.title AS title, t.updated_at AS updated, p.workspace_root AS cwd, {model} AS model, \
         (SELECT COUNT(*) FROM {messages} m WHERE m.thread_id = t.thread_id AND m.role IN ('user', 'assistant')) AS messages \
         FROM {threads} t JOIN projection_projects p ON p.project_id = t.project_id \
         WHERE t.deleted_at IS NULL ORDER BY t.updated_at DESC LIMIT {MAX_LISTED}",
        model = tables.model,
        messages = tables.messages,
        threads = tables.threads,
    );
    let text = |row: &sonic_rs::Value, key: &str| row.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    Ok(query(db, &sql)?
        .iter()
        .filter(|row| row.get("messages").and_then(|v| v.as_u64()).unwrap_or(0) > 0)
        .map(|row| {
            let cwd = text(row, "cwd");
            FoundSession {
                source: SessionSource::T3Code,
                id: text(row, "id"),
                file: db.display().to_string(),
                repo: repo_of(&cwd),
                cwd,
                title: text(row, "title"),
                messages: row.get("messages").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                last_ms: t3_time(&text(row, "updated")),
                provider: ProviderKind::Claude,
                model: text(row, "model"),
                imported: false,
            }
        })
        .collect())
}

/// One T3 Code thread's user and assistant messages, oldest first.
pub(crate) fn read_t3_thread(db: &Path, thread: &str) -> Result<Vec<Message>, String> {
    use sonic_rs::JsonValueTrait as _;
    let tables = t3_tables(db)?;
    let sql = format!(
        "SELECT m.role AS role, {text} AS text FROM {messages} m WHERE m.thread_id = {id} AND m.role IN ('user', 'assistant') \
         ORDER BY m.created_at, m.message_id",
        text = tables.text,
        messages = tables.messages,
        id = sql_text(thread),
    );
    Ok(query(db, &sql)?
        .iter()
        .filter_map(|row| {
            let text = row.get("text").and_then(|v| v.as_str())?.trim().to_owned();
            (!text.is_empty()).then(|| Message { user: row.get("role").and_then(|v| v.as_str()) == Some("user"), text })
        })
        .collect())
}

/// The messages of a found conversation, read again for import.
fn read_messages(session: &FoundSession) -> Result<Conversation, String> {
    let file = Path::new(&session.file);
    match session.source {
        SessionSource::T3Code => Ok(Conversation {
            id: session.id.clone(),
            cwd: session.cwd.clone(),
            title: session.title.clone(),
            model: session.model.clone(),
            messages: read_t3_thread(file, &session.id)?,
        }),
        source => read_transcript(source, file).ok_or_else(|| format!("Couldn’t read “{}” any more.", session.title)),
    }
}

/// The timeline of an imported conversation: a notice, then its last
/// [`IMPORTED_MESSAGES`] messages, one turn per user message.
pub(crate) fn timeline(source: SessionSource, messages: &[Message]) -> (Vec<Item>, u32) {
    let skipped = messages.len().saturating_sub(IMPORTED_MESSAGES);
    let kept = &messages[skipped..];
    let mut notice = format!("Imported from {}.", source.label());
    if skipped > 0 {
        notice.push_str(&format!(" The {IMPORTED_MESSAGES} latest of {} messages are shown here.", messages.len()));
    }
    notice.push_str(match source {
        SessionSource::Claude => " Your next message continues a copy of the whole session; the original stays as it was.",
        _ => " Your next message hands this conversation to the agent.",
    });
    let mut items = vec![Item { id: ItemId::new(), turn: 0, status: ItemStatus::Done, body: ItemBody::Notice { level: NoticeLevel::Info, text: notice } }];
    let mut turn = 0;
    for message in kept {
        if message.user {
            turn += 1;
        }
        let body = if message.user {
            ItemBody::User(UserMessage { text: message.text.clone(), attachments: Vec::new(), steer: false })
        } else {
            ItemBody::Assistant { text: message.text.clone() }
        };
        items.push(Item { id: ItemId::new(), turn, status: ItemStatus::Done, body });
    }
    (items, turn)
}

impl Orchestrator {
    /// `WorkspaceCommand::FindSessions`.
    pub(crate) fn find_sessions(&mut self, t3_database: Option<String>) -> Outcome {
        let imported: Vec<(SessionSource, String)> = self.workspaces.imported.iter().map(|i| (i.source, i.id.clone())).collect();
        Outcome::Deferred(Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let home = dirs::home_dir();
                let mut all = find_agent_sessions(&HistoryDirs::from_env(home.as_deref()), SystemTime::now());
                let db = t3_database.map(PathBuf::from).or_else(|| default_t3_database(home.as_deref()));
                match db.filter(|db| db.is_file()).map(|db| find_t3_threads(&db)) {
                    Some(Ok(threads)) => all.extend(threads),
                    Some(Err(e)) => log::info!("T3 Code’s threads: {e}"),
                    None => {}
                }
                for session in &mut all {
                    session.imported = imported.iter().any(|(s, id)| *s == session.source && *id == session.id);
                }
                all.sort_by_key(|s| std::cmp::Reverse(s.last_ms));
                Reply::Workspace(WorkspaceReply::Sessions(all))
            })
            .await
            .map_err(|e| format!("Couldn’t read the conversations: {e}"))
        }))
    }

    /// `WorkspaceCommand::ImportSessions`.
    pub(crate) fn import_sessions(&mut self, sessions: Vec<FoundSession>) -> Outcome {
        if sessions.is_empty() {
            return Outcome::Ready(Ok(Reply::Workspace(WorkspaceReply::ImportedThreads(Vec::new()))));
        }
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let read = tokio::task::spawn_blocking(move || {
                sessions.into_iter().map(|s| read_messages(&s).map(|c| (s, c))).collect::<Vec<_>>()
            })
            .await
            .map_err(|e| format!("Couldn’t read the conversations: {e}"))?;
            super::super::forge::on_engine(&tx, move |o| o.make_imported_threads(read)).await
        }))
    }

    fn make_imported_threads(&mut self, read: Vec<Result<(FoundSession, Conversation), String>>) -> CommandResult {
        let mut threads = Vec::new();
        let mut problems = Vec::new();
        let mut projects: HashMap<String, ProjectId> = HashMap::new();
        for entry in read {
            let (session, conversation) = match entry {
                Ok(pair) => pair,
                Err(e) => {
                    problems.push(e);
                    continue;
                }
            };
            if let Some(existing) = self.workspaces.imported.iter().find(|i| i.source == session.source && i.id == session.id) {
                threads.push(existing.thread);
                continue;
            }
            let project = match projects.get(&session.repo) {
                Some(id) => Some(*id),
                None => match self.project_at(&session.repo) {
                    Ok(id) => {
                        projects.insert(session.repo.clone(), id);
                        Some(id)
                    }
                    Err(e) => {
                        log::info!("importing “{}” without a project: {e}", session.title);
                        None
                    }
                },
            };
            let (items, turns) = timeline(session.source, &conversation.messages);
            let mut config = self.store.defaults().clone();
            config.provider = source_kind(session.source);
            config.instance = String::new();
            if !conversation.model.is_empty() && session.source != SessionSource::T3Code {
                config.model = conversation.model.clone();
            }
            config.access = config.access.for_new_thread();
            let now = now_ms();
            let thread = Thread {
                id: ThreadId::new(),
                project,
                title: conversation.title.clone(),
                config,
                created_ms: session.last_ms.min(now).max(1),
                updated_ms: session.last_ms.min(now).max(1),
                turns,
                // Claude Code's own session, forked on the first turn.
                session: (session.source == SessionSource::Claude).then(|| conversation.id.clone()),
                ..Default::default()
            };
            let id = thread.id;
            self.emit(Event::ThreadUpserted(Box::new(thread)));
            for item in items {
                self.put_item(id, item);
            }
            self.workspaces.imported.push(Imported { thread: id, source: session.source, id: session.id.clone(), continued: false });
            threads.push(id);
        }
        self.save_imported();
        if threads.is_empty() && !problems.is_empty() {
            return Err(problems.join(" "));
        }
        Ok(Reply::Workspace(WorkspaceReply::ImportedThreads(threads)))
    }

    /// The project at `folder`, added when it isn't one yet.
    fn project_at(&mut self, folder: &str) -> Result<ProjectId, String> {
        let canonical = super::super::orchestrator::dunce_canonical(Path::new(folder)).map(|p| p.display().to_string()).unwrap_or_else(|_| folder.to_owned());
        if let Some(project) = self.store.projects().iter().find(|p| p.path == folder || p.path == canonical) {
            return Ok(project.id);
        }
        match self.add_project(folder)? {
            Reply::Project(id) => Ok(id),
            _ => Err("The project couldn’t be added.".into()),
        }
    }

    fn save_imported(&self) {
        if let Err(e) = save(&self.store.dir().join(FILE), &self.workspaces.imported) {
            log::warn!("couldn’t save the imported conversations: {e}");
        }
    }

    /// Whether the thread's next session forks an imported Claude Code
    /// session instead of resuming it.
    pub(crate) fn forks_imported_session(&self, thread: &Thread) -> bool {
        thread.config.provider == ProviderKind::Claude
            && thread.session.is_some()
            && self.workspaces.imported.iter().any(|i| i.thread == thread.id && i.source == SessionSource::Claude && !i.continued && thread.session.as_deref() == Some(i.id.as_str()))
    }

    /// The agent reported its session: a fork of an imported one has an id
    /// of its own, and later sessions resume it as usual.
    pub(crate) fn imported_session_ready(&mut self, thread: ThreadId, session: &str) {
        let Some(entry) = self.workspaces.imported.iter_mut().find(|i| i.thread == thread && !i.continued) else { return };
        if entry.source == SessionSource::Claude && entry.id != session {
            entry.continued = true;
            self.save_imported();
        }
    }

    /// The first turn of an imported conversation without a session of its
    /// own hands the copied messages to the agent.
    pub(crate) fn imported_handoff(&mut self, thread: ThreadId) {
        let Some(ix) = self.workspaces.imported.iter().position(|i| i.thread == thread && !i.continued && i.source != SessionSource::Claude) else { return };
        let source = self.workspaces.imported[ix].source;
        self.workspaces.imported[ix].continued = true;
        self.save_imported();
        let Ok(timeline) = self.store.load_timeline(thread) else { return };
        let items: Vec<Item> = timeline.items().to_vec();
        let Some(to) = self.store.thread(thread).map(|t| self.instance_of(&t.config).display_name().to_owned()) else { return };
        let handoff = super::super::sessions::build_handoff(&items, source.label(), &to, super::super::sessions::HANDOFF_TOKENS);
        self.runtimes.entry(thread).or_default().handoff = Some(handoff.context);
    }

    /// A deleted thread is no longer an import.
    pub(crate) fn forget_imported(&mut self, thread: ThreadId) {
        let before = self.workspaces.imported.len();
        self.workspaces.imported.retain(|i| i.thread != thread);
        if self.workspaces.imported.len() != before {
            self.save_imported();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn claude_transcripts_read_as_conversations() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("abc.jsonl");
        write(
            &file,
            concat!(
                "{\"type\":\"summary\",\"summary\":\"Fix the login form\"}\n",
                "{\"type\":\"user\",\"cwd\":\"/code/app\",\"sessionId\":\"s-1\",\"message\":{\"role\":\"user\",\"content\":\"The login form fails\"}}\n",
                "{\"type\":\"user\",\"isMeta\":true,\"cwd\":\"/code/app\",\"message\":{\"role\":\"user\",\"content\":\"meta\"}}\n",
                "{\"type\":\"user\",\"cwd\":\"/code/app\",\"message\":{\"role\":\"user\",\"content\":\"<command-name>/clear</command-name>\"}}\n",
                "{\"type\":\"assistant\",\"message\":{\"model\":\"claude-sonnet-4-5\",\"content\":[{\"type\":\"text\",\"text\":\"Looking.\"},{\"type\":\"tool_use\",\"name\":\"Read\"}]}}\n",
                "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"content\":\"x\"}]}}\n",
                "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Fixed.\"}]}}\n",
            ),
        );
        let c = read_transcript(SessionSource::Claude, &file).unwrap();
        assert_eq!((c.id.as_str(), c.cwd.as_str(), c.title.as_str(), c.model.as_str()), ("s-1", "/code/app", "Fix the login form", "claude-sonnet-4-5"));
        assert_eq!(c.messages, vec![
            Message { user: true, text: "The login form fails".into() },
            Message { user: false, text: "Looking.".into() },
            Message { user: false, text: "Fixed.".into() },
        ]);
    }

    #[test]
    fn codex_and_pi_transcripts_read_as_conversations() {
        let dir = tempfile::tempdir().unwrap();
        let codex = dir.path().join("rollout.jsonl");
        write(
            &codex,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"c-9\",\"cwd\":\"/code/api\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5-codex\"}}\n",
                "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"<environment_context>x</environment_context>\"}]}}\n",
                "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Add a health check endpoint to the server so the load balancer can probe it\"}]}}\n",
                "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Added /health.\"}]}}\n",
            ),
        );
        let c = read_transcript(SessionSource::Codex, &codex).unwrap();
        assert_eq!((c.id.as_str(), c.model.as_str(), c.messages.len()), ("c-9", "gpt-5-codex", 2));
        assert_eq!(c.title, "Add a health check endpoint to the server so the load balancer can probe it");
        let pi = dir.path().join("pi.jsonl");
        write(&pi, "{\"type\":\"session\",\"id\":\"p-1\",\"cwd\":\"/code/web\"}\n{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n");
        assert_eq!(read_transcript(SessionSource::Pi, &pi).unwrap().messages.len(), 1);
        // No messages: nothing to import.
        write(&pi, "{\"type\":\"session\",\"id\":\"p-1\",\"cwd\":\"/code/web\"}\n");
        assert!(read_transcript(SessionSource::Pi, &pi).is_none());
    }

    #[test]
    fn imports_keep_the_latest_two_hundred_messages_as_turns() {
        let messages: Vec<Message> = (0..250).map(|i| Message { user: i % 2 == 0, text: format!("m{i}") }).collect();
        let (items, turns) = timeline(SessionSource::Codex, &messages);
        assert_eq!(items.len(), IMPORTED_MESSAGES + 1);
        assert_eq!(turns, 100);
        let ItemBody::Notice { text, .. } = &items[0].body else { panic!("a notice first") };
        assert!(text.contains("200 latest of 250"), "{text}");
        assert!(matches!(&items[1].body, ItemBody::User(m) if m.text == "m50"));
        let (items, _) = timeline(SessionSource::Claude, &messages[..4]);
        let ItemBody::Notice { text, .. } = &items[0].body else { panic!() };
        assert!(text.contains("copy of the whole session"), "{text}");
    }

    #[test]
    fn imported_markers_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let all = vec![Imported { thread: ThreadId(3), source: SessionSource::Claude, id: "s".into(), continued: false }];
        save(&path, &all).unwrap();
        assert_eq!(load(&path), all);
    }

    /// T3 Code's database, made from the SQL fixture with `sqlite3` (the
    /// test says so and passes where the command is missing).
    #[test]
    fn t3_code_threads_are_read_from_its_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("statev2.sqlite");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/t3/statev2.sql");
        let made = std::process::Command::new("sqlite3").arg(&db).stdin(std::fs::File::open(&fixture).unwrap()).status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("sqlite3 is not installed: skipping");
            return;
        }
        let threads = find_t3_threads(&db).unwrap();
        let titles: Vec<&str> = threads.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["Ship the checkout page", "Old idea"], "newest first; deleted and empty threads left out");
        assert_eq!((threads[0].messages, threads[0].cwd.as_str(), threads[0].model.as_str()), (3, "/code/shop", "gpt-5.1"));
        let messages = read_t3_thread(&db, &threads[0].id).unwrap();
        assert_eq!(messages.iter().map(|m| (m.user, m.text.as_str())).collect::<Vec<_>>(), vec![
            (true, "Build the checkout page"),
            (false, "Done: it's at /checkout."),
            (true, "Ship it"),
        ]);
        // A file that isn't T3 Code's is said so.
        std::fs::remove_file(&db).unwrap();
        let _ = std::process::Command::new("sqlite3").arg(&db).arg("CREATE TABLE x (a TEXT);").status();
        assert!(find_t3_threads(&db).unwrap_err().contains("T3 Code"));
    }
}
