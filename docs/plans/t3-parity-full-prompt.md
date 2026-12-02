# Prompt: full parity with T3 Code, every row, plus native iOS and Android apps

Hand this whole file to a coding agent in the Orbit repo. Use multi-agent orchestration ("use a workflow"). WP0 runs first and alone. After it, the desktop packages (WP1–WP14) and the mobile track (M0–M7) run in parallel, each in its own worktree.

This prompt follows [t3-parity-prompt.md](t3-parity-prompt.md), whose results are in [t3-parity-report.md](t3-parity-report.md). That round closed every P0 row and 198 of the 200 P1 rows. This round closes **everything else**: every row in `docs/PARITY.md` that is Missing, Partial or N/A. That is 243 Missing, 66 Partial and 13 N/A rows, counted on 2026-11-30. It also builds the mobile apps natively.

---

## Your job

Orbit is a native Rust/GPUI (gpui-kit) desktop app for running coding agents. T3 Code (pingdotgg/t3code: Electron and React, with an Expo mobile app) is the main competitor.

1. Bring every Missing and Partial row in `docs/PARITY.md` to **Done**. The only exception is a row on the "deliberately different" list below. Such a row ends with a written reason, never silently.
2. Turn every N/A row into an Orbit-native equivalent. N/A rows are tied to T3's hosted cloud or to the mobile app. Each one gets a self-hostable or peer-to-peer equivalent, or a written "deliberately different" reason.
3. Build **native mobile apps** with [Native Shell](https://nsh.dev) (NSH): one Rust app for iOS, iPadOS and Android, drawn with each platform's own views (UIKit, Android views). Don't use React Native, Flutter, Kotlin Multiplatform UI or a web view. The app links the Rust client core directly (see "Mobile track"). (Decided 2026-12-02, replacing SwiftUI + Jetpack Compose over UniFFI, then BoltFFI.)
4. Don't regress anything on the "Keep" list at the end.

### Ground rules

- **Read first:** `docs/DESIGN.md`, `docs/PARITY.md` (its path prefixes are at the top), `docs/research/t3code.md` (§1 is the inventory and §5 the known bugs), `docs/research/t3code-settings.md`, `docs/STATUS.md`, `docs/REMOTE.md`, `docs/HOST.md`, `docs/BENCHMARKS.md` and `docs/plans/t3-parity-report.md`. Load the `gpui-kit` and `gpui-kit-design-guides` skills before any desktop UI work, and follow the Coding Guides and Design Guides.
- **T3 source, for reference only:** `git clone --depth 1 https://github.com/pingdotgg/t3code` into a scratch directory. Read it, but never copy its code verbatim and never run its scripts. The web UI is in `apps/web/src/components/`, the server in `apps/server/src/`, the mobile app in `apps/mobile/` (native modules in `apps/mobile/modules/*`) and the user docs in `docs/user/`. Each PARITY row names its T3 file.
- **Engine first, then UI.** New behaviour goes into `orbit-core` behind a `Command`/`Event` in `orbit-proto`, with engine tests in `crates/orbit-core/src/engine/tests/`. The desktop UI and the mobile core then call it. Bump `PROTOCOL_VERSION` once per merged package that changes the protocol. Keep logged layouts decodable: add a `legacy::vN` reader when a logged type changes shape, and extend the packing-class tests.
- **Each change ships with tests.** Engine behaviour gets engine tests. Provider parsing gets replay fixtures in `crates/orbit-core/tests/fixtures/`. Forge and host integrations get fake-CLI tests in the style of `crates/orbitd/tests/remote.rs`. UI logic gets unit tests where the gpui-kit test guide allows them. Mobile gets headless NSH UI tests (`cargo test` with `nsh_testing`, `nsh test` on simulators and emulators), plus Rust tests for the shared core.
- **Verify in the running app.** Use the `run` skill, the debug routes and the fixture builder (`cargo run -p orbit-core --example seed`). Take a screenshot of every desktop UI change in light and dark. For mobile, run the iOS Simulator and an Android emulator, and screenshot every screen in light and dark, on a phone and a tablet.
- **Performance budgets** stay as in `docs/BENCHMARKS.md`. Re-run the benchmarks after WP3 (timeline), WP2 (sidebar) and WP12 (settings). Mobile budgets: cold start under 1 s to a cached thread list on a mid-range device; a 3,000-item thread scrolls at 60 fps; memory under 150 MB with a 200k-line diff open. T3 #14649 runs out of memory on Android here, and T3 #10847 freezes on long threads.
- **Checks:** `cargo test --workspace` and `cargo clippy --workspace --all-targets` (no warnings) on Linux, macOS and Windows, because CI runs all three. Code under `#[cfg(windows)]` or `#[cfg(target_os = "macos")]` must compile on its platform: watch for inherent gpui methods shadowing trait methods (call them as `HasWindowHandle::window_handle(window)`). Run `scripts/parity-summary.sh --check`.
- **Commits:** one commit per coherent change, in the repo's message style ("Area: what changed, in plain words"). Don't push.
- **When you finish a package:** update its rows in `docs/PARITY.md` with evidence (file and symbol) in the location column, and re-run `scripts/parity-summary.sh`.

### Deliberately different (don't build these; write the reason in the row)

- **Product telemetry** to a hosted service (`ingest.t3.codes`, relay traces): Orbit sends none, and this is a selling point (T3 #4123). User-configured OTLP export *is* in scope (WP13).
- **"Send feedback to the T3 team"** cards and agent feedback modes: Orbit's equivalent is "Copy diagnostics". Write the reason in the row.
- **T3 Connect accounts and the hosted relay's free tier:** replaced by peer-to-peer pairing plus an optional self-hostable relay (M5). There are no Orbit accounts.
- **"Sent by T3 Code" marker:** build it as "Sent by Orbit" (automations, schedules, bots) under the message author label work in WP3.
- **Cursor Origin, GitCafe, TanStack Source:** build them only if they have a public CLI or API today. Otherwise write that down.
- **Fast APFS checkout (macOS Labs):** build it with `clonefile(2)` behind a Labs toggle, but only if the worktree benchmark shows a gain over 20%.

---

## WP0: Truth first (sequential, before everything else)

1. **Re-audit every non-Done row against the code.** The rows were last checked on 2026-11-30, and batch 5 has landed since. For example, the two-letter monogram fallback for project icons is marked Missing but landed in `3edbf53`. Flip what is done, and correct the notes on what is partial.
2. **Split the three Mobile rows** into one row per mobile feature: pairing, thread list, timeline, composer, voice, diffs and review, terminal, files, PRs and issues, triage, workflows, usage, devices, preview, themes, push, Live Activities, widgets, and hardware keyboard. Take them from T3's `apps/mobile` and `docs/research/t3code.md` §Mobile. Give each a priority. Status starts as Missing.
3. **Re-label the N/A rows** with their Orbit-native target (see each package below), so the summary counts them as work.
4. Recompute the Summary with `scripts/parity-summary.sh`. Commit. Every other package starts from this commit.

---

## Desktop and engine packages

Each bullet is one or more PARITY rows, grouped by package. The row text in `docs/PARITY.md` is the spec: read the T3 file it names before you build.

### WP1: Projects, adding and settings

- **Model:**
  - Group projects by repository identity (repository / repository path / separate), so worktrees and clones of one repo fold under one project.
  - A per-checkout grouping override.
- **Checked-in project file:** an `orbit.toml` extension holding icon, workspace mode, submodules, `ignoreRepositories`, `worktreeLayout`, sparse patterns and scripts. See `docs/orbit-toml.md`.
  - Settings resolve in this order: project, environment (host), checked-in file, default.
  - Rescan tracked folders every 30 s, or with a file watcher where one is available.
- **Adding:**
  - Type a path with autocomplete (a palette browse mode); a relative path resolves against the active project.
  - New project with `git init --initial-branch` under a base folder; "Create & Clone" of a private repo created on the host.
  - Clone from a URL, from `owner/name` or from a provider picker, with a destination confirmation.
  - A clone progress toast with Cancel / Retry / Remove, and stall detection after 20 s.
  - Unarchive from the palette.
  - Add a project to another host: clone there and copy up to 200 ignored files.
  - Reject files dropped on the sidebar, with guidance.
  - Import review: pre-checked candidates, Select all / none, clones grouped, 200 messages per conversation.
  - A native fork of imported Claude sessions.
  - Import T3 Code's own threads from `statev2.sqlite`, read-only, with a fixture.
- **Settings, icons, archive:**
  - Remove one checkout, or the project on every host.
  - The scope sentence ("Applying settings for {project} on {host}", Mixed, Reset all).
  - Icon override (Lucide, emoji, monogram, custom image) and icon auto-detection (favicon candidates, `<link rel=icon>`).
  - Archive a project.
  - Multi-repo projects (repos one or two levels down).
  - Track up to 128 extra folders, with suggestions from `.code-workspace`.
  - Repository list states (Git repository / Folder / Missing).
  - Auto-pull the default branch when it is clean and has no local commits.
  - Manual project order with a reorder UI, kept in the host record (T3 #27062 broke this).
- **Scripts:**
  - Run on settle / stop on settle; a preview URL per script, auto-opened.
  - Import scripts from the checked-in file.
  - An environment-level default script list with per-project override and reset.
  - Per-script keybindings (`script.<id>.run`).
  - Refuse scripts for a worktree that an agent requested below Full access.
  - Run the teardown script on worktree removal (it is library-only today).

### WP2: Threads, worktrees and sidebar

- **Drafts:**
  - "Unsent draft" rows in the sidebar.
  - Discard with Undo, restoring text and attachments.
  - A draft menu (copy path / branch, project settings, discard).
  - Scratch threads hide the branch, diff and worktree controls; scratch folders get listed and cleaned up.
  - "Turn into project", which also moves sibling threads.
  - A `?prompt=` thread link fills that composer and asks before replacing a draft.
  - A pasted thread link becomes a chip.
  - Prompt links carry repo, provider, model and PR, and never auto-send; copy one per message.
  - Copy thread reference (`mod+shift+c`, the PR URL when one is open).
- **Multi-model fan-out:** one thread and one worktree per selected model, with a comparison view of their diffs.
- **Titles and forks:**
  - Regenerate titles, one or in bulk; inline rename with F2 or double-click.
  - Title instructions per host or project; issue and PR refs in titles become links.
  - Attachment-only fallbacks ("Attached image", "File: {name}").
  - Fork strategies: native fork, and a portable context handoff for providers without one. Fork while the source is running. Merge a fork back into its parent.
  - Link a side chat into the parent ("Add to chat", @-mention).
  - Open subagent, side and linked threads in a side panel or the main view (a setting).
- **Lifecycle:**
  - Pinned threads in manual order; `mod+shift+p` pins and `mod+shift+s` settles.
  - Auto-settle after N inactive days (default 7, range 1–90), and on PR merge or optionally on close.
  - Auto-settle is blocked by running work, pending questions and background waits; a per-thread setting chooses "Follow settings" or "Never".
  - Settling closes idle terminals and runs on-settle scripts.
  - An offline settle is queued as "Waiting to sync".
  - Editable snooze presets; a past preset is hidden, and a stale pick is reported, not ignored.
  - Optional archive confirmation, and an Archived list with Unarchive and Delete.
  - After a delete, go to the newest active thread in the project.
  - Thread tags and "hide tagged threads", which also mutes their notifications. T3 never shipped a UI for this; Orbit does.
  - A linked-issues badge.
- **Worktrees:**
  - Shortcuts `mod+shift+x/g/l`; a worktree location setting with a UI.
  - A multi-repo worktree picker, remembered per project.
  - Approval of checked-in worktree commands (exact text, revoke, 10-minute timeout).
  - Branch naming: a static prefix, a model-chosen name or custom instructions.
  - Submodules mode and sparse patterns.
  - Fast APFS checkout (see "Deliberately different").
- **Sidebar:**
  - A host-stored manual order; sort-order settings.
  - Drag to reorder; drag across sections to pin, unpin, settle or wake, with a verb badge; drag-sweep a row action over a range of rows.
  - A click guard while rows move.
  - OS files dropped on a row attach to that thread's composer.
  - A multiline rows option; "Filter by {project}".
  - Status in the window title for screen readers.
  - Read-only connections disable mutating items (triage allowed).
  - `mod+1..9` with hold hints; reopen a closed view (`mod+shift+t`, a stack of 20).
  - Persist the shelf state; a closed project shows an urgency dot; seen and idle rows recede.
  - Persist the resizable width, clamped, with a reset.
- **Outside agents:**
  - A milestone event feed (the last 1,000) and webhook subscriptions.
  - The MCP server gets approval levels and revocable sign-ins.

### WP3: Timeline

- **Rendering:**
  - A visit watermark.
  - Long messages collapse ("Show full message").
  - An author label (You, Agent, Automation, Bot, guest).
  - Day-aware timestamps (locale, 12 h / 24 h, full-time tooltip).
  - Steer badges ("waiting to be read", "Steered the active turn", "promoted from queue") and "Cut off by a steer".
  - An "(empty response)" label.
- **Citations and code:**
  - Cite a selection into the composer (a quote chip with a comment that links back).
  - Run a code block in the terminal.
- **Markdown:**
  - Math (KaTeX-equivalent: render with a Rust TeX layout crate, or fall back to source with a toggle).
  - **Mermaid diagrams**, rendered natively: parse and lay out in Rust (evaluate `mermaid-rs`-style crates; otherwise build flowchart, sequence and class diagrams first), drawn in GPUI, with a "View source" toggle.
  - Toggling task lists, `<details>`, heading anchors.
  - Per-block RTL.
- **Links and media:**
  - Thread links as chips; a context menu on external links.
  - Link or unlink PR links from the thread.
  - Inline images, audio and a media gallery; an image and video viewer (zoom, previous / next, save, copy path).
  - Codex artifact templates ("Use template"); skill names rendered specially.
- **Work log:**
  - Images the agent viewed stay visible in a collapsed group.
  - A tool-call visibility setting (show all, hide successful, hide all, zen).
  - A subagent count replaces "Thinking" while waiting on children.
  - Superseded retry attempts fold.
  - Search results and tool-output images in the inspector.
  - Rows for: "New session" after `/clear`; context handoff (pending, strategy, summary); forks with links; "Created thread"; "Run interrupted"; compaction ("before → after tokens").
  - A parent bar on child threads ("{model} subagent: {status}", Open parent).
  - A background work panel (commands, monitors, subagents), and a background command monitor that wakes the agent when a command completes.
  - "Copy request for admin" on ChatGPT workspace limits.
  - A workflow opening block.
- **Cards and accessibility:**
  - A secret request card (masked, saved to the keyring, decline).
  - A link request card (pair a machine).
  - A screen-reader announcer (status, messages, everything).
  - A Compact / Keep chip when the Claude prompt cache has expired.

### WP4: Composer

- **Editor:** a rich-text Markdown editor that shows source markers at the caret, replacing the plain text area.
  - Block shortcuts (`- `, `1. `, `- [ ] `, `> `, `# `, `---`, a code fence with a language picker).
  - List continuation and nesting.
  - Code-block editing (auto-indent, Tab, Backspace unwraps).
  - A rich-text on/off setting; per-block text direction.
- **Mentions:**
  - `@` threads (the agent reads them on demand), `@` machines, and `@model` for delegation.
  - `#` PRs (newest first, number filter, debounced search).
  - Chips cut and paste between drafts, re-fetch on paste, and show dashed when unresolved. Every chip kind is a chip, including preview annotations, picked elements and citations.
- **Input:**
  - Paste as text (`mod+shift+v`).
  - Typing anywhere redirects into the composer.
  - Drag threads from the sidebar as context.
- **Commands:**
  - `/side` and `/btw` as aliases; Codex `/goal` and `/feedback`; ACP agents' own commands with input hints; `/usage-limits`.
  - Provider commands only at the start of a message; mid-turn commands wait for the turn to end.
- **Queue and sending:**
  - Queued: Move to front; steer the oldest queued (`mod+shift+enter`); edit the latest (`alt+up`).
  - Send in background / send and open a new thread from any thread, not only Home.
  - A prompt stash (`mod+s`, 20 entries with attachments).
  - A suggested next prompt as ghost text (Tab accepts), behind a setting.
- **Banners:** host update and auto-balance; fresh session and project clone.
- **Voice:** finish the remaining options: dictionaries, LLM cleanup and microphone priority. Check what is still partial against `orbit-voice`.

### WP5: Models, providers, modes and approvals

- **Drivers:**
  - A Muse Code driver.
  - Cursor through its SDK where it doesn't need Node, and otherwise through ACP, with the reason recorded.
  - ACP v2 with v1 fallback, and cancel semantics.
  - Flavour quirks for Grok, fx, Kiro and Antigravity, including Antigravity's managed install and sign-in.
- **Models:**
  - Model slug aliases.
  - Account switching inside one config dir.
  - The Claude auto-compact threshold and idle-compaction mode.
  - "Update all" providers.
  - Provider MCP sign-in (open the URL, paste the redirect, finish).
- **Picker:**
  - "New" badges; "Show more" for older models; an Unavailable state with "Set up {provider}".
  - A saved model that is no longer available stays, marked "(Unavailable)".
  - Picker keys (jump 1–9, previous / next provider).
  - A Fast / Ultrafast badge everywhere the model shows.
  - Custom model capabilities.
- **Modes:**
  - "Auto" mode (provider auto-review).
  - A managed policy caps the allowed modes.
  - `mod+shift+a`.
  - Per-provider mode fallbacks, with an explanation instead of hiding Plan.
  - An explanation when a Full-access thread still asks.
- **Plans and questions:**
  - A plan card menu (copy, download Markdown, save to the workspace).
  - Dismiss a question without answering; per-question attachments.
- **Agent-facing UI:**
  - MCP Apps rendered in chat, sandboxed in a preview-browser surface with no network by default.
  - HTML renders (`html_preview` / `html_render`).
  - Orbit MCP tools for agents: `send_to_user`, `send_attachments` and `request_secret`.

### WP6: Diff, checkpoints and terminal

- **Diff:**
  - Scope: one local commit (merge commits against the first parent); the scope is persisted per thread, and scroll position is restored per scope.
  - Multi-repo: one patch per repository and a repository picker.
  - The turn diff leaves out files brought in by pull, merge or rebase.
  - A hide-whitespace toggle.
  - Commit links open in the diff pane.
  - Settings › Diffs (default layout, ignore whitespace, collapsed files, proactive panels, open PRs in the app).
- **Checkpoints:**
  - Nested repositories are snapshotted as their own scopes.
  - A diff size limit with a `[truncated]` marker.
  - Multi-repo revert, all-or-nothing.
- **Terminal:**
  - Scrollback saved to disk and replayed after a restart (5,000 lines / 8 MiB).
  - Read-only observers with paste disabled.
  - A shell override wired from settings.
  - The tab label follows the foreground process.

### WP7: Git, hosts, PRs, issues and text generation

- **Git:**
  - **Pull**, automatic `git fetch` every 30 s (configurable, with back-off), and "start new worktrees from the remote by default".
  - Hints on disabled actions (behind upstream, no origin, detached HEAD).
  - A publish-repository wizard (provider, repo, visibility, protocol).
- **Hosts:**
  - GitHub App device-flow sign-in.
  - Forgejo/Gitea (`fj`, `tea`), Azure DevOps (`az devops`) and Bitbucket (token, or Atlassian email + API token).
  - Remove agent credits when merging.
  - PR routing across hosts (Read PRs / Read and act).
  - Rescan host detection with a list of what was found.
- **PRs:**
  - Saved views; quick actions on Shift, drag-to-close and stack badges.
  - A Summary tab (edit title and body, tick checkboxes).
  - An Activity tab (comments, reactions, resolve threads, reply).
  - Auto-merge, revert, approving fork workflows; request reviewers, labels and reactions.
  - Merge pinned to the loaded head commit ("Load new commits").
  - Merge stack / Rebase stack.
  - A review guide: the agent writes ordered stops in a temporary checkout.
- **Issues:**
  - The Issues page adds Azure DevOps and Forgejo, filters, paging and saved views.
  - Issue detail: comment, edit, labels, assignees, reactions and state.
  - Several Linear accounts, with a team bound per project.
  - Triage an issue (a project-less thread with a playbook and the app's own source).
- **Text generation:**
  - Branch names.
  - Backends: the coding agent, or OpenAI / Anthropic / OpenRouter / OpenAI-compatible endpoints (Ollama, LM Studio).
  - A per-task model picker with Test.
  - Writing style (repository conventions, Conventional Commits, custom; follow PR templates).

### WP8: Preview browser and SnapShot

- **Preview:**
  - Tabs and a search engine.
  - Find on page, zoom, device presets, colour-scheme emulation.
  - A floating mini-player, picture-in-picture and a pop-out window.
  - Agent browser automation (MCP tools, tab ownership, a cursor overlay).
  - A remote localhost tunnel and port forwarding (the mobile app needs this too; see M4).
  - Browser profiles, cookie import, passkeys.
  - Default browser on macOS.
  - The empty state can stop a dev server; ports are attributed to threads.
  - Screen recording with the cursor.
- **SnapShot:**
  - A global shortcut captures the foreground window into the draft.
  - The optional accessibility tree and app text.
  - Per-platform capture (macOS, Windows, and Wayland through the portal; X11).
  - Shortcut configuration with collision checks; sound, flash and animation toggles.
  - Pending captures survive a crash.

### WP9: Workflows and schedules

- **Durable scripted workflows:**
  - Journaled steps that resume after a restart, with hot reload.
  - Agent steps in hidden threads with typed returns; retry, pause and cancel cascade.
  - A Workflows page (Needs you / Running / All, run feed, editor, answer / resume / cancel).
  - A workflow CLI in `orbit-cli`.
  - Triggers: every, daily, webhook, new issues and PRs.
- **Schedules:**
  - One-off and webhook schedules.
  - "Fresh session in a thread" mode.
  - Webhook options: HMAC check, filters, `{{body.x}}` templates, dedupe, coalesce, a delivery log and token rotation.
  - Deliveries are held while the host is offline. This N/A row uses the self-hosted relay (M5); without a relay, deliveries are refused with a clear status.

### WP10: Remote, sharing and the background service

- **Encrypted transport (do this before M2 ships).** The share listener is plain WebSocket today (`docs/REMOTE.md`, "Threat model"), and phones roam on untrusted Wi-Fi.
  - Add a Noise XX handshake (the `snow` crate) over the WebSocket. The host's static key fingerprint goes into the pairing link and QR (`orbit://pair?host=…&code=…&key=…`), and the client pins it.
  - Keep the six-digit comparison.
  - Old desktop clients get a clear "update to connect" message.
- **Machines:**
  - Saved machines with ordered routes (LAN, Tailscale, VPN, SSH), re-probed when the network changes.
  - Tailscale HTTPS serve.
  - Load balancing across machines.
  - Linked environments: delegation between machines, read-only linked threads.
  - Secrets: 1Password via `op`, and secret references in credential fields.
  - "Require approval for new devices" is already how pairing works: mark the row Done with evidence.
- **Guest links:** share one thread with a browser guest. Serve a small read-and-reply web page from `orbitd`'s share listener over the encrypted transport, or through the relay (M5). The guest is limited to that one thread.
- **Devices panel:** iOS Simulator and Android Emulator streaming (macOS and Linux hosts).
- **Background service:** a real systemd user unit, launchd agent and Windows service, with install and uninstall from Settings and `orbit service`.

### WP11: Keybindings and palette

- **Bindings file:** defaults are backfilled on start, and the file is watched and applied live.
- **`when` clauses:** context keys; unknown identifiers are rejected, not treated as false (T3's typo bug).
- **Bindings to add:**
  - Project-script commands.
  - Back / forward (`mod+[`, `mod+]`).
  - Right-panel and thread-panel toggles; new tab and close tab.
  - Composer keys (stash, steer queued, edit queued, send in background, send and new thread).
  - Picker, host, effort, access, workspace, branch and previous-worktree keys.
  - Copy PR number; open the favourite editor.
  - Thread keys (copy reference, settle, pin, undo, jump 1–9).
  - Usage page keys (c / t / l, periods).
- **Settings › Keyboard:** edit `when`, Unassign. Finish whatever the row says is still partial.

### WP12: Settings, appearance and notifications

- **Scope:** a host / project scope picker with inheritance and a reset per row.
- **Managed policy:** admin JSON, locks and a CLI check.
- **New settings:**
  - Language and timestamp format.
  - Contrast, glass opacity and panel animation duration. The contrast slider was a product decision in the last round: reuse that decision.
  - Response streaming mode (per turn or per paragraph).
  - Background activity profile (balanced, performance, battery saver).
  - The storage cleanup policy (worktrees, logs, browser artifacts), plus Delete now and last-run stats.
  - New-project defaults (base directory, ghq layout, workspace mode, start from origin).
  - Labs toggles.
  - Usage settings (retention, price overrides, aliases, model filter).
  - Desktop settings (exposure mode, Tailscale serve, update channel, WSL backend and distro).
  - All confirmations (archive, delete, unpin, terminal close, quit).
  - HTML preview width.
- **Appearance:**
  - Host-published themes with a background image, and a `theme set / clear / show` CLI.
  - Search Open VSX for themes.
  - Effort display style; environment identification artwork.
  - A math rendering toggle; keep the composer's context strip visible.
- **i18n:** translations into de, es, fr, ja, ko, pt-BR, ru, sv and zh, plus "system". Use Fluent, or a key-based table extracted from every user-visible string, with a test that fails on untranslated keys in shipped locales. Get human review for the strings before release; note in the report which locales are machine-drafted.
- **Notifications:** sounds for completion, input and failure, with a distinct failed-turn alert (T3's desktop lacks one).

### WP13: Usage, updates, diagnostics and the desktop shell

- **Usage:**
  - Model price overrides and "Map to" aliases.
  - Banked "Use reset" credits.
  - External limit sources (cliproxy, HTTP hubs).
- **Telemetry:** user OTLP export (traces, metrics, logs, with Test). Nothing is sent unless the user configures it.
- **Updates and diagnostics:**
  - One update flow for providers, hosts and the app (progress, retry, Later).
  - Diagnostics: a process tree with CPU and memory, signals, resource history, open logs, copy trace id.
- **Desktop shell:**
  - A native app menu on macOS (Settings, Edit with Paste as text, View zoom, Window), and the equivalent on Windows and Linux where a menu bar fits the design guides.
  - Install the CLI / add it to PATH.
- **Open in editor:** remote editors through URL schemes (`vscode://`, `cursor://`, `jetbrains://`), with the host's path mapped.

### WP14: The "Beyond T3" promises still partial (PARITY section E)

- A port block for every thread, not only worktrees.
- `.worktreeinclude` wired into worktree creation, with a UI.
- Worktree disk usage shown in the cleanup preview and on the worktree's hover card.

---

## Mobile track: native iOS and Android

T3's mobile app is a remote-only client (Expo, React Native) with native modules. Orbit's mobile apps are also remote-only: they pair with a host's `orbitd` (the "computer shared with this one" path in `docs/REMOTE.md`). They are fully native, and they share the protocol code in Rust so they never drift from the desktop.

### Architecture (decided; don't re-litigate)

Decided on 2026-12-02: the apps are one **Native Shell** app written in Rust (`nsh init --template rust`), not SwiftUI and Jetpack Compose. NSH draws with UIKit on iOS and Android views on Android, so the apps stay native, with the system's own text input, selection and accessibility. The earlier SwiftUI / Compose apps (`apps/ios`, `apps/android`) and their FFI layer (UniFFI, then BoltFFI) are removed.

- **`crates/orbit-mobile`:** a plain Rust library, the client core. No FFI layer: the app depends on it as a crate.
  - It wraps `orbit-net`'s client, the transport (WebSocket plus the WP10 Noise layer), `orbit-proto`, and `ClientState` (`crates/orbit-net/src/state.rs`). Only this core speaks the `wincode` protocol (`orbit-proto/src/codec.rs`).
  - Its API is coarse and UI-shaped: observable snapshots (thread list, timeline window, composer state, requests) that the app turns into NSH signals, so only what changed re-renders, plus command methods.
  - **`orbit-net` builds without GPUI.**
  - The core keeps a small encrypted on-device cache (SQLite) so the app starts on the last-known state with no connection.
- **The app (`apps/mobile`):** a Rust NSH app, using NSH's elements and NSH Base behaviour (List for virtualized, recycled and inverted chat lists; TextView for streamed Markdown; DiffView; Editor; Canvas; WebView), `nsh-extra`'s push module, and nshm crates where they fit (for example `nsh-ghostty` for the terminal, or the `alacritty_terminal` grid on a Canvas).
  - iOS 17+ and iPadOS; Android minSdk 29, targetSdk the latest stable. Material You dynamic colour and Dynamic Type through NSH's device and environment APIs.
  - Keychain (iOS) and Android Keystore hold device tokens and host keys, through NSH's platform modules or a small Rust nshm.
  - **Swift or Kotlin only where the operating system requires a separate native target** that NSH cannot provide: WidgetKit widgets, ActivityKit Live Activities and the Notification Service Extension that decrypts push payloads on iOS; app widgets on Android if NSH has no host for them. Each is a thin shim that calls Rust and holds no logic; say in `docs/MOBILE.md` which ones exist and why.
- **Design: idiomatic on each platform (decided 2026-12-02).** One app, two native looks, chosen per platform with `platform.select` / platform-only props, never one cross-platform look:
  - **iOS and iPadOS: Apple's Liquid Glass (iOS 26 and later) and the Human Interface Guidelines.** Floating chrome (tab bar, toolbars, the composer bar, sheets, menus, the Inbox's action bar) uses NSH's `glass_effect(GlassEffect::Regular)` with a `backdrop_blur` + `BackdropMaterial` fallback below iOS 26; the system `TabBar` and navigation stacks with large titles; SF Symbols; sheets and context menus; content scrolls under the glass. Use glass only for floating surfaces over content, never for content itself (NSH design guides).
  - **Android: Material 3 Expressive.** NSH ships no Material components, so build them as a small Orbit design layer (an nshm in Rust under `apps/mobile`) on NSH Base: Material You dynamic colour read from the system palette (Android 12+, a seed-colour fallback below), the M3 Expressive type scale and emphasized styles, the expanded shape set with shape morphing, spring-based expressive motion, and the components the app needs (navigation bar/rail, top app bars, FAB / FAB menu, button groups, split buttons, cards, chips, lists, bottom sheets, loading indicators), with ripple and elevation from NSH's Android props. Follow m3.material.io.
  - Both follow the system light/dark mode, Dynamic Type / font scale, Reduce Motion, and the accessibility sizes. Screenshot every screen in both looks.
- **Build:**
  - `nsh run apps/mobile --target ios|android`, `nsh test`, `nsh package --target ios|android`. Headless UI tests with `cargo test` and `nsh_testing`.
  - CI gains a macOS job (iOS simulator build + tests) and a Linux job (Android build + tests + emulator smoke test).
  - Don't add signing or store upload; document the steps in `docs/MOBILE.md`.

### M0: Core and transport (after WP0; blocks M1–M7)

- Build `orbit-mobile` with: connect, pair (code + nonce + six digits, then a token), reconnect with back-off, ping, host switching, a cached snapshot, and the thread list and timeline windows as observable state (BoltFFI streams).
- Rust tests against a real `orbitd` in-process, as `crates/orbitd/tests/remote.rs` does.
- The encrypted transport from WP10 is required before M2 merges.

### M1: Pairing and hosts

- Scan the QR or open the `orbit://pair` link (universal link / app link), or type the address and code. Show the six digits to compare.
- Several hosts, with a "what waits there" summary per host, as on desktop.
- Route hints (LAN, Tailscale); a clear message when the host isn't reachable, with the fix.
- Remove a device from either side.

### M2: Threads and timeline

- **Thread list:** projects, sections (needs you, working, active, pinned, settled), search, filters, swipe actions (pin, settle, snooze, archive) with undo, and unread state.
- **Timeline:** virtualized and windowed, never rendering the whole thread.
  - Markdown, code with highlighting, tool rows with output, reasoning, subagent cards, the turn-end footer and retry folds.
  - Mermaid and math through the same Rust layout as desktop if it can be shared; otherwise source with a toggle.
  - **Re-render only what changed.** T3 #40791 re-renders the whole thread screen on every sync change: use stable ids and diff-applied snapshots.
- **Approvals and questions:** answer inline; plan cards.
- **Inbox:** every request across threads, answerable in place. This is Orbit's advantage; make it the app's home tab.

### M3: Composer and voice

- A rich-text composer matching WP4's Markdown behaviour, with attachments (camera, photos, files) and the chips that make sense on mobile.
- Model, effort, access and mode pickers; the queue with reorder, edit, Send now and Stop / Force stop.
- **Voice:** on-device transcription, using `SFSpeechRecognizer` on-device mode on iOS and `SpeechRecognizer` on Android. Optionally send the audio to the host's `orbit-voice` when the user picks it.

### M4: Code surfaces

- **Diffs and review:** a native diff view built on the shared diff model (`orbit-proto/src/diff.rs`). It must be virtualized: a 200k-line diff stays under the memory budget.
  - Per-file and per-hunk revert, and comments.
- **Terminal:** a native terminal view. Render with a shared Rust VT core (reuse `alacritty_terminal` through `orbit-mobile`, exposing the grid) drawn on an NSH Canvas (or `nsh-ghostty`).
  - A keyboard accessory bar (Esc, Tab, Ctrl, arrows); read-only observer mode.
- **Files:** browse and view, with syntax highlighting.
- **PRs and issues:** lists, detail, review, merge, and comment on everything WP7 adds; triage.
- **Workflows and schedules:** run feed, Needs you, answer / resume / cancel.
- **Usage:** the Usage page.
- **Devices:** the Devices panel.
- **Preview:** the preview browser through WP8's localhost tunnel, in NSH's WebView element.

### M5: Push, Live Activities and widgets (needs the relay)

Push is impossible without a server that holds the APNs key or the FCM credentials, and Orbit has no accounts.

- **`crates/orbit-relay`:** a small, self-hostable relay with a Dockerfile and a one-binary build.
  - The host publishes agent activity to it, opt-in per host ("Publish agent activity").
  - It forwards to APNs and FCM.
  - Payloads are **end-to-end encrypted** to the device's key: the relay sees only opaque blobs plus a collapse id. The app decrypts them in a Notification Service Extension (iOS) or a messaging service (Android).
  - The same relay holds webhook deliveries while a host is offline (WP9) and can carry guest links (WP10).
- **Android without a relay:** support UnifiedPush (ntfy) as the default, with FCM optional.
- **Alerts:** finish, fail, approval needed, question, input needed. Actions answer approvals from the notification after Face ID / biometric confirmation.
- **Live Activities (iOS) and Live Updates / an ongoing notification (Android)** for a running turn: elapsed time, current step, queued count.
- **Widgets:** waiting count, running agents, usage limits; App Intents / Shortcuts to open a thread and to approve.

### M6: Tablets, keyboards and themes

- iPad and Android tablets get a split view (sidebar, timeline, side panel), drag and drop, multiple windows on iPad, and pointer hover.
- **Hardware-keyboard shortcuts** match the desktop keymap where they apply, discoverable through the iPad `⌘` overlay and Android's keyboard shortcuts helper.
- **Themes and design polish:** every screen built in M1–M5 brought fully to the platform design above (Liquid Glass and HIG on iOS, Material 3 Expressive with dynamic colour on Android), Orbit's theme accents layered on top, Dynamic Type and accessibility sizes.
- Full VoiceOver and TalkBack labels; respect Reduce Motion.

### M7: Mobile quality bar

- The performance budgets above, measured with `nsh test --fps` and `--trace` on a simulator, an emulator and a device where available, recorded in `docs/BENCHMARKS.md` under "Mobile".
- Offline: the cached list and the last-opened threads are readable; commands queue and send on reconnect, with visible state.
- Battery: no polling while backgrounded. Rely on push; reconnect on foreground.
- Crash reports stay on-device, and the user shares them through "Copy diagnostics". Nothing is sent automatically (see "Deliberately different").

---

## Keep these: Orbit is already better than T3

Don't regress any of these, and add a test where one is missing:

- **Sidebar:** the peek card answers, approves and replies inline; rows glide when they move and the order freezes under the pointer; status counts per project; a multi-select bulk bar.
- **Palette:** `#` full-text search, threads that need you ranked first, keycaps from the live keymap.
- **Timeline:** the turn-end footer (cost, tokens, ±, Review, Undo turn); per-row exit codes; inline edit diffs; retry folds with reasons; live subagent cards; a find bar that never covers the match; a 3,000-item thread opens in 2.5 ms.
- **Review:** word-level highlights, revert and comment per change, keyboard navigation, conflict warnings, a colour-blind palette, merging locally without a PR, undoing a checkpoint restore.
- **Composer:** queue reorder, edit and "Send now"; paste-to-attachment; Force stop after 4 s; number keys answer questions.
- **Engine:** honest status (the unverified state; evidence ranked hook > OSC 7501 > heuristic); atomic, host-side settings and drafts; one native `orbitd`; no theme flash; no telemetry.
- **Resources:** about 13× less memory than T3, one process, no idle CPU (`docs/BENCHMARKS.md`).

## Product decisions to raise, not guess

List these in the final report with a recommendation. Build the recommended default behind a setting where you can:

1. **Relay hosting.** Self-host only, or also an Orbit-run public relay? It would see only encrypted blobs, but it costs money and needs an Apple developer account for APNs. The recommended default is self-host only, plus UnifiedPush on Android.
2. **App Store / Play Store distribution** and the bundle ids.
3. **Translations:** machine-drafted, then reviewed, or shipped only after human review?
4. **Muse Code and other drivers** whose CLIs are not public.

## Definition of done

- **PARITY.md:** zero Missing and zero Partial rows. Every former N/A row is Done or carries its "deliberately different" reason. The mobile rows are split out and Done. The Summary is recomputed by `scripts/parity-summary.sh` and `--check` passes.
- **Checks:** `cargo test --workspace` and `cargo clippy --workspace --all-targets` pass on Linux, macOS and Windows CI. The iOS and Android CI jobs build and pass their tests.
- **Benchmarks:** the desktop benchmarks are within budget, and the mobile benchmarks are recorded and within budget.
- **Screenshots:** every new desktop surface (light and dark), and every mobile screen (phone and tablet, light and dark).
- **Docs:** `docs/MOBILE.md` (architecture, building, pairing, push, the relay), `docs/REMOTE.md` updated for the encrypted transport, and `docs/RELAY.md` for `orbit-relay`.
- **Final report:** what changed per package, rows deliberately left different and why, the product decisions above with recommendations, and known risks.
