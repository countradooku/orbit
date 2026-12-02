# T3 full parity: report

The plan is [t3-parity-full-prompt.md](t3-parity-full-prompt.md); the first
round is reported in [t3-parity-report.md](t3-parity-report.md). This round
ran in two passes on `main`:

- **Pass 1:** fourteen desktop packages (WP1 to WP14) and the mobile track
  (M0 to M7). Each package was built in its own worktree, then merged.
- **Pass 2:** a second set of package merges on the rows pass 1 left Partial
  or Missing. Projects, markdown, thread views, lifecycle and worktrees,
  composer and prompt links, sidebar, files and diffs, preview and SnapShot,
  models and settings, pull requests and hosts, remote and workflows, and a
  "verify and mark" sweep.

Main is at `e086762`. Nothing is pushed.

## Where it stands

| Check | Result |
| --- | --- |
| P0 rows open | 0 of 57 |
| P1 rows | 211 Done, 4 Partial (all mobile), 0 Missing |
| PARITY summary | 736 rows (sections A to D): 705 Done, 24 Partial, 7 Missing, 0 N/A. Computed by `scripts/parity-summary.sh`; `--check` passes on `e086762` |
| Mobile rows | 12 of 22 Done, 7 Partial, 3 Missing |
| `cargo clippy --workspace --all-targets` (macOS) | 0 warnings, 0 errors |
| `cargo test --workspace --no-fail-fast` (macOS) | 2120 passed, 2 failed, 10 ignored, across 64 test binaries (the failures are below) |
| Windows check | not run: `ring`'s build script needs the MSVC C headers, which this Mac lacks, and `cargo-xwin` is not installed |
| Linux check | not run on this machine |
| iOS and Android CI jobs | written, never run on GitHub |
| Protocol | `PROTOCOL_VERSION` 45. Pass 1 went from 21 to 35 (one step per package that changed the wire); pass 2 went from 35 to 45 |
| Log schema | 7 (WP12; `legacy::v6` reads schema 6) |

| Status | Rows | P0 | P1 | P2 |
|---|---:|---:|---:|---:|
| Done | 705 | 57 | 211 | 437 |
| Partial | 24 | 0 | 4 | 20 |
| Missing | 7 | 0 | 0 | 7 |
| N/A | 0 | 0 | 0 | 0 |
| **Total** | **736** | **57** | **215** | **464** |

**Against the Definition of done, this round is not finished.** The bar is
zero Partial and zero Missing rows, green CI on Linux, macOS, Windows, iOS
and Android, and screenshots of every new surface. Main has 31 rows open,
and the mobile section has 10 more. CI has not run, and most new surfaces
have no screenshots. The sections below say which rows are open and why.

### Failing and flaky tests on `e086762`

- `orbit-browser engine::chrome::live_tests::a_real_chrome_loads_draws_and_takes_a_click`
  fails almost every run against the installed Chrome 158. It times out
  waiting for "a frame at the new scale", and sometimes for a frame of the
  page's size or for the page to load. It fails the same way on the commit
  before this round, so this round did not cause it. It is not fixed and
  not marked ignored.
- `orbit-core engine::tests::teams::slots_and_file_scopes_explain_why_a_worker_waits`
  failed once under full load. Two concurrent `git worktree add` calls
  failed with "failed to read .git/worktrees/…/commondir". It passed 5 of 5
  runs alone. This looks like a race between parallel worktree creations and
  is not fixed.
- Seen once each under load, passing alone and in the final run:
  - `update::download::tests::downloads_follow_redirects_and_report_progress`
  - `review::overlapping_worktrees_raise_a_conflict_warning`
  - `teams::a_race_of_three_runs_tests_gets_a_verdict…`
  - forge `links_follow_the_branch_and_can_be_made_and_removed_by_hand`
  - codex `file_change_approval_previews_the_diff_and_denial_feedback_steers`

### Integration fixes

