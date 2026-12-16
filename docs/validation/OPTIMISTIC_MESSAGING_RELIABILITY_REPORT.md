# Optimistic Messaging Reliability and Live Interaction Validation (Phase 20)

- **Branch**: `validation/optimistic-messaging-reliability` (branched cleanly from Phase 19 `1d57bbf`)
- **Code Commit**: `ce91802` (*Harden provisional send reconciliation, attempt gating, and resource bounds*)
- **Upstream Base**: `1926cd8` (`crmne/zapfast`)
- **Pinned `whatsapp-rust`**: `8d17998`
- **Build Artifact**: `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust` (non-demo release binary rebuilt at final tip commit)

---

## 1. Confirmed Issues and Applied Fixes

All Phase 19 optimistic provisional-send surfaces (`Account::provisional_sends`, `Account::next_pending_id`, `ProvisionalPayload`, `ProvisionalStage`, `queue_provisional_sticker`, `queue_provisional_gif`, `reconcile_provisional*`, `retry_provisional`, `dismiss_provisional`, and `archive_message_with_reconciliation`) were audited end-to-end. Four confirmed defects were fixed with minimal, targeted patches:

| # | Defect | Root Cause & Exact Location | Applied Fix |
|---|---|---|---|
| 1 | `outbound` transmitted even when archive insertion failed or was blocked | `archive_message_with_reconciliation` & `store_message_reconciling` (`src/backend/worker.rs`) returned `()`; if `archive.insert_message` errored or deletion barriers (`predates_removal`, `message_was_removed`) refused storage, they emitted `Event::ProvisionalFailed` yet `outbound` still called `tokio::spawn(send_outgoing(...))` — risking unarchived transmission followed by user retry duplication. | Changed `archive_message_with_reconciliation` and `store_message_reconciling` (`src/backend/worker.rs:6795`, `:6835`) to return `bool` (`true` only after durable commit). `outbound` (`src/backend/worker.rs:13771`) returns immediately on `false` without spawning `send_outgoing`. |
| 2 | Deleting a chat orphaned `provisional_sends`, `InteractionMotion`, and dismissed poster textures | `App::forget_chat` (`src/app.rs:3369`) cleared `chats`, `conversations`, drafts, and typing state on `Event::ChatRemoved`, but left entries in `provisional_sends` and `motion`; `dismiss_provisional` also omitted releasing cached still GIF posters. | `forget_chat` now prunes `provisional_sends` for the removed chat and calls `motion.clear_chat(&account_id, &chat)` (matching `handle_chat_cleared`). `dismiss_provisional` (`src/app.rs:8326`) now releases cached `poster` URIs via `crate::image_cache::forget`. |
| 3 | Delayed events from earlier retry attempts or dismissed sends could corrupt state or spam error toasts | `RetryProvisional` reused `pending_id` without a per-attempt generation token; `Command::ProvisionalFailed` also emitted an unconditional `Event::Error` on the worker before the UI checked whether the attempt was still current. | Added monotonic `attempt: u64` (`1` initially, incremented on retry) to `ProvisionalSend` (`src/model.rs:2717`), `Command::{SendSticker, SendGif, Outbound, ProvisionalStage, ProvisionalFailed}`, and `Event::{ProvisionalStage, ProvisionalFailed, ProvisionalReconciled}` (`src/backend.rs`). `src/app.rs:5684` rejects mismatched `(chat, attempt)` stage/failure updates, toasts failures only when current and visible, and cleanly merges any late authoritative archived row without disturbing an active retry or triggering a duplicate send. |
| 4 | Unbounded failed provisional sends and cross-chat failure spray defeated conversation LRU limits and upload concurrency | No admission limits gated `queue_provisional_sticker`, `queue_provisional_gif`, or `retry_provisional`. 100 failed sends in one chat pinned 100 in-memory bubbles; 1 failed send across 50–100 chats pinned all 50–100 conversations in `Account::evict_conversations`, bypassing `MAX_RETAINED_CONVERSATIONS = 8`; stalled uploads spawned unbounded Tokio tasks. | Added per-account limits in `src/account.rs:220`: `MAX_INFLIGHT_PROVISIONAL_SENDS = 8`, `MAX_PROVISIONAL_SENDS = 24`, and `MAX_PROVISIONAL_CHATS = 4` (strictly below `MAX_RETAINED_CONVERSATIONS = 8` so at most 5 chats are ever protected). `App::admit_provisional_send` rejects excess new sends or retries with a clear `toast_error`, preserves `reply_to` and the open picker when a new send is refused, and **never** silently discards existing pending or failed bubbles. |

