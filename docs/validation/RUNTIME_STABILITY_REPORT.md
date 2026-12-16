# Runtime stability and deep memory validation (Phase 11)

Date: 2026-12-16. Branch: `validation/runtime-stability`, from
`validation/final-local` (`ce82e9f`). Code tip before this report:
`fa544e4`. Upstream base unchanged: `1926cd8` (ZapFast v0.22.1+3);
`main`/`develop` still at base. No push, no merge, no CI.

Prior reports read: `docs/architecture/BASELINE.md`,
`docs/performance/PERFORMANCE_AUDIT.md`,
`docs/performance/OPTIMIZATION_RESULTS.md`,
`docs/validation/VALIDATION_REPORT.md`, `docs/IDENTITY.md`,
`UPSTREAM.md`. This report supersedes their memory numbers where
they conflict; earlier numbers are quoted only as labelled history.

Build note (unchanged): local libclang workaround only
(`LIBCLANG_PATH` pip wheel + GCC include dir); no source or
lockfile change for it. Everything below used synthetic/demo or
fixture data. No real account was linked or touched.

## 1. Runtime tests performed

| Function | How exercised | Result |
|---|---|---|
| Startup / shutdown | Release + debug demo binaries: `--demo-shot` runs (exit 0), full test suite creates/drops many App instances | **Pass** |
| Encrypted archive access | Archive test suite incl. `encrypted_database_and_wal_reject_missing_or_wrong_keys`, `migration_preserves_wal_data_schema_and_version`, `migrations_add_columns_to_an_older_archive`; catch-up + write-batching fixtures over real encrypted temp archives | **Pass** |
| Contact/group loading | Demo populate (groups/channels/communities in SAMPLES) rendered in layout tests + tour tests; worker group-info unit tests in suite | **Pass (synthetic)** |
| Manual composition | Demo tour simulates real input (typing, send offline paths) in `demo::tour` tests; composer unit tests in suite | **Pass (synthetic)** |
| Theme persistence | Settings round-trips in suite; chat-appearance sanitize/import/export tests; themed demo shots | **Pass** |
| Draft preservation | New regression test: draft survives eviction of its chat (`an_evicted_chat_repages_and_keeps_its_draft`); existing draft tests in suite | **Pass** |
| Scroll position | Existing scroll/anchor tests in suite; trim/eviction do not touch scroll state (open chat protected) | **Pass (unit)** |
| Media rendering/playback | Demo tour (photos, voice, video notes, stickers) at fps 10/30/60; animation/video unit tests in suite | **Pass (synthetic)** |
| Minimize/restore | Real KWin-scripted minimize/restore of the demo window (§4) | **Pass** |
| Background execution | Minimized soak (§4); headless tray loop is source-verified, not live-run | **Partial** |
| Close-to-tray | Code path reviewed (`Resident::closed` → Hide → headless loop); tray unit tests in suite; live tray cycle needs a linked account | **Partial / live UNEXECUTED** |
| Restart & restoration | Settings/account load tests in suite; demo-shot repeat runs; archive reopen in fixtures. Full app restart with a linked session needs a real account | **Partial** |

Full check suite on this branch (see §3 for counts).

## 2. Deep memory stress results

All measurements distinguish payload bytes from process memory.
Test-process numbers are from `/proc/self/smaps_rollup` inside the
test process (debug build unless noted); demo-process numbers from
`/proc/<pid>` sampling (release unless noted).

### Scenario A — 100 conversations × 200 messages, production sweep
Production policy exercised for real: app built via
`App::with_accounts` (`retain_all_conversations=false`, the
shipped windowed configuration — not the demo/headless exemption),
conversations inserted with recency touches, then the production
`evict_excess_conversations()` sweep. Ignored measurement test
`stress_many_conversations_production_sweep`.

| Stage | RSS (KB) | Private_Dirty (KB) |
|---|---|---|
| Before inserts | 35,308 | 5,672 |
| After inserting 100 chats × 200 msgs (20,000 msgs, ~4.5 MB payload) | 56,116 | 23,456 |
| After sweep to 8 conversations (1,600 msgs) | 45,636 | 12,784 |

