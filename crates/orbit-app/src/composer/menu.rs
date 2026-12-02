//! The completion list above the composer: `@` files, the thread's pull
//! requests and issues, and other threads; `$` skills; `/` commands.
//!
//! Ranking here is pure and bounded: skills and commands are a provider's
//! list (hundreds at most) and threads are the shell's records, so filtering
//! them per keystroke costs microseconds. File ranking happens on the host
//! ([`Command::SearchFiles`]); this module only shows its answer.

use orbit_core::fuzzy;
pub use orbit_core::provider::Compaction;
use orbit_proto::*;

/// Rows a list shows.
pub const MAX_ROWS: usize = 8;
/// Thread rows under the files of an `@` list.
pub const MAX_THREAD_ROWS: usize = 3;
/// Pull request and issue rows of an `@` list.
pub const MAX_LINK_ROWS: usize = 3;

/// One row of the list.
#[derive(Clone, Debug, PartialEq)]
pub enum Suggestion {
    File(FileMatch),
    Thread { id: ThreadId, title: String, project: Option<String> },
    /// A pull request or issue the thread works on (`Thread::links`).
    Link(ThreadLink),
    /// A provider command or skill. `skill` rows insert `$name`.
    Command(SlashCommand),
    /// Orbit's own commands.
    Builtin(Builtin),
    /// A code block's language, from the fence picker.
    Language(&'static str),
    /// Another project of this host (`@` by name): inserts its folder's
    /// full path, without changing where the thread works.
    Project { name: String, path: String },
    /// A model of an agent set up here (`@opus`): written into the prompt
    /// as `model:<instance>/<slug>` for the agent to delegate to, without
    /// changing this thread's own model.
    Model { instance: String, slug: String, name: String, agent: String },
    /// Another of the user's machines (`@` by name): a chip telling the
    /// agent the machine exists and how it is reached.
    Machine { id: String, name: String, detail: String },
}

/// Project rows of an `@` list.
pub const MAX_PROJECT_ROWS: usize = 3;
/// Model rows of an `@` list (T3 Code shows up to eight; Orbit's list is
/// shared with files, so fewer).
pub const MAX_MODEL_ROWS: usize = 3;
/// Machine rows of an `@` list.
pub const MAX_MACHINE_ROWS: usize = 2;

/// How a model is named in a prompt for the agent: no `@`, which would read
/// as a file. `model:claude-work/opus`.
pub fn model_mention(instance: &str, slug: &str) -> String {
    format!("model:{instance}/{slug}")
}

/// The `model:<instance>/<slug>` references in `text`, as byte ranges, for
/// showing them as chips again (restored drafts, pastes). A sentence's
/// closing punctuation is not part of the slug.
pub fn model_mention_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find("model:") {
        let start = from + found;
        from = start + "model:".len();
        let at_word_start = text[..start].chars().next_back().is_none_or(|c| c.is_whitespace() || "([\"',".contains(c));
        if !at_word_start {
            continue;
        }
        let rest = &text[from..];
        let end = rest.find(|c: char| c.is_whitespace() || c == ',' || c == '"' || c == '\'').unwrap_or(rest.len());
        let word = rest[..end].trim_end_matches(['.', ';', ':', '!', '?', ')', ']']);
        let Some((instance, slug)) = word.split_once('/') else { continue };
        let instance_ok = instance.starts_with(|c: char| c.is_ascii_alphabetic())
            && instance.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if instance_ok && !slug.is_empty() {
            out.push(start..from + word.len());
            from += word.len();
        }
    }
    out
}

/// The `(instance, slug)` a model mention's text names.
pub fn model_mention_parts(text: &str) -> Option<(&str, &str)> {
    text.strip_prefix("model:")?.split_once('/')
}