- `cf752b6`: three helpers that only Linux and Windows use (`display::chosen`, `prefs::read_from`, `url_scheme::run_program`) are now compiled only there, so macOS clippy has no dead-code warnings.
- `541f7bd`: SnapShot's flash and thumbnail now animate through `ui::animate`. This fixed the motion test, and with it a crash-report test that was picking up the motion test's panic.
- `1ed102e`: a PDF page is now awaited on the background executor. Before, the worker's reply woke a UI task from its own thread, and GPUI's test scheduler aborted the orbit-app test binary.
- `e086762`: the fresh-session automation test now looks for the `Lifecycle::NewSession` row, which replaced the "New session" notice.
- `f805fdd` (at the M5 merge): push alerts now cover the new `RequestKind::Secret` and `Link` kinds. Both get an input alert with no buttons.

## The mobile stack: Native Shell, not Swift and Kotlin

On 2026-12-02, at your request, the mobile apps moved to **one Native Shell
(NSH) app written in Rust**, in `apps/mobile`. It replaces the plan's
SwiftUI and Jetpack Compose apps over UniFFI (briefly BoltFFI).

- `apps/ios` and `apps/android` are deleted.
- `crates/orbit-mobile` is now a plain Rust library: no FFI crate types, no `mobile` profile and no `build-core.sh`. Streams are an `orbit_mobile::Subscription` that NSH tasks drain.
- `apps/mobile` has its own Cargo workspace and lock, outside the root workspace, so `cargo check --workspace` does not build it.

Swift and Kotlin code that remains, all from M5 (push), all under
`apps/mobile/native`:

| File | What it does | Why it is not Rust in NSH |
| --- | --- | --- |
| `ios/NotificationService/NotificationService.swift` | Notification Service Extension that opens the sealed payload | An app extension is its own iOS process with an Apple-defined entry point; NSH 0.8 cannot host one |
| `ios/OrbitWidgets/OrbitWidgets.swift` | WidgetKit glance widget and Live Activity | WidgetKit and ActivityKit are SwiftUI-only APIs |
| `ios/OrbitPushKit/OrbitPush.swift`, `OrbitNotificationActions.swift`, `module.modulemap` | Notification categories, App Intents, and a bridge into `orbit-push-shim`'s C functions | App Intents and notification categories are declared in Swift |
| `android/push/…/OrbitPush.kt`, `OrbitNotifier.kt`, `OrbitReceivers.kt`, plus the manifest and widget XML | UnifiedPush and FCM services, the notification button receiver, and the glance widget | Android services, broadcast receivers and app widgets are manifest-declared Java/Kotlin classes |

These files are thin. What each notification shows is decided in Rust
(`orbit_relay::render`, reached through `crates/orbit-push-shim`'s C and JNI
functions). Some of the work still has to happen on the NSH side:

- Register with hosts through `PushCommand::Register`.
- Keep keys in a shared keychain or keystore.
- Report Live Activity tokens.
- Package the extension targets with `nsh package`.

The shims also have problems of their own. The Kotlin has never been
compiled, nothing has run on a device, and the shims go against the
NSH-only direction. There are two ways forward:

- **Keep them as the smallest OS-required shims.** This is the
  recommendation, and it matches the rule "Swift/Kotlin only where the OS
  requires it".
- **Drop push, Live Activities and widgets** until NSH can host extensions.

## What changed, per package (pass 1)

**WP1, projects.** Clone from an address, scp-style, host/owner/name or
owner/name, with a progress toast. The toast offers Cancel, Retry, Edit and
Open, and reports a stall after 20 s. Also added:

- Add a folder by typing its path in the palette, with completion; a relative path resolves against the active project.
- New project runs `git init --initial-branch`.
- A manual project order, kept by the engine.
- Archive and unarchive.
- `t3.json` read alongside `orbit.toml`.
- A teardown script that runs when a worktree is removed.

**WP2, threads.** Thread preferences, tags, pinned order and auto-settle are
kept on the host, in `threads.bin`. Auto-settle fires after N inactive
days, or when a PR merges or closes. Running work blocks it, and it can be
set per thread. Also added:

