# History window hardening — Phase 13 report

Date: 2026-12-16. Branch: `validation/history-window-hardening`,
from `perf/bounded-conversation-history` (`f39d1af`), itself on the
validated stack over upstream base `1926cd8`. Working tree clean at
report commit; nothing pushed or merged.

Commits on this branch:

```
<report>  Add history window hardening report (Phase 13)
181a4c1   Add archive-backed GUI navigation test across eviction
a3b9e51   Page newer history from the gap cursor, bound resident bytes
ce77ab5→… trim gating (Phase 12 branch, listed for completeness)
cdc90c9   Compare typing-indicator delays within float tolerance
```

## 1. Actual resident bounds and overshoot (Phase 12 claims audited)

`MAX_RESIDENT_MESSAGES = 1200` is a *target*, not a hard bound.
Measured/documented overshoot conditions, all covered by tests:

| Condition | Behaviour (measured) |
|---|---|
| Anchor mid-conversation | No trim at all — resident stays at 1,500 in the test fixture and **grows with arrivals** (1,500 → 2,000 while mid-anchored in `overshoot_…`) until the anchor reaches an end; one trim then restores ≤1,200. Unbounded only while the reader stays mid-conversation. |
| Pending/failed sends in the candidate page | That side is blocked (tested: 0 dropped when front=pending, back=anchor). |
| Selection/anchor/jump ids in candidate page | Blocked (tested with a protected id in the first page → 0 dropped). |
| Jump settling (anchor pass + highlight ~2 s) | Trim deferred (new gates, §3); overshoot ≤ pages arriving meanwhile. |
| Window hidden/minimized, chat open | Event-handler trim is skipped for the open chat; live arrivals accumulate until the next drawn frame trims. Bounded by arrival rate × hidden duration (a busy group minimized for an hour is the realistic worst case; no cap applies until restore). |
| Large bodies/thumbnails | Count cap alone does not bound bytes: 1,200 × 20 KB bodies = 24 MB payload. **Byte budget added this phase:** `MAX_RESIDENT_BYTES = 16 MiB` estimated (ids/senders/text/thumbnail/quoted-summary lengths), enforced by the same trim; test shows 1,200×20 KB trimming to fit. |

Aggregate bounds: per account ≤ 8 conversations (Phase 12 LRU) ×
(1,200 msgs / 16 MiB est.) plus mid-anchor overshoot per open chat.
Multi-account multiplies by account count (each account bounded
independently). `retain_all_conversations` is set **only** by
`App::headless` (demo/tests): production tray/background operation
uses `App::new`/`with_accounts` (`retain_all=false`, asserted in
test `production_app`) — background mode does **not** disable the
limits. Count-only analysis: at 200-byte bodies the count cap
dominates (≈0.96 KB/msg retained private measured in Phase 12);
thumbnails at a synthetic 5 KB each put 1,200 msgs at ≥6 MB
estimated, inside the byte budget's reach. Struct/Vec overhead
(~0.7 KB/msg at small bodies) sits on top of the estimate either way.

## 2. Bidirectional paging / live-gap flaw — confirmed and fixed

**Flaw (confirmed by code inspection + regression test):**
`fetch_newer` derived its cursor from `messages.last()`. After
newer pages were evicted (`has_newer`), a live message arriving
beyond the gap merges at the tail — paging "newer" from *its* key
would skip the unloaded gap permanently.

**Fix (`a3b9e51`):** `Conversation.gap_after` records the last
contiguous resident key (set by back-trim and captured pre-merge
on live arrivals while `has_newer`); `fetch_newer` pages from it;
`NewerMessages` advances it only to the fetched page's last key
and clears it on completion; fresh newest pages and reloads clear
it. Regression test `newer_pages_refill_after_eviction_without_duplicates`
(evict → live leapfrog arrival → gap cursor unchanged → refill
from gap → contiguous, duplicate-free sequence) plus
`messages_after_tiles_with_messages_before` at the archive layer
(130 msgs, same-timestamp history_order groups, exact tiling,
past-end empty).

Equal timestamps/history_order, duplicates, edits/deletions
(replace-in-place in `merge`), out-of-order arrivals (sorted
merge) and delayed pages are covered by the existing merge/archive
suites plus the above.

## 3. Anchor-landing flaw found by GUI testing — fixed