/// The host's projects whose name (or folder name) matches `query`, best
/// first; the open project is left out (its files are listed already).
/// A bare `@` lists none: projects are found by name.
pub fn rank_projects<'a>(
    query: &str,
    projects: impl Iterator<Item = (&'a str, &'a str)>,
    exclude_path: Option<&str>,
    limit: usize,
) -> Vec<Suggestion> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let scored = projects.filter(|(_, path)| Some(*path) != exclude_path).filter_map(|(name, path)| {
        let folder = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let score = fuzzy::score(query, name).max(fuzzy::score(query, &folder))?;
        Some((score, (score, (name, path))))
    });
    fuzzy::strong(fuzzy::top(scored, limit))
        .into_iter()
        .map(|(name, path)| Suggestion::Project { name: name.to_owned(), path: path.to_owned() })
        .collect()
}

/// Models of the agents set up here that match `query` (two letters at
/// least; `:`, `/` and `-` split words, as in `@opus:work`), best first.
/// Every word must start a word of the model's name, slug or agent.
pub fn rank_models(query: &str, providers: &[ProviderInfo], limit: usize) -> Vec<Suggestion> {
    let words: Vec<String> =
        query.to_lowercase().split([':', '/', '-', ' ']).filter(|w| !w.is_empty()).map(str::to_owned).collect();
    if words.iter().map(|w| w.len()).sum::<usize>() < 2 {
        return Vec::new();
    }
    let starts_a_word = |haystack: &str, word: &str| {
        haystack.match_indices(word).any(|(i, _)| i == 0 || !haystack[..i].chars().next_back().is_some_and(char::is_alphanumeric))
    };
    let mut hits = Vec::new();
    for provider in providers.iter().filter(|p| p.installed) {
        for model in &provider.models {
            let haystack =
                format!("{} {} {} {}", model.name, model.slug, provider.display_name(), provider.kind.id()).to_lowercase();
            if !words.iter().all(|w| starts_a_word(&haystack, w)) {
                continue;
            }
            // Names that start with the query first, then shorter names.
            let name = model.name.to_lowercase();
            let rank = (!name.starts_with(&words[0]) as usize, model.name.len());
            hits.push((
                rank,
                Suggestion::Model {
                    instance: provider.instance_id().to_owned(),
                    slug: model.slug.clone(),
                    name: model.name.clone(),
                    agent: provider.display_name().to_owned(),
                },
            ));
        }
    }
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter().take(limit).map(|(_, s)| s).collect()
}

/// How a machine is reached, as a machine chip tells the agent. Never its
/// token.
pub fn machine_detail(host: &orbit_net::remote::hosts::HostEntry) -> String {
    use orbit_net::remote::hosts::HostKind;
    match &host.kind {
        HostKind::Local => "This computer's own Orbit host".into(),
        HostKind::Ssh { target, port: Some(port), .. } => format!("SSH {target} (port {port})"),
        HostKind::Ssh { target, .. } => format!("SSH {target}"),
        HostKind::Wsl { distro } => format!("the WSL distribution {distro} on this computer"),
        HostKind::Url { url, .. } => format!("an Orbit host at {url}"),
    }
}

/// The user's other machines whose name matches `query`. `machines` are
/// (id, name, how it is reached); a bare `@` lists none.
pub fn rank_machines<'a>(query: &str, machines: impl Iterator<Item = (&'a str, &'a str, &'a str)>, limit: usize) -> Vec<Suggestion> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let scored = machines.filter_map(|(id, name, detail)| fuzzy::score(query, name).map(|s| (s, (s, (id, name, detail)))));
    fuzzy::strong(fuzzy::top(scored, limit))
        .into_iter()
        .map(|(id, name, detail)| Suggestion::Machine { id: id.to_owned(), name: name.to_owned(), detail: detail.to_owned() })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    /// Open the model picker.
    Model,
    /// Toggle plan mode.
    Plan,
    /// Start a fresh agent session in this thread; the history stays.
    /// Also answers to `/new` and `/reset`.
    Clear,
    /// Ask something in a side chat (`thread/side.rs`); also `/btw`.
    Side,
    /// Have the agent summarize the conversation to free context: typed
    /// as `/compact` and sent like a message; the thread shows
    /// "Compacting…". Claude Code and ACP agents read the command
    /// themselves (with what to keep after it); Codex and OpenCode compact
    /// through their own call, which the adapter makes. Only for agents
    /// that compact one way or the other ([`Compaction`]).
    Compact,
    /// Open the Usage page (limits, tokens, cost); also `/usage`.
    UsageLimits,
}

