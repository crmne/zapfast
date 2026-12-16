# whatsappRust performance audit

Investigation only. No optimizations were applied while producing this
report; every proposal below needs its own measured before/after.

- Date: 2026-12-16
- Tree: `feature/chat-themes` commit `a49f858` (identity + About +
  chat-theme commits on top of upstream ZapFast `1926cd8`, v0.22.1+3)
- Machine: Intel i5-1334U (12 threads), Iris Xe iGPU, Linux
  7.3.8-arch1-1, KDE Plasma/KWin Wayland session
- Build: `cargo build --release --locked --features demo` (thin LTO,
  `codegen-units = 1`, `strip = true`, `panic = "abort"`), with the
  local-only libclang workaround documented in
  `docs/architecture/BASELINE.md`
- Data: synthetic demo conversations only, isolated HOME/XDG dirs.
  No real chats, credentials, archives or network accounts were used.

## Tools: available vs missing

| Tool | State |
|---|---|
| `/proc/<pid>/smaps_rollup`, `stat`, `status`, `io` | available, used |
| `getrusage(RUSAGE_CHILDREN)` maxrss | available, used |
| `systemd-cgtop` | present, but the demo process is not in its own cgroup; not used for attribution |
| `nvidia-smi` | present, no NVIDIA GPU/driver in this machine (Intel Iris Xe) — unusable |
| Intel GPU freq | `/sys/class/drm/card1/gt_cur_freq_mhz` readable (coarse only) |
| `perf` | **missing** (`perf_event_paranoid = 2` anyway) |
| `pidstat`, `heaptrack`, `valgrind`/Massif, `intel_gpu_top`, `smem` | **missing** |

Consequence: no function-level hotspot profile, allocation profile or
GPU-utilization percentage could be produced in this environment.
Anywhere this report says "unmeasured", that is why. Nothing below
invents those numbers.

## Baseline verification (is `docs/architecture/BASELINE.md` reproducible?)

The earlier baseline was measured on the identity-only tree
(functionally unmodified ZapFast). Re-running its exact methods on the
current tree:

| Metric | Baseline (2026-12-16, identity tree) | This audit (chat-themes tree) | Verdict |
|---|---|---|---|
| Binary size | 88,185,280 B | 88,397,248 B (+0.24%) | reproducible; growth is the About/chat-theme code |
| Warm startup (`--demo-shot-delay 0`) | 0.22 s ×2 | 0.238 s, 0.229 s | reproducible |
| First (cold) startup | not separated | 1.27 s first run, then warm | new detail, see F6 |
| Tour capture fps30 | 1,230 frames / 42.84 s (34.8 ms/frame) | 1,230 frames / 42.85 s (34.84 ms/frame) | **exactly reproducible** |
| Tour peak RSS | 202.4 MiB | 202.5 MiB | reproducible |
| Idle memory | PSS 132.5 MB, RSS ~145 MiB | RSS 149.7–151.0 MiB stable; PSS 103–122 MB | RSS reproducible (+~4%); PSS is noisy (see Memory) |

Verdict: the baseline is reproducible. Current features show no
measurable regression at this granularity.

## Measured states

### Cold / warm startup (release, demo shot at delay 0)
1.27 s (first run of the freshly linked binary), then 0.238 s /
0.229 s. The first-run delta tracks OS page-cache population and
first Mesa shader-cache compilation into the isolated
`XDG_CACHE_HOME` (6.8 MB created), not steady-state app init.

### Visible window, idle conversation (90 s, sampled every 5–30 s)
RSS was flat at 149.7 → 151.0 MiB and private-dirty at
38.5 → 39.1 MB over 90 s: **no retained-growth trend** in this window.
CPU per interval (one core = 100%):
t=5–15 s: 0.1%; t=15–30 s: 13.1% with +1,942 voluntary context
switches; t=30–60 s: 1.1%; t=60–90 s: 0.0% (zero voluntary switches,
zero CPU time in the last 30 s).

