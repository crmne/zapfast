//! Turns a picture, animated GIF/WebP, or video clip into a WhatsApp sticker:
//! a 512x512 WebP under WhatsApp's size limits (100 KB static, 500 KB animated)
//! with the chosen emojis embedded in WhatsApp's EXIF sticker metadata.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use crate::model::{StickerCrop, StickerSourceInspection, StickerSourceKind};

fn ffmpeg_command() -> std::process::Command {
    #[allow(unused_mut)]
    let mut cmd = std::process::Command::new("ffmpeg");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn ffmpeg_format(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" | "mov" | "3gp" | "3gpp" | "quicktime" | "x-m4v" => Some("mov"),
        "webm" | "mkv" | "x-matroska" => Some("matroska"),
        "avi" => Some("avi"),
        _ => None,
    }
}

fn ensure_ffmpeg() -> Result<(), String> {
    static OK: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if OK.get().is_some() {
        return Ok(());
    }
    let ok = ffmpeg_command()
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        let _ = OK.set(());
        Ok(())
    } else {
        Err("ffmpeg is not installed. Install ffmpeg to create video stickers.".to_owned())
    }
}

#[cfg(test)]
fn ffmpeg_available() -> bool {
    ensure_ffmpeg().is_ok()
}

/// Sidecar OGG/Opus path associated with a locally stored audio sticker `.webp`.
pub fn audio_sidecar(webp_path: &Path) -> PathBuf {
    webp_path.with_extension("audio.ogg")
}

/// Estimates an OGG/Opus clip's duration in seconds from the final `OggS` page granule position.
pub fn ogg_opus_duration_secs(bytes: &[u8]) -> u32 {
    let mut max_granule: u64 = 0;
    let mut i = 0usize;
    while i + 14 <= bytes.len() {
        if &bytes[i..i + 4] == b"OggS" {
            let granule = u64::from_le_bytes([
                bytes[i + 6],
                bytes[i + 7],
                bytes[i + 8],
                bytes[i + 9],
                bytes[i + 10],
                bytes[i + 11],
                bytes[i + 12],
                bytes[i + 13],
            ]);
            if granule != u64::MAX && granule > max_granule {
                max_granule = granule;
            }
            i += 4;
        } else {
            i += 1;
        }
    }
    if max_granule == 0 {
        return 3;
    }
    ((max_granule as f64 / 48_000.0).round() as u32).clamp(1, 60)
}

/// WhatsApp's sticker side, in pixels.
pub const SIDE: u32 = 512;
/// WhatsApp rejects still stickers larger than this.
const LIMIT: usize = 100 * 1024;
/// WhatsApp rejects animated stickers larger than 500 KB (512,000 bytes) in mobile packs.
const ANIMATED_LIMIT: usize = 500 * 1024;
/// Target WebP payload size before appending WhatsApp EXIF metadata so the
/// final `.webp` strictly stays under 500 KB on mobile clients.
const ANIMATED_PAYLOAD_BUDGET: usize = 485 * 1024;
/// Extended limit (1 MB) when High Quality mode bypasses the 500 KB mobile pack cap.
const HIGH_QUALITY_ANIMATED_LIMIT: usize = 1024 * 1024;
/// Target WebP payload budget in High Quality mode before EXIF metadata.
const HIGH_QUALITY_PAYLOAD_BUDGET: usize = 990 * 1024;
/// Maximum animated sticker duration in milliseconds.
const MAX_ANIMATED_MS: u64 = 6_000;
/// Maximum frames kept for an animated sticker. The in-app preview decoder
/// (`animation::MAX_FRAMES`) keeps the same number, so exceeding it makes the
/// preview end early while audio continues.
const MAX_ANIMATED_FRAMES: usize = 150;
/// Maximum standard video sticker duration in seconds.
pub const MAX_VIDEO_STICKER_SECS: f32 = 6.0;
/// Maximum video loop duration in seconds for an audio sticker (1 minute).
pub const MAX_AUDIO_STICKER_VIDEO_SECS: f32 = 60.0;
/// Maximum companion audio duration in seconds for an audio sticker (1 minute).
pub const MAX_STICKER_AUDIO_SECS: f32 = 60.0;

/// A picture's size and whether it has any transparent pixel.
pub fn inspect(bytes: &[u8]) -> Result<(u32, u32, bool), String> {
    let picture = image::load_from_memory(bytes)
        .map_err(|error| format!("This picture could not be read: {error}"))?;
    let transparent =
        picture.color().has_alpha() && picture.to_rgba8().pixels().any(|pixel| pixel[3] < 255);
    Ok((picture.width(), picture.height(), transparent))
}

/// Inspects a static image, animated GIF/WebP, or video file and produces a
/// preview image path, dimensions, transparency flag, and optional duration.
pub fn inspect_media(
    source: &Path,
    requested_kind: StickerSourceKind,
    cache_dir: &Path,
) -> Result<StickerSourceInspection, String> {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let is_video = requested_kind == StickerSourceKind::Video
        || matches!(ext.as_str(), "mp4" | "webm" | "mov" | "mkv" | "avi" | "m4v");

    if is_video {
        return inspect_video(source, cache_dir);
    }

    let bytes =
        std::fs::read(source).map_err(|error| format!("Could not read the file: {error}"))?;
    let (width, height, transparent) = inspect(&bytes)?;
    let animated = is_animated_image(&bytes, &ext);
    let kind = if animated {
        StickerSourceKind::Animated
    } else {
        StickerSourceKind::Static
    };
    Ok(StickerSourceInspection {
        source: source.to_path_buf(),
        preview: source.to_path_buf(),
        kind,
        width,
        height,
        transparent,
        duration_secs: None,
        has_audio: false,
    })
}

