//! Optional `ffmpeg` conversion of non-MP4 videos to WhatsApp-playable MP4.
//!
//! WhatsApp delivers inline video messages only as MP4 and drops other
//! containers without notifying either side (#553). Native screen recorders on
//! macOS write QuickTime `.mov` files and Linux recorders often write `.mkv`
//! or `.webm`. When `ffmpeg` is available on `PATH` with an H.264 encoder,
//! those attachments are transcoded to H.264 (`yuv420p`) + AAC MP4 with
//! `+faststart` before upload. When `ffmpeg` is absent or conversion fails,
//! the caller falls back to sending the original file as a document.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::model::{ATTACHMENT_DOWNLOAD_LIMIT, UploadGate};

/// Maximum converted MP4 size sent as a video message. Larger clips fall back
/// to sending the original file as a document, matching the 64 MiB limit used
/// across attachments.
const MAX_CONVERTED_BYTES: u64 = ATTACHMENT_DOWNLOAD_LIMIT;
/// Headroom above [`MAX_CONVERTED_BYTES`] before aborting a running `ffmpeg`
/// process early so oversized conversions do not fill disk.
const ABORT_OUTPUT_BYTES: u64 = MAX_CONVERTED_BYTES + 4 * 1024 * 1024;
/// Upper bound on a single conversion so a malformed input cannot stall a task.
const CONVERT_TIMEOUT: Duration = Duration::from_secs(300);
/// Poll interval while waiting for `ffmpeg`, checking cancellation and timeout.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Result of attempting to convert an outgoing non-MP4 video.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// Converted MP4 bytes ready to upload as `video/mp4`.
    Converted(Vec<u8>),
    /// Conversion was unavailable or failed; send the original file as a document.
    Fallback,
    /// The reader cancelled the upload while converting; do not send anything.
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum H264Encoder {
    Libx264,
    Libopenh264,
}

impl H264Encoder {
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Libx264 => &[
                "-c:v",
                "libx264",
                "-profile:v",
                "main",
                "-preset",
                "fast",
                "-crf",
                "23",
                "-pix_fmt",
                "yuv420p",
            ],
            Self::Libopenh264 => &["-c:v", "libopenh264", "-pix_fmt", "yuv420p"],
        }
    }
}

/// Kills and reaps a spawned `ffmpeg` child on every exit path, including
/// cancellation, timeout, and early returns (#132).
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let Some(child) = self.0.as_mut() else {
            return Ok(None);
        };
        let status = child.try_wait()?;
        if status.is_some() {
            self.0 = None;
        }
        Ok(status)
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

/// The pinned `ffmpeg` demuxer for a non-MP4 video container, or `None` when
/// the file is already MP4 or not a supported convertible video container.
///
/// Pinning the demuxer alongside `-protocol_whitelist file` prevents `ffmpeg`
/// from probing disguised playlists (such as `.m3u8` or `.sdp`) or reaching
/// the network outside ZapFast's proxy.
pub(super) fn demuxer_for(path: &Path, mime: &str) -> Option<&'static str> {
    if super::whatsapp_video_mime(mime) {
        return None;
    }
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "mov" | "m4v" | "3gp" | "3gpp" => Some("mov"),
        "mkv" | "webm" => Some("matroska"),
        "avi" => Some("avi"),
        "wmv" => Some("asf"),
        _ => None,
    }
}

/// Rewrites a converted attachment's file name to `.mp4` so the local media
/// cache stores the converted bytes under the matching extension.
pub(super) fn mp4_file_name(file_name: Option<&str>) -> Option<String> {
    let name = file_name?;
    let stem = match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    };
    Some(format!("{stem}.mp4"))
}

