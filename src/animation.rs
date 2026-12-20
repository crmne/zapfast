//! Playback for WhatsApp GIFs, animated WebP and Lottie stickers, and downloaded media posters.
//!
//! Decoding runs off the UI thread. Photos, GIFs, and H.264 MP4 decode in-process;
//! other MP4 codecs use `ffmpeg` when available. Idle animations are removed
//! from memory, and a paused one keeps only its first frame, the poster, until
//! it plays.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{ColorImage, TextureHandle, TextureOptions};

/// Maximum frame width uploaded to the GPU.
const MAX_WIDTH: u32 = 320;
/// Maximum frames kept per animation.
const MAX_FRAMES: usize = 150;
/// Time an unseen animation remains decoded.
const IDLE: Duration = Duration::from_secs(20);
/// A playing animation not drawn within this window has left the viewport.
const VISIBLE: Duration = Duration::from_millis(500);
/// Maximum concurrent decoders.
const MAX_DECODERS: usize = 2;
/// Bound source pixels before either poster decoder allocates its full canvas.
const MAX_IMAGE_SIDE: u32 = 4096;
/// Encoded sources and each image decoder use at most this allocation allowance.
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// Global decoded-frame budget. Least-recently-used animations are removed first.
const MAX_RESIDENT_FRAMES: usize = 450;

static DECODING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Guard for one decoder slot.
struct DecodeSlot;

impl Drop for DecodeSlot {
    fn drop(&mut self) {
        DECODING.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

struct Decoded {
    frames: Vec<(ColorImage, Duration)>,
}

struct Playing {
    frames: Vec<(Arc<ColorImage>, Duration)>,
    /// GPU texture holding frame 0 (the poster). Paused draws and playback at
    /// frame 0 return this handle directly.
    poster: TextureHandle,
    /// Whether `frames[0]` changed (for example after upgrading a poster to a
    /// full decode) and must be uploaded into [`Self::poster`] on the next
    /// frame-0 draw.
    poster_dirty: bool,
    /// Single reusable GPU texture for playing frames `1..N`, paired with the
    /// frame index currently uploaded into it. Allocated lazily on first
    /// non-zero frame and dropped when playback stops or frames are trimmed.
    playback: Option<(TextureHandle, usize)>,
    total: Duration,
    started: Instant,
    last_drawn: Instant,
    animating: bool,
    /// The last pass that drew it playing. A paused draw of the same file in
    /// another place, such as a chat bubble behind the sticker viewer, must
    /// not restart it from the first frame on every pass.
    played_in: u64,
    /// Frame index chosen during [`Self::played_in`], reused if another
    /// animated caller draws the same file in the same pass.
    played_frame: Option<usize>,
    /// Whether every frame is decoded. Paused animations can fall back to
    /// their poster under the shared budget; playing visible animations keep
    /// their frames until they leave the viewport.
    complete: bool,
    /// A decode of every frame is running for this poster.
    upgrading: bool,
}

impl Playing {
    /// Refreshes [`Self::poster`] if a newer frame 0 arrived and returns it.
    fn poster_texture(&mut self) -> TextureHandle {
        if self.poster_dirty {
            self.poster
                .set(Arc::clone(&self.frames[0].0), TextureOptions::LINEAR);
            self.poster_dirty = false;
        }
        self.poster.clone()
    }

    /// Returns [`Self::poster`] for frame 0, or updates and returns the single
    /// reusable [`Self::playback`] texture for frames `1..N`.
    fn frame_texture(&mut self, ctx: &egui::Context, path: &Path, index: usize) -> TextureHandle {
        if index == 0 {
            return self.poster_texture();
        }
        match &mut self.playback {
            Some((texture, uploaded)) => {
                if *uploaded != index {
                    texture.set(Arc::clone(&self.frames[index].0), TextureOptions::LINEAR);
                    *uploaded = index;
                }
                texture.clone()
            }
            None => {
                let name = format!("{}#play", path.display());
                let texture = ctx.load_texture(
                    name,
                    Arc::clone(&self.frames[index].0),
                    TextureOptions::LINEAR,
                );
                self.playback = Some((texture.clone(), index));
                texture
            }
        }
    }
}

enum Entry {
    Decoding,
    Failed,
    Ready(Playing),
}

/// Resident animations plus the bookkeeping the eviction sweep needs.
#[derive(Default)]
struct Animations {
    entries: HashMap<PathBuf, Entry>,
    /// Paths a sweep found idle. A `frame` call for the path clears the mark,
    /// so only an animation that misses a whole sweep interval undrawn is
    /// evicted.
    idle: HashSet<PathBuf>,
    /// When the eviction sweep last ran.
    last_sweep: Option<Instant>,
}

#[derive(Clone, Default)]
struct Cache(Arc<Mutex<Animations>>);

/// Result returned by a decoder thread, and whether it holds every frame
/// rather than only the poster.
type Delivery = (PathBuf, Option<Decoded>, bool);

/// Decoded frames waiting for texture upload.
#[derive(Clone, Default)]
struct Inbox(Arc<Mutex<Vec<Delivery>>>);

fn cache(ctx: &egui::Context) -> Cache {
    cache_for(ctx, egui::Id::unique("default"))
}

fn cache_for(ctx: &egui::Context, scope: egui::Id) -> Cache {
    let id = egui::Id::unique(("animations", scope));
    ctx.data(|data| data.get_temp::<Cache>(id))
        .unwrap_or_else(|| ctx.data_mut(|data| data.get_temp_mut_or_default::<Cache>(id).clone()))
}

#[cfg(test)]
fn inbox(ctx: &egui::Context) -> Inbox {
    inbox_for(ctx, egui::Id::unique("default"))
}

fn inbox_for(ctx: &egui::Context, scope: egui::Id) -> Inbox {
    let id = egui::Id::unique(("animation-inbox", scope));
    ctx.data(|data| data.get_temp::<Inbox>(id))
        .unwrap_or_else(|| ctx.data_mut(|data| data.get_temp_mut_or_default::<Inbox>(id).clone()))
}

/// Current display state for a media file.
pub enum Frame {
    /// Current animation frame.
    Ready(TextureHandle),
    /// Decode in progress; show the poster.
    Pending,
    /// Unsupported in-app; show the poster and allow opening the file.
    Unavailable,
}

/// Returns the current frame, starting decoding when needed.
///
/// A visible but paused animation returns its first frame without scheduling
/// another repaint. This keeps animated media idle until playback is wanted.
pub fn frame(ui: &egui::Ui, path: &Path, rect: egui::Rect, animate: bool) -> Frame {
    frame_with_cache(ui, path, rect, animate, egui::Id::unique("default"))
}

/// Returns an animation frame from a separate cache.
pub fn frame_with_cache(
    ui: &egui::Ui,
    path: &Path,
    rect: egui::Rect,
    animate: bool,
    scope: egui::Id,
) -> Frame {
    frame_inner(ui, path, rect, animate, scope)
}

fn frame_inner(
    ui: &egui::Ui,
    path: &Path,
    rect: egui::Rect,
    animate: bool,
    scope: egui::Id,
) -> Frame {
    // ScrollArea still lays out clipped rows. They must neither start decoders
    // nor keep the window repainting while their pixels are off screen.
    if !ui.is_rect_visible(rect) {
        return Frame::Pending;
    }
    let ctx = ui.ctx();
    let cache = cache_for(ctx, scope);
    let inbox = inbox_for(ctx, scope);
    // Upload decoded frames on the UI thread.
    let arrived: Vec<Delivery> =
        std::mem::take(&mut *inbox.0.lock().unwrap_or_else(|p| p.into_inner()));
    let mut animations = cache.0.lock().unwrap_or_else(|p| p.into_inner());
    let uploaded = !arrived.is_empty();
    for (arrived_path, decoded, complete) in arrived {
        let entry = match decoded {
            Some(_)
                if !complete
                    && matches!(
                        animations.entries.get(&arrived_path),
                        Some(Entry::Ready(playing)) if playing.complete
                    ) =>
            {
                // Every frame is already here; a late poster adds nothing.
                continue;
            }
            Some(decoded) if !decoded.frames.is_empty() => {
                let mut total = Duration::ZERO;
                let frames: Vec<(Arc<ColorImage>, Duration)> = decoded
                    .frames
                    .into_iter()
                    .map(|(image, delay)| {
                        total += delay;
                        (Arc::new(image), delay)
                    })
                    .collect();
                let animating = complete && frames.len() > 1;
                // Frames for a poster already playing, such as an audio
                // sticker's whose sound started, keep its clock and reuse its
                // poster texture handle.
                let (started, played_in, poster, poster_dirty) =
                    match animations.entries.remove(&arrived_path) {
                        Some(Entry::Ready(old)) => {
                            let started = if old.animating {
                                old.started
                            } else {
                                Instant::now()
                            };
                            (started, old.played_in, old.poster, true)
                        }
                        _ => {
                            let name = arrived_path.display().to_string();
                            let poster = ctx.load_texture(
                                name,
                                Arc::clone(&frames[0].0),
                                TextureOptions::LINEAR,
                            );
                            (Instant::now(), 0, poster, false)
                        }
                    };
                Entry::Ready(Playing {
                    frames,
                    poster,
                    poster_dirty,
                    playback: None,
                    total: total.max(Duration::from_millis(50)),
                    started,
                    last_drawn: Instant::now(),
                    animating,
                    played_in,
                    played_frame: None,
                    complete,
                    upgrading: false,
                })
            }
            _ => match animations.entries.get_mut(&arrived_path) {
                // A poster whose other frames failed stays a still picture
                // instead of asking again on every frame.
                Some(Entry::Ready(playing)) => {
                    playing.upgrading = false;
                    playing.complete = true;
                    continue;
                }
                _ => Entry::Failed,
            },
        };
        animations.entries.insert(arrived_path, entry);
    }
    let now = Instant::now();
    // Refresh the animation being drawn before the sweep: its own `frame` call
    // is the only proof that it is on screen, and a sibling drawn later in this
    // same pass has not had that chance yet.
    if let Some(Entry::Ready(playing)) = animations.entries.get_mut(path) {
        playing.last_drawn = now;
    }
    animations.idle.remove(path);
    // Eviction is rate limited to one sweep per `IDLE` instead of running
    // inside every `frame` call, and a sweep only marks what it finds idle.
    // With vsync off and event-driven repaints a visible, paused animation can
    // sit longer than `IDLE` without being drawn, so a sweep cannot tell "off
    // screen" from "not visited yet in this pass": evicting either would
    // re-decode media that is still on screen and flash the poster. The mark
    // is cleared by the next `frame` call for the path, so only an animation
    // that misses a whole sweep interval undrawn is evicted. That trades up to
    // one extra `IDLE` of resident frames for a stable poster while the media
    // is visible.
    if animations
        .last_sweep
        .is_none_or(|last| now.duration_since(last) >= IDLE)
    {
        animations.last_sweep = Some(now);
        let previously_idle = std::mem::take(&mut animations.idle);
        let mut idle = HashSet::new();
        animations.entries.retain(|entry_path, entry| match entry {
            Entry::Ready(playing) if now.duration_since(playing.last_drawn) >= IDLE => {
                if previously_idle.contains(entry_path) {
                    false
                } else {
                    idle.insert(entry_path.clone());
                    true
                }
            }
            _ => true,
        });
        animations.idle = idle;
        enforce_budget(&mut animations, path, now);
    } else if uploaded {
        // New frames can exceed the budget between sweeps.
        enforce_budget(&mut animations, path, now);
    }
    match animations.entries.get_mut(path) {
        Some(Entry::Ready(playing)) => {
            let pass = ctx.cumulative_frame_nr();
            if !animate {
                if playing.played_in + 1 < pass {
                    playing.animating = false;
                    playing.playback = None;
                    playing.played_frame = None;
                }
                return Frame::Ready(playing.poster_texture());
            }
            if !playing.complete {
                playing.played_in = pass;
                playing.played_frame = None;
                // Keep showing the poster while the other frames decode.
                if !playing.upgrading {
                    match start_decode(ctx, &inbox, path, true) {
                        Start::Started => playing.upgrading = true,
                        Start::Busy => {
                            ctx.request_repaint_after(Duration::from_millis(150));
                        }
                        Start::Failed => playing.complete = true,
                    }
                }
                return Frame::Ready(playing.poster_texture());
            }
            if playing.played_in == pass
                && playing.animating
                && let Some(chosen) = playing.played_frame
            {
                return Frame::Ready(playing.frame_texture(ctx, path, chosen));
            }
            playing.played_in = pass;
            if !playing.animating {
                playing.started = now;
                playing.animating = true;
            }
            let elapsed = now.duration_since(playing.started);
            let mut position =
                Duration::from_nanos((elapsed.as_nanos() % playing.total.as_nanos()) as u64);
            let mut chosen = 0;
            let mut until_next = Duration::from_millis(40);
            for (index, (_, delay)) in playing.frames.iter().enumerate() {
                if position < *delay {
                    chosen = index;
                    until_next = *delay - position;
                    break;
                }
                position -= *delay;
            }
            playing.played_frame = Some(chosen);
            if playing.frames.len() > 1 {
                // The frame shown follows the clock, so a stepped sticker or
                // GIF skips frames rather than slowing down.
                crate::motion::request_frame_after(ctx, until_next.max(Duration::from_millis(10)));
            }
            Frame::Ready(playing.frame_texture(ctx, path, chosen))
        }
        Some(Entry::Decoding) => Frame::Pending,
        Some(Entry::Failed) => Frame::Unavailable,
        None => match start_decode(ctx, &inbox, path, animate) {
            Start::Started => {
                animations
                    .entries
                    .insert(path.to_path_buf(), Entry::Decoding);
                Frame::Pending
            }
            Start::Busy => {
                // Retry shortly when all decoder slots are busy.
                ctx.request_repaint_after(Duration::from_millis(150));
                Frame::Pending
            }
            Start::Failed => {
                animations.entries.insert(path.to_path_buf(), Entry::Failed);
                Frame::Unavailable
            }
        },
    }
}

/// Starts `path` over from its first frame now, its other frames too if
/// they are still decoding, so an audio sticker's picture keeps time with
/// its sound.
pub fn restart(ctx: &egui::Context, path: &Path) {
    let cache = cache(ctx);
    let mut animations = cache.0.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(Entry::Ready(playing)) = animations.entries.get_mut(path) {
        playing.started = Instant::now();
        playing.animating = true;
        playing.played_frame = None;
    }
}

/// Forgets what is known of `path`, a failure included, so the file there is
/// decoded afresh the next time it is drawn.
pub fn forget(ctx: &egui::Context, path: &Path) {
    let cache = cache(ctx);
    let mut animations = cache.0.lock().unwrap_or_else(|p| p.into_inner());
    animations.entries.remove(path);
    animations.idle.remove(path);
}

/// Drops everything a [`frame_with_cache`] scope holds. The idle sweep runs
/// only inside `frame`, so a scope whose only caller stopped drawing would
/// otherwise keep its textures. A decode still running delivers to the inbox
/// and is dropped by the next call, which is why a closed view calls this on
/// every pass. It takes two uncontended locks when there is nothing to drop.
pub fn release(ctx: &egui::Context, scope: egui::Id) {
    let cache = cache_for(ctx, scope);
    let inbox = inbox_for(ctx, scope);
    let mut animations = cache.0.lock().unwrap_or_else(|p| p.into_inner());
    animations.entries.clear();
    animations.idle.clear();
    inbox.0.lock().unwrap_or_else(|p| p.into_inner()).clear();
}

/// How many files a scope holds, with one placed there first when `seed`.
#[cfg(test)]
pub(crate) fn resident(ctx: &egui::Context, scope: egui::Id, seed: Option<&Path>) -> usize {
    let cache = cache_for(ctx, scope);
    let mut animations = cache.0.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(path) = seed {
        animations.entries.insert(path.to_path_buf(), Entry::Failed);
    }
    animations.entries.len()
}

/// Whether a decoder thread could be started.
enum Start {
    Started,
    /// Every decoder slot is taken; try again shortly.
    Busy,
    Failed,
}

/// Decodes `path` on a thread, every frame when `all` and otherwise only the
/// poster, and delivers the result to `inbox`.
fn start_decode(ctx: &egui::Context, inbox: &Inbox, path: &Path, all: bool) -> Start {
    if DECODING.load(std::sync::atomic::Ordering::Acquire) >= MAX_DECODERS {
        return Start::Busy;
    }
    DECODING.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let slot = DecodeSlot;
    let file = path.to_path_buf();
    let ctx = ctx.clone();
    let inbox = inbox.clone();
    let limit = if all { MAX_FRAMES } else { 1 };
    let spawned = std::thread::Builder::new()
        .name("animation-decode".into())
        .spawn(move || {
            let _slot = slot;
            // Convert decoder panics to failed results.
            let decoded =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode(&file, limit)))
                    .unwrap_or(None);
            inbox
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((file, decoded, all));
            ctx.request_repaint();
        });
    if spawned.is_err() {
        return Start::Failed;
    }
    Start::Started
}

