//! The chat wallpaper: a colour, the default doodles over it, or an image of
//! the reader's own in place of both.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

use egui::{Color32, ColorImage, Rect, TextureHandle, TextureOptions, Vec2, pos2};

/// The default doodle tile, drawn from Lucide icons (ISC, see
/// `assets/icons/LICENSE.txt`). It is embedded so the wallpaper works offline
/// and does not depend on a third-party request at runtime.
const DEFAULT_SVG: &[u8] = include_bytes!("../assets/wallpaper.svg");

/// The longest side a wallpaper image keeps, which bounds its texture to about
/// 26 MB even for a square picture while staying sharp on a 1440p display.
pub const MAX_SIDE: u32 = 2560;

/// The extensions a copied wallpaper image may have.
const EXTENSIONS: [&str; 4] = ["jpg", "png", "webp", "gif"];

#[derive(Clone, Default)]
struct Cache(Arc<Mutex<Option<TextureHandle>>>);

/// The uploaded custom image and which image it was made from.
#[derive(Clone)]
struct ImageTexture {
    generation: u64,
    texture: TextureHandle,
}

/// What the conversation shows behind its bubbles.
#[derive(Clone)]
pub struct Look {
    /// The background colour, with the Theme choice already resolved.
    pub color: Color32,
    /// Whether the doodles are drawn over the colour.
    pub doodles: bool,
    /// A decoded image of the reader's, which wins over colour and doodles.
    pub image: Option<Ready>,
}

/// Paint the wallpaper over the conversation panel.
pub fn paint(ui: &egui::Ui, look: &Look) {
    paint_rect(ui, ui.max_rect(), look);
}

/// Paint the wallpaper into a bounded rectangle: the image cover-fitted if
/// there is one, otherwise the colour with the SVG's intrinsic 374 x 666
/// logical-pixel doodle tile repeated in both axes.
pub fn paint_rect(ui: &egui::Ui, rect: Rect, look: &Look) {
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 0.0, look.color);

    match &look.image {
        Some(image) => {
            // Without a texture the image is being decoded again for this
            // window: the colour stands in for a moment.
            if let Some(texture) = image_texture(ui.ctx(), image) {
                let uv = cover_uv(texture.resolution_vec2(), rect.size());
                painter.image(texture.id(), rect, uv, Color32::WHITE);
            }
            return;
        }
        None => forget_image(ui.ctx()),
    }

    if !look.doodles {
        return;
    }

    let Some(texture) = texture(ui.ctx()) else {
        return;
    };

    let tile = texture.resolution_vec2();
    if tile.x <= 0.0 || tile.y <= 0.0 {
        return;
    }

    let line = doodle_ink(look.color);
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let origin = pos2(0.0, 0.0);
    let first_x = origin.x + (rect.left() - origin.x).div_euclid(tile.x) * tile.x;
    let first_y = origin.y + (rect.top() - origin.y).div_euclid(tile.y) * tile.y;

    let mut y = first_y;
    while y < rect.bottom() {
        let mut x = first_x;
        while x < rect.right() {
            let tile_rect = Rect::from_min_size(pos2(x, y), tile);
            if tile_rect.intersects(rect) {
                painter.image(texture.id(), tile_rect, uv, line);
            }
            x += tile.x;
        }
        y += tile.y;
    }
}

/// How far a doodle line's luma stands below a light background, as in
/// WhatsApp Web's default light wallpaper: its beige doodle tile (ink
/// rgb(156, 105, 72)) at opacity 0.1 over #F5F1EB.
const DARK_INK_STEP: f32 = 12.8;
/// How far a doodle line's luma stands above a dark background, as in
/// WhatsApp Web's default dark wallpaper: its white doodle tile at opacity
/// 0.06 over #161717.
const LIGHT_INK_STEP: f32 = 14.0;