/// Guards a relative path starting with `-`, or carrying `:` before any path
/// separator (such as `12:30.mov`), against being parsed by `ffmpeg` as a flag
/// or protocol scheme.
fn safe_input_path(path: &Path) -> PathBuf {
    if path.is_relative()
        && let Some(text) = path.to_str()
    {
        let leading_dash = text.starts_with('-');
        let colon_before_sep = text
            .find(':')
            .is_some_and(|colon| !text[..colon].contains(['/', '\\']));
        if leading_dash || colon_before_sep {
            return Path::new(".").join(path);
        }
    }
    path.to_path_buf()
}

/// Hides the console window when spawning `ffmpeg` on Windows.
fn configure_command(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Detects the H.264 encoder offered by `ffmpeg` on `PATH`, once per run.
fn available_encoder() -> Option<H264Encoder> {
    static ENCODER: OnceLock<Option<H264Encoder>> = OnceLock::new();
    *ENCODER.get_or_init(|| detect_encoder(OsStr::new("ffmpeg")))
}

fn detect_encoder(ffmpeg_bin: &OsStr) -> Option<H264Encoder> {
    let mut command = Command::new(ffmpeg_bin);
    configure_command(&mut command);
    let output = command
        .args(["-hide_banner", "-v", "error", "-encoders"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let list = String::from_utf8_lossy(&output.stdout);
    parse_encoder(&list)
}

fn parse_encoder(list: &str) -> Option<H264Encoder> {
    let has = |name: &str| {
        list.lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .any(|encoder| encoder == name)
    };
    if has("libx264") {
        Some(H264Encoder::Libx264)
    } else if has("libopenh264") {
        Some(H264Encoder::Libopenh264)
    } else {
        None
    }
}

/// Converts `path` (with pinned `demuxer`) to an H.264 + AAC MP4 in a temporary
/// directory, respecting upload cancellation and a bounded timeout.
pub(super) fn convert_to_mp4(path: &Path, demuxer: &str, gate: &UploadGate) -> Outcome {
    if gate.is_cancelled() {
        return Outcome::Cancelled;
    }
    let Some(encoder) = available_encoder() else {
        return Outcome::Fallback;
    };
    convert_with(
        OsStr::new("ffmpeg"),
        encoder,
        path,
        demuxer,
        gate,
        CONVERT_TIMEOUT,
    )
}

fn convert_with(
    ffmpeg_bin: &OsStr,
    encoder: H264Encoder,
    path: &Path,
    demuxer: &str,
    gate: &UploadGate,
    timeout: Duration,
) -> Outcome {
    if gate.is_cancelled() {
        return Outcome::Cancelled;
    }
    let Ok(dir) = tempfile::tempdir() else {
        return Outcome::Fallback;
    };
    let output = dir.path().join("video.mp4");
    let input = safe_input_path(path);

    let mut command = Command::new(ffmpeg_bin);
    configure_command(&mut command);
    command
        .args([
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-protocol_whitelist",
            "file",
            "-f",
            demuxer,
            "-i",
        ])
        .arg(&input)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-sn",
            "-dn",
            // macOS region screen recordings often have odd dimensions, which
            // H.264 yuv420p rejects unless truncated to even pixels.
            "-vf",
            "scale=trunc(iw/2)*2:trunc(ih/2)*2",
        ])
        .args(encoder.args())
        .args([
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-ac",
            "2",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(&output)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let Ok(child) = command.spawn() else {
        return Outcome::Fallback;
    };
    let mut guard = ChildGuard::new(child);
    let started = Instant::now();

    let status = loop {
        if gate.is_cancelled() {
            guard.kill_and_reap();
            return Outcome::Cancelled;
        }
        if started.elapsed() >= timeout {
            guard.kill_and_reap();
            return Outcome::Fallback;
        }
        if std::fs::metadata(&output)
            .ok()
            .is_some_and(|meta| meta.len() > ABORT_OUTPUT_BYTES)
        {
            guard.kill_and_reap();
            return Outcome::Fallback;
        }
        match guard.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(_) => {
                guard.kill_and_reap();
                return Outcome::Fallback;
            }
        }
    };

    if gate.is_cancelled() {
        return Outcome::Cancelled;
    }
    if !status.success() {
        return Outcome::Fallback;
    }
    let Ok(meta) = std::fs::metadata(&output) else {
        return Outcome::Fallback;
    };
    if meta.len() == 0 || meta.len() > MAX_CONVERTED_BYTES {
        return Outcome::Fallback;
    }
    let Ok(bytes) = std::fs::read(&output) else {
        return Outcome::Fallback;
    };
    // Verify the converted MP4 is readable by ZapFast's own poster/player
    // path before uploading it as a video message.
    if crate::animation::poster(&bytes).is_none() {
        return Outcome::Fallback;
    }
    Outcome::Converted(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demuxer_matches_convertible_video_containers_and_excludes_mp4_and_playlists() {
        let check = |name: &str| {
            let path = Path::new(name);
            let mime = mime_guess2::from_path(path)
                .first_or_octet_stream()
                .to_string();
            demuxer_for(path, &mime)
        };
        assert_eq!(check("recording.mov"), Some("mov"));
        assert_eq!(check("RECORDING.MOV"), Some("mov"));
        assert_eq!(check("clip.m4v"), Some("mov"));
        assert_eq!(check("clip.3gp"), Some("mov"));
        assert_eq!(check("clip.3gpp"), Some("mov"));
        assert_eq!(check("clip.mkv"), Some("matroska"));
        assert_eq!(check("clip.webm"), Some("matroska"));
        assert_eq!(check("clip.avi"), Some("avi"));
        assert_eq!(check("clip.wmv"), Some("asf"));

        // Already MP4, non-videos, and playlist/network formats must not be converted.
        for excluded in [
            "clip.mp4",
            "CLIP.MP4",
            "stream.m3u8",
            "session.sdp",
            "photo.png",
            "notes.pdf",
            "no-extension",
        ] {
            assert_eq!(check(excluded), None, "{excluded}");
        }
    }

    #[test]
    fn mp4_file_name_rewrites_extension_for_cached_converted_videos() {
        assert_eq!(
            mp4_file_name(Some("Screen Recording 2026-12-15.mov")),
            Some("Screen Recording 2026-12-15.mp4".to_owned())
        );
        assert_eq!(
            mp4_file_name(Some("archive.v1.mkv")),
            Some("archive.v1.mp4".to_owned())
        );
        assert_eq!(mp4_file_name(Some("clip")), Some("clip.mp4".to_owned()));
        assert_eq!(mp4_file_name(Some(".mov")), Some(".mov.mp4".to_owned()));
        assert_eq!(mp4_file_name(None), None);
    }

    #[test]
    fn safe_input_path_prefixes_relative_leading_dash_and_colon_names() {
        assert_eq!(
            safe_input_path(Path::new("-evil.mov")),
            PathBuf::from("./-evil.mov")
        );
        assert_eq!(
            safe_input_path(Path::new("12:30.mov")),
            PathBuf::from("./12:30.mov")
        );
        assert_eq!(
            safe_input_path(Path::new("normal.mov")),
            PathBuf::from("normal.mov")
        );
        assert_eq!(
            safe_input_path(Path::new("dir/12:30.mov")),
            PathBuf::from("dir/12:30.mov")
        );
        assert_eq!(
            safe_input_path(Path::new("/abs/-dash.mov")),
            PathBuf::from("/abs/-dash.mov")
        );
    }

    #[test]
    fn parse_encoder_prefers_libx264_and_falls_back_to_libopenh264() {
        let both = " V....D libx264  H.264\n V..... libopenh264  OpenH264\n";
        assert_eq!(parse_encoder(both), Some(H264Encoder::Libx264));

        let openh264_only = " V..... libopenh264  OpenH264\n";
        assert_eq!(parse_encoder(openh264_only), Some(H264Encoder::Libopenh264));

        let none = " V..... mpeg4  MPEG-4\n";
        assert_eq!(parse_encoder(none), None);
    }

    #[test]
    fn cancelled_upload_returns_cancelled_without_spawning_ffmpeg() {
        let gate = UploadGate::default();
        gate.cancel();
        let outcome = convert_with(
            OsStr::new("zapfast-nonexistent-ffmpeg"),
            H264Encoder::Libx264,
            Path::new("recording.mov"),
            "mov",
            &gate,
            CONVERT_TIMEOUT,
        );
        assert_eq!(outcome, Outcome::Cancelled);
    }

    #[test]
    fn missing_ffmpeg_binary_falls_back_to_document() {
        let gate = UploadGate::default();
        let outcome = convert_with(
            OsStr::new("zapfast-nonexistent-ffmpeg"),
            H264Encoder::Libx264,
            Path::new("recording.mov"),
            "mov",
            &gate,
            CONVERT_TIMEOUT,
        );
        assert_eq!(outcome, Outcome::Fallback);
    }

    #[test]
    fn disguised_non_video_file_falls_back_to_document() {
        let Some(encoder) = available_encoder() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("playlist.mov");
        std::fs::write(&fake, b"#EXTM3U\nhttps://example.invalid/stream.ts\n").unwrap();
        let gate = UploadGate::default();
        let outcome = convert_with(
            OsStr::new("ffmpeg"),
            encoder,
            &fake,
            "mov",
            &gate,
            CONVERT_TIMEOUT,
        );
        assert_eq!(outcome, Outcome::Fallback);
    }

    #[test]
    fn odd_sized_silent_mov_converts_to_playable_mp4_with_poster() {
        let Some(encoder) = available_encoder() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mov = dir.path().join("screen-recording.mov");
        let made = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1:size=65x49:rate=10",
                "-c:v",
                "mpeg4",
                "-f",
                "mov",
            ])
            .arg(&mov)
            .status()
            .is_ok_and(|status| status.success());
        if !made {
            return;
        }
        let gate = UploadGate::default();
        let Outcome::Converted(bytes) = convert_with(
            OsStr::new("ffmpeg"),
            encoder,
            &mov,
            "mov",
            &gate,
            CONVERT_TIMEOUT,
        ) else {
            panic!("expected odd-sized silent .mov to convert to MP4");
        };
        let poster = crate::animation::poster(&bytes).expect("converted MP4 yields a poster");
        assert_eq!((poster.width, poster.height), (64, 48));
        assert!(poster.picture.is_some(), "H.264 decodes in-process");
    }

    #[test]
    fn mov_with_audio_and_mkv_convert_to_playable_mp4() {
        let Some(encoder) = available_encoder() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("clip.mov", "mov", "mov"),
            ("clip.mkv", "matroska", "matroska"),
        ];
        for (name, out_fmt, demuxer) in cases {
            let input = dir.path().join(name);
            let made = Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=1:size=64x48:rate=10",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1",
                    "-c:v",
                    "mpeg4",
                    "-c:a",
                    "aac",
                    "-f",
                    out_fmt,
                ])
                .arg(&input)
                .status()
                .is_ok_and(|status| status.success());
            if !made {
                return;
            }
            let gate = UploadGate::default();
            let Outcome::Converted(bytes) = convert_with(
                OsStr::new("ffmpeg"),
                encoder,
                &input,
                demuxer,
                &gate,
                CONVERT_TIMEOUT,
            ) else {
                panic!("expected {name} to convert to MP4");
            };
            let size = bytes.len() as u64;
            let mp4 = mp4::Mp4Reader::read_header(std::io::Cursor::new(&bytes), size)
                .expect("valid MP4 container");
            assert!(
                mp4.tracks()
                    .values()
                    .any(|t| t.media_type().ok() == Some(mp4::MediaType::H264)),
                "{name}: expected H.264 video track"
            );
            assert!(
                mp4.tracks()
                    .values()
                    .any(|t| t.media_type().ok() == Some(mp4::MediaType::AAC)),
                "{name}: expected AAC audio track"
            );
        }
    }
}