Payload fell 92 % (20,000 → 1,600 messages) but process RSS fell
only 10.5 MB of the 20.8 MB insert delta, and private-dirty stayed
+7.1 MB above baseline: **the allocator retains freed arenas**.
Reduced payload bytes are therefore *not* equivalent to reduced
process RAM — roughly half the freed payload came back to the OS
in this harness; the rest is reusable heap fragments. (A
`malloc_trim` experiment was considered and rejected as speculative:
it can add pauses and only matters if RSS pressure is proven.)

### Scenario B — one conversation, 50,000 messages paged in
`stress_one_large_conversation` (ignored measurement): pages of 60
merged oldest-ward (`Conversation::merge(older=true)`, as scrolling
up does) in a debug test process.

- Elapsed: **14.70 s** (debug). Root contributor: `merge` rebuilds
  a position `HashMap` over *all* existing messages on every page
  (`src/app.rs:290`), so paging to 50k is ~833 rebuilds averaging
  25k entries.
- Memory: RSS 35,160 → **86,220 KB** (+51,060 KB);
  Private_Dirty 7,096 → **52,964 KB** (+45,868 KB) for ~11.2 MB of
  text payload (50,000 × ~224 B). Retained cost ≈ **0.92 KB per
  message** private-dirty (struct, strings, Vec growth, row map).
- **There is no bound inside one conversation.** This is the
  largest remaining retention surface (see §6).

### Scenario C — switching beyond the 8-conversation limit
Covered by Scenario A plus the non-ignored regression test
`an_evicted_chat_repages_and_keeps_its_draft`: after eviction a
reopened chat starts fresh (`requested=false`, so the next
`ensure_loaded` re-pages from the archive — the production path,
not the demo exemption), drafts survive (they live in
`Account.drafts`, outside `Conversation`), and the open chat is
never evicted. Rapid switching cost is one archive page query
(60 rows, indexed) per re-entry — bounded and infrequent; no
repeated-query storm was observed in the tour tests (531 demo
tests pass, including multi-chat tours).

### Scenario D — media-heavy conversation (release demo tour, sampled live)
Release `--demo-tour-frames` (launch script: photos, voice, video
notes, stickers), sampled every 5 s: RSS 185 MB → **peak
203,280 KB**, PSS peak 158,311 KB, Private_Dirty 73,884 → **peak
89,048 KB** over the 43 s capture. Growth is the deliberate caches
filling to their budgets (48 MiB images + animation frames +
decoded media): bounded by design, not unbounded growth. GPU
textures are mostly *not* in process RSS (glow allocations), so
RSS understates total graphics memory; no GPU-utilization %
was obtainable (tools missing/denied, §5).

### Scenario E — reopen after eviction
Covered in C. Quote navigation into an evicted chat resolves via
`conversations.get(source)?.message(target)` returning `None`
(`src/app.rs:6177`) and taking the existing load-then-jump path —
no panic, no stale reference (conversations are owned by the
account map; no code holds `&Message` across frames except the
currently drawn view, and the open chat cannot be evicted).

## 3. Checks run and test counts

| Check | Result |
|---|---|
| `cargo fmt --all --check` | PASS |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | PASS (after fixing 1 lint in the new stress test) |
| `cargo test --locked --all-targets` | **PASS — 2,907 passed, 0 failed**, 27 ignored (25 pre-existing + 2 new stress measurements) |
| `cargo test --locked --all-targets --all-features` | **PASS — 2,907 lib + all integration binaries** |
| Release build (`--release --locked`) | PASS — 86,321,088 B (non-demo); demo release 88,412,352 B from retention phase |
| Stress fixtures (ignored, run explicitly) | `stress_one_large_conversation` PASS (14.73 s); `stress_many_conversations_production_sweep` PASS; `catch_up_bench` 15k msgs 6.20–6.56 s (debug, 3 runs); `history_write_bench`: 38,840 msgs/2,000 chats filed in 24.01 s, archive.db 83.9 MiB + WAL 5.6 MiB, replay 21.53 s, 5,000 deletions 2.80 s (debug) |

## 4. Minimize / restore / background measurements