/// The doodles' tint over `background`: whichever of near-black or white
/// stands further from it, as opaque as it takes to differ from the
/// background by WhatsApp's own step. Any theme colour then shows the doodles
/// as faintly as WhatsApp's default wallpapers do, mid-tones included.
pub fn doodle_ink(background: Color32) -> Color32 {
    const DARK_INK: u8 = 30;
    const LIGHT_INK: u8 = 255;
    let luma = 0.2126 * f32::from(background.r())
        + 0.7152 * f32::from(background.g())
        + 0.0722 * f32::from(background.b());
    let (ink, step) = if luma - f32::from(DARK_INK) > f32::from(LIGHT_INK) - luma {
        (DARK_INK, -DARK_INK_STEP)
    } else {
        (LIGHT_INK, LIGHT_INK_STEP)
    };
    // The ink chosen is always the further one, at least half of 225 away,
    // so the alpha stays under a tenth.
    let ideal = step / (f32::from(ink) - luma) * 255.0;
    // egui stores and blends the tint premultiplied, rounded to a byte, so a
    // step this small is kept by whichever neighbouring alpha draws closer.
    let tint = |alpha: f32| Color32::from_rgba_unmultiplied(ink, ink, ink, alpha as u8);
    let drawn = |tint: Color32| f32::from(tint.r()) - f32::from(tint.a()) / 255.0 * luma;
    let (lower, upper) = (tint(ideal.floor()), tint(ideal.ceil()));
    if (drawn(lower) - step).abs() <= (drawn(upper) - step).abs() {
        lower
    } else {
        upper
    }
}

/// The part of an image of `image` size that covers `area` while keeping its
/// aspect ratio: the whole of its shorter dimension, centred on the longer.
pub fn cover_uv(image: Vec2, area: Vec2) -> Rect {
    let full = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    if image.x <= 0.0 || image.y <= 0.0 || area.x <= 0.0 || area.y <= 0.0 {
        return full;
    }
    let image_aspect = image.x / image.y;
    let area_aspect = area.x / area.y;
    if image_aspect > area_aspect {
        let visible = area_aspect / image_aspect;
        let left = (1.0 - visible) / 2.0;
        Rect::from_min_max(pos2(left, 0.0), pos2(left + visible, 1.0))
    } else {
        let visible = image_aspect / area_aspect;
        let top = (1.0 - visible) / 2.0;
        Rect::from_min_max(pos2(0.0, top), pos2(1.0, top + visible))
    }
}

fn image_texture_id() -> egui::Id {
    egui::Id::unique("chat-wallpaper-image")
}

/// The custom image's texture, uploaded once per image and window. The
/// upload takes the decoded pixels, so no copy stays in memory beside the
/// texture; a window that finds them gone asks for another decode and has
/// none until it lands.
fn image_texture(ctx: &egui::Context, ready: &Ready) -> Option<TextureHandle> {
    let cached = ctx.data(|data| data.get_temp::<ImageTexture>(image_texture_id()));
    if let Some(cached) = cached.filter(|cached| cached.generation == ready.generation) {
        return Some(cached.texture);
    }
    let image = {
        let mut shared = ready.shared.lock().unwrap_or_else(|p| p.into_inner());
        if shared.generation != ready.generation {
            return None;
        }
        match shared.image.take() {
            Some(image) => image,
            None => {
                if !std::mem::replace(&mut shared.wanted, true) {
                    ctx.request_repaint();
                }
                return None;
            }
        }
    };
    let options = TextureOptions {
        mipmap_mode: Some(egui::TextureFilter::Linear),
        ..TextureOptions::LINEAR
    };
    let texture = ctx.load_texture("chat-wallpaper-image", image, options);
    ctx.data_mut(|data| {
        data.insert_temp(
            image_texture_id(),
            ImageTexture {
                generation: ready.generation,
                texture: texture.clone(),
            },
        );
    });
    Some(texture)
}

/// Drops the custom image's texture, which frees it once nothing draws it.
pub fn forget_image(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<ImageTexture>(image_texture_id()));
}

/// The textures a window holds for the custom image and the doodle tile, for
/// telling them apart in painted shapes.
#[cfg(test)]
pub(crate) fn texture_ids(ctx: &egui::Context) -> (Option<egui::TextureId>, egui::TextureId) {
    let image = ctx.data(|data| data.get_temp::<ImageTexture>(image_texture_id()));
    let doodles = texture(ctx).expect("the doodle tile renders");
    (image.map(|image| image.texture.id()), doodles.id())
}

