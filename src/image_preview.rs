//! State and routing for the in-app media viewer and sticker preview.

use std::path::{Path, PathBuf};

use egui::{Event, Key, Modifiers, Vec2, vec2};

use crate::model::ChatId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    Preview,
    External,
}

/// Whether the full-window viewer can open this file.
///
/// The viewer browses the chat's album, so it takes exactly what the album
/// holds, decided by the same rule the album uses to decide what joins it: a
/// photo it can decode, or a clip it can play. A clip is not an image, so
/// `can_preview_image` alone would send it to the system player. GIFs use
/// the bounded animation decoder.
pub fn can_view(path: &Path) -> bool {
    crate::model::gallery_kind_for_path(path).is_some()
}

/// Whether this file is a clip, from its name alone. Used where the album item
/// is not known yet, so a clip is never handed to the image decoder.
pub fn is_video(path: &Path) -> bool {
    crate::model::gallery_kind_for_path(path) == Some(crate::model::GalleryKind::Video)
}

/// Chooses the native preview for an image rendered successfully by the
/// conversation view.
///
/// The test is `can_view`, not "is an image": the viewer opens what the album
/// holds; GIFs open natively too.
pub fn open_target(path: &Path, rendered: bool) -> OpenTarget {
    if rendered && can_view(path) {
        OpenTarget::Preview
    } else {
        OpenTarget::External
    }
}

/// Keyboard command the preview handles while it owns the window.
pub fn preview_action(key: Key, modifiers: Modifiers) -> Option<crate::model::Action> {
    let command = modifiers.command || modifiers.ctrl;
    match (command, key) {
        (true, Key::Plus) | (true, Key::Equals) => Some(crate::model::Action::ZoomImageIn),
        (true, Key::Minus) => Some(crate::model::Action::ZoomImageOut),
        (true, Key::Num0) => Some(crate::model::Action::FitImage),
        (false, Key::Plus) | (false, Key::Equals) if !modifiers.any() => {
            Some(crate::model::Action::ZoomImageIn)
        }
        (false, Key::Minus) if !modifiers.any() => Some(crate::model::Action::ZoomImageOut),
        (false, Key::Num0) if !modifiers.any() => Some(crate::model::Action::FitImage),
        // A clip on the stage takes the arrows first, to jump five seconds;
        // otherwise they step through the album.
        (false, Key::ArrowLeft) if !modifiers.any() => Some(crate::model::Action::ViewerStep(-1)),
        (false, Key::ArrowRight) if !modifiers.any() => Some(crate::model::Action::ViewerStep(1)),
        _ => None,
    }
}

/// The preview swallows keys that would type into or edit the chat behind
/// it, while leaving navigation and activation keys (Tab, Enter, Space,
/// Up/Down) for the preview modal's own controls.
pub fn consumes_key(key: &Event) -> bool {
    match key {
        Event::Text(_) | Event::Paste(_) | Event::Copy | Event::Cut => true,
        Event::Key { key, .. } => !is_modal_navigation(*key),
        _ => false,
    }
}

/// Keys the preview modal needs for focus traversal, activation, and
/// scrolling its own controls.
fn is_modal_navigation(key: Key) -> bool {
    matches!(
        key,
        Key::Tab
            | Key::Enter
            | Key::Space
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
    )
}

/// Fitted image size for a canvas, keeping the aspect ratio and never
/// enlarging past the original pixels. `(0, 0)` original sizes get `(0, 0)`.
pub fn fit_size(width: f32, height: f32, canvas_width: f32, canvas_height: f32) -> (f32, f32) {
    if width <= 0.0 || height <= 0.0 {
        return (0.0, 0.0);
    }
    let scale = (canvas_width / width).min(canvas_height / height).min(1.0);
    (width * scale, height * scale)
}

/// Image size for the zoom level, relative to the original pixels.
pub fn zoomed_size(width: f32, height: f32, zoom: f32) -> (f32, f32) {
    (width * zoom, height * zoom)
}

/// Scroll offset that brings the picture point at `from` to `to` once the
/// picture is resized from `old` to `new`, both points relative to the
/// viewport's top left. With `from == to` the pixel under the pointer stays
/// under it while zooming. The preview centres the picture in content of
/// `viewport.max(size)`, so that is the layout inverted here; the result is
/// clamped to the range the scroll area allows, which keeps a picture
/// narrower or shorter than the viewport centred on that axis.
pub fn anchored_offset(
    viewport: Vec2,
    old: Vec2,
    new: Vec2,
    offset: Vec2,
    from: Vec2,
    to: Vec2,
) -> Vec2 {
    let axis = |d: usize| {
        let origin = |size: f32| (viewport[d].max(size) - size) / 2.0;
        let fraction = if old[d] > 0.0 {
            (offset[d] + from[d] - origin(old[d])) / old[d]
        } else {
            0.5
        };
        let limit = viewport[d].max(new[d]) - viewport[d];
        (origin(new[d]) + fraction * new[d] - to[d]).clamp(0.0, limit)
    };
    vec2(axis(0), axis(1))
}

