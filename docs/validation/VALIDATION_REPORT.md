# whatsappRust local validation report

Date: 2026-12-16. Scope: everything built since the fork base —
identity, About/branding, chat themes, performance audit,
background lifecycle, conversation retention. Synthetic/demo data
only; no real chats, credentials or linked account were touched.
Nothing here was pushed, released, or merged into `main`.

## Git tree

Linear stack on upstream base `1926cd8` (ZapFast v0.22.1+3):

```
* f15b2e8 Release every tracked image on background trim …   ← validation/final-local (this report)
* 1cc6145 Fix useless conversion lint in retention test
* 86d5a68 Record optimization results …                      ← perf/conversation-retention
* 82c1597 Bound retained conversation history …
* 47c4045 Trim image caches after a configurable …           ← perf/background-lifecycle
* c8ece52 Add performance audit …                            ← perf/performance-audit
* a49f858 Add per-chat themes and conversation appearance    ← feature/chat-themes
* 1cce999 Polish About and Settings attribution …            ← feature/ui-branding
* 346bbd7 Add safe upstream-sync tooling …                   ← feature/whatsapp-rust-identity
* b701824 Give whatsappRust its own identity, paths and packaging
* 1926cd8 Pick audio and video devices … (upstream/main)
```

`main` and `develop` remain at `1926cd8`, zero divergence from
`upstream/main`. Integrated upstream revision: **none merged yet**;
fork base is `1926cd8dfcf3c35707b6bdf7444ef3ffec6fb7a2` =
`upstream/main` exactly. Total diff vs base: 89 files,
+4,233/−1,319 lines (includes packaging renames and docs).

Merge order when approved: identity → ui-branding → chat-themes →
performance-audit → background-lifecycle → conversation-retention →
validation. Each step compiles and passes on its own (verified at
each commit during development).

## Repository checks (actually run, this branch)

Local build workaround only: `LIBCLANG_PATH` (pip libclang wheel)
+ GCC include dir for bindgen, because this Arch system has no
clang package. No source/lockfile change for that.

| Check | Result |
|---|---|
| `cargo fmt --all --check` | **PASS** |
| `cargo clippy --locked --all-targets -- -D warnings` | **PASS** (first run found 1 real error — useless conversion in the retention test, `src/app.rs:23298` — fixed in `1cc6145`, rerun passes) |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | **PASS** |
| `cargo test --locked --all-targets` | **PASS** — 2,905 lib passed, 0 failed, 25 ignored; all integration binaries pass |
| `cargo test --locked --all-targets --all-features` | **PASS** — same lib count, integration binaries pass (incl. demo-gated) |
| `RUSTDOCFLAGS=-D warnings cargo doc --locked --all-features --no-deps` | **PASS** |
| `scripts/test-upstream-sync.sh` | **PASS** (temp-repo tests) |
| `packaging/flatpak/test-packaging.py` | **PASS** (2 tests) |

## Area verification