fn texture(ctx: &egui::Context) -> Option<TextureHandle> {
    let cache = ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Cache>(egui::Id::unique("chat-wallpaper"))
            .clone()
    });
    let mut cached = cache
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(texture) = cached.as_ref() {
        return Some(texture.clone());
    }

    let image = rasterize()?;
    let texture = ctx.load_texture("chat-wallpaper", image, TextureOptions::LINEAR);
    *cached = Some(texture.clone());
    Some(texture)
}

fn rasterize() -> Option<ColorImage> {
    // The source uses currentColor. Render a white mask once, then use the
    // painter tint to adapt the line colour and opacity to the active theme.
    let source = String::from_utf8_lossy(DEFAULT_SVG).replace("currentColor", "#ffffff");
    let tree =
        resvg::usvg::Tree::from_data(source.as_bytes(), &resvg::usvg::Options::default()).ok()?;
    let size = tree.size();
    let width = size.width().round() as u32;
    let height = size.height().round() as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect::<Vec<u8>>();
    Some(ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        &rgba,
    ))
}

/// The wallpaper image named in the settings, decoded off the interface
/// thread. A file that is missing or cannot be decoded leaves the colour in
/// place and is not tried again until the setting changes.
///
/// The decoded pixels only wait here for a window to upload them, and go
/// with the upload: a window opened later has the file decoded again.
#[derive(Default)]
pub struct CustomImage {
    /// The file last asked for.
    path: Option<PathBuf>,
    /// Bumped for every new file, so a window's texture of an earlier one is
    /// replaced even when the copy kept its name.
    generation: u64,
    /// Whether the file decoded, so the conversation draws it.
    decoded: bool,
    shared: Arc<Mutex<Shared>>,
    pending: Option<mpsc::Receiver<Result<ColorImage, String>>>,
}

/// The pixels on their way to a window's texture.
#[derive(Default)]
struct Shared {
    /// The generation the pixels and the request are for.
    generation: u64,
    image: Option<Arc<ColorImage>>,
    /// A window has no texture and found no pixels: decode the file again.
    wanted: bool,
}

/// A decoded wallpaper image, for the windows to upload.
#[derive(Clone)]
pub struct Ready {
    generation: u64,
    shared: Arc<Mutex<Shared>>,
}

