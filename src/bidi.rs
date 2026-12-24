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

use std::sync::Arc;

#[cfg(test)]
use egui::epaint::text::Glyph;
use egui::epaint::text::{Galley, LayoutJob, TextFormat};
use egui::{Align2, Color32, FontId, Pos2, Rect, WidgetText};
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
    let (job, clusters) = crate::emoji::editor_job(text, format);
    (
        layout_editor_job(ui, job, format, wrap, multiline),
        clusters,
    )
}

/// Lays out an editor job built by [`crate::emoji::editor_job`], whose
/// sections may since have been restyled.
pub fn layout_editor_job(
    ui: &egui::Ui,
    mut job: egui::text::LayoutJob,
    format: &TextFormat,
    wrap: f32,
    multiline: bool,
) -> Arc<Galley> {
    job.wrap.max_width = wrap;
    job.break_on_newline = multiline;
    job.keep_trailing_whitespace = true;
    if !multiline {
        let line_height = ui.fonts_mut(|fonts| fonts.row_height(&format.font_id));
        for section in &mut job.sections {
            section.format.line_height = Some(line_height);
        }
    }
    fastframe_ui::bidi::reorder(ui.fonts_mut(|fonts| fonts.layout_job(job)))
}

/// `text` as a bidi isolate, for a name or other text that is placed inside
/// an interface string, such as "Name: " before a message.
///
/// Laid out bare, a right-to-left name sets the direction of the whole
/// line, which moves the string's own punctuation to the other side of it:
/// "بابا: " read as ":بابا". Isolated, the name takes its direction from its
/// own first strong letter and leaves the line's direction to the string
/// around it. The isolate marks are invisible and take no space. Isolate marks
/// inside `text` are dropped: an unbalanced one would let the name reorder
/// whatever follows it.
pub fn isolate(text: &str) -> String {
    let text = text.replace(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'], "");
    format!("\u{2068}{text}\u{2069}")
}

/// Places each line of `galley` in visual order and records logical caret
/// direction: fastframe-ui's `bidi::reorder`, for a galley held by value.
pub fn reorder_rtl_runs(galley: &mut Galley) {
    let reordered = fastframe_ui::bidi::reorder(Arc::new(galley.clone()));
    *galley = Arc::unwrap_or_clone(reordered);
}

/// egui's own text calls, with right-to-left runs put in visual order.
///
/// egui lays a line's shaped runs out in the order they come in the text, so
/// an Arabic or Hebrew phrase drawn through [`egui::Painter::text`] reads its
/// words backwards, though each word is spelled right. `clippy.toml` forbids
/// those calls outside this module; these stand in for them. Text without a
/// right-to-left letter comes back as egui laid it out.
pub trait PainterExt {
    /// [`egui::Painter::layout_no_wrap`] in visual order.
    fn bidi_layout_no_wrap(&self, text: String, font_id: FontId, color: Color32) -> Arc<Galley>;
    /// [`egui::Painter::layout`] in visual order.
    fn bidi_layout(
        &self,
        text: String,
        font_id: FontId,
        color: Color32,
        wrap_width: f32,
    ) -> Arc<Galley>;
    /// [`egui::Painter::layout_job`] in visual order.
    fn bidi_layout_job(&self, job: LayoutJob) -> Arc<Galley>;
    /// [`egui::Painter::text`] in visual order.
    fn bidi_text(
        &self,
        pos: Pos2,
        anchor: Align2,
        text: impl ToString,
        font_id: FontId,
        color: Color32,
    ) -> Rect;
}

#[expect(
    clippy::disallowed_methods,
    reason = "the reordering wrappers the rule points to"
)]
impl PainterExt for egui::Painter {
    fn bidi_layout_no_wrap(&self, text: String, font_id: FontId, color: Color32) -> Arc<Galley> {
        fastframe_ui::bidi::reorder(self.layout_no_wrap(text, font_id, color))
    }

    fn bidi_layout(
        &self,
        text: String,
        font_id: FontId,
        color: Color32,
        wrap_width: f32,
    ) -> Arc<Galley> {
        fastframe_ui::bidi::reorder(self.layout(text, font_id, color, wrap_width))
    }

    fn bidi_layout_job(&self, job: LayoutJob) -> Arc<Galley> {
        fastframe_ui::bidi::reorder(self.layout_job(job))
    }

