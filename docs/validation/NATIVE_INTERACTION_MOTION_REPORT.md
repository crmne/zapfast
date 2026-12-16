# Phase 19 — Optimistic Messaging & Native Event-Driven Animations Report

Date: 2026-12-16
Branch: `feature/native-interaction-motion` (branched cleanly from Phase 18 `17d9765`)
Code commits: `fd18fe8`, `f0aceea`, `d9de0f6` (preceding this report commit)
Upstream base: `1926cd8dfcf3c35707b6bdf7444ef3ffec6fb7a2` (`crmne/zapfast` v0.22.1 + 3 commits)
Pinned protocol crate: `whatsapp-rust` `8d17998`

---

## 1. Exact implemented changes and source locations

| Area | File & symbols | Purpose |
|---|---|---|
| Build metadata | `build.rs`, `src/identity.rs` (`embedded_revisions_match_git_checkout`) | Emit `cargo:rerun-if-changed` for git worktree/common-dir `HEAD`, symbolic ref (or nearest existing refs directory for packed branches), `packed-refs`, and `refs/remotes/upstream/main`; compute `WHATSAPPRUST_UPSTREAM_REVISION` via `git merge-base HEAD refs/remotes/upstream/main` rather than arbitrary fetched `upstream/main`. |
| Provisional domain types | `src/model.rs` (`ProvisionalStage`, `ProvisionalPayload`, `ProvisionalSend`, `Action::RetryProvisional`, `Action::DismissProvisional`) | Explicitly represent UI-only provisional outgoing sends separately from archive-persisted messages. |
| Per-account eviction protection | `src/account.rs` (`Account::provisional_sends`, `Account::next_pending_id`, `Account::evict_conversations`) | Keep provisional send state strictly per account and prevent LRU conversation eviction from dropping any chat with active/failed provisional sends. |
| Worker reconciliation protocol | `src/backend.rs`, `src/backend/worker.rs` (`send_sticker`, `send_gif`, `outbound`, `store_message_reconciling`, `archive_message_with_reconciliation`), `src/backend/worker/blocking.rs`, `src/backend/worker/stickers.rs` | Carry `pending_id: Option<String>` through async prepare/upload/archive paths; emit `Event::ProvisionalStage`, `Event::ProvisionalFailed`, and atomic `Event::ProvisionalReconciled` without altering offline refusal tests or storing unarchived provisional rows in SQLCipher. |
| Motion coordinator | `src/interaction_motion.rs` (`InteractionMotion`, `SampleFrame`), `src/lib.rs`, `src/animation.rs` (`LoopState`, `loop_state`) | Bounded event-driven state machine (`MAX_ENTRANCE_ACTIVE = 32`, `MAX_AUTOPLAY_ACTIVE = 32`, `MAX_REVEAL_ACTIVE = 32`), `LoopState` inspection reusing existing texture caches without duplicate decoding, `suspend_all()` for hidden/minimized/locked states. |
| UI integration | `src/app.rs`, `src/ui/conversation.rs`, `src/ui/picker.rs`, `src/demo/tour/session.rs` | Instant optimistic sticker/GIF bubbles (`queue_provisional_sticker`, `queue_provisional_gif`, `reconcile_provisional`, `retry_provisional`, `dismiss_provisional`), `with_visual_transform` bubble entrance, interruptible smooth follow-to-latest, bounded 1-loop/1.5 s autoplay, media reveal fade, picker open/close & sticker tap pulse, provisional GIF poster/spinner fallback, and inline Retry/Remove UI. |

---

## 2. Optimistic message lifecycle & reconciliation architecture

1. **Initiation (`Action::SendSticker` / `Action::SendGif`)**:
   - `App::apply` first checks existing synchronous blockers (`reply_source_visible`, `blocklist.contains`) and returns early before any UI bubble is inserted.
   - A monotonic per-account local identity (`local-pending-<N>`) is generated and inserted into `Account::provisional_sends` together with its `ProvisionalPayload`, `quoting`, cached `poster` (if any), and initial `ProvisionalStage` (`Uploading` for local stickers; `Preparing` for GIPHY MP4 download).
   - A provisional `Message` (`Delivery::Pending`, `from_me: true`, timestamp `now.max(last_ts)`) is inserted into `Conversation::messages`, queued for entrance + bounded autoplay, and followed if `at_bottom`. No SQLite write occurs and no disk/network work runs on the UI thread.
   - For GIFs, `ui::conversation::video` avoids falling back to `attachment(...)` (file card) and renders `gif.animated` when cached, `gif.still` (`provisional.poster`) when only the poster is cached, or a lightweight `palette.surface` frame (`gif.width x gif.height`) with spinner + `"GIF · Sending…"` chip when neither is locally cached.

