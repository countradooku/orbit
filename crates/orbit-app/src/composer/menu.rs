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
