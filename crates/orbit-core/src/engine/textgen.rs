//! One-shot text generation in the engine: thread titles after the first
//! turn, and [`Command::GenerateText`] for commit messages, pull request
//! text, branch names and anything else other parts of Orbit need written.
//!
//! Settings › Source control picks the backend ([`TextGenSettings`]):
//!
//! * **A coding agent** (the default). The text is written by the thread's
//!   own instance when it can do so cheaply (Claude Code with Haiku, Codex
//!   with low effort), so it runs on the account the user picked for that
//!   thread; otherwise by the first signed-in Claude Code or Codex, and
//!   failing both by one headless turn of the thread's own agent. A task
//!   can name its own agent and model (`codex`, `claude/sonnet`).
//! * **A model API** (`engine/textapi.rs`): OpenAI, Anthropic, OpenRouter
//!   or an OpenAI-compatible server such as Ollama or LM Studio, with a
//!   model per task.
//!
//! The writing style (follow the repository, Conventional Commits, or the
//! user's own instructions) and whether to fill in pull request templates
//! go into the prompts. Nothing waits on generation: the engine hands back
//! a future and applies the result when it lands.

use std::collections::HashMap;

use crossfire::BlockingTxTrait;
use orbit_proto::*;

use super::orchestrator::{Deferred, Internal, Orchestrator};
use crate::provider::{Launch, oneshot};

/// Titles are cut to this many characters.
const TITLE_MAX: usize = 60;
/// How much of the conversation a title prompt carries.
const TITLE_INPUT: usize = 4_000;
/// How much input other tasks carry (diffs are long).
const TASK_INPUT: usize = 60_000;

/// The engine's text generator: runs a prompt on an instance. The default
/// uses [`oneshot`]; tests use the session launcher.
pub(crate) enum Generator {
    /// Claude Code and Codex through their one-shot CLIs, everything else
    /// through a headless session.
    Native,
    /// Always a headless session through the engine's launcher (tests and
    /// benchmarks, whose launcher is scripted).
    Launcher,
}

impl Orchestrator {
    /// The instance that writes text for a thread (or for no thread).
    fn text_launch(&self, thread: Option<ThreadId>) -> Option<Launch> {
        let config = thread.and_then(|t| self.store.thread(t)).map(|t| t.config.clone()).unwrap_or_else(|| self.store.defaults().clone());
        let own = self.instance_of(&config);
        let usable = |id: &str| self.providers.iter().any(|p| p.instance_id() == id && p.installed && p.signed_in != Some(false));
        let cheap = matches!(own.kind, ProviderKind::Claude | ProviderKind::Codex);
        if (cheap && usable(&own.id)) || matches!(self.generator, Generator::Launcher) {
            return Some(self.launch_of(&own));
        }
        for kind in [ProviderKind::Claude, ProviderKind::Codex] {
            if usable(kind.id()) {
                return Some(self.launch_of(&ProviderInstance::builtin(kind)));
            }
        }
        usable(&own.id).then(|| self.launch_of(&own))
    }

    /// A future that generates text for `prompt`.
    pub(crate) fn generate(&mut self, launch: Launch, prompt: String) -> Deferred {
        let native = matches!(self.generator, Generator::Native) && matches!(launch.kind, ProviderKind::Claude | ProviderKind::Codex);
        if native {
            return Box::pin(async move { oneshot::generate(launch, prompt).await.map(Reply::Text) });
        }
        let (tx, rx) = crossfire::mpsc::unbounded_async();
        let handle = (self.launcher)(launch.kind, oneshot::headless_spec(&launch), tx);
        Box::pin(async move {
            tokio::time::timeout(oneshot::TIMEOUT, oneshot::via_session(handle, rx, prompt))
                .await
                .unwrap_or_else(|_| Err("No answer in time.".into()))
                .map(Reply::Text)
        })
    }

