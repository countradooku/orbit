//! The command specs: the single source of truth for the CLI's parser,
//! `--help`, shell completions, `orbit help --json` and the MCP tools.
//!
//! A spec says what a command takes; [`crate::exec`] says what it does.
//! Adding a command means adding a spec here and an arm there; every
//! surface picks it up.

/// What kind of value an argument holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An on/off switch.
    Flag,
    /// One word or quoted string.
    Str,
    /// A non-negative whole number.
    Int,
    /// One of a fixed set.
    Choice(&'static [&'static str]),
    /// A thread selector: id, unique part of an id or title, `latest`, `self`.
    Thread,
    /// Several thread selectors.
    Threads,
    /// A project selector: id, name, path or `.` (the current folder).
    Project,
    /// A folder or file.
    Path,
    /// Free text; on the command line the remaining words, joined (`-`
    /// reads standard input).
    Text,
    /// A duration such as `90s`, `30m`, `2h` or `1d`.
    Duration,
    /// A command line: every remaining argument verbatim, flags included.
    Argv,
}

/// Where an argument exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Both,
    /// Command line only (streaming, terminal-only or implicit for tools).
    Cli,
}

#[derive(Debug)]
pub struct Arg {
    pub name: &'static str,
    pub kind: Kind,
    pub help: &'static str,
    pub required: bool,
    pub positional: bool,
    pub short: Option<char>,
    pub default: Option<&'static str>,
    /// A different default for MCP tool calls (bounded output for agents).
    pub tool_default: Option<&'static str>,
    pub scope: Scope,
}

/// An MCP tool generated from a spec.
#[derive(Debug)]
pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
}

#[derive(Debug)]
pub struct Spec {
    /// `["threads"]`, `["terminal", "run"]`.
    pub path: &'static [&'static str],
    pub about: &'static str,
    /// More detail for `--help` and tool descriptions.
    pub details: &'static str,
    pub args: &'static [Arg],
    pub tool: Option<Tool>,
    /// Needs a running engine.
    pub connects: bool,
    pub aliases: &'static [&'static str],
    pub examples: &'static [&'static str],
}

impl Spec {
    pub fn name(&self) -> String {
        self.path.join(" ")
    }

    pub fn arg(&self, name: &str) -> Option<&Arg> {
        self.args.iter().find(|a| a.name == name)
    }
}

const fn arg(name: &'static str, kind: Kind, help: &'static str) -> Arg {
    Arg {
        name,
        kind,
        help,
        required: false,
        positional: false,
        short: None,
        default: None,
        tool_default: None,
        scope: Scope::Both,
    }
}

const fn pos(name: &'static str, kind: Kind, help: &'static str) -> Arg {
    Arg { positional: true, required: true, ..arg(name, kind, help) }
}

const fn opt_pos(name: &'static str, kind: Kind, help: &'static str) -> Arg {
    Arg { positional: true, ..arg(name, kind, help) }
}

impl Arg {
    const fn short(self, c: char) -> Self {
        Arg { short: Some(c), ..self }
    }
    const fn default(self, value: &'static str) -> Self {
        Arg { default: Some(value), ..self }
    }
    const fn tool_default(self, value: &'static str) -> Self {
        Arg { tool_default: Some(value), ..self }
    }
    const fn cli(self) -> Self {
        Arg { scope: Scope::Cli, ..self }
    }
}

const fn read(name: &'static str, title: &'static str) -> Option<Tool> {
    Some(Tool { name, title, read_only: true, destructive: false, idempotent: true })
}

const fn write(name: &'static str, title: &'static str) -> Option<Tool> {
    Some(Tool { name, title, read_only: false, destructive: false, idempotent: false })
}

const SERVICE_HOST: Arg = arg("orbitd", Kind::Path, "The orbitd to run; default: the one next to this program.");

const fn spec(path: &'static [&'static str], about: &'static str, args: &'static [Arg]) -> Spec {
    Spec { path, about, details: "", args, tool: None, connects: true, aliases: &[], examples: &[] }
}

pub const STATES: &[&str] = &["working", "needs-you", "idle", "unread", "failed", "rate-limited", "starting"];
pub const UNTIL: &[&str] = &["finished", "idle", "needs-you"];
pub const MODES: &[&str] = &["build", "plan"];
pub const ACCESS: &[&str] = &["readonly", "ask", "auto-edit", "auto", "full"];
pub const SHELLS: &[&str] = &["bash", "zsh", "fish", "powershell", "elvish"];
pub const CLIENTS: &[&str] = &["claude", "codex", "all"];
pub const AGENT_LEVELS: &[&str] = &["read-only", "supervised", "full"];
pub const UPDATE_CHANNELS: &[&str] = &["stable", "beta", "nightly"];
pub const ON_OFF_STATUS: &[&str] = &["on", "off", "status"];
pub const TASKS: &[&str] = &["title", "commit", "pr", "custom", "branch"];
pub const PR_FILTERS: &[&str] = &["open", "mine", "merged", "closed"];
pub const MERGE_METHODS: &[&str] = &["squash", "merge", "rebase"];
pub const TRACKERS: &[&str] = &["github", "gitlab", "linear", "jira", "forgejo", "azure"];
pub const PR_STATES: &[&str] = &["ready", "draft", "closed", "open"];
pub const REVIEW_EVENTS: &[&str] = &["comment", "approve", "request-changes"];
pub const ISSUE_STATES: &[&str] = &["open", "closed", "all"];
pub const PLATFORMS: &[&str] = &["telegram", "slack", "discord"];
pub const FAILOVER_POLICIES: &[&str] = &["ask", "auto", "never"];
pub const USAGE_GROUPS: &[&str] = &["model", "account", "project", "thread", "day"];
pub const ON_OFF: &[&str] = &["on", "off"];
pub const STORE_ACTIONS: &[&str] = &["list", "set", "delete"];
pub const WORKFLOW_STATES: &[&str] =
    &["open", "needs-you", "running", "queued", "waiting", "paused", "succeeded", "failed", "cancelled", "stopped"];

const PROJECT: Arg = arg("project", Kind::Project, "The project; default: the one containing the current folder.").short('p');
const PR: Arg = pos("number", Kind::Str, "The pull request number (`42`, `#42`).");
const REFRESH: Arg = arg("refresh", Kind::Flag, "Fetch fresh data instead of a seconds-old result.");
const TRACKER: Arg = arg("tracker", Kind::Choice(TRACKERS), "The tracker; default: the project's host.");
const LINK_THREAD: Arg = arg("thread", Kind::Thread, "The thread; default: this one inside an Orbit thread, else the latest.").short('t');
const KEY: Arg = pos("key", Kind::Str, "The issue (`42`, `ENG-123`, `PROJ-7`).");

pub const AUTOMATION_EVENTS: &[&str] =
    &["checks-failed", "my-checks-failed", "review-requested", "issue-labeled", "branch-pushed", "watch-pr", "after", "new-issue", "new-pr", "webhook"];
pub const CHAIN_WHEN: &[&str] = &["succeeded", "failed", "finished"];
pub const TARGETS: &[&str] = &["worktree", "project", "pr"];
pub const NOTIFY: &[&str] = &["always", "failures", "never"];
/// Built-in recipe ids (checked against the engine's gallery in tests).
pub const RECIPES: &[&str] =
    &["nightly-deps", "fix-ci", "triage-issues", "standup", "keep-rebased", "review-requests", "watch-pr"];
const WORKFLOW_RUN: Arg = pos("run", Kind::Str, "The run: its id (`wfr_…`), or the end of it.");
const AUTOMATION: Arg = pos("automation", Kind::Str, "The automation: its id, or its name or a unique part of it.");
pub const MAIL_KINDS: &[&str] = &["message", "question", "handoff", "status", "done"];
const TEAM_AS: Arg = arg("as", Kind::Thread, "Act as this team member; default: the thread this runs in.").cli();

const THREAD: Arg = pos("thread", Kind::Thread, "The thread: its id, a unique part of its id or title, `latest`, or `self`.");
const REQUEST: Arg = arg("request", Kind::Str, "The request id, when the thread has more than one pending.");
const TIMEOUT: Arg = arg("timeout", Kind::Duration, "Give up after this long (`90s`, `10m`; `0` waits forever).").default("10m");
const WAIT: Arg = arg("wait", Kind::Flag, "Wait until the thread finishes or needs you, then print its last message.");

/// Arguments every command accepts on the command line.
pub static GLOBAL: &[Arg] = &[
    arg("json", Kind::Flag, "Print one line of JSON: {\"ok\":true,\"result\":…} or {\"ok\":false,\"error\":…}."),
    arg("host", Kind::Str, "Engine URL (`ws://host:port/`); default: the local engine from endpoint.json, or ORBIT_HOST."),
    arg("token", Kind::Str, "Access token for --host; default ORBIT_TOKEN."),
    arg("data", Kind::Path, "Orbit's data folder, where endpoint.json is; default ORBIT_DATA or the platform folder."),
];

const THEME_MODES: &[&str] = &["light", "dark", "both"];
const SCHEMES: &[&str] = &["system", "light", "dark"];

