# Mobile apps

Orbit's phone and tablet apps are native: SwiftUI on iOS and iPadOS
(`apps/ios`) and Jetpack Compose on Android (`apps/android`). They don't use
React Native, Flutter, Kotlin Multiplatform UI or a web view. Like T3's
mobile app they only work remotely: they pair with a computer's background
host (`orbitd`, see [HOST.md](HOST.md)) through the "Share this computer"
path in [REMOTE.md](REMOTE.md) and show that host's threads. Agents never run
on the phone.

This is milestone M0 of the mobile track (`docs/plans/t3-parity-full-prompt.md`).
It covers the shared core, the transport, the build, CI, and scaffold apps
that pair, connect and list threads. Later milestones add the real screens:
M1 pairing UI and hosts, M2 threads and timeline, M3 composer and voice,
M4 code surfaces, M5 push and the relay, M6 tablets and keyboards, and M7
the quality bar.

## Architecture

```
SwiftUI app ─┐                              ┌─ ws:// + Noise + device token ─▶ orbitd (shared)
             ├─ BoltFFI ─▶ orbit-mobile ─────┤
Compose app ─┘             (Rust)           └─ encrypted SQLite cache (on the device)
                            │
                            ├─ orbit-net   (client, pairing, ClientState; no engine, no GPUI)
                            └─ orbit-proto (the wire format, wincode)
```

* **One Rust core, `crates/orbit-mobile`.** Only Rust speaks the protocol.
  The wire format is `wincode` (`orbit-proto/src/codec.rs`) and is never
  reimplemented in Swift or Kotlin, so the apps can't drift from the
  desktop. The core uses `orbit-net` without its `engine` feature
  (`default-features = false`): no engine, no `orbit-core`, no GPUI
  (`cargo tree -p orbit-mobile -e normal` shows none of them).