    /// A future that writes the answer to `prompt` for a task of `kind`
    /// (`None`: free-form) on the backend `settings` pick.
    fn write_with(&mut self, thread: Option<ThreadId>, kind: Option<TextTaskKind>, prompt: String, settings: &TextGenSettings) -> Deferred {
        let model = match kind {
            Some(kind) => settings.model_for(kind),
            None => Some(settings.model.trim()).filter(|m| !m.is_empty()).unwrap_or(settings.backend.default_model()).to_owned(),
        };
        // A named generator: `<generator id>:<model>`.
        if let Some((api, model)) = super::textapi::pick_generator(settings, &model) {
            return Box::pin(async move { super::textapi::generate_resolved(api, &model, &prompt).await.map(Reply::Text) });
        }
        if settings.backend != TextBackend::Agent {
            let settings = settings.clone();
            return Box::pin(async move { super::textapi::generate_resolved(settings, &model, &prompt).await.map(Reply::Text) });
        }
        // The agent backend: `instance` or `instance/model`, else automatic.
        let (instance, agent_model) = match model.split_once('/') {
            Some((instance, m)) => (instance.trim().to_owned(), Some(m.trim().to_owned()).filter(|m| !m.is_empty())),
            None => (model.trim().to_owned(), None),
        };
        let launch = if instance.is_empty() {
            self.text_launch(thread)
        } else {
            match crate::provider::presets::find(&self.store.settings().agents.instances, &instance) {
                Some(found) => Some(self.launch_of(&found)),
                None => return Box::pin(async move { Err(format!("No agent called “{instance}” is set up for writing text.")) }),
            }
        };
        let Some(launch) = launch else {
            return Box::pin(async { Err("No signed-in agent can write this. Set one up in Settings.".to_owned()) });
        };
        self.generate_model(launch, prompt, agent_model)
    }

    /// [`Self::generate`] with a model for Claude Code or Codex.
    fn generate_model(&mut self, launch: Launch, prompt: String, model: Option<String>) -> Deferred {
        let native = matches!(self.generator, Generator::Native) && matches!(launch.kind, ProviderKind::Claude | ProviderKind::Codex);
        if native && model.is_some() {
            return Box::pin(async move { oneshot::generate_with(launch, prompt, model).await.map(Reply::Text) });
        }
        self.generate(launch, prompt)
    }

    /// [`ForgeCommand::TestTextGeneration`]: a sample for `kind` with
    /// unsaved `settings`.
    pub(crate) fn test_text_generation(&mut self, kind: TextTaskKind, settings: SourceControlSettings) -> Deferred {
        let settings = settings.sanitized().text;
        let (task, input) = sample(kind);
        let prompt = styled_prompt(&task, input, &settings);
        let future = self.write_with(None, Some(kind), prompt, &settings);
        Box::pin(async move {
            match future.await? {
                Reply::Text(text) => Ok(Reply::Text(clean(&task, &text))),
                other => Ok(other),
            }
        })
    }

    /// [`Command::GenerateText`].
    pub(crate) fn generate_text(&mut self, thread: Option<ThreadId>, task: TextTask, input: String) -> Deferred {
        // The thread's project may write in its own style and model.
        let project = thread.and_then(|t| self.store.thread(t)).and_then(|t| t.project);
        let settings = self.source_control().text_for(project);
        let prompt = match (&task, thread) {
            (TextTask::ThreadTitle, Some(thread)) => self.title_prompt(thread, &input, &settings),
            _ => styled_prompt(&task, &input, &settings),
        };
        let future = self.write_with(thread, task_kind(&task), prompt, &settings);
        Box::pin(async move {
            match future.await? {
                Reply::Text(text) => Ok(Reply::Text(clean(&task, &text))),
                other => Ok(other),
            }
        })
    }

