# T3 parity: final report

The plan is [t3-parity-prompt.md](t3-parity-prompt.md). The work is on branch
`fix/issues-and-ui-polish`: 271 commits since `4e3180e` (306 files, about
55,500 lines added), not pushed. Each work package was built in its own
worktree by one agent, reviewed and fixed by a second, then merged here and
checked as a whole.

## Where it stands

| Check | Result |
| --- | --- |
| P0 rows open | 0 of 57 |
| P1 rows | 198 Done, 2 Partial with a written reason (see "Still open"), 0 Missing |
| PARITY summary | 623 rows: 301 Done, 66 Partial, 243 Missing (all P2), 13 N/A; recomputed by `scripts/parity-summary.sh` |
| `cargo test --workspace` | passes. Five timing tests can fail under heavy load and pass when run alone (listed below) |
| `cargo clippy --workspace --all-targets` | no warnings |
| Benchmarks | within a few percent of before the work ([BENCHMARKS.md](../BENCHMARKS.md), "After the T3 parity work") |
| Log schema / protocol | schema 6 (schemas 4 and 5 still read, through `legacy::v5`); protocol 21 |

Tests that can fail under load and pass alone:
`instance::tests::a_second_launch_reaches_the_first`,
`engine::tests::status::terminal_hooks_reach_the_thread_and_unknown_tokens_do_not`,
`tests/git.rs watcher_coalesces_bursts_and_ignores_noise`,
`tests/forge.rs links_follow_the_branch_and_can_be_made_and_removed_by_hand`,
`git::worktree::tests::ports_skip_taken_blocks` (it probes real ports),
`engine::tests::worktrees::cleanup_policies_preview_then_remove_only_what_they_allow`,
and orbit-browser's `a_real_chrome_loads_draws_and_takes_a_click` (it drives
the installed Chrome, and is skipped where there is none).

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

**Batch 5, the open decisions built.**

- **Themes:**
  - Each bundled theme file is one card: Catppuccin with four orbs, Tokyo Night with its variants. A custom file or a plugin is also one card.
  - Each orb names its variant in a tooltip and an accessible label.
  - The palette's Change theme shows one row per family. A search also lists matching variants ("mocha" finds Catppuccin Mocha).
- **One rule for one-mode themes:** a pick from a card or the palette sets that mode's theme and never changes the color scheme. If the window shows the other mode, a notice says so and offers "Use dark now" (or light).
- **Theme editor:** leaving with unsaved changes asks "Discard changes to "<name>"?" (Discard / Keep editing). This applies to Escape, Cancel, the X and the editor's own key. With no changes it closes at once. Escape while the pointer only rests on a theme card ends the preview without leaving Settings.
- **Keyboard:** each key the bindings file changed has its own undo button: "Reset to Ctrl+I", or "Remove these keys" for an added binding. The row's "Reset to default" stays when one key reset would not restore the whole command.
- **Agents:**
  - A "Check for new versions" switch, on by default. Off, the engine makes no automatic npm or registry calls, while Check again still works. It is kept in `providers.bin`, whose format has a migration.
  - `/compact` works for Codex (`thread/compact/start`) and OpenCode (session summarize) as well as Claude.
- **Chrome preview:**
  - Each page follows its window's display scale live, with no restart.
  - Released mouse buttons are reported correctly.
  - Keys held when the page loses focus are released.
  - Middle-click pages are closed or routed instead of staying hidden.
  - A download whose name is taken is saved under a free name, with a notice naming the file. This fixes a bug: before, Chrome wrote over the existing file.
- **New project:** when `git init` fails, the empty folder Orbit made is removed and the reason is shown.
- **Side chats:**
  - A side chat's approval or question is in the Inbox as "Side chat · <thread>", counts toward the badge and notifications, and opens its thread with the side panel on it.
  - A side chat closed unused is deleted.
  - Archiving a thread archives its side chats, and unarchiving brings them back.
  - Deleting a thread deletes its side chats and the automations that continue it. The confirmation names them.
  - A side chat gets its thread's restrictions (lower access, plan mode), never more freedom.
- **Other:**
  - Home shows the sidebar's glyph for a failure you have seen.
  - Viewed marks in a pull request's Code tab last across restarts, and carry over to a new commit where the file's change is the same. Marks older than 30 days are dropped.
  - The quit confirmation names the agents that stop, and promises a continued turn only where Settings allows it.
  - The review turn picker names turns not paged in yet.
  - The Hosts page's state lines use the description style.
  - A pinned project's pin no longer shortens its name.
  - Emoji project icons fall back to the project's monogram where the system's only emoji font is `COLR` version 1. GPUI on Linux can't draw that format; it is Fedora's default font, and before this the icon showed as a blank square.

## Skipped, and why

