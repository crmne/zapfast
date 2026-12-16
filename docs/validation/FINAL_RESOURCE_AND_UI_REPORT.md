# Phase 23 — Final Resource Hardening, Screen-Sharing Reliability & UI Polish Report

## 1. Repository State & Scope

- **Branch**: `perf/final-resource-hardening` (created from validated Phase 22 `0d1cb1a`)
- **Implementation commits**:
  - `991557e` — Optimize local GIF compositing memory and weighted concurrency admission
  - `46a2a2f` — Harden screen-sharing portal cancellation, gating, and frame pacing
  - `5d56084` — Polish narrow picker bounds and failed provisional bubble actions
- **Upstream base**: `1926cd8` (`whatsapp-rust` pinned `8d17998`, upstream `v0.22.1`)
- **Non-demo release binary**: `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust` (`86,906,176` bytes at `5d56084`)
- **Scope**: Hardened worst-case local GIF conversion peak memory, asynchronous Wayland ScreenCast portal cancellation and frame pacing, provisional UI retry/remove interaction, and narrow-window picker bounds without altering previous theme/motion architecture or introducing unverified direct-call screen-sharing protocol changes.

---

## 2. Confirmed Defects & Applied Fixes

| Area | Defect / Bottleneck | Fix Applied | Source Locations |
|---|---|---|---|
| Local GIF conversion memory | Full-resolution intermediate `src_rgb` (`48 MiB` at `4096×4096`) + `imageops::resize` buffers (`~10 MiB`), and fixed 2-slot semaphore allowing two 4K conversions (`523,124 KiB` peak RSS) concurrently | Replaced separate alpha compositing + resize with fused zero-intermediate `composite_and_resize_white_rgb` (precomputed bilinear X/Y `SampleTap` weights alpha-blended onto `#FFFFFF` directly into reusable `out_rgb`); replaced plain semaphore with memory-weighted admission (`MAX_CONCURRENT_WEIGHT_MIB = 128`, `conversion_weight_mib(w, h) = (w*h*12 / MiB).clamp(1, 128)`, keeping `MAX_CONCURRENT_CONVERSIONS = 2` for `<= 640px` GIFs while serializing 4K inputs) | `src/backend/local_gif.rs` |
| Screen-sharing startup cancellation & gating | `ScreenSource::open_interactive` blocked inside synchronous `zbus` portal wait and leaked a detached portal-closure watcher thread; rapid cancel-then-restart within the same call generation could let stale attempt `Err(Cancelled)` clear the newer attempt's pending state; frames could enter `FrameLine` before `start_screen_share` signaling completed | Implemented cancellable `open_interactive_async` (`tokio::select!` against `wait_for_cancel` + immediate `org.freedesktop.portal.Request::Close`), async cancellable `watch_portal_closed_async` (no detached blocking thread), `CallRuntime::screen_share_attempt: u64` fencing, and `ScreenCapture::enable_publishing()` / `VideoPipeline::enable_screen_publishing()` `publish_gate` enabled only after `handle.start_screen_share` succeeds | `src/screen/linux.rs`, `src/screen.rs`, `src/calls.rs`, `src/backend/worker.rs`, `src/backend/worker/calls.rs` |
| Screen-sharing frame pacing | Fixed `captured - prev < min_interval` suffered sub-millisecond phase beating against 60 Hz compositor ticks (`9.5`/`13.5` vs `10`/`15` fps) and decoded skipped frames | Added `ScreenSource::read_due_into` with 2 ms phase slack and monotonic `next_due += min_interval`, skipping pixel conversion before resizing when a compositor tick is not yet due | `src/screen.rs`, `src/calls.rs` |
| Failed provisional bubble UX | Phase 19/20 `Action::RetryProvisional` and `Action::DismissProvisional` existed in `model.rs` / `app.rs` without UI triggers in `conversation.rs`; right-clicking provisional bubbles showed archive-only actions (`Reply`, `Delete for me`, etc.) | Added `provisional_menu` (offering `Retry` on `Failed` and `Remove` without archive-only actions) in `context_menu`, plus inline `provisional_failure_actions` pill buttons inside `bubble_frame` for `ProvisionalStage::Failed(_)` | `src/ui/conversation.rs` |
| Narrow-window picker bounds | `picker::show` placed open/closing picker areas via raw `WIDTH` without `FRAME_MARGIN*2` outer dimensions or narrow-viewport width clamping (`< 456` px windows overflowed) | Added `picker_width(screen)` clamping width cleanly inside narrow viewports and switched both open and closing `Area` placement to `place_picker` using outer framed width (`width + FRAME_MARGIN * 2`) | `src/ui/picker.rs` |