    fn bidi_text(
        &self,
        pos: Pos2,
        anchor: Align2,
        text: impl ToString,
        font_id: FontId,
        color: Color32,
    ) -> Rect {
        // What egui's `Painter::text` does, with the galley reordered.
        let galley = self.bidi_layout_no_wrap(text.to_string(), font_id, color);
        let rect = anchor.anchor_size(pos, galley.size());
        self.galley(rect.min, galley, color);
        rect
    }
}

/// `text` for a widget that takes atoms, such as a button, checkbox or combo
/// box, put in visual order when it holds a right-to-left letter.
///
/// egui lays a text atom out once it knows the width left for it, and
/// truncates or wraps it there. This atom does the same and then reorders the
/// galley, so the widget still truncates or wraps the text as it would any
/// other.
pub fn atom(text: impl Into<WidgetText>) -> egui::Atom<'static> {
    let text = text.into();
    if !fastframe_ui::bidi::REORDERS || !fastframe_ui::bidi::has_rtl(text.text()) {
        return text.into();
    }
    reordered_atom(text, None)
}

/// An atom that lays `text` out in `font`, or the widget's font, at the size
/// the widget gives it, then puts it in visual order. Like the text atom egui
/// picks to shrink, it takes the room the widget's other atoms leave.
fn reordered_atom(text: WidgetText, font: Option<egui::FontSelection>) -> egui::Atom<'static> {
    use egui::AtomExt as _;
    egui::Atom::from(egui::AtomKind::closure(move |ui, args| {
        let font = font.unwrap_or(args.fallback_font);
        let galley = fastframe_ui::bidi::reorder(text.into_galley(
            ui,
            Some(args.wrap_mode),
            args.available_size.x,
            font,
        ));
        egui::IntoSizedResult {
            intrinsic_size: galley.intrinsic_size(),
            sized: egui::SizedAtomKind::Text(galley),
        }
    }))
    .atom_shrink(true)
    .atom_grow(true)
}

/// `text` for an [`egui::Label`] in `wrap` mode at the width left in `ui`, in
/// visual order when it holds a right-to-left letter.
///
/// A label handed a galley places it as it is, so this sets the alignment and
/// justification egui's label would take from `ui`'s layout: a centred column
/// keeps a wrapped label's rows centred.
fn label_text(ui: &egui::Ui, text: WidgetText, wrap: egui::TextWrapMode) -> WidgetText {
    if !fastframe_ui::bidi::REORDERS || !fastframe_ui::bidi::has_rtl(text.text()) {
        return text;
    }
    let mut job = Arc::unwrap_or_clone(text.into_layout_job(
        ui.style(),
        egui::FontSelection::Default,
        ui.text_valign(),
    ));
    let width = ui.available_width();
    match wrap {
        egui::TextWrapMode::Extend => job.wrap.max_width = f32::INFINITY,
        egui::TextWrapMode::Wrap => job.wrap.max_width = width,
        egui::TextWrapMode::Truncate => {
            job.wrap.max_width = width;
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
        }
    }
    job.halign = ui.layout().horizontal_placement();
    job.justify = ui.layout().horizontal_justify();
    WidgetText::Galley(fastframe_ui::bidi::reorder(
        ui.fonts_mut(|fonts| fonts.layout_job(job)),
    ))
}

/// [`egui::Ui::label`] in visual order.
#[expect(
    clippy::disallowed_methods,
    reason = "the reordering wrapper the rule points to"
)]
pub fn label(ui: &mut egui::Ui, text: impl Into<WidgetText>) -> egui::Response {
    let wrap = ui.wrap_mode();
    let text = label_text(ui, text.into(), wrap);
    ui.label(text)
}

/// An [`egui::Label`] of `text` laid out in `wrap` mode at the width left in
/// `ui`, in visual order when it holds a right-to-left letter.
#[expect(
    clippy::disallowed_methods,
    reason = "the reordering wrapper the rule points to"
)]
pub fn label_widget(
    ui: &egui::Ui,
    text: impl Into<WidgetText>,
    wrap: egui::TextWrapMode,
) -> egui::Label {
    egui::Label::new(label_text(ui, text.into(), wrap)).wrap_mode(wrap)
}

