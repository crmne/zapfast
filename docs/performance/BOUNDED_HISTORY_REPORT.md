# Bounded conversation history — Phase 12 report

Date: 2026-12-16. Branch: `perf/bounded-conversation-history`, from
`validation/runtime-stability` (`763171c`), itself on the validated
stack over upstream base `1926cd8`. No push, no merge into
`main`/`develop`, no CI/publishing. Archive stays the complete
encrypted history; eviction is memory-only and every evicted page
re-pages from the archive.

Commits on this branch:

```
57ada70 Add minimized-window soak harness with exit-status capture
ce77ab5 Only build the trim protected-set when over the resident cap
80877d8 Bound resident history per conversation with bidirectional paging
7d9a62b Add newer-direction archive paging (messages_after)
fa544e4 Add retention stress/regression tests and fix lint   (parent branch tip before report commit)
```

## 1. Baseline reproduction (release, before any change)

Fixture: pages of 60 synthetic messages (200-byte bodies) merged
oldest-ward into one conversation — the Phase 11 `stress_one_large_conversation`
harness, parameterized by `STRESS_MESSAGES`, split timing into
construction vs `merge()` only. Release test build:

| Messages | Total elapsed | `merge()` only | ΔRSS | ΔPrivate_Dirty |
|---|---|---|---|---|
| 1,000 | 2.10 ms | 1.85 ms | +1,756 KB | +1,756 KB |
| 10,000 | 81.9 ms | 80.0 ms | +12,252 KB | +12,252 KB |
| 50,000 | 2.855 s | 2.845 s (99.7 %) | +48,120 KB | +48,120 KB |
| 100,000 | 13.03 s | 13.00 s | +95,444 KB | +95,444 KB |

(Debug-build equivalents from Phase 11: 50k in 14.70 s, +51,060 KB
RSS — debug/release are not compared against each other anywhere
in this report.) Time scales superlinearly (~46× from 10k→50k for
5× messages): `merge()` rebuilt a full id→position HashMap and
re-sorted the whole vector on *every* 60-message page.

## 2. `merge()` evaluation — rewrite rejected on evidence

With the resident window capped (below), `merge()` cost at
production sizes is measured, not assumed: paging 50,000 logical
messages through a 1,200-message resident window took **106.6 ms
total, 79.5 ms inside `merge()`** (833 merges ≈ 95 µs each at
≤1,260 resident). An incremental-index or binary-search rewrite
was therefore **rejected**: the quadratic term was caused by
unbounded residency, which the window removes; at the cap the
rebuild is ~0.1 ms/page against an archive query + render of the
same page. Revisit only if a future profile at capped sizes shows
`merge` hot. No change made to `merge()`.

## 3. Bounded resident window (the kept change)

**Original structure:** `Conversation.messages: Vec<Message>` —
unbounded; every older page appended for the life of the process
(Phase 11: +46 MB private-dirty at 50k in one chat).

**New structure (same Vec, explicit window):**
`Conversation::trim_to_window(anchor, protected)` caps residency
at `MAX_RESIDENT_MESSAGES = 1200` (`src/app.rs`):

- Drops whole 60-message pages from the end *opposite* the anchor
  (cursor message): anchor in newest page → drop oldest (`complete`
  clears; existing older paging re-fetches); anchor in oldest
  page → drop newest (`has_newer` set; new `LoadNewer` re-fetches).
  Anchor in the middle → nothing drops, viewport cannot move.
- The anchor's own page, pending/failed sends, and caller-protected
  ids (selection, scroll anchor, jump highlight) block their side
  (found by test: fallback side must not drop the anchor page).
- Front drops clean `rows` heights for dropped ids; back drops
  set `has_newer`. Drafts, scroll state and selection live outside
  `Conversation` and are untouched. The archive is never written
  by eviction.

**Bidirectional paging (prerequisite, commit `7d9a62b`):**
`Archive::messages_after` mirrors `messages()` with an exclusive
after-key and identical `(timestamp, history_order, rowid)`
ordering — query only, no schema change. Worker:
`Command::LoadNewer` → `send_newer_page` → `Event::NewerMessages`,
through the same privacy `withhold` path as `LoadChat`
(`WithheldPage::NewerPage`, replayed on unlock).

**Navigation safety:**
- Scroll up: existing older paging unchanged (front-trimmed pages
  re-fetch identically).
- Scroll down / stuck to bottom with `has_newer`: UI triggers
  `Action::FetchNewer` (debounced by `loading_newer`).
- Jump to latest (Ctrl+End scroll completion): with `has_newer`,
  reloads the newest window instead of paging 60-by-60.
