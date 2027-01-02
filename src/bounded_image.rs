//! A size-bounded replacement for egui_extras' still-image loader.
//!
//! egui_extras' `ImageCrateLoader` decodes a raster image with no size limit:
//! it hands the bytes straight to `image::DynamicImage::from_decoder`, which
//! does not enforce even the `image` crate's own default 512 MiB allocation
//! ceiling (that ceiling is only applied by `ImageReader::decode`, a path the
//! loader never takes). A received message carries an inline `jpeg_thumbnail`
//! whose bytes the sender fully controls, and the tile draws it through this
//! loader the moment the chat opens. A few dozen bytes declaring, say, a
//! 50000x50000 image make the loader reserve gigabytes and abort the process,
//! with no action from the reader beyond opening the chat: a zero-click denial
//! of service. The downloaded full image, shown as a tile through the same
//! loader, has the same exposure.
//!
//! This loader mirrors `ImageCrateLoader` (same background decode and cache)
//! but decodes through `image::Limits`, rejecting a source that would allocate
//! past a ceiling before any pixel buffer is reserved, exactly as
//! [`crate::animation`] already does for downloaded posters. It is installed on
//! top of egui_extras' loaders. egui tries image loaders in reverse insertion
//! order, so the last one added wins: this one takes over the still-raster path
//! (JPEG, PNG, ...).
//!
//! Routing is decided by the bytes' own format, never by the URI extension or
//! the MIME, so a bomb cannot be smuggled past the limit by mislabelling it:
//! only genuine GIF and WebP content, and content the `image` crate does not
//! recognise at all (SVG), is deferred to egui_extras' own GifLoader,
//! WebPLoader and SvgLoader, which keep rendering those unchanged.
//! Those three stay as exposed to a pixel bomb of their own kind as before;
//! ZapFast draws animated GIF/WebP through [`crate::animation`] (already
//! bounded), so in practice only still JPEG/PNG reach this path.
//!
//! Decoding within a bound is not the whole of it. The GPU takes no texture
//! with a side past the limit the backend reports, and egui_glow asserts on a
//! larger one, which ends the process: a 6400x2160 screenshot picked to send
//! took ZapFast down on a GPU that takes 4096 (#1087). So nothing decoded here
//! is uploaded past that side. `BoundedImageLoader` scales its own decodes down
//! to it on the decode thread; `FittedImageLoader` sits above every loader and
//! does the same for what the others decode, GIF and WebP among them.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::Poll;

use egui::ColorImage;
use egui::load::{Bytes, BytesPoll, ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint};
use image::{ImageDecoder, ImageFormat};

/// The bound applied before a source is decoded: a per-side pixel cap and a
/// decoded-buffer allowance, both enforced before any buffer is reserved.
#[derive(Clone, Copy)]
struct Bound {
    max_side: u32,
    max_alloc: u64,
}

/// Inline thumbnails (`bytes://`) are tiny by nature, so they get a tight
/// bound that matches [`crate::animation`]'s poster limits. This is the exact
/// zero-click vector (the `jpeg_thumbnail` drawn on opening a chat).
const THUMBNAIL: Bound = Bound {
    max_side: 4096,
    max_alloc: 64 * 1024 * 1024,
};

/// Downloaded full photos (`file://`) get a generous bound: the `image`
/// crate's own default 512 MiB ceiling (the one the egui_extras path skips),
/// plus a per-side cap far above any real photo that still blocks an absurdly
/// thin, long image which would slip under the allocation ceiling.
const PHOTO: Bound = Bound {
    max_side: 30_000,
    max_alloc: 512 * 1024 * 1024,
};

/// The scheme of a staged picture's bytes as the picture editor opened them.
const STAGED: &str = "bytes://staged-picture/";

/// The URI of a staged file's bytes, by their hash: the file at `path` may be
/// another picture by now. It keeps the extension, which egui animates by.
pub fn staged_uri(path: &std::path::Path, hash: &str) -> String {
    let extension = path.extension().and_then(|extension| extension.to_str());
    format!("{STAGED}{hash}.{}", extension.unwrap_or_default())
}

fn bound_for(uri: &str) -> Bound {
    // The person picked a staged picture, so it is a photo, not a thumbnail.
    if uri.starts_with("bytes://") && !uri.starts_with(STAGED) {
        THUMBNAIL
    } else {
        PHOTO
    }
}

fn limits(bound: Bound) -> image::Limits {
    let mut limits = image::Limits::no_limits();
    limits.max_image_width = Some(bound.max_side);
    limits.max_image_height = Some(bound.max_side);
    limits.max_alloc = Some(bound.max_alloc);
    limits
}

/// The largest side of a texture the GPU takes, as the backend reports it
/// with each frame. This is what egui_glow asserts on.
fn texture_side(ctx: &egui::Context) -> u32 {
    let side = ctx.input(|input| input.max_texture_side);
    u32::try_from(side).unwrap_or(u32::MAX)
}

type Answer = Poll<Result<Arc<ColorImage>, String>>;

/// One request's place in the cache: what it answers, and which request it
/// is, so that a worker whose request was forgotten and asked for again in
/// the meantime stores nothing over the newer one. A file's URI stays the
/// same when the file is replaced, so that would show the old picture.
#[derive(Clone)]
struct Slot {
    request: u64,
    answer: Answer,
}

type Cache = Arc<Mutex<HashMap<String, Slot>>>;

/// Image work started on threads, kept by URI until it is forgotten.
#[derive(Default)]
struct Work {
    cache: Cache,
    /// Numbers the requests, so that a worker can tell its own place.
    next_request: AtomicU64,
}

impl Work {
    /// Starts `work` on a thread of its own; the URI answers `Pending` until
    /// it is done. The thread's handle is handed back.
    fn start(
        &self,
        ctx: &egui::Context,
        uri: &str,
        name: String,
        work: impl FnOnce() -> Result<ColorImage, String> + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        let request = self.begin(ctx, uri);
        std::thread::Builder::new()
            .name(name)
            .spawn(move || request.finish(work()))
            .expect("failed to spawn image thread")
    }

    /// Takes a place for a new request for the URI, which answers `Pending`
    /// until the request is finished.
    fn begin(&self, ctx: &egui::Context, uri: &str) -> Request {
        let request = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.locked().insert(
            uri.to_owned(),
            Slot {
                request,
                answer: Poll::Pending,
            },
        );
        Request {
            ctx: ctx.clone(),
            cache: Arc::clone(&self.cache),
            uri: uri.to_owned(),
            request,
        }
    }

    /// What the URI answers now, if its work has been started.
    fn answer(&self, uri: &str) -> Option<ImageLoadResult> {
        self.locked()
            .get(uri)
            .cloned()
            .map(|slot| match slot.answer {
                Poll::Ready(Ok(image)) => Ok(ImagePoll::Ready { image }),
                Poll::Ready(Err(err)) => Err(LoadError::Loading(err)),
                Poll::Pending => Ok(ImagePoll::Pending { size: None }),
            })
    }

    fn locked(&self) -> MutexGuard<'_, HashMap<String, Slot>> {
        self.cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn byte_size(&self) -> usize {
        self.locked()
            .values()
            .map(|slot| match &slot.answer {
                Poll::Ready(Ok(image)) => std::mem::size_of_val(image.pixels()),
                Poll::Ready(Err(err)) => err.len(),
                Poll::Pending => 0,
            })
            .sum()
    }

    fn has_pending(&self) -> bool {
        self.locked().values().any(|slot| slot.answer.is_pending())
    }
}

/// A request [`Work::begin`] took a place for, to be finished on whichever
/// thread does the work.
struct Request {
    ctx: egui::Context,
    cache: Cache,
    uri: String,
    request: u64,
}