2. **Reconciliation (`Event::ProvisionalReconciled`)**:
   - Inside `worker.rs::outbound` -> `store_message_reconciling`, once SQLCipher archives the uploaded attachment cleanly, `worker.rs` emits `Event::ProvisionalReconciled { chat, pending_id, message }` **before** spawning `send_outgoing`.
   - `App::reconcile_provisional` removes `pending_id` from `provisional_sends`, aliases animation state (`pending_id -> message.id`) in `InteractionMotion::reconcile_id`, replaces the placeholder row in place, transfers any cached `RowHeight`, and deduplicates if an out-of-order `Event::Messages` copy containing `message.id` arrived earlier.
   - Backend transmission happens **once** on `Command::SendSticker`/`Command::SendGif`; UI reconciliation never sends a second copy.

3. **Failure & retry (`Event::ProvisionalFailed`, `Action::RetryProvisional`, `Action::DismissProvisional`)**:
   - Offline refusals, missing quotes, blocked chats, missing sticker files, failed GIPHY MP4 downloads, media upload errors, and `outbound` decode failures transition the provisional row to `Delivery::Failed` and store the error text in `ProvisionalStage::Failed(error)`.
   - Failed provisional bubbles show inline `Retry` / `Remove` pills and a clean 2-item provisional context menu (`Retry`, `Remove`) without exposing archive-only actions (`Reply`, `Star`, `Pin`, `Forward`, `Edit`, `Delete for everyone`, `Message info`).
   - `RetryProvisional` checks `matches!(stage, ProvisionalStage::Failed(_))` so rapid double-clicks cannot dispatch duplicate retries.

4. **Eviction protection & restart behavior**:
   - **Intra-conversation eviction**: provisional rows carry `Delivery::Pending` / `Delivery::Failed`, which `Conversation::trim_to_window_limits` explicitly blocks from page eviction.
   - **Cross-chat LRU eviction**: `Account::evict_conversations` explicitly exempts any chat present in `self.provisional_sends` even across >8 rapid chat switches.
   - **Restart limitation (by design)**: because provisional UI messages are **never** written to `archive.db` before `outbound` commits the real WhatsApp message, closing or crashing the process mid-upload does not fabricate durable history rows on restart; unresolved uploads simply do not reappear as phantom sent messages. (Documented limitation: manual retry does not persist across full process exit.)

---

## 3. Animation durations, easing curves & layout strategy

| Surface / transition | Constant & duration | Curve & visual motion | Notes / layout invariants |
|---|---|---|---|
| Message entrance | `ENTRANCE_DURATION_SECS` (`150 ms`) | `Curve::Enter` (`cubic-bezier(0.16, 1, 0.3, 1)`), opacity `0.15 -> 1.0`, `ENTRANCE_OFFSET_PX = 7.0` vertical slide | Uses `ui.with_visual_transform` + `multiply_opacity`, keeping hit-testing rects, AccessKit `mark_row` bounds, and `RowHeight` identical from frame 1. Only queued for live open-at-bottom sends/arrivals (`!syncing && !was_empty && !older`). Never replays on history sync, archive scroll, theme switches, or window restore. |
| Smooth scroll-to-latest | `SMOOTH_FOLLOW_DURATION_SECS` (`160 ms`) | `Curve::EaseOut` (`cubic_out`), incremental remaining-distance stepping via `scroll_with_delta_animation(..., ScrollAnimation::none())` | Applied to intentional `follow_outgoing()` while `at_bottom && !has_newer`; `Action::ScrollToBottom` (Ctrl+End / jump-to-bottom button) keeps immediate jump semantics so focused-bubble Ctrl+End behavior stays exact. |
| Picker open / close | `PICKER_TRANSITION_SECS` (`145 ms`) | Open: `Curve::Enter`, alpha `0.15 -> 1.0`, `6.0 px` slide; Close: `.interactable(false)` ghost `Area`, `Curve::EaseOut`, alpha `1.0 -> 0.0`, `6.0 px` slide down | Input and focus return immediately to composer on close; clicks/typing pass through during the 145 ms fade. |
| Sticker tap feedback | `STICKER_PULSE_SECS` (`140 ms`) | Accent stroke + `3.0 px` subtle press pulse on clicked tile | Keeps sticker picker open for rapid multi-sticker sends. |
| Media frame reveal | `MEDIA_REVEAL_DURATION_SECS` (`150 ms`) | `Curve::EaseOut`, alpha `0.0 -> 1.0` tint on transition from `Pending`/`Downloading` -> `Ready` | Zero layout size change; skips pre-cached history thumbnails. |
| Composer text & strips | Instantaneous layout (0 ms lag) | Unchanged | Text wrapping (`typing_never_shows_the_composer_a_frame_late`) and strip spacing (`the_reply_strip_sits_close_above_the_composer`) require exact synchronous geometry; deferred height animation was intentionally rejected to prevent frame-late text jumps or clipping. |

