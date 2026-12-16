# Native Screen Sharing, Protocol Compatibility and Efficient Desktop Capture (Phase 22)

- **Branch**: `feature/native-screen-sharing` (branched from Phase 21 `0b0fdd8`)
- **Code Commit**: `db8384a` (*feat(calls): add native Wayland group screen sharing and inbound desktop fit*)
- **Upstream Base**: `1926cd8` (`crmne/zapfast`)
- **Pinned `whatsapp-rust`**: `8d17998` (`oxidezap/whatsapp-rust`; checked against upstream `HEAD` `56b2054`)
- **Build Artifact**: `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust` (`86,895,040` bytes / ~`82.87 MiB`, non-demo release build)

---

## 1. Pinned vs. Newer Upstream Protocol Capabilities

Both the pinned `whatsapp-rust` checkout (`8d17998a49e08ffbc3d7ff24ba0df88819928572`) and upstream `github.com/oxidezap/whatsapp-rust` `HEAD` (`56b20548259f2fab336254ceed072e225e9fbbb3`, 142 commits ahead) were inspected directly at source level:

1. **Outbound group video screen sharing (`CallHandle::start_screen_share` / `stop_screen_share`)**:
   - In `whatsapp-rust/src/voip/facade.rs:4503-4530` and `src/voip/group_control.rs:217-294`, `CallHandle::start_screen_share(screen_share_id)` / `stop_screen_share()` call `GroupControl::set_screen_share_for_generation`.
   - `set_screen_share_for_generation` requires:
     - Active group call (`registry.group_state_if_current(call_id, generation)`).
     - `snapshot.media == "video"` AND `VideoState::Enabled`.
   - When satisfied, it sends `<screen_share state="1" version="2" screen_share_id="..."/>` (or `state="2"` on stop) to `Jid::new(call_id, Server::Call)`, emits local `CallEvent::ScreenShareChanged`, and dispatches `VideoControl::RequireKeyframe`.
2. **Outbound 1:1 direct screen sharing**:
   - **Unsupported** in both pinned `8d17998` and upstream `56b2054` (zero `group_control.rs` or `start_screen_share` changes in the 142 newer commits).
   - `set_screen_share_for_generation` rejects non-group calls with `Err(CallError::Media("call is not an active group call"))`, and `wacore::stanza::group_call::build_screen_share` targets group call JIDs only.
3. **Inbound screen sharing (`CallAction::ScreenShare` -> `CallEvent::ScreenShareChanged`)**:
   - **Supported for both group and 1:1 video calls** in `whatsapp-rust/src/voip/call_ingress.rs:730-801` (`direct_screen_share_peer` in `1647-1665` handles direct peers whose session has `is_video == true`).
4. **Video plane multiplexing**:
   - **Camera replacement only** (single `VideoSource` / `VideoShared` feed & RTP timeline; `group_control.rs:290`: *"Both directions swap the encoder source, so the peer needs an IDR before either stream can safely resume"*). Simultaneous camera + screen streams are not supported by the protocol library.

---

## 2. Support Matrix

| Mode | Sending (Outbound) | Receiving (Inbound) | Mechanism |
|---|---|---|---|
| **Group Video Call** | **Supported (Linux)** | **Supported** | Camera replacement on `VideoPipeline` + `<screen_share>` stanza; crisp `1280x720` remote tile decode & `fit_inside` layout |
| **Group Voice Call** | **Unsupported** | **Unsupported** | Protocol rejects `ScreenShareState::Started` unless `snapshot.media == "video"` |
| **Direct 1:1 Video Call** | **Unsupported (Blocked upstream)** | **Supported** | Pinned & upstream `whatsapp-rust` reject outbound 1:1 `start_screen_share`; inbound `CallEvent::ScreenShareChanged` updates UI indicator & fits desktop video |
| **Direct 1:1 Voice Call** | **Unsupported** | **Unsupported** | Requires active video call |
| **macOS / Windows Capture** | **Unsupported (Stubbed)** | **Supported** | Outbound control omitted via `screen::platform_supported()`; `ScreenError::Unsupported` cleanly returned |

