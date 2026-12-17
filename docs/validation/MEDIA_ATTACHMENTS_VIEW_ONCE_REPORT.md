# Phase 24D — Native Photo/Video Attachments and View Once Media Report

## 1. Branch and revision state

| Item | Value |
|---|---|
| Branch | `feature/media-attachments-view-once` (branched from `fix/attachment-size-validation` at `e055578`) |
| Implementation commit | `a14ef99` |
| Upstream base | `1926cd8` |
| Pinned `whatsapp-rust` | `8d17998` |
| Version / embedded revision | `whatsappRust 0.22.1` (`build-revision: a14ef99`) |
| Non-demo release binary | `87,231,168` bytes (`target/release/whatsappRust`) |

## 2. Original attachment classification problem

Three concrete issues caused ambiguous menus, broken video previews, and partial View Once support:

1. **Ambiguous attachment menu & unfiltered picker**: `composer_tools_menu` in `src/ui/conversation.rs` labelled actions `"Send files"`, `"Take photo"`, and `"Send as document"`, and `Command::PickFiles` in `src/backend/worker.rs` opened an unfiltered file chooser titled `"Send to WhatsApp"` regardless of category.
2. **MP4 video preview showing generic document icon**: `src/ui/attachment_preview.rs` matched only `Pending::File(path) if Pending::is_picture_file(path)`, so MP4 files fell through to `Icon::FileText` with only filename and size.
3. **Extension-trusted classification & View Once restricted to photos**: `prepare_media` trusted `mime_guess2` extensions, and `Pending::is_view_once_photo_file` (`src/app.rs`), `mark_view_once_photo` (`src/backend/worker.rs`), `attachment_archive_raw`, and `file_outbound` restricted `view_once` strictly to `Content::Image` / `OnceMedia::Photo`.

## 3. Summary of changes and exact source locations

### Attachment categories & content sniffing
- `src/ui/conversation.rs` (`composer_tools_menu`): Updated menu items cleanly to **Document** (`Action::Attach { documents: true }`), **Photos & videos** (`Action::Attach { documents: false }`), **Camera** (`Action::OpenCamera`), **Location** (`Dialog::SendLocation`), and **Poll** (`Dialog::CreatePoll`), plus updated `view_once_button` tooltip for photos and videos.
- `src/backend/worker.rs` (`Command::PickFiles`): `"Choose a document"` remains unfiltered for arbitrary files; `"Choose photos and videos"` applies an extension filter for `jpg`, `jpeg`, `png`, `webp`, `gif`, `bmp`, `tif`, `tiff`, `mp4`, `m4v`.
- `src/upload_limits.rs` (`SniffedMedia`, `MediaRejectionReason`, `sniff_media_file`, `sniff_media_bytes`): Bounded header + container inspection (`image::guess_format` + `into_dimensions()`, `gif` magic, and `mp4::Mp4Reader::read_header` whitelisting standard MP4 `ftyp` brands `isom`/`iso2`/`mp41`/`mp42`/`avc1`/`M4V `/`M4VH`/`M4VP`/`dash`/`f4v ` while preserving QuickTime `ftypqt  ` `.mov` files as `Document` per `#553`).
- `src/app.rs` (`stage_picked_media`): Validates files chosen via `"Photos & videos"` using `sniff_media_file`, staging valid photos/GIFs/MP4s and surfacing localized errors via `util::format_unsupported_media_error` for non-media or corrupt files; drag-and-drop and clipboard continue consistently.
- `src/backend/worker.rs` (`prepare_media`): Classifies actual media bytes via `sniff_media_bytes(&bytes, mime)` so renamed valid PNG/JPEG/WebP/GIF/MP4 files send accurately, corrupt media errors cleanly instead of silent upload, and non-MP4/unsupported containers stay documents.
- `src/demo.rs` & `src/demo/tour/whats_new.rs`: Updated composer menu row tests and UI tour target `"Poll"`.

