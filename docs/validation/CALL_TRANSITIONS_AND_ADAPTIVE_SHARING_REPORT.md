# Phase 24B — Call Switching, Wallpaper Corrections and Adaptive Screen Sharing

- **Branch**: `fix/call-transitions-and-wallpaper`
- **Implementation commit**: `d3871d1` (branched from `fix/manual-testing-issues` at `d24cbe2`)
- **Upstream base**: `1926cd8` (`crmne/zapfast`)
- **Pinned protocol library**: `whatsapp-rust` `8d17998` (`oxidezap/whatsapp-rust`)
- **Scope**: Voice/video mid-call switching, explicit wallpaper background precedence & saved-image retention, and resource-aware adaptive screen sharing (`Auto`).

No live WhatsApp account, session database, or real desktop PipeWire capture was accessed during automated validation. All live tests remain **PENDING** maintainer verification.

---

## 1. Confirmed root causes and fixes

### 1.1 Voice/video call switching

- **Root causes**:
  1. `src/calls.rs` (`CallEvent::PeerVideoStateChanged`) treated `UpgradeRequest`/`UpgradeRequestV2` passively (no Accept/Decline action plumbing, no handling of incoming vs simultaneous glare), did not track outgoing upgrade states (`Waiting`, `Rejected`, `TimedOut`, `CameraFailed`), and did not separate 1:1 `DowngradeToVoice` from pausing the local camera (`SetCallCamera(bool)`).
  2. Pinned `whatsapp-rust` `8d17998` starts an internal 5-second `VIDEO_UPGRADE_TIMEOUT` that tears down endpoints silently without emitting a `CallEvent`, leaving an unanswered outgoing request stuck in waiting state.
  3. On `PeerVideoStateChanged(Disabled | Error)`, abandoning video mode unconditionally when `!camera_wanted` also published redundant state updates after `VideoState::Stopped` had already cleared `remote_video`.
  4. Camera initialization failure during upgrade needed explicit containment (`ensure_upgrade_camera`) so the existing voice call stays active with user feedback (`VideoUpgradeState::CameraFailed`) instead of breaking the call.
