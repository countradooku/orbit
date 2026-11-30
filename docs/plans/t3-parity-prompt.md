# Prompt: close every gap with T3 Code, rebuild Settings and the theme switcher, and polish the UI

Hand this whole file to Claude Code in the Orbit repo. Use multi-agent orchestration ("use a workflow"): the work packages below are written to run in parallel once WP0 lands.

---

## Your job

Orbit is a native Rust/GPUI (gpui-kit) desktop app for running coding agents. T3 Code (pingdotgg/t3code, Electron/React) is the main competitor. Your job:

1. Close every remaining P0/P1 gap with T3 Code.
2. Rebuild Settings and the theme switcher so they look and work at least as well as T3's.
3. Polish the rest of the UI where T3 is visibly better.
4. Keep everything where Orbit is already better than T3 (listed at the end). Do not regress it.

The gap list below was checked against the code on 2026-11-30, row by row. Line numbers drift: re-read each file before you edit it.

### Ground rules

- **Read first:** `docs/DESIGN.md`, `docs/PARITY.md` (path prefixes are at its top), `docs/research/t3code.md`, `docs/research/t3code-settings.md`, `docs/STATUS.md`. Load the `gpui-kit` and `gpui-kit-design-guides` skills before any UI work, and follow the Coding Guides and Design Guides.
- **T3 source for reference:** `git clone --depth 1 https://github.com/pingdotgg/t3code` into a scratch directory. It is reference material only: never copy code verbatim, never run its scripts. UI lives in `apps/web/src/components/`, global tokens in `apps/web/src/index.css`, and theme palettes in `packages/shared/src/themePalettes.ts`.
- **Engine first, then UI.** New behaviour goes into `orbit-core` behind a `Command`/`Event` in `orbit-proto`, with engine tests (see `crates/orbit-core/src/engine/tests/`). The UI then calls it. Bump `PROTOCOL_VERSION` and keep logged layouts decodable (see the packing-class tests).
- **Each change ships with tests.** Engine behaviour needs engine tests; provider parsing needs replay fixtures (`crates/orbit-core/tests/fixtures/`). UI logic gets unit tests where the gpui-kit test guide allows it.
- **Verify in the running app.** Use the `run` skill and the debug routes and fixture builder (`crates/orbit-core/examples/seed.rs`). Take screenshots of every UI change in both light and dark themes.
- **Performance budgets** stay as in `docs/BENCHMARKS.md`. Re-run the benchmarks after the timeline and sidebar work.
- **Tests:** `cargo test --workspace` must pass, apart from `tests/forge.rs::push_sets_the_upstream…`. That test fails already on machines with `safe.bareRepository=explicit`; fix it by passing `-c safe.bareRepository=all` in the test's `git()` helper.
- **Commits:** one commit per coherent change, in the repo's existing message style ("Area: what changed, in plain words"). Don't push.
- **When you finish a package:** update that package's rows in `docs/PARITY.md`.

---

## WP0: Truth first (sequential, before everything else)

1. **Rewrite `docs/PARITY.md`'s Summary table and "Where the gaps are".** The real P0/P1 counts today are about P0 55 done / 2 partial / 0 missing, and P1 110 / 66 / 24. Flip these rows to Done, after verifying each against the code:
   - P0, Missing → Done: 196, 822, 862, 863.
   - P0, Partial → Done: 320, 323, 367, 423, 561, 609, 614.
   - P1 → Done: 119, 120, 153, 154, 173, 174, 179, 228, 236, 256, 266, 270, 331, 332, 334, 361, 372, 390, 405, 406, 408, 412, 419, 424, 446, 447, 452, 453, 456, 460, 471, 477, 480, 483, 484, 490, 543, 549, 557, 562, 565, 582, 626, 631, 644, 647, 690, 709, 710, 768, 769, 779, 781, 795, 803, 814, 865, 866, 923, 926.

   Re-audit these whole P2 areas, which have landed: automations and schedules, the preview browser, voice, CLI and MCP, issues and more forge hosts, usage, SSH/WSL hosts, plugins, updates and diagnostics, onboarding, minimap, and the files panel. Then update section F.14: only #1 (checkpoint pruning never runs) and #8 (no idle-session policy) are still open.