/// Neighbor prefetch lifecycle for the currently active viewer photo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum PrefetchState {
    /// Prefetching has not been planned for the current photo yet.
    #[default]
    Unplanned,
    /// Off-thread header dimension probes are in flight for the current
    /// photo's neighbors.
    Probing,
    /// Prefetching has been planned; holds neighbor URIs whose texture upload
    /// is still pending. Once empty, later frames do not re-touch unseen
    /// neighbors.
    Planned(Vec<String>),
}

#[cfg(test)]
impl PrefetchState {
    pub(crate) fn is_done(&self) -> bool {
        matches!(self, Self::Planned(pending) if pending.is_empty())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreviewState {
    /// The file being shown, or `None` for an album item whose attachment is
    /// not downloaded yet. A missing file is not replaced by another one: the
    /// viewer shows what the item is and offers it for download.
    path: Option<PathBuf>,
    zoom: f32,
    fit: bool,
    /// Scale the fitted image is drawn at, so zooming starts from what is
    /// on screen rather than from the original pixels.
    fit_scale: f32,
    /// The chat whose album the viewer browses.
    chat: ChatId,
    /// The message this picture came from.
    message: String,
    /// Which of an interactive message's pictures, as `MediaItem::card`.
    card: Option<usize>,
    /// Whether this item is known to be a clip although neither the album nor
    /// the file's name says so: a video opened from its own bubble.
    clip: bool,
    /// A looping, silent animation (including GIFs sent in an MP4 container).
    animation: bool,
    /// A motion photo's clip, playing over its photo, when one is.
    motion: Option<PathBuf>,
    /// URI of the last full-resolution photo drawn during this open viewer
    /// session, held briefly while stepping to another album photo with no
    /// ready preview yet. Owned by `PreviewState` so closing, locking, or
    /// opening another chat or account drops it automatically.
    held_photo: Option<String>,
    /// Neighbor prefetch lifecycle for the current active photo.
    prefetch: PrefetchState,
}

impl PreviewState {
    const MIN_ZOOM: f32 = 0.25;
    const MAX_ZOOM: f32 = 4.0;
    pub const ZOOM_STEP: f32 = 1.25;

    pub fn new(path: Option<PathBuf>, chat: ChatId, message: String) -> Self {
        Self {
            path,
            chat,
            message,
            card: None,
            zoom: 1.0,
            fit: true,
            fit_scale: 1.0,
            clip: false,
            animation: false,
            motion: None,
            held_photo: None,
            prefetch: PrefetchState::Unplanned,
        }
    }

    /// A viewer opened on a video from its own bubble: a clip, whatever its
    /// file is called.
    pub fn new_clip(path: PathBuf, chat: ChatId, message: String) -> Self {
        Self {
            clip: true,
            ..Self::new(Some(path), chat, message)
        }
    }

    /// Plays a motion photo's clip over the photo on screen.
    pub fn play_motion(&mut self, clip: PathBuf) {
        self.motion = Some(clip);
        self.held_photo = None;
        self.prefetch = PrefetchState::Unplanned;
    }

    /// The last full-resolution photo URI painted in this open viewer session.
    pub fn held_photo(&self) -> Option<&str> {
        self.held_photo.as_deref()
    }

    /// Records the URI of the full-resolution photo currently painted on screen.
    pub fn set_held_photo(&mut self, uri: String) {
        self.held_photo = Some(uri);
    }

    /// Clears any held previous photo from this viewer session.
    pub fn clear_held_photo(&mut self) {
        self.held_photo = None;
    }

    /// Neighbor prefetch state for the current photo.
    #[cfg(test)]
    pub(crate) fn prefetch_state(&self) -> &PrefetchState {
        &self.prefetch
    }

    /// Mutable neighbor prefetch state for the current photo.
    pub(crate) fn prefetch_state_mut(&mut self) -> &mut PrefetchState {
        &mut self.prefetch
    }

    /// Clears neighbor prefetch tracking so the current photo is not polled
    /// again until the viewer is drawn after returning.
    pub(crate) fn clear_prefetch(&mut self) {
        self.prefetch = PrefetchState::Unplanned;
    }

    /// The motion photo clip playing over the photo, when one is.
    pub fn motion(&self) -> Option<&Path> {
        self.motion.as_deref()
    }

    /// The file the stage plays when it shows a clip: a motion photo's clip,
    /// or the item's own file.
    pub fn clip_path(&self) -> Option<&Path> {
        self.motion().or(self.path())
    }

    /// The same picture as one of an interactive message's, as
    /// `MediaItem::card` counts them.
    pub fn with_card(mut self, card: Option<usize>) -> Self {
        self.card = card;
        self
    }

    /// Which of an interactive message's pictures this is.
    pub fn card(&self) -> Option<usize> {
        self.card
    }

    /// The chat whose album the viewer browses.
    pub fn chat(&self) -> &str {
        &self.chat
    }

    /// Whether this picture belongs to no chat, as a profile picture opened
    /// from the info panel does: it has no album to browse, and nothing done
    /// to a chat closes it.
    pub fn stands_alone(&self) -> bool {
        self.chat.is_empty()
    }

    /// The message this picture came from.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Where this picture sits in the album, when the album holds it. The
    /// position is derived, so a list that arrives late or changes cannot put
    /// the viewer on the wrong item.
    pub fn position(&self, album: &[crate::model::MediaItem]) -> Option<usize> {
        album
            .iter()
            .position(|item| item.id == self.message && item.card == self.card)
    }

    pub fn with_animation(mut self, animation: bool) -> Self {
        self.animation = animation;
        self
    }

    pub fn shows_animation(&self, album: &[crate::model::MediaItem]) -> bool {
        self.motion.is_none()
            && (self.animation
                || self
                    .position(album)
                    .and_then(|i| album.get(i))
                    .is_some_and(|item| item.animation)
                || self.path().is_some_and(|path| {
                    crate::model::gallery_kind_for_path(path)
                        == Some(crate::model::GalleryKind::Animation)
                }))
    }

    /// Whether the viewer is showing a clip. The album item says so when the
    /// album holds this message, and the file's own name otherwise: the same
    /// rule the viewer draws with, so a clip is played and never handed to the
    /// image decoder, and the actions that would decode it are left out.
    pub fn shows_video(&self, album: &[crate::model::MediaItem]) -> bool {
        !self.shows_animation(album)
            && (self.motion.is_some()
                || self.clip
                || self
                    .position(album)
                    .and_then(|index| album.get(index))
                    .map_or_else(|| self.path().is_some_and(is_video), |item| item.video))
    }

    /// Points the viewer at another item, back to fitting the window.
    pub fn show_item(&mut self, path: Option<PathBuf>, message: String) {
        self.show_album_item(path, message, None);
    }

    /// Points the viewer at an album item, a card picture included.
    pub fn show_album_item(&mut self, path: Option<PathBuf>, message: String, card: Option<usize>) {
        if path.as_deref().is_none_or(is_video) {
            self.held_photo = None;
        }
        self.prefetch = PrefetchState::Unplanned;
        self.path = path;
        self.message = message;
        self.card = card;
        self.clip = false;
        self.animation = false;
        self.motion = None;
        self.fit = true;
        self.zoom = 1.0;
    }

    /// The file on screen, when the item has one.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn is_fit(&self) -> bool {
        self.fit
    }

    /// The scale on screen: the fitted scale while fitting, else the zoom.
    pub fn scale(&self) -> f32 {
        if self.fit { self.fit_scale } else { self.zoom }
    }

    /// Records the scale the image fits the window at now, which the view
    /// measures on every frame, zoomed or not. A window enlarged past a zoomed
    /// picture fits it again, since a picture is never smaller than fitted.
    pub fn set_fit_scale(&mut self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.fit_scale = scale;
            if !self.fit && self.zoom < scale {
                self.fit();
            }
        }
    }

