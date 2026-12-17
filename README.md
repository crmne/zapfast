# whatsappRust

**whatsappRust** is a native Linux, macOS, and Windows desktop WhatsApp companion client written in Rust with [egui](https://www.egui.rs) and [fastframe](https://github.com/crmne/fastframe), using [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust) for the WhatsApp protocol and SQLCipher for encrypted local archives. It runs without a browser engine, Electron, telemetry, external backends, or message automation.

This project is an independent fork of [ZapFast](https://github.com/crmne/zapfast) by Carmine Paolino (@crmne), maintained by Chandan (`chandan0000001`).

## Why this fork exists and what differs from ZapFast

whatsappRust keeps ZapFast's core Rust/egui architecture while adding isolated application identity and several UI, media, and memory improvements:

- **Isolated app identity**: Separate executable name (`whatsappRust`), application ID (`io.github.chandan0000001.whatsappRust`), XDG data/config/cache directories, single-instance lock, and OS keyring service so it can run side by side with ZapFast without sharing databases or credentials.
- **Chat appearance and theme refinements**: Per-chat appearance scope separated from global defaults, reliable custom wallpaper/preset/doodle precedence, configurable message density (`Compact`, `Comfortable`, `Spacious`), and Linux desktop/Dolphin environment isolation fixes in external openers and test launchers.
- **Optimistic media sending and local GIF support**: Immediate provisional bubbles for stickers and GIFs with bounded animation and frame cleanup, plus native local GIF-to-MP4 conversion using `gif` + `openh264` so local GIFs send inline without requiring a GIPHY API key.
- **Attachments, previews, and View Once media**: Separated **Document**, **Photos & videos**, **Camera**, **Location**, and **Poll** actions; header/container content sniffing; streaming MP4 poster extraction with inline Play/Pause preview and explicit **Send as document** switching; early 180 MB upload validation (`16 MiB` cap for inline GIFs) with clean HTTP `413` / `BAD_FILE_SIZE` errors; and protocol-level View Once support for photos, camera captures, and MP4 videos.
- **Voice and video calling improvements**: Mid-call voice-to-video and video-to-voice switching (`Accept`/`Decline`/timeout handling), plus restored active-call banner return navigation.
- **Memory and idle bounds**: Bidirectional bounded conversation history windows, lower transient audio/image decode spikes, and reduced idle background repainting.

## Current status and known limitations

### Verified working features (maintainer tested)

- Linking and chat history synchronization on an isolated profile
- Encrypted local chat storage, custom themes, and navigation
- Voice calling, video calling, voice-to-video switching, and video-to-voice switching

### Implemented fixes awaiting live re-verification

- Returning to an active call via the bottom active-call banner (automated pointer and state-preservation tests pass; awaiting maintainer re-test on the live binary)
- Native MP4 attachment previews, View Once photo/video receipt on official mobile clients, wallpaper/density refinements, status/blocked-contact resolution, and early `> 180 MB` file rejection

### Deferred and experimental features

- **Screen sharing is experimental and deferred**: Outbound Linux Wayland (`xdg-desktop-portal` + PipeWire) capture with adaptive bitrate/FPS scaling is implemented for group video calls, but has **not** been confirmed working in live multi-party testing. Outbound 1:1 personal screen sharing is blocked by the pinned protocol library (`whatsapp-rust` `8d17998`), inbound screen sharing compatibility requires live verification, and simultaneous camera + screen streaming and system audio sharing are not implemented. Do not rely on screen sharing as production-ready.
- **GIPHY search**: Requires a user-configured GIPHY API key. Local GIF selection (`Open local GIF`), drag-and-drop, stickers, and emoji remain usable without one.
- **Updates**: Fork auto-updates are disabled by default (`UPDATES_ENABLED = false`) until a signed release channel is established.

## Measured resource and build notes

Published numbers are specific to their measured build and test profile configurations, not universal guarantees:

- Non-demo release binary (`cargo build --release --locked`): `~83 MiB` (`target/release/whatsappRust`).
- Idle / hidden-window CPU and RSS benchmarks were measured under synthetic hidden/demo profiles rather than heavy live multimedia workloads.
- Full heavy-workload RSS and CPU benchmarks covering sustained live video calls, large concurrent media processing, and active screen sharing have **not** been completed. See [INTERACTIVE_TESTING_REPORT.md](docs/validation/INTERACTIVE_TESTING_REPORT.md) and `docs/validation/` for detailed historical engineering reports and test scopes.

## Supported platforms and building from source

whatsappRust targets **Linux**, **macOS**, and **Windows** using stable Rust (`Cargo.toml` pins all dependencies via `Cargo.lock`).

On Linux, development headers for PipeWire, clang/libclang (for PipeWire bindings), SQLCipher/OpenSSL build tooling, and Wayland/X11 libraries are required.

```sh
# Check compilation and run full test suite
cargo test --locked --all-targets --all-features

# Build the optimized non-demo release binary
cargo build --release --locked

# Explore the UI offline using synthetic demo fixtures (no WhatsApp account needed)
cargo run --locked --features demo -- --demo
```

To run the built binary against an isolated local test profile without touching system or daily folders:

```sh
scripts/run-test-profile.sh
```

See [UPSTREAM.md](UPSTREAM.md) for how upstream `crmne/zapfast` commits are tracked and [CONTRIBUTING.md](CONTRIBUTING.md) for general project rules.

## Privacy and unofficial-client notice

- All chats, contacts, session keys, and media caches remain on your machine; message archives use SQLCipher with keys stored in your OS keyring.
- whatsappRust is an **unofficial client** and is not affiliated with WhatsApp or Meta. Using any unofficial client may violate WhatsApp's terms of service and carries a risk of account suspension. Use it at your own risk, and never enable automated or bulk messaging.

## Planned next work

- Complete live maintainer verification for active-call return navigation, View Once photo/video receipt on official mobile clients, and real-call screen sharing.
- Track upstream releases from `crmne/zapfast` and `oxidezap/whatsapp-rust` cleanly, including protocol-level 1:1 screen-sharing support when available upstream.
- Submit standalone, non-fork-specific bug fixes upstream to ZapFast for review.

## Attribution and license

Developed and maintained by **Chandan**  
GitHub: https://github.com/chandan0000001  
Telegram: https://t.me/coder_chandan

Based on **ZapFast** by Carmine Paolino (@crmne) and contributors.  
Original project: https://github.com/crmne/zapfast

Licensed under the [MIT License](LICENSE). Third-party licenses and notices—including `whatsapp-rust`, `egui`, `fastframe`, the Inter typeface, Noto Color Emoji, Lucide icons, and Pidgin GPL-2.0 notification sounds (`assets/sounds/`)—are preserved in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

<!-- Retain references to upstream visual assets tracked under docs/ -->
<details>
<summary>Interface previews</summary>

- ![whatsappRust desktop logo](docs/assets/images/logo.svg)
- ![Conversation view (dark)](docs/screenshot.png)
- ![Conversation view (light)](docs/screenshot-light.png)

</details>