2. **Fix the two open defects.**
   - **Checkpoint pruning:** call `prune` and `prune_orphans` (`core/git/checkpoint.rs`) on a policy, e.g. after a thread is settled or archived for N days, and from Settings › Maintenance.
   - **Idle-session policy:** release provider processes for threads idle more than N minutes. Never release one with a running turn, a pending request or a background subagent (`Runtime::background`). Make it configurable.

---

## WP1: The remaining P0s

- **Workspace selector: reuse a previous worktree (row 285).** The composer workspace menu (`app/composer/mod.rs`, around line 1098) currently offers "Local" or "New worktree". Add "Previous worktree ▸", a submenu of this project's live worktrees showing branch, age and dirty state. Selecting one creates the thread in it. Also add "New thread in this worktree" and "New thread on {branch}" (row 287) to the thread menu and the palette.
- **Scroll-to-end pill (row 357).** Check whether the gpui-kit scroller already provides one. Then make the pill say "Scroll to end · Working · N queued", as T3's `chat/TimelineOverlays.tsx` does. Show it only when scrolled more than one screen from the bottom, animate it in over 150ms, and gate the animation on reduced motion.

---

## WP2: Worktrees and project scripts

- Searchable base-branch picker with lazy ref loading (288). Recreate a missing worktree folder on the next turn and re-run setup (292). Cleanup policies: inactive N days, after settle, after merge, unchanged and settled, and together with the thread (293). Expose them in Settings › Workspace & Git and preview "would remove N worktrees, X GB".
- Script editor dialog with name, icon, command, a **Test** button, a per-script keybinding and validation (172, 180). Run setup inside the thread's terminal tab and show its exit code (182). Show a "Setting up worktree…" card in the timeline (428).
- "Drop a folder on the sidebar to add it" (141). Welcome page: import active repos from Claude Code, Codex and Pi history (143).

## WP3: Threads and sidebar

- **Threads:**
  - Side chats (`/side`, `/btw`): a hidden child thread in a side panel with its own composer. It inherits the parent's access level; this is an explicit test, because T3 got it wrong (232).
  - Background send: `mod+enter` on a draft starts it and opens a fresh draft with the same workspace settings (201).
  - Custom snooze dialog with a date/time or a duration (259).
  - Home must use the atomic `StartThread` / `CreateThread { initial_message }` instead of `CreateThread` followed by `Send` (195, 203).
  - `mod+shift+n` for a new thread in the current project (192).
- **Undo:**
  - An undo notice for unpin, settle, snooze, archive and discard, in the sidebar and the thread menu as well as the Inbox, with `mod+z` (273).
  - Pause toast timers while the window is unfocused; gpui-kit's keep counting today.
- **Sidebar:**
  - Project filter: multi-select with search, persisted (317).
  - Fuzzy search over titles, branches, PRs and projects (319). Project content search dialog (322).
  - A failed row returns to ready once opened (324).
  - Trailing PR, terminal-running and linked-issue badges (326).
  - Hover card with branch, worktree path, PR, model, terminal state and last error (328).
  - Archive in the thread menu (329). Back/forward history (337).
  - New threads land on top, and activity no longer reorders rows: keep the freeze-under-pointer behaviour, but stop re-sorting on activity (306).
- **Sidebar polish (from the UI study):**
  - On hover, swap the age for a Settle or Wake button (use `group_hover`).
  - Show 1–9 keycaps while the jump modifier is held; the bindings already exist in `actions.rs`.
  - A working time that ticks every second.
  - F2 or double-click renames in place.
  - The project header's + button appears on hover only.
- **Links:** manual PR Link/Unlink (278).

## WP4: Timeline

- History paging from disk past a size cap (356). Remember scroll position per thread beyond the 6 live views (358). Verify that expanding a disclosure keeps the scroll anchored, and add a test (359).
- Sent messages:
  - Attachments in a sent message can be previewed and downloaded; images get a zoomable viewer (365).
  - Context chips render as chips, not as attachments (370).
  - Markdown body clipped at about 176px with a fade and "Show full message".
- File links open the in-app file viewer (382). A subagent transcript dialog (420). The usage-limit banner gets "Resume at reset", "Wake now" and "Cancel auto-resume" (426). A "Compacting…" live label (399, 472). Code blocks get a wrap toggle and "Run in terminal" for shell code (377).
- **Work log, from the UI study:**
  - While a group is live, collapse it to one shimmering line showing the current step. `rows.rs:432` forces live groups open, so the page jumps.
  - Write the group summary as a sentence ("Read 3 files, ran 2 commands") with the main tool's icon, instead of "Worked · N steps".
  - Tool rows: `text_sm`, at least 24px tall, a chevron (rotating 90° over 200ms) only when the row can expand, a timestamp on hover, and output capped at 256px and pinned to the bottom.
  - Reasoning shows a truncated preview while collapsed; when open, the body is capped and follows the live edge.
  - Show the assistant action bar only on the turn's last message, plus an "interrupted" badge.
