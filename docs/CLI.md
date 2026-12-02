# The `orbit` command line and MCP server

`orbit` drives a running Orbit (the desktop app or `orbitd`) from a shell,
scripts and agents. `orbit mcp` serves the same operations as MCP tools, so
an agent inside an Orbit thread can start helper threads in their own
worktrees, message them, wait for them and read their results.

The desktop app's binary is `orbit-desktop`; `orbit` is the CLI.

## Connecting

Every engine also listens on a random loopback port with a fresh token and
writes `<data>/endpoint.json`:

```json
{"url":"ws://127.0.0.1:53817/","token":"…","pid":4242,"version":"0.1.0","kind":"desktop","protocol":2}
```

* The file is owner-only (0600 on Unix; on Windows it inherits the per-user
  profile folder's ACL), removed on a clean exit, and ignored when its pid is
  gone. The token is never put in an agent's environment.
* The listener costs nothing while idle: one thread parked in `accept`.
* `orbit` looks in `--data`, else `ORBIT_DATA`, else the platform folder
  (`%APPDATA%\Orbit`, `~/Library/Application Support/Orbit`,
  `~/.local/share/Orbit`). `--host`/`--token` (or `ORBIT_HOST`/`ORBIT_TOKEN`)
  name another engine instead, such as a remote `orbitd`.
* Agents started by Orbit get `ORBIT_THREAD` (their thread) and `ORBIT_DATA`.
* This is the engine's endpoint. The desktop app also keeps its
  single-instance hand-off (`app.endpoint`), which opens a folder or thread in
  the running window; `orbit open` uses that one, by running
  `orbit-desktop --thread <id>`, which hands over to the running app (or
  starts it) and exits.

Startup, measured on Windows 11 with a release build against a running
`orbitd`: first byte of `orbit threads` in 13.5 ms median from process
spawn, of which about 12 ms is creating the process itself (`orbit --version`
takes 12.0 ms); connecting, the snapshot and printing add about 1.5 ms. The
client avoids sockudo-ws's stream type, whose clock calibration costs up to
200 ms on first use (see `orbit-net/src/ws_lite.rs`).

## Commands

Run `orbit help <command>` for details and examples, `orbit help --json` for
a machine-readable description of every command, argument and exit code,
and `orbit agent-context` for a short guide written for agents.

| Command | What it does | MCP tool |
| --- | --- | --- |
| `status [thread]` | Engine, counts, providers; or one thread in detail | `status` |
| `projects`, `projects add <path>` | List or add projects | `list_projects`, `add_project` |
| `threads [--status S] [--needs-you] [--project P] [--parent T] [--all]` | List threads | `list_threads` |
| `new <prompt> [--project] [--worktree] [--provider] [--model] [--effort] [--mode] [--access] [--title] [--wait]` | Start a thread | `start_thread` |
| `send <thread> <message> [--steer] [--wait]` | Queue (or steer) a message | `send_message` |
| `wait <thread>… [--until finished\|idle\|needs-you] [--any] [--timeout]` | Block until threads stop | `wait` |
| `log <thread> [--limit] [--after] [--full] [--follow]`, `tail <thread> [--until]` | Read or stream a timeline | `read_thread` |
| `approve`, `deny [--reason]`, `answer <text>` | Resolve a pending request | `approve_request`, `deny_request`, `answer_question` |
| `stop [--force]`, `retry`, `new-session` | Control a turn or session | `stop_thread`, `retry_thread` |
| `settle [--undo]`, `snooze <for> \| --wake`, `archive [--undo]` | Triage | `settle_thread`, `archive_thread` |
| `diff <thread> [--turn N \| --last \| --since-turn N \| --base REF \| --uncommitted] [--stat]` | What changed | `get_diff` |
| `undo-turn <thread> [--turn N] [--redo]` | Restore files to before a turn, or undo that | |
| `merge <thread> [--into B] [--dry-run]` | Merge the thread's branch locally | `merge_thread` |
| `export <thread>` | A readable digest of the thread | `export_thread` |
| `files <query> [--thread \| --project]` | Find files in a workspace | `search_files` |
| `queue <thread> <item> --to N \| --now`, `draft <thread> --text T` | Composer queue and drafts | |
| `generate title\|commit\|pr\|custom <input>` | One-shot text from an agent | |
| `terminal run [--thread T \| --cwd D] [--detach] <command…>`, `terminal read <id>`, `terminal list` | Run commands in engine terminals | |
| `pr list\|show\|merge\|checkout\|fix-checks` | Pull requests on GitHub or GitLab | `list_pull_requests`, `get_pull_request` |
| `pr links\|link\|unlink\|watch` | A thread's linked pull requests and issues; watching one wakes the agent when it needs it | `list_thread_links`, `link_pull_request`, `unlink_pull_request`, `watch_pull_request` |
| `issue list\|show\|start` | Issues on GitHub, GitLab, Linear or Jira; start a thread from one | `list_issues`, `get_issue` |
| `ship [thread]` | Where a thread's work stands (uncommitted → merged) | `ship_status` |
| `automation list\|show\|create\|run\|pause\|resume\|delete\|history` | Scheduled and event-triggered agent runs (see `orbit help automation create`) | `list_automations`, `get_automation`, `create_automation`, `run_automation`, `pause_automation`, `resume_automation`, `delete_automation`, `automation_history` |
| `search <query>` | Full-text search across threads | `search` |
| `bot status`, `bot pair <code> [--reject]`, `bot unpair <platform> <user>`, `bot allow <platform> <user> [--name N]` | Chat bots: connections, and who may drive Orbit from Telegram, Slack or Discord (see [BOTS.md](BOTS.md)). Pairing is refused inside an agent's thread | |
| `pair [--no-wait]` | Pair another device with this computer: a pairing link and its QR code from Settings › Hosts › Share this computer (which must be on), for one device, for ten minutes; then, in a terminal, asks to allow the device once both screens show the same six digits. Refused inside an agent's thread | |
| `team start <prompt> [--here] [--max-workers N] [--max-failures N] [--max-cost $]` | Start a thread as a team's architect | |
| `team spawn <brief> [--title] [--depends-on w1,w2] [--scope paths] [--provider] [--model]` | Spawn a worker on your team | `team_spawn_worker` |
| `team message <to> <text> [--kind] [--urgent]` | Mail a teammate, delivered between its turns | `team_message` |
| `team note <text>`, `team notes [--limit]` | The team's notes board | `team_post_note`, `team_read_notes` |
| `team status` | Workers, why they wait, the circuit breaker | `team_status` |
| `team merge <worker> [--dry-run]` | Merge a finished worker into the architect's branch | `team_merge_worker` |
| `race <prompt> [-n N] [--provider a,b] [--model a,b] [--test cmd] [--judge] [--base B]` | Race one prompt across candidates | |
| `usage`, `usage refresh [account]` | Plan limits per account: windows, resets, pace and run-out time, top threads | `usage_limits`, `refresh_usage_limits` |
| `usage stats [--since 7d \| --all] [--by model\|account\|project\|thread\|day] [--project] [--account]` | Tokens and cost of finished turns | `usage_stats` |
| `usage export [--since \| --all] [--project] [--account] [--out file]` | One CSV row per turn | |
| `usage failover <thread> <account>`, `usage policy [ask\|auto\|never] [--alerts on\|off]`, `usage pin <account\|none> --project P \| --automation A` | Move a rate-limited thread to another account; set the failover policy; pin a project or automation to an account | `usage_failover`, `usage_policy` |
| `plugin new <id> [--name] [--dir]`, `plugin validate [path]`, `plugin pack [path] [--out file]` | Start, check (unknown keys, contrast, panels, module; prints the content hash) and pack a plugin folder, without an engine | |
| `plugin install <folder\|file\|url> [--commit C --hash H] [--catalog NAME] [--yes]`, `plugin dev [path] [--yes]` | Install or update a plugin (folders are packed and sent, so remote hosts work); load one in place, reloading on change. `--yes` grants what it asks for | |
| `plugin list`, `plugin enable <id> [--yes]`, `plugin disable <id>`, `plugin remove <id>`, `plugin logs [id] [--limit N]` | Installed plugins; turn on (and approve), off, uninstall; the audit log (see [PLUGINS.md](PLUGINS.md)) | `list_plugins`, `plugin_logs` |
| `theme show`, `theme set <name> [--for light\|dark\|both] [--scheme system\|light\|dark]`, `theme clear [--for …]` | The host's color scheme and themes, which every window connected to the host shows | |
| `policy check <file>`, `policy settings`, `policy show` | Check a managed policy file and list what one can manage (without an engine); show what the running engine applies (see [POLICY.md](POLICY.md)) | |
| `open [thread]` | Bring the desktop app forward (starting it if needed) and show the thread | |
| `agent-context`, `help [--json]`, `completions <shell>` | Self-description | |
| `mcp`, `mcp install [--client claude\|codex\|all] [--apply]` | MCP server and its registration | |

Thread selectors: a full id (`thr_…`), a unique part of an id or title,
`latest`, `self` (`ORBIT_THREAD`) or `parent`. Project selectors: id, name,
path, or `.`. Free text given as `-` is read from standard input.

## Output

Human text by default. With `--json`, one line on stdout:
`{"ok":true,"result":{…}}` or
`{"ok":false,"error":{"code":"not_found","exit":4,"message":"…","hint":"…"}}`.
`log --follow`/`tail` with `--json` print one JSON event per line.
Reading never marks a thread read for the user.

## Exit codes

| Code | Name | Meaning |
| --- | --- | --- |
| 0 | ok | Success; for `wait`, the awaited state was reached |
| 1 | error | The engine refused or failed the command |
| 2 | usage | Bad arguments |
| 3 | unavailable | No running engine, or it couldn't be reached or refused the token |
| 4 | not_found | No (or more than one) thread, project, request or terminal matches |
| 5 | timeout | `wait` (or `--wait`) gave up |
| 6 | needs_you | `wait` stopped because a thread needs an approval or answer |
| 7 | failed | `wait` stopped because a thread failed or hit its rate limit |
| 8 | idle | `wait --until needs-you` stopped because a thread finished without asking |

`terminal run` exits with the command's own exit code.

## MCP

`orbit mcp` speaks MCP (JSON-RPC 2.0, newline-delimited stdio; protocol
2025-11-25, 2025-06-18, 2025-03-26 and 2024-11-05) with the tools above,
generated from the same specs as the CLI. Tool calls run concurrently, so a
long `wait` never blocks a `list_threads`. Results are returned as
`structuredContent` and as JSON text.

Inside an Orbit thread (`ORBIT_THREAD`, or `ORBIT_PARENT_THREAD` to
override) the server acts for that thread:

* threads it starts are linked to it as their parent, default to its
  project and agent settings, and never get more access than it has;
* it may message its descendants and ancestors, stop, settle, archive,
  deny or answer only its descendants, and approve their requests only if
  it has full access itself.

Register it with `orbit mcp install` (prints the `claude mcp add` command and
the `~/.codex/config.toml` table) or `orbit mcp install --apply` (runs and
writes them).

## Teams

`orbit team start` starts a thread as a team's architect. Team members'
sessions get `orbit mcp` as an MCP server for that session only (Claude Code
through `--mcp-config` with a file in `<data>/teams/mcp/`, Codex through `-c
mcp_servers.orbit.*` overrides, ACP agents through `mcpServers` when the
session opens, OpenCode through `OPENCODE_CONFIG_CONTENT`); the user's own
agent configuration is never written. Pi has no MCP: its members use the
`orbit team …` commands, which act as the thread they run in. `--as <thread>`
acts as a member from a plain shell.

Workers start in their own worktrees off the architect's branch, when the
workers they depend on are done, a slot is free (4 per team by default, 8
across Orbit) and no working teammate is editing their scope. Mail is stored
in the team's record and delivered as one structured message at the
recipient's next turn boundary; `--urgent` steers a working member at most
once a minute. A finished worker's summary reaches its parent as mail. Failed
workers or spend past `--max-cost` pause spawning until the user resumes it.
Teams and races are kept in `<data>/teams/` (one file each, schema 1), not in
the meta log.

## Usage and limits

`orbit usage` shows each account's plan windows (Claude Code's five-hour and
weekly windows, Codex's), when they reset, the recent pace and when the
window runs out at that pace. Readings come from running sessions and from
the agents' own usage endpoints: Claude's OAuth usage endpoint with the token
Claude Code saved (read-only; Orbit never refreshes it) and Codex's
`account/rateLimits/read`. Endpoints are only read while an Orbit window was
in front recently, or on `orbit usage refresh`.

`orbit usage stats` and `export` read the usage ledger (`<data>/usage.log`,
one record per finished turn, backfilled once from the timelines). Cost is
what the agents report. The failover policy, alerts and pins live in
`<data>/usage.bin`, outside the logged settings.

## Links

`orbit-desktop <link>` (or a second launch with one, which hands it to the
running window) opens these. A release build registers `orbit://` with the
OS, so the links open from a browser or a pull request comment too.

| Link | Opens |
| --- | --- |
| `orbit://thread/<id>` | That thread (the palette's Copy thread link). Pasted into a composer, it becomes a thread chip. |
| `orbit://thread/<id>?prompt=…` | That thread, its composer filled in; asks before replacing a draft there |
| `orbit://pair?host=…&code=…` | Add host, filled in (Settings › Hosts › Share) |
| `orbit://new?prompt=…[&project=…][&repo=…][&agent=…][&model=…][&pr=…]` | A prompt link: Home (or the pull request's thread), its composer filled in |

A prompt link never sends and never changes the access level: it only fills
Home's composer for you to read and send. The palette's **Copy prompt link**
makes one from the open composer's draft (**with project and model** adds
the open project's name, the agent instance and the model; a project's own
submenu adds that project), and every sent message has **Copy prompt link**
under it. By hand, percent-encode the values:

```text
orbit://new?prompt=Fix%20the%20failing%20test
orbit://new?project=storefront&agent=claude&model=opus&prompt=Review%20the%20checkout%20flow
```

| Parameter | Meaning |
| --- | --- |
| `prompt` | The draft, up to 16,000 characters. Required unless `pr` is set. |
| `project` | A project's name (any case), folder (`~/` allowed) or folder name. Without it, Home's current project stays. |
| `repo` | A hosted repository (`owner/name` or its address): the project that is a clone of it, the one used most lately. When none is, Orbit offers to clone it or to go on without a project. |
| `agent` (or `provider`) | A provider instance id (`claude-work`), a runtime (`claude`, `codex`) or an agent's name. |
| `model` | A model's id or name for that agent (else for the project's usual agent). |
| `pr` | A pull request (`owner/name/123` or its address): the thread already working on it, or, once you confirm, a checkout of its branch in a new worktree. |

What the link names but this Orbit doesn't have is said in a notice. An
unknown agent or model leaves the usual one; an unknown project leaves the
draft without a project (a scratch folder) until you pick one, rather than
in whichever project happened to be open. Invisible characters
(zero-width spaces, direction marks, tag characters) are taken out of the
prompt, with a notice; a prompt with nothing visible isn't opened.

## Design

* `crates/orbit-cli/src/spec.rs` holds the command specs; `args.rs` builds the
  clap parser and MCP input schemas from them; `help.rs` generates help,
  completions and the agent guide; `exec.rs` runs commands.
* Waiting and streaming are client-side, from the event stream: the engine
  keeps no per-client state. A state must hold for 200 ms before `wait`
  believes it, so a turn ending and a queued message starting are never taken
  for the end.
* Engine additions (`crates/orbit-core/src/engine/cli.rs`): `StartThread`,
  `ReadTimeline`, `RunInTerminal`, `ReadTerminal` and `ListTerminals`. A
  command terminal answers ConPTY's start-up cursor query itself, since no
  screen is attached to it.
* The CLI depends on `orbit-net` without its `engine` feature, so it never
  links the engine.
