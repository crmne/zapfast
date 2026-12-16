# Interactive testing report (Phase 17 — running document)

Branch: `validation/interactive-testing`. This file is the running
issue list for maintainer-led testing: findings are appended as the
maintainer reports them, each with reproduction, root cause, fix
commit, and re-verification status. Until the maintainer confirms
results, every live item below is **PENDING**.

## Live session started (agent-launched, awaiting maintainer)

| Item | Value |
|---|---|
| Executable | `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust` |
| Version / revision | whatsappRust 0.22.1, build revision `4819156` (binary built from this code; only tests/scripts/reports changed since) |
| PID | 294373 (printed by `scripts/run-test-profile.sh`) |
| Profile root | `~/.local/share/whatsappRust-test-profile/default/` |
| Config / state / cache / runtime | `…/default/{config,data,state,cache,runtime}/whatsapprust` (runtime at `…/default/runtime/whatsapprust/`) |
| App log | `~/.local/share/whatsappRust-test-profile/default/state/whatsapprust/whatsappRust.log` |
| Baseline resources (QR screen, idle) | RSS 161,440 KB, PSS 117,817 KB, private-dirty 37,124 KB, CPU 0.00 %, 35 threads, 56 fds |

No account has been paired by the agent. Daily profiles were
verified untouched (no `~/.local/state/whatsappRust` created;
existing ZapFast profile not read).

## How to monitor during manual testing

```sh
# live sampling (Ctrl-C to stop), CSV export:
scripts/monitor-resources.sh 294373 5 0 ~/.cache/monitor.csv \
  ~/.local/share/whatsappRust-test-profile/default/state

# one-shot snapshot:
grep -E '^(Rss|Pss|Private_Dirty):' /proc/294373/smaps_rollup
```

## Issue list

Status key: OPEN (maintainer-reported, not yet reproduced) →
REPRODUCED → FIXED (commit) → VERIFIED-BY-MAINTAINER.

| # | Report | Status |
|---|---|---|
| — | (none yet — awaiting maintainer session) | — |

## Checklist progress

Full checklist: `docs/validation/LIVE_ACCOUNT_CHECKLIST.md`.
Progress is recorded here as the maintainer confirms each section:

| Section | Status |
|---|---|
| 0. Launch (isolated profile) | DONE (agent, this phase) |
| 1. QR pairing and first load | PENDING maintainer |
| 2. Messaging basics | PENDING |
| 3. Notifications and presence | PENDING |
| 4. Connection loss and recovery | PENDING |
| 5. History navigation stress | PENDING |
| 6. Restart, session and archive integrity | PENDING |
| 7. Unlink behavior | PENDING |
| 8. Resource sanity during the above | PENDING (baseline above) |

## Notes for the maintainer

- The test profile is disposable: deleting
  `~/.local/share/whatsappRust-test-profile/` afterwards removes
  the test account, its archive and its keyring credential
  (keyring entry: service `io.github.chandan0000001.whatsappRust`,
  credential = hash of the test state folder — disjoint from any
  daily profile). The script itself never deletes anything.
- To relaunch later: `scripts/run-test-profile.sh` (same profile,
  session restored if paired).
- To stop the currently running instance:
  `kill 294373` (graceful SIGTERM; archive batches commit on
  shutdown) or quit from the tray/window.
