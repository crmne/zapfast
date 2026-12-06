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

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, Mutex};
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

fn bound_for(uri: &str) -> Bound {
    if uri.starts_with("bytes://") {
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

type CacheEntry = Poll<Result<Arc<ColorImage>, String>>;

/// Installs egui_extras' loaders, then the bounded loader on top of them.
///
/// Call this in place of [`egui_extras::install_image_loaders`].
pub fn install(ctx: &egui::Context) {
    egui_extras::install_image_loaders(ctx);
    if !ctx.is_loader_installed(BoundedImageLoader::ID) {
        ctx.add_image_loader(Arc::new(BoundedImageLoader::default()));
    }
}

#[derive(Default)]
struct BoundedImageLoader {
    cache: Arc<Mutex<HashMap<String, CacheEntry>>>,
}

impl BoundedImageLoader {
    const ID: &'static str = concat!(module_path!(), "::BoundedImageLoader");

    fn spawn_decode(&self, ctx: &egui::Context, uri: &str, bound: Bound, bytes: &Bytes) {
        let uri = uri.to_owned();
        self.cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(uri.clone(), Poll::Pending);
        let ctx = ctx.clone();
        let cache = Arc::clone(&self.cache);
        let bytes = bytes.clone();
        std::thread::Builder::new()
            .name(format!("zapfast::bounded_image::load({uri:?})"))
            .spawn(move || {
                let result = decode_bounded(&bytes, bound).map(Arc::new);
                // The draw site may have forgotten the image while it decoded;
                // only repaint if the entry is still wanted.
                let repaint = {
                    let mut cache = cache.lock().unwrap_or_else(|poison| poison.into_inner());
                    if let Entry::Occupied(mut entry) = cache.entry(uri) {
                        *entry.get_mut() = Poll::Ready(result);
                        true
                    } else {
                        false
                    }
                };
                if repaint {
                    ctx.request_repaint();
                }
            })
            .expect("failed to spawn bounded image decode thread");
    }
}

/// Decodes a still raster image, rejecting one that would allocate past the
/// bound before reserving the buffer. Mirrors [`crate::animation`]'s poster
/// decode: bound the reader (which rejects an oversized header before pixels),
/// then reserve the decoded size against the allowance.
fn decode_bounded(bytes: &[u8], bound: Bound) -> Result<ColorImage, String> {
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
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())?;
    image.apply_orientation(orientation);
    let size = [image.width() as usize, image.height() as usize];
    // `into_rgba8` reuses an RGBA buffer instead of copying it.
    let buffer = image.into_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied(
        size,
        buffer.as_flat_samples().as_slice(),
    ))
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

        let cached = self
            .cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(uri)
            .cloned();
        if let Some(entry) = cached {
            return match entry {
                Poll::Ready(Ok(image)) => Ok(ImagePoll::Ready { image }),
                Poll::Ready(Err(err)) => Err(LoadError::Loading(err)),
                Poll::Pending => Ok(ImagePoll::Pending { size: None }),
            };
        }

        match ctx.try_load_bytes(uri) {
            Ok(BytesPoll::Ready { bytes, .. }) => {
                if deferred(&bytes) {
                    return Err(LoadError::NotSupported);
                }
                self.spawn_decode(ctx, uri, bound_for(uri), &bytes);
                Ok(ImagePoll::Pending { size: None })
            }
            Ok(BytesPoll::Pending { size }) => Ok(ImagePoll::Pending { size }),
            Err(err) => Err(err),
        }
    }

    fn forget(&self, uri: &str) {
        self.cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(uri);
    }

    fn forget_all(&self) {
        self.cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
    }

    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .map(|entry| match entry {
                Poll::Ready(Ok(image)) => image.pixels.len() * std::mem::size_of::<egui::Color32>(),
                Poll::Ready(Err(err)) => err.len(),
                Poll::Pending => 0,
            })
            .sum()
    }

    fn has_pending(&self) -> bool {
        self.cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .any(Poll::is_pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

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
            decode_bounded(&bomb, THUMBNAIL).is_err(),
            "the pixel bomb must be rejected under the thumbnail bound"
        );
        assert!(
            decode_bounded(&bomb, PHOTO).is_err(),
            "the pixel bomb must be rejected under the photo bound too"
        );
    }

    #[test]
    fn a_normal_thumbnail_still_decodes() {
        let image =
            decode_bounded(&encode_png(64, 48), THUMBNAIL).expect("a real thumbnail decodes");
        assert_eq!(image.size, [64, 48]);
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
            Ok(ImagePoll::Ready { image }) => assert_eq!(image.size, [80, 60]),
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