- **History paging still reads the whole log on the host:** the store reads all of it (about 4 ms for 13,000 items) and sends only the page. Reading backwards from disk needs a new log frame format.
- **Code-block wrap per block:** the toggle applies to all code blocks of one reply. Per block needs a GPUI Kit change.
- **Pinned diff headers and loading files on demand in review:** not done in WP6.
- **macOS and Windows code:** the dock badge, link registration and link opening on those systems have never been compiled (only Linux targets are installed here). They need a CI build before a release.
- **DevTools for Chrome pages:** Chrome's inspector can reach a headless page only over a debugging port, which any program on the computer could then use.
- **Snap and Flatpak Chrome:** Flatpak doesn't pass the pipe, and Snap confinement hides Orbit's data folder.
- **Screen recording:** only screenshots.
- **"from {child}" on a subagent's approval:** not done.
- **Downloading binary-only ACP agents:** this needs streamed downloads, checksums and archive extraction with path checks, which is a security surface of its own. These agents say "Install … first".
- **An `orbit` CLI command for providers:** CLI commands are also MCP tools for agents, and agents should not set their own secrets or start updaters.
- **Accent color per agent:** it needs a new logged field on `ProviderInstance`.
- **Click-to-inspect on the real window:** GPUI hit testing knows elements, not which theme role painted them. The editor inspects a labelled sample instead.
- **Open VSX theme search:** not in the plan's spec.
- **Unassigning keys and editing `when` clauses on the Keyboard page:** the file still supports both.
- **The theme editor's X button from the keyboard:** a mouse click on X asks before discarding, but Tab to X and Enter closes the sheet at once. GPUI Kit's Sheet has no way to stop a close.
- **A waiting side chat on its thread's sidebar row:** the Inbox, badge and notifications count it, but the thread's row doesn't move to "Needs you". That needs a derived attention state in the sidebar's grouping.
- **Chrome older than about 2024:** without `--screen-info` its pages render at scale 1 (correct size, blurry on HiDPI). The installed Chrome is 158.
- **Emoji in message text on such systems:** only project icons fall back; text emoji still draw blank until GPUI's Linux renderer supports `COLR` version 1.

## Still open (P1 rows not Done)

- **Context chips:** citations from the timeline are not chips yet. Terminal excerpts, review comments, files, images, threads, pull requests, issues, picked elements and screenshots all are.
- **ACP v2 with v1 fallback:** v2 is still a draft spec that changes the turn flow, and no shipping agent uses it. Orbit speaks v1 and refuses v2-only agents with a clear message.

## Product decisions

Made by you:

- The base font is 15px.
- No contrast slider.
- Keep the name "run target".
- GitHub stays gh-only.
- Orbit runs natively on Wayland.
- The restart rule: the setting decides, within one hour.
- Claude's "Always" applies only Claude's own suggestions.
- Code blocks are typed into the terminal, not run.
- Ctrl+Shift+O adds a project.
- Preview in the installed Chrome over the DevTools pipe.

Made on your instruction ("choose the best UI/UX"). Built in batch 5 (above):

- An update-check switch.
- Theme families by file.
- One rule for one-mode picks.
- The editor asks before discarding.
- A reset per key.
- Chrome follows the scale live.
- Side chats in the Inbox, with their lifecycle.
- Home's seen-failure glyph.
- Viewed marks persist.
- Accurate quit wording.

Kept as they are:

| Decision | Reason |
| --- | --- |
| The page stays "Agents" | Orbit says "agent" everywhere |
| The "Not working" status stays | A broken agent must not read as Ready |
| Keyboard conflicts flagged only for the same keys in the same context | A context binding over a global one is deliberate |
| Custom themes right after Orbit's | Themes you made stay in view |
| A release build registers `orbit://` on first start unless another app handles it | Same as other desktop apps; the Settings button stays |
| `zune-jpeg` and `base64` optimized in debug builds | Debug previews decode frames in 4 ms instead of 43 ms |
| X11 keeps the window manager's title bar | It matches the desktop; client-side decorations only on Wayland |
| The quit confirmation asks only when quitting stops agents | Agents the background host keeps are not at risk |
| Fleet on Ctrl+Alt+F | No clash |

## Screenshots

Every settings page in light and dark is in `.dev/shots/final/` (open
`index.html` there), plus the Chrome preview with the agent banner
(`banner-x11-*` and `banner-wayland-*`). The folder is not committed: it is local to this
machine. Per-package before and after shots are in `.dev/shots/<package>/`
(batch 5: `wp14-themes-keys`, `wp15-agents-preview`, `wp16-inbox-threads`;
`wp16-inbox-threads/home-dark-before.png` is mislabeled and is really light).
The final captures use stand-in agent CLIs and a temporary home folder, so
no real account appears. Some earlier per-package captures of the Agents
page (in `.dev/shots/wp9-settings/` and `wp8-providers-engine/`) do show the
real signed-in account. Don't share those.
