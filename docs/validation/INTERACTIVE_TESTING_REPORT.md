# Interactive testing report (Phases 17–25 — running document)

Current consolidated integration branch: `integration/stable` (branched from `feature/media-attachments-view-once` `5ad5a0a`; call-navigation fix commit `43dbb79`).
Recovery reference created prior to consolidation: `backup/phase24d-validated` (`5ad5a0a`).
This file is the running issue list for maintainer-led testing: findings are appended as the maintainer reports them, each with reproduction, root cause, fix commit, and re-verification status. Untested sections of `docs/validation/LIVE_ACCOUNT_CHECKLIST.md` remain **PENDING** until the maintainer confirms them directly.

## Ready for live maintainer launch (`integration/stable` release executable)

| Item | Value |
|---|---|
| Executable | `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust` (rebuilt cleanly after all Phase 25 changes) |
| Version / revision | `whatsappRust 0.22.1` (branch `integration/stable`) |
| Previous instance status | No live `whatsappRust` process active during validation |
| Profile root | `~/.local/share/whatsappRust-test-profile/default/` (existing session & archive preserved untouched) |
| Config / state / cache / runtime | `…/default/{config,data,state,cache,runtime}/whatsapprust` (accounts under `…/state/whatsapprust/accounts/1/`) |
| App log | `~/.local/share/whatsappRust-test-profile/default/state/whatsapprust/whatsappRust.log` |
| Phase 17 baseline resources (QR screen, idle) | RSS 161,440 KB, PSS 117,817 KB, private-dirty 37,124 KB, CPU 0.00 %, 35 threads, 56 fds |
| Phase 23 hidden/idle soak (60s steady window) | Start `Rss 54,868 KiB` / End `Rss 55,192 KiB` (`Pss 50,238 KiB`, `Private_Dirty 10,856 KiB`), `0.0333%` 1-core / `0.0028%` total CPU (vs Phase 22 `57,060 -> 57,372 KiB`, `0.0333%` 1-core) |

No account was accessed, queried, or linked by the agent. Daily profiles remain untouched.

## How to launch and monitor during manual testing

```sh
cd /home/chandan/Desktop/whatsappRust
scripts/run-test-profile.sh
```

In another terminal once the window opens (using exact spawned PID):

```sh
PID=$(pgrep -n -x whatsappRust)

# live sampling (Ctrl-C to stop), CSV export:
scripts/monitor-resources.sh "$PID" 5 0 ~/.cache/monitor-phase23.csv \
  ~/.local/share/whatsappRust-test-profile/default/state

# one-shot snapshot:
grep -E '^(Rss|Pss|Private_Dirty):' "/proc/$PID/smaps_rollup"
```

## Maintainer observations supplied so far

During manual isolated-profile execution against a linked test session:

- Chat history synchronization worked.
- Custom themes and developer credits were visible.
- **Voice calls work** (confirmed by maintainer).
- **Video calls work** (confirmed by maintainer).
- **Voice-to-video mid-call switching works** (confirmed by maintainer).
- **Video-to-voice mid-call switching works** (confirmed by maintainer).
- General tested normal application functionality was reported satisfactory.

Maintainer-reported remaining items:

- Clicking **Return to the call** after navigating back from an active video call failed to restore the call screen (**fixed in `43dbb79`**, awaiting maintainer live re-verification).
- **Screen sharing is deferred**: group outbound screen sharing has not been confirmed working in live testing; 1:1 personal outbound screen sharing remains blocked by pinned `whatsapp-rust` (`8d17998`); inbound screen sharing and adaptive quality scaling require further live verification; simultaneous camera + screen and system audio sharing are unsupported.
- Full heavy-workload RAM and CPU benchmarks (calling, media processing, active screen sharing) have not been completed.

Unverified live-account items remain **PENDING** maintainer confirmation and are **not** marked passed.

## Issue list

Status key: OPEN (maintainer-reported, not yet reproduced) →
REPRODUCED → FIXED (commit) → VERIFIED-BY-MAINTAINER.

