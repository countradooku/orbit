//! Workflows: what a workflow file says, the `{{…}}` templates its steps
//! use, typed agent returns, and the store's records. The engine side
//! (starting, advancing, resuming and cancelling runs) is
//! `engine/workflows.rs`.
//!
//! A workflow is a TOML file, `<data>/workflows/<name>.toml`:
//!
//! ```toml
//! title = "Release"
//! project = "~/code/api"            # where agent and shell steps work
//! input = { version = "string" }    # what `orbit workflow start` must pass
//!
//! [[trigger]]
//! daily = "09:00"                   # or every = 30 (minutes), webhook = true,
//!                                   # new_issue = true, new_pr = true
//! [[step]]
//! id = "notes"
//! agent = "Write release notes for {{input.version}}."
//! returns = { summary = "string", risky = "bool" }
//!
//! [[step]]
//! id = "ship"
//! ask = "Ship {{input.version}}? {{steps.notes.summary}}"
//! choices = ["Ship", "Hold"]
//!
//! [[step]]
//! id = "held"
//! when = "{{steps.ship.answer}} != Ship"
//! stop = "Held back."
//!
//! [[step]]
//! id = "tag"
//! run = "git tag v{{input.version}} && git push --tags"
//! ```
//!
//! Hand-written TOML instead of T3's TypeScript scripts: Orbit runs no
//! JavaScript, and a list of steps is enough for triage → fix → approval →
//! release pipelines; agents do the open-ended part.
//!
//! More keys, for bigger pipelines:
//!
//! ```toml
//! concurrency = 2                   # at most two runs at once; more queue
//! tags = ["release"]                # labels for filtering runs
//! subject = "{{input.url}}"         # the issue, PR or thread a run is about
//! skipped_runs_kept = 500           # stopped runs kept, apart from the rest
//! asks = { approval = "Approvals" } # question kinds, for filtering
//! pools = { builders = 4 }          # step pools (limit 1 is a lock)
//!
//! [[step]]
//! id = "build"
//! pool = "builders"                 # consecutive steps in a pool hold it
//! run = "make"
//!
//! [[step]]
//! id = "ship"
//! ask = "Ship it?"
//! kind = "approval"
//! choices = ["Ship", { value = "Hold", description = "Wait a day", require_reason = true }]
//! links = [{ label = "Pull request", url = "{{input.url}}" }]
//!
//! [[step]]
//! id = "fix"
//! agent = "Fix it."
//! provider = "codex"                # agent, model, plan mode, folder, machine
//! model = "gpt-5"
//! mode = "plan"
//! workspace = "~/code/other"
//! host = "build-box"                # a linked machine
//!
//! [[step]]
//! id = "deploy"
//! wait = "deploys"                  # waits for `orbit workflow signal --channel deploys`
//!
//! [[step]]
//! id = "remember"
//! set = { last = "{{steps.build.stdout}}" }   # the store shared between runs ({{store.last}})
//!
//! [[step]]
//! id = "comment"
//! forge = "issue.comment"           # issues.list, issue.read, issue.comment, issue.set_state,
//! args = { issue = "#4", body = "Done." }     # issue.create, prs.list, pr.read, pr.comment, pr.act, pr.wait
//! ```

pub mod records;

use std::collections::BTreeMap;

use serde::Deserialize;
use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};

use crate::automations::webhook::{Found, lookup};

