# Benchmarks

All numbers from one Windows 11 machine (32 logical cores), release builds.
Reproduce with `cargo run -p orbit-bench --release` and
`scripts/measure-desktop.ps1`.

## Desktop app (whole process tree, median of 5 runs)

Measured 2026-11-25 on main `25e3dc2`, back to back on an otherwise idle machine:
`scripts/measure-desktop.ps1 -Runs 5`. Orbit opened a seeded data folder
(`cargo run -p orbit-core --example seed`); T3 Code opened its own data.
"Window up" is from process start to a titled main window; idle CPU is the
whole tree over 10 s after an 8 s settle, as a share of one core.

| App | Window up | Processes | Working set | Private | Idle CPU | Executable |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Orbit (GPUI Fast)** | 260 ms | 1 | 77 MB | 105 MB | 0.00 % | 43.0 MB |
| Orbit (upstream GPUI) | 232 ms | 1 | 75 MB | 95 MB | 1.56 % | 39.8 MB |
| T3 Code (Electron) | 461 ms | 7 | 1,035 MB | 904 MB | 7.66 % | 234.5 MB |

Against T3 Code, Orbit on GPUI Fast uses 13× less working set, 9× less
private memory, one process instead of seven, a fifth of the disk, and no
measurable CPU at idle; its window is up in 56 % of the time.

GPUI Fast against upstream GPUI: Fast is the one that truly idles (0.00 %
against 1.56 %: upstream keeps redrawing), at the cost of 28 ms more to the
first window and about 10 MB more private memory (its composition surfaces).
T3 Code's idle CPU varies between runs (2.34 % in an earlier session).

### With the background host

Since the engine moved into `orbitd --local` (see [HOST.md](HOST.md)),
measured 2026-11-25 with `-Runs 5` on the same machine, both on one build:

| Engine | Window up | Processes | Working set | Private | Idle CPU |
| --- | ---: | ---: | ---: | ---: | ---: |
| Background host (default) | 238 ms | 2 | 92.8 MB (host 20.3) | 121.5 MB (host 27.6) | 0.00 % |
| In-process (`--in-process`) | 245 ms | 1 | 79.1 MB | 104.1 MB | 0.00 % |

A call from the window to the host takes 30.5 µs p50 over the named pipe
(35 µs over loopback WebSockets, 0.4 µs in-process).

## Engine, protocol, storage, network (`orbit-bench`)

Median of three runs on 2026-11-25, release builds, on the same machine and
day. "Baseline" is main at `da03e0a`, before the feature packages landed;
"Regressed" is `25e3dc2`, after they landed; "Fixed" is `971ff89`, the
regression fixed while still on bitcode; "Now" is the switch to wincode.

| Benchmark | Baseline | Regressed | Fixed (bitcode) | Now (wincode) |
| --- | ---: | ---: | ---: | ---: |
| Link: one streamed token (host → client) | 0.50 M/s | 0.20 M/s | 5.4 M/s | **10.4 M/s** |
| Link: streamed tokens, 512 per frame | 36.6 M/s, 7.3 B/delta | 24.2 M/s, 7.8 B/delta | 35 M/s, 6.7 B/delta | 29 M/s, 8.0 B/delta |
| Link: `Done` reply encode+decode | 4.2 µs | 13.7 µs | 14 ns | 14 ns |
| Engine streaming to UI feed | 2.41 M deltas/s | 2.18 M deltas/s | 2.98 M deltas/s | 2.93 M deltas/s |
| UI state apply | 17 M deltas/s | 17.2 M deltas/s | 21.5 M deltas/s | 21.5 M deltas/s |
| Cold start with 1,000 threads | 8.4 ms | 9.6 ms | 9.6 ms | **5.0 ms** |
| Open a 3,000-item thread | 2.5 ms | 2.9 ms | 2.8 ms | **0.95 ms** |
| In-process command round trip | 0.40 µs p50 | 0.40 µs p50 | 0.40 µs p50 | 0.40 µs p50, 1.1 µs p99 |
| WebSocket round trip (loopback) | 74 µs p50, 161 µs p99 | 107 µs p50, 199 µs p99 | 47 µs p50, 91 µs p99 | **41 µs p50, 80 µs p99** |
| WebSocket streaming | 2.59 M deltas/s | 2.58 M deltas/s | 4.38 M deltas/s | 4.1 M deltas/s |

The switch to wincode (schema 5, protocol 9) halves cold start and makes
opening a thread three times faster: every log record decodes in tens of
nanoseconds instead of microseconds. Streamed tokens travel in runs that
name their thread and item once (`orbit_proto::link::DeltaRun`); otherwise
the ids' varints would cost 18 bytes per token. Data folders from schemas 1
to 4 are read through bitcode and rewritten once (`legacy.rs`).

