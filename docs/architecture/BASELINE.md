# whatsappRust performance and architecture baseline

Measured 2026-12-16 on this machine against commit
`1926cd8dfcf3c35707b6bdf7444ef3ffec6fb7a2` (upstream ZapFast v0.22.1+3,
with the identity-only fork changes on `feature/whatsapp-rust-identity`
not yet committed at measurement time; they do not touch messaging,
rendering or storage code paths beyond names).

- OS/kernel: Linux 7.3.8-arch1-1, Wayland (KDE Plasma/KWin), XDG session
- CPU: 13th Gen Intel Core i5-1334U
- Build: `cargo build --release --locked --features demo`
  (local workaround only: `LIBCLANG_PATH` from a pip `libclang` wheel and
  `BINDGEN_EXTRA_CLANG_ARGS=-I/usr/lib/gcc/x86_64-pc-linux-gnu/16/include`,
  because this Arch system has no `clang`/`libclang` package installed;
  no source, dependency or lockfile change was needed for the build itself)
- Binary: `whatsappRust 0.22.1`, stripped x86-64 ELF, **88,185,280 bytes**
  (84.1 MiB), dynamically linked.

All measurements used the offline `demo` feature (synthetic data only)
with `HOME`/`XDG_CONFIG_HOME`/`XDG_DATA_HOME`/`XDG_CACHE_HOME`/
`XDG_STATE_HOME` redirected to a throwaway tree. The real user profile
and any real ZapFast data were not read or modified. Numbers below are
this machine only and are not upstream's published figures
(`docs/_reference/benchmarks.md`, measured on the maintainer's hardware).

## Measured

| Metric | Method | Result |
|---|---|---|
| Startup to first-frame screenshot exit | `--demo-shot <png> --demo-shot-delay 0`, wall clock, 2 runs | **0.22 s** both runs |
| Demo window exit with 5 s shot delay | `--demo-shot-delay 5000` | 5.13 s / 5.14 s (delay-dominated, sanity check) |
| Idle memory (demo window, ~4 s in) | `/proc/<pid>/smaps_rollup` sampled while window open | **PSS 132,169-132,524 kB (~129 MiB)**, RSS ~145 MiB |
| Peak RSS (demo-shot runs) | `getrusage(RUSAGE_CHILDREN).ru_maxrss` | 156.2 MiB |
| Peak RSS (tour capture) | same, after tour-frames run | 202.4 MiB |
| Scripted tour rendering | `--demo-tour --demo-tour-frames <dir> --demo-fps 30` (launch script, 41 s) | **1,230 frames in 42.84 s wall = 34.8 ms/frame**, including PNG encode+write on a virtual clock (not a live vsync frame time) |

Cold vs warm `demo-shot` runs were indistinguishable (page cache was
already warm after the build). No linked account, real archive, network
sync, media download or call was exercised: those paths are **unmeasured**
here. Minimized/background CPU and long-soak memory were not measured
(no reliable Wayland minimize automation in this environment); the app
is event-driven by design (below), so idle CPU should be near zero but
that is a source observation, not a measurement.

## Source-observed architecture (not measured)

- One Rust package; egui/eframe 0.38 (glow/OpenGL) from `crmne` forks;
  `whatsapp-rust` (oxidezap, pinned rev) provides the WhatsApp protocol;
  this repo never reimplements protocol or media crypto.
- UI thread draws views and pushes `model::Action`s; `src/app.rs` applies
  them after the frame. Each account owns a `Backend` (tokio runtime,
  2 worker threads) on its own thread; UI<->runtime traffic is only
  `Command`/`Event` channels, and events wake the window via a `Waker`
  (`request_repaint`). Repaints are event-driven; the headless
  (window-closed) loop sleeps until the next clock deadline (<=30 s) or
  a wake. Nothing busy-spins by design.
- Archive: SQLCipher-encrypted SQLite (key in OS keyring), raw protobuf
  retained per message; history/event batches commit once per chunk.
  Writes are batched (`Archive::begin_batch`, savepoint nesting).
- Media: 64 MiB automatic download limit (manual plays/downloads are
  unlimited), size-scaled deadlines; image cache budget 48 MiB decoded
  pixels with LRU eviction; `reduce_texture_memory = true`; animation
  decoding off-thread (poster only while paused); video decoded
  in-process (`mp4`+`openh264`), one texture per player.
- Calls: library VoIP (signalling/relay/codecs), own AEC3 echo chain
  (sonora) at 16 kHz, camera via linuxvideo (Linux) / nokhwa elsewhere.
- Privacy: no telemetry or hosted backend in the client; this fork adds
  no AI/automation/cloud features and disables self-updating
  (`src/identity.rs`, `UPDATES_ENABLED = false`).

## Unverified / not covered

- Real linked-account behaviour, WhatsApp sync/download throughput,
  call audio/video quality and latency, Windows/macOS behaviour.
- Frame pacing under vsync on this compositor (tour capture above is
  offscreen PNG throughput, not presentation latency).
- Upstream's published 200 MB/1 s class figures were **not** reproduced
  or reused; treat this file as a local pre-optimization reference only.

## Reproduce

```sh
cargo build --release --locked --features demo
HOME=<tmp> XDG_CONFIG_HOME=<tmp> XDG_DATA_HOME=<tmp> XDG_CACHE_HOME=<tmp> \
XDG_STATE_HOME=<tmp> ./target/release/whatsappRust --demo-shot /tmp/shot.png --demo-shot-delay 0
./target/release/whatsappRust --demo-tour --demo-tour-frames <dir> --demo-fps 30
```

Keep the real `WAYLAND_DISPLAY`/`XDG_RUNTIME_DIR` from the session:
overriding `XDG_RUNTIME_DIR` breaks the Wayland connection
(`NoCompositor`), as observed during measurement.
