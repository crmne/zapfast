# Phase 24A — Manual Testing UI, Status & Audio Fixes Report

- **Branch**: `fix/manual-testing-issues` (branched cleanly from Phase 23 `perf/final-resource-hardening` at `dc095e6`)
- **Code commits on this branch**:
  - `4c00091` — `fix(appearance): fix wallpaper/doodles precedence, per-chat scope, and density spacing`
  - `1de66da` — `fix(contacts,statuses,stickers): resolve blocked/status names, retry transient status media, and cool down gone stickers`
  - `c31c73c` — `fix(scripts): link host PipeWire sockets in isolated test profile launcher`
- **Maintainer session safety**: Existing isolated test profile (`~/.local/share/whatsappRust-test-profile/default/`) and encrypted archive were not modified or queried by the agent. Daily profiles remain untouched.

---

## Summary of Reported Issues

| # | Maintainer Report | Status | Code Commit |
|---|---|---|---|
| 1 | Wallpaper image & `Add doodles` toggle appear broken (`Dots` override / missing image / stale preview) | **FIXED** | `4c00091` |
| 2 | Global Settings shows `This chat only` when no conversation is open | **FIXED** | `4c00091` |
| 3 | Message density (`Compact` / `Comfortable` / `Spacious`) has little visible difference | **FIXED** | `4c00091` |
| 4 | Blocked contacts display `Unknown` despite having profile pictures | **FIXED** | `1de66da` |
| 5 | Updates/Status displays WhatsApp profile names instead of saved contact names | **FIXED** | `1de66da` |
| 6 | Status initially shows `Could not download the picture`, then sometimes loads later | **FIXED** | `1de66da` |
| 7 | Repeated `ERROR pulseaudio::client::reactor: Reactor error: Client disconnected` terminal logs | **FIXED** | `c31c73c` |
| 8 | Repeated unavailable favorite-sticker warnings & OpenH264 `bEnableFrameSkip = 0` warning | **FIXED** (stickers) / **EXPLAINED** (OpenH264 intentional) | `1de66da` |

---

## Detailed Findings & Fixes

### 1. Wallpaper and doodles not working