    pub fn zoom_in(&mut self) {
        self.zoom_by(Self::ZOOM_STEP);
    }

    pub fn zoom_out(&mut self) {
        self.zoom_by(1.0 / Self::ZOOM_STEP);
    }

    /// Scales what is on screen by `factor` within the zoom limits. The
    /// limits never reverse the direction: a picture fitted below the
    /// minimum does not grow when zoomed out, so it stays fitted.
    pub fn zoom_by(&mut self, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let scale = self.scale();
        // Zooming out stops where the picture fits the window: smaller only
        // left a speck in the middle of it.
        if factor < 1.0 && scale * factor <= self.fit_scale.max(Self::MIN_ZOOM) {
            if !self.fit {
                self.fit();
            }
            return;
        }
        let zoom = if factor > 1.0 {
            (scale * factor).min(Self::MAX_ZOOM).max(scale)
        } else {
            (scale * factor).max(Self::MIN_ZOOM).min(scale)
        };
        if zoom != scale {
            self.zoom = zoom;
            self.fit = false;
        }
    }

    pub fn fit(&mut self) {
        self.fit = true;
        self.zoom = 1.0;
    }

    /// Shows the original pixels at 100%.
    pub fn actual_size(&mut self) {
        self.fit = false;
        self.zoom = 1.0;
    }
}

