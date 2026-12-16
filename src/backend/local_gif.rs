//! Streaming local GIF validation and H.264/MP4 conversion for WhatsApp
//! inline animated GIF playback (`VideoMessage { gif_playback: true }`).
//!
//! Avoids loading an entire decoded GIF into memory: decodes one canvas frame
//! at a time via `image::codecs::gif::GifDecoder`, combines white-background
//! alpha compositing with bilinear downscaling directly into a single output-sized
//! RGB buffer (avoiding any full-resolution intermediate RGB allocation), converts
//! into one reusable planar YUV 4:2:0 buffer for OpenH264 Constrained Baseline
//! encoding, and streams AVCC samples into an MP4 temp file via `mp4::Mp4Writer`.
//! Concurrent conversions are admitted against a memory-weighted permit pool so
//! normal GIFs convert in parallel while huge canvases serialize cleanly.

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mp4::{AvcConfig, Mp4Config, Mp4Sample, Mp4Writer, TrackConfig};
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode,
};
use openh264::formats::{RgbSliceU8, YUVBuffer};
use tokio::sync::Semaphore;

/// Maximum raw `.gif` input size converted to inline MP4 (16 MiB). Larger GIFs
/// remain sendable untouched through "Send as document".
pub(crate) const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum accepted GIF canvas width or height in pixels before conversion.
pub(crate) const MAX_SOURCE_SIDE: u32 = 4096;
/// Maximum accepted GIF pixel area (`width * height`) to guard against bombs.
pub(crate) const MAX_SOURCE_PIXELS: u64 = 16_777_216;
/// Output bounding box side for WhatsApp-compatible inline MP4 GIFs (even).
pub(crate) const MAX_OUTPUT_SIDE: u32 = 640;
/// Maximum frame count encoded per inline GIF. Never silently truncates.
pub(crate) const MAX_FRAMES: usize = 450;
/// Maximum total duration encoded per inline GIF. Never silently truncates.
pub(crate) const MAX_DURATION: Duration = Duration::from_secs(30);
/// Maximum produced MP4 payload size (16 MiB).
pub(crate) const MAX_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;
/// Memory-weighted admission budget (in MiB of estimated decoder working set)
/// across concurrent local GIF conversions.
///
/// A typical <=640 px GIF estimates at 1–5 MiB and runs concurrently (subject to
/// [`MAX_CONCURRENT_CONVERSIONS`] slots), whereas a worst-case 4096x4096 canvas
/// (~192 MiB decoder working set) claims the full budget so only one large
/// conversion decodes at a time.
pub(crate) const MAX_CONCURRENT_WEIGHT_MIB: u32 = 128;
/// Hard cap on simultaneously running GIF conversions regardless of small size.
pub(crate) const MAX_CONCURRENT_CONVERSIONS: usize = 2;
/// Per-conversion encoding timeout to prevent stalled malformed streams.
pub(crate) const CONVERSION_TIMEOUT: Duration = Duration::from_secs(45);

fn conversion_semaphore() -> &'static Semaphore {
    static SEM: OnceLock<Semaphore> = OnceLock::new();
    SEM.get_or_init(|| Semaphore::new(MAX_CONCURRENT_WEIGHT_MIB as usize))
}

fn slot_semaphore() -> &'static Semaphore {
    static SLOTS: OnceLock<Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| Semaphore::new(MAX_CONCURRENT_CONVERSIONS))
}

/// Estimates decoder peak MiB (current + non-disposed + frame decode canvas = ~12 B/px),
/// clamped to `1..=MAX_CONCURRENT_WEIGHT_MIB`.
pub(crate) fn conversion_weight_mib(width: u32, height: u32) -> u32 {
    let bytes = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(12);
    let mib = bytes.div_ceil(1024 * 1024);
    (mib as u32).clamp(1, MAX_CONCURRENT_WEIGHT_MIB)
}

/// Output produced by converting a local GIF into a WhatsApp-compatible MP4.
#[derive(Clone, Debug)]
pub(crate) struct ConvertedGif {
    pub mp4_bytes: Vec<u8>,
    pub poster_jpeg: Option<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub duration_seconds: u32,
    #[cfg(test)]
    pub frame_count: usize,
    #[cfg(test)]
    pub temp_peak_bytes: u64,
}

/// Typed conversion failures mapped to localized UI messages in the worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LocalGifError {
    Io(String),
    NotGif,
    FileTooLarge,
    DimensionsTooLarge,
    TooManyFrames,
    DurationTooLong,
    OutputTooLarge,
    Cancelled,
    TimedOut,
    Decode(String),
    Encode(String),
}

/// Whether `bytes` start with an authentic `GIF87a` or `GIF89a` header.
pub(crate) fn is_gif_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
}

/// Fast extension triage for UI send routing (worker always validates content).
pub(crate) fn is_gif_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gif"))
}

