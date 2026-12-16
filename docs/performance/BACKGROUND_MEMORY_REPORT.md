# Background memory bounds — Phase 14 report

Date: 2026-12-16. Branch: `perf/background-memory-and-media`, from
`validation/history-window-hardening` (`fbf19f0`). Upstream base
`1926cd8`; `main`/`develop` untouched. Companion:
`docs/performance/MEDIA_MEMORY_AUDIT.md`.

## 1. Confirmed bottlenecks (exact locations)

1. **Hidden open-chat accumulation.** Intra-conversation trimming
   ran only in `messages()` (`src/ui/conversation.rs`, draw path).
   While minimized/hidden no frame draws, and the event handlers
   in `src/app.rs` trimmed only non-open chats — live arrivals
   into the open chat merged without bound.
2. **Live-tail cursor leapfrog.** `fetch_newer` derived its
   `LoadNewer` cursor from `messages.last()`; a live arrival
   merged beyond an eviction gap became the tail, so paging newer
   from it would skip the gap forever.
3. **Mid-anchor growth.** `trim_to_window` drops nothing while
   the anchor is mid-conversation (by design, to protect the
   viewport); live merges grew residency past the cap until the
   anchor reached an end (Phase 13 measured 1,500 → 2,000).
4. **Count cap ≠ byte bound.** 1,200 messages of 20 KB bodies =
   24 MB payload within the count cap; thumbnails add ~5 KB each
   in the synthetic worst case.
5. **Decode transients** (media report): audio decode held ~4×
   retained size at peak; photo decode held ~570 MB transient
   for one 24 MP image. Both fixed and measured there.

## 2. Fixes applied

- **Viewport-anchored background trimming.** `Conversation.viewport_top`
  records the first row drawn each frame. Event handlers now trim
  every chat (open chat anchored on `viewport_top`/scroll anchor,
  others newest-anchored), deferred only while a jump is settling
  (`scroll_anchor` active in the open chat). Trimming never drops
  pending/failed sends or protected ids (selection, anchors) —
  if both ends are blocked the overshoot is documented in §3.
- **Live-tail separation.** When the open chat is over its limits
  and the anchor is not in the newest page, new arrivals (not own
  sends, not edits of resident messages) are **not merged** —
  the worker has already persisted them, so they stay
  archive-backed behind `gap_after` and page in contiguously via
  `LoadNewer` on scroll-down. `has_newer` is set; own sends and
  resident edits still merge immediately.
- **Gap cursor.** `Conversation.gap_after` = last contiguous
  resident key; set by back-trimming and captured pre-merge on
  live arrivals; `fetch_newer` pages from it (never from a live
  tail); `NewerMessages` advances it only to the fetched page's
  end and clears it on completion.
- **Byte budget.** `MAX_RESIDENT_BYTES = 16 MiB` estimated
  (ids/senders/text/thumbnails/quoted summaries) enforced by the
  same trim alongside the 1,200 count cap.
- **Anchor-landing protection** (from Phase 13 GUI testing):
  keep-place adjustment and near-top fetch are suppressed while
  a jump highlight settles; trim likewise deferred that frame.

## 3. Actual bounds after the fix

| Scenario | Resident bound | Mechanism |
|---|---|---|
| Visible, anchor at newest end | ≤1,200 msgs / ≤16 MiB est. | view trim (front) |
| Visible, anchor mid-conversation | frozen at arrival-time size (live tail not merged); trim resumes at ends | skip-merge + deferred trim |
| Hidden/minimized, any anchor | ≤1,200 + one page burst, unless both ends blocked by pending/protected (then overshoot persists until they clear — documented exception, recovery on next trim) | event trim anchored on last drawn viewport top |
| Non-open chats | ≤1,200 / 16 MiB per chat, ≤8 chats/account | event trim + account LRU |
| Aggregate per account | ≤8 × 1,200 msgs, ≤8 × 16 MiB est. payload (plus struct overhead ~0.7 KB/msg) | both caps compose |
| Multi-account | per-account bounds × account count (accounts are user-created, typically 1–3) | — |
| Demo/headless (`retain_all_conversations`) | unbounded by design (seeded fixtures have no archive to re-page from; production tray/headless-from-`App::new` is **not** exempt — asserted in test) | exemption is constructor-scoped |

Overshoot conditions (all tested): mid-anchor (no growth now —
arrivals skip-merge instead of growing the window), pending-send
pages (blocked side; other side still trims unless it holds the
anchor), selection/anchor pages, jump-settling frames (≤2 s
highlight), and hidden-open with a mid viewport (frozen at
minimize-time size; arrivals skip-merged).

## 4. Regression tests (new this phase)

- `hidden_open_chat_arrivals_stay_bounded_and_keep_the_gap_cursor` —
  600 arrivals into a hidden open chat: bounded, pending send
  kept, gap cursor not leapfrogged, `LoadNewer.after == gap`.
- `mid_history_live_tail_stays_in_the_archive_until_scrolled_to` —
  arrivals not merged mid-history; own send and resident edit merge.
- `stress_hidden_open_chat_arrivals` (ignored measurement) —
  50,000 arrivals hidden: resident pinned at 1,200, gap at the
  eviction boundary, RSS +1,356 KB in the debug test process.
