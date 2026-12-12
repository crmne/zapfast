//! Unicode bidirectional layout for egui galleys.
//!
//! The patched epaint splits font runs where the Unicode bidi level changes
//! and shapes each in its resolved direction, so brackets in right-to-left
//! runs are mirrored. It still places the shaped runs in logical order, left
//! to right.
//!
//! After line breaking, fastframe-ui's `bidi::reorder`, which began here,
//! resolves each row with its paragraph's bidi levels, moves shaped runs into
//! visual order, and keeps the glyph vector in logical order so copy, links,
//! and carets use character indices. Glyph positions are the visual ones.
//! epaint hit-testing reads the `rtl` flag it sets. It reorders only in a
//! build that sets `FASTFRAME_EGUI_BIDI` for the egui fork, as
//! `.cargo/config.toml` does; a test fails without it.

use std::collections::HashMap;
use std::sync::Arc;

#[cfg(test)]
use egui::epaint::text::Glyph;
use egui::epaint::text::{Galley, TextFormat};
use icu_properties::{CodePointMapData, props::BidiClass};
#[cfg(test)]
use unicode_bidi::BidiInfo;

pub use fastframe_ui::bidi::{
    base_rtl, char_bounds, char_bounds_by_row, layout_field, layout_job, message_rtl,
};

/// Lays out editor text without changing the logical buffer.
///
/// Emoji stay in the text so character offsets match the buffer. The returned
/// clusters are the ones the caller paints over the transparent glyphs.
pub fn layout_editor(
    ui: &egui::Ui,
    text: &str,
    format: &TextFormat,
    wrap: f32,
    multiline: bool,
) -> (Arc<Galley>, Vec<(usize, usize, String)>) {
    let (mut job, clusters) = crate::emoji::editor_job(text, format);
    job.wrap.max_width = wrap;
    job.break_on_newline = multiline;
    job.keep_trailing_whitespace = true;
    if !multiline {
        let line_height = ui.fonts_mut(|fonts| fonts.row_height(&format.font_id));
        for section in &mut job.sections {
            section.format.line_height = Some(line_height);
        }
    }
    let galley = fastframe_ui::bidi::reorder(ui.fonts_mut(|fonts| fonts.layout_job(job)));
    (galley, clusters)
}

/// Places each line of `galley` in visual order and records logical caret
/// direction: fastframe-ui's `bidi::reorder`, for a galley held by value.
pub fn reorder_rtl_runs(galley: &mut Galley) {
    let min_x = |row: &egui::epaint::text::Row| {
        row.glyphs
            .iter()
            .map(|glyph| glyph.pos.x)
            .fold(f32::INFINITY, f32::min)
    };
    let origins: Vec<f32> = galley
        .rows
        .iter()
        .map(|placed| {
            let x = min_x(&placed.row);
            if x.is_finite() && x > 0.01 { x } else { 0.0 }
        })
        .collect();
    for (placed, &orig) in galley.rows.iter_mut().zip(&origins) {
        if orig > 0.0 {
            let row = Arc::make_mut(&mut placed.row);
            shift_row(row, -orig);
            row.size.x = (row.size.x - orig).max(0.0);
        }
    }
    let reordered = fastframe_ui::bidi::reorder(Arc::new(galley.clone()));
    *galley = Arc::unwrap_or_clone(reordered);
    let mut restored = false;
    for (placed, &orig) in galley.rows.iter_mut().zip(&origins) {
        if orig > 0.0 {
            let now = min_x(&placed.row);
            let delta = if now.is_finite() { orig - now } else { orig };
            let row = Arc::make_mut(&mut placed.row);
            shift_row(row, delta);
            row.size.x += orig;
            restored = true;
        }
    }
    if restored {
        let mut mesh_bounds: Option<egui::Rect> = None;
        for placed in &galley.rows {
            let moved = placed
                .row
                .visuals
                .mesh_bounds
                .translate(placed.pos.to_vec2());
            mesh_bounds = Some(match mesh_bounds {
                Some(bounds) => bounds.union(moved),
                None => moved,
            });
        }
        if let Some(bounds) = mesh_bounds {
            galley.mesh_bounds = bounds;
        }
    }
}

/// Moves a row, its glyphs and the mesh that paints them, sideways.
fn shift_row(row: &mut egui::epaint::text::Row, delta: f32) {
    for glyph in &mut row.glyphs {
        glyph.pos.x += delta;
    }
    for vertex in &mut row.visuals.mesh.vertices {
        vertex.pos.x += delta;
    }
    row.visuals.mesh_bounds = row.visuals.mesh_bounds.translate(egui::vec2(delta, 0.0));
}

/// Reorders the text shapes the app did not lay out itself.
///
/// Most interface text goes straight to `Painter::text`, which shapes each font
/// run in its own direction but leaves the runs in logical order. In a right-
/// to-left label that puts its first word on the left, so the words read
/// reversed: a chip says "المقروء غير" instead of "غير المقروء". This plugin
/// moves those runs into visual order after layout, as [`layout_job`] does for
/// text the app lays out itself. Galleys that already carry visual order, and
/// editors whose caret follows the buffer, are left as they are.
///
/// # Ordering
///
/// This plugin must be added **before** any plugin that reads glyph positions
/// (such as the emoji plugin), so that visual order is established first.
/// Adding it after one breaks that plugin's placement in right-to-left text.
#[derive(Default)]
pub(crate) struct BidiPlugin {
    /// Reordered galleys, by the address layout gave their original.
    ///
    /// The original is kept alive so another galley cannot take its address.
    /// Each entry remembers the frame it last served, so eviction can drop the
    /// oldest strings rather than the whole cache at once.
    reordered: HashMap<usize, Reordered>,
}

/// A galley's visual-order twin, and the frame that last asked for it.
struct Reordered {
    original: Arc<Galley>,
    visual: Arc<Galley>,
    last_used: u64,
}

/// How many text layouts the plugin remembers between frames.
const BIDI_CACHE: usize = 512;

impl egui::Plugin for BidiPlugin {
    fn debug_name(&self) -> &'static str {
        "zapfast-bidi"
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        let frame = ctx.cumulative_frame_nr();
        if self.reordered.len() > BIDI_CACHE {
            evict_oldest(&mut self.reordered);
        }
        for clipped in &mut output.shapes {
            reorder_shape(&mut clipped.shape, &mut self.reordered, frame);
        }
    }
}

/// Leaves the newest three quarters of the cache, so a long session keeps its
/// working set instead of starting over on every overflow.
fn evict_oldest(reordered: &mut HashMap<usize, Reordered>) {
    let keep = BIDI_CACHE * 3 / 4;
    let mut ages: Vec<u64> = reordered.values().map(|entry| entry.last_used).collect();
    let cut_at = ages.len() - keep;
    let (_, cut, _) = ages.select_nth_unstable(cut_at);
    let cut = *cut;
    reordered.retain(|_, entry| entry.last_used >= cut);
    // One frame that painted more strings than the whole cache leaves every
    // entry the same age, so there is nothing to rank and the cache goes.
    if reordered.len() > BIDI_CACHE {
        reordered.clear();
    }
}

/// A quick byte check before the character scan: the Hebrew block starts at
/// U+0590, whose UTF-8 lead byte is 0xD6, so a string of ASCII, Latin-1,
/// Greek, or Cyrillic text cannot hold a right-to-left character. Characters
/// at or above U+0560 (Armenian's tail, Hebrew, Arabic, Thai, CJK, …) only
/// pay for the full scan; none of them is RTL except the ones the scan will
/// find. No string that holds an RTL character is ever skipped.
fn may_contain_rtl(text: &str) -> bool {
    text.bytes().any(|byte| byte >= 0xD6)
}