---

## 3. Selected Capture Architecture & Dependencies

### Dependencies
- Added explicit edges for **`pipewire = "0.10"`** (`0.10.1`) and **`libspa = "0.10"`** (`0.10.1`) under `[target.'cfg(target_os = "linux")'.dependencies]` in `Cargo.toml`. Both crates were already compiled and locked in `Cargo.lock` via `fastframe-audio`'s `cpal` dependency, and `zbus = "5.19"` + `libc = "0.2"` were already direct Linux dependencies. **Zero new crates or forks were introduced**, passing `.github/scripts/check-dependency-sources.py`.

### Modules & Flow
- **`src/screen.rs`**:
  - Platform capability query (`platform_supported()`), quality profiles (`PROFILE_480P10`, `PROFILE_720P15` selected as `DEFAULT_PROFILE`, `PROFILE_1080P30`), typed errors (`ScreenError::{Unsupported, Cancelled, PermissionDenied, Portal, Capture}`).
  - **Bounded `LatestFrameSlot`**: double-buffered producer/consumer handoff holding at most **1 unread frame** + **1 recycled spare buffer**. When encoding or transport falls behind, older unread frames are overwritten in-place without queue growth and counted via `dropped_frames()`.
  - **Single-pass zero-intermediate-copy conversion (`convert_screen_to_i420`)**: converts `Bgrx`/`Bgra`/`Rgbx`/`Rgba`/`Rgb`/`Bgr`/`Nv12`/`I420` directly into a reusable tightly packed studio-range BT.601 `YUV420` buffer with precomputed column-map scratch (`ScreenConversionScratch`), arbitrary driver row stride support, even-dimension flooring, and safe bounds checking against truncated frames.
- **`src/screen/linux.rs`**:
  - Race-free D-Bus `org.freedesktop.portal.ScreenCast` flow (`CreateSession` -> `SelectSources` for Monitor/Window with `CURSOR_EMBEDDED` / `CURSOR_HIDDEN` fallback -> `Start` OS prompt -> `OpenPipeWireRemote`).
  - Monitors `org.freedesktop.portal.Session::Closed` in a background watcher and explicitly calls `Session.Close` on stop/cancel/drop.
  - PipeWire `StreamRc` subscribes with `ObjectParamFormat` advertising mapped CPU buffers (`MemPtr`, `MemFd` mapped with RAII `libc::mmap` / `munmap`), intentionally omitting DRM format modifiers so compositors avoid DMA-BUF import requirements.

---

## 4. Actual Implemented Functionality

1. **Linux portal + PipeWire desktop capture (`src/screen.rs`, `src/screen/linux.rs`)**: interactive permission flow, monitor/window selection, embedded cursor when supported, zero allocation steady-state `LatestFrameSlot`, dynamic resolution/stride handling.
2. **H.264 encoder & VoIP integration (`src/calls.rs`)**:
   - `ScreenCapture` & `screen_capture_frames` feed OpenH264 Constrained Baseline Annex-B access units onto `Call`'s existing `FrameLine` (bumping generation, draining stale camera AUs, continuing monotonic 90 kHz RTP timestamps without reset, adapting bitrate & resolution tier via existing `RateShare`).
   - Reconstructs OpenH264 cleanly with forced IDR keyframe whenever screen resolution or rate tier changes.
   - Minimizing the window while sharing keeps `ScreenCapture`, PipeWire, and H.264 encoding active while UI drawing sleeps.
