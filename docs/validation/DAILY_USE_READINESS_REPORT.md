# Daily-use readiness report (Phase 15)

Date: 2026-12-16. Branch: `validation/daily-use-readiness`, from
`perf/background-memory-and-media` (`5a03510`), upstream base
`1926cd8`. Working tree clean at report commit. **Live WhatsApp
functionality is NOT verified** — see §8 checklist; everything
below is synthetic/fixture evidence only.

## 1. Live-tail separation correctness (critical audit)

**Question:** when the UI skips merging a live arrival (resident
window full, reader mid-history), can the message be lost?

**Trace (worker → archive → UI):**

1. `Worker::ingest` → `archive_message` (`src/backend/worker.rs:6791`):
   `archive.insert_message` is called first; **on error it logs and
   returns before any emit** (`:6816` region). Emit at `:6896` uses
   the copy re-read from the archive (`stored`), after the insert.
   Poll-baseline marking failures after insert are warn-only and
   do not affect the message row.
2. Archive writes run inside per-batch savepoints (500 events /
   250 ms, `EVENT_BATCH`): a crash inside that window rolls back
   the batch — identically for merged and skipped messages
   (resident copies are equally volatile), and phone history
   re-sync on reconnect is the existing recovery path. The skip
   introduces **no additional durability window**.
3. Failed/delayed writes therefore never reach the UI at all
   (pre-existing worker behavior, unchanged): font-injection test
   `inserts_into_a_readonly_archive_fail_loudly` proves inserts
   surface errors instead of silently succeeding.
4. Edits/reactions/deletions emit `MessageUpdated` only after the
   archive write applies (`apply_reaction` → emit at `:6434`);
   if the target was evicted, the resident update is a no-op and
   the archive copy (already updated) re-pages correctly.
5. Unread counts and chat previews come from archive chat rows
   (`emit_chat` after insert), independent of conversation merge.
6. Own sends are never skipped (merge always), pending/failed
   statuses block trimming on their side; drafts live outside
   conversations. Multi-account: events are applied under the
   owning account (`self.active` switched per account in
   `handle_events`), caps are per-account.

**Conclusion:** the persist-before-emit assumption holds in every
traced production path. No code change was needed for §2; the
guarantee is now pinned by tests (§3).

## 2. Background accumulation — fixed and bounded

Phase 14 mechanisms, re-verified this phase:

- Event-handler trimming for the open chat now anchors on the
  **last drawn viewport top** (`Conversation.viewport_top`,
  updated per drawn frame), so a minimized window bounds its
  open chat around the same range the reader left.
- Live-tail separation: when over limits and anchored away from
  the newest page, new arrivals stay archive-only behind
  `gap_after` (own sends and resident edits still merge).
- Byte budget 16 MiB estimated alongside the 1,200 count cap.

Measured bounds (production-path tests, `production_app` with
`retain_all=false` — the demo exemption is constructor-scoped to
`App::headless` and does not apply to tray/background production
operation, asserted in test):

| Scenario | Resident outcome |
|---|---|
| Hidden open chat, 600 arrivals (10 pages) | ≤1,260 msgs, pending send kept, gap = `m01199`, `LoadNewer.after == gap` |
| Hidden open chat, 50k arrivals (stress) | pinned at 1,200, RSS +1,356 KB total (debug test process) |
| Mid-history browsing + arrivals | resident unchanged (tail not merged), own send + resident edit merged |
| Mid-anchor overshoot (unit) | grows only via direct merges in the fixture; production arrivals are skip-merged, so growth stops at the cap; recovery on reaching an end (tested) |

## 3. Combined background workload (release-mode profile, app-level)

`combined_background_workload_stays_consistent_with_the_archive`:
hidden open chat at its oldest viewport row + inactive chat,
600 arrivals to the open chat, 5,000 to the inactive chat, an
edit, a duplicate page, a pending send — ground-truthed against a
real encrypted archive fixture. Result: bounded residency in
both chats, gap cursor intact (`m02000` pending boundary),
duplicate delivery a no-op, refill from gap contiguous
(archive `messages_after`), pending send survives refill+trim,
every resident id exists in the archive in order, draft intact.
This is production-path synthetic testing (real worker event
semantics against a real archive), **not** real-server testing.

## 4. Media regression review

Re-verified on final code (all bounded_image/audio suites pass):

- **Audio (−70 % peak, Phase 14):** 300 s stereo WAV decode peak
  sampled RSS 242,308 → 73,032 KB, retained identical 57.6 MB.
  Seeking/waveform/speed paths unchanged (retained sample buffer
  design untouched); 73 audio tests pass.
- **Photo (−38 % peak):** 6000×4000 JPEG peak 600,904 →
  378,676 KB sampled, output identical (4096×2731), elapsed
  677 → 546 ms. Alpha pictures keep premultiplied resampling
  (transparent-edge test passes). Orientation, malformed/bomb
  rejection, cover-path scaling: existing tests pass.
- Animated stickers/GIFs, video previews, wallpaper, avatars:
  budgets and lifecycles audited in `MEDIA_MEMORY_AUDIT.md`;
  no further measured defect found this phase, no changes made.