impl Request {
    fn finish(self, result: Result<ColorImage, String>) {
        let result = result.map(Arc::new);
        // The draw site may have forgotten the image while it worked, or
        // asked for it again and started a newer worker: only the place this
        // request still holds is waiting for the result.
        let repaint = {
            let mut cache = self
                .cache
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            match cache.entry(self.uri) {
                Entry::Occupied(mut entry) if entry.get().request == self.request => {
                    entry.get_mut().answer = Poll::Ready(result);
                    true
                }
                _ => false,
            }
        };
        if repaint {
            self.ctx.request_repaint();
        }
    }
}

/// The scheme of a picture decoded at the size it is shown at
/// ([`scaled_uri`]): `zapfast-scaled://<width>x<height>/<file URI>`.
const SCALED: &str = "zapfast-scaled://";

/// Scaled boxes round up to this many pixels a side, so a window resized by a
/// few points reuses the texture it has.
const SCALE_STEP: u32 = 64;

/// The URI of the picture at `path`, decoded no larger than it takes to cover
/// `size` points at `pixels_per_point` on both sides (as a crop that fills
/// the box needs) instead of at full resolution: a phone photo is 48 MB of
/// pixels decoded whole, and a bubble shows a few hundred thousand of them.
/// The texture still reports the picture's own size, so layout is unchanged.
///
/// GIF, WebP and SVG files keep their plain URI: egui animates the first two
/// by their extension, and only egui_extras' loader draws the third.
pub fn scaled_uri(path: &std::path::Path, size: egui::Vec2, pixels_per_point: f32) -> String {
    let file = crate::util::image_uri(path);
    let keep = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["gif", "webp", "svg"]
                .iter()
                .any(|kept| extension.eq_ignore_ascii_case(kept))
        });
    if keep {
        return file;
    }
    let side = |points: f32| {
        let pixels = (points * pixels_per_point).ceil().clamp(1.0, 65_536.0) as u32;
        pixels.div_ceil(SCALE_STEP) * SCALE_STEP
    };
    format!("{SCALED}{}x{}/{file}", side(size.x), side(size.y))
}

/// The file URI an image URI reads: itself, or the file of a [`scaled_uri`].
pub fn file_of(uri: &str) -> &str {
    parse_scaled(uri).map_or(uri, |(_, file)| file)
}

/// The box and the file URI of a [`scaled_uri`].
fn parse_scaled(uri: &str) -> Option<([u32; 2], &str)> {
    let (size, file) = uri.strip_prefix(SCALED)?.split_once('/')?;
    let (width, height) = size.split_once('x')?;
    Some(([width.parse().ok()?, height.parse().ok()?], file))
}

/// Installs egui_extras' loaders, the bounded loader on top of them, and a
/// loader on top of both that keeps what they decode inside the largest
/// texture the backend takes.
///
/// Call this in place of [`egui_extras::install_image_loaders`].
pub fn install(ctx: &egui::Context) {
    egui_extras::install_image_loaders(ctx);
    if !ctx.is_loader_installed(BoundedImageLoader::ID) {
        ctx.add_image_loader(Arc::new(BoundedImageLoader::default()));
    }
    if !ctx.is_loader_installed(FittedImageLoader::ID) {
        // egui tries the loader added last first, so this one answers first
        // and sees what each of the others decodes.
        let below = ctx.loaders().image.lock().clone();
        ctx.add_image_loader(Arc::new(FittedImageLoader {
            below,
            work: Work::default(),
        }));
    }
}

#[derive(Default)]
struct BoundedImageLoader {
    work: Work,
}

impl BoundedImageLoader {
    const ID: &'static str = concat!(module_path!(), "::BoundedImageLoader");

    fn spawn_decode(
        &self,
        ctx: &egui::Context,
        uri: &str,
        bound: Bound,
        cover: Option<[u32; 2]>,
        bytes: &Bytes,
        side: u32,
    ) {
        let bytes = bytes.clone();
        let request = self.work.begin(ctx, uri);
        let ctx = ctx.clone();
        let uri = uri.to_owned();
        decode_later(Box::new(move |scratch| {
            let result = decode_into(&bytes, bound, cover, side, scratch);
            if let Ok(image) = &result {
                crate::image_cache::sized(&ctx, &uri, std::mem::size_of_val(image.pixels()));
            }
            request.finish(result);
        }));
    }
}

/// A decode waiting for a worker, given the worker's scratch buffer.
type Job = Box<dyn FnOnce(&mut Vec<u8>) + Send>;

/// Threads that decode pictures. A thread per picture gave each picture its
/// own short-lived buffers of full-size pixels, which glibc's heap kept once
/// freed: 200 photos scrolled past left 35 MB of free heap held. Two
/// long-lived workers decode into a buffer each that they reuse while
/// pictures keep coming, and let go once none is waiting.
const DECODERS: usize = 2;

/// The most scratch a decoder keeps between pictures: a 12-megapixel photo's
/// pixels. A larger one is decoded into a buffer let go afterwards.
const SCRATCH_KEPT: usize = 4096 * 3072 * 4;

/// How long the decoders stay idle before handing freed memory back, so the
/// trim, which locks every heap, never lands among the frames of a scroll.
const QUIET: std::time::Duration = std::time::Duration::from_secs(1);

/// The decoder threads and their queue.
struct Decoders {
    queue: Mutex<std::sync::mpsc::Sender<Job>>,
    /// Pictures waiting for a decoder.
    queued: AtomicUsize,
    /// Decoders working on a picture.
    busy: AtomicUsize,
    /// Pictures ever queued, and the count when memory was last handed
    /// back: one trim per quiet period, however many decoders wait for it.
    arrivals: AtomicUsize,
    trimmed_at: AtomicUsize,
    /// Woken by each new picture, to cancel a pending trim.
    arrived: (Mutex<()>, std::sync::Condvar),
    quiet: std::time::Duration,
    /// Times the decoders handed memory back.
    trims: AtomicUsize,
}

impl Decoders {
    fn start(quiet: std::time::Duration) -> Arc<Self> {
        let (send, receive) = std::sync::mpsc::channel::<Job>();
        let receive = Arc::new(Mutex::new(receive));
        let decoders = Arc::new(Self {
            queue: Mutex::new(send),
            queued: AtomicUsize::new(0),
            busy: AtomicUsize::new(0),
            arrivals: AtomicUsize::new(0),
            trimmed_at: AtomicUsize::new(usize::MAX),
            arrived: (Mutex::new(()), std::sync::Condvar::new()),
            quiet,
            trims: AtomicUsize::new(0),
        });
        for index in 0..DECODERS {
            let receive = Arc::clone(&receive);
            // Workers hold the pool weakly, so a test's pool ends with it.
            let decoders = Arc::downgrade(&decoders);
            std::thread::Builder::new()
                .name(format!("zapfast::bounded_image::decoder-{index}"))
                .spawn(move || {
                    let mut scratch = Vec::new();
                    loop {
                        let job = receive
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner())
                            .recv();
                        let Ok(job) = job else { return };
                        let Some(decoders) = decoders.upgrade() else {
                            return;
                        };
                        decoders.busy.fetch_add(1, Ordering::AcqRel);
                        decoders.queued.fetch_sub(1, Ordering::AcqRel);
                        job(&mut scratch);
                        // Once no picture is left for it, nothing holds a
                        // photo's pixels until the next one. (The other
                        // worker waits for a picture holding the queue's
                        // lock, so the queue itself cannot be asked.)
                        if decoders.queued.load(Ordering::Acquire) == 0
                            || scratch.capacity() > SCRATCH_KEPT
                        {
                            scratch = Vec::new();
                        }
                        if decoders.busy.fetch_sub(1, Ordering::AcqRel) == 1 {
                            decoders.trim_when_quiet();
                        }
                    }
                })
                .expect("failed to spawn a picture decoder");
        }
        decoders
    }

    /// The last busy decoder has finished: if the decoders stay idle for the
    /// quiet period, hand the pages their freed buffers left in glibc's
    /// heaps back to the system. A picture arriving meanwhile cancels it.
    fn trim_when_quiet(&self) {
        let (lock, arrived) = &self.arrived;
        let guard = lock.lock().unwrap_or_else(|poison| poison.into_inner());
        let since = self.arrivals.load(Ordering::Acquire);
        if self.queued.load(Ordering::Acquire) != 0 {
            return;
        }
        let (_guard, waited) = arrived
            .wait_timeout_while(guard, self.quiet, |_| {
                self.arrivals.load(Ordering::Acquire) == since
            })
            .unwrap_or_else(|poison| poison.into_inner());
        // A decoder still at work goes through here itself when it is done.
        if !waited.timed_out()
            || self.busy.load(Ordering::Acquire) != 0
            || self.trimmed_at.swap(since, Ordering::AcqRel) == since
        {
            return;
        }
        self.trims.fetch_add(1, Ordering::AcqRel);
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        // SAFETY: malloc_trim only releases free memory and may be called
        // from any thread at any time.
        unsafe {
            libc::malloc_trim(0);
        }
    }

    fn push(&self, job: Job) {
        self.queued.fetch_add(1, Ordering::AcqRel);
        self.arrivals.fetch_add(1, Ordering::AcqRel);
        let _ = self
            .queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .send(job);
        let (lock, arrived) = &self.arrived;
        // Taken so a decoder about to wait cannot miss the wakeup.
        drop(lock.lock().unwrap_or_else(|poison| poison.into_inner()));
        arrived.notify_all();
    }
}