fn reorder_shape(shape: &mut egui::Shape, reordered: &mut HashMap<usize, Reordered>, frame: u64) {
    match shape {
        egui::Shape::Text(text) => {
            // An editor's caret follows the logical buffer, so its galley keeps
            // the text order its layout gave it.
            if text.galley.job.keep_trailing_whitespace || text.angle != 0.0 {
                return;
            }
            if !may_contain_rtl(text.galley.text()) {
                return;
            }
            let key = Arc::as_ptr(&text.galley) as usize;
            if let Some(entry) = reordered.get_mut(&key)
                && Arc::ptr_eq(&entry.original, &text.galley)
            {
                entry.last_used = frame;
                text.galley = Arc::clone(&entry.visual);
                return;
            }
            let visual = fastframe_ui::bidi::reorder(Arc::clone(&text.galley));
            reordered.insert(
                key,
                Reordered {
                    original: Arc::clone(&text.galley),
                    visual: Arc::clone(&visual),
                    last_used: frame,
                },
            );
            text.galley = visual;
        }
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                reorder_shape(shape, reordered, frame);
            }
        }
        _ => {}
    }
}

/// Whether `glyph` is the overflow mark egui put in place of cut text, not
/// one the text itself holds.
#[cfg(test)]
fn is_overflow_replacement(glyph: &Glyph, text: &str, overflow: Option<char>) -> bool {
    let Some(mark) = overflow else {
        return false;
    };
    if glyph.chr != mark {
        return false;
    }
    let byte = glyph.cluster as usize;
    text.get(byte..).and_then(|rest| rest.chars().next()) != Some(mark)
}

/// Where a row's drawn glyphs end on the right.
#[cfg(test)]
fn content_right(glyphs: &[Glyph]) -> f32 {
    glyphs.iter().map(Glyph::max_x).fold(0.0_f32, f32::max)
}

pub(crate) fn is_strong_rtl(c: char) -> bool {
    matches!(
        CodePointMapData::<BidiClass>::new().get(c),
        BidiClass::RightToLeft | BidiClass::ArabicLetter
    )
}

/// Characters with Unicode bidi class R or AL.
pub fn is_rtl(c: char) -> bool {
    is_strong_rtl(c)
}

/// Checks every row against `unicode-bidi`'s reordered line for its paragraph.
///
/// The drawn glyphs, left to right, must spell the reordered line, less the
/// characters that draw nothing of their own. ASCII paired
/// brackets must also face their resolved direction: the glyph's ink in the font
/// atlas leans the way a mirrored or unmirrored bracket would.
#[cfg(test)]
pub(crate) fn assert_rows_follow_uba(galley: &Galley, atlas: &egui::ColorImage) {
    use unicode_bidi::BidiDataSource as _;
    let text = galley.text();
    for (index, placed) in galley.rows.iter().enumerate() {
        let glyphs = &placed.row.glyphs;
        if glyphs.is_empty() {
            continue;
        }
        // Each glyph names the byte of the character it draws. A font may
        // shape a character into several glyphs, or a ligature into fewer,
        // so the row's text comes from those offsets, not from glyph counts.
        let cluster = |glyph: &Glyph| glyph.cluster as usize;
        let start = glyphs.iter().map(cluster).min().expect("row starts");
        let last = glyphs.iter().map(cluster).max().expect("row ends");
        let end = last + text[last..].chars().next().map_or(0, char::len_utf8);
        let paragraph_start = text[..start].rfind('\n').map_or(0, |at| at + 1);
        let paragraph_end = text[start..].find('\n').map_or(text.len(), |at| start + at);
        let paragraph = &text[paragraph_start..paragraph_end];
        let info = BidiInfo::new(paragraph, None);
        let line = start - paragraph_start..end.min(paragraph_end) - paragraph_start;
        let resolved = info
            .paragraphs
            .iter()
            .find(|candidate| candidate.range.contains(&line.start))
            .expect("bidi paragraph for the row");
        let levels = info.reordered_levels(resolved, line);
        let level_of = |glyph: &Glyph| levels[cluster(glyph) - paragraph_start];
        let row_text: Vec<(usize, char)> = text[start..end]
            .char_indices()
            .map(|(offset, chr)| (start + offset, chr))
            .collect();
        let row_levels: Vec<unicode_bidi::Level> = row_text
            .iter()
            .map(|&(byte, _)| levels[byte - paragraph_start])
            .collect();
        // Marks, joiners, and the letters a ligature absorbs draw no glyph of
        // their own, so only characters with an advancing glyph are compared.
        let advances = |glyph: &&Glyph| glyph.advance_width > 0.01;
        let expected: String = BidiInfo::reorder_visual(&row_levels)
            .into_iter()
            .map(|offset| row_text[offset])
            .filter(|&(byte, _)| {
                glyphs
                    .iter()
                    .filter(advances)
                    .any(|glyph| cluster(glyph) == byte)
            })
            .map(|(_, chr)| chr)
            .collect();
        let mut drawn: Vec<&Glyph> = glyphs.iter().filter(advances).collect();
        drawn.sort_by(|a, b| a.pos.x.total_cmp(&b.pos.x));
        // A character shaped into several advancing glyphs appears once.
        drawn.dedup_by_key(|glyph| glyph.cluster);
        let visual: String = drawn
            .iter()
            .map(|glyph| text[cluster(glyph)..].chars().next().unwrap_or(glyph.chr))
            .collect();
        assert_eq!(visual, expected, "row {index} of {paragraph:?}");
        for glyph in glyphs {
            let Some(bracket) =
                unicode_bidi::HardcodedBidiData.bidi_matched_opening_bracket(glyph.chr)
            else {
                continue;
            };
            if !glyph.chr.is_ascii() || glyph.uv_rect.is_nothing() {
                continue;
            }
            let rtl = level_of(glyph).is_rtl();
            // An opening bracket's ink sits left of centre; mirrored, it sits right.
            assert_eq!(
                ink_leans_right(atlas, glyph),
                bracket.is_open == rtl,
                "{:?} faces the wrong way in row {index} of {paragraph:?}",
                glyph.chr
            );
        }
    }
}

/// Whether the glyph's middle bulges right of its tips, as `)`, `]`, and `}` do.
#[cfg(test)]
fn ink_leans_right(atlas: &egui::ColorImage, glyph: &Glyph) -> bool {
    let [left, top] = glyph.uv_rect.min;
    let [right, bottom] = glyph.uv_rect.max;
    let height = bottom - top;
    assert!(height >= 4, "{:?} is too small to inspect", glyph.chr);
    let centre_of = |rows: &mut dyn Iterator<Item = u16>| {
        let mut mass = 0.0f32;
        let mut moment = 0.0f32;
        for y in rows {
            for x in left..right {
                let alpha =
                    f32::from(atlas.pixels()[y as usize * atlas.resolution()[0] + x as usize].a());
                mass += alpha;
                moment += alpha * f32::from(x);
            }
        }
        assert!(mass > 0.0, "{:?} has no ink in the atlas", glyph.chr);
        moment / mass
    };
    let quarter = height / 4;
    let tips = centre_of(&mut (top..top + quarter).chain(bottom - quarter..bottom));
    let middle = centre_of(&mut (top + quarter..bottom - quarter));
    middle > tips
}