/// A sticker from the conversation shown large on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct StickerPreview {
    path: PathBuf,
    animated: bool,
    /// The content hash, which names the favorite copy of the same sticker.
    hash: Option<String>,
    /// The pack's name and publisher from the file's metadata, as WhatsApp
    /// shows them under a sticker.
    pack_name: Option<String>,
    publisher: Option<String>,
    /// The open chat's message this audio sticker came from, whose sound
    /// the card plays.
    pub sound: Option<String>,
}

/// Longest pack name or publisher shown: WhatsApp's own limit for both.
const STICKER_LABEL_CHARS: usize = 128;

/// A sender's pack name or publisher as it may be shown: without control or
/// disguising characters, its whitespace runs collapsed, cut to
/// `STICKER_LABEL_CHARS` at a whole character as a reader sees it (an emoji
/// sequence is kept or dropped whole, never split into another emoji), and
/// `None` when nothing is left.
fn sticker_label(text: &str) -> Option<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let label = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .map(|word| {
            word.chars()
                .filter(|&c| !crate::safety::disguises(c))
                .collect::<String>()
        })
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut kept = 0;
    let label: String = label
        .graphemes(true)
        .take_while(|grapheme| {
            kept += grapheme.chars().count();
            kept <= STICKER_LABEL_CHARS
        })
        .collect();
    let label = label.trim_end().to_owned();
    (!label.is_empty()).then_some(label)
}

impl StickerPreview {
    /// Whether it moves comes from the file: phones often leave the
    /// message's `is_animated` flag out.
    pub fn new(path: PathBuf) -> Self {
        let lottie = path.extension().is_some_and(|extension| extension == "was");
        // Native Lottie is receive-only, so don't read/hash a potentially
        // large ZIP on the UI thread just to check unsupported favorites.
        let bytes = if lottie {
            None
        } else {
            std::fs::read(&path).ok()
        };
        let info = bytes
            .as_deref()
            .and_then(crate::sticker_meta::read)
            .unwrap_or_default();
        Self {
            animated: lottie || bytes.as_deref().is_some_and(crate::animation::webp_moves),
            hash: bytes
                .as_deref()
                .map(crate::backend::sticker_store::content_hash),
            path,
            pack_name: sticker_label(&info.pack_name),
            publisher: sticker_label(&info.publisher),
            sound: None,
        }
    }

    /// The name of the pack the sticker came from, when its file says.
    pub fn pack_name(&self) -> Option<&str> {
        self.pack_name.as_deref()
    }

    /// Who published the sticker's pack, when its file says.
    pub fn publisher(&self) -> Option<&str> {
        self.publisher.as_deref()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn animated(&self) -> bool {
        self.animated
    }

    /// The favorite copy of this sticker among the saved ones, if any.
    pub fn favorite<'a>(&self, saved: &'a [PathBuf]) -> Option<&'a PathBuf> {
        let hash = self.hash.as_deref()?;
        saved
            .iter()
            .find(|path| path.file_stem().is_some_and(|stem| stem == hash))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// A preview of one file, with no album behind it.
    fn fixture() -> PreviewState {
        PreviewState::new(
            Some(PathBuf::from("photo.png")),
            "1@s.whatsapp.net".into(),
            "m1".into(),
        )
    }

    /// One album item, only ever matched by its id here.
    fn item(id: &str) -> crate::model::MediaItem {
        crate::model::MediaItem {
            card: None,
            id: id.into(),
            timestamp: 0,
            video: false,
            animation: false,
            path: None,
            thumbnail: None,
            sender: String::new(),
            sender_name: None,
        }
    }