---

## 3. Worst-Case GIF Allocation Breakdown & Peak RSS

### Allocation Breakdown (`4096×4096` RGBA -> `640×640` MP4)

1. **Upstream `image-0.25.10` `GifDecoder` (`into_frames`) — Mandatory for disposal/transparency**:
   - Canvas state (`non_disposed_frame`): `4 * w * h` = `64 MiB` at `4096×4096`
   - Yielded composited RGBA frame (`RgbaImage`): `4 * w * h` = `64 MiB`
   - Internal `gif` LZW frame buffer: up to `4 * w * h` = `64 MiB` (`~192 MiB` decoder ceiling)
2. **Eliminated converter allocations in `src/backend/local_gif.rs`**:
   - Removed `src_rgb: Vec<u8>` (`3 * w * h` = `48 MiB` at `4096×4096`)
   - Removed per-frame `image::imageops::resize` temporary image allocations (`~10 MiB`)
   - Replaced with `composite_and_resize_white_rgb` writing straight into reused output-sized `out_rgb` (`640×640×3 = 1.17 MiB`).

### Before vs. After Peak RSS (`phase21_worst_case_gif_memory_probe` & `phase21_local_gif_conversion_benchmark`, Release)

| Workload | Phase 21 / 22 Baseline | Phase 23 Optimized | Delta |
|---|---|---|---|
| **Single `4096×4096` GIF** (`rss_peak_kib`) | `285,024 KiB` (`rss_before 56,712`, `elapsed 416 ms`) | **`175,264 KiB`** (`rss_before 33,528`, `rss_after 45,468`, `elapsed 221 ms`) | **`-109,760 KiB` (`-38.5%` peak)** |
| **Two concurrent `4096×4096` GIFs** (`rss_peak_kib`) | `523,124 KiB` (`rss_before 65,720`, `pd_after 82,488`, `elapsed 538 ms`) | **`224,140 KiB`** (`rss_before 45,468`, `rss_after 93,124`, `pd_after 75,572`, `elapsed 448 ms`) | **`-298,984 KiB` (`-57.2%` peak)** |
| `small_120x90_10f` | `5 ms`, `rss_after 56,504 KiB` | `5 ms`, `rss_before 23,928 -> 28,308 KiB` (`out 21,181 B`) | Parity speed |
| `medium_320x240_40f` (alpha) | `105 ms`, `rss_after 55,932 KiB` | `106 ms`, `rss_before 28,436 -> 28,540 KiB` (`out 442,775 B`) | Parity speed |
| `large_800x600_60f` | `994 ms`, `rss_after 63,076 KiB` | **`676 ms`**, `rss_before 27,788 -> 28,028 KiB` (`out 451,044 B`) | **`-318 ms` (`-32.0%` faster)** |
| `long_160x120_300f` (300 frames) | `229 ms`, `rss_after 60,048 KiB` | `227 ms`, `rss_before 28,028 -> 30,868 KiB` (`out 948,382 B`) | Bounded single-pass reuse |

### Concurrent Conversion Admission Limits