/// Every row's ink ends at the same right edge.
#[cfg(test)]
pub(crate) fn assert_right_aligned(galley: &Galley) {
    let edges: Vec<f32> = galley
        .rows
        .iter()
        .filter(|placed| !placed.row.glyphs.is_empty())
        .map(|placed| content_right(&placed.row.glyphs))
        .collect();
    let widest = edges.iter().copied().fold(0.0_f32, f32::max);
    for (index, edge) in edges.iter().enumerate() {
        assert!(
            (widest - edge).abs() < 1.0,
            "row {index} ends at {edge}, not the right edge {widest}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// fastframe-ui reorders only when `.cargo/config.toml` sets
    /// `FASTFRAME_EGUI_BIDI`; without it every right-to-left line would
    /// read backwards.
    #[test]
    fn this_build_reorders_right_to_left_text() {
        const {
            assert!(
                fastframe_ui::bidi::REORDERS,
                "build with FASTFRAME_EGUI_BIDI=1, as .cargo/config.toml sets"
            );
        }
    }
    use egui::text::{CCursor, FontData, FontDefinitions, FontFamily, LayoutJob};
    use egui::{Color32, FontId, Pos2, vec2};
    use std::path::PathBuf;

    fn assert_visual(text: &str) {
        let galley = layout_fixed(text);
        let visual = visual_chars(&galley);
        let expected = drawn_in_order(&galley, text);
        assert_eq!(visual, expected, "logical {text:?}");
        assert_eq!(
            galley.rows[0].glyphs.len(),
            text.chars().count(),
            "glyph count must match the logical buffer for {text:?}"
        );
        assert_eq!(galley.text(), text);
        let again = {
            let mut clone = galley.clone();
            reorder_rtl_runs(&mut clone);
            visual_chars(&clone)
        };
        assert_eq!(again, visual, "reorder must be idempotent for {text:?}");
    }

    /// The algorithm's visual order, kept to the characters the layout drew.
    ///
    /// A font without a glyph for a character gets a zero-width, inkless
    /// stand-in from the shaper, which `visual_chars` skips because it has no
    /// ink to place. The character has to leave the expected order with it, or
    /// a gap in the font reads as a fault in the ordering: Arial and Times New
    /// Roman have no glyph for `آ`, so the whole suite failed on a machine that
    /// falls back to either, and on the runners that do the same. The order of
    /// everything the font can draw still has to match the algorithm.
    fn drawn_in_order(galley: &Galley, text: &str) -> String {
        let mut drawn: Vec<char> = galley.rows[0]
            .glyphs
            .iter()
            .filter(|glyph| glyph.advance_width > 0.01)
            .map(|glyph| glyph.chr)
            .collect();
        let mut out = String::new();
        for character in uba_visual(text).chars() {
            if let Some(at) = drawn.iter().position(|&drawn| drawn == character) {
                drawn.remove(at);
                out.push(character);
            }
        }
        out
    }

    fn uba_visual(text: &str) -> String {
        let info = BidiInfo::new(text, None);
        let paragraph = &info.paragraphs[0];
        info.reorder_line(paragraph, 0..text.len()).into_owned()
    }

    fn visual_chars(galley: &Galley) -> String {
        let mut glyphs: Vec<&Glyph> = galley.rows[0]
            .glyphs
            .iter()
            .filter(|glyph| glyph.advance_width > 0.01)
            .collect();
        glyphs.sort_by(|a, b| a.pos.x.total_cmp(&b.pos.x));
        glyphs.into_iter().map(|glyph| glyph.chr).collect()
    }

    fn cursor_at(galley: &Galley, x: f32) -> usize {
        let y = galley.rows[0].rect().center().y;
        galley.cursor_from_pos(vec2(x, y)).index.0
    }

    /// A button's label is not drawn through the message path, so it needs
    /// the same reordering of its own: fastframe-ui's button gives it.
    #[test]
    fn a_button_label_reads_right_to_left() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let palette = crate::theme::Palette::dark();
        crate::ui::look::install(&ctx, &palette);
        for text in ["שלום", "مرحبا"] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 160.0))),
                    ..Default::default()
                },
                |ui| {
                    crate::theme::pill_button(ui, &palette, text, true);
                },
            );
            output.textures_delta.clear();
            let galley = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(shape) if shape.galley.job.text == text => {
                        Some(shape.galley.clone())
                    }
                    _ => None,
                })
                .expect("the button draws its label");
            assert_eq!(visual_chars(&galley), drawn_in_order(&galley, text));
        }
    }

    /// Chips, menus and tooltips hand their text to egui itself, which leaves
    /// each font run in logical order. The plugin moves those runs into visual
    /// order, so a chip reads "غير المقروء" and not "المقروء غير".
    #[test]
    fn plain_labels_read_right_to_left() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        ctx.add_plugin(BidiPlugin::default());
        for text in ["غير المقروء", "Ctrl+V يلصق صورة", "محمد سيد"] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 160.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.label(text);
                },
            );
            output.textures_delta.clear();
            let galley = first_text(&output.shapes).expect("a label");
            assert_eq!(
                visual_chars(&galley),
                drawn_in_order(&galley, text),
                "logical {text:?}"
            );
            assert!(
                galley.rows.iter().all(|placed| placed
                    .row
                    .glyphs
                    .iter()
                    .all(|glyph| glyph.rtl || !is_strong_rtl(glyph.chr))),
                "every Arabic glyph must carry its right-to-left caret for {text:?}"
            );
        }
    }

    /// Text the app laid out through `layout_job` is already in visual order.
    /// The plugin must recognize that and pass the same galley on: reordering
    /// it again flips mixed-direction runs back to front.
    #[test]
    fn a_laid_out_job_is_not_reordered_twice() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        ctx.add_plugin(BidiPlugin::default());
        for text in ["Hello שלום עולם 42", "مرحبا بالعالم"] {
            let direct = std::cell::RefCell::new(None);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 160.0))),
                    ..Default::default()
                },
                |ui| {
                    let job = LayoutJob::simple_singleline(
                        text.to_owned(),
                        FontId::proportional(14.0),
                        Color32::WHITE,
                    );
                    let galley = layout_job(ui, job);
                    *direct.borrow_mut() = Some(Arc::clone(&galley));
                    ui.painter().galley(Pos2::ZERO, galley, Color32::WHITE);
                },
            );
            output.textures_delta.clear();
            let shown = first_text(&output.shapes).expect("the painted galley");
            let direct = direct.into_inner().expect("the laid-out galley");
            assert!(
                Arc::ptr_eq(&shown, &direct),
                "the plugin reordered {text:?} a second time"
            );
        }
    }

    /// An overflowing cache keeps the strings still on screen instead of
    /// starting over and reflowing every label the next frame.
    #[test]
    fn the_cache_drops_only_its_oldest_entries() {
        let galley = Arc::new(layout_fixed("x"));
        let mut reordered = HashMap::new();
        for index in 0..=BIDI_CACHE {
            reordered.insert(
                index,
                Reordered {
                    original: Arc::clone(&galley),
                    visual: Arc::clone(&galley),
                    last_used: index as u64,
                },
            );
        }
        evict_oldest(&mut reordered);
        let kept = BIDI_CACHE * 3 / 4;
        assert_eq!(reordered.len(), kept);
        assert!(
            reordered.keys().all(|key| *key >= BIDI_CACHE + 1 - kept),
            "the newest entries must survive"
        );
    }

    fn first_text(shapes: &[egui::epaint::ClippedShape]) -> Option<Arc<Galley>> {
        fn find(shape: &egui::Shape) -> Option<Arc<Galley>> {
            match shape {
                egui::Shape::Text(text) => Some(text.galley.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(find),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| find(&clipped.shape))
    }

    #[test]
    fn confirmed_mixed_text_matches_the_bidi_algorithm() {
        for text in [
            "שלום!",
            "שלום 123",
            "שלום (עולם)",
            "Hello שלום עולם end",
            "אב גד בא",
            "הכלב הגדול קפץ",
            "OK הכלב end",
            "הכלב OK",
            "123 הכלב הגדול",
            "مرحبا بالعالم",
            "שלום https://example.com עולם",
            "שלום עולם",
            "שלום + עולם = ❤",
            "مرحبا بالعالم (123)",
        ] {
            assert_visual(text);
        }
    }

    /// Numbers (bidi classes EN and AN) keep their left-to-right order in every
    /// context, including a message of Arabic-Indic digits alone (#184).
    #[test]
    fn numbers_read_left_to_right_in_any_paragraph() {
        for text in [
            "٤٥",
            "١٢:٣٠",
            "45",
            "3.14",
            "لدي ٤٥ رسالة",
            "عندي 45 رسالة",
            "الساعة ١٢:٣٠ الآن",
            "القيمة 3.14 تقريبا",
            "اتصل على +00 (00) 00000-0000 الآن",
            "יש לי 45 הודעות",
            "המחיר 3.14 ש״ח",
            "Order ٤٥ today",
            "٤٥ messages",
        ] {
            assert_visual(text);
        }
    }

    #[test]
    fn clicking_the_visual_ends_uses_logical_offsets() {
        let text = "שלום עולם";
        let galley = layout_fixed(text);
        let right = galley.rows[0]
            .glyphs
            .iter()
            .map(Glyph::max_x)
            .fold(0.0_f32, f32::max);
        assert_eq!(
            cursor_at(&galley, right + 4.0),
            0,
            "visual right is the logical start"
        );
        assert_eq!(
            cursor_at(&galley, -4.0),
            text.chars().count(),
            "visual left is the logical end"
        );
        let at_start = egui::text::CCursor::new(0);
        let moved = galley.cursor_left_one_character(&at_start);
        assert!(
            moved.index.0 > at_start.index.0,
            "left arrow from the visual right walks into the text"
        );
    }

    #[test]
    fn a_url_inside_hebrew_keeps_its_logical_range() {
        let text = "שלום https://example.com עולם";
        let url = "https://example.com";
        let start = text.find(url).unwrap();
        let start_chars = text[..start].chars().count();
        let end_chars = start_chars + url.chars().count();
        let galley = layout_fixed(text);
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        for (index, glyph) in galley.rows[0].glyphs.iter().enumerate() {
            if index >= start_chars && index < end_chars && glyph.advance_width > 0.01 {
                left = left.min(glyph.pos.x);
                right = right.max(glyph.max_x());
            }
        }
        let hit = cursor_at(&galley, (left + right) * 0.5);
        assert!(
            (start_chars..end_chars).contains(&hit),
            "hit {hit} outside {start_chars}..{end_chars}"
        );
    }

    #[test]
    fn rtl_lines_share_a_right_edge() {
        let galley = layout_fixed("הכלב הגדול קפץ\nקפץ");
        assert!(galley.rows.len() >= 2);
        let right = |row: usize| {
            galley.rows[row]
                .glyphs
                .iter()
                .map(Glyph::max_x)
                .fold(0.0_f32, f32::max)
        };
        assert!(
            (right(0) - right(1)).abs() < 1.0,
            "short line {} should meet the long line {}",
            right(1),
            right(0)
        );
    }

    #[test]
    fn hebrew_niqqud_stays_with_its_letter() {
        let galley = layout_fixed("שָׁלוֹם");
        let glyphs = &galley.rows[0].glyphs;
        assert_eq!(glyphs.len(), "שָׁלוֹם".chars().count());
        for glyph in glyphs {
            if glyph.advance_width > 0.01 {
                continue;
            }
            // A mark the font merges into its letter's glyph becomes a
            // continuation at epaint's pen, which is rounded to whole pixels
            // while the letter keeps its fractional advance.
            let on_letter = glyphs.iter().any(|base| {
                base.advance_width > 0.01
                    && glyph.pos.x >= base.pos.x - 1.0
                    && glyph.pos.x <= base.max_x() + 1.0
            });
            assert!(on_letter, "mark {:?} sits at {}", glyph.chr, glyph.pos.x);
        }
    }

    #[test]
    fn narrow_hebrew_ellipsis_sits_on_the_visual_left() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let galley = std::cell::RefCell::new(None);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(200.0, 80.0))),
                ..Default::default()
            },
            |ui| {
                let mut job = LayoutJob::default();
                job.wrap.max_width = 36.0;
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                job.wrap.overflow_character = Some('…');
                job.append(
                    "הכלב הגדול קפץ מעל החתול",
                    0.0,
                    TextFormat::simple(FontId::proportional(14.0), Color32::WHITE),
                );
                *galley.borrow_mut() = Some(ui.painter().layout_job(job));
            },
        );
        output.textures_delta.clear();
        let mut galley = Arc::try_unwrap(galley.into_inner().expect("galley"))
            .unwrap_or_else(|arc| (*arc).clone());
        reorder_rtl_runs(&mut galley);
        let glyphs = &galley.rows[0].glyphs;
        let ellipsis = glyphs
            .iter()
            .find(|glyph| glyph.chr == '…')
            .expect("overflow ellipsis");
        let leftmost = glyphs
            .iter()
            .filter(|glyph| glyph.advance_width > 0.01)
            .map(|glyph| glyph.pos.x)
            .fold(f32::INFINITY, f32::min);
        assert!(
            (ellipsis.pos.x - leftmost).abs() < 1.0,
            "ellipsis at {} should be the left edge {leftmost}",
            ellipsis.pos.x
        );
    }

    fn shift_all(row: &mut egui::epaint::text::Row, dx: f32) {
        for glyph in &mut row.glyphs {
            glyph.pos.x += dx;
        }
        for vertex in &mut row.visuals.mesh.vertices {
            vertex.pos.x += dx;
        }
    }

    #[test]
    fn indented_hebrew_ellipsis_stays_adjacent_to_text() {
        let text = "הכלב הגדול קפץ מעל החתול";
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let galley = std::cell::RefCell::new(None);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(200.0, 80.0))),
                ..Default::default()
            },
            |ui| {
                let mut job = LayoutJob::default();
                job.wrap.max_width = 36.0;
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                job.wrap.overflow_character = Some('…');
                job.append(
                    text,
                    0.0,
                    TextFormat::simple(FontId::proportional(14.0), Color32::WHITE),
                );
                *galley.borrow_mut() = Some(ui.painter().layout_job(job));
            },
        );
        output.textures_delta.clear();
        let mut galley = Arc::try_unwrap(galley.into_inner().expect("galley"))
            .unwrap_or_else(|arc| (*arc).clone());
        let offset = 37.0;
        for placed in &mut galley.rows {
            let row = Arc::make_mut(&mut placed.row);
            shift_all(row, offset);
            row.size.x += offset;
        }
        reorder_rtl_runs(&mut galley);
        let glyphs = &galley.rows[0].glyphs;
        let ellipsis = glyphs
            .iter()
            .find(|glyph| is_overflow_replacement(glyph, text, Some('…')))
            .expect("overflow ellipsis");
        let text_left = glyphs
            .iter()
            .filter(|glyph| !is_overflow_replacement(glyph, text, Some('…')))
            .map(|glyph| glyph.pos.x)
            .fold(f32::INFINITY, f32::min);
        assert!(
            (ellipsis.pos.x - offset).abs() < 1.0,
            "ellipsis at {} should retain the row origin {offset}",
            ellipsis.pos.x
        );
        // epaint snaps each run's pen to whole pixels and the overflow
        // glyph's advance carries its side bearing, so the runs can begin
        // just inside the ellipsis's advance and still follow it.
        assert!(
            (text_left - ellipsis.max_x()).abs() < 1.5,
            "text at {text_left} should follow the ellipsis ending at {}",
            ellipsis.max_x()
        );
        let painted = galley.rows[0].row.visuals.mesh.calc_bounds();
        assert!(
            (painted.min.x - offset).abs() < 2.0,
            "the painted ellipsis at {} should keep the row origin {offset}",
            painted.min.x
        );
    }

    /// A row already placed at a non-zero x keeps that offset when its runs
    /// move into visual order, instead of snapping back to the galley's left
    /// edge. Indented labels had lost their indent.
    #[test]
    fn reordering_a_row_keeps_its_left_offset() {
        let ctx = egui::Context::default();
        let mut galley = layout_raw(&ctx, "hello שלום");
        let offset = 37.0;
        for placed in &mut galley.rows {
            let row = Arc::make_mut(&mut placed.row);
            shift_all(row, offset);
            row.size.x += offset;
        }
        reorder_rtl_runs(&mut galley);
        let leftmost = galley.rows[0]
            .glyphs
            .iter()
            .map(|glyph| glyph.pos.x)
            .fold(f32::INFINITY, f32::min);
        assert!(
            (leftmost - offset).abs() < 1.0,
            "the reordered row starts at {leftmost}, not {offset}"
        );
    }

    /// Distributions put the same fonts in different folders (Fedora uses
    /// `dejavu-sans-fonts/`, `liberation-sans/`, `gnu-free/`), so look for
    /// the known file names under the usual font roots.
    fn find_rtl_font() -> Option<PathBuf> {
        const NAMES: &[&str] = &[
            "DejaVuSans.ttf",
            "LiberationSans-Regular.ttf",
            "FreeSans.ttf",
            "FreeSans.otf",
        ];
        let mut roots = vec![
            PathBuf::from("/usr/share/fonts"),
            PathBuf::from("/usr/local/share/fonts"),
        ];
        if let Some(data) = std::env::var_os("XDG_DATA_DIRS") {
            roots.extend(std::env::split_paths(&data).map(|dir| dir.join("fonts")));
        }
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(&home).join(".local/share/fonts"));
            roots.push(PathBuf::from(home).join(".fonts"));
        }
        fn search(dir: &std::path::Path, depth: usize, names: &[&str]) -> Option<PathBuf> {
            let mut subdirs = Vec::new();
            for entry in std::fs::read_dir(dir).ok()?.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    subdirs.push(path);
                } else if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| names.contains(&name))
                {
                    return Some(path);
                }
            }
            if depth == 0 {
                return None;
            }
            subdirs.sort();
            subdirs
                .iter()
                .find_map(|subdir| search(subdir, depth - 1, names))
        }
        // Prefer the first name in the list across all roots.
        NAMES.iter().find_map(|name| {
            roots
                .iter()
                .find_map(|root| search(root, 3, std::slice::from_ref(name)))
        })
    }

    #[test]
    fn first_strong_direction_uses_unicode_bidi_classes() {
        for text in ["Привет הכלב", "Καλημέρα הכלב", "你好 הכלב", "नमस्ते הכלב"]
        {
            assert!(!base_rtl(text), "{text}");
        }
        for text in [
            "× הכלב הגדול",
            "123 הכלב הגדול",
            "١٢٣ הכלב הגדול",
            "َ הכלב הגדול",
        ] {
            assert!(base_rtl(text), "{text}");
        }
    }

    #[test]
    fn struck_underline_mesh_moves_with_the_word() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let galley = std::cell::RefCell::new(None);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(400.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                let mut job = LayoutJob::default();
                let mut struck = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
                struck.strikethrough = egui::Stroke::new(1.0, Color32::RED);
                struck.underline = egui::Stroke::new(1.0, Color32::GREEN);
                struck.background = Color32::from_gray(40);
                let plain = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
                job.append("הכלב", 0.0, struck);
                job.append(" הגדול", 0.0, plain);
                *galley.borrow_mut() = Some(ui.painter().layout_job(job));
            },
        );
        output.textures_delta.clear();
        let mut galley = Arc::try_unwrap(galley.into_inner().expect("galley"))
            .unwrap_or_else(|arc| (*arc).clone());
        reorder_rtl_runs(&mut galley);
        let glyph_range = galley.rows[0].visuals.glyph_vertex_range.clone();
        let deco: Vec<f32> = galley.rows[0]
            .visuals
            .mesh
            .vertices
            .iter()
            .enumerate()
            .filter(|(index, _)| !glyph_range.contains(index))
            .map(|(_, vertex)| vertex.pos.x)
            .collect();
        assert!(!deco.is_empty(), "expected underline vertices");
        let dog_right = galley.rows[0]
            .glyphs
            .iter()
            .take(4)
            .map(Glyph::max_x)
            .fold(0.0_f32, f32::max);
        let deco_mid = deco.iter().copied().sum::<f32>() / deco.len() as f32;
        assert!(
            (deco_mid - dog_right).abs() < 40.0,
            "decorations should sit on the struck word, deco {deco_mid} word {dog_right}"
        );
    }

    #[test]
    fn arabic_lam_ligatures_keep_their_place() {
        let (galley, atlas) = bubble("إلى السطر التالي", 2000.0);
        assert_rows_follow_uba(&galley, &atlas);
    }

    #[test]
    fn ligatures_inside_right_to_left_words_keep_their_place() {
        for text in [
            "لا بأس",
            "سلام عليكم",
            "الاسم والعلامة",
            "إلى التالي\nفي الليل",
            "שלום עולם אב גד",
        ] {
            let (galley, atlas) = bubble(text, 2000.0);
            assert_rows_follow_uba(&galley, &atlas);
        }
        let (galley, atlas) = bubble("إلى السطر التالي إلى السطر التالي", 90.0);
        assert!(galley.rows.len() > 1, "the sample wraps");
        assert_rows_follow_uba(&galley, &atlas);
    }

    #[test]
    fn wrapped_right_to_left_paragraphs_keep_logical_row_order() {
        for text in [
            "הכלב הגדול קפץ מעל החתול והמשיך לרוץ לאורך הרחוב עד שהגיע אל הגינה השקטה",
            "هذا نص عربي طويل يختبر ترتيب الأسطر عندما تلتف الكلمات داخل فقاعة رسالة ضيقة",
        ] {
            let (galley, atlas) = bubble(text, 110.0);
            assert!(galley.rows.len() >= 3, "{text:?} should wrap narrowly");
            assert_rows_follow_uba(&galley, &atlas);

            assert_logical_row_order(&galley);
        }
    }

    /// Lays `text` out as a message body with the app's own fonts.
    fn bubble(text: &str, width: f32) -> (Arc<Galley>, egui::ColorImage) {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let galley = std::cell::RefCell::new(None);
        // Fonts are installed at the start of the first pass.
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    let style = crate::markup::Style {
                        size: 14.5,
                        color: Color32::WHITE,
                        secondary: Color32::GRAY,
                        link: Color32::LIGHT_BLUE,
                        mention: Color32::GREEN,
                    };
                    let laid = crate::markup::layout(ui, text, &[], &style, width);
                    *galley.borrow_mut() = Some(laid.galley);
                },
            );
            output.textures_delta.clear();
        }
        let atlas = ctx.fonts(|fonts| fonts.image());
        (galley.into_inner().expect("galley"), atlas)
    }

    #[test]
    fn message_bubbles_follow_the_bidi_algorithm_on_every_row() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let galleys = std::cell::RefCell::new(Vec::new());
        // Fonts are installed at the start of the first pass.
        for _ in 0..2 {
            galleys.borrow_mut().clear();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    let style = crate::markup::Style {
                        size: 14.5,
                        color: Color32::WHITE,
                        secondary: Color32::GRAY,
                        link: Color32::LIGHT_BLUE,
                        mention: Color32::GREEN,
                    };
                    for text in crate::demo::RTL_SELF_CHAT {
                        let laid = crate::markup::layout(ui, text, &[], &style, 400.0);
                        galleys.borrow_mut().push(laid.galley);
                    }
                },
            );
            output.textures_delta.clear();
        }
        let atlas = ctx.fonts(|fonts| fonts.image());
        for galley in galleys.into_inner() {
            assert!(galley.rows.len() > 1, "each sample is a multi-line message");
            assert_rows_follow_uba(&galley, &atlas);
            assert_right_aligned(&galley);
        }
    }

    #[test]
    fn a_link_underline_stays_under_the_link() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let galley = std::cell::RefCell::new(None);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 160.0))),
                ..Default::default()
            },
            |ui| {
                let plain = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
                let mut link = plain.clone();
                link.underline = egui::Stroke::new(1.0, Color32::LIGHT_BLUE);
                let mut job = LayoutJob::default();
                job.append("שלום ", 0.0, plain.clone());
                job.append("https://example.com", 0.0, link);
                job.append(" עולם", 0.0, plain);
                *galley.borrow_mut() = Some(ui.painter().layout_job(job));
            },
        );
        output.textures_delta.clear();
        let mut galley = Arc::try_unwrap(galley.into_inner().expect("galley"))
            .unwrap_or_else(|arc| (*arc).clone());
        reorder_rtl_runs(&mut galley);
        let row = &galley.rows[0].row;
        let url = "שלום ".chars().count().."שלום https://example.com".chars().count();
        let left = row.glyphs[url.clone()]
            .iter()
            .map(|glyph| glyph.pos.x)
            .fold(f32::INFINITY, f32::min);
        let right = row.glyphs[url]
            .iter()
            .map(Glyph::max_x)
            .fold(f32::NEG_INFINITY, f32::max);
        let glyph_range = row.visuals.glyph_vertex_range.clone();
        let underline: Vec<f32> = row
            .visuals
            .mesh
            .vertices
            .iter()
            .enumerate()
            .filter(|(index, _)| !glyph_range.contains(index))
            .map(|(_, vertex)| vertex.pos.x)
            .collect();
        assert!(!underline.is_empty(), "expected underline vertices");
        // Feathering puts stroke vertices up to a pixel past the glyphs; the
        // neighbouring space is about four.
        for x in underline {
            assert!(
                (left - 1.5..=right + 1.5).contains(&x),
                "underline vertex at {x} outside the link {left}..{right}"
            );
        }
    }

    #[test]
    fn brackets_face_their_paragraph_direction() {
        for text in [
            "שלום (עולם)\n(Hello) [x] עולם",
            "Hello (שלום) end\nמחיר [50] ₪",
            "مرحبا (123)\n{שלום}",
        ] {
            let (galley, atlas) = layout_with_atlas(text);
            assert_rows_follow_uba(&galley, &atlas);
        }
    }

    /// A face that draws both the letters and the spaces has a whole sentence
    /// shaped as one right-to-left run, as with a system font such as
    /// Liberation Sans or Arial. Inter has no Hebrew, so behind it every word
    /// is a run of its own and a sentence wraps between runs.
    #[test]
    fn a_sentence_in_one_face_wraps_in_logical_order() {
        for text in [
            "הכלב הגדול קפץ מעל החתול והמשיך לרוץ לאורך הרחוב עד שהגיע אל הגינה השקטה",
            "Hello הכלב הגדול קפץ מעל החתול והמשיך לרוץ world and more english here",
            "שלום this is English בתוך משפט עברי ארוך שממשיך עוד ועוד",
            "המחיר 1,250.50 ש״ח (כולל מע״מ) ואפשר לשלם עד 31/12/2026 בטלפון 03-1234567",
        ] {
            for width in [90.0, 150.0, 230.0] {
                let (galley, atlas) = wrapped_in_one_face(text, width);
                assert!(galley.rows.len() >= 2, "{text:?} should wrap at {width}");
                assert_rows_follow_uba(&galley, &atlas);
                assert_logical_row_order(&galley);
            }
        }
    }

    /// Lays `text` out with a face that has Hebrew ahead of Inter.
    fn wrapped_in_one_face(text: &str, width: f32) -> (Galley, egui::ColorImage) {
        wrapped(text, width, true)
    }

    /// Lays `text` out within `width`, behind Inter or in one face with Hebrew.
    fn wrapped(text: &str, width: f32, one_face: bool) -> (Galley, egui::ColorImage) {
        let wrap = egui::text::TextWrapping {
            max_width: width,
            ..Default::default()
        };
        laid_out(text, wrap, one_face)
    }

    /// Lays `text` out with `wrap`, reorders it, and returns it with the font
    /// atlas, behind Inter or in one face with Hebrew.
    fn laid_out(
        text: &str,
        wrap: egui::text::TextWrapping,
        one_face: bool,
    ) -> (Galley, egui::ColorImage) {
        let ctx = egui::Context::default();
        install_fonts_with(&ctx, one_face);
        let galley = std::cell::RefCell::new(None);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 160.0))),
                ..Default::default()
            },
            |ui| {
                let mut job = LayoutJob {
                    wrap,
                    ..Default::default()
                };
                job.append(
                    text,
                    0.0,
                    TextFormat::simple(FontId::proportional(14.0), Color32::WHITE),
                );
                *galley.borrow_mut() = Some(layout_job(ui, job));
            },
        );
        output.textures_delta.clear();
        let galley = galley.into_inner().expect("galley");
        let galley = Arc::try_unwrap(galley).unwrap_or_else(|arc| (*arc).clone());
        (galley, ctx.fonts(|fonts| fonts.image()))
    }

    /// A text cut short loses its end. The ellipsis used to replace the first
    /// letters of the last word left on the row, or of the whole row when one
    /// face had shaped it as a single run.
    #[test]
    fn an_elided_text_keeps_its_start() {
        let text = "הכלב הגדול קפץ מעל החתול והמשיך לרוץ לאורך הרחוב עד שהגיע אל הגינה";
        for one_face in [false, true] {
            for (width, max_rows, break_anywhere) in [
                (100.0, 2, false),
                (133.0, 3, false),
                (150.0, 1, false),
                (70.0, 1, true),
                (97.0, 2, true),
            ] {
                let wrap = egui::text::TextWrapping {
                    max_width: width,
                    max_rows,
                    break_anywhere,
                    overflow_character: Some('…'),
                };
                let (galley, _) = laid_out(text, wrap, one_face);
                assert!(
                    galley.elided,
                    "{text:?} does not fit {max_rows} rows of {width}"
                );
                assert_logical_row_order(&galley);
                let mut kept: Vec<usize> = galley
                    .rows
                    .iter()
                    .flat_map(|placed| &placed.row.glyphs)
                    .filter(|glyph| !is_overflow_replacement(glyph, text, Some('…')))
                    .map(|glyph| glyph.cluster as usize)
                    .collect();
                kept.sort_unstable();
                kept.dedup();
                let start: Vec<usize> = text
                    .char_indices()
                    .map(|(byte, _)| byte)
                    .take(kept.len())
                    .collect();
                assert_eq!(
                    kept, start,
                    "one_face={one_face} width={width} rows={max_rows}: not the start of {text:?}"
                );
            }
        }
    }

    /// Where the caret before the character at `index` is drawn.
    fn caret_x(galley: &Galley, index: usize) -> f32 {
        galley.pos_from_cursor(CCursor::new(index)).center().x
    }

    /// Left and right edge of the glyph that draws the character at `index`
    /// of a one-row galley.
    fn edges(galley: &Galley, index: usize) -> (f32, f32) {
        let glyph = &galley.rows[0].glyphs[index];
        (glyph.pos.x, glyph.max_x())
    }

    /// English or a number typed after Hebrew sits to the left of it. The
    /// caret belongs at the right of its last character, where the next one
    /// will land, and not at the right end of the row, where the line starts.
    #[test]
    fn the_caret_stays_beside_what_was_just_typed() {
        for one_face in [false, true] {
            for text in ["שלום abc", "המחיר 50", "שלום עולם abc 123", "abc שלום def"]
            {
                let (galley, _) = wrapped(text, f32::INFINITY, one_face);
                let last = text.chars().count() - 1;
                let (caret, right) = (caret_x(&galley, last + 1), edges(&galley, last).1);
                assert!(
                    (caret - right).abs() < 0.5,
                    "caret at {caret} after {text:?}, whose last character ends at {right}"
                );
            }
            for text in ["שלום", "hello שלום", "שלום abc עולם", "abc 123 עולם"]
            {
                let (galley, _) = wrapped(text, f32::INFINITY, one_face);
                let last = text.chars().count() - 1;
                let (caret, left) = (caret_x(&galley, last + 1), edges(&galley, last).0);
                assert!(
                    (caret - left).abs() < 0.5,
                    "caret at {caret} after {text:?}, whose last character ends at {left}"
                );
            }
            // In the middle of a line too: after the `c`, before the space.
            let (galley, _) = wrapped("שלום abc עולם", f32::INFINITY, one_face);
            let (caret, right) = (caret_x(&galley, 8), edges(&galley, 7).1);
            assert!(
                (caret - right).abs() < 0.5,
                "caret at {caret}, c ends at {right}"
            );
            // And an empty line starts where its glyphs will.
            assert!((caret_x(&galley, 0) - edges(&galley, 0).1).abs() < 0.5);
        }
    }

    /// Niqqud and the second half of an emoji are not places for a caret: a
    /// letter typed there would take the mark, or split the emoji.
    #[test]
    fn the_caret_does_not_stop_inside_a_cluster() {
        for one_face in [false, true] {
            let text = "שָׁלוֹם 👍🏽 עולם";
            let (galley, _) = wrapped(text, f32::INFINITY, one_face);
            let starts: Vec<usize> = {
                use unicode_segmentation::UnicodeSegmentation as _;
                let mut at = 0;
                let mut starts = vec![0];
                for grapheme in text.graphemes(true) {
                    at += grapheme.chars().count();
                    starts.push(at);
                }
                starts
            };
            let mut cursor = galley.cursor_from_pos(vec2(10_000.0, 2.0));
            assert_eq!(cursor.index.0, 0, "the line starts at its right end");
            let mut visited = vec![cursor.index.0];
            loop {
                let next = galley.cursor_left_one_character(&cursor);
                if next == cursor {
                    break;
                }
                cursor = next;
                visited.push(cursor.index.0);
            }
            assert_eq!(visited, starts, "{text:?} one_face={one_face}");
            let width = galley.rows[0].size.x;
            for step in 0..=200 {
                let x = width * step as f32 / 200.0;
                let hit = galley.cursor_from_pos(vec2(x, 2.0)).index.0;
                assert!(
                    starts.contains(&hit),
                    "a click at {x} lands inside a cluster: {hit}"
                );
            }
        }
    }

    /// Left moves the caret left and Right moves it right, and neither wraps
    /// round at the end of a row. The arrow that points the way a line is
    /// read walks the whole text, onto each next row, and the other one walks
    /// it back.
    #[test]
    fn arrow_keys_move_the_caret_the_way_they_point() {
        for one_face in [false, true] {
            for (text, width) in [
                ("שלום עולם", f32::INFINITY),
                ("שלום abc עולם", f32::INFINITY),
                ("hello שלום world", f32::INFINITY),
                ("המחיר 1,250 ש״ח", f32::INFINITY),
                ("שלום\n\nabc\nעולם\n123", f32::INFINITY),
                ("hello\n\nשלום\nworld", f32::INFINITY),
                (
                    "הכלב הגדול קפץ מעל החתול והמשיך לרוץ לאורך הרחוב עד שהגיע אל הגינה",
                    120.0,
                ),
                (
                    "שלום this is English בתוך משפט עברי ארוך שממשיך עוד ועוד and more",
                    120.0,
                ),
                (
                    "Hello הכלב הגדול קפץ מעל החתול והמשיך לרוץ world and more english",
                    120.0,
                ),
            ] {
                let (galley, _) = wrapped(text, width, one_face);
                // Whether each row's paragraph is read right to left. A line
                // with no letters goes the way of the message.
                let mut paragraphs = text.split('\n');
                let mut paragraph = paragraphs.next().unwrap_or_default();
                let rtl: Vec<bool> = galley
                    .rows
                    .iter()
                    .map(|row| {
                        let rtl = match unicode_bidi::get_base_direction(paragraph) {
                            unicode_bidi::Direction::Ltr => false,
                            unicode_bidi::Direction::Rtl => true,
                            unicode_bidi::Direction::Mixed => message_rtl(text),
                        };
                        if row.ends_with_newline {
                            paragraph = paragraphs.next().unwrap_or_default();
                        }
                        rtl
                    })
                    .collect();
                let place = |cursor: &CCursor| {
                    let row = galley.layout_from_cursor(*cursor).row;
                    (row, galley.pos_from_cursor(*cursor).center().x)
                };
                let step = |cursor: &CCursor, left: bool| {
                    if left {
                        galley.cursor_left_one_character(cursor)
                    } else {
                        galley.cursor_right_one_character(cursor)
                    }
                };
                for onward in [true, false] {
                    let mut cursor = if onward { galley.begin() } else { galley.end() };
                    let mut visited = vec![cursor.index.0];
                    loop {
                        let from = place(&cursor);
                        let left = rtl[from.0] == onward;
                        let next = step(&cursor, left);
                        if next == cursor {
                            break;
                        }
                        let to = place(&next);
                        let followed = if to.0 == from.0 {
                            if left { to.1 < from.1 } else { to.1 > from.1 }
                        } else if onward {
                            to.0 == from.0 + 1
                        } else {
                            to.0 + 1 == from.0
                        };
                        assert!(
                            followed,
                            "{text:?} one_face={one_face}: {from:?} to {to:?} with left={left}"
                        );
                        cursor = next;
                        visited.push(cursor.index.0);
                        assert!(visited.len() < 1000, "the caret never arrives in {text:?}");
                    }
                    let last = if onward { galley.rows.len() - 1 } else { 0 };
                    assert_eq!(
                        place(&cursor).0,
                        last,
                        "{text:?} one_face={one_face} onward={onward}: stopped at {cursor:?}"
                    );
                    if galley
                        .rows
                        .iter()
                        .all(|row| row.glyphs.iter().all(|glyph| glyph.rtl))
                    {
                        let count = text.chars().count();
                        let mut all: Vec<usize> = (0..=count).collect();
                        if !onward {
                            all.reverse();
                        }
                        assert_eq!(visited, all, "every place in {text:?} is a stop");
                    }
                }
            }
        }
    }

    /// The highlight covers the selected glyphs and no others, wherever the
    /// bidi algorithm put them on their rows.
    #[test]
    fn a_selection_is_highlighted_under_its_own_glyphs() {
        use egui::text_selection::{CCursorRange, visuals::paint_text_selection};
        for one_face in [false, true] {
            for (text, width, range) in [
                ("שלום abc עולם", f32::INFINITY, 2..7),
                ("שלום abc עולם", f32::INFINITY, 6..11),
                ("hello שלום world", f32::INFINITY, 3..9),
                (
                    "הכלב הגדול קפץ מעל החתול והמשיך לרוץ לאורך הרחוב עד שהגיע אל הגינה",
                    120.0,
                    7..40,
                ),
                (
                    "שלום this is English בתוך משפט עברי ארוך שממשיך עוד ועוד and more",
                    120.0,
                    3..45,
                ),
            ] {
                let (galley, _) = wrapped(text, width, one_face);
                let mut galley = Arc::new(galley);
                let mut painted = Vec::new();
                paint_text_selection(
                    &mut galley,
                    &egui::Visuals::dark(),
                    &CCursorRange::two(CCursor::new(range.start), CCursor::new(range.end)),
                    Some(&mut painted),
                );
                let mut index = 0;
                for (row_index, placed) in galley.rows.iter().enumerate() {
                    let spans: Vec<(f32, f32)> = painted
                        .iter()
                        .filter(|rect| rect.row == row_index)
                        .map(|rect| {
                            let xs = rect.vertex_indices.map(|vertex| {
                                placed.row.visuals.mesh.vertices[vertex as usize].pos.x
                            });
                            (
                                xs.iter().copied().fold(f32::INFINITY, f32::min),
                                xs.iter().copied().fold(f32::NEG_INFINITY, f32::max),
                            )
                        })
                        .collect();
                    for glyph in &placed.row.glyphs {
                        if glyph.advance_width > 0.01 {
                            let middle = glyph.pos.x + glyph.advance_width / 2.0;
                            let lit = spans
                                .iter()
                                .any(|(left, right)| (left..=right).contains(&&middle));
                            assert_eq!(
                                lit,
                                range.contains(&index),
                                "{:?} at {index} in row {row_index} of {text:?}, one_face={one_face}",
                                glyph.chr
                            );
                        }
                        index += 1;
                    }
                    index += usize::from(placed.ends_with_newline);
                }
            }
        }
    }

    /// Every row starts after the one above it ends, from the start of the text.
    fn assert_logical_row_order(galley: &Galley) {
        let text = galley.text();
        let spans: Vec<(u32, u32)> = galley
            .rows
            .iter()
            .filter(|placed| !placed.row.glyphs.is_empty())
            .map(|placed| {
                let clusters = placed.row.glyphs.iter().map(|glyph| glyph.cluster);
                (
                    clusters.clone().min().expect("row starts"),
                    clusters.max().expect("row ends"),
                )
            })
            .collect();
        assert_eq!(
            spans[0].0, 0,
            "the first visual row must contain the logical start of {text:?}: {spans:?}"
        );
        for rows in spans.windows(2) {
            assert!(
                rows[0].1 < rows[1].0,
                "wrapped rows must stay in logical order for {text:?}: {spans:?}"
            );
        }
    }

    fn layout_fixed(text: &str) -> Galley {
        layout_with_atlas(text).0
    }

    fn layout_with_atlas(text: &str) -> (Galley, egui::ColorImage) {
        let ctx = egui::Context::default();
        let mut galley = layout_raw(&ctx, text);
        reorder_rtl_runs(&mut galley);
        (galley, ctx.fonts(|fonts| fonts.image()))
    }

    fn layout_raw(ctx: &egui::Context, text: &str) -> Galley {
        install_fonts(ctx);
        let galley = std::cell::RefCell::new(None);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 160.0))),
                ..Default::default()
            },
            |ui| {
                let mut job = LayoutJob::default();
                job.append(
                    text,
                    0.0,
                    TextFormat::simple(FontId::proportional(14.0), Color32::WHITE),
                );
                *galley.borrow_mut() = Some(ui.painter().layout_job(job));
            },
        );
        output.textures_delta.clear();
        let galley = galley.into_inner().expect("galley");
        Arc::try_unwrap(galley).unwrap_or_else(|arc| (*arc).clone())
    }

    /// Inter with a face that has Hebrew and Arabic behind it, as in the app.
    fn install_fonts(ctx: &egui::Context) {
        install_fonts_with(ctx, false);
    }

    /// The same two faces. With `primary_rtl` the one with Hebrew comes first,
    /// as a system font that draws Hebrew itself does.
    fn install_fonts_with(ctx: &egui::Context, primary_rtl: bool) {
        // DejaVu, Liberation, and Arial stay ahead of the extra fallbacks so the
        // font that already satisfies these tests is unchanged when it is installed.
        // `ZAPFAST_TEST_RTL_FONT` overrides the search.
        const CANDIDATES: &[&str] = &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoNaskhArabic-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
            "/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf",
            "/usr/share/fonts/gnu-free/FreeSans.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/Library/Fonts/Arial Unicode.ttf",
            r"C:\Windows\Fonts\arial.ttf",
            r"C:\Windows\Fonts\tahoma.ttf",
        ];
        let path = std::env::var_os("ZAPFAST_TEST_RTL_FONT")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_file())
            .or_else(|| {
                CANDIDATES
                    .iter()
                    .map(std::path::PathBuf::from)
                    .find(|path| path.is_file())
            })
            .or_else(find_rtl_font)
            .expect(
                "set ZAPFAST_TEST_RTL_FONT or install a Hebrew/Arabic-capable sans \
                 (DejaVu, Liberation, FreeSans, Arial) for RTL layout tests",
            );
        let path = path.to_str().expect("utf-8 font path");
        let mut fonts = FontDefinitions::default();
        let inter = fastframe_fonts::INTER;
        fonts
            .font_data
            .insert("inter".into(), Arc::new(FontData::from_static(inter)));
        let face = std::fs::read(path).unwrap_or_else(|error| panic!("read {path}: {error}"));
        fonts
            .font_data
            .insert("rtl-fallback".into(), Arc::new(FontData::from_owned(face)));
        if (path.contains("DejaVu") || path.contains("Liberation"))
            && let Ok(arabic) =
                std::fs::read("/usr/share/fonts/truetype/noto/NotoNaskhArabic-Regular.ttf")
        {
            fonts
                .font_data
                .insert("arabic".into(), Arc::new(FontData::from_owned(arabic)));
            fonts.families.insert(
                FontFamily::Proportional,
                if primary_rtl {
                    vec!["rtl-fallback".into(), "inter".into(), "arabic".into()]
                } else {
                    vec!["inter".into(), "rtl-fallback".into(), "arabic".into()]
                },
            );
            ctx.set_fonts(fonts);
            return;
        }
        fonts.families.insert(
            FontFamily::Proportional,
            if primary_rtl {
                vec!["rtl-fallback".into(), "inter".into()]
            } else {
                vec!["inter".into(), "rtl-fallback".into()]
            },
        );
        fonts
            .families
            .insert(FontFamily::Monospace, vec!["inter".into()]);
        ctx.set_fonts(fonts);
    }
}