fn is_animated_image(bytes: &[u8], ext: &str) -> bool {
    if ext == "gif" || bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        use image::AnimationDecoder;
        if let Ok(decoder) = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)) {
            let mut frames = decoder.into_frames();
            let first = frames.next();
            let second = frames.next();
            return first.is_some() && second.is_some();
        }
    }
    if (ext == "webp" || (bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"))
        && let Ok(decoder) = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
    {
        return decoder.has_animation();
    }
    false
}

fn inspect_video(source: &Path, cache_dir: &Path) -> Result<StickerSourceInspection, String> {
    std::fs::create_dir_all(cache_dir).map_err(|error| error.to_string())?;
    let hash = video_cache_hash(source);
    let preview_path = cache_dir.join(format!("video-preview-{hash}.png"));

    if ensure_ffmpeg().is_ok() {
        let (probed_duration, has_audio) = probe_video_info_ffmpeg(source);
        let duration = probed_duration.unwrap_or(6.0).max(0.5);
        if render_video_preview_frame_ffmpeg(source, 0.0, &preview_path).is_ok() {
            let png = std::fs::read(&preview_path).map_err(|error| error.to_string())?;
            let (width, height, _) = inspect(&png)?;
            return Ok(StickerSourceInspection {
                source: source.to_path_buf(),
                preview: preview_path,
                kind: StickerSourceKind::Video,
                width,
                height,
                transparent: false,
                duration_secs: Some(duration),
                has_audio,
            });
        }
    }

    // In-process H.264 MP4 fallback (works on Windows/macOS/Linux without ffmpeg).
    let bytes =
        std::fs::read(source).map_err(|error| format!("Could not read the video: {error}"))?;
    if let Some(poster) = crate::animation::poster(&bytes) {
        let width = poster.width.max(1);
        let height = poster.height.max(1);
        let duration = (poster.seconds as f32).max(1.0);
        if let Some(rgb) = poster.picture {
            rgb.save(&preview_path)
                .map_err(|error| format!("Could not generate video preview: {error}"))?;
            let (pw, ph) = rgb.dimensions();
            return Ok(StickerSourceInspection {
                source: source.to_path_buf(),
                preview: preview_path,
                kind: StickerSourceKind::Video,
                width: pw.max(width),
                height: ph.max(height),
                transparent: false,
                duration_secs: Some(duration),
                has_audio: false,
            });
        }
    }

    Err("Could not open this video. Install ffmpeg or choose an MP4 (H.264) file.".to_owned())
}

fn video_cache_hash(source: &Path) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(source.to_string_lossy().as_bytes());
    if let Ok(meta) = std::fs::metadata(source) {
        h.update(meta.len().to_le_bytes());
        if let Ok(modified) = meta.modified() {
            h.update(format!("{modified:?}").as_bytes());
        }
    }
    let digest = h.finalize();
    digest[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

fn render_video_preview_frame_ffmpeg(
    source: &Path,
    start: f32,
    preview_path: &Path,
) -> Result<(), String> {
    let start = start.max(0.0);
    let (fast, fine) = hybrid_seek_args(start);
    let mut cmd = ffmpeg_command();
    cmd.args([
        "-y",
        "-v",
        "error",
        "-ss",
        &fast,
        "-protocol_whitelist",
        "file",
    ]);
    if let Some(format) = ffmpeg_format(source) {
        cmd.args(["-f", format]);
    }
    cmd.args(["-i"])
        .arg(source)
        .args(["-ss", &fine, "-frames:v", "1", "-f", "image2"])
        .arg(preview_path);
    let status = cmd
        .status()
        .map_err(|error| format!("Error running ffmpeg: {error}"))?;
    if status.success() && preview_path.is_file() {
        Ok(())
    } else {
        Err("Could not render a video preview frame".to_owned())
    }
}

/// Renders a preview frame for a local video at `start` seconds.
pub fn render_video_preview_frame(
    source: &Path,
    start: f32,
    cache_dir: &Path,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(cache_dir).map_err(|error| error.to_string())?;
    let start = start.max(0.0);
    let hash = video_cache_hash(source);
    let start_ms = (start * 1000.0).round() as u64;
    let preview_path = cache_dir.join(format!("video-preview-{hash}-{start_ms}.png"));
    if preview_path.is_file() {
        return Ok(preview_path);
    }
    ensure_ffmpeg()?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_path = cache_dir.join(format!(
        "video-preview-{hash}-{start_ms}.{}.{nonce}.tmp.png",
        std::process::id()
    ));
    let render = render_video_preview_frame_ffmpeg(source, start, &tmp_path);
    match render {
        Ok(()) => {
            if preview_path.is_file() {
                let _ = std::fs::remove_file(&tmp_path);
            } else if let Err(error) = std::fs::rename(&tmp_path, &preview_path) {
                if preview_path.is_file() {
                    let _ = std::fs::remove_file(&tmp_path);
                } else {
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(error.to_string());
                }
            }
            Ok(preview_path)
        }
        Err(error) => {
            let _ = std::fs::remove_file(&tmp_path);
            Err(error)
        }
    }
}

fn probe_video_info_ffmpeg(source: &Path) -> (Option<f32>, bool) {
    let mut cmd = ffmpeg_command();
    cmd.args(["-protocol_whitelist", "file"]);
    if let Some(format) = ffmpeg_format(source) {
        cmd.args(["-f", format]);
    }
    cmd.arg("-i").arg(source);
    let Ok(out) = cmd.output() else {
        return (None, false);
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut duration = None;
    let mut has_audio = false;
    for line in stderr.lines() {
        if duration.is_none()
            && let Some(idx) = line.find("Duration:")
        {
            let rest = line[idx + "Duration:".len()..].trim();
            if let Some(token) = rest.split(',').next().map(str::trim) {
                let parts: Vec<&str> = token.split(':').collect();
                if parts.len() == 3
                    && let (Ok(h), Ok(m), Ok(s)) = (
                        parts[0].parse::<f32>(),
                        parts[1].parse::<f32>(),
                        parts[2].parse::<f32>(),
                    )
                {
                    duration = Some(h * 3600.0 + m * 60.0 + s);
                }
            }
        }
        if line.contains("Stream") && line.contains("#") && line.contains("Audio:") {
            has_audio = true;
        }
    }
    (duration, has_audio)
}

/// Makes a still sticker from image bytes. Without `transparent`, see-through areas become white.
pub fn make(
    bytes: &[u8],
    crop: StickerCrop,
    transparent: bool,
    emojis: &[String],
) -> Result<Vec<u8>, String> {
    make_with_pack(bytes, crop, transparent, "", emojis)
}

/// Makes a still sticker from image bytes with a custom sticker pack name.
pub fn make_with_pack(
    bytes: &[u8],
    crop: StickerCrop,
    transparent: bool,
    pack_name: &str,
    emojis: &[String],
) -> Result<Vec<u8>, String> {
    let picture = image::load_from_memory(bytes)
        .map_err(|error| format!("This picture could not be read: {error}"))?
        .to_rgba8();
    let sticker = crop_and_scale(&picture, crop, transparent);
    let webp = encode(&sticker)?;
    Ok(attach_metadata(&webp, pack_name, emojis, None))
}

type StickerMedia = (Vec<u8>, bool, Option<Vec<u8>>);

/// Creates a static, animated, or video sticker according to `kind`.
/// Returns `(webp_bytes, is_animated, optional_ogg_opus_audio)`.
#[allow(clippy::too_many_arguments)]
pub fn make_media(
    source: &Path,
    kind: StickerSourceKind,
    crop: StickerCrop,
    transparent: bool,
    trim_start: f32,
    trim_duration: f32,
    audio_duration: f32,
    include_audio: bool,
    high_quality: bool,
    pack_name: &str,
    emojis: &[String],
) -> Result<StickerMedia, String> {
    match kind {
        StickerSourceKind::Static => {
            let bytes = std::fs::read(source).map_err(|error| error.to_string())?;
            Ok((
                make_with_pack(&bytes, crop, transparent, pack_name, emojis)?,
                false,
                None,
            ))
        }
        StickerSourceKind::Animated => {
            let bytes = std::fs::read(source).map_err(|error| error.to_string())?;
            let frames = decode_animated_image(&bytes, crop, transparent)?;
            if frames.len() <= 1 {
                return Ok((
                    make_with_pack(&bytes, crop, transparent, pack_name, emojis)?,
                    false,
                    None,
                ));
            }
            let webp = encode_animated_frames(frames)?;
            Ok((attach_metadata(&webp, pack_name, emojis, None), true, None))
        }
        StickerSourceKind::Video => {
            let max_video_secs = if include_audio {
                MAX_AUDIO_STICKER_VIDEO_SECS
            } else {
                MAX_VIDEO_STICKER_SECS
            };
            let (payload_budget, final_limit) = if high_quality {
                (HIGH_QUALITY_PAYLOAD_BUDGET, HIGH_QUALITY_ANIMATED_LIMIT)
            } else {
                (ANIMATED_PAYLOAD_BUDGET, ANIMATED_LIMIT)
            };
            let (webp_res, audio_res) = std::thread::scope(|scope| {
                let audio_handle = include_audio.then(|| {
                    scope.spawn(|| extract_video_audio(source, trim_start, audio_duration))
                });
                let webp_res = make_video_sticker(
                    source,
                    crop,
                    trim_start,
                    trim_duration,
                    max_video_secs,
                    payload_budget,
                );
                let audio_res = match audio_handle {
                    Some(handle) => match handle.join() {
                        Ok(res) => res.map(Some),
                        Err(_) => Err("Audio extraction thread panicked".to_owned()),
                    },
                    None => Ok(None),
                };
                (webp_res, audio_res)
            });
            let webp = webp_res?;
            let audio = audio_res?;
            let sound_sha256 = audio.as_deref().map(audio_sha256_b64);
            let final_webp = attach_metadata(&webp, pack_name, emojis, sound_sha256);
            if final_webp.len() > final_limit {
                let detail = format!(
                    "{} KB (limit {} KB)",
                    final_webp.len().div_ceil(1024),
                    final_limit / 1024
                );
                return Err(format!("Sticker is too large: {error}", error = detail));
            }
            Ok((final_webp, true, audio))
        }
    }
}

fn audio_sha256_b64(audio: &[u8]) -> String {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(audio);
    base64::engine::general_purpose::STANDARD.encode(digest)
}

/// Computes hybrid seek arguments (`fast` before `-i`, `fine` after `-i`) so
/// video and audio streams both start at the exact same millisecond without
/// keyframe snapping drift, while staying fast on long source videos.
fn hybrid_seek_args(start: f32) -> (String, String) {
    let start = start.max(0.0);
    let fast = (start - 2.0).max(0.0);
    let fine = (start - fast).max(0.0);
    (format!("{fast:.3}"), format!("{fine:.3}"))
}

/// Extracts and trims a video's audio track as WhatsApp-compatible OGG/Opus bytes,
/// supporting up to 60 seconds (1 minute) of audio for audio stickers while keeping
/// the same hybrid seek offsets as video encoding for tight A/V sync.
fn extract_video_audio(
    source: &Path,
    trim_start: f32,
    audio_duration: f32,
) -> Result<Vec<u8>, String> {
    ensure_ffmpeg()?;
    let (fast, fine) = hybrid_seek_args(trim_start);
    let duration = audio_duration.clamp(0.5, MAX_STICKER_AUDIO_SECS);
    let bitrate = if duration > 15.0 { "48k" } else { "64k" };
    let mut cmd = ffmpeg_command();
    cmd.args(["-v", "error", "-protocol_whitelist", "file"]);
    if let Some(format) = ffmpeg_format(source) {
        cmd.args(["-f", format]);
    }
    cmd.args(["-ss", &fast, "-i"]).arg(source).args([
        "-ss",
        &fine,
        "-t",
        &format!("{duration:.3}"),
        "-vn",
        "-map",
        "0:a:0",
        "-af",
        "asetpts=PTS-STARTPTS",
        "-c:a",
        "libopus",
        "-b:a",
        bitrate,
        "-ac",
        "1",
        "-ar",
        "48000",
        "-f",
        "ogg",
        "pipe:1",
    ]);
    let output = cmd
        .output()
        .map_err(|error| format!("Failed to extract audio with ffmpeg: {error}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Failed to extract sticker audio: {error}",
            error = err.trim()
        ));
    }
    Ok(output.stdout)
}

/// Deterministic WhatsApp-style uppercase UUID pack ID derived from `pack_name`.
fn pack_id_for_name(pack_name: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"zapfast-pack:");
    h.update(pack_name.as_bytes());
    let d = h.finalize();
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-4{:01X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        d[0],
        d[1],
        d[2],
        d[3],
        d[4],
        d[5],
        d[6] & 0x0f,
        d[7],
        (d[8] & 0x3f) | 0x80,
        d[9],
        d[10],
        d[11],
        d[12],
        d[13],
        d[14],
        d[15],
    )
}

fn attach_metadata(
    webp: &[u8],
    pack_name: &str,
    emojis: &[String],
    sound_sha256: Option<String>,
) -> Vec<u8> {
    let trimmed = pack_name.trim();
    let name = if trimmed.is_empty() {
        "ZapFast"
    } else {
        trimmed
    };
    let info = crate::sticker_meta::StickerInfo {
        pack_id: pack_id_for_name(name),
        pack_name: name.to_owned(),
        publisher: name.to_owned(),
        sound_sha256,
        emojis: emojis.to_vec(),
    };
    crate::sticker_meta::write(webp, &info).unwrap_or_else(|| webp.to_vec())
}

fn crop_and_scale(
    picture: &image::RgbaImage,
    crop: StickerCrop,
    transparent: bool,
) -> image::RgbaImage {
    let crop = crop.clamped(picture.width(), picture.height());
    let square =
        image::imageops::crop_imm(picture, crop.x, crop.y, crop.side, crop.side).to_image();
    let mut sticker =
        image::imageops::resize(&square, SIDE, SIDE, image::imageops::FilterType::Lanczos3);
    if !transparent {
        for pixel in sticker.pixels_mut() {
            let alpha = f32::from(pixel[3]) / 255.0;
            for channel in 0..3 {
                pixel[channel] =
                    (f32::from(pixel[channel]) * alpha + 255.0 * (1.0 - alpha)).round() as u8;
            }
            pixel[3] = 255;
        }
    }
    sticker
}

fn compact_animation_frames(frames: &mut Vec<(image::RgbaImage, u32)>) {
    if frames.len() <= MAX_ANIMATED_FRAMES {
        return;
    }
    let old = std::mem::take(frames);
    let mut merged = Vec::with_capacity(old.len() / 2 + 1);
    let mut it = old.into_iter();
    while let Some((img, delay)) = it.next() {
        if let Some((_, next_delay)) = it.next() {
            merged.push((img, delay.saturating_add(next_delay)));
        } else {
            merged.push((img, delay));
        }
    }
    *frames = merged;
}

fn push_animation_frame(frames: &mut Vec<(image::RgbaImage, u32)>, frame: (image::RgbaImage, u32)) {
    frames.push(frame);
    // Keep the decode buffer bounded while preserving full-duration timing.
    while frames.len() > MAX_ANIMATED_FRAMES {
        compact_animation_frames(frames);
    }
}

/// Decodes frames and delays (in ms) from an animated GIF or animated WebP.
fn decode_animated_image(
    bytes: &[u8],
    crop: StickerCrop,
    transparent: bool,
) -> Result<Vec<(image::RgbaImage, u32)>, String> {
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        use image::AnimationDecoder;
        let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))
            .map_err(|error| format!("Could not decode the GIF: {error}"))?;
        let mut frames = Vec::new();
        let mut elapsed = 0u64;
        for frame in decoder.into_frames() {
            let frame = frame.map_err(|error| format!("Could not read a GIF frame: {error}"))?;
            let (num, den) = frame.delay().numer_denom_ms();
            let delay = num.checked_div(den).unwrap_or(100).max(20);
            push_animation_frame(
                &mut frames,
                (
                    crop_and_scale(&frame.into_buffer(), crop, transparent),
                    delay,
                ),
            );
            elapsed += u64::from(delay);
            if elapsed >= MAX_ANIMATED_MS {
                break;
            }
        }
        return Ok(frames);
    }

    if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let decoder = webp_animation::Decoder::new(bytes)
            .map_err(|error| format!("Could not decode the animated WebP: {error:?}"))?;
        let mut frames = Vec::new();
        let mut last_ts = 0i32;
        let mut elapsed = 0u64;
        for frame in decoder.into_iter() {
            let (w, h) = frame.dimensions();
            let Some(rgba) = image::RgbaImage::from_raw(w, h, frame.data().to_vec()) else {
                continue;
            };
            let ts = frame.timestamp();
            let delay = (ts - last_ts).clamp(20, MAX_ANIMATED_MS as i32) as u32;
            last_ts = ts;
            push_animation_frame(
                &mut frames,
                (crop_and_scale(&rgba, crop, transparent), delay),
            );
            elapsed += u64::from(delay);
            if elapsed >= MAX_ANIMATED_MS {
                break;
            }
        }
        if !frames.is_empty() {
            return Ok(frames);
        }
    }

    let picture = image::load_from_memory(bytes)
        .map_err(|error| format!("Could not read the image: {error}"))?
        .to_rgba8();
    Ok(vec![(crop_and_scale(&picture, crop, transparent), 100)])
}