- Quote/search jump to a message outside the window: `load_until`
  and the search-open path detect missing+`has_newer`, reload the
  newest window (pending sends preserved), and the existing
  anchor-follow (`settle_pending_follow`, now also settled on
  fresh-page arrivals) pages older from there. Older-side targets
  keep the existing LoadUntil flow.
- Incoming messages while browsing old history: live merges append
  sorted; `has_newer` stays set (gap intact) and refill triggers
  when the reader returns to the bottom.

**Cap evaluation (measured per-message cost ≈0.96 KB private-dirty
at release from §1):**

| Cap | Per-chat retained (payload+overhead) | ×8 chats aggregate | Pages of context |
|---|---|---|---|
| 600 | ~0.6 MB | ~4.6 MB | 10 |
| **1200 (chosen)** | ~1.2 MB | ~9.2 MB | 20 |
| 2400 | ~2.3 MB | ~18.4 MB | 40 |

1200 chosen: ≥10 screens of buffer in each direction at typical
row counts, aggregate bounded under 10 MB payload-class memory
per account, and the measured point in §4. 600/2400 are
extrapolations from the measured per-message cost, labelled as
such; paging cost per page is cap-independent either way.

**Demo/headless exemption:** `retain_all_conversations` (demo/test
apps seed conversations with no archive behind them) now covers
both retention layers. Production windows are never exempt;
production-path tests construct apps via `with_accounts`
(`retain_all=false`) to exercise the real policy.

## 4. After measurements (identical fixtures, release)

50,000 logical messages paged through the 1,200 window
(anchor at newest end, as scrolling up from the bottom):

| Metric | Before (unbounded) | After (window 1200) | Δ |
|---|---|---|---|
| Elapsed | 2.855 s | 0.107 s | **−96.3 %** |
| `merge()` time | 2.845 s | 0.080 s | −97.2 % |
| ΔRSS | +48,120 KB | +2,192 KB | −95.4 % |
| ΔPrivate_Dirty | +48,120 KB | +2,192 KB | −95.4 % |
| Resident messages | 50,000 | 1,200 | bounded |

Allocator retention is reported separately and not hidden: in the
100-conversation production-sweep fixture (Phase 11, unchanged
code path), sweeping 20,000 → 1,600 messages returned only ~half
the RSS delta (glibc arenas); payload −92 % ≠ RSS −92 %. The
window bounds *resident payload*; freed arenas are reusable heap,
not a leak (flat across 30 minimize cycles and the soak).

Tour regression (release, pinned 1180×780): 43.92 s / 43.72 s /
43.54 s today vs 42.79–42.85 s baseline-era runs (+~2 %, within
the 42.8–43.9 s cross-session variance observed on this active
desktop; the one per-frame allocation the change introduced —
the protected-id set — is now built only when over the cap).
Binary: 88,426,688 B demo release (+0.03 % vs audit binary);
86,321,088 B non-demo release.

Archive fixture (debug, unchanged code): `history_write_bench`
38,840 msgs/2,000 chats filed in 24.01 s (archive 83.9 MiB +
WAL 5.6 MiB), replay 21.53 s, 5,000 deletions 2.80 s;
`catch_up_bench` 15k msgs 6.20–6.56 s across runs.

## 5. Tests

New/changed tests (all in the main suite unless noted):

- `archive::tests::messages_after_tiles_with_messages_before` —
  older/newer paging tile 130 messages (incl. same-timestamp
  history_order groups) with no gap/overlap; past-end is empty.
- `trim_drops_the_far_end_and_protects_pending_and_selection` —
  front/back/middle anchor behaviour, pending + selection blocks.
  (First run caught the anchor-page fallback bug; fixed in trim.)
- `newer_pages_refill_after_eviction_without_duplicates` —
  evict newest, refill via `Event::NewerMessages`, order intact,
  `FetchNewer` debounce flags.
- `an_evicted_chat_repages_and_keeps_its_draft` (Phase 11) —
  reopen after whole-chat eviction; drafts survive.
- Stress measurements (ignored, run explicitly):
  `stress_one_large_conversation` (env-sized, merge-timed,
  optional `STRESS_TRIM=1` window mode),
  `stress_many_conversations_production_sweep`,
  `catch_up_bench`, `history_write_bench`.
- Demo long-chat jump test initially failed under the window
  (seeded in-memory fixture > cap); resolved by the demo
  exemption above, which is itself test-covered by the suite.

Full checks on this branch: `cargo fmt --check` PASS; clippy
`--all-targets --all-features -D warnings` PASS (after fixing one
lint in the new tests); `cargo test --all-targets` **2,910 passed,
0 failed**; `--all-features` **PASS** (same counts + demo-gated
binaries); release builds PASS (demo + non-demo). One pre-existing
timing flake (`a_contact_typing_steps_the_window_ten_times_a_second`)
failed once in a full run and passed on isolated rerun, as in
prior phases.

