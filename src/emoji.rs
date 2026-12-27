//! Colour emoji rendered from an offline 4-page Apple/iOS sprite-sheet atlas
//! (`assets/emoji/emoji_atlas_0.png`..`emoji_atlas_3.png` +
//! `assets/emoji/emoji_atlas.json`) built with `E:\RYZ_M\flutter_emoji_atlas`,
//! with seamless fallback to `fastframe-emoji` (the platform's emoji font and
//! bundled Noto Color Emoji) for any glyph absent from the atlas (such as
//! brand-new Unicode 17/18 emoji or rare multi-tone sequences).
//!
//! Each atlas page is kept within 2048×2048 pixels at full 72 px Retina cell
//! resolution so it loads cleanly on every GPU, software renderer, and
//! headless egui context.
//!
//! Layout replaces each emoji sequence with a transparent placeholder, and
//! its picture is painted over it. For all other egui text (labels, buttons,
//! menus, tooltips, chat list, names), [`AtlasEmojiPlugin`] intercepts glyphs
//! from the atlas before delegating remaining emoji to `fastframe-emoji`.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use egui::epaint::{ClippedShape, Galley, Shape, TextShape};
use egui::text::LayoutJob;
use egui::{
    Color32, ColorImage, FullOutput, Pos2, Rect, TextFormat, TextureHandle, TextureId,
    TextureOptions, Vec2,
};

pub use fastframe_emoji::{PLACEHOLDER, only_emoji};

/// Noto Color Emoji, behind the platform's font (and behind the iOS atlas).
const BUNDLED: &[u8] = include_bytes!("../assets/fonts/NotoColorEmoji.ttf");

/// Number of sprite-sheet pages in the bundled Apple/iOS emoji atlas.
const ATLAS_PAGE_COUNT: usize = 4;

/// Offline Apple/iOS emoji sprite-sheet pages and manifest.
const ATLAS_PAGES: [&[u8]; ATLAS_PAGE_COUNT] = [
    include_bytes!("../assets/emoji/emoji_atlas_0.png"),
    include_bytes!("../assets/emoji/emoji_atlas_1.png"),
    include_bytes!("../assets/emoji/emoji_atlas_2.png"),
    include_bytes!("../assets/emoji/emoji_atlas_3.png"),
];
const ATLAS_JSON: &str = include_str!("../assets/emoji/emoji_atlas.json");

/// The newest emoji version the bundled font draws in full (Noto Color
/// Emoji 2.057 has Emoji 18.0). Raise it with the font: a test checks that
/// the font draws every emoji up to it.
const BUNDLED_VERSION: emojis::EmojiVersion = emojis::EmojiVersion::new(18, 0);

/// The painted emoji's side, relative to the row height of the text beside
/// it (matches `fastframe-emoji`).
const EMOJI_SIDE: f32 = 1.08;

/// Half-pixel inset applied to atlas cell UVs so linear filtering never bleeds
/// pixels from neighboring cells.
const UV_INSET: f32 = 0.5;

#[derive(serde::Deserialize)]
struct RawAtlasPage {
    columns: u32,
    width: u32,
    height: u32,
}

#[derive(serde::Deserialize)]
struct RawAtlasManifest {
    #[serde(rename = "cellSize")]
    cell_size: u32,
    pages: Vec<RawAtlasPage>,
    index: HashMap<String, [u32; 2]>,
}

#[derive(Clone, Copy)]
struct AtlasEntry {
    page: usize,
    uv: Rect,
}

struct AtlasManifest {
    #[cfg(test)]
    pages: Vec<(u32, u32)>,
    exact: HashMap<String, AtlasEntry>,
    plain: HashMap<String, AtlasEntry>,
}

