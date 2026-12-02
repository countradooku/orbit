# Orbit ↔ T3 Code parity checklist

Every user-facing T3 Code feature from `docs/research/t3code.md` §1, one row each, with Orbit's status verified by reading Orbit's code. T3's known bugs (§5 and the per-section lists) are in section F at the end.

**Snapshot.** Every row that was not Done was re-verified against Orbit's code on 2026-12-02 (WP0 of docs/plans/t3-parity-full-prompt.md): about 75 rows moved up (to Done, or from Missing to Partial), and stale notes and locations were corrected. Done rows keep their 2026-11-30 evidence. Rows changed that day carry the evidence in their location column. Line numbers in locations drift.

**Path prefixes.** Orbit: `app/` = `crates/orbit-app/src/`, `core/` = `crates/orbit-core/src/`, `proto/` = `crates/orbit-proto/src/`, `net/` = `crates/orbit-net/src/`, `term/` = `crates/orbit-terminal/src/`, `orbitd/` = `crates/orbitd/`. T3 (repo-relative): `web/` = `apps/web/src/`, `srv/` = `apps/server/src/`, `desk/` = `apps/desktop/src/`, `ct/` = `packages/contracts/src/`, `sh/` = `packages/shared/src/`, `doc/` = `docs/user/`. `#nnnn` is a T3 GitHub issue.