- **`MAX_CONCURRENT_CONVERSIONS = 2`** (overall slot semaphore) AND **`MAX_CONCURRENT_WEIGHT_MIB = 128`** (tokio weighted `Semaphore`, `conversion_weight_mib(w, h) = (w*h*12 / MiB).clamp(1, 128)`):
  - Two typical GIFs (`<= 640×640` / `~4.7 MiB` weight each -> `9 MiB <= 128 MiB`) still convert 2-way concurrently.
  - Any 4K input (`4096×4096` -> `128 MiB` weight) acquires all 128 weight permits and serializes cleanly without sacrificing correctness, transparency compositing, disposal, or `Send as document`.

---

## 4. Screen-Sharing Lifecycle Verification & Sustained Performance

### Lifecycle Hardening (`src/screen.rs`, `src/screen/linux.rs`, `src/calls.rs`, `src/backend/worker/calls.rs`)

- **Portal dialog cancellation & rapid Start/Cancel/Start**: `set_call_screen_share(false)` notifies `cancel_notify` and sets `cancel`, cancelling `open_interactive_async` via `org.freedesktop.portal.Request::Close`; incrementing `screen_share_attempt` rejects late results from cancelled or older attempts (`rapid_screen_share_cancel_and_restart_ignores_stale_attempt`).
- **Late portal response after hang-up / call replacement**: `screen_share_ready` checks generation match, active attempt id, and `screen_share_pending()`; late `Ok(ScreenSource)` instances are `.stop()`ped immediately (`worker_ignores_late_screen_share_for_previous_call_generation`).
- **Signaling gate before frame egress**: `ScreenCapture` starts with `publish_gate = false` and pushes nothing into `FrameLine` until `handle.start_screen_share` succeeds and `enable_screen_publishing()` flips it to `true` (`screen_capture_encodes_annex_b_handles_resize_and_keeps_line_monotonic`).
- **Signaling failure on stop & logout/shutdown**: `stop_screen_share` always stops local `ScreenCapture` (`pipe.stop_screen()`) even when `handle` is absent or signaling fails (`stop_screen_share_without_handle_still_stops_local_capture_and_clears_state`); `CallRuntime::drop` cancels and aborts any in-flight portal task.
- **No disk/log leakage & minimized sharing continuity**: Screen frames remain strictly transient in memory; `App::screen_sharing_active()` (retained from Phase 22) keeps capture alive if minimized while GUI frame scheduling suspends when hidden.

### Sustained Release Encoding Performance (`benchmark_screen_profiles_and_cycles_release`, 4s Window)

| Profile | Start / Stop (ms) | Conv / Enc (ms/frame) | Push / Enc FPS (Phase 22 -> 23) | Dropped / Queue Depth | Bitrate (kbps) | CPU % (1-core / Total 12-core) | RSS / PSS / PD (KiB) | Post-Stop RSS (KiB) |
|---|---|---|---|---|---|---|---|---|
| `480p10` (`854×480@10`) | `0.08` / `39.19` | `1.16` / `14.78` | `60.0` / `9.5 -> 10.0` | `0` / `0` | `160.4` | `12.89%` / `1.07%` | `51,648` / `47,687` / `37,356` | `47,820` |
| `720p15` (`1280×720@15`, **default**) | `0.05` / `43.50` | `2.84` / `30.42` | `60.0` / `13.5 -> 15.0` | `0` / `0` | `54.1` | `13.68%` / `1.14%` | `57,824` / `53,677` / `42,300` | `57,824` |
| `1080p30` (`1920×1080@30` test ceiling) | `0.10` / `44.15` | `6.21` / `56.93` | `60.0` / `21.5 -> 30.0` | `0` / `0` | `89.2` | `36.25%` / `3.02%` | `72,736` / `68,590` / `57,084` | `72,736` |