fn decode_later(job: Job) {
    static DECODERS: std::sync::OnceLock<Arc<Decoders>> = std::sync::OnceLock::new();
    DECODERS.get_or_init(|| Decoders::start(QUIET)).push(job);
}

/// [`decode_into`] with a scratch buffer of its own.
#[cfg(test)]
fn decode_bounded(
    bytes: &[u8],
    bound: Bound,
    cover: Option<[u32; 2]>,
    texture_side: u32,
) -> Result<ColorImage, String> {
    decode_into(bytes, bound, cover, texture_side, &mut Vec::new())
}

/// A decoder held to the bound, with the turn the picture's EXIF asks for.
fn open(
    bytes: &[u8],
    bound: Bound,
) -> Result<(impl ImageDecoder + '_, image::metadata::Orientation), String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| err.to_string())?;
    reader.limits(limits(bound));
    let mut decoder = reader.into_decoder().map_err(|err| err.to_string())?;
    let orientation = decoder.orientation().map_err(|err| err.to_string())?;
    let mut limits = limits(bound);
    limits
        .reserve(decoder.total_bytes())
        .map_err(|err| err.to_string())?;
    decoder.set_limits(limits).map_err(|err| err.to_string())?;
    Ok((decoder, orientation))
}

/// Decodes a photo whole, with the pixels where the interface shows them:
/// within the bound its texture is held to, and turned as its EXIF says.
/// egui_extras' loader draws WebP and ignores the tag, so WebP stays as it
/// is stored.
pub(crate) fn decode_photo(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    let (decoder, orientation) = open(bytes, PHOTO)?;
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())?;
    if !matches!(image::guess_format(bytes), Ok(ImageFormat::WebP)) {
        image.apply_orientation(orientation);
    }
    Ok(image)
}

/// The most pixels of a HEIC photo. The largest that phones commonly take have
/// about 50 million; a file of a few kilobytes can claim any number.
const HEIC_PIXELS: u64 = 64_000_000;

/// How long a HEIC photo may take to decode, and on how many threads. A phone's
/// takes well under a second.
const HEIC_TIME: std::time::Duration = std::time::Duration::from_secs(5);
const HEIC_THREADS: usize = 4;

/// Decodes a HEIC photo whole, in the sRGB colours the interface and a JPEG
/// without a profile are read as, and gives up on one that takes too long. The
/// container says how the photo is turned, which heifer applies; an EXIF tag
/// only repeats it.
pub(crate) fn decode_heic(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    let control = heifer::DecodeControl::new();
    let _timer = cancel_after(HEIC_TIME, &control)?;
    decode_heic_with(bytes, &control)
}

/// Cancels `control` after `time`, unless what it returns is dropped before.
fn cancel_after(
    time: std::time::Duration,
    control: &heifer::DecodeControl,
) -> Result<std::sync::mpsc::Sender<()>, String> {
    let control = control.clone();
    let (timer, dropped) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("zapfast-heic-timer".to_owned())
        .spawn(move || {
            if dropped.recv_timeout(time) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                control.cancel();
            }
        })
        .map_err(|err| err.to_string())?;
    Ok(timer)
}

fn decode_heic_with(
    bytes: &[u8],
    control: &heifer::DecodeControl,
) -> Result<image::RgbaImage, String> {
    let info = heifer::read_info(bytes).map_err(|err| err.to_string())?;
    if info.width.max(info.height) > PHOTO.max_side
        || u64::from(info.width) * u64::from(info.height) > HEIC_PIXELS
    {
        return Err("Image size exceeds limit".to_owned());
    }
    let options = heifer::Options::new()
        .with_max_pixels(HEIC_PIXELS)
        .with_max_memory_bytes(PHOTO.max_alloc)
        .with_max_threads(HEIC_THREADS);
    let photo = heifer::decode_srgb_rgba8_with_control(bytes, &options, control)
        .map_err(|err| err.to_string())?;
    image::RgbaImage::from_raw(photo.width, photo.height, photo.data)
        .ok_or_else(|| "Image size does not match its pixels".to_owned())
}

/// Decodes a still raster image, rejecting one that would allocate past the
/// bound before reserving the buffer, and scaling down one with a side past
/// `texture_side`, as the GPU takes no texture larger than that. Mirrors
/// [`crate::animation`]'s poster decode: bound the reader (which rejects an
/// oversized header before pixels), then reserve the decoded size against the
/// allowance.
///
/// With `cover`, a larger picture is scaled down to the smallest size that
/// still covers that box, keeping its own size as the source size: decoded
/// into `scratch`, which it leaves for the next picture, and scaled straight
/// into the result.
fn decode_into(
    bytes: &[u8],
    bound: Bound,
    cover: Option<[u32; 2]>,
    texture_side: u32,
    scratch: &mut Vec<u8>,
) -> Result<ColorImage, String> {
    let (decoder, orientation) = open(bytes, bound)?;
    let channels = match decoder.color_type() {
        image::ColorType::L8 => Some(1),
        image::ColorType::La8 => Some(2),
        image::ColorType::Rgb8 => Some(3),
        image::ColorType::Rgba8 => Some(4),
        _ => None,
    };
    if let (Some(cover), Some(channels)) = (cover, channels) {
        let (width, height) = decoder.dimensions();
        let total = usize::try_from(decoder.total_bytes()).map_err(|err| err.to_string())?;
        scratch.clear();
        scratch.resize(total, 0);
        decoder
            .read_image(&mut scratch[..total])
            .map_err(|err| err.to_string())?;
        let decoded = scaled(
            &scratch[..total],
            [width, height],
            channels,
            cover,
            orientation,
        );
        return Ok(fitted(decoded, texture_side));
    }
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())?;
    image.apply_orientation(orientation);
    let source = egui::vec2(image.width() as f32, image.height() as f32);
    // Only pictures of more than 8 bits a channel get here to be scaled.
    if let Some([width, height]) = cover {
        let scale = (width as f32 / source.x).max(height as f32 / source.y);
        if scale < 1.0 {
            image = image.resize_exact(
                ((source.x * scale).round() as u32).max(1),
                ((source.y * scale).round() as u32).max(1),
                image::imageops::FilterType::Triangle,
            );
        }
    }
    let size = [image.width() as usize, image.height() as usize];
    // `into_rgba8` reuses an RGBA buffer instead of copying it.
    let buffer = image.into_rgba8();
    let decoded = ColorImage::from_rgba_unmultiplied(size, buffer.as_flat_samples().as_slice())
        .with_source_size(source);
    Ok(fitted(decoded, texture_side))
}

