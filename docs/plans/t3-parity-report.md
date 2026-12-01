# T3 parity: final report

The plan is [t3-parity-prompt.md](t3-parity-prompt.md). The work is on branch
`fix/issues-and-ui-polish`: 216 commits since `4e3180e` (301 files, about
51,800 lines added), not pushed. Each work package was built in its own
worktree by one agent, reviewed and fixed by a second, then merged here and
checked as a whole.

## Where it stands

| Check | Result |
| --- | --- |
| P0 rows open | 0 of 57 |
| P1 rows | 198 Done, 2 Partial with a written reason (see "Still open"), 0 Missing |
| PARITY summary | 623 rows: 298 Done, 66 Partial, 246 Missing (all P2), 13 N/A; recomputed by `scripts/parity-summary.sh` |
| `cargo test --workspace` | passes. Five timing tests can fail under heavy load and pass when run alone (listed below) |
| `cargo clippy --workspace --all-targets` | no warnings |
| Benchmarks | within a few percent of before the work ([BENCHMARKS.md](../BENCHMARKS.md), "After the T3 parity work") |
| Log schema / protocol | schema 6 (schemas 4 and 5 still read, through `legacy::v5`); protocol 20 |

Tests that can fail under load and pass alone:
`instance::tests::a_second_launch_reaches_the_first`,
`engine::tests::status::terminal_hooks_reach_the_thread_and_unknown_tokens_do_not`,
`tests/git.rs watcher_coalesces_bursts_and_ignores_noise`,
`tests/forge.rs links_follow_the_branch_and_can_be_made_and_removed_by_hand`,
`git::worktree::tests::ports_skip_taken_blocks` (it probes real ports).

## What changed, per package

**WP0, truth first.** PARITY re-audited against the code and the Summary
computed by script. Log schema 6 with session and maintenance settings.
Idle agents stop after a set time (General › Sessions). Checkpoints are
pruned on a policy, and Maintenance › Prune now prunes on request.

**WP10, foundation.** A 15px base font (row text about 13px, metadata about
11px). One float radius and a two-layer elevation for the composer, popovers
and dialogs. Reduced motion through `ui::animate` (a test rejects any other
animation). Keyboard focus rings, and F6 moves between regions. Shortcut
tooltips follow the keymap.

**WP10, shell.** Orbit runs natively on Wayland, with an X11 option for the
embedded preview. Also:

- A header menu, and error toasts.
- The window remembers its size and place.
- The computer stays awake while agents work.
- Turns cut off by a restart continue, if the setting allows it and the cut was within the hour.
- Quitting while agents work asks first.
- The Linux dock badge shows the number of threads waiting.
- Pairing works with a link and a QR code.

**WP10, palette.** Modes and submenus, better ranking, searching file
contents, and Restart session. A message search result jumps to the match.

**WP2, worktrees and run targets.** The previous worktree is offered again,
base branches are searchable, and old worktrees are cleaned up on a policy
with a preview. Also a run target editor, a setup card, and importing the
repositories in a folder.

**WP3, threads and sidebar.**

- Side chats, and undo notices.
- Fuzzy search, a project filter, and search in files.
- A "Setting up" state, badges, and a hover card.
- Back and forward.
- A new thread starts in one step.

**WP4, timeline.**

- The work log reads as sentences.
- A pill scrolls back to the end.
- Messages can be edited in place, attachments included.
- Questions show their headers and previews, and approvals show the agent's own choices.
- Transcripts, attachments, and a "Compacting…" state.

**WP5, composer.**

- A new composer surface whose primary button changes with what it will do.
- A model picker with a rail and favourites.
- Context chips, attachments and banners.
- Sending in the background.
- A queue that holds after a restart.

**WP6, git, PRs and review.**

- Git actions, a branch selector and a commit dialog.
- Thread links, and PR filters.
- A code tab, checks, merge actions, and a watch on the PR.
- Fixes to review.

**WP7, terminal.** Several terminals per thread, which survive switching
threads. Links open, find works, and every key reaches the shell. Shell
code blocks in the chat paste into the terminal without running.

**WP8, providers.** Engine side:

- The ACP registry, browsed and cached for offline use.
- Adding a registry agent as an instance pinned to its version.
- Custom models per instance.
- Secret variables in the OS keychain, never in logs or events.
- Update checks against npm and the registry, and Update now, which runs the CLI's own updater in a visible terminal.