/// What selecting `/compact` puts in the composer: room for what to keep
/// when the agent reads it, the bare command when its call takes nothing.
pub fn compact_text(compaction: Compaction) -> &'static str {
    match compaction {
        Compaction::Typed => "/compact ",
        Compaction::Call | Compaction::Unsupported => "/compact",
    }
}

impl Builtin {
    pub const ALL: [Builtin; 6] =
        [Builtin::Model, Builtin::Plan, Builtin::Clear, Builtin::Side, Builtin::Compact, Builtin::UsageLimits];

    pub fn name(self) -> &'static str {
        match self {
            Builtin::Model => "model",
            Builtin::Plan => "plan",
            Builtin::Clear => "clear",
            Builtin::Side => "side",
            Builtin::Compact => "compact",
            Builtin::UsageLimits => "usage-limits",
        }
    }

    /// Every name the command answers to, the main one first.
    pub fn names(self) -> &'static [&'static str] {
        match self {
            Builtin::Clear => &["clear", "new", "reset"],
            Builtin::Model => &["model"],
            Builtin::Plan => &["plan"],
            Builtin::Side => &["side", "btw"],
            Builtin::Compact => &["compact"],
            Builtin::UsageLimits => &["usage-limits", "usage", "limits"],
        }
    }

    /// Whether a provider command of this name is replaced by Orbit's.
    pub fn replaces(name: &str) -> bool {
        Builtin::ALL.iter().any(|b| b.names().iter().any(|n| n.eq_ignore_ascii_case(name)))
    }

    /// What the row says, for an agent that compacts as `compaction`.
    pub fn description(self, compaction: Compaction) -> &'static str {
        match self {
            Builtin::Model => "Choose the agent, model and effort",
            Builtin::Plan => "Turn plan mode on or off",
            Builtin::Clear => "Start a fresh agent session here; the conversation stays visible",
            Builtin::Side => "Ask something on the side; this thread keeps working",
            Builtin::Compact if compaction == Compaction::Typed => {
                "Summarize the conversation to free context; add what to keep after it"
            }
            Builtin::Compact => "Summarize the conversation to free context",
            Builtin::UsageLimits => "Open Usage: limits, when they reset, tokens and cost",
        }
    }
}

/// What the `/` menu offers of an agent's list: its commands, and its
/// skills when `with_skills` (Settings › Composer › Skills in the / menu).
/// An agent that doesn't say which are skills keeps them all.
pub fn slash_menu_commands(provider: &ProviderInfo, with_skills: bool) -> Vec<SlashCommand> {
    provider
        .slash_commands
        .iter()
        .filter(|c| with_skills || !provider.skills.iter().any(|s| *s == c.name))
        .cloned()
        .collect()
}

/// What the `$` menu offers: the agent's skills, or its whole list when it
/// doesn't say which are skills.
pub fn skill_menu_commands(provider: &ProviderInfo) -> Vec<SlashCommand> {
    if provider.skills.is_empty() {
        return provider.slash_commands.clone();
    }
    provider.slash_commands.iter().filter(|c| provider.skills.iter().any(|s| *s == c.name)).cloned().collect()
}

/// Provider commands and skills for `query`, best first. Names match
/// before descriptions; `__internal` commands are hidden; duplicates by name
/// keep the first.
pub fn rank_commands(query: &str, commands: &[SlashCommand], limit: usize) -> Vec<SlashCommand> {
    let mut seen = std::collections::HashSet::new();
    let unique = commands.iter().filter(|c| !c.name.starts_with("__") && !c.name.is_empty() && seen.insert(c.name.as_str()));
    if query.is_empty() {
        let mut all: Vec<&SlashCommand> = unique.collect();
        all.sort_by_key(|c| c.name.to_lowercase());
        return all.into_iter().take(limit).cloned().collect();
    }
    let scored = unique.filter_map(|c| {
        let by_name = fuzzy::score(query, &c.name);
        // Descriptions match words, not scattered letters, and rank below
        // any name match.
        let by_description = || contains_ignore_case(&c.description, query).then_some(-200);
        by_name.or_else(by_description).map(|s| (s, c))
    });
    fuzzy::top(scored, limit).into_iter().cloned().collect()
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let haystack = haystack.to_lowercase();
    needle.split_whitespace().all(|term| haystack.contains(&term.to_lowercase()))
}