The t≈30 s burst is **contaminated and excluded from idle claims**:
at 07:00:09 local a Brave Browser profile was created inside the
isolated HOME (786 MB over the following minutes; cleaned up
afterwards). Timestamps and the demo source (no auto-open code path;
`OpenUrl` only from clicks) indicate an external click on a link in
the visible demo window, whose browser inherited the measurement
environment. It is recorded here because it also explains the
PSS swing (shared-clean accounting moved 36 → 71 MB as that
browser and other session apps exited/started). PSS is therefore
the wrong primary metric on a live desktop; RSS and private-dirty
were stable throughout.

### Active scrolling / scripted tour (offscreen capture)
fps 30: 1,230 frames in 42.85 s. fps 10: 335 frames in 38.44 s
(114.8 ms/frame). Wall time barely changes with frame count, so the
tour driver's scripted pacing dominates; **these numbers are not
live frame times** and must not be read as "the UI renders at
35 ms/frame". They do prove layout+tessellation+PNG encode of the
full scripted UI sustains the capture pipeline, and they reproduce
the baseline exactly.

### Large chat history (synthetic archive fixture, debug build)
Existing ignored bench `catch_up_bench` (15,000 messages, 60 chats):
**filed in 6.20 s = 2,420 msg/s, 0.41 ms/message**, 60,750 window
events, slowest round 451 ms. Archive writes are batched per chunk
(`EVENT_BATCH` = 500 events / 250 ms, `src/backend/worker.rs:1660`),
so this path is already engineered; no quadratic behaviour was
observed at this size. Release-profile numbers would be better;
debug is the conservative bound.

### Media-heavy conversation
The demo chat contains synthetic images/video/voice; it is included
in all tour/shot measurements above (peak RSS 202 MiB during tour
capture vs ~150 MiB idle shot). Real media-set sizes, network
downloads and codec costs were not exercised (no account), so this
state is only partially covered.

### Minimized / hidden-background / restored
**Unmeasured.** No `kdotool`/`wmctrl`/`xdotool` exists in this
environment and the KWin D-Bus surface exposed here has no simple
minimize verb; true tray-hidden mode needs a linked account, which
synthetic-only rules out. Source observation only: the headless
loop (fastframe-shell) sleeps until the next clock deadline
(≤30 s) or a waker event, and occluded-window handling is in the
egui/winit forks (see `AGENTS.md`). The tour capture above is the
closest hidden-rendering proxy (no compositor presentation at all).

### GPU (Iris Xe)
`gt_cur_freq_mhz` sampled during a tour run: 300 MHz idle base,
300–383 MHz while touring. That is a frequency hint, not
utilization; per-engine busy time lives in debugfs, which is
permission-denied here, and `intel_gpu_top` is not installed.

### Disk
Isolated app dirs after all runs: ~8 MB (mostly Mesa shader cache).
The app wrote 0 bytes (`write_bytes`) in the first 30 s of the idle
run; demo mode keeps its data in a throwaway temp root. Tour PNGs
(492 MB for 1,230 frames) are capture artifacts, deleted after
measurement, not app cache. Log file is replaced at startup
(`src/paths.rs`, "Current-run log, replaced at startup"), so log
growth is bounded by one run.

## Findings, prioritized by measured impact

### F1 — Tour/frame cost is unisolated; do not optimize blindly (measured process, root cause unknown)
- **Where:** demo tour driver (`src/demo/tour.rs`, `request_repaint_after(16ms)` at :790) + PNG capture; live UI path is `App::frame_ui` (`src/app.rs`).
- **Evidence:** fps30 34.8 ms/frame vs fps10 114.8 ms/frame with near-equal wall time (42.9 s vs 38.4 s). The capture pipeline evidently spends most wall time in scripted pacing, not rendering.
- **Root cause:** unknown by construction — layout, tessellation, texture upload and PNG encode are summed into one number.
- **Proposal:** before any optimization, instrument the tour driver (or a `perf`-capable machine) to split layout/tessellate/upload/encode timings; only then target the largest slice.
- **Expected benefit:** unknown until split; avoids optimizing the wrong stage.
- **Risk:** changing the tour driver could mask real regressions; keep instrumentation demo-only.
- **Verify:** repeat fps10/fps30 matrix; a real improvement must cut the non-pacing share, not the wall total.

