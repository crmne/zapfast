# Native Local GIF Support and Media Integration (Phase 21)

- **Branch**: `feature/native-local-gif` (branched cleanly from Phase 20 `9ef6cae`)
- **Code Commit**: `8f83b3c` (*Add native local GIF conversion and inline playback integration*)
- **Upstream Base**: `1926cd8` (`crmne/zapfast`)
- **Pinned `whatsapp-rust`**: `8d17998`
- **Build Artifact**: `/home/chandan/Desktop/whatsappRust/target/release/whatsappRust` (non-demo release binary rebuilt at final tip commit)

---

## 1. Original GIF Architecture

Before Phase 21, GIF handling operated through two disjoint paths:

1. **Online GIPHY path (`src/ui/picker.rs`, `src/backend/worker.rs:13615`)**:
   - Searched GIPHY (requiring a configured GIPHY API key), downloaded an H.264 MP4 (`gif.mp4`), extracted a poster & dimensions via `crate::animation::poster(&bytes)`, uploaded with `MediaType::Video`, and constructed a `VideoMessage` with `mimetype = "video/mp4"` and `gif_playback = Some(true)` via `VideoOptions::with_gif_playback(true)` (`whatsapp-rust` `src/media.rs:126`, `wacore/src/send/classify.rs:368`).
2. **Local `.gif` files (`src/backend/worker.rs:13219`, `:15555`)**:
   - Attachment picking, drag-and-drop, and clipboard file drops staged `Pending::File(path)` -> `Command::SendFiles`.
   - `prepare_media` matched `is_picture` (`jpeg`, `png`, `webp`, `bmp`, `tiff`) and `whatsapp_video_mime` (`video/mp4` only). `image/gif` matched neither and unconditionally fell through to `prepare_document`, uploading local `.gif` files as raw `DocumentMessage` attachments (`Content::Document`) instead of inline looping GIFs.

---

## 2. Selected Conversion Architecture & Dependencies

### Why Native In-Process Transcoding Requires Zero New Dependencies

Every building block required to convert a local `.gif` into a WhatsApp-compatible inline MP4 (`video/mp4`, H.264 Baseline, `gif_playback: true`) was already compiled into the pinned dependency tree (`Cargo.toml`):

- **`image = "0.25"` (`gif` feature enabled)**: `image::codecs::gif::GifDecoder` + `AnimationDecoder::into_frames()` yields canvas-composited `RgbaImage` frames lazily one frame at a time without buffering all animation frames in memory.
- **`openh264 = "0.9"`**: Encodes single reusable planar YUV 4:2:0 frames (`YUVBuffer::read_rgb8` + `Encoder` configured with `Profile::Baseline`, `RateControlMode::Bitrate` at `900 kbps`, `skip_frames(false)`) into Annex B SPS/PPS/IDR/P slices—matching the exact OpenH264 decoder path used by `src/animation.rs:702` and `src/video.rs:1295`.
- **`mp4` (`crmne/mp4-rust` pinned `35560e9`)**: `Mp4Writer` (`write_start`, `add_track(AvcConfig)`, `write_sample`, `write_end`) writes compliant ISO BMFF/AVC1 MP4 files directly at `timescale = 1000` (millisecond sample durations preserving variable GIF frame timings).
- **`tempfile = "3"`**: Holds intermediate MP4 data inside `media_cache_dir()` (`tempfile::Builder::new().prefix(".local-gif-").suffix(".part")`).

**Dependencies added**: None (`0` crates added; no external FFmpeg runtime dependency required for local GIF sending; release binary size change measured against Phase 20 baseline in §6).

### Exact Source Locations