pub static SPECS: &[Spec] = &[
    Spec {
        details: "Without a thread: the engine, how many threads are working or need you, and the agents installed. \
                  With a thread: its state, pending requests, usage and last message.",
        tool: read("status", "Orbit status"),
        examples: &["orbit status", "orbit status latest --json"],
        ..spec(&["status"], "Show what Orbit and its threads are doing", &[opt_pos("thread", Kind::Thread, "Show this thread in detail.")])
    },
    Spec {
        tool: read("list_projects", "List projects"),
        aliases: &["project"],
        ..spec(&["projects"], "List projects", &[])
    },
    Spec {
        details: "The folder must exist; adding a folder that is already a project returns that project.",
        tool: write("add_project", "Add a project"),
        examples: &["orbit projects add ."],
        ..spec(&["projects", "add"], "Add a folder as a project", &[pos("path", Kind::Path, "The folder.")])
    },
    Spec {
        details: "Active threads by default (not archived or settled), most recently updated first.",
        tool: read("list_threads", "List threads"),
        aliases: &["ls", "thread"],
        examples: &["orbit threads --needs-you", "orbit threads --project . --status working"],
        ..spec(
            &["threads"],
            "List threads",
            &[
                arg("status", Kind::Choice(STATES), "Only threads in this state."),
                arg("needs-you", Kind::Flag, "Only threads waiting on an approval or answer."),
                arg("project", Kind::Project, "Only this project's threads.").short('p'),
                arg("parent", Kind::Thread, "Only threads started by this thread (`self` for yours)."),
                arg("all", Kind::Flag, "Include archived and settled threads."),
                arg("limit", Kind::Int, "Show at most this many (0 for all).").default("0").tool_default("50"),
            ],
        )
    },
    Spec {
        details: "Starts a thread and sends the prompt. Model, effort, mode and access default to the parent thread's \
                  (when started from one) or the user's last used settings. --worktree gives the thread its own git \
                  worktree on a new branch, so parallel threads never edit the same files. Inside an Orbit thread the new \
                  thread is linked to it as its parent, and its access can't exceed the parent's.",
        tool: write("start_thread", "Start a thread"),
        aliases: &["spawn"],
        examples: &[
            "orbit new \"Fix the flaky login test\" --worktree",
            "orbit new --project api --model opus --effort high --wait \"Explain the auth flow\"",
            "git diff | orbit new - --mode plan",
        ],
        ..spec(
            &["new"],
            "Start a thread with a prompt",
            &[
                pos("prompt", Kind::Text, "The first message (`-` reads standard input)."),
                arg("project", Kind::Project, "The project; default: the parent's, else the one containing the current folder.").short('p'),
                arg("worktree", Kind::Flag, "Work in a new git worktree on its own branch.").short('w'),
                arg("provider", Kind::Str, "The agent: `claude`, `codex`, or a configured instance's id."),
                arg("model", Kind::Str, "The model slug (e.g. `opus`, `gpt-5-codex`).").short('m'),
                arg("effort", Kind::Str, "Reasoning effort, as the model reports it (e.g. `low`, `high`).").short('e'),
                arg("mode", Kind::Choice(MODES), "`plan` proposes a plan for approval before acting."),
                arg("access", Kind::Choice(ACCESS), "What the agent may do without asking."),
                arg("title", Kind::Str, "A title; default: from the prompt."),
                arg("parent", Kind::Thread, "Link to this thread as its parent; default: the thread this runs in.").cli(),
                WAIT,
                TIMEOUT,
            ],
        )
    },
    Spec {
        details: "While a turn runs the message is queued for after it, unless --steer injects it into the running turn.",
        tool: write("send_message", "Send a message"),
        examples: &["orbit send latest \"Also update the docs\"", "orbit send thr_1a2b --steer \"Stop, use the v2 API\""],
        ..spec(
            &["send"],
            "Send a message to a thread",
            &[
                THREAD,
                pos("message", Kind::Text, "The message (`-` reads standard input)."),
                arg("steer", Kind::Flag, "Inject into the running turn instead of queueing after it.").short('s'),
                WAIT,
                TIMEOUT,
            ],
        )
    },
    Spec {
        details: "Returns when the threads stop working. --until finished (default) stops at the first of: idle, needs \
                  you, failed. --until idle keeps waiting while someone else answers requests. --until needs-you stops \
                  only when a thread asks for something. The exit code tells what happened (see `orbit help --json`).",
        tool: Some(Tool { name: "wait", title: "Wait for threads", read_only: true, destructive: false, idempotent: true }),
        examples: &["orbit wait latest", "orbit wait thr_1 thr_2 --any --timeout 30m", "orbit wait self --until needs-you"],
        ..spec(
            &["wait"],
            "Wait until threads finish, go idle or need you",
            &[
                pos("threads", Kind::Threads, "One or more threads."),
                arg("until", Kind::Choice(UNTIL), "What to wait for.").default("finished").short('u'),
                arg("any", Kind::Flag, "Return when the first thread is done instead of all."),
                TIMEOUT,
            ],
        )
    },
    Spec {
        details: "Items in order: messages, tool calls, requests and turn summaries. Reading does not mark the thread read.",
        tool: read("read_thread", "Read a thread"),
        aliases: &["show"],
        examples: &["orbit log latest", "orbit log thr_1a2b --follow", "orbit log latest --limit 5 --json"],
        ..spec(
            &["log"],
            "Print a thread's timeline",
            &[
                THREAD,
                arg("limit", Kind::Int, "Only the newest N items (0 for all).").default("40").short('n'),
                arg("after", Kind::Str, "Only items after this item id (for polling)."),
                arg("full", Kind::Flag, "Include reasoning and tool input and output."),
                arg("follow", Kind::Flag, "Keep printing as the thread grows (Ctrl+C to stop).").short('f').cli(),
                arg("until", Kind::Choice(UNTIL), "With --follow: stop like `orbit wait --until`.").cli(),
            ],
        )
    },
    Spec {
        details: "Same as `orbit log --follow`.",
        examples: &["orbit tail latest --until finished"],
        ..spec(
            &["tail"],
            "Stream a thread's timeline as it grows",
            &[
                THREAD,
                arg("limit", Kind::Int, "Start with the newest N items.").default("10").short('n'),
                arg("full", Kind::Flag, "Include reasoning and tool input and output."),
                arg("until", Kind::Choice(UNTIL), "Stop like `orbit wait --until`."),
            ],
        )
    },
    Spec {
        details: "Allows the pending command, file change, tool or plan.",
        tool: write("approve_request", "Approve a request"),
        examples: &["orbit approve latest", "orbit approve thr_1a2b --session"],
        ..spec(
            &["approve"],
            "Approve a thread's pending request",
            &[THREAD, REQUEST, arg("session", Kind::Flag, "Also allow similar requests for the rest of the session.")],
        )
    },
    Spec {
        tool: write("deny_request", "Deny a request"),
        examples: &["orbit deny latest --reason \"Use the staging database\""],
        ..spec(
            &["deny"],
            "Deny a thread's pending request",
            &[THREAD, REQUEST, arg("reason", Kind::Str, "Tell the agent why or what to do instead.").short('r')],
        )
    },
    Spec {
        details: "Answers a question the agent asked: one of its suggested options or free text.",
        tool: write("answer_question", "Answer a question"),
        examples: &["orbit answer latest \"Use SQLite\""],
        ..spec(&["answer"], "Answer a thread's pending question", &[THREAD, pos("text", Kind::Text, "The answer."), REQUEST])
    },
    Spec {
        details: "Interrupts the running turn; queued messages stay queued.",
        tool: write("stop_thread", "Stop a thread"),
        aliases: &["interrupt"],
        ..spec(
            &["stop"],
            "Stop a thread's running turn",
            &[THREAD, arg("force", Kind::Flag, "End the agent's process now, for when a normal stop did not take.")],
        )
    },
    Spec {
        details: "Runs the last failed or rate-limited turn again from where it started; the failed attempt stays in the timeline.",
        tool: write("retry_thread", "Retry a failed turn"),
        ..spec(&["retry"], "Retry a thread's failed turn", &[THREAD])
    },
    Spec {
        details: "Ends the agent's session; the next message starts a fresh one in the same thread (what /clear does).",
        aliases: &["clear"],
        ..spec(&["new-session"], "Start the thread's agent afresh", &[THREAD])
    },
    Spec {
        details: "A readable digest of the thread's messages and replies, for another agent or a person to read.",
        tool: read("export_thread", "Export a thread's digest"),
        ..spec(&["export"], "Print a thread's digest", &[THREAD])
    },
    Spec {
        details: "Merges the thread's branch into another branch locally, without a pull request. Uncommitted work is                   committed first. --dry-run previews commits, files and conflicts without changing anything.",
        tool: Some(Tool { name: "merge_thread", title: "Merge a thread's branch", read_only: false, destructive: true, idempotent: false }),
        examples: &["orbit merge latest --dry-run", "orbit merge thr_1a2b --into main"],
        ..spec(
            &["merge"],
            "Merge a thread's branch locally",
            &[
                THREAD,
                arg("into", Kind::Str, "The branch to merge into; default: the project's base branch."),
                arg("message", Kind::Str, "Commit message for uncommitted work; default: the thread's title.").short('m'),
                arg("dry-run", Kind::Flag, "Preview only."),
            ],
        )
    },
    Spec {
        details: "Fuzzy-finds files and folders in a thread's working folder, or a project's.",
        tool: read("search_files", "Find files"),
        ..spec(
            &["files"],
            "Find files in a thread's or project's folder",
            &[
                pos("query", Kind::Text, "Part of a path."),
                arg("thread", Kind::Thread, "Search this thread's working folder.").short('t'),
                arg("project", Kind::Project, "Search this project's folder; default: the current one.").short('p'),
                arg("limit", Kind::Int, "At most this many.").default("50"),
            ],
        )
    },
    Spec {
        details: "Moves a queued message within the queue (0 = next), or with --now sends it right away (into the                   running turn, or as the next turn).",
        examples: &["orbit queue latest itm_18c0 --now", "orbit queue latest itm_18c0 --to 0"],
        ..spec(
            &["queue"],
            "Reorder or send a queued message",
            &[
                THREAD,
                pos("item", Kind::Str, "The queued message's item id."),
                arg("to", Kind::Int, "Its new place in the queue (0 = next)."),
                arg("now", Kind::Flag, "Send it now instead of waiting."),
            ],
        )
    },
    Spec {
        details: "Keeps an unsent message in the thread's composer (or the new-thread composer with --home) in every                   client; empty text clears it.",
        ..spec(
            &["draft"],
            "Save a draft in a thread's composer",
            &[
                opt_pos("thread", Kind::Thread, "The thread; omit with --home."),
                arg("text", Kind::Str, "The draft (`-` reads standard input); empty clears it."),
                arg("home", Kind::Flag, "The new-thread composer instead of a thread's."),
            ],
        )
    },
    Spec {
        details: "One-shot text from an available agent in a cheap mode: a thread title, a commit message, a pull                   request title and body, or anything with --instructions.",
        examples: &["git diff --staged | orbit generate commit -", "orbit generate custom --instructions \"Summarize\" -"],
        ..spec(
            &["generate"],
            "Generate text with an agent",
            &[
                pos("task", Kind::Choice(TASKS), "What to write."),
                pos("input", Kind::Text, "The material (`-` reads standard input)."),
                arg("instructions", Kind::Str, "For `custom`: what to do with the input."),
                arg("thread", Kind::Thread, "Use this thread's agent.").short('t'),
            ],
        )
    },
    Spec {
        details: "Done for now: kept and searchable, out of the active list. A new message brings it back.",
        tool: write("settle_thread", "Settle a thread"),
        ..spec(&["settle"], "Mark a thread done for now", &[THREAD, arg("undo", Kind::Flag, "Bring it back to the active list.")])
    },
    Spec {
        details: "Hides the thread until the time passes; it keeps running and wakes early if it needs you or fails.",
        examples: &["orbit snooze latest 2h", "orbit snooze latest --wake"],
        ..spec(
            &["snooze"],
            "Hide a thread for a while",
            &[
                THREAD,
                opt_pos("for", Kind::Duration, "How long (`30m`, `2h`, `1d`)."),
                arg("wake", Kind::Flag, "End the snooze now."),
            ],
        )
    },
    Spec {
        tool: Some(Tool { name: "archive_thread", title: "Archive a thread", read_only: false, destructive: false, idempotent: true }),
        ..spec(&["archive"], "Archive a thread (read-only, out of the lists)", &[THREAD, arg("undo", Kind::Flag, "Unarchive it.")])
    },
    Spec {
        details: "The whole thread's changes by default. Human output is a unified diff you can pipe to `git apply`.",
        tool: read("get_diff", "Get a thread's diff"),
        examples: &["orbit diff latest --stat", "orbit diff thr_1a2b --last > last-turn.patch", "orbit diff latest --base main"],
        ..spec(
            &["diff"],
            "Show what a thread changed",
            &[
                THREAD,
                arg("turn", Kind::Int, "Only this turn's changes."),
                arg("since-turn", Kind::Int, "Everything from before this turn to now (what undoing it would revert)."),
                arg("last", Kind::Flag, "Only the last turn's changes."),
                arg("base", Kind::Str, "The working tree against this branch or commit."),
                arg("uncommitted", Kind::Flag, "Uncommitted changes in the thread's working tree."),
                arg("stat", Kind::Flag, "Files and line counts only."),
                arg("max-bytes", Kind::Int, "Cut the patch after this many bytes (0 for no limit).").default("0").tool_default("200000"),
            ],
        )
    },
    Spec {
        details: "Restores the files to how they were before the turn (the last one by default) and every turn after it. \
                  The current state is checkpointed first, so this can itself be undone. The conversation is kept.",
        ..spec(
            &["undo-turn"],
            "Restore the files to before a turn",
            &[
                THREAD,
                arg("turn", Kind::Int, "The turn to undo, with everything after it; default: the last."),
                arg("redo", Kind::Flag, "Undo the last restore instead (put the files back)."),
            ],
        )
    },
    Spec {
        details: "Runs through your shell in a new terminal, in the thread's worktree (--thread), a folder (--cwd) or the \
                  current folder. Streams the output and exits with the command's exit code.",
        examples: &["orbit terminal run --thread latest cargo test", "orbit terminal run --detach npm run dev"],
        ..spec(
            &["terminal", "run"],
            "Run a command in a terminal",
            &[
                pos("command", Kind::Argv, "The command line (one quoted string, or the remaining arguments)."),
                arg("thread", Kind::Thread, "Run in this thread's working folder.").short('t'),
                arg("cwd", Kind::Path, "Run in this folder."),
                arg("detach", Kind::Flag, "Print the terminal id and return; read it later with `orbit terminal read`."),
                arg("raw", Kind::Flag, "Keep escape sequences."),
                arg("timeout", Kind::Duration, "Kill it after this long (0: never).").default("0"),
            ],
        )
    },
    Spec {
        ..spec(
            &["terminal", "read"],
            "Print a terminal's recent output",
            &[
                pos("terminal", Kind::Str, "The terminal id."),
                arg("bytes", Kind::Int, "At most this many bytes from the end (0 for all that is kept).").default("0"),
                arg("raw", Kind::Flag, "Keep escape sequences."),
            ],
        )
    },
    Spec { ..spec(&["terminal", "list"], "List terminals", &[]) },
    Spec {
        tool: read("list_pull_requests", "List pull requests"),
        examples: &["orbit pr list --filter mine"],
        ..spec(
            &["pr", "list"],
            "List the project's pull requests",
            &[PROJECT, arg("filter", Kind::Choice(PR_FILTERS), "Which ones.").default("open"), REFRESH],
        )
    },
    Spec {
        details: "Checks, reviews, mergeability and comments.",
        tool: read("get_pull_request", "Get a pull request"),
        ..spec(&["pr", "show"], "Show a pull request", &[PR, PROJECT, REFRESH])
    },
    Spec {
        details: "Merges on the host, pinned to the head commit it reads first (or --head) so commits pushed since are never merged unseen; with --auto merges once checks and reviews pass.",
        tool: write("merge_pull_request", "Merge a pull request"),
        ..spec(
            &["pr", "merge"],
            "Merge a pull request",
            &[
                PR,
                PROJECT,
                arg("method", Kind::Choice(MERGE_METHODS), "How.").default("squash"),
                arg("auto", Kind::Flag, "Merge when its checks and reviews pass."),
                arg("delete-branch", Kind::Flag, "Delete the branch after merging."),
                arg("head", Kind::Str, "Merge only if the head is still this commit; default: the head read now."),
            ],
        )
    },
    Spec {
        details: "Pushes the thread's branch and opens a pull request for it (a draft with --draft), linked to the thread.",
        tool: write("create_pull_request", "Open a pull request"),
        examples: &["orbit pr create --title \"Faster search\" --body \"Caches the index.\" --draft"],
        ..spec(
            &["pr", "create"],
            "Open a pull request for a thread's branch",
            &[
                arg("title", Kind::Str, "The title."),
                arg("body", Kind::Str, "The description (Markdown)."),
                arg("draft", Kind::Flag, "Open it as a draft."),
                arg("base", Kind::Str, "The branch to merge into; default: the repository's default."),
                LINK_THREAD,
            ],
        )
    },
    Spec {
        details: "Changes the title or description, adds or removes labels (comma lists), requests reviewers, or moves it to ready, draft, closed or open.",
        tool: write("update_pull_request", "Update a pull request"),
        examples: &["orbit pr edit 42 --add-label perf --reviewer bob", "orbit pr edit 42 --state ready"],
        ..spec(
            &["pr", "edit"],
            "Update a pull request",
            &[
                PR,
                PROJECT,
                arg("title", Kind::Str, "A new title (with --body: both)."),
                arg("body", Kind::Str, "A new description."),
                arg("add-label", Kind::Str, "Labels to add, comma separated."),
                arg("remove-label", Kind::Str, "Labels to remove, comma separated."),
                arg("reviewer", Kind::Str, "People (or org/team) to ask for review, comma separated."),
                arg("state", Kind::Choice(PR_STATES), "Mark ready, back to draft, close or reopen."),
            ],
        )
    },
    Spec {
        details: "Comments on the pull request, or with --thread answers a review thread (ids are in `orbit pr show --json`); --resolve resolves that thread.",
        tool: write("respond_to_review", "Comment on a pull request or answer a review thread"),
        examples: &["orbit pr reply 42 --body \"Done in abc123\" --thread PRRT_kw --resolve"],
        ..spec(
            &["pr", "reply"],
            "Comment on a pull request or answer a review thread",
            &[
                PR,
                PROJECT,
                arg("body", Kind::Str, "What to say (Markdown)."),
                arg("thread", Kind::Str, "The review thread to answer."),
                arg("resolve", Kind::Flag, "Resolve the thread too."),
            ],
        )
    },
    Spec {
        details: "Submits a review (comment, approve or request changes), pinned to the head commit read now.",
        tool: write("submit_review", "Submit a review"),
        ..spec(
            &["pr", "review"],
            "Review a pull request",
            &[PR, PROJECT, arg("event", Kind::Choice(REVIEW_EVENTS), "The verdict.").default("comment"), arg("body", Kind::Str, "The summary.")],
        )
    },
    Spec {
        details: "The pull request's checks with their state; --log NAME prints that check's log (the failing part when it failed).",
        tool: read("ci_logs", "Read a pull request's checks and their logs"),
        examples: &["orbit pr checks 42", "orbit pr checks 42 --log test"],
        ..spec(&["pr", "checks"], "Show checks and their logs", &[PR, PROJECT, arg("log", Kind::Str, "The check whose log to print.")])
    },
    Spec {
        details: "Runs the failed checks again (every check of their runs with --all).",
        tool: write("ci_rerun", "Rerun a pull request's checks"),
        ..spec(&["pr", "rerun"], "Rerun failed checks", &[PR, PROJECT, arg("all", Kind::Flag, "Rerun every check of the failed runs.")])
    },
    Spec {
        details: "Opens the pull request's branch in a thread on its own worktree, or returns the thread that has it.",
        ..spec(&["pr", "checkout"], "Work on a pull request in a thread", &[PR, PROJECT])
    },
    Spec {
        details: "Sends the failing checks' names and log excerpts to a thread (the one on the branch by default) to fix.",
        ..spec(
            &["pr", "fix-checks"],
            "Have an agent fix a pull request's failing checks",
            &[PR, PROJECT, arg("thread", Kind::Thread, "Send them to this thread.").short('t')],
        )
    },
    Spec {
        details: "The thread's pull requests and issues with their state: the one for its branch, ones it opened, and ones linked by hand.",
        tool: read("list_thread_links", "List a thread's linked pull requests and issues"),
        examples: &["orbit pr links", "orbit pr links -t latest --json"],
        ..spec(&["pr", "links"], "List a thread's linked pull requests and issues", &[LINK_THREAD])
    },
    Spec {
        details: "Links a pull request (its number on the project's host, or its address) or an issue address to a thread, so it shows on the thread and can be watched.",
        tool: write("link_pull_request", "Link a pull request to a thread"),
        examples: &["orbit pr link 42", "orbit pr link https://github.com/acme/app/pull/42 -t self"],
        ..spec(&["pr", "link"], "Link a pull request to a thread", &[pos("target", Kind::Str, "The pull request (`42`, `#42`) or its address."), LINK_THREAD])
    },
    Spec {
        details: "Removes a link made by hand (the pull request for the thread's branch follows the branch).",
        tool: write("unlink_pull_request", "Unlink a pull request from a thread"),
        ..spec(&["pr", "unlink"], "Unlink a pull request from a thread", &[pos("target", Kind::Str, "The linked pull request (`42`, `#42`) or its address."), LINK_THREAD])
    },
    Spec {
        details: "Watches a pull request for a thread (linking it first): the thread's agent gets a message when its checks fail, a review asks for changes, someone comments or it stops merging cleanly. --off stops.",
        tool: write("watch_pull_request", "Watch a pull request for a thread"),
        examples: &["orbit pr watch 42", "orbit pr watch 42 --off"],
        ..spec(
            &["pr", "watch"],
            "Wake a thread when its pull request needs it",
            &[pos("target", Kind::Str, "The pull request (`42`, `#42`) or its address."), LINK_THREAD, arg("off", Kind::Flag, "Stop watching.")],
        )
    },
    Spec {
        details: "Issues assigned to you, or matching --query.",
        tool: read("list_issues", "List issues"),
        examples: &["orbit issue list", "orbit issue list --tracker linear --query \"login\""],
        ..spec(
            &["issue", "list"],
            "List issues",
            &[PROJECT, TRACKER, arg("query", Kind::Str, "Search text instead of your assigned issues.").short('q'), REFRESH],
        )
    },
    Spec {
        tool: read("get_issue", "Get an issue"),
        ..spec(&["issue", "show"], "Show an issue", &[KEY, PROJECT, TRACKER, REFRESH])
    },
    Spec {
        details: "Opens an issue on the project's host or a tracker (in the project's bound Linear team or Jira project).",
        tool: write("create_issue", "Open an issue"),
        examples: &["orbit issue create --title \"Crash on save\" --body \"Steps…\" --label bug --assignee @me"],
        ..spec(
            &["issue", "create"],
            "Open an issue",
            &[
                arg("title", Kind::Str, "The title."),
                arg("body", Kind::Str, "The description (Markdown)."),
                arg("label", Kind::Str, "Labels, comma separated."),
                arg("assignee", Kind::Str, "People to assign, comma separated (`@me` is you)."),
                arg("team", Kind::Str, "The Linear team or Jira project key; default: the project's binding."),
                PROJECT,
                TRACKER,
            ],
        )
    },
    Spec {
        tool: write("comment_on_issue", "Comment on an issue"),
        details: "Adds a comment; --internal makes it an internal note on a Jira Service Management request.",
        ..spec(
            &["issue", "comment"],
            "Comment on an issue",
            &[KEY, arg("body", Kind::Str, "What to say (Markdown)."), arg("internal", Kind::Flag, "Only the team sees it (Jira Service Management)."), PROJECT, TRACKER],
        )
    },
    Spec {
        details: "Closes or reopens an issue, or with --to moves it to a workflow state (Linear, Jira, Azure Boards).",
        tool: write("set_issue_state", "Close, reopen or move an issue"),
        examples: &["orbit issue state 42 --close", "orbit issue state ENG-7 --tracker linear --to \"In Review\""],
        ..spec(
            &["issue", "state"],
            "Change an issue's state",
            &[
                KEY,
                arg("close", Kind::Flag, "Close it."),
                arg("reopen", Kind::Flag, "Reopen it."),
                arg("to", Kind::Str, "A workflow state by name."),
                PROJECT,
                TRACKER,
            ],
        )
    },
    Spec {
        details: "Links an issue to a thread, so it shows on the thread and its page lists the thread.",
        tool: write("link_issue", "Link an issue to a thread"),
        ..spec(&["issue", "link"], "Link an issue to a thread", &[KEY, LINK_THREAD, PROJECT, TRACKER])
    },
    Spec {
        tool: write("unlink_issue", "Unlink an issue from a thread"),
        ..spec(&["issue", "unlink"], "Unlink an issue from a thread", &[KEY, LINK_THREAD])
    },
    Spec {
        details: "The issues linked to a thread.",
        tool: read("list_thread_issues", "List a thread's issues"),
        ..spec(&["issue", "links"], "List a thread's issues", &[LINK_THREAD])
    },
    Spec {
        details: "Starts a thread on its own branch and worktree (unless --here) with the issue as its first prompt.",
        examples: &["orbit issue start ENG-123 --tracker linear"],
        ..spec(
            &["issue", "start"],
            "Start a thread from an issue",
            &[KEY, PROJECT, TRACKER, arg("here", Kind::Flag, "Work in the project's checkout instead of a new worktree.")],
        )
    },
    Spec {
        details: "Uncommitted, committed, pushed, checks running or failing, mergeable, merged: where a thread's work stands.",
        tool: read("ship_status", "Where a thread's work stands"),
        ..spec(&["ship"], "Show where a thread's work stands", &[opt_pos("thread", Kind::Thread, "The thread; default: latest."), REFRESH])
    },
    // ── Automations (scheduled and event-triggered runs) ────────────────
    Spec {
        details: "Every automation with its schedule or events, when it runs next and how its last run went.",
        tool: read("list_automations", "List automations"),
        aliases: &["automations"],
        examples: &["orbit automation list", "orbit automation list --project api --json"],
        ..spec(&["automation", "list"], "List automations", &[arg("project", Kind::Project, "Only this project's automations.").short('p')])
    },
    Spec {
        details: "Its prompt, triggers, checks, limits, what happens after a run, and its newest runs.",
        tool: read("get_automation", "Show an automation"),
        ..spec(&["automation", "show"], "Show an automation", &[AUTOMATION])
    },
    Spec {
        details: "Starts an agent on a schedule (--cron, --rule, --every) or when something happens (--on). Each run is a \
                  thread: in a new worktree by default, in the project folder (--target project), in the pull request's \
                  branch (--target pr) or as a new message in one thread (--thread). The prompt can use {date}, {time}, \
                  {branch}, {pr}, {issue}, {event}, {last_run_summary}, {project} and {name}; a webhook's prompt can \
                  also use the request: {{body.field}}, {{headers.name}}, {{query.name}}. --at runs it once. --recipe \
                  starts from a built-in recipe; other options change it.",
        tool: write("create_automation", "Create an automation"),
        examples: &[
            "orbit automation create --name \"Nightly deps\" --cron \"0 2 * * *\" --open-pr \"Update outdated dependencies\"",
            "orbit automation create --rule \"FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=9\" --target project \"Standup for {date}\"",
            "orbit automation create --on my-checks-failed --target pr \"Fix the failing checks on {pr}\"",
            "orbit automation create --recipe triage-issues --label bug",
            "orbit automation create --on webhook --secret s3cret --filter \"body.action=opened\" \"Triage {{body.issue.html_url}}\"",
            "orbit automation create --at \"2026-12-24 09:00\" --target project \"Write the release notes\"",
        ],
        ..spec(
            &["automation", "create"],
            "Create an automation",
            &[
                Arg { required: false, ..pos("prompt", Kind::Text, "What the agent does each run (`-` reads standard input).") },
                arg("name", Kind::Str, "Its name; default: the prompt's first words."),
                PROJECT,
                arg("recipe", Kind::Choice(RECIPES), "Start from a built-in recipe."),
                arg("cron", Kind::Str, "A five-field cron schedule (`0 9 * * 1-5`)."),
                arg("rule", Kind::Str, "A recurrence rule (`FREQ=WEEKLY;BYDAY=MO;BYHOUR=9`)."),
                arg("every", Kind::Duration, "Run at this interval (`30m`, `2h`)."),
                arg("tz", Kind::Str, "The schedule's time zone (`Europe/London`); default: this computer's."),
                arg("on", Kind::Choice(AUTOMATION_EVENTS), "Run when this happens."),
                arg("label", Kind::Str, "For --on issue-labeled: the label."),
                arg("branch", Kind::Str, "For --on branch-pushed: the branch."),
                arg("pr", Kind::Int, "For --on watch-pr: the pull request number."),
                arg("after", Kind::Str, "For --on after: the automation whose runs start this one."),
                arg("when", Kind::Choice(CHAIN_WHEN), "For --on after: which endings count.").default("succeeded"),
                arg("target", Kind::Choice(TARGETS), "Where each run works; default: a new worktree."),
                arg("base", Kind::Str, "The branch each run's new worktree starts from; default: the project's base branch."),
                arg("thread", Kind::Thread, "Continue this thread on every run instead.").short('t'),
                arg("fresh-session", Kind::Flag, "With --thread: start a fresh agent session in it on every run."),
                arg("at", Kind::Str, "Run once at this local time (`2026-12-24 09:00`)."),
                arg("secret", Kind::Str, "For --on webhook: check requests' HMAC-SHA256 signature with this key."),
                arg("signature-header", Kind::Str, "For --on webhook: the header with the signature; default: X-Hub-Signature-256."),
                arg("signature-prefix", Kind::Str, "For --on webhook: what comes before the signature (`sha256=`)."),
                arg("filter", Kind::Str, "For --on webhook: only requests where a field matches (`body.action=opened`, `headers.x-github-event^=pull`, `body.draft!=true`, `body.ref~main,dev`, `body.issue?`); separate several with `;`."),
                arg("dedupe", Kind::Str, "For --on webhook: a template whose value repeats only for retries (`{{headers.x-github-delivery}}`)."),
                arg("coalesce", Kind::Str, "For --on webhook: deliveries with the same value of this template become one run (`{{body.ref}}`)."),
                arg("coalesce-window", Kind::Duration, "For --coalesce: how long a run waits for more deliveries; default: 2m."),
                arg("provider", Kind::Str, "The agent (`claude`, `codex`, or an instance id); default: your last used."),
                arg("model", Kind::Str, "The model."),
                arg("effort", Kind::Str, "Reasoning effort (`low`, `medium`, `high`…)."),
                arg("mode", Kind::Choice(MODES), "Build or plan."),
                arg("access", Kind::Choice(ACCESS), "What the agent may do without asking; default: auto-edit."),
                arg("only-if-changed", Kind::Flag, "Skip runs when the project hasn't changed since the last one."),
                arg("only-if-clean", Kind::Flag, "Skip runs while the project has uncommitted changes."),
                arg("check", Kind::Str, "A shell command that must succeed before each run."),
                arg("overlap", Kind::Flag, "Start a run even while the previous one is still going."),
                arg("max-per-day", Kind::Int, "At most this many runs a day."),
                arg("timeout", Kind::Duration, "Stop a run after this long (`0` for never); default: 60m."),
                arg("grace", Kind::Duration, "Still start a run missed while asleep if it is at most this late; default: 30m."),
                arg("notify", Kind::Choice(NOTIFY), "When a finished run asks for attention; default: always."),
                arg("settle-if-unchanged", Kind::Flag, "Settle a run's thread when it changed nothing."),
                arg("open-pr", Kind::Flag, "Commit, push and open a pull request with a run's changes (worktree runs)."),
                arg("paused", Kind::Flag, "Create it paused."),
            ],
        )
    },
    Spec {
        details: "Starts a run now, without its checks or daily limit. With --wait, waits for the run's thread to finish.",
        tool: write("run_automation", "Run an automation now"),
        examples: &["orbit automation run \"Nightly deps\" --wait"],
        ..spec(&["automation", "run"], "Run an automation now", &[AUTOMATION, WAIT, TIMEOUT])
    },
    Spec {
        details: "Paused automations start no runs; runs waiting to start are dropped.",
        tool: write("pause_automation", "Pause an automation"),
        ..spec(&["automation", "pause"], "Pause an automation", &[AUTOMATION])
    },
    Spec {
        details: "Its schedule counts from now: runs it would have had while paused don't happen.",
        tool: write("resume_automation", "Resume an automation"),
        ..spec(&["automation", "resume"], "Resume a paused automation", &[AUTOMATION])
    },
    Spec {
        details: "Deletes the automation and its run history. Threads its runs made stay.",
        tool: Some(Tool { name: "delete_automation", title: "Delete an automation", read_only: false, destructive: true, idempotent: true }),
        ..spec(&["automation", "delete"], "Delete an automation", &[AUTOMATION])
    },
    Spec {
        details: "Newest first: when each run was due, how it went, how long it took, its tokens, thread and summary.",
        tool: read("automation_history", "An automation's runs"),
        examples: &["orbit automation history \"Nightly deps\" --limit 5"],
        ..spec(
            &["automation", "history"],
            "Show an automation's runs",
            &[AUTOMATION, arg("limit", Kind::Int, "At most this many (0 for all).").default("20")],
        )
    },
    Spec {
        details: "Each request to an automation's webhook: when it came, what became of it (accepted, held, coalesced, \
                  duplicate, filtered, bad signature, refused) and the run it started.",
        tool: read("automation_deliveries", "An automation's webhook deliveries"),
        ..spec(
            &["automation", "deliveries"],
            "Show an automation's webhook deliveries",
            &[AUTOMATION, arg("limit", Kind::Int, "At most this many (0 for all).").default("20")],
        )
    },
    Spec {
        details: "One webhook delivery in full: its headers (credentials masked), query and body, the prompt it \
                  renders, the template fields it lacked and whether its signature checked out. The newest 100 \
                  requests of each automation are kept.",
        tool: read("automation_delivery", "Inspect a webhook delivery"),
        ..spec(
            &["automation", "delivery"],
            "Inspect one webhook delivery",
            &[AUTOMATION, pos("delivery", Kind::Str, "The delivery's id (dlv_…), from `orbit automation deliveries`.")],
        )
    },
    Spec {
        details: "Gives the automation's webhook a new address; the old one stops working at once.",
        tool: write("rotate_automation_hook", "Rotate an automation's webhook address"),
        ..spec(&["automation", "rotate-hook"], "Give a webhook a new address", &[AUTOMATION])
    },
    // ── Workflows (durable multi-step runs) ─────────────────────────────
    Spec {
        details: "The workflow files in Orbit's workflows folder (`<data>/workflows/*.toml`, or $ORBIT_WORKFLOWS): \
                  their triggers and steps, or why one doesn't load. Edits are picked up as they are saved.",
        tool: read("list_workflows", "List workflows"),
        aliases: &["workflows"],
        ..spec(&["workflow", "list"], "List workflows", &[])
    },
    Spec {
        details: "Starts a run. A workflow file lists steps: `agent` (a prompt, with typed `returns`), `run` (a shell \
                  command, retried after 5, 20 and 80 minutes), `ask` (a question for you, with `choices`), `stop` and \
                  `workflow` (another workflow); `when` skips a step, and `{{input.x}}`, `{{steps.id.field}}` fill in \
                  values. --key makes repeated starts return the first run.",
        tool: write("start_workflow", "Start a workflow run"),
        examples: &["orbit workflow start release --input '{\"version\": \"1.4\"}' --key release-1.4", "orbit workflow start nightly --wait"],
        ..spec(
            &["workflow", "start"],
            "Start a workflow run",
            &[
                pos("workflow", Kind::Str, "The workflow's name (its file name without .toml)."),
                arg("input", Kind::Str, "Its input: a JSON object, or name=value pairs separated by commas."),
                arg("key", Kind::Str, "Starts with the same key return the first run instead of starting another."),
                arg("tag", Kind::Str, "Tags for filtering runs, separated by commas (added to the file's own)."),
                arg("subject", Kind::Str, "What the run is about: an issue or pull request address, #12, or thread:<id>."),
                arg("wait", Kind::Flag, "Wait until the run ends or needs you."),
                TIMEOUT,
            ],
        )
    },
    Spec {
        details: "Open runs and the newest finished ones, newest first.",
        tool: read("workflow_runs", "List workflow runs"),
        ..spec(
            &["workflow", "runs"],
            "List workflow runs",
            &[
                arg("workflow", Kind::Str, "Only this workflow's runs."),
                arg("status", Kind::Choice(WORKFLOW_STATES), "Only runs in this state."),
                arg("tag", Kind::Str, "Only runs with this tag."),
                arg("subject", Kind::Str, "Only runs about or touching this issue, pull request or thread (#12, an address, thread:<id>)."),
                arg("limit", Kind::Int, "At most this many (0 for all).").default("20"),
            ],
        )
    },
    Spec {
        details: "Every question a run is waiting on, with its choices, their descriptions and its links. Questions \
                  have kinds when the file declares `asks`.",
        tool: read("workflow_questions", "Open workflow questions"),
        ..spec(&["workflow", "questions"], "List open workflow questions", &[arg("kind", Kind::Str, "Only questions of this kind.")])
    },
    Spec {
        details: "Its status, what started it, its input and each step: status, thread, child run, output and error.",
        tool: read("get_workflow_run", "Show a workflow run"),
        ..spec(&["workflow", "show"], "Show a workflow run", &[WORKFLOW_RUN])
    },
    Spec {
        details: "Answers the question the run is waiting on; with choices, the answer must be one of them, and a \
                  choice that requires a reason needs --reason. The answer records who answered and when.",
        tool: write("answer_workflow", "Answer a workflow's question"),
        ..spec(
            &["workflow", "answer"],
            "Answer a run's question",
            &[WORKFLOW_RUN, pos("answer", Kind::Str, "The answer."), arg("reason", Kind::Str, "Why (needed by some choices).")],
        )
    },
    Spec {
        details: "Sends a payload on a workflow's channel: the run that has waited longest on a `wait = \"<channel>\"` \
                  step goes on with it as `{{steps.<id>.payload}}`. With no run waiting it is kept for 7 days for the \
                  next one.",
        tool: write("signal_workflow", "Signal a workflow channel"),
        examples: &["orbit workflow signal deploy --channel deploys '{\"env\": \"prod\"}'"],
        ..spec(
            &["workflow", "signal"],
            "Send a signal on a workflow's channel",
            &[
                pos("workflow", Kind::Str, "The workflow's name."),
                Arg { required: true, ..arg("channel", Kind::Str, "The channel its wait step names.") },
                opt_pos("payload", Kind::Str, "JSON, or text."),
            ],
        )
    },
    Spec {
        details: "The store shared between workflow runs: keys and their JSON values. Steps write it with `set` and \
                  read it as `{{store.<key>}}`. `store list` shows it, `store set <key> <value>` sets a key (JSON, or \
                  text) and `store delete <key>` removes one.",
        tool: write("workflow_store", "Read or change the workflows' shared store"),
        examples: &["orbit workflow store list", "orbit workflow store set last-release '\"1.4\"'", "orbit workflow store delete last-release"],
        ..spec(
            &["workflow", "store"],
            "Read or change the workflows' shared store",
            &[
                opt_pos("action", Kind::Choice(STORE_ACTIONS), "list, set or delete.").default("list"),
                opt_pos("key", Kind::Str, "The key: letters, digits, -, _ and ."),
                opt_pos("value", Kind::Str, "For set: JSON, or text."),
            ],
        )
    },
    Spec {
        details: "Takes the question back: the step answers with nothing and the run goes on.",
        tool: write("withdraw_workflow_question", "Withdraw a workflow's question"),
        ..spec(&["workflow", "withdraw"], "Withdraw a run's question", &[WORKFLOW_RUN])
    },
    Spec {
        details: "Stops its agent turn and pauses it, and the runs under it, until you resume it.",
        tool: write("pause_workflow", "Pause a workflow run"),
        ..spec(&["workflow", "pause"], "Pause a workflow run", &[WORKFLOW_RUN])
    },
    Spec {
        details: "Goes on from the step that stopped it, retrying a failed step now.",
        tool: write("resume_workflow", "Resume a workflow run"),
        ..spec(&["workflow", "resume"], "Resume a paused workflow run", &[WORKFLOW_RUN])
    },
    Spec {
        details: "Ends the run for good: its agent turns stop and the runs under it are cancelled too.",
        tool: Some(Tool { name: "cancel_workflow", title: "Cancel a workflow run", read_only: false, destructive: true, idempotent: true }),
        ..spec(&["workflow", "cancel"], "Cancel a workflow run", &[WORKFLOW_RUN, arg("reason", Kind::Str, "Why, kept on the run.")])
    },
    Spec {
        details: "Each webhook-triggered workflow's address: a POST with a JSON body starts a run with the body as its \
                  input. Retries with the same X-GitHub-Delivery (or Idempotency-Key) are ignored.",
        tool: read("workflow_hooks", "Workflow webhook addresses"),
        ..spec(&["workflow", "hooks"], "Show workflows' webhook addresses", &[])
    },
    Spec {
        tool: read("search", "Search threads"),
        examples: &["orbit search \"rate limit\""],
        ..spec(
            &["search"],
            "Search every thread's messages",
            &[pos("query", Kind::Text, "Words to find."), arg("limit", Kind::Int, "At most this many hits.").default("20")],
        )
    },
    Spec {
        details: "Brings the desktop app forward and shows the thread, through the app's own single-instance hand-off                   (the same as launching `orbit-desktop --thread <id>`). Starts the app when it is not running.",
        examples: &["orbit open latest"],
        ..spec(&["open"], "Show a thread in the desktop app", &[opt_pos("thread", Kind::Thread, "The thread to show.")])
    },
    // Not an MCP tool: letting a device in is for the owner, never an agent.
    Spec {
        details: "Prints a pairing link and its QR code for another device, from this computer's sharing (Settings › \
                  Hosts › Share this computer, which must be on). Like the window: a fresh code for one device, valid \
                  ten minutes. Then waits for the device and, in a terminal, asks to allow it once both screens show \
                  the same six digits; elsewhere the request waits in Orbit. Refused inside an agent's thread.",
        examples: &["orbit pair", "orbit pair --no-wait", "orbit pair --json"],
        ..spec(&["pair"], "Pair another device with this computer", &[arg("no-wait", Kind::Flag, "Print the link and code, and don't wait for the device.")])
    },
    // ── Administering a headless host from its own terminal ─────────────
    // Not MCP tools: who may use the host is for the owner.
    Spec {
        details: "This host's version and protocol, whether it is shared and on which addresses other devices reach it \
                  (Tailscale first), its key fingerprint, and its paired devices.",
        examples: &["orbit host status", "orbit host status --json"],
        ..spec(&["host", "status"], "Show how devices reach this host", &[])
    },
    Spec {
        details: "Every device paired with this host: when it paired, when it was last seen, and whether it is \
                  connected now.",
        examples: &["orbit host devices"],
        ..spec(&["host", "devices"], "List the devices paired with this host", &[])
    },
    Spec {
        details: "Forgets a paired device: its connections close at once and it has to pair again. Refused inside an \
                  agent's thread.",
        examples: &["orbit host revoke \"Radu's iPhone\""],
        ..spec(&["host", "revoke"], "Remove a paired device", &[pos("device", Kind::Str, "Its id or name, from `orbit host devices`.")])
    },
    Spec {
        details: "Updates this host's Orbit (orbitd, orbit and the app beside them) from the release channel: the newest \
                  release, or the version given. Downloads are checked against the release key before anything is \
                  replaced; going back to an older version needs --allow-downgrade. The host restarts on the new \
                  version once nothing is working.",
        connects: false,
        examples: &["orbit host update", "orbit host update 0.4.2 --allow-downgrade", "orbit host update --channel beta"],
        ..spec(
            &["host", "update"],
            "Update this host's Orbit",
            &[
                opt_pos("version", Kind::Str, "A version to install instead of the newest."),
                arg("channel", Kind::Choice(UPDATE_CHANNELS), "stable, beta or nightly.").default("stable"),
                arg("allow-downgrade", Kind::Flag, "Allow installing an older version."),
                arg("check", Kind::Flag, "Only say whether there is an update."),
            ],
        )
    },
    // Guests and the tailnet: who may read a thread is for the owner.
    Spec {
        details: "A link that shows one thread to someone in a browser, live, and lets them write to it unless \
                  --view-only. It expires after --hours (default 24, at most 720) and can be revoked. With Tailscale \
                  serve on (`orbit host tailscale on`) the link is an https:// address on your tailnet; otherwise it \
                  works on this computer only.",
        examples: &["orbit guest create thr_1a2b --label Dana --hours 4", "orbit guest create thr_1a2b --view-only"],
        ..spec(
            &["guest", "create"],
            "Share a thread with a browser guest",
            &[
                pos("thread", Kind::Thread, "The thread."),
                arg("label", Kind::Str, "Who it is for (shown with their messages)."),
                arg("view-only", Kind::Flag, "The guest only reads."),
                arg("hours", Kind::Int, "How long it works.").default("24"),
            ],
        )
    },
    Spec {
        details: "The guest links still working: their thread, who they are for, whether they can write, and when they \
                  were last opened.",
        ..spec(&["guest", "list"], "List guest links", &[opt_pos("thread", Kind::Thread, "Only this thread's links.")])
    },
    Spec {
        details: "Stops a guest link at once.",
        ..spec(&["guest", "revoke"], "Revoke a guest link", &[pos("id", Kind::Str, "The link's id (gst_…).")])
    },
    Spec {
        details: "Tailscale HTTPS serve of this host's web listener (guest links and webhooks): on, off, or its status \
                  (whether Tailscale runs, this machine's tailnet name, and the https:// address).",
        examples: &["orbit host tailscale on", "orbit host tailscale status"],
        ..spec(&["host", "tailscale"], "Serve guest links and webhooks on your tailnet over HTTPS", &[opt_pos("action", Kind::Choice(ON_OFF_STATUS), "on, off or status.").default("status")])
    },
    // ── The login service ────────────────────────────────────────────────
    // Not MCP tools: what starts at login is for the owner.
    Spec {
        details: "Whether Orbit's background host is installed to start at login (a systemd user unit, a launch \
                  agent, or a sign-in item on Windows), and whether it runs.",
        connects: false,
        examples: &["orbit service status", "orbit service status --json"],
        ..spec(&["service", "status"], "Show the background host's login service", &[SERVICE_HOST])
    },
    Spec {
        details: "Starts the background host when you log in and keeps it running, before any window: automations \
                  fire and shared devices reach this computer. The service manager restarts it if it stops. Refused \
                  inside an agent's thread.",
        connects: false,
        examples: &["orbit service install"],
        ..spec(&["service", "install"], "Start the background host at login", &[SERVICE_HOST])
    },
    Spec {
        details: "Stops the login service and removes it; the window starts its own host again when it needs one.",
        connects: false,
        examples: &["orbit service uninstall"],
        ..spec(&["service", "uninstall"], "Stop starting the background host at login", &[SERVICE_HOST])
    },
    // ── Chat bots (orbit-bots) ────────────────────────────────────────────
    // Not MCP tools: letting people in is for the owner, never an agent.
    Spec {
        details: "Each platform's connection (and its last error), the people paired with the bots, and pairing codes \
                  waiting for approval.",
        examples: &["orbit bot status", "orbit bot status --json"],
        ..spec(&["bot", "status"], "Show the chat bots and who may use them", &[])
    },
    Spec {
        details: "Someone who writes to a bot gets a six-digit code; this lets them in (or turns them away with \
                  --reject). Codes expire after 15 minutes. Refused inside an agent's thread.",
        examples: &["orbit bot pair 482913"],
        ..spec(
            &["bot", "pair"],
            "Approve a pairing code",
            &[pos("code", Kind::Str, "The code the bot sent them."), arg("reject", Kind::Flag, "Turn them away instead.")],
        )
    },
    Spec {
        details: "Their chats stop driving Orbit at once. Their user id is in `orbit bot status`.",
        examples: &["orbit bot unpair telegram 123456789"],
        ..spec(
            &["bot", "unpair"],
            "Remove a paired person",
            &[pos("platform", Kind::Choice(PLATFORMS), "Where they are."), pos("user", Kind::Str, "Their user id there.")],
        )
    },
    Spec {
        details: "Lets a person in by their platform user id, without a code (Telegram: a number; Slack: U…; Discord: a \
                  snowflake). Refused inside an agent's thread.",
        examples: &["orbit bot allow slack U024BE7LH --name Ana"],
        ..spec(
            &["bot", "allow"],
            "Allow a person by user id",
            &[
                pos("platform", Kind::Choice(PLATFORMS), "Where they are."),
                pos("user", Kind::Str, "Their user id there."),
                arg("name", Kind::Str, "How to show them; default: the id."),
            ],
        )
    },
    // ── End of chat bots ─────────────────────────────────────────────────
    // ── Agent teams and races ───────────────────────────────────────────
    Spec {
        details: "Starts a thread as the architect of a new agent team. Its sessions get the team tools (team_spawn_worker, \
                  team_message, team_post_note, team_read_notes, team_status, team_merge_worker) as Orbit MCP tools, for \
                  that session only. Workers run in their own worktrees off the architect's branch.",
        examples: &["orbit team start \"Add OAuth sign-in across the API and the web app\" --max-workers 3"],
        ..spec(
            &["team", "start"],
            "Start a thread as a team's architect",
            &[
                pos("prompt", Kind::Text, "The architect's first message (`-` reads standard input)."),
                PROJECT,
                arg("here", Kind::Flag, "Lead from the project's checkout instead of a new worktree."),
                arg("provider", Kind::Str, "The architect's agent: `claude`, `codex`, or a configured instance's id."),
                arg("model", Kind::Str, "The architect's model.").short('m'),
                arg("access", Kind::Choice(ACCESS), "What the architect (and so its workers) may do without asking."),
                arg("max-workers", Kind::Int, "Workers working at once.").default("4"),
                arg("max-failures", Kind::Int, "Failed workers before spawning stops.").default("3"),
                arg("max-cost", Kind::Str, "Spend (in dollars) before spawning stops; default: no limit."),
            ],
        )
    },
    Spec {
        details: "Adds a worker to your team. It starts in its own worktree off the architect's branch as soon as the \
                  workers it depends on are done, a slot is free and no working teammate is editing its scope; until \
                  then it waits, with the reason in team_status. Its brief gets the newest team notes. When it finishes, \
                  its summary comes to you as team mail between your turns: end your turn instead of polling.",
        tool: write("team_spawn_worker", "Spawn a team worker"),
        examples: &["orbit team spawn --title \"Users API\" --scope src/api \"Add GET /users …\"", "orbit team spawn --depends-on w1 --title UI \"…\""],
        ..spec(
            &["team", "spawn"],
            "Spawn a worker on your team",
            &[
                pos("brief", Kind::Text, "The task, self-contained: goal, constraints, what done looks like (`-` reads stdin)."),
                arg("title", Kind::Str, "A short title; default: the brief's first line.").short('t'),
                arg("depends-on", Kind::Str, "Worker keys that must finish first, comma-separated (`w1,w2`)."),
                arg("scope", Kind::Str, "Paths the worker will edit, comma-separated (`src/api,docs`)."),
                arg("provider", Kind::Str, "The worker's agent; default: the team's worker agent, else yours."),
                arg("model", Kind::Str, "The worker's model.").short('m'),
                TEAM_AS,
            ],
        )
    },
    Spec {
        details: "Stores a message for a teammate and delivers it between their turns (never typed into their \
                  terminal). `to` is `architect`, `parent`, a worker key (`w2`) or `@all` (every working worker). \
                  --urgent steers a working recipient right away, at most once a minute.",
        tool: write("team_message", "Message a teammate"),
        examples: &["orbit team message w2 \"The users table has an email column now\"", "orbit team message architect --kind question \"Which port?\""],
        ..spec(
            &["team", "message"],
            "Mail a teammate",
            &[
                pos("to", Kind::Str, "`architect`, `parent`, a worker key or `@all`."),
                pos("text", Kind::Text, "The message (`-` reads standard input)."),
                arg("kind", Kind::Choice(MAIL_KINDS), "What it is.").default("message"),
                arg("urgent", Kind::Flag, "Steer a working recipient now instead of at its next turn boundary."),
                TEAM_AS,
            ],
        )
    },
    Spec {
        details: "Posts to the team's shared notes board: API shapes, decisions, conventions. New workers' briefs include \
                  the newest notes.",
        tool: write("team_post_note", "Post a team note"),
        examples: &["orbit team note \"GET /users returns [{id, name, email}]\""],
        ..spec(&["team", "note"], "Post to the team's notes board", &[pos("text", Kind::Text, "The note (`-` reads stdin)."), TEAM_AS])
    },
    Spec {
        details: "The team's notes, newest first.",
        tool: read("team_read_notes", "Read team notes"),
        ..spec(
            &["team", "notes"],
            "Read the team's notes board",
            &[arg("limit", Kind::Int, "At most this many.").default("20"), TEAM_AS],
        )
    },
    Spec {
        details: "Every worker with its state (waiting, working, done, failed, merged), why a waiting one waits, its \
                  thread, scope and summary; the circuit breaker; files two working members both changed.",
        tool: read("team_status", "Team status"),
        ..spec(&["team", "status"], "Show your team's workers", &[TEAM_AS])
    },
    Spec {
        details: "Merges a finished worker's branch into the architect's worktree. Always previewed first: when the merge \
                  would conflict, the conflicts are reported and nothing changes. --dry-run only previews.",
        tool: Some(Tool { name: "team_merge_worker", title: "Merge a worker", read_only: false, destructive: true, idempotent: false }),
        examples: &["orbit team merge w1 --dry-run", "orbit team merge w1"],
        ..spec(
            &["team", "merge"],
            "Merge a finished worker into the architect's branch",
            &[pos("worker", Kind::Str, "The worker's key (`w1`)."), arg("dry-run", Kind::Flag, "Preview only."), TEAM_AS],
        )
    },
    Spec {
        details: "Runs the same prompt several times, or once per agent, each in its own worktree off the same base. \
                  When a candidate finishes, its diff stats are taken and the project's test command (a run script named \
                  test or check, or --test) runs in its worktree; --judge asks an agent to name a winner. Compare and keep \
                  the winner in the app, or with `orbit merge`.",
        examples: &["orbit race \"Make the cache thread-safe\" -n 3", "orbit race \"Fix #12\" --provider claude,codex --judge"],
        ..spec(
            &["race"],
            "Race one prompt across several candidates",
            &[
                pos("prompt", Kind::Text, "The prompt (`-` reads standard input)."),
                arg("n", Kind::Int, "How many candidates, when --provider/--model name fewer.").short('n').default("3"),
                arg("provider", Kind::Str, "Agents, comma-separated, one candidate each (`claude,codex`)."),
                arg("model", Kind::Str, "Models, comma-separated, one candidate each.").short('m'),
                arg("test", Kind::Str, "The test command; default: the project's run script named test or check."),
                arg("judge", Kind::Flag, "Ask an agent for a verdict once every candidate settled."),
                arg("base", Kind::Str, "The branch to start from and merge into; default: the project's base branch."),
                PROJECT,
            ],
        )
    },
    // ── Usage, limits and accounts ───────────────────────────────────────
    Spec {
        details: "Every account's plan limits (Claude Code and Codex): each window's share used, when it resets, the \
                  recent pace and when the window runs out at that pace, and the threads using it most. Readings come \
                  from running sessions and from the agents' own usage endpoints.",
        tool: read("usage_limits", "Plan limits per account"),
        examples: &["orbit usage", "orbit usage --json"],
        ..spec(&["usage"], "Show plan limits per account", &[])
    },
    Spec {
        details: "Asks each account's provider for its limits now (Claude's usage endpoint, `codex app-server`), \
                  then shows them.",
        tool: read("refresh_usage_limits", "Refresh plan limits"),
        ..spec(&["usage", "refresh"], "Read plan limits now", &[opt_pos("account", Kind::Str, "Only this account (id or name).")])
    },
    Spec {
        details: "Tokens and cost of finished turns, in total and by model, account, project, thread or day. Cost is \
                  what the agents report (Codex reports none).",
        tool: read("usage_stats", "Token and cost stats"),
        examples: &["orbit usage stats", "orbit usage stats --since 30d --by account", "orbit usage stats --all --by day"],
        ..spec(
            &["usage", "stats"],
            "Show tokens and cost by model, account, project or day",
            &[
                arg("since", Kind::Duration, "How far back (`24h`, `7d`, `90d`).").default("7d"),
                arg("all", Kind::Flag, "Every turn ever recorded."),
                arg("by", Kind::Choice(USAGE_GROUPS), "How to break the totals down.").default("model"),
                PROJECT,
                arg("account", Kind::Str, "Only this account (id or name)."),
            ],
        )
    },
    Spec {
        details: "One CSV row per finished turn: date, time, thread, project, agent, account, model, tokens and cost.",
        examples: &["orbit usage export --since 30d --out usage.csv"],
        ..spec(
            &["usage", "export"],
            "Export turns as CSV",
            &[
                arg("since", Kind::Duration, "How far back.").default("30d"),
                arg("all", Kind::Flag, "Every turn ever recorded."),
                PROJECT,
                arg("account", Kind::Str, "Only this account (id or name)."),
                arg("out", Kind::Path, "Write to this file instead of standard output.").short('o'),
            ],
        )
    },
    Spec {
        details: "Moves a thread that reached its account's limit to another account (or agent) and sends the limited \
                  turn again there; the conversation is handed off and a notice marks the move in the timeline.",
        tool: write("usage_failover", "Move a limited thread to another account"),
        examples: &["orbit usage failover latest claude-work"],
        ..spec(
            &["usage", "failover"],
            "Continue a rate-limited thread on another account",
            &[THREAD, pos("account", Kind::Str, "The account to continue on (id or name).")],
        )
    },
    Spec {
        details: "What Orbit does when an account reaches its limit: `ask` offers another account in the thread's \
                  banner, `auto` moves the thread to the same agent's account with the most room (never a pinned \
                  one), `never` waits for the reset. --alerts turns the 80 % and 95 % notifications on or off.",
        tool: write("usage_policy", "Set the failover policy"),
        examples: &["orbit usage policy auto", "orbit usage policy --alerts off"],
        ..spec(
            &["usage", "policy"],
            "Set what happens when an account reaches its limit",
            &[
                opt_pos("policy", Kind::Choice(FAILOVER_POLICIES), "ask, auto or never."),
                arg("alerts", Kind::Choice(ON_OFF), "Notify at 80 % and 95 % of a window."),
            ],
        )
    },
    Spec {
        details: "Pins a project's or an automation's threads to an account: new threads start there and are never \
                  moved automatically. `none` unpins.",
        examples: &["orbit usage pin claude-work --project api", "orbit usage pin none --automation \"Nightly deps\""],
        ..spec(
            &["usage", "pin"],
            "Pin a project or automation to an account",
            &[
                pos("account", Kind::Str, "The account (id or name), or `none`."),
                arg("project", Kind::Project, "The project to pin.").short('p'),
                arg("automation", Kind::Str, "The automation to pin (id or name)."),
            ],
        )
    },
    // ── End of usage ─────────────────────────────────────────────────────
    // ── Plugins ──────────────────────────────────────────────────────────
    // `new`, `validate` and `pack` work on a folder here and need no
    // engine; the rest act on the host's installed plugins. Installing is
    // not an MCP tool: an agent must not grant itself capabilities.
    Spec {
        details: "Writes <dir>/<id>/orbit-plugin.toml to start from. See docs/PLUGINS.md for every contribution.",
        connects: false,
        examples: &["orbit plugin new my-theme", "orbit plugin new guard --name \"My guard\" --dir ~/plugins"],
        ..spec(
            &["plugin", "new"],
            "Start a plugin in a new folder",
            &[
                pos("id", Kind::Str, "The plugin's id: lowercase letters, digits and hyphens."),
                arg("name", Kind::Str, "Its display name; default: the id."),
                arg("dir", Kind::Path, "Where to create the folder; default: the current folder."),
            ],
        )
    },
    Spec {
        details: "Checks the manifest (unknown keys are errors) and every file it names: themes (contrast), panels, \
                  prompts, templates and the WebAssembly module. Prints what it contributes, its capabilities and its \
                  content hash (what catalogs pin).",
        connects: false,
        examples: &["orbit plugin validate", "orbit plugin validate ./my-theme --json"],
        ..spec(&["plugin", "validate"], "Check a plugin folder", &[opt_pos("path", Kind::Path, "The plugin folder; default: the current folder.")])
    },
    Spec {
        details: "Writes a .orbitplugin archive (a zip of the folder, without .git and target) to install or publish.",
        connects: false,
        examples: &["orbit plugin pack ./my-theme --out my-theme-1.0.0.orbitplugin"],
        ..spec(
            &["plugin", "pack"],
            "Pack a plugin folder into a .orbitplugin archive",
            &[
                opt_pos("path", Kind::Path, "The plugin folder; default: the current folder."),
                arg("out", Kind::Path, "The archive to write; default: <id>-<version>.orbitplugin here.").short('o'),
            ],
        )
    },
    Spec {
        details: "Installs from a folder or a .orbitplugin archive (sent to the host, so this works with remote hosts \
                  too), a git repository at a pinned commit (--commit, optionally --hash), or a catalog (--catalog). \
                  A plugin that asks for capabilities is shown first; --yes grants them. An update keeps the \
                  capabilities it had and asks for new ones.",
        examples: &[
            "orbit plugin install ./midnight-theme",
            "orbit plugin install guard-rm.orbitplugin --yes",
            "orbit plugin install https://github.com/o/r --commit 3f2c…",
            "orbit plugin install midnight-theme --catalog Examples",
        ],
        ..spec(
            &["plugin", "install"],
            "Install or update a plugin",
            &[
                pos("source", Kind::Str, "A folder, a .orbitplugin file, a git URL, or a catalog's plugin id."),
                arg("commit", Kind::Str, "For git: the full commit id to install."),
                arg("hash", Kind::Str, "For git: the content hash its files must have (blake3:…)."),
                arg("catalog", Kind::Str, "Install the plugin with this id from this catalog."),
                arg("yes", Kind::Flag, "Grant every capability it asks for.").short('y'),
            ],
        )
    },
    Spec {
        details: "Loads the folder in place on this computer's host and reloads it whenever its files change. A dev \
                  plugin replaces an installed one with the same id.",
        examples: &["orbit plugin dev ./my-plugin --yes"],
        ..spec(
            &["plugin", "dev"],
            "Load a plugin folder in place, reloading on change",
            &[
                opt_pos("path", Kind::Path, "The plugin folder; default: the current folder."),
                arg("yes", Kind::Flag, "Grant every capability it asks for.").short('y'),
            ],
        )
    },
    Spec {
        tool: read("list_plugins", "List plugins"),
        aliases: &["plugins"],
        ..spec(&["plugin", "list"], "List installed plugins", &[])
    },
    Spec {
        details: "Turns a plugin on. One that asks for capabilities it was not granted stays waiting for approval \
                  unless --yes grants them.",
        ..spec(
            &["plugin", "enable"],
            "Turn a plugin on",
            &[pos("id", Kind::Str, "The plugin's id."), arg("yes", Kind::Flag, "Grant every capability it asks for.").short('y')],
        )
    },
    Spec { ..spec(&["plugin", "disable"], "Turn a plugin off", &[pos("id", Kind::Str, "The plugin's id.")]) },
    Spec {
        details: "Deletes its files (a dev folder is left alone), storage, settings, secrets and log.",
        ..spec(&["plugin", "remove"], "Uninstall a plugin", &[pos("id", Kind::Str, "The plugin's id.")])
    },
    Spec {
        details: "Every host API call (allowed or denied), hook decision, log line and lifecycle change, oldest first.",
        tool: read("plugin_logs", "Read plugin logs"),
        examples: &["orbit plugin logs guard-rm --limit 20"],
        ..spec(
            &["plugin", "logs"],
            "Show a plugin's audit log",
            &[
                opt_pos("id", Kind::Str, "The plugin's id; default: every plugin."),
                arg("limit", Kind::Int, "How many lines.").default("100"),
            ],
        )
    },
    Spec {
        connects: false,
        ..spec(&["agent-context"], "Print a guide for agents driving Orbit", &[])
    },
    Spec {
        details: "With --json: every command, argument, exit code and MCP tool, for agents and tools.",
        examples: &["orbit help new", "orbit help --json"],
        connects: false,
        ..spec(
            &["help"],
            "Show help",
            &[Arg { positional: true, ..arg("command", Kind::Text, "The command.") }],
        )
    },
    Spec {
        connects: false,
        examples: &["orbit completions zsh > ~/.zfunc/_orbit", "orbit completions powershell >> $PROFILE"],
        ..spec(&["completions"], "Print a shell completion script", &[pos("shell", Kind::Choice(SHELLS), "The shell.")])
    },
    Spec {
        details: "Speaks MCP (JSON-RPC 2.0 over standard input and output) so agents can list threads, start threads in \
                  worktrees, send messages, wait and read results. Inside an Orbit thread (ORBIT_THREAD, or \
                  ORBIT_PARENT_THREAD) the threads it starts are linked to that thread.",
        connects: false,
        ..spec(
            &["mcp"],
            "Run the MCP server on standard input and output",
            &[arg("grant", Kind::Str, "An outside agent's sign-in (from `orbit mcp install --level`): its calls are held to its level. Also ORBIT_MCP_GRANT.")],
        )
    },
    Spec {
        details: "Outside agents signed in with `orbit mcp install --level`: their app, level (read only, supervised, \
                  full access), when they were last used and when the sign-in expires (after 30 days).",
        ..spec(&["mcp", "sign-ins"], "List outside agents' sign-ins", &[])
    },
    Spec {
        details: "Ends an outside agent's sign-in at once: its next call is refused.",
        ..spec(&["mcp", "revoke"], "Revoke an outside agent's sign-in", &[pos("id", Kind::Str, "The sign-in's id (agt_…).")])
    },
    // ── The milestone feed for outside agents ───────────────────────────
    Spec {
        details: "The host's latest milestones (it keeps 1,000): turns that finished or failed, approvals and questions \
                  waiting, threads created, workflow runs that need you or ended. Poll with --after set to the last \
                  `seq` seen; --follow keeps printing new ones.",
        tool: read("milestones", "Recent milestones"),
        examples: &["orbit events list --after 120 --kind turn.,workflow.waiting", "orbit events list --follow"],
        ..spec(
            &["events", "list"],
            "List the host's latest milestones",
            &[
                arg("after", Kind::Int, "Only milestones after this seq."),
                arg("kind", Kind::Str, "Only these kinds, separated by commas; `turn.` matches every turn milestone."),
                arg("limit", Kind::Int, "At most this many (0 for all)."),
                arg("follow", Kind::Flag, "Keep printing new milestones (not for tools).").cli(),
            ],
        )
    },
    Spec {
        details: "Posts each milestone as JSON to the address until the lease ends (at most an hour; renew it with \
                  --renew). https:// only, or http:// to this computer. With --secret each POST carries \
                  X-Orbit-Signature: sha256=<HMAC of the body>.",
        tool: write("subscribe_milestones", "Subscribe a webhook to milestones"),
        examples: &["orbit events subscribe https://bot.example.com/orbit --kind workflow. --secret s3cret --lease 1h"],
        ..spec(
            &["events", "subscribe"],
            "Post milestones to a webhook",
            &[
                opt_pos("url", Kind::Str, "Where to post."),
                arg("kind", Kind::Str, "Only these kinds, separated by commas."),
                arg("secret", Kind::Str, "Signs each post."),
                arg("lease", Kind::Str, "How long, up to 1h.").default("1h"),
                arg("renew", Kind::Str, "Extend this subscription's lease instead (sub_…)."),
            ],
        )
    },
    Spec {
        details: "Stops posting milestones to a subscription's address.",
        tool: write("unsubscribe_milestones", "End a milestone subscription"),
        ..spec(&["events", "unsubscribe"], "End a milestone subscription", &[pos("id", Kind::Str, "The subscription (sub_…).")])
    },
    Spec {
        details: "The webhooks milestones are posted to, with their leases and failed posts.",
        tool: read("milestone_subscriptions", "Milestone subscriptions"),
        ..spec(&["events", "subscriptions"], "List milestone subscriptions", &[])
    },
    Spec {
        details: "Prints the commands that register `orbit mcp` with Claude Code and Codex. --apply runs `claude mcp add` and \
                  writes ~/.codex/config.toml.",
        connects: false,
        examples: &["orbit mcp install", "orbit mcp install --client codex --apply"],
        ..spec(
            &["mcp", "install"],
            "Register the MCP server with Claude Code and Codex",
            &[
                arg("client", Kind::Choice(CLIENTS), "Which agent.").default("all"),
                arg("apply", Kind::Flag, "Change the agents' configuration instead of printing it."),
                arg("level", Kind::Choice(AGENT_LEVELS), "Sign the agent in at this level (needs Orbit running); without it the agent runs unrestricted, as any program of yours."),
            ],
        )
    },
    // The host's appearance: every client of the host follows it.
    Spec {
        details: "The color scheme and the light and dark themes the host's settings hold; every window connected to \
                  this host shows them. Empty theme names are Orbit's own.",
        examples: &["orbit theme show", "orbit theme show --json"],
        ..spec(&["theme", "show"], "Show the host's themes", &[])
    },
    Spec {
        details: "Sets the theme by its name as Settings › Appearance lists it (\"Tokyo Night\", \"Catppuccin Mocha\"), \
                  for light mode, dark mode or both, and optionally the color scheme. A client without that theme \
                  keeps Orbit's own.",
        examples: &["orbit theme set \"Tokyo Night\" --for dark", "orbit theme set \"Solarized Light\" --for light --scheme light"],
        ..spec(
            &["theme", "set"],
            "Set the host's theme",
            &[
                pos("name", Kind::Str, "The theme's name."),
                arg("for", Kind::Choice(THEME_MODES), "Which mode it is for.").default("both"),
                arg("scheme", Kind::Choice(SCHEMES), "Also set the color scheme."),
            ],
        )
    },
    Spec {
        details: "Puts Orbit's own theme back for light mode, dark mode or both.",
        examples: &["orbit theme clear", "orbit theme clear --for dark"],
        ..spec(&["theme", "clear"], "Go back to Orbit's own theme", &[arg("for", Kind::Choice(THEME_MODES), "Which mode.").default("both")])
    },
    Spec {
        details: "Publishes a theme file (a GPUI Kit theme set: one family of light and dark themes) on the host, with a \
                  background image (WebP, PNG or JPEG, up to 16 MB) or none. A window connected to this host that \
                  doesn't have the theme fetches it, background included; `orbit theme set` then picks it. Publishing \
                  a family again replaces it.",
        examples: &["orbit theme publish harbor.json --background harbor.png", "orbit theme set \"Harbor Dark\" --for dark"],
        ..spec(
            &["theme", "publish"],
            "Publish a theme file to the host's clients",
            &[
                pos("file", Kind::Str, "The theme file (JSON)."),
                arg("background", Kind::Str, "A background image shown behind the window with this theme."),
            ],
        )
    },
    Spec {
        details: "Stops publishing a theme family (by its name or one of its themes'). Windows that already have it keep \
                  their copy until the host names another theme.",
        examples: &["orbit theme unpublish Harbor"],
        ..spec(&["theme", "unpublish"], "Stop publishing a theme", &[pos("name", Kind::Str, "The family's or a theme's name.")])
    },
    Spec {
        details: "The theme files the host publishes, their themes and whether each has a background image.",
        examples: &["orbit theme published", "orbit theme published --json"],
        ..spec(&["theme", "published"], "List the themes the host publishes", &[])
    },
    // What went wrong lately, from the engine's own spans and warnings.
    Spec {
        details: "The engine's latest and most common failures, its slowest spans, the span names seen most and \
                  recent warnings and errors, each failure with the logs of its span. One span per finished turn, \
                  kept in memory since the engine started, whether or not telemetry is exported.",
        examples: &["orbit trace summary", "orbit trace summary --since 1h --limit 5", "orbit trace summary --json"],
        ..spec(
            &["trace", "summary"],
            "Summarize recent failures and slow spans",
            &[
                arg("since", Kind::Duration, "How far back (`30m`, `2h`, `1d`; `0` for everything kept).").default("24h"),
                arg("limit", Kind::Int, "Rows per list.").default("10"),
            ],
        )
    },
    // Managed policy (docs/POLICY.md): checking a file and listing the
    // paths need no engine; `show` asks the running one what it applies.
    Spec {
        details: "Reads a policy file the way the engine will: refuses one that isn't a policy (not JSON, no \
                  organization, a newer schema) and lists entries it would skip (unknown settings or limits, values \
                  of the wrong kind). Exits non-zero when anything is wrong.",
        connects: false,
        examples: &["orbit policy check policy.json", "orbit policy check /etc/orbit/policy.json --json"],
        ..spec(&["policy", "check"], "Check a managed policy file", &[pos("file", Kind::Path, "The policy file.")])
    },
    Spec {
        details: "Every settings path a policy can set or lock, with Orbit's default.",
        connects: false,
        examples: &["orbit policy settings"],
        ..spec(&["policy", "settings"], "List the settings a policy can manage", &[])
    },
    Spec {
        details: "The policy the running engine loaded: where from, the organization, locked settings, defaults, the \
                  access ceiling and anything it could not apply. Policies load when the engine starts.",
        examples: &["orbit policy show", "orbit policy show --json"],
        ..spec(&["policy", "show"], "Show the managed policy in effect", &[])
    },
    // The agent's own tools (orbit-proto `AgentToolCommand`): handing the
    // user something, and asking for what only the user can give.
    Spec {
        details: "Shows the message in the thread as yours, and notifies the user like a finished reply. For progress \
                  the user should see while you keep working, or a result from a long background job.",
        tool: write("send_to_user", "Send the user a message"),
        examples: &["orbit tell \"The nightly build is green again.\""],
        ..spec(
            &["tell"],
            "Send the user a message in this thread",
            &[
                pos("message", Kind::Text, "The message, in Markdown (`-` reads standard input)."),
                arg("thread", Kind::Thread, "The thread; default: the one this runs in.").default("self"),
            ],
        )
    },
    Spec {
        details: "Stores the files with the thread and shows them as a row the user opens or saves them from \
                  (screenshots, reports, exports). Up to 20 files of at most 50 MB each.",
        tool: write("send_attachments", "Send the user files"),
        examples: &["orbit attach shot.png report.pdf --title \"Before and after\""],
        ..spec(
            &["attach"],
            "Send the user files in this thread",
            &[
                Arg { positional: true, required: true, ..arg("files", Kind::Text, "The files, separated by spaces or new lines.") },
                arg("title", Kind::Str, "What the files are."),
                arg("thread", Kind::Thread, "The thread; default: the one this runs in.").default("self"),
            ],
        )
    },
    Spec {
        details: "Shows a page you wrote (a chart, a diagram, a mock-up, a table) as a visual reply the user opens \
                  beside the thread. It runs sandboxed: no network access and nothing from the host. At most 5 MB.",
        tool: write("render_html", "Show the user a page"),
        examples: &["orbit render chart.html --title \"Load by hour\"", "cat page.html | orbit render - --title Preview"],
        ..spec(
            &["render"],
            "Show the user an HTML page as a visual reply",
            &[
                pos("html", Kind::Text, "The page's HTML, or a file holding it (`-` reads standard input)."),
                arg("title", Kind::Str, "The page's title."),
                arg("thread", Kind::Thread, "The thread; default: the one this runs in.").default("self"),
            ],
        )
    },
    Spec {
        details: "Asks the user, in the thread, for a value you must not see written in the conversation (an API \
                  key, a password). Waits for the answer and returns the value, or fails when the user declines. The \
                  value is never kept in the thread; the user may save it to the keychain for the next request of \
                  the same name. Use it in a command at once rather than writing it to a file.",
        tool: write("request_secret", "Ask the user for a secret"),
        examples: &["orbit secret STRIPE_TEST_KEY --why \"To run the payment tests\""],
        ..spec(
            &["secret"],
            "Ask the user for a secret value",
            &[
                pos("name", Kind::Str, "What the value is called, like an environment variable (`STRIPE_TEST_KEY`)."),
                arg("why", Kind::Str, "What you need it for, shown to the user."),
                arg("thread", Kind::Thread, "The thread; default: the one this runs in.").default("self"),
                TIMEOUT,
            ],
        )
    },
    Spec {
        details: "Asks the user to link another machine running Orbit, so this thread's agents can start, message and \
                  wait on threads there with `--host <name>`. Waits for the user, and returns the machine's name, or \
                  fails when the user declines.",
        tool: write("request_link", "Ask the user to link a machine"),
        examples: &["orbit link-machine --machine studio --why \"Run the GPU tests there\""],
        ..spec(
            &["link-machine"],
            "Ask the user to link another machine",
            &[
                arg("machine", Kind::Str, "The machine you want, by name; default: the user chooses."),
                arg("why", Kind::Str, "What you need it for, shown to the user."),
                arg("thread", Kind::Thread, "The thread; default: the one this runs in.").default("self"),
                TIMEOUT,
            ],
        )
    },
    Spec {
        details: "In the thread's preview in the Orbit window, in a tab that is the agent's (marked in the tab strip; \
                  made if there is none). Addresses as the address field takes them: `localhost:3000`, `3000`, a URL. \
                  Waits for the page to load and returns its title and address.",
        tool: write("browser_open", "Open a page in the preview"),
        examples: &["orbit browser open localhost:5173", "orbit browser open https://example.com --thread latest"],
        ..spec(&["browser", "open"], "Open a page in the thread's preview", &[pos("url", Kind::Str, "The address."), BROWSER_THREAD])
    },
    Spec {
        details: "A screenshot of the agent's tab (an image for MCP clients), its title and address, its visible text \
                  (cut at 8,000 characters) and the elements you can act on, each with a selector. Needs the Chrome engine.",
        tool: read("browser_snapshot", "Look at the preview"),
        examples: &["orbit browser snapshot --json"],
        ..spec(&["browser", "snapshot"], "Look at the page in the agent's tab", &[BROWSER_THREAD])
    },
    Spec {
        details: "On an element (a CSS selector from browser_snapshot) or at a point in CSS pixels. The preview draws \
                  the pointer where it clicks. Needs the Chrome engine.",
        tool: write("browser_click", "Click in the preview"),
        examples: &["orbit browser click --selector '#submit'", "orbit browser click --x 120 --y 48"],
        ..spec(
            &["browser", "click"],
            "Click in the agent's tab",
            &[
                arg("selector", Kind::Str, "A CSS selector of the element to click."),
                arg("x", Kind::Int, "Where to click, from the page's left, in CSS pixels."),
                arg("y", Kind::Int, "Where to click, from the page's top, in CSS pixels."),
                BROWSER_THREAD,
            ],
        )
    },
    Spec {
        details: "Into the element a selector names (focused first), or the focused one. Needs the Chrome engine.",
        tool: write("browser_type", "Type in the preview"),
        examples: &["orbit browser type 'hello' --selector 'input[name=q]'"],
        ..spec(
            &["browser", "type"],
            "Type text in the agent's tab",
            &[pos("text", Kind::Str, "The text."), arg("selector", Kind::Str, "A CSS selector of the field."), BROWSER_THREAD],
        )
    },
    Spec {
        details: "Enter, Tab, Escape, Backspace, Delete, the arrows, Home, End, PageUp or PageDown. Needs the Chrome engine.",
        tool: write("browser_press", "Press a key in the preview"),
        examples: &["orbit browser press Enter"],
        ..spec(&["browser", "press"], "Press a key in the agent's tab", &[pos("key", Kind::Str, "The key."), BROWSER_THREAD])
    },
    Spec {
        details: "A JavaScript expression in the page (promises are awaited); returns its value as JSON. Needs the Chrome engine.",
        tool: write("browser_eval", "Run script in the preview"),
        examples: &["orbit browser eval 'document.title'"],
        ..spec(&["browser", "eval"], "Run JavaScript in the agent's tab", &[pos("expression", Kind::Str, "The expression."), BROWSER_THREAD])
    },
    Spec {
        details: "Every tab of the thread's preview: its address, title and whether it is the agent's.",
        tool: read("browser_tabs", "List the preview's tabs"),
        examples: &["orbit browser tabs"],
        ..spec(&["browser", "tabs"], "List the thread's preview tabs", &[BROWSER_THREAD])
    },
    Spec {
        details: "Proposes moving this thread to a linked machine: the user sees a confirm card. When they agree, end \
                  your turn: the conversation, unpushed commits, uncommitted edits and new files then go there, and \
                  the thread continues on that machine. Fails when the user declines.",
        tool: write("continue_elsewhere", "Propose continuing on another machine"),
        examples: &["orbit continue-elsewhere --machine studio --why \"The GPU tests need its card\""],
        ..spec(
            &["continue-elsewhere"],
            "Propose continuing this thread on a linked machine",
            &[
                Arg { required: true, ..arg("machine", Kind::Str, "The linked machine's name.") },
                arg("why", Kind::Str, "Why, shown to the user."),
                arg("thread", Kind::Thread, "The thread; default: the one this runs in.").default("self"),
                TIMEOUT,
            ],
        )
    },
    Spec {
        details: "Moves a thread to a linked machine now: its conversation (as a handoff), unpushed commits, \
                  uncommitted edits and new files. It continues there on a worktree of the same repository; this \
                  thread settles with a note saying where it went. Not while it works.",
        tool: Some(Tool { name: "move_thread", title: "Continue a thread on another machine", read_only: false, destructive: true, idempotent: false }),
        examples: &["orbit move thr_1a2b --to studio"],
        ..spec(
            &["move"],
            "Continue a thread on a linked machine",
            &[
                pos("thread", Kind::Thread, "The thread."),
                Arg { required: true, ..arg("to", Kind::Str, "The linked machine's name (see `orbit linked`).") },
            ],
        )
    },
    Spec {
        details: "The machines linked to this host: other Orbit hosts it can hand work to (`--host <name>`, workflow \
                  steps with host = \"<name>\", `orbit move`).",
        tool: read("linked_machines", "Linked machines"),
        ..spec(&["linked"], "List linked machines", &[])
    },
];

