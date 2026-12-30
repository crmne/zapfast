//! Text placed on a picture, drawn to pixels with the interface's own fonts
//! and colour emoji. The preview and the written file both draw these pixels,
//! so the text is sent as it was shown.

use std::sync::Arc;

use egui::epaint::text::{Galley, TextFormat};
use egui::text::CCursor;
use egui::{Align, Color32, Rect, pos2};

use crate::model::{Ink, Lettering, Placed, Point, Stamp};

/// The tallest letters are drawn in the shared glyph atlas, in pixels.
/// ponytail: larger text is scaled up and softens; draw glyph outlines
/// instead if that shows.
const TALLEST: f32 = 256.0;
/// The most pixels a text is drawn on. A longer one is drawn smaller and
/// scaled up, so a long paste cannot take memory without end.
const MOST_PIXELS: f32 = 4_000_000.0;
/// The most characters a text on a picture takes.
pub(crate) const MOST_CHARACTERS: usize = 1000;
/// Room around the letters, in shares of their height.
const PADDING: f32 = 0.25;

/// The colour of letters in this ink: on a background filled with the ink,
/// the one that reads on it.
pub(crate) fn colour(ink: Ink, background: bool) -> Color32 {
    let ink = match (background, ink) {
        (false, ink) => ink,
        (true, Ink::White | Ink::Yellow) => Ink::Black,
        (true, _) => Ink::White,
    };
    let [r, g, b] = ink.rgb();
    Color32::from_rgb(r, g, b)
}

/// Where the emoji found by `emoji::editor_job` go over their hidden glyphs.
pub(crate) fn emoji_rects<'a>(
    galley: &'a Galley,
    clusters: &'a [(usize, usize, String)],
) -> impl Iterator<Item = (&'a str, Rect)> {
    clusters.iter().map(|(start, length, cluster)| {
        let from = galley.pos_from_cursor(CCursor::new(*start));
        let mut to = galley.pos_from_cursor(CCursor::new(start + length));
        // An emoji that ends its row may have its end on the next one.
        if to.min.y > from.min.y {
            to = from.translate(egui::vec2(from.height(), 0.0));
        }
        (cluster.as_str(), from.union(to))
    })
}

/// The text as a mark centred on `centre`, or none when it has nothing to
/// show.
pub(crate) fn place(
    ctx: &egui::Context,
    lettering: Lettering,
    centre: Point,
    angle: f32,
) -> Option<Placed> {
    let text = lettering.text.trim();
    if text.is_empty() {
        return None;
    }
    let tall = lettering.tall.clamp(8.0, TALLEST);
    let (picture, tall) = draw(ctx, text, lettering.ink, lettering.background, tall)?;
    let scale = lettering.tall / tall;
    Some(Placed {
        size: [picture.width as f32 * scale, picture.height as f32 * scale],
        picture: Arc::new(picture),
        centre,
        angle,
        lettering: Some(lettering),
    })
}

/// The text's pixels, and the letters' size in them: `tall`, or less where
/// that would take too many pixels.
fn draw(
    ctx: &egui::Context,
    text: &str,
    ink: Ink,
    background: bool,
    tall: f32,
) -> Option<(Stamp, f32)> {
    let dense = ctx.pixels_per_point();
    let format = TextFormat::simple(crate::theme::bold(tall / dense), colour(ink, background));
    let (mut job, clusters) = crate::emoji::editor_job(text, &format);
    // An emoji no font has a picture for keeps its glyph, as in the field.
    for (start, _, cluster) in &clusters {
        if crate::emoji::render(cluster, 16).is_none()
            && let Some((at, _)) = text.char_indices().nth(*start)
        {
            for section in &mut job.sections {
                if section.byte_range.start.0 == at {
                    section.format.color = format.color;
                }
            }
        }
    }
    job.halign = Align::Center;
    job.wrap.max_width = f32::INFINITY;
    let (galley, atlas) = ctx.fonts_mut(|fonts| {
        let galley = fastframe_ui::bidi::reorder(fonts.layout_job(job));
        // After the layout, which is what puts the letters in the atlas.
        (galley, fonts.image())
    });

    let room = (tall * PADDING).ceil();
    let bounds = galley.rect.union(galley.mesh_bounds);
    let width = (bounds.width() * dense + 2.0 * room).ceil();
    let height = (bounds.height() * dense + 2.0 * room).ceil();
    let pixels = width * height;
    if pixels > MOST_PIXELS {
        // A little under what fits, for the rounding of glyphs and rows.
        let fits = tall * (MOST_PIXELS / pixels).sqrt() * 0.95;
        return draw(ctx, text, ink, background, fits);
    }
    let mut canvas = tiny_skia::Pixmap::new(width as u32, height as u32)?;
    if background {
        fill_box(&mut canvas, width, height, room, ink);
    }
    let origin = pos2(room, room) - bounds.min.to_vec2() * dense;
    let on_canvas = |at: egui::Pos2| origin + at.to_vec2() * dense;

    for row in &galley.rows {
        let visuals = &row.visuals;
        // Every glyph is an upright quad over as many texels as pixels.
        for quad in visuals.mesh.vertices[visuals.glyph_vertex_range.clone()]
            .as_chunks::<4>()
            .0
        {
            let (first, last) = (&quad[0], &quad[3]);
            let at = on_canvas(row.pos + first.pos.to_vec2()).round();
            let (left, top) = (first.uv.x as usize, first.uv.y as usize);
            let (right, bottom) = (last.uv.x as usize, last.uv.y as usize);
            for y in top..bottom.min(atlas.resolution()[1]) {
                for x in left..right.min(atlas.resolution()[0]) {
                    let texel = atlas[(x, y)];
                    lay(
                        &mut canvas,
                        at.x as i64 + (x - left) as i64,
                        at.y as i64 + (y - top) as i64,
                        (texel * first.color).to_array(),
                    );
                }
            }
        }
    }
    for (cluster, rect) in emoji_rects(&galley, &clusters) {
        let side = rect.width().min(rect.height()) * dense;
        let Some(emoji) = crate::emoji::render(cluster, side.round().max(1.0) as u32) else {
            continue;
        };
        let [wide, high] = emoji.size;
        let corner = on_canvas(rect.center()) - egui::vec2(wide as f32, high as f32) / 2.0;
        for (index, pixel) in emoji.rgba.as_chunks::<4>().0.iter().enumerate() {
            lay(
                &mut canvas,
                corner.x.round() as i64 + (index % wide) as i64,
                corner.y.round() as i64 + (index / wide) as i64,
                *pixel,
            );
        }
    }
    let stamp = Stamp {
        width: canvas.width(),
        height: canvas.height(),
        rgba: canvas.take(),
    };
    Some((stamp, tall))
}