Non-provisional attachment paths (`Command::SendFiles`, `SendImage`, `SendVoice`, `SendStickerPack`) remain compatible (`attempt: 0`, `pending_id: None`).

---

## 2. Sending Lifecycle and Durability Findings

### End-to-End Lifecycle

1. **UI click (`src/app.rs`)**: `Action::SendSticker` / `Action::SendGif` passes `admit_provisional_send(&chat, false)`, creates a UI-only `ProvisionalSend` (`attempt = 1`, `Uploading` for stickers / `Preparing` for GIFs) and provisional `Message` (`id = "local-pending-N"`, `Delivery::Pending`), and sends `Command::SendSticker` or `Command::SendGif`. Nothing is written to `archive.db` yet.
2. **Worker synchronous gate (`src/backend/worker.rs` & `blocking.rs`)**: Quote resolution (`quote_target`), blocklist checks (`blocking.rs`), and connection presence (`connected_client()`) run synchronously before spawning async tasks; failures emit `Event::ProvisionalFailed { chat, pending_id, attempt, error }` directly.
3. **Async preparation & media upload**: Stickers read the local WebP file, signal `ProvisionalStage::Uploading`, call `prepare_sticker`, and build `quoted_outbound`. GIFs download `gif.mp4`, signal `ProvisionalStage::Uploading`, run `prepare_media`, and build `quoted_outbound`.
4. **Authoritative persistence (`worker::outbound`)**: `outbound` runs inside `handle_command`, **outside** any `runtime_events` / `file_history` SQLite batch (`open_batch`). `archive_message_with_reconciliation` executes an autocommit `SQLite` insert into `archive.db`, inserts `awaiting_ack`, emits `Event::ProvisionalReconciled { chat, pending_id, attempt, message }`, and—**only if storage returned `true`**—calls `tokio::spawn(send_outgoing(...))`.
5. **Transmission & acknowledgement**: `send_outgoing` dispatches the encrypted stanza over `whatsapp-rust` and reports `Command::Sent { chat, id, error }`. On `Ok`, the row stays `Delivery::Pending` until WhatsApp acknowledges receipt (`Delivery::Sent` / `Delivered` / `Read`). On `Err`, `worker` marks the persisted row `Delivery::Failed`.

### Transaction & Durability Verification

- **Fail-closed `PRAGMA query_only = ON` fault test**: `outbound_archive_failure_emits_provisional_failed_and_never_sends` proves that an archive write error returns `false` cleanly, emits `Event::ProvisionalFailed { attempt: 2, .. }`, records zero `awaiting_ack` entries, and never spawns `send_outgoing`.
- **Deletion/removal barrier fault test**: `outbound_removal_barrier_blocks_send_without_transmission` proves that deleted-message barriers block persistence and prevent transmission.
- **Post-archive transmission failure test**: `archive_insert_followed_by_send_failure_updates_persisted_row_to_failed` proves that once `store_message_reconciling` persists a row and emits `ProvisionalReconciled`, a subsequent `Command::Sent { error: Some(...) }` updates that persisted row to `Delivery::Failed` without duplicating rows or re-creating provisional UI entries.
- **Uncommitted batch rollback**: `uncommitted_batch_rollback_drops_uncommitted_reconciled_row` confirms that uncommitted `Archive::begin_batch()` transactions roll back completely upon connection close, validating why `handle_command -> outbound` executes as standalone autocommit rather than nesting inside an uncommitted batch.