/// `decoded`, turned and scaled to its box already, scaled down further if a
/// side is still past `texture_side`: turned first, so a picture stored on
/// its side is fitted as it shows, and a box can still ask for more than the
/// GPU takes.
fn fitted(decoded: ColorImage, texture_side: u32) -> ColorImage {
    if exceeds(&decoded, texture_side) {
        fit(&decoded, texture_side)
    } else {
        decoded
    }
}

/// `image` scaled down to `side` on a side, keeping its proportions and the
/// size it reports, which the viewer counts actual size and zoom from: the
/// texture is smaller, the picture it shows is not.
///
/// Its pixels are premultiplied, as egui keeps them, and are resampled that
/// way: a transparent pixel then adds nothing to its neighbours' colours, only
/// to their coverage.
fn fit(image: &ColorImage, side: u32) -> ColorImage {
    let bytes: Vec<u8> = image
        .pixels()
        .iter()
        .flat_map(|pixel| pixel.to_array())
        .collect();
    let picture = image::RgbaImage::from_raw(image.width() as u32, image.height() as u32, bytes)
        .expect("an image holds four bytes per pixel");
    let scaled = image::DynamicImage::ImageRgba8(picture)
        .resize(side, side, image::imageops::FilterType::Triangle)
        .into_rgba8();
    ColorImage::from_rgba_premultiplied(
        [scaled.width() as usize, scaled.height() as usize],
        scaled.as_raw(),
    )
    .with_source_size(image.source_size())
}

/// Scales decoded 8-bit pixels down to the smallest size that covers
/// `cover` once oriented (never up), averaging each output pixel's area of
/// the source with its alpha weighted, then orients the result. The source
/// size is the oriented picture's own.
fn scaled(
    pixels: &[u8],
    [width, height]: [u32; 2],
    channels: usize,
    [cover_width, cover_height]: [u32; 2],
    orientation: image::metadata::Orientation,
) -> ColorImage {
    use image::metadata::Orientation;
    let turned = matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    let (shown_width, shown_height) = if turned {
        (height, width)
    } else {
        (width, height)
    };
    let scale = (cover_width as f32 / shown_width as f32)
        .max(cover_height as f32 / shown_height as f32)
        .min(1.0);
    let out_width = ((width as f32 * scale).round() as usize).clamp(1, width as usize);
    let out_height = ((height as f32 * scale).round() as usize).clamp(1, height as usize);
    let (width, height) = (width as usize, height as usize);
    let span = |index: usize, out: usize, source: usize| {
        let start = index * source / out;
        let end = ((index + 1) * source / out).max(start + 1);
        start..end
    };
    let columns: Vec<_> = (0..out_width).map(|x| span(x, out_width, width)).collect();
    let mut rgba = vec![0_u8; out_width * out_height * 4];
    for out_y in 0..out_height {
        let rows = span(out_y, out_height, height);
        for (out_x, columns) in columns.iter().enumerate() {
            let mut sum = [0_u64; 4];
            let mut count = 0_u64;
            for y in rows.clone() {
                let row =
                    &pixels[(y * width + columns.start) * channels..][..columns.len() * channels];
                for pixel in row.chunks_exact(channels) {
                    let (r, g, b, a) = match *pixel {
                        [l] => (l, l, l, 255),
                        [l, a] => (l, l, l, a),
                        [r, g, b] => (r, g, b, 255),
                        [r, g, b, a] => (r, g, b, a),
                        _ => unreachable!("1 to 4 channels"),
                    };
                    let a64 = u64::from(a);
                    sum[0] += u64::from(r) * a64;
                    sum[1] += u64::from(g) * a64;
                    sum[2] += u64::from(b) * a64;
                    sum[3] += a64;
                    count += 1;
                }
            }
            let out = &mut rgba[(out_y * out_width + out_x) * 4..][..4];
            // A wholly transparent area keeps no colour.
            for (out, colour) in out[..3].iter_mut().zip(&sum[..3]) {
                if let Some(value) = (colour + sum[3] / 2).checked_div(sum[3]) {
                    *out = value as u8;
                }
            }
            out[3] = ((sum[3] + count / 2) / count) as u8;
        }
    }
    let mut image = image::DynamicImage::ImageRgba8(
        image::RgbaImage::from_raw(out_width as u32, out_height as u32, rgba)
            .expect("a buffer of the image's size"),
    );
    image.apply_orientation(orientation);
    let size = [image.width() as usize, image.height() as usize];
    let buffer = image.into_rgba8();
    ColorImage::from_rgba_unmultiplied(size, buffer.as_flat_samples().as_slice())
        .with_source_size(egui::vec2(shown_width as f32, shown_height as f32))
}

/// Whether to leave these bytes to egui_extras' own loaders, decided by the
/// content's signature alone so a mislabelled extension or MIME cannot route a
/// bomb around the limit. Every raster the `image` crate recognises is bounded
/// here, except genuine GIF and WebP, which go to the animated loaders.
/// Anything it does not recognise (SVG, which only egui_extras' SVG loader
/// reads, and only under a `.svg` name) is deferred too: the unbounded
/// `ImageCrateLoader` guesses formats the same way, so it cannot decode those
/// either. Sniffing the text for `<svg` instead would let a PNG carrying that
/// text in a chunk slip past to `ImageCrateLoader`.
fn deferred(bytes: &[u8]) -> bool {
    !matches!(
        image::guess_format(bytes),
        Ok(format) if !matches!(format, ImageFormat::Gif | ImageFormat::WebP)
    )
}

impl ImageLoader for BoundedImageLoader {
    fn id(&self) -> &str {
        Self::ID
    }

    fn load(&self, ctx: &egui::Context, uri: &str, _: SizeHint) -> ImageLoadResult {
        // egui appends a frame index to animated URIs; strip it as the
        // original loader does so the base URI matches the cache.
        let uri = egui::decode_animated_image_uri(uri).map_or(uri, |(uri, _frame)| uri);

        if let Some(result) = self.work.answer(uri) {
            return result;
        }

        let (cover, file) = match parse_scaled(uri) {
            Some((cover, file)) => (Some(cover), file),
            None => (None, uri),
        };
        match ctx.try_load_bytes(file) {
            Ok(BytesPoll::Ready { bytes, .. }) => {
                // Only this loader reads a scaled URI, and the image crate
                // decodes a still frame of any format it recognises.
                if cover.is_none() && deferred(&bytes) {
                    return Err(LoadError::NotSupported);
                }
                self.spawn_decode(ctx, uri, bound_for(file), cover, &bytes, texture_side(ctx));
                if cover.is_some() {
                    // The file's bytes are read for this decode alone: the
                    // texture is made from the scaled pixels, and a full-size
                    // view reads the file again under its own URI.
                    for loader in ctx.loaders().bytes.lock().iter() {
                        loader.forget(file);
                    }
                }
                Ok(ImagePoll::Pending { size: None })
            }
            Ok(BytesPoll::Pending { size }) => Ok(ImagePoll::Pending { size }),
            Err(err) => Err(err),
        }
    }

    fn forget(&self, uri: &str) {
        self.work.locked().remove(uri);
    }

    fn forget_all(&self) {
        self.work.locked().clear();
    }

    fn byte_size(&self) -> usize {
        self.work.byte_size()
    }

    fn has_pending(&self) -> bool {
        self.work.has_pending()
    }
}