### F2 — Opened conversations are retained for the whole session (source-confirmed; potential, not yet measured at scale)
- **Where:** `Conversation.messages: Vec<Message>` (`src/app.rs:195`), map entry per opened chat (`src/app.rs:4709`), removed only by `forget_chat` (`src/app.rs:3125`); older pages append by 60 (`PAGE`, `src/app.rs:37`; `send_page`, `src/backend/worker.rs:12404`); per-message row heights retained alongside (`src/app.rs:217`).
- **Evidence:** no cap, trim or eviction exists in the inspected code. A session that opens many chats and scrolls each to its beginning retains every loaded message (plus its `rows` entry) in RAM.
- **Root cause:** retention is correctness-first (jump-to-message, selection, copy rows assume loaded neighbours); archive re-paging already supports fetching any window by `PageKey`, but nothing uses it to shed memory.
- **Proposal:** cap retained conversations (LRU, e.g. 8) and/or trim a conversation's loaded window (keeping the viewport ± N pages), re-paging from the archive on demand. Start with conversation-count LRU: simplest, no intra-chat surgery.
- **Expected benefit:** bounds steady-state RAM in long, many-chat sessions; idle demo already sits ~150 MB RSS with tiny history, so the saving grows with use.
- **Risk:** medium — scroll anchoring, selection ranges, copy-row overlays and keyboard cursor all assume loaded rows. Needs targeted tests.
- **Verify:** synthetic soak (open 50 chats × full scroll-up via demo/test harness), sample RSS/`conversations.len()` before/after; existing layout tests must still pass.

### F3 — Idle behaviour is genuinely idle; bursts come from animation, not polling (measured)
- **Where:** worker tick `link_watch::CHECK_INTERVAL` = 5 s (`src/backend/worker/link_watch.rs:40`); repaint sites are deadline-based (`request_repaint_after` in `src/app.rs:1347,7914,12928`, `src/motion.rs:89` ~10 fps only for decorative motion/screen-reader pacing, `src/opener.rs:255` bounded 500 ms token wait). No `request_repaint_after(0|1|16ms)` exists in shipped code (only the demo tour).
- **Evidence:** clean idle intervals measured 0.0–0.1% of one core with zero context switches over 30 s; the one 13% burst coincides with the external browser launch (above), not a timer.
- **Root cause:** none. Animation (typing dots, animated stickers, video) repaints by design while visible.
- **Proposal:** none now. Re-measure idle with a real linked account later; if animation-driven wakeups dominate there, audit `animation.rs` visibility gating (it already only decodes/plays visible, capped at 2 decoders).
- **Verify:** same `/proc` sampling on a linked idle session (user-run, synthetic account).

### F4 — Unbounded command/event channels (source-confirmed, low demonstrated risk)
- **Where:** `mpsc::unbounded_channel()` for UI→worker commands (`src/backend.rs:1961`); std mpsc for events (`src/backend.rs:1962`), drained per frame in `handle_events` (`src/app.rs:4307`); worker-side archive writes batched 500 events / 250 ms.
- **Evidence:** no queue-depth growth was observed in any measured state; the only producers are user gestures and the protocol library.
- **Root cause:** deliberate (a bounded blocking send on the UI thread could deadlock); backpressure exists implicitly via batching and per-frame drain.
- **Proposal:** do not "fix" blindly. If a future profile shows queue growth during catch-up, add a depth gauge first, then consider dropping/coalescing strategies per command type.
- **Verify:** gauge readout during the `catch_up_bench` fixture (15k messages: events produced = 60,750 window events, filed in 6.2 s without incident).

### F5 — SQLite tuning is at defaults; large-archive costs are fixture-measured, not live-measured (source + bench)
- **Where:** `Archive::prepare` sets only `journal_mode=WAL` + `synchronous=NORMAL` (`src/archive.rs:703`); no `cache_size`/`mmap_size` anywhere. Paging is indexed (`messages_incoming`, `messages_mentioning`).
- **Evidence:** the 15k-message fixture files at 0.41 ms/message in a *debug* build. Live large-archive query latency (search, unread-mention counts) was not measured — no large synthetic archive was driven through the UI.
- **Root cause:** defaults are conservative and safe; whether a bigger page cache helps depends on archive size distribution this audit cannot see.
- **Proposal:** before touching pragmas, run `write_batching::history_write_bench` and a search benchmark over a generated 100k-message archive (fixtures exist, both `#[ignore]`d), in release mode.
- **Verify:** bench deltas, not vibes; watch WAL size and checkpoint behaviour if `wal_autocheckpoint` is considered.