## 5. Test-profile isolation (verified)

`scripts/run-test-profile.sh` (tested with `--dry-run` + a live
demo launch via the monitor): XDG config/data/state/cache/runtime
all inside the profile root
(`~/.local/share/whatsappRust-test-profile/<name>/…` by default);
real-default roots refused; runtime dir separate (its own
single-instance slot, so it cannot surface or hijack the daily
app and vice versa). Archive keys are per-folder-hash credentials
in the shared login keyring service `io.github.chandan0000001.whatsappRust`
— disjoint entries, daily profile's key untouched (mechanism in
`src/archive/encryption.rs:36`). Session/archive thus cannot be
read, overwritten or migrated by the other profile. **Shared by
design:** D-Bus session (notifications/tray/portals) and the
keyring *service* — documented in the script header.

## 6. Startup and search investigation

- Warm startup (release demo, delay-0 shot): 0.236 / 0.254 s;
  first run after rebuild 1.385 s (page cache + Mesa shaders).
  Interface-font selection logs 10–25 ms. No app-side init step
  measured above ~25 ms; nothing to lazy-load with evidence.
- Search at scale (release, in-memory fixture, 50k msgs /
  2,000 chats): global needle search **37.9 ms** (50 hits),
  `chats()` load **6.5 ms**, fixture insert 2.35 s. No search
  optimization justified; see `REMAINING_BOTTLENECKS.md`.
- QR/session restoration init is archive-open + chat-list load
  (above) + worker handshake; live pairing cost is unverified
  (checklist §8).

## 7. Minimized soak (fresh release run, 1800 s)

`scripts/minimized-soak.py` with the release demo binary rebuilt
from this branch (88,427,328 B), isolated HOME/XDG, trim period 0,
media-heavy demo chat loaded, no other builds running:

| Stage | RSS | PSS | Private_Dirty | CPU time |
|---|---|---|---|---|
| Visible | 148,700 KB | 133,168 KB | 73,564 KB | 0.88 s |
| Minimized t=30 s (trim fired) | 149,860 KB | 132,450 KB | 38,488 KB | 0.91 s |
| Minimized t=600 s | 149,860 KB | 130,503 KB | 38,488 KB | 0.95 s |
| Minimized t=1200 s | 148,400 KB | 131,848 KB | 38,540 KB | 0.99 s |
| Minimized t=1800 s | 150,312 KB | 130,245 KB | 38,556 KB | 4.67 s |
| Restored | 150,312 KB | 130,245 KB | 38,556 KB | 4.67 s |

- **Completed 1803 s**; exit recorded by the harness
  (`signal:15` = its own SIGTERM after the restore sample; the
  app responded normally throughout). Stderr captured: zero
  stall/warning/error lines this run.
- CPU while minimized: +0.11 s over the first 1,200 s
  (~0.01 % of one core); a +3.6 s burst in the t≈1620–1740 s
  window (desktop activity around the user is the likely cause;
  it subsided and memory stayed flat). Even including the burst,
  average ≈0.2 % of one core.
- Memory: flat RSS/PSS/private-dirty for 30 minutes (final
  +1.9 MB RSS / +0.4 MB private-dirty drift coincides with the
  burst window). No growth trend, no texture recreation loop.
- `MemAvailable` stayed 7.8–9.1 GB (no system pressure this run).
- Caveat: demo mode has no live incoming synthesis, so arrivals
  during minimization are covered by §3's combined workload
  test, not by this soak.

## 8. Manual live-account verification — PENDING

Full sequential checklist: `docs/validation/LIVE_ACCOUNT_CHECKLIST.md`.
Launch with `scripts/run-test-profile.sh`; monitor with
`scripts/monitor-resources.sh <pid> 5 0 out.csv <profile>/state`.
Every item there is **PENDING** until the maintainer runs it
with a designated test account. Nothing live was executed or
claimed in this phase.

## 9. Validation results

| Check | Result |
|---|---|
| `cargo fmt --all --check` | PASS |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | PASS |
| `cargo test --locked --all-targets` | PASS — 2,914 passed, 0 failed, 30 ignored |
| `cargo test --locked --all-targets --all-features` | PASS |
| Release builds | PASS — non-demo 86,339,904 B; demo 88,427,328 B |
| New tests | fault-injection (readonly insert), combined workload, hidden/mid-anchor arrivals — PASS |
| Flaky typing test | root-caused (float-path Duration equality), tolerance fix, 20/20 reruns PASS |

Unexecuted: everything in §8; X11/Windows/macOS runs; compositor
wheel traversal over a 50k chat (frame-level GUI test instead);
GPU utilization % (tools missing/denied).

## 10. Remaining risks

- Live-path unknowns (pairing, sync, notifications, reconnect,
  tray-hidden) — checklist pending.
- Anchor-landing after page-load relies on settle machinery
  verified at frame level, not with real compositor input.
- Allocator retention after bulk eviction (~half of freed RSS
  returned promptly; reuse, not leak — flat across cycles/soak).
- i18n catalogs pending maintainer regeneration for new strings.