/// Sits above the loaders installed before it and scales down what any of
/// them decodes past the largest texture side the backend takes.
///
/// [`BoundedImageLoader`] fits what it decodes itself. GIF and WebP are
/// deferred to egui_extras' own loaders, which decode a frame at any size, so
/// a wide WebP picked to send would meet the same assertion; those are fitted
/// here, on a thread as well.
#[derive(Default)]
struct FittedImageLoader {
    /// The loaders installed before this one, in egui's order: the last is
    /// asked first.
    below: Vec<Arc<dyn ImageLoader + Send + Sync>>,
    work: Work,
}

impl FittedImageLoader {
    const ID: &'static str = concat!(module_path!(), "::FittedImageLoader");
}

/// Whether the GPU can take `image` as one texture.
fn exceeds(image: &ColorImage, side: u32) -> bool {
    image.width() > side as usize || image.height() > side as usize
}

impl ImageLoader for FittedImageLoader {
    fn id(&self) -> &str {
        Self::ID
    }

    fn load(&self, ctx: &egui::Context, uri: &str, size_hint: SizeHint) -> ImageLoadResult {
        if let Some(result) = self.work.answer(uri) {
            return result;
        }
        let side = texture_side(ctx);
        // As egui asks them in `Context::try_load_image`, which cannot be
        // called here: it would ask this loader again. The loader added last
        // is asked first, and one that does not support the image steps aside.
        let mut format = None;
        for loader in self.below.iter().rev() {
            let result = loader.load(ctx, uri, size_hint);
            if let Ok(ImagePoll::Ready { image }) = &result
                && exceeds(image, side)
            {
                let image = Arc::clone(image);
                self.work.start(
                    ctx,
                    uri,
                    format!("zapfast::bounded_image::fit({uri:?})"),
                    move || Ok(fit(&image, side)),
                );
                return Ok(ImagePoll::Pending { size: None });
            }
            match result {
                Err(LoadError::NotSupported) => {}
                Err(LoadError::FormatNotSupported { detected_format }) => {
                    format = format.or(detected_format);
                }
                result => return result,
            }
        }
        Err(LoadError::NoMatchingImageLoader {
            detected_format: format,
        })
    }

    fn forget(&self, uri: &str) {
        // A frame is asked for under `uri` with its index appended.
        let frame = format!("{uri}#");
        self.work
            .locked()
            .retain(|key, _| key != uri && !key.starts_with(&frame));
    }

    fn forget_all(&self) {
        self.work.locked().clear();
    }

    fn byte_size(&self) -> usize {
        self.work.byte_size()
    }