3. **Camera ↔ Screen source switching & restoration (`src/calls.rs`, `src/backend/worker/calls.rs`)**:
   - Opening OS portal runs off-thread while keeping any active camera uninterrupted; Portal cancellation or permission denial leaves the camera and call undisturbed.
   - On approval in a group video call: remembers `was_camera_on`, stops `CameraCapture` (releasing V4L2 device), starts `ScreenCapture` on `FrameLine`, calls `handle.resume_video(...)` if local video was previously paused, calls `handle.start_screen_share(...)`, and rolls back completely to prior camera state if signaling fails—never tearing down the call.
   - On Stop (or `screen_share_stalled()` if portal closes externally or PipeWire errors): calls `handle.stop_screen_share()`, stops `ScreenCapture`, closes `Session`, and either resumes the saved camera + forces IDR keyframe (`restore_camera == true`) or stops local video (`handle.stop_video()`).
   - Toggling camera button while screen sharing cleanly stops screen share first and applies the new camera state.
4. **Inbound `CallEvent::ScreenShareChanged` (`src/calls.rs`)**:
   - Tracks `CallUpdate::remote_screen_sharing` for 1:1 calls and per-participant `Participant::screen_sharing` in `GroupRoster`.
   - `decode_remote` preserves up to `1280x720` (`SCREEN_TILE_PICTURE`) for group members actively sharing their screen so desktop text stays sharp.
5. **Native Call UI (`src/ui/call.rs`, `src/app/calls.rs`, `src/model.rs`)**:
   - `Monitor` Share-screen toggle rendered **only** when `screen_share_outbound_supported(call.group.is_some(), call.video)` is true (group video calls on Linux), with `"Waiting for screen permission…"` pending state (click to cancel), active accent highlight (`"Stop sharing screen"`), `"Sharing your screen"` / `"Peer is sharing their screen"` notes, and accessible labels/tooltips.
   - Received shared screens (and local shared screen tile) paint via `fit_inside` + `WHOLE_PICTURE` on `tile_fill` (unmirrored locally, zero `cover_uv` desktop cropping) with `<Name> · Screen` plate.

---

## 5. Unsupported Modes & Remaining Blockers

- **Outbound 1:1 screen sharing**: Blocked by pinned `whatsapp-rust` (`8d17998`) and upstream `56b2054` lacking direct-call `ScreenShare` negotiation in `CallHandle` and `wacore::stanza`. Supporting this in future requires implementing direct `<screen_share>` stanza routing in upstream `oxidezap/whatsapp-rust` rather than inventing wire semantics locally.
- **Simultaneous camera + screen streams**: Blocked by protocol single-video-plane design (`VideoShared`).
- **macOS / Windows native capture**: Left stubbed (`ScreenError::Unsupported`) for follow-up OS capture backends (`ScreenCaptureKit` / Windows Graphics Capture); outbound UI button stays hidden there.
- **System audio capture**: Out of scope for Phase 22.

---

## 6. Capture Lifecycle, Cancellation, Privacy & Restoration

- **Explicit Consent Only**: `build_select_sources_options` never sends `persist_mode` or `restore_token`. Capture starts strictly upon user click + OS portal approval (`response == 0`) and never auto-resumes on restart or call reconnect.
- **No Disk Persistence**: Screen frames never touch logs, disk, or SQLite archives.
- **Stale Generation Protection**: `CallRuntime` attaches pending `open_interactive` work via `tokio::task::AbortHandle` + `Arc<AtomicBool>` (`Drop` cancels/aborts on call end, hangup, logout, or unlink). `Worker::screen_share_ready` checks `runtime.call.generation() == generation && screen_share_pending()`, immediately stopping and closing any late `ScreenSource` from superseded calls.
- **Camera Restoration**: Pre-share camera enabled/disabled state (`camera_before_screen`) is restored symmetrically on user Stop, external portal disconnect (`screen_share_stalled`), or signaling failure during startup.

---

## 7. CPU, Latency & Memory Benchmarks

### Release Screen-Share Profile & Leak Cycle Benchmarks (`benchmark_screen_profiles_and_cycles_release`)