/// MP4 playback is always available because H.264 decodes in-process.
/// Whether a WebP file's header announces an animation, without decoding it.
/// The format requires an animated file to start with a VP8X chunk whose
/// flags carry the animation bit; the ANIM chunk itself can come after a
/// colour profile, far from the start.
pub fn webp_moves(head: &[u8]) -> bool {
    if head.len() < 12 || &head[0..4] != b"RIFF" || &head[8..12] != b"WEBP" {
        return false;
    }
    let flagged = head.len() >= 21 && &head[12..16] == b"VP8X" && head[20] & 0x02 != 0;
    flagged
        || head[..head.len().min(64)]
            .windows(4)
            .any(|window| window == b"ANIM")
}

pub fn can_play_video() -> bool {
    true
}

/// Whether `ffmpeg` is available for other MP4 codecs.
fn ffmpeg_present() -> bool {
    static KNOWN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KNOWN.get_or_init(|| {
        Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// Decodes up to `limit` frames.
fn decode(path: &Path, limit: usize) -> Option<Decoded> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "jpg" | "jpeg" | "png" => decode_still(path),
        "webp" if limit == 1 => {
            decode_image(path, &extension, limit).or_else(|| decode_still(path))
        }
        "webp" | "gif" => decode_image(path, &extension, limit),
        "was" => crate::lottie::decode(path, limit).map(|frames| Decoded { frames }),
        _ => decode_video(path, limit),
    }
}

/// Strict source dimensions plus a decoder allocation allowance, applied before decoding.
fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_IMAGE_BYTES);
    limits
}

/// Read a bounded encoded source even if its file grows while it is being read.
fn image_source(path: &Path) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_IMAGE_BYTES).then_some(bytes)
}

/// Header parsing enforces dimensions before the image or WebP canvas is allocated.
fn image_reader(bytes: &[u8]) -> Option<image::ImageReader<std::io::Cursor<&[u8]>>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(image_limits());
    Some(reader)
}

/// A downloaded photo's small poster, built on the decoder thread, never the UI thread.
fn decode_still(path: &Path) -> Option<Decoded> {
    use image::ImageDecoder;
    let bytes = image_source(path)?;
    let mut decoder = image_reader(&bytes)?.into_decoder().ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut limits = image_limits();
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    let mut image = image::DynamicImage::from_decoder(decoder).ok()?;
    if image.width() > MAX_WIDTH || image.height() > MAX_WIDTH {
        image = image.thumbnail(MAX_WIDTH, MAX_WIDTH);
    }
    image.apply_orientation(orientation);
    let image = image.to_rgba8();
    Some(Decoded {
        frames: vec![(to_color_image(image), Duration::ZERO)],
    })
}

/// Decodes animated GIF with the `image` crate.
fn decode_image(path: &Path, extension: &str, limit: usize) -> Option<Decoded> {
    use image::AnimationDecoder;
    if extension != "gif" {
        return decode_webp(path, limit);
    }
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(file);
    let frames = image::codecs::gif::GifDecoder::new(reader)
        .ok()?
        .into_frames();
    let mut decoded = Vec::new();
    for frame in frames.take(limit) {
        let frame = frame.ok()?;
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let delay = Duration::from_millis(u64::from(numerator / denominator.max(1)).max(20));
        let image = frame.into_buffer();
        decoded.push((to_color_image(image), delay));
    }
    Some(Decoded { frames: decoded })
}

/// Decodes animated WebP with libwebp. It returns complete canvas frames,
/// unlike the `image` decoder, which did not apply frame disposal correctly.
fn decode_webp(path: &Path, limit: usize) -> Option<Decoded> {
    let bytes = image_source(path)?;
    let announced = webp_moves(&bytes);
    // libwebp allocates its canvas in Decoder::new, so inspect with the
    // dimension-limited header reader first, including for animated files.
    image_reader(&bytes)?.into_dimensions().ok()?;
    let decoder = webp_animation::Decoder::new(&bytes).ok()?;
    let (width, height) = decoder.dimensions();
    let mut decoded = Vec::new();
    let mut previous = 0i64;
    // A second frame tells an animation from a still, even for a poster.
    for frame in decoder.into_iter().take(limit.max(2)) {
        let image = image::RgbaImage::from_raw(width, height, frame.data().to_vec())?;
        let delay = (i64::from(frame.timestamp()) - previous).max(20) as u64;
        previous = i64::from(frame.timestamp());
        let image = if limit == 1 && (width > MAX_WIDTH || height > MAX_WIDTH) {
            image::DynamicImage::ImageRgba8(image)
                .thumbnail(MAX_WIDTH, MAX_WIDTH)
                .to_rgba8()
        } else {
            image
        };
        decoded.push((to_color_image(image), Duration::from_millis(delay)));
    }
    // A single frame is a still for the static-image path, unless the file
    // announces an animation: callers draw such a file only through this
    // path, so its one frame shows here.
    if decoded.is_empty() || (decoded.len() < 2 && !announced) {
        return None;
    }
    decoded.truncate(limit);
    Some(Decoded { frames: decoded })
}