impl AtlasManifest {
    fn load() -> Option<Self> {
        let raw: RawAtlasManifest = match serde_json::from_str(ATLAS_JSON) {
            Ok(parsed) => parsed,
            Err(error) => {
                log::warn!("failed to parse emoji atlas manifest: {error}");
                return None;
            }
        };
        if raw.cell_size == 0 || raw.pages.len() != ATLAS_PAGE_COUNT {
            log::warn!(
                "emoji atlas manifest has unexpected page count or cell size: {}",
                raw.pages.len()
            );
            return None;
        }
        for page in &raw.pages {
            if page.columns == 0 || page.width == 0 || page.height == 0 {
                log::warn!("emoji atlas manifest has zero-sized page");
                return None;
            }
        }
        let cell = raw.cell_size as f32;
        let mut exact = HashMap::with_capacity(raw.index.len());
        let mut plain = HashMap::with_capacity(raw.index.len());
        for (emoji, [page_idx, slot]) in raw.index {
            let page_idx = page_idx as usize;
            let Some(page) = raw.pages.get(page_idx) else {
                continue;
            };
            let w = page.width as f32;
            let h = page.height as f32;
            let col = (slot % page.columns) as f32;
            let row = (slot / page.columns) as f32;
            let uv = Rect::from_min_max(
                Pos2::new((col * cell + UV_INSET) / w, (row * cell + UV_INSET) / h),
                Pos2::new(
                    ((col + 1.0) * cell - UV_INSET) / w,
                    ((row + 1.0) * cell - UV_INSET) / h,
                ),
            );
            let entry = AtlasEntry { page: page_idx, uv };
            let stripped = strip_fe0f(&emoji);
            plain.entry(stripped).or_insert(entry);
            exact.insert(emoji, entry);
        }
        Some(Self {
            #[cfg(test)]
            pages: raw.pages.iter().map(|p| (p.width, p.height)).collect(),
            exact,
            plain,
        })
    }

    fn lookup(&self, cluster: &str) -> Option<AtlasEntry> {
        if let Some(entry) = self.exact.get(cluster) {
            return Some(*entry);
        }
        if cluster.contains('\u{FE0F}') {
            let stripped = strip_fe0f(cluster);
            self.plain.get(&stripped).copied()
        } else {
            self.plain.get(cluster).copied()
        }
    }
}

fn strip_fe0f(s: &str) -> String {
    s.chars().filter(|&c| c != '\u{FE0F}').collect()
}

struct DecodedAtlas {
    size: [usize; 2],
    rgba: Vec<u8>,
}

fn atlas_manifest() -> Option<&'static AtlasManifest> {
    static MANIFEST: OnceLock<Option<AtlasManifest>> = OnceLock::new();
    MANIFEST.get_or_init(AtlasManifest::load).as_ref()
}

fn decoded_atlas_page(page: usize) -> Option<&'static DecodedAtlas> {
    static DECODED: [OnceLock<Option<DecodedAtlas>>; ATLAS_PAGE_COUNT] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let slot = DECODED.get(page)?;
    slot.get_or_init(|| {
        let bytes = ATLAS_PAGES.get(page)?;
        match image::load_from_memory_with_format(bytes, image::ImageFormat::Png) {
            Ok(img) => {
                let rgba = img.into_rgba8();
                let (w, h) = rgba.dimensions();
                log::info!("loaded iOS emoji atlas page {page} ({w}x{h})");
                Some(DecodedAtlas {
                    size: [w as usize, h as usize],
                    rgba: rgba.into_raw(),
                })
            }
            Err(error) => {
                log::warn!("failed to decode iOS emoji atlas page {page} PNG: {error}");
                None
            }
        }
    })
    .as_ref()
}

fn atlas_texture(ctx: &egui::Context, page: usize) -> Option<TextureHandle> {
    if page >= ATLAS_PAGE_COUNT {
        return None;
    }
    let id = egui::Id::unique(("zapfast-emoji-atlas", page));
    if let Some(handle) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
        return Some(handle);
    }
    let decoded = decoded_atlas_page(page)?;
    let image = ColorImage::from_rgba_unmultiplied(decoded.size, &decoded.rgba);
    let handle = ctx.load_texture(
        format!("zapfast-ios-emoji-atlas-{page}"),
        image,
        TextureOptions::LINEAR,
    );
    ctx.data_mut(|data| data.insert_temp(id, handle.clone()));
    Some(handle)
}

fn fit_square(rect: Rect) -> Rect {
    let side = rect.width().min(rect.height() * EMOJI_SIDE);
    Rect::from_center_size(
        rect.center() + egui::vec2(0.0, rect.height() * 0.02),
        Vec2::splat(side),
    )
}

/// Whether ZapFast offers this emoji in its pickers and completions. The
/// bundled font is asked last on every platform, so an emoji it draws has a
/// picture everywhere; one the `emojis` list knows before the font does
/// would show as an empty box, so it is left out.
pub fn offered(emoji: &emojis::Emoji) -> bool {
    emoji.emoji_version() <= BUNDLED_VERSION
}

