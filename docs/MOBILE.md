# Mobile app

Orbit's phone and tablet app is one Rust app, `apps/mobile`, built with
[Native Shell](https://nsh.dev) (NSH). NSH draws it with each platform's own
views: UIKit and Core Text on iOS and iPadOS, Android views on Android. It
has no Swift, no Kotlin, no web view and no JavaScript VM: the app's screens
are NSH components written in Rust, and its state comes from the same Rust
client core the rest of Orbit shares. Like T3's mobile app it only works
remotely: it pairs with a computer's background host (`orbitd`, see
[HOST.md](HOST.md)) through the "Share this computer" path in
[REMOTE.md](REMOTE.md) and shows that host's threads. Agents never run on
the phone.

The app replaced the earlier SwiftUI (`apps/ios`) and Jetpack Compose
(`apps/android`) apps on 2026-12-02: one Rust codebase for both platforms,
with no bindings layer between the UI and the core.

## Architecture

```
apps/mobile (NSH, Rust) ──▶ orbit-mobile ──┬─ ws:// + Noise + device token ─▶ orbitd (shared)
  screens, signals          (Rust library) └─ encrypted SQLite cache (on the device)
                              │
                              ├─ orbit-net   (client, pairing, ClientState; no engine, no GPUI)
                              └─ orbit-proto (the wire format, wincode)
```

* **One Rust core, `crates/orbit-mobile`,** a plain Rust library the app
  depends on by path. Only it speaks the protocol. The wire format is
  `wincode` (`orbit-proto/src/codec.rs`), so the app can't drift from the
  desktop. The core uses `orbit-net` without its `engine` feature
  (`default-features = false`): no engine, no `orbit-core`, no GPUI
  (`cargo tree -p orbit-mobile -e normal` shows none of them).
* **A coarse, UI-shaped API.** One type, `OrbitCore`, with command
  methods. It reports changes as diffs of a few records on five streams
  (`crates/orbit-mobile/src/events.rs`), each a `Subscription` the app
  drains with `next().await` in an NSH task on the engine thread:

  | Stream | Item | Starts with |
  | --- | --- | --- |
  | `connection_updates()` | `ConnectionState` | the connection now |
  | `thread_updates()` | `ThreadListDiff` of `ThreadRow`s | the whole list as a reset, when a host is selected |
  | `timeline_updates()` | `TimelineDiff`s, whose rows the app reads by window | a reset of each open timeline |
  | `inbox_updates()` | `InboxUpdate` (every unanswered request) | the Inbox now |
  | `notices()` | `Notice` (a failed action, to show briefly) | nothing |
  | `code_updates()` | `CodeUpdate`: an open thread's `ComposerState`, terminal output and exits, and "read again" for terminals, workflows and schedules, usage and a thread's files | the open threads' composers |

  Each subscriber has its own bounded buffer. One that falls so far behind
  that its buffer fills gets the whole state again (a reset) in place of its
  next diff, never a gap.
* **Threads.** The core runs one Tokio worker thread. The app's tasks read
  the streams on NSH's engine thread and write signals, so no app code runs
  on the core's thread and the core never calls into the UI. The blocking
  calls (`pair`, `ping`, `unpair_host`) run on NSH's blocking threads
  (`blocking(..)`); the core refuses them only on its own thread.