Measured in release mode on 12 logical cores (`1920x1080` 60 Hz BGRx synthetic desktop grid input -> `LatestFrameSlot` -> single-pass I420 -> OpenH264 -> `FrameLine`, sampling `/proc/self/smaps_rollup` and `getrusage(RUSAGE_SELF)`):

| Profile | Start / Stop (ms) | Convert / Encode (ms/frame) | Push / Enc FPS | Dropped / Queue Depth | Bitrate (kbps) | CPU % (1-core / Total 12-core) | RSS / PSS / Private_Dirty (KiB) | Post-Stop RSS (KiB) |
|---|---|---|---|---|---|---|---|---|
| `480p10` (`854x480@10`) | 0.10 / 33.56 | 1.16 / 13.93 | 60.0 / 9.5 | 0 / 0 | 537.5 | 114.83% / 9.57% | 117,968 / 113,955 / 113,336 | 114,332 |
| `720p15` (`1280x720@15`, **default**) | 0.05 / 35.86 | 3.56 / 28.95 | 60.0 / 13.5 | 0 / 0 | 445.3 | 119.40% / 9.95% | 124,256 / 120,060 / 119,432 | 124,256 |
| `1080p30` (`1920x1080` cap -> `720p` tier / `30` fps target; standalone 1080p encode latency check) | 0.03 / 33.13 | 4.81 / **59.02** | 60.0 / 21.5 | 0 / 0 | 478.3 | 117.29% / 9.77% | 139,160 / 134,964 / 134,336 | 139,160 |

*Note*: Benchmark CPU % combines both the 60 Hz synthetic 1080p producer thread pushing copies on the test runner and the encoder thread. Crucially, standalone 1080p OpenH264 software encoding required **59.02 ms/frame** (> 33.3 ms frame interval at 30 fps), making `PROFILE_720P15` (`28.95 ms/frame` vs `66.7 ms` budget) the optimal balanced default within WhatsApp's 720p call ceiling.
- **20 start/stop cycles (`BENCH_CYCLES`)**: `before_rss = 107,188 KiB`, `after_rss = 110,964 KiB` (`before_pd = 102,364 KiB`, `after_pd = 106,140 KiB`), confirming clean thread/encoder/buffer teardown without cumulative leaks.

### Idle / Hidden Soak Test (No Active Call or Capture, Non-Demo Release Binary)
Measured on `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust --start-hidden` against disposable temp profile `/tmp/whatsappRust-phase22-soak` with zero concurrent builds (60s steady window after 5s startup):
- **CPU**: `ticks = 2` (`CLK_TCK = 100`), **`0.0333%` of 1 core / `0.0028%` total capacity**
- **Memory**: Start `Rss: 57,060 KiB / Pss: 52,215 KiB / Private_Dirty: 11,120 KiB` -> End `Rss: 57,372 KiB / Pss: 52,528 KiB / Private_Dirty: 11,112 KiB`

---

## 8. Phase 21 Local GIF Worst-Case Memory Verification (§11)

Verified `src/backend/local_gif.rs` (`MAX_SOURCE_SIDE = 4096`, `MAX_SOURCE_PIXELS = 16,777,216`, `MAX_CONCURRENT_CONVERSIONS = 2`) with synthetic `4096x4096` 2-frame LZW GIF (`1,738,903` bytes -> `640x640` MP4 `8,116` bytes) in `phase21_worst_case_gif_memory_probe`:
- **Single worst-case conversion**: `elapsed = 416 ms`, `rss_before = 56,712 KiB` (~55.4 MiB) -> **`rss_peak = 285,024 KiB` (~278.3 MiB, +223.0 MiB)** -> `rss_after = 65,720 KiB`.
- **Two concurrent worst-case conversions (`MAX_CONCURRENT_CONVERSIONS = 2`)**: `elapsed = 538 ms`, `rss_before = 65,720 KiB` -> **`rss_peak = 523,124 KiB` (~510.9 MiB, +445.2 MiB)** -> `rss_after = 101,592 KiB`, `pd_after = 82,488 KiB`.
- **Assessment**: Transient RGBA canvas (`max_alloc = 128 MiB`) + `src_rgb` (`48 MiB` at 4096x4096) creates noticeable ~223–445 MiB temporary RSS spikes ONLY for near-4K GIF inputs, releasing immediately afterwards with zero temp-file leaks (`0` residual files). Left untouched in Phase 22 per scope constraints; all 10 existing `local_gif` tests passed.

