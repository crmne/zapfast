# Live functionality validation (Phase 16)

Date: 2026-12-16. Branch: `validation/live-functionality`, from
`validation/daily-use-readiness` (`fe7b81e`), upstream base
`1926cd8`. **No live WhatsApp account was accessed.** Everything
live remains PENDING maintainer testing (§6); nothing below claims
otherwise.

## 1. Archive durability findings

Traced end-to-end (worker ingest → archive batch → emit):

- **Persist-before-emit holds.** `archive_message`
  (`src/backend/worker.rs:6791`) inserts first; on insert error it
  logs and returns *before* any UI event. The emitted copy is
  re-read from the archive (`stored`, `:6889`). Poll-baseline
  marking failures after insert are warn-only.
- **Batches:** `runtime_events` opens a savepoint batch
  (`begin_batch`), processes ≤500 events / 250 ms, then
  `close_batch` RELEASEs it; on RELEASE failure `end_batch`
  rolls back to the savepoint and the worker logs
  (`src/archive.rs:669`, `src/backend/worker.rs:7142`).
  UI events are emitted *during* the batch, i.e. before commit —
  the same exposure the pre-Phase-14 merged path had.
- **Crash window:** kill/power-loss inside a batch rolls back on
  next open (proven below). Recovery then depends on the phone
  re-syncing those messages on reconnect — server-side offline
  redelivery for linked devices is **assumed, not verified**
  (Phase 11/15 checklist item; needs the maintainer's live test).
- **Live-tail skip adds no new durability window:** skipped
  messages are exactly the already-inserted, not-yet-committed
  ones; merged messages share the identical commit timing.
  Graceful shutdown drains the current batch before exit
  (batches open/close inside one `runtime_events` call).
- **Locked DB:** no `busy_timeout` is configured by our code; the
  library default applies — measured **5.008 s** then
  `DatabaseBusy` (fault test below). A locked archive therefore
  stalls ingest ~5 s/message before the logged drop. Only reachable
  via external access to the DB file; documented, not changed.
- **Disk-full:** not executed (would need a tiny filled
  filesystem; mounting requires privileges not sought here). The
  query_only fault test proves the error *path*; ENOSPC would
  surface through the same `insert_message` Err → log-and-return.

Fault-injection tests (new, all passing):

| Test | Proves |
|---|---|
| `uncommitted_batch_rolls_back_and_committed_survives_reopen` | insert in savepoint + drop connection (crash) → absent on reopen; committed insert → present |
| `locked_archive_insert_fails` | second connection `BEGIN EXCLUSIVE` → insert Err after 5.008 s busy wait; succeeds after rollback |
| `inserts_into_a_readonly_archive_fail_loudly` | `PRAGMA query_only` → insert Err, no row left behind (Phase 15) |

## 2. Test-profile isolation (verified live)

`scripts/run-test-profile.sh` was launched for real against the
release binary (no pairing performed):

- App starts (PID printed by the script verified alive, 56 fds),
  creates **only** profile-local files:
  `…/whatsappRust-test-profile/default/{config,data,state,cache,runtime}/whatsappRust/…`
  incl. `accounts/1/{session.db,archive.db}` (+WAL/SHM) and log.
- Daily profile dirs (`~/.local/state/whatsappRust`,
  `~/.local/share/whatsappRust`) were absent before and after;
  the user's existing ZapFast profile was not touched.
- Credential: keyring service is the shared app id, but the
  credential name is the SHA-256 of the archive's parent folder
  (`src/archive/encryption.rs`), so test and daily archives have
  disjoint keys; a test profile can neither read nor overwrite
  the daily archive key.
- **Bug found & fixed during verification:** overriding
  `XDG_RUNTIME_DIR` broke Wayland socket lookup (`NoCompositor`)
  because `WAYLAND_DISPLAY` is relative to it. The script now
  symlinks the Wayland/PulseAudio/atspi sockets into the profile
  runtime (commit `8b69fed`); instance lock/socket remain
  profile-private. Verified by the successful launch above.
- `scripts/monitor-resources.sh` verified against a running demo
  process (RSS/PSS/private-dirty/CPU%/threads/switches/fds/CSV).

## 3. UI quality inspection (synthetic demo, release binary)

Captured and visually inspected this phase (stored locally under
`~/.cache/whatsappRust-baseline/run-audit/ui-*.png`, not committed
per repo policy): default 1180×780, narrow 700×780, wide
1600×900, Paper theme, About dialog, Settings page.

- No overlaps, clipping or layout breakage at any size; narrow
  width keeps rail+list+conversation usable (call buttons
  collapse to the overflow menu by design).
- Chat previews ellipsize normally; composer, chips, voice bars,
  media tiles, receipts and reactions all render as expected.
- Themes consistent across sidebar/header/composer; Paper keeps
  dark text on warm light bubbles (contrast-tested in Phase 12).
- Settings: Appearance (incl. background-trim slider), Chat
  appearance, About attribution all render with consistent
  typography; About dialog verified in dark and light in Phase 13.
- No genuine usability defects found at these sizes. HiDPI: demo
  sizes are logical points; actual display-scale rendering was
  not separately exercised (host is 1× in this session).

## 4. Validation results

| Check | Result |
|---|---|
| `cargo fmt --all --check` | PASS |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | PASS |
| `cargo test --locked --all-targets` | **PASS — 2,918 passed, 0 failed**, 31 ignored |
| `cargo test --locked --all-targets --all-features` | **PASS — 2,914→2,918 lib + integration** |
| Release builds | PASS — demo 88,427,328 B; non-demo 86,339,904 B |
| Durability fault tests | PASS (rollback, locked 5.008 s busy, query_only) |
| Combined background workload | PASS (Phase 15 test) |
| Test-profile live launch | PASS (isolated dirs, PID tracked, daily untouched) |
| 1800 s minimized soak (release) | PASS — flat memory, ~0.01 % core CPU |

## 5. Confirmed fixes this phase

- `run-test-profile.sh`: Wayland/Pulse socket linking (launch was
  broken without it) — `8b69fed`.
- No production-code defects were found in the durability trace;
  the persist-before-emit invariant and batch semantics are as
  designed/documented above. No speculative changes made.

## 6. Maintainer live-account tests — ALL PENDING

`docs/validation/LIVE_ACCOUNT_CHECKLIST.md` (Phase 15) remains
the exact sequence: launch via `scripts/run-test-profile.sh`,
pair by QR with a designated test account, message/media matrix,
notifications in focused/unfocused/minimized/tray states,
disconnect/reconnect, history navigation stress, restart +
archive integrity, unlink/relink. Monitor with
`scripts/monitor-resources.sh <pid> 5 0 out.csv <profile>/state`.
Until those are run and reported by the maintainer, live
functionality — pairing, sync, delivery, notifications,
reconnect recovery of rolled-back batches — is **unverified**,
regardless of synthetic coverage.

## 7. Remaining blockers

1. Maintainer live-account pass (§6) — the only remaining
   correctness unknown of substance, including whether the
   phone reliably re-syncs messages lost in a rolled-back batch.
2. X11 session and Windows/macOS runs (Linux/Wayland host only).
3. i18n catalog regeneration for new strings (maintainer process).
4. Disk-full fault injection (needs a small filled filesystem;
   privileges not sought).
