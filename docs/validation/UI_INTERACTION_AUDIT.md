# Phase 18 — Native UI, Animation, and Missing Feature Investigation

Date: 2026-12-16
Branch: `investigation/ui-and-interaction-quality` (branched from `validation/interactive-testing` `790813f`; upstream base `1926cd8`, `whatsapp-rust` rev `8d17998`).

This document records the investigation results, confirmed root causes, minimal validated fixes, feasibility assessments, proposed animation architecture, and items awaiting maintainer approval. **No private chats, credentials, or API keys were accessed or exposed. No global KDE/Qt/system settings were modified.**

---

## Executive Summary

| Issue | Status | Root Cause / Finding | Applied Change |
|---|---|---|---|
| **A — Dolphin white background** | **FIXED** (isolated profile) | `scripts/run-test-profile.sh` overrides `XDG_CONFIG_HOME` to an empty directory without `kdeglobals`. Child `dolphin` processes inherit that override: `plasma-integration` still reads `ColorScheme=BreezeDark` via `XDG_CONFIG_DIRS` (dark sidebar/chrome) and KWin draws a dark title bar, while `KColorScheme::View` reads `[Colors:View]` directly from `$XDG_CONFIG_HOME/kdeglobals` and falls back to `#ffffff` white. Normal non-profile runs are unaffected. | `scripts/run-test-profile.sh` preserves host XDG values in `WHATSAPPRUST_HOST_XDG_*`; `src/opener.rs` restores them on external app child commands while keeping `whatsappRust` isolated. |
| **B — Missing screen sharing** | **UNSUPPORTED (1:1) / PARTIAL (library)** | `whatsappRust` has no screen-capture UI or source. `whatsapp-rust` (`8d17998`) parses incoming `screen_share` stanzas for 1:1 and group calls, but `CallHandle::start_screen_share`/`stop_screen_share` only supports **active group video calls** and fails on 1:1 calls (`"call is not an active group call"`). Single outbound video stream only (camera replacement, not simultaneous dual streams). | Investigation & feasibility report only (no decorative button added). |
| **C — GIPHY API key error** | **CONFIRMED & FIXED (misleading state)** | Source/local builds ship with `BUILT_IN_GIPHY_KEY = None` (`.github/workflows/release.yml` injects `ZAPFAST_GIPHY_KEY` only in CI). Opening the GIF tab without a key still fired `SearchGifs("")`, returning `bad_key: true`, causing `picker.rs` to show **both** *"GIF search needs a GIPHY API key."* and *"This GIPHY API key was rejected."* even when no key was ever entered. | Guarded tab-switch auto-search on `effective_giphy_key().is_some()`, set `bad_key: false` when `key.is_empty()`, and gated `bad_key` UI on `has_key`. |
| **D — Abrupt send/insert UX** | **CONFIRMED (root causes & proposal)** | (1) Text/sticker/GIF sends insert rows at full opacity with zero entrance transition; (2) `ScrollArea` explicitly sets `.animated(false)` and `ScrollAnimation::none()`; (3) `send_sticker` delays `Event::MessageAdded` until after full network upload RTT; (4) `send_gif` delays `Event::MessageAdded` until after GIPHY MP4 download + poster decode + WhatsApp media upload RTT; (5) GIF/animated-sticker bubbles only animate on pointer hover and start with static posters/placeholders. | Root causes measured/traced and event-driven animation architecture proposed (no broad rewrite applied in Phase 18). |
| **E — About section alignment** | **FIXED** | `detail_row` in `src/ui/about.rs` used `allocate_ui_with_layout(vec2(118.0, 0.0), ...)` without `set_min_width`, shrinking each label cell to its text width and staggering every value column; `Original project` was outside `detail_row`; font sizes mixed `12.5` and `13.0`; rows used unwrapped `ui.horizontal`. | Unified `detail_row` using measured `label_column_width`, `set_min_width`, uniform `13.0` typography, `horizontal_wrapped` values, narrow-width stacking, and aligned `Original project`. |
| **F — Remaining ZapFast branding** | **FIXED** | Multiple user-facing strings (Custom title bar description, QR login title, empty chat screen, locked screen, dialogs, shortcuts, tray/call notifications, Linked Devices name, archive/export messages) still showed `"ZapFast"`. | Updated user-facing branding to `whatsappRust` while preserving attribution (`Based on ZapFast...`), MIT copyright, `THIRD-PARTY-NOTICES.md`, `UPSTREAM.md`, and `assets/i18n/` untouched. |