/// Orbit's commands matching `query`, by any of their names. `/clear`,
/// `/side` and `/compact` need a thread (Home starts a fresh session
/// anyway); `/compact` also an agent that compacts ([`Compaction`]).
pub fn rank_builtins(query: &str, in_thread: bool, compaction: Compaction) -> Vec<Builtin> {
    let compacts = compaction != Compaction::Unsupported;
    let scored = Builtin::ALL
        .into_iter()
        .filter(|b| in_thread || !matches!(b, Builtin::Clear | Builtin::Side | Builtin::Compact))
        .filter(|b| compacts || *b != Builtin::Compact)
        .filter_map(|b| b.names().iter().filter_map(|n| fuzzy::score(query, n)).max().map(|s| (s, b)));
    fuzzy::top(scored, Builtin::ALL.len())
}

/// Threads whose title matches `query`, most relevant then most recent.
/// `threads` are (id, title, project name, updated ms).
pub fn rank_threads<'a>(
    query: &str,
    threads: impl Iterator<Item = (ThreadId, &'a str, Option<&'a str>, u64)>,
    exclude: Option<ThreadId>,
    limit: usize,
) -> Vec<Suggestion> {
    let mut candidates: Vec<(ThreadId, &str, Option<&str>, u64)> =
        threads.filter(|(id, title, _, _)| Some(*id) != exclude && !title.is_empty()).collect();
    candidates.sort_by_key(|(_, _, _, updated)| std::cmp::Reverse(*updated));
    let scored = candidates.into_iter().filter_map(|(id, title, project, _)| {
        if query.is_empty() {
            return Some((0, (0, (id, title, project))));
        }
        fuzzy::score(query, title).map(|s| (s, (s, (id, title, project))))
    });
    fuzzy::strong(fuzzy::top(scored, limit))
        .into_iter()
        .map(|(id, title, project)| Suggestion::Thread { id, title: title.to_owned(), project: project.map(str::to_owned) })
        .collect()
}

/// The thread's pull requests and issues for `query`: by key (`#123`) or
/// title, pull requests first, as the thread lists them.
pub fn rank_links(query: &str, links: &[ThreadLink], limit: usize) -> Vec<Suggestion> {
    let query = query.trim_start_matches('#');
    let mut scored: Vec<(i32, usize, &ThreadLink)> = links
        .iter()
        .enumerate()
        .filter_map(|(ix, link)| {
            if query.is_empty() {
                return Some((0, ix, link));
            }
            let haystack = format!("{} {}", link.key.trim_start_matches('#'), link.title);
            fuzzy::score(query, &haystack).map(|s| (s, ix, link))
        })
        .collect();
    scored.sort_by_key(|(score, ix, link)| (link.kind != LinkKind::PullRequest, std::cmp::Reverse(*score), *ix));
    scored.into_iter().take(limit).map(|(_, _, link)| Suggestion::Link(link.clone())).collect()
}

