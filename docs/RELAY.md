# The push relay (`orbit-relay`)

Push notifications need a server that holds Apple's APNs key or Firebase's
credentials. Orbit has no accounts and runs nothing in anyone's cloud, so that
server is yours: `orbit-relay`, one small binary (or a Docker image) and a TOML
file. It never sees what your agents do. Every payload is sealed on the host
for one device and opened only on that device.

Android phones on UnifiedPush (ntfy or another distributor) need no relay at
all: the host posts to the phone's endpoint itself.

## What it does

* **Forwards pushes.** A host that turned on *Publish agent activity* sends it
  sealed notices; the relay forwards them to APNs (HTTP/2 with a provider
  token), FCM (HTTP v1 with a service account) or a UnifiedPush endpoint.
* **Holds deliveries for an offline host.** Drop boxes take webhook deliveries
  from forges (GitHub, GitLab, Linear) and the sealed answers a phone sends from
  a notification's buttons. The host long-polls its inbox and acknowledges what
  it handled. With a relay set up, the host opens a webhook box for each
  automation's webhook (its id is a hash of the hook's token, so the relay
  never learns the hook's own address); the automation editor shows the box's
  address beside the direct one. Each held delivery reaches its automation as
  if it had come to `/hooks/<token>`. Deliveries are kept for 7 days (`hold_days`), at most 500 per
  host (`max_held`).
* **Carries guest links.** A host keeps connections waiting on a link id; a
  guest that connects to the same id is joined to one of them byte for byte
  (`Upgrade: orbit-tunnel`). The traffic inside is the guest link's own
  encryption; the relay only pipes it.

## Privacy

| The relay sees | It never sees |
|---|---|
| Your host's token digest (it keeps only SHA-256) | Thread titles, prompts, commands, answers |
| Each device's push token or UnifiedPush endpoint | The sealing keys |
| Sealed blobs, their sizes, collapse ids (`a<thread>.<request>`, `l<thread>`) and timing | Which button you pressed |
| Webhook bodies (they arrive from the forge as they are) | |

Sealing: each phone makes a random 32-byte key per host and gives it to the
host over the paired connection (`PushCommand::Register`). Each direction has
its own key derived with HKDF-SHA256; blobs are ChaCha20-Poly1305 with a random
nonce and the device id as additional data (`orbit_relay::seal`). A notice
sealed for one phone does not open on another, and a notice can't be replayed
back as an answer. Answers expire after 10 minutes and are acted on once (the
host remembers their nonces).

Apple's and Google's servers see the same as the relay: the placeholder text
("An agent needs your attention") and the blob. iOS's Notification Service
Extension replaces the placeholder with the real text on the phone.

The relay records nothing about deliveries beyond what it holds for an offline
host. It sends no telemetry.

## Running it

```sh
# Build (or use the Dockerfile below).
cargo build --release -p orbit-relay --features server

# A token for each computer that publishes; the relay keeps only the digest.
orbit-relay new-token --name "studio mac"
```

`relay.toml`:

```toml
listen = "0.0.0.0:8790"
data = "/var/lib/orbit-relay"

[[hosts]]
name = "studio mac"
token_sha256 = "…the digest new-token printed…"

# iPhone and iPad (optional): an APNs key from developer.apple.com.
[apns]
team_id = "ABCDE12345"
key_id = "KEY1234567"
key_file = "/etc/orbit-relay/AuthKey_KEY1234567.p8"

# Android through Firebase (optional): a service account's JSON key.
[fcm]
service_account_file = "/etc/orbit-relay/firebase.json"
```

```sh
orbit-relay serve --config relay.toml
```

Environment instead of a file (containers): `ORBIT_RELAY_LISTEN`,
`ORBIT_RELAY_DATA`, `ORBIT_RELAY_HOST_TOKENS` (comma-separated digests),
`ORBIT_RELAY_APNS_KEY` (the `.p8` text, with an `[apns]` section for the ids)
and `ORBIT_RELAY_FCM_SERVICE_ACCOUNT` (the JSON text). `ORBIT_RELAY_CONFIG`
names the file.

### Docker

```sh
docker build -f crates/orbit-relay/Dockerfile -t orbit-relay .
docker run -d --name orbit-relay -p 8790:8790 -v orbit-relay:/data \
  -v "$PWD/relay.toml:/etc/orbit-relay/relay.toml:ro" orbit-relay
```

### TLS

The relay speaks plain HTTP/1.1; put TLS in front of it. With Caddy:

```
relay.example.com {
    reverse_proxy 127.0.0.1:8790
}
```

A Tailscale Funnel works too. Hosts refuse a relay address that is not
`https://` (loopback excepted, for testing).

## Connecting a computer

Settings › Hosts › **Notifications on your phone**: turn on *Publish agent
activity*, enter the relay's address and paste the token `new-token` printed.
Paired phones that allow notifications for this computer appear under
*Phones*, with what last happened; *Send a test notification* checks the whole
path. *Stop* forgets a phone's registration; removing a paired device does too.

## API

Hosts authenticate with `Authorization: Bearer <token>`. Box and link ids are
capabilities (16 to 128 URL-safe characters).

