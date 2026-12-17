//! Centralized attachment upload size limits, bounded reads, and HTTP 413 / `BAD_FILE_SIZE`
//! error classification.
//!
//! No `gettext` calls live in this module so it remains outside `assets/i18n/POTFILES` while
//! localized presentation is handled by helpers in `crate::util`, `crate::app`, and
//! `crate::backend::worker`.

use std::io::Read as _;
use std::path::Path;

use serde::Deserialize;
use tokio::io::AsyncReadExt as _;
use whatsapp_rust::upload::ClientUploadError;

/// Conservative whatsappRust maximum attachment upload size: 180 MB (`180,000,000` bytes).
///
/// Accounts for AES-256-CBC padding + 10-byte HMAC overhead while avoiding large allocations or
/// multi-hundred-megabyte uploads that WhatsApp media servers reject with HTTP 413.
pub const MAX_ATTACHMENT_BYTES: u64 = 180_000_000;

/// Maximum per-upload WhatsApp media cipher overhead: 16-byte PKCS7 padding + 10-byte HMAC.
pub const MAX_ENCRYPTION_OVERHEAD_BYTES: u64 = 26;

/// Maximum encrypted upload blob size corresponding to [`MAX_ATTACHMENT_BYTES`].
pub const MAX_ENCRYPTED_ATTACHMENT_BYTES: u64 =
    MAX_ATTACHMENT_BYTES + MAX_ENCRYPTION_OVERHEAD_BYTES;

/// Applicable upload limit tier for an attachment or media path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadLimit {
    /// General attachment, document, image, video, audio, or sticker file cap (`180 MB`).
    Attachment,
    /// Inline animated GIF conversion cap (`16 MiB`), preserved from `backend::local_gif`.
    InlineGif,
}

impl UploadLimit {
    /// Maximum permitted plaintext input size in bytes.
    pub const fn max_bytes(self) -> u64 {
        match self {
            Self::Attachment => MAX_ATTACHMENT_BYTES,
            Self::InlineGif => crate::backend::local_gif::MAX_INPUT_BYTES,
        }
    }

    /// Maximum permitted encrypted upload size in bytes when applicable.
    pub const fn max_encrypted_bytes(self) -> u64 {
        self.max_bytes() + MAX_ENCRYPTION_OVERHEAD_BYTES
    }

    /// Short display label for the maximum permitted size.
    pub const fn limit_label(self) -> &'static str {
        match self {
            Self::Attachment => "180 MB",
            Self::InlineGif => "16 MiB",
        }
    }
}

/// Structured rejection when a file or buffer exceeds its upload limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadLimitRejection {
    pub limit: UploadLimit,
    pub file_name: Option<String>,
    pub actual_bytes: u64,
    pub max_bytes: u64,
}

impl UploadLimitRejection {
    pub fn formatted_actual(&self) -> String {
        format_size_for_limit(self.actual_bytes, self.limit)
    }

    pub const fn formatted_max(&self) -> &'static str {
        self.limit.limit_label()
    }
}

/// Result of attempting a bounded read of an attachment path or stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadBoundedError {
    TooLarge(UploadLimitRejection),
    Io(String),
}

/// Typed upload failure used to separate non-retryable size rejections from transient failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadFailure {
    LocalTooLarge(UploadLimitRejection),
    ServerTooLarge {
        status: Option<u16>,
        error_type: Option<String>,
        selected_bytes: Option<u64>,
    },
    Other {
        message: String,
        retryable: bool,
    },
}

impl UploadFailure {
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::LocalTooLarge(_) | Self::ServerTooLarge { .. } => false,
            Self::Other { retryable, .. } => *retryable,
        }
    }

    pub const fn is_too_large(&self) -> bool {
        matches!(self, Self::LocalTooLarge(_) | Self::ServerTooLarge { .. })
    }
}

/// Extracts just the filename (never directory paths) for UI display.
pub fn safe_file_name(path: &Path) -> Option<String> {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
}