fn to_color_image(image: image::RgbaImage) -> ColorImage {
    let image = if image.width() > MAX_WIDTH {
        let height = (image.height() * MAX_WIDTH / image.width()).max(1);
        image::imageops::resize(
            &image,
            MAX_WIDTH,
            height,
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };
    ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    )
}

/// Decodes MP4 to scaled RGBA frames with `ffmpeg`.
fn decode_video(path: &Path, limit: usize) -> Option<Decoded> {
    // Decode WhatsApp's H.264 MP4s in-process and use ffmpeg for other codecs.
    decode_mp4(path, limit).or_else(|| decode_with_ffmpeg(path, limit))
}

/// Decodes an MP4 video track in-process.
fn decode_mp4(path: &Path, limit: usize) -> Option<Decoded> {
    let file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    decode_mp4_from(std::io::BufReader::new(file), size, limit)
}

/// Decodes the video track of an MP4 of `size` bytes read from `reader`.
fn decode_mp4_from<R: std::io::Read + std::io::Seek>(
    reader: R,
    size: u64,
    limit: usize,
) -> Option<Decoded> {
    let mut mp4 = mp4::Mp4Reader::read_header(reader, size).ok()?;
    let (track_id, timescale, shift, end, sps, pps, count) = {
        let track = mp4
            .tracks()
            .values()
            .find(|track| track.track_type().ok() == Some(mp4::TrackType::Video))?;
        (
            track.track_id(),
            u64::from(track.timescale().max(1)),
            edit_shift(track) as i64,
            track.duration(),
            track.sequence_parameter_set().ok()?.to_vec(),
            track.picture_parameter_set().ok()?.to_vec(),
            track.sample_count(),
        )
    };
    let end = (end.as_nanos() * u128::from(timescale) / 1_000_000_000) as i64;
    // Flushing after every packet, the default, breaks streams with
    // B-frames: the decoder then gives up at the first one. Reordered frames
    // come out on their own and the rest with `flush_remaining`.
    let mut decoder = openh264::decoder::Decoder::with_api_config(
        openh264::OpenH264API::from_source(),
        openh264::decoder::DecoderConfig::new()
            .flush_after_decode(openh264::decoder::Flush::NoFlush),
    )
    .ok()?;
    let mut images = Vec::new();
    // Presentation times of the samples fed. H.264 returns frames in display
    // order, so sorting these lines them up with the images.
    let mut times: Vec<i64> = Vec::new();
    // Send parameter sets and samples to the decoder in Annex B format.
    let mut parameters = Vec::new();
    push_annex_b(&mut parameters, &sps);
    push_annex_b(&mut parameters, &pps);
    let _ = decoder.decode(&parameters);
    let mut truncated = false;
    let mut annex_b = Vec::new();
    for sample_id in 1..=count {
        if images.len() >= limit {
            truncated = true;
            break;
        }
        let Ok(Some(sample)) = mp4.read_sample(track_id, sample_id) else {
            break;
        };
        times.push(sample.start_time as i64 + i64::from(sample.rendering_offset));
        annex_b.clear();
        avcc_to_annex_b(&mut annex_b, &sample.bytes);
        if let Ok(Some(yuv)) = decoder.decode(&annex_b)
            && let Some(image) = frame_of(&yuv)
        {
            images.push(image);
        }
    }
    if let Ok(rest) = decoder.flush_remaining() {
        for yuv in &rest {
            if images.len() >= limit {
                truncated = true;
                break;
            }
            if let Some(image) = frame_of(yuv) {
                images.push(image);
            }
        }
    }
    if images.is_empty() {
        return None;
    }
    times.sort_unstable();
    let delay = |ticks: i64| {
        Duration::from_millis(
            (u64::try_from(ticks.max(0)).unwrap_or(0) * 1000 / timescale).clamp(20, 1000),
        )
    };
    let mut frames = Vec::with_capacity(images.len());
    for (index, image) in images.into_iter().enumerate() {
        let delay = if let Some(next) = times.get(index + 1) {
            delay(next - times[index])
        } else if truncated {
            frames
                .last()
                .map_or(Duration::from_millis(20), |(_, delay)| *delay)
        } else {
            delay(end - (times[index] - shift))
        };
        frames.push((image, delay));
    }
    Some(Decoded { frames })
}

/// What an MP4 says about itself, with a picture from its start: what the
/// message sending it carries, so it shows as a video before it is downloaded.
pub(crate) struct Poster {
    /// A frame about a second in (openings are often black), scaled down.
    /// `None` when the codec is not one decoded in-process.
    pub picture: Option<image::RgbImage>,
    pub width: u32,
    pub height: u32,
    pub seconds: u32,
}

/// Reads the size, length, and a poster frame of the MP4 in `bytes`.
pub(crate) fn poster(bytes: &[u8]) -> Option<Poster> {
    let size = bytes.len() as u64;
    let mp4 = mp4::Mp4Reader::read_header(std::io::Cursor::new(bytes), size).ok()?;
    let track = mp4
        .tracks()
        .values()
        .find(|track| track.track_type().ok() == Some(mp4::TrackType::Video))?;
    let (width, height) = (u32::from(track.width()), u32::from(track.height()));
    let seconds = mp4.duration().as_secs_f64().round() as u32;
    // A second in, within what a sixty-frame clip costs to decode.
    let frames = (track.frame_rate().round() as usize).clamp(1, 60);
    let picture = decode_mp4_from(std::io::Cursor::new(bytes), size, frames)
        .and_then(|decoded| decoded.frames.into_iter().last())
        .and_then(|(frame, _)| {
            let [frame_width, frame_height] = frame.resolution();
            let rgb = frame
                .pixels()
                .iter()
                .flat_map(|pixel| {
                    let [r, g, b, _] = pixel.to_srgba_unmultiplied();
                    [r, g, b]
                })
                .collect();
            image::RgbImage::from_raw(frame_width as u32, frame_height as u32, rgb)
        });
    (width > 0 && height > 0).then_some(Poster {
        picture,
        width,
        height,
        seconds,
    })
}

/// Frame `index` of a video (or its last, if shorter), for demo posters.
#[cfg(any(test, feature = "demo"))]
pub(crate) fn video_frame(path: &Path, index: usize) -> Option<ColorImage> {
    decode_video(path, index + 1)?
        .frames
        .pop()
        .map(|(image, _)| image)
}

/// Trims animations until the resident frames fit the budget, sparing the
/// one being drawn and any animation still playing on screen. Paused entries
/// lose their decoded frames; unseen entries are evicted.
fn enforce_budget(animations: &mut Animations, path: &Path, now: Instant) {
    let mut resident: usize = animations
        .entries
        .values()
        .map(|entry| match entry {
            Entry::Ready(playing) => playing.frames.len(),
            _ => 0,
        })
        .sum();
    while resident > MAX_RESIDENT_FRAMES {
        let victim = animations
            .entries
            .iter()
            .filter(|(entry_path, entry)| {
                entry_path.as_path() != path
                    && matches!(entry, Entry::Ready(playing)
                        if !playing.animating
                            || now.duration_since(playing.last_drawn) >= VISIBLE)
            })
            .min_by_key(|(entry_path, entry)| match entry {
                Entry::Ready(playing) => (
                    u8::from(!animations.idle.contains(*entry_path)),
                    u8::from(playing.animating),
                    playing.last_drawn,
                ),
                _ => (1, 1, now),
            })
            .map(|(entry_path, _)| entry_path.clone());
        let Some(victim) = victim else {
            break;
        };
        match animations.entries.get_mut(&victim) {
            Some(Entry::Ready(playing)) if !playing.animating && playing.frames.len() > 1 => {
                resident -= playing.frames.len() - 1;
                playing.total = playing.frames[0].1;
                playing.frames.truncate(1);
                playing.playback = None;
                playing.played_frame = None;
                playing.complete = false;
                playing.upgrading = false;
            }
            Some(Entry::Ready(playing)) => {
                resident -= playing.frames.len();
                animations.entries.remove(&victim);
            }
            _ => {
                animations.entries.remove(&victim);
            }
        }
    }
}

/// Converts and scales one decoded frame.
fn frame_of(yuv: &openh264::decoder::DecodedYUV<'_>) -> Option<ColorImage> {
    use openh264::formats::YUVSource;

    let (width, height) = yuv.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let mut rgba = vec![0u8; width * height * 4];
    yuv.write_rgba8(&mut rgba);
    let image = image::RgbaImage::from_raw(width as u32, height as u32, rgba)?;
    let out_width = (width as u32).min(MAX_WIDTH);
    let out_height = ((height as u64 * out_width as u64 / width as u64) as u32).max(1);
    let scaled = if out_width == width as u32 {
        image
    } else {
        image::imageops::resize(
            &image,
            out_width,
            out_height,
            image::imageops::FilterType::Triangle,
        )
    };
    Some(to_color_image(scaled))
}

/// Media time an MP4's edit list starts showing from, in track time units.
pub(crate) fn edit_shift(track: &mp4::Mp4Track) -> u64 {
    track
        .trak
        .edts
        .as_ref()
        .and_then(|edts| edts.elst.as_ref())
        .and_then(|elst| {
            // An empty edit, a delay before the track starts, has a
            // media time of -1.
            elst.entries
                .iter()
                .map(|entry| entry.media_time)
                .find(|&time| time != u64::from(u32::MAX) && time != u64::MAX)
        })
        .unwrap_or(0)
}

pub(crate) fn push_annex_b(out: &mut Vec<u8>, nal: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(nal);
}

/// Converts length-prefixed AVCC NAL units to Annex B start codes.
pub(crate) fn avcc_to_annex_b(out: &mut Vec<u8>, sample: &[u8]) {
    let mut rest = sample;
    while rest.len() >= 4 {
        let length = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        rest = &rest[4..];
        if length == 0 || length > rest.len() {
            break;
        }
        push_annex_b(out, &rest[..length]);
        rest = &rest[length..];
    }
}

fn decode_with_ffmpeg(path: &Path, limit: usize) -> Option<Decoded> {
    if !ffmpeg_present() {
        return None;
    }
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .ok()?;
    let dimensions = String::from_utf8_lossy(&probe.stdout);
    let mut parts = dimensions.trim().split(',');
    let width: u32 = parts.next()?.trim().parse().ok()?;
    let height: u32 = parts.next()?.trim().parse().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let out_width = width.min(MAX_WIDTH);
    // Use even dimensions and preserve aspect ratio.
    let out_height = ((height as u64 * out_width as u64 / width as u64) as u32).max(2) & !1;
    let fps = 15u32;
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-an",
            "-vf",
            &format!("fps={fps},scale={out_width}:{out_height}"),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let frame_bytes = (out_width * out_height * 4) as usize;
    let mut frames = Vec::new();
    let delay = Duration::from_millis(1000 / u64::from(fps));
    let mut buffer = vec![0u8; frame_bytes];
    while frames.len() < limit {
        if stdout.read_exact(&mut buffer).is_err() {
            break;
        }
        frames.push((
            ColorImage::from_rgba_unmultiplied([out_width as usize, out_height as usize], &buffer),
            delay,
        ));
    }
    let _ = child.kill();
    let _ = child.wait();
    (!frames.is_empty()).then_some(Decoded { frames })
}