/// Every emoji ZapFast offers, in the `emojis` list's order.
pub fn catalogue() -> impl Iterator<Item = &'static emojis::Emoji> + Clone {
    emojis::iter().filter(|emoji| offered(emoji))
}

/// The emoji `text` names, when ZapFast offers it: what a saved recent or
/// frequent emoji is checked against before a picker shows it.
pub fn lookup(text: &str) -> Option<&'static emojis::Emoji> {
    emojis::get(text).filter(|emoji| offered(emoji))
}

fn setup() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        fastframe_emoji::EmojiSetup::default()
            .bundled(BUNDLED)
            .synchronous(cfg!(any(test, feature = "demo")))
            .install();
    });
}

/// Whether a colour emoji font or atlas is available.
pub fn available() -> bool {
    setup();
    atlas_manifest().is_some() || fastframe_emoji::available()
}

/// Decodes all iOS emoji atlas pages and maps fallback emoji fonts before the
/// first frame needs them.
pub fn warm_up() {
    setup();
    let _ = atlas_manifest();
    for page in 0..ATLAS_PAGE_COUNT {
        let _ = decoded_atlas_page(page);
    }
    fastframe_emoji::warm_up();
}

/// The egui plugin that renders Apple/iOS emoji from the bundled atlas in
/// every other text (labels, buttons, menus, tooltips and text fields) and
/// delegates any missing glyphs to `fastframe-emoji`. It leaves the
/// placeholders `append` lays out and the glyphs `editor_job` hides to the
/// paint calls below, so message bodies keep their selectable, copyable
/// placeholders.
pub fn plugin() -> AtlasEmojiPlugin {
    setup();
    AtlasEmojiPlugin::default()
}

/// Queues pictures for fallback emoji off the interface thread before a frame
/// shows them. Emoji present in the iOS atlas are uploaded once with their
/// page sprite sheet and need no per-glyph worker job.
pub fn prewarm<'a>(ctx: &egui::Context, clusters: impl IntoIterator<Item = &'a str>) {
    setup();
    let manifest = atlas_manifest();
    let mut missing = Vec::new();
    let mut touched = [false; ATLAS_PAGE_COUNT];
    for cluster in clusters {
        if let Some(entry) = manifest.and_then(|m| m.lookup(cluster)) {
            if !touched[entry.page] {
                touched[entry.page] = true;
                let _ = atlas_texture(ctx, entry.page);
            }
        } else {
            missing.push(cluster);
        }
    }
    if !missing.is_empty() {
        fastframe_emoji::prewarm(ctx, missing);
    }
}

/// Appends text with placeholders and records their emoji sequences.
pub fn append(
    ui: &egui::Ui,
    job: &mut LayoutJob,
    placements: &mut Vec<String>,
    text: &str,
    format: &TextFormat,
) -> usize {
    setup();
    fastframe_emoji::append(ui, job, placements, text, format)
}

/// Paints one emoji over `rect` from the iOS atlas when available, else
/// falls back to `fastframe-emoji`.
pub fn paint_cluster(ui: &egui::Ui, cluster: &str, rect: Rect) {
    setup();
    if let Some(entry) = atlas_manifest().and_then(|manifest| manifest.lookup(cluster))
        && let Some(texture) = atlas_texture(ui.ctx(), entry.page)
    {
        ui.painter()
            .image(texture.id(), fit_square(rect), entry.uv, Color32::WHITE);
        return;
    }
    fastframe_emoji::paint_cluster(ui, cluster, rect);
}

/// Builds an editor layout without changing character offsets. Emoji glyphs
/// are transparent and returned for painting over.
pub fn editor_job(
    text: &str,
    format: &egui::TextFormat,
) -> (egui::text::LayoutJob, Vec<(usize, usize, String)>) {
    setup();
    fastframe_emoji::editor_job(text, format)
}

/// Paints the emoji over a galley's placeholders, using the iOS atlas first
/// and falling back to `fastframe-emoji` for anything absent from it.
pub fn paint(ui: &egui::Ui, galley: &egui::Galley, origin: Pos2, placements: &[String]) {
    if placements.is_empty() {
        return;
    }
    setup();
    for (rect, cluster) in fastframe_emoji::placeholder_rects(galley).zip(placements) {
        paint_cluster(ui, cluster, rect.translate(origin.to_vec2()));
    }
}