---

## Issue A — Dolphin White Background

### Observed behaviour
When Dolphin is opened from `whatsappRust` during interactive test-profile use, its KWin title bar and Places sidebar render dark (matching the KDE Breeze Dark desktop theme), while the main file-content area renders stark white (`#ffffff`).

### Reproduction steps
1. Run `whatsappRust` via `scripts/run-test-profile.sh` (which sets `XDG_CONFIG_HOME=~/.local/share/whatsappRust-test-profile/default/config`).
2. Trigger **Open folder** (e.g. Settings → Files → Open folder, Settings → Appearance → Open themes folder, or an external file/folder opener falling back from D-Bus).
3. Observe Dolphin: dark window frame/sidebar, white central file-list view. Note also that `$profile/config/dolphinrc`, `$profile/data/dolphin/`, and `$profile/config/BraveSoftware/` are created inside the test profile.

### Confirmed root cause
1. `scripts/run-test-profile.sh` exports `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME`, and `XDG_RUNTIME_DIR` pointing inside `~/.local/share/whatsappRust-test-profile/<name>/` so `directories::ProjectDirs` isolates `whatsappRust`.
2. `src/app.rs` (`Action::OpenFile`, `Action::OpenFolder`, `Action::OpenThemesFolder`) and `src/opener.rs` (`open_or_reveal`, `open_link`, `show_in_folder` fallback) spawned `open::that_detached` / `open::that` / `xdg-open` / `gio`, which launch Dolphin (`org.kde.dolphin.desktop` uses `Exec=dolphin %u`, not D-Bus-activated `DBusActivatable`) as a **child process** inheriting `XDG_CONFIG_HOME=$profile/config`.
3. Verified via a direct Qt6/KF6 `KColorScheme` probe against the host KDE 6 environment (`dolphin 26.12.0-1`, `plasma-integration 6.8.4-1`, `qt6-base 6.12.1-2`):
   - **Normal environment** (`XDG_CONFIG_HOME` unset → `~/.config/kdeglobals` present with `[Colors:View] BackgroundNormal=20,22,24`):
     `QApp Window=#202326 Base=#141618` | `KCS Window=#202326 View=#141618`.
   - **Test-profile environment** (`XDG_CONFIG_HOME=.../whatsappRust-test-profile/default/config` — no `kdeglobals`):
     `QApp Window=#202326 Base=#141618` | `KCS Window=#eff0f1 View=#ffffff`.
   - Isolating one variable at a time proved **`XDG_CONFIG_HOME` alone** causes `KCS View=#ffffff` (`XDG_DATA_HOME` and `XDG_RUNTIME_DIR` both kept `KCS View=#141618`).
4. Why the split appearance occurs: `plasma-integration` (`KDEPlasmaPlatformTheme6.so`) reads `ColorScheme=BreezeDark` from `XDG_CONFIG_DIRS` (`/home/chandan/.config/kdedefaults/kdeglobals`) and resolves `/usr/share/color-schemes/BreezeDark.colors` into `QApplication::palette()`, keeping Qt widgets/sidebar dark (`#202326`/`#141618`). Dolphin's main item view reads `KColorScheme(QPalette::Active, KColorScheme::View)` from `$XDG_CONFIG_HOME/kdeglobals` directly; missing `[Colors:View]` falls back to `#ffffff`.
5. **Normal execution** (`whatsappRust` launched outside `scripts/run-test-profile.sh`) does **not** override `XDG_CONFIG_HOME` and is unaffected. `rfd::FileDialog` and `org.freedesktop.FileManager1` D-Bus `ShowItems` (when `plasma-dolphin.service` handles it) run in systemd user services with the real session environment and are also unaffected.

### Exact source locations
- `scripts/run-test-profile.sh` (lines 62–72): XDG exports.
- `src/opener.rs`: `open_detached`, `configure_external_command`, `attempts`, `open_link`, `show_in_folder`.
- `src/app.rs`: `Action::OpenFile` (line 9536), `Action::OpenFolder` (line 9575), `Action::OpenThemesFolder` (line 11382).