- Settings › Threads.
- Unsent-draft rows, with Undo.
- "Turn into project" for a scratch thread, and scratch-folder cleanup.
- Copy thread reference (mod+shift+c).
- Archive confirmation and an archived list.
- Editable snooze presets and sort settings.
- A resizable sidebar.
- Reopen closed tile (mod+shift+t, 20 back).

**WP3, timeline.**

- `ItemBody::Lifecycle` rows: New session, Forked from/into, Compacted before → after, and From queue.
- Steer badges, author labels, "(empty response)" and "Cut off by a steer".
- The New divider at the visit watermark.
- Tool-call visibility (show all, hide successful, hide all, zen).
- Handoff summaries and a parent bar on child threads.
- A background-work strip above the composer.
- Copy request for admin on ChatGPT workspace limits.
- A Compact or Keep chip when Claude's prompt cache has expired.
- Skill names drawn specially, and PR links linked to the thread.

**WP4, composer.**

- Markdown editing: lists continue and nest, code blocks indent and unwrap, and fences offer languages. A setting turns it off.
- A prompt stash (mod+s, 20 kept, attachments included).
- mod+alt+enter sends and opens a new thread.
- Typing anywhere in a thread goes to the composer.
- Drag a thread from the sidebar in as context.
- `#` pull request mentions.
- A fresh-session banner with Keep the current session.
- A suggested next prompt, off by default.
- Pasted `@` mentions become chips again.
- Codex `/goal` and `/feedback`, and `/usage-limits`.
- An agent's own command sent mid-turn waits for the turn.
- A backup microphone.

**WP5, models, modes, approvals.**

- An Auto access level.
- A managed policy that caps access (docs/POLICY.md).
- Model aliases, New badges and Show more; an Unavailable state with Set up, and a saved model kept as "(Unavailable)".
- Ctrl/Cmd+1–9 in the model picker.
- Custom models carry options (effort, fast, thinking, context).
- Update all agents.
- A plan card menu: copy, download, save to the workspace.
- A Claude Code compaction threshold.
- Dismiss a question without answering.

**WP6, review and terminals.** In review:

- A single-commit scope.
- Hidden whitespace.
- A diff size limit marked `[truncated]`.
- Nested repositories as their own scopes, with all-or-nothing revert across repositories.
- Turns leave out files that a pull, merge or rebase brought in.
- Scopes and scroll positions remembered.
- Commit links open in the diff pane.
- Settings › Diffs.

In terminals:

- Scrollback saved across restarts (5,000 lines / 8 MiB).
- A shell override.
- Tabs named after the program running in them.

**WP7, source control.**

- `git fetch` in the background every 30 s.
- New worktrees can start from the remote.
- Disabled git actions say why.
- Host rescan.
- Text generation through the coding agent or through OpenAI, Anthropic, OpenRouter or an OpenAI-compatible API, with a model per task, a Test button and a writing style.
- Branch names generated from the changes.
- Pull requests and issues can be edited: title, body, task boxes, comments, labels, reviewers, assignees, reactions, close/reopen, revert.
- A merge is pinned to the loaded head commit.
- Agent credits dropped on merge (GitHub).

**WP8, preview.**

- Tabs.
- Search from the address field.
- Find on page, zoom, device viewports and colour-scheme emulation.
- The empty page lists local servers, says which thread started each, and can stop Orbit's.

**WP9, automations and workflows.**

- One-off and webhook schedules. Webhooks support HMAC, filters, templates, dedupe, coalescing, a delivery log and token rotation.
- Fresh-session runs.
- New-issue and new-PR triggers.
- Durable TOML workflows with agent, shell, question and child steps, plus triggers.
- A Workflows page.
- `orbit workflow` in the CLI.

**WP10, remote.**

- The shared listener speaks Noise XX, and devices pin the host's key. Older pairings must pair again.
- The background host installs as a login service (systemd, launchd, or a Windows sign-in item).
- `op://` 1Password references in credential fields.
- Saved machines with ordered routes (LAN, Tailscale, VPN, SSH), re-probed when the network changes.
- "Least busy computer" load balancing.

**WP11, keybindings.**