    /// The title prompt for `thread`, with the title instructions of its
    /// project or host (Settings › Threads).
    fn title_prompt(&self, thread: ThreadId, input: &str, settings: &TextGenSettings) -> String {
        let project = self.store.thread(thread).and_then(|t| t.project);
        with_title_instructions(styled_prompt(&TextTask::ThreadTitle, input, settings), self.thread_prefs().title_instructions_for(project))
    }

    /// Remembers the title seeded from the first message, so a generated
    /// title replaces it only if nobody renamed the thread meanwhile.
    pub(crate) fn note_seeded_title(&mut self, thread: ThreadId, title: String) {
        self.seeded_titles.insert(thread, title);
    }

    /// After a thread's first completed turn, writes it a real title.
    pub(crate) fn after_turn_for_title(&mut self, thread: ThreadId, completed: bool) {
        if !completed || !self.store.settings().agents.generate_titles {
            return;
        }
        let Some(seed) = self.seeded_titles.remove(&thread) else { return };
        let Some(t) = self.store.thread(thread) else { return };
        if t.title != seed {
            return; // renamed by the user or by the agent
        }
        let Ok(timeline) = self.store.load_timeline(thread) else { return };
        let conversation = title_input(timeline.items());
        let first = timeline.items().iter().find_map(|i| match &i.body {
            ItemBody::User(m) => Some(m.text.clone()),
            _ => None,
        });
        if conversation.trim().is_empty() {
            return;
        }
        let project = self.store.thread(thread).and_then(|t| t.project);
        let settings = self.source_control().text_for(project);
        if settings.backend == TextBackend::Agent && settings.own_model(TextTaskKind::ThreadTitle).is_empty() && self.text_launch(Some(thread)).is_none() {
            return;
        }
        let prompt = self.title_prompt(thread, &conversation, &settings);
        // Issue and pull request addresses in the first message are read
        // first, so the title says what they are about.
        let links = super::title_links::title_links(first.as_deref().unwrap_or_default());
        let tx = self.internal_tx.clone();
        if !links.is_empty() {
            let repo = self.store.thread(thread).cloned().and_then(|t| self.repo_of(&t));
            let (service, config, git) = (self.forge.service.clone(), self.forge_config(), self.git.clone());
            tokio::spawn(async move {
                let subjects = super::title_links::read_subjects(&service, &config, &git, repo, links).await;
                let prompt = format!("{prompt}{}", super::title_links::linked_context(&subjects));
                let Some(future) = super::links::ask(&tx, move |o| {
                    let settings = o.source_control().text.clone();
                    o.write_with(Some(thread), Some(TextTaskKind::ThreadTitle), prompt, &settings)
                })
                .await
                else {
                    return;
                };
                let title = match future.await {
                    Ok(Reply::Text(text)) => clean(&TextTask::ThreadTitle, &text),
                    Ok(_) => return,
                    Err(err) => {
                        log::debug!("no generated title for {thread}: {err}");
                        return;
                    }
                };
                let _ = tx.send(Internal::TitleGenerated { thread, seed, title });
            });
            return;
        }
        let future = self.write_with(Some(thread), Some(TextTaskKind::ThreadTitle), prompt, &settings);
        tokio::spawn(async move {
            let title = match future.await {
                Ok(Reply::Text(text)) => clean(&TextTask::ThreadTitle, &text),
                Ok(_) => return,
                Err(err) => {
                    log::debug!("no generated title for {thread}: {err}");
                    return;
                }
            };
            let _ = tx.send(Internal::TitleGenerated { thread, seed, title });
        });
    }

    pub(crate) fn on_title_generated(&mut self, thread: ThreadId, seed: String, title: String) {
        if title.is_empty() {
            return;
        }
        let mut named = false;
        self.update_thread(thread, |t| {
            if t.title == seed {
                t.title = title;
                named = true;
            }
        });
        if named {
            self.name_branch_after_title(thread);
        }
    }
}

/// Seeded titles waiting for their first turn, by thread.
pub(crate) type SeededTitles = HashMap<ThreadId, String>;

fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut at = max;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    &text[..at]
}

