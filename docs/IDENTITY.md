# whatsappRust identity, isolation and branding audit

whatsappRust is an independent fork of ZapFast, maintained by
chandan0000001: <https://github.com/chandan0000001/whatsappRust>

- Original project: ZapFast, <https://github.com/crmne/zapfast>
- Original author: Carmine Paolino (@crmne), © 2026, MIT licence
  (`LICENSE`, unchanged). Third-party notices are preserved in
  `THIRD-PARTY-NOTICES.md` (including Pidgin GPL-2.0 sounds) and are not
  relicensed by this fork.
- Base: upstream `v0.22.1` + 3 commits, base commit
  `1926cd8dfcf3c35707b6bdf7444ef3ffec6fb7a2` (see `UPSTREAM.md`).

The native Rust/egui architecture and all messaging behaviour are
unchanged. No AI, Groq, Whisper, automation, Docker, Electron, browser
dependency or cloud storage was added.

## Identity (single source: `src/identity.rs`)

| Thing | whatsappRust | Upstream ZapFast |
|---|---|---|
| Display name | `whatsappRust` | `ZapFast` |
| Executable | `whatsappRust` | `zapfast` |
| Cargo crate | `whatsapprust` (lib+package) | `zapfast` |
| App/bundle/keyring id | `io.github.chandan0000001.whatsappRust` | `rocks.zapfast.ZapFast` / `me.paolino.zapfast` |
| Desktop entry | `io.github.chandan0000001.whatsappRust.desktop` | `zapfast.desktop` / `rocks.zapfast.ZapFast.desktop` |
| Flatpak id | `io.github.chandan0000001.whatsappRust` | `rocks.zapfast.ZapFast` |
| Single-instance slot | `whatsapprust` (+ loopback port 47120) | `fastsapp` (port 47119) |
| Keyring service | `io.github.chandan0000001.whatsappRust` | `rocks.zapfast.ZapFast` |
| Update slug/repo | `whatsapprust` / `chandan0000001/whatsappRust` | `zapfast` / `crmne/zapfast` |
| Env overrides | `WHATSAPPRUST_*` | `ZAPFAST_*` (test/debug only, not read for data paths) |

## Isolation

- XDG paths: `ProjectDirs::from("io", "github.chandan0000001", "whatsappRust")`
  replaces `me/paolino/zapfast`, so config, state (session/archive DBs),
  cache, runtime dir and log (`whatsappRust.log`) are all separate.
  `adopt_previous_names()` is a deliberate no-op: whatsappRust never
  adopts ZapFast/FastsApp/fastwhatsapp data.
- Archive encryption keys are stored in the OS keyring under this app's
  service id (keyed by the same SHA-256 of the parent folder), so keys
  never mix across apps or accounts. A locked/missing key still blocks
  linking; there is no disposable-archive fallback.
- Autostart registers `io.github.chandan0000001.whatsappRust` /
  "whatsappRust"; the old macOS LaunchAgent migration now only touches
  whatsappRust's own `io.github.chandan0000001.whatsappRust.plist`.
- Single-instance uses its own slot and legacy port, so both apps can run
  simultaneously with separate linked devices.
- Theme/Omarchy slug is `whatsappRust` (`~/.config/whatsappRust/themes`),
  hook file `contrib/omarchy/whatsappRust-theme`.

## Updates and publishing (disabled until verified)

`identity::UPDATES_ENABLED = false`; Settings default
`check_for_updates = false`; the tick gate and `updates::updater()` both
refuse. The update config points at this fork's repository with **no**
publisher key and no legacy names, so upstream signatures are never
trusted. The `--apply-update` intercept remains so a future signed
pipeline can be enabled deliberately. Publishing configuration
(`native-packages.yaml`, Flatpak, Arch, Homebrew, RPM spec, Windows
installer GUID/AppUserModelID, macOS bundle) now names whatsappRust and
this repository. Upstream's COPR-to-plentyis migration bridge was not
carried over. Do not push upstream `v*` tags to this fork: the original
release workflow publishes on tags.

## Packaging files

Renamed (content updated to the identity above):
`packaging/applications/io.github.chandan0000001.whatsappRust.desktop`,
`packaging/icons/whatsappRust{,-small}.svg`,
`packaging/macos/Info.plist` + `bundle.sh` (bundle id, executable,
`whatsappRust.icns`, `whatsappRust-*.wav` sounds),
`packaging/flatpak/io.github.chandan0000001.whatsappRust{,.bundle,}.yml/.metainfo.xml`,
`packaging/windows/whatsappRust.{iss,wxs,ico}` (+ new installer GUID),
`packaging/arch/whatsappRust{,-bin,-git}/`, `packaging/homebrew/whatsappRust.rb.in`,
`packaging/rpm/whatsappRust.spec`, `packaging/whatsapprust-portable.txt`,
`packaging/windows/whatsapprust-installer.txt`, `packaging/install-user.sh`.

New icon: a slate rounded square with a chat bubble and orange bolt
(`packaging/icons/whatsappRust.svg`), rendered to the macOS PNG and
Windows ICO. It does not reuse ZapFast's green bubble logo.

## Trademark / branding risks (review before public distribution)

- "WhatsApp" is a Meta trademark. Naming an independent client
  "whatsappRust" and describing it as a WhatsApp client carries the same
  nominative-use risk upstream ZapFast accepts; it is not endorsed by
  Meta. Keep the "independent project, not affiliated with WhatsApp or
  Meta" notices (metainfo, installer copyright) in any distribution.
- "ZapFast", its bird/bubble logo, `zapfast.rocks`, and Carmine
  Paolino's name must not be presented as this fork's brand. Upstream
  credit is factual ("based on ZapFast, © Carmine Paolino, MIT") only.
- The word/name "Rust" in the product name is descriptive of the stack.
- Before any public binary distribution: confirm domain/app-id
  ownership, replace placeholder support/homepage URLs, sign releases
  with this fork's own keys, and re-check `THIRD-PARTY-NOTICES.md`.

## Modified source files (identity only)

`Cargo.toml`/`Cargo.lock` (crate/executable/repository),
`src/identity.rs` (new), `src/lib.rs`, `src/main.rs` (window title,
logging, audio app-info, desktop entry, CLI name),
`src/paths.rs`, `src/single_instance.rs`, `src/autostart.rs`,
`src/notify.rs`, `src/archive/encryption.rs`, `src/settings.rs`,
`src/updates.rs`, `src/app.rs` (tray/badge/update gate),
`src/theme.rs` (Omarchy slug), `src/util.rs` (icon include),
`src/ui/about.rs` (new About/Settings attribution module; developer
Chandan, GitHub/Telegram/original-project links opened only on click,
version + integrated upstream revision embedded by `build.rs`),
log-target/thread-name strings (`worker.rs`, `bounded_image.rs`,
`image_cache.rs`, `demo.rs`, `diagnostics.rs`),
`tests/{update_flags,macos_menu,presence,packaging_macos}.rs`,
`examples/aec_replay.rs`, plus packaging/contrib files above and the
upstream-sync tooling in `UPSTREAM.md`/`scripts/upstream-sync.sh`.
Translation catalogs and user-visible ZapFast strings inside
translated UI were left for the maintainer's i18n regeneration; tray
and window titles use the new name directly.