---

## 4. Scroll interruption rules

`SmoothFollow` is immediately cancelled (`cancel_smooth_follow`) and yields to user or anchor intent whenever any of the following occurs:

- Mouse wheel / trackpad `smooth_scroll_delta.y` or raw `MouseWheel` events over the list (`wheel_over_list` / `reader_scrolled`), or carried scroll inertia (`carried != 0.0`).
- Keyboard scrolling or navigation (`Action::ScrollPage`, `pending_scroll`, `key_scroll`, or retained bubble keyboard focus when `!scroll_forced && !hold_bottom`).
- Explicit jumps and anchors (`Action::ScrollToBottom`, `view.anchor`, `app.scroll_anchor`, `app.jump_highlight`, `open_chat`).
- History pagination and divider constraints (`conversation.has_newer`, `conversation.keep_place`, unplaced `unread_divider`, `first_show`).
- Reaction picker open (`view.reaction.is_some()`), active text selection (`text_selection.is_some()`), window focus loss, hidden/minimized window, or `reduced_motion(ui)`.

`ScrollArea::animated(false)` remains disabled globally, preserving `keep_place` compensation, `gap_after` bidirectional pagination cursors, and bounded 1,200-message windows.

---

## 5. Sticker & GIF autoplay policy

- Only newly sent or freshly received live open-at-bottom visible animated stickers (`sticker == Some(true)`) and GIFs (`gif == true`) are queued in `InteractionMotion::autoplays`.
- When `animation::loop_state` reports `LoopState::Animated(dur)`, playback runs for `dur.clamp(0.15 s, 1.50 s)` (**at most 1 loop or 1.5 s**, whichever comes first), then removes the entry and reverts cleanly to existing poster + hover (`response.hovered()`) or audio-sticker sound playback (`sounding`).
- `LoopState::Static` (static stickers) and `LoopState::Failed` terminate autoplay immediately without scheduling any redraws.
- `LoopState::Loading` carries a `4.0 s` decode wait ceiling (`INITIAL_AUTOPLAY_DECODE_WAIT_SECS`) so corrupt/stalled decoders cannot keep timers alive.
- Reuses `src/animation.rs` (`MAX_RESIDENT_FRAMES = 450`, `IDLE = 20 s` eviction) directly — zero duplicate decoders or frame caches.

---

## 6. Before/after performance measurements (Phase 18 `17d9765` vs Phase 19 `d9de0f6`)

| Metric | Phase 18 (`17d9765`) | Phase 19 (`d9de0f6`) | Notes / methodology |
|---|---|---|---|
| Non-demo release binary (`target/release/whatsappRust`) | `86,337,088` B (~82.34 MiB) | `86,424,256` B (~82.42 MiB) | `+87,168` B (`+0.10%`) |
| Demo release binary (`--features demo`) | `88,428,608` B (~84.33 MiB) | `88,516,416` B (~84.42 MiB) | `+87,808` B (`+0.10%`) |
| Warm `--demo-shot` startup (`1180x780`) | `0.221 s` (`about`) | `0.244 s` (`chat --demo-shot-delay 0`) | Comparable single-run startup (~23 ms variance) |
| Release `--demo-tour-frames` (`launch`, 1,230 frames @ 30 fps) | N/A | `42.815 s` wall time (41.00 s virtual) | Encoded to `phase19-launch-tour.mp4` (`2.1 MiB`) |
| Click-to-pending UI bubble latency (`--release`) | Waited on disk/network/upload before insertion | Sticker median **`573 µs`**, GIF median **`503 µs`** | Measured over 10 sends each (`phase19_motion_and_latency_benchmark`, includes `App::apply` + `egui::Context::run_ui` frame) |
| Authoritative upload / network latency | Asynchronous worker upload + stanza ack | Unchanged (real backend delay preserved cleanly; reconciled in place without double-send) | UI bubble appears on next UI frame without claiming reduced network RTT |
| Frame times during active entrances + smooth follow (`1180x780`, `--release`) | N/A | Mean **`767 µs`**, max **`1,152 µs`** | 25 active frames over settled layout (~1.15 ms worst frame << 16.6 ms 60 Hz budget) |
| Bounded active motion state (`MAX_*_ACTIVE = 32`) | N/A | `capped_entrances = 32`, `capped_autoplay = 32` | Verified after 35 rapid back-to-back sends in release benchmark |
| Clean 93 s minimized soak (`scripts/minimized-soak.py`, no concurrent compilation) | Phase 18 60s soak had parallel workload (`cpu_s` 2.89 -> 4.31) | Visible: RSS `148,332 KB`, PSS `135,728 KB`, Dirty `72,300 KB`, `cpu_s=0.32`<br>Minimized `t=30s..90s`: RSS **`147,984 KB`**, PSS **`135,341–135,344 KB`**, Dirty **`71,952 KB`**, `cpu_s=0.38` (**+0.000 s** across `t=30s..90s`!)<br>Restored `t=93s`: RSS `148,412 KB`, `cpu_s=0.43` | Genuine KWin minimize on Wayland with **0.000% steady-state minimized CPU** (`t=30s..90s`) and flat memory |