/// Formats `bytes` using the unit and precision appropriate to `limit`.
pub fn format_size_for_limit(bytes: u64, limit: UploadLimit) -> String {
    let max = limit.max_bytes();
    match limit {
        UploadLimit::Attachment => {
            if bytes < 1_000 {
                format!("{bytes} B")
            } else if bytes < 1_000_000 {
                format!("{:.1} KB", bytes as f64 / 1_000.0)
            } else if bytes > max && bytes - max < 100_000 {
                format!(
                    "{:.1} MB ({} bytes)",
                    bytes as f64 / 1_000_000.0,
                    grouped_u64(bytes)
                )
            } else if bytes.is_multiple_of(1_000_000) {
                format!("{} MB", bytes / 1_000_000)
            } else {
                format!("{:.1} MB", bytes as f64 / 1_000_000.0)
            }
        }
        UploadLimit::InlineGif => {
            if bytes < 1024 {
                format!("{bytes} B")
            } else if bytes < 1024 * 1024 {
                format!("{:.1} KiB", bytes as f64 / 1024.0)
            } else if bytes > max && bytes - max < 102_400 {
                format!(
                    "{:.1} MiB ({} bytes)",
                    bytes as f64 / (1024.0 * 1024.0),
                    grouped_u64(bytes)
                )
            } else if bytes.is_multiple_of(1024 * 1024) {
                format!("{} MiB", bytes / (1024 * 1024))
            } else {
                format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
            }
        }
    }
}

fn grouped_u64(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Validates a plain byte count against `limit`.
pub fn validate_len(
    len: u64,
    file_name: Option<String>,
    limit: UploadLimit,
) -> Result<(), UploadLimitRejection> {
    let max_bytes = limit.max_bytes();
    if len > max_bytes {
        Err(UploadLimitRejection {
            limit,
            file_name,
            actual_bytes: len,
            max_bytes,
        })
    } else {
        Ok(())
    }
}

/// Resolves the active limit rule for a file length & path (`180 MB` cap first, then stricter
/// `16 MiB` inline GIF limit when not sent explicitly as a document).
pub fn validate_file_len(
    len: u64,
    path: &Path,
    documents: bool,
) -> Result<(), UploadLimitRejection> {
    let file_name = safe_file_name(path);
    validate_len(len, file_name.clone(), UploadLimit::Attachment)?;
    if !documents && crate::backend::local_gif::is_gif_path(path) {
        validate_len(len, file_name, UploadLimit::InlineGif)?;
    }
    Ok(())
}

/// Checks `path` via `std::fs::metadata` only (no file open/allocation).
/// Returns `Ok(None)` when metadata is unavailable so synthetic test paths or real open errors
/// flow through existing error handling.
pub fn validate_existing_file(
    path: &Path,
    documents: bool,
) -> Result<Option<u64>, UploadLimitRejection> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(None);
    };
    let len = meta.len();
    validate_file_len(len, path, documents)?;
    Ok(Some(len))
}

/// Checks `path` via `std::fs::metadata` against an explicit `UploadLimit`.
pub fn validate_existing_path_limit(
    path: &Path,
    limit: UploadLimit,
) -> Result<Option<u64>, UploadLimitRejection> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(None);
    };
    let len = meta.len();
    validate_len(len, safe_file_name(path), limit)?;
    Ok(Some(len))
}

/// Computes which `UploadLimit` applies to `path` given `documents`.
pub fn effective_limit_for_path(path: &Path, documents: bool) -> UploadLimit {
    if !documents && crate::backend::local_gif::is_gif_path(path) {
        UploadLimit::InlineGif
    } else {
        UploadLimit::Attachment
    }
}