- Approval buttons are disabled while a response is sending, so a double-click can't send twice. Deny with feedback from the thread card and from the composer (555). Add "always" and cancel decisions (553), provider-supplied labels with a "More" menu (554), and confirm that subagent approvals reach the parent, with a test (559).
- Loading state: 3 skeleton bars instead of a blank div. Empty state: a heading that names the project, instead of "Start the conversation".
- **Background subagents:** these now stay "Running" until Claude Code's `task_notification` arrives (`Runtime::background`; parser handles `task_started` and `task_notification`). Add a "· in background" suffix on the card, and count background agents in the thread's sidebar row so an idle thread with live agents doesn't look finished.

## WP5: Composer

- **Surface:** 16px radius, a two-tone elevation shadow, padding of 16px top and sides and 8px bottom, at least 2 rows, growing to about 15 rows. Banners stack attached to the composer's top edge with a 150ms fade.
- **Primary button:** the icon shows what will happen (send, queue, steer, confirm edit) and changes while the modifier is held. Stop is red, has a "Stopping…" state, and stays visible while a stop is pending, even after you type (481, 488).
- **Model picker:**
  - Bug: the highlighted row is shown only after you type (`composer/model_picker.rs`, around line 277, `&& !query.is_empty()`), so arrow keys move nothing visible.
  - Add a provider rail, favourites and a fixed height.
  - Effort has an up and a down key (527).
- **Chips and attachments:** chips for PRs, previews and citations (454). 64px image tiles with zoom; per-attachment progress and retry (462); HEIC conversion and photo resizing (458).
- **Banners and limits:** a real provider banner, not just a send blocker (497); a "Manage usage" link (499). Cap the visible queue at 2 with "Show more".

## WP6: Git, PRs and review

- **Git:**
  - The branch selector can switch and create branches (646).
  - Git actions gain Pull, Sync, Publish and Init (650).
  - Commit dialog: a file checklist and "commit on a new branch" (652); confirm before committing to the default branch (653).
  - The git action pill shows the step, elapsed seconds and the last output line, then a check.
  - Link PRs by more than branch name (657). A GitHub path that works without `gh`, using a token from the keyring (663).
- **PRs:** list filters (678), a Code tab (683), check logs and rerun (684), merge-state actions (685), a linked-items panel (691), and PR watch with back-off (692).
- **Review:**
  - "Open with…" (600). A "branch changed" banner (617).
  - Rows to expand hidden context lines; check gpui-kit's diff support first.
  - Pinned file headers, and files loaded on demand.
  - Fix the wrong empty message "No files match the filter." when the hide-tests setting hid the files: say "N test files hidden" with a Show button.

## WP7: Terminal

Multiple terminals per thread with splits and extra keys (627, 628). Key passthrough: verify every key and add tests (629). "Jump to latest" (633). Link detection beyond URLs: file:line, opening the in-app viewer (635). Find in scrollback.

## WP8: Providers and approvals settings

Browse the ACP registry (511). An editor for provider instances: binary, args, env, config dir and custom models (514). The Providers page gets env, secrets, custom models and update checks (837). Layout: one card per agent with a status dot, version, "Update now", an enable switch, and collapsible sections.

## WP9: Settings shell and theme switcher (the showcase)

Orbit today renders gpui-kit's stock `Settings` view (`app/settings/page.rs`). It is a flat list of 17 pages; theme choice is three dropdowns; rows are unboxed with 14px titles and 14px descriptions; and reset exists only for a whole page. Rebuild it. Read T3's `components/settings/` (`ThemeSettings.tsx`, `ThemeWireframe.tsx`, `ThemePreviewCircles.tsx`, `settingsLayout.tsx`, `SettingsSidebarNav.tsx`, `settingsSearch.ts`, `KeybindingsSettings.tsx`, `AppearanceSettingsPanel.tsx`, `TypographySettings.tsx`) before designing. Either patch gpui-kit or write Orbit's own row and group renderer, whichever keeps the code smaller.

