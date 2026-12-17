# Phase 24C — File Upload Validation and Error Handling Report

- **Branch**: `fix/attachment-size-validation`
- **Implementation commit**: `0f9a021` (branched from `fix/call-transitions-and-wallpaper` at `064972c`)
- **Upstream base**: `1926cd8` (`crmne/zapfast`)
- **Pinned protocol library**: `whatsapp-rust` `8d17998` (`oxidezap/whatsapp-rust`)
- **Scope**: Early centralized 180 MB (`180,000,000` bytes) attachment validation, stricter media limit preservation (`16 MiB` inline GIFs), bounded file reads, and typed non-retryable HTTP `413` / `BAD_FILE_SIZE` handling.

No live WhatsApp account or session database was accessed during validation. Live-account send tests remain **PENDING** maintainer verification.

---

## 1. Root cause

1. **Missing pre-upload file size checks**: Attachment staging (`App::stage_all`), local GIF / sticker queues, image inspection/editing helpers, status uploads, and worker send paths (`Worker::send_files`, `send_sticker`, `send_local_gif`) had no general maximum attachment limit. Selecting a file larger than WhatsApp's CDN limit triggered a full `tokio::fs::read` into memory, AES-256-CBC encryption + PKCS7 padding/MAC buffer allocation (`+26` bytes max overhead), and network upload before WhatsApp CDN returned HTTP `413 Payload Too Large` with `{"debug_info":{"retriable":false,"type":"BAD_FILE_SIZE","message":"File size too large"}}`.
2. **Raw JSON propagation & unsafe retry UI**: `ClientUploadError::Status` formatted `"Upload failed 413 body={...}"` via `.to_string()`, which propagated verbatim through `failure_text()` into user-visible error toasts and `ProvisionalFailed` bubbles. `ProvisionalSend` also treated all failed states uniformly as retryable, offering `Retry` buttons and context-menu items even for permanently rejected payloads.

---

## 2. Validation limits & modified source locations

### 2.1 Centralized limits (`src/upload_limits.rs`)

| Limit Constant / Variant | Value | Applies To | Notes |
|---|---|---|---|
| `MAX_ATTACHMENT_BYTES` / `UploadLimit::Attachment` | `180,000,000` bytes (`180 MB`) | Documents, images, videos, audio, stickers, mixed attachments, status images, sticker-maker inputs | Conservative client cap accounting for server limits and AES-256-CBC padding + MAC overhead (`MAX_ENCRYPTION_OVERHEAD_BYTES = 26`). Files `<= 180,000,000` bytes still remain subject to stricter WhatsApp per-media server limits. |
| `UploadLimit::InlineGif` | `16,777,216` bytes (`16 MiB`, `local_gif::MAX_INPUT_BYTES`) | Non-document inline `.gif` animations | Preserved stricter media-specific limit; > `16 MiB` and `<= 180 MB` `.gif` files are rejected as inline GIFs while still permitted via **Send as document**. Files `> 180 MB` hit the `180 MB` attachment limit regardless. |
| `MAX_ENCRYPTED_ATTACHMENT_BYTES` | `180,000,026` bytes | Post-encryption upload payload guard (`upload_media`) | Rejects oversized encrypted ciphertext before streaming. |

### 2.2 Source locations modified