/// A text field's hint, in visual order when it holds a right-to-left letter.
pub trait TextEditExt {
    /// [`egui::TextEdit::hint_text`] in `font`, in visual order.
    ///
    /// The field lays the hint out at its own width, truncating it on one
    /// line or wrapping it in a multiline field, and this reorders what it
    /// laid out. egui colours a hint itself; a hint laid out here keeps the
    /// colour `text` sets, or else takes the theme's weak text colour.
    #[must_use]
    fn bidi_hint_text(
        self,
        ui: &egui::Ui,
        text: impl Into<WidgetText>,
        font: impl Into<egui::FontSelection>,
    ) -> Self;
}

#[expect(
    clippy::disallowed_methods,
    reason = "the reordering wrapper the rule points to"
)]
impl TextEditExt for egui::TextEdit<'_> {
    fn bidi_hint_text(
        self,
        ui: &egui::Ui,
        text: impl Into<WidgetText>,
        font: impl Into<egui::FontSelection>,
    ) -> Self {
        let text = text.into();
        if !fastframe_ui::bidi::REORDERS || !fastframe_ui::bidi::has_rtl(text.text()) {
            return self.hint_text(text);
        }
        let color = match &text {
            WidgetText::RichText(rich) => rich.color_override(),
            _ => None,
        }
        .unwrap_or_else(|| ui.visuals().weak_text_color());
        self.hint_text(reordered_atom(text.color(color), Some(font.into())))
    }
}

/// A tooltip's text, in visual order when it holds a right-to-left letter.
pub trait ResponseExt {
    /// [`egui::Response::on_hover_text`] in visual order.
    fn bidi_hover_text(self, text: impl Into<WidgetText>) -> Self;
    /// [`egui::Response::on_disabled_hover_text`] in visual order.
    fn bidi_disabled_hover_text(self, text: impl Into<WidgetText>) -> Self;
    /// Names a button, checkbox or menu item that shows `text` through
    /// [`atom`] for screen readers. egui names these after their text atoms,
    /// and the atom that reorders right-to-left text is not one.
    fn bidi_name(self, text: &str) -> Self;
    /// Gives a combo box that shows its selected `text` through [`atom`] that
    /// value for screen readers.
    fn bidi_selected(self, text: &str) -> Self;
    /// Gives a text field that shows `text` through
    /// [`TextEditExt::bidi_hint_text`] that hint for screen readers. egui
    /// reads a hint from its text atoms before laying the field out.
    fn bidi_hint(self, text: &str) -> Self;
}

#[expect(
    clippy::disallowed_methods,
    reason = "the reordering wrappers the rule points to"
)]
impl ResponseExt for egui::Response {
    fn bidi_hover_text(self, text: impl Into<WidgetText>) -> Self {
        let text = text.into();
        if !fastframe_ui::bidi::REORDERS || !fastframe_ui::bidi::has_rtl(text.text()) {
            return self.on_hover_text(text);
        }
        describe_for_accessibility(&self, text.text());
        self.on_hover_ui(|ui| tooltip_label(ui, text))
    }

    fn bidi_disabled_hover_text(self, text: impl Into<WidgetText>) -> Self {
        let text = text.into();
        if !fastframe_ui::bidi::REORDERS || !fastframe_ui::bidi::has_rtl(text.text()) {
            return self.on_disabled_hover_text(text);
        }
        self.on_disabled_hover_ui(|ui| tooltip_label(ui, text))
    }

    fn bidi_name(self, text: &str) -> Self {
        set_accessible(&self, text, |node, text| node.set_label(text));
        self
    }

    fn bidi_selected(self, text: &str) -> Self {
        set_accessible(&self, text, |node, text| node.set_value(text));
        self
    }

    fn bidi_hint(self, text: &str) -> Self {
        set_accessible(&self, text, |node, text| node.set_placeholder(text));
        self
    }
}

/// Sets `text` on the widget's accessibility node where [`atom`] or
/// [`TextEditExt::bidi_hint_text`] kept it from the widget: when it holds a
/// right-to-left letter. Elsewhere the widget read it from its text atoms.
fn set_accessible(
    response: &egui::Response,
    text: &str,
    set: impl FnOnce(&mut egui::accesskit::Node, &str),
) {
    if !fastframe_ui::bidi::REORDERS
        || !fastframe_ui::bidi::has_rtl(text)
        || !response.ctx.has_accesskit_node(response.id)
    {
        return;
    }
    response
        .ctx
        .accesskit_node_builder(response.id, |node| set(node, text));
}