### Native video attachment preview
- `src/animation.rs` (`Poster.h264`, `poster_from_reader`, `poster_from_file`): Streams the MP4 header and up to 60 H.264 frames directly from disk without reading whole videos into memory, exposing `h264` playability and the poster frame.
- `src/model.rs` (`Action::ToggleStagedVideo`, `Action::SetPendingDocument`): Adds explicit preview playback toggle and per-item **Send as document** / **Send as photo or video** switching.
- `src/ui/mod.rs` (`pub(crate) mod attachment_preview`) & `src/ui/attachment_preview.rs`:
  - Off-UI-thread `inspect_staged_file` (`attachment-info` thread) extracts video poster, duration (`util::duration`), H.264 playability, and file size (`util::bytes`) while rendering aspect-fit tiles and full preview canvas.
  - Lazy inline Play/Pause toggle delegates to the existing single `app.video` (`video::Player`) using `staged-preview-<id>` without pre-decoding whole files.
  - Header exposes an explicit **Send as document** / **Send as photo or video** switch (`SetPendingDocument`) and displays clear warnings on unsupported/corrupt files or non-H.264 video codecs.
- `src/app.rs` (`staged_video` expansion, `open_chat`, `forget_staged_item_preview`): Keeps preview sizing responsive (`video.set_expanded`), stops any active staged video when switching chats, and handles preview teardown on send/remove/clear.

### Protocol-level View Once support & privacy controls
- **Verified protocol support (`whatsapp-rust` `8d17998`)**: In `wacore/src/send/classify.rs:253-282` and `src/send/mod.rs:9062`, WhatsApp natively supports `image.view_once = Some(true)` and `video.view_once = Some(true)` on inner `ImageMessage` / `VideoMessage` without requiring an outer `view_once_message_v2` wrapper, preserving captions, quotes, mentions, and ephemeral settings while emitting `<meta view_once="true"/>`.
- `src/app.rs` (`pending_supports_view_once`, `Pending::is_view_once_media_file`): Enables View Once for a single eligible photo (`JPEG`/`PNG`/`WebP`, Camera `Pending::Picture`) or valid `MP4` video; disables it for documents, GIFs, audio, `BMP`/`TIFF`, corrupt files, and multi-item batches. Switching to/from Document (`SetPendingDocument`), clearing (`ClearPending`), removing the last item (`RemovePending`), or sending (`SendPending`) resets `pending_view_once` cleanly. Refused view-once recovery (`restore_attachments`) preserves refusal invariants without falling back to normal media.
- `src/backend/worker.rs` (`send_files`, `mark_view_once`, `attachment_archive_raw`, `file_outbound`):
  - Enforces single-item & `is_view_once_media_file` guard plus `validate_existing_file` metadata size check before sniffing or upload.
  - Extends `mark_view_once` and `file_outbound` to `Content::Video { gif: false, note: false, .. }` -> `OnceMedia::Video`, while keeping GIFs and Documents rejected.
  - `attachment_archive_raw` clears `jpeg_thumbnail` from both `image_message` and `video_message` when `is_view_once()`.
  - Archived outgoing row stores `Content::PhoneOnly { view_once: true, live_location: false, once: Some(Photo | Video) }` with `thumbnail: None` and `media.path: None` (no local media copy written; no download, forward, export, or replay controls exposed).
  - After View Once upload finishes, app-created temporary cropped files under `media_cache/edited/` are removed (`send_files`); user source files are never modified or deleted.
  - On send completion (`Action::SendPending`), `forget_staged_item_preview` clears staged `attachment_preview` poster textures/metadata, clears `image_cache` URI on View Once sends, and stops any active `staged-preview-*` video player.
  - Honest limitation: software cannot physically prevent OS/compositor screenshots or overwrite freed CoW/SSD blocks.

## 4. Supported vs unsupported matrix and upload limits

| Flow | Supported formats | Rejected / fallback behavior | Upload cap |
|---|---|---|---|
| **Document** | Any file type (bytes/name preserved) | Oversized > `180,000,000` B rejected early with readable size error | `180,000,000` B (`180 MB`) |
| **Photos & videos / Drop / Paste** | `JPEG`, `PNG`, `WebP`, `BMP`, `TIFF` (→ JPEG), `GIF` (→ inline MP4), H.264 `MP4`/`M4V` | Corrupt media rejected with clear error; `.mov`/`.mkv`/`.webm` stay `Document`; WAV/FLAC stay `Document` | `180,000,000` B (`16 MiB` inline GIF) |
| **View Once** | Single `JPEG`, `PNG`, `WebP`, Camera photo, or `MP4` video | Documents, GIFs, audio, `BMP`/`TIFF`, corrupt files, batches refused without normal-media fallback | `180,000,000` B (HTTP `413` / `BAD_FILE_SIZE` non-retryable) |