### Applied changes
1. `scripts/run-test-profile.sh` now records the caller's original XDG environment variables in `WHATSAPPRUST_HOST_XDG_ACTIVE=1` and `WHATSAPPRUST_HOST_XDG_{CONFIG_HOME,DATA_HOME,STATE_HOME,CACHE_HOME,RUNTIME_DIR}` before overriding `XDG_*` for `whatsappRust`.
2. `src/opener.rs` adds `configure_external_command` and `open_detached`: when `WHATSAPPRUST_HOST_XDG_ACTIVE=1`, external launcher `Command`s (`gio`, `xdg-open`, `open::commands` for files, folders, themes folder, and URLs) restore the host `XDG_*` variables (removing variables that were originally unset/empty) and strip `WHATSAPPRUST_HOST_XDG_*` from the child process. In normal non-profile runs (`WHATSAPPRUST_HOST_XDG_ACTIVE` unset), it is a no-op.
3. `src/app.rs` routes `Action::OpenFile`, `Action::OpenFolder`, and `Action::OpenThemesFolder` through `crate::opener::open_detached`.

### Before/after measurements & test results
- Before: spawning under `XDG_CONFIG_HOME=$profile/config` yielded `KCS View=#ffffff` and created `dolphinrc` / `BraveSoftware` in `$profile/config`.
- After: `opener::tests::external_commands_restore_host_xdg_only_when_test_profile_is_active` passes; `scripts/run-test-profile.sh --dry-run` passes; `whatsappRust` keeps all config/state/cache/runtime dirs isolated under `$profile`.
- **Remaining blocker**: Maintainer visual re-check of Dolphin opened from a live `scripts/run-test-profile.sh` session (note: previously created `$profile/config/dolphinrc` / `BraveSoftware` remain harmless unless cleared by the maintainer).

---

## Issue B — Missing Screen Sharing During Video Calls

### Observed behaviour
The active video call surface (`src/ui/call.rs`) shows Microphone (with device menu), Camera (with device menu), Speaker (with device menu), and Hang up buttons, with no screen-sharing control.

### Investigation findings & exact source locations
1. **Is screen sharing hidden in `whatsappRust`?**
   No. `src/ui/call.rs:500-607` (`controls`), `src/calls.rs`, `src/camera.rs`, and `src/backend/worker/calls.rs` contain zero screen-sharing UI, capture, or `ScreenShareChanged` handling.
2. **Protocol & library support in pinned `whatsapp-rust` (`rev = 8d17998`)**:
   - Wire stanza builders/parsers exist: `wacore::stanza::group_call::{build_screen_share, parse_screen_share}` and `CallAction::ScreenShare` (`screen_share` stanza with `screenshare_state`, `version="2"`, optional `screen_share_id`).
   - Incoming signaling (`src/voip/call_ingress.rs:730-801`) handles `CallAction::ScreenShare` for **both** group video calls and active 1:1 video calls (`direct_screen_share_peer`), emitting `CallEvent::ScreenShareChanged { participant, screen_share }`.
   - **Outbound signaling (`CallHandle::start_screen_share`, `CallHandle::stop_screen_share` in `src/voip/facade.rs:4503-4530`) is group-video-only**: both delegate to `GroupControl::set_screen_share_for_generation` (`src/voip/group_control.rs:217-294`), which rejects 1:1 calls with `Err(CallError::Media("call is not an active group call"))` and sends the stanza to `Jid::new(call_id, Server::Call)` rather than the 1:1 peer's JID. It also requires `VideoState::Enabled`.
3. **Separate camera + screen streams vs camera replacement**:
   Only **camera replacement** (single outbound `VideoSource` / SSRC) is supported. `wacore::voip_control` has one `VideoControl`, one `VideoSource` stream, and one outbound H.264 encoder/RTP path; `group_control.rs:290` and `call_ingress.rs:785` explicitly document that screen sharing replaces the ordinary video plane and requests an IDR keyframe (`VideoControl::RequireKeyframe`).
   However, `whatsappRust`'s `src/calls.rs:924-971` already wraps capture behind a persistent `FrameLine` (`LocalVideoSource`) that keeps monotonic RTP timestamps across camera pause/resume, which can switch between a camera producer and a screen-capture producer without dropping the call.
