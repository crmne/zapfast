# whatsappRust optimization results

Evidence-first pass over `docs/performance/PERFORMANCE_AUDIT.md`.
An item was only implemented with a measured or source-confirmed
resource problem, measured before and after with the same method,
and kept only if the gain beat run-to-run noise. Rejected
experiments are recorded with their numbers.

Base for all comparisons: `perf/background-lifecycle` (`47c4045`)
on top of `feature/chat-themes` (`a49f858`). Machine and build as in
the audit (i5-1334U, release `--locked --features demo` unless noted).

## Kept: bounded conversation retention (branch `perf/conversation-retention`, commit `82c1597`)

**Root cause (audit F2, source-confirmed).** Every opened chat's
loaded history stayed resident for the whole session:
`Account.conversations` (`src/account.rs`) only lost entries via
`forget_chat`; older pages appended by 60 (`PAGE`) with no cap,
plus a per-message `rows` height map.

**Change (smallest maintainable fix).** Per-account LRU bound of 8
conversations (`Account::evict_conversations`, recency touched on
message events and on drawing a conversation, swept once per
`background_frame`). The open chat is never evicted. Evicted
histories re-page from the archive on next open through the
existing `LoadChat`/page machinery — no schema or protocol change.
Demo/headless apps are exempt (`retain_all_conversations`): their
seeded conversations have no archive behind them to re-page from.

**Measured (same synthetic probe before/after, 50 chats × 200
messages × 200-byte bodies inserted through the real
`Conversation::merge` path):**

| Metric | Before | After | Δ |
|---|---|---|---|
| Retained conversations | 50 | 8 | **−84.0 %** |
| Retained messages | 10,000 | 1,600 | **−84.0 %** |
| Payload bytes retained | 2,242,500 | 359,120 | **−84.0 %** (−1,883,380 B) |

(Payload = id+chat+text bytes; struct/row-map overhead scales the
same way on top.)

**Regression checks.**
- Full suite: 2,905 passed / 0 failed (a first cut at 8 without the
  demo exemption failed 6 demo/tour tests that index seeded
  conversations directly — that failure is what produced the
  exemption; with it, all pass).
- Release tour capture, pinned `--demo-size 1180x780` for
  reproducibility on an active desktop: 42.79 s and 42.81 s for
  1,230 frames, vs 42.85 s baseline (≈0 %, noise). An early attempt
  without the pinned size hit "missing UI target at step 5" twice
  (window placement variance while the desktop was in use), which
  is why the size is pinned; the tour *tests* (same steps,
  headless) pass regardless.
- Binary size: 88,397,248 → 88,412,352 B (+0.02 %).

**Trade-offs.** Reopening an evicted chat costs one archive page
query (60 rows, indexed) plus the usual event round-trip —
milliseconds, and only for chats outside the 8 most recent.
Jump-to-quote into an evicted chat falls back to the existing
load-then-jump path. Drafts, selection and scroll state for the
open chat are untouched (the open chat cannot be evicted).

## Rejected experiment: SQLite page-cache / mmap pragmas (branch `perf/sqlite-cache`, deleted)

Audit F5: `Archive::prepare` set only WAL + `synchronous=NORMAL`;
no `cache_size`/`mmap_size` anywhere. Experiment protocol: run the
existing synthetic fixture (`catch_up_bench`, 15,000 messages /
60 chats, debug build) 3× per variant; keep only if median
improvement >10 % with non-overlapping ranges.

| Variant | Runs (s) | Median | Δ vs baseline |
|---|---|---|---|
| Baseline | 6.56 / 6.31 / 6.33 | 6.33 s | — |
| `cache_size = -16000` (16 MiB) | 6.09 / 6.08 / 6.33 | 6.09 s | −3.8 % |
| cache + `mmap_size = 256 MiB` | 6.02 / 6.11 / 6.07 | 6.07 s | −4.1 % |

**Rejected.** ~4 % is within run-to-run variance for this fixture,
and `mmap_size` carries its own caveats (WAL/filesystem behaviour,
interaction with the encrypted codec) that a 4 % debug-build gain
cannot justify. The archive code is unchanged on the kept branch.
Revisit only with a release-mode, larger-than-RAM archive fixture
where page-cache pressure is actually demonstrated.

## Investigated, already present (no change made)

- **Virtualized transcript:** rows near the viewport are measured,
  distant rows reuse cached `RowHeight`s (`src/app.rs:277`,
  `src/ui/conversation.rs` scroll-area layout). Contact/chat lists
  are plain egui lists over already-paged data.
- **Lazy/paginated history:** `PAGE = 60` archive pages via
  `PageKey`, phone history on demand, history-start short-circuit
  (`src/backend/worker.rs` `send_page`/`fetch_older`). The new LRU
  bound relies on this existing machinery.
- **Thumbnail-first media:** bounded decoding with PHOTO/THUMBNAIL
  limits before decode (`src/bounded_image.rs`), archive-retained
  thumbnails, 48 MiB decoded-pixel image budget with LRU sweep
  (`src/image_cache.rs`), ≤450 resident animation frames with
  20 s idle eviction (`src/animation.rs`).
- **Event-driven repaint / idle timers:** audit-verified at
  0.0–0.1 % CPU idle; decorative repaints already gated on
  focused/!minimized/!occluded in fastframe-ui; video already
  pauses when unseen. The background-trim commit (`47c4045`)
  handles long-background texture retention.

## Rejected without experiment (no evidence of a problem)

- **Bounded async queues (F4):** unbounded command/event channels
  showed no queue growth in any measured state; the only senders
  are user gestures and the protocol library, drained per frame
  and batched 500/250 ms on write. A bounded blocking send on the
  UI thread risks deadlock for no demonstrated gain.
- **Startup lazy initialization (F6/F8):** measured app-side init
  is tens of ms (interface-font selection 13.6 ms in tour logs);
  the cold/warm startup delta (1.27 s → 0.23 s) is OS page cache
  and first Mesa shader compilation.
- **Cargo feature/dependency removal:** no unused-dependency
  evidence was producible here (`cargo machete`/`cargo bloat` not
  installed); the binary grew only +0.24 % across the fork's
  feature work. Removing reachable features (calls, codecs,
  emoji) would need per-feature reachability proof, not a guess.
- **GUI/daemon split:** audit idle CPU is already ~0 %; no
  substantial benefit is proven, so no architectural rewrite.

## Remaining bottlenecks (unchanged, honestly open)

- **F1:** tour/frame cost is still unisolated (layout vs
  tessellation vs texture upload vs PNG encode summed). Needs
  `perf` (unavailable here) or tour-driver instrumentation before
  any rendering optimization can be justified.
- Retained metadata beyond history: all chats/contacts and their
  search state stay resident (bounded by address-book size, not
  by session length in the same way; not measured at scale).
- GPU texture atlas growth with the glyph/emoji set actually
  drawn; bounded in practice by the offered emoji catalogue, not
  directly measured here.
- Live large-archive UI costs (search, unread-mention counts over
  100k+ messages) — fixtures exist (`write_batching` bench) but
  were not run at that scale in this pass.

## Reproduce
```sh
cargo test --locked --lib retained_conversations_are_bounded -- --nocapture
cargo test --locked --lib catch_up_bench -- --ignored --nocapture   # 15k-message fixture
cargo build --release --locked --features demo
./target/release/whatsappRust --demo-tour --demo-tour-frames /tmp/f --demo-fps 30 --demo-size 1180x780
```