Method: production demo binary (debug, `--demo-trim-minutes 0`)
driven by real KWin scripting over D-Bus (`loadScript`/`start`),
`/proc/<pid>/smaps_rollup|stat` sampling. Release-binary focused
idle numbers below are from the audit (same method).

| Stage | CPU | RSS / Private_Dirty |
|---|---|---|
| Visible idle (release, audit) | 0.0–0.1 % core | RSS ~150 MB flat; PSS noisy on live desktop |
| Visible idle (debug, this phase) | 0.17 % (quiet run) to ~23 % (busy interval with demo animations + desktop activity) | RSS ~177 MB, PrivDirty ~41.8 MB flat |
| Minimized, first 10 s (debug) | **0.0 %** (cpu time identical across samples) | PrivDirty −376 KB after trim (demo textures are few; GPU-side textures don't show in RSS) |
| 30 minimize/restore cycles | minimized-still 30/30, restore-redraw 29/30 | RSS 177,156 → 177,508 KB (+352 KB drifts, no trend); PrivDirty +288 KB total — no recreation loop, no growth trend |
| Minimized soak | samples to **240 s** (see below) | RSS ~176–177 MB flat; PrivDirty 41.2–41.7 MB flat |
| Restoration | redraw burst +0.08 s CPU within 2 s of un-minimize (debug) | state intact (same process, scroll/draft by construction untouched) |

**Soak termination, honestly:** the 600 s soak process *vanished*
between the 240 s and 270 s samples. Its stderr was discarded by
the harness, so crash vs. the user closing the minimized demo
window on this active desktop cannot be distinguished — no crash
evidence exists either way, and this report does not claim a
clean 10-minute completion. Achieved: **240 s** of minimized
sampling. During it, CPU time crept +0.26 s per 30 s in some
intervals (~0.9 % of one core, debug build; irregular: +0.02 s,
+0.01 s, +0.84 s in successive intervals) — periodic background
passes (link-watch 5 s tick, demo synthetic timers) rather than a
repaint loop; release audit idle at the same state measured
0.0–0.1 %. A cleaner 600 s+ soak with stderr captured is in
§9–10 recommendations. The 30-minute soak was **not** completed.

Trim correctness at media scale: the tour peak (89 MB
private-dirty) bounds what trim can release; demo-measured
release was small (376 KB) because demo textures are few and
GPU allocations sit outside RSS. No texture recreation loop was
observed across 30 cycles (memory flat, restore redraw exactly
once per cycle in 29/30).

## 5. Rendering cost separation (tour benchmark honesty)

Tour-frames wall time is pacing-dominated, not frame latency:

| fps | Frames | Wall | ms/frame (avg) |
|---|---|---|---|
| 10 | 335 | 38.44 s | 114.8 |
| 30 | 1,230 | 42.85 s | 34.8 |
| 60 | 2,460 | 44.73 s | 18.2 |

Marginal cost per added frame ≈ (44.73−42.85)/(2460−1230) ≈
**1.5 ms** (30→60 fps); the fixed ~38–43 s is the scripted
41 s timeline slept through on the virtual clock plus PNG encode.
Layout/tessellation/upload/presentation are **not** separately
isolated by the existing harness; `perf` and `intel_gpu_top` are
missing here (install: `perf` needs the `linux-tools`/`perf`
package **and** `kernel.perf_event_paranoid` ≤2 access;
`intel_gpu_top` is in `intel-gpu-tools`) — not installed in this
phase per restrictions.

## 6. Remaining bottlenecks (exact locations)

1. **Intra-conversation retention is unbounded** — `Conversation.messages`
   (`src/app.rs:196`) grows with every older page loaded; measured
   +45.9 MB private-dirty at 50k messages (Scenario B). Mitigation
   candidate: windowed retention inside one conversation (drop
   pages far from the viewport; re-page by `PageKey` on scroll —
   the archive query already supports arbitrary `before` keys).
2. **`merge` is O(existing) per page** — `Conversation::merge`
   rebuilds a position HashMap of all loaded messages on every
   page (`src/app.rs:290`); paging to 50k cost 14.7 s debug.
   Candidate: maintain the index incrementally or binary-search
   by (timestamp, history_order, id) — measurement first, in
   release mode, before changing.
3. **Allocator retention** — freed conversation payload returns
   only ~50 % of RSS promptly (Scenario A); glibc arenas hold the
   rest for reuse. Bounds *reuse*, not leak (flat across cycles).
4. **All chats/contacts metadata resident** — `Account.chats`,
   `contacts` (`src/account.rs:42`) grow with the address book;
   small per entry, unmeasured at 10k-contact scale.
5. **Async queues unbounded** — command/event channels
   (`src/backend.rs:1961`); no growth observed under the 15k/38k
   fixtures; remains a watch item, not a measured problem.
6. **Font/emoji atlas** — grows with glyphs actually drawn;
   bounded by the offered emoji set; not directly measurable
   without egui memory introspection.
7. **Large-archive UI search** — not benchmarked at 100k scale in
   the UI (fixtures exist; `history_write_bench` above covers
   filing, not searching).

## 7. Bugs confirmed and fixed

- **Trim released nothing while minimized** (found in prior
  validation, fixed `f15b2e8`): `forget_idle` keyed on egui's
  frame counter, which does not advance when nothing is drawn.
  Trim now uses `forget_all`; regression test
  `forget_all_releases_even_images_drawn_in_the_current_frame`.
  Re-verified this phase by the real minimize measurement.
- **Clippy failure in new test code** (this phase): useless
  conversion in stress tests, fixed before commit.
- No correctness bugs were found in the retention implementation
  itself: open chat protected, drafts/scroll/selection live
  outside `Conversation`, quote navigation degrades gracefully,
  hidden accounts are swept per-account, and eviction happens
  only in `background_frame` (never mid-draw).

## 8. Manual live-account smoke-test checklist (maintainer, pending)

Use a disposable WhatsApp account on a throwaway profile. Do not
run against your daily account until items 1–4 pass.

1. Link by QR; confirm chats/groups/contacts load; confirm
   whatsappRust appears correctly in phone → Linked devices.
2. Send and receive text, image, voice note, document, sticker;
   check ticks/receipts and media open/play.
3. Restart the app; confirm history, unread, drafts and scroll
   position restore; confirm the same linked device (no re-link).
4. Notifications: focused (none), unfocused other chat (banner +
   sound per settings), app locked (content hidden).
5. Kill network (airplane mode on phone / disconnect Wi-Fi):
   confirm offline banner, queued send, then reconnect flush.
6. Minimize for 10 minutes with a second phone sending messages:
   confirm CPU/RSS sanity (top/htop), notifications arrive, no
   missed messages on restore, media still plays.
7. Rapid minimize/restore ×20; open/close chats rapidly;
   confirm no blank bubbles, no lost draft text, scroll intact.
8. Group: rename (as admin + as member), send mention-all;
   call audio + video 1:1 and group; confirm tones/devices.
9. Lock a chat; confirm locked-chat call labels and history
   behaviour; wrong unlock code handling.
10. Unlink from the app; confirm session file removal and that a
    fresh link works. Check log file contains no message bodies,
    numbers or QR payloads (`tail` the log in the state dir).

## 9. Recommendations for the next optimization phase

1. **Windowed intra-conversation retention** (new finding,
   measured): cap loaded pages per conversation around the
   viewport with re-paging — expected saving at 50k messages is
   most of the +46 MB private-dirty; verify with Scenario B
   re-run + tour regression.
2. **Incremental `merge` indexing** before any deep-scroll work:
   release-mode measurement of paging to 50k first.
3. **Clean 600 s+ minimized soak** with stderr captured and the
   release binary (this phase's soak died unexplained at 240 s —
   harness flaw, not attributed to the app).
4. **perf-capable host** for layout/tessellation/upload split and
   GPU utilization; do not optimize rendering blind before that.
5. **100k-archive UI search benchmark** before any SQLite pragma
   revisit (the −4 % pragma experiment stays rejected).

## 10. Unexecuted / pending (explicit)

Live WhatsApp flows (§8), X11 session, Windows/macOS builds,
tray-hidden live cycle, 30-minute soak, GPU utilization %,
function-level profiles, 100k-scale UI search. Everything else
above was executed locally with synthetic fixtures.