/// A shell step that fails tries again after these many minutes, then the
/// run pauses.
pub const RETRY_MINUTES: [u64; 3] = [5, 20, 80];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDef {
    title: Option<String>,
    description: Option<String>,
    project: Option<String>,
    #[serde(default)]
    input: BTreeMap<String, String>,
    concurrency: Option<u32>,
    #[serde(default)]
    tags: Vec<String>,
    subject: Option<String>,
    skipped_runs_kept: Option<u32>,
    #[serde(default)]
    asks: BTreeMap<String, String>,
    #[serde(default)]
    pools: BTreeMap<String, u32>,
    #[serde(default, rename = "trigger")]
    triggers: Vec<TriggerDef>,
    #[serde(default, rename = "step")]
    steps: Vec<StepDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TriggerDef {
    every: Option<u32>,
    daily: Option<String>,
    webhook: Option<bool>,
    new_issue: Option<bool>,
    new_pr: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepDef {
    id: String,
    when: Option<String>,
    agent: Option<String>,
    run: Option<String>,
    ask: Option<String>,
    stop: Option<String>,
    workflow: Option<String>,
    #[serde(default)]
    choices: Vec<ChoiceDef>,
    input: Option<String>,
    #[serde(default)]
    returns: BTreeMap<String, String>,
    retries: Option<u32>,
    timeout: Option<u32>,
    #[serde(default)]
    worktree: bool,
    access: Option<String>,
    title: Option<String>,
    pool: Option<String>,
    kind: Option<String>,
    #[serde(default)]
    links: Vec<LinkDef>,
    provider: Option<String>,
    model: Option<String>,
    mode: Option<String>,
    workspace: Option<String>,
    host: Option<String>,
    wait: Option<String>,
    set: Option<BTreeMap<String, String>>,
    forge: Option<String>,
    #[serde(default)]
    args: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ChoiceDef {
    Plain(String),
    Rich {
        value: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        require_reason: bool,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkDef {
    label: String,
    url: String,
}

/// One answer an `ask` step offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub description: String,
    /// The answer needs a reason with it.
    pub require_reason: bool,
}

/// A link shown with a question (`{{…}}` templates allowed).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub label: String,
    pub url: String,
}

/// What an agent step runs with, besides the prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentOptions {
    /// An agent (`claude`, `codex`, an instance's name); empty: the
    /// default.
    pub provider: String,
    pub model: String,
    /// `plan` starts in plan mode; empty: the default mode.
    pub mode: String,
    /// A folder or project name to work in instead of the workflow's
    /// project.
    pub workspace: String,
    /// A linked machine's name: the step's thread runs there.
    pub host: String,
}

/// The forge operations a `forge` step can do.
pub const FORGE_OPS: &[&str] = &[
    "issues.list",
    "issue.read",
    "issue.comment",
    "issue.set_state",
    "issue.create",
    "prs.list",
    "pr.read",
    "pr.comment",
    "pr.act",
    "pr.wait",
];

/// The arguments each forge operation needs.
fn forge_needs(op: &str) -> &'static [&'static str] {
    match op {
        "issue.read" => &["issue"],
        "issue.comment" => &["issue", "body"],
        "issue.set_state" => &["issue", "state"],
        "issue.create" => &["title"],
        "pr.read" | "pr.wait" => &["pr"],
        "pr.comment" => &["pr", "body"],
        "pr.act" => &["pr", "action"],
        _ => &[],
    }
}

/// The stopped runs of a workflow kept by default, counted apart from its
/// other finished runs.
pub const DEFAULT_SKIPPED_KEPT: u32 = 500;

/// A value's type, for inputs and agent returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    String,
    Number,
    Bool,
    List,
    Any,
}

impl Kind {
    fn parse(text: &str) -> Option<Kind> {
        Some(match text.trim() {
            "string" | "text" => Kind::String,
            "number" | "int" | "integer" => Kind::Number,
            "bool" | "boolean" => Kind::Bool,
            "list" | "array" => Kind::List,
            "any" | "json" => Kind::Any,
            _ => return None,
        })
    }