/// The project's pull requests for `query`, newest first: by number when
/// it is digits (`#12` finds 12, 120, 1201), else by title, author or
/// branch. Each is offered as a pull-request link.
pub fn rank_pull_requests(query: &str, pulls: &[forge::PullRequest], limit: usize) -> Vec<Suggestion> {
    let mut newest: Vec<&forge::PullRequest> = pulls.iter().collect();
    newest.sort_by_key(|p| std::cmp::Reverse(p.number));
    let picked: Vec<&forge::PullRequest> = if query.is_empty() {
        newest.into_iter().take(limit).collect()
    } else if query.chars().all(|c| c.is_ascii_digit()) {
        newest.into_iter().filter(|p| p.number.to_string().starts_with(query)).take(limit).collect()
    } else {
        let scored = newest.into_iter().enumerate().filter_map(|(ix, p)| {
            let haystack = format!("{} {} {}", p.title, p.author, p.head);
            // Newer first among equal scores.
            fuzzy::score(query, &haystack).map(|s| (s.saturating_mul(1_000).saturating_sub(ix as i32), p))
        });
        fuzzy::top(scored, limit)
    };
    picked
        .into_iter()
        .map(|p| {
            Suggestion::Link(ThreadLink {
                kind: LinkKind::PullRequest,
                url: p.url.clone(),
                key: format!("#{}", p.number),
                title: p.title.clone(),
                manual: false,
            })
        })
        .collect()
}