| Method and path | Who | What |
|---|---|---|
| `GET /v1/health` | anyone | `{ok, version, services}` |
| `POST /v1/push` | host | forwards `{to, kind, blob, collapse, ttl_s, urgent}`; answers `{ok, gone, error}` (`gone`: the token is dead, the host forgets it) |
| `PUT /v1/boxes/{id}` | host | opens a drop box `{kind: webhook or device, label}` |
| `DELETE /v1/boxes/{id}` | host | closes it, dropping what it holds |
| `POST /v1/drop/{id}` | anyone with the id | holds the body (up to 1 MiB) and the identifying headers (`X-GitHub-*`, signatures, content type); `503` with `Retry-After` when the host's queue is full |
| `GET /v1/inbox?wait=25&kind=device` | host | what its boxes hold, waiting up to `wait` seconds (55 at most) for something |
| `POST /v1/inbox/ack` | host | `{ids}`: forgets delivered items |
| `GET /v1/tunnel/{id}` | host (`?role=host`) or guest | `Upgrade: orbit-tunnel`; joins a waiting host connection to a guest |

Push kinds: `alert` (APNs `alert` with `mutable-content`, FCM data message),
`live` / `live_end` (APNs `liveactivity` to the activity's token), `live_start`
(APNs push-to-start, iOS 17.2+), `background` (silent; glances for widgets).

## What the host sends

`orbit_net::push::Watcher` turns the engine's events into notices
(`orbit_relay::payload`):

* **Alerts:** a turn finished (its answer's first paragraph and the files it
  changed), failed, or stopped; an agent asks to run something, change a file
  or use a tool (Allow / Deny), has a question (its options as buttons, four at
  most) or waits for input (Reply). Each phone picks which kinds it wants.
* **Live Activity states** for running turns: the title, the step it is on, the
  queued count and when it started (the phone counts the time itself). A phase
  change goes at once; a new step at most every 15 seconds.
* **Glances** for widgets: requests waiting, agents working, the threads that
  need you first, each account's tightest usage limit. Sent when they change,
  at most once a minute unless more requests wait.

Answers from a notification's buttons come back through the phone's drop box;
the host opens each with that phone's key and resolves the request as
*Notification · <phone>*, under the same guard rules as chat bots (an approval
the guard keeps for the app is refused).

## The mobile side

The NSH app links `orbit-relay`'s library directly: it makes the key
(`PushKey::generate`), registers with each host, opens notices that reach the
app (`Notice::open`) and seals answers (`render::respond`). Where the
operating system runs code outside the app, a thin shim calls the same Rust
through `orbit-push-shim` (C functions in `include/orbit_push.h`, JNI for
Android) and holds no logic of its own:

| Shim | Platform | Why it can't be the NSH app | File |
|---|---|---|---|
| Notification Service Extension | iOS | a separate extension target opens the payload before it shows | `apps/mobile/native/ios/NotificationService/` |
| Widgets and the Live Activity | iOS | WidgetKit and ActivityKit views run in the widget extension | `apps/mobile/native/ios/OrbitWidgets/` |
| App Intents (Open Thread, Approve) | iOS | Shortcuts and widgets call intents in the extension | `apps/mobile/native/ios/OrbitWidgets/` |
| Categories and button handling | iOS | shared by the extensions and the app's notification delegate | `apps/mobile/native/ios/OrbitPushKit/` |
| UnifiedPush and FCM services | Android | the distributor or Firebase starts a service of its own | `apps/mobile/native/android/push/` |
| Button receiver | Android | a notification's action is a broadcast | `apps/mobile/native/android/push/` |
| Glance widget | Android | app widgets are `AppWidgetProvider`s | `apps/mobile/native/android/push/` |

Buttons that answer an agent ask for Face ID, the fingerprint or the PIN first
(`.authenticationRequired` on iOS, `setAuthenticationRequired` on Android 12+).
Keys live in the keychain (iOS, shared with the extensions through an access
group) and in an Android Keystore-wrapped store.

## Tests

* `crates/orbit-relay/tests/relay.rs`: the server against local stand-ins for
  APNs (HTTP/2; the ES256 provider token is verified), Google's token endpoint
  and FCM, and a UnifiedPush server; drop boxes with a long poll a delivery
  wakes, kinds, full queues, acks and a restart; guest links.
* `crates/orbit-relay/src/*`: sealing (wrong key, device or direction, every
  flipped bit), payload sizes, answers' age, `relay.toml`.
* `crates/orbit-net/src/push/tests.rs`: the watcher (turns, requests, questions,
  failures, glances and limits, throttling), what each phone gets, and the
  publisher end to end with a real engine and an in-process relay: a sealed
  test alert reaches a UnifiedPush endpoint, a phone's answer comes back through
  its mailbox, a replay and a forged answer are ignored; and a webhook delivery
  the relay held while no host polled reaches its automation once the host is
  back (`the_relay_holds_webhook_deliveries_until_the_host_hands_them_to_the_automation`).
* `crates/orbit-push-shim`: the C functions open and answer.
* The Swift shims typecheck against the iOS 17 simulator SDK. The Kotlin shims
  are not built here (no Android SDK in CI yet).

## Not done yet

* The NSH app (`apps/mobile`) doesn't yet register with hosts, store keys for
  the shims or forward notification responses to `OrbitNotificationActions`;
  the extension targets aren't wired into `nsh package` yet.
* Guest links reach the relay's tunnel, but the host side that keeps
  connections waiting is the sharing package's.