fn truncate_animation_delays(prepared: &mut Vec<(image::RgbaImage, u32)>) {
    // Preserve each frame's hold, truncating only at the overall duration
    // limit rather than clamping individual holds. Drop a final tail shorter
    // than the minimum frame hold instead of inflating it past the limit.
    let mut elapsed = 0u32;
    let mut kept = 0;
    while kept < prepared.len() && elapsed < MAX_ANIMATED_MS as u32 {
        let remaining = (MAX_ANIMATED_MS as u32).saturating_sub(elapsed);
        let delay = prepared[kept].1.max(20);
        if delay > remaining {
            if remaining >= 20 {
                prepared[kept].1 = remaining;
                kept += 1;
            }
            break;
        }
        prepared[kept].1 = delay;
        elapsed += delay;
        kept += 1;
    }
    prepared.truncate(kept);

    // The in-app preview decoder keeps only MAX_ANIMATED_FRAMES frames. Sample
    // evenly and fold dropped frames' delays into the nearest kept frame so the
    // full clip timing is preserved and preview/audio stay in sync.
    if prepared.len() > MAX_ANIMATED_FRAMES {
        let old_len = prepared.len();
        let mut merged: Vec<(image::RgbaImage, u32)> = Vec::with_capacity(MAX_ANIMATED_FRAMES);
        let mut acc_delay = 0u32;
        let mut current_bucket = usize::MAX;
        for (i, (img, delay)) in prepared.drain(..).enumerate() {
            let bucket = (i * MAX_ANIMATED_FRAMES) / old_len;
            acc_delay = acc_delay.saturating_add(delay);
            if bucket != current_bucket {
                merged.push((img, acc_delay));
                acc_delay = 0;
                current_bucket = bucket;
            } else if let Some(last) = merged.last_mut() {
                last.1 = last.1.saturating_add(acc_delay);
                acc_delay = 0;
            } else {
                merged.push((img, acc_delay));
                acc_delay = 0;
            }
        }
        if acc_delay > 0
            && let Some(last) = merged.last_mut()
        {
            last.1 = last.1.saturating_add(acc_delay);
        }
        *prepared = merged;
    }
}

