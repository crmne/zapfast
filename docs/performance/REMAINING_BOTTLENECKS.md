# Remaining bottlenecks (Phase 15 assessment)

Prioritized by measured impact. Each item says what evidence
exists and what would justify acting. Nothing here is implemented
by speculation.

## 1. Live-path verification gap (not a bottleneck — a blocker)

QR pairing, real send/receive, notifications, reconnect and
tray-hidden operation are unit/fixture-verified only. This is
the largest remaining risk class and cannot be closed without
the maintainer's test account (`docs/validation/LIVE_ACCOUNT_CHECKLIST.md`).

## 2. Startup: OS cache dominates, app init is small

Warm demo-shot startup 0.236–0.254 s (release, final code);
first-run-after-rebuild 1.385 s (page cache + Mesa shader
compile into the isolated cache dir). Interface-font selection
logs 10–25 ms. No app-side init step measured above ~25 ms;
QR/session restoration cost is archive-open + chat-list load
(6.5 ms at 2,000 chats, see §4 of the daily-use report) plus the
worker handshake — live pairing cost is in the checklist, not
here. **No startup optimization is justified by evidence.**

## 3. Search at scale is healthy

50,000 messages / 2,000 chats (in-memory fixture, release):
global needle search (LIKE over JSON text) **37.9 ms** for 50
hits; `chats()` load **6.5 ms**. Insert path (for scale): 50k
inserts in 2.35 s. No search optimization justified; revisit at
500k+ messages with a release-mode on-disk archive fixture.

## 4. Intra-conversation `merge()` cost at cap

~95 µs/page at 1,200 resident (release measurement, Phase 12/13).
The HashMap rebuild + full sort per page is linear in resident
size and now bounded by the window; a rewrite was measured and
rejected twice. Revisit only if the cap is raised ≫2400.

## 5. Allocator retention after bulk eviction

Freeing 20,000 messages returned only ~half their RSS promptly
(glibc arenas retain for reuse: Phase 13 Stress A). This is
reuse, not a leak (flat across 30 minimize cycles and both
soaks). `malloc_trim` was considered and rejected as speculative
(it can pause the UI thread); revisit only under measured
memory pressure in the field.

## 6. Contacts/chat metadata residency

`Account.chats` + `contacts` grow with the address book and are
never evicted. At 2,000 chats the load is 6.5 ms and each row is
small; at 10k+ contacts this deserves a measurement, not a guess.
No evidence of a problem at current scale.

## 7. Font/emoji atlas growth

Grows with glyphs/pictures actually drawn (worker-thread picture
generation, egui atlas). Bounded in practice by the offered
emoji catalogue (11 MiB bundled font file); no eviction pressure
observed in tours/soaks. Direct atlas sizing needs egui memory
introspection that isn't exposed here.

## 8. GPU memory is estimates-only on this host

Texture estimates are computed from dimensions (e.g. 4096×2731
photo = 44.8 MB GPU). Utilization % needs `intel_gpu_top`
(debugfs is permission-denied here, package not installed);
`nvidia-smi` is present but no NVIDIA GPU exists on this machine.

## 9. Binary size (86.3 MB non-demo release)

883 crates in the lockfile; `.text` ~85 MB. No unused-dependency
evidence was producible (`cargo machete`/`cargo bloat` not
installed); fork additions since upstream base cost +0.26 %.
Feature-stripping would need per-feature reachability proof, not
a size target. Not pursued.

## 10. Async queue depths

Unbounded command/event channels showed no growth under the
38k-message and 50k-arrival fixtures. A depth gauge would be the
first step *if* a future profile shows queueing; bounding them
blindly risks UI-thread deadlock (noted since Phase 11 audit F4).