/// The first exchange of a thread, for its title.
fn title_input(items: &[Item]) -> String {
    let user = items.iter().find_map(|i| match &i.body {
        ItemBody::User(m) => Some(m.text.clone()),
        _ => None,
    });
    let reply = items.iter().rev().find_map(|i| match &i.body {
        ItemBody::Assistant { text } if i.turn == 1 && !text.trim().is_empty() => Some(text.clone()),
        _ => None,
    });
    let mut out = String::new();
    if let Some(user) = user {
        out.push_str(&format!("User: {}\n", cut(user.trim(), TITLE_INPUT / 2)));
    }
    if let Some(reply) = reply {
        out.push_str(&format!("Agent: {}\n", cut(reply.trim(), TITLE_INPUT / 2)));
    }
    out
}

/// A thread's conversation for a title written again: its first message
/// and its latest reply, so the title follows where the thread went.
pub(crate) fn regenerate_input(items: &[Item]) -> String {
    let user = items.iter().find_map(|i| match &i.body {
        ItemBody::User(m) if !m.text.trim().is_empty() => Some(m.text.clone()),
        _ => None,
    });
    let latest = items.iter().rev().find_map(|i| match &i.body {
        ItemBody::User(m) if !m.text.trim().is_empty() => Some(m.text.clone()),
        _ => None,
    });
    let reply = items.iter().rev().find_map(|i| match &i.body {
        ItemBody::Assistant { text } if !text.trim().is_empty() => Some(text.clone()),
        _ => None,
    });
    let mut out = String::new();
    if let Some(user) = &user {
        out.push_str(&format!("User: {}\n", cut(user.trim(), TITLE_INPUT / 3)));
    }
    if let Some(latest) = latest.filter(|l| Some(l) != user.as_ref()) {
        out.push_str(&format!("User, later: {}\n", cut(latest.trim(), TITLE_INPUT / 3)));
    }
    if let Some(reply) = reply {
        out.push_str(&format!("Agent: {}\n", cut(reply.trim(), TITLE_INPUT / 3)));
    }
    out
}

/// The task kind whose model a task uses; `None` for free-form tasks.
pub(crate) fn task_kind(task: &TextTask) -> Option<TextTaskKind> {
    match task {
        TextTask::ThreadTitle => Some(TextTaskKind::ThreadTitle),
        TextTask::CommitMessage => Some(TextTaskKind::CommitMessage),
        TextTask::PullRequest => Some(TextTaskKind::PullRequest),
        TextTask::BranchName => Some(TextTaskKind::BranchName),
        // The suggested next prompt is written by the same cheap model as titles.
        TextTask::NextPrompt => Some(TextTaskKind::ThreadTitle),
        TextTask::Custom { .. } => None,
    }
}

/// A made-up input for the settings page's Test button.
fn sample(kind: TextTaskKind) -> (TextTask, &'static str) {
    const DIFF: &str = "Branch: main\n\ndiff --git a/src/login.rs b/src/login.rs\n--- a/src/login.rs\n+++ b/src/login.rs\n\
@@ -10,7 +10,9 @@ fn redirect_after_login(user: &User) -> Url {\n-    Url::parse(\"/\").unwrap()\n\
+    // Send people back where they were before signing in.\n+    user.return_to.clone().unwrap_or_else(|| Url::parse(\"/\").unwrap())\n }\n";
    match kind {
        TextTaskKind::CommitMessage => (TextTask::CommitMessage, DIFF),
        TextTaskKind::PullRequest => (TextTask::PullRequest, DIFF),
        TextTaskKind::BranchName => (TextTask::BranchName, DIFF),
        TextTaskKind::ThreadTitle => (
            TextTask::ThreadTitle,
            "User: After signing in, people land on the home page instead of where they were. Fix it.\nAgent: The redirect ignored return_to; it uses it now.\n",
        ),
    }
}