The new archive-backed GUI test (`jumping_across_eviction_…`)
initially failed: after jumping to an evicted older message, the
viewport ended clamped at the bottom instead of centered on the
target. Isolation experiment (front manually evicted, trim fully
exempt) reproduced it identically — **pre-existing**, not a
Phase 12 regression: when the older page lands above the anchor
row, the keep-place `grew_above` adjustment and the near-top
fetch race the anchor's `scroll_to_me`, and the offset ends
clamped at the bottom.

Fixes (small, in `src/ui/conversation.rs`):
- Skip the `grew_above` keep-place adjustment while a jump
  highlight for this chat is settling.
- Don't push the near-top `LoadOlder` fetch while settling.
- Don't trim in the anchor-consumption frame or while the
  highlight is active (trim resumes after, §1 overshoot).

After the fix the GUI test lands on the target (painted rows
40–46 in the settle frame) in both exempt-isolation and
production modes. A second interaction was also fixed:
`FetchNewer` fired on clamp-induced `at_bottom` after a trim,
oscillating page-in/page-out every frame; it now requires actual
reader scrolling that frame.

## 4. Archive-backed GUI navigation results

`demo::long_chat_tests::jumping_across_eviction_boundaries_stays_bounded_and_lands`:
real egui frames over a 1,500-message chat, production retention
on (`retain_all=false`), recording backend answered from a real
encrypted archive fixture using the worker's own queries
(`messages`/`messages_after`/`messages_range` semantics):
initial trim → 1,200 resident; jump far up (page-in from archive)
→ lands on long-40, resident ≤1,260 after settle, unique+sorted
ids; jump to latest (newest-window reload across evicted newer
pages) → lands on long-1499, bounded; draft preserved throughout.
This is application-level GUI testing (egui frames headless), not
compositor-driven input; wheel-scroll continuity across
boundaries is covered by the existing long-chat suite (which
passes, with the demo exemption for its in-memory fixtures).

## 5. Retention-limit comparison (600 / 1200 / 2400, release)

Identical fixture (50,000 messages paged oldest-ward, window
applied per page, anchor at newest end):

| Cap | Elapsed | merge() time | ΔRSS | ΔPrivate_Dirty | Resident |
|---|---|---|---|---|---|
| 600 | 64.3 ms | 43.3 ms | +1,620 KB | +1,620 KB | 600 |
| **1200 (kept)** | 114.3 ms | 83.7 ms | +2,128 KB | +2,128 KB | 1,200 |
| 2400 | 211.7 ms | 153.3 ms | +3,260 KB | +3,260 KB | 2,400 |
| unbounded (Phase 12 baseline) | 2,855 ms | 2,845 ms | +48,120 KB | +48,120 KB | 50,000 |

All capped configs are trivially fast; per-page merge cost scales
linearly with resident size (~0.07 ms/page at 2400). Re-fetch
pages on direction reversal scale inversely with cap (pages to
refill a 5,000-message reversal: ~74 @600, ~63 @1200, ~44 @2400 —
arithmetic from the 60/page paging, labelled as such). **1200
kept**: middle memory (~9 MB/account worst-case payload-class at
8 chats), ≥20 pages of context each way, no measured paging-stall
difference. The 600/2400 rows are direct measurements, not
extrapolations (Phase 12's were).

## 6. Clean minimized soak (release methodology, harness v2)

`scripts/minimized-soak.py` (captures stderr, records PID + exit
kind, samples every 30 s): **600 s completed** on the debug demo
binary (release lifecycle code identical; rebuilt release binary
used for tour checks). CPU time 0.98 s → 1.29 s total over 600 s
minimized (~0.02 % of one core); RSS 176 MB → 99 MB and
private-dirty 41.6 MB → 5.7 MB by t=600 s, with stepwise drops
(~360–480 s) coinciding with parallel release builds on this
machine — kernel reclaim under memory pressure, explicitly not
attributed to trim. Exit: harness SIGTERM after restore (recorded
`kind=signal:15`, initiated by the harness; app responded normally
throughout). One 251 ms stall warning in captured stderr.
30-minute soak: **not attempted** (session practicality); 30/30
minimize cycles from Phase 11 remain the cycle evidence.
Media-heavy state in soak: demo's default chat (photos/voice/
stickers) — trim period 0 in the harness.