### Theme switcher (Appearance page)

1. **Colour scheme tiles.** Three tiles in a row (System, Light, Dark), 12px apart. Each is a rounded card with a 140px miniature of Orbit drawn in GPUI from the chosen themes' real colours: a sidebar at 22% width with four rows, a message bubble with two text lines, a composer with an accent send dot, and a floating panel with green, accent and amber status dots. The System tile shows light colours on the left half and dark on the right. Selected: a 2px inset accent ring and a tinted fill. Hover: a light tint. Keyboard focus: a separate neutral ring.
2. **Theme cards grid.** Cards at least 16rem wide with 8px gaps, headed "Theme". Each card has one 56px orb per variant (light, dark). An orb is the theme's background tinted towards white or near-black, with two soft accent glows from opposite corners; use gpui gradients, or fall back to a two-tone split circle. Hover scales the orb to 105%. The picked orb gets a 2px ring and a 20px sun or moon badge.
   - Clicking the card body sets the theme for both modes.
   - Clicking an orb sets that mode only, so light and dark can come from different themes.
   - Custom themes get Duplicate, Edit, Export and Remove.
3. **Live preview, beyond T3.** Orbit re-themes every window in one frame without a flash (`app/theme.rs`). Apply the hovered or focused theme temporarily, put the stored one back on pointer leave or Esc, and save only on click. Do the same in the palette.
4. **Palette and keys.**
   - "Change theme" (mod+alt+a): a submenu of orbs with a "Current" tag and "For light/dark mode" on single-mode themes.
   - "Cycle appearance" (mod+alt+shift+a): System → Light → Dark, with a short notice.
5. **Theme editor, after the above.**
   - Simple mode, "two colours, rest derived": pick Background and Accent, and solve the remaining roles for readable contrast (see T3's `themePalette.ts`).
   - Advanced mode: colour families with a filter box.
   - Import and export gpui-kit theme JSON; import VS Code theme JSON.
   - Click-to-inspect using GPUI hit testing.

### Settings shell

- **Navigation:** group the pages as Preferences / Agents / Code / Connections / More, give each page a unique icon (Agents and Bots share one today), and key pages by name instead of position.
- **Page frame:** body capped at about 56rem wide, 32px between sections.
- **Section and row anatomy:**
  - Each section is a 16px semibold heading above a rounded card with a faint border and fill; rows are divided by hairlines and padded 16px across and 12px down.
  - Title at 14px medium; description at 12px muted, capped at about 42rem.
  - The control sits on the right, with 32px between text and control; the row stacks below about 32rem.
- **Reset per row:** an undo icon with a tooltip, shown only when the value differs from the default. Keep "Reset all" on the page.
- **Search:**
  - `/` and `mod+f` focus the search box.
  - Match word by word over title, page and keywords. Rank exact title, then prefix, then substring, then all words.
  - Show results as a list with the page name, navigable with arrows, Enter and Esc, plus "No settings found".
  - Enter jumps to the row and pulses a 2px ring twice (none with reduced motion), opening a collapsed "Advanced" area if needed.
  - Settings rows also appear as a group in the command palette.
- **Controls:**
  - A real slider with a value badge: interface size, code and terminal font size, chat width.
  - A font family picker (installed fonts) next to a px size, with a live code and diff sample under the row.
  - A collapsible "Advanced" area at the bottom of busy sections.
  - Contrast slider: product decision. `docs/research/t3code-settings.md` deliberately treats contrast as a theme property, so ask before adding one.
- **Keyboard page:** editable.
  - A search box.
  - Click a key chip to record a shortcut; Esc restores the old one.
  - "Conflicts with X" warnings, per-binding reset, and Add binding with a command picker.
  - Write to the existing bindings file through `app/keymap.rs`, with live reload.
- **Missing pages:** Diffs, Chat and Maintenance (823). Maintenance holds storage, checkpoint pruning, worktree cleanup and diagnostics.
- **Missing settings:** font families (829), keep-awake while agents work (832), auto-resuming a turn cut off by a restart (833), and remembering window size, position and maximised state (841).
- **Small fixes:**
  - Spell "colour"/"color" one way throughout.
  - The colour-blind diff palette is a switch, while the mapping doc calls it a theme choice: make the code and the doc agree.
  - Text fields stop using a fixed width.
- **Keep** instant apply with the 400ms debounced sync to the engine and echo suppression (`app/settings/mod.rs`).

## WP10: Global UI system (do early; other packages build on it)

1. **Type scale.** Orbit's rem is 14px (`theme.rs` `BASE_FONT`; gpui-component's `set_rem_size`), so `text_xs` is 10.5px and `text_sm` is 12.25px, and `text_xs` is Orbit's most common size. Ordinary text is smaller than T3's metadata. Move row text (tool rows, sidebar titles, picker rows) to `text_sm` and keep `text_xs` for metadata. Alternatively raise `BASE_FONT` to 15 and re-check density. Decide with screenshots side by side.
2. **Radii:** add a 16px step for floating surfaces (composer, popovers, dialogs). **Elevation:** a two-tone shadow for the composer and popovers. Keep the rest flat.
3. **Reduced motion.** None of Orbit's own animations check `cx.reduce_motion()`: the sidebar row move, the glyph fade and pulse, the spinner, the inbox entrance, and the animations in `rows.rs` and `forge/glyph.rs`. Gate every one; `DESIGN.md` §4 promises it. Add a test or debug route that lists ungated animations.
4. **Keyboard focus.**
   - Sidebar rows, tool rows and cards are focusable, with a 2px inset ring.
   - Enter and Space expand.
   - F6 cycles regions: sidebar, timeline, composer, side panel.