// --- egui plugin -------------------------------------------------------------

/// Intercepts visible emoji present in the bundled Apple/iOS atlas and paints
/// them from the shared page textures, then delegates any remaining emoji to
/// `fastframe_emoji::EmojiPlugin`.
#[derive(Default)]
pub struct AtlasEmojiPlugin {
    seen: HashMap<Key, Seen>,
    fallback: fastframe_emoji::EmojiPlugin,
}

impl std::fmt::Debug for AtlasEmojiPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AtlasEmojiPlugin")
            .field("galleys", &self.seen.len())
            .finish_non_exhaustive()
    }
}

type Key = (usize, Option<Color32>);

struct Seen {
    _galley: Arc<Galley>,
    coloured: Option<Coloured>,
}

#[derive(Clone)]
struct Coloured {
    galley: Arc<Galley>,
    /// `(page, local_rect, uv)` for each intercepted emoji.
    pictures: Vec<(usize, Rect, Rect)>,
    baked: bool,
}

impl egui::Plugin for AtlasEmojiPlugin {
    fn debug_name(&self) -> &'static str {
        "zapfast-emoji-atlas"
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut FullOutput) {
        if let Some(manifest) = atlas_manifest() {
            let mut tex_ids: [Option<TextureId>; ATLAS_PAGE_COUNT] = [None; ATLAS_PAGE_COUNT];
            let changed = self.colour(ctx, manifest, &mut tex_ids, &mut output.shapes);
            if changed {
                let uploaded = ctx.tex_manager().write().take_delta();
                output.textures_delta.append(uploaded);
            }
        }
        self.fallback.output_hook(ctx, output);
    }
}

impl AtlasEmojiPlugin {
    fn colour(
        &mut self,
        ctx: &egui::Context,
        manifest: &AtlasManifest,
        tex_ids: &mut [Option<TextureId>; ATLAS_PAGE_COUNT],
        shapes: &mut Vec<ClippedShape>,
    ) -> bool {
        let mut previous = std::mem::take(&mut self.seen);
        let mut inserts: Vec<(usize, ClippedShape)> = Vec::new();
        for (index, clipped) in shapes.iter_mut().enumerate() {
            for picture in self.visit(ctx, manifest, tex_ids, &mut clipped.shape, &mut previous) {
                inserts.push((
                    index,
                    ClippedShape {
                        clip_rect: clipped.clip_rect,
                        shape: picture,
                        transform_after_tessellation: clipped.transform_after_tessellation,
                    },
                ));
            }
        }
        let changed = !inserts.is_empty();
        splice_after(shapes, inserts);
        changed
    }

