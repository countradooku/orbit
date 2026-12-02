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
Android) over three tabs on the system tab bar (`lib.rs`):

| Screen | What it does |
| --- | --- |
| Pairing | An `orbit://pair` link (the host's QR code scanned with the system camera opens the app on the filled form; a pasted link fills its code too) or an address and code. While the person at the host allows the phone, the six digits to compare. A wrong code or an unreachable host says what to do. |
| **Inbox** (home, `inbox.rs`) | Every unanswered approval, question and plan across the host's threads, oldest first, answered in place; the waiting count is the tab's badge. |
| Threads (`threads.rs`) | Sections with counts (needs you, working, pinned, active, snoozed, settled), search, All / Needs you / Unread and per-project filters, unread dots and the desktop's status colours. A long press or "More" offers pin, settle / wake, snooze, archive and mark read / unread, each with a five-second Undo. |
| Thread (`thread.rs`) | The timeline as a virtualized list keyed by row id: Markdown with highlighted code, tables and math (NSH's `TextView`, parsed in Rust), tool rows with command, exit code and output, folded reasoning, subagent and plan cards, inline request cards, the turn-end footer, retry folds with their reason, and "Load earlier turns". Opening a thread marks it read. |
| Computers (`hosts.rs`) | Each paired computer: what waits there, how it is reached (local network, Tailscale, this device, internet), its key's fingerprint, and for the current one the connection's problem with the fix. Switch, reconnect, forget on this phone, or remove from both (the host forgets the phone too); "Pair another computer". |

A strip under the title says when the host isn't connected and what to do.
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
  and addresses.
* **The app, headless** (`apps/mobile/tests/app.rs`, NSH's
  `nsh_testing::Headless`: the real engine without a window): the screens
  against a real host in process whose agents the test plays. Pairing by
  link shows the same six digits as the host and lands on the Inbox, with
  the threads and the computer a tab away; a wrong code says what a code
  looks like; an `orbit://pair` link that opens the app fills the form; the
  Inbox answers a command approval and the agent gets it; pinning a thread
  moves it and Undo puts it back; a thread opens its timeline and goes back;
  search narrows the list; forgetting the only computer returns to pairing.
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

## Push and the relay

Push needs a server that holds APNs and FCM credentials, and Orbit has no
accounts. M5 adds `crates/orbit-relay`, a self-hostable relay that forwards
end-to-end encrypted payloads, plus UnifiedPush on Android. It is documented
in `docs/RELAY.md` when it lands. Until then the app reconnects on returning
to the foreground.