UI: Settings › Agents has one card per agent, with a status dot, version,
account, "Update to x.y.z" and an on switch. Each card has folded sections:
Program, Environment, Secret variables, Custom models, Config folder. There
is an editor for ACP agents, and Add agent (from the registry, or a custom
one). Built-in agents can be switched off too.

**WP9, settings shell.** Orbit's own settings renderer replaces gpui-kit's
stock view:

- Navigation groups: Preferences, Agents, Code, Connections, More.
- Pages are found by name, not position.
- Each section is a card, rows are divided by hairlines, and each row has its own reset.
- An Advanced area, folded.
- Search with `/` and Ctrl+F; the same index feeds the palette.
- Sliders for the sizes, and font families per computer.
- An editable Keyboard page that records keys and flags conflicts.
- New Chat, Diffs and Maintenance pages; scattered settings moved where they fit.

**WP9, theme switcher.**

- System, Light and Dark tiles, each with a miniature of Orbit in the real theme colors.
- Theme cards with light and dark orbs: a card sets both modes, an orb one.
- Live preview on hover and focus, in Settings and in the palette, saved only on click.
- Change theme (Ctrl+Alt+A) and Cycle appearance (Ctrl+Alt+Shift+A).
- A theme editor:
  - Simple mode: background and accent; the rest is solved for WCAG contrast.
  - Advanced mode: every role, with a filter.
  - Imports gpui-kit and VS Code themes, and exports gpui-kit JSON.

**Batch 4, the Chrome preview.** The preview has a Chrome engine. It uses
the Chromium browser installed on the computer, runs it headless with its
own profile in Orbit's data folder, and controls it over a private pipe,
never a TCP port. Orbit draws its frames in the window, so the preview works
on native Wayland as well as X11, and Orbit's menus draw over the page. One
Chrome serves the whole app; it is tied to Orbit's lifetime, so it dies
with Orbit, crashes included.

- Measured on a test page: a scroll reaches the screen in 16–20 ms (median), and decoding a frame takes about 4 ms.
- Mouse, keyboard, text input methods (IME), the clipboard and the page's cursor shape all work.
- Page dialogs, file pickers and downloads work.
- Settings › General › Preview picks Automatic, Chrome or the system web view. On Linux, Automatic means Chrome whenever one is installed.
- **Pick element** and **Add screenshot** put the picked element (its selector, HTML and a crop) or a captured region in the composer as context. Both appear as chips in sent messages.

**Batch 4, projects and threads.**

- A project's default agent, model, access level and worktree choice apply wherever a thread starts: Home, the palette, issues and pull requests, automations, bots and `orbit new`. The access level is stored in `project-access.bin` on the engine side; it is never Full.
- A project's name resets to its folder's name.
- Ctrl+Alt+N starts a thread without a project.
- `orbit://new?prompt=…&project=…&agent=…&model=…` prompt links fill Home's composer and never send. Copy prompt link is in the palette.
- Pin project (kept on this computer).
- New project creates a folder, runs git init, and opens a thread in it.
- Open with lists the installed editors.
- `/compact` is in the slash menu, for Claude.
- Pull request and issue chips show in sent messages.

**Batch 4, platform.**