**Status.** **Done**: works end to end in the app, or a deliberate difference with its reason written in the row ("Deliberately different: …"). **Partial**: some of it exists (often engine or library code with no UI, or a narrower UI); the "Better" column says what is missing. **Missing**: nothing usable. Former **N/A** rows (T3's hosted cloud, accounts, mobile app) now name their Orbit-native target (a self-hostable relay, peer-to-peer pairing, the native mobile apps) or say why they are deliberately different.

**Priority.** **P0**: core daily workflow. **P1**: frequent. **P2**: occasional.

## Summary

The table is computed from the rows by `scripts/parity-summary.sh` (run it after changing a row; `--check` fails when it is stale).

<!-- summary:start -->
646 feature rows (sections A to D).

| Status | Rows | P0 | P1 | P2 |
|---|---:|---:|---:|---:|
| Done | 340 | 57 | 198 | 85 |
| Partial | 103 | 0 | 2 | 101 |
| Missing | 203 | 0 | 10 | 193 |
| N/A | 0 | 0 | 0 | 0 |
| **Total** | **646** | **57** | **210** | **379** |
<!-- summary:end -->

Where the gaps are (2026-12-02):

* **P0 is closed.** Every P0 row is Done.
* **P1: twelve rows.** Two desktop rows are still Partial; the other ten are the new mobile rows (shared core, encrypted transport, pairing, hosts, thread list, Inbox, timeline, approvals, composer, push).
* **P2 is where the work is:** 101 Partial and 193 Missing rows, many of them UI on top of engine features that exist.
* **No N/A rows remain.** The 13 former N/A rows are Done with a deliberate-difference reason (product telemetry, the T3 feedback card and agent feedback modes) or with evidence (new devices need approval, as pairing already works), or Missing with an Orbit-native target (relay, guest links, mobile push, prompt links on a phone).
* **The three Mobile rows are split** into 26 rows, one per mobile feature (section D, Mobile).
* **Section F.14's defects are all fixed**, the last two (checkpoint pruning and the idle-session policy) on 2026-11-30.

The remaining work is planned in work packages WP1 to WP14 and the mobile track M0 to M7 (docs/plans/t3-parity-full-prompt.md); each package updates its own rows here when it lands.

---

## A. Projects, threads, sidebar

### Projects: model and persistence

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Project record persisted on the host (id, name, path, order) | ct/project.ts, srv/project/ProjectService.ts | Done | proto/model.rs:14, core/engine/orchestrator.rs:617, core/store.rs:1 | Small meta log, not an event store that reached 33 GB (#28903). | P0 |
| Per-project default model | ct/project.ts (`defaultModelSelection`) | Done | proto/workspace.rs (`new_thread_config`), app/project/mod.rs (`new_thread_config`), app/project/settings.rs (`agent_field`), app/home.rs, app/palette/commands.rs, app/forge/mod.rs, app/automations/mod.rs, bots/hub.rs, cli/exec.rs, cli/forge.rs, cli/automation.rs | Settings › Projects › New threads › Agent and model: a menu of each installed agent’s models, Last used, or the last used model with its options, with a reset. One rule (`orbit_proto::new_thread_config`) gives every new thread in a project its agent: Home, the palette’s new worktree thread, issues and pull requests (also `orbit pr checkout`, `pr fix-checks` and `issue start`), new automations and recipes (also `orbit automation create`), chat bots and `orbit new`. Side chats keep their parent’s agent; an automation keeps the agent it was saved with. | P1 |
| Per-project default workspace mode (local or worktree) | ct/project.ts (`defaultThreadEnvMode`) | Done | proto/workspace.rs (`new_thread_on_worktree`), app/project/mod.rs (`worktree_by_default`), app/project/settings.rs, app/home.rs, app/forge/mod.rs | Settings › Projects › New threads › Start on a worktree (As in Settings › Workspace, Always, Never). Home’s workspace picker and starting from an issue follow it; the palette has its own New thread in a new worktree. Automations keep the place they were saved with (their own target). | P1 |
| Logical project grouping by repository identity (repository / repository_path / separate) | client-runtime/state/projectGrouping.ts, web/sidebarProjectGrouping.ts | Missing | | Worktrees and clones of one repo fold under one project automatically. | P2 |
| Per-checkout grouping override | web/components/settings/ProjectSettingsPanel.tsx:90-145 | Missing | | Override lives on the checkout row, no separate settings maze. | P2 |
| Checked-in project file (icon, workspace mode, submodules, ignoreRepositories, worktreeLayout, sparse patterns, scripts) | ct/t3ProjectFile.ts, srv/project/T3ProjectFileLoader.ts | Partial | core/engine/workspaces/import.rs (`import`, `OrbitToml`), core/engine/workspaces.rs (`project_added`, `import_project`), app/project/settings.rs (`import_field`), docs/orbit-toml.md | `orbit.toml` (name, icon, base branch, worktree, ports, include, env, setup/teardown scripts, run targets, agent) is read when a project is added and on Settings › Projects › Import…, which also reads `conductor.json`, Codex environments, `devcontainer.json` and `package.json`. Still missing: `t3.json`, and submodules, ignoreRepositories, worktree layout and sparse patterns. | P2 |
| Settings resolution order: project, environment, checked-in file, default | doc/project-settings.md | Partial | proto/workspace.rs (`new_thread_config`, `new_thread_on_worktree`), core/engine/workspaces/import.rs (`import`) | A project's own setting wins, else the app default (Settings › Workspace, last used agent); checked-in files merge weakest to strongest with `orbit.toml` last. The file is copied into the project's settings (on add or Import…), not kept as a live layer, there is no per-host (environment) layer, and no indicator shows which layer won. | P2 |
| Tracked-folder rescan (every 30 s) | srv/project/ProjectService.ts:193 | Missing | | File-watcher driven (core/git/watch.rs), never a timer; idle refresh loops caused CPU burn (#4773). | P2 |

### Projects: adding

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Add a local folder as a project (folder picker) | web/components/CommandPalette.tsx, CommandPaletteAddProject.tsx | Done | app/shell.rs:185, core/engine/orchestrator.rs:617 | Canonicalised and de-duplicated; uses the existing checkout, no clone or OAuth (Conductor complaint). | P0 |
| Add folder by typed path with autocomplete (palette browse mode) | web/components/CommandPalette.logic.ts | Partial | app/hosts/browse.rs (`BrowseView`), app/shell.rs | For a project on another host, Add project opens a folder browser listed by the host (`HostCommand::ListDir`) with a path field (Enter goes there). No completion while typing, not in the palette, and a local host uses the system's folder dialog. | P2 |
| Relative path resolved against the active project | web/components/CommandPalette.tsx | Missing | | | P2 |
| New project: create a named repo (`git init --initial-branch`) under a base folder | srv/project/ManagedProjectFolders.ts:393-510 | Done | app/project/new_project.rs (`NewProjectForm`), core/engine/workspaces/access.rs (`init_project_folder`), app/palette/commands.rs (New project…) | New project… (palette, Add menu) asks for a name and a parent folder; the host makes the folder, runs `git init` (git's own default branch), removes the folder if init fails, and adds it with Home ready. Works on remote hosts. Deterministic action, no agent in the loop. | P2 |
| New project with a private repo created on the host and cloned ("Create & Clone") | srv/project/ManagedProjectFolders.ts | Missing | | Through the user's own `gh`/`glab`, least privilege. | P2 |
| Clone from URL, `owner/name` shorthand or provider picker, with destination confirm | web/components/CommandPaletteAddProject.tsx, srv/vcs/CheckoutCloner.ts | Partial | app/onboarding/flow.rs (`start_clone`), app/onboarding/sample.rs (`parse_clone_url`) | Only in the first-run guide (also via Settings › About › Run setup again), on this computer: https/ssh/git@ URLs or GitHub `owner/repo`, a chosen parent folder, refusing an existing destination. No provider picker, no SSH-to-HTTPS fallback, no clone on a remote host or from the palette. | P2 |
| Clone progress toast with Cancel / Retry / Remove project, stall detection after 20 s | web/components/ProjectCloneToastCoordinator.tsx, srv/project/ProjectCloneTracker.ts:71-75 | Partial | app/onboarding/flow.rs (`start_clone`), app/onboarding/sample.rs (`clone_progress`) | The first-run clone shows git's own last progress line and its error; no toast, no Cancel / Retry / Remove project, no stall detection. | P2 |
| Open WSL folder | web/components/CommandPalette.tsx | Done | app/hosts/add.rs, app/hosts/browse.rs | Add host › WSL, then Add project browses the distro's folders. | P1 |
| Unarchive a project from the palette | web/components/CommandPalette.tsx | Missing | | Archived projects are unarchived only in Settings › Projects (the Archived switch). | P2 |
| Add project to another machine (clone there, copy up to 200 ignored files) | web/components/AddProjectToMachineDialog.tsx, web/lib/addProjectToMachine.ts:25-28 | Missing | | | P2 |
| Drop a folder on the sidebar to add it | web/components/sidebar/SidebarFolderDrop.tsx | Done | app/sidebar.rs:1201, app/project/mod.rs:43 | Dropping folders anywhere on the sidebar adds each as a project and opens Home on it; files are ignored with a notice, and a remote host says to use Add project… instead. | P1 |
| Dropped files on the sidebar rejected with guidance | web/components/sidebar/SidebarFolderDrop.tsx | Done | app/project/mod.rs (`add_dropped_folders`) | Files dropped without a folder get "Drop a folder to add it as a project."; on a remote host, a notice says folders from this computer can't be added there. Attaching to the hovered thread is not offered. | P2 |
| Welcome-page import: scan Claude Code / Codex / Pi history for active repos | web/components/onboarding/WelcomePage.tsx, srv/project/AgentSessionScanner.ts:85-92 | Done | app/onboarding/import.rs:34, core/engine/workspaces/history.rs:52 | The first-run project step lists repositories Claude Code, Codex and Pi worked in during the last month (read-only `FindRepos`; worktrees count as their main checkout, known projects left out), with agents and age; nothing is preselected, Add adds the picked ones. | P1 |
| Import review: pre-checked candidates, Select all / none, clones grouped, 200 messages per conversation | srv/project/AgentSessionImporter.ts, doc/welcome-page.md | Partial | app/onboarding/import.rs (`RepoImport`), core/engine/workspaces/history.rs | The first-run list has a checkbox per repository found (with agents and session counts; worktrees count as their main checkout). Nothing is pre-checked, no Select all / none, and conversations themselves are not imported. | P2 |
| Reopen the welcome page from Settings / About | web/components/onboarding/FirstRunGate.tsx | Done | app/onboarding/mod.rs, app/onboarding/flow.rs | First run detects agents (exact install and sign-in steps), theme with a live preview, a project by folder or clone, and a first task; Settings › About › Run setup again; an activation checklist on Home. | P2 |
| Native fork of imported Claude sessions (history worker) | srv/claudeHistoryWorker.ts | Missing | | | P2 |
| Import T3 Code's own threads (statev2.sqlite) | doc/thread-migration.md | Missing | | Lets T3 users switch without losing history. | P2 |

### Projects: settings, icons, pin, archive, removal

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Project settings panel (name with reset to default) | web/components/settings/ProjectSettingsPanel.tsx | Done | app/project/settings.rs | Settings › Projects edits the name (its row reset puts back the folder’s name), icon, base branch, the New threads section (worktree, agent and model, access, each with a reset), scripts, run targets, files, ports and environment. | P1 |
| Remove a project (entries and threads; files never touched) | srv/project/ProjectService.ts:777 | Done | app/project/settings.rs:272, core/engine/orchestrator.rs:787 | "Remove project…" states the thread count, says files are untouched, offers "Archive instead". | P1 |
| Remove one checkout / remove the project on every machine | web/components/settings/ProjectSettingsPanel.tsx | Missing | | | P2 |
| Settings scope sentence ("Applying settings for {project} on {env}", Mixed, Reset all) | web/components/settings/SettingsScopeSentence.tsx, SettingInheritance.tsx | Missing | | | P2 |
| Project icon override (Lucide, emoji, monogram, custom image) | web/components/settings/ProjectIconPickerDialog.tsx | Partial | proto/workspace.rs (`ProjectConfig::icon`), app/project/settings.rs (Icon field), app/project/mod.rs (`mark`) | Settings › Projects › Icon takes one emoji or up to two letters (also from `orbit.toml`); empty shows the monogram. No picker dialog, no Lucide icons, no custom image. | P2 |
| Project icon auto-detection (favicon candidates, `<link rel=icon>`) | srv/project/ProjectFaviconResolver.ts:41-80 | Missing | | Detected once on add and on file-watch change, not per render. | P2 |
| Two-letter monogram fallback with palette colour | web/components/ProjectMonogram.tsx | Done | app/ui.rs (`Monogram`, `initials`), app/project/mod.rs (`mark`), app/sidebar.rs, app/palette/commands.rs, app/inbox.rs | Initials on a tint from an 8-colour theme palette seeded by the project id, so a project keeps its colour everywhere; also replaces an emoji icon the system can't draw. | P2 |
| Pin a project (sorts first in pickers and sidebar) | web/components/ProjectPinButton.tsx | Done | app/prefs.rs (`pinned_projects`), app/sidebar.rs, app/palette/commands.rs | Pin or Unpin project from the project’s menu or the palette; pinned projects come first in the sidebar, Home’s picker and the palette, with a pin in the row’s last slot. Kept per computer. | P2 |
| Manual project order | client settings `sidebarProjectSortOrder=manual` | Partial | proto/model.rs (`Project::order`), app/prefs.rs (`pin_rank`), app/sidebar.rs | Pinned projects come first in the order pinned; the rest keep the order they were added (`order` is set on add only). No drag or move-up/down reorder. Manual order broke in T3 (#27062); keep it in the host record. | P2 |
| Archive a project (hidden from pickers, data kept) | ct/project.ts (`archivedAt`) | Done | proto/workspace.rs (`ProjectConfig::archived`), net/state.rs (`active_projects`), app/project/settings.rs (Archived switch, `confirm_remove`), core/engine/workspaces.rs (`set_project_config`) | Settings › Projects › Archived hides it from the sidebar and pickers and stops watching it; threads are kept. Remove project… offers Archive instead. | P2 |
| Multi-repo projects (repos one or two levels down) | doc/multi-repo-projects.md, web/components/settings/ProjectRepositoriesSettings.tsx | Missing | | #1453 (33 reactions); one review across repos. | P2 |
| Track extra folders anywhere (up to 128), suggestions from `.code-workspace` | web/components/settings/trackedFolders.logic.ts | Missing | | | P2 |
| Repository list states (Git repository / Folder / Missing) | web/components/settings/ProjectRepositoriesSettings.tsx | Missing | | | P2 |
| Auto-pull default branch when clean and without local commits | ct/settings.ts (`defaultAutoPull`) | Missing | | Triggered on fetch result, not a poll. | P2 |

### Project scripts ("Actions")

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Script model (name, command, icon) | ct/project.ts:26-48 | Done | proto/workspace.rs:107, app/project/scripts.rs:86 | Run targets have a name, command, kind (its icon: dev server, tests, lint, build, other) and an address; the key is per computer (`ShellPrefs::target_keys`), since `ProjectConfig` is logged. | P1 |
| Run a script automatically on worktree creation | ct/project.ts (`runOnWorktreeCreate`) | Done | core/engine/orchestrator.rs:959, core/git/worktree.rs:281 | Creating a worktree thread runs the project's Setup script; failure is posted as a warning. | P1 |
| "Wait for it to finish before the agent starts" | web/components/projectScriptEditor.tsx | Done | core/engine/orchestrator.rs:953, core/engine/orchestrator.rs:693 | Thread stays Starting through setup; messages queue and start on WorktreeReady. Always on. | P1 |
| Run on settle / stop on settle | ct/project.ts (`runOnSettle`, `stopOnSettle`) | Missing | | | P2 |
| Preview URL per script, open preview automatically | ct/project.ts (`previewUrl`, `autoOpenPreview`) | Partial | proto/workspace.rs (`ProjectTarget::url`), app/project/runs.rs (`RunDockEvent::Preview`), app/thread/mod.rs (`offer_urls`) | A run target has an address (`$PORT` is the worktree's first reserved port) or one found in its output; the dock's preview button shows it and addresses are offered as preview suggestions. The preview does not open automatically. | P2 |
| Import scripts from the checked-in project file | web/components/settings/ProjectActionsSettings.tsx | Done | app/project/settings.rs (`import_field`, `import`), core/engine/workspaces/import.rs (`import`) | Settings › Projects › Import… reads setup/teardown and run targets from `orbit.toml`, `conductor.json`, Codex environments, `devcontainer.json` and `package.json`/Cargo suggestions, and shows what would change before applying. | P2 |
| Environment-level default script list with per-project override and reset | web/components/settings/useProjectScriptSettings.ts | Missing | | | P2 |
| Top-bar "Run {name}" button with dropdown, add, edit, delete | web/components/ProjectScriptsControl.tsx | Done | app/project/runs.rs (`header_control`, `primary_target`), app/thread/header.rs | "Run {target}" for the target run last in the thread (else the first), and its key, with a dropdown: each target with its state, Restart, Add run target…, Edit ▸ (the editor, which also deletes) and Project settings…; a project with no targets shows "Add run target…" (Orbit says "run target" where T3 says "action"). Icons only in a narrow header. | P1 |
| Script editor dialog (name, icon, command with Test, keybinding, validation messages) | web/components/projectScriptEditor.tsx | Done | app/project/scripts.rs:86, core/engine/workspaces/try_command.rs:33 | Name, icon, command with Test (runs it once in the project folder with its env and a free PORT; shows output and exit code, or stops a server after 8 s and shows what it printed), address, a recorded per-target key with clash checks, and validation under each field. | P1 |
| Per-script keybinding (`script.<id>.run`) | sh/keybindings.ts | Done | app/project/scripts.rs (`key_of`, `set_key`, `bind_keys`), app/prefs.rs (`target_keys`) | Each run target can have its own recorded key (with clash checks) in the target editor; it runs the target in the thread in front. Kept per computer. | P2 |
| Setup runner in a terminal with completion sentinel and 400-char line cap | srv/project/ProjectSetupScriptRunner.ts:138-183 | Done | core/engine/workspaces/worktrees.rs:259, app/project/runs.rs:298 | Setup runs as the "Worktree setup" run in an engine-owned terminal; the thread's dock opens on its tab, the exit code shows there (and as a notice when it fails), and it can be re-run or skipped. No sentinel parsing. | P1 |
| Scripts refused for a worktree an agent requested below Full access | srv/project/WorktreeSetupTracker.ts | Missing | | | P2 |
| Teardown script on worktree removal | ct/t3ProjectFile.ts (`worktreeLayout.remove`) | Done | core/git/worktree.rs (`remove_worktree`), core/engine/workspaces/worktrees.rs (`remove_worktree_now`), app/project/settings.rs (Teardown) | The project's Teardown script (Settings › Projects, or `orbit.toml`) runs before `git worktree remove`; not run when uncommitted changes keep the worktree. | P2 |

### Threads: creation and drafts

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| New thread (`mod+n`) | web/components/Sidebar.logic.ts:816-852, sh/keybindings.ts:113-116 | Done | app/actions.rs:28, app/shell.rs:145, app/home.rs:82 | No picker step: one key, then type; picker is inline in the header. T3 view transitions lagged seconds (#440). | P0 |
| Project picker when several projects are open | web/components/Sidebar.logic.ts:816 | Done | app/home.rs:135 | Defaults to the most recently used project (app/home.rs:68). | P0 |
| New thread in the current project (`chat.newLocal`) | sh/keybindings.ts | Done | app/actions.rs (NewThreadHere), app/shell.rs, app/sidebar.rs (project header +) | `mod-shift-n` starts a thread in the open thread's project (Home otherwise); the project header's + (on hover), its menu and the palette too. | P1 |
| New thread without a project (scratch) | sh/keybindings.ts (`chat.newWithoutProject`) | Done | app/home.rs:151, core/engine/orchestrator.rs:871 | | P1 |
| New thread inherits the last used model, options, mode and access | web/components/Sidebar.logic.ts | Done | core/engine/orchestrator.rs:669, app/home.rs:45 | Fixes #6508 by design: defaults are host state. | P0 |
| Draft promoted to a real thread without losing the view | web/routes/_chat.draft.$draftId.tsx | Done | app/home.rs (start), core/engine/side.rs (begin_thread) | One `Command::BeginThread` makes the thread and sends its first message; a failure puts text and attachments back in the composer and leaves no thread. T3's #27443 (empty thread view) cannot happen. | P1 |
| Drafts persisted per thread (text, attachments, model, context) across restarts | web/composerDraftStore.ts:119 | Done | core/engine/drafts.rs:19, app/composer/drafts.rs:25, app/home.rs:45 | Text and attachments (context refs too) are kept on the host as DraftSaved, saved 400 ms after an edit and on blur, restored on open; the model rides on the thread config or SetDefaults. | P0 |
| "Unsent draft" rows in the sidebar | web/components/sidebar/SidebarDraftBlock.tsx | Partial | app/sidebar.rs (`has_draft`) | A thread with an unsent draft shows a pencil mark (tooltip "Unsent draft") in its row. A draft for a thread not yet created (Home) has no row of its own. | P2 |
| Discard draft with Undo (restores text and attachments) | web/components/sidebar/SidebarThreadUndoNotice.tsx | Done | app/thread_menu.rs (`discard_draft`), app/undo.rs (`offer`) | The thread menu's Discard draft clears it and offers Undo, which saves the old draft (text and attachments) back. | P2 |
| Draft menu: copy path / branch, project settings, discard | web/components/threadActionMenu.logic.ts:35-93 | Partial | app/thread_menu.rs (`build`) | The thread menu has Copy path, Copy branch and (with a draft) Discard draft. No Project settings item, and no separate draft rows to carry the menu. | P2 |
| Home opens a draft in the most recent project | web/routes/_chat.index.tsx | Done | app/home.rs:68 | | P1 |
| Background send (`mod+enter` on a draft starts it and opens a fresh draft) | sh/keybindings.ts (`composer.sendBackground`) | Done | app/composer/send.rs:49, app/home.rs:162 | Ctrl+Enter on Home's draft (when Enter is the send key) and Ctrl+Alt+Enter with any send key start the thread without opening it; the draft clears and keeps the agent, workspace choice and base branch; a note opens the thread. A Ctrl-click on Send does the same. | P1 |
| Multi-model fan-out (one thread and one worktree per selected model) | web/components/chat/useMultipleModelSend.ts | Partial | app/teams/race.rs (`RaceControl`, `start_race`), app/teams/compare.rs, app/home.rs (`arm_race`) | Home's Race ×N runs one prompt as up to 8 candidates, each in its own worktree, and opens a compare view (diff stats, tests, cost, judge, file-by-file diff between two, Keep). A candidate picks an agent but only its default model; no per-candidate model choice. | P2 |
| Thread and first run created atomically | ct/orchestrationV2.ts:3312-3357 | Done | core/engine/side.rs (begin_thread), proto/wire.rs (ThreadBegin), app/home.rs | `Command::BeginThread { project, config, place, text, attachments }`: validated first, and a message that can't be sent removes the thread (worktree and all). Engine test `a_thread_begins_with_its_first_message_or_not_at_all`. | P1 |
| Scratch threads get their own folder | srv/project/ManagedProjectFolders.ts:135-160 | Done | core/engine/orchestrator.rs:878 | | P1 |
| Scratch threads hide branch, diff and worktree controls | web/components/threadActionMenu.logic.ts | Partial | core/engine/orchestrator.rs (`diff`, `workspace_dir`), app/thread/header.rs | Review of a scratch thread now shows the agent's own edits (`edits_diff`) instead of failing, but the header still offers the branch picker (`forge::branches::control`) with no git behind it. | P2 |
| Scratch folder kept when the thread is deleted | srv/project/ManagedProjectFolders.ts | Partial | core/engine/orchestrator.rs (`workspace_dir`) | Kept only because nothing deletes it; no way to find or clean it. | P2 |
| "Turn into project" (promote scratch folder in place, moves sibling threads) | srv/project/ScratchThreadPromotion.ts | Missing | | | P2 |
| Prompt links `/new?prompt=&repo=&provider=&model=&pr=` (never auto-send) | sh/promptLinks.ts, doc/prompt-links.md | Partial | app/instance.rs (`PromptLink`), app/project/prompt_link.rs, app/home.rs (`open_prompt_link`), docs/CLI.md (Links) | `orbit://new?prompt=…&project=…&agent=…&model=…` through the single-instance handler (`orbit-desktop <link>`): fills Home’s composer, picks the project (by name or folder), agent and model this Orbit has, says what it doesn’t, strips invisible characters, never sends or changes access. Copy prompt link in the palette. `orbit://` is registered with the OS (`app/url_scheme.rs`). Still missing: `pr=` (a link names a project, not a GitHub repository). | P2 |
| Prompt-link sanitising (8,000 chars, invisible and tag characters stripped with warning) | sh/promptLinks.ts | Done | app/instance.rs (`PromptLink::parse`), app/project/prompt_link.rs (`resolve`) | Zero-width, direction-mark, BOM and tag characters are stripped and a notice says so; a prompt with nothing visible or over 16,000 characters (Orbit’s limit, not 8,000) isn’t opened. | P2 |
| Thread link with `?prompt=` fills that composer, asks before replacing a draft | web/components/promptLinks/* | Missing | | | P2 |
| Copy prompt link (palette and per message, optionally with repo and model) | web/components/CommandPalette.tsx | Partial | app/project/prompt_link.rs (`copy_from_draft`), app/palette/commands.rs | The palette copies the open composer’s draft as a link, alone, with the project and model, or from a project’s submenu. No per-message Copy prompt link in the timeline. | P2 |
| Hosted-app "where to open" chooser for prompt links | web/components/promptLinks/* | Missing | | Orbit-native target (WP2): an `orbit://` prompt link opens in the desktop app, or in the paired Orbit mobile app on a phone (M1); no hosted web app to choose. | P2 |
| Copy thread reference (`mod+shift+c`, copies the PR URL when one is open) | web/components/Sidebar.tsx:2910-2914 | Partial | app/palette/commands.rs (Copy thread link / Copy pull request link), app/thread_menu.rs (Copy thread ID) | The palette copies the linked pull request's URL, else `orbit://thread/<id>`; the thread menu copies the ID. No default key (`mod+shift+c`) and no link copy in the thread menu. | P2 |
| Pasted thread link becomes a thread chip | web/components/composerInlineTokenPaste.ts | Missing | | Thread chips exist through @-mentions (`ContextChip::Thread`), but a pasted `orbit://thread/…` link stays text. | P2 |

### Threads: titles, fork, side and linked threads

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Seed title from the first prompt | client-runtime/operations/threadTitle.ts | Done | core/engine/orchestrator.rs:832, :1504 | | P1 |
| Title fallbacks for attachment-only messages ("Attached image", "File: {name}") | client-runtime/operations/threadTitle.ts | Partial | core/engine/orchestrator.rs (`title_from`, `display_title`) | Falls back to "New thread"; the attachment's name is not used. | P2 |
| Generated title | srv/textGeneration/* | Done | core/engine/textgen.rs, core/provider/oneshot.rs | After the first completed turn, one cheap call (Claude Haiku or Codex at low effort) on the thread's own account; never replaces a title the user or the agent set; off in `agents.generate_titles`. | P1 |
| Regenerate title (single, bulk) | ct/orchestrationV2.ts (`thread.metadata.update`) | Done | app/thread_menu.rs (`regenerate_title`), app/sidebar.rs (`bulk_regenerate_titles`), core/engine/side.rs (`regenerate_title`) | Regenerate title in the thread menu; Regenerate titles in the sidebar's bulk bar for a multi-selection. | P2 |
| Rename thread (dialog, empty rejected) | web/components/threadActionMenu.logic.ts | Done | app/thread_menu.rs:54 | | P1 |
| Inline rename by double-click or F2 | doc/keybindings.md | Done | app/sidebar.rs (`start_rename`, `end_rename`) | F2 on a focused row or a double-click on the title turns it into a field; Enter saves, Escape or blur cancels. | P2 |
| Thread-title instructions per environment or project | Settings → Threads → Text generation | Missing | | | P2 |
| Title links resolve issue and PR refs | srv/textGeneration/ThreadTitleLinks.ts | Missing | | | P2 |
| Fork from this response | web/components/chat/TimelineAssistantRows.tsx:126-170 | Done | app/thread/rows.rs:828, core/engine/orchestrator.rs:1113 | "Fork from here" on replies (button and menu); ForkThread resumes provider history at that point. | P1 |
| Fork strategies: native fork or portable context handoff | ct/orchestrationV2.ts:226-250 | Partial | core/engine/orchestrator.rs (`fork_thread`), core/engine/sessions.rs (`attach_handoff`) | Fork resumes the provider's own history at the fork point only. A portable context handoff exists for agent switches (`attach_handoff`) but is not offered for forks. | P2 |
| Merge a fork back into its parent | ct/orchestrationV2.ts:3759-3776 | Missing | | | P2 |
| Fork while the source is still running | ct/orchestrationV2.ts (`canForkWhileSourceRunning`) | Missing | | | P2 |
| Side chats (`/side`, `/btw`): hidden thread in a side panel with its own composer | web/components/chat/useSideChat.ts, doc/thread-sidebar.md | Done | core/engine/side.rs, app/thread/side.rs, app/composer/menu.rs, app/inbox.rs | `/side` or `/btw` (slash menu, or typed) starts a hidden child thread (`Thread::side`) that resumes the parent's latest finished turn in a new session, in the same folder, with the same agent, model, **access level** and mode (engine test `a_side_chat_inherits_the_parents_access_and_stays_out_of_lists`; T3 #28110, #29966); `/side` with no question opens an empty one to ask in (`Command::OpenSideChat`). Shown in a panel at the thread's right with its own composer; left out of the sidebar, Fleet, palette, search and notifications. Its approvals and questions are Inbox cards titled "Side chat · <thread>" that count toward the badge and Next thread that needs you, and open as the thread with the panel on that chat (2026-12-01, `inbox::tests::a_side_chat_card_names_its_thread_and_opens_it`). | P1 |
| Link a side chat into the parent ("Add to chat", @-mention) | web/components/chat/useSideChat.ts | Missing | | | P2 |
| Unused side chat deleted on close; parent archive or delete cascades | doc/thread-sidebar.md | Done | core/engine/side.rs (`close_side_chat`, `archive_side_chats`, `restrict_side_chats`), core/engine/orchestrator.rs (`patch_thread`, `delete_thread_with`), app/thread/side.rs | Closing the panel on a side chat nothing was said in deletes it (`Command::CloseSideChat`), and one a crash left behind goes at the next start; archiving the parent archives its side chats and unarchiving brings them back; deleting it deletes them. A parent's lowered access or plan mode reaches its side chats; what it is granted later does not. Engine tests in core/engine/tests/side.rs (2026-12-01). | P2 |
| Open subagent, side and linked threads in a side panel or main view (`sideThreadOpenTarget`) | web/routes/_chat.linked.*.tsx | Partial | app/thread/side.rs (`SidePanel`), app/thread/subagent.rs (`open_subagent`) | Side chats open in a panel beside their thread; a subagent's transcript opens in a dialog. No choice between panel and main view, and linked threads only open as the main view. | P2 |
| Provider switch mid-thread with a budgeted portable handoff | doc/portable-handoffs.md | Done | core/engine/sessions.rs:153, app/thread/rows.rs:540 | Switching instance ends the session and prepends a 6,000-token handoff; the timeline shows a handoff notice. | P1 |

### Threads: lifecycle (pin, settle, snooze, archive, delete, unread)

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Pin and unpin a thread | ct/orchestrationV2.ts (`thread.pin`) | Done | app/thread_menu.rs:121, app/sidebar.rs:63 | | P1 |
| Pinned threads in manual order | `thread.pin.reorder` | Missing | | | P2 |
| Pin shortcut (`mod+shift+p`) | sh/keybindings.ts | Done | app/actions.rs:203 (`PinThread`), app/shell.rs:1357 (`pin_thread`) | Bound to `mod-alt-p` (pin or unpin the open thread), since `mod-shift-p` opens the palette; rebindable in Settings › Keyboard. | P2 |
| Settle (soft done) | ct/orchestrationV2.ts:3387-3427 | Done | app/thread_menu.rs:128, core/engine/orchestrator.rs:699 | Settling also unpins and unsnoozes, as in T3. | P1 |
| Settle shortcut (`mod+shift+s`) | sh/keybindings.ts | Done | app/actions.rs:202 (`SettleThread`), app/shell.rs:1353 (`settle_thread`) | `mod-shift-s` settles the open thread, or brings a settled one back. | P2 |
| Auto-settle after N inactive days (default 7, 1–90) | ct/settings.ts:89-98 | Missing | | | P2 |
| Auto-settle on PR merge, optionally on PR close | ct/settings.ts | Missing | | | P2 |
| Auto-settle blocked by running work, pending questions, background waits | ct/orchestrationV2.ts:4268-4320 | Missing | | | P2 |
| Per-thread auto-settle behaviour (Follow settings / Never) | `thread.auto-settle.set` | Missing | | | P2 |
| Settled threads stay searchable | doc/thread-sidebar.md | Done | core/engine/orchestrator.rs:1430 | | P2 |
| Any new message un-settles | doc/thread-sidebar.md | Done | core/engine/orchestrator.rs:838 | | P1 |
| Settling closes idle terminals and runs on-settle scripts | doc/thread-sidebar.md | Missing | | | P2 |
| Offline settle queued as "Pending / Waiting to sync" | web/components/Sidebar.logic.ts | Missing | | | P2 |
| Older settled threads paged (50 per page, retry) | web/components/Sidebar.tsx | Done | app/sidebar.rs:69, :505 | Thread records are tiny and the list is virtualised, so no paging is needed; T3 froze for a minute at 13k threads (#25823). | P2 |
| Snooze presets (1 h, 3 h, this evening, tomorrow 09:00, Monday 09:00) | web/components/Sidebar.snooze.ts | Done | app/thread_menu.rs:24, core/engine/status.rs:244 | 1 h, 3 h, this evening, tomorrow 09:00, Monday 09:00; timers re-armed at start and caught up after sleep. | P1 |
| Past "today" presets hidden; stale pick reported | web/components/Sidebar.snooze.ts | Partial | app/thread_menu.rs:29 (`snooze_presets`), app/thread_menu.rs:183 (custom snooze `until`), core/engine/orchestrator.rs:1080 | "This evening" is hidden once under 30 min away and the Custom dialog refuses a past time ("Pick a time in the future."), but a preset that went stale while its menu was open is still silently dropped by the engine instead of reported. | P2 |
| Editable snooze presets (Settings → Threads → Snooze options) | web/components/settings/SnoozePresetsSettings.tsx | Missing | | | P2 |
| Custom snooze (date/time or duration dialog) | web/components/CustomSnoozeDialog.tsx | Done | app/thread_menu.rs (custom_snooze) | "Custom…" in the thread menu and the bulk bar: a length ("2h 30m", "90m", "3d") or a date and time picker, with a live "Wakes Tue 14:30 · in 2h 30m" line. | P1 |
| Snoozed thread keeps running, hidden in the Snoozed shelf | web/components/Sidebar.snooze.ts | Done | app/sidebar.rs:58 | | P1 |
| Early wake on approval, question, failure or user message | doc/thread-sidebar.md | Done | core/engine/orchestrator.rs:1336, :1173, :838 | | P1 |
| "Woke" badge, cleared when seen | web/components/ThreadStatusIndicators.tsx | Done | app/sidebar.rs:325, core/engine/orchestrator.rs:695 | | P2 |
| Wake now | thread action menu | Done | app/thread_menu.rs:134 | | P2 |
| Snooze until the usage limit resets | doc/thread-sidebar.md | Done | app/thread_menu.rs:150 | | P2 |
| Archive and unarchive | `thread.archive` | Done | app/thread_menu.rs:180, app/sidebar.rs:151 | | P1 |
| Archived threads refuse new messages (from users, agents and schedules) | doc/thread-sidebar.md | Done | core/engine/orchestrator.rs:1183, core/engine/timeline.rs:19, app/composer/mod.rs:812 | send/retry reject archived threads; schedules skip them; composer says "This thread is archived". (edit_and_resend deletes later items before the check: see 367.) | P1 |
| Optional archive confirmation | ct/settings.ts (`confirmThreadArchive`) | Missing | | Undo toast instead of a confirm. | P2 |
| Archived threads list (Unarchive / Delete) | web/components/settings/ArchivedThreadsPanel.tsx | Partial | app/palette/mod.rs:667, :765, app/palette/commands.rs:201, app/thread_menu.rs:460 | Archived threads are reachable only by searching the palette (ranked lower, marked "archived"), then Unarchive from the palette or thread menu; there is no list of archived threads. | P2 |
| Delete with confirmation; history really deleted | web/hooks/useThreadActions.ts:538-640 | Done | app/thread_menu.rs:86, core/engine/orchestrator.rs:729, core/store.rs:452 | Log, unreferenced blobs and checkpoint refs go; T3 V2 kept every event (#17845, 20 comments). | P1 |
| Delete the thread's worktree too when nothing else uses it | web/hooks/useThreadActions.ts:595-609 | Done | core/engine/orchestrator.rs:1020, app/project/worktrees.rs:34 | Deleting follows the "With its thread" policy and never removes a worktree another thread works in, nor (by the policy) one with uncommitted changes; the delete dialog says what happens to the worktree (and its uncommitted files) with a checkbox to keep or remove it, unticked when removing would lose changes, and Cancel cancels everything. | P1 |
| After delete, go to the newest active thread in the project | web/components/Sidebar.logic.ts:1336-1380 | Partial | app/shell.rs:181-186 | The window leaves a deleted thread for Home, not for the project's newest active thread. | P2 |
| Deleting a thread deletes its side chats and the schedules that post into it | web/hooks/useThreadActions.ts | Done | core/engine/orchestrator.rs (`delete_thread_with`), app/project/worktrees.rs (`delete_extras`), app/sidebar.rs (`bulk_delete`) | Deleting a thread deletes its side chats and the automations that continue it (`RunTarget::Thread`), which would only skip from then on; the delete confirmation names each side chat and automation, the bulk one counts them (2026-12-01, engine test `deleting_a_thread_removes_the_automations_that_continue_it`). | P2 |
| Undo toast for unpin, settle, snooze, archive, discard (5 s) and `mod+z` | web/components/sidebar/SidebarThreadUndoNotice.tsx | Done | app/undo.rs, app/thread_menu.rs, app/sidebar.rs, app/inbox.rs | Settle, snooze, archive, unpin and a discarded draft leave an undo notice from the sidebar (row, bulk bar), the thread menu and the Inbox; `mod-z` outside text undoes the latest. Its 5 s count only while the window is in front (GPUI Kit's own autohide keeps counting in the background). | P1 |
| Unread / read watermark | web/uiStateStore.ts | Done | core/engine/orchestrator.rs:796, :1179, app/app_state.rs:141 | | P0 |
| Mark unread (only after a finished run, while idle) | `thread.mark-unread` | Done | app/thread_menu.rs:159 | | P2 |
| "Done" dot for finished and unseen | web/components/Sidebar.logic.ts:769-792 | Done | app/ui.rs:91 | | P0 |
| Thread tags and "hide tagged threads" (also mutes their notifications) | ct/threadTags.ts | Missing | | Give tags a UI; T3's are server-only and unreachable. | P2 |
| PR for the thread's branch linked automatically; Link / Unlink | web/components/pullRequest/linkedThreads.ts | Done | core/engine/links.rs, app/forge/links.rs | The branch's pull request is found when the ship state or links are read; an open one wins over a merged one and a newer one replaces the old, so a reused branch never stays tied to a merged pull request (#4970). Link by number or address and Unlink (hand-made links) from the header's link panel (`ForgeCommand::Link` / `Unlink`). | P1 |
| Linked issues badge | web/components/ThreadStatusIndicators.tsx | Done | app/sidebar.rs:1476, :1553 (row marks), app/forge/links.rs:149 | The sidebar row ends with the linked issue's key (or a count when several); the header's link panel lists them. | P2 |

### Worktrees per thread

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Workspace selector: current checkout / new worktree / previous worktree | web/components/BranchToolbarEnvModeSelector.tsx | Done | app/project/picker.rs:247, core/engine/workspaces/worktrees.rs:122 | Home's composer picks Current checkout, New worktree (from a searchable base branch) or Previous worktree ▸ (the project's live worktrees with branch, age and uncommitted changes); `CreateThreadAt` starts the thread there. | P0 |
| Workspace / branch / previous-worktree shortcuts (`mod+shift+x/g/l`) | sh/keybindings.ts | Missing | | | P2 |
| "New thread in this worktree" / "New thread on {branch}" | web/components/BranchToolbar.tsx | Done | app/thread_menu.rs:111, app/shell.rs:952 | In the thread menu and the palette (`NewThreadFrom`): a thread sharing the worktree, or a new worktree whose branch starts from the thread's branch. | P1 |
| Searchable base-branch picker with lazy ref loading | web/components/WorktreeBaseBranchPicker.tsx | Done | app/project/picker.rs:196 | Choosing New worktree loads the project's branches once (a spinner meanwhile) into a searchable select beside the choice; empty follows the project's base branch. | P1 |
| Multi-repo worktree picker (checklist, remembered per project) | web/components/WorktreeRepositoriesControl.tsx | Missing | | | P2 |
| Approval of checked-in worktree commands (exact text, revoke, 10 min timeout) | web/components/WorktreeLayoutApprovalDialogHost.tsx, srv/workspace/LayoutCommandApprovals.ts | Missing | | | P2 |
| Branch naming: static prefix / model-chosen / custom instructions | web/components/settings/BranchNamingSettings.tsx | Missing | | No hard-coded prefix (#272). | P2 |
| Missing worktree folder recreated on the next turn, setup re-run | srv/workspace/restoreMissingWorktree.ts | Done | core/engine/workspaces/worktrees.rs:318 | A message to a thread whose worktree folder is gone makes it again on its branch first (the setup card says so), runs setup again, then sends. | P1 |
| Cleanup policies (inactive days, after settle, after merge, unchanged and settled, with thread) | srv/storageCleanup.ts | Done | core/engine/workspaces/worktrees.rs:69, core/engine/maintenance.rs:76, app/project/worktrees.rs:205 | All five, applied on settle, archive, delete, the maintenance sweep and `CleanWorktrees`; never uncommitted changes, a running or open thread's worktree, or one another kept thread uses. Settings › Maintenance › Worktree cleanup sets them and previews "Would remove N worktrees, X GB" with Clean up now. | P1 |
| Worktree location setting | web/components/settings/WorktreesSettings.tsx | Done | app/settings/pages.rs:233 ("Worktree folder"), proto/settings.rs:469 (`worktree_root`), core/engine/settings.rs:84, core/git/worktree.rs:244 | Settings › Workspace › Worktree folder: new worktrees go in <folder>/<project>/<branch>, empty for the default; existing ones stay put (Codex #10599). | P2 |
| Submodules mode and sparse patterns | ct/t3ProjectFile.ts | Missing | | | P2 |
| Fast APFS checkout (macOS, Labs) | ct/settings.ts (`fastWorktreeCheckout`) | Missing | | | P2 |

### Sidebar

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Sections: Pinned, Active, Working, Snoozed shelf, Settled shelf | web/components/Sidebar.tsx:3685-3810 | Done | app/sidebar.rs:33-73, :193 | Adds "Needs you" and "Recent"; a row that changes section slides in so the eye can follow (app/sidebar.rs:350). | P0 |
| Shelf open / closed state persisted | web/components/Sidebar.logic.ts:201-213 | Done | app/sidebar.rs:401-413, :777 (`toggle_section`, `save_layout`), app/prefs.rs:26 (`toggled_sections`) | Sections closed and shelves opened are kept in shell prefs across restarts. | P2 |
| Empty states ("No projects yet / Add project") | web/components/Sidebar.tsx | Done | app/sidebar.rs:480 | | P1 |
| Server-stored manual order for active and pinned threads | `thread.active.reorder` | Missing | | | P2 |
| New threads land on top; activity does not reorder | client-runtime/state/thread-sort | Done | app/sidebar.rs (rebuild) | Rows are ordered by creation, so new threads land on top and activity never reorders them; they still glide between sections as their state changes, and nothing moves while the pointer is over the list. | P1 |
| Project and thread sort-order settings | web/components/settings/SettingsPanels.tsx:147,935 | Missing | | | P2 |
| Drag to reorder within a section | web/components/Sidebar.drag.ts | Missing | | | P2 |
| Drag across sections applies pin / unpin / settle / wake with a verb badge | web/components/Sidebar.logic.ts:256-565 | Missing | | | P2 |
| Drag-sweep a row action over a range of rows | web/components/Sidebar.pointer.ts | Missing | | | P2 |
| Click guard while rows move under the pointer | web/components/Sidebar.shiftGuard.ts | Done | app/sidebar.rs:329-332 (`hovered`, `stale`) | Stronger than a guard: while the pointer is over the list no row moves at all (contents stay live) and the list rebuilds once the pointer leaves, so a click never lands on a row that slid in. | P2 |
| OS files dropped on a row attach to that thread's composer | web/components/Sidebar.drag.ts | Missing | | | P2 |
| Group by project (boring sidebar) | web/components/sidebar/SidebarProjectFolderHeader.tsx | Done | app/sidebar.rs:172, :460 | | P2 |
| Closed project folder shows count and urgency dot | web/components/Sidebar.logic.ts:1032-1100 | Done | app/sidebar.rs:1168 (`activity_strip`), :1282-1284 | A project row shows its thread count when closed plus an activity strip of status glyphs with counts (needs you, failed, working, news). | P2 |
| New thread from a project folder header | web/components/sidebar/SidebarProjectFolderHeader.tsx | Done | app/sidebar.rs:281 | | P2 |
| Multiline rows option | ct/settings.ts (`boringSidebarMultilineRows`) | Missing | | | P2 |
| Project filter (multi-select, search, persisted) | web/components/Sidebar.tsx:1032,3140-3300 | Done | app/sidebar.rs (render_project_filter), app/prefs.rs (sidebar_projects) | A filter popover in the Threads header: projects (and "No project") as checkboxes with a search field and Show all; remembered in shell prefs. The thread menu's "Show only this project" sets it in one step. | P1 |
| "Filter by {project}" from a thread's menu | web/components/threadActionMenu.logic.ts | Done | app/thread_menu.rs:433-438 | "Show only this project" (and "Show every project" to undo) sets the sidebar's project filter (`sidebar_projects`). | P2 |
| Sidebar search over titles, branches, PRs, projects (fuzzy) | web/components/Sidebar.logic.ts:1142-1185 | Done | app/sidebar.rs (search_score) | Fuzzy over titles, branches, pull request and issue keys and titles, and project names; every term must match something, a title match counts most. | P1 |
| Message search ("In messages" group, field hint, highlighted ranges) | web/components/ThreadSearchMatch.tsx, `searchThreads` | Done | core/engine/orchestrator.rs:1918, app/palette/mod.rs (`message_groups`), app/thread/jump.rs | Palette `#` mode: hits grouped under their thread, the matched ranges highlighted in each excerpt, the count in the footer. Opening a hit jumps to that message: the find bar opens on the query with the match inside that item current and in view. | P0 |
| Palette ranks recent and frequent threads and remembers the last pick per query | web/components/CommandPalette.logic.ts | Done | app/palette/rank.rs (`PaletteMemory`), app/prefs.rs | Threads rank by match, attention, how lately they were opened in the window and changed, and how often and lately they were picked here (frecency kept in shell.json). The row last picked for a query comes first when it is typed again. | P2 |
| Project content search dialog | web/components/search/ProjectContentSearchDialog.tsx | Done | app/search_files.rs, core/engine/workspaces/contents.rs (WorkspaceCommand::SearchContents, shared with the palette) | `mod-shift-h` or the Threads header button: plain-text search in the open thread's folder (or the latest project), ignored and binary files left out, lines grouped by file with matches highlighted; Up/Down and Enter open the line in the thread's viewer (the editor without a thread). | P1 |
| Row status states (approval, question, guest request, setting up, working, waiting, failed, limited, ready) | web/components/Sidebar.logic.ts:919-1030 | Done | app/ui.rs (Glyph::SettingUp), proto/status.rs (LiveStatus::SettingUp), app/sidebar.rs | Approval, question, failed, limited, setting up (hammer; "Making the worktree…" / "Running the setup script…"), working (with a ticking time), quiet, unverified, unread, settled and ready. Background subagents keep an idle thread working. Deliberately different: no guest-request state (Orbit has no guests). Waiting never looks like working (Emdash #531). | P0 |
| A failed row returns to ready once opened | web/components/Sidebar.logic.ts | Done | proto/status.rs (LiveStatus::of), app/sidebar.rs, app/inbox.rs, app/home.rs | A failure is news until the thread is opened: then the row is ready ("Ready · the last turn failed"), leaves Needs you and the Inbox, and the thread's banner still offers Retry. Home's recent list draws the sidebar row's glyph (`StatusGlyph::new`), so a failure already seen is no longer red there either (2026-12-01). | P1 |
| Seen and idle rows recede | web/components/sidebar/SidebarThreadRow.tsx | Partial | app/sidebar.rs:1422-1425 | Unread and waiting titles are semibold and settled ones muted, but seen idle rows are drawn like any other (no dimming). | P2 |
| Trailing PR badge, terminal-running mark, linked issues | web/components/sidebar/SidebarThreadRow.tsx:821-872 | Done | app/sidebar.rs (thread rows) | The row's last line ends with the pull request key, the linked issue (or their count), a terminal mark while agents run in its terminals, and the number of background subagents (`ThreadLive::background`). | P1 |
| Status written into the window title for screen readers | ct/settings.ts (`screenReaderWindowTitle`) | Partial | app/shell.rs:547 (`set_window_title`) | The title carries how many threads need you ("Orbit · 2 need you"), always on; the open thread's own status is not written there and there is no setting. | P2 |
| Hover card (PRs, project, branch mismatch, model, worktree path, last error) | web/components/ThreadHoverCard.tsx | Done | app/sidebar.rs (peek_details) | The peek (which also answers, approves and replies) lists the model, branch and worktree path, pull requests and issues, terminal agents, background agents and the last error. | P1 |
| Thread action menu (rename, pin, settle, snooze, wake, mark unread, copy, archive, delete…) | web/components/threadActionMenu.logic.ts | Done | app/thread_menu.rs | One definition for the sidebar (right-click, Shift+F10) and the header: open beside, new thread in this worktree / on its branch, show side chat, rename, regenerate title, pin/unpin, settle/bring back, wake, snooze presets and Custom…, mark unread, show only this project, copy ID/path/branch, discard draft, archive, delete. Deliberately left out: turn into project, auto-settle, project settings (in the project menu). "Copy path" is hidden when there is no path (T3 showed it and failed). | P1 |
| Read-only connections disable mutating items (triage allowed) | web/components/threadActionMenu.logic.ts | Missing | | | P2 |
| Multi-select (Ctrl-click toggle, Shift-click range) | web/threadSelectionStore.ts | Done | app/sidebar.rs:194, app/sidebar.rs:539 | Shift-click range, Mod+Shift-click toggle. | P1 |
| Bulk actions (settle, snooze, mark unread, regenerate titles, unpin, delete with count confirm) | web/components/Sidebar.tsx:2395-2460 | Done | app/sidebar.rs (render_selection_bar) | Bulk bar: open side by side, settle, snooze (presets and Custom…), mark read, mark unread, unpin, regenerate titles, archive, delete with count; settle, snooze, unpin and archive leave one undo notice. | P1 |
| Toggle sidebar (`mod+b`) | sh/keybindings.ts:59 | Done | app/actions.rs:33, app/shell.rs:167 | | P1 |
| Previous / next thread | sh/keybindings.ts (`thread.previous/next`) | Done | app/shell.rs:1125, app/actions.rs:133 | cycle_thread walks the sidebar's visible order; Ctrl+Tab and Mod+Shift+] / [. | P1 |
| Jump to visible thread `mod+1..9` with hold hints | sh/keybindings.ts:129-139 | Done | app/actions.rs:122 (`JumpToThread`), :248, app/shell.rs:1392 (`jump_to_thread`), app/sidebar.rs:341, :472 (`jump_held`) | `mod-1`…`mod-9` open the nth thread in the sidebar's order; holding the modifier shows the keycaps on the rows. | P2 |
| Resizable width, persisted, clamped, reset | web/components/threadSidebarWidth.ts | Partial | app/shell.rs:1723 | Resizable and clamped to 208–440 px; the width is not persisted and there is no reset. | P2 |
| Sidebar chrome (back / forward, home, settings, PRs, issues, usage) | web/components/sidebar/SidebarChrome.tsx | Done | app/sidebar.rs (render), app/nav_history.rs, app/shell.rs | Back and forward (alt-left/right, mod-[/]), search, palette, new thread, Inbox, Fleet, the project filter and search in files; Pull requests, Automations and Usage are in the title bar, Settings in the footer. | P1 |
| Reopen closed view (`mod+shift+t`, stack of 20) | web/closedViewStore.ts:77,92 | Missing | | | P2 |

### Outside agents (MCP and CLI)

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| MCP server for other agents, with approval levels and revocable sign-ins | doc/outside-agents.md, srv/mcp/ | Partial | cli/src/mcp.rs:1, net/endpoint.rs:1 | `orbit mcp` over stdio; loopback endpoint with a per-run token in endpoint.json, never exported to agents. Agents act only on their own helpers; approvals need full access. No revocable sign-ins yet. | P2 |
| Thread tools (launch, wait, read, list, search, send) | srv/mcp/ | Done | cli/src/spec.rs:1 | Generated from the CLI's command specs; children link to the calling thread (ORBIT_THREAD) and are capped at its access. | P2 |
| CLI `thread start / send / show / list` with `--wait`, `--json`, exit codes | srv/cli/ | Done | cli/src/exec.rs:1, docs/CLI.md | `orbit new / send / wait / log / threads`, completions, `help --json`; exit codes documented. | P2 |
| Milestone event feed (last 1,000) and webhook subscriptions | doc/outside-agents.md | Missing | | | P2 |

## B. Chat timeline, composer, models and providers, modes, approvals

### Chat timeline: rendering and navigation

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Virtualised message list | web/components/chat/MessagesTimeline.tsx | Done | app/thread/mod.rs:376 | Opening a 3,000-item thread takes 2.5 ms (docs/BENCHMARKS.md); T3 long threads load slowly (#26018) and replay quadratically (#4596). | P0 |
| Load earlier turns (history paging, retry) | web/components/chat/MessagesTimeline.tsx | Done | core/store.rs (`Timeline::page`), core/engine/orchestrator.rs (`open_thread_tail`, `read_earlier`), net/state.rs, app/thread/history.rs | A thread opens with its newest whole turns (about ten of your turns, at most 500 items or 1 MiB: `Command::OpenThreadTail`); a "Loading earlier turns…" row at the top pages the next turns in when it scrolls into view (`Command::ReadEarlier`) and keeps the reader's place, and a failed page says why with Try again. Find in thread, a palette hit in an earlier turn, the remembered reading position and Copy as Markdown read as far back as they need first. Pages are whole turns, so a queued message never splits from its turn; updates to turns not loaded yet wait for the page that brings them. A 13,000-item thread opens in 4–8 ms instead of 11–34 ms (docs/BENCHMARKS.md); the host still reads the whole log into memory (a backwards reader from disk would need a new frame layout), and the page is cut from it. Tests: core/store.rs, core/engine/tests/history.rs, net/state.rs. | P1 |
| Follow output at the bottom, "Scroll to end" pill when scrolled up | web/components/chat/useTimelineFollow.ts, TimelineOverlays.tsx | Done | app/thread/tail.rs | Tail-follow from the message scroller; a "Scroll to end · Working · N queued" pill appears more than a screen above the end (measured from drawn rows), comes in over 150ms, still under reduced motion. | P0 |
| Scroll position restored per visit | web/components/chat/useTimelinePositionRestore.ts | Done | app/thread/tail.rs | Kept while one of 6 live views; past that, the position (item at the top and offset) is remembered when the view is dropped and restored when the thread opens again (in memory, 200 threads). | P1 |
| Expanding a disclosure keeps the scroll anchored | web/components/chat/timelineScrollAnchoring.ts | Done | app/thread/tail.rs (`anchoring` test) | Opening a row re-measures only that row; a UI test proves the row being read stays at the top when a row above or the row itself grows. | P1 |
| Timeline minimap (user-message ticks, previous / next turn) | web/components/chat/TimelineMinimap.tsx | Done | app/thread/minimap.rs, app/thread/mod.rs:197 | Turn rail with a mark per user message (hover preview, click to jump); Alt+Up/Down step between messages. | P2 |
| Find in thread (`mod+f`, next / previous, highlights) | web/components/chat/ThreadFindBar.tsx | Done | app/thread/find.rs:1, app/thread/mod.rs:78 | mod+f find bar over the timeline (smart case), Enter/Shift+Enter and F3 step, matches highlighted. | P1 |
| Visit watermark (where new activity starts) | web/components/chat/ThreadVisitWatermark.tsx | Missing | | | P2 |
| Message author label (You, Agent, Automation, guest) | web/components/chat/TimelineUserMessageRow.tsx | Partial | app/thread/rows.rs (`render_user`, `render_team_mail`, `team_mail`) | Team mail Orbit delivers between turns shows each letter with the teammate who wrote it; every other user row (yours, an automation's prompt, a chat bot's) still looks like yours, with no author label. | P2 |
| Long messages collapse ("Show full message") | web/components/chat/TimelineUserMessageRow.tsx | Done | app/thread/rows.rs (`render_user`, `clipped`) | A long message is clipped to about 176 px with a fade and a "Show full message" / "Show less" button. | P2 |
| Attachment preview and download in a sent message | web/components/chat/TimelineUserMessageRow.tsx | Done | app/thread/attachments.rs | Images are 64px thumbnails that open a zoomable viewer (Fit to 300%); files open a text preview; both have Save as…. | P1 |
| Copy a sent prompt | web/components/chat/TimelineUserMessageRow.tsx | Done | app/thread/rows.rs:160 | | P1 |
| Edit from here (rewind and resend) | web/components/chat/useTimelineRewind.ts | Done | app/thread/message_edit.rs, core/engine/orchestrator.rs (`edit_and_resend`) | Edits in place in the timeline with the message's attachments (each can be dropped) and "Restore files too"; EditAndResend carries attachments and refuses an archived thread or an empty message before removing anything. | P0 |
| Steer badges ("waiting to be read", "Steered the active turn", "promoted from queue") | web/components/chat/TimelineUserMessageRow.tsx | Partial | app/thread/rows.rs (`render_user`) | A steering message gets a ring and "Steered the turn" on hover; no "waiting to be read" or "promoted from queue" states. | P2 |
| "Sent by T3 Code" marker on system-sent messages | web/components/chat/TimelineUserMessageRow.tsx | Partial | app/thread/rows.rs (`team_mail`, `render_team_mail`) | Team mail Orbit sends between turns renders as letters, not as your message; other Orbit-sent prompts (automations, chat bots) carry no marker. | P2 |
| Inline context chips in sent messages (terminal excerpt, review comment, preview crop, PR, thread, file) | web/components/chat/UserMessageContextChips.tsx | Done | app/thread/attachments.rs, app/composer/attach.rs (`ContextChip`, `context_title`) | Thread, terminal selection, review comment, paste, pull request, issue and picked page element chips render in the sent message; a pull request or issue chip names it (`#128 Fix the doubled shipping fee`) and opens it in the browser while the thread links it, the others open a preview. Preview screenshots and element crops are image thumbnails beside them. Files are `@` mentions in the text. | P1 |
| Assistant Markdown body | web/components/ChatMarkdown.tsx | Done | app/thread/rows.rs:189, app/thread/mod.rs:166 | Streaming re-parses only the last block on a background task. | P0 |
| Assistant hover bar (status badge, copy, fork, reply, timestamp) | web/components/chat/TimelineAssistantRows.tsx | Done | app/thread/rows.rs (`render_assistant`) | Copy, Reply, Fork and the time on the turn's last reply only, plus an interrupted/failed status badge (shown alone on earlier replies that were cut short). | P1 |
| Day-aware timestamps (locale, 12 h / 24 h, full-time tooltip) | ct/settings.ts:67 | Done | app/format.rs (`timestamp`, `full_timestamp`, `set_clock`), app/thread/rows.rs (`time_label`), app/settings/pages.rs (clock setting), proto/settings.rs (`ClockFormat`) | Today shows the time, then Yesterday, weekday, day and month, then the year; the tooltip has the full date and time with seconds; Settings picks 24-hour or 12-hour. Day and month names are English, not the system locale. | P2 |
| "(empty response)" label | web/components/chat/TimelineAssistantRows.tsx | Partial | app/thread/rows.rs (`shown`) | Empty finished replies are hidden, not labelled. | P2 |
| "Cut off by a steer" label | web/components/chat/TimelineAssistantRows.tsx | Missing | | | P2 |
| Cite a selection into the composer (quote chip with comment, links back) | web/components/chat/AssistantSelectionToolbar.tsx | Partial | app/thread/rows.rs (`render_assistant`: Reply button, "Quote in reply"), app/thread/mod.rs (`quote_reply`), app/composer/mod.rs (`append_to_draft`) | Reply quotes the selected text (or the whole reply) into the draft as a Markdown quote; no citation chip, no comment on it, no link back to the source. | P2 |
| Code blocks: language label, copy, wrap toggle | web/components/MarkdownCodeBlock.tsx | Done | app/thread/rows.rs (`code_block_actions`, `unwrapped_code`), app/settings/pages.rs (Chat), app/prefs.rs (`wrap_code`) | Language label, copy and Paste in terminal for shell blocks (the commands are put at the thread terminal's prompt without Enter, several lines as one bracketed paste, so the user reads them and presses Enter), and a wrap toggle: off, each line stays whole and the block scrolls sideways (trackpad, or Shift and the wheel) with its buttons held in the corner. The default is Settings › Chat › Wrap long lines in code blocks (this computer's). Different from T3: the toggle switches every code block of that reply, not one block, because GPUI Kit styles code blocks per text view. | P1 |
| Run a code block in the terminal | web/components/MarkdownCodeBlock.tsx | Partial | app/thread/rows.rs (`code_block_actions`, `shell_input`) | Shell blocks have Paste in terminal: the commands land at the thread terminal's prompt without Enter; there is no one-click run. | P2 |
| Math (KaTeX) | web/components/ChatMarkdown.tsx | Missing | | #1784. | P2 |
| Mermaid diagrams | web/components/ChatMarkdown.tsx | Missing | | | P2 |
| Tables, details, toggling task lists, heading anchors | web/components/ChatMarkdown.tsx | Partial | app/thread/rows.rs (`render_assistant`) | Tables render; task lists are read-only; no heading anchors. | P2 |
| File links open in an in-app viewer (read-only outside the workspace, "not found on {machine}") | web/components/ChatMarkdown.tsx | Done | app/thread/file_links.rs, app/files/viewer.rs | Links to files in the thread's folder (relative, absolute or file://, with #L42 or :42) open the in-app viewer at the line; files outside open with the system. | P1 |
| Thread links as chips; context menu on external links | web/components/MarkdownThreadLink.tsx | Missing | | | P2 |
| PR links can be linked or unlinked from the thread | web/components/ChatMarkdown.tsx | Partial | app/forge/links.rs (`LinksPanel`), proto/forge.rs (`ForgeCommand::Link`, `ForgeCommand::Unlink`) | Pull requests are linked (by number or address) and unlinked from the thread header's links panel; a PR link inside a message has no link / unlink action. | P2 |
| Inline images, audio, media gallery | web/components/chat/markdownImageGallery.ts | Missing | | | P2 |
| Codex artifact templates ("Use template") | web/components/ChatMarkdown.tsx | Missing | | | P2 |
| Skill names rendered specially | web/components/SkillInlineText.tsx | Missing | | | P2 |
| Per-block RTL detection | web/components/ChatMarkdown.tsx | Missing | | | P2 |
| Image and video viewer (zoom, previous / next, save, copy path) | web/components/chat/ExpandedImageDialog.tsx | Partial | app/thread/attachments.rs (`open_attachment`, `viewer`, `step_zoom`) | Attached images open a viewer with zoom (Fit to 300%) and Save as…; no previous / next, no video, no copy path, and images inside replies do not open it. | P2 |
| Live elapsed counter while the agent works | web/components/AgentElapsed.tsx | Done | app/thread/rows.rs:578, app/thread/mod.rs:585 | Working row shows live elapsed time (1 s tick only while a turn runs), subagents running and "Waiting for you". | P1 |

### Chat timeline: work log, tools, reasoning, subagents

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Consecutive tool calls grouped with summary, per-tool icon, failure count | web/components/chat/TimelineWorkGroupRows.tsx | Done | app/thread/rows.rs:247-287, :394 | | P0 |
| Tool card appears while its input streams | (T3 ignores `input_json_delta`, §5.12) | Done | core/provider/claude/parser.rs:9-11, core/engine/orchestrator.rs:1233 | Long Write/Edit inputs are visible as they stream; T3 shows them only when done. | P1 |
| Images the agent viewed stay visible in a collapsed group | row kind `viewed-images` | Missing | | | P2 |
| Live labels ("Working…", "Compacting…", "Setting up worktree…") | web/components/chat/WorkLog.tsx | Done | app/thread/rows.rs (`Row::Working`), app/thread/worklog.rs, core/engine/status.rs | "Working", the step under way as a shimmering line, "Compacting the conversation…" from ThreadLive::compacting (Claude Code, Codex and OpenCode), and the setup card. | P1 |
| Tool-call visibility setting (show all, hide successful, hide all, zen) | ct/settings.ts:363 | Missing | | | P2 |
| Reasoning row ("Thinking" live, "Thought" when done) | web/components/chat/MessagesTimeline.logic.ts | Done | app/thread/rows.rs:200-246 | | P1 |
| Subagent count replaces "Thinking" while waiting on children | web/components/chat/MessagesTimeline.logic.ts:572 | Done | app/thread/rows.rs (`Row::Working`) | While subagents run the working row reads "Working · N subagents running". | P2 |
| Finished turn's work folds away | web/components/chat/MessagesTimeline.logic.ts:598-615 | Done | app/thread/rows.rs:251-254 | Only the work log folds; the answer is never folded (T3 #8879, #41320 hid the answer). | P1 |
| Superseded retry attempts fold | row kind `attempt-fold` | Done | app/thread/rows.rs (`split_attempts`, `render_fold`, `FoldKind::Attempt`) | A retried turn's earlier attempts fold into one row saying how each ended (failed with its error, stopped, ended early). | P2 |
| Item inspector: tool input and output | web/components/chat/V2ItemInspector.tsx | Done | app/thread/inspector.rs:1, app/thread/rows.rs:984 | Inspect opens a side sheet: input parsed into fields, output in a searchable read-only editor that follows live. | P1 |
| Full command output fetched on demand ("Earlier output not shown") | web/components/chat/CommandOutputPanel.tsx | Done | app/thread/inspector.rs:162, core/engine/orchestrator.rs:762 | "Showing the end" offers "Load full output" (Command::ReadBlob). | P1 |
| Search results and tool-output images in the inspector | web/components/chat/V2ItemInspector.tsx | Missing | | | P2 |
| "Open diff" from a file-change item | web/components/chat/V2ItemInspector.tsx | Done | app/thread/rows.rs:1058, app/thread/inspector.rs:306 | File-changing steps have "Open diff" (step diff, with "Open in review"). | P1 |
| Command execution: command, streamed output, exit code, failure | web/components/chat/ShellCommandBlock.tsx | Done | app/thread/rows.rs:408-488, core/engine/orchestrator.rs:1277 | | P0 |
| Background command monitor that wakes the agent on completion | ct/orchestrationV2.ts (`completionWake`) | Partial | core/engine/orchestrator.rs (`AgentEvent::ToolBackgrounded`, `TurnStarted` adopting agent-started turns), core/engine/status.rs (`ThreadLive::background`), app/sidebar.rs, app/thread/rows.rs (`render_task`) | Background subagents stay tracked after their turn ("Running · in background" on the card, "N background agents working" in the sidebar) and a turn the agent starts on its own is followed; background shell commands are not tracked, and there is no monitor list. | P2 |
| File change rows with +/− stats | web/components/DiffStatLabel.tsx | Done | app/thread/rows.rs:461 | | P0 |
| Per-turn file summary that opens the diff | turn `checkpoint` items | Done | app/thread/rows.rs:1208 | Turn footer: file count, ± totals, "Review changes" opens that turn's diff. | P1 |
| "New session" row after `/clear` | web/components/chat/V2LifecycleRow.tsx | Done | core/engine/sessions.rs (`new_session` notice), app/thread/rows.rs (`Row::Notice`) | /clear posts "New session: the agent starts fresh and no longer sees the messages above." as an info row. | P2 |
| Context handoff rows (pending, strategy, summary) | web/components/chat/V2LifecycleRow.tsx | Partial | proto/model.rs (`Handoff`), app/thread/rows.rs (`Row::Notice`, `ItemBody::Handoff`) | A handoff row says from which agent to which, turns in full, condensed and about how many tokens; no pending state, no strategy, and the handed-over summary is not viewable. | P2 |
| Fork rows ("Conversation fork" / "Forked from") with links | web/components/chat/V2LifecycleRow.tsx | Missing | | | P2 |
| "Created thread" and "Run interrupted" rows | web/components/chat/TimelineV2EventRow.tsx | Partial | app/thread/rows.rs (`reply_meta`, `status_badge`, `render_turn_end`) | A stopped turn shows an "interrupted" badge on its reply and "Stopped" in the turn footer; no "Created thread" row. | P2 |
| Compaction row ("before → after tokens") | web/components/chat/TimelineSystemDivider.tsx | Partial | core/provider/claude/parser.rs ("Conversation compacted" notice), core/provider/codex/session.rs (compacted notice), app/thread/rows.rs (`Row::Notice`) | Claude Code's notice has the "before" token count only; Codex's and OpenCode's have no counts. | P2 |
| Todo list / Tasks row | ct/orchestrationV2.ts (`todo_list`) | Done | core/provider/claude/tools.rs:223, app/thread/rows.rs:288 | No env var needed (T3 needs `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`). | P1 |
| Subagent rows (prompt, progress, result) | web/components/chat/SubagentTooltipContent.tsx | Done | app/thread/rows.rs:1080, app/thread/inspector.rs:11 | Subagent card: title, status, step count, latest steps or result; click opens prompt and result. | P1 |
| Open a subagent's transcript (read-only dialog, refresh) | web/components/chat/NativeChildWorkDialog.tsx | Done | app/thread/subagent.rs | The subagent card opens a read-only dialog with its brief, its steps so far (following it live, so no refresh is needed) or its report, and Inspect. | P1 |
| Child thread parent bar ("{model} subagent: {status}", Open parent) | web/components/chat/ProviderSubagentBar.tsx | Missing | | | P2 |
| Background work panel (commands, monitors, subagents) | web/components/chat/BackgroundWorkDetails.tsx | Missing |  | Only a count in the sidebar row and per-card "in background" labels; no panel listing the work. | P2 |
| Error items with Retry | web/components/chat/TimelineV2EventRow.tsx | Done | app/thread/banners.rs:141, core/engine/timeline.rs:17 | Failed-turn banner with Retry (Command::Retry); the failed attempt folds above. | P0 |
| Usage-limit error "Retry after {reset time}" | web/components/chat/ThreadErrorBanner.tsx | Done | app/thread/banners.rs:71, app/thread/mod.rs:1429 | "Usage limit reached" banner with reset time, auto-retry, Retry now, Snooze and failover offers. | P1 |
| "Copy request for admin" on ChatGPT workspace limits | web/components/chat/ThreadErrorBanner.tsx | Missing | | | P2 |
| Usage-limit recovery banner (Resume at reset, Resume now, Snooze until reset, Wake now, Cancel auto-resume) | web/components/UsageLimitRecoveryBanner.tsx | Done | app/thread/banners.rs, core/engine/timeline.rs (`cancel_auto_resume`) | Banner says when it resumes, with Resume now, Snooze until reset (Wake now once snoozed) and Cancel auto-resume (Command::CancelAutoResume keeps the queue). | P1 |
| Stop, and force stop when the agent does not respond | web/components/ThreadActivityBanners.tsx, useForceStopThread.ts | Done | app/composer.rs:417, app/actions.rs:37, core/provider/claude.rs:35, :444, core/provider/codex/session.rs:22 | Interrupt, then kill after 10 s automatically; the Claude process is kept on a normal stop (T3 killed it and re-paid `--resume`, #7338). Fixes #2234, #4713. | P0 |
| Worktree setup card (log, open terminal, cancel, work locally) | web/components/WorktreeSetupCard.tsx | Done | app/thread/setup.rs:54 | "Creating worktree…" / "Setting up worktree…" at the end of the timeline with elapsed time, Show output (the dock's setup tab), Skip setup and Work locally. | P1 |
| Workflow opening block | web/components/WorkflowOpeningBlock.tsx | Missing | | | P2 |
| Secret request card (masked, save securely, decline) | web/components/SecretRequestCard.tsx | Missing | | | P2 |
| Link request card (pair a machine) | web/components/LinkRequestCard.tsx | Missing | | | P2 |
| Feedback request card (send a report to the T3 team) | web/components/FeedbackRequestCard.tsx | Done | app/settings/maintenance.rs (Diagnostics bundle, `collect-diagnostics`), app/main.rs (Collect Diagnostics…) | Deliberately different: T3's card posts to its hosted feedback service. Orbit sends nothing to anyone; Settings › Maintenance › Diagnostics bundle (and Help › Collect Diagnostics…) collects a report the user shares themselves. | P2 |
| Screen-reader announcer (status, messages, everything) | web/components/ThreadActivityAnnouncer.tsx | Missing | | | P2 |
| Compact / Keep chip when the Claude prompt cache expired | web/components/chat/compaction.logic.ts | Missing | | Always ask; never compact on Enter (#17467). | P2 |

### Composer: editor

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Rich-text Markdown editor (source markers on caret) | web/components/ComposerPromptEditorTiptap.tsx | Partial | app/composer/mod.rs (`TextareaState::auto_grow`, inline `@` tokens) | Plain auto-growing text area with inline mention tokens; no Markdown formatting while typing. | P2 |
| Block shortcuts (`- `, `1. `, `- [ ] `, `> `, `# `, `---`, code fence with language picker) | web/components/ComposerCodeBlockLanguagePicker.tsx | Missing | | | P2 |
| List continuation and nesting (Shift+Enter, Tab) | composer-list-continuation.ts | Missing | | | P2 |
| Code-block editing (auto-indent, Tab, Backspace unwraps) | composer-code-block.ts | Missing | | | P2 |
| Rich-text on / off setting | ct/settings.ts (`composerRichTextEnabled`) | Missing | | | P2 |
| Per-block text direction | composer-text-direction.ts:41-66 | Missing | | | P2 |
| Limits (120,000 chars, 100 attachments, image size caps) with over-length validation | ct/chatAttachment.ts:13-17 | Done | proto/model.rs:759, app/composer/attach.rs:260, core/engine/orchestrator.rs:1181 | 120,000 chars, 100 attachments, 10 MB image, 50 MB file, 80 MB total checked in app and engine; reason by the disabled Send. | P1 |
| `@` file and folder mentions (fuzzy host-side search) as chips | web/components/chat/useComposerMenuItems.ts | Done | app/composer/trigger.rs:43, core/engine/files.rs:202 | `@` fuzzy host-side file/folder search over an index, plus threads; inline token chips. | P1 |
| `@` thread mentions (agent reads the thread on demand) | web/composerThreadImport.ts | Done | app/composer/menu.rs (`Suggestion::Thread`), app/composer/attach.rs (`ContextChip::Thread`, `export_thread`), core `Command::ExportThread` | `@` lists threads under files; picking one attaches that thread's conversation as a digest the agent reads (taken when attached, not fetched on demand). | P2 |
| `@` machine mentions | web/components/chat/useComposerMenuItems.ts | Missing | | | P2 |
| `@model` mentions for delegation | web/composerModelMentions.ts | Missing | | | P2 |
| `#` PR mentions (newest first, number filter, debounced search) | web/components/chat/useComposerMenuItems.ts:153-200 | Partial | app/composer/menu.rs (`Suggestion::Link`, `MAX_LINK_ROWS`) | The `@` list offers the pull requests and issues linked to the thread; no `#` trigger, no search of the repository's PRs, no number filter. | P2 |
| `$` skill mentions with ranking | web/providerSkillSearch.ts:13-70 | Done | app/composer/trigger.rs:45, app/composer/menu.rs:76 | `$` ranked skill list; `$name` for Codex, `/name` for Claude. | P1 |
| `/` command and skill menu | web/components/chat/useComposerMenuItems.ts:256-330 | Done | app/composer/trigger.rs:46, app/composer/menu.rs:40 | `/` menu: built-ins, provider commands and skills, plugin commands; fuzzy ranked. | P1 |
| Context chips (terminal excerpt, review comment, preview annotation, picked element, PR, file, image, thread, citation) | web/components/composerContextPresentation.tsx | Partial | app/composer/attach.rs:32, app/composer/menu.rs:138, app/thread/browser.rs (`capture_chip`) | Terminal excerpt, review comment, file (`@`), image, thread, pull request and issue chips, and from the preview (Chrome engine) a picked element (its selector chip, a digest with the page, text and trimmed HTML, and a crop as an image) and a screenshot of the view or a dragged region. Each is a context attachment the agent reads. Citations are missing. | P1 |
| Chips cut and pasted between drafts, re-fetched on paste, dashed when unresolved | web/components/composerInlineTokenPaste.ts | Missing | | | P2 |
| Large paste (32 KiB or more) becomes a text attachment | web/components/chat/ChatComposer.tsx:1187 | Done | app/composer/attach.rs:23, app/composer/attach.rs:358 | Paste ≥ 32 KiB becomes a text attachment; mod+shift+v pastes inline; chip can put it back inline. | P1 |
| Paste as text (`mod+shift+v`) | web/lib/desktopPasteAsText.ts | Done | app/composer/mod.rs (`PasteAsText`, `on_paste_as_text`), app/composer/attach.rs (`paste_as_text`) | mod+shift+v pastes the clipboard's text inline however long, skipping the large-paste attachment. | P2 |
| Image paste (GIF, HEIC, JPEG, PNG, WebP; HEIC converted, large photos resized) | web/components/chat/useComposerAttachmentIntake.ts | Done | app/composer/attach.rs:537, app/composer/images.rs:1 | Pasted, dropped and picked pictures are prepared off the UI thread: HEIC becomes JPEG through the system's converter (sips, heif-convert or ImageMagick; without one it goes as a plain file with a note), photos over 2048 px are scaled down (JPEG, PNG when transparent); GIFs pass untouched. | P1 |
| Typing anywhere redirects into the composer | web/usePasteToFocusComposer.ts | Missing | | | P2 |
| Drag and drop files and folders from the OS | web/folderDrop.ts | Done | app/composer/mod.rs:1388, app/composer/attach.rs:228 | OS drop onto the composer: workspace paths become chips, images and outside files attach. | P1 |
| Drag threads from the sidebar as context | web/threadContextDrop.logic.ts | Missing | | | P2 |
| Attachment strip (thumbnails, progress, retry, remove) | web/components/ComposerAttachmentStrip.tsx | Done | app/composer/mod.rs:1257, app/composer/attach.rs:509 | Pictures are 64 px tiles with Remove; a click shows the picture whole. Each attachment on its way says what is happening (reading, preparing the photo, storing); a failed one says why, with Retry and Remove. | P1 |
| Uploads start immediately; Send waits for them | web/components/useComposerAttachmentIntake.ts | Done | app/composer.rs:113, :132, core/store.rs:431 | Stored once by BLAKE3 hash, never inlined as base64 (T3 #26591: images were 46% of the DB). | P1 |

### Composer: commands, sending, queue, drafts

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| `/model` opens the model picker | web/components/chat/ChatComposer.tsx:2090-2140 | Done | app/composer/menu.rs:48 | /model opens the picker, as Ctrl+Shift+M does. | P2 |
| `/side`, `/btw` side questions | web/components/chat/useSideChat.ts | Done | app/composer/menu.rs (`Builtin::Side`), core/engine/side.rs (`intercept_side`, `start_side_chat`), app/thread/side.rs | A side chat beside the thread with the same agent, folder and access (never wider), its own composer, Inbox cards; the thread keeps working. Visible error when unavailable (T3 leaves the trigger text silently). | P2 |
| `/clear`: fresh provider session in the same thread, history stays visible | web/components/chat/useComposerMenuItems.ts | Done | app/composer/menu.rs:36, core/engine/sessions.rs:220 | /clear (new, reset) runs Command::NewSession; history stays, a notice is posted. | P1 |
| Provider `/compact` | provider-core/server/snapshotProbe.ts:61 | Done | core/provider/mod.rs (`compaction`, `compact_command`), core/provider/codex/session.rs (`start_compaction`), core/provider/opencode.rs (`start_compaction`), app/composer/menu.rs (`Builtin::Compact`), core/provider/claude/parser.rs, app/thread/rows.rs, tests/codex.rs, tests/opencode.rs | /compact is in a thread’s slash menu for every agent that compacts (`provider::compaction`): Claude Code and ACP agents that list it read the command, with what to keep after it (`/compact `); Codex and OpenCode compact through their own call, which the adapter makes when the message is `/compact`: Codex’s `thread/compact/start`, run as a turn of its own, and OpenCode’s `summarize` with the thread’s model (or OpenCode’s default), beside the event loop, its summary not shown as a reply. The thread shows “Compacting…” at once and until it ends; a running turn is never steered with it (it runs next), and text after the command that the call can’t take is said to be unused. Pi has no way to. | P1 |
| Codex `/goal` and `/feedback` | srv/provider/CodexProvider.ts:1162-1173 | Missing | | | P2 |
| `/usage-limits` opens the limits panel | sh/usageLimits.ts:854 | Partial | app/usage/mod.rs, app/composer/menu.rs (`Builtin`) | Ctrl+U and the palette open the Usage page; no slash command. | P2 |
| ACP agents' own commands with input hints | packages/provider-acp | Done | core/provider/acp/map.rs (`commands`), core/provider/acp/session.rs (`available_commands_update`), app/composer/mod.rs (`argument_hint`) | An ACP agent's advertised commands join the `/` menu, with their input hint shown beside the name. | P2 |
| Provider commands only at the start; mid-turn commands wait for the turn | composerSlashCommandSearch.ts:15-30 | Partial | app/composer/trigger.rs (`active_trigger`) | The `/` menu only opens at the start of a message; a command sent mid-turn is queued or steered like any message, not held for the turn's end. | P2 |
| Send-key setting (Enter / Mod+Enter for multiline / Mod+Enter) | ct/settings.ts (`sendShortcut`) | Done | app/settings/pages.rs (`composer`), app/composer/send.rs:49 | Enter, Mod+Enter, or Mod+Enter for several lines (Enter sends a one-line message; once it has several lines Enter starts another): in Settings › Composer and the Send button's right-click menu. | P1 |
| Opposite follow-up while running (`composer.sendAlternate`) | sh/keybindings.ts:94-110 | Done | app/composer.rs:108, :412 | Enter queues and Ctrl+Enter steers, and the composer says so before you press (app/composer.rs:414). | P0 |
| Send in background / send and open a new thread (`mod+alt+enter`) | sh/keybindings.ts | Partial | app/composer/mod.rs (`submit_background`), app/composer/send.rs | Ctrl+Alt+Enter (and Ctrl+Enter with Enter as the send key) on Home's draft starts the thread in the background with a fresh draft. Send and open a new thread from a thread is missing. | P2 |
| Follow-up behaviour setting (steer or queue) | ct/settings.ts:539 | Done | app/settings/pages.rs (`composer`), app/composer/mod.rs:100 | Queue (default) or Steer; the alternate key does the other. | P1 |
| Primary button adapts (Interrupt / Queue / Steer / Update queued / Resume) | web/components/ComposerPrimaryActions.tsx | Done | app/composer/send.rs:89, app/composer/send.rs:208 | The icon says what a click does: send, queue, steer, start in the background, resume a held queue, deny with feedback, save a queued edit; it changes while Ctrl is held (Ctrl-click does the other). Stop is red, says Stopping… until the turn ends, and stays beside Send while you type. | P1 |
| Queued messages stored on the host and shown at the end | web/components/QueuedRunsControl.tsx | Done | core/engine/orchestrator.rs:517, app/composer/queue.rs:202 | Queued items live in the thread's log; after a restart they are rebuilt and held until Resume, unless the thread's cut-off turn was continued (then they send after it) or it waits for a usage limit (then they send after the reset). Two show, "Show n more" opens the rest. | P0 |
| Queued: Send now (promote to steer) | web/components/QueuedRunsControl.tsx | Done | app/composer/queue.rs:312, core/engine/queue.rs:50 | "Send now" per queued row (Command::SteerQueued). | P1 |
| Queued: Edit in the composer (Save / Cancel) | web/queuedMessageEdit.ts | Done | app/composer/queue.rs:131, core/engine/orchestrator.rs:1376 | Click or Alt+Up edits a queued message in place with Save / Cancel (Command::EditQueued). | P1 |
| Queued: Remove | web/components/QueuedRunsControl.tsx | Done | app/thread/mod.rs:343-350 | | P1 |
| Queued: Move to front | web/components/QueuedRunsControl.tsx | Done | app/composer/queue.rs (row menu, drag), core `Command::MoveQueued` | Row menu has Move to front, Move up and Move down, and rows can be dragged; the host re-issues ids so every client sees the order. | P2 |
| Steer the oldest queued (`mod+shift+enter`), edit the latest (`alt+up`) | sh/keybindings.ts | Done | app/actions.rs (`SendAlternate` on mod-shift-enter), app/composer/mod.rs (`on_send_alternate`, `EditLastQueued` on alt-up), app/composer/queue.rs (`steer_oldest_queued`) | With nothing typed, mod+shift+enter sends the oldest queued message now; Alt+Up from an empty composer edits the latest. | P2 |
| Stop or restart holds the queue until Resume | web/useComposerResume.ts, ComposerHeldSendBanner.tsx | Done | core/engine/queue.rs:98, core/engine/orchestrator.rs:517, app/composer/queue.rs:237 | Stop (app, chat bot, Force stop) and a restart hold what was queued (a restart that continues the cut-off turn doesn't); the queue says so with Resume, and Resume is the primary button with nothing typed (Command::ResumeQueue). A new message, Send now and Remove still work; T3 #18805 (stuck after Stop) cannot happen: the held state is visible and resumable. | P1 |
| Prompt stash (`mod+s`, 20 entries with attachments) | web/promptStashStore.ts:11-17 | Missing | | | P2 |
| Prompt history recall (Up / Down in an empty composer) | web/composerPromptHistory.ts | Done | app/composer/history.rs:1, app/composer/mod.rs:665 | Up/Down in an empty composer walks earlier prompts. | P1 |
| Suggested next prompt (ghost text, Tab accepts) | web/usePromptSuggestion.ts | Missing | | | P2 |
| Voice input: mic button and shortcut (auto, hold, toggle), 5 min, Esc cancels | web/speech, web/components/ComposerSpeechButton.tsx | Done | app/voice/mod.rs, app/voice/dictation.rs, voice/control.rs | Ctrl+M (Ctrl+Shift+M steers an agent by name); pill with waveform, timer, live words, Cancel and Done; warns 30 s before the cap; silence auto-stop. See docs/VOICE.md. | P2 |
| Voice: transcript at the caret or over the selection; Send while recording waits | web/components/VoiceInputPill.tsx | Done | voice/insert.rs, app/voice/mod.rs | Spacing and capitalisation fit where it lands; Send or Enter stops, waits for the final pass, then sends. | P2 |
| Voice: local models (Parakeet, Whisper…) with VAD, or cloud / Apple Speech | srv/speech, speech/catalog.json | Done | voice/whisper.rs, voice/model.rs, voice/vad.rs, voice/catalog.rs, app/voice/models.rs | Whisper on candle, in-process and pure Rust (tiny to large-v3 turbo, q8_0); earshot VAD; pinned, verified, resumable downloads. No cloud by design. | P2 |
| Voice options (language, translate, dictionaries, filler removal, LLM cleanup, live preview, microphone priority) | web/speech/postProcessing.ts | Partial | app/voice/settings.rs, voice/postprocess.rs, voice/prompt.rs | Language, translate, vocabulary with heard-as replacements and project terms, fillers, punctuation, live preview, microphone picker with level test, GPU, unload timer. No LLM cleanup (no cloud); one picked microphone, not a priority list. | P2 |
| Voice in other text fields | web/useTextFieldSpeech.tsx | Done | app/voice/mod.rs | Home prompt, palette, inbox reply, review comments and dialogs, issue search, shortcut filter, settings text fields; same shortcut. | P2 |
| Provider status banner (signed out, broken, unsupported version, Refresh) | web/components/ProviderStatusBanner.tsx | Done | app/composer/banner.rs:185 | A banner on the composer's top edge when the agent is missing, not installed, signed out or failing its check: what is wrong, Pick another agent, Settings and Check again (Command::RefreshProviders). | P1 |
| Server update and auto-balance banners | web/components/useSystemComposerBanners.tsx | Missing | | | P2 |
| Usage-limit banner with account reveal and "Manage usage" | web/components/ComposerUsageLimits.tsx | Done | app/composer/banner.rs:238 | At 90 % of the tightest window, or refused, a banner on the composer: share used, plan, reset time, the account hidden until Show account, Manage usage (the provider's page), Usage (Orbit's page) and Dismiss until it changes. A thread waiting out its limit keeps its own banner instead. | P1 |
| Fresh-session and project-clone banners | web/components/ComposerBannerStack.tsx | Missing | | | P2 |

### Models, providers, options

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Codex driver (`codex app-server` JSON-RPC) | packages/effect-codex-app-server | Done | core/provider/codex.rs:1, core/provider/codex/session.rs:24-56 | One supervised app-server per thread with restart and `thread/resume`; T3 shares one, so a crash breaks every thread (#16502, #17045). | P0 |
| Claude Code driver | srv/orchestration-v2/Adapters/ClaudeAdapterV2.ts | Done | core/provider/claude.rs:1 | CLI stream-json held for the whole session; live `set_model` and `set_permission_mode` (claude.rs:533-546) instead of restarts. | P0 |
| Cursor driver | `@cursor/sdk` | Partial | core/provider/presets.rs (`cursor-agent acp`) | Native, through Cursor's ACP mode and the ACP adapter; T3's V2 `@cursor/sdk` worker needs Node, so SDK-only rewind and snapshots are not available. | P2 |
| OpenCode driver (HTTP + SSE) | `@opencode-ai/sdk` | Done | core/provider/opencode.rs, tests/opencode.rs | One `opencode serve` per session on a random loopback port and password; Build / Plan are OpenCode's own agents (#42213); access levels are session permission rules; Stop waits for idle. v2 (`/api/*`) not yet. | P1 |
| Pi driver (`pi --mode rpc`) | provider-pi/server/rpc.ts | Done | core/provider/pi.rs, tests/pi.rs | Native steering, live model and thinking level, resume by session file; Pi has no approvals, so the thread says so once. | P1 |
| ACP driver and ACP Registry (any ACP agent, v2 with v1 fallback) | packages/provider-acp*, effect-acp | Partial | core/provider/acp.rs, core/provider/acp/, tests/acp.rs, core/provider/registry.rs, core/engine/providers.rs, app/settings/providers.rs | ACP v1 with resume/load, sign-in, config options, plan mode; cancel ends the turn only when the agent acknowledges (T3 §3c bug 1). The registry (`ProvidersCommand::Registry`) is read through the engine and kept for offline use (tolerant per agent: unpinned or plain-http entries are skipped); Add makes an ACP instance pinned to the registry's version, run with npx or uvx, or the agent's own program when it is installed; Update moves it to the newer version (engine tests in core/engine/tests/providers.rs). Settings › Agents › More agents › ACP registry browses (with a filter) and adds; each added agent gets its own card with Update to x.y.z when the registry has a newer version (app/settings/cards.rs). Orbit doesn't download program archives (binary-only agents say "Install … first"). ACP version 2 is deliberately not spoken yet: it is a draft (every page of its spec is under `/protocol/v2/draft/`) that redesigns the turn (a turn ends with a `state_update` instead of the prompt's answer, messages carry ids, `tool_call`, `session/load`, `set_mode` and `set_model` are gone, sign-in is `auth/login`), and no agent ships it. Orbit asks for version 1 and reads the answer by its shape, so agents that report 2 with version 1's fields (T3 notes Antigravity) work, and an agent that answers only in version 2's shape is stopped, and shown on its card, with a clear message instead of a broken session (tests/acp.rs). | P1 |
| Grok, fx, Kiro, Antigravity (ACP flavours, Antigravity managed install and sign-in) | provider-grok/server/acpSupport.ts, provider/acp/Antigravity* | Partial | core/provider/presets.rs | Presets for Gemini CLI, Qwen Code, Grok, Kiro, Cursor, Goose and Antigravity appear when installed; flavour quirks (Grok `_meta`, Antigravity eager sign-in and managed install, Kiro steer) not yet. | P2 |
| Muse Code driver | `@muse-code/sdk` | Missing | | | P2 |
| Provider instances (name, accent, env with secret refs, enabled, binary path, launch args, config dir, custom models) | ct/providerInstance.ts:74-100 | Done | proto/settings.rs (`ProviderInstance`), proto/provider.rs, core/engine/sessions.rs, core/engine/providers.rs, app/composer.rs, app/settings/cards.rs, app/settings/agent_editor.rs | Instances in settings with binary, args, config dir, env and enabled; per-runtime settings apply to every instance; probed in parallel; picked in the model popover. Custom models and secret variables per instance (`ProvidersCommand::SetCustomModels`, `SetSecret`) live in `<data>/providers.bin`, outside the logged settings: custom models join the instance's models in the picker; secret values go to the system keychain (a 0600 file without one) and reach only the agent's environment, never the log, events or replies, and go when the instance is removed. Settings › Agents has a card per instance with an editor (name, program, arguments, environment, secrets, custom models, config folder), an enable switch for every instance (built-in ones too: switched off, it leaves the model picker at once and keeps its extras), Remove with a confirmation for agents added here, a way back to the defaults for a changed preset, and Add custom agent. Deliberately no accent colour: it would need a new field in the logged settings, and names tell instances apart. | P1 |
| Several accounts per provider (extra `CODEX_HOME` / `CLAUDE_CONFIG_DIR`) | doc/providers-*.md | Done | proto/settings.rs, core/engine/sessions.rs | Claude #18435 (1,462 reactions). An instance's config dir becomes `CLAUDE_CONFIG_DIR` / `CODEX_HOME`; switching ends the old process first, so no writer-lock clash (#8259, #30630), and hands the context off. | P1 |
| Model selection with generic option descriptors | ct/modelSelection.ts | Done | proto/model.rs:64-178 | Options not reported by the new model are ignored, so a model switch never sends invalid flags. | P0 |
| Claude options from the CLI catalog (effort, thinking, fast mode, context window) | srv/provider/ClaudeModelCatalog.ts:65-108 | Done | core/provider/claude/catalog.rs:1 | Nothing hard-coded. | P0 |
| Codex options from `model/list` (reasoning effort, service tier) | srv/provider/CodexProvider.ts:291-334 | Done | core/provider/codex/map.rs:20 | | P0 |
| Provider default model | ct/model.ts:144 | Done | app/ui.rs:156 | | P1 |
| Model slug aliases | ct/model.ts | Missing | | | P2 |
| Model picker grouped by provider | web/components/ProviderModelPicker.tsx | Done | app/composer.rs:175 | | P0 |
| Model picker favourites, search, stars, "New" badges | web/components/ModelPickerSidebar.tsx | Partial | app/composer/model_picker.rs:415 | A rail of agents plus ★ starred models (kept per computer in shell.json); search spans every agent; stars on each row; a fixed-height list. No "New" badges. | P2 |
| "Show more" older models, Unavailable state, "Set up {provider}" | web/components/ModelPickerContent.tsx | Partial | app/composer/model_picker.rs (`unavailable`, `render_rail`, `list_heading`) | The picker marks an agent "Not installed" or "Signed out" (dimmed rail button, its tooltip, the list heading). No "Show more" for older models and no "Set up {provider}" action. | P2 |
| Unavailable saved model kept with "(Unavailable)" | web/modelSelection.ts | Partial | app/ui.rs (`model_label`) | A saved model the catalog no longer lists shows its raw slug, with no "(Unavailable)" marker. | P2 |
| Account switching inside one config dir | web/components/ProviderModelPicker.tsx | Missing | | | P2 |
| Model picker keys (`mod+shift+m`, jump 1–9, previous / next provider) | sh/keybindings.ts | Partial | app/composer/model_picker.rs:553 | Ctrl+Shift+M opens it on the current model, ↑↓ move a visible highlight, Enter picks, Ctrl+Shift+↑↓ step along the agents. No 1–9 jumps. | P2 |
| Effort control and increase / decrease effort keys | web/components/TraitsPicker.tsx | Done | app/composer/model_picker.rs:252, app/composer/mod.rs:116 | Segmented effort control; Ctrl+Alt+] and Ctrl+Alt+[ step it up and down, Ctrl+Shift+E round; the keys show by the control; from Claude’s Default they step from the middle level. | P1 |
| Boolean and select options (Fast, Thinking, context window) | web/components/TraitsPicker.tsx | Done | app/composer.rs:223-296 | | P1 |
| Fast / Ultrafast speed badge | web/components/TraitsSpeed.tsx | Partial | app/composer/model_picker.rs (`model_summary`), core/provider/claude/catalog.rs (`OPT_FAST`), core/provider/codex/map.rs (`SERVICE_TIER`) | Claude's Fast mode and Codex's Speed tier are model options in the picker; when on, the composer's model pill names them. No speed badge in the thread header, sidebar or timeline. | P2 |
| Custom models (slug, name, capabilities) | web/customModelEditor.logic.ts | Partial | core/engine/providers.rs, proto/provider.rs (`CustomModel`) | Slug, name and context window per instance (`ProvidersCommand::SetCustomModels`), listed in the model picker after the agent's own models and kept across probes and restarts. Settings › Agents › (agent) › Custom models edits any instance's (one id per line; name and context window only through the command). No per-model option descriptors (a custom model shows no effort control). | P2 |
| Context usage shown once reported | web/components/ThreadDetailsUsage.tsx | Done | app/ui.rs:100, app/thread/mod.rs:256, app/fleet.rs:94 | Always visible in header, composer and Fleet; T3 hid it by default (#9352, 45 reactions; Codex #23794). | P0 |
| Claude auto-compact threshold and idle-compaction mode | ct/settings.ts (`compactIdleThreads`) | Missing | | | P2 |
| "Update all" providers | web/components/ProviderUpdatesAction.tsx | Missing | | | P2 |
| Provider health refresh | ct/settings.ts (`providerHealthRefreshInterval`) | Done | app/settings.rs:64, core/engine/orchestrator.rs:438 | On demand and at start, not every 5 minutes. | P1 |
| Provider MCP sign-in (open URL, paste redirect, finish) | web/components/chat/McpSignInAction.tsx | Missing | | One notice per server, not per plugin (#40083). | P2 |

### Permission modes, plan mode, approvals, questions

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Access levels per thread | ct/providerPolicy.ts:25-43 | Done | proto/model.rs:144, app/composer.rs:325, core/provider/claude.rs:126, core/provider/codex/map.rs:186 | Readonly / Ask / Auto-edit / Full; new threads default to Ask, never Full (T3 defaults to full-access). | P0 |
| "Auto" mode (provider auto-review) | ct/providerPolicy.ts | Missing | | | P2 |
| Default access from settings, with per-project override | Settings → Threads | Done | app/settings/pages.rs (`general`), app/project/settings.rs (Access), core/engine/workspaces/access.rs, proto/workspace.rs (`WorkspaceCommand::SetAccess`) | Settings › General sets the access new threads start with; Settings › Projects › New threads › Access overrides it per project (or follows it), never Full, with a reset. The project’s level is kept engine-side in `<data>/project-access.bin` beside the logged ProjectConfig (ephemeral `Event::ProjectAccess`, the snapshot’s `project_access`), and every entry point applies it through `new_thread_config`; chat bots keep their own (lower) level. | P1 |
| Managed policy caps the allowed modes | srv/policy/ManagedPolicy.ts | Missing | | | P2 |
| Per-provider mode fallbacks | doc/permission-modes.md | Partial | app/composer/mod.rs (`render_plan_toggle`) | Plan is hidden when the provider reports no plan mode. | P2 |
| Access mapped to Codex approval policy and sandbox, Claude permission mode | srv/orchestration-v2/Adapters/ClaudeAdapterV2.ts:3706 | Done | core/provider/claude.rs:126, core/provider/codex/map.rs:186 | Elicitations always reach the user (map.rs:186). | P0 |
| Access shortcut (`mod+shift+a`) | sh/keybindings.ts | Missing | | | P2 |
| Plan mode toggle in the composer | ct/providerPolicy.ts:45 | Done | app/composer.rs:307 | T3's web composer always sends `default` (§5.12), so plan mode is unreachable there. | P0 |
| Proposed plan card (Markdown, Plan badge, expand) | web/components/ProposedPlanCard.tsx | Done | app/thread/approvals.rs (`render_plan`) | Markdown under a Plan badge, clipped until Expand plan; Keep planning… takes feedback; once answered it folds to a line that opens again. | P1 |
| Plan card menu (copy, download Markdown, save to workspace) | web/proposedPlan.ts | Missing | | | P2 |
| Implement the plan | (missing in T3) | Done | app/thread/rows.rs:550-559, core/provider/codex/session.rs:604, core/provider/claude/parser.rs:1254 | "Start building" / "Keep planning". T3 has no implement button. | P0 |
| Approval kinds (command, file read, file change, MCP elicitation, permissions) | ct/providerPolicy.ts:49-78 | Done | proto/model.rs:422, core/provider/codex/session.rs:623-688 | | P0 |
| Decisions (accept, accept for session, always, decline, cancel) | ct/providerPolicy.ts | Done | proto/model.rs (`Decision`), core/provider/* | Allow, Allow for session, Always allow (AllowAlways), Deny with feedback, Deny and stop (Cancel) and a provider choice (Choose), mapped in Claude Code, Codex, ACP, OpenCode and Pi. Claude Code's "always" is only ever one of its own permission suggestions, applied exactly as suggested; Orbit never writes Claude's settings files, so the card offers no generic Always allow for it, and an AllowAlways without a suggestion is an allow for the session (recorded as such, core/engine/orchestrator.rs `resolve`). | P1 |
| Provider-supplied option labels, warnings, "More" menu | web/components/ComposerPendingApprovalActions.tsx:28-40 | Done | app/thread/approvals.rs, core/provider/claude/parser.rs (`permission_choices`), codex/session.rs, acp/map.rs | The provider's own answers (Claude Code's suggestions, Codex's execpolicy prefix, ACP options) fill AgentRequest::choices: deny, session and allow show, the rest go to More; buttons are disabled while an answer is sent. Without them Orbit's own answers show, with no Always allow for Claude Code (`offers_always`). | P1 |
| Deny with feedback; typing a reply while an approval is pending declines with that text | web/components/chat/ChatComposer.tsx | Done | app/thread/approvals.rs, app/composer/mod.rs (`deny_with_feedback`) | "Deny with feedback…" opens a field in the card; sending from the composer while an approval waits denies it with those words (the alternate send key still sends the message). | P1 |
| Explanation when a Full-access thread still asks | ct/providerPolicy.ts (`fullAccessOverride`) | Missing | | | P2 |
| "Waiting for approval"; "Interrupt or restart the run to respond" when the process is gone | web/components/TimelinePendingApprovalRow.tsx | Done | app/thread/rows.rs:578, core/engine/status.rs:63 | "Waiting for you" / "Needs approval"; a dead process closes requests with a notice saying to send a message to continue. | P1 |
| File-edit approval shows the change | (T3 #42390 does not) | Done | app/thread/rows.rs:502 | Diff preview in the card. | P0 |
| Subagent and child approvals surface in the parent | web/components/ChildThreadApprovals.tsx | Done | core/engine/tests.rs (`a_subagents_approval_reaches_the_parent_thread`) | A subagent's approval, running or in the background, waits in the parent thread and the answer goes back through its session (engine test); no "from {child}" label. | P1 |
| Thread banner "Open approval / Open question" | web/components/ThreadActivityBanners.tsx | Done | app/inbox.rs:117-153, app/shell.rs:300 | Inbox answers commands, edits and tools inline from any screen; title-bar "n need you". | P0 |
| User-input questions: header, options with descriptions and previews, multi-select, custom answer, required | ct/orchestrationV2.ts:1569 | Done | proto/model.rs (`QuestionOption::preview`), app/thread/questions.rs | Header (Claude Code, Codex, OpenCode, Pi), descriptions, option previews (Claude Code's preview/markdown) shown for the chosen option, multi-select, own words and Skip; Inbox cards show the header and the first preview. | P0 |
| Several questions with previous / next | web/components/ComposerPendingUserInputPanel.tsx | Done | app/thread/questions.rs:1 | Questionnaire panel: "2 of 3", Previous/Next, Submit, number keys, multi-select, free text, Skip. | P1 |
| Dismiss a question without answering | web/pendingUserInput.ts | Done | app/thread/questions.rs (Skip / Skip all button), app/thread/mod.rs (`skip_questions`) | Skip resolves every pending question with a Deny saying "The user chose not to answer.", so the agent stops waiting instead of hanging. | P2 |
| Per-question attachments | web/questionAttachments.ts | Missing | | | P2 |
| Answer questions from the Inbox | (Orbit Inbox) | Done | app/inbox.rs:134 | Inbox cards answer questions inline (numbers, multi-select, `r` reply, plan approve/keep planning). | P1 |
| MCP Apps rendered in chat (sandboxed) | web/components/chat/McpAppFrame.tsx | Missing | | | P2 |
| HTML renders (visual replies via `html_preview` / `html_render`) | srv/htmlRender/HtmlRender.ts | Missing | | | P2 |
| T3 MCP tools for the agent (`send_to_user`, `send_attachments`, `request_secret`) | srv/mcp/toolkits/* | Missing | | Never export the host token to the agent's whole process tree (T3 §3c). | P2 |

## C. Code and dev tooling

### Diff panel

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Review panel beside the thread | web/components/DiffPanel.tsx | Done | app/review.rs:191, app/actions.rs:34 | Resizable sheet (Ctrl+R). | P0 |
| Scope: Changes (branch against a base ref) | web/diffPanelStore.ts | Done | app/review/mod.rs (`Scope::Branch`), core/git/diff.rs | Any local or remote branch from a searchable picker, defaulting to the project's base. | P0 |
| Scope: Uncommitted | web/components/DiffPanel.tsx | Done | app/review.rs:30, core/git/diff.rs:86 | | P0 |
| Scope: Latest turn | web/components/DiffPanel.tsx | Done | app/review.rs:43, core/engine/orchestrator.rs:219 | | P0 |
| Scope: any earlier turn (Turn ▸ submenu) | web/components/DiffPanel.tsx:983-1060 | Done | app/review/mod.rs (`render_turn_picker`), proto/wire.rs (`DiffScope::SinceTurn`) | Every turn labelled with its prompt, plus "Include later turns" (a turn and everything since, Emdash #1635). Follows the latest turn until another is picked. | P1 |
| Scope: one local commit (merge commits against first parent) | review/ReviewService.ts | Missing | | | P2 |
| Scope: one tool call's diff, opened from the timeline | web/components/chat/useRightPanelActions.ts:312 | Done | app/thread/edits.rs:1, app/thread/inspector.rs:296, app/thread/rows.rs:1065 | Edit rows show the call's own diff inline; the step inspector shows the diff for exactly that step's files, with "Open in review". | P1 |
| Scope persisted per thread | web/diffPanelStore.ts | Missing | | Keep it with the thread on the host; T3 leaks entries for archived threads (§1 C bugs). | P2 |
| Whole-thread diff | `getFullThreadDiff` | Done | app/review.rs:44, core/engine/orchestrator.rs:223 | | P0 |
| One patch per tracked repository (multi-repo) | ct/checkpointDiff.ts | Missing | | | P2 |
| Turn diff leaves out files brought in by pull / merge / rebase | checkpointing/CheckpointDiffQuery.ts (`listAuthoredPaths`) | Missing | | | P2 |
| Base-ref picker ("Comparing {head} against {base}", use remote version) | web/lib/baseRefChoices.ts | Done | app/review/mod.rs (`load_branches`) | "Comparing orbit/x with main"; remote branches (`origin/main`) are in the same list. | P1 |
| Repository picker (multi-repo threads) | web/components/DiffPanel.tsx:1184-1220 | Missing | | | P2 |
| Split / unified toggle | web/components/DiffPanel.tsx | Done | app/review.rs:141 | | P0 |
| Line wrap toggle | web/components/DiffPanel.tsx | Done | app/review/mod.rs (View menu, Alt+Z) | | P1 |
| Hide whitespace toggle | web/components/DiffPanel.tsx | Missing | | | P2 |
| Hide test files | sh/changedFileKind | Done | app/review/model.rs (`is_test_file`), app/review/mod.rs | Conventions across languages, unit-tested. When it hides files the summary says "N test files hidden" with Show, and a change of only tests says so instead of "No files match the filter.". | P2 |
| File tree (folders, +/− stats, reveal file) | web/components/diffs/DiffFileTree.tsx | Done | app/review/mod.rs (`render_tree_panel`), app/review/model.rs | Filterable, keyboard-driven (arrows; Alt+Up/Down walk files from the diff), single-child folders merged, status letter, counts, reviewed and overlap marks; clicking a diff line selects its file. | P1 |
| Refresh and throttled live refresh | web/components/DiffPanel.tsx (`useLiveRefresh`) | Done | core/engine/review.rs, app/review/mod.rs (`refresh_live`) | One watcher per repository shared by open threads; a change costs one `git status`; the sheet reloads at most every 400 ms, skips identical patches and keeps the line under the pointer. | P1 |
| Collapse / expand all files | web/components/DiffPanel.tsx | Done | app/review/mod.rs (View menu) | Reviewed files collapse on their own. | P2 |
| Scroll position restored per scope | web/components/diffs/useCodeViewScrollRestore.ts | Missing | | | P2 |
| Highlighted rendering, lazy large files, expandable context | web/components/DiffWorkerPoolProvider.tsx, StyledDiffCodeView.tsx | Done | app/review/mod.rs, core/git/diff.rs | One `git diff` for all files, parsed off the UI thread; tree-sitter highlighting (12 languages); one virtualized list with expandable context. 802 files / 49,609 changed lines: fetch and parse 290 ms, shown in 3 ms; wheel scrolling p99 13.6 ms, no frame over 18 ms (docs/BENCHMARKS.md). Lock files, generated files and diffs over 1,500 lines start collapsed with the reason in their header; "Show all lines" reads a file whole so every unchanged gap unfolds in place. No pinned file headers (gpui-kit's diff has no sticky headers). | P0 |
| Review comments sent to the agent (select lines, comment, chips with next message) | web/reviewCommentContext.ts, web/components/diffs/AnnotatableCodeView.tsx | Done | app/review/mod.rs (`send_comments`), app/review/model.rs (`comments_message`) | Comments stay with the thread across sheet opens and go as one follow-up with `path:line`, the quoted diff and the note (queued if the agent is busy). Not yet chips in the composer (WP6). | P1 |
| Whole-file comments | `buildFileReviewComment` | Done | app/review/mod.rs (file menu) | | P2 |
| File actions (open in preview or editor, reveal, open with, copy path) | web/diffFileActions.ts | Done | app/review/mod.rs (`file_menu`), app/files/editor.rs (`open_file_in`) | Open in the preferred editor at the first changed line, "Open with" each installed editor or the default app, show in folder, copy path, show all lines, revert file, comment. | P1 |
| Commit links open in the diff pane | web/components/DiffPanel.tsx | Missing | | | P2 |
| Settings → Diffs (default layout, ignore whitespace, collapsed files, proactive panels, open PRs in app) | web/components/settings/SettingsPanels.tsx:1709-1850 | Partial | app/settings/pages.rs (`diffs`), app/settings/nav.rs (`DIFFS`), app/review/state.rs (`ReviewPrefs`) | Settings › Diffs has side-by-side (the default layout), collapse files when a review opens, wrap, color-blind palette and hide test files. No ignore-whitespace, proactive-panel or open-PRs-in-app settings. | P2 |
| Diff colour scheme (red-green or colour-blind safe) | ct/settings.ts (`diffColorScheme`) | Done | app/review/mod.rs (`palette`), app/settings/pages.rs (`diffs`) | Blue/orange from theme tokens for lines, word changes, tree and counts; signs keep +/− shapes. A switch in Settings › Diffs (and in the review's menu), with split, collapse files, wrap and hide tests; it works in every theme. | P1 |

### Checkpoints, revert, restore

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Snapshot before the first turn and after every turn, without touching the user's index or HEAD | srv/orchestration-v2/CheckpointService.ts:35-41 | Done | core/engine/orchestrator.rs:1331, core/git/checkpoint.rs:50 | Baseline and every turn end use git.checkpoint(): private per-thread index, pinned at refs/orbit/checkpoints/<thread>/<n>. | P0 |
| Large untracked files left out of snapshots | (T3 #38102 filled a 96 GB disk) | Done | core/git/checkpoint.rs:221, core/git/mod.rs:170 | 50 MB cap per new untracked file. | P0 |
| Nested repositories snapshotted as their own scopes | CheckpointService.ts:292 | Missing | | | P2 |
| Diff size limit with `[truncated]` marker | vcs/VcsDriver.ts:43 | Missing | | Stream and virtualise instead of truncating at 10 MB. | P2 |
| Revert and keep changes (rewind the chat only) | web/components/chat/ChatOverlayHosts.tsx:220-300 | Done | core/engine/orchestrator.rs:996 | Same as Edit from here. | P0 |
| Revert files too (restore files from a turn's checkpoint) | web/components/chat/useTimelineRewind.ts | Done | app/review/dialogs.rs:261, app/thread/rows.rs:1279 | Review "Restore to before turn N…", timeline "Undo turn…" and Edit's "Restore files too" all send RestoreCheckpoint. | P0 |
| Revert repositories too (multi-repo, all-or-nothing) | CheckpointService.ts:821-900 | Missing | | | P2 |
| Undo a restore | (not in T3) | Done | core/engine/review.rs (`UndoRestore`), app/review/dialogs.rs | Undo in the notification and the sheet's menu; undoing again swaps back. | P1 |
| Branch-changed banner with "Restore branch" | web/components/chat/ThreadActivityBanners.tsx:300-350 | Done | app/review/branch.rs, core/engine/git_actions.rs | Above the composer and in the review when the checkout's branch differs from the thread's (or HEAD is detached): "Switch back", or "Keep new branch" to make it the thread's. Threads in the project folder remember the branch they began on. | P1 |
| Checkpoint refs deleted when no longer needed | `deleteCheckpointRefs` | Done | core/engine/maintenance.rs, core/git/checkpoint.rs:93, :131 | Removed on thread delete; settled or archived threads are pruned to their baseline and newest checkpoints after Settings › Maintenance's age (default 30 days); "Prune now" also drops refs of threads that no longer exist. | P1 |

### Terminal

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| PTY on the host with default shell resolution (pwsh, powershell, cmd; `$SHELL`) | srv/terminal/Manager.ts:100-140 | Done | core/terminal.rs:126, :176 | ConPTY with a Job Object; the whole tree dies on close. | P1 |
| Shell override | `T3CODE_TERMINAL_SHELL` | Partial | core/terminal.rs (`Shell::user_default`), core/engine/status.rs (`open_terminal_as`) | The terminal manager takes a `Shell`, but the engine always passes `Shell::user_default()` ($SHELL, a login shell on macOS; pwsh on Windows); no setting or environment variable overrides it. | P2 |
| Terminal renderer | web/terminal/ghostty/* (libghostty-vt WASM on Canvas 2D) | Done | term/view.rs, app/thread/terminal.rs:23, app/project/runs.rs:24 | TerminalView is mounted by the thread's terminal panel (mod+j) and by the run dock. | P1 |
| Per-thread terminal drawer with groups and splits | web/components/ThreadTerminalDrawer.tsx | Done | app/thread/terminal.rs:582, :788, :1118 | Tabs of terminals split side by side or stacked (a split the other way re-arranges the tab), with a list naming them once there are two; panes are resizable. No hard limit of 4: a pane splits while it stays at least 40 columns wide or 10 rows high (§1 C bugs). Also in the run dock's Terminal tab. | P1 |
| Terminal keys (toggle, split, split vertical, new, close) | sh/keybindings.ts:67-75 | Done | app/thread/terminal.rs:80 | Toggle Ctrl+` (keeps the terminals running), split right Cmd+D / Ctrl+Alt+R, split down Cmd+Shift+D / Ctrl+Alt+D, new Cmd+T / Ctrl+Shift+T, close Cmd+W / Ctrl+Shift+W, next and previous Cmd+Alt+] / [ (Ctrl+Alt+] / [), find Cmd+F / Ctrl+Shift+F; all rebindable in keybindings.json and shown on the toolbar's tooltips. | P1 |
| Focused terminal keeps Ctrl chords, Escape and Ctrl+W | sh/keybindings.ts:410 | Done | term/lib.rs:116, :128, app/thread/terminal.rs:80, :1515 | Every Ctrl, Alt and Ctrl+Alt chord, Escape, the function, editing and arrow keys reach the shell, also when the app binds them without a context; a test resolves every one of them through the whole keymap. The app keeps Cmd chords (macOS), Ctrl+Shift chords, Ctrl+Tab, Ctrl+` and Ctrl with digits, = and -. T3 #6362, #731 avoided. | P1 |
| Tab label from the foreground process | srv/terminal/Manager.ts:395-410 | Partial | app/thread/terminal.rs (`TerminalPane::label`), term/view.rs (`title`) | The tab shows the title the shell set (OSC), else "Terminal N"; no lookup of the foreground process (T3 polls the process table every second). | P2 |
| Terminals keep running across thread switches | web/components/PersistentThreadTerminals.tsx | Done | core/engine/host.rs:155, app/thread/terminal.rs:633, :1387, app/shell.rs:670 | PTYs live in the engine. A view dropped past LIVE_VIEWS detaches: its tabs and splits are remembered, and the next view re-attaches every terminal by id with its scrollback (HostCommand::ReattachTerminal). Terminals close only when the user closes them or the thread is deleted. | P1 |
| Scrollback saved to disk and replayed after restart (5,000 lines / 8 MiB) | srv/terminal/Manager.ts:1208-1240 | Partial | core/terminal.rs (`Scrollback`, `SCROLLBACK_BYTES`), core/engine/host.rs (attach reply with `scrollback`) | The engine keeps each terminal's last 256 KiB and replays it on attach (app reopened, a sleeping terminal woken). It is not written to disk, so an engine restart loses it. | P2 |
| Context menu: Add to chat, Copy, Paste, Select all, Jump to latest | web/components/ThreadTerminalDrawer.tsx:414-441 | Done | app/thread/terminal.rs:476 | Copy, Paste, Add selection to composer, Select all, Find, Jump to latest, Clear, Split right / down, Close. Scrolled back, a "Jump to latest" button floats over the output. | P1 |
| Scroll keys (Shift+PgUp / PgDn, jump to start / end) | web/components/ThreadTerminalDrawer.tsx | Done | term/lib.rs:80-85 | | P2 |
| Link detection (URLs, `file:line:col`, TypeScript errors, wrapped paths) | web/terminal-links.ts | Done | term/links.rs:39, :83, app/thread/terminal.rs:1412 | URLs and file paths with a position (`a.rs:12:5`, TypeScript `a.ts(12,5)`, Maven `Foo.java:[3,1]`, Python `"file", line N`), also across wrapped rows. Ctrl+click (Cmd+click) opens a path in the thread's folder in the file viewer at its line, and one outside it in the editor at line and column. Prose, host:port and Git remotes stay text. | P1 |
| Read-only observers with paste disabled | srv/terminal/OutputProtocol.ts | Missing | | | P2 |
| Answers device-attribute and cursor queries | (T3 #6058: fish stalled 10 s) | Done | term/lib.rs:17-20, core/terminal.rs:19-22 | | P1 |
| Layout-aware input (AltGr, dead keys, IME) | (T3 #13046: `@` on German layout) | Done | term/keys.rs:1-6 | | P1 |

### Git and VCS (local)

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Live VCS status | srv/vcs/VcsStatusBroadcaster.ts | Done | core/engine/workspaces.rs:12, core/engine/review.rs:120, app/sidebar.rs:925, app/thread/mod.rs:1293 | Debounced watchers drive Event::GitStatus per root, shown as a GitBadge in the sidebar and thread header; no polling. | P1 |
| Automatic `git fetch` every 30 s | ct/settings.ts:1110 | Missing | | Back off when idle, on battery, or when the window is hidden. | P2 |
| Branch selector (search, badges, start from remote, create and switch) | web/components/BranchPicker.tsx | Done | app/forge/branches.rs, core/engine/git_actions.rs, core/git/status.rs | The header's branch opens a searchable list (current and default first, then by last commit; local, then remote): switch, start a tracking branch from a remote one, or create from what is typed. A branch checked out elsewhere says where instead of failing. Codex users asked to "put the branch selection BACK" (#49532). | P1 |
| Current branch shown on the thread | web/components/BranchToolbar.tsx | Done | app/thread/mod.rs:1293, app/project/mod.rs:42 | The header badge takes the branch from the live GitSummary (or "(head)"), for local threads too. | P1 |
| Copy branch name | web/components/BranchToolbar.tsx | Done | app/thread_menu.rs:174 | | P2 |
| "Start new worktrees from remote by default" | web/components/settings/WorktreesSettings.tsx | Missing | | | P2 |
| Git actions control (Commit / Commit & push / Commit, push & PR / Push & create PR / Pull / Sync / Publish / Init) | web/components/GitActionsControl.tsx | Done | app/forge/ship_pill.rs, core/engine/git_actions.rs, core/git/remote.rs | The ship pill's click is the next step; its menu has Commit, Push, Pull, Sync (rebase then push), Publish branch and Create pull request, each enabled only when it can run, and Create repository (git init) in a folder without one. Deterministic buttons, not agent steps (Cursor `/worktree` complaint). | P1 |
| Disabled-action hints (behind upstream, no origin, detached HEAD) | web/components/GitActionsControl.logic.ts | Partial | app/forge/ship_pill.rs (`menu_actions`, `ShipPill` tooltip), proto/forge.rs (`ShipState::note`) | Menu items are disabled when they can't run, and the pill's tooltip gives the reason the host part is missing (signed out, no remote); a disabled menu item says nothing about why (behind upstream, no origin, detached HEAD). | P2 |
| Commit dialog (file checklist, optional message, commit on a new branch) | web/components/GitActionsControl.tsx | Done | app/review/commit.rs, core/engine/git_actions.rs | Files to include (all or some), a message written for you when left empty (or regenerated), "Commit on a new branch" with a name from the thread's title, and Push after committing. | P1 |
| Confirmation when acting on the default branch, with "check out a feature branch" | web/components/GitActionsControl.tsx | Done | app/review/commit.rs (`confirm_default`), app/forge/ship_pill.rs (`perform`) | Committing or pushing straight onto the default branch asks first; the commit dialog starts with a feature branch checked there, and the question offers "Commit on <branch>" instead. | P1 |
| Progress phases (branch, commit, push, PR) with output and timer | srv/git/GitWorkflowService.ts | Done | app/forge/activity.rs, core/engine/git_actions.rs (`GitCommand::Progress`) | The ship pill shows the step, the seconds it has run and git's last output line, then a check (or what failed, with the whole message in a notification). Polled only while an action runs. | P2 |
| Publish repository wizard (provider, repo, visibility, protocol) | web/components/GitActionsControl.tsx:558-990 | Missing | | | P2 |
| Pull | `vcs.pull` | Done | app/forge/ship_pill.rs (`ShipAction::Pull`, `menu_actions`), core/engine/git_actions.rs (`GitCommand::Pull`), core/git/remote.rs (`pull`) | Pull in the ship pill's menu (enabled when behind or pushed) runs `git pull --ff-only` with progress; Sync pulls with `--rebase --autostash` then pushes. | P2 |
| Created PRs linked to the thread, including ones the agent opens with `gh pr create` | srv/git/linkCreatedPullRequest.ts | Done | core/engine/links.rs (`link_from_tool`), core/forge/links.rs | Pull requests Orbit opens, checks out or fixes are linked, and so are ones the agent opens with `gh pr create` or `glab mr create` (the address they print; replay fixtures in core/tests/fixtures/forge). | P1 |

### Source-control hosts and auth

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| GitHub (token, `GH_TOKEN`, `gh` auth, account per host) | packages/source-control-github | Done | core/forge/github.rs:75, core/forge/mod.rs:330, app/forge/mod.rs:792 | All GitHub work goes through the user's own gh (GH_TOKEN works); per-host sign-in check with install/sign-in fixes on the PR page. | P1 |
| GitHub App device-flow sign-in | source-control-github/server/GitHubAppSignIn.ts | Missing | | | P2 |
| GitLab (`glab`) | packages/source-control-gitlab | Done | core/forge/gitlab.rs:56, core/forge/mod.rs:335, app/settings/pages.rs (`integrations`) | GitLab over glab: MRs, pipelines, merge, issues; glab program in Settings › Integrations. | P2 |
| Forgejo / Gitea (`fj`, `tea`) | packages/source-control-forgejo | Missing | | | P2 |
| Azure DevOps (`az devops`) | packages/source-control-azure | Missing | | | P2 |
| Bitbucket (token or Atlassian email + API token) | packages/source-control-bitbucket | Missing | | | P2 |
| Cursor Origin, GitCafe, TanStack Source | sourceControl/sourceControlDefinitions.ts | Missing | | | P2 |
| Rescan host detection | sourceControl/SourceControlDiscovery.ts | Partial | app/forge/mod.rs:772, core/forge/mod.rs:194 | Check again / Refresh re-detect the CLI and sign-in; remote re-read only after a 5-minute cache; no list of detected hosts or rescan button. | P2 |
| Remove agent credits when merging | ct/settings.ts (`removeAgentCreditsOnMerge`) | Missing | | | P2 |
| PR routing across environments (Read PRs / Read and act) | web/components/settings/PullRequestRoutingSettings.tsx | Missing | | | P2 |

### Pull requests

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| PR list with filters (involvement, state, draft, review, checks, labels, authors, scope) | web/components/pullRequest/PullRequestsPage.tsx | Done | app/forge/list.rs (`Refine`), core/forge/github.rs, core/forge/gitlab.rs | State tabs (open, merged, closed) and who is involved (everyone, involving me, review requested, created by me, assigned to me) on the host; draft, review, checks, labels and authors narrow the fetched list without new requests. Fetch on demand with conditional requests; T3 re-fetched every PR on focus and burned GraphQL quota (#13496). | P1 |
| Saved views for PR lists | web/pullRequestSavedViews.ts | Missing | | Store on the host so they sync (T3's are browser-only). | P2 |
| Quick actions on Shift, drag-to-close, stack badges | web/components/pullRequest/PullRequestsPage.tsx | Missing | | | P2 |
| Summary tab (edit title and body, tick checkboxes) | PullRequestSummaryTab.tsx | Partial | app/forge/detail.rs (Overview tab, `TextView::markdown` body) | The Overview tab shows the title and the body as markdown, read-only; no editing title or body and no ticking checkboxes. | P2 |
| Activity tab (comments, reactions, resolve threads, reply) | PullRequestTimelineTab.tsx | Partial | app/forge/detail.rs (reviews and comments timeline), core/forge/github.rs (`reviews`, `comments` in `PR_DETAIL_FIELDS`) | Overview lists reviews (with verdict) and comments oldest first, read-only; no reply, reactions or resolving threads. | P2 |
| Code tab (draft line comments, Submit review, viewed marks) | PullRequestCodeTab.tsx, filesViewedStore.ts | Done | app/forge/code.rs, app/forge/viewed.rs, core/forge/github.rs (`submit_review`) | The whole diff with word highlights; line or range comments drafted from the + beside a line; Submit review (comment, approve, request changes) pinned to the loaded head commit. Viewed marks fold the file and are kept on this computer (`<data>/viewed.json`, app/forge/viewed.rs) by pull request, head commit and path; marks older than 30 days are dropped, and on a new head commit a file whose change reads the same keeps its mark while any other starts unviewed, as on GitHub (2026-12-01). | P1 |
| Checks (logs, rerun) | PullRequestDetailPanel.tsx | Done | app/forge/detail.rs (`render_checks`), core/forge/github.rs (`job_log`, `rerun`) | A check that ran as a job opens its log under its row (the failing part when it failed); Rerun failed or every check from the Checks header. | P1 |
| Merge (merge, squash, rebase, fast-forward), ready / draft, close / reopen, delete branch, update branch | ct/pullRequest.ts:59-80 | Done | app/forge/detail.rs (`render_actions`, `render_more`), core/forge/github.rs, core/forge/gitlab.rs | Merge, squash or rebase (as the repository allows) or auto-merge; ready / draft, close / reopen (asks first), update branch (a button when behind) and delete branch after a merge or close. No fast-forward choice: neither gh nor glab offers one per merge (GitLab's is a project setting). | P1 |
| Auto-merge, revert, approve fork workflows | ct/pullRequest.ts | Partial | app/forge/mod.rs (`set_auto_merge`), app/forge/detail.rs, core/forge/github.rs (`merge` with `--auto`, `disable_auto_merge`) | Auto-merge can be turned on and off from the detail (shown on the ship pill); no revert and no approving fork workflow runs. | P2 |
| Request reviewers, labels, reactions | ct/pullRequest.ts | Missing | | | P2 |
| Merge pinned to the loaded head commit ("Load new commits") | PullRequestDetailPanel.tsx | Partial | app/forge/mod.rs (`confirm_merge`), core/forge/github.rs (`merge`, `--match-head-commit`), core/forge/gitlab.rs (`merge`, `sha`) | Merge sends the loaded head commit (named in the confirmation), so a newer push makes the host refuse it; no "Load new commits" prompt, only the host's error. | P2 |
| Merge stack / Rebase stack | PullRequestDetailPanel.tsx | Missing | | | P2 |
| Work on a PR (check out locally or in a worktree, thread with the PR attached) | srv/git/GitManager.ts (`preparePullRequestThread`) | Done | app/forge/detail.rs, core/engine/forge.rs (`CheckoutHere`) | "Open in a thread" checks the branch out on its own worktree (or reuses the thread or worktree that has it, #42402) or in the project folder itself (refused with uncommitted changes); the thread has the pull request linked. | P1 |
| Linked items panel, "Link pull request", agent tools to link and watch | web/components/LinkPullRequestDialog.tsx, ThreadPullRequestsPanel.tsx | Done | app/forge/links.rs, core/engine/links.rs, cli/src/forge.rs | The header's link button lists the thread's pull requests and issues with state, checks and review; link by number or address, unlink, watch, open, copy. Agents use `orbit pr links|link|unlink|watch` (MCP tools `link_pull_request`, `watch_pull_request`…). A reused branch never stays tied to an old merged PR (#4970). | P1 |
| PR watch: wake the agent on failed checks, approvals, comments, conflicts | srv/pullRequest/PullRequestWatchService.ts | Done | core/engine/links.rs (`ensure_watch_loop`, `wake_message`) | A watched pull request is read on a back-off (one minute after a change, doubling to fifteen); failing checks (with their logs), requested changes, comments and conflicts wake the agent; approvals, merges and closes leave a notice. The watch list survives restarts. T3's sweep leaked 1.7 GB per hour (#25172). | P1 |
| Review guide (agent writes ordered stops in a temporary checkout) | srv/pullRequest/PullRequestReviewGuideService.ts | Missing | | | P2 |

### Issues and triage

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Issues page (GitHub, GitLab, Azure DevOps, Forgejo, Linear; filters, search, load more, saved views) | web/components/issue/IssuesPage.tsx | Partial | app/forge/issues.rs:27, core/forge/mod.rs:354 | Issues tab (GitHub, GitLab, Linear, Jira) with search; no Azure/Forgejo, filters, paging or saved views. | P2 |
| Issue detail (comment, edit, labels, assignees, reactions, state) | srv/issue/IssueService.ts | Partial | app/forge/issues.rs:146 | Read-only issue detail (body, labels, assignee, comments); no commenting, editing, changing labels, assignees or state, or reactions. | P2 |
| Link an issue to a thread; start a thread from an issue | srv/issue/IssueService.ts | Done | core/engine/forge.rs:156, app/forge/issues.rs:205, app/forge/links.rs | "Start a thread" from an issue (optionally on a worktree with an issue branch; `orbit issue start`) keeps the issue linked to the thread; issues can also be linked by address from the link panel. | P2 |
| Linear accounts with per-project team binding | packages/issue-tracker-linear | Partial | core/forge/linear.rs:1, app/settings/pages.rs (`integrations`) | One Linear API key (assigned issues + search); one account, no per-project team. | P2 |
| Triage an issue (project-less thread with a playbook and the app's own source) | srv/triage/TriageService.ts:19-100 | Missing | | Orbit version: a thread on Orbit's own source and logs that drafts a bug report. | P2 |

### Text generation

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Commit message generation | provider-core/server/textGeneration.ts:122-145 | Done | core/engine/textgen.rs, app/review/dialogs.rs:46 | The commit dialog generates the message (TextTask::CommitMessage), with Regenerate. | P1 |
| PR title and body generation (from the thread's work and checks) | provider-core/server/textGeneration.ts | Done | core/engine/textgen.rs, app/review/dialogs.rs:180 | The create-PR dialog generates title and body (TextTask::PullRequest) unless edited, with Regenerate. | P1 |
| Branch name generation | provider-core/server/textGeneration.ts | Partial | app/review/commit.rs (`suggested_branch`), core/forge/prompt.rs (issue branch from title), core/forge/linear.rs (`branchName`) | Branch names are slugs of the thread's or issue's title (or Linear's suggested name); no model-generated name (no `TextTask` for it). | P2 |
| Backends: coding agent, or OpenAI / Anthropic / OpenRouter / OpenAI-compatible (Ollama, LM Studio) | srv/textGeneration/textGeneratorDrivers.ts | Partial | core/engine/textgen.rs (`text_launch`, `generate`), core/provider/oneshot.rs | The coding agent backend only: the thread's agent, else Claude Code or Codex one-shot, else a headless session; no direct API backends (OpenAI, Anthropic, OpenRouter, OpenAI-compatible). | P2 |
| Per-task model picker with Test | Settings → Text generation | Missing | | | P2 |
| Writing style (repository conventions, Conventional Commits, custom; follow PR templates) | web/components/settings/SourceControlWritingSettings.tsx:49-69 | Partial | core/forge/prompt.rs (`commit_input`, `pr_input`), core/engine/forge.rs (`pr_template`), core/engine/textgen.rs | Commit messages follow the repository's recent subjects and PR bodies follow its pull/merge request template, always; no setting to pick Conventional Commits or a custom style. | P2 |

### Preview browser

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Preview panel with tabs, back / forward / refresh, URL bar, search engine | web/components/preview/PreviewView.tsx | Partial | crates/orbit-browser (engine/chrome/), app/thread/browser.rs | One page per thread beside the conversation (Ctrl+Shift+B), back / forward / reload, address bar, open in system browser. On Linux the installed Chrome renders it headless over the DevTools pipe (Wayland and X11), each page at its window’s device scale, following it live to a monitor of another scale (a virtual screen per scale, no restart or reload), WebKitGTK without it; macOS and Windows use their web view unless Chrome is chosen (Settings › General › Preview). Dev tools with the system web views only. No tabs or search engine. Off unless opened; hidden pages are released after five minutes. T3's idle preview used 228% GPU (#14730) and 11 GB (#37987). | P2 |
| Find on page, zoom, device presets, colour-scheme emulation | web/components/preview/PreviewFindBar.tsx | Missing | | | P2 |
| Empty state with discovered local servers and recent URLs; stop a dev server | web/components/preview/PreviewEmptyState.tsx | Partial | app/thread/browser.rs | Addresses the agent's replies, commands and the thread's terminal print are offered on the empty page and as "Open preview localhost:3000" in the header. No stop. | P2 |
| Floating mini-player, picture-in-picture, pop-out window | web/components/ThreadPreviewMiniPlayer.tsx | Missing | | | P2 |
| Element picking and annotation sent to chat | desk/preview/PickPreload.ts | Done | crates/orbit-browser/src/engine/chrome/capture.rs, crates/orbit-browser/src/view.rs, app/thread/browser.rs | Chrome engine: the toolbar's Pick element highlights what is under the pointer (Chrome's own inspect overlay, with its size label); a click adds a chip with the selector, the trimmed outer HTML and a crop to the composer, where the note is the message itself. The system web views say it needs Chrome. Chrome pages also: downloads go to Downloads under a name no file there has (headless Chrome would write over one), named in the notice; a page Chrome opens for a middle-click or a link without an opener follows the new-window rule and is closed; keys held when the page loses the keyboard are released (crates/orbit-browser/src/engine/chrome/downloads.rs, mod.rs `new_page`, live test in live_tests.rs). | P2 |
| Screenshot and screen recording with cursor overlay | desk/preview/RecordingInput.ts | Partial | crates/orbit-browser/src/engine/chrome/capture.rs, crates/orbit-browser/src/engine/chrome/page.rs | Chrome engine: Add screenshot captures a dragged region or (a click) the whole view as a PNG at the device scale, attached to the composer. No recording. | P2 |
| Agent browser automation (MCP tools, tab ownership, cursor overlay) | ct/previewAutomation.ts:20-50 | Missing | | | P2 |
| Port discovery attributed to threads | srv/preview/PortScanner.ts | Partial | app/thread/browser.rs | The worktree's reserved port (core/git/worktree.rs) is offered with the addresses seen in the thread; no port scanning. | P2 |
| Remote localhost tunnel and port forwarding | desk/preview/LoopbackTunnel.ts, srv/preview/PreviewTunnel.ts | Missing | | | P2 |
| Browser profiles, cookie import, passkeys | desk/preview/BrowserImport/ | Missing | | | P2 |
| Default browser on macOS | doc/default-browser.md | Missing | | | P2 |
| Headless server browser streamed as a screencast | srv/preview/ServerBrowser.ts | Partial | crates/orbit-browser/src/engine/chrome/ | The preview itself is a headless Chrome screencast (frames decoded off the UI thread, input sent back), on this computer; not streamed from a remote host. | P2 |

### SnapShot (window capture into a draft)

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Global shortcut captures the foreground window into the draft | desk/snapShot/DesktopSnapShot.ts | Missing | | | P2 |
| Optional accessibility tree and app text | desk/snapShot/SnapShotAccessibility*.ts | Missing | | | P2 |
| Per-platform capture (macOS, Windows, Linux Wayland variants) | desk/snapShot/{Mac,Gnome,Kde,Hyprland,Niri,Portal}*.ts | Missing | | | P2 |
| Shortcut configuration with collision checks; sound, flash, animation toggles | desk/snapShot/CaptureShortcutConfig.ts | Missing | | | P2 |
| Pending captures survive a crash | desk/snapShot/DesktopSnapShot.ts | Missing | | | P2 |

### Workflows (Labs)

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Durable scripted workflows (journaled steps, resume after restart, hot reload) | srv/workflows/WorkflowEngine.ts | Missing | | | P2 |
| Triggers (every, daily, webhook, new issues and PRs) | srv/workflows/triggers.ts | Partial | core/automations/mod.rs:56, proto/automation.rs:58 | Automations start on schedules or events (labeled issues, failed checks, review requests, pushes, chained finishes); no webhook, no scripted workflows. | P2 |
| Agent steps in hidden threads, typed returns, retry / pause / cancel cascade | srv/workflows/workflowAgent.ts | Missing | | | P2 |
| Workflows page (Needs you / Running / All, run feed, editor, answer / resume / cancel) | web/components/workflows/* | Missing | | Workflow questions go to the Inbox like any other request. | P2 |
| Workflow CLI | srv/cli/ | Missing | | | P2 |

### Scheduled tasks

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Scheduled prompt on a project with model, mode and workspace strategy | ct/scheduledTask.ts | Done | app/automations/editor.rs:681, core/engine/automations.rs:510 | Automations page: prompt, project, provider, model, effort, mode, access; runs in a worktree, the project folder, a PR branch or one thread. | P2 |
| Schedules: interval, time of day with weekdays, once, webhook | srv/scheduling/Scheduler.ts | Partial | core/automations/schedule.rs:1, app/automations/builder.rs:10 | Hourly to monthly, interval, cron and RRULE in any time zone; no one-off or webhook schedule. | P2 |
| Thread modes: new thread each run, continue a thread, fresh session in a thread | ct/scheduledTask.ts | Partial | proto/automation.rs:41, app/automations/editor.rs:37 | New thread per run or one thread; no fresh session inside a thread. | P2 |
| Webhook options (HMAC check, filters, `{{body.x}}` templates, dedupe, coalesce, delivery log, token rotation) | srv/scheduledTasks/* | Missing | | | P2 |
| Relay holds webhook deliveries while the environment is offline | ct/scheduledTask.ts | Missing | | Orbit-native target (WP9 + M5): the self-hostable `orbit-relay` holds deliveries while the host is offline; without a relay, deliveries are refused with a clear status. | P2 |
| Run now, enable / pause, last and next run status | web/components/settings/ScheduledTasksSettings.tsx | Done | app/automations/mod.rs:338, app/automations/history.rs:1 | Pause switch, last outcome, next run; detail has Run now, Resume, next 5 runs, history linked to threads. | P2 |

### Open in editor

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Open in editor or file manager (Cursor, VS Code, Zed, JetBrains IDEs, …) | ct/editor.ts | Done | app/files/editor.rs:43, app/files/mod.rs:654, app/project/mod.rs:182 | Detects VS Code, Cursor, Windsurf, Zed, Sublime, JetBrains, system default and a custom command; Settings "Open files in". | P1 |
| Open at `file:line:col` (goto, line-column, direct-path styles) | ct/editor.ts | Done | app/files/editor.rs:377 | `--goto file:line:column` (VS Code and forks), `file:line:column` (Zed, Sublime), `--line --column` (JetBrains), an ssh:// address for Zed over SSH; a custom command's `{column}` is filled in. The file viewer and terminal links send the column. | P1 |
| Remote editors through URL schemes (`vscode://`, `cursor://`, `jetbrains://`) | ct/editor.ts | Missing | | | P2 |
| Preferred editor remembered; "Open with ▸" installed editors; `mod+o` opens the favourite | web/editorPreferences.ts | Done | app/files/editor.rs (`open_with_menu`, `open_folder_with`), app/thread/header.rs (`open_control`), app/palette/commands.rs (`editor_commands`), app/shell.rs (`open_in_editor`) | The thread header’s open control opens the thread’s worktree or project in the preferred editor (`mod+o`, also in the palette); its menu lists the installed editors (the one in use checked), a terminal and the file manager, and an editor picked there (or as the palette’s Open in <editor>) becomes the preferred one (`ShellPrefs::editor`). Files open with ▸ in review. | P1 |

## D. Settings, keybindings, app shell, remote, desktop

### Keybindings

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| User keybindings file (`{key, command, when}`) | srv/config.ts:162, ct/keybindings.ts | Done | app/keymap.rs:1, app/actions.rs:41, app/palette/commands.rs | <data>/keybindings.json with {key, command, when}, `-` removal and null; reloads on focus; palette "Edit keybindings…". | P1 |
| Defaults backfilled on start; file watched and applied live | srv/keybindings.ts:97-115,470-610 | Done | app/keymap.rs (`install`, `watch`, `watch_file`, `reload_if_changed`, `load`), app/shell.rs (`Workspace::new`) | Defaults live in the app under the file's rules, so every new default applies on update without rewriting the user's file, and one bad rule never drops the others (each is checked alone and reported). The file's folder is watched (editors replace the file): a save elsewhere applies at once with the same report, read once per change; focus still re-reads it if watching fails (2026-12-02, `keymap::tests::the_file_is_watched_where_editors_replace_it`, `keymap::ui_tests::a_changed_file_is_read_once_and_the_defaults_stay`). | P2 |
| `mod` token (Cmd on macOS, Ctrl elsewhere), layout-aware matching | sh/keybindings.ts:26-210 | Done | app/actions.rs:6, app/actions.rs:120 | Defaults use `mod-`, mapped to cmd on macOS and ctrl elsewhere; layout matching is GPUI's. | P1 |
| `when` clauses with context keys | sh/keybindings.ts:211-363 | Done | app/keymap.rs (`check_when_in`, `registered_contexts`, `STATE_KEYS`), app/thread/mod.rs (`thread_context`), app/composer/mod.rs (render's key context) | Contexts (Workspace, Thread, Composer, Terminal, Input, Usage…, plus any a built-in binding names) and context keys: `turnRunning`, `terminalOpen`, `previewOpen`, `filesOpen` on Thread, `composerEmpty` and `draft` on Composer, `os == macos`. An unknown name is reported, never quietly false (T3's typo bug) (2026-12-02, `keymap::tests::context_keys_test_what_holds_and_typos_are_errors`, `every_default_names_known_contexts`). | P2 |
| Project-script commands (`script.<id>.run`) | ct/keybindings.ts:37-125 | Done | app/project/scripts.rs (`RunScript`, `script_id`, `command_script_id`), app/thread/panels.rs (`run_script`), app/keymap.rs (`build_command`), app/settings/keyboard.rs (`listed`) | `script.<id>.run` in keybindings.json runs the run target whose name, in lowercase with dashes, is the id, in the thread in front when its project has one (else the key goes on); bad ids and `-script…` removals are reported; the rules show in Settings › Keyboard. Per-project target keys stay in the target editor (2026-12-02, `keymap::ui_tests::script_rules_run_a_project_target_by_id`). | P2 |
| Settings → Keybindings (record, edit `when`, Unassign, Reset, conflict warnings) | web/components/settings/KeybindingsSettings.tsx | Done | app/settings/keyboard.rs, app/keymap.rs (`rebind`, `add_binding`, `reset_binding`, `reset_command`, `set_when`, `unassign`, `unassign_rule`), app/settings/keyboard.rs (`edit_when`, `save_when`, the row menu in `binding_field`) | Settings › Keyboard lists every command with its live keys and a search box. Click keys to record new ones (keys are taken before any binding runs; Escape keeps the old), Add binding picks a command and records keys, keys the file gave a command have their own reset beside them (back to the default they replaced, or removed when added), a command changed in other ways too (keys removed, several changed) also resets as a whole from its row, and the same keys in the same context say "Conflicts with …". Edits add and remove rules in keybindings.json as text (comments stay) and the keymap reloads at once. Each row’s menu changes where a binding applies (its `when`, checked before saving, a refusal says why) or unassigns it, leaving the keys free; Reset brings a default back (2026-12-02, `keymap::ui_tests::settings_moves_a_binding_elsewhere_and_unassigns_one`, `keymap::tests::unassigning_frees_the_keys_and_keeps_a_replaced_default_out`). | P2 |
| Fixed keys: F2 rename, Shift+F10 / Menu key for the thread menu, arrow-key sidebar navigation | doc/keybindings.md | Done | app/actions.rs, app/sidebar.rs | F2 (or a double-click on the title) renames a focused row in place; Shift+F10 and the Menu key open its menu under it; Up and Down move between rows (F6 enters the list). | P1 |
| Quit confirmation (hold or double-press Ctrl+Q) | desk/window/QuitHold.ts, web/components/QuitHoldOverlay.tsx | Done | app/shell.rs (`quit`), app/main.rs, app/settings/pages.rs (`general`) | Ctrl+Q (and the window's close button, which quits) asks "Quit while 2 agents work?" only when quitting would stop them: agents of an in-process engine or a background host set to stop with the window; agents the host keeps running never ask (#10697). The dialog names the agents that stop (working, waiting for you, setting up) and promises only what a restart does: running turns continue within an hour only when Settings › General › Sessions allows it, a question or approval waiting for the user is dropped (2026-12-01, `shell::tests::the_quit_confirmation_promises_only_what_a_restart_does`). A switch in Settings › General › Confirmations (`ShellPrefs::confirm_quit`). | P1 |
| F6 cycles focus between sidebar, conversation, composer and panels | doc/keyboard-focus.md | Done | app/regions.rs, app/thread/focus.rs, app/sidebar.rs (`Sidebar::region`), app/shell.rs (`cycle_region`), app/actions.rs | F6 and Shift+F6 cycle the sidebar, timeline, composer and each open panel (files, dock, preview browser), skipping hidden ones; each area remembers its last focused control. Sidebar rows, section and project headers, timeline tool rows, folds and subagent cards are Tab stops with one 2px inset focus ring (`ui::focusable_row`); Enter or Space opens or expands them. | P2 |
| Command palette (`mod+k`) | sh/keybindings.ts | Done | app/actions.rs:29-30 | | P0 |
| New thread variants (`mod+n`, `mod+shift+n` in project, `mod+alt+n` without project) | sh/keybindings.ts:113-116 | Done | app/actions.rs, app/shell.rs, app/settings/keyboard.rs, app/shortcuts.rs | `mod+n` New thread, `mod+shift+n` New thread in this project, `mod+alt+n` New thread without a project: in the palette, on the Keyboard page and in the shortcuts sheet (the keymap test checks they don’t clash). | P1 |
| Stop the turn | `thread.stop` (unbound in T3) | Done | app/actions.rs:37 | `Ctrl+.` by default. | P0 |
| Review / diff toggle | `diff.toggle` (`mod+d`) | Done | app/actions.rs:34 | `Ctrl+R`. | P0 |
| Focus composer | | Done | app/actions.rs:40 | `Ctrl+L`. | P1 |
| Back / forward (`mod+[`, `mod+]`) | sh/keybindings.ts | Done | app/actions.rs (`GoBack`, `GoForward` in `defaults`), app/shell.rs (`travel`), app/nav_history.rs, app/sidebar.rs | mod+[ / mod+] (and Alt+Left / Alt+Right) move through the places visited; not in a terminal, as T3's `!terminalFocus`; also Back and Forward buttons with tooltips (2026-12-02, `keymap::ui_tests::homes_draft_takes_t3s_picker_keys_and_they_mean_the_same_elsewhere`). | P2 |
| Right panel and thread panel toggles, new tab, close tab | sh/keybindings.ts | Partial | app/thread/mod.rs (`toggle_right_panel`, `right_panel_toggle`), app/actions.rs (`ToggleRightPanel`, `ToggleReview` mod-r, `ToggleTerminal` mod-j, `OpenBeside` mod-shift-\, `CloseTile` mod-w), app/files/mod.rs (`ToggleFiles`) | mod+alt+b hides the thread's right-hand panels (files, preview) together and brings back what it hid (2026-12-02, `keymap::tests::the_right_panel_key_hides_both_and_brings_back_what_it_hid`); review, terminal and files panels have their own keys, and tiles (Orbit's tabs) open beside and close by key. Left: a default key for the browser panel (`ToggleBrowser` is unbound); Orbit has no thread-details panel for `threadPanel.toggle`, and its right side has no tabs for new tab (mod+t) / close tab (mod+w; mod+w closes a tile). | P2 |
| Go to file (`mod+p`) | `filePicker.toggle` | Done | app/files/mod.rs:57, app/palette/commands.rs | QuickOpen on mod+p, and "Open file…" in the palette. | P1 |
| Search project contents (`mod+shift+f`) | `projectSearch.toggle` | Done | app/actions.rs (`SearchContents`), app/palette/mod.rs (`content_groups`), core/engine/workspaces/contents.rs | mod+shift+f (and `%` in the palette) searches the text of the thread’s workspace or a project: gitignore-aware, smart case, lines grouped by file with the matches highlighted; opening one shows the file at that line. Fleet moved to mod+alt+f. | P1 |
| Usage page (`mod+u`) and its keys (c / t / l, periods) | sh/keybindings.ts | Done | app/usage/mod.rs (`page_bindings`, `UsagePeriod`), app/usage/page.rs (`Metric`, `set_metric`, `set_range`) | `mod+u` opens it. On the page (not in a field) c and t switch the chart between cost and tokens per day (also a Tokens / Cost switch on the chart), l scrolls to the limits, mod+shift+1–4 pick a day, week, month, quarter (5: all time) (2026-12-02, `usage::page::tests::the_period_keys_pick_t3s_periods_in_order`, `the_chart_counts_tokens_or_dollars`). | P2 |
| Theme picker, appearance cycle, theme editor keys | sh/keybindings.ts | Done | app/actions.rs (`ChangeTheme`, `CycleAppearance`, `ToggleThemeEditor`), app/palette/mod.rs (`open_themes`, `cycle_appearance`), app/settings/themes/mod.rs (`toggle_editor`) | The same keys as T3: mod+alt+a opens the palette on its theme list (one row per theme file with an orb per variant, a Current tag, a search that also lists the variants it finds, the highlighted row previewed in every window; a pick follows the cards' rule and never changes the color scheme), mod+alt+shift+a cycles System → Light → Dark with a short notice, mod+alt+shift+t opens or closes the theme editor on the theme showing (also from inside the editor, asking first when there are unsaved changes). All three are rebindable and listed in Settings › Keyboard and the shortcuts sheet. | P2 |
| Composer keys (stash, steer queued, edit queued, send in background, send and new thread) | sh/keybindings.ts:94-110 | Partial | app/composer/mod.rs (`bind_keys`: `EditLastQueued` alt-up, `SendBackground` mod-alt-enter; `on_send_alternate`) | Edit the latest queued (alt+up), send in background (mod+alt+enter on Home's draft), and steer the oldest queued message (mod+shift+enter with an empty draft) are bound. Left: stash and send-and-new-thread need WP4's prompt stash and send-from-any-thread features (rows 415, 417) first. | P2 |
| Model picker, host, effort, access, workspace, branch, previous-worktree keys | sh/keybindings.ts | Partial | app/composer/mod.rs (`OpenModelPicker`, `CycleEffort`, `IncreaseEffort`, `DecreaseEffort`), app/actions.rs (`CycleWorkspacePlace`, `UsePreviousWorktree`, `PickBaseBranch`, `CycleHost`), app/project/picker.rs (`cycle_place`, `use_previous`, `pick_branch`, `next_host`), app/home.rs | mod+shift+m model picker, mod+shift+e effort (mod+alt+[ / ] step it); in Home's composer mod+shift+x checkout or new worktree, mod+shift+l the previous worktree, mod+shift+g the new worktree's branch, mod+shift+h the next host. Find in files and Pull requests keep mod+shift+h / g elsewhere (now bound in the workspace, since a context-free binding outranks every contextual one) (2026-12-02, `keymap::ui_tests::homes_draft_takes_t3s_picker_keys_and_they_mean_the_same_elsewhere`, `project::picker::tests::the_workspace_key_alternates_and_the_host_key_goes_round`). Left: the access (mode) key is WP5's (Orbit's mod+shift+a is Next attention). | P2 |
| Copy PR number, open favourite editor | sh/keybindings.ts | Done | app/copy_keys.rs (`pr_number`), app/shell.rs (`copy_pr_number`), app/actions.rs (`CopyPullRequestNumber`, `OpenInEditor`) | mod+shift+k copies `#123` of the pull request open on the Pull requests page, else the thread's linked one (nothing to copy: the key goes on); not in a terminal. mod+o opens the thread in the favourite editor. Both in Settings › Keyboard and the palette (2026-12-02, `copy_keys::tests::a_number_needs_a_pull_request`). | P2 |
| Thread keys (copy reference, settle, pin, undo, jump 1–9) | sh/keybindings.ts:129-139 | Done | app/actions.rs (`CopyReference`, `SettleThread`, `PinThread`, `UndoLast`, `JumpToThread`), app/copy_keys.rs (`reference`), app/shell.rs (`copy_reference`) | mod+shift+c copies the open pull request's link, else the thread's linked one, else `orbit://thread/<id>` (not in a terminal, which keeps its copy key); mod+shift+s settle, mod+alt+p pin (Orbit's mod+shift+p is the palette), mod+z undo, mod+1–9 jump (2026-12-02, `copy_keys::tests::the_open_pull_request_wins_then_the_threads_then_its_own_link`). | P2 |
| Previous / next thread (`mod+shift+[ / ]`) | sh/keybindings.ts | Done | app/actions.rs:133, app/palette/commands.rs | mod+shift+] / [ bound to NextThread / PreviousThread (Ctrl+Tab too). | P1 |

### Command palette

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Palette with commands, threads and projects | web/components/CommandPalette.tsx | Done | app/palette/mod.rs, app/palette/commands.rs | Built from the client state on each render; T3 missed its caches on every keystroke (#42338). A footer of key hints; matched letters highlighted, and a row found by a keyword, its project or its branch says so. | P0 |
| Modes: root, Go to file, Search contents; Esc back to root; `>` for actions only; number keys pick | web/components/CommandPalette.logic.ts:811-846 | Done | app/palette/mod.rs (`Mode`) | Root, `>` commands, `#` messages, `@` go to file, `%` search contents; Escape clears back to the root, then closes. Number keys do not pick: digits are query text (T3 does not either). | P1 |
| Groups: Recent threads, Settings items, submenus (Projects, Environments, Sources, Theme, Forwarded ports, Options) | web/components/CommandPalette.logic.ts:811-830 | Done | app/palette/mod.rs (`home_groups`, `search_groups`), app/palette/commands.rs (`page_groups`) | Needs you, Recent threads, Commands, Search; when typing also Settings and Projects. Submenus Change theme, New thread in…, Projects (and each project’s actions), with a back button, Backspace and Escape. Environments, Sources, Forwarded ports and Options have no Orbit counterpart (hosts are under Add host / Hosts). | P1 |
| Thread and project actions (find in thread, copy prompt link, copy reference, link PR, linked items, pin project, project settings, unarchive) | web/components/CommandPalette.tsx:1356-1880 | Done | app/palette/commands.rs (`thread_commands`, `project_commands`), app/project/prompt_link.rs, app/prefs.rs (`pinned_projects`) | Find in thread, copy reference (the linked pull request’s link, else `orbit://thread/<id>`), Copy prompt link (also with project and model, and from a project’s submenu: `orbit://new?prompt=…`), link a pull request, linked items, project settings, unarchive (and archive, pin, rename), Pin or Unpin project (this computer’s choice: pinned projects come first in the sidebar, Home’s picker and the palette), project submenu. | P1 |
| Restart agent session (with confirm) | web/components/CommandPalette.tsx | Done | core/engine/sessions.rs (`restart_session`), app/palette/commands.rs (`confirm_restart`) | `Command::RestartSession` ends the agent process but keeps the session id, so the next message resumes the same conversation; a running turn ends as stopped. The palette asks first. | P1 |
| Navigation actions (PRs, issues, workflows, usage, settings, focus areas) | web/components/CommandPalette.tsx | Done | app/palette/commands.rs (`all`), app/shell.rs (`focus_region`) | Inbox, Fleet, Pull requests, Issues, Automations, Usage, Settings, Hosts, Plugins, files; Focus the sidebar / composer / terminal. | P1 |
| Project actions (New project, Add project, Open WSL folder, connect environment) | web/components/CommandPalette.tsx | Done | app/palette/commands.rs, app/project/new_project.rs, core/engine/workspaces/access.rs (`new_project`) | New project (a name and a parent folder, `git init`, added and opened in Home; when git init fails, the folder it made goes again if still empty, and the message says so), Add project, Projects submenu (new thread, new worktree thread, go to file, search contents, PRs, issues, settings, copy prompt link, pin, open in editor and the other installed editors, show in file manager), Add host for WSL and remote environments. | P1 |
| Settings search results in the palette | web/settingsSearch.ts | Done | app/palette/settings.rs, app/settings/search.rs | The palette lists Settings rows, sections and pages from the index Settings builds of its own pages (refreshed when the palette opens), ranked as Settings' search ranks them, with the place ("Settings › Appearance › Text") or the keyword that matched; opening one opens Settings at the row, scrolled to and ringed. | P2 |

### Settings

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Settings persisted (per device and per host) | ct/settings.ts:416-623, :1393-1647 | Done | app/settings/mod.rs:95, core/engine/settings.rs:16, core/store.rs:528, app/prefs.rs:96 | Host settings go to the engine (UpdateSettings, logged as SettingsChanged); per-device prefs go to shell.json atomically. | P0 |
| Settings pages (General, Appearance, Chat, Diffs, Threads, Projects, Keybindings, Providers, Source control, Worktrees, Environments, Maintenance, About, Archive…) | web/components/settings/SettingsSidebarNav.tsx:95-123 | Done | app/settings/ (nav.rs, anatomy.rs, view.rs, pages.rs, appearance.rs, keyboard.rs, maintenance.rs, agents.rs) | 20 pages keyed by name in five groups (Preferences, Agents, Code, Connections, More), each with its own icon: General, Appearance, Chat, Composer, Voice, Notifications, Keyboard, Agents, Usage, Projects, Workspace & Git, Diffs, Hosts, Integrations, Bots, Plugins, Maintenance, Data & Privacy, Updates, About. Orbit's own renderer: a 56rem page, sections as a heading over a rounded card, hairline rows (control on the right, under the text below 32rem), a reset per row when the value differs from its default, Reset all per page, and a collapsible Advanced area. Archived threads live in the sidebar's shelves, not a page. | P1 |
| Environment / project scope picker with inheritance and reset per row | web/components/settings/SettingsScopeContext.tsx | Partial | app/project/settings.rs (`agent_field`, `access_field`, `name_field`) | Settings › Projects overrides a few settings per project (new-thread agent and model over "Last used", access level over the global one, name over the folder's) with a reset each. Missing: a scope picker over the rest of Settings, and environment (host) scope. | P2 |
| Managed policy (admin JSON, locks, CLI check) | srv/policy/ManagedPolicy.ts, doc/managed-policy.md | Missing | | Refuse unknown keys with a readable error instead of refusing to start. | P2 |
| Language and timestamp format | ct/settings.ts | Partial | app/settings/pages.rs ("Clock"), app/format.rs (`set_clock`) | Clock: 24-hour or 12-hour, applied to every timestamp. Missing: language (no translations, see i18n row). | P2 |
| Confirmations (archive, delete, unpin, terminal close, quit) | ct/settings.ts | Partial | app/settings/pages.rs (`general`), app/shell.rs | Settings › General › Confirmations: before deleting a thread (logged setting) and before quitting while agents work (this computer's). Archive and unpin are reversible (undo notice) and never ask; closing a terminal never asks. | P2 |
| Chat width and HTML preview width | ct/settings.ts (`chatWidth`) | Partial | app/settings/pages.rs (`chat`), app/settings/mod.rs (`chat_column`) | Settings › Chat › Chat width: a slider over Narrow, Comfortable, Wide and Full width with the name on its badge; threads, the inbox and Home follow at once. The built-in preview has no width setting of its own. Codex #16669. | P2 |
| Font sizes and families (interface, prompt, code, terminal), smoothing, word wrap | web/appearanceFonts.ts | Done | app/settings/appearance.rs, app/theme.rs (`apply`), app/prefs.rs (`FontPrefs`), term/lib.rs (`TerminalFont`) | Settings › Appearance › Text: interface, code and terminal each get a searchable picker of the installed families (kept per computer in shell.json) beside a size slider with a value badge (interface 75–150 %, code and terminal 10–20 px; the terminal follows the code size until set), with live code, diff and terminal samples under the rows. The composer uses the interface font and size on purpose (one zoom axis), and GPUI always renders with the platform's smoothing, so neither has a setting; diff wrap is in Settings › Diffs. Claude #48237. | P1 |
| Contrast, glass opacity, panel animation duration | ct/settings.ts | Partial | app/settings/appearance.rs ("Reduce motion": Match system, Reduce, Allow) | Reduced motion follows the system or a setting; no blur effects (T3 flicker reports #7766). Missing: a contrast setting and an animation-duration setting (glass opacity not wanted). | P2 |
| Response streaming mode (per turn or per paragraph) | ct/settings.ts (`responseStreamingMode`) | Missing | | Token streaming costs one row re-render, so the paragraph mode is not needed for performance. | P2 |
| Keep the computer awake while agents work | ct/settings.ts (`keepAwakeWhileAgentsWork`) | Done | core/engine/awake.rs, core/keep_awake.rs, app/settings/pages.rs (`general`) | The engine (it owns the agents, in the background host too) holds the platform's sleep inhibitor while any turn or background subagent runs: systemd-inhibit (logind) on Linux, caffeinate on macOS, SetThreadExecutionState on Windows; each ends with the process, so a crash never leaves the computer awake. Released a minute after the last turn, at once when the setting goes off; `HostActivity::keeping_awake` reports it. Settings › General › Sessions. | P1 |
| Continue threads after an update or restart | ct/settings.ts (`continueThreadsAfterServerUpdate`) | Done | core/engine/resume.rs, core/store.rs (`take_cut_off`), app/settings/pages.rs (`general`) | Threads whose turn was running when the engine stopped (a restart, an update, a crash) get a timeline notice and, when the turn was active within the last hour (the later of the thread's `updated_ms` and its newest item), a message asking the agent to continue in the same session, checking before it repeats anything that changes state; that thread's queue then sends after the continued turn. Off, or cut off over an hour ago: nothing is sent, the notice says why ("Orbit restarted 5 hours after this turn was cut off…") and the queue waits for Resume. A continuation cut off again is not continued twice; archived, settled and snoozed threads are left alone. Engine tests in core/engine/tests/restart.rs. | P1 |
| Background activity profile (balanced, performance, battery saver) | ct/settings.ts (`backgroundActivityProfile`) | Missing | | Orbit has no polling loops, so idle cost is near zero; a profile only needs to gate fetch and PR watch. | P2 |
| Storage cleanup policy (worktrees, logs, browser artifacts) | ct/settings.ts (`storageCleanup`) | Partial | app/settings/maintenance.rs (`checkpoints`, `worktrees`), proto/settings.rs (`WorktreeCleanup`), core/engine/maintenance.rs | Worktree cleanup policies (inactive days, after settle, after merge, unchanged) with a preview, and checkpoint pruning; logs compact automatically. Missing: a policy for logs and browser artifacts. | P2 |
| New-project defaults (base directory, ghq layout, workspace mode, start from origin) | ct/settings.ts | Missing | | New project guesses the parent folder from existing projects (app/project/new_project.rs `default_parent`); no settings for any of these. | P2 |
| Providers page (instances, env, binary, custom models, update checks) | web/components/settings/ProvidersSettings.tsx | Done | app/settings/agents.rs, app/settings/cards.rs, app/settings/agent_editor.rs, app/settings/providers.rs, core/engine/providers.rs, core/provider/updates.rs | One card per agent (built-in runtimes, ACP presets found here, registry and custom agents): status dot and word (Ready, Signed out, Not found, Checking, Not working, Off), version, account and model count, Update to x.y.z, an enable switch, and folded Program, Environment, Secret variables, Custom models and Config folder rows that say what differs while folded; each row is in Settings search. Update checks: each installed agent's latest release from npm (or the ACP registry for agents added from it), cached in `<data>/agent-versions.json`, checked when a probe finds an agent and hourly when due, every 6 hours on success, backing off from 15 minutes to a day on failure, the last answer kept offline. "Update to x.y.z" runs the CLI's own updater (`claude update`, `opencode upgrade`, else brew, bun, pnpm, volta or npm, guessed from where it is installed) in a terminal shown in a dialog, never in the background, and checks the agent again when it ends; a registry agent is moved to the new version. The client asks for `ProvidersState` on every connection. More agents: the ACP registry, a custom ACP agent, the presets not installed, Check for new versions (on by default: npm and the ACP registry about once an hour; off, the engine reads them only for Check again, kept in `<data>/providers.bin`, `ProvidersCommand::SetUpdateChecks`, engine test `switched_off_update_checks_reach_the_network_only_when_asked`) and Check again. | P1 |
| Labs toggles (guest sharing, linked environments, workflows, prompt suggestions) | ct/settings.ts | Missing | | | P2 |
| Usage settings (retention, price overrides, aliases, model filter) | ct/settings.ts | Missing | | Settings › Usage exists (app/usage/settings.rs) but holds limits, alerts and pinned accounts, none of these. | P2 |
| Desktop settings (exposure mode, Tailscale serve, update channel, WSL backend and distro) | desk/settings/DesktopAppSettings.ts:98-112 | Partial | app/hosts/share.rs (Share this computer, Address), app/update/view.rs ("Channel"), app/hosts/add.rs (WSL distro hosts) | Exposure: Share this computer listens on Tailscale's address or every network; update channel (stable, beta, nightly); WSL distros are added as hosts. Missing: Tailscale serve, and a WSL backend for the local host. | P2 |
| Window size, position and maximised state remembered | desk/window/DesktopWindow.ts | Done | app/display.rs, app/hosts/mod.rs, app/main.rs | Size, position and maximised or full-screen state are saved (`ShellPrefs::window`, 400 ms after the window stops moving) and restored at launch; a position off every screen is centred. Wayland places windows itself, so there the size and state come back and the position is the compositor's. | P1 |
| Settings search | web/settingsSearch.ts | Done | app/settings/search.rs, app/settings/view.rs | `/` or Ctrl+F (Cmd+F) focuses the box. Every page, section and row is indexed from the pages themselves; a query matches word by word over title, page, section and keywords, ranked exact title, then prefix, then substring, then all words. Results list the place; ↑↓, Enter and Escape work, "No settings found" when nothing does. Enter opens the page, unfolds an Advanced area if needed, scrolls the row into view and rings it twice (no ring under reduced motion). | P2 |

### Appearance, themes, i18n

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Appearance: system / light / dark | web/themePalette.ts:47-52 | Done | app/settings/themes/mod.rs (`SchemeTiles`), app/settings/themes/orb.rs (`miniature`), app/theme.rs (`apply`) | Settings › Appearance › Color scheme: three tiles, each a miniature of Orbit drawn in the themes in use (System split light and dark), the picked one ringed and tinted, a separate neutral ring for keyboard focus. Saved with the host's settings; follows system changes live; mod+alt+shift+a cycles it. | P1 |
| Built-in themes (t3-chat, grove, ocean, ember, iris) | sh/themePalettes.ts | Done | app/assets/orbit-theme.json, app/assets/themes/, app/settings/themes/family.rs | A different set on purpose: Orbit's own light and dark pair plus GPUI Kit's collection (Ayu, Catppuccin, Everforest, Flexoki, Gruvbox, Solarized, Tokyo Night and more, about 30 themes), shown as one card per theme file with an orb per variant, light ones first (Catppuccin's Latte, Frappe, Macchiato and Mocha on one card, Tokyo Night's Night, Storm and Moon on another; this computer's files and each plugin's themes are a card each). T3's five palettes are not copied. | P2 |
| Separate theme for the light and dark halves | web/themePalette.ts | Done | app/settings/themes/mod.rs (`use_variant`, `use_family`) | Clicking a theme card uses it for both modes (the variant of each mode already in use, else the first); clicking one of its orbs uses that variant for its own mode only, so light and dark can come from different families. A pick for one mode, in the cards or the palette, never changes the color scheme: when the window shows the other mode a short notice says so ("Catppuccin Mocha is your dark theme.") with Use dark now. The orb in use for each mode carries a ring and a sun or moon badge; each orb's name is its tooltip and accessible label. Escape puts the stored theme back after a hover preview, also while the pointer only rests on a card. | P2 |
| Theme editor (69 roles, vivid generation, picker, sanitised custom CSS, JSON import / export) | web/components/settings/ThemeEditorPanel.tsx | Done | app/settings/themes/editor.rs, app/settings/themes/contrast.rs, app/settings/themes/roles.rs, app/settings/themes/custom.rs, app/theme.rs (`preview`, `load_custom`) | A sheet beside Settings that shows its theme live in every window. Simple: a background and an accent, every other role solved in OKLCH for WCAG contrast (7:1 body text, 4.5:1 the rest; unit-tested). Advanced: every role of the GPUI Kit theme file (about 130) by family, with a filter and a picker. Inspect lists the roles of a part clicked in a sample of Orbit's parts (GPUI does not record which role painted a pixel, so not on the live window). Custom themes are GPUI Kit theme files in the client's data folder, kept per computer and reloaded when changed; cards offer Duplicate, Edit, Export and Remove. Escape, Cancel, the close button and mod+alt+shift+t close it at once when nothing changed, else ask "Discard changes to “…”?" (Discard / Keep editing). Custom CSS has no counterpart in a native app. Claude #79305 (custom themes). | P2 |
| Import VS Code themes, search Open VSX | web/vscodeThemeImport.ts, openVsxThemes.ts | Partial | app/settings/themes/vscode.rs, app/settings/themes/custom.rs (`import`) | Import… takes VS Code color themes (comments and trailing commas allowed) and GPUI Kit theme files: workbench colors map to GPUI Kit roles, translucent ones are laid over their surface, text that would not read is solved instead, and the rest is derived from the page and accent (tested on a hand-written fixture). Missing: searching Open VSX. | P2 |
| Host-published themes with background image; `theme set / clear / show` CLI | srv/environmentTheme.ts | Missing | | | P2 |
| Effort display style, environment identification artwork | ct/settings.ts | Missing | | | P2 |
| Math rendering toggle; keep composer context strip visible | ct/settings.ts | Missing | | | P2 |
| Translations (de, es, fr, ja, ko, pt-BR, ru, sv, zh) and "system" language | web/i18n/locales.ts | Missing | | | P2 |

### Notifications

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| OS notification when a thread needs input or finishes (click opens the thread) | web/components/ThreadNotificationCoordinator.tsx:55-120 | Done | app/notify.rs:61, app/shell.rs:406 | Needs-you and finished transitions post system notifications in the background; clicking opens the thread (Inbox for a burst). | P0 |
| Notification when a turn fails | (missing on T3 desktop, §1 D bugs) | Done | app/notify.rs:90, app/shell.rs:449 | Failed and rate-limited turns post an error notification, gated by Notifications › Failed. | P0 |
| Notification sounds (completion, input) | web/threadNotifications.ts | Partial | app/shell.rs (`flush_notes`), app/prefs.rs (`sounds`), app/settings/pages.rs (sounds switch) | One system bell when a thread needs you or fails while Orbit is in the background, with a switch. Missing: a completion sound and a choice of sounds. | P2 |
| In-app toasts for thread events, closed when the thread is opened | web/components/ThreadNotificationCoordinator.tsx | Done | app/notify.rs:1, app/shell.rs:435 | Needs-you, failed and finished show as in-app toasts in front (OS notifications behind); opening the thread removes its toast. | P1 |
| Suppression (archived, snoozed, hidden tags, first sighting) and de-duplication per request | web/components/ThreadNotificationCoordinator.logic.ts | Done | app/notify.rs:60 | Skips archived, snoozed, on-screen threads and first sightings; once per RequestId; bursts coalesce. No tags in Orbit. | P1 |
| Dock / taskbar badge with the pending count, cleared on focus | `desktop:set-notification-badge` | Done | app/badge.rs, app/shell.rs (`observe_attention`) | The number of threads that need you on the dock or taskbar icon while the window is behind, cleared when it comes to the front. Linux: the LauncherEntry D-Bus signal (KDE Plasma, Ubuntu Dock, Dash to Dock, Plank). macOS: the dock tile's badge label (`NSDockTile`). Windows: an overlay icon on the taskbar button (`ITaskbarList3::SetOverlayIcon`), a red disc with the count (9+), drawn by Orbit (test: badge.rs). The macOS and Windows code is not compiled or run here (no such targets installed). | P1 |
| Mobile push, Live Activities, widgets | srv/relay/AgentAwarenessRelay.ts | Missing | | Orbit-native target (M5): the host publishes agent activity (opt-in) to a self-hostable `orbit-relay` that forwards end-to-end-encrypted payloads to APNs / FCM; UnifiedPush on Android. See the Mobile rows. | P2 |

### Usage and limits

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Usage page across providers (tokens, cache savings, model breakdown, cost, periods, environment filter) | web/components/usage/UsagePage.tsx, srv/usage/UsageService.ts | Done | app/usage/page.rs, core/usage/ledger.rs | A per-turn ledger (`usage.log`) instead of rescanning; per day, model, account, project and thread; CSV export; `orbit usage stats`. #228; Claude #102264. | P1 |
| Model price overrides and "Map to" aliases | web/components/usage/UsagePriceOverrides.tsx | Missing | | | P2 |
| Tokens and cost per turn and per thread | (thread details) | Done | app/thread/rows.rs:356-364, app/thread/mod.rs:256, app/fleet.rs:95 | | P0 |
| Limits per account (session, weekly, other windows; reset times) | web/components/usage/UsageLimitsPooled.tsx | Done | app/usage/rings.rs, core/engine/usage.rs, core/usage/claude.rs | One ring per account with burn rate and run-out projection; read from sessions and the agents' usage endpoints only while a window is in front, keeping the last reading on errors (T3 #19807). | P1 |
| Banked "Use reset" credits | srv/usage/UsageLimitSources.ts | Missing | | | P2 |
| External limit sources (cliproxy, HTTP hubs) | web/components/settings/AddUsageLimitSourceDialog.tsx | Missing | | | P2 |

### Remote access, auth, sharing

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| T3 Connect (account sign-in and hosted relay; free tier of 3 machines) | srv/cloud/* | Missing | net/share.rs (`pair`, `begin_pair`, `finish_pair`) | Orbit-native target (M5): peer-to-peer pairing (done) plus an optional self-hostable `orbit-relay` for reaching a host off the network and for push. Deliberately no Orbit accounts and no hosted free tier. | P2 |
| Require approval for new devices (Connect device codes) | web/components/settings/ConnectDeviceApprovalSettings.tsx | Done | net/share.rs (`begin_pair`, `finish_pair`), net/server.rs (`pair_request`), docs/REMOTE.md (Pairing) | Every new device must be allowed at the host after comparing six digits derived from the code and both nonces; codes expire in ten minutes, are single-use and cap guesses; devices are revocable one by one. No account needed. | P2 |
| Connection troubleshooting | web/components/ConnectionDiagnosisDetails.tsx | Done | app/hosts/panel.rs, net/remote/mod.rs (`diagnose`) | SSH's stderr becomes the fix: install orbitd, accept a host key or sign in once in a terminal (the exact command), ssh-add, or wait for the network. See [REMOTE.md](REMOTE.md). | P2 |
| Direct connection to a remote host with a token | srv/auth/*, web/routes/pair.tsx | Done | app/hosts/add.rs | Add host › Direct: an address with a token or a pairing code. ORBIT_HOST still works for one run. | P1 |
| One-time pairing link or QR, `pair` CLI | web/routes/pair.tsx | Done | net/share.rs, app/hosts/share.rs, app/hosts/add.rs, app/instance.rs, cli/pair.rs | A short code (ten minutes, one device) and matching six digits on both screens, plus a pairing link (`orbit://pair?host=…&code=…`) with Copy and a QR code beside it: pasted into Add host, or opened with Orbit (now registered for `orbit://`), it fills in the address and the code. `orbit pair` prints the same link and a QR code in the terminal, waits for the device and asks there to allow it once the digits match; it is refused inside an agent's thread and is no MCP tool (tests: cli/tests/pair.rs). | P1 |
| Authorised clients with revoke; scoped tokens | web/components/settings/AuthorizedClientsSettings.tsx | Done | net/share.rs | Paired devices with last seen, revoked one by one (connections closed at once); tokens kept as digests; devices can't manage sharing. No expiry. | P2 |
| Reconnect without losing events | client-runtime connection layer | Done | net/client.rs:66-172, core/engine/bus.rs:1-17 | Replays from the last sequence; never a blank state. T3 flaps on lossy links (#3054, #2366). | P1 |
| Several hosts in one window | client-runtime | Done | app/app_state.rs, app/hosts/* | One host shown at a time, the others connected in the background with what waits on you; switching is instant (see [REMOTE.md](REMOTE.md)). | P1 |
| Saved machines with ordered routes (LAN, Tailscale, VPN, SSH), re-probed on network change | web/components/settings/ConnectionsSettings.tsx | Partial | net/remote/hosts.rs:1, app/hosts/page.rs | Saved hosts (SSH, WSL, URL) persist in hosts.json; no ordered routes per machine, no re-probe on network change. | P2 |
| SSH hosts (install runtime, port-forward, reuse ControlMaster) | desk/ssh/DesktopSshEnvironment.ts | Done | net/remote/*, orbitd --stdio | The system ssh (config, agent, ProxyJump), `orbitd --local --stdio` (no ports), install with scp, hosts from ~/.ssh/config. No port forwarding yet. | P1 |
| WSL backend (run in a distro, install automatically, WSL-only mode) | desk/wsl/* | Done | net/remote/wsl.rs | A distro is a host (`wsl.exe -d`), installed to like an SSH host; Linux paths, folders browsed through its engine. | P1 |
| Load balancing across machines | web/components/settings/LoadBalancingSettings.tsx | Missing | | | P2 |
| Tailscale HTTPS serve | packages/tailscale | Missing | | | P2 |
| Linked environments (delegation between machines, read-only linked threads) | srv/peer/* | Missing | | | P2 |
| Guest links (share one thread with a browser guest) | srv/guest/GuestShareService.ts | Missing | | Orbit-native target (WP10): `orbitd`'s share listener serves a small read-and-reply page for one thread over the encrypted transport, or through `orbit-relay` (M5). | P2 |
| Secrets (1Password via `op`, secret references in credential fields) | srv/secrets/* | Missing | | | P2 |
| Background service (systemd, launchd, Windows service) | srv/serviceLauncher.ts | Partial | app/host.rs:161 | A detached per-user background host keeps agents running after the window closes ("Keep agents running"); not registered as a system service or login item. | P2 |
| Devices panel (iOS Simulator, Android Emulator streaming) | srv/device/* | Missing | | | P2 |
| Protocol mismatch notice | web/components/ServerUpdateAction.tsx | Done | net/server.rs:94-96, proto/lib.rs:33 | Refused with a readable reason. | P2 |

### Telemetry, updates, diagnostics, maintenance

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Product telemetry to `ingest.t3.codes` | srv/telemetry/AnalyticsService.ts | Done | app/settings.rs | Deliberately different: Orbit sends no product telemetry (T3 #4123, 46 reactions). User-configured OTLP export is a separate row (WP13). | P2 |
| Relay traces and mobile crash reports | srv/telemetry/* | Missing | | Relay traces: deliberately not collected. Orbit-native target for crash reports (M7): they stay on the device and the user shares them with Copy diagnostics; nothing is sent automatically. | P2 |
| Agent feedback modes (send to the T3 team) | ct/settings.ts (`agentFeedback.mode`) | Done | app/settings/maintenance.rs (Diagnostics bundle) | Deliberately different: T3 sends agent feedback to its team. Orbit has no hosted feedback service; the diagnostics bundle is shared by the user. | P2 |
| User OTLP export (traces, metrics, logs, Test) | web/components/settings/TelemetryExportSettings.tsx | Missing | | Opt-in, local endpoint only. | P2 |
| One update flow for providers, hosts and the app (progress, retry, Later) | web/components/ServerUpdateAction.tsx | Partial | app/update/, app/settings/providers.rs (`start_update`, `UpdateView`), app/settings/agents.rs (update-check switch), app/hosts/install.rs (`outdated`) | Each has its own: the app downloads in the background with progress, Try again, Restart to update or Later; an agent's "Update to …" runs its updater in a terminal dialog; an outdated host's orbitd is reinstalled from Add host. Missing: one flow covering all three. | P2 |
| Update channels (Stable, Nightly) | desk/updates/updateChannels.ts | Done | app/update/, docs/RELEASING.md | Stable, Beta, Nightly; minisign-verified; a helper swaps files only after the old process released its lock, and rolls back a version that doesn't start. | P2 |
| Storage maintenance (Delete now, last-run stats) | web/components/settings/StorageSettings.tsx | Partial | app/settings/maintenance.rs, core/engine/maintenance.rs, core/store.rs:386-452 | Settings › Maintenance: storage used (measured again on demand), checkpoint pruning with Prune now, worktree cleanup policies with a preview and Clean up now, the diagnostics bundle and the log folder. Logs compact and blobs are collected automatically. No last-run stats. | P2 |
| Diagnostics (process tree with CPU and memory, signals, resource history, open logs, copy trace id) | web/components/settings/DiagnosticsSettings.tsx | Partial | app/diagnostics/ | Log file, crash reports offered on the next start, a redacted diagnostics zip. No process tree yet. | P2 |
| About (version, licences, privacy) | Settings → About | Done | app/diagnostics/about.rs | Version, commit, build, renderer, system; shortcuts, What's new, docs. No licence list yet. | P2 |

### Desktop app

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Single instance per data folder, deep links (`t3code://`) | desk/electron/ElectronProtocol.ts | Done | app/instance.rs, app/url_scheme.rs, scripts/bundle.sh, core/store.rs:317 | Single instance per data folder (lock + socket hands args over); an `orbit://thread/…` or pairing link opened while Orbit runs reaches the running window (checked on Linux: a second launch with the link switched the window to the thread). `orbit://` is registered with the OS: on Linux a desktop entry with `MimeType=x-scheme-handler/orbit` in `$XDG_DATA_HOME/applications`, made the handler with `xdg-mime` (or `mimeapps.list`); on Windows `HKCU\Software\Classes\orbit` (the zip has no installer); a release build does it on its first start unless another app handles the scheme, and Settings › General › Links has Make Orbit open orbit:// links. macOS: `CFBundleURLTypes` in the bundle's Info.plist, links arriving through `on_open_urls`. The macOS and Windows parts are not compiled or run here (no such targets installed). | P1 |
| Native app menu (About, Settings, Edit with Paste as text, View zoom, Window) | desk/window/DesktopApplicationMenu.ts | Partial | app/main.rs:206 | macOS only: Orbit menu (About, Check for Updates, Quit) and Help; no Settings, Edit, View zoom or Window menus. | P2 |
| Quitting stops agents and the local engine | desk/window/DesktopWindow.ts | Done | app/main.rs:58-63, core/engine/orchestrator.rs:422 | Every session gets Shutdown; Job Objects kill descendants (core/provider/process.rs:1-12). | P1 |
| PATH for provider CLIs (login-shell environment capture) | desk/shell/DesktopShellEnvironment.ts | Done | core/provider/process.rs:17, core/provider/process.rs:360 | Unix captures PATH from `$SHELL -l -i`, plus known install folders; only PATH, not the rest of the login environment. | P1 |
| Install CLI / add to PATH | desk/ipc/channels.ts | Missing | | | P2 |
| Interface zoom | desk/window/DesktopApplicationMenu.ts | Done | app/actions.rs:142, app/palette/commands.rs | Zoom in / out / actual size on mod+= / - / 0 and in the palette. | P2 |

### Mobile

Native apps (SwiftUI for iOS and iPadOS, Jetpack Compose for Android) on one Rust client core, `crates/orbit-mobile`, exposed through UniFFI; see the mobile track (M0 to M7) in docs/plans/t3-parity-full-prompt.md. Like T3's Expo app they are remote-only: they pair with a host's `orbitd`.

| Feature | T3 reference | Orbit status | Orbit location | Better than T3 | Pri |
|---|---|---|---|---|---|
| Shared client core (connect, reconnect with back-off, host switching, cached snapshot, observable thread list and timeline) | apps/mobile/src/connection/*, apps/mobile/src/state/*, packages/client-runtime | Missing | | One Rust core (`orbit-mobile`, UniFFI) speaks the same `wincode` protocol as the desktop, so the apps never drift from it; starts on an encrypted on-device cache with no connection (M0). | P1 |
| Encrypted transport for paired devices (Noise XX, pinned host key) | apps/mobile/modules/t3-web-socket, srv/relay/* | Missing | | Noise XX over the WebSocket with the host key pinned from the pairing link; T3 leans on its hosted relay, Orbit's listener is plain WebSocket today (WP10, before M2). | P1 |
| Pairing: QR, `orbit://pair` link (universal / app link) or address and code, six-digit comparison | apps/mobile/src/features/connection/* | Missing | | Peer-to-peer, no account; the user allows each device after comparing digits (M1). | P1 |
| Several hosts with a "what waits there" summary, route hints (LAN, Tailscale), unreachable-host fix, remove device from either side | apps/mobile/src/features/connection/*, apps/mobile/src/connection/catalog.ts | Missing | | (M1) | P1 |
| Thread list: projects, sections (needs you, working, active, pinned, settled), search, filters, swipe actions with undo, unread | apps/mobile/src/features/threads/*, apps/mobile/src/features/home/* | Missing | | Re-renders only changed rows (T3 #40791 re-renders the whole screen per sync change) (M2). | P1 |
| Inbox as the home tab: every request across threads, answerable in place | apps/mobile/src/features/agent-awareness/* | Missing | | Orbit's desktop Inbox on the phone; T3 has no cross-thread request list (M2). | P1 |
| Timeline: virtualized, Markdown, highlighted code, tool rows, reasoning, subagent cards, turn-end footer, retry folds, Mermaid and math | apps/mobile/src/features/threads/*, apps/mobile/src/native/EnrichedMarkdownText.tsx, apps/mobile/src/native/MermaidCodeBlock.tsx | Missing | | Windowed with stable ids; a 3,000-item thread scrolls at 60 fps (T3 #10847 freezes) (M2). | P1 |
| Approvals, questions and plan cards answered inline | apps/mobile/src/features/threads/* | Missing | | (M2) | P1 |
| Composer: rich-text Markdown, attachments (camera, photos, files), chips, model / effort / access / mode pickers, queue with reorder, edit, Send now, Stop / Force stop | apps/mobile/modules/t3-composer-editor | Missing | | Same Markdown behaviour as the desktop composer (M3). | P1 |
| Voice: on-device transcription (SFSpeechRecognizer / SpeechRecognizer), optional host `orbit-voice` | apps/mobile/modules/t3-voice-transcription | Missing | | Audio stays on the phone unless the user picks the host (M3). | P2 |
| Diffs and review: virtualized native diff, per-file and per-hunk revert, comments | apps/mobile/modules/t3-review-diff, apps/mobile/src/features/review/* | Missing | | Built on the shared diff model; a 200k-line diff stays under 150 MB (T3 #14649 runs out of memory on Android) (M4). | P2 |
| Terminal: native view on a shared Rust VT core, key accessory bar, read-only observer | apps/mobile/modules/t3-terminal | Missing | | `alacritty_terminal` grid from the Rust core, drawn with Core Text / Canvas (M4). | P2 |
| Files: browse and view with syntax highlighting | apps/mobile/src/features/files/* | Missing | | (M4) | P2 |
| PRs and issues: lists, detail, review, merge, comment | apps/mobile/src/features/pull-requests/*, apps/mobile/src/features/issues/* | Missing | | Every host the desktop supports (M4). | P2 |
| Triage an issue from the phone | apps/mobile/src/features/triage/* | Missing | | (M4) | P2 |
| Workflows and schedules: run feed, Needs you, answer / resume / cancel | apps/mobile/src/features/workflows/* | Missing | | (M4) | P2 |
| Usage page | apps/mobile/src/features/usage/*, apps/mobile/modules/t3-subscription-widget | Missing | | (M4) | P2 |
| Devices panel | apps/mobile/src/features/devices/* | Missing | | (M4) | P2 |
| Preview browser through the localhost tunnel (WKWebView / WebView) | apps/mobile/modules/t3-preview-tunnel, apps/mobile/src/features/browser/* | Missing | | Tunnel over the paired, encrypted connection, no hosted service (M4, WP8). | P2 |
| Themes: Orbit's themes, Material You, Dynamic Type, VoiceOver / TalkBack, Reduce Motion | apps/mobile/src/features/settings/*, generated-uniwind-themes.css | Missing | | (M6) | P2 |
| Tablet layout: split view, drag and drop, multiple windows on iPad, pointer hover | apps/mobile/src/features/layout/*, apps/mobile/src/native/NativeWorkspaceColumns.ios.tsx | Missing | | (M6) | P2 |
| Push notifications (finish, fail, approval, question, input) with actions after biometric confirmation | apps/mobile/modules/t3-agent-notifications, srv/relay/AgentAwarenessRelay.ts | Missing | | Through a self-hostable `orbit-relay` with payloads end-to-end encrypted to the device; UnifiedPush (ntfy) on Android needs no relay. No accounts (M5). | P1 |
| Live Activities (iOS) and Live Updates / ongoing notification (Android) for a running turn | apps/mobile/modules/t3-agent-notifications | Missing | | (M5) | P2 |
| Widgets and App Intents / Shortcuts (waiting count, running agents, usage limits; open a thread, approve) | apps/mobile/src/widgets/*, apps/mobile/modules/t3-subscription-widget | Missing | | (M5) | P2 |
| Hardware-keyboard shortcuts on iPad and Android | apps/mobile/src/features/keyboard/*, apps/mobile/src/features/shortcuts/* | Missing | | Matches the desktop keymap; discoverable in the iPad ⌘ overlay and Android's shortcuts helper (M6). | P2 |
| Offline: cached list and last threads readable, commands queued with visible state; no background polling; crash reports on-device only | apps/mobile/src/connection/background-activity.ts, apps/mobile/src/features/diagnostics/* | Missing | | (M7) | P2 |
## E. Beyond T3: promises in docs/DESIGN.md

Not T3 features, so they are not in the counts above, but the design commits to them.

| Feature | Orbit status | Orbit location | Note |
|---|---|---|---|
| Inbox: every request, failure, quota wait and result across threads, answerable in place | Done | app/inbox.rs:1-181 | Questions and plans still open the thread. |
| Fleet status board | Done | app/fleet.rs:1-147 | No subagent nesting, branch, diff size or conflicts columns yet. |
| Per-file revert | Done | app/review.rs:79-100 | |
| Per-hunk revert | Done | app/review/mod.rs (`revert_hunk`), proto/diff.rs (`invert_patch`) | From each hunk's marker; every hunk or file revert can be undone. |
| Conflict detection between live worktrees | Done | core/engine/review.rs (`schedule_conflicts`) | Emitted when overlap changes; shown in the review sheet, its tree and the merge dialog. |
| Unique port block per worktree (`PORT`, `ORBIT_PORT_BASE`) | Done | core/engine/workspaces.rs (`new_port_block`, `ensure_ports`, `port_env`), core/git/worktree.rs (`allocate_port_block`, `WorktreeExtras::reserved`), app/sidebar.rs (`peek_details`) | Every thread holds a block, not only worktrees: checkout threads, threads with no project and forks get one when made, older threads on their next turn or run. Exported to the agent and run targets as `PORT`, `ORBIT_PORT_BASE`, `ORBIT_PORT_COUNT`; worktree blocks avoid them; the peek card names the port. Tests: engine/tests/worktrees.rs (`every_thread_has_its_own_port_block_not_only_worktrees`, `a_thread_that_leaves_its_worktree_gets_ports_of_its_own`). |
| `.worktreeinclude` copies `.env` and untracked files | Done | core/engine/workspaces/worktrees.rs (`worktree_extras`, `copied_notice`), core/engine/forge.rs (`spawn_branch_worktree`), app/project/settings.rs (Worktrees › Shared files) | Every worktree Orbit makes (new threads, teams, pull request checkouts) copies what `.worktreeinclude` and the project's Shared files setting name; the thread is told which files came in. Test: engine/tests/worktrees.rs (`worktreeinclude_files_are_copied_into_a_new_worktree_and_named`). |
| Worktree disk usage | Done | core/engine/workspaces/worktrees.rs (`clean_worktrees`, `worktree_size`), proto/workspace.rs (`WorkspaceCommand::WorktreeSize`), app/project/worktrees.rs (`preview_line`), app/sidebar.rs (`measure_worktree`, `peek_details`) | The cleanup preview names each worktree's size and the total; the thread's peek card measures its worktree when it opens (cached a minute). Only worktrees Orbit knows can be measured. Tests: engine/tests/worktrees.rs (`a_worktrees_size_is_measured_and_other_folders_are_refused`), app/sidebar.rs (`peeks_name_a_worktrees_size_once_measured_and_every_threads_port`). |
| Merge locally without a PR | Done | core/git/merge.rs, core/engine/review.rs, app/review/dialogs.rs (`merge`) | Preview with `merge-tree` (no side effects), conflicts refused before anything is committed, the target's checkout follows. |
| Undo a checkpoint restore | Done | core/engine/review.rs | |

## F. T3 Code's known bugs: does Orbit avoid them?

"Avoided" means the current code (not just the design) prevents it. **Yes** = avoided, **Partly** = avoided in part or by design but not verified, **No** = Orbit has the same problem today, **Not yet** = the feature does not exist in Orbit, so the bug cannot occur yet; the note says what the implementation must do.

### F.1 Per-section "Bugs / fragile UX" lists (§1)

| T3 bug | Avoided? | Why |
|---|---|---|
| Cmd-click deselecting the anchor leaves Shift-range anchored on an unselected row (threadSelectionStore.ts:42) | Not yet | No multi-select. WP7 must move the anchor on deselect. |
| "Delete the worktree too?" second dialog: Cancel does not cancel the delete | Not yet | No worktrees. Use one dialog with a checkbox (WP2). |
| Agent stopped before the delete; a failed delete leaves it stopped | Partly | `delete_thread` shuts the session and emits the removal in one engine step (core/engine/orchestrator.rs:729-749); a failed log write is only logged, so the thread can reappear after restart with its agent stopped. |
| "Copy → Path" always enabled, fails with a toast when there is no path | Yes | Hidden when there is no path (app/thread_menu.rs:169). |
| "Copy → Thread" label mistranslation risk | Yes | Label says what it copies ("Copy thread ID"); no i18n yet. |
| Thread tags exist on the server with no UI | Not yet | No tags; when added, ship UI with them. |
| 3,800-line sidebar with ref-snapshot workarounds | Yes | Sidebar state is one entity (app/sidebar.rs, 545 lines) and the thread menu is one shared builder (app/thread_menu.rs). |
| Plan mode unreachable from the web composer | Yes | Plan toggle in the composer (app/composer.rs:307). |
| Long setup commands truncated with no wrap or tooltip | Partly | Approval cards wrap and scroll (app/thread/rows.rs:596); tool rows truncate titles with no tooltip (app/thread/rows.rs:456). |
| `/side` while side chat is disabled fails silently | Not yet | No slash menu. |
| Provider's raw `/clear` reappears and clears a session T3 thinks is live | Yes | `/clear`, `/new` and `/reset` start a fresh session in the same thread and never reach the agent (core/engine/sessions.rs). |
| `followUpBehavior` defaults to steer, which waits for tools on Claude | Yes | Enter queues by default; steering is explicit (app/composer.rs:108). |
| "Revert files too" disabled outside isolated worktrees without explanation | Yes | Restore works in any repository, names what changes and can be undone (app/review/dialogs.rs). |
| Slow workspace loses its turn baseline after a 5 s budget | Partly | No budget, so the baseline is never skipped; but the first prompt is held until the snapshot finishes with no timeout (core/engine/orchestrator.rs:933-947), so a pathological repo can hold the turn indefinitely. |
| Large diffs cut at 10 MB with only a `[truncated]` marker | Partly | No truncation; also no cap, so a huge diff is held in memory. |
| Diff-panel state leaks for archived threads | Yes | Review state is not persisted per thread. |
| Turn fallback depends on list order | Yes | Review asks for the turn by number (app/review.rs:40-47). |
| Hard limit of 4 terminals per split group | Yes | No count limit: a pane splits while it stays at least 40 columns wide or 10 rows high (app/thread/terminal.rs:73). |
| Terminal paste before ready drops the text | Yes | A pane keeps what is typed or pasted before its shell exists and sends it once attached (app/thread/terminal.rs, `pending`). |
| PR and issue saved views do not sync | Not yet | Store them on the host. |
| Host gaps (GitCafe line comments, Bitbucket reopen, Azure comment edit) | Not yet | |
| A `when` typo silently makes a rule fire everywhere | Partly | GPUI key contexts are fixed in code; no user file to mistype yet. |
| Conflict warning only compares identical `when` strings | Not yet | |
| One invalid keybinding entry blocks all new defaults; errors never shown | Not yet | |
| Over-limit rule sets silently drop the oldest (the defaults) | Not yet | |
| New installs default to Full access | Yes | `Access::Ask` is the default (proto/model.rs:144). |
| No failed-turn notification on desktop | No | No OS notifications at all yet. |
| Pairing links lost when leaving the Settings page | Yes | The host token is stored in `<data>/token` and printable at any time (orbitd/src/main.rs:62). |

### F.2 Performance and lag (§5.1)

| T3 bug | Avoided? | Why |
|---|---|---|
| #4596 reopening a thread replays every event, re-deriving the timeline each time | Yes | A thread opens from its item log; feed batches are applied once per batch with one notify (app/app_state.rs:66-97). |
| #26018 long threads load and sync slowly | Yes | 3,000-item thread opens in 2.5 ms (docs/BENCHMARKS.md). |
| #20427 each history page re-reads the whole thread | Partly | No paging at all: the whole thread log is read on open (core/store.rs:341). Fine until very large threads. |
| #41148 IndexedDB read blocks thread open | Yes | No browser storage. |
| #25823 13k threads freeze the renderer | Partly | Rows are virtualised, but the sidebar and Fleet re-sort every thread on each shell change (app/sidebar.rs:149-152, app/fleet.rs:37-52); unmeasured at 13k. |
| #41083 O(rows × drafts) sidebar scan | Yes | No such scan. |
| #42338 palette cache misses per keystroke | Yes | Palette rows are built from the in-memory client state, with no request per keystroke; the engine searches (messages, files, contents) wait for a pause in typing (app/palette/search.rs). |
| #440, #12689 multi-second transitions and typing lag | Yes | Native GPUI; a token re-renders one row (app/thread/mod.rs:133-164). |
| #30657, #28489 skill and slash menus lag with hundreds of skills | Not yet | No menu. |
| #42438 diff scrolls at 28 fps | Yes | 802-file, 49,609-line review: normal wheel scrolling never drops below 60 fps (p99 13.6 ms); a 3× fling has p50 7–8 ms, p95 24 ms (docs/BENCHMARKS.md). |
| #996 crash on a heavy thread, fixed only by deleting `~/.t3` | Partly | CRC-framed logs truncate torn records on recovery (proto/lib.rs:13-15); no crash-loop guard. |
| #20366, #12372, #26338, #26385, #30515 scroll anchoring and "scroll to end" pill regressions | Partly | Message scroller follows the tail and appends without resetting (app/thread/mod.rs:204-219); no pill and no tests for scroll-up during a turn. |
| #12094 rows overlap while a tool group streams | Yes | Each updated row is remeasured (app/thread/mod.rs:149-161). |

### F.3 Server storage and event loop (§5.1)

| T3 bug | Avoided? | Why |
|---|---|---|
| #5110 one 10.5k-char reply created 3,024 durable events | Yes | Deltas are ephemeral (proto/wire.rs:78-88); a streaming item is rewritten at most every 2 s (core/engine/orchestrator.rs:47, :408-420). |
| #5719, #4008 every delta re-projected the whole thread | Yes | A delta appends to one string in one item (core/engine/orchestrator.rs:384-405). |
| #23365 every reasoning snapshot stored permanently | Yes | Same mechanism. |
| #21154 event table grows without bound | Yes | Logs compact when dead records outweigh live ones (core/store.rs:386-412). |
| #28903 33 GB database in 7 weeks | Yes | Per-thread logs, blobs by hash, compaction. |
| #17845 delete keeps every event | Yes | Delete removes the log, unreferenced blobs and checkpoint refs (core/engine/orchestrator.rs:729-749). |
| #30065, #15707, #41997 storage writes block the event loop | Partly | Writes are synchronous on the engine thread (core/engine/orchestrator.rs:349-361); the UI never blocks, but a slow disk delays every command and stream. |
| #23482, #24660, #38159 WAL and reader-pool stalls | Yes | No SQLite. |
| #26224 6–28 s freezes on a 5.9 GB DB | Yes | |
| #40987 request auth waits on a synced disk write | Yes | Token compared in memory (net/server.rs). |
| #35995 startup blocked 7 min by migrations | Partly | No migrations; startup replays the meta log (core/store.rs:193-211), which compaction keeps small. |
| #21289 git spawns slow down as server memory grows | Yes | Bounded async spawns through one semaphore (core/git/mod.rs:11-13, :228). |
| #16636 one stuck provider holds every effect slot | Yes | Each session is its own task; slow commands run as spawned futures (core/engine/mod.rs:120-130). |
| #695 slower than Codex for the same task | Partly | Direct app-server per thread with no extra orchestration layer; not measured. |

### F.4 Memory, CPU, GPU, battery (§5.2)

| T3 bug | Avoided? | Why |
|---|---|---|
| #2767, #29638 tens of GB after sleep or over time | Yes | Timelines are released when no view shows them (app/app_state.rs); idle agent processes are stopped after Settings › Sessions' idle time (default 15 min) and resumed by id on the next message (core/engine/maintenance.rs). |
| #25172 PR sync sweep retained 1.7 GB/h | Not yet | No PR sync. |
| #3143, #40581 high idle energy and GPU | Partly | No polling and no idle animation; the working spinner and "Thinking…" shimmer animate continuously while agents run (app/ui.rs:78-87, app/thread/rows.rs:221). |
| #4773 idle VCS / provider refresh loop | Yes | No timers except a one-per-minute sidebar repaint (app/sidebar.rs:115-122). |
| #14730, #37987, #18165 preview browser GPU and memory | Not yet | |
| #40809, #30759, #7766 blur and glass flicker | Yes | No blur effects. |
| #13496 PR details refetched on every focus | Not yet | |
| #5248 oomd kills the whole app scope | Partly | Each agent tree is its own process group or Job Object (core/provider/process.rs:4-8); no memory limits. |
| #20329 agent memory limits only on Linux | No | No memory limits. |

### F.5 Streaming, turn state and Stop (§5.3)

| T3 bug | Avoided? | Why |
|---|---|---|
| #27443, #27623, #27615, #27527, #27704, #4647 empty thread view / vanishing messages | Partly | Threads exist before the first send. Remaining race: `OpenThread`'s reply and the event feed are separate channels, and item events for a thread whose timeline is not loaded yet are dropped (net/state.rs:265-270), so an item written between the snapshot and its arrival can be missing until it is upserted again. Verify and fix in WP1. |
| #15197 stuck "running" after `result/success` | Yes | Outcome comes from `terminal_reason` / `subtype` (core/provider/claude/parser.rs:12-13); every terminal path calls `finish_turn`, including process exit (core/engine/orchestrator.rs:1385-1396). |
| #4713, #2234 Stop becomes a no-op | Yes | Interrupt with a 10 s deadline, then kill (core/provider/claude.rs:444, core/provider/codex/session.rs:473). |
| #15124 "Agent is working" while checkpoint capture stalls | Partly | Status goes idle at turn end; queued turns wait for the snapshot with no visible reason (core/engine/orchestrator.rs:967-970). |
| #14572 messages still marked streaming after a restart | No | Busy threads are reset to Idle (core/store.rs:213-217), but items saved as `Streaming` keep that status, so their rows shimmer forever. |
| #18805 queued message stuck after Stop | Partly | After Stop the queue continues automatically; after a restart the in-memory queue is gone and Queued items never send (core/engine/orchestrator.rs:90-91). |
| #41914 steered message will not send after cancel | Partly | A steer outside a turn becomes a new turn (core/engine/orchestrator.rs:824); Codex re-queues unsteerable prompts (core/provider/codex/session.rs:809). |
| #21895 steering on Claude cancels tools and reads as a refusal | Partly | Steers use `priority: "next"` (core/provider/claude.rs:651) instead of interrupting; not covered by a replay test of a running tool. |
| #41407 auto-sends wait behind later explicit messages | Not yet | |
| #8879, #41320, #5297 folding hides the real answer | Yes | Only the work log folds (app/thread/rows.rs:251-254). |
| #42028 two numbered lists merge | Partly | Depends on the Markdown parser; untested. |
| #21837 et al. delegated child finishes but the parent never wakes | Partly | Agent-started turns are tracked (core/engine/orchestrator.rs:1219-1231); no app-owned child threads yet. |
| #41890 interrupting the parent stops its background subagents | Yes | Interrupt keeps the Claude process and its background tasks (core/provider/claude.rs:10-13). |
| #25585 "done" shown at every intermediate stop | Partly | |

### F.6 Provider quirks (§5.4)

| T3 bug | Avoided? | Why |
|---|---|---|
| #7338 Claude usage 3–5× the native app | Yes | One long-lived CLI per thread while in use; Stop interrupts instead of killing; no injected system prompt (core/provider/claude.rs:4-13). |
| #2256 context lost after an hour idle | Yes | Sessions released while idle resume by id, so the context is the provider's own. |
| #24152 resumes the pre-`/clear` session | Yes | `/clear` drops the session id, rollback cursor and pending handoff (core/engine/sessions.rs). |
| #17467 Enter on a stale thread runs `/compact` first | Yes | Never compacts on its own. |
| #2121, #2034 compaction and context-window maths wrong | Partly | Context comes from the provider's own usage (core/engine/orchestrator.rs:1355-1362). |
| #15854 Stop before `system/init` bricks the thread | Partly | Different race: Stop while the baseline snapshot is still running marks the turn interrupted, but the held prompt is still sent when the snapshot lands (core/engine/orchestrator.rs:463-478). |
| #41331 runs interrupted at the first stream event; #40762 stall sweep counts sleep as silence | Yes | No silence-based sweep. |
| #41125 rollback before any reply fails | Yes | With no cursor, edit-and-resend starts a fresh session (core/engine/orchestrator.rs:1025-1031). |
| #16000 changing mode or instance kills live subagents | Partly | Model and permission mode change live; tool set, thinking and effort clearing restart, but only between turns (core/provider/claude.rs:4-9). |
| #40590 Windows crash with exit code 4294967295 | Partly | stderr tail is kept and shown (core/provider/process.rs:9-10). |
| #23151 MCP setup timeout shorter than SessionStart hooks | Partly | 60 s init timeout (core/provider/claude.rs:39) can still be shorter than slow hooks. |
| #40549, #40083 MCP servers start unapproved; sign-in notice per plugin | Not yet | |
| #2653, #41195, #40466 false "not authenticated" | Partly | Signed-in state comes from the CLI's own `initialize` (core/provider/claude.rs:661). |
| #15353 Auto mode runs ask-rule commands | Not yet | No Auto mode. |
| #16502, #17045 shared Codex app-server dies and breaks every thread | Yes | One supervised app-server per thread with restart and resume (core/provider/codex.rs:4-28). |
| #8259, #30630 "already has an active writer" on instance or account switch | Yes | The old session is shut down before the new instance starts, each account with its own `CODEX_HOME`. |
| #42123 idle release makes the next turn take 20–60 s | Partly | Idle release is a setting (Sessions › Stop idle agents after, default 15 min; 0 = never); the next turn pays the provider's resume time. |
| #13987, #37298 sandbox and approval mapping errors | Partly | Mapping is pure and unit-tested (core/provider/codex/map.rs:1-2, :186); not checked against these cases. |
| #42142, #41249, #41250 connection resets, capacity reconnect, stale model on retry | Partly | Restart with back-off, at most 3 per 5 minutes (core/provider/codex/session.rs:24-56). |
| #234, #269 CLI not found on PATH (Homebrew, Windows) | Yes | PATH, PATHEXT and known install folders (core/provider/process.rs:11-12). |
| #27230 provider check times out after 20 s | Partly | Same 20 s probe timeout (core/provider/claude.rs:37). |
| #40696 wrong binary gives an opaque failure | Partly | stderr tail in the message. |
| #41799, #40529 Codex text generation runs notify hooks / fails with `mcp_servers` | Not yet | No text generation. |
| OpenCode, Cursor and ACP-family issues (#2691, #11458, #40503, #19112, #36105, #38123 …) | Partly | ACP cancel waits for the acknowledgement; OpenCode runs one server per session with its own password. Not checked against each issue. |

### F.7 Windows (§5.5)

| T3 bug | Avoided? | Why |
|---|---|---|
| #2537 console windows flash | Yes | `CREATE_NO_WINDOW` everywhere (core/git/mod.rs:19-20, core/provider/process.rs:3-4). |
| #980, #4182, #12689 "Not responding", CPU, typing lag | Yes | Native UI; engine on its own thread; no polling. |
| #9650 `_MEI*` folders left in `%TEMP%` | Yes | No PyInstaller helpers. |
| #8341, #15001, #4750 corrupt or undecryptable state files brick the app | Yes | No encrypted catalog; logs are append-only with CRC frames; compaction and blobs write a temp file and rename (core/store.rs:96-112, :436-438). |
| #25450 update fails while the old process lives on | Yes | The update helper waits for the data folder's instance lock before swapping files (app/update/install.rs). |
| #192, #14393, #13738, #19735, #17090 WSL support and connection | Partly | orbitd can run in WSL by hand. |
| #40498 duplicate `git log` per turn diff | Yes | One diff per tree pair, cached and shared (core/git/mod.rs:14-16). |
| #731 Ctrl+W does not close the terminal | Yes | Ctrl+W reaches the shell (it deletes a word); closing is Ctrl+Shift+W (Cmd+W on macOS) (app/thread/terminal.rs:80). |
| #2115 approval stuck "Pending" | Partly | Request cards settle on answer, withdrawal and turn end (core/engine/orchestrator.rs:1067-1087, :1180). |
| Claude adapter drops stderr on win32 and has no tree kill | Yes | stderr drained; Job Object with kill-on-close (core/provider/process.rs:4-10). |
| Codex `.cmd` shim run through a shell; killing the wrapper orphans `codex.exe` | Yes | Shims resolved through PATHEXT; the tree is in a Job Object. |
| `PATH` and `Path` both reach the child | Partly | Git env is scrubbed (core/git/cmd.rs:13); provider env merging not verified. |

### F.8 Terminal (§5.6)

| T3 bug | Avoided? | Why |
|---|---|---|
| #13046 `@` cannot be typed on a German layout | Yes | Text comes through platform input (term/keys.rs:1-6). |
| #6362 Escape does not reach nvim; #731 Ctrl+W | Yes | A focused terminal takes every shell key back from the app's bindings, tested through the whole keymap (term/lib.rs:116, app/thread/terminal.rs). |
| #6058 no reply to device-attribute queries (fish stalls 10 s) | Yes | The view answers DA, DSR and colour queries (term/lib.rs:17-20). |
| #8574 raw mouse sequences shown | Yes | Mouse reported only in modes the program requested. |
| #19536, #16114 toolbar covers line one; selection spawns menus | Yes | The toolbar sits in a header above the screen; menus open only on right-click. |
| #24154 "cwd does not exist" after cleanup removed a worktree | Not yet | Recreate the worktree before opening (WP2). |

### F.9 Git, worktrees, checkpoints (§5.7)

| T3 bug | Avoided? | Why |
|---|---|---|
| #26227, #3646 capture hits a 30 s timeout, retries forever, leaves temp object dirs | Yes | Persistent private index, no temp object dir, no kill-and-retry (core/git/checkpoint.rs:1-11). |
| #38102 refs never pruned, no size guard, disk filled | Yes | 50 MB untracked-file cap (core/git/checkpoint.rs:221); every checkpoint is a pinned ref, and settled or archived threads are pruned on a schedule (core/engine/maintenance.rs). |
| #21328 racily clean worktrees rehash everything | Yes | Index stat cache persists between snapshots. |
| #15295, #585 "Edit from here" missing after a checkpoint race | Yes | Edit is offered whenever the thread is idle, independent of checkpoints (app/thread/rows.rs:161). |
| #17187 rollback hidden in non-git workspaces | Yes | Chat rewind needs no git. |
| #41219 rollback past a question leaves its card stuck | Yes | Every item after the edited message is removed (core/engine/orchestrator.rs:1015-1017). |
| Codex rollback counts T3 turns but reverts native turns | Yes | Rollback uses Codex's own turn id as the cursor (core/provider/codex.rs:44-46). |
| #17813 cleanup misses worktrees whose branch was renamed | Partly | `remove_worktree` deletes the current branch (core/git/worktree.rs:13-15); not wired. |
| #13836, #11735, #19124, #11078, #272, #40911, #42402 worktree leaks, orphans, stale labels, hard-coded prefix | Not yet | |
| #4022 diff scopes empty in packaged builds (path guard) | Yes | No home-directory path guard. |
| #10949 staged files hidden | Yes | Snapshots include the index and untracked files. |
| #1194 commit timeout | Partly | Bounded process runner; no UI yet. |
| #4970 reused branch stays tied to an old merged PR | Not yet | |
| #16183 schedules always branch from main | Not yet | |

### F.10 Connection, remote, process ownership (§5.8)

| T3 bug | Avoided? | Why |
|---|---|---|
| #2366, #3054, #3553, #4589 reconnect flapping, silent stalls | Yes | Back-off reconnect with replay from the last sequence (net/client.rs:66-172); the engine never stalls on storage locks. |
| #16810, #3746 relay 504s | Not applicable | No relay (T3 Connect is N/A). |
| #33183, #42190 sessions expire after a hard-coded 30 days | Partly | The token never expires, but it cannot be revoked or scoped either. |
| #22983, #6097, #14115, #2614 several servers on one data folder resume each other's threads | No | No data-folder lock: the app and `orbitd` can open the same store at once. |
| #22820 confusion between background service and local backend | Not yet | |

### F.11 Approvals and permissions (§5.9)

| T3 bug | Avoided? | Why |
|---|---|---|
| #42390 file-edit approvals do not show the change | Yes | Diff preview in the card (app/thread/rows.rs:502). |
| #42025 ACP approval says "Changed files" without naming them | Yes | Paths come from diffs, `locations` and `rawInput`, merged across updates (core/provider/acp/map.rs). |
| #15082, #22925 child approvals not surfaced to the parent | Partly | Claude subagent and background approvals appear in the thread; no child threads yet. |
| #21935 child approvals stay pending after cancel | Yes | Turn end clears pending requests; withdrawals settle cards (core/engine/orchestrator.rs:1180, :1345-1354). |
| #856 plan questions stuck after restart | No | Pending requests persist on the thread record, but after a restart there is no session to answer, so the card stays and answering fails. |
| #14878 Claude MCP elicitation declined without a prompt | Yes | Elicitations are routed to the user (core/provider/codex/map.rs:186, core/provider/codex/session.rs:679). |
| #28110, #29966 side chats ignore the parent's permission mode | Yes | A side chat starts with its parent's access level and mode, and follows when the parent's access is lowered or it enters plan mode (core/engine/side.rs `restrict_side_chats`; engine test `side_chats_follow_their_parents_restrictions_but_not_its_grants`). |
| #41235 CLI thread start ignores the default mode | Not yet | |
| #41220 messages accepted on deleted or archived threads | No | Deleted: rejected. Archived: accepted and run (core/engine/orchestrator.rs:811-853). |
| Claude "always allow" without a suggestion allows the whole tool | Yes | Session rules are scoped to the command or file (core/provider/claude/parser.rs `session_rules`); without Claude's own suggestion there is no lasting rule at all, only one for the session. |
| ACP "for session" silently degrades to once | Yes | Without an `allow_always` option the grant is kept client-side for the session (core/provider/acp/session.rs). |
| Codex approval card pending after `serverRequest/resolved` | Yes | Handled as a withdrawal (core/provider/codex/session.rs:1105-1114). |

### F.12 Usage and limits (§5.10)

| T3 bug | Avoided? | Why |
|---|---|---|
| #19807 limits hub blanks accounts by re-probing on every refresh | Yes | Quota comes from events the provider pushes (core/engine/orchestrator.rs:1363-1374). |
| #14169 reset tracker broken | Partly | Reset time is stored and shown; untested across time zones. |
| #40483 threads still shown failed after the limit resets | Partly | Rate-limited threads return to idle at reset (core/engine/orchestrator.rs:514-524); a separate Failed status stays until the next turn. |
| #41583 a subagent finishing cancels the parent's auto-resume | Partly | Auto-resume only fires if the thread is still rate-limited. |
| #9352, #33639 context indicator hidden by default | Yes | Always visible (app/ui.rs:97-99). |

### F.13 Consolidated code-level bugs (§5.12)

| T3 bug | Avoided? | Why |
|---|---|---|
| Codex: busy-wait turn lookup on the stdout reader; foreign `turn/started` adopted; shared 32-handler cap | Yes | Reader never waits inline; one app-server per thread (core/provider/codex/rpc.rs:1-9). |
| Codex: unhandled `item/tool/call`; naive version regex | Partly | Not verified. |
| Claude: private SDK internals; outcome from error substrings; out-of-turn requests auto-denied; `input_json_delta` ignored; O(projects) stats per turn | Yes | Own protocol implementation (core/provider/claude/parser.rs:1-19). |
| Claude: recorded fixtures older than the pinned SDK | Partly | Replay fixtures exist (crates/orbit-core/tests/fixtures/claude); no check that they match the installed CLI version. |
| Orchestration: full-entity snapshot events | Partly | Items are rows, not thread snapshots, but every thread change emits the whole `Thread` record, including its pending requests (core/engine/orchestrator.rs:363-371). |
| Orchestration: every subscriber filters one global stream; shell re-queried per subscriber | Partly | One bounded channel per subscriber with every event (core/engine/bus.rs:1-6); fine locally, costly with many remote clients. |
| Orchestration: an effect that never settles blocks its lane | Yes | Slow commands are spawned futures; nothing waits on them in the engine loop. |
| UI: delete-worktree dialog, stop-before-delete, `when` typos, keybinding errors, 3,800-line sidebar | See F.1 | |
| Plan mode unreachable; no "implement plan" | Yes | app/composer.rs:307, app/thread/rows.rs:550-559. |

### F.14 Orbit-specific defects found during this audit

Not T3 bugs, but found while verifying the rows above (2026-11-25). All are fixed; re-checked 2026-11-30.

1. ~~**Checkpoint trees can be garbage-collected, and refs are never pruned.**~~ Turns record pinned `git.checkpoint()` refs (core/engine/orchestrator.rs:1331, :1557). Settled or archived threads are pruned to their baseline and newest checkpoints after Settings › Maintenance's age, on a sweep a few minutes after start and every six hours, and "Prune now" (`Command::Maintenance`) also drops refs of threads that no longer exist (core/engine/maintenance.rs; tests `engine::tests::maintenance`).
2. ~~**Restart loses work in flight.**~~ `recover()` denies stale requests with a notice, re-arms snooze and quota timers and rebuilds the queue; leftover `Streaming` items load as cancelled (core/engine/orchestrator.rs:469-518, core/store.rs:608).
3. ~~**Stop during the baseline snapshot still sends the prompt.**~~ `interrupt` takes `held_prompt` and ends the turn first (core/engine/orchestrator.rs:1437).
4. ~~**Provider switch on a live session** sends `Configure` to the old provider's adapter.~~ The session ends and the context is handed off (core/engine/sessions.rs).
5. ~~**No data-folder lock.**~~ The store holds an OS lock on `<data>/lock` (core/store.rs:317-384).
6. ~~**Archived threads accept messages.**~~ `send` and `retry` refuse them (core/engine/orchestrator.rs:1183). `edit_and_resend` still removes later items before refusing (row 367).
7. ~~**Preferences are never saved.**~~ Host settings go to the engine (`UpdateSettings`, debounced, flushed at quit); device prefs to `shell.json`.
8. ~~**Every thread keeps its provider process until quit.**~~ Idle agent processes stop after Settings › Sessions' idle time (default 15 min, 0 = never) and resume by id on the next message; a thread with a running turn, an open request or a background subagent is never idle (core/engine/maintenance.rs; test `idle_sessions_are_released_unless_something_still_needs_them`).
9. ~~**Possible timeline-open race.**~~ `begin_fetch` buffers the thread's events until the reply and its `TimelineMark` both arrive (net/state.rs:256-312).
10. ~~**Thread branch never shown.**~~ The header's git badge shows the live branch of every thread root (app/thread/mod.rs:1293).
11. ~~**Remove project deletes every thread without confirmation.**~~ The dialog states the thread count and offers "Archive instead" (app/project/settings.rs:673); the engine command itself stays unconditional.
12. ~~**macOS gets Ctrl bindings.**~~ `mod-` maps to `cmd-` on macOS (app/actions.rs:188).
13. ~~**Next / previous thread follows project order.**~~ `cycle_thread` walks the sidebar's visible order (app/shell.rs:1125).