- **20× Start/Stop cycles (`BENCH_CYCLES`)**: `before_rss_kib=40,756 -> after_rss_kib=44,340`, `before_pd_kib=25,104 -> after_pd_kib=28,624`.
- **Decision**: Retain `720p15` (`PROFILE_720P15`) as default (`30.42 ms/frame` within `66.7 ms` budget and WhatsApp's 720p call limit; `1080p30` requires `56.93 ms` OpenH264 software encoding per frame > `33.3 ms` interval).

---

## 5. Native UI Polish, Animation Protection & System Idle Baseline

### UI Audit & Changes

- **`src/ui/conversation.rs`**: Wired inline `Retry` (`Action::RetryProvisional`) and `Remove` (`Action::DismissProvisional`) pill buttons (with error reason hover text) inside `bubble_frame` for `ProvisionalStage::Failed(_)`, and added `provisional_menu` in `context_menu` so right-clicking a provisional message offers `Retry`/`Remove` without archive-only actions. Verified `src/ui/about.rs` alignment/links (`Chandan`, `chandan0000001`, `t.me/coder_chandan`, `ZapFast` attribution, MIT notices) and `src/ui/call.rs` aspect-ratio fitting + unsupported-mode gating.
- **`src/ui/picker.rs`**: Added `picker_width(screen)` and routed open/closing `Area` geometry through `place_picker` using outer framed size (`width + FRAME_MARGIN * 2`), fixing overflow below `456` px window width.
- **Screenshots**: No image artifacts were placed inside `docs/` so `.github/scripts/check-review-evidence.py` stays clean; UI changes are covered by headless egui + AccessKit tests.

### Animation & Resource Regression Checks (Release)

- **`phase19_motion_and_latency_benchmark`**: `sticker_pending_median_us=896`, `gif_pending_median_us=875`, `active_frame_max_us=1803`, `active_frame_mean_us=792`, `settled_repaint_delay_ms=20`, `capped_entrances=32`, `capped_autoplay=32`.
- **`phase20_provisional_stress_and_eviction_benchmark`**: `hot_100_retained_provisional=24`, `spray_100_conversations=8`, `spray_100_protected_chats=4`, `total_resident_msgs=804`, `active_motion_when_minimized=4`, `stress_elapsed_ms=14`.
- **Same-profile 60s `--start-hidden` idle soak (disposable temp XDG profile, zero concurrent builds)**:
  - Phase 22 (`0d1cb1a`): `ticks=2` (`0.0333%` 1-core / `0.0028%` total), Start `Rss 57,060 / Pss 52,215 / PD 11,120 KiB` -> End `Rss 57,372 / Pss 52,528 / PD 11,112 KiB`.
  - Phase 23 (`5d56084`): `ticks=2` (`0.0333%` 1-core / `0.0028%` total), Start `Rss 54,868 / Pss 49,914 / PD 10,852 KiB` -> End `Rss 55,192 / Pss 50,238 / PD 10,856 KiB`.

---

## 6. Validation Summary

- `cargo fmt --all --check`: **PASSED**
- `python3 .github/scripts/check-dependency-sources.py`: **PASSED**
- `python3 .github/scripts/check-review-evidence.py`: **PASSED**
- `cargo clippy --locked --all-targets --all-features -- -D warnings`: **PASSED** (`0` warnings)
- `cargo test --locked --all-targets`: **3,008 passed, 0 failed, 36 ignored** (`2,978` lib + `20` bin + `1` macos_menu_labels + `2` packaging_macos + `2` presence + `3` translation_sources + `2` update_flags)
- `cargo test --locked --all-targets --all-features`: **3,010 passed, 0 failed, 36 ignored** (`2,978` lib + `22` bin + `1` macos_menu_labels + `2` packaging_macos + `2` presence + `3` translation_sources + `2` update_flags)
- Added regression tests (`+7` over Phase 22's `3,003`):
  - `backend::local_gif::tests::weighted_admission_and_fused_alpha_resize_behave_accurately`
  - `backend::worker::calls::tests::rapid_screen_share_cancel_and_restart_ignores_stale_attempt`
  - `calls::screen_share_tests::read_due_into_paces_steady_target_without_skipping_jittered_ticks`
  - `calls::screen_share_tests::stop_screen_share_without_handle_still_stops_local_capture_and_clears_state`
  - `ui::picker::pack_tests::narrow_viewport_clamps_picker_width_inside_screen`
  - `ui::conversation::tests::failed_provisional_bubble_offers_retry_and_remove_buttons`
  - `ui::conversation::tests::provisional_context_menu_offers_retry_and_remove_without_archive_actions`
- Non-demo `cargo build --release --locked`: **PASSED** (`86,906,176` bytes at `5d56084`)
- **Unexecuted / live tests (PENDING maintainer confirmation)**: Real-account messaging, local inline GIF / raw document fallback delivery, recipient-side playback, Failed-send Retry/Remove under network loss, 1:1 inbound screen share, Wayland ScreenCast group outbound screen share / portal cancel / camera restoration / minimized continuity / hang-up cleanup, minimized notifications, network reconnection, session restoration, and Dolphin host-theme verification.

---

## 7. Remaining Protocol Limitations & Blockers Before Consolidation

- **1:1 direct-call outbound screen sharing**: Upstream pinned `whatsapp-rust` `8d17998` (and latest inspected upstream `56b2054`) routes `start_screen_share` / `stop_screen_share` exclusively through `GroupControl`, returning an error on 1:1 calls. Remains intentionally unsupported here until upstream adds direct-call signaling.
- **Simultaneous camera + screen share & system-audio capture**: Upstream VoIP exposes one outbound video stream (`LocalVideoSource`); screen sharing replaces camera and restores `camera_before_screen` afterwards. System audio sharing remains out of scope.
- **Non-Linux desktop capture**: Screen capture is implemented natively on Linux via Wayland `org.freedesktop.portal.ScreenCast` + PipeWire (`cfg(target_os = "linux")`). Windows/macOS outbound screen-share backends remain unimplemented.
- **Blocker before branch consolidation into `main`**: Pending maintainer completion of the live interactive checklist in Section 8 below.

---

## 8. Consolidated Maintainer Launch Command & Live Verification Checklist

### Launch & Monitoring (`scripts/run-test-profile.sh`)

```sh
# Confirm no previous instance is active (verified none running at report time):
pgrep -a whatsappRust || true

# Launch non-demo release build on isolated linked profile (~/.local/share/whatsappRust-test-profile/default):
cd /home/chandan/Desktop/whatsappRust
scripts/run-test-profile.sh
```

Monitor in a second terminal with exact spawned PID:

```sh
PID=$(pgrep -n -x whatsappRust)
scripts/monitor-resources.sh "$PID" 5 0 ~/.cache/monitor-phase23.csv \
  ~/.local/share/whatsappRust-test-profile/default/state
```

### Consolidated Live Checklist (All Unexecuted Live Items Marked Pending)

- [x] **Previously confirmed (pre-Phase 18)**: QR linking, chat history sync, video calling, custom themes & developer credits.
- [ ] Text & static/animated sticker sending (immediate optimistic bubble, animation smoothness, receipt sync).
- [ ] Local inline GIF sending without a GIPHY key + recipient-side inline animated playback.
- [ ] Explicit `Send as document` fallback preserving original `.gif` file.
- [ ] Failed-send inline & context-menu `Retry` and `Remove` actions under offline/network drop.
- [ ] Smooth follow-to-latest scrolling & immediate mouse-wheel / Up interruption.
- [ ] 1:1 video call inbound screen share aspect-ratio fitting (peer sharing from phone).
- [ ] Group video call outbound screen share (portal picker consent, active indicator, recipient legibility).
- [ ] Portal permission cancellation & denial recovery (no stalled pending indicator or dropped call).
- [ ] Camera state restoration after Stop sharing.
- [ ] Screen-sharing stream continuity while window is minimized, plus immediate capture cleanup on hang-up.
- [ ] Desktop notifications while minimized + reconnect & restart/session restoration.
- [ ] Dolphin file-manager dark/light theme matching host KDE Plasma theme.