impl CustomImage {
    /// Follows the setting: decodes a newly named file on a thread, drops the
    /// image when the setting is cleared, and collects a finished decode.
    pub fn sync(&mut self, wanted: Option<&Path>, waker: &crate::backend::Waker) {
        let again =
            self.pending.is_none() && self.decoded && std::mem::take(&mut self.lock().wanted);
        if self.path.as_deref() != wanted || again {
            if self.path.as_deref() != wanted {
                self.path = wanted.map(Path::to_path_buf);
                self.generation += 1;
                self.decoded = false;
                *self.lock() = Shared {
                    generation: self.generation,
                    ..Shared::default()
                };
            }
            self.pending = None;
            if let Some(path) = self.path.clone() {
                let (sender, receiver) = mpsc::channel();
                let waker = waker.clone();
                let spawned = std::thread::Builder::new()
                    .name("wallpaper-image".into())
                    .spawn(move || {
                        let _ = sender.send(decode(&path));
                        waker.wake();
                    });
                match spawned {
                    Ok(_) => self.pending = Some(receiver),
                    Err(error) => log::debug!("could not start decoding the wallpaper: {error}"),
                }
            }
        }
        let Some(pending) = &self.pending else {
            return;
        };
        match pending.try_recv() {
            Ok(Ok(image)) => {
                let mut shared = self.lock();
                shared.image = Some(Arc::new(image));
                // A window that asked while this decode ran is answered by it.
                shared.wanted = false;
                drop(shared);
                self.decoded = true;
                self.pending = None;
            }
            Ok(Err(error)) => {
                let name = self
                    .path
                    .as_deref()
                    .and_then(Path::file_name)
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                log::debug!("wallpaper image {name} is not shown: {error}");
                // Not tried again until the setting changes, even by a window that has no
                // texture: it draws the colour.
                self.decoded = false;
                *self.lock() = Shared {
                    generation: self.generation,
                    ..Shared::default()
                };
                self.pending = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
        }
    }

    /// Decodes the file again at the next [`Self::sync`], for a new image
    /// copied over the old one's name.
    pub fn reload(&mut self) {
        self.path = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Only hand a view the image belonging to its current settings. In-flight
    /// decodes and a just-replaced account must not flash an earlier image.
    pub fn ready_for(&self, path: &Path) -> Option<Ready> {
        (self.path.as_deref() == Some(path))
            .then(|| self.ready())
            .flatten()
    }

    /// The decoded image, once the file has decoded.
    pub fn ready(&self) -> Option<Ready> {
        self.decoded.then(|| Ready {
            generation: self.generation,
            shared: Arc::clone(&self.shared),
        })
    }

    /// Shows `image` for `path` at once, for demos and layout tests.
    #[cfg(any(test, feature = "demo"))]
    pub fn show_now(&mut self, path: &Path, image: ColorImage) {
        self.path = Some(path.to_path_buf());
        self.generation += 1;
        self.decoded = true;
        *self.lock() = Shared {
            generation: self.generation,
            image: Some(Arc::new(image)),
            wanted: false,
        };
        self.pending = None;
    }
}

/// Reads an image for display, no larger than [`MAX_SIDE`].
pub fn decode(path: &Path) -> Result<ColorImage, String> {
    let decoded = image::ImageReader::open(path)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|error| error.to_string())?
        .decode()
        .map_err(|error| error.to_string())?;
    let rgba = bounded(decoded).to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

fn bounded(image: image::DynamicImage) -> image::DynamicImage {
    if image.width().max(image.height()) > MAX_SIDE {
        image.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle)
    } else {
        image
    }
}

/// Copies a chosen image to ZapFast's own `wallpaper.<ext>`, so the original
/// may move or go. An image larger than [`MAX_SIDE`] is scaled down first and
/// stored as JPEG, or PNG when it has transparency; a smaller one is copied as
/// it is. Earlier copies are removed once the new one is in place.
pub fn import(source: &Path, state: &Path) -> Result<PathBuf, String> {
    let bytes = std::fs::read(source).map_err(|error| error.to_string())?;
    let format = image::guess_format(&bytes).map_err(|_| "not an image".to_owned())?;
    let decoded =
        image::load_from_memory_with_format(&bytes, format).map_err(|error| error.to_string())?;
    let (contents, extension) = if decoded.width().max(decoded.height()) > MAX_SIDE {
        encode(&bounded(decoded))?
    } else {
        let extension = match format {
            image::ImageFormat::Jpeg => "jpg",
            image::ImageFormat::Png => "png",
            image::ImageFormat::WebP => "webp",
            image::ImageFormat::Gif => "gif",
            _ => return Err("unsupported image format".to_owned()),
        };
        (bytes, extension)
    };
    let target = state.join(format!("wallpaper.{extension}"));
    fastframe_file::write(&target, contents).map_err(|error| error.to_string())?;
    for other in EXTENSIONS.into_iter().filter(|other| *other != extension) {
        let _ = std::fs::remove_file(state.join(format!("wallpaper.{other}")));
    }
    Ok(target)
}

/// Store one chat's chosen image separately from all other chat and account
/// wallpapers. Unique directories also keep an in-flight replacement from
/// overwriting the previous choice before the interface accepts it.
pub fn import_chat(source: &Path, state: &Path) -> Result<PathBuf, String> {
    let directory = tempfile::Builder::new()
        .prefix("chat-wallpaper-")
        .tempdir_in(state)
        .map_err(|error| error.to_string())?;
    let path = import(source, directory.path())?;
    drop(directory.keep());
    Ok(path)
}

/// Remove only a wallpaper copied into this account's own generated folder.
pub fn remove_chat(path: &Path, state: &Path) {
    let Some(parent) = path.parent() else { return };
    if parent.parent() == Some(state)
        && parent
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("chat-wallpaper-"))
        && EXTENSIONS.iter().any(|extension| {
            path.file_name()
                .is_some_and(|name| name == std::ffi::OsStr::new(&format!("wallpaper.{extension}")))
        })
    {
        remove(parent);
        let _ = std::fs::remove_dir(parent);
    }
}

fn encode(image: &image::DynamicImage) -> Result<(Vec<u8>, &'static str), String> {
    let mut contents = Vec::new();
    let extension = if image.color().has_alpha() {
        image
            .write_to(
                &mut std::io::Cursor::new(&mut contents),
                image::ImageFormat::Png,
            )
            .map_err(|error| error.to_string())?;
        "png"
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut contents, 90)
            .encode_image(&image.to_rgb8())
            .map_err(|error| error.to_string())?;
        "jpg"
    };
    Ok((contents, extension))
}