---

## 9. Validation Summary

- `cargo fmt --all --check`: **PASSED** (0 diffs)
- `python3 .github/scripts/check-dependency-sources.py`: **PASSED**
- `python3 .github/scripts/check-review-evidence.py`: **PASSED**
- `cargo clippy --locked --all-targets --all-features -- -D warnings`: **PASSED** (0 warnings)
- `cargo test --locked --all-targets`: **3,001 passed, 0 failed, 36 ignored** (`2971` lib + `20` bin + `1` macos_menu_labels + `2` packaging_macos + `2` presence + `3` translation_sources + `2` update_flags)
- `cargo test --locked --all-targets --all-features`: **3,003 passed, 0 failed, 36 ignored** (`2971` lib + `22` bin + `1` macos_menu_labels + `2` packaging_macos + `2` presence + `3` translation_sources + `2` update_flags)
- New focused unit tests verified: `screen::tests` (3/3), `calls::screen_share_tests` (4/4 non-ignored + release bench), `backend::worker::calls::tests` screen-share suite (3/3), `ui::call::tests` fitting & control gating (2/2), Phase 21 `local_gif` tests (10/10 non-ignored)
- Non-demo `cargo build --release --locked`: **PASSED** (`86,895,040` bytes)
- **Unexecuted / Live tests**: Real Wayland KWin desktop Portal selection + PipeWire remote frame capture with a live linked group video call, recipient-side desktop legibility & camera restoration over real network relay, and 1:1 inbound screen share from an official mobile client remain **PENDING** maintainer interactive verification. No screenshot captures were placed inside `docs/`.

---

## 10. Maintainer Launch Command & Live Verification Checklist

```sh
cd /home/chandan/Desktop/whatsappRust
scripts/run-test-profile.sh
```

No stale background `whatsappRust` process is running; `~/.local/share/whatsappRust-test-profile/default/` remains preserved intact.

**Manual live checklist**:
1. Link / open test session and start a **1:1 video call**: confirm **no decorative Share screen button** is offered; confirm if a peer shares their screen from mobile/desktop, `"Peer is sharing their screen"` displays and desktop video fits without cropping.
2. Start a **group video call**: confirm `Monitor` (**Share screen**) control appears in the control bar.
3. Click **Share screen**: confirm KDE Wayland ScreenCast permission dialog appears (`Waiting for screen permission…`); test clicking **Cancel** first and verify your camera & call remain uninterrupted.
4. Click **Share screen** again and share a monitor or window (with cursor moving): confirm `"Sharing your screen"` appears, local preview tile is unmirrored & uncropped, recipient sees crisp shared desktop, and audio/mute continue normally.
5. **Minimize the app to panel/tray** during active screen sharing: confirm remote peer continues receiving screen frames without freezing, then restore window cleanly.
6. Click **Stop sharing screen**: confirm screen share ends, Portal session closes cleanly (desktop indicator disappears), and prior camera ON/OFF state restores automatically.
7. While screen sharing is active, click **Hang up** (or have remote end call): confirm PipeWire capture and Portal session terminate immediately with no orphan capture indicators.
8. Also verify Phase 21 pending items in `docs/validation/INTERACTIVE_TESTING_REPORT.md` (local inline GIF without GIPHY key & recipient looping playback).