/// Encodes RGBA frames into a 512x512 animated WebP within WhatsApp's 500 KB limit.
fn encode_animated_frames(mut prepared: Vec<(image::RgbaImage, u32)>) -> Result<Vec<u8>, String> {
    truncate_animation_delays(&mut prepared);

    let mut smallest = Vec::new();
    for (stride, quality) in [
        (1usize, 75.0f32),
        (1, 55.0),
        (2, 48.0),
        (2, 32.0),
        (3, 24.0),
        (3, 15.0),
        (4, 14.0),
        (5, 10.0),
    ] {
        let webp = encode_webp_animation(&prepared, stride, quality)?;
        if webp.len() <= ANIMATED_PAYLOAD_BUDGET {
            return Ok(webp);
        }
        if smallest.is_empty() || webp.len() < smallest.len() {
            smallest = webp;
        }
    }
    if smallest.is_empty() {
        return Err("Could not encode the animated sticker".to_owned());
    }
    if smallest.len() > ANIMATED_PAYLOAD_BUDGET {
        let detail = format!(
            "{} KB (WhatsApp's mobile limit is 500 KB)",
            smallest.len().div_ceil(1024)
        );
        return Err(format!(
            "Animated sticker is too large: {error}",
            error = detail
        ));
    }
    Ok(smallest)
}