- `keybindings.json` is watched and applied live.
- `when` clauses know every context and state keys.
- `script.<id>.run`.
- Settings › Keyboard can change a binding's context and unassign it.
- Copy reference and PR number.
- Usage page keys.
- Home keys for workspace, branch, previous worktree and host.
- mod+alt+b toggles the right-hand panels.

**WP12, settings.** Log schema 7 adds:

- Chat width and preview width.
- Reply streaming.
- Math rendering.
- Effort bars.
- Background-activity profiles.
- Storage cleanup.
- New-project defaults.
- Labs settings.
- Three more confirmations.
- Notification sounds.

Also: a managed policy file with locks (`orbit policy`), host artwork in the
title bar, usage retention and hidden models, and `orbit theme`.

**WP13, usage, updates, diagnostics.**

- Price overrides and "Map to" aliases that reprice past turns.
- Banked Claude and Codex resets, with Use reset.
- External limit sources (HTTP quota endpoints, CLIProxyAPI).
- Export to your own OTLP receiver.
- One update list for agents, hosts and Orbit.
- A process monitor with signals.
- A full macOS menu bar.
- Install Command Line Tool.
- Remote editors through URL schemes.

**WP14, worktrees.**

- Every thread holds a port block, not only worktrees.
- `.worktreeinclude` copies are named in a notice.
- Pull request worktrees now honour Shared files.
- The thread peek shows the worktree's size and port.

**M0, mobile core.** `crates/orbit-mobile`:

- Pairing.
- One host at a time, with back-off.
- Thread list and timeline windows as diffs.
- An encrypted SQLite cache: every value sealed with ChaCha20-Poly1305.

The first SwiftUI and Compose scaffolds were later replaced by NSH.

**M1+M2, NSH app, pairing and threads.**

- The NSH app in `apps/mobile`.
- Pairing by QR, `orbit://pair` link, or address and code, with six-digit comparison.
- Several hosts, each with a summary.
- The Inbox as the home tab.
- Approvals, questions and plans answered inline.
- The thread list.
- The timeline: Markdown, code, math, tool rows and folds.

**M3+M4, code surfaces on the phone.**

- The composer: Markdown, photos and files, pickers, the queue, Stop and Force stop.
- Diffs read by window, with revert per file and per hunk, and comments.
- Terminals on `alacritty_terminal`'s grid, with a key bar and Watch only.
- Files with highlighting.
- Pull requests and issues, with triage.
- Workflows, schedules and usage.

**M5, push and relay.**

- `crates/orbit-relay`, a self-hostable relay. Payloads are sealed end to end; it supports APNs, FCM and UnifiedPush, drop boxes and guest tunnels (docs/RELAY.md).
- The host publishes sealed alerts, Live Activity states and glances to paired devices.
- Settings › Hosts › Notifications on your phone.
- The Rust render path, `orbit-push-shim`, and the Swift/Kotlin shims listed above.

**M6+M7, mobile polish.**

- An offline outbox: actions taken while the host is unreachable are queued, shown, and sent in order on reconnect.
- No connection while in the background.
- On-device crash reports and Copy diagnostics.
- A tablet split view, pointer hover, and hardware-keyboard shortcuts.
- Each platform's own look with Orbit's accent; named controls for VoiceOver and TalkBack; layouts that hold at large text.
- Benchmarks.

**Pass 2** closed most of what pass 1 left. Among the rows it closed:

- Guest links and Tailscale HTTPS serve.
- Linked environments, and continuing a thread on another machine.
- Headless host administration (`orbit host`).
- Outside agents with access levels and a milestone feed.
- Triage.
- Idle compaction for Claude Code.
- The Devices panel on desktop.
- Open VSX theme search.
- More forge hosts and per-host settings.
- Schema-aware update channels.

Its packages are merged as `09d73fb` through `d1ab5c0`, then `2d1e7fb`,
`b10d8b7` and `58c3a60`.

### Guest links

The row is **Done**, not N/A. Pass 2's remote package built it
(`e08d538`, `79926be`, `0d55b93`):