### F6 — Cold startup delta is OS/GPU cache, not app init (measured)
- **Where:** startup path in `src/main.rs` (font fallback scan logs ~13.6 ms for the interface font in tour stderr; settings/archive open after the single-instance guard).
- **Evidence:** 1.27 s first run vs 0.23 s warm; Mesa shader cache (6.8 MB) created under the isolated cache dir on first run.
- **Root cause:** page-cache population of an 88 MB binary + first shader compilation. App-side init (fonts, formats) is in the tens of ms.
- **Proposal:** none for the app. Packaging could pre-warm shader caches, but that is a distribution concern, not a code optimization.
- **Verify:** repeat cold measurement after `sync; echo 3 > /proc/sys/vm/drop_caches` (needs root; not done here — first-run-after-link is the proxy used).

### F7 — Deliberate memory budgets dominate steady state (source-confirmed bounds)
- **Where:** image cache 48 MiB decoded-pixel budget (`src/image_cache.rs:15`); animation textures ≤450 resident frames, 20 s idle eviction, ≤2 decoders (`src/animation.rs`); embedded Noto Color Emoji 11 MB (`assets/fonts/`); egui texture atlas grows with the glyph/emoji set actually used (worker-thread picture generation, per `AGENTS.md`).
- **Evidence:** demo idle private-dirty was ~39 MB with RSS ~150 MB (the rest is shared libraries/fonts/file-backed pages); tour peak RSS 202 MiB includes capture. No growth trend over 90 s.
- **Root cause:** by design, with explicit caps everywhere except the font atlas, which is bounded by the offered emoji set.
- **Proposal:** none now. If a long-session soak shows atlas growth, cap via `ctx.forget_image` sweeps like the image cache does.
- **Verify:** extended soak (≥10 min, media-heavy demo tour loop) sampling private-dirty; flat = healthy.

### F8 — Build/startup footprint (measured)
- **Where:** `Cargo.toml` release profile (thin LTO, `codegen-units = 1`, strip, `panic = "abort"`); 883 crates in `Cargo.lock`; one empty `demo` feature; two pinned-fork patch sets (egui/winit).
- **Evidence:** stripped binary 88,397,248 B (`.text` 85.25 MB, `.data` 3.14 MB, `.bss` 26 KB). The fork additions since baseline cost +212 KB (+0.24%).
- **Root cause:** feature breadth (calls/VoIP, codecs, SQLCipher-vendored, emoji/lottie/video) — all reachable features, none obviously dead from a size audit alone.
- **Proposal:** none blind. If size ever matters, the honest lever is `cargo bloat`/feature review per dependency, measured per removal.
- **Verify:** binary size + full test suite after any feature change.

## Explicitly not measured
- Minimized window (no Wayland minimize tooling here); true tray-hidden mode and restored-window cost (needs a linked account); live vsync frame times and GPU utilization % (tools missing/denied); allocation hotspots (heaptrack/Massif missing); real network sync, reconnect storms, eager-download behaviour and download-stall handling (synthetic-only constraint); Windows/macOS behaviour (Linux host only).

## Reproduce
```sh
cargo build --release --locked --features demo
# isolated env: HOME/XDG_* to a temp tree, keep real WAYLAND_DISPLAY/XDG_RUNTIME_DIR
./target/release/whatsappRust --demo-shot /tmp/s.png --demo-shot-delay 0   # warm startup
./target/release/whatsappRust --demo-tour --demo-tour-frames /tmp/frames --demo-fps 30
cargo test --locked --lib catch_up_bench -- --ignored --nocapture          # large-archive fixture
# /proc/<pid>/smaps_rollup|stat|status|io sampled externally for idle/soak runs
```
