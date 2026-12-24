//! Releases egui's per-URI image caches for images that leave the screen.
//!
//! egui caches the bytes, the decoded pixels, and the GPU texture of every URI
//! it has loaded. It only ever evicts the textures of `.svg` files, so left
//! alone a session that scrolls through photos holds every one of them for
//! good. Each draw site registers its URI here, and [`sweep`] forgets the ones
//! drawn longest ago once the images off screen hold more than a byte budget.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Decoded pixels kept resident, in bytes. Anything the current frame drew is
/// always kept, so this only bounds what has scrolled away. A count would
/// hold a hundred small thumbnails and a hundred full photos alike.
pub(crate) const BUDGET: usize = 48 * 1024 * 1024;

/// What an image counts against [`BUDGET`] until its decoder reports its size
/// ([`sized`]): one still loading, or one decoded by egui_extras' own loaders
/// (GIF, WebP, SVG). 96 such images fill the budget.
const UNSIZED: usize = BUDGET / 96;

struct Entry {
    /// Frame the image was last drawn on.
    frame: u64,
    /// Whether its bytes are registered with egui's byte loader. egui drops
    /// them once the texture is uploaded, so this is what says a later draw
    /// has to register them again.
    registered: bool,
    /// Whether this URI has been requested under
    /// [`egui::TextureOptions::default()`]. Custom-options viewer draws and
    /// prefetches leave this false so loading placeholders never kick off a
    /// duplicate full-size default-options texture load for the current photo.
    default_options: bool,
    /// Bytes of decoded pixels, once known.
    bytes: Option<usize>,
}

impl Entry {
    fn new(frame: u64, registered: bool, default_options: bool) -> Self {
        Self {
            frame,
            registered,
            default_options,
            bytes: None,
        }
    }

    fn cost(&self) -> usize {
        self.bytes.unwrap_or(UNSIZED)
    }
}

#[derive(Clone, Default)]
struct Registry(Arc<Mutex<HashMap<String, Entry>>>);

fn registry(ctx: &egui::Context) -> Registry {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Registry>(egui::Id::unique("image-cache"))
            .clone()
    })
}

/// Registers `bytes` under `uri`, and marks the image as drawn this frame.
///
/// Re-registers them after [`sweep`] has forgotten the image, or after egui
/// has dropped them once the texture was uploaded.
pub fn include(ctx: &egui::Context, uri: &str, bytes: &[u8]) {
    let frame = ctx.cumulative_frame_nr();
    let registry = registry(ctx);
    let mut entries = registry.0.lock().unwrap_or_else(|p| p.into_inner());
    let fresh = match entries.get_mut(uri) {
        Some(entry) => {
            entry.frame = frame;
            entry.default_options = true;
            !std::mem::replace(&mut entry.registered, true)
        }
        None => {
            entries.insert(uri.to_owned(), Entry::new(frame, true, true));
            true
        }
    };
    drop(entries);
    if fresh {
        ctx.include_bytes(uri.to_owned(), bytes.to_vec());
    }
}

/// Marks an image URI as drawn this frame with [`egui::TextureOptions::default()`].
pub fn touch(ctx: &egui::Context, uri: &str) {
    touch_with_options(ctx, uri, egui::TextureOptions::default());
}

/// Marks an image URI as drawn this frame with `options`. Non-default texture
/// options keep the URI resident without claiming a default-options texture
/// already exists for it.
pub(crate) fn touch_with_options(ctx: &egui::Context, uri: &str, options: egui::TextureOptions) {
    let frame = ctx.cumulative_frame_nr();
    let is_default = options == egui::TextureOptions::default();
    let registry = registry(ctx);
    let mut entries = registry.0.lock().unwrap_or_else(|p| p.into_inner());
    match entries.get_mut(uri) {
        Some(entry) => {
            entry.frame = frame;
            entry.default_options |= is_default;
        }
        None => {
            entries.insert(uri.to_owned(), Entry::new(frame, false, is_default));
        }
    }
}