/// A box with rounded corners behind the whole text.
fn fill_box(canvas: &mut tiny_skia::Pixmap, width: f32, height: f32, round: f32, ink: Ink) {
    let [r, g, b] = ink.rgb();
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(r, g, b, u8::MAX);
    paint.anti_alias = true;
    let Some(inner) = tiny_skia::Rect::from_ltrb(round, round, width - round, height - round)
    else {
        return;
    };
    let identity = tiny_skia::Transform::identity();
    canvas.fill_rect(inner, &paint, identity, None);
    // A line with round joins around the inner box gives the corners.
    let stroke = tiny_skia::Stroke {
        width: round * 2.0,
        line_join: tiny_skia::LineJoin::Round,
        ..Default::default()
    };
    let path = tiny_skia::PathBuilder::from_rect(inner);
    canvas.stroke_path(&path, &paint, &stroke, identity, None);
}

/// Lays one premultiplied pixel over the canvas, where it is inside it.
fn lay(canvas: &mut tiny_skia::Pixmap, x: i64, y: i64, over: [u8; 4]) {
    let (width, height) = (i64::from(canvas.width()), i64::from(canvas.height()));
    if over[3] == 0 || x < 0 || y < 0 || x >= width || y >= height {
        return;
    }
    let at = ((y * width + x) * 4) as usize;
    let left = 255 - u32::from(over[3]);
    for (under, over) in canvas.data_mut()[at..at + 4].iter_mut().zip(over) {
        *under = (u32::from(over) + (u32::from(*under) * left + 127) / 255).min(255) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(text: &str, background: bool) -> Option<Placed> {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut placed = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let lettering = Lettering {
                text: text.to_owned(),
                ink: Ink::Red,
                background,
                tall: 60.0,
            };
            placed = place(ui.ctx(), lettering, [0.0, 0.0], 0.0);
        });
        output.textures_delta.clear();
        placed
    }

    /// How many pixels are this exact opaque colour.
    fn count(placed: &Placed, [r, g, b]: [u8; 3]) -> usize {
        let pixels = placed.picture.rgba.as_chunks::<4>().0;
        pixels
            .iter()
            .filter(|pixel| **pixel == [r, g, b, 255])
            .count()
    }

    #[test]
    fn text_is_drawn_in_its_ink_and_reads_on_a_background() {
        let plain = placed("Hello", false).unwrap();
        assert!(count(&plain, Ink::Red.rgb()) > 200);
        assert_eq!(plain.picture.rgba[3], 0, "nothing behind it");
        let boxed = placed("Hello", true).unwrap();
        assert!(count(&boxed, Ink::White.rgb()) > 200, "the letters");
        assert!(count(&boxed, Ink::Red.rgb()) > 1000, "the box");
    }

    #[test]
    fn a_second_line_makes_it_taller_and_blank_text_is_nothing() {
        let one = placed("Hello", false).unwrap();
        let two = placed("Hello\nthere", false).unwrap();
        assert!(two.size[1] > one.size[1] * 1.5);
        assert!(placed(" \n ", false).is_none());
    }

    /// A long line or many lines are drawn smaller, not on a canvas of any
    /// size, and still take the room their size asks for.
    #[test]
    fn long_text_is_drawn_within_bounds() {
        let short = placed("mm", false).unwrap();
        for text in ["m".repeat(2000), "m\n".repeat(2000)] {
            let long = placed(&text, false).unwrap();
            let (width, height) = (long.picture.width, long.picture.height);
            assert!(
                width as f32 * height as f32 <= 4_000_000.0,
                "{width}x{height}"
            );
            assert!(long.size[0].max(long.size[1]) > short.size[0] * 100.0);
        }
    }

    /// A code point kept for emoji that no font draws yet still shows.
    #[test]
    fn an_emoji_without_a_picture_is_not_lost() {
        let unknown = "\u{1FAFF}";
        assert!(crate::emoji::render(unknown, 16).is_none());
        let placed = placed(unknown, false).unwrap();
        assert!(count(&placed, Ink::Red.rgb()) > 20);
    }

    #[test]
    fn emoji_keep_their_colours() {
        let smile = placed("\u{1F600}", false).unwrap();
        let yellow = smile.picture.rgba.as_chunks::<4>().0.iter();
        let yellow = yellow.filter(|[r, g, b, _]| *r > 200 && *g > 150 && *b < 120);
        assert!(yellow.count() > 200);
    }
}