* **BoltFFI.** The bindings come from [BoltFFI](https://boltffi.dev)
  (`#[data]` records, one `#[export]` class, `#[ffi_stream]` streams), chosen
  over UniFFI for speed: primitives and plain records cross as raw memory
  instead of being serialised into a buffer for every call, which matters
  for a timeline read a window at a time while rows stream in. The API is
  small and shaped like the UI. There is one class, `OrbitCore`, with
  command methods. It reports changes as diffs of a few records on five
  streams (`crates/orbit-mobile/src/events.rs`):

  | Stream | Item | Starts with |
  | --- | --- | --- |
  | `connectionUpdates()` | `ConnectionState` | the connection now |
  | `threadUpdates()` | `ThreadListDiff` of `ThreadRow`s | the whole list as a reset, when a host is selected |
  | `timelineUpdates()` | `TimelineDiff`s, whose rows the app reads by window | a reset of each open timeline |
  | `inboxUpdates()` | `InboxUpdate` (every unanswered request) | the Inbox now |
  | `notices()` | `Notice` (a failed action, to show briefly) | nothing |

  Swift reads each as an `AsyncStream`, Kotlin as a `Flow`. Each subscriber
  has its own buffer. One that falls so far behind its buffer fills gets the
  whole state again (a reset) in place of its next diff, never a gap. The
  protocol's hundred-odd types never cross the boundary.
* **Threads.** The core runs one Tokio worker thread. The apps read the
  streams on their own executor (the main actor, `viewModelScope`), so no
  callback ever runs on the core's thread. The blocking calls, `pair`,
  `ping` and `unpair_host`, run off the main thread.
* **Errors** reach Swift as a thrown `MobileError` and Kotlin as a
  `MobileError` exception: a `kind` (`Invalid`, `UnknownHost`, `Host`,
  `Storage`, `WrongThread`) and the `message` to show.

### What the core does (`crates/orbit-mobile/src/core.rs`)

| | |
| --- | --- |
| Pair | `pair(addressOrLink, code, deviceName, verify)`: an `orbit://pair?host=…&code=…&key=…` link (scanned or opened) or an address plus code. Both sides exchange nonces over the Noise handshake. The `verify` closure is told the six digits the host shows. Once the person at the host allows the device, the core gets its own 128-bit token and saves the host with its key pinned. |
| Hosts | `hosts()` (most recently connected first), `host_summaries()` (how each is reached, LAN or Tailscale, what waits there, the key's fingerprint), `rename_host`, `remove_host` (forgets it and its cache on this device), `unpair_host` (asks the host to forget this device too, then forgets it here), `add_host` (a token obtained elsewhere). |
| Connect | `connect(hostId)` replaces any other connection, so switching hosts is one call. The host's cached thread list is sent at once (`fromCache`), then the host's own list as a reset. |
| Reconnect | `orbit-net`'s client retries with back-off (250 ms doubling to 5 s) and resumes from the last event it applied. `reconnect_now()` skips the wait (pull to refresh, Retry). |
| Background | `suspend()` writes the cache and closes the connection, so nothing polls while the app is away. `resume()` reconnects. Both apps call these on scene and process lifecycle changes. |
| Ping | `ping()` returns the round trip in ms (`HostCommand::Ping`). |
| Thread list | `thread_list()` returns a snapshot; `threadUpdates()` sends diffs (only changed rows; a reset after a reconnect). Rows carry the section (needs you, working, pinned, active, snoozed, settled), the desktop's status glyph and label, unread state, pending requests and queued messages. Archived threads and side chats are left out. |
| Thread actions | `act(thread, action)` pins, settles, snoozes, archives or marks a thread and returns the action that undoes it, for an Undo snackbar. |
| Requests | `inbox()` and `inboxUpdates()`: every unanswered approval, question and plan across the host's threads, as a `RequestCard` with its buttons chosen and labelled by the core. `answer(thread, request, answer)` answers one inline or from the Inbox. |
| Markdown | `parse_markdown(text)` and `highlight(code, language)`: blocks and styled spans, code tokens, tables, math and diagram sources, parsed in Rust so both apps draw the same thing. |
| Timelines | `open_timeline(thread)` asks for the newest turns (`OpenThreadTail`) and `load_earlier` pages older ones. `timeline_rows(thread, start, count)` reads only the visible window. Changes arrive as row inserts and updates by index. A removal or an out-of-order insert becomes a reset, so stable ids and diff-applied snapshots mean the app never re-renders a whole thread (T3 #40791). |

### The encrypted cache (`crates/orbit-mobile/src/cache.rs`)

The core keeps one SQLite file (`orbit-cache.sqlite` in the app's private
folder) so the app starts on its last-known state with no connection. It
holds:

* the paired hosts, including their device tokens;
* per host, the last thread list and the last 8 opened timelines (their
  newest 300 rows each).

Every value is sealed with ChaCha20-Poly1305 under a 32-byte key. The row's
table and keys are the associated data, so a value can't be read without the
key or moved to another row. Only row keys are in the clear: random host
ids, the kind of value and thread ids. Changes are written at most every two
seconds, and at once on `suspend`, on a host switch and when the core is
dropped.

The key never touches the disk unprotected:

* **iOS:** a Keychain generic-password item, `AfterFirstUnlockThisDeviceOnly`.
  It isn't synced or restored to another device.
* **Android:** the key is wrapped with AES-GCM by a key that lives in the
  Android Keystore. Only the wrapped bytes are kept, in private preferences,
  and `allowBackup` is off.

A cache that doesn't open with the given key (a reinstall that lost its
Keychain item, say) is emptied rather than trusted.

Why not SQLCipher: it needs OpenSSL or CommonCrypto cross-built for every
mobile target. Sealing each value with a pure-Rust AEAD gives the same
property for this cache (nothing readable without the platform-held key)
with plain bundled SQLite.

### Transport

The apps use the same WebSocket listener and device tokens as a desktop that
pairs with a shared computer, and the same encrypted transport: WP10's Noise
XX layer (`crates/orbit-net/src/noise.rs`). The pairing link and QR code
carry the host's public key, which the core pins in the saved address
(`ws://ip:port/#key=…`). Every later connection refuses a computer that
answers with another key before sending the token, and the Hosts screen
says so ("answered with another key"). Pairing from a typed address learns
the key in the handshake; the six digits cover the handshake, so a
machine in the middle shows different digits.

## Building

Everything the apps need from Rust is built by one script:

```sh
scripts/mobile/build-core.sh ios       # boltffi pack apple: the Swift package
scripts/mobile/build-core.sh android   # boltffi pack android: .so per ABI + Kotlin
scripts/mobile/build-core.sh           # both (iOS only on macOS)
scripts/mobile/build-core.sh ios --debug   # unoptimised, faster to build
```

It runs the BoltFFI CLI (`boltffi pack apple`, `boltffi pack android`) from
`crates/orbit-mobile`, configured by `crates/orbit-mobile/boltffi.toml`, and
installs the CLI with `cargo install boltffi_cli` when it is missing (the
version matching the crate's `boltffi` runtime, pinned in the script). It
builds with the `mobile` Cargo profile: a release build with thin LTO whose
symbols stay for the app's own linker to strip. The outputs are generated
and git-ignored:

| Output | Where |
| --- | --- |
| The `OrbitCore` Swift package: `OrbitCore.xcframework` (device `aarch64-apple-ios`, simulator `aarch64-apple-ios-sim`), the C module (`FFI/`), the Swift bindings (`Sources/BoltFFI/OrbitMobileBoltFFI.swift`) and its `Package.swift` | `apps/ios/OrbitCore/` |
| `liborbit_mobile.so` per ABI (`arm64-v8a`, `x86_64`), with BoltFFI's JNI glue linked in | `apps/android/app/src/main/jniLibs/` |
| `dev/orbit/core/OrbitCore.kt` (the Kotlin bindings) | `apps/android/app/src/main/java/` |

### iOS

Needs macOS with Xcode 16 or later (the project uses folder-synchronised
groups) and `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`.

```sh
scripts/mobile/build-core.sh ios
cd apps/ios
xcodebuild -project Orbit.xcodeproj -scheme Orbit \
  -destination 'platform=iOS Simulator,name=iPhone 18 Pro' test
```

`apps/ios/OrbitCore` is the Swift package BoltFFI makes around the
XCFramework and the bindings (Swift 5 language mode, so the generated code
builds under any Swift 6 toolchain). `Orbit.xcodeproj` holds the app (Swift 6, SwiftUI, iOS 17+, the
Observation framework) and its XCTests. Open the project in Xcode to run it.

### Android

Needs JDK 17 or later, the Android SDK with platform `android-37.1` (Compose
needs it to compile), the NDK, and
`rustup target add aarch64-linux-android x86_64-linux-android`. Set
`ANDROID_HOME`, or `ANDROID_NDK_HOME` directly. BoltFFI finds the NDK's
compilers itself; cargo-ndk isn't needed.

```sh
cd apps/android
./gradlew :app:assembleDebug            # builds the Rust core first (boltffi)
./gradlew :app:testDebugUnitTest        # JVM tests
./gradlew :app:connectedDebugAndroidTest   # on a running emulator or device
```

Gradle's `buildRustCore` task runs `build-core.sh android` before every
build. When the core is already built, `-Porbit.skipCore=true` skips it (CI
does this). The app uses Kotlin and Jetpack Compose with Material 3 and
Material You dynamic colour. It has minSdk 29 and targets the latest stable
SDK (37).

## Trying it with a demo host

`crates/orbit-mobile/examples/demo_host.rs` runs a throwaway host: the engine
in process on a temporary folder, three threads, and sharing on. It allows
every pairing request, where a real host asks the person at it.

```sh
cargo run -p orbit-mobile --example demo_host -- --listen 0.0.0.0:7841
```

It prints the address, a code and an `orbit://pair` link. Type them into the
app, or let a debug build pair at launch:

```sh
# iOS Simulator (reaches this computer at 127.0.0.1)
xcrun simctl launch booted dev.orbit.mobile \
  -OrbitPairLink 'orbit://pair?host=ws%3A%2F%2F127.0.0.1%3A7841%2F&code=ABCD-EFGH'

# Android emulator (reaches this computer at 10.0.2.2)
adb shell am start -n dev.orbit.mobile/.MainActivity \
  -e pairLink "'orbit://pair?host=ws%3A%2F%2F10.0.2.2%3A7841%2F&code=ABCD-EFGH'"
```

Only use `--listen 0.0.0.0` on a network you trust. With a real computer,
turn sharing on in Orbit › Settings › Hosts › Share this computer.

## Tests

* **Rust, against a real host in process** (`crates/orbit-mobile/tests/host.rs`):
  the engine, its WebSocket server and the sharing listener `orbitd` runs.
  A phone pairs with a code and the matching digits, connects, receives the
  thread list as a reset and new threads as single-row diffs, reads a
  timeline window and its inserts, and pings. The next launch starts from
  the cache with the host gone. Another key finds an empty cache. Switching
  hosts replaces the list. Suspend closes the connection and resume brings it
  back. Removing the connected host disconnects. A wrong token says why.
* **Rust unit tests:** sealing, tamper and wrong-key handling and trimming
  of the cache, section rules, row flattening and address normalising.
* **iOS** (`apps/ios/OrbitTests`): the model applies diffs in display order.
  The core runs in the simulator, reads links and refuses bad input.
* **Android:** JVM tests of the list logic (`app/src/test`), and an
  instrumented smoke test (`app/src/androidTest`). The smoke test loads the
  core on the device and checks the Keystore-wrapped key round-trips.

CI (`.github/workflows/ci.yml`) runs two extra jobs. **Mobile (iOS)**, on
macOS, builds the core and runs the XCTests on the newest iPhone simulator.
**Mobile (Android)**, on Linux, builds the core with BoltFFI, runs the unit
tests and the build, then runs the smoke test on an emulator.

## Signing and store upload (not automated)

Nothing in the repository signs or uploads the apps. To ship them:

* **iOS:** set a development team and bundle id (now `dev.orbit.mobile`;
  see "Product decisions" in the plan) on the `Orbit` target. Then archive
  (`xcodebuild -scheme Orbit -configuration Release archive`), and export
  with an App Store Connect distribution profile through Xcode's Organizer or
  `xcodebuild -exportArchive`. Upload with Transporter or `altool`. Push
  notifications (M5) add an APNs key and the Push capability.
* **Android:** create an upload key
  (`keytool -genkeypair -keystore upload.jks …`) and add a `signingConfigs`
  block that reads it from environment variables outside the repository.
  Then build an App Bundle (`./gradlew :app:bundleRelease`) and upload it to
  Play Console with Play App Signing on.

## Push and the relay

Push needs a server that holds APNs and FCM credentials, and Orbit has no
accounts. M5 adds `crates/orbit-relay`, a self-hostable relay that forwards
end-to-end encrypted payloads, plus UnifiedPush on Android. It is documented
in `docs/RELAY.md` when it lands. M0 has no push: the apps reconnect on
returning to the foreground.