5. **Shortcut tooltips:** replace the 6 typed-in shortcuts with `tooltip_with_action`, so they follow the keymap and macOS keys: `thread/mod.rs`, `composer/mod.rs`, `composer/model_picker.rs`, `review/mod.rs`, `thread/terminal.rs`, `project/runs.rs`.
6. **Header:**
   - The thread title is a menu button (chevron on hover); double-click renames in place; right-click opens the thread menu.
   - Header buttons drop to icons below about 720px.
   - The run control's primary button is the last-run script, with "Add project action…" when there are none.
7. **Command palette:**
   - A footer of key hints, with match highlighting and the reason a row matched; gpui-kit's `Command` has `.footer()` and `.highlight_matches()`.
   - Submenus with Backspace to go back: themes, projects, "New thread in…".
   - Rank threads by recency plus frequency, and remember the last pick per query.
   - Missing actions: restart the agent session (813), a content search mode (796), and the other modes and groups in rows 810-815.
8. **Error toasts** get Copy and a details disclosure.
9. **Keys and window:**
   - Shift+F10 and arrow keys navigate the sidebar (785).
   - Confirm before quitting while agents work (786).
   - Ctrl+O must not open Add project (771).
   - A numeric dock or taskbar badge (867).
   - A QR code and a link for pairing a device (889).

---

## Keep these: Orbit is already better than T3

Don't regress any of these, and add a test where one is missing:

- **Sidebar:**
  - The peek card answers, approves and replies inline.
  - Rows glide when they move (220ms, ease-out-quint), and the order freezes while the pointer is over the list.
  - Project headers show a count per status; there is a multi-select bulk bar.
- **Palette:** `#` full-text search, threads that need you ranked first, and keycaps read from the live keymap.
- **Timeline:**
  - The turn-end footer: cost, tokens, ±, Review, Undo turn.
  - Per-row exit codes, inline edit diffs, retry folds with reasons, live subagent cards, and a find bar that never covers the match.
  - Opening a 3,000-item thread takes 2.5ms.
- **Review:** word-level highlights, revert and comment per change, keyboard navigation, conflict warnings, and a colour-blind palette.
- **Composer:** queue reorder, edit and "Send now"; paste-to-attachment; Force stop after 4s; number keys answer questions.
- **Engine:**
  - Honest status (an unverified state, evidence ranked hook > OSC 7501 > heuristic).
  - Atomic, host-side settings and drafts; one native `orbitd`; no theme flash.

## Definition of done

- **PARITY.md:** no P0 rows open; every P1 row is Done or carries a written reason it is deliberately different. The Summary table is recomputed by a script, not by hand.
- **Settings and the theme switcher** match the spec above. Screenshots of every settings page, in light and dark, go in the final report.
- **The UI items in WP4, WP5 and WP10** are in, with before and after screenshots.
- **Checks:** `cargo test --workspace` and `cargo clippy --workspace --all-targets` pass, and the benchmarks are within budget.
- **Final report:** what changed per package, what was skipped and why, and anything that needs a product decision (the contrast slider; type scale 14 vs 15).