/// Validates and converts an on-disk GIF under memory-weighted admission control.
pub(crate) async fn convert_file_to_mp4(
    path: &Path,
    temp_dir: &Path,
    cancel: std::sync::Arc<AtomicBool>,
) -> Result<ConvertedGif, LocalGifError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(LocalGifError::Cancelled);
    }
    // Peek dimensions cheaply before acquiring permits so invalid files fail fast and
    // concurrency weight reflects the actual canvas size.
    let meta = std::fs::metadata(path).map_err(|error| LocalGifError::Io(error.to_string()))?;
    if meta.len() > MAX_INPUT_BYTES {
        return Err(LocalGifError::FileTooLarge);
    }
    let (src_w, src_h) = {
        let file = File::open(path).map_err(|error| LocalGifError::Io(error.to_string()))?;
        let mut reader = BufReader::new(file);
        validate_gif_header(&mut reader, meta.len())?
    };
    let weight = conversion_weight_mib(src_w, src_h);

    let _slot_permit = tokio::time::timeout(CONVERSION_TIMEOUT, slot_semaphore().acquire())
        .await
        .map_err(|_| LocalGifError::TimedOut)?
        .map_err(|_| LocalGifError::Cancelled)?;
    let _weight_permit = tokio::time::timeout(
        CONVERSION_TIMEOUT,
        conversion_semaphore().acquire_many(weight),
    )
    .await
    .map_err(|_| LocalGifError::TimedOut)?
    .map_err(|_| LocalGifError::Cancelled)?;

    let path = path.to_path_buf();
    let temp_dir = temp_dir.to_path_buf();
    let deadline = Instant::now() + CONVERSION_TIMEOUT;
    tokio::task::spawn_blocking(move || {
        convert_file_blocking(&path, &temp_dir, &cancel, Some(deadline))
    })
    .await
    .map_err(|error| LocalGifError::Encode(error.to_string()))?
}

fn convert_file_blocking(
    path: &Path,
    temp_dir: &Path,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<ConvertedGif, LocalGifError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(LocalGifError::Cancelled);
    }
    let meta = std::fs::metadata(path).map_err(|error| LocalGifError::Io(error.to_string()))?;
    if meta.len() > MAX_INPUT_BYTES {
        return Err(LocalGifError::FileTooLarge);
    }
    let file = File::open(path).map_err(|error| LocalGifError::Io(error.to_string()))?;
    convert_reader_to_mp4(BufReader::new(file), meta.len(), temp_dir, cancel, deadline)
}

/// Validates and converts in-memory GIF bytes (for attachment batch sends).
pub(crate) fn convert_bytes_to_mp4(
    bytes: &[u8],
    temp_dir: &Path,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<ConvertedGif, LocalGifError> {
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(LocalGifError::FileTooLarge);
    }
    convert_reader_to_mp4(
        Cursor::new(bytes),
        bytes.len() as u64,
        temp_dir,
        cancel,
        deadline,
    )
}

fn check_active(cancel: &AtomicBool, deadline: Option<Instant>) -> Result<(), LocalGifError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(LocalGifError::Cancelled);
    }
    if deadline.is_some_and(|limit| Instant::now() > limit) {
        return Err(LocalGifError::TimedOut);
    }
    Ok(())
}

fn validate_gif_header<R: Read + Seek>(
    reader: &mut R,
    len: u64,
) -> Result<(u32, u32), LocalGifError> {
    if len < 10 {
        return Err(LocalGifError::NotGif);
    }
    if len > MAX_INPUT_BYTES {
        return Err(LocalGifError::FileTooLarge);
    }
    let mut header = [0u8; 10];
    reader
        .read_exact(&mut header)
        .map_err(|error| LocalGifError::Io(error.to_string()))?;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|error| LocalGifError::Io(error.to_string()))?;
    if !is_gif_magic(&header) {
        return Err(LocalGifError::NotGif);
    }
    let width = u32::from(u16::from_le_bytes([header[6], header[7]]));
    let height = u32::from(u16::from_le_bytes([header[8], header[9]]));
    if width == 0 || height == 0 {
        return Err(LocalGifError::Decode("GIF has zero dimensions".to_owned()));
    }
    if width > MAX_SOURCE_SIDE
        || height > MAX_SOURCE_SIDE
        || u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS
    {
        return Err(LocalGifError::DimensionsTooLarge);
    }
    Ok((width, height))
}

/// Scales source dimensions proportionally within `MAX_OUTPUT_SIDE` with even
/// widths/heights (`>= 2`) required by H.264 YUV 4:2:0 encoding.
pub(crate) fn target_dimensions(src_w: u32, src_h: u32) -> (u32, u32) {
    let max_side = src_w.max(src_h).max(2);
    let (scaled_w, scaled_h) = if max_side > MAX_OUTPUT_SIDE {
        let scale = f64::from(MAX_OUTPUT_SIDE) / f64::from(max_side);
        (
            (f64::from(src_w) * scale).round() as u32,
            (f64::from(src_h) * scale).round() as u32,
        )
    } else {
        (src_w, src_h)
    };
    let even = |val: u32| -> u32 { ((val.max(2) / 2) * 2).min(MAX_OUTPUT_SIDE) };
    (even(scaled_w), even(scaled_h))
}