| Area | Evidence | Status |
|---|---|---|
| Developer credits & links | All 9 external URLs returned HTTP 200 (github.com/chandan0000001, /whatsappRust, t.me/coder_chandan, github.com/crmne, crmne/zapfast, THIRD-PARTY-NOTICES blob, fastframe.dev, oxidezap/whatsapp-rust, zapfast.rocks); `paolino.me` absent from `src/` | **Verified (live HTTP)** |
| Themes (existing + 7 new) | Preset contrast tests vs dark *and* light bases (`chat_theme::tests`, all ≥4.5:1 body+links); demo screenshots reviewed for Ember/Obsidian/Nord/Paper dark+light | **Verified (tests + screenshots)** |
| Theme persistence & migration | Settings round-trip tests in suite (incl. legacy migrations); new fields serde-defaulted, chat appearances sanitized on load + version-refusing import (`chat_theme::tests::import_export_round_trips_and_refuses_other_versions`) | **Verified (unit)** |
| Per-chat appearance | Merge-precedence test; Settings UI screenshot shows scope toggle; global palette untouched outside conversation view | **Verified (unit + screenshot)** |
| QR auth & session restoration | Pairing/reconnect/device-store tests in suite (e.g. `a_lost_socket_without_a_disconnect_event_starts_reconnecting`, login/QR view tests); **no live pairing performed** | **Unit-verified; live UNEXECUTED** |
| Manual messaging & notifications | Worker/app unit tests + `tests/presence.rs` integration test pass; notification identity tests pass; **no live send/receive performed** | **Unit-verified; live UNEXECUTED** |
| Contact/group sync | Worker/group-admin tests in suite pass (`group_admin`, metadata, receipts paths unchanged by fork work except identity strings) | **Unit-verified; live UNEXECUTED** |
| History, media, DB integrity | Archive tests pass incl. `migrations_add_columns_to_an_older_archive`, `encrypted_database_and_wal_reject_missing_or_wrong_keys`, `migration_preserves_wal_data_schema_and_version`; catch-up fixture 15k msgs filed OK | **Verified (fixtures/unit)** |
| Wayland lifecycle | Demo window driven live on KDE Wayland (shots, tours, KWin minimize below); compile includes Wayland+X11 eframe features | **Verified (Wayland)** |
| X11 / Windows / macOS | cfg code compiles only where the host platform selects it; **no X11 session, Windows or macOS run performed** | **UNEXECUTED** |
| Minimize / restore / background | Real KWin-scripted minimize of the demo window (debug build, trim period 0): visible idle 0.17 % CPU → **minimized 0.0 % CPU over 10 s**; restore produced redraw burst (+0.08 s CPU) within 2 s with state intact. Trim released 376 KB private-dirty in demo (textures are few/small there). Tray-hidden mode needs a linked account | **Verified (minimize/restore); tray-hidden UNEXECUTED** |
| Long background soak | 90 s visible-idle soak from audit (flat RSS/private-dirty); >10 min soak not run | **Partial** |
| Incoming message while minimized | Code path untouched (events drained in `background_frame` before trim; worker unchanged); no live account to receive with | **UNEXECUTED (live)** |
| Copyright / licences | `git diff upstream/main -- LICENSE THIRD-PARTY-NOTICES.md` is **empty**; MIT © Carmine Paolino intact; About screen preserves credit + notices link | **Verified** |
| Updater safety | `UPDATES_ENABLED=false`, no publisher key, config points at this fork; `tests/update_flags.rs` passes | **Verified** |

## Upstream synchronization dry-run

- `./scripts/upstream-sync.sh check`: identity OK
  (`https://github.com/crmne/zapfast.git`), `upstream/main` =
  `1926cd8` = our base, no new commits to integrate.
- `preview upstream/renovate/weekly` (the only divergent upstream
  branch, 1 commit): correctly flagged dependency + publishing
  risks, changed only `Cargo.toml` pins, `release.yml`, `Dockerfile`,
  `mise.toml`, `rust-toolchain.toml`.
- **Isolated worktree merge** of `upstream/renovate/weekly` into
  HEAD: **merged cleanly, zero conflicts** (`ort` strategy);
  verified `src/identity.rs`, `src/chat_theme.rs`, `src/ui/about.rs`,
  `src/ui/chat_appearance.rs`, `UPSTREAM.md`,
  `scripts/upstream-sync.sh` intact and `Cargo.toml` still
  `name = "whatsapprust"`, repository = fork. Worktree and dry-run
  branch removed afterwards; main tree clean.
- Forecast for a future real upstream sync: hotspots are
  `Cargo.toml` header, `src/settings.rs` (struct/defaults),
  `src/app.rs` (apply/theme/wallpaper), `src/ui/conversation.rs`
  (View + `messages()`), `src/main.rs` (demo flags) — all small,
  localized hunks; the modular additions (`identity.rs`,
  `chat_theme.rs`, `ui/about.rs`, `ui/chat_appearance.rs`,
  `scripts/upstream-sync.sh`) cannot conflict because upstream
  has no such files.

## Performance before/after (same methods as audit)