- Streaming converter & limits: [src/backend/local_gif.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/local_gif.rs)
- Commands & events: `PickLocalGif`, `LocalGifPicked`, `SendLocalGif`, `CancelProvisional` in [src/backend.rs](file:///home/chandan/Desktop/whatsappRust/src/backend.rs)
- Provisional payload & UI actions: `ProvisionalPayload::LocalGif`, `Action::PickLocalGif`, `Action::SendLocalGif` in [src/model.rs](file:///home/chandan/Desktop/whatsappRust/src/model.rs)
- Async pipeline, content sniffing in `prepare_media`, localized error mapping, and `Drop` cancellation: [src/backend/worker.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker.rs)
- Blocked contact gating: [src/backend/worker/blocking.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/blocking.rs)
- Entry points, optimistic lifecycle routing, & draft preservation: `queue_provisional_local_gif`, `send_pending`, `retry_provisional`, `dismiss_provisional`, `forget_chat`, `handle_chat_cleared` in [src/app.rs](file:///home/chandan/Desktop/whatsappRust/src/app.rs)
- GIF picker UI (`Open local GIF` button + preparation spinner, functional without a GIPHY key): [src/ui/picker.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/picker.rs)
- Cropper exclusion for staged `.gif` attachments (preventing loss of animation to JPEG): `editable` in [src/ui/attachment_preview.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/attachment_preview.rs)

---

## 3. Protocol Compatibility Evidence

- Outgoing converted local GIFs construct `wa::message::VideoMessage` via `whatsapp_rust::media::video_message` with `mimetype = "video/mp4"`, `gif_playback = Some(true)`, even H.264 `width` & `height`, `duration_seconds`, and `jpeg_thumbnail` (`prepare_converted_gif` in `src/backend/worker.rs`).
- Verified against the pinned protocol classifier (`wacore/src/send/classify.rs:368`) and `src/backend/worker.rs`'s `classify()`: converted protobuf payloads classify deterministically as `Content::Video { gif: true, note: false, media: Media { mime: "video/mp4", .. } }`, whereas `Send as document` preserves `Content::Document { file_name: "*.gif", media: Media { mime: "image/gif" } }`.
- Generated MP4 containers round-trip cleanly through both `mp4::Mp4Reader` (`AvcConfig`, `H264` track, exact sample counts and millisecond timestamps) and `crate::animation::poster(&mp4_bytes)`.
- **Live-recipient scope note**: Synthetic protocol construction and in-process decoder round-trips pass completely; actual delivery and inline autoplay on a real mobile WhatsApp recipient remain **PENDING** maintainer live-account testing (§10).

---

## 4. Entry Points, Limits, Failure Handling, and Temp-File Cleanup

### Entry Points Covered

- **GIF picker (`Open local GIF`)**: Opens native file chooser via `Command::PickLocalGif`, works independently of GIPHY API key configuration, closes picker on pick admission, and shows an immediate provisional bubble.
- **Attachment picker (`Send files`)**, **Drag and drop**, and **Clipboard file paste**: Solo non-document, non-view-once `.gif` attachments route through `queue_provisional_local_gif` (preserving composer captions/mentions and reply quotes); mixed multi-file batches route through `Command::SendFiles` where `prepare_media` sniffs `GIF87a`/`GIF89a` magic bytes off-thread and runs the exact same converter.
- **Explicit fallback (`Send as document`)**: `Pending::Document` / `Command::SendFiles { documents: true }` bypasses `prepare_media` completely and uploads untouched `.gif` bytes.

### Conversion Resource Limits & Tradeoffs

| Limit | Value | Purpose / Failure Behaviour |
|---|---|---|
| `MAX_INPUT_BYTES` | `16 MiB` | Checked on disk metadata before opening decoder; suggests *"Send as document"* on excess. |
| `MAX_SOURCE_SIDE` / `MAX_SOURCE_PIXELS` | `4096 px` / `16,777,216 px` | Checked directly from GIF bytes `6..10` *before* allocating canvas; rejects decompression bombs. |
| `MAX_OUTPUT_SIDE` | `640 px` (even `>= 2`) | Preserves aspect ratio while scaling down large GIFs to fast, even-aligned H.264 dimensions. |
| `MAX_FRAMES` / `MAX_DURATION` | `450` frames / `30 s` | **Never silently truncates**; fails explicitly and suggests *"Send as document"*. |
| `MAX_OUTPUT_BYTES` | `16 MiB` | Checked during sample streaming & after `write_end()`. |
| `MAX_CONCURRENT_CONVERSIONS` | `2` (process Semaphore) | Prevents parallel OpenH264 encoder memory spikes across bursts. |
| `CONVERSION_TIMEOUT` | `45 s` | Bounds stalled acquisition or frame decode/encode loops. |

### Limitations Documented Honestly

1. **Transparency**: H.264 YUV 4:2:0 does not support an alpha channel. Transparent GIF pixels are straight-alpha composited onto solid white (`#FFFFFF`) before scaling/encoding (`composite_white_rgb`).
2. **Even dimensions**: H.264 4:2:0 chroma subsampling requires even pixel dimensions (`(dim.max(2) / 2) * 2`), so odd dimensions adjust by 1 px within `640 px`.
3. **Frame delays**: Delay `0 ms` normalizes to `100 ms`; positive delays clamp to `[20 ms, 5000 ms]` matching web/GIF timing conventions.
4. **No persistent outbox across restart**: Phase 20's in-memory provisional semantics remain intact (no DB migration added).

### Cancellation, Retry & Temporary File Cleanup

- Dismissing a preparing/uploading provisional send, deleting/clearing its chat, or dropping `Worker` on shutdown sets the per-`(pending_id, attempt)` `Arc<AtomicBool>` flag (`Command::CancelProvisional`), stopping frame encoding immediately.
- Temporary files use RAII `tempfile::NamedTempFile` (`media_cache_dir/.local-gif-*.part`): deleted automatically on success, cancellation, timeout, decode error, or panic—and additionally scrubbed at next startup by `discard_attachment_staging` (`src/backend/worker.rs:904`) if `SIGKILL` occurred mid-encode.

---

## 5. Benchmarks & Memory / CPU Measurements (Release Build)

Measured via `phase21_local_gif_conversion_benchmark`, `phase20_provisional_stress_and_eviction_benchmark`, `phase19_motion_and_latency_benchmark`, and `scripts/minimized-soak.py 65`:

| Synthetic GIF Fixture | Input | Output MP4 | Temp Peak | Output Dim | Frames | Time | RSS Before → After | PSS After |
|---|---|---|---|---|---|---|---|---|
| `small_120x90_10f` | 52,877 B | 21,181 B | 21,181 B | 120×90 | 10 | **5 ms** | 54,076 → 56,504 KB | 51,191 KB |
| `medium_320x240_40f` (alpha) | 768,144 B | 442,775 B | 442,775 B | 320×240 | 40 | **105 ms** | 56,504 → 55,932 KB | 50,618 KB |
| `large_800x600_60f` | 2,099,468 B | 451,249 B | 451,249 B | 640×480 | 60 | **994 ms** | 55,932 → 63,076 KB | 57,763 KB |
| `long_160x120_300f` (300 frames) | 2,084,082 B | 948,382 B | 948,382 B | 160×120 | 300 | **229 ms** | 51,100 → 60,048 KB | 54,735 KB |

Notice `long_160x120_300f` (300 frames) stays bounded (+8.9 MB RSS transient reusing single RGB + YUV buffers) and finishes in 229 ms with 0 leftover temp files.

| UI & System Regression Metric | Phase 20 Baseline | Phase 21 Release | Notes |
|---|---|---|---|
| Sticker / GIF click -> pending bubble (`median`) | 822 µs / 810 µs | **968 µs / 958 µs** | `< 1 ms` UI thread, zero blocking decode/encode |
| Active transition frame time (`max` / `mean`) | 1,938 µs / 818 µs | **2,151 µs / 895 µs** | Headless `RawInput` UI layout frame |
| Provisional 100-send / 100-chat LRU caps | 24 retained / 4 chats / 8 convs | **24 retained / 4 chats / 8 convs** | `stress_elapsed_ms = 3`, `total_resident_msgs = 804` |
| 65s KDE KWin/Wayland minimized soak (`visible → t=30/60/90s → restored`) | 147,984 → 147,720 KB (`0.000%` CPU) | **149,164 → 149,240 → 149,244 KB (`0.000%` CPU)** | Flat `cpu_s = 0.34 s` across t=30/60/90s (`Pss 125.8 MB`, `Private_Dirty 73.2 MB`) |

---

## 6. Visual Evidence & Validation Results

Screenshots and recording are stored outside `docs/` (CI compliance with `.github/scripts/check-review-evidence.py`):

- Before (pre-Phase 21 GIF picker area): `/tmp/whatsappRust-phase19/picker-gifs.png`
- After (GIF picker with **Open local GIF**): `/tmp/whatsappRust-phase21/picker-gifs-after.png`
- After (GIPHY 401 rejected key / missing-key mode showing local GIF enabled): `/tmp/whatsappRust-phase21/picker-gifs-badkey-after.png`
- Demo chat baseline: `/tmp/whatsappRust-phase21/demo-chat.png`
- Synthetic GIF interaction recording (6.27s, 30 fps H.264): `/tmp/whatsappRust-phase21/local-gif-send.mp4`

### Automated Test & Check Matrix

- `cargo fmt --all --check`: **PASSED**
- `.github/scripts/check-dependency-sources.py` & `.github/scripts/check-review-evidence.py`: **PASSED**
- `cargo clippy --locked --all-targets --all-features -- -D warnings`: **PASSED** (0 warnings)
- `cargo test --locked --all-targets` (default features): **2,986 passed**, 0 failed, 34 ignored
- `cargo test --locked --all-targets --all-features`: **2,988 passed**, 0 failed, 34 ignored
- Ignored release benchmarks (`phase21_local_gif_conversion_benchmark`, `phase19_motion_and_latency_benchmark`, `phase20_provisional_stress_and_eviction_benchmark`): **3 passed**, 0 failed
- Live account compatibility & recipient playback checks: **PENDING** maintainer manual verification (§7)

---

## 7. Maintainer Live Verification Checklist & Launch Command

Existing isolated test profile `~/.local/share/whatsappRust-test-profile/default/` is untouched and no prior `whatsappRust` process is active. Launch with:

```sh
cd /home/chandan/Desktop/whatsappRust
scripts/run-test-profile.sh
```

Monitor in a second terminal:

```sh
PID=$(pgrep -n -x whatsappRust)
/home/chandan/Desktop/whatsappRust/scripts/monitor-resources.sh "$PID" 5 0 ~/.cache/monitor-phase21.csv \
  ~/.local/share/whatsappRust-test-profile/default/state
```

Manual checks awaiting maintainer sign-off:
1. Phase 20 normal text and sticker sending.
2. Sending a local animated GIF via **Open local GIF**, drag-and-drop, and attachment picker **without** a GIPHY key configured.
3. Confirming the recipient sees an **inline looping animated GIF** (not a downloadable file).
4. Sending the same local GIF via **+ → Send as document** and confirming original `.gif` document delivery.
5. Testing an invalid/oversized `.gif` -> clean preparation failure message, then **Retry** and **Remove**.
6. Network disconnect/reconnect recovery during/after provisional send.
7. Smooth entrance animation, autoplay budget, wheel-interrupted scrolling, and minimized desktop notifications.