- **Confirmed root cause**:
  1. Selecting `Background -> Image` in [chat_appearance.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/chat_appearance.rs) before an image path existed wrote `ChatBackground::Image(PathBuf::default())` (`""`), causing `App::wanted_wallpaper_image` to return `Some(PathBuf::from(""))` instead of falling back cleanly or choosing a local file.
  2. Picking a local wallpaper image emitted `Event::WallpaperImagePicked`, which updated `settings.wallpaper_image` in [app.rs](file:///home/chandan/Desktop/whatsappRust/src/app.rs), while `account().settings.chat_appearance.background` remained `ChatBackground::Pattern(Pattern::Dots)`. Because `Pattern(Dots)` takes precedence over `settings.wallpaper_image`, the chosen photo never appeared.
  3. `Action::RemoveWallpaperImage` cleared `settings.wallpaper_image` without resetting `ChatBackground::Image` back to `ChatBackground::Theme`; `CustomImage::reload` did not purge cached decoded pixels or verify `ready_for(wanted)`.
  4. `chat_appearance::preview` hardcoded `doodles: false` and painted using shared `App::wallpaper_image`, which could forget active conversation textures when previewing non-image backgrounds. Global `Page::Wallpaper` in [settings.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/settings.rs) also read `app.wallpaper()` instead of `app.wallpaper_for(None)`, inheriting per-chat overrides while viewing global Settings.
- **Exact files modified**: [src/app.rs](file:///home/chandan/Desktop/whatsappRust/src/app.rs), [src/wallpaper.rs](file:///home/chandan/Desktop/whatsappRust/src/wallpaper.rs), [src/ui/chat_appearance.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/chat_appearance.rs), [src/ui/settings.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/settings.rs).
- **Applied fix**:
  - Unified wallpaper look computation into `App::wallpaper_look_for`, ignoring empty `Image("")` placeholders and honoring account wallpaper paths when active.
  - Updated `Event::WallpaperImagePicked` to activate `ChatBackground::Image(path)` when no pattern is actively requested, overriding leftover `Dots`, and updated `Action::RemoveWallpaperImage` to restore `ChatBackground::Theme` and clear `CustomImage`.
  - Added `CustomImage::clear()`, `CustomImage::ready_for(wanted)`, `wallpaper::paint_preview`, and `paint_rect_with_options(..., forget_when_none)` so preview widgets never evict the live chat's decoded wallpaper texture.
  - Switched `Page::Wallpaper` preview to `app.wallpaper_for(None)`, exposed `Choose image…` / `Remove image` inline under `Background -> Image`, and added contextual notes under `Add doodles` when suppressed by `Image` or `BubbleStyle::Messages`.
- **Test result**:
  - `wallpaper::tests::custom_image_clear_and_ready_for_respect_requested_path` — **PASSED**
  - `app::local_gif_tests::wallpaper_pick_overrides_dots_and_removal_restores_doodles_and_persists` — **PASSED**
  - `app::local_gif_tests::global_wallpaper_preview_uses_global_appearance_not_open_chat` — **PASSED**
  - `wallpaper::tests::{a_chosen_image_is_copied_scaled_and_removed,the_image_follows_the_setting}` — **PASSED**
- **Remaining limitation**: Headless unit tests verify pixel decoding, texture cache clearing, background precedence, and preview state deterministically; live compositor rendering with Wayland EGL surface presentation remains pending maintainer verification.
- **Manual verification**:
  1. Open Settings -> Wallpaper & Chat appearance.
  2. Pick a local image while `Background` was `Dots`: verify the image immediately renders in both preview and chats.
  3. Toggle `Add doodles` on/off on `Theme` background and restart the app: verify doodles show/hide and chosen wallpaper persists.
  4. Click `Remove image`: verify the theme/pattern background returns cleanly.

---

### 2. Incorrect chat appearance scope

- **Confirmed root cause**: Global Settings ([settings.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/settings.rs)) called `chat_appearance::controls(app, ui)`, which queried `app.current_chat()`. Whenever a conversation was open behind Settings, Global Settings displayed `Applies to: This chat only` and silently mutated that background conversation's override instead of `All chats` defaults, while the conversation Info pane ([info.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/info.rs)) lacked a dedicated appearance subview.
- **Exact files modified**: [src/ui/chat_appearance.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/chat_appearance.rs), [src/ui/settings.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/settings.rs), [src/model.rs](file:///home/chandan/Desktop/whatsappRust/src/model.rs), [src/ui/info.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/info.rs), [src/ui/keys.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/keys.rs), [src/app.rs](file:///home/chandan/Desktop/whatsappRust/src/app.rs).
- **Applied fix**:
  - Introduced `AppearanceScope<'a> { Global, Conversation { id, title } }` and `controls_with_scope` in [chat_appearance.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/chat_appearance.rs).
  - Global Settings passes `AppearanceScope::Global`, hiding the per-chat scope toggle completely so global changes always edit `All chats`.
  - Added `InfoView::Appearance` ([model.rs](file:///home/chandan/Desktop/whatsappRust/src/model.rs)), a `Chat appearance` navigation row inside conversation info ([info.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/info.rs), placed below the member list so existing Group Info row positions are preserved), Escape navigation back to `InfoView::Overview` ([keys.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/keys.rs)), and `Action::ShowInfo(InfoView::Appearance)` ([app.rs](file:///home/chandan/Desktop/whatsappRust/src/app.rs)). Inside a chat, `Applies to` defaults to `This chat only` and explicitly shows `Editing for {name}`.
- **Test result**:
  - `ui::chat_appearance::tests::global_settings_hides_per_chat_scope_even_when_chat_is_open` — **PASSED** (verifies `This chat only` is absent in Global Settings even with `open_chat` active, while present with `Editing for Ada Lovelace` inside conversation scope).
  - `demo::tests::the_member_menu_follows_each_members_role` & `demo::tests::every_surface_lays_out` — **PASSED**
- **Remaining limitation**: None identified in scope routing.
- **Manual verification**: Open a chat, enter Global Settings -> verify no `This chat only` toggle exists; return to the chat, open Chat Info -> `Chat appearance` -> verify `Editing for <Name>` and `This chat only` / `All chats` switching work cleanly.

---

### 3. Message density not working properly

- **Confirmed root cause**: `ChatDensity` ([chat_theme.rs](file:///home/chandan/Desktop/whatsappRust/src/chat_theme.rs)) previously modified only text bubble vertical padding (`vertical_delta`: `-2 / 0 / +4`), leaving row `item_spacing.y` hardcoded to `3.0`, group gap (`RUN_GAP`) fixed at `5.0`, `over_picture` margin fixed at `6`, and `chat_appearance::preview` spacing unchanged across all three densities.
- **Exact files modified**: [src/chat_theme.rs](file:///home/chandan/Desktop/whatsappRust/src/chat_theme.rs), [src/ui/conversation.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/conversation.rs), [src/ui/chat_appearance.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/chat_appearance.rs).
- **Applied fix**:
  - Adjusted `ChatDensity::vertical_delta` (`-3 / 0 / +5`) and added `ChatDensity::message_gap` (`1.5 / 3.0 / 6.0`) and `ChatDensity::group_gap` (`3.0 / 5.0 / 9.0`), preserving exact `Comfortable` baseline values `(0, 3.0, 5.0)`.
  - Wired `view.density.message_gap()`, `view.density.group_gap()`, and `(6 + density.vertical_delta()).max(2)` for `over_picture` in [conversation.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/conversation.rs), as well as density-scaled bubble padding and vertical gaps in `chat_appearance::preview`.
  - Preserved font sizes, media dimensions, scroll anchors, and `keep_place` pagination.
- **Test result**:
  - `chat_theme::tests::density_metrics_increase_monotonically_and_preserve_comfortable_baseline` — **PASSED** (verifies monotonic ordering & JSON roundtrip).
  - `ui::chat_appearance::tests::preview_renders_distinct_density_and_background_without_panic` — **PASSED**.
  - `ui::conversation::tests::rendered_density_increases_vertical_spacing_across_modes` — **PASSED** (renders 24 synthetic messages across 8 groups in headless `frame_ui` at 960x520 and confirms strictly increasing scrollable height `Compact < Comfortable < Spacious`).
- **Remaining limitation**: None identified; synthetic headless screenshots were not exported to `docs/` (repository rule `.github/scripts/check-review-evidence.py` forbids orphaned images under `docs/`), and opening a live OS compositor window in agent automation was avoided.
- **Manual verification**: Switch between `Compact`, `Comfortable`, and `Spacious` in Settings and verify immediate vertical spacing updates in both preview and open conversations, persisting across restart.

---

### 4. Blocked contacts showing `Unknown`

- **Confirmed root cause**:
  1. Blocklist entries arrive as `@lid` privacy IDs when no prior chat or address-book metadata exists locally (`avatars` load by JID separately).
  2. `Archive::put_lid` ([archive.rs](file:///home/chandan/Desktop/whatsappRust/src/archive.rs)) and `Worker::learn_lid` ([worker.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker.rs)) did not migrate existing `contacts` rows from `@lid` to `@s.whatsapp.net`.
  3. [blocking.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/blocking.rs) returned generic `"Unknown"` without distinguishing unknown blocked identities cleanly (`"Unknown contact"` when no phone or name is legitimately known), and no bounded metadata lookup queried authorized profile/phone info for unresolved blocked JIDs.
- **Exact files modified**: [src/archive.rs](file:///home/chandan/Desktop/whatsappRust/src/archive.rs), [src/backend.rs](file:///home/chandan/Desktop/whatsappRust/src/backend.rs), [src/backend/worker.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker.rs), [src/backend/worker/blocking.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/blocking.rs), [src/ui/blocking.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/blocking.rs), [src/ui/mod.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/mod.rs).
- **Applied fix**:
  - Updated `Archive::put_lid` and `Worker::learn_lid` to merge `@lid` contact rows onto phone JIDs using non-empty field coalescing and delete the stale `@lid` row.
  - Added bounded per-session metadata lookups (`Worker::resolve_unknown_blocklist_contacts`, chunks of 32 via `client.contacts().get_user_info`, tracked in `blocklist_names_asked` to prevent repeated IQ queries for unreachable entries) routed back via `Command::BlocklistUserInfo`.
  - Updated `ui::blocking::name` fallback priority: saved contact `full_name` -> `~` profile/business `push_name` -> formatted phone number -> `"Unknown contact"`. Never guesses or fabricates phone numbers from `@lid` user parts, and keeps exact target JIDs for `Unblock`.
- **Test result**:
  - `backend::worker::blocking::tests::blocked_contact_name_priority_and_lid_resolution_never_guesses_phone` — **PASSED**
  - `backend::worker::blocking::tests::learn_lid_migrates_contact_names_and_blocklist_lookup_deduplicates` — **PASSED**
  - All existing blocking/privacy tests in `backend::worker::blocking::tests` — **PASSED**
- **Remaining limitation**: Contacts blocked purely on another device that withhold `pn_jid` and business/push names under WhatsApp privacy rules will accurately display `"Unknown contact"` alongside their picture, preserving privacy boundaries; live `get_user_info` server responses remain **PENDING** maintainer live test.
- **Manual verification**: Open Settings -> Privacy -> Blocked contacts on the linked test profile and verify known/business/phone entries resolve while unmapped LIDs cleanly read `Unknown contact` and Unblock works properly.

---

### 5. Status contact names

- **Confirmed root cause**: `ui::updates::grouped` ([updates.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/updates.rs)) resolved display names solely from `StatusUpdate::display_name()`, reading the stored WhatsApp push/profile `sender_name` instead of consulting the account's contact book (`app.contacts`), so updates showed WhatsApp profile names instead of saved contact names.
- **Exact files modified**: [src/ui/updates.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/updates.rs), [src/backend/worker/statuses.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/statuses.rs), [src/app.rs](file:///home/chandan/Desktop/whatsappRust/src/app.rs).
- **Applied fix**:
  - Added `ui::updates::grouped_for(app)` and used it across `updates::list`, `updates::viewer`, and `App::shown_run()`: resolves saved `Contact.full_name` first, uses non-numeric chat titles when appropriate, and otherwise falls back via `app.display_name_or(&status.sender, status.sender_name.as_deref())`.
  - Updated `ingest_status` in [statuses.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/statuses.rs) to record push names cleanly without overwriting higher-priority saved names.
- **Test result**:
  - `ui::updates::tests::grouped_for_prefers_saved_contact_name_over_status_push_name` — **PASSED**
  - `demo::tests::updates_rows_lay_out_as_chat_rows` — **PASSED**
- **Remaining limitation**: Dynamic live contact sync timing requires maintainer observation on real contacts.
- **Manual verification**: Open `Updates`, inspect both the sidebar poster list and the open status viewer header for a saved contact whose WhatsApp push name differs, and verify the saved address-book name appears in both.

---

### 6. Status media download reliability

- **Confirmed root cause**:
  1. `download_status_media` ([statuses.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/statuses.rs)) failed permanently if invoked before `self.client` finished connecting, flipping `download_failed = true` and showing `"Could not download the picture"` prematurely.
  2. Expired CDN URLs (`403` / `404` / `410`) did not attempt `request_reupload` media path refresh before failing.
  3. Transient network errors were marked permanent immediately instead of retrying with bounded backoff while keeping a loading indicator.
  4. `updates::viewer` ([updates.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/updates.rs)) emitted `Action::MarkStatusViewed` immediately when viewing an image status even while `TexturePoll::Pending` or before media finished downloading.
- **Exact files modified**: [src/backend.rs](file:///home/chandan/Desktop/whatsappRust/src/backend.rs), [src/backend/worker.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker.rs), [src/backend/worker/statuses.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/statuses.rs), [src/ui/updates.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/updates.rs).
- **Applied fix**:
  - Deferred offline/connecting status fetches into `status_deferred`, pumped automatically via `pump_status_downloads()` upon `Connected` and worker ticks, keeping loading state instead of false failure.
  - Added automatic `request_reupload` fallback inside `download_status_media` when download fails with expired CDN codes (`403`/`404`/`410`).
  - Added `is_permanent_status_error` classification and bounded retries (`STATUS_RETRY_DELAYS = [2, 6, 15]` seconds, up to 3 attempts) while keeping `download_failed = false` until retries exhaust or a permanent error occurs.
  - Changed `updates::post(...) -> bool` (`media_ready`) so `updates::viewer` waits until media is actually loaded and ready (`TexturePoll::Ready`) before sending `MarkStatusViewed` or prefetching at most one next status image in the run, and triggers re-fetch if a cached file was evicted from disk.
- **Test result**:
  - `backend::worker::statuses::tests::offline_status_fetch_defers_without_permanent_failure` — **PASSED**
  - `backend::worker::statuses::tests::transient_status_failure_schedules_bounded_retry_while_permanent_marks_failed` — **PASSED**
  - `ui::updates::tests::viewer_does_not_mark_image_status_viewed_before_media_ready` — **PASSED**
  - `backend::worker::statuses::tests::a_status_whose_media_cannot_be_read_offers_try_again` — **PASSED**
- **Remaining limitation**: Actual WhatsApp CDN `request_reupload` recovery for expired live statuses must be observed on a live connection (**PENDING** maintainer verification).
- **Manual verification**: Open newly synced picture statuses (including after temporary disconnect/reconnect) and confirm initial spinner/loading state resolves cleanly without premature `"Could not download the picture"` flashes or premature read receipts.

---

### 7. Repeated `PulseAudio` client disconnection

- **Confirmed root cause (with read-only system diagnostics)**:
  - Host audio stack (`pactl info`, `wpctl status`, `systemctl --user status pipewire pipewire-pulse wireplumber`, `journalctl --user -u pipewire-pulse -n 25`) runs healthy PipeWire `1.6.12` (`pipewire-pulse` + WirePlumber) with sockets at `/run/user/1000/pipewire-0` and `/run/user/1000/pulse/native` (zero server restarts or crashes).
  - `scripts/run-test-profile.sh` isolates `XDG_RUNTIME_DIR` to `$profile/runtime` and symlinked `pulse/native`, `$WAYLAND_DISPLAY`, and `atspi`, **but omitted `pipewire-0` and `pipewire-0-manager`**.
  - Because `fastframe-audio` could not reach `pipewire-0` inside `$XDG_RUNTIME_DIR`, `cpal` fell back permanently to `PulseAudioHost`. Every device discovery probe / stream close constructed and dropped an ephemeral `pulseaudio::Client`, whose `ReactorHandle` drop triggers `pulseaudio-0.3.2/src/client/reactor.rs:309,466` (`ERROR pulseaudio::client::reactor: Reactor error: Client disconnected`) even on normal clean teardown — without any real audio server crash.
- **Exact files modified**: [scripts/run-test-profile.sh](file:///home/chandan/Desktop/whatsappRust/scripts/run-test-profile.sh).
- **Applied fix**: Updated `scripts/run-test-profile.sh` to symlink `$orig_runtime/pipewire-0` and `$orig_runtime/pipewire-0-manager` (when present on the host) into `$XDG_RUNTIME_DIR`, preserving full XDG profile isolation (`XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME`, single-instance socket) while allowing `fastframe-audio` to connect via PipeWire directly. Upstream `pulseaudio-0.3.2` teardown logging was left intact so real PulseAudio disconnections remain visible if `PulseAudioHost` is ever selected.
- **Test result**:
  - `bash -n scripts/run-test-profile.sh` — **PASSED**
  - Synthetic mock-`XDG_RUNTIME_DIR` test confirmed `pipewire-0` and `pipewire-0-manager` symlinks are created alongside `pulse/native` while keeping test XDG state/config/cache isolated — **PASSED**
  - Live log absence check when running under PipeWire — **PENDING** maintainer launch verification.
- **Remaining limitation**: If a future environment genuinely lacks PipeWire and selects `PulseAudioHost`, `pulseaudio 0.3.2` itself still logs `Reactor error: Client disconnected` on client drop upstream.
- **Manual verification**: Launch via `scripts/run-test-profile.sh`, monitor terminal / log output for 1–2 minutes and during device settings inspection, and confirm the repeated `Reactor error: Client disconnected` spam no longer appears.

---

### 8. Other terminal warnings

- **Unavailable favorite-sticker warnings**:
  - **Root cause**: `Worker::fetch_favorite` in [stickers.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/stickers.rs) logged `log::warn!` on every reconnect (`fetch_missing_favorites`) whenever synced favorite-sticker metadata carried empty download references (`candidates.is_empty()`), never recording a cooldown marker.
  - **Fix**: Records `favorite_sticker_gone:{hash}` cooldown (`GONE_FOR` = 7 days) at `log::info!` when `candidates.is_empty()`, and clears the marker (`"0"`) if `favorite_sticker_update` later arrives with valid CDN references.
  - **Test**: `backend::worker::stickers::tests::unfetchable_favorite_sticker_enters_cooldown_until_fresh_reference` — **PASSED**.
- **OpenH264 `Warning:bEnableFrameSkip = 0,bitrate can't be controlled...`**:
  - **Diagnosis**: Emitted directly by OpenH264 C++ encoder initialization because [calls.rs](file:///home/chandan/Desktop/whatsappRust/src/calls.rs) explicitly sets `.skip_frames(false)`. This is intentional: `src/video_rate.rs` controls congestion pacing, resolution steps, and dropped frames explicitly upstream of the encoder so OpenH264 never drops frames independently and breaks RTP timestamp continuity. Not a bug; encoder left unchanged.

---

## Validation Suite Results (Run After All Code Edits)

| Check | Result | Notes |
|---|---|---|
| `cargo fmt --all --check` | **PASS** | Exit 0 |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | **PASS** | Exit 0 |
| `cargo clippy --locked --all-targets -- -D warnings` | **PASS** | Exit 0 |
| `python3 .github/scripts/check-dependency-sources.py` | **PASS** | Exit 0 |
| `python3 .github/scripts/check-review-evidence.py` | **PASS** | Exit 0 |
| `bash -n scripts/run-test-profile.sh` & runtime symlink check | **PASS** | Exit 0; verified mock `pipewire-0` / `pipewire-0-manager` links |
| `cargo test --locked --all-targets --all-features` | **PASS** (`3,024` passed, `0` failed, `36` ignored) | `src/lib.rs`: 2,992 passed (36 ignored); `src/main.rs`: 22; integration binaries: 10 |
| `cargo test --locked --all-targets` (default features) | **PASS** (`3,022` passed, `0` failed, `36` ignored) | `src/lib.rs`: 2,992 passed (36 ignored); `src/main.rs`: 20; integration binaries: 10 |

All Phase 24A UI, optimistic messaging, bounded history (`1,200` resident / 8-chat LRU), and animation/autoplay regression tests passed cleanly after the final code edit.

---

## Updated Verification & Launch Command

Check first that no older `whatsappRust` process is running, then launch with the preserved isolated profile:

```sh
cd /home/chandan/Desktop/whatsappRust
pgrep -a whatsappRust || true
scripts/run-test-profile.sh
```