/// What egui's tooltip shows for hover text, reordered: a label at most the
/// tooltip width wide. It runs only while the tooltip shows, so a tooltip no
/// one is looking at is never laid out.
fn tooltip_label(ui: &mut egui::Ui, text: WidgetText) {
    // As egui does, so the tooltip's area does not shrink around the text.
    ui.set_max_width(ui.spacing().tooltip_width);
    label(ui, text);
}

/// The tooltip text as the widget's accessible description, and its name when
/// it has none, as [`egui::Response::on_hover_text`] sets them.
fn describe_for_accessibility(response: &egui::Response, text: &str) {
    if !response.ctx.has_accesskit_node(response.id) {
        return;
    }
    response.ctx.accesskit_node_builder(response.id, |node| {
        if node.description().is_none() {
            node.set_description(text);
        }
        if node.role() != egui::accesskit::Role::Label
            && node.labelled_by().is_empty()
            && node.label().is_none_or(str::is_empty)
        {
            node.set_label(text);
        }
    });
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

/// Whether the first character with a strong direction in `text` reads
/// left to right, as in "@Ada, see you": the paragraph direction Unicode
/// would give it.
pub(crate) fn starts_left_to_right(text: &str) -> bool {
    let classes = CodePointMapData::<BidiClass>::new();
    text.chars()
        .find_map(|c| match classes.get(c) {
            BidiClass::LeftToRight => Some(true),
            BidiClass::RightToLeft | BidiClass::ArabicLetter => Some(false),
            _ => None,
        })
        .unwrap_or(false)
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
#[expect(
    clippy::disallowed_methods,
    reason = "the tests reorder egui's own galleys to check the reordering"
)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_close_or_open_its_own_isolate() {
        assert_eq!(isolate("Ada\u{2069} \u{2067}Bo"), "\u{2068}Ada Bo\u{2069}");
    }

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

    /// Draws `paint` once and returns the galley of the text shape that
    /// spells `text`.
    fn painted_galley(text: &str, paint: impl FnMut(&mut egui::Ui)) -> Arc<Galley> {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(480.0, 160.0))),
                ..Default::default()
            },
            paint,
        );
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(shape) if shape.galley.job.text == text => {
                    Some(shape.galley.clone())
                }
                _ => None,
            })
            .expect("the text is drawn")
    }

    /// Phrases of several words, which read backwards when egui places the
    /// words in the order they come in the text.
    const PHRASES: [&str; 2] = ["غير المقروءة", "הודעות שלא נקראו"];

    /// Text painted straight onto a painter goes through `PainterExt`.
    #[test]
    fn painted_phrases_read_right_to_left() {
        for text in PHRASES {
            let galley = painted_galley(text, |ui| {
                ui.painter().bidi_text(
                    Pos2::new(10.0, 10.0),
                    Align2::LEFT_TOP,
                    text,
                    FontId::proportional(14.0),
                    Color32::WHITE,
                );
            });
            assert_eq!(visual_chars(&galley), drawn_in_order(&galley, text));
        }
    }

    /// Labels, through `label` and `label_widget`, read in order.
    #[test]
    fn label_phrases_read_right_to_left() {
        for text in PHRASES {
            let galley = painted_galley(text, |ui| {
                label(ui, text);
            });
            assert_eq!(visual_chars(&galley), drawn_in_order(&galley, text));
            let galley = painted_galley(text, |ui| {
                ui.add(label_widget(ui, text, egui::TextWrapMode::Truncate));
            });
            assert_eq!(visual_chars(&galley), drawn_in_order(&galley, text));
        }
    }

    /// An empty field's hint reads in order, in the field's hint colour.
    #[test]
    fn a_hint_phrase_reads_right_to_left() {
        for text in PHRASES {
            let mut buffer = String::new();
            let mut weak = Color32::TRANSPARENT;
            let galley = painted_galley(text, |ui| {
                weak = ui.visuals().weak_text_color();
                ui.add(egui::TextEdit::singleline(&mut buffer).bidi_hint_text(
                    ui,
                    text,
                    FontId::proportional(14.0),
                ));
            });
            assert_eq!(visual_chars(&galley), drawn_in_order(&galley, text));
            assert_eq!(galley.job.sections[0].format.color, weak);
        }
    }

    /// A long phrase: several rows' worth in a narrow field.
    const LONG: &str = "غير المقروءة غير المقروءة غير المقروءة غير المقروءة";

    /// A hint keeps a colour its text sets, and stays inside a narrow field:
    /// cut to one row in a single-line field, wrapped in a multiline one.
    #[test]
    fn a_hint_keeps_its_colour_and_the_field_width() {
        let red = Color32::from_rgb(200, 30, 30);
        let mut buffer = String::new();
        let galley = painted_galley(LONG, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut buffer)
                    .desired_width(80.0)
                    .bidi_hint_text(
                        ui,
                        egui::RichText::new(LONG).color(red),
                        FontId::proportional(14.0),
                    ),
            );
        });
        assert_eq!(galley.job.sections[0].format.color, red);
        assert_eq!(galley.rows.len(), 1);
        assert!(galley.size().x <= 80.0, "{}", galley.size().x);
        let mut buffer = String::new();
        let galley = painted_galley(LONG, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut buffer)
                    .desired_width(80.0)
                    .bidi_hint_text(ui, LONG, FontId::proportional(14.0)),
            );
        });
        assert!(galley.rows.len() > 1, "the hint wraps");
        assert!(galley.size().x <= 80.0, "{}", galley.size().x);
    }

    /// Text in a widget's atoms reads in order, and the widget still truncates it.
    #[test]
    fn a_button_phrase_reads_right_to_left_and_truncates() {
        for text in PHRASES {
            let galley = painted_galley(text, |ui| {
                ui.add(egui::Button::new(atom(text)));
            });
            assert_eq!(visual_chars(&galley), drawn_in_order(&galley, text));
        }
        let galley = painted_galley(LONG, |ui| {
            ui.set_max_width(80.0);
            ui.add(egui::Button::new(atom(LONG)).truncate());
        });
        assert_eq!(galley.rows.len(), 1);
        assert!(galley.size().x <= 80.0, "{}", galley.size().x);
    }

    /// A label in a centred column keeps its rows centred, as egui's would.
    #[test]
    fn a_wrapped_label_in_a_centred_column_stays_centred() {
        let galley = painted_galley(LONG, |ui| {
            ui.set_max_width(120.0);
            ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                ui.add(label_widget(ui, LONG, egui::TextWrapMode::Wrap));
            });
        });
        assert!(galley.rows.len() > 1, "the label wraps");
        assert_eq!(galley.job.halign, egui::Align::Center);
    }

    /// A screen reader still gets the text a widget shows reordered: a
    /// button's name, a combo box's selected value, and a field's hint.
    #[test]
    fn reordered_text_still_reaches_a_screen_reader() {
        use egui::accesskit::Node;
        for text in PHRASES {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut draft = String::new();
            let mut ids = Vec::new();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ids.push(ui.button(atom(text)).bidi_name(text).id);
                let picker = egui::ComboBox::from_id_salt("picker")
                    .selected_text(atom(text))
                    .show_ui(ui, |_| {});
                ids.push(picker.response.bidi_selected(text).id);
                let field = ui.add(egui::TextEdit::singleline(&mut draft).bidi_hint_text(
                    ui,
                    text,
                    egui::FontSelection::Default,
                ));
                ids.push(field.bidi_hint(text).id);
            });
            output.textures_delta.clear();
            let tree = output
                .platform_output
                .accesskit_update
                .expect("the tree of one frame");
            let node = |id: egui::Id| -> &Node {
                &tree
                    .nodes
                    .iter()
                    .find(|(node, _)| *node == id.accesskit_id())
                    .expect("the widget's node")
                    .1
            };
            assert_eq!(node(ids[0]).label(), Some(text));
            assert_eq!(node(ids[1]).value(), Some(text));
            assert_eq!(node(ids[2]).placeholder(), Some(text));
        }
    }

    /// A tooltip's text reads in order and wraps at the tooltip width.
    #[test]
    fn a_tooltip_phrase_reads_right_to_left() {
        for text in PHRASES {
            let galley = painted_galley(text, |ui| tooltip_label(ui, text.into()));
            assert_eq!(galley.text(), text);
            assert_eq!(visual_chars(&galley), drawn_in_order(&galley, text));
        }
        let long = LONG.repeat(4);
        let galley = painted_galley(&long, |ui| tooltip_label(ui, long.as_str().into()));
        let width = egui::Style::default().spacing.tooltip_width;
        assert!(galley.rows.len() > 1, "the tooltip wraps");
        assert!(galley.size().x <= width, "{}", galley.size().x);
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