- [src/upload_limits.rs](file:///home/chandan/Desktop/whatsappRust/src/upload_limits.rs) & [src/lib.rs](file:///home/chandan/Desktop/whatsappRust/src/lib.rs): Centralized limit constants, `UploadLimit`, `UploadLimitRejection`, metadata-only precheck (`validate_existing_file` / `validate_existing_path_limit`), bounded stream readers (`read_file_bounded_async`, `read_file_bounded_sync`, `read_reader_bounded` using `.take(max + 1)`), decimal/MiB formatting, and typed `UploadFailure` classifier (`classify_client_upload_error`, `classify_upload_error_str`) with raw JSON stripping & sanitized `log::warn!` diagnostics.
- [src/util.rs](file:///home/chandan/Desktop/whatsappRust/src/util.rs): Localized error formatters (`format_upload_limit_rejection`, `format_upload_rejections`, `format_server_too_large_error`, `format_upload_failure`) emitting:
  - **File too large**
  - `"The selected file exceeds the 180 MB upload limit."` (or `"The selected file exceeds the 16 MiB inline GIF upload limit."` where stricter limits apply), including selected file size and maximum permitted size without directory paths or raw JSON.
- [src/app.rs](file:///home/chandan/Desktop/whatsappRust/src/app.rs):
  - `App::stage_all`: Early metadata check across Attachment Picker (`Event::Picked`), Drag-and-Drop (`take_drops_and_pastes`), Clipboard Files (`ClipboardPaste::Files`), and `Action::SendFiles`; excludes oversized files before staging or preview decoding while preserving all valid selections in multi-file batches.
  - `App::send_pending`: Revalidates staged files right before dispatch; catches files that grew after selection, keeps still-valid staged items & composer caption/mentions intact, and blocks oversized uploads.
  - `queue_provisional_local_gif` & `queue_provisional_sticker`: Early metadata validation before admitting or queueing provisional bubbles.
  - `Event::ProvisionalFailed` & `App::retry_provisional`: Tracks `retryable: bool` and ignores retry attempts when `!pending.retryable`.
- [src/model.rs](file:///home/chandan/Desktop/whatsappRust/src/model.rs), [src/backend.rs](file:///home/chandan/Desktop/whatsappRust/src/backend.rs), [src/ui/conversation.rs](file:///home/chandan/Desktop/whatsappRust/src/ui/conversation.rs):
  - Added `retryable: bool` to `ProvisionalSend`, `Command::ProvisionalFailed`, and `Event::ProvisionalFailed`.
  - Updated `provisional_failure_actions` and `provisional_menu` to hide `Retry` for non-retryable failures while retaining `Remove` (and hover explanation).
- [src/backend/worker.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker.rs), [src/backend/worker/statuses.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/statuses.rs), [src/backend/worker/stickers.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/stickers.rs), [src/backend/worker/new_group.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/new_group.rs), [src/backend/picture_edit.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/picture_edit.rs), [src/backend/worker/blocking.rs](file:///home/chandan/Desktop/whatsappRust/src/backend/worker/blocking.rs):
  - Revalidates metadata upfront in `send_files`, `send_sticker`, `send_local_gif` (before opening upload progress strips, allocating memory, converting GIFs, or acquiring turns).
  - Enforces bounded reads (`read_file_bounded_async` / `read_file_bounded_sync` / `read_reader_bounded` on GIPHY MP4 fetches), post-JPEG-encoding limits in `send_pasted_image`, encrypted-size ceiling in `upload_media`, and typed `UploadTaskError` propagation marking `413` / `BAD_FILE_SIZE` / local limit errors non-retryable (`retryable: false`) without raw JSON leaks or orphan archive rows.

---

## 3. Error-handling & resource protection behaviour

- Files exceeding `MAX_ATTACHMENT_BYTES` (`180,000,000` bytes) fail immediately via `fs::metadata` without opening, decoding, encrypting, creating temp files, opening upload strips, or writing archive entries.
- Files growing after initial selection are caught either at `send_pending` / backend metadata recheck or mid-stream at `max_bytes + 1` bytes inside `read_file_bounded_async`.
- Mixed multi-file picks/drops keep valid files in the composer strip while identifying each oversized file with its size and applicable limit.
- Server HTTP `413` and structured `BAD_FILE_SIZE` (`"retriable":false`) responses log sanitized diagnostic metadata (`status`, `type`, `retriable`, byte counts — never secrets/raw JSON), never auto-retry, strip raw JSON from all UI messages, hide `Retry` controls on provisional failures, and keep `Remove` available.
- Transient network errors preserve `retryable: true` and normal `Retry` controls.

---

## 4. Validation results

Executed after final code edit (`0f9a021`):

- `cargo fmt --all --check`: **PASSED** (exit `0`)
- `cargo clippy --locked --all-targets --all-features -- -D warnings`: **PASSED** (exit `0`)
- `cargo clippy --locked --all-targets -- -D warnings`: **PASSED** (exit `0`)
- `python3 .github/scripts/check-dependency-sources.py`: **PASSED** (exit `0`)
- `python3 .github/scripts/check-review-evidence.py`: **PASSED** (exit `0`)
- `cargo test --locked --all-targets --all-features`: **3,035 passed, 0 failed, 36 ignored** (`src/lib.rs`: 3,003 passed / 36 ignored; `src/main.rs`: 22 passed; `macos_menu_labels`: 1; `packaging_macos`: 2; `presence`: 2; `translation_sources`: 3; `update_flags`: 2; `aec_replay`: 0)
- Targeted Phase 24C tests (sparse files & mocked HTTP 413 / `BAD_FILE_SIZE`, zero large disk/RAM allocations):
  - `upload_limits::tests::boundary_179_180_and_plus_one_and_200_mb`: **PASSED** (`179,000,000`, `180,000,000`, `180,000,001`, `200,000,000`)
  - `upload_limits::tests::inline_gif_preserves_stricter_16_mib_limit_while_document_allows_up_to_180_mb`: **PASSED**
  - `upload_limits::tests::classifies_413_and_bad_file_size_as_non_retryable_and_strips_raw_json`: **PASSED** (including transient error retryability)
  - `upload_limits::tests::sparse_oversized_file_and_growing_file_are_rejected_without_reading_200mb`: **PASSED**
  - `app::optimistic_motion_tests::attachment_upload_size_boundaries_mixed_growth_and_non_retryable_413`: **PASSED** (179 MB / 180 MB / 180 MB+1 B / 200 MB staging, mixed valid+oversized retention, post-selection growth, non-retryable 413 vs retryable transient timeout)
  - `ui::conversation::tests::non_retryable_provisional_failure_hides_retry_and_keeps_remove`: **PASSED**
  - `backend::worker::receipt_tests::worker_rejects_oversized_and_classifies_413_bad_file_size`: **PASSED**
- Live-account server acceptance/rejection tests (`> 100 MB`–`180 MB` live WhatsApp upload): **PENDING** maintainer live verify.

---

## 5. Exact maintainer launch command

```sh
cd /home/chandan/Desktop/whatsappRust
scripts/run-test-profile.sh
```