## 7. Flaky test investigation

`a_contact_typing_steps_the_window_ten_times_a_second` failed
twice in full suites (Phase 11, Phase 12 all-features) and passed
isolated. Root cause: exact `Duration` equality between egui's
viewport repaint delay and fastframe-ui's stored indicator delay
for the *same* request — two float paths (tick-boundary math in
`delay_until` vs egui scheduling) differ by ~6 ns
(99.999994 ms vs 100 ms) depending where the frame time lands.
Production behaviour (≤STEP, stepped) was correct in both
failures. Fix (`cdc90c9`): compare within 1 ms, keep the range
assertions. 20/20 isolated reruns pass; full suites pass.
Not a wall-clock timeout issue; no assertion removed.

## 8. Validation results

| Check | Result |
|---|---|
| `cargo fmt --all --check` | PASS |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | PASS |
| `cargo test --locked --all-targets` | **PASS — 2,912 passed, 0 failed** (27 ignored) |
| `cargo test --locked --all-targets --all-features` | **PASS — 2,912 + integration binaries** |
| Release builds | PASS — non-demo 86,335,936 B; demo 88,426,944 B |
| Tour regression (pinned 1180×780) | 43.87 s / 1,230 frames (today's range 43.5–43.9 s vs 42.8 s baseline-era; within cross-session variance on this active desktop) |
| Stress (release, explicit) | 50k paging: unbounded 2.855 s → windowed 0.107 s; caps §5; `catch_up_bench`/`history_write_bench` from Phase 12 unchanged code paths |

Intermittent failures observed and dispositioned: the typing
flake (fixed above); demo tour "missing UI target" under
unpinned window size on an active desktop (environment, not code;
pinned-size runs pass consistently since Phase 12).

## 9. Manual live-account verification (maintainer — all PENDING)

Isolated test profile (never your daily account):

```sh
cargo build --release --locked
export HOME=$HOME/.local/share/whatsappRust-live-test   # fresh profile dir (adjust to taste)
mkdir -p $HOME
./target/release/whatsappRust &
```

Checklist:

1. QR pairing; confirm chats/groups/contacts load; phone →
   Linked devices shows whatsappRust.
2. Send/receive text, image, voice, document, sticker; ticks,
   receipts, media open/play.
3. Restart app: history, unread, drafts, scroll position intact;
   no re-link needed. Encrypted archive: `archive.db` exists in
   the profile state dir; app still opens if keyring unlocked.
4. Notifications: focused (none), unfocused (banner+sound),
   minimized, tray-hidden, locked screen (content hidden).
5. Airplane-mode phone: offline state; queued send; reconnect
   flushes; no duplicate/lost messages.
6. Minimize 10 min while second phone sends: `top -p $(pgrep -n whatsappRust)`
   shows ~0 % CPU; restore lands on newest message; nothing missed.
7. Scroll a long chat to the top and back down repeatedly;
   jump around (search, quotes, Ctrl+End) — no blank gaps,
   no stuck loading, drafts preserved.
8. Group admin + member paths (rename, mention-all), 1:1 and
   group calls (audio/video, device pickers).
9. Logout/unlink: session files removed, fresh link works;
   log file has no message bodies/numbers/QR payloads.

Resource monitoring while testing:

```sh
pidstat -p $(pgrep -n whatsappRust) 5 4        # if sysstat installed
cat /proc/$(pgrep -n whatsappRust)/smaps_rollup | grep -E '^(Rss|Pss|Private_Dirty):'
```

**Everything in this section is unverified until the maintainer
runs it.** No live account was accessed in this phase.

## 10. Remaining risks / Phase 14 priorities

1. Live verification (§9) — the only remaining correctness unknown
   of substance; anchor-landing fix (§3) especially wants a real
   compositor confirmation.
2. 30-minute clean soak on a quiet machine (600 s done here under
   parallel-build memory pressure).
3. X11/Windows/macOS runs of the full stack.
4. GUI wheel-input traversal across eviction boundaries (vs the
   frame-level harness used here).
5. `merge()` incremental indexing — still rejected: at capped
   residency it costs ~0.1 ms/page; revisit only if caps rise.
6. Allocator retention after bulk eviction (~half of freed RSS
   returns promptly); `malloc_trim` remains speculative, rejected.