/// How the writing style reads in a prompt about commit messages or pull
/// requests.
fn style_rule(settings: &TextGenSettings) -> String {
    match settings.style {
        WritingStyle::Repository => "Follow the repository's conventions if the input shows them.".to_owned(),
        WritingStyle::Conventional => "Use Conventional Commits: the summary is `type(scope): description`, with type one of feat, \
fix, docs, style, refactor, perf, test, build, ci, chore or revert, and the scope optional."
            .to_owned(),
        WritingStyle::Custom if !settings.instructions.is_empty() => {
            format!("Follow these instructions on style:\n<style>\n{}\n</style>", settings.instructions)
        }
        WritingStyle::Custom => "Follow the repository's conventions if the input shows them.".to_owned(),
    }
}

/// The prompt for a task, written in the style `settings` asks for.
pub fn styled_prompt(task: &TextTask, input: &str, settings: &TextGenSettings) -> String {
    let style = style_rule(settings);
    let input = cut(input, TASK_INPUT);
    match task {
        TextTask::CommitMessage => format!(
            "Write a git commit message for these changes. First line: imperative summary, at most 72 \
             characters, no trailing period. Then a blank line and a short body explaining what changed and \
             why, wrapped at 72 columns, only if it adds something. {style} Reply with the message only.\n\n\
             <changes>\n{input}\n</changes>"
        ),
        TextTask::PullRequest => {
            let template = if settings.follow_templates {
                "If the input includes a pull request template, fill it in instead of the sections above."
            } else {
                "Ignore any pull request template in the input."
            };
            format!(
                "Write a pull request for these changes. First line: the title, at most 72 characters, no \
                 trailing period. Then a blank line and the body in Markdown with a short \"## Summary\" and a \
                 \"## Testing\" section. {template} {style} Reply with the title and body only.\n\n\
                 <changes>\n{input}\n</changes>"
            )
        }
        TextTask::BranchName => {
            let prefix = match settings.style {
                WritingStyle::Conventional => "Start with the change type and a slash (feat/, fix/, docs/, refactor/, chore/). ",
                _ => "No prefix. ",
            };
            format!(
                "Write a git branch name for this work: 2 to 5 lowercase English words joined by hyphens, naming \
                 the change. {prefix}No spaces, no quotes. Reply with the branch name only.\n\n<work>\n{input}\n</work>"
            )
        }
        other => task_prompt(other, input),
    }
}

/// A title prompt with the user's own instructions added.
pub fn with_title_instructions(prompt: String, instructions: &str) -> String {
    let instructions = instructions.trim();
    if instructions.is_empty() {
        return prompt;
    }
    format!("{prompt}\n\nThe user's instructions for titles, followed where they don't conflict with the above:\n<instructions>\n{instructions}\n</instructions>")
}

/// The prompt for a task.
pub fn task_prompt(task: &TextTask, input: &str) -> String {
    let input = cut(input, TASK_INPUT);
    match task {
        TextTask::ThreadTitle => format!(
            "Write a title for this coding conversation: 3 to 7 words, sentence case, naming the task, \
             no quotes, no trailing period. Reply with the title only.\n\n<conversation>\n{input}\n</conversation>"
        ),
        TextTask::CommitMessage => format!(
            "Write a git commit message for these changes. First line: imperative summary, at most 72 \
             characters, no trailing period. Then a blank line and a short body explaining what changed and \
             why, wrapped at 72 columns, only if it adds something. Follow the repository's conventions if \
             the input shows them. Reply with the message only.\n\n<changes>\n{input}\n</changes>"
        ),
        TextTask::PullRequest => format!(
            "Write a pull request for these changes. First line: the title, at most 72 characters, no \
             trailing period. Then a blank line and the body in Markdown with a short \"## Summary\" and a \
             \"## Testing\" section. Follow a pull request template if the input includes one. Reply with \
             the title and body only.\n\n<changes>\n{input}\n</changes>"
        ),
        TextTask::Custom { instructions } => format!("{instructions}\n\n<input>\n{input}\n</input>"),
        TextTask::BranchName => styled_prompt(task, input, &TextGenSettings::default()),
        TextTask::NextPrompt => format!(
            "Here is the end of a conversation between a developer and a coding agent. Predict the developer's \
             next message to the agent: one short sentence in their voice, as they would type it (for example \
             \"Run the tests\" or \"Commit this\"). Do not answer or explain. If there is no clear next step, \
             reply NONE. Reply with the message only.\n\n<conversation>\n{input}\n</conversation>"
        ),
    }
}