#[derive(Clone, Copy)]
struct SampleTap {
    i0: usize,
    i1: usize,
    /// 8-bit fractional weight (`0..=256`) on `i1`.
    w1: u32,
}

fn build_axis_taps(src_len: u32, dst_len: u32) -> Vec<SampleTap> {
    let s = src_len as f64;
    let d = dst_len as f64;
    (0..dst_len)
        .map(|dst| {
            // Map output pixel center to source pixel coordinate cleanly (triangle/bilinear).
            let pos = ((dst as f64 + 0.5) * (s / d) - 0.5).clamp(0.0, (s - 1.0).max(0.0));
            let i0 = pos.floor() as usize;
            let i1 = (i0 + 1).min(src_len.saturating_sub(1) as usize);
            let frac = pos - (i0 as f64);
            let w1 = (frac * 256.0).round().clamp(0.0, 256.0) as u32;
            SampleTap { i0, i1, w1 }
        })
        .collect()
}

#[inline]
fn composite_pixel_white(raw: &[u8], idx: usize) -> (u32, u32, u32) {
    let r = u32::from(raw[idx]);
    let g = u32::from(raw[idx + 1]);
    let b = u32::from(raw[idx + 2]);
    let a = u32::from(raw[idx + 3]);
    if a == 255 {
        (r, g, b)
    } else if a == 0 {
        (255, 255, 255)
    } else {
        let inv = 255 - a;
        (
            (r * a + 255 * inv + 127) / 255,
            (g * a + 255 * inv + 127) / 255,
            (b * a + 255 * inv + 127) / 255,
        )
    }
}

/// Combines white-background alpha compositing and bilinear downscaling from `rgba`
/// directly into reusable `out_rgb`, allocating zero full-resolution RGB buffers.
fn composite_and_resize_white_rgb(
    rgba: &image::RgbaImage,
    x_taps: &[SampleTap],
    y_taps: &[SampleTap],
    out_rgb: &mut [u8],
) {
    let raw = rgba.as_raw();
    let src_stride = (rgba.width() as usize) * 4;
    let out_row_bytes = x_taps.len() * 3;
    for (dy, yt) in y_taps.iter().enumerate() {
        let row0_off = yt.i0 * src_stride;
        let row1_off = yt.i1 * src_stride;
        let wy1 = yt.w1;
        let wy0 = 256 - wy1;
        let dst_row = &mut out_rgb[dy * out_row_bytes..(dy + 1) * out_row_bytes];
        for (dx, xt) in x_taps.iter().enumerate() {
            let wx1 = xt.w1;
            let wx0 = 256 - wx1;
            let (r00, g00, b00) = composite_pixel_white(raw, row0_off + xt.i0 * 4);
            let (r01, g01, b01) = composite_pixel_white(raw, row0_off + xt.i1 * 4);
            let (r10, g10, b10) = composite_pixel_white(raw, row1_off + xt.i0 * 4);
            let (r11, g11, b11) = composite_pixel_white(raw, row1_off + xt.i1 * 4);

            let top_r = r00 * wx0 + r01 * wx1;
            let top_g = g00 * wx0 + g01 * wx1;
            let top_b = b00 * wx0 + b01 * wx1;
            let bot_r = r10 * wx0 + r11 * wx1;
            let bot_g = g10 * wx0 + g11 * wx1;
            let bot_b = b10 * wx0 + b11 * wx1;

            let off = dx * 3;
            dst_row[off] = ((top_r * wy0 + bot_r * wy1 + 32768) >> 16) as u8;
            dst_row[off + 1] = ((top_g * wy0 + bot_g * wy1 + 32768) >> 16) as u8;
            dst_row[off + 2] = ((top_b * wy0 + bot_b * wy1 + 32768) >> 16) as u8;
        }
    }
}

fn composite_white_rgb(rgba: &image::RgbaImage, out: &mut [u8]) {
    let (chunks, _) = out.as_chunks_mut::<3>();
    for (src, dst) in rgba.pixels().zip(chunks) {
        let [r, g, b, a] = src.0;
        if a == u8::MAX {
            dst[0] = r;
            dst[1] = g;
            dst[2] = b;
        } else if a == 0 {
            dst[0] = 255;
            dst[1] = 255;
            dst[2] = 255;
        } else {
            let alpha = u16::from(a);
            let inv = 255 - alpha;
            dst[0] = ((u16::from(r) * alpha + 255 * inv + 127) / 255) as u8;
            dst[1] = ((u16::from(g) * alpha + 255 * inv + 127) / 255) as u8;
            dst[2] = ((u16::from(b) * alpha + 255 * inv + 127) / 255) as u8;
        }
    }
}