/// A file match split for display: the name, and the folder it is in.
pub fn split_path(path: &str) -> (&str, &str) {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(i) => (&path[i + 1..], &path[..i + 1]),
        None => (path, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_match_by_number_or_title_with_pull_requests_first() {
        use orbit_proto::{LinkKind, ThreadLink};
        let link = |kind, key: &str, title: &str| ThreadLink { kind, url: format!("https://x/{key}"), key: key.into(), title: title.into(), manual: false };
        let links = [
            link(LinkKind::Issue, "#7", "Login loops on Safari"),
            link(LinkKind::PullRequest, "#12", "Fix the login redirect"),
        ];
        let keys = |q: &str| {
            super::rank_links(q, &links, 3)
                .into_iter()
                .map(|s| match s {
                    super::Suggestion::Link(l) => l.key,
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(""), vec!["#12", "#7"], "pull requests first");
        assert_eq!(keys("#7"), vec!["#7"]);
        assert_eq!(keys("safari"), vec!["#7"]);
        assert!(keys("zzz").is_empty());
    }

    fn cmd(name: &str, description: &str) -> SlashCommand {
        SlashCommand { name: name.into(), description: description.into(), argument_hint: String::new() }
    }

    #[test]
    fn names_rank_before_descriptions_and_internal_commands_hide() {
        let commands = vec![
            cmd("review", "Review a pull request"),
            cmd("compact", "Free up context by summarizing"),
            cmd("__debug", "internal"),
            cmd("pr-comments", "Show pull request comments"),
            cmd("review", "duplicate"),
        ];
        let names = |q: &str| rank_commands(q, &commands, 8).into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(names("rev"), vec!["review"]);
        let mut pull = names("pull");
        pull.sort();
        assert_eq!(pull, vec!["pr-comments", "review"]);
        assert_eq!(names(""), vec!["compact", "pr-comments", "review"]);
        assert!(names("debug").is_empty(), "internal commands stay hidden");
        assert_eq!(names("summ"), vec!["compact"], "a description match still finds it");
    }

    #[test]
    fn pull_requests_list_newest_first_and_filter_by_number_or_words() {
        let pr = |number: u64, title: &str| forge::PullRequest {
            number,
            title: title.into(),
            url: format!("https://x/pull/{number}"),
            ..Default::default()
        };
        let pulls = [pr(7, "Fix the login redirect"), pr(120, "Speed up the parser"), pr(12, "Parser errors say where")];
        let keys = |q: &str| {
            rank_pull_requests(q, &pulls, 8)
                .into_iter()
                .map(|s| match s {
                    Suggestion::Link(l) => l.key,
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(""), vec!["#120", "#12", "#7"], "newest first");
        assert_eq!(keys("12"), vec!["#120", "#12"], "number prefix");
        assert_eq!(keys("7"), vec!["#7"]);
        assert_eq!(keys("parser").len(), 2, "words match titles");
        assert_eq!(keys("login"), vec!["#7"]);
        assert!(keys("zzz").is_empty());
    }

    #[test]
    fn many_skills_rank_quickly() {
        let skills: Vec<SlashCommand> = (0..2_000).map(|i| cmd(&format!("skill-{i}"), "does a thing")).collect();
        let start = std::time::Instant::now();
        let hits = rank_commands("skl19", &skills, 8);
        assert!(!hits.is_empty());
        assert!(start.elapsed() < std::time::Duration::from_millis(200));
    }

    #[test]
    fn threads_rank_by_title_then_recency_and_skip_this_thread() {
        let a = ThreadId(1);
        let b = ThreadId(2);
        let c = ThreadId(3);
        let threads = [(a, "Fix the parser", None, 10), (b, "Parser benchmarks", Some("orbit"), 30), (c, "Unrelated", None, 20)];
        let ids = |q: &str, exclude| {
            rank_threads(q, threads.iter().map(|(i, t, p, u)| (*i, *t, *p, *u)), exclude, 5)
                .into_iter()
                .map(|s| match s {
                    Suggestion::Thread { id, .. } => id,
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("parser", None).len(), 2);
        assert_eq!(ids("", None), vec![b, c, a], "most recent first");
        assert_eq!(ids("", Some(b)), vec![c, a]);
    }

    #[test]
    fn projects_are_found_by_name_or_folder_and_the_open_one_is_left_out() {
        let projects = [("Storefront", "/code/shop-web"), ("api", "/code/api"), ("orbit", "/code/orbit")];
        let paths = |q: &str, exclude: Option<&str>| {
            rank_projects(q, projects.iter().copied(), exclude, 3)
                .into_iter()
                .map(|s| match s {
                    Suggestion::Project { path, .. } => path,
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(paths("store", None), vec!["/code/shop-web"]);
        assert_eq!(paths("shop", None), vec!["/code/shop-web"], "by folder name too");
        assert!(paths("orbit", Some("/code/orbit")).is_empty(), "the open project's files are listed already");
        assert!(paths("", None).is_empty(), "a bare @ lists files, not projects");
    }

    fn agent(kind: ProviderKind, instance: &str, name: &str, models: &[(&str, &str)]) -> ProviderInfo {
        ProviderInfo {
            kind,
            installed: true,
            instance: instance.into(),
            name: name.into(),
            models: models
                .iter()
                .map(|(slug, name)| ModelInfo {
                    slug: (*slug).into(),
                    name: (*name).into(),
                    description: None,
                    context_window: 0,
                    is_default: false,
                    options: Vec::new(),
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn models_match_word_starts_and_name_their_agent() {
        let providers = [
            agent(ProviderKind::Claude, "", "", &[("opus", "Opus 4.7"), ("sonnet", "Sonnet 4.6")]),
            agent(ProviderKind::Claude, "claude-work", "Claude (work)", &[("opus", "Opus 4.7")]),
            agent(ProviderKind::Codex, "", "", &[("gpt-5.5", "GPT-5.5"), ("gpt-5.5-mini", "GPT-5.5 mini")]),
        ];
        let found = |q: &str, providers: &[ProviderInfo]| {
            rank_models(q, providers, 8)
                .into_iter()
                .map(|s| match s {
                    Suggestion::Model { instance, slug, .. } => model_mention(&instance, &slug),
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(found("opus", &providers), vec!["model:claude/opus", "model:claude-work/opus"]);
        assert_eq!(found("opus:work", &providers), vec!["model:claude-work/opus"], "`:` splits words");
        assert_eq!(found("gpt", &providers), vec!["model:codex/gpt-5.5", "model:codex/gpt-5.5-mini"], "shorter names first");
        assert!(found("o", &providers).is_empty(), "one letter is too little");
        assert!(found("pus", &providers).is_empty(), "words match from their start");
        let mut missing = providers.to_vec();
        missing[0].installed = false;
        assert_eq!(found("sonnet", &missing), Vec::<String>::new(), "agents not set up are left out");
    }

    #[test]
    fn model_mentions_are_found_in_text() {
        let text = "Ask model:claude-work/opus. Then (model:codex/gpt-5.5) and xmodel:a/b, model:bad and model:9x/y";
        let found: Vec<&str> = model_mention_ranges(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, vec!["model:claude-work/opus", "model:codex/gpt-5.5"]);
        assert_eq!(model_mention_parts("model:codex/gpt-5.5"), Some(("codex", "gpt-5.5")));
    }

    #[test]
    fn skills_stay_under_dollar_when_the_setting_says_so() {
        let mut provider = agent(ProviderKind::Claude, "", "", &[]);
        provider.slash_commands = vec![cmd("review", "Review"), cmd("deep-research", "Research")];
        let names = |list: Vec<SlashCommand>| list.into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(names(slash_menu_commands(&provider, false)), vec!["review", "deep-research"], "no skills said: all stay");
        provider.skills = vec!["deep-research".into()];
        assert_eq!(names(slash_menu_commands(&provider, true)), vec!["review", "deep-research"]);
        assert_eq!(names(slash_menu_commands(&provider, false)), vec!["review"]);
        assert_eq!(names(skill_menu_commands(&provider)), vec!["deep-research"]);
    }

    #[test]
    fn machines_are_found_by_name() {
        let machines = [("ssh:dev@box", "Build box", "SSH dev@box"), ("local", "This Mac", "")];
        let ids = |q: &str| {
            rank_machines(q, machines.iter().copied(), 2)
                .into_iter()
                .map(|s| match s {
                    Suggestion::Machine { id, .. } => id,
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("build"), vec!["ssh:dev@box"]);
        assert!(ids("").is_empty());
    }

    #[test]
    fn paths_split_into_name_and_folder() {
        assert_eq!(split_path("src/engine/files.rs"), ("files.rs", "src/engine/"));
        assert_eq!(split_path("src/engine/"), ("engine/", "src/"));
        assert_eq!(split_path("README.md"), ("README.md", ""));
        assert_eq!(rank_builtins("mod", true, Compaction::Typed), vec![Builtin::Model]);
        assert_eq!(rank_builtins("reset", true, Compaction::Typed), vec![Builtin::Clear], "aliases find it");
        assert!(rank_builtins("clear", false, Compaction::Typed).is_empty(), "Home has no session to clear");
        assert_eq!(rank_builtins("btw", true, Compaction::Typed), vec![Builtin::Side]);
        assert!(rank_builtins("side", false, Compaction::Typed).is_empty(), "Home has no thread to ask beside");
        assert!(Builtin::replaces("new") && Builtin::replaces("CLEAR") && Builtin::replaces("compact"));
        assert_eq!(rank_builtins("usage-limits", false, Compaction::Typed), vec![Builtin::UsageLimits], "Home too");
        assert_eq!(rank_builtins("limits", true, Compaction::Unsupported), vec![Builtin::UsageLimits]);
    }

    #[test]
    fn compact_is_offered_in_a_thread_whose_agent_compacts() {
        use orbit_core::provider::compaction;
        assert_eq!(rank_builtins("comp", true, Compaction::Typed), vec![Builtin::Compact]);
        assert!(rank_builtins("compact", true, Compaction::Unsupported).is_empty(), "an agent that can't");
        assert!(rank_builtins("compact", false, Compaction::Typed).is_empty(), "Home has nothing to compact");
        let listed = [cmd("compact", "Compress the context")];
        // Codex and OpenCode compact through their own call; Pi can't.
        for kind in [ProviderKind::Claude, ProviderKind::Codex, ProviderKind::OpenCode] {
            assert_eq!(rank_builtins("compact", true, compaction(kind, &[])), vec![Builtin::Compact], "{kind:?}");
        }
        assert!(rank_builtins("compact", true, compaction(ProviderKind::Pi, &listed)).is_empty());
        assert_eq!(rank_builtins("compact", true, compaction(ProviderKind::Acp, &listed)), vec![Builtin::Compact]);
        assert!(rank_builtins("compact", true, compaction(ProviderKind::Acp, &[])).is_empty());
        // What to keep goes only to agents that read the command.
        assert_eq!(compact_text(compaction(ProviderKind::Claude, &[])), "/compact ");
        assert_eq!(compact_text(compaction(ProviderKind::Codex, &[])), "/compact");
        assert!(Builtin::Compact.description(Compaction::Typed).contains("what to keep"));
        assert!(!Builtin::Compact.description(Compaction::Call).contains("what to keep"));
    }
}