#[cfg(test)]
mod tests {
    #[test]
    fn clipped_animation_does_not_decode_or_schedule_frames() {
        let ctx = egui::Context::default();
        let path = std::path::Path::new("offscreen.gif");
        let mut delay = Duration::ZERO;
        for index in 0..4 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(index as f64),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(200.0, 200.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let rect =
                        egui::Rect::from_min_size(egui::pos2(0.0, 1000.0), egui::vec2(50.0, 50.0));
                    assert!(matches!(
                        super::frame(ui, path, rect, true),
                        super::Frame::Pending
                    ));
                },
            );
            delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            output.textures_delta.clear();
        }
        assert!(super::cache(&ctx).0.lock().unwrap().entries.is_empty());
        assert!(
            delay > Duration::from_secs(1),
            "offscreen media requested {delay:?}"
        );
    }

    use super::*;

    #[test]
    fn small_posters_keep_their_original_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        for extension in ["jpg", "png", "webp"] {
            let path = dir.path().join(format!("small.{extension}"));
            image::RgbImage::from_pixel(64, 48, image::Rgb([80, 120, 180]))
                .save(&path)
                .unwrap();
            assert_eq!(decode(&path, 1).unwrap().frames[0].0.resolution(), [64, 48]);
        }
        let path = dir.path().join("animated.webp");
        let mut encoder = webp_animation::Encoder::new((64, 48)).unwrap();
        for (index, shade) in [40, 200].into_iter().enumerate() {
            let frame = image::RgbaImage::from_pixel(64, 48, image::Rgba([shade, 0, 0, 255]));
            encoder.add_frame(&frame, index as i32 * 100).unwrap();
        }
        std::fs::write(&path, &*encoder.finalize(200).unwrap()).unwrap();
        assert_eq!(decode(&path, 1).unwrap().frames[0].0.resolution(), [64, 48]);
    }

    /// Tall animated posters stay bounded while playback retains its previous resolution.
    #[test]
    fn animated_webp_posters_bound_both_sides_without_shrinking_playback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tall.webp");
        let mut encoder = webp_animation::Encoder::new((320, 4096)).unwrap();
        for (index, shade) in [40, 200].into_iter().enumerate() {
            let frame = image::RgbaImage::from_pixel(320, 4096, image::Rgba([shade, 0, 0, 255]));
            encoder.add_frame(&frame, index as i32 * 100).unwrap();
        }
        std::fs::write(&path, &*encoder.finalize(200).unwrap()).unwrap();
        let poster = decode(&path, 1).unwrap();
        assert_eq!(poster.frames.len(), 1);
        let size = poster.frames[0].0.resolution();
        assert!(size.into_iter().all(|side| side <= MAX_WIDTH as usize));
        assert!((size[0] as f32 / size[1] as f32 - 320.0 / 4096.0).abs() < 0.005);
        let playback = decode(&path, MAX_FRAMES).unwrap();
        assert_eq!(playback.frames.len(), 2);
        assert_eq!(playback.frames[0].0.resolution(), [320, 4096]);
        assert_eq!(poster.frames[0].1, playback.frames[0].1);
    }

    /// JPEG orientation rotates the poster's pixels, not just its reported dimensions.
    #[test]
    fn downloaded_jpeg_poster_applies_exif_orientation() {
        use image::ImageEncoder;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rotated.jpg");
        let image = image::RgbImage::from_fn(800, 400, |x, _| {
            image::Rgb(if x < 400 {
                [240, 10, 10]
            } else {
                [10, 10, 240]
            })
        });
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95);
        // Little-endian TIFF IFD: one SHORT Orientation entry, value 6 (90 degrees clockwise).
        encoder
            .set_exif_metadata(vec![
                0x49, 0x49, 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0,
                0, 0,
            ])
            .unwrap();
        encoder
            .encode(&image, 800, 400, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(&path, bytes).unwrap();
        let decoded = decode(&path, 1).unwrap();
        let poster = &decoded.frames[0].0;
        assert_eq!(poster.resolution(), [160, 320]);
        let top = poster.pixels()[80 * 160 + 80];
        let bottom = poster.pixels()[240 * 160 + 80];
        assert!(top.r() > 200 && top.b() < 30, "red rotates to the top");
        assert!(
            bottom.b() > 200 && bottom.r() < 30,
            "blue rotates to the bottom"
        );
    }

    /// Oversized PNG and animated WebP headers fail the limit check before pixel decoding.
    #[test]
    fn oversized_poster_sources_are_rejected_before_decoding() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("huge.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([80, 120, 180]))
            .save(&png)
            .unwrap();
        let mut bytes = std::fs::read(&png).unwrap();
        bytes[16..20].copy_from_slice(&10_000_u32.to_be_bytes());
        bytes[20..24].copy_from_slice(&10_000_u32.to_be_bytes());
        let mut crc = u32::MAX;
        for byte in &bytes[12..29] {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ ((crc & 1).wrapping_neg() & 0xedb8_8320);
            }
        }
        bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
        std::fs::write(&png, &bytes).unwrap();
        let webp = animated_webp(dir.path(), "huge.webp", 2);
        let mut webp_bytes = std::fs::read(&webp).unwrap();
        assert_eq!(&webp_bytes[12..16], b"VP8X");
        for start in [24, 27] {
            webp_bytes[start..start + 3].copy_from_slice(&9_999_u32.to_le_bytes()[..3]);
        }
        std::fs::write(&webp, &webp_bytes).unwrap();
        for encoded in [&bytes, &webp_bytes] {
            let dimensions = image::ImageReader::new(std::io::Cursor::new(encoded))
                .with_guessed_format()
                .unwrap()
                .into_dimensions()
                .unwrap();
            assert_eq!(dimensions, (10_000, 10_000), "a valid oversized header");
            assert!(
                matches!(
                    image_reader(encoded).unwrap().into_decoder(),
                    Err(image::ImageError::Limits(_))
                ),
                "rejected by limits before decoding pixels"
            );
        }
        assert!(decode_still(&png).is_none());
        assert!(decode_webp(&webp, 1).is_none());
        let oversized_file = dir.path().join("too-many-bytes.png");
        std::fs::File::create(&oversized_file)
            .unwrap()
            .set_len(MAX_IMAGE_BYTES + 1)
            .unwrap();
        assert!(image_source(&oversized_file).is_none());
    }

    #[test]
    fn downloaded_photos_have_small_idle_posters() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for (extension, width, height) in [("jpg", 900, 300), ("png", 300, 900), ("webp", 900, 900)]
        {
            let path = dir.path().join(format!("photo.{extension}"));
            image::RgbImage::from_pixel(width, height, image::Rgb([80, 120, 180]))
                .save(&path)
                .unwrap();
            paths.push(path);
        }
        let ctx = egui::Context::default();
        settle(&ctx, &paths, false);
        for shown in draw_all(&ctx, &paths, false) {
            let Frame::Ready(texture) = shown else {
                panic!("a photo poster")
            };
            assert!(
                texture
                    .resolution()
                    .into_iter()
                    .all(|side| side <= MAX_WIDTH as usize)
            );
        }
        let cache = cache(&ctx);
        let cached = cache.0.lock().unwrap();
        for path in &paths {
            let Some(Entry::Ready(playing)) = cached.entries.get(path) else {
                panic!("cached poster")
            };
            assert_eq!(playing.frames.len(), 1);
            assert!(!playing.animating, "a thumbnail never starts playback");
        }
        assert!(decode_still(&dir.path().join("missing.jpg")).is_none());
    }

    /// A video being sent gets its picture, size, and length from its bytes.
    #[test]
    fn a_video_says_its_size_and_length_and_shows_a_frame() {
        let bytes = include_bytes!("../tests/fixtures/video/sample.mp4");
        let poster = poster(bytes).expect("an MP4");
        assert_eq!((poster.width, poster.height, poster.seconds), (320, 180, 3));
        let picture = poster.picture.expect("H.264 decodes in-process");
        assert_eq!(picture.width() * 180, picture.height() * 320);
        // Bars of colour, not a blank frame.
        let first = picture.get_pixel(4, picture.height() / 2);
        let last = picture.get_pixel(picture.width() - 4, picture.height() / 2);
        assert_ne!(first, last);
        assert!(super::poster(b"not a video").is_none());
    }

    /// Some encoders put the pixel aspect box before the decoder's
    /// configuration in the sample entry; such a video still opens.
    #[test]
    fn a_video_with_its_aspect_box_first_still_opens() {
        let bytes = include_bytes!("../tests/fixtures/video/sample.mp4");
        let find = |name: &[u8]| {
            bytes
                .windows(4)
                .position(|window| window == name)
                .expect("the box")
                - 4
        };
        let size = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let (avcc, pasp) = (find(b"avcC"), find(b"pasp"));
        assert_eq!(avcc + size(avcc), pasp, "the fixture has them side by side");
        let end = pasp + size(pasp);
        // Swapping two neighbours changes no size or offset around them.
        let mut swapped = bytes.to_vec();
        swapped[avcc..end].copy_from_slice(&[&bytes[pasp..end], &bytes[avcc..pasp]].concat());
        let poster = poster(&swapped).expect("an MP4");
        assert_eq!((poster.width, poster.height), (320, 180));
        assert!(poster.picture.is_some(), "it decodes");
    }

    /// Verifies animated WebP frame disposal.
    #[test]
    fn a_moving_subject_leaves_no_trace_behind() {
        use webp_animation::prelude::*;
        let side = 64u32;
        let square = |x0: u32, y0: u32, color: [u8; 4]| {
            let mut frame = vec![0u8; (side * side * 4) as usize];
            for y in y0..y0 + 16 {
                for x in x0..x0 + 16 {
                    let at = ((y * side + x) * 4) as usize;
                    frame[at..at + 4].copy_from_slice(&color);
                }
            }
            frame
        };
        let mut encoder = Encoder::new((side, side)).expect("encoder");
        encoder
            .add_frame(&square(0, 0, [255, 0, 0, 255]), 0)
            .expect("frame");
        encoder
            .add_frame(&square(40, 40, [0, 255, 0, 255]), 100)
            .expect("frame");
        let webp = encoder.finalize(200).expect("finalizes");
        let dir = std::env::temp_dir().join(format!("zapfast-ghost-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("moving.webp");
        std::fs::write(&path, &webp).expect("writes");
        let decoded = decode(&path, MAX_FRAMES).expect("decodes");
        assert_eq!(decoded.frames.len(), 2);
        let second = &decoded.frames[1].0;
        let old = second.pixels()[8 * second.width() + 8];
        assert_eq!(old.a(), 0, "the first frame's square is gone: {old:?}");
        let new = second.pixels()[48 * second.width() + 48];
        assert!(new.a() > 200, "the second frame's square shows: {new:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn animated_webp_decodes_into_frames() {
        // Two frames 100 ms apart.
        let dir = std::env::temp_dir().join(format!("zapfast-anim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("two.gif");
        {
            let file = std::fs::File::create(&path).expect("file");
            let mut encoder = image::codecs::gif::GifEncoder::new(file);
            encoder
                .set_repeat(image::codecs::gif::Repeat::Infinite)
                .expect("repeat");
            for shade in [40u8, 200u8] {
                let frame = image::Frame::from_parts(
                    image::RgbaImage::from_pixel(8, 8, image::Rgba([shade, shade, shade, 255])),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(100, 1),
                );
                encoder.encode_frame(frame).expect("frame");
            }
        }
        let decoded = decode(&path, MAX_FRAMES).expect("decodes");
        assert_eq!(decoded.frames.len(), 2);
        assert_eq!(decoded.frames[0].1, Duration::from_millis(100));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_variable_duration_mp4_with_b_frames_keeps_its_timing() {
        if !can_play_video() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("zapfast-mp4-vfr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("variable.mp4");
        let made = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=3:size=64x48:rate=10",
                "-vf",
                "select='not(eq(mod(n,6),2))*not(eq(mod(n,6),4))*not(eq(mod(n,6),5))'",
                "-fps_mode",
                "vfr",
            ])
            .args(["-c:v", "libx264", "-bf", "2", "-pix_fmt", "yuv420p"])
            .arg(&path)
            .status()
            .is_ok_and(|status| status.success());
        if !made {
            // Skip when this ffmpeg lacks the encoder.
            return;
        }
        let decoded = decode(&path, MAX_FRAMES).expect("decodes");
        let delays: Vec<u128> = decoded
            .frames
            .iter()
            .map(|(_, delay)| delay.as_millis())
            .collect();
        // The frames are 100, 200, and 300 ms apart in display order.
        // Decode order would put the durations in a different order.
        assert_eq!(
            delays,
            [
                100, 200, 300, 100, 200, 300, 100, 200, 300, 100, 200, 300, 100, 200, 100
            ]
        );
        assert_eq!(decoded.frames.len(), 15);
        assert_eq!(decoded.frames[0].0.resolution(), [64, 48]);
        let total: Duration = decoded.frames.iter().map(|(_, delay)| *delay).sum();
        assert_eq!(total, Duration::from_millis(2800), "the whole loop plays");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_still_webp_is_not_an_animation() {
        let dir = std::env::temp_dir().join(format!("zapfast-still-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("still.webp");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
            .save(&path)
            .expect("saves");
        assert!(decode(&path, MAX_FRAMES).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_webp_announcing_an_animation_shows_its_only_frame() {
        // Some sticker makers wrap one still frame in the animation container.
        let dir = std::env::temp_dir().join(format!("zapfast-one-frame-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let still = dir.join("still.webp");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
            .save(&still)
            .expect("saves");
        let bytes = std::fs::read(&still).expect("reads");
        // The still's bitstream chunk becomes the animation's one frame.
        let mut at = 12;
        let bitstream = loop {
            let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().expect("size")) as usize;
            let end = (at + 8 + size + size % 2).min(bytes.len());
            if matches!(&bytes[at..at + 4], b"VP8L" | b"VP8 ") {
                break &bytes[at..end];
            }
            at = end;
        };
        let chunk = |tag: &[u8], payload: &[u8]| {
            let mut out = tag.to_vec();
            out.extend((payload.len() as u32).to_le_bytes());
            out.extend(payload);
            if !payload.len().is_multiple_of(2) {
                out.push(0);
            }
            out
        };
        // Canvas and frame are 4x4, written as width - 1 and height - 1.
        let side = [3u8, 0, 0];
        let mut header = vec![0x12u8, 0, 0, 0];
        header.extend(side);
        header.extend(side);
        let mut frame = vec![0u8; 6];
        frame.extend(side);
        frame.extend(side);
        frame.extend([100, 0, 0, 0]);
        frame.extend(bitstream);
        let mut body = b"WEBP".to_vec();
        body.extend(chunk(b"VP8X", &header));
        body.extend(chunk(b"ANIM", &[0; 6]));
        body.extend(chunk(b"ANMF", &frame));
        let mut webp = b"RIFF".to_vec();
        webp.extend((body.len() as u32).to_le_bytes());
        webp.extend(body);
        assert!(webp_moves(&webp));
        let path = dir.join("one-frame.webp");
        std::fs::write(&path, &webp).expect("writes");
        let decoded = decode(&path, MAX_FRAMES).expect("decodes");
        assert_eq!(decoded.frames.len(), 1);
        assert!(decode(&still, MAX_FRAMES).is_none(), "a plain still is not");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_paused_animation_stays_idle_and_restarts_at_the_first_frame() {
        let ctx = egui::Context::default();
        let path = PathBuf::from("paused.gif");
        let frames: Vec<_> = [egui::Color32::WHITE, egui::Color32::BLACK]
            .into_iter()
            .map(|color| {
                (
                    Arc::new(ColorImage::new([1, 1], vec![color])),
                    Duration::from_secs(60),
                )
            })
            .collect();
        let poster = ctx.load_texture("paused", Arc::clone(&frames[0].0), TextureOptions::LINEAR);
        let first = poster.id();
        cache(&ctx)
            .0
            .lock()
            .expect("animation cache")
            .entries
            .insert(
                path.clone(),
                Entry::Ready(Playing {
                    frames,
                    poster,
                    poster_dirty: false,
                    playback: None,
                    total: Duration::from_secs(120),
                    // Without a playback-state reset, the next animated pass
                    // would land halfway through the second frame.
                    started: Instant::now() - Duration::from_secs(90),
                    last_drawn: Instant::now(),
                    animating: false,
                    played_in: 0,
                    played_frame: None,
                    complete: true,
                    upgrading: false,
                }),
            );
        // Settle texture uploads before checking the paused frame itself.
        for _ in 0..3 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
        }
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(frame(ui, &path, rect, false), Frame::Ready(_)));
            },
        );
        let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        output.textures_delta.clear();
        assert!(
            delay > Duration::from_secs(1),
            "a paused frame requested another repaint after {delay:?}"
        );

        let mut resumed = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
            if let Frame::Ready(texture) = frame(ui, &path, rect, true) {
                resumed = Some(texture.id());
            }
        });
        output.textures_delta.clear();
        assert_eq!(resumed, Some(first));
        let store = cache(&ctx);
        let animations = store.0.lock().expect("animation cache");
        let Some(Entry::Ready(playing)) = animations.entries.get(&path) else {
            panic!("the resumed animation is cached");
        };
        assert_eq!(playing.played_frame, Some(0));
    }

    #[test]
    fn a_visible_animation_is_not_evicted_or_redecoded_while_idle() {
        let ctx = egui::Context::default();
        let path = PathBuf::from("idle-visible.gif");
        let frames: Vec<_> = [egui::Color32::WHITE, egui::Color32::BLACK]
            .into_iter()
            .map(|color| {
                (
                    Arc::new(ColorImage::new([1, 1], vec![color])),
                    Duration::from_secs(60),
                )
            })
            .collect();
        let poster = ctx.load_texture(
            "idle-visible",
            Arc::clone(&frames[0].0),
            TextureOptions::LINEAR,
        );
        let first = poster.id();
        cache(&ctx)
            .0
            .lock()
            .expect("animation cache")
            .entries
            .insert(
                path.clone(),
                Entry::Ready(Playing {
                    frames,
                    poster,
                    poster_dirty: false,
                    playback: None,
                    total: Duration::from_secs(120),
                    started: Instant::now(),
                    // A visible animation whose last draw was long ago: with
                    // event-driven repaints it can go this long without a frame.
                    last_drawn: Instant::now() - IDLE - Duration::from_secs(10),
                    animating: false,
                    played_in: 0,
                    played_frame: None,
                    complete: true,
                    upgrading: false,
                }),
            );
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(frame(ui, &path, rect, false), Frame::Ready(_)));
            },
        );
        output.textures_delta.clear();
        // Still decoded, same first frame: not evicted, not re-decoded.
        let store = cache(&ctx);
        let animations = store.0.lock().expect("animation cache");
        let entries = &animations.entries;
        let Entry::Ready(playing) = entries.get(&path).expect("still cached") else {
            panic!("the visible animation was evicted");
        };
        assert_eq!(playing.poster.id(), first);
    }

    #[test]
    fn an_unseen_animation_is_evicted_after_idle() {
        let ctx = egui::Context::default();
        let stale = PathBuf::from("stale.gif");
        let fresh = PathBuf::from("fresh.gif");
        let make_playing = |name: &str, last_drawn: Instant| {
            let frames: Vec<_> = [egui::Color32::WHITE, egui::Color32::BLACK]
                .into_iter()
                .map(|color| {
                    (
                        Arc::new(ColorImage::new([1, 1], vec![color])),
                        Duration::from_secs(60),
                    )
                })
                .collect();
            let poster = ctx.load_texture(name, Arc::clone(&frames[0].0), TextureOptions::LINEAR);
            Playing {
                frames,
                poster,
                poster_dirty: false,
                playback: None,
                total: Duration::from_secs(120),
                started: Instant::now(),
                last_drawn,
                animating: false,
                played_in: 0,
                played_frame: None,
                complete: true,
                upgrading: false,
            }
        };
        cache(&ctx)
            .0
            .lock()
            .expect("animation cache")
            .entries
            .insert(
                stale.clone(),
                Entry::Ready(make_playing(
                    "stale",
                    Instant::now() - IDLE - Duration::from_secs(10),
                )),
            );
        cache(&ctx)
            .0
            .lock()
            .expect("animation cache")
            .entries
            .insert(
                fresh.clone(),
                Entry::Ready(make_playing("fresh", Instant::now())),
            );
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(frame(ui, &fresh, rect, false), Frame::Ready(_)));
            },
        );
        output.textures_delta.clear();
        // A sweep cannot tell an animation that is off screen from one that has
        // not had its `frame` call yet in this pass, so it only marks what it
        // finds idle.
        {
            let store = cache(&ctx);
            let animations = store.0.lock().expect("animation cache");
            assert!(
                animations.entries.contains_key(&stale),
                "the first sweep only marks the unseen animation"
            );
            assert!(
                animations.idle.contains(&stale),
                "the unseen path is marked"
            );
        }
        // A whole sweep later it is still undrawn, so it is evicted.
        {
            let store = cache(&ctx);
            let mut animations = store.0.lock().expect("animation cache");
            animations.last_sweep = Some(Instant::now() - IDLE - Duration::from_secs(10));
            let Entry::Ready(playing) = animations
                .entries
                .get_mut(&stale)
                .expect("the marked animation is still cached")
            else {
                panic!("the unseen animation was evicted before its second sweep");
            };
            playing.last_drawn = Instant::now() - IDLE - Duration::from_secs(20);
        }
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(frame(ui, &fresh, rect, false), Frame::Ready(_)));
            },
        );
        output.textures_delta.clear();
        let store = cache(&ctx);
        let animations = store.0.lock().expect("animation cache");
        assert!(
            animations.entries.contains_key(&fresh),
            "the drawn animation stays"
        );
        assert!(
            !animations.entries.contains_key(&stale),
            "an unseen animation must be evicted once it misses a sweep"
        );
    }

    #[test]
    fn frames_arriving_between_sweeps_still_respect_the_budget() {
        let ctx = egui::Context::default();
        let old = PathBuf::from("old.gif");
        let new = PathBuf::from("new.gif");
        let count = MAX_RESIDENT_FRAMES / 2 + 1;
        let frames: Vec<_> = (0..count)
            .map(|_| {
                (
                    Arc::new(ColorImage::new([1, 1], vec![egui::Color32::WHITE])),
                    Duration::from_millis(50),
                )
            })
            .collect();
        let poster = ctx.load_texture("old", Arc::clone(&frames[0].0), TextureOptions::LINEAR);
        let old_poster_id = poster.id();
        let old_playback =
            ctx.load_texture("old#play", Arc::clone(&frames[1].0), TextureOptions::LINEAR);
        {
            let store = cache(&ctx);
            let mut animations = store.0.lock().expect("animation cache");
            animations.entries.insert(
                old.clone(),
                Entry::Ready(Playing {
                    frames,
                    poster,
                    poster_dirty: false,
                    playback: Some((old_playback, 1)),
                    total: Duration::from_secs(10),
                    started: Instant::now(),
                    last_drawn: Instant::now() - Duration::from_secs(1),
                    animating: false,
                    played_in: 0,
                    played_frame: Some(1),
                    complete: true,
                    upgrading: false,
                }),
            );
            // No sweep is due during this frame.
            animations.last_sweep = Some(Instant::now());
        }
        inbox(&ctx).0.lock().expect("inbox").push((
            new.clone(),
            Some(Decoded {
                frames: (0..count)
                    .map(|_| {
                        (
                            ColorImage::new([1, 1], vec![egui::Color32::BLACK]),
                            Duration::from_millis(50),
                        )
                    })
                    .collect(),
            }),
            true,
        ));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(frame(ui, &new, rect, false), Frame::Ready(_)));
            },
        );
        output.textures_delta.clear();
        let store = cache(&ctx);
        let animations = store.0.lock().expect("animation cache");
        assert!(
            animations.entries.contains_key(&new),
            "the drawn animation stays"
        );
        // The old animation was drawn a second ago and may still be on
        // screen, so it keeps its poster instead of flashing a placeholder,
        // while dropping its playback texture.
        let Some(Entry::Ready(old_entry)) = animations.entries.get(&old) else {
            panic!("a recently drawn animation keeps its poster");
        };
        assert_eq!(old_entry.frames.len(), 1);
        assert_eq!(old_entry.poster.id(), old_poster_id);
        assert!(
            old_entry.playback.is_none(),
            "truncating to poster drops the playback texture"
        );
        assert!(old_entry.played_frame.is_none());
        assert!(!old_entry.complete, "it decodes again when it next plays");
        drop(animations);
        // Drawing the truncated entry paused reuses its poster without uploading.
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(
                    frame(ui, &old, rect, false),
                    Frame::Ready(tex) if tex.id() == old_poster_id
                ));
            },
        );
        assert!(
            output.textures_delta.set.is_empty(),
            "poster remained intact without re-upload"
        );
        output.textures_delta.clear();
    }

    #[test]
    fn a_visible_playing_animation_keeps_its_frames_past_the_budget() {
        let ctx = egui::Context::default();
        let old = PathBuf::from("visible-old.gif");
        let new = PathBuf::from("visible-new.gif");
        let count = MAX_RESIDENT_FRAMES / 2 + 1;
        let old_frames: Vec<_> = (0..count)
            .map(|_| {
                (
                    Arc::new(ColorImage::new([1, 1], vec![egui::Color32::WHITE])),
                    Duration::from_millis(50),
                )
            })
            .collect();
        let old_poster = ctx.load_texture(
            "visible-old",
            Arc::clone(&old_frames[0].0),
            TextureOptions::LINEAR,
        );
        {
            let store = cache(&ctx);
            let mut animations = store.0.lock().expect("animation cache");
            animations.entries.insert(
                old.clone(),
                Entry::Ready(Playing {
                    frames: old_frames,
                    poster: old_poster,
                    poster_dirty: false,
                    playback: None,
                    total: Duration::from_secs(10),
                    started: Instant::now(),
                    last_drawn: Instant::now(),
                    animating: true,
                    played_in: 0,
                    played_frame: None,
                    complete: true,
                    upgrading: false,
                }),
            );
            // No sweep is due during this frame.
            animations.last_sweep = Some(Instant::now());
        }
        inbox(&ctx).0.lock().expect("inbox").push((
            new.clone(),
            Some(Decoded {
                frames: (0..count)
                    .map(|_| {
                        (
                            ColorImage::new([1, 1], vec![egui::Color32::BLACK]),
                            Duration::from_millis(50),
                        )
                    })
                    .collect(),
            }),
            true,
        ));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(frame(ui, &new, rect, true), Frame::Ready(_)));
            },
        );
        output.textures_delta.clear();
        let store = cache(&ctx);
        let animations = store.0.lock().expect("animation cache");
        for path in [&old, &new] {
            let Some(Entry::Ready(playing)) = animations.entries.get(path) else {
                panic!("{} is not resident", path.display());
            };
            assert_eq!(
                playing.frames.len(),
                count,
                "a playing animation on screen keeps every frame"
            );
        }
        assert!(
            animations
                .entries
                .values()
                .map(|entry| match entry {
                    Entry::Ready(playing) => playing.frames.len(),
                    _ => 0,
                })
                .sum::<usize>()
                > MAX_RESIDENT_FRAMES,
            "the budget gives way to what is on screen"
        );
    }

    /// Releasing a scope frees its textures and anything still to upload,
    /// and leaves the shared cache alone.
    #[test]
    fn releasing_a_scope_drops_its_frames_and_only_its_own() {
        let ctx = egui::Context::default();
        let scope = egui::Id::unique("released");
        let default = egui::Id::unique("default");
        let decoded = || Decoded {
            frames: vec![(
                ColorImage::new([1, 1], vec![egui::Color32::WHITE]),
                Duration::from_millis(50),
            )],
        };
        let path = PathBuf::from("released.gif");
        for id in [scope, default] {
            let delivery = (path.clone(), Some(decoded()), true);
            inbox_for(&ctx, id).0.lock().unwrap().push(delivery);
        }
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(
                    frame_with_cache(ui, &path, rect, true, scope),
                    Frame::Ready(_)
                ));
                assert!(matches!(frame(ui, &path, rect, true), Frame::Ready(_)));
            },
        );
        output.textures_delta.clear();
        let resident = |id| cache_for(&ctx, id).0.lock().unwrap().entries.len();
        assert_eq!((resident(scope), resident(default)), (1, 1));

        let late = (path.clone(), Some(decoded()), true);
        inbox_for(&ctx, scope).0.lock().unwrap().push(late);
        release(&ctx, scope);
        assert_eq!((resident(scope), resident(default)), (0, 1));
        assert!(inbox_for(&ctx, scope).0.lock().unwrap().is_empty());
    }

    /// WhatsApp stickers can carry their EXIF metadata ahead of the animation.
    #[test]
    fn a_sticker_with_metadata_before_its_frames_still_plays() {
        let dir = tempfile::tempdir().expect("temp");
        let plain = std::fs::read(animated_webp(dir.path(), "plain.webp", 3)).expect("reads");
        assert_eq!(&plain[12..16], b"VP8X");
        let mut bytes = plain[..30].to_vec();
        bytes[20] |= 0x08;
        bytes.extend_from_slice(b"EXIF");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(b"MM\0*\0\0\0\x08");
        bytes.extend_from_slice(&plain[30..]);
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        let path = dir.path().join("sticker.webp");
        std::fs::write(&path, &bytes).expect("writes");
        assert!(webp_moves(&bytes));
        let decoded = decode(&path, MAX_FRAMES).expect("decodes");
        assert_eq!(decoded.frames.len(), 3);
    }

    #[test]
    fn a_webp_moves_when_its_header_says_so() {
        // A colour profile ahead of the animation chunk, as other apps write.
        let mut moving = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x22\0\0\0\0\0\0\0\0\0".to_vec();
        moving.extend_from_slice(b"ICCP\x00\x01\0\0");
        moving.extend(std::iter::repeat_n(0u8, 256));
        moving.extend_from_slice(b"ANIM");
        assert!(webp_moves(&moving[..64]), "the VP8X flag is enough");
        let still = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x10\0\0\0\0\0\0\0\0\0";
        assert!(!webp_moves(still), "alpha alone is not motion");
        assert!(!webp_moves(b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\x02\0\0\0"));
        assert!(webp_moves(b"RIFF\0\0\0\0WEBPANIM"));
        assert!(!webp_moves(b"GIF89aANIM"));
        assert!(!webp_moves(b"RIFF"));
    }

    /// An animated WebP of `count` 8x8 frames that all differ.
    fn animated_webp(dir: &Path, name: &str, count: i32) -> PathBuf {
        let mut encoder = webp_animation::Encoder::new((8, 8)).expect("encoder");
        for index in 0..count {
            let shade = (index * 255 / count) as u8;
            let frame =
                image::RgbaImage::from_pixel(8, 8, image::Rgba([shade, 0, 255 - shade, 255]));
            encoder.add_frame(&frame, index * 40).expect("frame");
        }
        let webp = encoder.finalize(count * 40).expect("finalizes");
        let path = dir.join(name);
        std::fs::write(&path, &*webp).expect("writes");
        path
    }

    /// Draws `paths` side by side, on screen, returning what each showed.
    fn draw_all(ctx: &egui::Context, paths: &[PathBuf], animate: bool) -> Vec<Frame> {
        let mut shown = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.horizontal(|ui| {
                    for path in paths {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                        shown.push(frame(ui, path, rect, animate));
                    }
                });
            },
        );
        output.textures_delta.clear();
        shown
    }

    /// A sticker playing in one place keeps playing while the same file is
    /// drawn paused elsewhere in the same pass, as a chat bubble is behind the
    /// sticker viewer.
    #[test]
    fn a_paused_copy_does_not_hold_a_playing_one_on_its_first_frame() {
        let dir = tempfile::tempdir().expect("temp");
        let path = animated_webp(dir.path(), "shared.webp", 4);
        let ctx = egui::Context::default();
        let mut bubble_ids = HashSet::new();
        let mut playback_ids = HashSet::new();
        let mut pass = || {
            let mut bubble_id = None;
            let mut playing_id = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 200.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    ui.horizontal(|ui| {
                        let (bubble, _) =
                            ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                        if let Frame::Ready(texture) = frame(ui, &path, bubble, false) {
                            bubble_id = Some(texture.id());
                        }
                        let (viewer, _) =
                            ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                        if let Frame::Ready(texture) = frame(ui, &path, viewer, true) {
                            playing_id = Some(texture.id());
                        }
                    });
                },
            );
            output.textures_delta.clear();
            if let Some(id) = bubble_id {
                bubble_ids.insert(id);
            }
            if let Some(id) = playing_id
                && let Some(Entry::Ready(playing)) =
                    cache(&ctx).0.lock().unwrap().entries.get(&path)
                && let Some(index) = playing.played_frame
            {
                if index > 0 {
                    playback_ids.insert(id);
                }
                return Some(index);
            }
            None
        };
        let mut seen = HashSet::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while seen.len() < 3 && Instant::now() < deadline {
            seen.extend(pass());
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(seen.len() >= 3, "the viewer showed {} frames", seen.len());
        assert_eq!(bubble_ids.len(), 1, "the paused copy stays on its poster");
        assert_eq!(
            playback_ids.len(),
            1,
            "one playback GPU texture is reused across non-zero frames"
        );
        assert_ne!(bubble_ids, playback_ids);
    }

    /// Draws until every path shows a frame, or panics after a few seconds.
    fn settle(ctx: &egui::Context, paths: &[PathBuf], animate: bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !draw_all(ctx, paths, animate)
            .iter()
            .all(|shown| matches!(shown, Frame::Ready(_)))
        {
            assert!(Instant::now() < deadline, "the animations never settled");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn paused_stickers_beyond_the_frame_budget_stay_on_screen() {
        // A sticker picker full of animated stickers holds more frames than
        // the budget. Fully decoded, each arrival evicted a tile still on
        // screen, which decoded again and evicted another: tiles flickered
        // between the sticker and its placeholder for as long as the picker
        // stayed open (#165).
        let dir = std::env::temp_dir().join(format!("zapfast-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let per_file = 80;
        let paths: Vec<_> = (0..MAX_RESIDENT_FRAMES / per_file as usize + 2)
            .map(|index| animated_webp(&dir, &format!("tile-{index}.webp"), per_file))
            .collect();
        let ctx = egui::Context::default();
        settle(&ctx, &paths, false);
        for _ in 0..30 {
            let shown = draw_all(&ctx, &paths, false);
            assert!(
                shown.iter().all(|shown| matches!(shown, Frame::Ready(_))),
                "a visible paused sticker fell back to its placeholder"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let store = cache(&ctx);
        let animations = store.0.lock().expect("animation cache");
        for path in &paths {
            let Some(Entry::Ready(playing)) = animations.entries.get(path) else {
                panic!("{} is not resident", path.display());
            };
            assert_eq!(playing.frames.len(), 1, "a paused sticker holds its poster");
        }
        drop(animations);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_poster_plays_every_frame_without_a_placeholder_in_between() {
        let dir = std::env::temp_dir().join(format!("zapfast-poster-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let paths = vec![animated_webp(&dir, "hover.webp", 3)];
        let ctx = egui::Context::default();
        settle(&ctx, &paths, false);
        let poster = match &draw_all(&ctx, &paths, false)[0] {
            Frame::Ready(texture) => texture.id(),
            _ => panic!("the poster is resident"),
        };
        // Hovering shows the poster until the other frames arrive.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let shown = draw_all(&ctx, &paths, true);
            let Frame::Ready(texture) = &shown[0] else {
                panic!("playing a poster showed a placeholder");
            };
            let complete = matches!(
                cache(&ctx).0.lock().expect("cache").entries.get(&paths[0]),
                Some(Entry::Ready(playing)) if playing.complete
            );
            if complete {
                break;
            }
            assert_eq!(texture.id(), poster);
            assert!(Instant::now() < deadline, "the other frames never arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
        let store = cache(&ctx);
        let animations = store.0.lock().expect("animation cache");
        let Some(Entry::Ready(playing)) = animations.entries.get(&paths[0]) else {
            panic!("the animation is resident");
        };
        assert_eq!(playing.frames.len(), 3);
        drop(animations);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An audio sticker's sound can start over its poster. The other frames
    /// arrive later and must pick up where the sound already is.
    #[test]
    fn frames_arriving_after_a_restart_keep_time_from_the_restart() {
        let ctx = egui::Context::default();
        let path = PathBuf::from("sounding.webp");
        let still = |color| ColorImage::new([1, 1], vec![color]);
        let deliver = |frames, complete| {
            let delivery = (path.clone(), Some(Decoded { frames }), complete);
            inbox(&ctx).0.lock().unwrap().push(delivery);
        };
        let draw = |animate| {
            let mut shown = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(200.0, 200.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                    if let Frame::Ready(texture) = frame(ui, &path, rect, animate) {
                        shown = Some(texture.id());
                    }
                },
            );
            output.textures_delta.clear();
            shown
        };
        deliver(
            vec![(still(egui::Color32::WHITE), Duration::from_millis(50))],
            false,
        );
        let poster_id = draw(false).expect("the poster is resident");
        restart(&ctx, &path);
        std::thread::sleep(Duration::from_millis(100));
        deliver(
            vec![
                (still(egui::Color32::WHITE), Duration::from_millis(50)),
                (still(egui::Color32::BLACK), Duration::from_secs(60)),
            ],
            true,
        );
        let shown = draw(true);
        let (kept_poster, playback_info) = match cache(&ctx).0.lock().unwrap().entries.get(&path) {
            Some(Entry::Ready(playing)) => (
                playing.poster.id(),
                playing.playback.as_ref().map(|(tex, idx)| (tex.id(), *idx)),
            ),
            _ => panic!("the animation is resident"),
        };
        assert_eq!(
            kept_poster, poster_id,
            "upgrading preserves the poster texture"
        );
        assert_eq!(
            playback_info.map(|(_, idx)| idx),
            Some(1),
            "the picture keeps time with the sound"
        );
        assert_eq!(shown, playback_info.map(|(id, _)| id));
    }

    #[test]
    fn a_sibling_drawn_in_the_same_pass_survives_the_sweep() {
        // Two paused animations that are both on screen and both past `IDLE`,
        // the state an event-driven repaint wakes up in. The first item's
        // `frame` call runs the sweep and must not evict the second before that
        // item's own call in this pass, which would re-decode it and flash the
        // poster: exactly the flicker this module avoids.
        let ctx = egui::Context::default();
        let first_path = PathBuf::from("sibling-first.gif");
        let second_path = PathBuf::from("sibling-second.gif");
        let make_frames = || {
            [egui::Color32::WHITE, egui::Color32::BLACK]
                .into_iter()
                .map(|color| {
                    (
                        Arc::new(ColorImage::new([1, 1], vec![color])),
                        Duration::from_secs(60),
                    )
                })
                .collect::<Vec<_>>()
        };
        let mut first_textures = Vec::new();
        for (name, path) in [("first", &first_path), ("second", &second_path)] {
            let playing_frames = make_frames();
            let poster = ctx.load_texture(
                name,
                Arc::clone(&playing_frames[0].0),
                TextureOptions::LINEAR,
            );
            first_textures.push(poster.id());
            cache(&ctx)
                .0
                .lock()
                .expect("animation cache")
                .entries
                .insert(
                    path.clone(),
                    Entry::Ready(Playing {
                        frames: playing_frames,
                        poster,
                        poster_dirty: false,
                        playback: None,
                        total: Duration::from_secs(120),
                        started: Instant::now(),
                        last_drawn: Instant::now() - IDLE - Duration::from_secs(10),
                        animating: false,
                        played_in: 0,
                        played_frame: None,
                        complete: true,
                        upgrading: false,
                    }),
                );
        }
        // The next `frame` call is due to sweep.
        cache(&ctx).0.lock().expect("animation cache").last_sweep =
            Some(Instant::now() - IDLE - Duration::from_secs(10));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(
                    frame(ui, &first_path, rect, false),
                    Frame::Ready(_)
                ));
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(
                    frame(ui, &second_path, rect, false),
                    Frame::Ready(_)
                ));
            },
        );
        output.textures_delta.clear();
        let store = cache(&ctx);
        let animations = store.0.lock().expect("animation cache");
        let Entry::Ready(second) = animations
            .entries
            .get(&second_path)
            .expect("the sibling survives the sweep the first draw triggered")
        else {
            panic!("the second animation was evicted before its own frame call");
        };
        assert_eq!(
            second.poster.id(),
            first_textures[1],
            "the sibling keeps its decoded frames instead of re-decoding"
        );
    }

    /// A multi-frame animation uses its poster texture for frame 0 and allocates
    /// a single reusable playback GPU texture for frames 1..N.
    #[test]
    fn multi_frame_animation_reuses_poster_and_playback_textures() {
        let ctx = egui::Context::default();
        // Flush egui's initial font-atlas texture before tracking animation uploads.
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
        }
        let path = PathBuf::from("multi-frame.gif");
        let colors = [
            egui::Color32::from_rgb(200, 10, 10),
            egui::Color32::from_rgb(10, 200, 10),
            egui::Color32::from_rgb(10, 10, 200),
            egui::Color32::from_rgb(200, 200, 10),
            egui::Color32::from_rgb(200, 10, 200),
        ];
        let step = Duration::from_secs(1);
        let decoded = Decoded {
            frames: colors
                .iter()
                .map(|&color| (ColorImage::new([1, 1], vec![color]), step))
                .collect(),
        };
        inbox(&ctx)
            .0
            .lock()
            .expect("inbox")
            .push((path.clone(), Some(decoded), true));

        let mut allocated = HashSet::new();
        let mut draw_step = |expected_index: usize, expected_upload: Option<egui::Color32>| {
            let mut returned_id = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(200.0, 200.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                    if let Frame::Ready(texture) = frame(ui, &path, rect, true) {
                        returned_id = Some(texture.id());
                    }
                },
            );
            let id = returned_id.expect("animation frame is ready");
            allocated.insert(id);
            match expected_upload {
                Some(expected_color) => {
                    assert_eq!(
                        output.textures_delta.set.len(),
                        1,
                        "frame {expected_index} uploads once"
                    );
                    let (&delta_id, deltas) = output.textures_delta.set.iter().next().unwrap();
                    allocated.insert(delta_id);
                    assert_eq!(delta_id, id);
                    assert_eq!(deltas.len(), 1);
                    let egui::ImageData::Color(image) = &deltas[0].image;
                    assert_eq!(image.pixels()[0], expected_color);
                }
                None => {
                    assert!(
                        output.textures_delta.set.is_empty(),
                        "frame {expected_index} emits no redundant texture upload"
                    );
                }
            }
            output.textures_delta.clear();
            let store = cache(&ctx);
            let animations = store.0.lock().expect("animation cache");
            let Some(Entry::Ready(playing)) = animations.entries.get(&path) else {
                panic!("animation entry is resident");
            };
            assert_eq!(playing.played_frame, Some(expected_index));
            id
        };

        let poster_id = draw_step(0, Some(colors[0]));
        // Re-drawing while still on frame 0 emits no redundant upload.
        assert_eq!(draw_step(0, None), poster_id);

        // Advance to frame 1: lazily allocates the single playback texture.
        {
            let store = cache(&ctx);
            let mut animations = store.0.lock().expect("animation cache");
            let Some(Entry::Ready(playing)) = animations.entries.get_mut(&path) else {
                panic!("animation entry is resident");
            };
            playing.started -= step;
        }
        let playback_id = draw_step(1, Some(colors[1]));
        assert_ne!(playback_id, poster_id);
        // Re-drawing while still on frame 1 emits no redundant upload.
        assert_eq!(draw_step(1, None), playback_id);

        // Frames 2..N reuse `playback_id` in place.
        for (index, &color) in colors.iter().enumerate().skip(2) {
            {
                let store = cache(&ctx);
                let mut animations = store.0.lock().expect("animation cache");
                let Some(Entry::Ready(playing)) = animations.entries.get_mut(&path) else {
                    panic!("animation entry is resident");
                };
                playing.started -= step;
            }
            assert_eq!(draw_step(index, Some(color)), playback_id);
        }

        // Wrapping back to frame 0 reuses `poster_id` with zero GPU upload.
        {
            let store = cache(&ctx);
            let mut animations = store.0.lock().expect("animation cache");
            let Some(Entry::Ready(playing)) = animations.entries.get_mut(&path) else {
                panic!("animation entry is resident");
            };
            playing.started -= step;
        }
        assert_eq!(draw_step(0, None), poster_id);

        // Advancing to frame 1 again updates `playback_id` in place.
        {
            let store = cache(&ctx);
            let mut animations = store.0.lock().expect("animation cache");
            let Some(Entry::Ready(playing)) = animations.entries.get_mut(&path) else {
                panic!("animation entry is resident");
            };
            playing.started -= step;
        }
        assert_eq!(draw_step(1, Some(colors[1])), playback_id);
        assert_eq!(
            allocated.len(),
            2,
            "multi-frame playback allocated {} GPU textures instead of poster + playback (2)",
            allocated.len()
        );
    }

    /// A paused copy and a playing copy drawn in the same pass keep distinct
    /// textures when playing a non-zero frame and emit zero redundant uploads,
    /// regardless of draw order.
    #[test]
    fn paused_and_playing_draws_in_the_same_pass_stay_isolated_in_either_order() {
        for paused_first in [true, false] {
            let ctx = egui::Context::default();
            for _ in 0..2 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
                output.textures_delta.clear();
            }
            let path = PathBuf::from(format!("same-pass-{paused_first}.gif"));
            let colors = [
                egui::Color32::from_rgb(200, 10, 10),
                egui::Color32::from_rgb(10, 200, 10),
                egui::Color32::from_rgb(10, 10, 200),
            ];
            let step = Duration::from_secs(1);
            inbox(&ctx).0.lock().expect("inbox").push((
                path.clone(),
                Some(Decoded {
                    frames: colors
                        .iter()
                        .map(|&color| (ColorImage::new([1, 1], vec![color]), step))
                        .collect(),
                }),
                true,
            ));

            let run_pair = || {
                let mut paused_id = None;
                let mut playing_id = None;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(200.0, 200.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let (r1, _) =
                            ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                        let (r2, _) =
                            ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                        if paused_first {
                            if let Frame::Ready(tex) = frame(ui, &path, r1, false) {
                                paused_id = Some(tex.id());
                            }
                            if let Frame::Ready(tex) = frame(ui, &path, r2, true) {
                                playing_id = Some(tex.id());
                            }
                        } else {
                            if let Frame::Ready(tex) = frame(ui, &path, r1, true) {
                                playing_id = Some(tex.id());
                            }
                            if let Frame::Ready(tex) = frame(ui, &path, r2, false) {
                                paused_id = Some(tex.id());
                            }
                        }
                    },
                );
                let deltas = std::mem::take(&mut output.textures_delta.set);
                output.textures_delta.clear();
                (
                    paused_id.expect("paused"),
                    playing_id.expect("playing"),
                    deltas,
                )
            };

            // Pass 1: frame 0 uploads poster once; both copies see poster.
            let (poster_id, playing0, deltas) = run_pair();
            assert_eq!(playing0, poster_id);
            assert_eq!(deltas.len(), 1);
            assert_eq!(deltas[&poster_id].len(), 1);

            // Advance to frame 2: paused still gets poster, playing gets playback.
            {
                let store = cache(&ctx);
                let mut animations = store.0.lock().expect("animation cache");
                let Some(Entry::Ready(playing)) = animations.entries.get_mut(&path) else {
                    panic!("resident");
                };
                playing.started -= step * 2;
            }
            let (paused2, playback_id, deltas) = run_pair();
            assert_eq!(paused2, poster_id, "paused copy stays on poster");
            assert_ne!(
                playback_id, poster_id,
                "playing non-zero frame uses separate playback texture"
            );
            assert_eq!(deltas.len(), 1, "only the playback frame uploads");
            assert_eq!(deltas[&playback_id].len(), 1);
            let egui::ImageData::Color(image) = &deltas[&playback_id][0].image;
            assert_eq!(image.pixels()[0], colors[2]);

            // Repeating the same pass while still on frame 2 emits zero uploads.
            let (paused_repeat, playing_repeat, deltas) = run_pair();
            assert_eq!(paused_repeat, poster_id);
            assert_eq!(playing_repeat, playback_id);
            assert!(
                deltas.is_empty(),
                "repeated draw on the same frame uploads nothing (paused_first={paused_first})"
            );
        }
    }

    /// Two playing draws of the same file in one pass reuse the frame chosen
    /// by the first draw even if the clock crosses a frame boundary in between.
    #[test]
    fn two_playing_draws_in_the_same_pass_share_one_frame_and_upload() {
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
        }
        let path = PathBuf::from("double-playing.gif");
        let colors = [
            egui::Color32::from_rgb(200, 10, 10),
            egui::Color32::from_rgb(10, 200, 10),
            egui::Color32::from_rgb(10, 10, 200),
            egui::Color32::from_rgb(200, 200, 10),
        ];
        let delay = Duration::from_millis(20);
        inbox(&ctx).0.lock().expect("inbox").push((
            path.clone(),
            Some(Decoded {
                frames: colors
                    .iter()
                    .map(|&color| (ColorImage::new([1, 1], vec![color]), delay))
                    .collect(),
            }),
            true,
        ));
        // Initial draw starts playback on frame 0 and uploads the poster.
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                assert!(matches!(frame(ui, &path, rect, true), Frame::Ready(_)));
            },
        );
        output.textures_delta.clear();

        // Advance past frame 0 into frame 1, then draw twice in one pass with
        // a sleep longer than `delay` between the two calls.
        {
            let store = cache(&ctx);
            let mut animations = store.0.lock().expect("animation cache");
            let Some(Entry::Ready(playing)) = animations.entries.get_mut(&path) else {
                panic!("resident");
            };
            playing.started = Instant::now() - delay;
        }
        let mut first_id = None;
        let mut second_id = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (r1, _) = ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                if let Frame::Ready(tex) = frame(ui, &path, r1, true) {
                    first_id = Some(tex.id());
                }
                std::thread::sleep(delay + Duration::from_millis(10));
                let (r2, _) = ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                if let Frame::Ready(tex) = frame(ui, &path, r2, true) {
                    second_id = Some(tex.id());
                }
            },
        );
        assert_eq!(first_id, second_id);
        let total_uploads: usize = output
            .textures_delta
            .set
            .values()
            .map(|deltas| deltas.len())
            .sum();
        assert!(
            total_uploads <= 1,
            "two playing draws in one pass emitted {total_uploads} uploads"
        );
        output.textures_delta.clear();
    }

    /// Upgrading a poster to a full decode with different dimensions refreshes
    /// the poster texture once on the next frame-0 draw.
    #[test]
    fn upgrading_a_poster_to_different_dimensions_refreshes_the_poster_texture() {
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
        }
        let path = PathBuf::from("resize-upgrade.webp");
        let small = ColorImage::new([2, 4], vec![egui::Color32::WHITE; 8]);
        inbox(&ctx).0.lock().expect("inbox").push((
            path.clone(),
            Some(Decoded {
                frames: vec![(small, Duration::from_secs(1))],
            }),
            false,
        ));

        let draw = |animate| {
            let mut id = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(200.0, 200.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(50.0, 50.0), egui::Sense::hover());
                    if let Frame::Ready(tex) = frame(ui, &path, rect, animate) {
                        id = Some(tex.id());
                    }
                },
            );
            let deltas = std::mem::take(&mut output.textures_delta.set);
            output.textures_delta.clear();
            (id.expect("ready"), deltas)
        };

        let (poster_id, deltas) = draw(false);
        let egui::ImageData::Color(image) = &deltas[&poster_id][0].image;
        assert_eq!(image.resolution(), [2, 4]);

        // Deliver the full decode at larger dimensions.
        let full0 = ColorImage::new([4, 8], vec![egui::Color32::RED; 32]);
        let full1 = ColorImage::new([4, 8], vec![egui::Color32::BLUE; 32]);
        inbox(&ctx).0.lock().expect("inbox").push((
            path.clone(),
            Some(Decoded {
                frames: vec![
                    (full0, Duration::from_secs(1)),
                    (full1, Duration::from_secs(1)),
                ],
            }),
            true,
        ));

        // Drawing frame 0 refreshes `poster_id` in place with the new dimensions.
        let (refreshed_id, deltas) = draw(false);
        assert_eq!(refreshed_id, poster_id);
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[&poster_id].len(), 1);
        let egui::ImageData::Color(image) = &deltas[&poster_id][0].image;
        assert_eq!(image.resolution(), [4, 8]);
        assert_eq!(image.pixels()[0], egui::Color32::RED);

        // Subsequent paused draw emits no further upload.
        let (again_id, deltas) = draw(false);
        assert_eq!(again_id, poster_id);
        assert!(deltas.is_empty());
    }
}

#[cfg(test)]
mod probe {
    use super::*;

    /// Decodes the file in `ZAPFAST_MP4_PROBE`:
    /// `ZAPFAST_MP4_PROBE=some.mp4 cargo test --all-features probe -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a file to look at"]
    fn decodes_the_file_named_by_the_environment() {
        let Some(path) = std::env::var_os("ZAPFAST_MP4_PROBE") else {
            return;
        };
        let started = Instant::now();
        let decoded = decode_mp4(Path::new(&path), MAX_FRAMES).expect("decodes in-process");
        eprintln!(
            "{} frames of {:?}, first delay {:?}, in {:?}",
            decoded.frames.len(),
            decoded.frames[0].0.resolution(),
            decoded.frames[0].1,
            started.elapsed()
        );
        assert!(!decoded.frames.is_empty());
        let started = Instant::now();
        let bytes = std::fs::read(&path).expect("the file");
        let poster = poster(&bytes).expect("its size and length");
        eprintln!(
            "poster {:?} of {}x{}, {} s, in {:?}",
            poster.picture.as_ref().map(|picture| picture.dimensions()),
            poster.width,
            poster.height,
            poster.seconds,
            started.elapsed()
        );
    }
}