/// Reads `path` into memory asynchronously only after verifying metadata and enforcing a strict
/// `.take(max + 1)` stream limit so a growing file cannot allocate unbounded memory.
pub async fn read_file_bounded_async(
    path: &Path,
    limit: UploadLimit,
) -> Result<Vec<u8>, ReadBoundedError> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|error| ReadBoundedError::Io(format!("{}: {error}", path.display())))?;
    let file_name = safe_file_name(path);
    validate_len(meta.len(), file_name.clone(), limit).map_err(ReadBoundedError::TooLarge)?;

    let file = tokio::fs::File::open(path)
        .await
        .map_err(|error| ReadBoundedError::Io(format!("{}: {error}", path.display())))?;
    let max_bytes = limit.max_bytes();
    let initial_cap = usize::try_from(meta.len().min(64 * 1024)).unwrap_or(64 * 1024);
    let mut buf = Vec::with_capacity(initial_cap);
    let mut limited = file.take(max_bytes + 1);
    limited
        .read_to_end(&mut buf)
        .await
        .map_err(|error| ReadBoundedError::Io(format!("{}: {error}", path.display())))?;
    if buf.len() as u64 > max_bytes {
        let actual_bytes = meta.len().max(buf.len() as u64);
        drop(buf);
        return Err(ReadBoundedError::TooLarge(UploadLimitRejection {
            limit,
            file_name,
            actual_bytes,
            max_bytes,
        }));
    }
    Ok(buf)
}

/// Synchronous bounded read helper for blocking workers (status media, picture editor, stickers).
pub fn read_file_bounded_sync(
    path: &Path,
    limit: UploadLimit,
) -> Result<Vec<u8>, ReadBoundedError> {
    let meta = std::fs::metadata(path)
        .map_err(|error| ReadBoundedError::Io(format!("{}: {error}", path.display())))?;
    let file_name = safe_file_name(path);
    validate_len(meta.len(), file_name.clone(), limit).map_err(ReadBoundedError::TooLarge)?;

    let file = std::fs::File::open(path)
        .map_err(|error| ReadBoundedError::Io(format!("{}: {error}", path.display())))?;
    read_reader_bounded(file, limit, file_name, Some(meta.len()))
}

/// Reads at most `limit.max_bytes()` from an arbitrary `std::io::Read` source.
pub fn read_reader_bounded<R: std::io::Read>(
    reader: R,
    limit: UploadLimit,
    file_name: Option<String>,
    hint_len: Option<u64>,
) -> Result<Vec<u8>, ReadBoundedError> {
    let max_bytes = limit.max_bytes();
    if let Some(len) = hint_len {
        validate_len(len, file_name.clone(), limit).map_err(ReadBoundedError::TooLarge)?;
    }
    let initial_cap = hint_len
        .and_then(|len| usize::try_from(len.min(64 * 1024)).ok())
        .unwrap_or(8 * 1024);
    let mut buf = Vec::with_capacity(initial_cap);
    reader
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|error| ReadBoundedError::Io(error.to_string()))?;
    if buf.len() as u64 > max_bytes {
        let actual_bytes = hint_len.unwrap_or(0).max(buf.len() as u64);
        drop(buf);
        return Err(ReadBoundedError::TooLarge(UploadLimitRejection {
            limit,
            file_name,
            actual_bytes,
            max_bytes,
        }));
    }
    Ok(buf)
}

#[derive(Deserialize)]
struct ServerDebugEnvelope {
    #[serde(default)]
    debug_info: Option<ServerDebugInfo>,
}

#[derive(Deserialize)]
struct ServerDebugInfo {
    #[serde(default)]
    retriable: Option<bool>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
}

fn parse_debug_info(raw: &str) -> Option<ServerDebugInfo> {
    let start = raw.find('{')?;
    let candidate = &raw[start..];
    serde_json::from_str::<ServerDebugEnvelope>(candidate)
        .ok()
        .and_then(|env| env.debug_info)
}

fn extract_http_status(raw: &str) -> Option<u16> {
    for prefix in [
        "Upload failed ",
        "HTTP status ",
        "HTTP ",
        "status=",
        "status ",
    ] {
        if let Some(at) = raw.find(prefix) {
            let rest = raw[at + prefix.len()..].trim_start();
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(code) = digits.parse::<u16>() {
                return Some(code);
            }
        }
    }
    None
}