    fn has_pending(&self) -> bool {
        self.work.has_pending()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// The side a desktop GPU reports; no picture here comes near it.
    const LARGE: u32 = 16_384;

    /// The narrowest side a test can have the backend report: egui's font
    /// atlas takes no texture under 1024.
    const NARROW: usize = 1024;

    /// What a 1280x432 picture, the report's proportions, comes to on it.
    const FITTED: [usize; 2] = [1024, 346];

    fn encode_png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(width, height, image::Rgb([80, 120, 180]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    /// A solid frame of `width`x`height`, in the pixels a GIF encoder takes.
    fn frame(width: u32, height: u32) -> Vec<u8> {
        image::RgbaImage::from_pixel(width, height, image::Rgba([80, 120, 180, 255])).into_raw()
    }

    /// The same as a still GIF.
    fn gif(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::gif::GifEncoder::new(&mut bytes)
            .encode(
                &frame(width, height),
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        bytes
    }

    /// The same as an animated WebP of one frame, the form a `.webp` file has.
    fn animated_webp(width: u32, height: u32) -> Vec<u8> {
        let mut encoder = webp_animation::Encoder::new((width, height)).unwrap();
        encoder
            .add_frame(
                &image::RgbaImage::from_raw(width, height, frame(width, height)).unwrap(),
                0,
            )
            .unwrap();
        encoder.finalize(200).unwrap().to_vec()
    }

    /// A tiny valid PNG whose IHDR is patched to declare `side`x`side` pixels,
    /// the pixel bomb an attacker sends: a few bytes that decode to gigabytes.
    fn pixel_bomb_png(side: u32) -> Vec<u8> {
        let mut bytes = encode_png(8, 8);
        bytes[16..20].copy_from_slice(&side.to_be_bytes());
        bytes[20..24].copy_from_slice(&side.to_be_bytes());
        let mut crc = u32::MAX;
        for byte in &bytes[12..29] {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ ((crc & 1).wrapping_neg() & 0xedb8_8320);
            }
        }
        bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
        bytes
    }

    #[test]
    fn a_photo_past_the_bound_is_refused_before_its_pixels() {
        assert!(decode_photo(&encode_png(8, 8)).is_ok());
        // Too long a side, then sides that fit but too many pixels.
        for side in [PHOTO.max_side + 1, 25_000] {
            assert!(decode_photo(&pixel_bomb_png(side)).is_err(), "{side}");
        }
    }

    /// As an iPhone writes a photo shot on its side: the container and an EXIF
    /// tag both say a quarter turn clockwise, and an ICC profile Display P3. From
    /// a 96x64 JPEG with that tag and profile, (200, 80, 60) on the left half
    /// and (60, 90, 190) on the right:
    /// `sips -s format heic -s formatOptions 90 sideways.jpg --out rotated.heic`
    const HEIC_ROTATED: &[u8] = include_bytes!("../tests/fixtures/heic/rotated.heic");

    /// Four 64x64 tiles of (200, 80, 60), which the container's own numbers
    /// say is Display P3. The left half is clear and the top right half-clear:
    /// `heif-enc -q 90 --cut-tiles 64 --matrix_coefficients 6
    /// --colour_primaries 12 --transfer_characteristic 13 clear.png`
    const HEIC_CLEAR: &[u8] = include_bytes!("../tests/fixtures/heic/clear.heic");

    /// The same two colours in sRGB, from the primaries of both spaces.
    const RED: [u8; 3] = [216, 69, 50];
    const BLUE: [u8; 3] = [50, 91, 197];

    #[track_caller]
    fn close(pixel: &image::Rgba<u8>, colour: [u8; 3], alpha: u8) {
        let near = |(a, b): (&u8, &u8)| a.abs_diff(*b) <= 3;
        assert!(pixel.0[..3].iter().zip(&colour).all(near), "{pixel:?}");
        assert!(pixel[3].abs_diff(alpha) <= 1, "{pixel:?}");
    }

    #[test]
    fn a_heic_photo_is_turned_once_and_read_as_srgb() {
        let picture = decode_heic(HEIC_ROTATED).unwrap();
        assert_eq!(picture.dimensions(), (64, 96));
        // Turned clockwise, the left half is now the top one.
        close(picture.get_pixel(32, 20), RED, 255);
        close(picture.get_pixel(32, 76), BLUE, 255);
    }

    #[test]
    fn a_tiled_heif_photo_keeps_its_transparency() {
        // The brand a file goes by when it names no codec, as `.heif` may.
        let mut heif = HEIC_CLEAR.to_vec();
        heif[8..12].copy_from_slice(b"mif1");
        let picture = decode_heic(&heif).unwrap();
        assert_eq!(picture.dimensions(), (128, 128));
        assert_eq!(picture.get_pixel(16, 100)[3], 0);
        close(picture.get_pixel(112, 16), RED, 128);
        close(picture.get_pixel(112, 112), RED, 255);
    }

    #[test]
    fn a_heic_photo_past_the_bound_is_refused_before_its_pixels() {
        let grid = |width: u16, height: u16| {
            // Two rows and two columns, then the size they add up to.
            let mut heic = HEIC_CLEAR.to_vec();
            let at = heic
                .windows(8)
                .position(|bytes| bytes == [0, 0, 1, 1, 0, 128, 0, 128])
                .expect("the grid");
            heic[at + 4..at + 6].copy_from_slice(&width.to_be_bytes());
            heic[at + 6..at + 8].copy_from_slice(&height.to_be_bytes());
            heic
        };
        assert!(decode_heic(&grid(128, 128)).is_ok());
        // Too many pixels on sides that fit, then too long a side.
        for (width, height) in [(8_001, 8_000), (30_001, 128)] {
            assert_eq!(
                decode_heic(&grid(width, height)),
                Err("Image size exceeds limit".to_owned()),
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn a_heic_photo_that_takes_too_long_is_an_error() {
        let control = heifer::DecodeControl::new();
        let timer = cancel_after(std::time::Duration::from_millis(1), &control).unwrap();
        for _ in 0..3_000 {
            if control.is_cancelled() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(timer);
        assert!(control.is_cancelled());
        for photo in [HEIC_ROTATED, HEIC_CLEAR] {
            assert!(decode_heic_with(photo, &control).is_err());
        }
    }

    /// Its colours would be wrong in a JPEG without the profile.
    #[test]
    fn a_heic_photo_with_an_unknown_colour_profile_is_an_error() {
        let mut heic = HEIC_ROTATED.to_vec();
        let at = heic
            .windows(8)
            .position(|bytes| bytes == b"RGB XYZ ")
            .expect("the profile's colour spaces");
        heic[at + 4..at + 8].copy_from_slice(b"Luv ");
        assert!(decode_heic(&heic).is_err());
    }

    #[test]
    fn a_heic_photo_cut_short_is_an_error() {
        for photo in [HEIC_ROTATED, HEIC_CLEAR] {
            for end in 0..photo.len() {
                assert!(decode_heic(&photo[..end]).is_err(), "{end}");
            }
        }
        assert!(decode_heic(&encode_png(8, 8)).is_err());
    }

    /// Drives the loader to a terminal result, as repeated frames would.
    fn resolve(loader: &BoundedImageLoader, ctx: &egui::Context, uri: &str) -> ImageLoadResult {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match loader.load(ctx, uri, SizeHint::default()) {
                Ok(ImagePoll::Pending { .. }) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                other => return other,
            }
        }
    }

    /// Lets `ctx` know the backend's largest texture side, as a frame's input
    /// does before anything is drawn.
    fn report(ctx: &egui::Context, side: usize) {
        let mut output = ctx.run_ui(
            egui::RawInput {
                max_texture_side: Some(side),
                ..Default::default()
            },
            |_| {},
        );
        output.textures_delta.clear();
    }

    /// What the installed loaders decode `uri` to, once they are done.
    fn loaded(ctx: &egui::Context, uri: &str) -> Arc<ColorImage> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match ctx.try_load_image(uri, SizeHint::default()) {
                Ok(ImagePoll::Pending { .. }) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok(ImagePoll::Ready { image }) => return image,
                Ok(ImagePoll::Pending { .. }) => panic!("{uri} timed out decoding"),
                Err(err) => panic!("{uri} should decode, got error: {err}"),
            }
        }
    }

    #[test]
    fn a_received_thumbnail_declaring_huge_dimensions_is_rejected_before_allocating() {
        let bomb = pixel_bomb_png(50_000);
        // The header is a valid 50000x50000, so without a limit this allocates
        // ~10 GB. The bounded decode must refuse it instead of reserving it.
        assert_eq!(
            image::ImageReader::new(std::io::Cursor::new(&bomb))
                .with_guessed_format()
                .unwrap()
                .into_dimensions()
                .unwrap(),
            (50_000, 50_000),
            "a valid oversized header"
        );
        assert!(
            decode_bounded(&bomb, THUMBNAIL, None, LARGE).is_err(),
            "the pixel bomb must be rejected under the thumbnail bound"
        );
        assert!(
            decode_bounded(&bomb, PHOTO, None, LARGE).is_err(),
            "the pixel bomb must be rejected under the photo bound too"
        );
    }

    #[test]
    fn a_normal_thumbnail_still_decodes() {
        let image = decode_bounded(&encode_png(64, 48), THUMBNAIL, None, LARGE)
            .expect("a real thumbnail decodes");
        assert_eq!(image.resolution(), [64, 48]);
    }

    /// The report's 6400x2160 picture at a tenth, on a GPU that takes 4096.
    #[test]
    fn a_picture_past_the_texture_side_is_scaled_down_to_fit_it() {
        for (width, height, fitted) in [
            (640, 216, [409, 138]),
            (216, 640, [138, 409]),
            (640, 640, [409, 409]),
        ] {
            let image = decode_bounded(&encode_png(width, height), PHOTO, None, 409)
                .expect("a picture within the bound decodes");
            assert_eq!(image.resolution(), fitted, "{width}x{height}");
            assert_eq!(image.source_size(), egui::vec2(width as f32, height as f32));
        }
        // Up to the side, a picture keeps its own pixels.
        let image = decode_bounded(&encode_png(409, 138), PHOTO, None, 409).unwrap();
        assert_eq!(image.resolution(), [409, 138]);
        assert_eq!(image.source_size(), egui::vec2(409.0, 138.0));
    }

    /// A picture's transparent edge keeps its colour when the picture is
    /// scaled down on decoding: its pixels are premultiplied before they are
    /// resampled, as `fit` does.
    #[test]
    fn a_scaled_picture_keeps_the_colour_of_its_transparent_edges() {
        // Opaque red beside fully transparent blue, halved to one pixel.
        let mut picture = image::RgbaImage::new(2, 1);
        picture.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        picture.put_pixel(1, 0, image::Rgba([0, 0, 255, 0]));
        let mut png = Vec::new();
        picture
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let image = decode_bounded(&png, PHOTO, None, 1).expect("a picture decodes");
        assert_eq!(image.resolution(), [1, 1]);
        let [pixel] = image.pixels()[..] else {
            panic!("one pixel fits a side of one");
        };
        assert!(
            (i32::from(pixel.a()) - 128).abs() <= 2,
            "half covered: {pixel:?}"
        );
        assert!(
            (i32::from(pixel.r()) - i32::from(pixel.a())).abs() <= 2
                && pixel.g() == 0
                && pixel.b() == 0,
            "as red as it is covered: {pixel:?}"
        );
    }

    /// The side the backend reports is read when a picture is decoded: one
    /// past it comes back fitted, from a thumbnail and from a file picked to
    /// send.
    #[test]
    fn the_loaders_fit_a_picture_to_the_texture_side_the_backend_reports() {
        let ctx = egui::Context::default();
        report(&ctx, NARROW);
        egui_extras::install_image_loaders(&ctx);
        let loader = BoundedImageLoader::default();

        let wide = encode_png(1280, 432);
        ctx.include_bytes("bytes://thumb-wide".to_owned(), wide.clone());
        match resolve(&loader, &ctx, "bytes://thumb-wide") {
            Ok(ImagePoll::Ready { image }) => {
                assert_eq!(image.resolution(), FITTED);
                // Smaller as a texture, not as a picture.
                assert_eq!(image.source_size(), egui::vec2(1280.0, 432.0));
            }
            Ok(ImagePoll::Pending { .. }) => panic!("the thumbnail timed out decoding"),
            Err(err) => panic!("the thumbnail should decode, got error: {err}"),
        }

        // The report's own path: a picture picked to send is previewed from
        // its file.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("panorama.png");
        std::fs::write(&path, wide).unwrap();
        match resolve(&loader, &ctx, &crate::util::image_uri(&path)) {
            Ok(ImagePoll::Ready { image }) => assert_eq!(image.resolution(), FITTED),
            Ok(ImagePoll::Pending { .. }) => panic!("the picture timed out decoding"),
            Err(err) => panic!("the picture should decode, got error: {err}"),
        }

        // A thumbnail that fits is not touched.
        ctx.include_bytes("bytes://thumb-small".to_owned(), encode_png(64, 48));
        match resolve(&loader, &ctx, "bytes://thumb-small") {
            Ok(ImagePoll::Ready { image }) => assert_eq!(image.resolution(), [64, 48]),
            Ok(ImagePoll::Pending { .. }) => panic!("the thumbnail timed out decoding"),
            Err(err) => panic!("a real thumbnail should decode, got error: {err}"),
        }
    }

    #[test]
    fn a_fitted_image_keeps_its_proportions_and_its_transparent_edge() {
        let image = ColorImage::from_rgba_unmultiplied([320, 108], &frame(320, 108));
        let fitted = fit(&image, 205);
        assert_eq!(fitted.resolution(), [205, 69]);
        assert_eq!(fitted.source_size(), image.source_size());

        // Opaque red beside clear: the one pixel over both stays red under
        // its alpha instead of darkening, as it would if the transparent
        // pixel's stored colour were averaged in.
        let striped = ColorImage::new(
            [2, 1],
            vec![
                egui::Color32::from_rgba_unmultiplied(255, 0, 0, 255),
                egui::Color32::TRANSPARENT,
            ],
        );
        let [pixel] = fit(&striped, 1).pixels()[..] else {
            panic!("one pixel fits a side of one");
        };
        assert!(
            (i32::from(pixel.a()) - 128).abs() <= 2,
            "half covered: {pixel:?}"
        );
        assert!(
            (i32::from(pixel.r()) - i32::from(pixel.a())).abs() <= 2
                && pixel.g() == 0
                && pixel.b() == 0,
            "as red as it is covered: {pixel:?}"
        );
    }

    /// Through every installed loader, as a draw would ask. GIF and WebP are
    /// deferred to egui_extras' own loaders, which decode a frame at any size,
    /// so the loader above them is what keeps those inside the texture side.
    #[test]
    fn the_installed_loaders_fit_what_egui_extras_decodes_to_the_texture_side() {
        let ctx = egui::Context::default();
        report(&ctx, NARROW);
        install(&ctx);
        let wide = gif(1280, 432);

        // Without a frame index in its name, as a received thumbnail's URI is,
        // a GIF is decoded by egui_extras' own image loader.
        ctx.include_bytes("bytes://wide-still".to_owned(), wide.clone());
        let image = loaded(&ctx, "bytes://wide-still");
        assert_eq!(image.resolution(), FITTED);
        assert_eq!(image.source_size(), egui::vec2(1280.0, 432.0));

        // A `.gif` or `.webp` name is asked for frame by frame.
        ctx.include_bytes("bytes://wide.gif".to_owned(), wide);
        assert_eq!(loaded(&ctx, "bytes://wide.gif#0").resolution(), FITTED);
        ctx.include_bytes("bytes://wide.webp".to_owned(), animated_webp(1280, 432));
        assert_eq!(loaded(&ctx, "bytes://wide.webp#0").resolution(), FITTED);

        // What fits goes on as it came.
        ctx.include_bytes("bytes://small.gif".to_owned(), gif(64, 48));
        assert_eq!(loaded(&ctx, "bytes://small.gif#0").resolution(), [64, 48]);
    }

    /// A fitted frame is kept under the name it was asked by, and goes with
    /// the image it belongs to.
    #[test]
    fn a_forgotten_image_takes_its_fitted_frames_with_it() {
        let ctx = egui::Context::default();
        report(&ctx, NARROW);
        install(&ctx);
        ctx.include_bytes("bytes://wide.gif".to_owned(), gif(1280, 432));
        assert_eq!(loaded(&ctx, "bytes://wide.gif#0").resolution(), FITTED);

        let fitted = ctx
            .loaders()
            .image
            .lock()
            .clone()
            .into_iter()
            .find(|loader| loader.id() == FittedImageLoader::ID)
            .unwrap();
        assert!(fitted.byte_size() > 0, "the fitted frame is kept");
        fitted.forget("bytes://wide.gif");
        assert_eq!(
            fitted.byte_size(),
            0,
            "forgetting the image frees its frames"
        );
    }

    /// A worker whose request was forgotten while it worked keeps nothing.
    #[test]
    fn a_result_from_a_forgotten_request_is_not_kept() {
        let ctx = egui::Context::default();
        let loader = FittedImageLoader::default();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let worker = loader.work.start(
            &ctx,
            "bytes://gone.png",
            "forgotten".to_owned(),
            move || {
                wait.recv().expect("the test lets the worker finish");
                Ok(ColorImage::new([1, 1], vec![egui::Color32::RED]))
            },
        );
        ImageLoader::forget(&loader, "bytes://gone.png");
        release.send(()).expect("the worker is waiting");
        worker.join().expect("the worker ends");
        assert!(
            loader.work.answer("bytes://gone.png").is_none(),
            "a forgotten URI answers nothing"
        );
        assert_eq!(loader.work.byte_size(), 0);
    }

    /// A worker whose request was forgotten and asked for again meanwhile
    /// stores nothing over the newer request's result: a file's URI stays the
    /// same when the file is replaced, so that would show the old picture.
    #[test]
    fn a_result_from_a_replaced_request_stores_nothing_over_the_newer_one() {
        let ctx = egui::Context::default();
        let loader = FittedImageLoader::default();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let slow = loader
            .work
            .start(&ctx, "bytes://same.png", "slow".to_owned(), move || {
                wait.recv().expect("the test lets the worker finish");
                Ok(ColorImage::new([1, 1], vec![egui::Color32::RED]))
            });
        // Asked for again meanwhile, and that request is done at once.
        ImageLoader::forget(&loader, "bytes://same.png");
        loader
            .work
            .start(&ctx, "bytes://same.png", "quick".to_owned(), move || {
                Ok(ColorImage::new([1, 1], vec![egui::Color32::BLUE]))
            })
            .join()
            .expect("the quick worker ends");
        release.send(()).expect("the slow worker is waiting");
        slow.join().expect("the slow worker ends");

        match loader.work.answer("bytes://same.png") {
            Some(Ok(ImagePoll::Ready { image })) => assert_eq!(
                image.pixels(),
                [egui::Color32::BLUE],
                "the newer request's picture"
            ),
            _ => panic!("the URI answers the newer request"),
        }
    }

    #[test]
    fn a_mislabelled_bomb_cannot_slip_past_the_limit() {
        // Routing is by content: PNG bytes are never deferred, whatever a URI
        // extension or MIME might claim, so they cannot reach an unbounded
        // loader. Only genuine GIF/WebP/SVG are deferred.
        assert!(
            !deferred(&pixel_bomb_png(50_000)),
            "a PNG is always bounded here"
        );

        let mut gif = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
            encoder
                .encode(&[10, 20, 30, 255], 1, 1, image::ExtendedColorType::Rgba8)
                .unwrap();
        }
        assert!(deferred(&gif), "a real GIF is deferred to the GIF loader");

        let mut webp = b"RIFF\0\0\0\0WEBPVP8 ".to_vec();
        webp.extend_from_slice(&[0_u8; 16]);
        assert!(
            deferred(&webp),
            "a real WebP is deferred to the WebP loader"
        );

        assert!(
            deferred(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
            "an SVG is deferred to the SVG loader"
        );

        // A PNG that carries SVG-looking text near its start is still a PNG.
        let mut tagged = pixel_bomb_png(50_000);
        tagged.extend_from_slice(b"<?xml <svg");
        assert!(!deferred(&tagged), "text inside a PNG does not defer it");
    }

    /// A bubble's photo is decoded only as large as it is drawn: scaled to
    /// cover its box on both sides, never up, and reporting its own size.
    #[test]
    fn a_scaled_picture_decodes_to_cover_its_box() {
        let image = decode_bounded(&encode_png(4000, 3000), PHOTO, Some([448, 448]), LARGE)
            .expect("a photo decodes");
        assert_eq!(
            image.resolution(),
            [597, 448],
            "the shorter side covers the box"
        );
        assert_eq!(image.source_size(), egui::vec2(4000.0, 3000.0));

        let small = decode_bounded(&encode_png(200, 100), PHOTO, Some([448, 448]), LARGE).unwrap();
        assert_eq!(
            small.resolution(),
            [200, 100],
            "a small picture is never enlarged"
        );
    }

    /// A box can ask for more than the GPU takes, as a long panorama drawn
    /// to cover a tall bubble does: the picture still fits the texture side.
    #[test]
    fn a_scaled_picture_still_fits_the_texture_side() {
        let image = decode_bounded(&encode_png(4000, 1000), PHOTO, Some([2048, 2048]), 1024)
            .expect("a photo decodes");
        assert_eq!(image.resolution(), [1024, 256]);
        assert_eq!(image.source_size(), egui::vec2(4000.0, 1000.0));
    }

    /// Runs `count` pictures through `decoders` and waits for them.
    fn burst(decoders: &Decoders, count: usize) {
        let (done, finished) = std::sync::mpsc::channel();
        for _ in 0..count {
            let done = done.clone();
            decoders.push(Box::new(move |scratch| {
                scratch.resize(1 << 20, 0);
                let _ = done.send(());
            }));
        }
        for _ in 0..count {
            finished
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("a queued picture decodes");
        }
    }

    /// The decoders hand memory back only once they have stayed idle for the
    /// quiet period: more pictures within it put the trim off.
    #[test]
    fn the_decoders_trim_only_after_a_quiet_period() {
        use std::time::{Duration, Instant};
        let quiet = Duration::from_millis(600);
        let decoders = Decoders::start(quiet);
        let start = Instant::now();
        burst(&decoders, 4);
        std::thread::sleep(quiet / 3);
        burst(&decoders, 4);
        std::thread::sleep(quiet / 3);
        burst(&decoders, 4);
        // Each burst came within the quiet period of the one before.
        if start.elapsed() < quiet {
            assert_eq!(
                decoders.trims.load(Ordering::Acquire),
                0,
                "trimmed while pictures kept coming"
            );
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while decoders.trims.load(Ordering::Acquire) == 0 {
            assert!(Instant::now() < deadline, "never trimmed once quiet");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(quiet * 2);
        assert_eq!(
            decoders.trims.load(Ordering::Acquire),
            1,
            "one trim for the quiet period, not one per burst"
        );
    }

    /// Scaling averages each output pixel's area, weighting colour by alpha
    /// so a transparent neighbour does not darken it, and a turned picture
    /// covers its box and reports its size as shown.
    #[test]
    fn scaling_averages_by_area_and_follows_orientation() {
        use image::metadata::Orientation;
        // 4 x 2 RGBA: a red pair, a transparent pair, then two grey columns.
        let pixels: Vec<u8> = [
            [255, 0, 0, 255],
            [0, 0, 0, 0],
            [100, 100, 100, 255],
            [200, 200, 200, 255],
        ]
        .iter()
        .cycle()
        .take(8)
        .flatten()
        .copied()
        .collect();
        let image = scaled(&pixels, [4, 2], 4, [2, 1], Orientation::NoTransforms);
        assert_eq!(image.resolution(), [2, 1]);
        assert_eq!(
            image.pixels()[0],
            egui::Color32::from_rgba_unmultiplied(255, 0, 0, 128),
            "red stays red beside transparency"
        );
        assert_eq!(image.pixels()[1], egui::Color32::from_gray(150));

        let turned = scaled(
            &vec![9; 400 * 200 * 3],
            [400, 200],
            3,
            [50, 50],
            Orientation::Rotate90,
        );
        assert_eq!(turned.source_size(), egui::vec2(200.0, 400.0));
        assert_eq!(
            turned.resolution(),
            [50, 100],
            "the shown width covers the box"
        );
    }

    #[test]
    fn a_scaled_uri_names_its_box_and_file() {
        let path = std::path::Path::new("/media/photo.jpg");
        let uri = scaled_uri(path, egui::vec2(330.0, 440.0), 2.0);
        assert_eq!(
            parse_scaled(&uri),
            Some(([704, 896], crate::util::image_uri(path).as_str())),
            "{uri}"
        );
        assert_eq!(
            scaled_uri(path, egui::vec2(331.0, 440.0), 2.0),
            uri,
            "a few points more reuse the same texture"
        );
        for kept in ["/media/a.gif", "/media/a.WEBP", "/media/a.svg"] {
            let path = std::path::Path::new(kept);
            assert_eq!(
                scaled_uri(path, egui::vec2(100.0, 100.0), 1.0),
                crate::util::image_uri(path),
                "{kept} keeps its own loader"
            );
        }
    }

    #[test]
    fn the_loader_decodes_a_scaled_uri_small_and_drops_the_file_bytes() {
        let ctx = egui::Context::default();
        let loader = BoundedImageLoader::default();
        let path = std::path::Path::new("/media/big.png");
        let file = crate::util::image_uri(path);
        ctx.include_bytes(file.clone(), encode_png(2000, 1000));
        let uri = scaled_uri(path, egui::vec2(100.0, 100.0), 1.0);
        match resolve(&loader, &ctx, &uri) {
            Ok(ImagePoll::Ready { image }) => {
                assert_eq!(image.resolution(), [256, 128]);
                assert_eq!(image.source_size(), egui::vec2(2000.0, 1000.0));
            }
            Ok(ImagePoll::Pending { .. }) => panic!("the scaled picture timed out decoding"),
            Err(err) => panic!("the scaled picture should decode, got error: {err}"),
        }
        assert!(
            ctx.try_load_bytes(&file).is_err(),
            "the file's bytes are not kept once read"
        );
    }

    #[test]
    fn the_loader_rejects_a_bomb_and_decodes_a_real_thumbnail() {
        let ctx = egui::Context::default();
        let loader = BoundedImageLoader::default();

        let bomb_uri = "bytes://thumb-bomb";
        ctx.include_bytes(bomb_uri.to_owned(), pixel_bomb_png(50_000));
        assert!(
            matches!(resolve(&loader, &ctx, bomb_uri), Err(LoadError::Loading(_))),
            "the bomb never becomes a texture"
        );

        let ok_uri = "bytes://thumb-ok";
        ctx.include_bytes(ok_uri.to_owned(), encode_png(80, 60));
        match resolve(&loader, &ctx, ok_uri) {
            Ok(ImagePoll::Ready { image }) => assert_eq!(image.resolution(), [80, 60]),
            Ok(ImagePoll::Pending { .. }) => panic!("a real thumbnail timed out decoding"),
            Err(err) => panic!("a real thumbnail should decode, got error: {err}"),
        }
    }

    /// Through every installed loader, as a draw would ask: a bomb that would
    /// once have been deferred by its text still never reaches an unbounded one.
    #[test]
    fn the_installed_loaders_reject_a_bomb() {
        let ctx = egui::Context::default();
        install(&ctx);
        let uri = "bytes://thumb-tagged-bomb";
        let mut bomb = pixel_bomb_png(50_000);
        bomb.extend_from_slice(b"<svg");
        ctx.include_bytes(uri.to_owned(), bomb);
        let deadline = Instant::now() + Duration::from_secs(10);
        let result = loop {
            match ctx.try_load_image(uri, SizeHint::default()) {
                Ok(ImagePoll::Pending { .. }) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                other => break other,
            }
        };
        assert!(
            matches!(result, Err(LoadError::Loading(_))),
            "the bounded loader answers for the bomb"
        );
    }
}
