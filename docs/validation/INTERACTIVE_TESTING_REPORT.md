# Interactive testing report (Phases 17–20 — running document)

Current branch for Phase 20 reliability & interaction validation: `validation/optimistic-messaging-reliability` (branched from Phase 19 `1d57bbf`; code commit `ce91802`).
This file is the running issue list for maintainer-led testing: findings are appended as the maintainer reports them, each with reproduction, root cause, fix commit, and re-verification status. Untested sections of `docs/validation/LIVE_ACCOUNT_CHECKLIST.md` remain **PENDING** until the maintainer confirms them directly.

## Ready for live maintainer launch (Phase 20 release executable)

| Item | Value |
|---|---|
| Executable | `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust` (rebuilt cleanly in Phase 20, non-demo) |
| Version / revision | whatsappRust 0.22.1 (code commit `ce91802` on `validation/optimistic-messaging-reliability`; built from final validated tip) |
| Previous instance status | No live `whatsappRust` process active during Phase 20 verification (prior Phase 17 PID `294373` has exited cleanly) |
| Profile root | `~/.local/share/whatsappRust-test-profile/default/` (existing session & archive preserved untouched) |
| Config / state / cache / runtime | `…/default/{config,data,state,cache,runtime}/whatsapprust` (accounts under `…/state/whatsapprust/accounts/1/`) |
| App log | `~/.local/share/whatsappRust-test-profile/default/state/whatsapprust/whatsappRust.log` |
| Phase 17 baseline resources (QR screen, idle) | RSS 161,440 KB, PSS 117,817 KB, private-dirty 37,124 KB, CPU 0.00 %, 35 threads, 56 fds |
| Phase 20 synthetic minimized soak (65s KWin/Wayland) | Visible 147,984 KB -> Minimized 147,720 KB (`Pss 110,502–110,505 KB`, `Private_Dirty 73,104 KB`), `0.000%` steady CPU |

No account was accessed, queried, or linked by the agent. Daily profiles remain untouched.

## How to launch and monitor during manual testing

```sh
cd /home/chandan/Desktop/whatsappRust
scripts/run-test-profile.sh
```

In another terminal once the window opens:

```sh
PID=$(pgrep -n -x whatsappRust)

# live sampling (Ctrl-C to stop), CSV export:
scripts/monitor-resources.sh "$PID" 5 0 ~/.cache/monitor-phase20.csv \
  ~/.local/share/whatsappRust-test-profile/default/state

# one-shot snapshot:
grep -E '^(Rss|Pss|Private_Dirty):' "/proc/$PID/smaps_rollup"
```

## Maintainer observations supplied so far

During manual isolated-profile execution against a linked test session prior to Phase 18:

- Chat history synchronization worked.
- Video calling worked.
- Custom themes and developer credits were visible.
- General tested interaction was reported smooth, aside from the six specific issues logged below.

Untested live-account behaviors (Phase 19/20 optimistic sticker & GIF sending, failed-send Retry/Remove under live network loss, Dolphin dark/light theme matching, smooth-scroll wheel interruption, notifications while minimized, connection-loss recovery, restart/session restoration, long history scroll stress, and unlink flow) remain **PENDING** and are **not** marked passed.

## Issue list

Status key: OPEN (maintainer-reported, not yet reproduced) →
REPRODUCED → FIXED (commit) → VERIFIED-BY-MAINTAINER.

| # | Report | Phase / Status |
|---|---|---|
| A | Dolphin opens with dark title bar/sidebar and white main content pane | FIXED (`a0dc374` + `5fb7f1e`, Phase 18) — restored host XDG/Qt environment in `src/opener.rs` & `scripts/run-test-profile.sh`; **PENDING** maintainer re-verify |
| B | No screen-sharing control during video calls | UNSUPPORTED upstream (`UI_INTERACTION_AUDIT.md`, Phase 18) — feasibility & architecture documented (`whatsapp-rust` 8d17998 lacks negotiation/tracks) |
| C | GIF search shows GIPHY API key prompts / rejection | FIXED (`7384804` + `5fb7f1e`, Phase 18) — missing key no longer prompts "rejected"; provider BYO-key requirement documented |
| D | Message, sticker, and GIF sending felt visually abrupt | FIXED (`f0aceea` + `d9de0f6`, Phase 19) & HARDENED (`ce91802`, Phase 20) — optimistic provisional bubbles, fail-closed archive gate before transmission, per-attempt stale-event gating, bounded admission/LRU protection, interruptible smooth scroll, bounded 1.5s/1-loop autoplay; **PENDING** maintainer re-verify |
| E | About screen label/value alignment inconsistency | FIXED (`7384804`, Phase 18; verified aligned in `about.png` on `d9de0f6`, Phase 19) — + `build.rs` stale revision fixed in `fd18fe8` |
| F | Settings title-bar toggle still referred to "ZapFast's own title bar" | FIXED (`5fb7f1e`, Phase 18) — replaced accidental user-facing ZapFast strings while preserving attribution |

## Checklist progress

Full checklist: `docs/validation/LIVE_ACCOUNT_CHECKLIST.md`.
Phase 20 live reliability details: `docs/validation/OPTIMISTIC_MESSAGING_RELIABILITY_REPORT.md`.
Progress is recorded here as the maintainer confirms each section:

| Section | Status |
|---|---|
| 0. Launch (isolated profile) | DONE (isolated test profile preserved; ready for relaunch) |
| 1. QR pairing and first load | PARTIAL (maintainer confirmed QR linking & chat history sync worked; remaining checklist sub-items PENDING) |
| 2. Messaging basics | PARTIAL (video calling confirmed working; normal text, static/animated sticker, GIF, and failed-send Retry/Remove PENDING maintainer Phase 20 live verify) |
| 3. Notifications and presence | PENDING maintainer (including minimized notification check) |
| 4. Connection loss and recovery | PENDING maintainer |
| 5. History navigation stress | PENDING maintainer (including smooth-scroll wheel interruption) |
| 6. Restart, session and archive integrity | PENDING maintainer (Phase 20 audit confirmed archive fail-closed gate & stage-5 Pending preservation; live restart test PENDING) |
| 7. Unlink behavior | PENDING maintainer |
| 8. Resource sanity during the above | PENDING maintainer live re-check (Phase 17 live QR baseline 161,440 KB / 0.00% CPU; Phase 20 synthetic minimized soak 147,720 KB / 0.000% steady CPU) |

## Notes for the maintainer

- The test profile is disposable: deleting
  `~/.local/share/whatsappRust-test-profile/` afterwards removes
  the test account, its archive and its keyring credential
  (keyring entry: service `io.github.chandan0000001.whatsappRust`,
  credential = hash of the test state folder — disjoint from any
  daily profile). The script itself never deletes anything.
- To launch Phase 20 release build on the preserved session:
  `scripts/run-test-profile.sh`.
- If quitting from terminal while running:
  `whatsappRust quit` or `kill <PID>` (graceful SIGTERM; archive batches commit on shutdown).