What the regression was, and the fix:

- **bitcode's per-message cost grows with the type, not the value.** It keeps
  a column per field of every variant and visits all of them on each encode
  and decode. As `Event`, `Command` and `Reply` grew, a one-byte
  `Reply::Done` came to cost 13.7 µs. The link now frames its hot messages
  apart (`orbit_proto::link`): runs of streamed tokens as a small
  `WireDelta` type, and `Done` replies as five bytes. Everything else is still
  a `ServerMsg`, through codecs reused per connection; the server used to
  rebuild them for every reply.
- **Events were 392 bytes.** Every streamed token is moved as an `Event`.
  Its large payloads are now boxed (72 bytes); `Box<T>` encodes exactly like
  `T`, so logs and the wire are unchanged.
- **Two clock reads per token.** The status engine's liveness stamp read
  `Instant::now()` and the wall clock for every delta. The engine now reads
  the clock once per burst of agent events.

Two ordering bugs surfaced while fixing this, and are fixed with tests:

- The server could send a reply before the events its command caused. It now
  sends the queued events first.
- A remote client resolved replies before its consumer had applied the
  events ahead of them. With `RemoteClient::order_replies` (the app and the
  CLI turn it on), a reply resolves only after those events are applied.

### After the T3 parity work (Linux)

Measured 2026-12-01 on one Linux machine, release builds, median of three
runs each: `4e3180e`, before the parity work (log schema 5, protocol 14),
against `dfc9569`, after it (schema 6, protocol 19). Numbers from this
machine are not comparable with the Windows table above; the two columns
are.

| Benchmark | Before | After |
| --- | ---: | ---: |
| Link: one streamed token | 9.21 M/s | 9.27 M/s |
| Link: streamed tokens, 512 per frame | 31.2 M/s | 31.0 M/s |
| Link: `Done` reply encode+decode | 13.6 ns | 13.5 ns |
| Engine streaming to UI feed | 2.28 M deltas/s | 2.40 M deltas/s |
| UI state apply | 23.6 M deltas/s | 22.3 M deltas/s |
| Cold start with 1,000 threads | 0.31 ms | 0.31 ms |
| Open a 3,000-item thread | 0.40 ms (0.38–0.63) | 0.44 ms (0.36–0.61) |
| In-process command round trip p50 | 0.80 µs | 0.81 µs |
| WebSocket round trip p50 | 22.6 µs | 22.6 µs |
| Unix socket round trip p50 | 18.2 µs | 18.4 µs |
| Unix socket streaming | 4.81 M deltas/s | 4.94 M deltas/s |

Everything is within a few percent. Opening the 3,000-item thread swings
between about 0.36 and 0.63 ms from run to run at both commits, so its row
gives the range: three runs before, twelve after.

### Long threads: history paging (Linux)

Measured 2026-12-01 on the Linux machine above (AMD Ryzen 9 7950X), release
build of `orbit-bench`, six runs while other builds ran on the machine (the
range is given). The thread has 13,000 items in 3,250 turns (your message,
two commands and a reply each; 6.2 MB on disk), opened through the
background host's socket as the app opens it, from disk each time.

| Measure | Result |
| --- | ---: |
| Open it whole (`OpenThread`, what the app did before paging): 13,000 items, 6.1 MB on the wire | 11–34 ms |
| Open its newest page (`OpenThreadTail`): 40 items (ten of your turns), 19 KB on the wire | 3.8–7.9 ms |
| Load earlier turns, one page (`ReadEarlier`) | 0.20–0.75 ms |
| Load every earlier turn (find in thread, Copy as Markdown) | 7–14 ms |

Most of what is left of the newest page's time is the host reading the
whole log into memory (it keeps the open thread's items to append to and
compact); a page is then cut from it backwards by item. In the app (debug
build, `ORBIT_TIMELINE_PERF=<file>`), laying out the rows of the newest page
takes 5 ms; laying out all 13,000 items, which opening did before, takes
674 ms. Reproduce the app numbers with
`cargo run -p orbit-core --example seed_long -- <data copy>`, then
`ORBIT_DATA=<data copy> ORBIT_DEBUG_ROUTE=latest ORBIT_TIMELINE_PERF=<log>`
(and `ORBIT_DEBUG_THREAD=find:Round` to read every turn).

## Review sheet (release build, 165 Hz display)

Reproduce: `cargo run -p orbit-core --example seed_review -- <data> <work> --big`, then start Orbit with `ORBIT_DATA=<data>` and `ORBIT_REVIEW_PERF=<log>`, open "Stream the parser" and press Ctrl+R. The log gets load times and frame-time percentiles per 300 frames.