/// Whether `uri` is currently tracked as resident in the image cache, without
/// updating its recency or triggering a load.
pub(crate) fn is_resident(ctx: &egui::Context, uri: &str) -> bool {
    ctx.data(|data| data.get_temp::<Registry>(egui::Id::unique("image-cache")))
        .is_some_and(|registry| {
            registry
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains_key(uri)
        })
}

/// Decoded bytes the image under `uri` is weighed at, if it is resident.
pub(crate) fn resident_bytes(ctx: &egui::Context, uri: &str) -> Option<usize> {
    let registry = ctx.data(|data| data.get_temp::<Registry>(egui::Id::unique("image-cache")))?;
    let entries = registry.0.lock().unwrap_or_else(|p| p.into_inner());
    entries.get(uri).map(Entry::cost)
}

/// Whether `uri` is currently tracked as resident under
/// [`egui::TextureOptions::default()`], without updating its recency or
/// triggering a load.
pub(crate) fn is_default_resident(ctx: &egui::Context, uri: &str) -> bool {
    ctx.data(|data| data.get_temp::<Registry>(egui::Id::unique("image-cache")))
        .is_some_and(|registry| {
            registry
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(uri)
                .is_some_and(|entry| entry.default_options)
        })
}

/// Returns a resident scaled copy of `file_uri` (preferring the largest decoded
/// copy, then the most recently drawn), without updating its recency or
/// triggering a load.
pub(crate) fn resident_scaled(ctx: &egui::Context, file_uri: &str) -> Option<String> {
    ctx.data(|data| data.get_temp::<Registry>(egui::Id::unique("image-cache")))
        .and_then(|registry| {
            registry
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .filter(|(key, entry)| {
                    entry.default_options
                        && crate::bounded_image::file_of(key) == file_uri
                        && key.as_str() != file_uri
                })
                .max_by_key(|(_, entry)| (entry.bytes.unwrap_or(0), entry.frame))
                .map(|(key, _)| key.clone())
        })
}

/// Drops `uri` from the residency table without clearing loader-side caches,
/// so a failed prefetch is neither pinned nor retried against disk every frame.
///
/// If `uri` already has a default-options texture or registered bytes tracked
/// (for example a still `.webp` bubble texture loaded earlier), the entry is
/// preserved so [`sweep`] continues to account for that surviving texture.
pub(crate) fn untrack(ctx: &egui::Context, uri: &str) {
    if let Some(registry) =
        ctx.data(|data| data.get_temp::<Registry>(egui::Id::unique("image-cache")))
    {
        let mut entries = registry.0.lock().unwrap_or_else(|p| p.into_inner());
        if entries
            .get(uri)
            .is_some_and(|entry| !entry.default_options && !entry.registered)
        {
            entries.remove(uri);
        }
    }
}

/// Records how many bytes of pixels the image under `uri` decoded to, so
/// [`sweep`] can weigh it. The decoder calls this off the UI thread; an image
/// forgotten while it decoded stays forgotten.
pub fn sized(ctx: &egui::Context, uri: &str, bytes: usize) {
    let registry = registry(ctx);
    let mut entries = registry.0.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(entry) = entries.get_mut(uri) {
        entry.bytes = Some(bytes);
    }
}

/// Forgets one image now rather than once it falls out of the resident
/// window: the info panel frees its thumbnails when it closes. A later draw
/// registers the bytes again. Forgetting a file forgets the copies of it
/// decoded at a smaller size too ([`crate::bounded_image::scaled_uri`]), so a
/// file replaced under the same name is read afresh everywhere.
pub fn forget(ctx: &egui::Context, uri: &str) {
    let scaled: Vec<String> = {
        let registry = registry(ctx);
        let mut entries = registry.0.lock().unwrap_or_else(|p| p.into_inner());
        entries.remove(uri);
        let scaled: Vec<String> = entries
            .keys()
            .filter(|key| crate::bounded_image::file_of(key) == uri && key.as_str() != uri)
            .cloned()
            .collect();
        for key in &scaled {
            entries.remove(key);
        }
        scaled
    };
    ctx.forget_image(uri);
    for key in scaled {
        ctx.forget_image(&key);
    }
}