    /// The rule the copy action and its shortcut share: the album item says
    /// whether a clip is on screen when the album holds this message, and the
    /// file's own name says it otherwise.
    #[test]
    fn the_album_item_says_whether_a_clip_is_on_screen() {
        let mut preview = fixture();
        assert!(!preview.shows_video(&[]), "a photo is not a clip");
        preview = PreviewState::new(
            Some(PathBuf::from("clip.mp4")),
            "1@s.whatsapp.net".into(),
            "m1".into(),
        );
        assert!(preview.shows_video(&[]), "the file's own name decides");
        // The album item decides once the album holds this message, and the
        // item is the one this message names.
        let mut clip = item("m1");
        clip.video = true;
        let album = vec![clip, item("m2"), item("m3")];
        assert!(
            preview.shows_video(&album),
            "the album says m1 is a clip, whatever the file name says"
        );
        preview.show_item(Some(PathBuf::from("clip.mp4")), "m2".into());
        assert!(
            !preview.shows_video(&album),
            "and the album says m2 is a photo"
        );
        // A message the album does not hold falls back to the file's name.
        preview.show_item(Some(PathBuf::from("clip.mp4")), "elsewhere".into());
        assert!(preview.shows_video(&album));
    }

    #[test]
    fn the_album_position_comes_from_the_message_id() {
        let mut preview = fixture();
        let album = vec![item("m1"), item("m2"), item("m3")];
        assert_eq!(preview.position(&album), Some(0));
        preview.show_item(Some(PathBuf::from("other.png")), "m3".into());
        assert_eq!(preview.position(&album), Some(2));
        // A picture that is not in the album has no position, so the viewer
        // does not claim to be somewhere it is not.
        preview.show_item(Some(PathBuf::from("other.png")), "nope".into());
        assert_eq!(preview.position(&album), None);
    }

    /// Zooming out stops where the picture fits the window.
    #[test]
    fn zooming_out_stops_at_the_fitted_size() {
        let mut preview = fixture();
        preview.set_fit_scale(0.5);
        preview.zoom_in();
        assert!(!preview.is_fit());
        for _ in 0..20 {
            preview.zoom_out();
        }
        assert!(preview.is_fit(), "back to fitting, no smaller");
        assert_eq!(preview.scale(), 0.5);
        preview.zoom_out();
        assert_eq!(preview.scale(), 0.5);
    }

    /// The fitted size follows the window: a zoomed picture the window has
    /// outgrown is fitted again, and zooming out never makes one larger.
    #[test]
    fn an_enlarged_window_fits_a_picture_it_outgrew() {
        let mut preview = fixture();
        preview.set_fit_scale(0.4);
        preview.zoom_in();
        assert_eq!(preview.scale(), 0.5);
        preview.set_fit_scale(0.45);
        assert!(!preview.is_fit(), "still larger than the window fits it");
        assert_eq!(preview.scale(), 0.5);
        preview.set_fit_scale(0.8);
        assert!(preview.is_fit());
        assert_eq!(preview.scale(), 0.8);
        preview.zoom_out();
        assert_eq!(preview.scale(), 0.8);
        // The original size is the largest a picture is ever fitted at.
        preview.actual_size();
        preview.set_fit_scale(1.0);
        assert!(!preview.is_fit());
    }

    #[test]
    fn showing_another_item_returns_to_fitting() {
        let mut preview = fixture();
        preview.zoom_in();
        assert!(!preview.is_fit());
        preview.show_item(Some(PathBuf::from("next.png")), "m2".into());
        assert!(preview.is_fit(), "a new picture starts fitted");
        assert_eq!(preview.path(), Some(Path::new("next.png")));
        assert_eq!(preview.message(), "m2");
        // An item whose file is not here yet keeps that: the viewer does not
        // fall back to whatever was on screen.
        preview.show_item(None, "m3".into());
        assert_eq!(preview.path(), None);
        assert_eq!(preview.message(), "m3");
    }

    #[test]
    fn the_viewer_steps_with_the_arrow_keys() {
        assert_eq!(
            preview_action(Key::ArrowRight, Modifiers::NONE),
            Some(crate::model::Action::ViewerStep(1))
        );
        assert_eq!(
            preview_action(Key::ArrowLeft, Modifiers::NONE),
            Some(crate::model::Action::ViewerStep(-1))
        );
        assert_eq!(preview_action(Key::ArrowRight, Modifiers::SHIFT), None);
        assert_eq!(preview_action(Key::Period, Modifiers::NONE), None);
        // The arrows reach the viewer rather than the modal's focus walk.
        assert!(consumes_key(&Event::Key {
            key: Key::ArrowLeft,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }));
    }

    #[test]
    fn a_sticker_preview_finds_its_favorite_copy_by_content() {
        let dir = tempfile::tempdir().expect("temp");
        let received = dir.path().join("msg-1.webp");
        std::fs::write(&received, b"sun").expect("writes");
        let preview = StickerPreview::new(received);
        assert!(!preview.animated());
        let other = dir.path().join("saved").join("0000.webp");
        assert_eq!(preview.favorite(std::slice::from_ref(&other)), None);
        let copy = dir.path().join("saved").join(format!(
            "{}.webp",
            crate::backend::sticker_store::content_hash(b"sun")
        ));
        let saved = vec![other, copy.clone()];
        assert_eq!(preview.favorite(&saved), Some(&copy));
        let missing = StickerPreview::new(dir.path().join("gone.webp"));
        assert_eq!(missing.favorite(&saved), None);
        assert!(!missing.animated());
    }