/// Deletes ZapFast's copy of the wallpaper image, whatever its extension.
pub fn remove(state: &Path) {
    for extension in EXTENSIONS {
        match std::fs::remove_file(state.join(format!("wallpaper.{extension}"))) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => log::debug!("could not delete the wallpaper image: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::AppDirs;
    use egui::vec2;

    #[test]
    fn chat_imports_have_independent_copies_and_do_not_remove_account_image() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.png");
        image::RgbaImage::new(2, 2).save(&source).unwrap();
        let account = import(&source, root.path()).unwrap();
        let first = import_chat(&source, root.path()).unwrap();
        let second = import_chat(&source, root.path()).unwrap();
        assert_ne!(first, second);
        remove_chat(&account, root.path());
        remove_chat(&first, root.path());
        assert!(!first.exists());
        assert!(second.exists());
        assert!(account.exists());
    }

    #[test]
    fn default_tile_keeps_its_intrinsic_dimensions() {
        let image = rasterize().expect("default wallpaper SVG renders");
        assert_eq!(image.resolution(), [374, 666]);
        assert!(image.pixels().iter().any(|pixel| pixel.a() != 0));
    }

    #[test]
    fn cover_fit_fills_the_area_and_crops_the_centre() {
        let close = |a: Rect, b: Rect| {
            assert!(
                (a.min - b.min).length() < 1e-5 && (a.max - b.max).length() < 1e-5,
                "{a:?} != {b:?}"
            );
        };
        let full = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        close(cover_uv(vec2(1600.0, 900.0), vec2(800.0, 450.0)), full);
        // A wide image in a square keeps its middle square.
        close(
            cover_uv(vec2(2000.0, 1000.0), vec2(500.0, 500.0)),
            Rect::from_min_max(pos2(0.25, 0.0), pos2(0.75, 1.0)),
        );
        // A tall image in a wide area keeps its middle band.
        close(
            cover_uv(vec2(1000.0, 2000.0), vec2(800.0, 400.0)),
            Rect::from_min_max(pos2(0.0, 0.375), pos2(1.0, 0.625)),
        );
        // The shown part always has the area's aspect ratio.
        let uv = cover_uv(vec2(1234.0, 567.0), vec2(300.0, 700.0));
        let shown = vec2(uv.width() * 1234.0, uv.height() * 567.0);
        assert!((shown.x / shown.y - 300.0 / 700.0).abs() < 1e-4);
        close(cover_uv(vec2(0.0, 10.0), vec2(10.0, 10.0)), full);
        close(cover_uv(vec2(10.0, 10.0), vec2(0.0, 0.0)), full);
    }

    fn luma(r: f32, g: f32, b: f32) -> f32 {
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// How far a doodle line's luma moves from `background` once its tint is
    /// drawn over it as egui draws it: premultiplied, blended in gamma space.
    fn doodle_step(background: Color32) -> f32 {
        let tint = doodle_ink(background);
        let alpha = f32::from(tint.a()) / 255.0;
        let over = |channel: u8, tint: u8| f32::from(tint) + f32::from(channel) * (1.0 - alpha);
        let before = luma(
            f32::from(background.r()),
            f32::from(background.g()),
            f32::from(background.b()),
        );
        let after = luma(
            over(background.r(), tint.r()),
            over(background.g(), tint.g()),
            over(background.b(), tint.b()),
        );
        after - before
    }

    #[test]
    fn doodles_show_equally_faintly_on_every_background() {
        for level in 0..=255u8 {
            for background in [
                Color32::from_rgb(level, level, level),
                Color32::from_rgb(level, 0, 0),
                Color32::from_rgb(0, level, level / 2),
            ] {
                let step = doodle_step(background);
                // Dark lines on light colours, light lines on dark ones, each
                // within the half step of alpha a byte cannot resolve.
                let light = luma(
                    f32::from(background.r()),
                    f32::from(background.g()),
                    f32::from(background.b()),
                ) > 142.5;
                let wanted = if light {
                    -DARK_INK_STEP
                } else {
                    LIGHT_INK_STEP
                };
                assert!(
                    (step - wanted).abs() <= 0.5,
                    "doodles on {background:?} move luma by {step}, not {wanted}"
                );
            }
        }
    }

    #[test]
    fn doodles_match_whatsapp_webs_default_wallpapers() {
        // WhatsApp Web's own defaults, from its doodle tiles and the opacity
        // its WAWebWallpaper module gives them: its white tile at 0.06 moves
        // luma by +13.9 over #161717 (+14.2 over the earlier #0B141A, our
        // dark theme's), its beige tile (ink rgb(156, 105, 72)) at 0.1 by
        // -12.8 over #F5F1EB.
        let close = |background: Color32, whatsapp: f32| {
            let step = doodle_step(background);
            assert!(
                (step - whatsapp).abs() <= 0.5,
                "doodles on {background:?} move luma by {step}, WhatsApp's by {whatsapp}"
            );
        };
        close(Color32::from_rgb(0x16, 0x17, 0x17), 13.9);
        close(Color32::from_rgb(0x0b, 0x14, 0x1a), 14.2);
        close(Color32::from_rgb(0xf5, 0xf1, 0xeb), -12.8);
        // Our light theme keeps WhatsApp's earlier #EFEAE2, at the same step.
        close(Color32::from_rgb(0xef, 0xea, 0xe2), -12.8);
        assert_eq!(ink_alpha(doodle_ink(Color32::from_rgb(22, 23, 23))), 15);
        assert_eq!(ink_alpha(doodle_ink(Color32::from_rgb(11, 20, 26))), 15);
        assert_eq!(ink_alpha(doodle_ink(Color32::from_rgb(245, 241, 235))), 16);
        assert_eq!(ink_alpha(doodle_ink(Color32::from_rgb(239, 234, 226))), 16);
    }

    fn ink_alpha(ink: Color32) -> u8 {
        ink.to_srgba_unmultiplied()[3]
    }

    fn write_image(path: &Path, width: u32, height: u32) {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        image.save(path).unwrap();
    }

    #[test]
    fn a_chosen_image_is_copied_scaled_and_removed() {
        let root = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(&root.path().join("app"));
        let chosen = root.path().join("holiday.png");
        write_image(&chosen, 64, 32);

        let small = import(&chosen, &dirs.state).unwrap();
        assert_eq!(small, dirs.wallpaper_file("png"));
        assert_eq!(
            std::fs::read(&small).unwrap(),
            std::fs::read(&chosen).unwrap()
        );
        assert_eq!(decode(&small).unwrap().resolution(), [64, 32]);
        assert!(chosen.exists(), "the original stays where it was");

        // A large photo is scaled to the bound, keeps its shape, and
        // replaces the earlier copy.
        let large = root.path().join("panorama.jpg");
        write_image(&large, 4000, 1000);
        let copy = import(&large, &dirs.state).unwrap();
        assert_eq!(copy, dirs.wallpaper_file("jpg"));
        assert!(!small.exists(), "the earlier copy is gone");
        let (width, height) = image::image_dimensions(&copy).unwrap();
        assert_eq!((width, height), (MAX_SIDE, 640));
        assert_eq!(decode(&copy).unwrap().resolution(), [2560, 640]);

        // Something that is not an image is refused and the copy survives.
        let text = root.path().join("notes.png");
        std::fs::write(&text, "not a picture").unwrap();
        assert!(import(&text, &dirs.state).is_err());
        assert!(copy.exists());

        remove(&dirs.state);
        assert!(!copy.exists());
        assert!(
            std::fs::read_dir(&dirs.state).unwrap().next().is_none(),
            "nothing is left behind"
        );
        remove(&dirs.state);
    }

    #[test]
    fn a_missing_or_damaged_image_falls_back_to_the_colour() {
        let root = tempfile::tempdir().unwrap();
        let damaged = root.path().join("wallpaper.png");
        std::fs::write(&damaged, "damaged").unwrap();
        let waker = crate::backend::Waker::default();
        for path in [damaged, root.path().join("missing.jpg")] {
            let mut custom = CustomImage::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            custom.sync(Some(&path), &waker);
            while custom.pending.is_some() && std::time::Instant::now() < deadline {
                std::thread::yield_now();
                custom.sync(Some(&path), &waker);
            }
            assert!(custom.pending.is_none());
            assert!(custom.ready().is_none());
        }
    }

    #[test]
    fn the_image_follows_the_setting() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("wallpaper.png");
        write_image(&path, 20, 10);
        let waker = crate::backend::Waker::default();
        let mut custom = CustomImage::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        custom.sync(Some(&path), &waker);
        while custom.ready().is_none() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
            custom.sync(Some(&path), &waker);
        }
        let generation = custom.ready().expect("decoded").generation;
        assert_eq!(
            custom.lock().image.as_ref().map(|image| image.resolution()),
            Some([20, 10])
        );
        custom.reload();
        custom.sync(Some(&path), &waker);
        assert!(
            custom
                .ready()
                .is_none_or(|next| next.generation > generation)
        );
        custom.sync(None, &waker);
        assert!(custom.ready().is_none());
    }

    #[test]
    fn the_pixels_go_with_the_upload_and_a_window_without_them_decodes_again() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("wallpaper.png");
        write_image(&path, 20, 10);
        let waker = crate::backend::Waker::default();
        let mut custom = CustomImage::default();
        let decode = |custom: &mut CustomImage| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            custom.sync(Some(&path), &waker);
            while custom.lock().image.is_none() && std::time::Instant::now() < deadline {
                std::thread::yield_now();
                custom.sync(Some(&path), &waker);
            }
        };
        decode(&mut custom);
        let ready = custom.ready().expect("decoded");
        let window = egui::Context::default();
        let texture = image_texture(&window, &ready).expect("uploaded");
        assert_eq!(texture.resolution(), [20, 10]);
        assert!(
            custom.lock().image.is_none(),
            "the pixels stayed beside the texture"
        );
        // The same window draws from its texture without asking for anything.
        assert!(image_texture(&window, &ready).is_some());
        assert!(!custom.lock().wanted);

        // A second window finds no pixels: it has none for now, and the file
        // decodes again for it. It keeps asking while the decode runs.
        let other = egui::Context::default();
        assert!(image_texture(&other, &ready).is_none());
        custom.sync(Some(&path), &waker);
        if custom.pending.is_some() {
            assert!(image_texture(&other, &ready).is_none());
        } else {
            // A file this small can be decoded within that same call.
            assert!(custom.lock().image.is_some(), "decoding again");
        }
        decode(&mut custom);
        let ready = custom.ready().expect("still decoded");
        assert_eq!(ready.generation, texture_generation(&window));
        assert!(image_texture(&other, &ready).is_some());
        assert!(custom.lock().image.is_none());
        // Both windows have their texture: that decode answered the asking, and no third one
        // starts to leave its pixels behind.
        custom.sync(Some(&path), &waker);
        assert!(custom.pending.is_none(), "decoded a third time");
    }

    /// A file that stopped decoding since it was shown is not decoded again and again for a
    /// window that has no texture: that window draws the colour until the setting changes.
    #[test]
    fn a_wallpaper_that_no_longer_decodes_is_not_tried_again() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("wallpaper.png");
        write_image(&path, 20, 10);
        let waker = crate::backend::Waker::default();
        let mut custom = CustomImage::default();
        let settle = |custom: &mut CustomImage| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            custom.sync(Some(&path), &waker);
            while custom.pending.is_some() && std::time::Instant::now() < deadline {
                std::thread::yield_now();
                custom.sync(Some(&path), &waker);
            }
        };
        settle(&mut custom);
        let ready = custom.ready().expect("decoded");
        assert!(image_texture(&egui::Context::default(), &ready).is_some());
        std::fs::write(&path, b"not a picture any more").unwrap();
        let other = egui::Context::default();
        assert!(image_texture(&other, &ready).is_none());
        settle(&mut custom);
        assert!(custom.ready().is_none(), "the colour, not a half image");
        assert!(image_texture(&other, &ready).is_none());
        custom.sync(Some(&path), &waker);
        assert!(custom.pending.is_none(), "tried again");
    }

    fn texture_generation(ctx: &egui::Context) -> u64 {
        ctx.data(|data| data.get_temp::<ImageTexture>(image_texture_id()))
            .expect("a texture")
            .generation
    }
}