**Unexecuted:** live WhatsApp flows of every kind; X11/Windows/
macOS; GUI-level rapid scroll across eviction boundaries with a
real compositor (covered at unit/app level + demo tours, not by
scripted wheel input over a 50k chat); 100k-message *windowed*
navigation at UI level.

## 6. Soak (fixed harness, `scripts/minimized-soak.py`)

Harness v2 records child PID, captures stdout/stderr to files,
distinguishes clean exit / signal / harness error, and samples
RSS/PSS/private-dirty/CPU every 30 s. Run (debug demo binary,
trim period 0, release-equivalent lifecycle code):

- **600 s minimized completed.** CPU time 0.98 s → 1.29 s over the
  whole soak (~0.02 % of one core); RSS 176,316 → 98,840 KB and
  private-dirty 41,608 → 5,688 KB by t=600 s, with stepwise drops
  at ~360–480 s coinciding with parallel release builds on this
  machine (kernel reclaim under memory pressure is a confound;
  the process's own allocations did not grow at any sample).
- Exit: harness `terminate()` after restore at t=600 s (recorded
  `exit=-15 kind=signal:15`, i.e. our own SIGTERM; the app had
  responded normally to restore immediately before). One 251 ms
  stall warning in captured stderr (single occurrence, by the
  shell's own stall watcher).
- 30-minute soak: **not attempted** (session practicality); the
  10-minute target was met. Phase 11's unexplained disappearance
  is attributed to the old harness discarding stderr + an
  external window close on this active desktop; v2's captured
  stderr shows no crash this run.

## 7. Bugs found and fixed in this phase

1. Trim fallback could drop the anchor's own page (found by the
   new trim test): anchor id now blocks both sides.
2. `load_until` reload semantics: returning `asked=true` after a
   newest-window reload would stall anchor-follow (settle only
   re-asks when `!asked`); reload now returns false and settle
   (also triggered on fresh-page arrivals) pages older from the
   new window.
3. `PendingFollow` constructed in the search guard initially used
   placeholder frame/focus; now mirrors the quote-jump path.
4. Protected-id set was built every frame; now only when over cap.
5. Clippy `useless_conversion` in new test code (fixed).
6. Demo long-chat regression from intra-chat trim — demo
   exemption extended to both layers (by design, documented).

No correctness bug was found in the shipped retention/trim code
paths themselves beyond (1), which was caught before first commit.

## 8. Remaining bottlenecks (prioritized)

1. **Intra-conversation `merge()` HashMap+sort per page** — now
   bounded to ~95 µs/page at cap (release); only worth revisiting
   if residency caps are ever raised ≫2400.
2. **Allocator retention** — freed payload returns ~50 % of RSS
   promptly; peak RSS in long sessions will sit above live
   payload. No `malloc_trim` (speculative, pause risk).
3. **Contacts/chats metadata residency** — grows with address
   book; unmeasured at scale; no evidence of a problem yet.
4. **Rendering cost split** — tour marginal cost ≈1.5 ms/frame
   (fps30→60 slope) but layout/tessellate/upload/present remain
   unisolated without `perf` (missing here).
5. **Async queue depths** — unbounded channels showed no growth
   under 38k-message fixtures; watch item only.
6. **GPU texture memory** — mostly outside RSS; demo tour peak
   private-dirty 89 MB is the CPU-side bound we can see.

## 9. Recommendations for Phase 13

1. Maintainer live-account smoke test (Phase 11 checklist) —
   still the top blocker for calling live flows verified.
2. GUI-level eviction navigation test (scripted wheel over a
   >1200-message fixture through the demo harness) once a
   scroll-driving fixture narrower than the window exists.
3. 30-minute release-binary soak with harness v2 on a quiet
   machine (no parallel builds) to remove the reclaim confound.
4. Only if profiling then shows it: incremental merge indexing
   or `malloc_trim` on background trim — each behind its own
   before/after measurement, per this phase's rule.
5. i18n regeneration for new strings (maintainer process).

## Reproduce

```sh
cargo test --release --locked --lib stress_one_large_conversation -- --ignored --nocapture
STRESS_MESSAGES=10000 cargo test --release --locked --lib stress_one_large_conversation -- --ignored --nocapture
STRESS_TRIM=1 cargo test --release --locked --lib stress_one_large_conversation -- --ignored --nocapture
cargo test --locked --lib catch_up_bench -- --ignored --nocapture
python3 scripts/minimized-soak.py 600 ./target/debug/whatsappRust
```