| Metric | Baseline (unmodified ZapFast-equivalent) | Current HEAD | Verdict |
|---|---|---|---|
| Binary size | 88,185,280 B | 88,412,352 B | +0.26 % (features added) |
| Warm startup (`--demo-shot-delay 0`) | 0.22 s | 0.223 s / 0.230 s | unchanged |
| Idle memory (demo window) | RSS ~145 MiB, PSS ~129 MiB | RSS ~150 MiB, private-dirty flat over 90 s | unchanged (PSS noisy on a live desktop) |
| Minimized CPU (debug demo) | not measured in baseline | **0.0 % over 10 s** (KWin-minimized) | new measurement |
| Tour capture fps30 (pinned 1180×780) | 42.85 s / 1,230 frames | 42.79 s / 42.81 s | unchanged |
| Retained history (50 chats × 200 msgs probe) | 10,000 msgs / 2,242,500 B | 1,600 msgs / 359,120 B | **−84 %** |
| Catch-up fixture (15k, debug) | 6.33 s median | 6.33 s median (pragma experiment rejected, reverted) | unchanged |

GPU: Iris Xe frequency only (300 MHz idle → 300–383 MHz touring);
utilization % unmeasurable here (`intel_gpu_top` missing, debugfs
denied) — recorded as unexecuted in the audit, unchanged.

## Screenshots (local captures, not committed per repo policy)

In `~/.cache/whatsappRust-baseline/run-audit/`:
`final-settings.png` (Appearance incl. trim slider + Chat
appearance section), `final-chat.png`, plus earlier
`about-new.png` / `about-light.png` (developer attribution,
dynamic upstream/build revisions) and
`chat-ember/obsidian/nord/paper.png` (theme before/after set).

## Bugs found by this validation (fixed on this branch)

1. Clippy `-D warnings` failure in the retention test
   (`useless_conversion`, `src/app.rs:23298`) — the earlier clippy
   runs happened before that test existed in test code paths.
   Fixed in `1cc6145`.
2. **Background trim released nothing while minimized**:
   `forget_idle` keyed on egui's frame counter, which does not
   advance when no frame is drawn, so last-drawn images counted
   as current. Found by the real KWin-minimize measurement
   (private-dirty flat); fixed by `forget_all` in `f15b2e8` with a
   regression test. After the fix the same measurement shows
   −376 KB private-dirty (demo textures are small; the mechanism,
   not the demo payload, is what was verified).

## Remaining risks and blockers

- **Live WhatsApp flows are unverified**: QR pairing, real
  send/receive, notifications end-to-end, reconnect against a real
  account, incoming-while-minimized. All covered only by
  unit/integration tests with fixtures. A maintainer-run smoke
  test with a disposable account is the blocker for calling these
  verified.
- **X11 session, Windows, macOS**: unexecuted (Linux/Wayland host
  only). Packaging for those platforms was renamed but not built.
- **i18n catalogs**: new About/chat-appearance/trim strings fall
  back to English in non-English locales until the maintainer
  regenerates `assets/i18n/` (repo policy; sources are listed in
  `POTFILES`).
- **Minimized-memory effect at real scale**: demo textures are
  few; a media-heavy real session should show a larger drop, but
  that number is not claimed here.
- **Upstream drift**: dry-run covered only today's divergent
  upstream branch (renovate pins). A future upstream change to
  `Palette`, `View`, or settings migrations will need the usual
  sync-tool review.
- **No CI existed or was added**: all results above are local
  runs on this Linux host, recorded honestly including failures
  found and fixed during validation.

## Verdict

Local validation **passes** for everything executable in this
environment: full fmt/clippy/test/doc suite (both feature sets),
link liveness, theme/persistence/retention/background behaviour
(including a real minimize/restore cycle), licence preservation,
and a clean upstream dry-run merge with custom modules intact.
Live-account, X11/Windows/macOS and long-soak items are explicitly
**unexecuted**, not passed. Nothing was pushed or merged; the
stack is ready for maintainer review in the order listed above.