    pub fn word(self) -> &'static str {
        match self {
            Kind::String => "text",
            Kind::Number => "a number",
            Kind::Bool => "true or false",
            Kind::List => "a list",
            Kind::Any => "any value",
        }
    }

    fn matches(self, value: &Value) -> bool {
        match self {
            Kind::String => value.is_str(),
            Kind::Number => value.is_number(),
            Kind::Bool => value.is_boolean(),
            Kind::List => value.is_array(),
            Kind::Any => !value.is_null(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkflowTrigger {
    /// Every this many minutes.
    Every(u32),
    /// Every day at this local time; skipped when missed by more than ten
    /// minutes.
    Daily(u32, u32),
    Webhook,
    NewIssue,
    NewPr,
}

impl WorkflowTrigger {
    pub fn describe(&self) -> String {
        match self {
            WorkflowTrigger::Every(m) if m % 60 == 0 => format!("every {} h", m / 60),
            WorkflowTrigger::Every(m) => format!("every {m} min"),
            WorkflowTrigger::Daily(h, m) => format!("daily {h:02}:{m:02}"),
            WorkflowTrigger::Webhook => "webhook".into(),
            WorkflowTrigger::NewIssue => "new issues".into(),
            WorkflowTrigger::NewPr => "new pull requests".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// A prompt for an agent, in its own hidden thread.
    Agent(String),
    /// A shell command.
    Run(String),
    /// A question for you.
    Ask { question: String, choices: Vec<Choice>, kind: String, links: Vec<Link> },
    /// Ends the run early.
    Stop(String),
    /// Another workflow, with an input template.
    Workflow { name: String, input: String },
    /// Waits for a signal on a channel (`orbit workflow signal --channel`).
    Wait(String),
    /// Writes keys of the store shared between runs (value templates).
    Set(Vec<(String, String)>),
    /// A forge operation ([`FORGE_OPS`]) with its argument templates.
    Forge { op: String, args: Vec<(String, String)> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    /// A condition (`{{steps.ship.answer}} == Ship`); empty: always.
    pub when: String,
    pub kind: StepKind,
    pub returns: Vec<(String, Kind)>,
    /// Agent steps: corrections asked for when the return is malformed.
    /// Shell steps: retries after a failure.
    pub retries: u32,
    /// Minutes (0: none).
    pub timeout: u32,
    pub worktree: bool,
    /// The agent's access (`readonly`, `ask`, `auto-edit`, `full`); empty:
    /// auto-edit, since nobody watches.
    pub access: String,
    pub title: String,
    /// The step pool it holds while it runs; consecutive steps in one pool
    /// hold it throughout.
    pub pool: String,
    pub agent: AgentOptions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workflow {
    pub name: String,
    pub title: String,
    pub description: String,
    /// A project's path or name.
    pub project: String,
    pub input: Vec<(String, Kind)>,
    pub triggers: Vec<WorkflowTrigger>,
    pub steps: Vec<Step>,
    /// At most this many runs at once (0: no limit); more queue in order.
    pub concurrency: u32,
    pub tags: Vec<String>,
    /// A template naming what a run is about (an issue or pull request
    /// address, `#12`, `thread:<id>`).
    pub subject: String,
    pub skipped_kept: u32,
    /// Question kinds and their labels.
    pub asks: Vec<(String, String)>,
    /// Step pools and their limits.
    pub pools: Vec<(String, u32)>,
}

impl Workflow {
    /// The pools a step holds while it runs: the workflow's own (when it
    /// has a concurrency limit) and the step's, with their limits.
    pub fn pools_of(&self, step: &Step) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        if self.concurrency > 0 {
            out.push((format!("@{}", self.name), self.concurrency));
        }
        if !step.pool.is_empty()
            && let Some((name, limit)) = self.pools.iter().find(|(n, _)| *n == step.pool)
        {
            out.push((name.clone(), *limit));
        }
        out
    }

    /// The label of a question kind (the kind itself when undeclared).
    pub fn kind_label(&self, kind: &str) -> String {
        self.asks.iter().find(|(k, _)| k == kind).map(|(_, l)| l.clone()).unwrap_or_else(|| kind.to_owned())
    }
}

/// Whether a file name (without `.toml`) can name a workflow.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Reads a workflow file; the message says what to fix.
pub fn parse(name: &str, text: &str) -> Result<Workflow, String> {
    if !valid_name(name) {
        return Err(format!("“{name}” can't name a workflow: use letters, digits, - and _."));
    }
    let file: FileDef = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    let mut input = Vec::new();
    for (field, kind) in file.input {
        let kind = Kind::parse(&kind).ok_or_else(|| format!("Input “{field}” has an unknown type “{kind}”."))?;
        input.push((field, kind));
    }
    let mut triggers = Vec::new();
    for t in file.triggers {
        let mut found = Vec::new();
        if let Some(minutes) = t.every {
            if minutes == 0 {
                return Err("A trigger's every is at least 1 minute.".into());
            }
            found.push(WorkflowTrigger::Every(minutes));
        }
        if let Some(time) = t.daily {
            let (h, m) = time
                .trim()
                .split_once(':')
                .and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)))
                .filter(|(h, m)| *h < 24 && *m < 60)
                .ok_or_else(|| format!("“{time}” isn't a time of day: write it as 09:00."))?;
            found.push(WorkflowTrigger::Daily(h, m));
        }
        if t.webhook == Some(true) {
            found.push(WorkflowTrigger::Webhook);
        }
        if t.new_issue == Some(true) {
            found.push(WorkflowTrigger::NewIssue);
        }
        if t.new_pr == Some(true) {
            found.push(WorkflowTrigger::NewPr);
        }
        match found.len() {
            1 => triggers.push(found.remove(0)),
            0 => return Err("A [[trigger]] needs one of every, daily, webhook, new_issue or new_pr.".into()),
            _ => return Err("Each [[trigger]] says one thing: split it in two.".into()),
        }
    }
    let project = file.project.unwrap_or_default();
    if project.trim().is_empty() && triggers.iter().any(|t| matches!(t, WorkflowTrigger::NewIssue | WorkflowTrigger::NewPr)) {
        return Err("New issue and pull request triggers need a project.".into());
    }
    if file.steps.is_empty() {
        return Err("Add at least one [[step]].".into());
    }
    let mut steps: Vec<Step> = Vec::new();
    for s in file.steps {
        let id = s.id.trim().to_owned();
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
            return Err(format!("Step id “{id}” can only use letters, digits, - and _."));
        }
        if steps.iter().any(|x| x.id == id) {
            return Err(format!("Two steps are called “{id}”."));
        }
        let mut kinds = Vec::new();
        if let Some(prompt) = s.agent {
            kinds.push(StepKind::Agent(prompt));
        }
        if let Some(command) = s.run {
            kinds.push(StepKind::Run(command));
        }
        if let Some(question) = s.ask {
            let choices: Vec<Choice> = s
                .choices
                .iter()
                .map(|c| match c {
                    ChoiceDef::Plain(value) => Choice { value: value.clone(), ..Default::default() },
                    ChoiceDef::Rich { value, description, require_reason } => {
                        Choice { value: value.clone(), description: description.clone(), require_reason: *require_reason }
                    }
                })
                .collect();
            if choices.iter().any(|c| c.value.trim().is_empty()) {
                return Err(format!("Step “{id}” has a choice with no value."));
            }
            let kind = s.kind.clone().unwrap_or_default();
            if !kind.is_empty() && !file.asks.contains_key(&kind) {
                return Err(format!("Step “{id}” asks a “{kind}” question: declare it under asks, such as asks = {{ {kind} = \"Label\" }}."));
            }
            let links = s.links.iter().map(|l| Link { label: l.label.clone(), url: l.url.clone() }).collect();
            kinds.push(StepKind::Ask { question, choices, kind, links });
        } else if !s.choices.is_empty() || s.kind.is_some() || !s.links.is_empty() {
            return Err(format!("Step “{id}”: choices, kind and links go with ask."));
        }
        if let Some(channel) = s.wait {
            if channel.trim().is_empty() {
                return Err(format!("Step “{id}” waits on a channel with no name."));
            }
            kinds.push(StepKind::Wait(channel.trim().to_owned()));
        }
        if let Some(set) = s.set {
            if set.is_empty() {
                return Err(format!("Step “{id}” sets nothing."));
            }
            kinds.push(StepKind::Set(set.into_iter().collect()));
        }
        if let Some(op) = s.forge {
            let op = op.trim().to_owned();
            if !FORGE_OPS.contains(&op.as_str()) {
                return Err(format!("Step “{id}”: “{op}” isn't a forge operation ({}).", FORGE_OPS.join(", ")));
            }
            for need in forge_needs(&op) {
                if !s.args.contains_key(*need) {
                    return Err(format!("Step “{id}”: {op} needs args.{need}."));
                }
            }
            kinds.push(StepKind::Forge { op, args: s.args.clone().into_iter().collect() });
        } else if !s.args.is_empty() {
            return Err(format!("Step “{id}”: args go with forge."));
        }
        if let Some(message) = s.stop {
            kinds.push(StepKind::Stop(message));
        }
        if let Some(name) = s.workflow {
            kinds.push(StepKind::Workflow { name, input: s.input.clone().unwrap_or_default() });
        }
        let kind = match kinds.len() {
            1 => kinds.remove(0),
            0 => return Err(format!("Step “{id}” needs one of agent, run, ask, stop, workflow, wait, set or forge.")),
            _ => return Err(format!("Step “{id}” does more than one thing: split it.")),
        };
        let mut returns = Vec::new();
        for (field, kind_text) in s.returns {
            let kind = Kind::parse(&kind_text).ok_or_else(|| format!("Step “{id}” returns “{field}” of an unknown type “{kind_text}”."))?;
            returns.push((field, kind));
        }
        if !returns.is_empty() && !matches!(kind, StepKind::Agent(_)) {
            return Err(format!("Only agent steps have typed returns (step “{id}”)."));
        }
        let agent = AgentOptions {
            provider: s.provider.unwrap_or_default().trim().to_owned(),
            model: s.model.unwrap_or_default().trim().to_owned(),
            mode: s.mode.unwrap_or_default().trim().to_ascii_lowercase(),
            workspace: s.workspace.unwrap_or_default().trim().to_owned(),
            host: s.host.unwrap_or_default().trim().to_owned(),
        };
        if agent != AgentOptions::default() && !matches!(kind, StepKind::Agent(_)) {
            return Err(format!("Step “{id}”: provider, model, mode, workspace and host go with agent."));
        }
        if !matches!(agent.mode.as_str(), "" | "plan" | "default" | "code") {
            return Err(format!("Step “{id}”: mode is plan or default."));
        }
        let pool = s.pool.unwrap_or_default().trim().to_owned();
        if !pool.is_empty() && !file.pools.contains_key(&pool) {
            return Err(format!("Step “{id}” uses pool “{pool}”: declare it under pools, such as pools = {{ {pool} = 2 }}."));
        }
        let access = s.access.unwrap_or_default();
        if !matches!(access.as_str(), "" | "readonly" | "ask" | "auto-edit" | "full") {
            return Err(format!("Step “{id}”: access is readonly, ask, auto-edit or full."));
        }
        let default_retries = match kind {
            StepKind::Run(_) => RETRY_MINUTES.len() as u32,
            _ => 1,
        };
        steps.push(Step {
            id,
            when: s.when.unwrap_or_default(),
            kind,
            returns,
            retries: s.retries.unwrap_or(default_retries),
            timeout: s.timeout.unwrap_or(0),
            worktree: s.worktree,
            access,
            title: s.title.unwrap_or_default(),
            pool,
            agent,
        });
    }
    if let Some((pool, _)) = file.pools.iter().find(|(name, limit)| **limit == 0 || name.starts_with('@')) {
        return Err(format!("Pool “{pool}” needs a limit of 1 or more and a name that doesn't start with @."));
    }
    if file.concurrency == Some(0) {
        return Err("concurrency is at least 1 (leave it out for no limit).".into());
    }
    let mut tags: Vec<String> = file.tags.iter().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect();
    tags.dedup();
    Ok(Workflow {
        name: name.to_owned(),
        title: file.title.unwrap_or_else(|| name.to_owned()),
        description: file.description.unwrap_or_default(),
        project,
        input,
        triggers,
        steps,
        concurrency: file.concurrency.unwrap_or(0),
        tags,
        subject: file.subject.unwrap_or_default(),
        skipped_kept: file.skipped_runs_kept.unwrap_or(DEFAULT_SKIPPED_KEPT),
        asks: file.asks.into_iter().collect(),
        pools: file.pools.into_iter().collect(),
    })
}

/// Fills `{{path}}` from `context` (`{"input": …, "steps": {…}, "run":
/// {…}}`). Lists join with commas; what is missing becomes empty.
pub fn render(template: &str, context: &Value) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        out.push_str(&rest[..start]);
        match lookup(context, after[..end].trim()) {
            Found::One(v) => out.push_str(&v),
            Found::Many(v) => out.push_str(&v.join(", ")),
            Found::Missing => {}
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// Whether a step's `when` holds: `a == b`, `a != b`, or a value that isn't
/// empty, `false`, `0` or `no`.
pub fn holds(condition: &str, context: &Value) -> bool {
    if condition.trim().is_empty() {
        return true;
    }
    let text = render(condition, context);
    if let Some((a, b)) = text.split_once("!=") {
        return a.trim() != b.trim();
    }
    if let Some((a, b)) = text.split_once("==") {
        return a.trim() == b.trim();
    }
    let t = text.trim().to_ascii_lowercase();
    !(t.is_empty() || t == "false" || t == "0" || t == "no")
}

/// The instructions added to an agent step's prompt when it returns typed
/// fields.
pub fn returns_instructions(returns: &[(String, Kind)]) -> String {
    if returns.is_empty() {
        return String::new();
    }
    let fields: Vec<String> = returns.iter().map(|(f, k)| format!("\"{f}\" ({})", k.word())).collect();
    format!(
        "\n\nWhen you are done, end your reply with a JSON object in a ```json block with these fields: {}.",
        fields.join(", ")
    )
}

/// The step's output from the agent's last message: the typed fields
/// checked, plus `text`. The error says what was wrong, for a correction.
pub fn agent_output(text: &str, returns: &[(String, Kind)]) -> Result<String, String> {
    let mut object = sonic_rs::Object::new();
    if !returns.is_empty() {
        let found = last_json_object(text).ok_or("Your reply didn't end with the JSON object asked for.")?;
        for (field, kind) in returns {
            let value = found.get(field).ok_or_else(|| format!("The JSON object has no “{field}”."))?;
            if !kind.matches(value) {
                return Err(format!("“{field}” should be {}.", kind.word()));
            }
            object.insert(field, value.clone());
        }
    }
    object.insert("text", text.trim());
    Ok(sonic_rs::to_string(&object).unwrap_or_default())
}

/// The last JSON object in a message: a fenced ```json block, or the last
/// `{…}` that parses.
fn last_json_object(text: &str) -> Option<Value> {
    let mut rest = text;
    let mut fenced = None;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let body_start = after.find('\n').map(|i| i + 1).unwrap_or(0);
        let Some(end) = after[body_start..].find("```") else { break };
        let body = &after[body_start..body_start + end];
        if let Ok(v) = sonic_rs::from_str::<Value>(body.trim())
            && v.is_object()
        {
            fenced = Some(v);
        }
        rest = &after[body_start + end + 3..];
    }
    if fenced.is_some() {
        return fenced;
    }
    let close = text.rfind('}')?;
    let mut open = close;
    while let Some(i) = text[..open].rfind('{') {
        if let Ok(v) = sonic_rs::from_str::<Value>(&text[i..=close])
            && v.is_object()
        {
            return Some(v);
        }
        open = i;
    }
    None
}

/// Checks a start's input against what the workflow declares.
pub fn check_input(workflow: &Workflow, input: &Value) -> Result<(), String> {
    for (field, kind) in &workflow.input {
        match input.get(field) {
            Some(v) if kind.matches(v) => {}
            Some(_) => return Err(format!("The input's “{field}” should be {}.", kind.word())),
            None => return Err(format!("“{}” needs “{field}” ({}) in its input.", workflow.name, kind.word())),
        }
    }
    Ok(())
}

// ── What a run records beyond its steps ─────────────────────────────────
//
// A run's tags and subjects, a question's kind, rich choices and links, and
// who answered it travel inside the run's step records as JSON, so the
// logged layout stays as it is: the tags and subjects in a leading record
// called [`RUN_RECORD`] (ids starting with `@` are reserved, as in T3), the
// question's details in its step's output while it waits, the answer's
// author and time in the output once answered.

/// The reserved step record holding a run's tags and subjects.
pub const RUN_RECORD: &str = "@run";
/// How a queued step's error starts.
pub const QUEUED: &str = "Queued";

/// A run's tags and subjects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunInfo {
    pub tags: Vec<String>,
    /// What the run is about (`subject`), then what it touched (forge steps
    /// that commented on or created an issue or pull request).
    pub subjects: Vec<Subject>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subject {
    /// An issue or pull request address, `#12`, or `thread:<id>`.
    pub reference: String,
    /// The run is about it (else it only touched it).
    pub primary: bool,
}

fn json_strings(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

fn json_text(value: Option<&Value>, key: &str) -> String {
    value.and_then(|v| v.get(key)).and_then(|v| v.as_str()).unwrap_or_default().to_owned()
}

impl RunInfo {
    pub fn of(run: &orbit_proto::WorkflowRun) -> RunInfo {
        let Some(record) = run.step(RUN_RECORD) else { return RunInfo::default() };
        let Ok(value) = sonic_rs::from_str::<Value>(&record.output) else { return RunInfo::default() };
        let mut subjects: Vec<Subject> =
            json_strings(&value, "subjects").into_iter().map(|reference| Subject { reference, primary: true }).collect();
        subjects.extend(json_strings(&value, "touched").into_iter().map(|reference| Subject { reference, primary: false }));
        RunInfo { tags: json_strings(&value, "tags"), subjects }
    }

    /// The record's output.
    pub fn to_output(&self) -> String {
        let list = |primary: bool| -> Vec<Value> {
            self.subjects.iter().filter(|s| s.primary == primary).map(|s| Value::from(s.reference.as_str())).collect()
        };
        let tags: Vec<Value> = self.tags.iter().map(|t| Value::from(t.as_str())).collect();
        let mut o = sonic_rs::Object::new();
        o.insert("tags", Value::from(tags));
        o.insert("subjects", Value::from(list(true)));
        o.insert("touched", Value::from(list(false)));
        sonic_rs::to_string(&o).unwrap_or_default()
    }

    /// Adds a subject unless it is there already.
    pub fn add(&mut self, reference: &str, primary: bool) {
        let reference = reference.trim();
        if reference.is_empty() {
            return;
        }
        if let Some(found) = self.subjects.iter_mut().find(|s| same_subject(&s.reference, reference)) {
            found.primary |= primary;
            return;
        }
        self.subjects.push(Subject { reference: reference.to_owned(), primary });
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t.eq_ignore_ascii_case(tag.trim()))
    }

    /// Whether the run is about or touched `reference`.
    pub fn concerns(&self, reference: &str) -> bool {
        self.subjects.iter().any(|s| same_subject(&s.reference, reference))
    }
}

/// Whether two subject references name the same item: equal, or one is an
/// address ending in the other's number (`…/pull/12` and `#12`).
pub fn same_subject(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().trim_end_matches('/'), b.trim().trim_end_matches('/'));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let number = |s: &str| -> Option<String> {
        let s = s.trim_start_matches(['#', '!']);
        (!s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())).then(|| s.to_owned())
    };
    let ends = |url: &str, n: &str| url.contains("://") && url.rsplit('/').next() == Some(n);
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x == y,
        (Some(n), None) => ends(b, &n),
        (None, Some(n)) => ends(a, &n),
        (None, None) => false,
    }
}