- **History paging:** a thread opens with its newest whole turns, and earlier turns load as you scroll up, with Try again on errors. Find, search jumps, Copy as Markdown and side chats load as far back as they need. A 13,000-item thread used to send 6.1 MB to the window and take 674 ms to lay out; now it sends 19 KB and takes 5 ms ([BENCHMARKS.md](../BENCHMARKS.md)).
- **`orbit://` links:** Orbit registers itself to open them (on Linux; on Windows through the registry; on macOS through the app bundle's Info.plist). A link opened while Orbit runs goes to the running window.
- **`orbit pair`:** prints the pairing link and a QR code. Agents can't call it.
- **Dock badges:** the count of threads that need you now shows on the macOS dock and the Windows taskbar too.
- **Code blocks:** a wrap toggle, with its default under Settings › Chat. Off, lines stay whole and scroll sideways.
- **ACP:** Orbit asks agents for ACP v1 and names v2-only agents clearly.

**Decision follow-ups.**

- The one-hour restart rule.
- Claude Code's "Always" only as Claude suggests it.
- Paste into the terminal instead of run.
- Ctrl/Cmd+Shift+O for Add project.

## Skipped, and why

- **History paging still reads the whole log on the host:** the store reads all of it (about 4 ms for 13,000 items) and sends only the page. Reading backwards from disk needs a new log frame format.
- **Code-block wrap per block:** the toggle applies to all code blocks of one reply. Per block needs a GPUI Kit change.
- **Pinned diff headers and loading files on demand in review:** not done in WP6.
- **macOS and Windows code:** the dock badge, link registration and link opening on those systems have never been compiled (only Linux targets are installed here). They need a CI build before a release.
- **DevTools for Chrome pages:** Chrome's inspector can reach a headless page only over a debugging port, which any program on the computer could then use.
- **Snap and Flatpak Chrome:** Flatpak doesn't pass the pipe, and Snap confinement hides Orbit's data folder.
- **Screen recording:** only screenshots.
- **`/compact` for Codex and OpenCode:** each compacts through its own server call, which needs a new provider operation.
- **"from {child}" on a subagent's approval:** not done.
- **Downloading binary-only ACP agents:** this needs streamed downloads, checksums and archive extraction with path checks, which is a security surface of its own. These agents say "Install … first".
- **An `orbit` CLI command for providers:** CLI commands are also MCP tools for agents, and agents should not set their own secrets or start updaters.
- **Accent color per agent:** it needs a new logged field on `ProviderInstance`.
- **Click-to-inspect on the real window:** GPUI hit testing knows elements, not which theme role painted them. The editor inspects a labelled sample instead.
- **Open VSX theme search:** not in the plan's spec.
- **Unassigning keys and editing `when` clauses on the Keyboard page:** the file still supports both.

## Still open (P1 rows not Done)

- **Context chips:** citations from the timeline are not chips yet. Terminal excerpts, review comments, files, images, threads, pull requests, issues, picked elements and screenshots all are.
- **ACP v2 with v1 fallback:** v2 is still a draft spec that changes the turn flow, and no shipping agent uses it. Orbit speaks v1 and refuses v2-only agents with a clear message.

## Product decisions

Already made by you:

- The base font is 15px.
- No contrast slider.
- Keep the name "run target".
- GitHub stays gh-only.
- Orbit runs natively on Wayland.
- The restart rule: the setting decides, within one hour.
- Claude's "Always" applies only Claude's own suggestions.
- Code blocks are typed into the terminal, not run.
- Ctrl+Shift+O adds a project.

Waiting for you:

1. Automatic update checks contact registry.npmjs.org and the ACP registry hourly and when an agent is found, with no setting to turn them off. Add one?
2. Keyboard page reset is per command (all its keys), not per key.
3. Keyboard conflicts are flagged only for the same keys in the same context. A context binding that overrides a global one counts as precedence, not a conflict.
4. Theme families are grouped by name, so Catppuccin's four variants and Tokyo Night's three are separate one-mode cards. Group them by file instead?
5. Clicking a one-mode theme's card sets only its half, while picking it in the palette also switches the mode so the pick shows.
6. Custom themes are listed right after Orbit's, not last as in T3.
7. Escape or Cancel in the theme editor drops edits without asking.
8. The page is still named "Agents", not T3's "Providers".
9. Agent cards have a sixth status, "Not working", for an agent that is installed but fails its probe.
10. Should a release build register `orbit://` links on its first start without asking (what it does now, unless another app already handles them), or only from the Settings button?
11. Chrome keeps the display scale it started with. If Orbit moves to a monitor with a different scale, pages stay at the old scale until every preview has been closed. Should Chrome restart instead?
12. The workspace's dev profile builds `zune-jpeg` and `base64` optimized (opt-level 3), so debug builds decode preview frames in 4 ms instead of 43 ms. Keep it?
13. From earlier batches:
    - Side-chat approvals in the Inbox.
    - Home's glyph for a failure you have seen.
    - Whether "viewed" marks persist.
    - Pinning a project (needs a logged field).
    - The format of "Copy prompt link".
    - A "New project" flow.
    - Client-side decorations on X11.
    - What the quit confirmation covers.
    - The Fleet chord (Ctrl+Alt+F) and the effort keys.

## Screenshots

Every settings page in light and dark is in `.dev/shots/final/` (open
`index.html` there), plus the Chrome preview with the agent banner
(`banner-x11-*` and `banner-wayland-*`). The folder is not committed: it is local to this
machine. Per-package before and after shots are in `.dev/shots/<package>/`.
The final captures use stand-in agent CLIs and a temporary home folder, so
no real account appears. Some earlier per-package captures of the Agents
page (in `.dev/shots/wp9-settings/` and `wp8-providers-engine/`) do show the
real signed-in account. Don't share those.