---

## 3. Retry, Duplicate-Prevention, and Restart-Recovery Findings

### Retry & Concurrency Guarantees

- Retrying a failed provisional bubble (`Action::RetryProvisional`) verifies `Failed` stage + `inflight_provisional_count() < MAX_INFLIGHT_PROVISIONAL_SENDS` before advancing `attempt = attempt + 1`, resetting UI `Delivery::Pending`, and issuing a single backend command. Repeated clicks while `Uploading`/`Preparing` are ignored cleanly.
- Verified in `stale_provisional_events_and_dismiss_races_never_corrupt_or_retransmit` that late `ProvisionalStage` and `ProvisionalFailed` events from attempt `1` after retry (`attempt = 2`) or after `DismissProvisional` are discarded silently with zero UI regression or false error toast, and out-of-order backend echoes/reconciliations never trigger duplicate sends (`commands.try_recv().is_err()`).

### Restart-Recovery Analysis (Across All 6 Stages)

Provisional state remains intentionally **in-memory only** in Phase 20 (no database migration or unapproved persistent outbox added). Exact shutdown/crash behavior by stage:

| Stage at Exit / Crash | Archive State | Restart Behavior | Delivery Risk & Limitations |
|---|---|---|---|
| 1. Media preparation (`Preparing`) | Not in `archive.db` | Provisional bubble disappears cleanly on restart; user must pick again. | Zero duplicate risk; local source file unaffected unless temporary. |
| 2. GIPHY MP4 download (`Preparing`) | Not in `archive.db` | Provisional bubble disappears on restart. | Zero duplicate risk; GIF poster cache stays bounded in `cache/gifs/`. |
| 3. Media encryption / CDN upload (`Uploading`) | Not in `archive.db` | Provisional bubble disappears on restart. Uploaded CDN ciphertext without a sent stanza expires server-side without delivering to recipient. | Zero duplicate delivery risk. |
| 4. Archive insertion (`outbound` before commit) | Autocommit either commits (`Pending`) or rolls back (absent) | If rolled back, disappears cleanly; if committed before exit, appears cleanly in history on restart as `Delivery::Pending`. | No partial uncommitted rows (`SQLCipher` atomic commit/rollback verified). |
| 5. Network transmission (`outbound` after commit, before ack) | **Persisted** in `archive.db` (`Delivery::Pending`, raw protobuf stored) | Row stays visible in chat history as `Delivery::Pending` (accurate truth: transmission was attempted, ack unknown). | **Safely never auto-retransmits** when server outcome is unknown. Note: UI retry button is for pre-archive provisional failures (`Delivery::Failed` on archived rows remains distinct). |
| 6. Failed provisional (`ProvisionalStage::Failed`) | Not in `archive.db` | Failed UI placeholder is discarded on process restart. | Avoids ghost failures, though user must re-select the failed sticker/GIF after closing the app. |

### Proposed Safe Recovery Architecture (Phase 21 Candidate, Requires Maintainer Approval)

If recovery of pre-archive failed/local sends across restarts is desired later without violating duplicate-transmission safety:
1. Introduce an explicit schema migration storing pre-archive unresolved drafts only (`local_pending_drafts`: `pending_id, account_id, chat, kind, payload_json, quote_id, stage, attempt, last_error, created_at`) scoped strictly to `Preparation`/`Failed` stages **before** `outbound` archive commit, retaining copied sticker/GIF bytes under `state/accounts/<id>/pending-media/` until reconciled or dismissed.
2. Delete the draft row atomically inside the same SQLite transaction as `archive_message_with_reconciliation` commits the authoritative message row so a crash can never leave both a draft and an archived message.
3. On startup, restore any surviving draft rows exclusively into `ProvisionalStage::Failed("Interrupted before sending — tap Retry or Remove")`—**never** auto-starting network/media uploads or auto-retransmitting stage-5 `Pending` archived rows where server receipt is uncertain.