/// Branch names are cut to this many characters.
const BRANCH_MAX: usize = 50;

/// A model's answer as a valid branch name: lowercase words joined by
/// hyphens, at most one `type/` prefix, nothing git would refuse.
pub fn branch_name(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    // "Sure! `fix/thing`": the name is what is quoted.
    let line = match line.split('`').nth(1) {
        Some(quoted) if !quoted.trim().is_empty() => quoted,
        _ => line,
    };
    let line = line.trim_matches(['"', '\'', '`', '*', ' ']);
    let line = line.strip_prefix("Branch:").or_else(|| line.strip_prefix("branch:")).unwrap_or(line).trim();
    let (prefix, rest) = match line.split_once('/') {
        Some((p, r)) if !p.is_empty() && p.len() <= 10 && p.chars().all(|c| c.is_ascii_alphabetic()) => (Some(p.to_ascii_lowercase()), r),
        _ => (None, line),
    };
    let mut name = String::new();
    for c in rest.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    let mut name: String = name.trim_matches('-').chars().take(BRANCH_MAX).collect();
    while name.ends_with('-') {
        name.pop();
    }
    match prefix {
        Some(prefix) if !name.is_empty() => format!("{prefix}/{name}"),
        _ => name,
    }
}

/// Longest suggested next prompt kept, in characters.
const NEXT_PROMPT_MAX: usize = 200;