## 5. Sanitized UI verification captures

Captured in headless `--demo` mode to the conversation artifact directory (kept outside `docs/` per `.github/scripts/check-review-evidence.py`):

- Attachment menu categories (`Document`, `Photos & videos`, `Camera`, `Location`, `Poll`): `/home/chandan/.gemini/antigravity-cli/brain/6315b6fa-a5f6-4740-b6f8-75a883a7a71b/phase24d-attachment-menu.png`
- View Once active preview banner (`① View once: recipient can open once on phone; not kept in chat history.`), `Send as document` action button, and circled-`1` caption toggle: `/home/chandan/.gemini/antigravity-cli/brain/6315b6fa-a5f6-4740-b6f8-75a883a7a71b/phase24d-view-once-preview.png`

## 6. Automated validation results

| Check | Command | Outcome | Notes |
|---|---|---|---|
| Formatting | `cargo fmt --all --check` | Passed | Exit 0 |
| Clippy (all features) | `cargo clippy --locked --all-targets --all-features -- -D warnings` | Passed | 0 warnings |
| Clippy (default) | `cargo clippy --locked --all-targets -- -D warnings` | Passed | 0 warnings |
| Policy checks | `python3 .github/scripts/check-dependency-sources.py && python3 .github/scripts/check-review-evidence.py` | Passed | Exit 0 |
| Phase 24D targeted tests | `sniff_media_validates_content_rejects_corrupt_and_keeps_quicktime_document`, `outgoing_view_once_videos_preserve_wire_metadata_and_caption_without_local_cache`, `oversized_view_once_video_is_rejected_without_normal_media_fallback`, `phase24d_video_preview_sniffing_document_toggle_view_once_and_cleanup`, `view_once_toggle_shows_for_video_and_hides_for_documents_gifs_audio_batches_and_edits`, `the_plus_menu_sends_files_takes_a_photo_or_creates_a_poll_and_closes` | Passed | All green |
| Full suite (`--all-features`) | `cargo test --locked --all-targets --all-features` | Passed | **3,039 passed, 0 failed, 36 ignored** (`lib`: 3,007, `main`: 22, integration: 10) |
| Full suite (default) | `cargo test --locked --all-targets` | Passed | **3,037 passed, 0 failed, 36 ignored** (`lib`: 3,007, `main`: 20, integration: 10) |
| Release build (non-demo) | `cargo build --release --locked` | Passed | `87,231,168` bytes, `build-revision: a14ef99` |

(36 ignored tests are existing `#[ignore]` hardware/benchmark/manual-file probes untouched in Phase 24D.)

## 7. Manual maintainer verification checklist (**PENDING** live confirmation)

All live WhatsApp network and official-client recipient checks remain **PENDING** maintainer confirmation:

1. Open the `+` attachment menu and confirm crisp labels: **Document**, **Photos & videos**, **Camera**, **Location**, **Poll**.
2. Pick a real **MP4 video** (~2.5 MB) via **Photos & videos**; verify the poster frame, duration, file size, and Play/Pause preview work cleanly without falling back to a generic document icon.
3. Toggle **Send as document** on an MP4 and verify the recipient receives the original MP4 as a document; toggle **Send as photo or video** and send normally to verify inline video playback.
4. Send a **Photo**, a **Camera-captured photo**, and an **MP4 Video** with **View Once (`①`)** enabled (with caption):
   - Confirm View Once toggle resets after sending.
   - Confirm local transcript renders only the View Once placeholder with no save/download/forward/replay controls.
   - Confirm on an official phone WhatsApp client that both View Once photo and View Once video open once on the recipient phone and show caption intact.
5. Verify mixed batches or corrupt files picked in **Photos & videos**, oversized (`> 180 MB`) View Once media, and offline View Once refusals keep View Once intact cleanly without falling back to normal media.
6. Verify local GIFs, stickers, text messages, and Phase 24C `File too large` checks remain unaffected.

## 8. Launch command for maintainer verification

```sh
cd /home/chandan/Desktop/whatsappRust
scripts/run-test-profile.sh
```