---

## 4. Provisional Resource Stress-Test Results

Executed via `phase20_provisional_stress_and_eviction_benchmark` (`cargo test --release --locked --lib -- --ignored --nocapture`) and `provisional_send_backpressure_caps_accumulated_failures_and_preserves_lru`:

| Scenario | Unbounded Pre-Fix Risk | Phase 20 Measured Result |
|---|---|---|
| 100 consecutive failed sticker sends in 1 chat | 100 leaked `ProvisionalSend` entries + 100 pinned message rows | Bounded at `hot_100_retained_provisional = 24` (`MAX_PROVISIONAL_SENDS`), excess refused cleanly with toast feedback; earlier failed bubbles preserved intact |
| Failed sticker sends across 100 distinct chats | Up to 100 protected conversations bypassing `MAX_RETAINED_CONVERSATIONS = 8` | `spray_100_protected_chats = 4` (`MAX_PROVISIONAL_CHATS`), `spray_100_conversations = 8` (`total_resident_msgs = 804`), LRU eviction preserved cleanly |
| Rapid repeated retries while upload slots saturated | Concurrent retry fan-out / stage corruption | Refused cleanly while `inflight >= 8`, preserving `Failed` state without extra backend commands |
| Minimized window (`window_focused = false`) during 100-send stress | Continuing transition repaints | Synthetic stress completed in `6 ms`; live minimized KWin soak measured `0.000%` steady CPU |

---

## 5. Animation & Compositor Verification

- Verified headless egui frame timing, smooth-scroll wheel interruption (`wheel_input_immediately_interrupts_smooth_follow_without_breaking_pagination`), no historical replay on initial sync or upward/downward pagination (`history_sync_pagination_and_minimized_never_replay_or_leak_animations`), reduced-motion & minimize suspension (`reduced_motion_and_minimize_skip_motion_and_suspend_frames`), bounded 32-entry active animation coordinator (`InteractionMotion`), and idle repaint quiescence (`ui_frames_render_provisional_bubbles_complete_motion_and_go_idle`, settled `repaint_delay >= 200 ms`).
- Executed the real KDE Wayland (`WAYLAND_DISPLAY=wayland-1`, KWin + OpenGL) demo tour binary (`/tmp/whatsappRust-phase20/whatsappRust-demo --demo-tour --demo-tour-delay 200 --demo-tour-script launch`, PID `1129501`) cleanly: RSS `169,048 KB -> 163,892 KB` (`Private_Dirty: 92,120 -> 86,772 KB`) over 7.5s active tour playback (`cpu_s = 0.88 -> 2.40 s`), establishing compositor-driven rendering behavior distinct from synthetic headless egui `RawInput` frame microbenchmarks.

---

## 6. Before / After Performance Comparison (Phase 19 vs Phase 20 Release)

| Metric | Phase 19 (`d9de0f6`) | Phase 20 (Validation Release) | Notes |
|---|---|---|---|
| Sticker click -> provisional bubble + frame (`median`) | `573 µs` | `822 µs` | Still `< 1 ms` (within next display refresh) |
| GIF click -> provisional bubble + frame (`median`) | `503 µs` | `810 µs` | Still `< 1 ms` (within next display refresh) |
| Active animation frame processing (`max` / `mean`) | `1,152 µs` / `767 µs` | `1,938 µs` / `818 µs` | Synthetic headless egui (`1180×780`), `< 2 ms` budget |
| Bounded entrance / autoplay coordinator cap (`35` rapid sends) | `32` / `32` | `32` / `32` | Preserved after reconciled rapid sends |
| Minimized soak RSS (`visible` -> `t=30s/60s/90s` -> `restored`) | `147,984 KB` -> `147,720 KB` | `147,984 KB` -> `147,720 KB` -> `148,116 KB` | Identical memory footprint (`Pss = 110,502..110,505 KB`, `Private_Dirty = 73,104 KB`) |
| Minimized steady CPU (`t=30s..90s` across 60s KDE KWin soak) | `0.000%` (`0.00 s` delta) | `0.000%` (`cpu_s = 0.71 s` flat at 30/60/90s) | Zero background repaint regression |

