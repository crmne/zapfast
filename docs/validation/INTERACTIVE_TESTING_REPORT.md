# Interactive testing report (Phases 17–19 — running document)

Current branch for UI motion work: `feature/native-interaction-motion` (branched from Phase 18 `17d9765`, which branched from Phase 17 `790813f`).
This file is the running issue list for maintainer-led testing: findings are appended as the maintainer reports them, each with reproduction, root cause, fix commit, and re-verification status. Untested sections of `docs/validation/LIVE_ACCOUNT_CHECKLIST.md` remain **PENDING** until the maintainer confirms them directly.

## Live session started (agent-launched, awaiting maintainer)

| Item | Value |
|---|---|
| Executable | `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust` (rebuilt cleanly in Phase 19 from `d9de0f6`, non-demo, 86,424,256 bytes) |
| Version / revision | whatsappRust 0.22.1, build revision `d9de0f6` (Phase 19 code commits `fd18fe8`, `f0aceea`, `d9de0f6`; original Phase 17 launch used `4819156`) |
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

## Maintainer observations supplied so far

During manual isolated-profile execution against a linked test session prior to Phase 18:

- Chat history synchronization worked.
- Video calling worked.
- Custom themes and developer credits were visible.
- General tested interaction was reported smooth, aside from the six specific issues logged below.

Untested live-account behaviors (connection loss recovery, restart/session integrity checks, long history scroll stress, unlink flow, and Phase 19 optimistic sticker/GIF sends + animations on a live network connection) were **not** marked passed from this partial observation.

## Issue list

Status key: OPEN (maintainer-reported, not yet reproduced) →
REPRODUCED → FIXED (commit) → VERIFIED-BY-MAINTAINER.

| # | Report | Phase / Status |
|---|---|---|
| A | Dolphin opens with dark title bar/sidebar and white main content pane | FIXED (`a0dc374` + `5fb7f1e`, Phase 18) — restored host XDG/Qt environment in `src/opener.rs` & `scripts/run-test-profile.sh`; **PENDING** maintainer re-verify |
| B | No screen-sharing control during video calls | UNSUPPORTED upstream (`UI_INTERACTION_AUDIT.md`, Phase 18) — feasibility & architecture documented (`whatsapp-rust` 8d17998 lacks negotiation/tracks) |
| C | GIF search shows GIPHY API key prompts / rejection | FIXED (`7384804` + `5fb7f1e`, Phase 18) — missing key no longer prompts "rejected"; provider BYO-key requirement documented |
| D | Message, sticker, and GIF sending felt visually abrupt | FIXED (`f0aceea` + `d9de0f6`, Phase 19) — optimistic provisional bubbles, bounded animations, interruptible smooth scroll, bounded 1.5s/1-loop autoplay; **PENDING** maintainer re-verify |
| E | About screen label/value alignment inconsistency | FIXED (`7384804`, Phase 18; verified aligned in `about.png` on `d9de0f6`, Phase 19) — + `build.rs` stale revision fixed in `fd18fe8` |
| F | Settings title-bar toggle still referred to "ZapFast's own title bar" | FIXED (`5fb7f1e`, Phase 18) — replaced accidental user-facing ZapFast strings while preserving attribution |

## Checklist progress

Full checklist: `docs/validation/LIVE_ACCOUNT_CHECKLIST.md`.
Progress is recorded here as the maintainer confirms each section:

| Section | Status |
|---|---|
| 0. Launch (isolated profile) | DONE (agent launch & maintainer confirmed launch) |
| 1. QR pairing and first load | PARTIAL (maintainer confirmed QR linking & chat history sync worked; remaining checklist sub-items PENDING) |
| 2. Messaging basics | PARTIAL (video calling confirmed working; sticker/GIF/message send re-verification PENDING Phase 19 test) |
| 3. Notifications and presence | PENDING maintainer |
| 4. Connection loss and recovery | PENDING maintainer |
| 5. History navigation stress | PENDING maintainer |
| 6. Restart, session and archive integrity | PENDING maintainer |
| 7. Unlink behavior | PENDING maintainer |
| 8. Resource sanity during the above | PENDING maintainer live re-check (idle baseline 161,440 KB / 0.00% CPU recorded in Phase 17; Phase 19 synthetic minimized soak 147,984 KB / 0.00% steady CPU) |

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