fn encode_poster_jpeg(width: u32, height: u32, rgb: &[u8]) -> Option<Vec<u8>> {
    let img = image::RgbImage::from_raw(width, height, rgb.to_vec())?;
    let thumb = if width.max(height) > 320 {
        image::DynamicImage::ImageRgb8(img).thumbnail(320, 320)
    } else {
        image::DynamicImage::ImageRgb8(img)
    };
    let thumb_rgb = thumb.to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
        .encode(
            thumb_rgb.as_raw(),
            thumb_rgb.width(),
            thumb_rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(out)
}

fn strip_annex_b_start_code(nal: &[u8]) -> &[u8] {
    if let Some(rest) = nal.strip_prefix(&[0, 0, 0, 1]) {
        rest
    } else if let Some(rest) = nal.strip_prefix(&[0, 0, 1]) {
        rest
    } else {
        nal
    }
}

fn build_h264_encoder() -> Result<Encoder, LocalGifError> {
    let config = EncoderConfig::new()
        .profile(Profile::Baseline)
        .bitrate(BitRate::from_bps(900_000))
        .rate_control_mode(RateControlMode::Bitrate)
        .max_frame_rate(FrameRate::from_hz(15.0))
        .intra_frame_period(IntraFramePeriod::from_num_frames(60))
        .skip_frames(false);
    Encoder::with_api_config(openh264::OpenH264API::from_source(), config)
        .map_err(|error| LocalGifError::Encode(error.to_string()))
}

fn encode_frame_avcc(
    encoder: &mut Encoder,
    yuv: &YUVBuffer,
    sps: &mut Option<Vec<u8>>,
    pps: &mut Option<Vec<u8>>,
) -> Result<(Vec<u8>, bool), LocalGifError> {
    let bitstream = encoder
        .encode(yuv)
        .map_err(|error| LocalGifError::Encode(error.to_string()))?;
    let is_sync = matches!(
        bitstream.frame_type(),
        openh264::encoder::FrameType::IDR | openh264::encoder::FrameType::I
    );
    let mut avcc = Vec::new();
    for layer_idx in 0..bitstream.num_layers() {
        let Some(layer) = bitstream.layer(layer_idx) else {
            continue;
        };
        for nal_idx in 0..layer.nal_count() {
            let Some(raw) = layer.nal_unit(nal_idx) else {
                continue;
            };
            let nal = strip_annex_b_start_code(raw);
            let Some(&first) = nal.first() else {
                continue;
            };
            let nal_type = first & 0x1F;
            if nal_type == 7 {
                if sps.is_none() {
                    *sps = Some(nal.to_vec());
                }
                continue;
            }
            if nal_type == 8 {
                if pps.is_none() {
                    *pps = Some(nal.to_vec());
                }
                continue;
            }
            let len = u32::try_from(nal.len())
                .map_err(|_| LocalGifError::Encode("NAL unit too large".to_owned()))?;
            avcc.extend_from_slice(&len.to_be_bytes());
            avcc.extend_from_slice(nal);
        }
    }
    Ok((avcc, is_sync))
}

fn mp4_config() -> Mp4Config {
    Mp4Config {
        major_brand: str::parse("isom").expect("fourcc"),
        minor_version: 512,
        compatible_brands: vec![
            str::parse("isom").expect("fourcc"),
            str::parse("iso2").expect("fourcc"),
            str::parse("avc1").expect("fourcc"),
            str::parse("mp41").expect("fourcc"),
        ],
        timescale: 1000,
    }
}

/// Converts a streaming GIF reader into an MP4 (`video/mp4`, H.264 Baseline)
/// using a single reusable frame & YUV buffer and a temporary file on disk.
pub(crate) fn convert_reader_to_mp4<R: BufRead + Seek>(
    mut reader: R,
    byte_len: u64,
    temp_dir: &Path,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<ConvertedGif, LocalGifError> {
    use image::{AnimationDecoder, ImageDecoder};

    check_active(cancel, deadline)?;
    let (src_w, src_h) = validate_gif_header(&mut reader, byte_len)?;
    let (out_w, out_h) = target_dimensions(src_w, src_h);

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_SOURCE_PIXELS * 4 * 2);

    let mut decoder = image::codecs::gif::GifDecoder::new(reader)
        .map_err(|error| LocalGifError::Decode(error.to_string()))?;
    decoder
        .set_limits(limits)
        .map_err(|error| LocalGifError::Decode(error.to_string()))?;
    let frames = decoder.into_frames();

    std::fs::create_dir_all(temp_dir).map_err(|error| LocalGifError::Io(error.to_string()))?;
    let temp_file = tempfile::Builder::new()
        .prefix(".local-gif-")
        .suffix(".part")
        .tempfile_in(temp_dir)
        .map_err(|error| LocalGifError::Io(error.to_string()))?;
    let temp_path = temp_file.path().to_path_buf();
    let writer_file = temp_file
        .reopen()
        .map_err(|error| LocalGifError::Io(error.to_string()))?;

    let mut mp4 = Mp4Writer::write_start(BufWriter::new(writer_file), &mp4_config())
        .map_err(|error| LocalGifError::Encode(error.to_string()))?;
    let mut encoder = build_h264_encoder()?;
    let mut yuv = YUVBuffer::new(out_w as usize, out_h as usize);

    let needs_resize = src_w != out_w || src_h != out_h;
    let (x_taps, y_taps) = if needs_resize {
        (build_axis_taps(src_w, out_w), build_axis_taps(src_h, out_h))
    } else {
        (Vec::new(), Vec::new())
    };
    let mut out_rgb = vec![0u8; out_w as usize * out_h as usize * 3];

    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;
    let mut track_added = false;
    let mut poster_jpeg: Option<Vec<u8>> = None;

    let mut frame_count: usize = 0;
    let mut total_ms: u64 = 0;
    let mut approx_written: u64 = 0;

    for next in frames {
        check_active(cancel, deadline)?;
        let frame = next.map_err(|error| LocalGifError::Decode(error.to_string()))?;
        if frame_count >= MAX_FRAMES {
            return Err(LocalGifError::TooManyFrames);
        }
        let (num, den) = frame.delay().numer_denom_ms();
        let delay_ms = if num == 0 {
            100
        } else {
            (num / den.max(1)).clamp(20, 5000)
        };
        if Duration::from_millis(total_ms.saturating_add(u64::from(delay_ms))) > MAX_DURATION {
            return Err(LocalGifError::DurationTooLong);
        }

        let rgba = frame.into_buffer();
        if rgba.width() != src_w || rgba.height() != src_h {
            // Re-dimensioned frames inside malformed streams cannot reuse our canvas safely.
            return Err(LocalGifError::Decode(
                "GIF frame dimensions changed unexpectedly".to_owned(),
            ));
        }
        if needs_resize {
            composite_and_resize_white_rgb(&rgba, &x_taps, &y_taps, &mut out_rgb);
        } else {
            composite_white_rgb(&rgba, &mut out_rgb);
        }
        if frame_count == 0 {
            poster_jpeg = encode_poster_jpeg(out_w, out_h, &out_rgb);
        }

        yuv.read_rgb8(RgbSliceU8::new(&out_rgb, (out_w as usize, out_h as usize)));
        let (avcc, is_sync) = encode_frame_avcc(&mut encoder, &yuv, &mut sps, &mut pps)?;
        if !track_added {
            let (Some(seq_param_set), Some(pic_param_set)) = (sps.clone(), pps.clone()) else {
                return Err(LocalGifError::Encode(
                    "H.264 encoder did not emit sequence parameter sets".to_owned(),
                ));
            };
            mp4.add_track(&TrackConfig::from(AvcConfig {
                width: out_w as u16,
                height: out_h as u16,
                seq_param_set,
                pic_param_set,
            }))
            .map_err(|error| LocalGifError::Encode(error.to_string()))?;
            track_added = true;
        }
        approx_written = approx_written.saturating_add(avcc.len() as u64);
        if approx_written > MAX_OUTPUT_BYTES {
            return Err(LocalGifError::OutputTooLarge);
        }
        if !avcc.is_empty() {
            mp4.write_sample(
                1,
                &Mp4Sample {
                    start_time: total_ms,
                    duration: delay_ms,
                    rendering_offset: 0,
                    is_sync,
                    bytes: mp4::Bytes::from(avcc),
                },
            )
            .map_err(|error| LocalGifError::Encode(error.to_string()))?;
        }
        total_ms = total_ms.saturating_add(u64::from(delay_ms));
        frame_count += 1;
    }

    if frame_count == 0 || !track_added {
        return Err(LocalGifError::Decode("GIF contains no frames".to_owned()));
    }

    mp4.write_end()
        .map_err(|error| LocalGifError::Encode(error.to_string()))?;
    mp4.into_writer()
        .flush()
        .map_err(|error| LocalGifError::Io(error.to_string()))?;

    let temp_meta =
        std::fs::metadata(&temp_path).map_err(|error| LocalGifError::Io(error.to_string()))?;
    let temp_peak_bytes = temp_meta.len();
    if temp_peak_bytes > MAX_OUTPUT_BYTES {
        return Err(LocalGifError::OutputTooLarge);
    }
    let mp4_bytes =
        std::fs::read(&temp_path).map_err(|error| LocalGifError::Io(error.to_string()))?;
    drop(temp_file);

    Ok(ConvertedGif {
        mp4_bytes,
        poster_jpeg,
        width: out_w,
        height: out_h,
        duration_seconds: ((total_ms as f64) / 1000.0).round() as u32,
        #[cfg(test)]
        frame_count,
        #[cfg(test)]
        temp_peak_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, Rgba, RgbaImage};
    use std::sync::Arc;

    pub(crate) fn make_synthetic_gif(
        width: u32,
        height: u32,
        delays_ms: &[u32],
        transparent: bool,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for (idx, &delay_ms) in delays_ms.iter().enumerate() {
                let mut img = RgbaImage::new(width, height);
                for y in 0..height {
                    for x in 0..width {
                        let pixel = if transparent && (x + y + idx as u32).is_multiple_of(3) {
                            Rgba([0, 0, 0, 0])
                        } else {
                            let r = ((x * 255) / width.max(1)) as u8;
                            let g = ((idx as u32 * 47) % 255) as u8;
                            let b = ((y * 255) / height.max(1)) as u8;
                            Rgba([r, g, b, 255])
                        };
                        img.put_pixel(x, y, pixel);
                    }
                }
                let frame = Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(delay_ms, 1));
                encoder.encode_frame(frame).unwrap();
            }
        }
        out
    }

    #[tokio::test]
    async fn parallel_conversions_succeed_within_semaphore_bound_and_leave_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let gif_bytes = make_synthetic_gif(96, 72, &[50; 6], true);
        let paths: Vec<_> = (0..4)
            .map(|i| {
                let p = dir.path().join(format!("in-{i}.gif"));
                std::fs::write(&p, &gif_bytes).unwrap();
                p
            })
            .collect();
        let temp_dir = dir.path().join("tmp");
        let mut set = tokio::task::JoinSet::new();
        for p in paths {
            let td = temp_dir.clone();
            set.spawn(async move {
                convert_file_to_mp4(&p, &td, Arc::new(AtomicBool::new(false))).await
            });
        }
        while let Some(res) = set.join_next().await {
            let converted = res.unwrap().unwrap();
            assert_eq!((converted.width, converted.height), (96, 72));
            assert_eq!(converted.frame_count, 6);
        }
        assert_eq!(std::fs::read_dir(&temp_dir).unwrap().count(), 0);
    }

    #[test]
    fn converts_static_animated_transparent_and_variable_delay_gifs_to_mp4() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);

        // 1) Static single-frame GIF (odd width/height checks even alignment).
        let static_gif = make_synthetic_gif(121, 91, &[120], false);
        let static_res = convert_bytes_to_mp4(&static_gif, temp_dir.path(), &cancel, None).unwrap();
        assert_eq!(static_res.frame_count, 1);
        assert_eq!((static_res.width % 2, static_res.height % 2), (0, 0));
        assert!(static_res.poster_jpeg.is_some());
        let poster = crate::animation::poster(&static_res.mp4_bytes).expect("poster readable");
        assert_eq!(
            (poster.width, poster.height),
            (static_res.width, static_res.height)
        );

        // 2) Animated GIF with transparent pixels and variable frame delays.
        let anim_gif = make_synthetic_gif(160, 120, &[40, 180, 90, 260], true);
        let anim_res = convert_bytes_to_mp4(&anim_gif, temp_dir.path(), &cancel, None).unwrap();
        assert_eq!(anim_res.frame_count, 4);
        assert_eq!((anim_res.width, anim_res.height), (160, 120));
        let mp4_path = temp_dir.path().join("check-anim.mp4");
        std::fs::write(&mp4_path, &anim_res.mp4_bytes).unwrap();
        let mp4_file = File::open(&mp4_path).unwrap();
        let reader =
            mp4::Mp4Reader::read_header(mp4_file, anim_res.mp4_bytes.len() as u64).unwrap();
        let track = reader.tracks().values().next().unwrap();
        assert_eq!(track.sample_count(), 4);
        assert_eq!(track.media_type().unwrap(), mp4::MediaType::H264);

        // Temp conversion file must already be cleaned up.
        assert_eq!(std::fs::read_dir(temp_dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn large_dimensions_scale_proportionally_and_keep_even_bounds() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let wide_gif = make_synthetic_gif(1280, 720, &[50, 50], false);
        let res = convert_bytes_to_mp4(&wide_gif, temp_dir.path(), &cancel, None).unwrap();
        assert_eq!((res.width, res.height), (640, 360));
        assert!(res.width <= MAX_OUTPUT_SIDE && res.height <= MAX_OUTPUT_SIDE);
    }

    #[test]
    fn rejects_non_gif_truncated_corrupt_oversized_and_too_many_frames_without_truncating() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);

        // Extension-spoofed PNG header or random text must fail cleanly.
        assert_eq!(
            convert_bytes_to_mp4(
                b"\x89PNG\r\n\x1a\nnotgifdata",
                temp_dir.path(),
                &cancel,
                None
            )
            .unwrap_err(),
            LocalGifError::NotGif
        );

        // Truncated GIF body fails loudly instead of silently passing broken video.
        let mut valid = make_synthetic_gif(64, 64, &[60, 60], false);
        valid.truncate(valid.len() / 2);
        let trunc_err = convert_bytes_to_mp4(&valid, temp_dir.path(), &cancel, None).unwrap_err();
        assert!(
            matches!(trunc_err, LocalGifError::Decode(_)),
            "expected decode failure on truncated GIF, got {trunc_err:?}"
        );

        // Header bomb exceeding MAX_SOURCE_SIDE rejected before frame allocation.
        let mut bomb = b"GIF89a".to_vec();
        bomb.extend_from_slice(&5000u16.to_le_bytes());
        bomb.extend_from_slice(&5000u16.to_le_bytes());
        bomb.extend_from_slice(&[0u8; 32]);
        assert_eq!(
            convert_bytes_to_mp4(&bomb, temp_dir.path(), &cancel, None).unwrap_err(),
            LocalGifError::DimensionsTooLarge
        );

        // Exceeding MAX_FRAMES fails loudly rather than silently truncating frames.
        let delays = vec![20u32; MAX_FRAMES + 5];
        let long_frames = make_synthetic_gif(32, 32, &delays, false);
        assert_eq!(
            convert_bytes_to_mp4(&long_frames, temp_dir.path(), &cancel, None).unwrap_err(),
            LocalGifError::TooManyFrames
        );

        // Exceeding MAX_DURATION fails cleanly too.
        let too_long_delays = vec![4000u32; 9]; // 36s > 30s
        let too_long = make_synthetic_gif(32, 32, &too_long_delays, false);
        assert_eq!(
            convert_bytes_to_mp4(&too_long, temp_dir.path(), &cancel, None).unwrap_err(),
            LocalGifError::DurationTooLong
        );

        // No leftover temp files after errors.
        assert_eq!(std::fs::read_dir(temp_dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn cancellation_and_timeout_stop_conversion_and_clean_temp_files() {
        let temp_dir = tempfile::tempdir().unwrap();
        let gif = make_synthetic_gif(64, 64, &[40; 20], false);

        let cancelled = Arc::new(AtomicBool::new(true));
        assert_eq!(
            convert_bytes_to_mp4(&gif, temp_dir.path(), &cancelled, None).unwrap_err(),
            LocalGifError::Cancelled
        );

        let expired = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        assert_eq!(
            convert_bytes_to_mp4(
                &gif,
                temp_dir.path(),
                &AtomicBool::new(false),
                Some(expired)
            )
            .unwrap_err(),
            LocalGifError::TimedOut
        );
        assert_eq!(std::fs::read_dir(temp_dir.path()).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "Phase 21 local GIF release conversion and memory benchmark run explicitly"]
    fn phase21_local_gif_conversion_benchmark() {
        fn sample_proc_mem() -> (u64, u64) {
            let Ok(text) = std::fs::read_to_string("/proc/self/smaps_rollup") else {
                return (0, 0);
            };
            let mut rss = 0;
            let mut pss = 0;
            for line in text.lines() {
                let mut parts = line.split_whitespace();
                match parts.next() {
                    Some("Rss:") => rss = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0),
                    Some("Pss:") => pss = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0),
                    _ => {}
                }
            }
            (rss, pss)
        }

        let temp_dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let fixtures = [
            (
                "small_120x90_10f",
                make_synthetic_gif(120, 90, &[50; 10], false),
            ),
            (
                "medium_320x240_40f",
                make_synthetic_gif(320, 240, &[50; 40], true),
            ),
            (
                "large_800x600_60f",
                make_synthetic_gif(800, 600, &[40; 60], false),
            ),
            (
                "long_160x120_300f",
                make_synthetic_gif(160, 120, &[30; 300], false),
            ),
        ];
        for (name, bytes) in fixtures {
            let (rss_before, pss_before) = sample_proc_mem();
            let t0 = Instant::now();
            let res = convert_bytes_to_mp4(&bytes, temp_dir.path(), &cancel, None).unwrap();
            let elapsed_ms = t0.elapsed().as_millis();
            let (rss_after, pss_after) = sample_proc_mem();
            println!(
                "BENCH_GIF fixture={name} in_bytes={} out_bytes={} temp_peak_bytes={} frames={} out_size={}x{} elapsed_ms={} rss_before_kb={rss_before} pss_before_kb={pss_before} rss_after_kb={rss_after} pss_after_kb={pss_after}",
                bytes.len(),
                res.mp4_bytes.len(),
                res.temp_peak_bytes,
                res.frame_count,
                res.width,
                res.height,
                elapsed_ms,
            );
            assert_eq!(std::fs::read_dir(temp_dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    #[ignore = "Phase 22 verification of Phase 21 worst-case 4096x4096 GIF memory pressure"]
    fn phase21_worst_case_gif_memory_probe() {
        fn sample_smaps_kb() -> (u64, u64, u64) {
            let Ok(text) = std::fs::read_to_string("/proc/self/smaps_rollup") else {
                return (0, 0, 0);
            };
            let mut rss = 0;
            let mut pss = 0;
            let mut pd = 0;
            for line in text.lines() {
                let val = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                if line.starts_with("Rss:") {
                    rss = val;
                } else if line.starts_with("Pss:") {
                    pss = val;
                } else if line.starts_with("Private_Dirty:") {
                    pd = val;
                }
            }
            (rss, pss, pd)
        }

        // Solid-color 4096x4096 2-frame GIF compresses via LZW well below MAX_INPUT_BYTES while exercising
        // MAX_SOURCE_SIDE (4096) and MAX_SOURCE_PIXELS (16,777,216) allocations.
        let temp_dir = tempfile::tempdir().unwrap();
        let gif = make_synthetic_gif(4096, 4096, &[60, 60], true);
        assert!(gif.len() < MAX_INPUT_BYTES as usize);

        let before_one = sample_smaps_kb();
        let peak_one = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(before_one.0));
        let stop_one = std::sync::Arc::new(AtomicBool::new(false));
        let sampler = {
            let peak = std::sync::Arc::clone(&peak_one);
            let stop = std::sync::Arc::clone(&stop_one);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let (rss, _, _) = sample_smaps_kb();
                    peak.fetch_max(rss, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(2));
                }
            })
        };
        let t0 = Instant::now();
        let res = convert_bytes_to_mp4(&gif, temp_dir.path(), &AtomicBool::new(false), None)
            .expect("4096x4096 single conversion");
        stop_one.store(true, Ordering::Relaxed);
        let _ = sampler.join();
        let after_one = sample_smaps_kb();
        println!(
            "WORST_CASE_GIF_ONE in_bytes={} out_bytes={} out_size={}x{} elapsed_ms={} rss_before_kib={} rss_peak_kib={} rss_after_kib={}",
            gif.len(),
            res.mp4_bytes.len(),
            res.width,
            res.height,
            t0.elapsed().as_millis(),
            before_one.0,
            peak_one.load(Ordering::Relaxed),
            after_one.0
        );

        // Two concurrent 4096x4096 file conversions routed through weighted admission (`convert_file_to_mp4`).
        let gif_path1 = temp_dir.path().join("big-1.gif");
        let gif_path2 = temp_dir.path().join("big-2.gif");
        std::fs::write(&gif_path1, &gif).unwrap();
        std::fs::write(&gif_path2, &gif).unwrap();
        let before_two = sample_smaps_kb();
        let peak_two = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(before_two.0));
        let stop_two = std::sync::Arc::new(AtomicBool::new(false));
        let sampler2 = {
            let peak = std::sync::Arc::clone(&peak_two);
            let stop = std::sync::Arc::clone(&stop_two);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let (rss, _, _) = sample_smaps_kb();
                    peak.fetch_max(rss, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(2));
                }
            })
        };
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_time()
            .build()
            .unwrap();
        let t1 = Instant::now();
        rt.block_on(async {
            let (r1, r2) = tokio::join!(
                convert_file_to_mp4(
                    &gif_path1,
                    temp_dir.path(),
                    Arc::new(AtomicBool::new(false))
                ),
                convert_file_to_mp4(
                    &gif_path2,
                    temp_dir.path(),
                    Arc::new(AtomicBool::new(false))
                ),
            );
            r1.expect("concurrent 1");
            r2.expect("concurrent 2");
        });
        stop_two.store(true, Ordering::Relaxed);
        let _ = sampler2.join();
        let after_two = sample_smaps_kb();
        println!(
            "WORST_CASE_GIF_TWO elapsed_ms={} rss_before_kib={} rss_peak_kib={} rss_after_kib={} pd_after_kib={}",
            t1.elapsed().as_millis(),
            before_two.0,
            peak_two.load(Ordering::Relaxed),
            after_two.0,
            after_two.2
        );
    }

    #[test]
    fn weighted_admission_and_fused_alpha_resize_behave_accurately() {
        assert_eq!(conversion_weight_mib(64, 64), 1);
        assert_eq!(conversion_weight_mib(640, 640), 5);
        assert_eq!(conversion_weight_mib(4096, 4096), MAX_CONCURRENT_WEIGHT_MIB);

        let mut src = RgbaImage::new(4, 4);
        for pixel in src.pixels_mut() {
            *pixel = Rgba([200, 0, 0, 128]);
        }
        let xt = build_axis_taps(4, 2);
        let yt = build_axis_taps(4, 2);
        let mut out = vec![0u8; 2 * 2 * 3];
        composite_and_resize_white_rgb(&src, &xt, &yt, &mut out);
        // Half-opaque red over white -> ~[228, 127, 127]
        assert!((i32::from(out[0]) - 228).abs() <= 2, "got {:?}", &out[..3]);
        assert!((i32::from(out[1]) - 127).abs() <= 2, "got {:?}", &out[..3]);
        assert!((i32::from(out[2]) - 127).abs() <= 2, "got {:?}", &out[..3]);
    }
}