fn encode_webp_animation(
    frames: &[(image::RgbaImage, u32)],
    stride: usize,
    quality: f32,
) -> Result<Vec<u8>, String> {
    use webp_animation::prelude::*;
    let mut encoder = Encoder::new_with_options(
        (SIDE, SIDE),
        EncoderOptions {
            encoding_config: Some(EncodingConfig {
                quality,
                encoding_type: EncodingType::Lossy(LossyEncodingConfig::default()),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .map_err(|error| format!("Could not start the animated WebP: {error:?}"))?;

    let mut clock = 0i32;
    let mut idx = 0usize;
    let mut added = 0usize;
    while idx < frames.len() {
        let (img, _) = &frames[idx];
        let mut delay = 0u32;
        for step in 0..stride {
            if let Some((_, d)) = frames.get(idx + step) {
                delay = delay.saturating_add(*d);
            }
        }
        encoder
            .add_frame(img.as_raw(), clock)
            .map_err(|error| format!("Could not add a WebP frame: {error:?}"))?;
        clock = clock.saturating_add(delay.clamp(20, MAX_ANIMATED_MS as u32) as i32);
        added += 1;
        idx += stride.max(1);
    }
    if added == 0 {
        return Err("No frames available for the animated sticker".to_owned());
    }
    let data = encoder
        .finalize(clock)
        .map_err(|error| format!("Could not finish the animated WebP: {error:?}"))?;
    Ok(data.to_vec())
}

/// Runs one FFmpeg animated WebP encode pass, trying GPU hardware decode
/// (`-hwaccel auto`) first when `hwaccel_ok` is true and transparently falling
/// back to CPU decode (marking `hwaccel_ok = false`) if hardware decode fails.
#[allow(clippy::too_many_arguments)]
fn encode_video_webp_pass(
    source: &Path,
    fast: &str,
    fine: &str,
    duration: f32,
    vf: &str,
    _fps: u32,
    quality: u32,
    compression_level: u32,
    hwaccel_ok: &mut bool,
) -> Result<Vec<u8>, String> {
    let attempts: &[bool] = if *hwaccel_ok {
        &[true, false]
    } else {
        &[false]
    };
    let mut last_err = String::new();
    for &use_hwaccel in attempts {
        let dir = tempfile::Builder::new()
            .prefix("zapfast-sticker-")
            .tempdir()
            .map_err(|error| error.to_string())?;
        let tmp_path = dir.path().join("out.webp");
        let mut cmd = ffmpeg_command();
        cmd.args(["-y", "-v", "error"]);
        if use_hwaccel {
            cmd.args(["-hwaccel", "auto"]);
        }
        cmd.args(["-protocol_whitelist", "file"]);
        if let Some(format) = ffmpeg_format(source) {
            cmd.args(["-f", format]);
        }
        cmd.args(["-ss", fast, "-i"])
            .arg(source)
            .args([
                "-ss",
                fine,
                "-t",
                &format!("{duration:.3}"),
                "-vf",
                vf,
                "-vcodec",
                "libwebp",
                "-threads",
                "0",
                "-compression_level",
                &compression_level.to_string(),
                "-loop",
                "0",
                "-preset",
                "default",
                "-an",
                "-q:v",
                &quality.to_string(),
                "-f",
                "webp",
            ])
            .arg(&tmp_path);
        let output = cmd
            .output()
            .map_err(|error| format!("Could not convert video with ffmpeg: {error}"))?;
        let encoded = std::fs::read(&tmp_path).ok();
        let _ = std::fs::remove_file(&tmp_path);
        if output.status.success()
            && let Some(bytes) = encoded.filter(|b| !b.is_empty())
        {
            return Ok(bytes);
        }
        last_err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if use_hwaccel {
            *hwaccel_ok = false;
            log::debug!(
                "sticker_maker: GPU hwaccel decode failed ({last_err}), falling back to CPU"
            );
        }
    }
    Err(format!(
        "Could not convert video: {error}",
        error = last_err
    ))
}

fn make_video_sticker(
    source: &Path,
    crop: StickerCrop,
    trim_start: f32,
    trim_duration: f32,
    max_video_secs: f32,
    payload_budget: usize,
) -> Result<Vec<u8>, String> {
    let start = trim_start.max(0.0);
    let duration = trim_duration.clamp(0.5, max_video_secs);

    if ensure_ffmpeg().is_ok() {
        let (fast, fine) = hybrid_seek_args(start);
        let crop_filter = format!(
            "setpts=PTS-STARTPTS,crop={}:{}:{}:{}",
            crop.side.max(1),
            crop.side.max(1),
            crop.x,
            crop.y
        );
        // Sorted monotonically from highest quality/size to smallest size so binary
        // search finds the best tier under WhatsApp's 500 KB limit in at most 5 passes.
        // Prioritizes smooth motion (10-24 FPS) by reducing internal spatial detail
        // before scaling to WhatsApp's required 512x512 canvas, only dropping below
        // 10 FPS for very long (30-60s) audio-sticker loops.
        // Cap FPS so duration*FPS stays within the preview player's frame limit.
        // Tuple: (fps, quality, internal_side, denoise)
        let max_fps = ((MAX_ANIMATED_FRAMES as f32) / duration).floor().max(1.0) as u32;
        let tiers: Vec<(u32, u32, u32, bool)> = [
            (30u32, 75u32, 512u32, false),
            (30, 55, 512, false),
            (30, 38, 512, false),
            (30, 24, 512, false),
            (24, 24, 512, false),
            (24, 14, 320, true),
            (20, 14, 288, true),
            (18, 12, 256, true),
            (15, 12, 256, true),
            (15, 8, 208, true),
            (15, 5, 160, true),
            (12, 6, 192, true),
            (12, 4, 144, true),
            (10, 4, 144, true),
            (10, 3, 128, true),
            (8, 3, 128, true),
            (6, 3, 128, true),
            (5, 3, 128, true),
            (4, 2, 128, true),
            (3, 2, 128, true),
            (2, 2, 128, true),
            (1, 2, 128, true),
        ]
        .into_iter()
        .map(|(fps, q, side, denoise)| (fps.min(max_fps).max(1), q, side, denoise))
        .collect();

        let mut hwaccel_ok = true;
        let run_tier = |idx: usize, level: u32, hwaccel_ok: &mut bool| -> Result<Vec<u8>, String> {
            let (fps, quality, inner_side, denoise) = tiers[idx];
            let vf = if inner_side < SIDE {
                format!(
                    "{crop_filter},scale={inner_side}:{inner_side}:flags=area,hqdn3d=2:2:3:3,scale={SIDE}:{SIDE}:flags=bilinear,fps={fps}"
                )
            } else if denoise {
                format!("{crop_filter},scale={SIDE}:{SIDE}:flags=lanczos,hqdn3d=2:2:3:3,fps={fps}")
            } else {
                format!("{crop_filter},scale={SIDE}:{SIDE}:flags=lanczos,fps={fps}")
            };
            encode_video_webp_pass(
                source, &fast, &fine, duration, &vf, fps, quality, level, hwaccel_ok,
            )
        };

        let mut smallest = Vec::new();
        let mut best_fit: Option<Vec<u8>> = None;
        let mut lo = 0usize;
        if duration <= 12.0 || payload_budget > ANIMATED_PAYLOAD_BUDGET {
            // Fast path: try the highest-quality tier first.
            let first = run_tier(0, 3, &mut hwaccel_ok)?;
            if first.len() <= payload_budget {
                return Ok(first);
            }
            smallest = first;
            lo = 1;
        }

        let mut hi = tiers.len() - 1;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let bytes = run_tier(mid, 3, &mut hwaccel_ok)?;
            if bytes.len() <= payload_budget {
                best_fit = Some(bytes);
                if mid == lo {
                    break;
                }
                hi = mid - 1;
            } else {
                if smallest.is_empty() || bytes.len() < smallest.len() {
                    smallest = bytes;
                }
                lo = mid + 1;
            }
        }
        if let Some(fit) = best_fit {
            return Ok(fit);
        }

        // Last resort: try the smallest tier with higher libwebp compression.
        let squeezed = run_tier(tiers.len() - 1, 5, &mut hwaccel_ok)?;
        if squeezed.len() <= payload_budget {
            return Ok(squeezed);
        }
        if squeezed.len() < smallest.len() {
            smallest = squeezed;
        }
        let detail = format!(
            "{} KB (limit {} KB). Reduce duration slightly and try again",
            smallest.len().div_ceil(1024),
            payload_budget / 1024
        );
        return Err(format!("Sticker is too large: {error}", error = detail));
    }

    Err("Could not decode this video. Install ffmpeg to create video stickers.".to_owned())
}

/// A lossy still WebP, lowering quality until it fits WhatsApp's limit.
fn encode(sticker: &image::RgbaImage) -> Result<Vec<u8>, String> {
    let mut smallest = Vec::new();
    for quality in [85.0, 70.0, 55.0, 40.0, 25.0] {
        let webp = encode_at(sticker, quality)?;
        if webp.len() <= LIMIT {
            return Ok(webp);
        }
        smallest = webp;
    }
    Ok(smallest)
}

/// One pass of libwebp's simple lossy encoder, which keeps the alpha channel.
fn encode_at(sticker: &image::RgbaImage, quality: f32) -> Result<Vec<u8>, String> {
    let (width, height) = sticker.dimensions();
    let mut output: *mut u8 = std::ptr::null_mut();
    // SAFETY: the buffer holds width * height RGBA pixels with a stride of
    // width * 4, and libwebp allocates `output`, which is copied out and
    // released with WebPFree before returning.
    let bytes = unsafe {
        let size = libwebp_sys::WebPEncodeRGBA(
            sticker.as_raw().as_ptr(),
            width as i32,
            height as i32,
            (width * 4) as i32,
            quality,
            &mut output,
        );
        if output.is_null() {
            return Err("Could not encode the sticker".to_owned());
        }
        let bytes = std::slice::from_raw_parts(output, size).to_vec();
        libwebp_sys::WebPFree(output.cast());
        bytes
    };
    if bytes.is_empty() {
        return Err("Could not encode the sticker".to_owned());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, see_through: bool) -> Vec<u8> {
        use image::ImageEncoder;
        let picture = image::RgbaImage::from_fn(width, height, |x, _| {
            let alpha = if see_through && x < width / 2 { 0 } else { 255 };
            image::Rgba([200, (x % 256) as u8, 40, alpha])
        });
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&picture, width, height, image::ExtendedColorType::Rgba8)
            .expect("encodes");
        bytes
    }

    fn animated_gif(width: u16, height: u16) -> Vec<u8> {
        animated_gif_frames(width, height, 3, 80)
    }

    fn animated_gif_frames(width: u16, height: u16, count: usize, delay_ms: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for step in 0..count {
                let shade = ((step * 17) % 255) as u8;
                let frame_img =
                    image::RgbaImage::from_fn(u32::from(width), u32::from(height), |x, _| {
                        image::Rgba([shade, (x % 255) as u8, 120, 255])
                    });
                let frame = image::Frame::from_parts(
                    frame_img,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(delay_ms, 1),
                );
                encoder.encode_frame(frame).expect("encodes frame");
            }
        }
        bytes
    }

    fn animated_webp_frames(width: u32, height: u32, count: usize, delay_ms: i32) -> Vec<u8> {
        use webp_animation::prelude::*;
        let mut encoder = Encoder::new_with_options(
            (width, height),
            EncoderOptions {
                encoding_config: Some(EncodingConfig {
                    quality: 80.0,
                    encoding_type: EncodingType::Lossy(LossyEncodingConfig::default()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .expect("encoder");
        let mut ts = 0i32;
        for step in 0..count {
            let shade = ((step * 17) % 255) as u8;
            let frame = image::RgbaImage::from_fn(width, height, |x, _| {
                image::Rgba([shade, (x % 255) as u8, 120, 255])
            });
            encoder.add_frame(frame.as_raw(), ts).expect("frame");
            ts += delay_ms;
        }
        encoder.finalize(ts).expect("finalize").to_vec()
    }

    #[test]
    fn a_picture_becomes_a_still_512_pixel_sticker_with_its_emojis() {
        let source = png(800, 600, true);
        assert_eq!(inspect(&source).expect("reads"), (800, 600, true));
        let crop = StickerCrop::centered(800, 600);
        assert_eq!((crop.x, crop.y, crop.side), (100, 0, 600));
        let sticker = make(&source, crop, true, &["🎨".to_owned()]).expect("makes");
        assert!(sticker.len() <= LIMIT);
        let decoder =
            image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&sticker)).expect("webp");
        assert!(!decoder.has_animation(), "a still sticker");
        let picture = image::load_from_memory(&sticker)
            .expect("decodes")
            .to_rgba8();
        assert_eq!(picture.dimensions(), (SIDE, SIDE));
        assert!(
            picture.get_pixel(5, 256)[3] < 16,
            "the see-through half stays"
        );
        assert_eq!(crate::sticker_meta::emojis(&sticker), vec!["🎨"]);
    }

    #[test]
    fn without_transparency_the_background_turns_white() {
        let source = png(64, 64, true);
        let sticker = make(&source, StickerCrop::centered(64, 64), false, &[]).expect("makes");
        let picture = image::load_from_memory(&sticker)
            .expect("decodes")
            .to_rgba8();
        let corner = picture.get_pixel(5, 256);
        assert_eq!(corner[3], 255);
        assert!(corner[0] > 240 && corner[1] > 240 && corner[2] > 240);
        assert!(!inspect(&png(8, 8, false)).expect("reads").2);
    }

    #[test]
    fn an_animated_gif_becomes_a_512_pixel_animated_webp_sticker() {
        let dir = tempfile::tempdir().expect("temp");
        let gif_path = dir.path().join("wave.gif");
        std::fs::write(&gif_path, animated_gif(64, 48)).expect("writes gif");
        let inspected = inspect_media(&gif_path, StickerSourceKind::Animated, dir.path())
            .expect("inspects gif");
        assert_eq!(inspected.kind, StickerSourceKind::Animated);
        assert_eq!((inspected.width, inspected.height), (64, 48));

        let (webp, animated, audio) = make_media(
            &gif_path,
            StickerSourceKind::Animated,
            StickerCrop::centered(64, 48),
            true,
            0.0,
            5.0,
            5.0,
            false,
            false,
            "CustomPack",
            &["🔥".to_owned()],
        )
        .expect("makes animated sticker");
        assert!(animated);
        assert!(audio.is_none());
        assert!(webp.len() <= ANIMATED_LIMIT);
        let decoder =
            image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&webp)).expect("webp");
        assert!(decoder.has_animation());
        assert_eq!(image::ImageDecoder::dimensions(&decoder), (SIDE, SIDE));
        assert_eq!(crate::sticker_meta::emojis(&webp), vec!["🔥"]);
        let meta = crate::sticker_meta::read(&webp).expect("reads custom pack metadata");
        assert_eq!(meta.pack_name, "CustomPack");
        assert_eq!(meta.publisher, "CustomPack");
    }

    #[test]
    fn a_video_clip_becomes_a_512_pixel_animated_webp_sticker() {
        if !ffmpeg_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("temp");
        let mp4_path = dir.path().join("clip.mp4");
        let status = ffmpeg_command()
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1.5:size=160x120:rate=10",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&mp4_path)
            .status()
            .expect("ffmpeg");
        assert!(status.success(), "ffmpeg generated test mp4");

        let inspected =
            inspect_media(&mp4_path, StickerSourceKind::Video, dir.path()).expect("inspects video");
        assert_eq!(inspected.kind, StickerSourceKind::Video);
        assert!(inspected.preview.is_file());
        assert_eq!((inspected.width, inspected.height), (160, 120));
        assert!(inspected.duration_secs.unwrap_or(0.0) >= 1.0);

        let (webp, animated, audio) = make_media(
            &mp4_path,
            StickerSourceKind::Video,
            StickerCrop::centered(160, 120),
            false,
            0.0,
            1.2,
            1.2,
            false,
            false,
            "",
            &["🎬".to_owned()],
        )
        .expect("makes video sticker");
        assert!(animated);
        assert!(audio.is_none());
        assert!(webp.len() <= ANIMATED_LIMIT);
        let decoder =
            image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&webp)).expect("webp");
        assert!(decoder.has_animation());
        assert_eq!(image::ImageDecoder::dimensions(&decoder), (SIDE, SIDE));
        assert_eq!(crate::sticker_meta::emojis(&webp), vec!["🎬"]);
    }

    #[test]
    fn truncation_keeps_animation_within_duration_limit() {
        let frames = vec![
            (image::RgbaImage::new(SIDE, SIDE), 5_990u32),
            (image::RgbaImage::new(SIDE, SIDE), 20u32),
        ];
        let mut prepared = frames;
        truncate_animation_delays(&mut prepared);
        let total: u32 = prepared.iter().map(|(_, d)| *d).sum();
        assert!(total <= MAX_ANIMATED_MS as u32);
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0].1, 5_990);
    }

    #[test]
    fn truncation_samples_long_animations_to_preview_frame_limit() {
        let mut prepared = Vec::new();
        for _ in 0..180 {
            prepared.push((image::RgbaImage::new(SIDE, SIDE), 33u32));
        }
        truncate_animation_delays(&mut prepared);
        let total: u32 = prepared.iter().map(|(_, d)| *d).sum();
        assert!(prepared.len() <= MAX_ANIMATED_FRAMES);
        assert_eq!(total, 180 * 33);
    }

    #[test]
    fn a_300_frame_gif_decodes_and_encodes_within_limits() {
        let bytes = animated_gif_frames(16, 16, 300, 20);
        let crop = StickerCrop::centered(16, 16);
        let frames = decode_animated_image(&bytes, crop, false).expect("decodes");
        let total: u32 = frames.iter().map(|(_, d)| *d).sum();
        assert_eq!(total, 6_000);
        assert!(frames.len() <= MAX_ANIMATED_FRAMES * 2);

        let webp = encode_animated_frames(frames).expect("encodes");
        assert!(webp.len() <= ANIMATED_LIMIT);
        let decoder =
            image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&webp)).expect("webp");
        assert!(decoder.has_animation());
    }

    #[test]
    fn short_delay_webp_frames_keep_motion_until_duration_limit() {
        let bytes = animated_webp_frames(16, 16, 400, 10);
        let crop = StickerCrop::centered(16, 16);
        let frames = decode_animated_image(&bytes, crop, false).expect("decodes");
        let total: u32 = frames.iter().map(|(_, d)| *d).sum();
        assert_eq!(total, 6_000);
        assert!(
            frames.len() > 8,
            "motion should not collapse into a few frames"
        );
        assert!(frames.len() <= MAX_ANIMATED_FRAMES * 2);
    }

    #[test]
    fn video_with_audio_honors_include_audio_choice() {
        if !ffmpeg_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let mp4_path = dir.path().join("clip_with_audio.mp4");
        let status = ffmpeg_command()
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=160x120:d=2:r=10",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&mp4_path)
            .status()
            .expect("ffmpeg");
        assert!(status.success());

        let inspected = inspect_media(&mp4_path, StickerSourceKind::Video, dir.path())
            .expect("inspects video with audio");
        assert!(inspected.has_audio);

        let (webp, animated, audio) = make_media(
            &mp4_path,
            StickerSourceKind::Video,
            StickerCrop::centered(160, 120),
            false,
            0.0,
            1.5,
            1.5,
            true,
            false,
            "AudioPack",
            &[],
        )
        .expect("makes audio sticker");
        assert!(animated);
        assert!(webp.len() <= ANIMATED_LIMIT);
        let audio = audio.expect("audio bytes when include_audio=true");
        assert!(audio.starts_with(b"OggS"));
        assert!(ogg_opus_duration_secs(&audio) >= 1);
        let meta = crate::sticker_meta::read(&webp).expect("reads audio sticker EXIF");
        assert_eq!(meta.pack_name, "AudioPack");
        assert_eq!(meta.publisher, "AudioPack");
        assert_eq!(meta.sound_sha256, Some(audio_sha256_b64(&audio)));

        let (_webp2, _animated2, silent) = make_media(
            &mp4_path,
            StickerSourceKind::Video,
            StickerCrop::centered(160, 120),
            false,
            0.0,
            1.5,
            1.5,
            false,
            false,
            "",
            &[],
        )
        .expect("makes silent video sticker");
        assert!(silent.is_none());
        assert_eq!(
            audio_sidecar(Path::new("/tmp/abc.webp")),
            PathBuf::from("/tmp/abc.audio.ogg")
        );
    }
}