- **Fixes**:
  - `src/model.rs`, `src/backend.rs`, `src/backend/worker.rs`, `src/app/calls.rs`, `src/app.rs`: Added `VideoUpgradeState::{Waiting, Rejected, TimedOut, CameraFailed}` and `Action` / `Command` routes `AcceptVideoUpgrade`, `DeclineVideoUpgrade`, `CancelVideoUpgrade`, and `DowngradeToVoice`.
  - `src/calls.rs`, `src/backend/worker/calls.rs`: Implemented `upgrade_to_video`, `accept_video_upgrade`, `decline_video_upgrade`, `cancel_video_upgrade`, `downgrade_to_voice`, `poll_video_upgrade` (called on the worker's periodic call tick), and `ensure_upgrade_camera`. Preserved `self.video = false` while waiting, handled simultaneous glare (`UpgradeRequest` without `upgrade_token`), rejected voice-to-video upgrade on group calls, and gated `Disabled | Error` abandonment behind `had_outgoing || ((stopped_remote || self.voice_downgraded) && !self.camera_wanted && self.video)`.
  - `src/ui/call.rs`: Replaced passive upgrade notice text with `Accept` / `Decline` controls (`video_requested`), `Waiting` / `Cancel` & timeout/rejection/camera-failure warnings (`video_upgrade`), and a `Switch to voice` button (`!group && video && Active`) separate from camera mute/pause (`Start video` tooltip preserved).

### 1.2 Wallpaper and doodles follow-up

- **Root causes**:
  1. `App::wallpaper_look_for` and `App::wanted_wallpaper_image` in `src/app.rs` still returned `account.settings.wallpaper_image` when `resolved.background` was `ChatBackground::Theme`. Selecting a preset swatch (`SetWallpaperColor`) or `Theme` left the custom image shadowed on top, preventing the color and doodles from appearing unless the user deleted the stored image.
  2. `ChatBackground::Solid(_)` hardcoded `doodles: false` even when `show_wallpaper` and `wallpaper_doodles` were enabled.
  3. `Event::WallpaperImagePicked` only assigned `ChatBackground::Image(path)` when the global background was not `Theme`.
  4. `src/ui/settings.rs` lacked an explicit indicator distinguishing the active background (`Image` vs `Pattern` vs `Solid` vs `Theme`), highlighted the color swatch even while a custom image was active, and offered no `Use saved image` control after switching away from an image without deleting it.
- **Fixes**:
  - `src/app.rs`: Scoped image lookup (`look.image` and `wanted_wallpaper_image`) strictly to `ChatBackground::Image(_)`, freeing the decoded wallpaper texture cleanly whenever `Theme`, preset colors, `Solid`, or `Pattern` is active while retaining `settings.wallpaper_image` on disk.
  - Enabled doodles on both `ChatBackground::Theme` and `ChatBackground::Solid` (`doodles: doodles_allowed`); suppressed doodles on `ChatBackground::Pattern(Dots)` and `ChatBackground::Image(_)`.
  - `SetWallpaperColor` now sets `account.settings.chat_appearance.background = ChatBackground::Theme` while keeping `settings.wallpaper_image` untouched; added `Action::UseSavedWallpaperImage` (`src/model.rs`, `src/app.rs`) and `Event::WallpaperImagePicked` always sets `ChatBackground::Image(path)`.
  - `src/ui/settings.rs`, `src/ui/chat_appearance.rs`, `src/demo.rs`: Updated the Settings `"Wallpaper"` summary label, added explicit `"Active: Custom image…"` / pattern / solid indicators, added `"Use saved image"`, highlighted color swatches only when `Theme` is active, noted in `chat_appearance.rs` when `Image` hides active doodles, and updated `wallpaper_image_sample` to set `ChatBackground::Image`.

### 1.3 Adaptive screen-sharing quality

- **Root cause**: Phase 22/23 screen sharing hardcoded a fixed `720p15` profile and used camera-tuned H.264 settings, neither adapting upward when CPU/network headroom allowed higher FPS or `1080p15` nor backing off smoothly on congestion, queue pressure, or encoder saturation.
- **Fixes**:
  - `src/screen.rs`: Added `PROFILE_540P15`, `PROFILE_720P24`, `PROFILE_720P30`, `PROFILE_720P45`, `PROFILE_1080P15`, `AUTO_LEVELS`, `AUTO_START_INDEX`, `AUTO_MAX_FPS`, `ScreenShareStats`, `AdaptiveScreenInput`, `AdaptiveScreenPolicy`, and `ScreenSource::last_size()`.
  - `src/video_rate.rs`: Added `RateShare::congested()` / `set_congested(bool)` wired into congestion/loss reporting.
  - `src/calls.rs`, `src/backend/worker/calls.rs`, `src/ui/call.rs`: Switched worker capture activation to `VideoPipeline::start_screen_auto`, configured `screen_encoder` with `UsageType::ScreenContentRealTime` + `Complexity::Low`, added dynamic `FrameClock::respace` so FPS changes preserve monotonic 90 kHz RTP timestamps without restarting PipeWire or the encoder, surfaced live `ScreenShareStats` as `"Sharing your screen · {w}×{h} · {fps} fps"`, and clamped Auto mode so `1080p30/45` is never selected when sustained encoder budget is exceeded.

---

## 2. Call transition state machine and incoming request UI

| State / Event | Local State Effect | Protocol Action (`whatsapp-rust` `8d17998`) | UI Representation |
|---|---|---|---|
| Outgoing upgrade pressed on 1:1 voice call | `outgoing_video_upgrade = Some(Instant::now())`, `video` stays `false` until accepted | Checks peer `video_states()` (`start_video` vs `resume_video`) | Shows waiting status + `Cancel` button (`VideoUpgradeState::Waiting`) |
| `PeerVideoStateChanged(UpgradeRequest \| UpgradeRequestV2)` with token | `peer_video_request = Some(token)` (ignored if `declined_video_request == Some(token)`) | Camera NOT started until user clicks `Accept` | Shows `Accept` and `Decline` controls |
| User clicks `Accept` | `ensure_upgrade_camera` validates camera & starts pipeline; on camera error, `CameraFailed` keeps voice call active | `CallHandle::accept_video(token)` | Enters active 1:1 video (`Switch to voice` available) |
| User clicks `Decline` | Dismisses prompt locally (`declined_video_request = Some(token)`), keeps voice call & camera off | **Local-only** (pinned `8d17998` lacks `CallHandle::reject_video` / `decline_video`) | Returns to active voice controls |
| Simultaneous upgrade (`UpgradeRequest` without token while outgoing waiting) | Promotes to active video (`video = true`), clears waiting state | Native glare promotion | Enters active video layout |
| `UpgradeAccept \| Enabled` | `video = true`, clears `outgoing_video_upgrade` | Peer accepted video | Transitions to video call layout |
| `UpgradeReject`, `UpgradeRejectByTimeout`, `UpgradeCancel*`, `Disabled`, `Error`, or 5 s `poll_video_upgrade()` timeout | `abandon_video()`, sets `VideoUpgradeState::{Rejected \| TimedOut}`, keeps voice call & audio stream alive | Local cleanup on rejection/timeout | Displays notice; voice call continues uninterrupted |
| User clicks `Switch to voice` (`DowngradeToVoice`) | Sets `voice_downgraded = true`, `camera_wanted = false`; drops video layout on completion (`abandon_video`) while keeping audio | `CallHandle::stop_video` (separate from camera pause `SetCallCamera(false)`) | Returns to voice call controls cleanly |

---

## 3. Wallpaper precedence behaviour

1. **Resolution priority (`wallpaper_look_for` / `wallpaper_for`)**:
   - Effective `ChatAppearance` resolves per-chat override (`account.settings.chat_appearances[chat]`) over global default (`account.settings.chat_appearance`).
   - `ChatBackground::Image(path)`: renders the decoded custom image (no doodles).
   - `ChatBackground::Pattern(Dots)`: renders the dots pattern (no doodles).
   - `ChatBackground::Solid([r, g, b])`: renders the custom RGB color + `doodles_allowed` when `Add doodles` is enabled.
   - `ChatBackground::Theme`: renders the theme/selected swatch wallpaper color + `doodles_allowed` (`image: None`).
2. **Saved custom image retention**: Switching to `Theme`, a preset color swatch, `Solid`, or `Pattern` releases the decoded GPU/RAM wallpaper texture (`wanted_wallpaper_image() == None`) **without** deleting `account.settings.wallpaper_image` on disk. Selecting `Use saved image` restores `ChatBackground::Image(path)`; `Remove image` explicitly deletes the file and resets to `Theme`.
3. **Preview consistency**: `App::wallpaper_for(None)` drives global Settings previews independently of any open conversation's per-chat override; `App::wallpaper_for(Some(&chat))` renders the conversation's effective setting.

---

## 4. Adaptive screen-sharing policy

- **Policy (`AdaptiveScreenPolicy::auto`)**:
  - **Initial profile**: `720p15` (`1280×720 @ 15 fps`).
  - **Ladder (`AUTO_LEVELS`)**: `480p10` → `540p15` → `720p15` → `720p24` → `720p30` → `720p45` → `1080p15`.
  - **Downward adaptation (fast)**: Drops immediately on receiver congestion feedback (`RateShare::congested`), capture/frame queue drop, or measured encode+conversion frame time exceeding the target frame interval budget (`budget_ms`), protecting call audio/video stability.
  - **Upward adaptation (conservative)**: Promotes only when source capture resolution justifies the tier (`source >= 1080p` for `1080p15`), no congestion/queue pressure occurred across the stabilization window, sustained conversion+encode duration leaves headroom below threshold, and the cooldown timer has elapsed to prevent oscillation.
  - **Bounded pipeline**: Reuses latest-frame-wins `ScreenSource` + single-slot/bounded `FrameLine` delivery, `FrameClock::respace` for continuous 90 kHz RTP timestamps across dynamic FPS adjustments, and `ScreenContentRealTime` + `Complexity::Low`.

---

## 5. Encoder & adaptive sharing release benchmarks

Executed in `--release` with zero concurrent builds via `benchmark_screen_profiles_and_cycles_release` (12-core Linux host):

### 5.1 Fixed profile baselines & lifecycle leak check

| Workload | Start / Stop (ms) | Conv / Enc (ms) | Push / Enc FPS | Dropped / Queue | Bitrate (kbps) | CPU (1-core / total) | RSS / PSS / PD (KiB) | Post-stop RSS (KiB) |
|---|---|---|---|---|---|---|---|---|
| `480p10` | `0.09` / `6.59` | `1.16` / `13.81` | `60.0` / `9.7` | `0` / `0` | `53.0` | `24.77%` / `2.06%` | `59,084` / `55,033` / `54,460` | `49,908` |
| `720p15` | `0.03` / `48.71` | `6.86` / `32.20` | `60.0` / `15.0` | `0` / `0` | `9.3` | `39.17%` / `3.26%` | `66,728` / `62,490` / `61,912` | `54,980` |
| `1080p30` | `0.08` / `48.78` | `21.10` / `60.76` | `60.0` / `30.0` | `0` / `0` | `38.3` | `51.58%` / `4.30%` | `84,604` / `80,366` / `79,788` | `84,604` |

- **20× start/stop cycles (`BENCH_CYCLES`)**: `cycles=20`, `before_rss_kib=31056` → `after_rss_kib=34608`, `before_pd_kib=26240` → `after_pd_kib=29792` (clean bounded thread/buffer reclamation).

### 5.2 Steady-state `screen_encoder` throughput (`ScreenContentRealTime` + `Complexity::Low`, 20-frame average)

| Profile | Resolution | Conv Avg (ms) | Enc Avg (ms) | Total (ms) | Frame Budget (ms) | Sustainable? |
|---|---|---|---|---|---|---|
| `720p15` | `1280×720` | `7.25` | `9.89` | `17.14` | `66.67` | **Yes** (`true`) |
| `720p30` | `1280×720` | `2.06` | `10.82` | `12.88` | `33.33` | **Yes** (`true`) |
| `720p45` | `1280×720` | `2.28` | `12.94` | `15.22` | `22.22` | **Yes** (`true`) |
| `1080p15` | `1920×1080` | `4.94` | `27.69` | `32.64` | `66.67` | **Yes** (`true`) |
| `1080p30` | `1920×1080` | `7.86` | `30.09` | `37.95` | `33.33` | **No** (`false` — exceeds 33.33 ms budget) |

**Conclusion**: Empirical release measurements prove this CPU sustains `720p15..=45` (`12.88–17.14 ms`) and `1080p15` (`32.64 ms <= 66.67 ms`), while `1080p30` (`37.95 ms > 33.33 ms`) exceeds real-time budget. Capping `AdaptiveScreenPolicy::auto()` at `720p45` / `1080p15` directly prevents selecting unsustainable `1080p30/45` targets.

---

## 6. Validation results

### 6.1 Automated checks executed after final code edit (`d3871d1`)

- `cargo fmt --all --check`: **PASSED** (exit `0`)
- `cargo clippy --locked --all-targets --all-features -- -D warnings`: **PASSED** (exit `0`)
- `cargo clippy --locked --all-targets -- -D warnings`: **PASSED** (exit `0`)
- `python3 .github/scripts/check-dependency-sources.py`: **PASSED** (exit `0`)
- `python3 .github/scripts/check-review-evidence.py`: **PASSED** (exit `0`)
- `cargo test --locked --all-targets --all-features`: **3,028 passed, 0 failed, 36 ignored** (`src/lib.rs`: 2,996 passed / 36 ignored; `src/main.rs`: 22 passed; `macos_menu_labels`: 1; `packaging_macos`: 2; `presence`: 2; `translation_sources`: 3; `update_flags`: 2; `aec_replay`: 0)
- `cargo test --locked --all-targets`: **3,026 passed, 0 failed, 36 ignored** (`src/lib.rs`: 2,996 passed / 36 ignored; `src/main.rs`: 20 passed; integration suites: 10 passed)
- Release benchmark: `cargo test --release --locked benchmark_screen_profiles_and_cycles_release -- --ignored --nocapture`: **PASSED** (all 5 steady-state tiers + fixed baselines + 20-cycle test)

*(Note: Targeted unit tests include `voice_video_upgrade_rejection_timeout_decline_and_downgrade_preserve_voice_call`, `call_ui_renders_video_upgrade_accept_decline_waiting_downgrade_and_screen_stats`, `wallpaper_pick_overrides_dots_and_removal_restores_doodles_and_persists`, `global_wallpaper_preview_uses_global_appearance_not_open_chat`, `a_wallpaper_image_replaces_colour_and_doodles`, and `adaptive_screen_policy_*`.)*

### 6.2 Pending maintainer live tests

All live-account tests remain **PENDING** maintainer confirmation against a real linked session and desktop:
- Outgoing voice→video upgrade (accepted, rejected, timed out, cancelled).
- Incoming voice→video upgrade prompt (`Accept` enabling camera after consent; `Decline` keeping voice call active).
- Active 1:1 `Switch to voice` (`DowngradeToVoice`) vs local camera pause/resume.
- Switching freely between `Theme`/preset colors, `Solid`, `Pattern(Dots)`, custom `Image`, `Use saved image`, `Add doodles`, and `Remove image` across restarts.
- Group-call adaptive screen sharing (`Auto`) showing real `width × height · fps` updates, quality adaptation, camera restoration, minimized sharing continuity, and hang-up cleanup.

---

## 7. Remaining protocol limitations

1. **1:1 personal outbound screen sharing**: Pinned `whatsapp-rust` `8d17998` delegates `start_screen_share`/`stop_screen_share` to group-call control and rejects direct calls. Direct-call outbound screen sharing remains intentionally disabled.
2. **Incoming video upgrade wire rejection**: Pinned `whatsapp-rust` `8d17998` exposes `CallHandle::accept_video` but no `CallHandle::reject_video` / `decline_video`. Clicking `Decline` dismisses the incoming prompt cleanly on this client, keeps the local camera off, and preserves the voice call while awaiting upstream timeout/withdrawal (`CallHandle::reject_video` is the minimal required upstream addition).

---

## 8. Exact maintainer launch command

```sh
cd /home/chandan/Desktop/whatsappRust
scripts/run-test-profile.sh
```