- Thread menu › Share with a guest… makes a view-only or reply link that expires, for one thread.
- The link opens a self-contained page on the host's web listener.
- `orbit guest create/list/revoke` manages links from the CLI.
- Tokens are stored as hashes.
- On the tailnet, the page is served over HTTPS through Tailscale serve. Without it, the page is reachable on this computer only.

Evidence: `a_guest_reads_and_replies_to_one_thread_until_the_link_is_revoked`
and the CLI test `guest_links_are_made_listed_and_revoked_from_the_command_line`.
Guest links are not served through the relay yet: `orbit-relay` has the
`/v1/tunnel` rendezvous, but the host side of that path is not built.

## Still open

### Desktop: 7 Missing

| Row | Why |
| --- | --- |
| Muse Code driver | Product decision 4: no public protocol |
| Account switching inside one config dir | Claude Code and Codex keep one account per config folder. Switching inside one means rewriting their credential files behind them. Orbit uses one instance per account |
| Provider MCP sign-in | Needs each agent's MCP OAuth flow (`mcp_authenticate`, `mcpServer/oauth/login`), plus a command, an event and a dialog |
| Read-only terminal observers | Needs the read-only device grant, which is now merged. The terminal side is not wired yet |
| Remote localhost tunnel and port forwarding | Needs a TCP forward over the orbit-net link. The mobile preview row waits on it too |
| Translations and "system" language | Product decision 3. No string table has been extracted and nothing is translated |
| Drag files out to Finder or Explorer | GPUI drags only inside the window. This needs a native drag session on each platform |

### Desktop: 20 Partial (P2)

Grouped by what blocks them. Each row's "Better" column in PARITY.md has
the detail.

- **A protocol channel not built yet:**
  - The remote headless browser screencast.
  - Host-published theme assets (background image, custom theme files).
  - The relay holding webhook deliveries while a host is offline. The relay side is built; the host does not poll it yet.
  - Voice transcription on the thread's host.
- **GPUI or GPUI Kit:** per-block right-to-left text in the composer.
- **Platform gaps:**
  - Browser profiles, cookie import and passkeys.
  - Tab favicons and mute on WebView2.
  - The accessibility tree on Linux for SnapShot.
  - The WSL backend in Desktop settings.
  - The Devices panel on remote hosts.
- **Product or release decisions:**
  - The ACP flavour quirks (Grok, Kiro, Antigravity managed install).
  - Language (waits on translations).
  - Labs switches for features that are still Partial.
  - Publishing update channels and the release key.
  - MCP Apps drawn inline with a host bridge.
  - PR, issue and run views as right-panel tabs.

### Mobile: 7 Partial, 3 Missing

| Row | State | What is left |
| --- | --- | --- |
| Thread list (P1) | Partial | Actions are behind a long press or More, not a swipe: NSH has no list swipe actions |
| Timeline (P1) | Partial | Mermaid shows as source |
| Composer (P1) | Partial | Taking a photo with the camera: NSH 0.8's pickers offer the library and files only |
| Push, Live Activities, widgets (P1, plus 3 P2 rows) | Partial | The host and relay sides work. The phone does not register yet, the Swift/Kotlin shims above are unwired, and the Kotlin has never been compiled |
| Themes | Partial | Material You dynamic colour (NSH exposes no system palette), and the desktop's other theme families |
| Tablet layout | Partial | Drag and drop and multiple iPad windows (no NSH API) |
| Hardware keys | Partial | Listing them in the iPad hold-⌘ overlay and in Android's shortcut helper |
| Triage an issue from the phone | Partial | Issue triage works. Drafting a bug report in a triage thread is not on mobile yet |
| Voice | Missing | NSH 0.8 has no speech or microphone API. Needs a Rust nshm on SFSpeechRecognizer and SpeechRecognizer |
| Devices panel | Missing | Waits on the remote side of the desktop Devices panel |
| Preview through the localhost tunnel | Missing | Waits on the desktop tunnel row |

Security regression to decide on: the mobile cache key now sits in NSH's
private app storage, not the iOS Keychain or Android Keystore, because NSH
has no secure-storage API. The fix is a small nshm module for the Keychain
and Keystore. Until it exists, a backup or a rooted or jailbroken device
exposes the key.