| Measure (802 files, 49,609 changed lines, Rust highlighting on) | Result |
| --- | ---: |
| Fetch (one `git diff`) and parse, off the UI thread | 290 ms |
| Show (tree, diff state, markers) | 2.7 ms |
| Idle frame | p50 6.1 ms (vsync) |
| Wheel scrolling, 120 per 16 ms, 18 s | p50 6.1–9.8 ms, p99 ≤ 13.6 ms, 0 frames over 18 ms |
| Fling, 360 per 10 ms | p50 6.6–8.5 ms, p95 24 ms, 88 of 600 frames over 18 ms |

## Voice (dictation)

Measured 2026-11-26 on `agent/voice` against its base `6e619ba`, release
builds, CPU only (AMD Ryzen 9 7950X); details and method in
[research/voice.md](research/voice.md).

| Cost | Without voice | With voice |
| --- | ---: | ---: |
| `orbit-desktop.exe` | 52.8 MB | 56.5 MB (+3.7 MB, +7 %) |
| Idle working set / private (median of 3, 10 s after an 8 s settle) | 71.3 / 98.9 MB | 71.2 / 94.6 MB |
| Idle threads / CPU | 50 / 0.00 % | 50 / 0.00 % |
| Clean release build of `orbit-voice` alone | | 66 s |

Idle is unchanged by design: no audio stream, model or thread exists until
dictation starts, and the model unloads after the idle timeout.

Whisper on candle, 8 threads, synthesized speech; "release to text" is the
final pass over the last window (Whisper's full 30-second context):

| Model | Load | Release to text, 4.5 s / 28.5 s of speech | Live preview, 4.5 s | Peak memory while decoding | WER (short / long / code terms) |
| --- | ---: | ---: | ---: | ---: | --- |
| **base.en q8_0** (default) | 60–140 ms | **461 ms / 838 ms** | 98 ms | 220 MB | 8.3 / 2.7 / 30.4 % |
| base.en q8_0 + vocabulary prompt | | 485 ms (terms clip) | | 219 MB | code terms 17.4 % |
| tiny.en q8_0 | 82 ms | 319 ms / 477 ms | 78 ms | 132 MB | 8.3 / 4.1 / 30.4 % |
| base.en f32 | 306 ms | 649 ms / 1,559 ms | 221 ms | 416 MB | 8.3 / 4.1 / 30.4 % |
| base.en q4_0 | 98 ms | 738 ms / 1,127 ms | 148 ms | 141 MB | 8.3 / 4.1 / 30.4 % |

A whole session on the worker (real-model test, base.en): 619 ms from
release to the final text, 11 live previews, every word right.

## Mobile

Measured on 2026-12-02 on an Apple M5 Pro (macOS), release build, with
`apps/mobile/tests/bench.rs`: the app headless (NSH's real engine and
layout, no window) against a real host in process with 1,000 threads, one
of them 3,000 items long. Reproduce with
`cd apps/mobile && cargo test --release --test bench -- --ignored --nocapture`.

| Budget | Target | Measured |
| --- | --- | --- |
| Cold start to a cached thread list (1,000 threads) | < 1 s on a mid-range device | **4.6 ms** to the list (2.2 ms to the Inbox), from the encrypted cache, before any connection |
| Open a 3,000-item thread | no freeze (T3 #10847) | **5.3 ms**; 46 rows made (the list is virtualized) |
| Scroll a 3,000-item thread | 60 fps | 2,400 driver frames of 10 pt: mean 15.6 ms of wall time per frame, p95 25 ms, worst 47 ms (see below) |
| Memory with the long thread open | < 150 MB | 53 MB for the whole test process (the host's engine included); 42 MB with the list only |
| 200k-line diff | < 150 MB | 12 bytes of index per row beside the patch, never a view per line (`review.rs`, `a_large_diff_keeps_one_small_index_entry_per_row`): about 2.4 MB of index for 200k lines |

The headless driver paces scrolling at display frames (it waits up to a
frame for the app's batch), so its per-frame wall time is an upper bound on
the app's work, not a frame rate; the frames over 16.7 ms are where a
step's batch arrived late. The frame rate itself comes from
`nsh test App.test.tsx --target ios --fps` (or `--target android`) on a
simulator or device, which logs the performance monitor's frame rate, CPU
and memory once a second; that run has not been recorded here yet. On the iPhone 18 Pro simulator the app was
driven by hand against `demo_host` (pairing by link, the Inbox, Threads,
a thread with Markdown, code and a table, More › Diagnostics, light and
dark) with no visible stutter.