/// A waiting question's details: its kind, choices and links.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestionInfo {
    pub kind: String,
    pub kind_label: String,
    pub choices: Vec<Choice>,
    pub links: Vec<Link>,
}

impl QuestionInfo {
    /// The details of the question `run` waits on, if any.
    pub fn of(run: &orbit_proto::WorkflowRun) -> Option<QuestionInfo> {
        let orbit_proto::WorkflowStatus::Waiting(q) = &run.status else { return None };
        let record = run.step(&q.step)?;
        let value = sonic_rs::from_str::<Value>(&record.output).ok();
        let question = value.as_ref().and_then(|v| v.get("question"));
        let mut choices: Vec<Choice> = question
            .and_then(|q| q.get("choices"))
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .map(|c| Choice {
                        value: json_text(Some(c), "value"),
                        description: json_text(Some(c), "description"),
                        require_reason: c.get("require_reason").and_then(|v| v.as_bool()).unwrap_or(false),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if choices.is_empty() {
            choices = q.choices.iter().map(|c| Choice { value: c.clone(), ..Default::default() }).collect();
        }
        let links = question
            .and_then(|q| q.get("links"))
            .and_then(|c| c.as_array())
            .map(|a| a.iter().map(|l| Link { label: json_text(Some(l), "label"), url: json_text(Some(l), "url") }).collect())
            .unwrap_or_default();
        Some(QuestionInfo { kind: json_text(question, "kind"), kind_label: json_text(question, "kind_label"), choices, links })
    }

    /// The waiting step's output carrying these details.
    pub fn to_output(&self) -> String {
        let mut choices = Vec::new();
        for c in &self.choices {
            let mut o = sonic_rs::Object::new();
            o.insert("value", c.value.as_str());
            o.insert("description", c.description.as_str());
            o.insert("require_reason", c.require_reason);
            choices.push(Value::from(o));
        }
        let mut links = Vec::new();
        for l in &self.links {
            let mut o = sonic_rs::Object::new();
            o.insert("label", l.label.as_str());
            o.insert("url", l.url.as_str());
            links.push(Value::from(o));
        }
        let mut q = sonic_rs::Object::new();
        q.insert("kind", self.kind.as_str());
        q.insert("kind_label", self.kind_label.as_str());
        q.insert("choices", Value::from(choices));
        q.insert("links", Value::from(links));
        let mut root = sonic_rs::Object::new();
        root.insert("question", Value::from(q));
        sonic_rs::to_string(&root).unwrap_or_default()
    }
}

/// Who answered a question and when, from its step's output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answered {
    pub answer: String,
    pub reason: String,
    pub by: String,
    pub at_ms: u64,
    pub withdrawn: bool,
}

impl Answered {
    pub fn of(record: &orbit_proto::StepRecord) -> Option<Answered> {
        let value = sonic_rs::from_str::<Value>(&record.output).ok()?;
        let answer = value.get("answer")?.as_str()?.to_owned();
        Some(Answered {
            answer,
            reason: json_text(Some(&value), "reason"),
            by: json_text(Some(&value), "answered_by"),
            at_ms: value.get("answered_at").and_then(|v| v.as_u64()).unwrap_or(0),
            withdrawn: value.get("withdrawn").and_then(|v| v.as_bool()).unwrap_or(false),
        })
    }
}

/// Whether a step waits for room in a pool.
pub fn is_queued(record: &orbit_proto::StepRecord) -> bool {
    record.status == orbit_proto::StepStatus::Waiting
        && record.retry_ms == 0
        && record.thread.is_none()
        && record.child.is_none()
        && record.error.starts_with(QUEUED)
}

/// The record of the step a run is at (the first one not done or
/// skipped), with its index.
pub fn current_step(run: &orbit_proto::WorkflowRun) -> Option<(usize, &orbit_proto::StepRecord)> {
    run.steps
        .iter()
        .enumerate()
        .find(|(_, s)| !is_reserved(&s.id) && !matches!(s.status, orbit_proto::StepStatus::Done | orbit_proto::StepStatus::Skipped))
}

/// Whether a run waits for room in a pool (its next step is queued).
pub fn run_queued(run: &orbit_proto::WorkflowRun) -> bool {
    run.status == orbit_proto::WorkflowStatus::Running && current_step(run).is_some_and(|(_, s)| is_queued(s))
}

/// Whether a step record is one of the run's reserved records, not a step.
pub fn is_reserved(id: &str) -> bool {
    id.starts_with('@')
}

/// A run's template context.
pub fn context(run: &orbit_proto::WorkflowRun) -> Value {
    context_with(run, None)
}

/// A run's template context with the shared store as `{{store.…}}`.
pub fn context_with(run: &orbit_proto::WorkflowRun, store: Option<&Value>) -> Value {
    let input: Value = sonic_rs::from_str(&run.input).unwrap_or_else(|_| Value::new_object());
    let mut steps = sonic_rs::Object::new();
    for step in &run.steps {
        if !step.output.is_empty()
            && !is_reserved(&step.id)
            && step.status == orbit_proto::StepStatus::Done
            && let Ok(v) = sonic_rs::from_str::<Value>(&step.output)
        {
            steps.insert(&step.id, v);
        }
    }
    let mut run_info = sonic_rs::Object::new();
    run_info.insert("id", run.id.to_string().as_str());
    run_info.insert("workflow", run.workflow.as_str());
    let mut root = sonic_rs::Object::new();
    root.insert("input", input);
    root.insert("steps", Value::from(steps));
    root.insert("run", Value::from(run_info));
    if let Some(store) = store {
        root.insert("store", store.clone());
    }
    root.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELEASE: &str = r#"
title = "Release"
project = "/tmp/api"
input = { version = "string" }

[[trigger]]
daily = "09:00"

[[trigger]]
webhook = true

[[step]]
id = "notes"
agent = "Write release notes for {{input.version}}."
returns = { summary = "string", risky = "bool" }

[[step]]
id = "ship"
ask = "Ship {{input.version}}? {{steps.notes.summary}}"
choices = ["Ship", "Hold"]

[[step]]
id = "held"
when = "{{steps.ship.answer}} != Ship"
stop = "Held back."

[[step]]
id = "tag"
run = "git tag v{{input.version}}"
"#;

    #[test]
    fn a_file_reads_into_steps_and_triggers() {
        let w = parse("release", RELEASE).unwrap();
        assert_eq!(w.title, "Release");
        assert_eq!(w.input, vec![("version".to_owned(), Kind::String)]);
        assert_eq!(w.triggers, vec![WorkflowTrigger::Daily(9, 0), WorkflowTrigger::Webhook]);
        assert_eq!(w.steps.len(), 4);
        assert_eq!(w.steps[0].returns.len(), 2);
        assert!(matches!(&w.steps[1].kind, StepKind::Ask { choices, .. } if choices.len() == 2));
        assert_eq!(w.steps[3].retries, 3, "shell steps retry three times");
        assert_eq!(w.triggers[0].describe(), "daily 09:00");
    }

    #[test]
    fn mistakes_are_explained() {
        let err = |text: &str| parse("x", text).unwrap_err();
        assert!(err("").contains("[[step]]"));
        assert!(err("[[step]]\nid = \"a\"").contains("needs one of"));
        assert!(err("[[step]]\nid = \"a\"\nrun = \"x\"\nask = \"y\"").contains("more than one"));
        assert!(err("[[step]]\nid = \"a\"\nrun = \"x\"\n[[step]]\nid = \"a\"\nrun = \"y\"").contains("Two steps"));
        assert!(err("[[trigger]]\ndaily = \"25:00\"\n[[step]]\nid = \"a\"\nrun = \"x\"").contains("time of day"));
        assert!(err("[[trigger]]\nnew_pr = true\n[[step]]\nid = \"a\"\nrun = \"x\"").contains("project"));
        assert!(err("bogus = 1").contains("bogus"));
        assert!(parse("../x", "[[step]]\nid = \"a\"\nrun = \"x\"").is_err());
    }

    #[test]
    fn templates_and_conditions_read_the_context() {
        let ctx: Value = sonic_rs::from_str(r#"{"input":{"version":"1.2"},"steps":{"ship":{"answer":"Hold"},"t":{"labels":["a","b"]}}}"#).unwrap();
        assert_eq!(render("v{{input.version}} {{ steps.t.labels }} {{nope}}", &ctx), "v1.2 [\"a\",\"b\"] ");
        assert_eq!(render("{{steps.t.labels[]}}", &ctx), "a, b");
        assert!(holds("{{steps.ship.answer}} != Ship", &ctx));
        assert!(!holds("{{steps.ship.answer}} == Ship", &ctx));
        assert!(holds("", &ctx));
        assert!(!holds("{{steps.gone}}", &ctx));
        assert!(holds("{{input.version}}", &ctx));
    }

    #[test]
    fn agent_returns_are_found_and_typed() {
        let returns = vec![("label".to_owned(), Kind::String), ("urgent".to_owned(), Kind::Bool)];
        let text = "Looked at it.\n\n```json\n{\"label\": \"bug\", \"urgent\": true}\n```";
        let out: Value = sonic_rs::from_str(&agent_output(text, &returns).unwrap()).unwrap();
        assert_eq!(out.get("label").and_then(|v| v.as_str()), Some("bug"));
        assert_eq!(out.get("urgent").and_then(|v| v.as_bool()), Some(true));
        assert!(out.get("text").is_some());
        // A bare object at the end works too; wrong types are explained.
        let bare = "Done: {\"label\": \"bug\", \"urgent\": \"yes\"}";
        assert_eq!(agent_output(bare, &returns).unwrap_err(), "“urgent” should be true or false.");
        assert!(agent_output("no json", &returns).unwrap_err().contains("JSON"));
        assert!(agent_output("anything", &[]).is_ok());
        assert!(returns_instructions(&returns).contains("\"urgent\" (true or false)"));
    }
}