/// Tidies a model's answer for its task: no code fences, no labels or
/// quotes around titles, bounded length.
pub fn clean(task: &TextTask, text: &str) -> String {
    let text = text.trim();
    let text = text
        .strip_prefix("```")
        .map(|rest| rest.split_once('\n').map(|(_, body)| body).unwrap_or(rest))
        .and_then(|body| body.trim_end().strip_suffix("```"))
        .unwrap_or(text)
        .trim();
    match task {
        TextTask::ThreadTitle => {
            let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            let line = line.strip_prefix("Title:").or_else(|| line.strip_prefix("title:")).unwrap_or(line).trim();
            let line = line.trim_matches(['"', '\'', '`', '*', '#', ' ']).trim_end_matches('.');
            let mut title: String = line.chars().take(TITLE_MAX).collect();
            if line.chars().count() > TITLE_MAX {
                title = title.trim_end().to_owned();
                title.push('…');
            }
            if title.eq_ignore_ascii_case("title") { String::new() } else { title }
        }
        TextTask::BranchName => branch_name(text),
        TextTask::NextPrompt => {
            let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            let line = line.trim_matches(['"', '\'', '`', '*', ' ']);
            let refused = line.trim_end_matches('.').eq_ignore_ascii_case("none") || line.chars().count() > NEXT_PROMPT_MAX;
            if refused { String::new() } else { line.to_owned() }
        }
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_lose_labels_quotes_and_periods() {
        assert_eq!(clean(&TextTask::ThreadTitle, "Title: \"Fix the login bug.\"\n"), "Fix the login bug");
        assert_eq!(clean(&TextTask::ThreadTitle, "```\nAdd dark mode\n```"), "Add dark mode");
        assert_eq!(clean(&TextTask::ThreadTitle, "title"), "");
        let long = "word ".repeat(30);
        assert!(clean(&TextTask::ThreadTitle, &long).chars().count() <= TITLE_MAX + 1);
    }

    #[test]
    fn branch_names_come_out_valid() {
        assert_eq!(branch_name("Fix login redirect"), "fix-login-redirect");
        assert_eq!(branch_name("`feat/Add Dark_Mode!`"), "feat/add-dark-mode");
        assert_eq!(branch_name("Branch: fix/a..b~c^d:e"), "fix/a-b-c-d-e");
        assert_eq!(clean(&TextTask::BranchName, "```\nchore/bump-deps\n```"), "chore/bump-deps");
        assert!(branch_name(&"word-".repeat(40)).len() <= BRANCH_MAX);
        assert_eq!(branch_name("!!!"), "");
        assert_eq!(branch_name("Sure! `fix/Thing`"), "fix/thing");
    }

    #[test]
    fn the_writing_style_reaches_the_prompts() {
        let mut s = TextGenSettings::default();
        assert!(styled_prompt(&TextTask::CommitMessage, "diff", &s).contains("repository's conventions"));
        s.style = WritingStyle::Conventional;
        assert!(styled_prompt(&TextTask::CommitMessage, "diff", &s).contains("Conventional Commits"));
        assert!(styled_prompt(&TextTask::BranchName, "diff", &s).contains("feat/"));
        s.style = WritingStyle::Custom;
        s.instructions = "Write in French.".into();
        assert!(styled_prompt(&TextTask::PullRequest, "diff", &s).contains("Write in French."));
        s.follow_templates = false;
        assert!(styled_prompt(&TextTask::PullRequest, "diff", &s).contains("Ignore any pull request template"));
        s.follow_templates = true;
        assert!(styled_prompt(&TextTask::PullRequest, "diff", &s).contains("fill it in"));
    }

    #[test]
    fn each_task_uses_its_own_model_else_the_shared_one() {
        let mut s = TextGenSettings { backend: TextBackend::OpenAi, ..Default::default() };
        assert_eq!(s.model_for(TextTaskKind::CommitMessage), "gpt-4o-mini");
        s.model = "gpt-4.1".into();
        s.set_own_model(TextTaskKind::BranchName, "gpt-4.1-nano");
        assert_eq!(s.model_for(TextTaskKind::CommitMessage), "gpt-4.1");
        assert_eq!(s.model_for(TextTaskKind::BranchName), "gpt-4.1-nano");
        s.set_own_model(TextTaskKind::BranchName, "");
        assert_eq!(s.model_for(TextTaskKind::BranchName), "gpt-4.1");
        assert_eq!(task_kind(&TextTask::Custom { instructions: String::new() }), None);
    }

    #[test]
    fn title_instructions_are_added_only_when_given() {
        let base = task_prompt(&TextTask::ThreadTitle, "User: hi");
        assert_eq!(with_title_instructions(base.clone(), "  "), base);
        let with = with_title_instructions(base.clone(), "Start with the ticket key.");
        assert!(with.starts_with(&base) && with.contains("<instructions>\nStart with the ticket key.\n</instructions>"), "{with}");
    }

    #[test]
    fn next_prompts_are_one_line_or_nothing() {
        assert_eq!(clean(&TextTask::NextPrompt, "\"Run the tests\"\n\nBecause…"), "Run the tests");
        assert_eq!(clean(&TextTask::NextPrompt, "NONE."), "");
        assert_eq!(clean(&TextTask::NextPrompt, "none"), "");
        assert_eq!(clean(&TextTask::NextPrompt, &"word ".repeat(60)), "", "too long to be a guess");
        assert!(task_prompt(&TextTask::NextPrompt, "Agent: Done.").contains("Agent: Done."));
    }

    #[test]
    fn prompts_carry_their_input_bounded() {
        let prompt = task_prompt(&TextTask::CommitMessage, &"x".repeat(TASK_INPUT * 2));
        assert!(prompt.len() < TASK_INPUT + 1_000);
        assert!(task_prompt(&TextTask::ThreadTitle, "User: hi").contains("User: hi"));
    }
}