## Rows deliberately left different

These rows are 22 in all, each Done with its reason in PARITY.md:

- **No accounts and no hosted relay** (T3 Connect). Peer-to-peer pairing over Noise and a self-hostable `orbit-relay` replace them.
- **No product telemetry, no relay traces, no crash-report upload.** Crash reports stay on the device and are shared with Copy diagnostics. Export goes only to your own OTLP receiver.
- **No "send feedback to the T3 team".** Feedback cards and agent feedback modes are replaced by Copy diagnostics.
- **Cursor runs through `cursor-agent acp`.** `@cursor/sdk` needs Node.
- **ACP v2 is not spoken.** It is a draft spec that no agent ships. v1 is read by shape.
- **The access shortcut is Ctrl/Cmd+Shift+Y.** mod+shift+a stays Next attention.
- **Code blocks are pasted into the terminal and wait for Enter**, rather than run.
- **Workflows are TOML step lists, not TypeScript scripts.** Orbit runs no JavaScript.
- **No contrast slider and no glass opacity.** Contrast is a theme property, there are no translucent surfaces, and Reduce motion replaces an animation-duration setting.
- **On Windows the background host is a sign-in item, not a Windows service.**
- **No menu bar on Windows and Linux.** The palette has every command.
- **Others:**
  - The hosted-app "where to open" chooser.
  - Fast APFS checkout under Labs.
  - Row status states.
  - The MCP server's approval levels.
  - The image viewer.
  - Voice model reuse.
  - Cursor Origin, GitCafe and TanStack Source.
  - Screen recording.
  - The model-picker keys.

Each of these has its row's own wording.

Other choices builders made that you may want to revisit:

- A policy file that cannot be read caps access at Ask first, where T3 refuses to start.
- Starting worktrees from origin defaults to off. T3 defaults it on.
- Usage history retention defaults to keep everything. T3 keeps 92 days.
- Ignore whitespace in review defaults to off. T3 defaults it on.
- The window-title status is always on, with no toggle.
- Load balancing is chosen by the user (Run on › Least busy computer), not automatic per draft.
- LLM cleanup of dictated text is not built: it would send the words to a cloud model. If built, it should be an off-by-default setting.
- A CLIProxyAPI hub over plain http on the LAN is refused. Only loopback may use plain http.

## Product decisions

1. **Relay hosting.** Built as self-host only. `orbit-relay` uses
   operator-issued host tokens and has a Dockerfile, and UnifiedPush is the
   Android default (it needs no relay). **Recommendation: keep self-host only
   for now.** An Orbit-run public relay would see only sealed blobs, but it
   costs money, needs an Apple developer account for APNs, and puts Orbit in
   the business of running a service. Revisit it once the phone side of push
   works and people ask for it.
2. **Store distribution and bundle ids.** The bundle and application id is
   `dev.orbit.mobile`, and the app claims the `orbit` URL scheme.
   **Recommendation:** first settle the reverse-DNS id on a domain you own,
   because it cannot change after the first store upload. Then ship
   TestFlight and a Play internal track first, and the stores once push and
   voice are done. Universal links and https app links also need that
   domain.
3. **Translations.** Not built: no locale exists, so **no locale is
   machine-drafted**. **Recommendation:** extract a key-based table (Fluent)
   with a test that fails on untranslated keys. Machine-draft de, es, fr, ja,
   ko, pt-BR, ru, sv and zh, and ship each locale only after a human review,
   behind the "system" language. Until a locale has been reviewed, it stays
   out of the picker.
4. **Drivers without public CLIs.**
   - **Muse Code** is driven only through Meta's Node `@muse-code/sdk`, whose wire protocol is not published.
   - **The Antigravity managed install and sign-in** is about 8k lines in T3.

   **Recommendation:** don't reverse-engineer or bundle Node. Mark Muse Code
   "deliberately different" until Meta publishes a protocol or an ACP
   adapter, and keep Antigravity as an ACP preset.

Two more decisions came up during the work:

- **Swift/Kotlin shims for push** (see above). Recommendation: keep them minimal.
- **SnapShot's global shortcut needs a global-hotkey dependency**, plus a path through the Wayland GlobalShortcuts portal. Pass 2 built SnapShot; check the dependency it chose.

## Known risks

- **No CI run and no Windows or Linux build.** Windows-only code has only been read, never compiled. It includes the terminal's foreground process, the Job process list, `cli_install`, the WebView2 stubs and the sign-in-item service. iOS and Android CI jobs have never run, and the GTK requirement on the Linux headless runner is a guess.
- **Re-pairing after the Noise change.** Devices paired before it have addresses without a key and must pair again. The message says so.
- **On a plain LAN before Noise, the push key travelled over plain WebSocket.** The Noise transport has since landed, but check that push registration goes through it.
- **Undocumented endpoints.** Claude's Use reset uses `cedar_ember` and `reset_rate_limits`. Codex's reset method and its outcome strings, the Codex auto-review reviewer, Claude's "auto" permission mode, custom-model option passing and the compaction environment variable were never tried against real agents.
- **`op://` resolution blocks an agent's start** while `op` runs, for up to 45 s the first time.
- **Process attribution on macOS** cannot read other processes' environments, so a server an agent starts outside a worktree shows without a thread. On Windows, no server can be stopped.
- **Port-block race:** a checkout thread created in the moment between a worktree's two allocation steps could get the same block.
- **Mobile reverts** take two taps and cannot be undone on the phone.
- **Mobile tab bar:** right after pairing from an opened `orbit://` link, the system tab bar stayed hidden on the simulator until the app was relaunched (seen in M6+M7, not fixed).
- **The shared disk filled up (ENOSPC)** several times during the builds. Some full test runs were cut short and rerun later; the final full run on `e086762` is the one reported above.
- **WP8's real-Chrome test fails on this machine**, as it did before this round, so the scale-change path has no passing live test here.

## Screenshots and benchmarks

Taken:

- **WP8 (desktop):** two dark-theme captures, the empty-page server list and a Chrome page emulated as an iPhone 15. No light-theme captures.
- **M1+M2:** pairing, Inbox, Threads, the timeline and Computers (dark) on the iPhone 18 Pro simulator. Pairing and the Inbox on the Android emulator (API 36).
- **M6+M7:** pairing, Inbox, Computers, Threads, a thread and More › Diagnostics on the iPhone simulator, in light and dark. On the iPad simulator, only the pairing screen, because access to drive it was not granted. They are in the session scratchpad (`…/scratchpad/shots/`), not committed.

Not taken:

- Light and dark captures of nearly every new desktop surface. Builders could not capture windows: screen capture failed, needed an approval a subagent can't get, or ran out of disk. Two builders deleted full-screen captures that caught unrelated windows. The surfaces still to check by eye:
  - The Clone dialog and its toast, the palette path mode and project drag.
  - Settings › Threads and the sidebar changes.
  - The Workflows page and the automation editor.
  - Settings › Source control, and the PR and issue edit controls.
  - Settings › Diffs, the review scope controls and terminal tab labels.
  - Settings › Usage, Data & Privacy, Maintenance › Processes, Updates, and the macOS menu bar.
  - The Hosts settings: Start at login, Routes, Load balancing, key fingerprint, and Notifications on your phone.
  - Everything pass 2 added.
- Android tablet captures, and most iPad captures.
- M3+M4's screens (composer, diffs, terminal, files, PRs, More) on any simulator.

Benchmarks:

- **Mobile:** recorded headless in release under "Mobile" in [BENCHMARKS.md](../BENCHMARKS.md), against a real host with 1,000 threads, one of them 3,000 items long:
  - Cold start to the cached list: 4.6 ms.
  - Opening the 3,000-item thread: 5.3 ms.
  - Whole-process memory: 53 MB.
  - A 200k-line diff costs about 2.4 MB of index.
  - The 60 fps scroll budget is **not** recorded on a simulator or device (`nsh test --fps`). Only the headless driver's frame time is there, as an upper bound.
- **Desktop:** not re-run this round.