fn strip_raw_server_json(raw: &str) -> String {
    if let Some(idx) = raw.find(" body=") {
        return raw[..idx].trim().to_owned();
    }
    if let Some(idx) = raw.find('{') {
        let head = raw[..idx].trim();
        if !head.is_empty() {
            return head.to_owned();
        }
        return "The server rejected the upload.".to_owned();
    }
    raw.to_owned()
}

/// Classifies a `whatsapp_rust::upload::ClientUploadError` into a typed `UploadFailure`
/// and emits sanitized diagnostic logs when the server rejects the payload.
pub fn classify_client_upload_error(
    error: &ClientUploadError,
    selected_bytes: Option<u64>,
) -> UploadFailure {
    let (status_hint, raw) = match error {
        ClientUploadError::Status { context, status } => (Some(status.status), context.as_str()),
        other => (None, &*other.to_string()),
    };
    classify_upload_error_str(raw, status_hint, selected_bytes)
}

/// Classifies a formatted or mocked upload error string (with optional explicit HTTP status)
/// into a typed `UploadFailure`, detecting HTTP 413 and structured `BAD_FILE_SIZE` as
/// permanent non-retryable size rejections.
pub fn classify_upload_error_str(
    raw: &str,
    status_hint: Option<u16>,
    selected_bytes: Option<u64>,
) -> UploadFailure {
    let status = status_hint.or_else(|| extract_http_status(raw));
    let info = parse_debug_info(raw);
    let error_type = info.as_ref().and_then(|d| d.kind.clone());
    let retriable = info.as_ref().and_then(|d| d.retriable);

    let is_size_rejection = status == Some(413)
        || error_type.as_deref() == Some("BAD_FILE_SIZE")
        || raw.contains("\"BAD_FILE_SIZE\"");

    if is_size_rejection {
        log::warn!(
            "[UPLOAD] server rejected upload due to size limit: status={status:?} type={} retriable={} selected_bytes={selected_bytes:?}",
            error_type.as_deref().unwrap_or("http_413"),
            retriable.unwrap_or(false),
        );
        return UploadFailure::ServerTooLarge {
            status,
            error_type: error_type.or_else(|| Some("BAD_FILE_SIZE".to_owned())),
            selected_bytes,
        };
    }

    if retriable == Some(false) {
        log::warn!(
            "[UPLOAD] server marked upload non-retriable: status={status:?} type={error_type:?}"
        );
    }

    UploadFailure::Other {
        message: strip_raw_server_json(raw),
        retryable: retriable.unwrap_or(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn boundary_179_180_and_plus_one_and_200_mb() {
        let p179 = PathBuf::from("clip-179mb.bin");
        let p180 = PathBuf::from("clip-180mb.bin");
        let p180_plus_1 = PathBuf::from("clip-180mb+1.bin");
        let p200 = PathBuf::from("clip-200mb.bin");

        assert_eq!(validate_file_len(179_000_000, &p179, true), Ok(()));
        assert_eq!(validate_file_len(180_000_000, &p180, true), Ok(()));

        let err1 = validate_file_len(180_000_001, &p180_plus_1, true).unwrap_err();
        assert_eq!(err1.limit, UploadLimit::Attachment);
        assert_eq!(err1.actual_bytes, 180_000_001);
        assert_eq!(err1.max_bytes, 180_000_000);
        assert!(err1.formatted_actual().contains("180,000,001"));

        let err200 = validate_file_len(200_000_000, &p200, false).unwrap_err();
        assert_eq!(err200.limit, UploadLimit::Attachment);
        assert_eq!(err200.formatted_actual(), "200 MB");
        assert_eq!(err200.formatted_max(), "180 MB");
    }

    #[test]
    fn inline_gif_preserves_stricter_16_mib_limit_while_document_allows_up_to_180_mb() {
        let gif = PathBuf::from("anim.gif");
        let twenty_mb = 20 * 1024 * 1024;
        // As inline media -> stricter 16 MiB applies.
        let err = validate_file_len(twenty_mb, &gif, false).unwrap_err();
        assert_eq!(err.limit, UploadLimit::InlineGif);
        assert_eq!(err.formatted_max(), "16 MiB");
        assert_eq!(err.formatted_actual(), "20 MiB");

        // As document -> 20 MiB is permitted up to 180 MB.
        assert_eq!(validate_file_len(twenty_mb, &gif, true), Ok(()));

        // At 200 MB even as document -> 180 MB limit applies cleanly rather than 16 MiB.
        let err_doc = validate_file_len(200_000_000, &gif, true).unwrap_err();
        assert_eq!(err_doc.limit, UploadLimit::Attachment);
    }

    #[test]
    fn classifies_413_and_bad_file_size_as_non_retryable_and_strips_raw_json() {
        let raw = r#"Upload failed 413 body={"debug_info":{"retriable":false,"type":"BAD_FILE_SIZE","message":"File size too large"}}"#;
        let classified = classify_upload_error_str(raw, Some(413), Some(179_000_000));
        assert_eq!(
            classified,
            UploadFailure::ServerTooLarge {
                status: Some(413),
                error_type: Some("BAD_FILE_SIZE".to_owned()),
                selected_bytes: Some(179_000_000),
            }
        );
        assert!(!classified.is_retryable());
        assert!(classified.is_too_large());

        // Even without status_hint, raw JSON with BAD_FILE_SIZE is recognized non-retryably.
        let no_hint = classify_upload_error_str(
            r#"{"debug_info":{"retriable":false,"type":"BAD_FILE_SIZE","message":"File size too large"}}"#,
            None,
            None,
        );
        assert!(!no_hint.is_retryable());
        assert!(no_hint.is_too_large());

        // Transient network errors remain retryable.
        let transient = classify_upload_error_str("connection reset by peer", None, None);
        assert!(transient.is_retryable());
        assert!(!transient.is_too_large());

        // Non-413 structured JSON never leaks raw JSON into UI message.
        let other_http = classify_upload_error_str(
            r#"Upload failed 500 body={"debug_info":{"retriable":true,"type":"TEMP"}}"#,
            Some(500),
            None,
        );
        assert!(other_http.is_retryable());
        if let UploadFailure::Other { message, .. } = other_http {
            assert!(!message.contains('{'));
            assert!(!message.contains("debug_info"));
        } else {
            panic!("expected Other variant");
        }
    }

    #[tokio::test]
    async fn sparse_oversized_file_and_growing_file_are_rejected_without_reading_200mb() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("sparse-200mb.bin");
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(200_000_000).unwrap();
        drop(file);

        // Metadata rejection catches 200 MB immediately before reading.
        let err = validate_existing_file(&big, true).unwrap_err();
        assert_eq!(err.actual_bytes, 200_000_000);
        let bounded = read_file_bounded_async(&big, UploadLimit::Attachment)
            .await
            .unwrap_err();
        assert!(matches!(bounded, ReadBoundedError::TooLarge(_)));

        // Exactly 180 MB sparse metadata check succeeds; 180 MB + 1 byte fails.
        let exact = dir.path().join("exact-180mb.bin");
        let file_exact = std::fs::File::create(&exact).unwrap();
        file_exact.set_len(180_000_000).unwrap();
        drop(file_exact);
        assert_eq!(
            validate_existing_file(&exact, true).unwrap(),
            Some(180_000_000)
        );

        let plus_one = dir.path().join("plus-one.bin");
        let file_plus = std::fs::File::create(&plus_one).unwrap();
        file_plus.set_len(180_000_001).unwrap();
        drop(file_plus);
        assert_eq!(
            validate_existing_file(&plus_one, true)
                .unwrap_err()
                .actual_bytes,
            180_000_001
        );
    }
}