| # | Report | Phase / Status |
|---|---|---|
| A | Dolphin opens with dark title bar/sidebar and white main content pane | FIXED (`a0dc374` + `5fb7f1e`, Phase 18) — restored host XDG/Qt environment in `src/opener.rs` & `scripts/run-test-profile.sh`; **PENDING** maintainer re-verify |
| B | No screen-sharing control during video calls | DEFERRED / EXPERIMENTAL (`db8384a`, Phase 22; `46a2a2f`, Phase 23; `d3871d1`, Phase 24B) — experimental Linux Wayland `xdg-desktop-portal` + PipeWire group outbound + adaptive policy implemented but unverified in live calls; 1:1 personal outbound blocked upstream (`8d17998`); inbound compatibility & simultaneous camera/screen/system-audio unsupported or unverified |
| C | GIF search shows GIPHY API key prompts / rejection | FIXED (`7384804` + `5fb7f1e`, Phase 18; `8f83b3c`, Phase 21; `991557e`, Phase 23) — `Open local GIF` and native local GIF conversion (weighted concurrency + `-38.5%`/`-57.2%` 4K peak RSS) work without any GIPHY key; **PENDING** maintainer live verify |
| D | Message, sticker, and GIF sending felt visually abrupt | FIXED (`d9de0f6`, Phase 19; `ce91802`, Phase 20; `8f83b3c`, Phase 21; `5d56084`, Phase 23) — optimistic provisional bubbles, fail-closed archive persistence gate, inline & context-menu `Retry`/`Remove` on failed bubbles, narrow picker clamping, interruptible smooth scroll, bounded autoplay; **PENDING** maintainer re-verify |
| E | About screen label/value alignment inconsistency | FIXED (`7384804`, Phase 18; `fd18fe8`, Phase 19; verified in Phase 23 audit) |
| F | Settings title-bar toggle still referred to "ZapFast's own title bar" | FIXED (`5fb7f1e`, Phase 18) |
| 24A-1 | Wallpaper image & `Add doodles` toggle appear ineffective / overridden by `Dots` | FIXED (`4c00091`, Phase 24A; `MANUAL_TESTING_FIXES_REPORT.md`) — unified `wallpaper_look_for`, `Image` overrides `Dots`, `RemoveWallpaperImage` resets to `Theme` + clears `CustomImage`, `Page::Wallpaper` uses `wallpaper_for(None)`; **PENDING** maintainer live verify |
| 24A-2 | Global Settings shows `This chat only` when no conversation is open | FIXED (`4c00091`, Phase 24A) — Global Settings uses `AppearanceScope::Global`; per-chat overrides moved to Chat Info -> `Chat appearance` (`InfoView::Appearance`) showing target chat name; **PENDING** maintainer live verify |
| 24A-3 | Message density (`Compact` / `Comfortable` / `Spacious`) barely distinguishable | FIXED (`4c00091`, Phase 24A) — wired `vertical_delta`, `message_gap`, `group_gap`, `over_picture`, and preview scaling; **PENDING** maintainer live verify |
| 24A-4 | Blocked contacts display `Unknown` despite having profile pictures | FIXED (`1de66da`, Phase 24A) — `put_lid` / `learn_lid` merge `contacts` rows, bounded `get_user_info` lookup for unresolved blocked JIDs (`blocklist_names_asked`), `saved > ~profile > phone > Unknown contact` without guessing LID phones; **PENDING** maintainer live verify |
| 24A-5 | Updates/Status displays WhatsApp profile names instead of saved contact names | FIXED (`1de66da`, Phase 24A) — `updates::grouped_for(app)` resolves saved contact name first across list & viewer; **PENDING** maintainer live verify |
| 24A-6 | Status initially shows `Could not download the picture` before sometimes loading | FIXED (`1de66da`, Phase 24A) — offline deferral, automatic `request_reupload` on expired CDN URLs, bounded transient retries, `MarkStatusViewed` gated on ready media; **PENDING** maintainer live verify |
| 24A-7 | Repeated `ERROR pulseaudio::client::reactor: Reactor error: Client disconnected` logs | FIXED (`c31c73c`, Phase 24A) — `scripts/run-test-profile.sh` symlinks host `pipewire-0` / `pipewire-0-manager` sockets into `$XDG_RUNTIME_DIR` so `fastframe-audio` uses PipeWire instead of ephemeral `PulseAudioHost` clients; **PENDING** maintainer live verify |
| 24A-8 | Repeated unavailable favorite-sticker warnings & OpenH264 `bEnableFrameSkip = 0` | FIXED (`1de66da`, Phase 24A) / EXPLAINED — `favorite_sticker_gone` 7-day cooldown on empty refs; OpenH264 `.skip_frames(false)` intentional for `video_rate.rs` pacing; **PENDING** maintainer live verify |
| 24B-1 | Voice/video mid-call switching incomplete (missing `Accept`/`Decline`, stuck wait, downgrade mixed with camera pause) | VERIFIED-BY-MAINTAINER (Phase 24B `d3871d1`; confirmed Voice↔Video switching works; incoming `Accept`/`Decline` & glare cases remain open to test) |
| 24B-2 | Preset color / `Theme` selection ignored while a custom wallpaper image exists, plus `Solid` doodles | FIXED (`d3871d1`, Phase 24B) — `Image` scoped exclusively to `ChatBackground::Image`, `SetWallpaperColor` switches to `Theme` preserving saved image file (`UseSavedWallpaperImage` / `Remove image`), doodles allowed on `Solid`; **PENDING** maintainer live verify |
| 24B-3 | Fixed `720p15` screen sharing instead of resource-aware adaptive quality | FIXED (`d3871d1`, Phase 24B) — `AdaptiveScreenPolicy::auto` (`720p15..45`, `1080p15` ceiling verified vs encoder budget, `540p15`/`480p10` fallback), `ScreenContentRealTime` + `Complexity::Low`, `FrameClock::respace`, live `width × height · fps` UI indicator; **PENDING** maintainer live verify |
| 24C-1 | Large file upload fails late with raw HTTP `413` `BAD_FILE_SIZE` JSON | FIXED (`0f9a021`, Phase 24C; `ATTACHMENT_SIZE_VALIDATION_REPORT.md`) — centralized `180 MB` (`180,000,000` B) cap + preserved `16 MiB` inline GIF limit, early metadata & bounded read checks across picker/drop/clipboard/backend, non-retryable `413`/`BAD_FILE_SIZE` classification hiding `Retry` without leaking raw JSON; **PENDING** maintainer live verify |
| 24D-1 | Ambiguous attachment menu labels & MP4 video attachment preview shows generic document icon; View Once missing for videos | FIXED (`a14ef99`, Phase 24D; `MEDIA_ATTACHMENTS_VIEW_ONCE_REPORT.md`) — menu split to `Document` / `Photos & videos` / `Camera` / `Location` / `Poll`, header/container content sniffing (`sniff_media_file` / `sniff_media_bytes`), streaming MP4 poster (`poster_from_file`) + Play/Pause preview + `Send as document` switch, native photo & video `View Once` wire/archive/privacy cleanup; **PENDING** maintainer live verify |
| 25-1 | Clicking `Return to the call` in active-call banner fails to restore call screen | FIXED (`43dbb79`, Phase 25) — clickable active-call banner strip (`call-strip-banner`) + pill `Return to the call` with clean narrow truncation, comfortable bottom-margin clearance above resize edge, foreground `zapfast-call-surface` layer raise (`move_to_top`), and transient popup dismissal on return; **PENDING** maintainer live verify |