---

## 7. Build metadata & About alignment verification

- Fixed `build.rs` stale revision issue (`a49f858` seen in Phase 18 -> exact `d9de0f6` verified in `about.png` and `identity::tests::embedded_revisions_match_git_checkout` across commits).
- `WHATSAPPRUST_UPSTREAM_REVISION` now resolves via `git merge-base HEAD refs/remotes/upstream/main` -> `1926cd8dfcf3c35707b6bdf7444ef3ffec6fb7a2`.
- Re-verified Phase 18 `src/ui/about.rs` alignment visually in `/tmp/whatsappRust-phase19/about.png` (`Version 0.22.1`, `Upstream 1926cd8`, `Build d9de0f6`).

---

## 8. Test & CI results

| Check | Outcome | Details |
|---|---|---|
| `cargo fmt --all --check` | **PASS** | Clean |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | **PASS** | `0` warnings |
| `.github/scripts/check-dependency-sources.py` & `check-review-evidence.py` | **PASS** | Clean |
| `cargo test --locked --all-targets` (default features) | **PASS** | `2,939` lib + `20` bin + `10` integration = **`2,969` passed, `0` failed**, `31` ignored |
| `cargo test --locked --all-targets --all-features` | **PASS** | `2,939` lib + `22` bin + `10` integration = **`2,971` passed, `0` failed**, `31` ignored |
| `cargo test --release --locked --lib -- phase19_motion_and_latency_benchmark --ignored --nocapture` | **PASS** | Release frame-time, pending-latency, and cap verification |
| `cargo test --release --locked --lib -- identity::tests::embedded_revisions_match_git_checkout` | **PASS** | Release binary git revision verification |
| Live-account network sends / hardware VoIP / physical GIPHY key queries | **UNEXECUTED** | Excluded from automated runs per privacy/offline safety; awaits maintainer live test profile session |

New regression tests added in `src/interaction_motion.rs` (6 tests), `src/app.rs` (`optimistic_motion_tests`, 9 tests + 1 ignored release benchmark), `src/backend/worker.rs` (`offline_provisional_sticker_and_gif_refuse_without_persisting_rows`), and `src/identity.rs` (`embedded_revisions_match_git_checkout`).

---

## 9. Evidence files (outside git tree)

- Screenshots:
  - `/tmp/whatsappRust-phase19/about.png` (About screen showing `Build d9de0f6`, `Upstream 1926cd8`, aligned columns)
  - `/tmp/whatsappRust-phase19/chat.png` & `/tmp/whatsappRust-phase19/chat-warm.png`
  - `/tmp/whatsappRust-phase19/sticker-sent.png` (Stickers picker grid open)
  - `/tmp/whatsappRust-phase19/sticker-bubble.png` (Sent sticker bubble entered and scrolled cleanly)
- Recordings:
  - `/tmp/whatsappRust-phase19/phase19-launch-tour.mp4` (`1180x780`, 30 fps, 1,230 frames, 41.00 s, `2.1 MiB`)
  - `/tmp/whatsappRust-phase19/phase19-sticker-gif-clip.mp4` (`1180x780`, 30 fps, 9.00 s sticker/picker clip, `473 KiB`)

---

## 10. Maintainer verification instructions

Non-demo release executable:
`/home/chandan/Desktop/whatsappRust/target/release/whatsappRust`

Launch in the isolated test profile (`~/.local/share/whatsappRust-test-profile/default`):

```sh
/home/chandan/Desktop/whatsappRust/scripts/run-test-profile.sh /home/chandan/Desktop/whatsappRust/target/release/whatsappRust
```

Suggested checks:
1. Open **Settings → About** and confirm `Build` shows the Phase 19 revision and columns align.
2. Send rapid stickers (both static and animated WebP) and check:
   - Immediate pending sticker bubble appears next frame with no jump.
   - Smooth follow-to-latest glides to the bottom (`~160 ms`) and stops immediately if you scroll up.
   - Animated stickers briefly auto-play (`<= 1 loop` or `~1.5 s`), then pause cleanly until hovered.
3. Disconnect network briefly (or trigger a missing-file/GIPHY failure) and send a sticker or GIF to verify the inline `Failed` (`Not sent`) state and single-shot `Retry` / `Remove` recovery.
4. Check `docs/validation/INTERACTIVE_TESTING_REPORT.md` items once verified.