const BROWSER_THREAD: Arg =
    arg("thread", Kind::Str, "The thread's id; default: the one this runs in, else the one on screen.").short('t');

/// The spec for a command path, e.g. `["terminal", "run"]`.
pub fn find(path: &[&str]) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.path == path)
}

pub fn tool(name: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.tool.as_ref().is_some_and(|t| t.name == name))
}

/// Process exit codes, documented in `orbit help --json` and docs/CLI.md.
pub mod exit {
    pub const OK: i32 = 0;
    pub const ERROR: i32 = 1;
    pub const USAGE: i32 = 2;
    pub const UNAVAILABLE: i32 = 3;
    pub const NOT_FOUND: i32 = 4;
    pub const TIMEOUT: i32 = 5;
    pub const NEEDS_YOU: i32 = 6;
    pub const FAILED: i32 = 7;
    pub const IDLE: i32 = 8;

    pub const ALL: &[(i32, &str, &str)] = &[
        (OK, "ok", "Success; for `wait`, the awaited state was reached."),
        (ERROR, "error", "The engine refused or failed the command."),
        (USAGE, "usage", "Bad arguments."),
        (UNAVAILABLE, "unavailable", "No running Orbit engine, or it could not be reached or refused the token."),
        (NOT_FOUND, "not_found", "No thread, project, request or terminal matches, or more than one does."),
        (TIMEOUT, "timeout", "`wait` (or --wait) gave up after --timeout."),
        (NEEDS_YOU, "needs_you", "`wait` stopped because a thread needs an approval or answer."),
        (FAILED, "failed", "`wait` stopped because a thread failed or hit its rate limit."),
        (IDLE, "idle", "`wait --until needs-you` stopped because a thread finished without needing you."),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_are_consistent() {
        let mut tools = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for spec in SPECS {
            assert!(names.insert(spec.name()), "duplicate command {}", spec.name());
            if let Some(tool) = &spec.tool {
                assert!(tools.insert(tool.name), "duplicate tool {}", tool.name);
                assert!(spec.connects);
            }
            let mut args = std::collections::HashSet::new();
            let mut optional_positional = false;
            for arg in spec.args {
                assert!(args.insert(arg.name), "{}: duplicate argument {}", spec.name(), arg.name);
                assert!(!GLOBAL.iter().any(|g| g.name == arg.name), "{}: {} shadows a global", spec.name(), arg.name);
                if arg.positional {
                    assert!(!(optional_positional && arg.required), "{}: required after optional", spec.name());
                    optional_positional |= !arg.required;
                }
                if let (Some(default), Kind::Choice(choices)) = (arg.default, arg.kind) {
                    assert!(choices.contains(&default), "{}: default {default} not a choice", spec.name());
                }
            }
            assert!(!spec.about.ends_with('.'), "{}: about is a phrase", spec.name());
        }
    }

    #[test]
    fn automation_recipes_match_the_engine() {
        let engine: Vec<&str> = orbit_core::automations::recipes::RECIPES.iter().map(|r| r.id).collect();
        assert_eq!(RECIPES, engine.as_slice());
    }

    #[test]
    fn plugin_commands_are_complete_and_never_install_from_mcp() {
        let names: Vec<&str> = SPECS.iter().filter(|s| s.path.first() == Some(&"plugin")).map(|s| s.path[1]).collect();
        for name in ["new", "validate", "install", "list", "enable", "disable", "remove", "logs", "dev"] {
            assert!(names.contains(&name), "plugin {name}");
        }
        for spec in SPECS.iter().filter(|s| s.path.first() == Some(&"plugin")) {
            assert_eq!(spec.tool.is_some(), matches!(spec.path[1], "list" | "logs"), "{}: only reading is a tool", spec.name());
            assert_eq!(spec.connects, !matches!(spec.path[1], "new" | "validate" | "pack"), "{}", spec.name());
        }
    }

    #[test]
    fn agents_have_pull_request_and_issue_tools() {
        let tools = [
            ("create_pull_request", false),
            ("update_pull_request", false),
            ("respond_to_review", false),
            ("submit_review", false),
            ("merge_pull_request", false),
            ("ci_logs", true),
            ("ci_rerun", false),
            ("list_issues", true),
            ("get_issue", true),
            ("create_issue", false),
            ("comment_on_issue", false),
            ("set_issue_state", false),
            ("link_issue", false),
            ("unlink_issue", false),
            ("list_thread_issues", true),
        ];
        for (name, read_only) in tools {
            let spec = SPECS.iter().find(|s| s.tool.as_ref().is_some_and(|t| t.name == name)).unwrap_or_else(|| panic!("no {name} tool"));
            assert_eq!(spec.tool.as_ref().unwrap().read_only, read_only, "{name}");
        }
        assert!(find(&["pr", "create"]).unwrap().arg("draft").is_some());
        assert!(find(&["pr", "merge"]).unwrap().arg("head").is_some());
    }

    #[test]
    fn every_automation_command_is_an_mcp_tool() {
        let commands: Vec<&Spec> = SPECS.iter().filter(|s| s.path.first() == Some(&"automation")).collect();
        let names: Vec<&str> = commands.iter().map(|s| s.path[1]).collect();
        assert_eq!(names, ["list", "show", "create", "run", "pause", "resume", "delete", "history", "deliveries", "delivery", "rotate-hook"]);
        for spec in commands {
            let tool = spec.tool.as_ref().unwrap_or_else(|| panic!("{} has no tool", spec.name()));
            assert_eq!(tool.read_only, matches!(spec.path[1], "list" | "show" | "history" | "deliveries" | "delivery"), "{}", spec.name());
            assert_eq!(tool.destructive, spec.path[1] == "delete");
        }
        let create = find(&["automation", "create"]).unwrap();
        for name in ["cron", "rule", "every", "on", "recipe", "target", "open-pr", "only-if-changed", "check", "max-per-day"] {
            assert!(create.arg(name).is_some(), "create --{name}");
        }
    }
}