    fn visit(
        &mut self,
        ctx: &egui::Context,
        manifest: &AtlasManifest,
        tex_ids: &mut [Option<TextureId>; ATLAS_PAGE_COUNT],
        shape: &mut Shape,
        previous: &mut HashMap<Key, Seen>,
    ) -> Vec<Shape> {
        match shape {
            Shape::Text(text) => self.text(ctx, manifest, tex_ids, text, previous),
            Shape::Vec(shapes) => {
                let mut inserts = Vec::new();
                for (index, inner) in shapes.iter_mut().enumerate() {
                    for picture in self.visit(ctx, manifest, tex_ids, inner, previous) {
                        inserts.push((index, picture));
                    }
                }
                splice_after(shapes, inserts);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn text(
        &mut self,
        ctx: &egui::Context,
        manifest: &AtlasManifest,
        tex_ids: &mut [Option<TextureId>; ATLAS_PAGE_COUNT],
        text: &mut TextShape,
        previous: &mut HashMap<Key, Seen>,
    ) -> Vec<Shape> {
        if text.angle != 0.0 || !may_hold_emoji(&text.galley.job.text) {
            return Vec::new();
        }
        let key = (Arc::as_ptr(&text.galley) as usize, text.override_text_color);
        let coloured = if let Some(seen) = previous.remove(&key) {
            let coloured = seen.coloured.clone();
            self.seen.insert(key, seen);
            coloured
        } else {
            let coloured = colour_galley(manifest, &text.galley, text.override_text_color);
            self.seen.insert(
                key,
                Seen {
                    _galley: text.galley.clone(),
                    coloured: coloured.clone(),
                },
            );
            coloured
        };
        let Some(coloured) = coloured else {
            return Vec::new();
        };
        let tint = Color32::WHITE.gamma_multiply(text.opacity_factor);
        let mut shapes = Vec::with_capacity(coloured.pictures.len());
        for &(page, rect, uv) in &coloured.pictures {
            let tex_id = match tex_ids[page] {
                Some(id) => Some(id),
                None => {
                    let loaded = atlas_texture(ctx, page).map(|handle| handle.id());
                    tex_ids[page] = loaded;
                    loaded
                }
            };
            if let Some(tex_id) = tex_id {
                shapes.push(Shape::image(
                    tex_id,
                    rect.translate(text.pos.to_vec2()),
                    uv,
                    tint,
                ));
            }
        }
        if !shapes.is_empty() {
            text.galley = coloured.galley;
            if coloured.baked {
                text.override_text_color = None;
            }
        }
        shapes
    }
}

fn splice_after<T>(shapes: &mut Vec<T>, inserts: Vec<(usize, T)>) {
    if inserts.is_empty() {
        return;
    }
    let mut out = Vec::with_capacity(shapes.len() + inserts.len());
    let mut inserts = inserts.into_iter().peekable();
    for (index, shape) in std::mem::take(shapes).into_iter().enumerate() {
        out.push(shape);
        while let Some((_, picture)) = inserts.next_if(|(at, _)| *at == index) {
            out.push(picture);
        }
    }
    *shapes = out;
}

fn may_hold_emoji(text: &str) -> bool {
    !text.is_ascii() && text.chars().any(|c| u32::from(c) >= 0xA9)
}

fn colour_galley(
    manifest: &AtlasManifest,
    galley: &Arc<Galley>,
    override_color: Option<Color32>,
) -> Option<Coloured> {
    let text = &galley.job.text;
    let clusters: Vec<(Range<usize>, &str)> = {
        let mut at = 0;
        let mut found = Vec::new();
        for piece in fastframe_emoji::pieces(text) {
            let (fastframe_emoji::Piece::Text(run) | fastframe_emoji::Piece::Emoji(run)) = piece;
            if matches!(piece, fastframe_emoji::Piece::Emoji(_)) {
                found.push((at..at + run.len(), run));
            }
            at += run.len();
        }
        found
    };
    if clusters.is_empty() {
        return None;
    }
    let glyphs = pair_glyphs(galley)?;
    let mut pictures = Vec::new();
    let mut hide: Vec<(usize, usize)> = Vec::new();

    for (range, cluster) in clusters {
        let Some(entry) = manifest.lookup(cluster) else {
            continue;
        };
        let mine: Vec<&(usize, usize, usize)> = glyphs
            .iter()
            .filter(|(_, _, byte)| range.contains(byte))
            .collect();
        let Some(&&(row, first, _)) = mine.first() else {
            continue;
        };
        let first_glyph = &galley.rows[row].row.glyphs[first];
        if !cluster.starts_with(first_glyph.chr) {
            return None;
        }
        let visible: Vec<(usize, usize)> = mine
            .iter()
            .map(|&&(row, glyph, _)| (row, glyph))
            .filter(|&(row, glyph)| !galley.rows[row].row.glyphs[glyph].uv_rect.is_nothing())
            .collect();
        if visible.is_empty()
            || visible
                .iter()
                .all(|&(row, glyph)| hidden(galley, row, glyph))
        {
            continue;
        }
        let Some(rect) = cluster_rect(galley, &mine) else {
            continue;
        };
        pictures.push((entry.page, fit_square(rect), entry.uv));
        for &(row, glyph) in &visible {
            let first_vertex = galley.rows[row].row.glyphs[glyph].first_vertex as usize;
            hide.push((row, first_vertex));
        }
    }
    if pictures.is_empty() {
        return None;
    }

    let mut copy = (**galley).clone();
    let baked = override_color.is_some();
    for (index, placed) in copy.rows.iter_mut().enumerate() {
        let hides_here = hide.iter().any(|&(row, _)| row == index);
        if !hides_here && !baked {
            continue;
        }
        let row = Arc::make_mut(&mut placed.row);
        if let Some(color) = override_color {
            let range = row.visuals.glyph_vertex_range.clone();
            for vertex in &mut row.visuals.mesh.vertices[range] {
                vertex.color = color;
            }
        }
        for &(_, first) in hide.iter().filter(|&&(row, _)| row == index) {
            for vertex in row.visuals.mesh.vertices.iter_mut().skip(first).take(4) {
                vertex.color = Color32::TRANSPARENT;
            }
        }
    }
    Some(Coloured {
        galley: Arc::new(copy),
        pictures,
        baked,
    })
}

fn pair_glyphs(galley: &Galley) -> Option<Vec<(usize, usize, usize)>> {
    let mut order: Vec<(usize, usize)> = Vec::new();
    for (row, placed) in galley.rows.iter().enumerate() {
        let mut glyphs: Vec<usize> = (0..placed.row.glyphs.len()).collect();
        glyphs.sort_by_key(|&glyph| placed.row.glyphs[glyph].first_vertex);
        order.extend(glyphs.into_iter().map(|glyph| (row, glyph)));
    }
    if galley.elided {
        order.pop();
    }
    let characters: Vec<usize> = galley
        .job
        .text
        .char_indices()
        .filter(|&(_, c)| c != '\n')
        .map(|(byte, _)| byte)
        .collect();
    if order.len() > characters.len() {
        return None;
    }
    Some(
        order
            .into_iter()
            .zip(characters)
            .map(|((row, glyph), byte)| (row, glyph, byte))
            .collect(),
    )
}

fn hidden(galley: &Galley, row: usize, glyph: usize) -> bool {
    let row = &galley.rows[row].row;
    let first = row.glyphs[glyph].first_vertex as usize;
    row.visuals
        .mesh
        .vertices
        .iter()
        .skip(first)
        .take(4)
        .all(|vertex| vertex.color.a() == 0)
}

fn cluster_rect(galley: &Galley, glyphs: &[&(usize, usize, usize)]) -> Option<Rect> {
    let row = glyphs.first()?.0;
    let placed = &galley.rows[row];
    let on_row = || glyphs.iter().filter(move |(at, _, _)| *at == row);
    let wide = on_row()
        .filter(|&&&(_, glyph, _)| placed.row.glyphs[glyph].advance_width > 0.0)
        .count();
    on_row()
        .filter(|&&&(_, glyph, _)| wide == 0 || placed.row.glyphs[glyph].advance_width > 0.0)
        .map(|&&(_, glyph, _)| {
            let glyph = &placed.row.glyphs[glyph];
            Rect::from_min_max(
                Pos2::new(glyph.pos.x, 0.0),
                Pos2::new(glyph.pos.x + glyph.advance_width, placed.row.size.y),
            )
        })
        .reduce(|a, b| a.union(b))
        .map(|rect| rect.translate(placed.pos.to_vec2()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bundled font alone, as a Mac or Windows machine falls back to it.
    fn bundled() -> fastframe_emoji::Emoji {
        fastframe_emoji::EmojiSetup::default()
            .system(false)
            .bundled(BUNDLED)
            .load()
    }

    #[test]
    fn ios_atlas_loads_and_covers_common_emoji() {
        let manifest = atlas_manifest().expect("iOS emoji atlas manifest loads");
        assert_eq!(manifest.pages.len(), ATLAS_PAGE_COUNT);
        for (page, &(w, h)) in manifest.pages.iter().enumerate() {
            let decoded = decoded_atlas_page(page).expect("iOS emoji atlas PNG page decodes");
            assert_eq!(decoded.size[0] as u32, w, "page {page} width");
            assert_eq!(decoded.size[1] as u32, h, "page {page} height");
            assert!(w <= 2048 && h <= 2048, "page {page} exceeds 2048: {w}x{h}");
        }
        assert!(manifest.exact.len() >= 1700, "{}", manifest.exact.len());
        for sample in [
            "😀",
            "😂",
            "❤️",
            "❤",
            "🔥",
            "👍",
            "👍🏽",
            "🙏",
            "🎉",
            "🇩🇪",
            "#️⃣",
            "1️⃣",
            "👨‍👩‍👧",
        ] {
            let entry = manifest
                .lookup(sample)
                .unwrap_or_else(|| panic!("missing {sample:?} in iOS atlas"));
            assert!(entry.page < ATLAS_PAGE_COUNT);
            let uv = entry.uv;
            assert!(
                uv.min.x > 0.0 && uv.min.y > 0.0 && uv.max.x < 1.0 && uv.max.y < 1.0,
                "invalid uv for {sample:?}: {uv:?}"
            );
            assert!(uv.width() < 0.1 && uv.height() < 0.1);
        }
    }

    #[test]
    fn atlas_plugin_paints_ios_atlas_subrect_for_labels() {
        let ctx = egui::Context::default();
        ctx.add_plugin(plugin());
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::bidi::label(ui, "hello 😀");
        });
        output.textures_delta.clear();
        let found = output.shapes.iter().any(|clipped| match &clipped.shape {
            Shape::Mesh(mesh) if mesh.texture_id != TextureId::default() => {
                let (min_u, max_u, min_v, max_v) = mesh.vertices.iter().fold(
                    (f32::MAX, f32::MIN, f32::MAX, f32::MIN),
                    |(mu, xu, mv, xv), v| {
                        (
                            mu.min(v.uv.x),
                            xu.max(v.uv.x),
                            mv.min(v.uv.y),
                            xv.max(v.uv.y),
                        )
                    },
                );
                let du = max_u - min_u;
                let dv = max_v - min_v;
                du > 0.0 && du < 0.1 && dv > 0.0 && dv < 0.1
            }
            _ => false,
        });
        assert!(found, "expected a sub-rect atlas mesh for label emoji");
    }

    #[test]
    fn the_bundled_font_renders_colour_emoji() {
        let picture = bundled().render("\u{1F600}", 72).expect("grinning face");
        assert_eq!(picture.size[1], 72);
        assert!(picture.has_colour());
    }

    #[test]
    fn the_bundled_font_joins_sequences() {
        let emoji = bundled();
        for sequence in ["🇩🇪", "👍🏽", "👨‍👩‍👧", "#️⃣", "🏳️‍🌈"]
        {
            let joined = emoji.render(sequence, 72).expect("a picture");
            let first: String = sequence.chars().take(1).collect();
            assert_ne!(
                Some(joined),
                emoji.render(&first, 72),
                "{sequence} fell back to its first part"
            );
        }
    }

    /// Every emoji a picker offers has the bundled font's own picture: not
    /// nothing, and not the first part of a sequence the font can't join.
    #[test]
    fn the_bundled_font_draws_every_offered_emoji() {
        let emoji = bundled();
        let mut missing = Vec::new();
        for offered in catalogue() {
            let text = offered.as_str();
            let picture = emoji.render(text, 16);
            let parts = text.chars().filter(|c| *c != '\u{FE0F}').count();
            let first: String = text.chars().take(1).collect();
            if picture.is_none() || (parts > 1 && picture == emoji.render(&first, 16)) {
                missing.push(format!("{text} {}", offered.name()));
            }
        }
        assert!(missing.is_empty(), "the bundled font lacks {missing:?}");
    }

    #[test]
    fn the_newest_emoji_are_offered() {
        let newest = lookup("\u{1FAEB}").expect("an Emoji 18.0 face is offered");
        assert_eq!(newest.emoji_version(), BUNDLED_VERSION);
        assert!(lookup("not an emoji").is_none());
    }

    #[test]
    fn placeholders_line_up_with_placements() {
        let mut job = LayoutJob::default();
        let mut placements = Vec::new();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            append(
                ui,
                &mut job,
                &mut placements,
                "a 😀 b",
                &TextFormat::default(),
            );
        });
        output.textures_delta.clear();
        assert!(available(), "the bundled font is always there");
        assert_eq!(placements, vec!["😀".to_owned()]);
        assert_eq!(job.text.matches(PLACEHOLDER).count(), 1);
    }

    #[test]
    fn an_editor_job_keeps_the_text_and_places_the_emoji() {
        let format =
            egui::TextFormat::simple(egui::FontId::proportional(14.0), egui::Color32::WHITE);
        let text = "hi 😊 and 👍🏽!";
        let (job, clusters) = editor_job(text, &format);
        assert_eq!(job.text, text, "the galley must mirror the buffer");
        assert_eq!(clusters.len(), 2);
        for (start, length, cluster) in &clusters {
            assert_eq!(
                text.chars().skip(*start).take(*length).collect::<String>(),
                *cluster
            );
        }
    }

    #[test]
    fn emoji_only_messages_are_counted() {
        assert_eq!(only_emoji("😂"), Some(1));
        assert_eq!(only_emoji("😂 🙏"), Some(2));
        assert_eq!(only_emoji("ok 😂"), None);
    }
}