/// The copies of the file at `file_uri` decoded at a smaller size that are
/// resident, the largest first.
pub(crate) fn resident_scaled(ctx: &egui::Context, file_uri: &str) -> Vec<String> {
    let registry = registry(ctx);
    let entries = registry.0.lock().unwrap_or_else(|p| p.into_inner());
    let mut copies: Vec<(&String, usize)> = entries
        .iter()
        .filter(|(key, _)| {
            crate::bounded_image::file_of(key) == file_uri && key.as_str() != file_uri
        })
        .filter_map(|(key, entry)| Some((key, entry.bytes?)))
        .collect();
    copies.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
    copies.into_iter().map(|(key, _)| key.clone()).collect()
}

/// Forgets the images that have not been drawn for the longest, until the
/// rest fit in the budget (48 MiB of decoded pixels).
///
/// Images the current frame drew are never forgotten, so a frame that shows
/// more than the budget holds does not reload them on the next one.
pub fn sweep(ctx: &egui::Context) {
    let frame = ctx.cumulative_frame_nr();
    let stale: Vec<String> = {
        let registry = registry(ctx);
        let mut entries = registry.0.lock().unwrap_or_else(|p| p.into_inner());
        let mut held: usize = entries.values().map(Entry::cost).sum();
        if held <= BUDGET {
            return;
        }
        let mut idle: Vec<(u64, String, usize)> = entries
            .iter()
            .filter(|(_, entry)| entry.frame < frame)
            .map(|(uri, entry)| (entry.frame, uri.clone(), entry.cost()))
            .collect();
        idle.sort_unstable();
        let mut stale = Vec::new();
        for (_, uri, cost) in idle {
            if held <= BUDGET {
                break;
            }
            held -= cost;
            entries.remove(&uri);
            stale.push(uri);
        }
        stale
    };
    for uri in stale {
        ctx.forget_image(&uri);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        ctx
    }

    /// Advances the frame counter the way a repaint would.
    fn frame(ctx: &egui::Context) {
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
    }

    fn registered(ctx: &egui::Context, uri: &str) -> bool {
        ctx.try_load_bytes(uri).is_ok()
    }

    fn uri(index: usize) -> String {
        format!("bytes://test-{index:04}")
    }

    /// How many images of unknown size the budget holds.
    const UNSIZED_RESIDENT: usize = BUDGET / UNSIZED;

    /// Answers in the same frame, so a test can watch a texture being
    /// allocated without waiting on a decoding thread.
    struct ReadyLoader;

    impl egui::load::ImageLoader for ReadyLoader {
        fn id(&self) -> &str {
            "zapfast::image_cache::tests::ReadyLoader"
        }

        fn load(
            &self,
            _ctx: &egui::Context,
            _uri: &str,
            _size_hint: egui::load::SizeHint,
        ) -> egui::load::ImageLoadResult {
            Ok(egui::load::ImagePoll::Ready {
                image: std::sync::Arc::new(egui::ColorImage::example()),
            })
        }

        fn forget(&self, _uri: &str) {}

        fn forget_all(&self) {}

        fn byte_size(&self) -> usize {
            0
        }
    }

    /// Draws `shown` and then sweeps, the way a frame of the app does.
    fn draw(ctx: &egui::Context, shown: &[String]) -> egui::FullOutput {
        ctx.run_ui(egui::RawInput::default(), |ui| {
            for uri in shown {
                ui.add(egui::Image::from_uri(uri.clone()));
            }
            sweep(ui.ctx());
        })
    }

    fn allocated(ctx: &egui::Context) -> usize {
        let manager = ctx.tex_manager();
        manager.read().num_allocated()
    }

    #[test]
    fn a_forgotten_image_is_released_and_registers_again_when_drawn() {
        let ctx = context();
        include(&ctx, &uri(1), b"image bytes");
        assert!(registered(&ctx, &uri(1)));
        forget(&ctx, &uri(1));
        assert!(
            !registered(&ctx, &uri(1)),
            "forgotten at once, not swept later"
        );
        include(&ctx, &uri(1), b"image bytes");
        assert!(registered(&ctx, &uri(1)), "a later draw registers it again");
    }

    #[test]
    fn forgetting_a_file_forgets_its_scaled_copies() {
        let ctx = context();
        let path = std::path::Path::new("/media/photo.jpg");
        let file = crate::util::image_uri(path);
        let scaled = crate::bounded_image::scaled_uri(path, egui::vec2(100.0, 100.0), 1.0);
        let other = crate::bounded_image::scaled_uri(
            std::path::Path::new("/media/other.jpg"),
            egui::vec2(100.0, 100.0),
            1.0,
        );
        include(&ctx, &scaled, b"photo");
        include(&ctx, &other, b"other");
        forget(&ctx, &file);
        assert!(
            !registered(&ctx, &scaled),
            "the scaled copy goes with its file"
        );
        assert!(registered(&ctx, &other), "another file's copy stays");
    }

    #[test]
    fn images_the_current_frame_drew_are_never_released() {
        let ctx = context();
        let total = UNSIZED_RESIDENT + 40;
        for index in 0..total {
            include(&ctx, &uri(index), b"image bytes");
        }
        // A frame that shows more images than the window holds must not drop
        // the ones it is showing right now.
        sweep(&ctx);
        for index in 0..total {
            assert!(registered(&ctx, &uri(index)), "{} was released", uri(index));
        }
    }

    #[test]
    fn images_that_scroll_away_are_released() {
        let ctx = context();
        let total = UNSIZED_RESIDENT + 40;
        for index in 0..total {
            include(&ctx, &uri(index), b"image bytes");
        }
        frame(&ctx);
        sweep(&ctx);
        let kept = (0..total)
            .filter(|index| registered(&ctx, &uri(*index)))
            .count();
        assert_eq!(
            kept, UNSIZED_RESIDENT,
            "the window should hold exactly its budget"
        );
    }

    #[test]
    fn a_released_image_is_registered_again_when_it_comes_back() {
        let ctx = context();
        for index in 0..UNSIZED_RESIDENT + 40 {
            include(&ctx, &uri(index), b"image bytes");
        }
        frame(&ctx);
        sweep(&ctx);
        // The oldest URI lost its bytes. Drawing it again must put them back,
        // because egui has no other way to resolve a `bytes://` image.
        include(&ctx, &uri(0), b"image bytes");
        assert!(registered(&ctx, &uri(0)));
    }

    /// Images are weighed by their pixels: three times as many small ones
    /// as the budget would hold unweighed all stay, and the one full-budget
    /// photo drawn before them is what goes.
    #[test]
    fn the_budget_counts_bytes_not_images() {
        let ctx = context();
        let photo = uri(9_000);
        include(&ctx, &photo, b"photo bytes");
        sized(&ctx, &photo, BUDGET);
        frame(&ctx);
        let thumbnails = UNSIZED_RESIDENT * 3;
        for index in 0..thumbnails {
            include(&ctx, &uri(index), b"image bytes");
            sized(&ctx, &uri(index), 64 * 64 * 4);
        }
        frame(&ctx);
        sweep(&ctx);
        assert!(!registered(&ctx, &photo), "the big photo off screen goes");
        let kept = (0..thumbnails)
            .filter(|index| registered(&ctx, &uri(*index)))
            .count();
        assert_eq!(kept, thumbnails, "small images all fit the budget");
    }

    #[test]
    fn images_that_scroll_away_free_their_texture() {
        let ctx = context();
        ctx.add_image_loader(std::sync::Arc::new(ReadyLoader));
        let uris: Vec<String> = (0..UNSIZED_RESIDENT + 8).map(uri).collect();
        for uri in &uris {
            include(&ctx, uri, b"image bytes");
        }
        let mut showing = draw(&ctx, &uris);
        let shown = allocated(&ctx);
        assert!(
            shown >= uris.len(),
            "a drawn image should own a texture, saw {shown} for {} images",
            uris.len()
        );
        showing.textures_delta.clear();

        // Nothing on screen: the images past the window go, and the frame that
        // released them is the one that tells the painter to delete them.
        let mut empty = draw(&ctx, &[]);
        assert_eq!(
            empty.textures_delta.free.len(),
            8,
            "the swept textures should be freed by the painter"
        );
        assert_eq!(allocated(&ctx), shown - 8);
        empty.textures_delta.clear();
    }

    #[test]
    fn is_resident_and_untrack_reflect_cache_membership() {
        let ctx = context();
        let custom = egui::TextureOptions {
            mipmap_mode: Some(egui::TextureFilter::Linear),
            ..egui::TextureOptions::LINEAR
        };
        let u = uri(42);
        assert!(!is_resident(&ctx, &u));

        // Custom-options-only entries (such as a failed viewer prefetch) are
        // dropped by `untrack`.
        touch_with_options(&ctx, &u, custom);
        assert!(is_resident(&ctx, &u));
        untrack(&ctx, &u);
        assert!(
            !is_resident(&ctx, &u),
            "untrack removes custom-options-only residency"
        );

        // Entries with a surviving default-options texture or registered bytes
        // stay tracked so `sweep` continues to account for and evict them.
        include(&ctx, &u, b"image bytes");
        assert!(is_resident(&ctx, &u));
        assert!(is_default_resident(&ctx, &u));

        untrack(&ctx, &u);
        assert!(
            is_resident(&ctx, &u),
            "untrack preserves tracking when a default-options texture or bytes survive"
        );
        assert!(
            registered(&ctx, &u),
            "loader state remains intact after untrack"
        );

        forget(&ctx, &u);
        assert!(!is_resident(&ctx, &u));
        assert!(!registered(&ctx, &u));
    }

    #[test]
    fn resident_scaled_finds_the_best_scaled_copy_for_a_file() {
        let ctx = context();
        let path = std::path::Path::new("/media/card.jpg");
        let file = crate::util::image_uri(path);
        assert_eq!(resident_scaled(&ctx, &file), None);

        // Full file URI alone does not match as a scaled copy.
        touch(&ctx, &file);
        assert_eq!(resident_scaled(&ctx, &file), None);

        let small = crate::bounded_image::scaled_uri(path, egui::vec2(140.0, 80.0), 1.0);
        let carousel = crate::bounded_image::scaled_uri(path, egui::vec2(280.0, 156.8), 1.0);
        touch(&ctx, &small);
        sized(&ctx, &small, 140 * 80 * 4);
        assert_eq!(resident_scaled(&ctx, &file), Some(small.clone()));

        touch(&ctx, &carousel);
        sized(&ctx, &carousel, 280 * 157 * 4);
        assert_eq!(resident_scaled(&ctx, &file), Some(carousel));
    }

    #[test]
    fn custom_options_touch_does_not_mark_default_residency() {
        let ctx = context();
        let custom = egui::TextureOptions {
            mipmap_mode: Some(egui::TextureFilter::Linear),
            ..egui::TextureOptions::LINEAR
        };
        let u1 = uri(101);
        touch_with_options(&ctx, &u1, custom);
        assert!(is_resident(&ctx, &u1));
        assert!(!is_default_resident(&ctx, &u1));

        // A later default touch sets default residency, and subsequent custom
        // touches preserve it.
        touch(&ctx, &u1);
        assert!(is_default_resident(&ctx, &u1));
        touch_with_options(&ctx, &u1, custom);
        assert!(is_default_resident(&ctx, &u1));

        // Forgetting clears both flags.
        forget(&ctx, &u1);
        assert!(!is_resident(&ctx, &u1));
        assert!(!is_default_resident(&ctx, &u1));
    }
}