4. **Desktop capture & Linux Wayland feasibility**:
   - **Feasible on Linux Wayland (and X11 via portal)** using `org.freedesktop.portal.ScreenCast` (`CreateSession` → `SelectSources` → `Start`, showing the compositor's mandatory OS consent picker) + `OpenPipeWireRemote` + PipeWire video stream.
   - `zbus` (5.19.0) and `pipewire` (0.10.1) + `libspa` are **already in `Cargo.lock`** (via `fastframe-audio`), though not yet declared directly in `Cargo.toml` for video.
   - Because `AGENTS.md` requires cross-platform support (Linux, Windows, macOS), an eventual implementation requires `ScreenCaptureKit` (macOS) and `Windows.Graphics.Capture` (Windows) alongside PipeWire/portal (Linux), plus `openh264` Constrained Baseline encoding (which `src/calls.rs` already uses, needing higher/adaptive content-aware sizing or framerate tradeoff for sharp screen text within WhatsApp's bitrate ceiling).

### Feasibility & proposed architecture
1. **Upstream `whatsapp-rust` PR**: Add 1:1 support in `CallHandle::start_screen_share` / `stop_screen_share` (targeting `self.peer_jid()` when `session.is_video` is true) and, if starting from a voice call, sequence `start_video` → `start_screen_share`.
2. **Capture abstraction (`src/screen.rs`, mirroring `src/camera.rs`)**:
   - Linux: D-Bus `org.freedesktop.portal.ScreenCast` (user-initiated consent dialog) → PipeWire stream → BGRA/RGBx/NV12 to `I420` (`camera::fit_even`).
   - macOS / Windows: platform capture backends behind the same `Read` / `I420` trait.
   - No background capture ever starts without explicit button click + OS portal/system permission grant.
3. **Engine / UI integration**:
   - `FrameLine` swaps active producer (`CameraCapture` ↔ `ScreenCapture`), calls `force_keyframe()` + `start_screen_share` / `stop_screen_share`.
   - Handle `CallEvent::ScreenShareChanged` in `src/backend/worker/calls.rs` → `CallUpdate` so screen-share tiles avoid cropping and show a clear sharing badge.
4. **Applied changes**: None (no non-functional decorative button added, per Phase 18 rules).

---

## Issue C — GIPHY API Key & GIF Search Failure

### Observed behaviour
Opening the GIF tab in the picker displays both:
- `"GIF search needs a GIPHY API key."`
- `"This GIPHY API key was rejected."`

### Reproduction steps
1. Build locally without `WHATSAPPRUST_GIPHY_KEY` or `FASTSAPP_GIPHY_KEY` set, and leave Settings → System → GIPHY API key blank.
2. Open any chat → Emoji/GIF/Stickers button → click **GIF**.

### Confirmed root cause
1. `BUILT_IN_GIPHY_KEY` (`src/settings.rs:762-765`) reads `option_env!("WHATSAPPRUST_GIPHY_KEY")` falling back to `option_env!("FASTSAPP_GIPHY_KEY")`. Neither is set in local builds (`.github/workflows/release.yml:14` still references `secrets.ZAPFAST_GIPHY_KEY || secrets.FASTSAPP_GIPHY_KEY` and is CI-only). Thus `effective_giphy_key()` returns `None`.
2. **Confirmed defect**: `Action::TogglePicker(PickerTab::Gifs)` (`src/app.rs:10280`) unconditionally pushed `Action::SearchGifs(String::new())` even when `effective_giphy_key()` was `None`. `worker::search_gifs` (`src/backend/worker.rs:15578`) treated `key.is_empty()` as `GifError { message: "GIF search needs a GIPHY API key.", bad_key: true }`. Then `src/ui/picker.rs:1099-1115` saw `bad_key == true` and rendered **both** `"GIF search needs a GIPHY API key."` (red error line) **and** `"This GIPHY API key was rejected. Create a free key at developers.giphy.com and paste it here. It is saved in your settings."` — even when the user had never entered any key.
3. **HTTP error handling (`src/backend/worker.rs:15608-15637`)**: HTTP 401/403 and `meta.status` 401/403 properly set `bad_key: true` (`"GIPHY rejected the API key (error {code})."`). Other errors (network, 429 rate limit, 5xx) set `bad_key: false`.
4. **Independent tabs & local GIFs**:
   - Emoji and Stickers tabs (`src/ui/picker.rs:111-120`) remain completely usable when GIPHY has no key or fails.
   - Local `.gif` files (`image/gif`) attached via the composer file picker are **not** converted to inline WhatsApp GIFs (`video/mp4` with `gif_playback: true`): `prepare_media` (`src/backend/worker.rs:15333-15456`) sends `image/gif` via `prepare_document` (`Content::Document`) because `whatsappRust` does not transcode `.gif` → `.mp4` locally.

### Applied changes
- `src/app.rs:10278-10283`: only auto-fetch trending GIFs on switching to `PickerTab::Gifs` when `self.settings.effective_giphy_key().is_some()`.
- `src/backend/worker.rs:15578-15583`: return `bad_key: false` when `key.is_empty()`.
- `src/ui/picker.rs:1099-1105`: compute `has_key = app.settings.effective_giphy_key().is_some()` and `bad_key = has_key && app.gif_error.as_ref().is_some_and(|e| e.bad_key)` so missing keys never show the `"rejected"` copy, and clearing a bad key immediately switches back to the missing-key prompt.
- `src/demo.rs`: added `opening_gif_tab_without_key_prompts_without_saying_rejected`.

### GIF provider configuration assessment
- **GIPHY**: Official public API requires a per-app API key (`api.giphy.com/v1/gifs/{trending,search}`). Free beta keys are rate-limited (e.g. hourly/daily caps) and GIPHY's terms prohibit embedding a shared/production key in open-source source trees. Legitimate options: (1) user-supplied free key via `developers.giphy.com` pasted in the GIF picker or Settings → System → GIPHY API key (persisted in `settings.json`); (2) CI-injected `WHATSAPPRUST_GIPHY_KEY` at release build time (updating `.github/workflows/release.yml` when releases are enabled).
- **Alternatives**: Tenor (`tenor.googleapis.com/v2`) also requires a Google Cloud API key and has strict key-protection/quota rules (v1 deprecated); Gfycat shut down in 2023. No legitimate unauthenticated public GIF search provider exists that avoids API key terms.

---

## Issue D — Message, Sticker, and GIF Sending Visual Abruptness

### Observed behaviour
Sending text messages, stickers, and GIFs feels visually abrupt: sent messages snap into the bottom of the transcript, stickers have a noticeable silent pause before appearing, and GIFs have a multi-second delay before snapping in as a static poster with an external-link overlay.

### Traced end-to-end send paths & confirmed causes
1. **Missing visual entrance & scroll transitions (all sends)**:
   - `app::send_text` (`src/app.rs:7980-8039`) clears the draft and dispatches `Command::SendText`, calling `follow_outgoing()` (`self.scroll_to_bottom = true` when `self.at_bottom`). No optimistic UI item exists; `worker::send_text` (`src/backend/worker.rs:10853`) persists `Delivery::Pending` into SQLCipher and emits `Event::MessageAdded`, which merges into `Conversation.messages` and draws at full size/opacity on the next frame.
   - `src/ui/conversation.rs:3606` and `:4460` set `ScrollArea::animated(false)` and `scroll_to_rect_animation(..., ScrollAnimation::none())` deliberately to avoid fighting `keep_place` row-height compensation and `KeyScroll`. Thus scroll-to-bottom jumps instantaneously in 1 frame.
2. **Sticker sending delay (`src/app.rs:10498`, `src/backend/worker.rs:13394-13446`)**:
   - Clicking a sticker does **not** close the picker, shows no pending bubble, and spawns an async task that reads the WebP, inspects frames, **uploads the full encrypted sticker to WhatsApp media servers (`prepare_sticker` → `client.upload`, line 15508)**, and copies to cache **before** sending `Command::Outbound` → `store_message` → `Event::MessageAdded`. Thus the user sees **zero chat feedback** for the full network upload RTT (typically 300–1500 ms), then an abrupt pop-in.
   - Animated WebP stickers in bubbles (`src/ui/conversation.rs:11260`) use `view.animate && (sounding || response.hovered())`, so newly sent animated stickers sit static unless hovered, and first hover decodes frame 0 (`Icon::Sticker` placeholder → poster → full frames).
3. **GIF sending delay & static playback (`src/app.rs:10544`, `src/backend/worker.rs:13449-13512`)**:
   - `Action::SendGif` closes the picker and shows a `"Sending GIF…"` toast, then spawns an async task that **first**: (a) downloads the full MP4 from GIPHY (`13469`), (b) runs `animation::poster(&bytes)` + JPEG thumbnail encode (`15386`), and (c) uploads the full encrypted MP4 to WhatsApp (`15397`) **before** `Command::Outbound` → `store_message` → `Event::MessageAdded`. That creates **two sequential network transfers + decode** (typically 1–4 s) before any bubble enters the chat!
   - Once inserted, `src/ui/conversation.rs:11750-11755` sets `animate = view.animate && response.hovered()`: unhovered GIFs in chat show a static frame with an `Icon::ExternalLink` circle overlay (`11834`) and only animate while hovered (with an `ffmpeg`/decoder decode latency on first hover).
4. **Composer expansion (`src/ui/conversation.rs:1784-2043`)**:
   - Draft height is pre-measured via `bidi::layout_editor` and `request_discard("composer height changed")` so line wraps do not lag by 1 frame, snapping cleanly between 1–6 rows.
5. **Existing motion infrastructure (`fastframe_ui::motion`, `src/motion.rs`, `src/theme.rs:743`)**:
   - `src/theme.rs:743` sets `style.animation_time = 0.12`. `fastframe_ui::motion` already supports `Speed::Quick` (150 ms), `Speed::Standard` (200 ms), `Curve::EaseOut` / `Curve::Enter`, `reduced_motion(ui)` (`animation_time <= 0.0`), and screen-reader `STEP = 100 ms` pacing.

### Measurement baseline (release build, synthetic demo)
- Warm `--demo-shot` startup: **221 ms**.
- `60s` minimized soak (`scripts/minimized-soak.py 60`): RSS `148,948 KB` → `152,804 KB`, `Private_Dirty` `38,084 KB` → `40,596 KB` (stable; note Phase 14/16 1800s soak showed ~0.008% core CPU at steady state).
- Latency breakdown by component:
  - UI frame / `merge()` at 1,200-message cap: **~95 µs/page** (`BOUNDED_HISTORY_REPORT.md`).
  - Text send local round-trip (channel + SQLCipher insert + frame): single-digit milliseconds; visual abruptness is **category (1) missing transition + (3) instant scroll jump**, not decode or protocol delay.
  - Sticker send delay: dominated by **network upload RTT before local row insertion** + hover-only animated playback (**categories 1, 2, 5, 6**).
  - GIF send delay: dominated by **GIPHY MP4 download + poster decode + WhatsApp upload before local row insertion** + hover-only playback (**categories 1, 2, 4, 6**).

### Proposed event-driven animation architecture & resource budget (for Phase 19)
1. **Immediate local pending bubbles for Sticker & GIF sends** (eliminates perceived 1–4 s stall without delaying network transmission):
   - Insert an optimistic local `Delivery::Pending` row (backed by the local sticker WebP path or already-cached GIPHY preview/still) immediately on send, updated in place when upload/send completes or fails. Keep `Command::Outbound` / `send_outgoing` asynchronous on tokio.
2. **Short, bounded entrance & scroll transitions (140–180 ms)**:
   - **Message bubble entrance**: Track a small bounded `HashMap<MessageId, f64>` (capped e.g. ≤32 active entries, pruned on completion and on chat switch/eviction) keyed by insertion timestamp for newly sent (and optionally visible live incoming) messages while `at_bottom`. Interpolate vertical slide (`6–8 pt`) + alpha (`0.0 → 1.0`) over **150 ms** (`Curve::Enter` / `EaseOut`).
   - **Smooth scroll-to-latest**: When `follow_outgoing` triggers and `!scroll_forced`, ease `ScrollArea` offset over **160 ms** (`EaseOut`), immediately cancelled by any pointer wheel/drag, `KeyScroll`, or jump highlight, and skipped during `keep_place` / `unread_divider` placement.
   - **Picker open/close & media reveal**: 140 ms fade/slide (`Speed::Quick`), plus 150 ms cross-fade from thumbnail/poster to decoded animated texture on completion.
   - **Sticker/GIF settle**: Optional brief **1-loop or 1.5 s** auto-play on newly sent/arrived GIFs/animated stickers (only while `window_focused` and visible in viewport), then pausing to poster until hovered, preserving the 20 s idle eviction and 450-frame budget in `src/animation.rs`.
3. **Strict resource & idle guarantees**:
   - Repaint scheduling uses `ctx.request_repaint_after(Duration::from_millis(16))` (or `motion::STEP` = 100 ms when screen reader attached) **only while active transitions exist, the row is visible (`ui.is_rect_visible`), and `!app.window_hidden` / window is not minimized**.
   - Completion (`elapsed >= duration`) immediately removes the animation entry and stops requesting repaints → **0% idle/minimized CPU overhead**.
   - Zero message/texture buffer duplication: animates only layout offset/opacity on existing `Message` / `TextureHandle`.
   - Zero blur shaders or continuous background tickers.
   - **Reduced motion**: Respect `ui.style().animation_time <= 0.0` (`fastframe_ui::motion::reduced_motion(ui)`), plus optional OS reduced-motion detection (`AnimationDurationFactor == 0` / `enable-animations == false`) → all durations snap to `0 ms`.

---

## Issue E — About Section Alignment

### Observed behaviour
In `About` (`Dialog::About` and Settings → About), labels and values did not align vertically: `"Chandan"` started farther right than `"chandan0000001/whatsappRust"`, `"@coder_chandan"`, `"0.22.1"`, `"1926cd8"`, and `"a49f858"`; `"Original project"` had no column alignment at all; labels used `12.5` pt while values mixed `12.5` and `13.0` pt; and unwrapped `ui.horizontal` rows could clip on narrow widths.

### Confirmed root cause
In `src/ui/about.rs`:
1. `detail_row` called `ui.allocate_ui_with_layout(vec2(118.0, 0.0), ...)` without `ui.set_min_width(label_width)` — egui 0.38 shrinks `allocate_ui_with_layout` to the child widget's actual width (`"Developer"` vs `"Build"`), shifting every value column to a different X coordinate.
2. `based_on` placed `"Original project · crmne/zapfast · @crmne"` in a raw `ui.horizontal` outside `detail_row`.
3. `detail_row` used `12.5` pt for labels while `link`, `DEVELOPER_NAME`, and `Version` used `13.0` pt.
4. `developer`, `based_on`, `licence`, and `detail_row` used non-wrapping `ui.horizontal`.

### Inherited version numbering
- `identity::VERSION` (`env!("CARGO_PKG_VERSION")` = `"0.22.1"`) comes from `Cargo.toml:3` (inherited from upstream ZapFast `v0.22.1`, unchanged per Phase 18 rules).
- `build.rs` embeds `WHATSAPPRUST_UPSTREAM_REVISION` (`refs/remotes/upstream/main` → `1926cd8...`) and `WHATSAPPRUST_BUILD_REVISION` (`HEAD`) at build time. (Minor note: `build.rs` does not emit `cargo:rerun-if-changed=.git/HEAD`, so `BUILD_REVISION` only updates when `build.rs` or env changes.)

### Applied changes
Refactored `src/ui/about.rs`:
- Added `label_column_width` measuring visible/localized labels at `DETAIL_FONT_SIZE` (`13.0` pt).
- Updated `detail_row` to enforce `set_min_width(label_width)` + `set_max_width(label_width)` on the left label column, `ui.horizontal_top` alignment, `ui.horizontal_wrapped` on the value column, and automatic vertical stacking when `available_width < label_width + COLUMN_GAP + 140.0`.
- Moved `"Original project"` into `detail_row`; wrapped `licence` with `ui.horizontal_wrapped`; unified all detail labels, separators, values, and links on `13.0` pt.
- Added `demo::tests::about_dialog_aligns_labels_and_value_columns` asserting exact X alignment of all labels and all value columns via AccessKit bounds.

### Before/after screenshots (stored in `/tmp/whatsappRust-phase18/`, not committed)
- Before: `/tmp/whatsappRust-phase18/about-before.png`
- After (dark): `/tmp/whatsappRust-phase18/about-after.png`
- After (light): `/tmp/whatsappRust-phase18/about-light-after.png`
- After (narrow 640×700): `/tmp/whatsappRust-phase18/about-narrow-after.png`

---

## Issue F — Remaining Upstream Branding

### Observed behaviour
Settings → Appearance → Custom title bar showed *"Draw ZapFast's own title bar and window buttons instead of the desktop's."* Additional user-facing screens and messages (QR login screen, empty conversation view, lock screen, dialogs, shortcuts, update prompts, call notifications, Linked Devices name, archive/export/error messages) still displayed `"ZapFast"`.

### Applied changes
Audited all string literals across `src/` and `tests/`, updating accidental user-facing `"ZapFast"` references to `whatsappRust` / `identity::DISPLAY_NAME` across:
- `src/ui/settings.rs`, `src/ui/login.rs`, `src/ui/conversation.rs`, `src/ui/lock.rs`, `src/ui/dialogs.rs`, `src/ui/keys.rs`, `src/ui/labels.rs`, `src/ui/image_preview.rs`, `src/ui/mod.rs`, `src/ui/update.rs`
- `src/app.rs`, `src/app/calls.rs`, `src/calls.rs`, `src/macos.rs`, `tests/macos_menu_labels.rs`
- `src/archive/encryption.rs`, `src/archive/chat_export.rs`, `src/backend/worker.rs`, `src/backend/worker/calls.rs`, `src/backend/worker/chat_export.rs`, `src/backend/worker/interactive/replies.rs`, `src/backend/sticker_store.rs`, `src/backend/sticker_maker.rs`, `src/camera.rs`, `src/demo.rs`.

Preserved intentionally:
- `identity::ORIGINAL_DISPLAY_NAME` (`"ZapFast"`), `src/ui/about.rs` attribution (*"Based on ZapFast by Carmine Paolino (@crmne) and contributors."*), MIT copyright, `LICENSE`, `THIRD-PARTY-NOTICES.md`, `UPSTREAM.md`, `THEMES_GUIDE` (`https://zapfast.rocks/themes/`), internal `Look`/`Theme` ids (`src/ui/look.rs`), internal `single_instance` diagnostics, `USER_AGENT` (`link_preview.rs`), and `assets/i18n/` catalogs (untouched per `AGENTS.md`; `src/app/calls.rs:627-640` uses `.replace(ORIGINAL_DISPLAY_NAME, DISPLAY_NAME)` after `gettext` so German/localized catalogs keep working until maintainer regeneration).

### Before/after screenshots (stored in `/tmp/whatsappRust-phase18/`, not committed)
- Before: `/tmp/whatsappRust-phase18/settings-before.png`, `/tmp/whatsappRust-phase18/login-before.png`
- After: `/tmp/whatsappRust-phase18/settings-after.png`, `/tmp/whatsappRust-phase18/login-after.png`

---

## Validation & Performance Summary

| Check | Result |
|---|---|
| `cargo fmt --all --check` | **PASS** |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | **PASS** (0 warnings) |
| `cargo test --locked --all-targets --all-features` | **PASS** — 2,921 lib + 22 bin + 10 integration = **2,953 passed**, 0 failed, 31 ignored |
| `cargo test --locked --all-targets` | **PASS** — 2,921 lib + 20 bin + 10 integration = **2,951 passed**, 0 failed, 31 ignored |
| `python3 .github/scripts/check-dependency-sources.py` | **PASS** |
| `python3 .github/scripts/check-review-evidence.py` | **PASS** |
| Demo release build (`--features demo`) | **PASS** — `88,428,608` B (~84.33 MiB) |
| Non-demo release build (`target/release/whatsappRust`) | **PASS** — `86,337,088` B (~82.34 MiB; vs `86,339,904` B in Phase 16) |
| Warm `--demo-shot` elapsed | **0.221 s** |
| `60s` minimized soak (`scripts/minimized-soak.py 60`) | **PASS** — RSS `148,948 → 152,804 KB`, Private_Dirty `38,084 → 40,596 KB` |
| Live WhatsApp account tests | **PENDING** maintainer |

---

## UI Modifications Requiring Maintainer Approval

1. **Issue D — Optimistic pending bubbles & send/scroll animations (Phase 19)**:
   - Adding immediate local pending bubbles for sticker & GIF sends (instead of toast-only wait until upload finishes).
   - Adding 150 ms bubble entrance fade/slide and 160 ms interruptible smooth scroll-to-latest.
   - Brief auto-play (e.g. 1 loop / 1.5 s) vs current hover-only playback for newly sent/received GIFs and animated stickers in chat.
   - Whether to expose a separate reduced-motion toggle in Settings (note `AGENTS.md`: new settings require maintainer approval; automatic OS reduced-motion + `animation_time = 0` needs no new setting).
2. **Issue B — Screen sharing (future phase)**:
   - Requires upstream `whatsapp-rust` 1:1 `start_screen_share`/`stop_screen_share` support, new `pipewire`/`zbus` Linux capture + macOS/Windows backends, and a 5th call-bar control button (`Share screen`).
3. **Issue C — GIPHY & localization**:
   - Updating `.github/workflows/release.yml` secret name from `ZAPFAST_GIPHY_KEY` to `WHATSAPPRUST_GIPHY_KEY` when CI releases are enabled.
   - Regenerating `assets/i18n/*.pot` / `*.po` on `main` for the updated `whatsappRust` English strings.