*(Note: inside `phase19_motion_and_latency_benchmark`, the short 0.48s post-send `f=0..25` probe printed `settled_repaint_delay_ms=20` because reconciled `cap-auth-34` still had active 1.5s bounded autoplay ticking within that window; `ui_frames_render_provisional_bubbles_complete_motion_and_go_idle` verifies post-completion idle `repaint_delay >= 200 ms`, corroborated by `0.000%` CPU in the live KWin soak.)*

---

## 7. Automated Validation Summary

- `cargo fmt --all --check`: **PASSED**
- `python3 .github/scripts/check-dependency-sources.py`: **PASSED**
- `python3 .github/scripts/check-review-evidence.py`: **PASSED**
- `cargo clippy --locked --all-targets --all-features -- -D warnings`: **PASSED** (0 warnings)
- `cargo test --locked --all-targets` (default features): **PASSED** (`2,976` passed, `0` failed, `33` ignored)
- `cargo test --locked --all-targets --all-features` (incl. demo tour real-input tests): **PASSED** (`2,978` passed, `0` failed, `33` ignored)
- Targeted release benchmarks (`phase19_motion_and_latency_benchmark`, `phase20_provisional_stress_and_eviction_benchmark`): **PASSED** (2/2)
- 65s KDE Wayland minimized soak (`scripts/minimized-soak.py`): **PASSED** (0 crashes, `0.000%` minimized CPU)
- Live linked-account matrix (Section 6 items below): **UNEXECUTED by agent — awaiting maintainer manual verification**

---

## 8. Live Testing Profile Readiness & Maintainer Instructions

- **Process check**: No running `whatsappRust` process was found on the host (prior Phase 17 PID `294373` is no longer active; no stale process needs killing before launch).
- **Preserved isolated test profile**: `~/.local/share/whatsappRust-test-profile/default/state/whatsapprust/accounts/1/` retains existing `archive.db` (~32.0 MB), `session.db` (~2.76 MB), `settings.json`, and `stickers/` untouched.
- **Release executable**: `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust` (non-demo).

### Launch & Monitoring Commands

```sh
cd /home/chandan/Desktop/whatsappRust
scripts/run-test-profile.sh
```

Once running, read its actual PID (e.g. via `pgrep -fa whatsappRust`) and monitor resources without modifying private data:

```sh
PID=$(pgrep -n -x whatsappRust)
/home/chandan/Desktop/whatsappRust/scripts/monitor-resources.sh "$PID" 5 0 ~/.cache/monitor-phase20.csv \
  ~/.local/share/whatsappRust-test-profile/default/state
```

### Live Verification Checklist for Maintainer

1. Normal text message sending.
2. Static and animated sticker sending (immediate pending bubble + upload spinner + smooth transition + 1.5s bounded autoplay).
3. GIF sending using a user-configured GIPHY API key, if available.
4. Failed-send `Retry` and `Remove` controls (e.g. disconnect network, queue sticker/GIF, verify failed state, retry cleanly or remove).
5. Smooth follow-to-latest scrolling and immediate wheel-scroll interruption.
6. Desktop notifications while minimized and network reconnection recovery.
7. Application restart / session restoration (confirming stage-5 committed messages stay `Pending`/settled while pre-archive failed UI placeholders clear safely).
8. Phase 18 Dolphin dark/light theme matching when opening folders or attachments.

---

## 9. Recommendations for Phase 21

1. **Maintainer live sign-off** across the 8-point interactive checklist above on `target/release/whatsappRust`.
2. Decide whether opt-in cross-restart persistence for **pre-archive failed sticker/GIF drafts** (§3) warrants a schema migration and local staging retention folder.
3. Revisit GIPHY API key BYO-key UX polish or screen-sharing Phase feasibility only after maintainer sign-off on Phase 20 reliability.