* **The app (`apps/mobile/src`).** `store.rs` opens the core and keeps the
  signals the screens read (hosts, connection, thread list, Inbox, open
  timelines, notices). Each screen is a component that reads those signals
  and calls the core's commands. A change re-renders only the bindings that
  read it: rows are keyed by their stable ids (`each`, `virtual_list` with
  `keys`), so a diff that changes one row updates that row alone (T3
  #40791 re-renders the whole thread screen on every sync change).

### Screens (`apps/mobile/src`)

Until a computer is paired the app shows **pairing** (`pair.rs`). Then a
native navigation stack (UINavigationController on iOS, the platform's on
Android) over four tabs on the system tab bar (`lib.rs`): Inbox, Threads,
Computers and More.

| Screen | What it does |
| --- | --- |
| Pairing | An `orbit://pair` link (the host's QR code scanned with the system camera opens the app on the filled form; a pasted link fills its code too) or an address and code. While the person at the host allows the phone, the six digits to compare. A wrong code or an unreachable host says what to do. |
| **Inbox** (home, `inbox.rs`) | Every unanswered approval, question and plan across the host's threads, oldest first, answered in place; the waiting count is the tab's badge. |
| Threads (`threads.rs`) | Sections with counts (needs you, working, pinned, active, snoozed, settled), search, All / Needs you / Unread and per-project filters, unread dots and the desktop's status colours. A long press or "More" offers pin, settle / wake, snooze, archive and mark read / unread, each with a five-second Undo. |
| Thread (`thread.rs`) | The timeline as a virtualized list keyed by row id: Markdown with highlighted code, tables and math (NSH's `TextView`, parsed in Rust), tool rows with command, exit code and output, folded reasoning, subagent and plan cards, inline request cards, the turn-end footer, retry folds with their reason, and "Load earlier turns". Opening a thread marks it read. |
| Thread tools | Under the thread's title: **Changes**, **Files** and **Terminal**. Under the timeline, the **composer** (`composer.rs`). |
| Composer (`composer.rs`) | A Markdown message (lists continue and code fences close as on the desktop; Preview), photos and files from the system pickers, chips for the model, its options, mode and access (they open **Thread settings**), the queue (Move up, Edit, Send now, Remove), Stop, then Force stop after four seconds. |
| Changes (`review.rs`) | The thread's diff (whole thread or uncommitted) as a virtualized list read from the core by row: files, hunks and lines with numbers. Revert a file or a change (a second tap confirms), comment on a line or a file, send the comments to the agent. A pull request's changed files use the same page, read only. |
| Files (`files.rs`) | The thread's folder, a search by name, a file's text highlighted by its language, images. |
| Terminal (`terminal.rs`) | The host's terminals and a new one in the thread's folder. NSH's `Terminal` view with the core's `VtGrid` (the desktop's `alacritty_terminal`) as its emulator, a key bar (Esc, Tab, ^C, ^D, ^Z, ^L, arrows) and Watch only. |
| **More** (`more.rs`, `forge.rs`) | Workflows (the run feed, what needs you first, answer, pause, resume, cancel; workflows to start; schedules with Run now and Pause), Pull requests (filters, checks, conversation, changed files, comment, approve, request changes, merge, close), Issues (GitHub, GitLab, Linear, Jira; triage: comment, label, assign, close, start a thread), Usage (limit windows, tokens and cost by day, model and project), Devices and Preview. |
| Devices (`devices.rs`) | The computer's booted iOS Simulators and Android devices (`HostCommand::Devices`, as the desktop's Devices window). A device's screen is drawn fit into the page, pulled about three times a second while the page is open; a touch is a tap at the device's pixel; Back (Android), Home, typed text and Open link. A simulator takes taps, text and Home only when the computer has Meta's idb, and says so. A read-only pairing watches only. |
| Preview (`preview.rs`) | The computer's localhost in the phone's web view: the ports listening there (`TunnelCommand::Ports`), or a typed port or localhost address, served on the phone's own loopback by `orbit-net`'s `Forwards` and carried over the paired connection (`orbit_mobile::preview`). The bar shows the computer's address, Back, Reload and another address; the forwards keep their phone ports across a trip to the background and stop with the computer. Android allows cleartext for the loopback page (`nsh.json` `android.usesCleartextTraffic`). A read-only pairing can't open previews. |
| Computers (`hosts.rs`) | Each paired computer: what waits there, how it is reached (local network, Tailscale, this device, internet), its key's fingerprint, and for the current one the connection's problem with the fix. Switch, reconnect, forget on this phone, or remove from both (the host forgets the phone too); "Pair another computer". |

A strip under the title says when the host isn't connected and what to do. Another
says when changes wait to be sent (see "Offline, battery and crash reports").
Notices (a failed action) and Undo show as a bar above the tab bar.

### What the core does (`crates/orbit-mobile/src/core.rs`)

| | |
| --- | --- |
| Pair | `pair(address_or_link, code, device_name, verify)`: an `orbit://pair?host=…&code=…&key=…` link (scanned or opened) or an address plus code. Both sides exchange nonces over the Noise handshake. `verify` is told the six digits the host shows. Once the person at the host allows the device, the core gets its own 128-bit token and saves the host with its key pinned. |
| Hosts | `hosts()` (most recently connected first), `host_summaries()` (how each is reached, LAN or Tailscale, what waits there, the key's fingerprint), `rename_host`, `remove_host` (forgets it and its cache on this device), `unpair_host` (asks the host to forget this device too, then forgets it here), `add_host` (a token obtained elsewhere). |
| Connect | `connect(host_id)` replaces any other connection, so switching hosts is one call. The host's cached thread list is sent at once (`from_cache`), then the host's own list as a reset. |
| Reconnect | `orbit-net`'s client retries with back-off (250 ms doubling to 5 s) and resumes from the last event it applied. `reconnect_now()` skips the wait. |
| Background | `suspend()` writes the cache and closes the connection, so nothing polls while the app is away. `resume()` reconnects. |
| Ping | `ping()` returns the round trip in ms. |
| Thread list | `thread_list()` returns a snapshot; `thread_updates()` sends diffs. Rows carry the section (needs you, working, pinned, active, snoozed, settled), the desktop's status glyph and label, unread state, pending requests and queued messages. Archived threads and side chats are left out. |
| Thread actions | `act(thread, action)` pins, settles, snoozes, archives or marks a thread and returns the action that undoes it, for Undo. |
| Requests | `inbox()` and `inbox_updates()`: every unanswered approval, question and plan across the host's threads, as a `RequestCard` with its buttons chosen and labelled by the core. `answer(thread, request, answer)` answers one inline or from the Inbox. |
| Composer (`composer.rs`) | `composer(thread)` and `CodeUpdate::Composer`: the pickers' choices (installed providers' models, the model's options, mode, access) and the queue. `send`, `edit_queued`, `remove_queued`, `move_queued`, `send_now`, `stop`, `force_stop`, `set_config` (quick changes build on the one not echoed yet), `upload` (a picked file to the host's blob store, at most 25 MB). `markdown::on_change` is the desktop composer's list and fence rules for a field that reports only its text. |
| Review (`review.rs`) | `load_diff(thread, scope)` and `load_pr_diff(project, number)` parse the patch with `orbit_proto::diff` and keep it; `diff_rows(thread, start, count)` reads a window of flat rows. `revert_file`, `revert_hunk`, `comment_at`, `send_comments`. |
| Terminal (`terminal.rs`) | `VtGrid` (alacritty_terminal: lines of styled runs, cursor, modes, title / bell / replies), `terminals`, `open_terminal`, `terminal_tail`, `terminal_input`, `resize_terminal`, `close_terminal`, `TermKey` bytes. |
| Files (`files.rs`) | `list_dir`, `read_file` (text up to 512 KB with its language, images, binary), `find_files`. |
| Pull requests and issues (`forge.rs`) | `pull_requests`, `pull_request`, `change_pull_request` (comment, approve, request changes, merge, ready, close, reopen), `issues`, `issue`, `change_issue` (comment, labels, assignees, close, reopen), `start_from_issue`. |
| Workflows and usage (`workflows.rs`, `usage.rs`) | `workflow_runs` (what needs you first), `workflows`, `schedules`, `start_workflow`, `answer_workflow`, `pause_workflow`, `resume_workflow`, `cancel_workflow`, `run_schedule_now`, `pause_schedule`; `usage_accounts`, `refresh_usage`, `usage_summary(days)`. |
| Timelines | `open_timeline(thread)` asks for the newest turns and `load_earlier` pages older ones. `timeline_rows(thread, start, count)` reads a window. Changes arrive as row inserts and updates by index; a removal or an out-of-order insert becomes a reset. |

### The encrypted cache (`crates/orbit-mobile/src/cache.rs`)

The core keeps one SQLite file (`orbit-cache.sqlite` in the app's private
folder, `<NSH data dir>/orbit/`) so the app starts on its last-known state
with no connection. It holds:

* the paired hosts, including their device tokens;
* per host, the last thread list and the last 8 opened timelines (their
  newest 300 rows each).

Every value is sealed with ChaCha20-Poly1305 under a 32-byte key. The row's
table and keys are the associated data, so a value can't be read without the
key or moved to another row. Changes are written at most every two seconds,
and at once on `suspend`, on a host switch and when the core is dropped.

The key is made on first launch and kept in the app's NSH storage
(`storage.json` in the app's sandboxed data directory, which other apps
can't read). **This is weaker than the earlier native apps**, which kept it
in the iOS Keychain and wrapped it with the Android Keystore: NSH has no
secure-storage API yet, so a backup of the app's data that includes both
files can open the cache. Moving the key to the Keychain and Keystore needs
a small platform module (an nshm) and is listed as follow-up work.

### Transport

The app uses the same WebSocket listener and device tokens as a desktop that
pairs with a shared computer, and the same encrypted transport: WP10's Noise
XX layer (`crates/orbit-net/src/noise.rs`). The pairing link and QR code
carry the host's public key, which the core pins in the saved address
(`ws://ip:port/#key=…`). Every later connection refuses a computer that
answers with another key before sending the token. Pairing from a typed
address learns the key in the handshake; the six digits cover the
handshake, so a machine in the middle shows different digits.

## Building and running

Install the `nsh` CLI ([installation](https://nsh.dev/docs/installation)):

```sh
curl -fsSL https://nsh.dev/install.sh | sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim     # iOS
rustup target add aarch64-linux-android x86_64-linux-android  # Android
```

`apps/mobile` is a Cargo package with a workspace of its own (NSH builds the
app's runners from it with NSH's crates at the CLI's version); `nsh.json`
names its root component (`App`), its id (`dev.orbit.mobile`) and the
`orbit` URL scheme.

```sh
cd apps/mobile
nsh run --target ios          # the iOS simulator (boots the newest iPhone)
nsh run --target android      # a running emulator or a device (adb devices)
nsh run                       # this Mac's AppKit backend, in a window
cargo run                     # the same, straight from Cargo
nsh package --target ios-simulator   # or ios, android
```

`nsh run` rebuilds and restarts the app on every change to its Rust code or
the core's. Android builds need the Android SDK and NDK (`ANDROID_HOME`, or
`ANDROID_NDK_HOME`).

## Trying it with a demo host

`crates/orbit-mobile/examples/demo_host.rs` runs a throwaway host: the engine
in process on a temporary folder, a few threads (one finishing a turn with
Markdown and code, one asking to run a command, one asking a question), and
sharing on. It allows every pairing request, where a real host asks the
person at it.

```sh
cargo run -p orbit-mobile --example demo_host -- --listen 0.0.0.0:7841
```

It prints the address, a code and an `orbit://pair` link. Type them into the
app (the iOS simulator reaches this computer at `127.0.0.1:7841`, the
Android emulator at `10.0.2.2:7841`), or open the link in the simulator:

```sh
xcrun simctl openurl booted 'orbit://pair?host=ws%3A%2F%2F127.0.0.1%3A7841%2F&code=ABCD-EFGH'
adb shell am start -a android.intent.action.VIEW -d 'orbit://pair?host=ws%3A%2F%2F10.0.2.2%3A7841%2F&code=ABCD-EFGH'
```

Only use `--listen 0.0.0.0` on a network you trust. With a real computer,
turn sharing on in Orbit › Settings › Hosts › Share this computer.

## Tests

* **The core, against a real host in process**
  (`crates/orbit-mobile/tests/host.rs`, `cargo test -p orbit-mobile`): the
  engine, its WebSocket server and the sharing listener `orbitd` runs. A
  phone pairs with a code and the matching digits, connects, receives the
  thread list as a reset and new threads as single-row diffs, reads a
  timeline window and its inserts, and pings. The next launch starts from
  the cache with the host gone; another key finds an empty cache; switching
  hosts replaces the list; suspend and resume; removing a host; a wrong
  token says why. Unit tests cover the cache, the streams, sections, rows
  and addresses. `crates/orbit-mobile/tests/code.rs` covers the code
  surfaces against a host in process: the composer's queue, Stop and
  Force stop, uploads and pickers; a git repository's diff read by window,
  reverted by hunk and file, and comments that reach the agent; files;
  a terminal's shell echoing through the grid; workflow runs answered,
  paused, resumed and cancelled; usage from a finished turn; pull
  requests and issues against a fake `gh` (`tests/support/fake_gh.rs`,
  Unix only).
* **The app, headless** (`apps/mobile/tests/app.rs`, NSH's
  `nsh_testing::Headless`: the real engine without a window): the screens
  against a real host in process whose agents the test plays. Pairing by
  link shows the same six digits as the host and lands on the Inbox, with
  the threads and the computer a tab away; a wrong code says what a code
  looks like; an `orbit://pair` link that opens the app fills the form; the
  Inbox answers a command approval and the agent gets it; pinning a thread
  moves it and Undo puts it back; a thread opens its timeline and goes back;
  search narrows the list; forgetting the only computer returns to pairing;
  the composer continues a list, queues, attaches a picked photo, stops,
  force-stops and changes the access; Changes shows a diff, sends a
  comment and reverts a file; Files browses, finds and shows a file; a
  terminal runs what is typed; More answers a workflow and shows usage;
  a pull request is commented on and merged and an issue closed.
  The tests draw the tab row the desktops use (the system tab bar is a
  native view the headless driver can't press). Unit tests cover the list's
  sections and filters, the actions offered, retry folds and row diffs.
* **The app from TypeScript** (`apps/mobile/App.test.tsx`): the root opened
  headless by `nsh test`, and on a simulator or emulator with
  `nsh test App.test.tsx --target ios` / `--target android`.

`nsh test` in `apps/mobile` runs the crate's `cargo test`, then
`App.test.tsx`. CI (`.github/workflows/ci.yml`) has two mobile jobs.
**Mobile (iOS)**, on macOS, runs `nsh test`, packages the simulator build
and runs `App.test.tsx` on the newest iPhone simulator. **Mobile
(Android)**, on Linux, runs `nsh test`, packages the APK with the runner's
NDK and runs `App.test.tsx` on an emulator.

## Signing and store upload (not automated)

Nothing in the repository signs or uploads the app. `nsh package` makes the
installable app; [NSH's packaging guide](https://nsh.dev/docs/packaging) covers
signing:

* **iOS:** `nsh package --target ios` with a development team and a
  distribution profile for the bundle id (now `dev.orbit.mobile`; see
  "Product decisions" in the plan), then upload the `.ipa` with Transporter
  or `nsh publish ios`. Push notifications (M5) add an APNs key and the
  Push capability.
* **Android:** an upload key (`keytool -genkeypair -keystore upload.jks …`)
  kept outside the repository, `nsh package --target android` signed with
  it, and an upload to Play Console (or `nsh publish android`) with Play App
  Signing on.

## Tablets, keyboards and looks (M6)

### Split view (`apps/mobile/src/layout.rs`)

With a regular width of at least 700 points (an iPad, an Android tablet, a
foldable open, a Mac window) the current tab becomes a 360-point sidebar
and a thread opens beside it instead of over it. From 1,180 points the
thread's **Changes** sit in a side panel next to its timeline (the Changes
button and ⌘R toggle it). iOS's size class decides first, so an iPad in
Slide Over or a narrow Split View gets the phone layout. Rotating, resizing
or unfolding keeps the open thread: the stack's top thread moves beside the
list, and the selected thread becomes the top page when the room goes.
Rows, links and buttons show a hover state for an iPad's or Chromebook's
pointer.

Not yet: drag and drop and several windows on iPad. NSH 0.8 has no drag
source / drop target API and no scene API for a second window; both wait
on NSH.

### Hardware keyboard (`apps/mobile/src/shortcuts.rs`)

The desktop keymap's keys where the phone has the same action
(`crates/orbit-app/src/actions.rs`), `mod` being ⌘ on Apple keyboards and
Ctrl elsewhere:

| Keys | Does |
| --- | --- |
| ⌘1–⌘4, ⌘I | Inbox, Threads, Computers, More (⌘I is the desktop's Inbox) |
| ⌘K | Threads, to search (the desktop's palette) |
| ⌘[ | Back |
| ⇧⌘] / ⇧⌘[ | Next / previous thread |
| ⇧⌘A | Next thread that needs you |
| ⇧⌘S, ⌥⌘P | Settle, pin the open thread |
| ⌘Z | Undo the last thread action |
| ⌘. | Stop the agent |
| ⌘R, ⌘J, ⇧⌘E | Changes, Terminal, Files |
| ⌘/ | The list of shortcuts |

NSH matches the keys on the platform's own thread (UIKit presses on iOS,
`dispatchKeyEvent` on Android); a key a focused text field uses (typing, ⌘Z
in the composer) stays the field's. The shortcuts are listed by ⌘/ and in
More › Keyboard shortcuts, printed as that keyboard prints them. Not yet:
the iPad's hold-⌘ overlay and Android's Keyboard Shortcuts helper, which
need NSH to register its bindings as `UIKeyCommand`s and through
`onProvideKeyboardShortcuts`.

### Looks (`apps/mobile/src/look.rs`)

One app, two native looks, with Orbit's violet as the accent on both:

* **iOS and iPadOS:** the Human Interface Guidelines' system backgrounds,
  separators and label colours, and floating chrome (the composer bar, the
  snackbar) in Liquid Glass on iOS 26 and later (`glass_effect`), with a
  blurred material below it. Pages, sheets and the tab bar are the system's.
* **Android:** Material 3 colour roles from tonal palettes of a seed colour
  (Orbit's violet: primary, its container, surface and its containers,
  outline variant), M3's larger corners, floating chrome on a surface
  container. Material You's dynamic colour (the wallpaper's palette) isn't
  read yet: NSH 0.8 doesn't expose the system palette, so the seed is
  always Orbit's.
* **Desktops** (development runs, headless tests): Orbit's desktop palette.

Every token has a light and a dark value, so the app follows the system's
appearance. Text follows Dynamic Type and Android's font scale by itself;
headers grow and the thread tools wrap at the largest sizes. The app has no
motion of its own: pages and sheets move as the system moves them, which
honours Reduce Motion.

### Screen readers

Every button has a name (a headless test walks the accessibility tree of
each tab). A thread row reads its title, then its state ("Working · 2
waiting, unread"), and offers its actions (Pin, Settle, Snooze, Archive,
Mark read) as VoiceOver's and TalkBack's custom actions. A tool row reads
its command and how it ended, and says whether its output is shown. Undo
and notices are announced (a polite live region), and so is "Diagnostics
copied".

## Offline, battery and crash reports (M7)

* **Offline queue** (`crates/orbit-mobile/src/outbox.rs`). A change the
  user makes while the computer can't be reached waits on the phone
  instead of failing: thread actions (shown in the list at once), answers
  to requests, messages, queue edits, workflow answers and pauses. A strip
  under the title says "2 changes waiting to send" and opens the list,
  where each can be dropped; the thread's row says "waiting to send". The
  queue is written to the encrypted cache, so it lives through the app
  being closed, and goes out in order as soon as the connection is back;
  one the host refuses is dropped with a notice that says why. What would
  mean something else later (Stop, Force stop, Send now, terminal input)
  still fails at once.
* **Battery** (`apps/mobile/src/lifecycle.rs`). In the background the app
  holds no connection and runs no timer: the core writes its cache and
  closes the socket. Back in front it reconnects at once; when the network
  returns while the app is open it tries at once instead of waiting out
  the back-off. Notifications (M5) cover what happens meanwhile.
* **Crash reports** (`crates/orbit-mobile/src/diagnostics.rs`). A panic in
  the app or the core writes a report (message, place, thread, backtrace,
  app version) into the app's private folder; the newest 20 are kept.
  Nothing is sent anywhere. More › Diagnostics lists them and has **Copy
  diagnostics**: the app and system, each computer's name and how it is
  reached (never its address, token or key), the connection, the changes
  waiting, and the crash reports with the newest in full.
* **Benchmarks:** see "Mobile" in [BENCHMARKS.md](BENCHMARKS.md).

## Voice

Dictate in the composer starts the microphone; a pill shows the time, the
words heard so far, "Stops in 30 s" before the five-minute cap, Cancel and
Done. Done puts the words after the draft (one space, a capital after a
sentence; the phone's text field reports no caret), Cancel drops them, and
Send is off while dictating. More › Dictation picks where the words are
recognized:

* **On this phone** (the default): nsh-extra 0.8's `Speech` runs the
  session (one at a time, its events, the system prompts' declarations:
  the microphone and speech recognition usage descriptions on iOS,
  `RECORD_AUDIO` on Android), and the app's own nshm,
  `apps/mobile/voice` (`orbit-mobile-voice`), gives it the recognizer.
  nsh-extra's own recognizers may send audio to Apple's or Google's
  servers, so they are never used: on iOS (and macOS development builds)
  `SFSpeechRecognizer` with `requiresOnDeviceRecognition`, refused before
  it hears anything when the language has no on-device model; on Android
  the on-device `SpeechRecognizer` service (Android 12+,
  `createOnDeviceSpeechRecognizer`), through JNI with Java proxies of Rust
  (`nsh::proxy`), no Kotlin. Where the device can't recognize on itself
  the session ends `Unavailable` and the notice points at the computer;
  Windows and the web, whose recognizers are online services, refuse.
* **On the computer**: `orbit-mobile-voice::record` keeps the microphone's
  samples in memory (`AVAudioEngine` on iOS, `AudioRecord` at 16 kHz on
  Android), the core converts them to 16 kHz mono 16-bit
  (`orbit_mobile::to_host_audio`) and sends them with the desktop's
  existing `VoiceCommand::Transcribe`; the host runs Whisper from its own
  model store (`orbit-core`'s `engine/voice.rs`, orbitd built with
  `voice`). The page lists the host's models and installs one there.
  Nothing is sent anywhere else, and audio is never written to disk.

The platform-independent parts are tested on every machine: the cap,
placing the words, resampling, the stored setting, the recorder's sink and
each platform's error mapping (`apps/mobile/voice/src/errors.rs`). The
headless app test speaks through nsh-extra's fake recognizer and the
module's fake recorder (`"orbit-mobile-voice/recorder"`: `hear`, `fail`,
`recordings`). The iOS and Android files are checked with
`cargo check` / `cargo clippy` for `aarch64-apple-ios` and
`aarch64-linux-android`; they have not been linked into a packaged app or
run on a device here.

## Native shims

The app is Rust throughout. Swift and Kotlin appear only for targets the
operating system runs apart from the app, which NSH can't host: the iOS
Notification Service Extension, the widgets and the Live Activity
(`apps/mobile/native/ios`), and Android's push receivers and glance widget
(`apps/mobile/native/android`). Each calls Rust for what it shows and holds
no logic of its own (see "Push and the relay").

## Not yet on the phone

* **The camera** in the composer: NSH 0.8's pickers offer the photo
  library and files, not the camera.
* **Preview** (the localhost tunnel) waits on the host's tunnel.

## Push and the relay

Push needs a server that holds APNs and FCM credentials, and Orbit has no
accounts. M5 adds `crates/orbit-relay`, a self-hostable relay that forwards
end-to-end encrypted payloads, plus UnifiedPush on Android. It is documented
in `docs/RELAY.md` when it lands. Until then the app reconnects on returning
to the foreground.