## Consolidated Live Verification Checklist (Phases 23–25)

Full audits: `docs/validation/FINAL_RESOURCE_AND_UI_REPORT.md`, `docs/validation/MANUAL_TESTING_FIXES_REPORT.md`, `docs/validation/CALL_TRANSITIONS_AND_ADAPTIVE_SHARING_REPORT.md`, `docs/validation/ATTACHMENT_SIZE_VALIDATION_REPORT.md`, and `docs/validation/MEDIA_ATTACHMENTS_VIEW_ONCE_REPORT.md`.

| Check | Status |
|---|---|
| Launch isolated test profile (`scripts/run-test-profile.sh`) & verify prior QR/history/video sync | DONE (isolated profile preserved; relaunch ready) |
| Attachment menu (`Document` / `Photos & videos` / `Camera` / `Location` / `Poll`), MP4 poster + Play/Pause preview, `Send as document` toggle, and Photo / Video / Camera View Once receipt on phone | PENDING maintainer |
| Oversized file (`> 180 MB`) & mixed multi-file attachment rejection, plus `16 MiB` inline GIF vs document fallback & clean `File too large` error (no raw JSON) | PENDING maintainer |
| Voice calls, video calls, voice→video switching, video→voice switching | CONFIRMED BY MAINTAINER (Phase 25 feedback) |
| Active-call banner `Return to the call` & clicking banner strip (voice & video, repeated Back/Return cycles, hang-up clears strip) | PENDING maintainer (fix `43dbb79`) |
| Wallpaper preset color / `Theme` / `Solid` / `Dots` / custom `Image` / `Use saved image` / `Add doodles` switching & restart persistence | PENDING maintainer |
| Global Settings (`All chats` only) vs Chat Info -> `Chat appearance` (`This chat only`) | PENDING maintainer |
| Message density visual spacing (`Compact` / `Comfortable` / `Spacious`) & persistence | PENDING maintainer |
| Blocked contacts name resolution & Updates/Status saved contact name priority | PENDING maintainer |
| Status picture loading spinner, retry recovery, and clean terminal audio logs (no PulseAudio disconnect spam) | PENDING maintainer |
| Text + static/animated sticker sending & optimistic smoothness | PENDING maintainer |
| Local inline GIF (no GIPHY key) + recipient playback + `Send as document` fallback | PENDING maintainer |
| Failed-send inline & context-menu `Retry` / `Remove` | PENDING maintainer |
| Smooth scroll & immediate mouse-wheel / Up interruption | PENDING maintainer |
| Experimental group outbound & personal inbound screen sharing (deferred) | DEFERRED (experimental; not live verified) |
| Desktop notifications while minimized, network reconnect, restart/session restoration & Dolphin theme | PENDING maintainer |

## Notes for the maintainer

- The test profile is disposable: deleting
  `~/.local/share/whatsappRust-test-profile/` afterwards removes
  the test account, its archive and its keyring credential
  (keyring entry: service `io.github.chandan0000001.whatsappRust`,
  credential = hash of the test state folder — disjoint from any
  daily profile). The script itself never deletes anything.
- To launch the consolidated `integration/stable` release build on the preserved session:
  `scripts/run-test-profile.sh`.
- If quitting from terminal while running:
  `whatsappRust quit` or `kill <PID>` (graceful SIGTERM; archive batches commit on shutdown).