- Phase 13 tests (`trim_drops_…`, `overshoot_…`,
  `newer_pages_refill_…`, GUI navigation) all still pass —
  the mid-anchor overshoot test now documents the unit-level
  trim contract; production growth is prevented at merge time as
  above.
- Archive tiling test for `messages_after` (Phase 12) unchanged.

## 5. Retention-limit comparison (release, 50k paged)

| Cap | Elapsed | merge() | ΔRSS | Resident |
|---|---|---|---|---|
| 600 | 64.3 ms | 43.3 ms | +1,620 KB | 600 |
| **1200 (kept)** | 114.3 ms | 83.7 ms | +2,128 KB | 1,200 |
| 2400 | 211.7 ms | 153.3 ms | +3,260 KB | 2,400 |
| unbounded | 2,855 ms | 2,845 ms | +48,120 KB | 50,000 |

1200 kept: middle memory, ≥20 pages of scroll context each way,
per-page merge ~0.1 ms at cap. `merge()` rewrite remains rejected
(bounded residency already caps its cost; measured at cap).

## 6. GUI navigation

Phase 13's archive-backed frame test
(`jumping_across_eviction_boundaries_stays_bounded_and_lands`)
passes unchanged on this branch, including landing on a far-up
target after paging in from the archive and jumping back to the
newest message across evicted newer pages. Compositor-driven
wheel input over a 50k chat was not driven (frame-level tests
only — stated honestly, same limitation as Phase 13).

## 7. Minimized soak (fresh, release binary, 1800 s)

`scripts/minimized-soak.py` with the release demo binary rebuilt
from this branch's code (88,427,328 B), isolated HOME/XDG,
trim period 0, no other builds or heavy workloads running.
Samples every 30 s (61 samples), stderr captured to
`soak2-stderr.log`, system `MemAvailable` recorded per sample.

| Stage | RSS | PSS | Private_Dirty | CPU time |
|---|---|---|---|---|
| Visible (2 s after start) | 148,700 KB | 133,168 KB | 73,564 KB | 0.88 s |
| Minimized t=30 s (trim fired) | 148,400 KB | 132,828 KB | 38,540 KB | 0.93 s |
| Minimized t=600 s | 148,400 KB | 133,084 KB | 38,540 KB | 0.96 s |
| Minimized t=1200 s | 148,400 KB | 131,848 KB | 38,540 KB | 0.99 s |
| Minimized t=1800 s | 148,796 KB | 132,221 KB | 38,936 KB | 1.02 s |
| Restored | 148,796 KB | 132,222 KB | 38,936 KB | 1.02 s |

- **Duration 1803 s completed.** Exit `signal:15` is the
  harness's own `terminate()` after the restore sample (recorded
  by the harness; the app responded normally throughout).
- CPU while minimized: **+0.14 s over 1800 s (~0.008 % of one
  core)** — no repaint/timer activity of consequence.
- Memory: flat RSS/PSS for 30 minutes; private-dirty fell at
  minimize (73.6 MB → 38.5 MB: startup transients + trim) and
  rose only +396 KB by t=1650 s. No growth trend, no allocator
  creep, no texture recreation loop.
- `MemAvailable` stayed 8.6–9.1 GB (no system pressure; unlike
  Phase 13's soak, nothing competed for memory).
- Stderr: no stall warnings this run (Phase 13 saw one 251 ms
  stall under parallel-build load; not reproduced clean).
- Restore: redraw burst within the 3 s post-restore sample was
  below the 10 ms CPU accounting resolution; state intact (same
  process, demo chat with media loaded throughout).

Caveat: demo mode has no live incoming synthesis, so arrivals
during the soak are covered by the §4 tests, not this run.

## 8. Validation

| Check | Result |
|---|---|
| `cargo fmt --all --check` | PASS |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | PASS |
| `cargo test --locked --all-targets` | PASS — 2,914 passed, 0 failed |
| `cargo test --locked --all-targets --all-features` | PASS — 2,914 + integration binaries |
| Release builds | PASS — demo 88,427,328 B; non-demo 86,339,904 B (both rebuilt from this branch's final code) |
| Tour regression | 43.5–43.9 s range (baseline-era 42.8 s; within cross-session variance on this active desktop) |

## 9. Manual live-account verification (PENDING maintainer)

See Phase 13 report §9 checklist (unchanged, still the gate for
calling live flows verified). Isolated profile launch:

```sh
cargo build --release --locked
HOME=$HOME/.local/share/whatsappRust-live-test ./target/release/whatsappRust &
head -c 0 /dev/null; grep -E '^(Rss|Pss|Private_Dirty):' /proc/$(pgrep -n whatsappRust)/smaps_rollup
```

## 10. Remaining risks / Phase 15 priorities

1. Maintainer live-account smoke test (Phase 13 §9) — still the
   top unverified area, now including background-arrival behavior
   with a real busy group.
2. Longer-than-30-minute soaks on a quiet machine (this phase:
   1800 s clean, §7 — no pressure confounds this time).
3. Compositor-driven wheel traversal across eviction boundaries.
4. X11/Windows/macOS runs.
5. Only if profiling then shows it: incremental `merge` indexing,
   allocator-trim experiments, streaming audio playback.