    #[test]
    fn a_sticker_moves_when_its_file_says_so_whatever_the_message_claimed() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("moving.webp");
        // A colour profile ahead of the animation chunk, as other apps write.
        let mut moving = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x22\0\0\0\0\0\0\0\0\0".to_vec();
        moving.extend_from_slice(b"ICCP\x00\x01\0\0");
        moving.extend(std::iter::repeat_n(0u8, 256));
        moving.extend_from_slice(b"ANIM");
        std::fs::write(&path, &moving).expect("writes");
        assert!(StickerPreview::new(path).animated());
    }

    /// The pack's name and publisher come from the sticker's own metadata,
    /// cleaned of anything that could disguise them, and are left out when
    /// the file names neither.
    #[test]
    fn a_sticker_preview_names_its_pack_and_publisher() {
        let dir = tempfile::tempdir().expect("temp");
        let picture = image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255]));
        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
            .encode(&picture, 8, 8, image::ExtendedColorType::Rgba8)
            .expect("encodes");
        let tagged = |pack_name: &str, publisher: &str| {
            crate::sticker_meta::write(
                &webp,
                &crate::sticker_meta::StickerInfo {
                    pack_name: pack_name.into(),
                    publisher: publisher.into(),
                    ..Default::default()
                },
            )
            .expect("tags")
        };

        let named = dir.path().join("named.webp");
        std::fs::write(&named, tagged("  Good\n dogs 🐶 ", "Ada\u{202E} Lovelace"))
            .expect("writes");
        let preview = StickerPreview::new(named);
        assert_eq!(preview.pack_name(), Some("Good dogs 🐶"));
        assert_eq!(preview.publisher(), Some("Ada Lovelace"));

        let blank = dir.path().join("blank.webp");
        std::fs::write(&blank, tagged("", "\u{200B} \t")).expect("writes");
        let preview = StickerPreview::new(blank);
        assert_eq!(preview.pack_name(), None);
        assert_eq!(preview.publisher(), None);

        let plain = dir.path().join("plain.webp");
        std::fs::write(&plain, &webp).expect("writes");
        let preview = StickerPreview::new(plain);
        assert_eq!((preview.pack_name(), preview.publisher()), (None, None));
    }

    #[test]
    fn a_long_pack_name_is_cut_and_emoji_sequences_stay_whole() {
        let long = "ab".repeat(STICKER_LABEL_CHARS);
        let label = sticker_label(&long).expect("named");
        assert_eq!(label.chars().count(), STICKER_LABEL_CHARS);
        // The joiners of an emoji sequence are not disguises.
        assert_eq!(sticker_label("Família 👨‍👩‍👧"), Some("Família 👨‍👩‍👧".to_owned()));
        // A sequence across the limit is dropped whole, never cut to its first
        // person, which would name another emoji.
        let family = "👨‍👩‍👧";
        let across = format!("{}{family}", "a".repeat(STICKER_LABEL_CHARS - 1));
        assert_eq!(
            sticker_label(&across),
            Some("a".repeat(STICKER_LABEL_CHARS - 1))
        );
        let fits = format!("{}{family}", "a".repeat(STICKER_LABEL_CHARS - 5));
        assert_eq!(sticker_label(&fits), Some(fits.clone()));
        // A cut after a space leaves no space at the end.
        let spaced = format!("{} b", "a".repeat(STICKER_LABEL_CHARS - 1));
        assert_eq!(
            sticker_label(&spaced),
            Some("a".repeat(STICKER_LABEL_CHARS - 1))
        );
    }

    #[test]
    fn zooming_from_fit_starts_at_the_fitted_scale() {
        let mut preview = fixture();
        preview.set_fit_scale(0.4);
        preview.zoom_in();
        assert!(!preview.is_fit());
        assert!((preview.zoom() - 0.5).abs() < 1e-6);
        preview.actual_size();
        assert_eq!(preview.zoom(), 1.0);
        preview.fit();
        preview.zoom_out();
        assert!(preview.is_fit(), "zooming out stops at the fitted size");
        assert!((preview.scale() - 0.4).abs() < 1e-6);
    }

    /// The viewer browses the album, so it opens what the album holds: a photo
    /// it can decode, and a clip it can play. A clip is not an image, so the
    /// image test alone would send it to the system player instead. GIFs are
    /// shown as silent animations.
    #[test]
    fn the_viewer_opens_photos_and_clips_but_not_anything_else() {
        assert!(can_view(Path::new("photo.png")));
        assert!(can_view(Path::new("clip.mp4")));
        assert!(can_view(Path::new("holiday.MOV")));
        assert!(can_view(Path::new("anim.gif")));
        assert!(can_view(Path::new("sticker.webp.png.gif")));
        assert!(!can_view(Path::new("notes.pdf")));
        assert!(!can_view(Path::new("song.mp3")));
        assert!(!can_view(Path::new("no-extension")));
    }

    #[test]
    fn rendered_supported_images_route_to_the_preview() {
        assert_eq!(
            open_target(Path::new("photo.PNG"), true),
            OpenTarget::Preview
        );
        assert_eq!(
            open_target(Path::new("clip.mp4"), true),
            OpenTarget::Preview
        );
        // GIFs use the native silent animation viewer.
        assert_eq!(
            open_target(Path::new("anim.gif"), true),
            OpenTarget::Preview
        );
        assert_eq!(
            open_target(Path::new("photo.heic"), true),
            OpenTarget::External
        );
        assert_eq!(
            open_target(Path::new("photo.png"), false),
            OpenTarget::External
        );
    }

    #[test]
    fn mp4_gif_is_not_a_video_player_item() {
        let path = PathBuf::from("animated.mp4");
        let mut preview =
            PreviewState::new(Some(path.clone()), "chat".into(), "gif".into()).with_animation(true);
        assert!(preview.shows_animation(&[]));
        assert!(!preview.shows_video(&[]));
        let mut gif = item("gif");
        gif.animation = true;
        gif.path = Some(path);
        let mut clip = item("clip");
        clip.video = true;
        clip.path = Some(PathBuf::from("clip.mp4"));
        let album = [gif, clip];
        preview.show_item(album[1].path.clone(), "clip".into());
        assert!(preview.shows_video(&album));
        assert!(!preview.shows_animation(&album));
        preview.show_item(album[0].path.clone(), "gif".into());
        assert!(preview.shows_animation(&album));
        assert!(!preview.shows_video(&album));
    }

    /// A clip opened before the album arrives has no item to ask, so the file
    /// name decides: handing an mp4 to the image decoder showed a load error.
    #[test]
    fn a_file_name_says_whether_it_is_a_clip() {
        assert!(is_video(Path::new("clip.mp4")));
        assert!(is_video(Path::new("holiday.MOV")));
        assert!(!is_video(Path::new("photo.png")));
        assert!(!is_video(Path::new("anim.gif")));
        assert!(!is_video(Path::new("no-extension")));
    }

    /// The album is what the viewer can draw, so a photo format the image crate
    /// is not built with stays out and opens in the system viewer instead of
    /// failing to decode here.
    #[test]
    fn the_album_takes_only_the_photo_formats_the_decoder_draws() {
        for name in ["photo.jpg", "photo.JPEG", "photo.png", "photo.webp"] {
            assert_eq!(
                crate::model::gallery_kind_for_path(Path::new(name)),
                Some(crate::model::GalleryKind::Photo),
                "{name}"
            );
        }
        for name in ["scan.bmp", "scan.tif", "scan.tiff", "notes.pdf"] {
            assert_eq!(
                crate::model::gallery_kind_for_path(Path::new(name)),
                None,
                "{name}"
            );
            assert!(!can_view(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn preview_keys_map_to_zoom_commands_including_shifted_equals() {
        use egui::{Key, Modifiers};

        assert_eq!(
            preview_action(Key::Equals, Modifiers::COMMAND),
            Some(crate::model::Action::ZoomImageIn)
        );
        assert_eq!(
            preview_action(
                Key::Equals,
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                },
            ),
            Some(crate::model::Action::ZoomImageIn)
        );
        assert_eq!(
            preview_action(Key::Minus, Modifiers::NONE),
            Some(crate::model::Action::ZoomImageOut)
        );
        assert_eq!(
            preview_action(Key::Num0, Modifiers::COMMAND),
            Some(crate::model::Action::FitImage)
        );
        assert_eq!(preview_action(Key::Escape, Modifiers::NONE), None);
    }

    #[test]
    fn the_preview_swallows_chat_input_keys() {
        use egui::{Event, Key, Modifiers};

        assert!(consumes_key(&Event::Text("a".into())));
        assert!(consumes_key(&Event::Copy));
        assert!(consumes_key(&Event::Cut));
        assert!(consumes_key(&Event::Paste("a".into())));
        assert!(consumes_key(&Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }));
        assert!(!consumes_key(&Event::PointerMoved(egui::pos2(1.0, 2.0))));
        for key in [
            Key::Tab,
            Key::Enter,
            Key::Space,
            Key::ArrowDown,
            Key::ArrowUp,
        ] {
            assert!(
                !consumes_key(&Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }),
                "modal navigation key {key:?} must reach the preview"
            );
        }
    }

    #[test]
    fn fit_and_zoom_sizes_keep_the_aspect_ratio() {
        assert_eq!(fit_size(1600.0, 1200.0, 800.0, 700.0), (800.0, 600.0));
        assert_eq!(fit_size(320.0, 240.0, 800.0, 700.0), (320.0, 240.0));
        assert_eq!(fit_size(600.0, 1200.0, 800.0, 700.0), (350.0, 700.0));
        assert_eq!(fit_size(0.0, 0.0, 800.0, 700.0), (0.0, 0.0));
        assert_eq!(zoomed_size(320.0, 240.0, 2.0), (640.0, 480.0));
        assert_eq!(zoomed_size(320.0, 240.0, 0.25), (80.0, 60.0));
    }

    #[test]
    fn preview_starts_fitted_and_zoom_has_sensible_limits() {
        let mut preview = fixture();
        assert_eq!(preview.path(), Some(Path::new("photo.png")));
        assert!(preview.is_fit());

        preview.zoom_in();
        assert!(!preview.is_fit());
        assert_eq!(preview.zoom(), 1.25);
        for _ in 0..20 {
            preview.zoom_in();
        }
        assert_eq!(preview.zoom(), 4.0);
        for _ in 0..40 {
            preview.zoom_out();
        }
        assert!(preview.is_fit(), "zooming out stops at the fitted size");

        preview.fit();
        assert!(preview.is_fit());
        assert_eq!(preview.zoom(), 1.0);
    }

    #[test]
    fn zooming_at_the_limits_never_goes_the_wrong_way() {
        let mut preview = fixture();
        preview.set_fit_scale(0.1);
        preview.zoom_by(0.8);
        assert_eq!(preview.scale(), 0.1, "a tiny fit must not jump up");
        assert!(preview.is_fit());
        preview.zoom_by(1.1);
        assert!((preview.zoom() - 0.11).abs() < 1e-6);

        preview.actual_size();
        preview.zoom_by(3.9);
        preview.zoom_by(1.1);
        assert_eq!(preview.zoom(), 4.0);
        preview.zoom_by(0.001);
        assert!(preview.is_fit());
        assert_eq!(preview.scale(), 0.1);
    }

    #[test]
    fn a_picture_smaller_than_the_viewport_stays_centred() {
        let offset = anchored_offset(
            vec2(800.0, 600.0),
            vec2(1600.0, 1200.0),
            vec2(400.0, 300.0),
            vec2(500.0, 400.0),
            vec2(10.0, 20.0),
            vec2(10.0, 20.0),
        );
        assert_eq!(offset, Vec2::ZERO);
    }

    #[test]
    fn held_photo_is_scoped_to_an_open_preview_session() {
        let mut preview = fixture();
        assert_eq!(preview.held_photo(), None);

        preview.set_held_photo("file:///photo-1.jpg".into());
        assert_eq!(preview.held_photo(), Some("file:///photo-1.jpg"));

        // Stepping to another downloaded item in the same viewer session keeps
        // the previous photo available while the new one loads.
        preview.show_album_item(Some(PathBuf::from("/photo-2.jpg")), "m2".into(), None);
        assert_eq!(preview.held_photo(), Some("file:///photo-1.jpg"));

        // Stepping to an undownloaded item, video, or motion clip clears it.
        preview.show_album_item(Some(PathBuf::from("/clip.mp4")), "m-clip".into(), None);
        assert_eq!(preview.held_photo(), None);

        preview.set_held_photo("file:///photo-2.jpg".into());
        preview.show_album_item(None, "m3".into(), None);
        assert_eq!(preview.held_photo(), None);

        preview.set_held_photo("file:///photo-2.jpg".into());
        preview.play_motion(PathBuf::from("/motion.mp4"));
        assert_eq!(preview.held_photo(), None);

        // Opening a fresh preview session never carries over a prior URI.
        let fresh = PreviewState::new(
            Some(PathBuf::from("/other.jpg")),
            "other".into(),
            "m".into(),
        );
        assert_eq!(fresh.held_photo(), None);
        let fresh_clip =
            PreviewState::new_clip(PathBuf::from("/clip.mp4"), "other".into(), "c".into());
        assert_eq!(fresh_clip.held_photo(), None);
    }
}
