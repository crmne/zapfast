//! Shared avatars, fields, menus, and badges.

use std::path::{Path, PathBuf};

use egui::{
    Align, Color32, CornerRadius, Layout, Rect, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2,
};

use fastframe_ui::MessageStatus;
use fastframe_ui::paint::{self, fill_outline};

use crate::bidi;
use crate::bidi::{PainterExt as _, ResponseExt as _, TextEditExt as _};
use crate::emoji;
use crate::model::Delivery;
use crate::theme::{self, Icon, Palette};

/// Laid-out text and its color emoji placements.
pub struct Line {
    pub galley: std::sync::Arc<egui::Galley>,
    placements: Vec<String>,
    accessible_text: String,
    elided: bool,
}

impl Line {
    pub fn size(&self) -> Vec2 {
        self.galley.size()
    }

    pub fn is_elided(&self) -> bool {
        self.elided
    }

    pub fn with_accessible_text(mut self, text: impl Into<String>) -> Self {
        self.accessible_text = text.into();
        self
    }

    pub fn paint(&self, ui: &Ui, pos: egui::Pos2, fallback: Color32) {
        // Hit, and found by a screen reader, where a mirrored row shows it;
        // the paint below keeps `pos`, which the row's flip moves there.
        let response = ui.interact(
            super::mirror::place(ui, Rect::from_min_size(pos, self.size())),
            ui.scope_id()
                .with(("painted-text", pos.x.to_bits(), pos.y.to_bits())),
            Sense::hover(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &self.accessible_text)
        });
        // The emoji are painted over the line's glyphs, so a mirrored row
        // moves them with it.
        super::mirror::unit(ui, || {
            ui.painter().galley(pos, self.galley.clone(), fallback);
            emoji::paint(ui, &self.galley, pos, &self.placements);
        });
    }

    /// Takes the text's room in `ui`, placed as `ui`'s layout places a
    /// widget, and paints it there. Unlike [`Line::paint`] it takes a galley
    /// whose rows egui centred or right-aligned, which sit about its origin
    /// rather than to its right.
    pub fn show(&self, ui: &mut Ui, fallback: Color32) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(self.size(), Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &self.accessible_text)
        });
        if ui.is_rect_visible(rect) {
            let origin = rect.min - self.galley.rect.min.to_vec2();
            super::mirror::unit(ui, || {
                ui.painter().galley(origin, self.galley.clone(), fallback);
                emoji::paint(ui, &self.galley, origin, &self.placements);
            });
        }
        response
    }
}

/// Text wrapped at words within `width`, each row aligned by `halign`, with
/// colour emoji and right-to-left runs in reading order, as a message body
/// is laid out. For user text that is not a message, such as a status.
pub fn paragraph(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    halign: Align,
) -> Line {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    job.halign = halign;
    let mut placements = Vec::new();
    let format = egui::TextFormat::simple(font, color);
    emoji::append(ui, &mut job, &mut placements, text, &format);
    let galley = bidi::layout_job(ui, job);
    let elided = galley.elided;
    Line {
        galley,
        placements,
        accessible_text: text.to_owned(),
        elided,
    }
}

/// Lays out text within `width` and `max_rows`, with an ellipsis and color emoji.
pub fn line(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    max_rows: usize,
) -> Line {
    let single = text.lines().next().unwrap_or_default();
    if max_rows == 1 && single.chars().any(bidi::is_strong_rtl) {
        return rtl_line(ui, text, single, font, color, width);
    }
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    job.wrap.max_rows = max_rows;
    // Break anywhere for single-line ellipsis; wrap multi-line text at words.
    job.wrap.break_anywhere = max_rows == 1;
    job.wrap.overflow_character = Some('…');
    let mut placements = Vec::new();
    let format = egui::TextFormat::simple(font, color);
    emoji::append(
        ui,
        &mut job,
        &mut placements,
        if max_rows == 1 { single } else { text },
        &format,
    );
    let galley = bidi::layout_job(ui, job);
    let elided = galley.elided;
    Line {
        galley,
        placements,
        accessible_text: text.to_owned(),
        elided,
    }
}

/// One line of text holding right-to-left script, cut to `width` by its
/// logical end. egui cuts a line in the order it lays glyphs out, which for
/// Arabic and Hebrew is already the visual one, so its ellipsis replaced a
/// letter mid-line and the reordered line overflowed its width (#72). The
/// longest start of the text that fits beside an ellipsis is laid out
/// whole instead, so the ellipsis ends the text as a reader expects.
fn rtl_line(
    ui: &Ui,
    text: &str,
    single: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> Line {
    let format = egui::TextFormat::simple(font, color);
    let layout = |shown: &str| {
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        job.wrap.max_rows = 1;
        let mut placements = Vec::new();
        emoji::append(ui, &mut job, &mut placements, shown, &format);
        (bidi::layout_job(ui, job), placements)
    };
    let (mut galley, mut placements) = layout(single);
    let elided = galley.size().x > width;
    if elided {
        let ends: Vec<usize> = single
            .char_indices()
            .map(|(at, _)| at)
            .skip(1)
            .chain(std::iter::once(single.len()))
            .collect();
        // Longest prefix, in characters, that fits with the ellipsis.
        let (mut low, mut high) = (0, ends.len());
        let mut best = layout("…");
        while low < high {
            let middle = (low + high).div_ceil(2);
            let shown = format!("{}…", single[..ends[middle - 1]].trim_end());
            let candidate = layout(&shown);
            if candidate.0.size().x <= width {
                best = candidate;
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        (galley, placements) = best;
    }
    Line {
        galley,
        placements,
        accessible_text: text.to_owned(),
        elided,
    }
}

/// How long a [`scrolling_text`] rests at each end before it moves.
const SCROLL_REST: f64 = 3.0;
/// The average speed of a [`scrolling_text`] crossing, in points a second.
const SCROLL_SPEED: f64 = 40.0;
/// How wide the faded edge of a [`scrolling_text`] is where the text is cut.
const SCROLL_FADE: f32 = 24.0;

/// Where a line `overflow` points wider than its room is `elapsed` seconds
/// after it appeared: how far it has moved left, and how long until it next
/// needs repainting. It rests at its start, eases across to its end, rests
/// there, and eases back, over and over.
fn scroll_offset(elapsed: f64, overflow: f32) -> (f32, Option<std::time::Duration>) {
    if overflow <= 0.0 {
        return (0.0, None);
    }
    let travel = f64::from(overflow) / SCROLL_SPEED;
    let cycle = 2.0 * (SCROLL_REST + travel);
    let phase = elapsed.max(0.0) % cycle;
    let crossing = |at: f64| {
        let t = (at / travel).clamp(0.0, 1.0);
        // Smoothstep: starts and stops gently, as fast as SCROLL_SPEED on average.
        (t * t * (3.0 - 2.0 * t)) as f32 * overflow
    };
    let rest = |left: f64| Some(std::time::Duration::from_secs_f64(left));
    if phase < SCROLL_REST {
        (0.0, rest(SCROLL_REST - phase))
    } else if phase < SCROLL_REST + travel {
        (
            crossing(phase - SCROLL_REST),
            Some(std::time::Duration::ZERO),
        )
    } else if phase < 2.0 * SCROLL_REST + travel {
        (overflow, rest(2.0 * SCROLL_REST + travel - phase))
    } else {
        let back = phase - 2.0 * SCROLL_REST - travel;
        (overflow - crossing(back), Some(std::time::Duration::ZERO))
    }
}

/// One line of text with color emoji that never leaves the room it is
/// given. Text too wide for it scrolls from end to end, resting at each,
/// and fades into `background` wherever it is cut instead of ending in an
/// ellipsis. Right-to-left text starts at its right edge, where it begins.
pub fn scrolling_text(
    ui: &mut Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    background: Color32,
) -> egui::Response {
    let width = ui.available_width().max(1.0);
    let line = line(ui, text, font, color, f32::INFINITY, 1);
    let (rect, response) = ui.allocate_exact_size(
        vec2(line.size().x.min(width), line.size().y),
        Sense::hover(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
    let overflow = line.size().x - rect.width();
    // The clock starts when this text shows here, and again whenever it was
    // missing from the previous pass (the view closed, or the text changed).
    let id = response.id.with(text);
    let now = ui.input(|input| input.time);
    let pass = ui.ctx().cumulative_pass_nr();
    let since = ui.ctx().data_mut(|data| {
        let (since, seen) = data.get_temp_mut_or(id, (now, pass));
        if *seen + 1 < pass {
            *since = now;
        }
        *seen = pass;
        *since
    });
    let (travelled, repaint) = scroll_offset(now - since, overflow);
    // How much of the line is hidden past the left edge.
    let offset = if bidi::base_rtl(text.lines().next().unwrap_or_default()) {
        overflow.max(0.0) - travelled
    } else {
        travelled
    };
    if let Some(after) = repaint {
        // Decorative: stepped while a screen reader is attached.
        crate::motion::request_frame_after(ui.ctx(), after);
    }
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let mut clipped = ui.new_child(UiBuilder::new().max_rect(rect));
    clipped.set_clip_rect(rect.intersect(ui.clip_rect()));
    let origin = pos2(rect.left() - offset, rect.top());
    clipped.painter().galley(origin, line.galley.clone(), color);
    emoji::paint(&clipped, &line.galley, origin, &line.placements);
    // Each edge fades in as the text starts to run past it.
    let fade = SCROLL_FADE.min(rect.width() / 3.0);
    let strength = |hidden: f32| (hidden / fade).clamp(0.0, 1.0);
    if offset > 0.0 {
        fade_left(
            &clipped,
            rect,
            fade,
            background.gamma_multiply(strength(offset)),
        );
    }
    if overflow - offset > 0.0 {
        fade_right(
            &clipped,
            rect,
            fade,
            background.gamma_multiply(strength(overflow - offset)),
        );
    }
    response
}

/// Allocates one truncated line with color emoji.
pub fn rich_text(ui: &mut Ui, text: &str, font: egui::FontId, color: Color32) -> egui::Response {
    let width = ui.available_width().max(1.0);
    let line = line(ui, text, font, color, width, 1);
    let (rect, response) = ui.allocate_exact_size(line.size(), Sense::hover());
    if ui.is_rect_visible(rect) {
        line.paint(ui, rect.min, color);
    }
    response
}

/// Selectable version of [`rich_text`].
pub fn selectable_rich_text(
    ui: &mut Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
) -> egui::Response {
    let width = ui.available_width().max(1.0);
    let line = line(ui, text, font, color, width, 1);
    let (rect, response) = ui.allocate_exact_size(line.size(), Sense::CLICK | Sense::DRAG);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
    // Register emoji placements so copied text restores the original sequences.
    if let Some(rows) = ui.ctx().data(|data| {
        data.get_temp::<std::sync::Arc<std::sync::Mutex<Vec<crate::transcript::Row>>>>(
            egui::Id::unique("copy-rows"),
        )
    }) {
        rows.lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(crate::transcript::Row {
                header: String::new(),
                body: line.galley.text().to_owned(),
                placements: line.placements.clone(),
                ..Default::default()
            });
    }
    if ui.is_rect_visible(rect) {
        egui::text_selection::LabelSelectionState::label_text_selection(
            ui,
            &response,
            rect.min,
            line.galley.clone(),
            color,
            egui::Stroke::NONE,
        );
        crate::emoji::paint(ui, &line.galley, rect.min, &line.placements);
    }
    response
}

/// An image for a local file, registered so egui's caches for it can be
/// released once it leaves the screen.
pub fn file_image(ui: &Ui, path: &Path) -> egui::Image<'static> {
    let uri = crate::util::image_uri(path);
    crate::image_cache::touch(ui.ctx(), &uri);
    egui::Image::new(uri)
}

/// An image for a local file loaded with custom texture options, registered
/// so egui's caches for it can be released once it leaves the screen without
/// marking it as resident under default texture options.
pub fn file_image_with_options(
    ui: &Ui,
    path: &Path,
    options: egui::TextureOptions,
) -> egui::Image<'static> {
    let uri = crate::util::image_uri(path);
    crate::image_cache::touch_with_options(ui.ctx(), &uri, options);
    egui::Image::new(uri).texture_options(options)
}

/// An image for a local file shown at no more than `size` points, decoded
/// only as large as that needs ([`crate::bounded_image::scaled_uri`]) and
/// registered like [`file_image`].
pub fn scaled_image(ui: &Ui, path: &Path, size: Vec2) -> egui::Image<'static> {
    let uri = crate::bounded_image::scaled_uri(path, size, ui.ctx().pixels_per_point());
    crate::image_cache::touch(ui.ctx(), &uri);
    egui::Image::new(uri)
}

/// The largest copy of `picture` already decoded at another size.
fn standin(ui: &Ui, picture: &Path, size: Vec2) -> Option<egui::Image<'static>> {
    let uri = crate::image_cache::resident_scaled(ui.ctx(), &crate::util::image_uri(picture))?;
    let image = egui::Image::new(uri.clone()).fit_to_exact_size(size);
    let ready = matches!(
        image.load_for_size(ui.ctx(), size),
        Ok(egui::load::TexturePoll::Ready { .. })
    );
    ready.then(|| {
        crate::image_cache::touch(ui.ctx(), &uri);
        image
    })
}

/// Which of a chat's two pictures to draw at `size` points: the large one, or
/// the small one while the large one is still being decoded. They are separate
/// files, so without this the initials flash between the two.
pub fn ready_picture(
    ui: &Ui,
    size: f32,
    full: Option<PathBuf>,
    small: Option<PathBuf>,
) -> Option<PathBuf> {
    let (Some(large), Some(_)) = (&full, &small) else {
        return full.or(small);
    };
    let size = Vec2::splat(size);
    let pending = matches!(
        scaled_image(ui, large, size)
            .fit_to_exact_size(size)
            .load_for_size(ui.ctx(), size),
        Ok(egui::load::TexturePoll::Pending { .. })
    ) && standin(ui, large, size).is_none();
    if pending { small } else { full }
}

/// Round profile picture, or id-colored initials when no picture is available.
pub fn avatar(
    ui: &mut Ui,
    palette: &Palette,
    name: &str,
    id: &str,
    size: f32,
    picture: Option<&Path>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_avatar(ui, palette, rect, name, id, picture);
    }
    response
}

/// An avatar that acts as a button. It must be created clickable: first
/// creating it for hover and then calling `interact` registers the same id
/// twice, and the unfocusable first registration makes egui drop keyboard
/// focus from it on every frame.
pub fn clickable_avatar(
    ui: &mut Ui,
    palette: &Palette,
    name: &str,
    id: &str,
    size: f32,
    picture: Option<&Path>,
    label: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, size / 2.0);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    if ui.is_rect_visible(rect) {
        paint_avatar(ui, palette, rect, name, id, picture);
    }
    response
}

pub fn paint_avatar(
    ui: &Ui,
    palette: &Palette,
    rect: Rect,
    name: &str,
    id: &str,
    picture: Option<&Path>,
) {
    let size = rect.width();
    let mut painted = false;
    if let Some(picture) = picture {
        // Decoded at the size drawn: a profile picture is 640 pixels a
        // side, and the chat list shows dozens of them at a tenth of that.
        let image = scaled_image(ui, picture, Vec2::splat(size))
            .fit_to_exact_size(Vec2::splat(size))
            .corner_radius(size / 2.0);
        match image.load_for_size(ui.ctx(), Vec2::splat(size)) {
            Ok(egui::load::TexturePoll::Ready { .. }) => {
                image.paint_at(ui, rect);
                painted = true;
            }
            // Keep a copy decoded at another size on screen until then.
            Ok(egui::load::TexturePoll::Pending { .. }) => {
                if let Some(image) = standin(ui, picture, Vec2::splat(size)) {
                    image.corner_radius(size / 2.0).paint_at(ui, rect);
                    painted = true;
                }
            }
            // The file may be gone from the cache folder: wake once the app
            // next checks pictures against the disk, so it fetches it again.
            // A file that is there but unreadable has nothing to wait for.
            Err(_) if !picture.is_file() => {
                ui.ctx().request_repaint_after(crate::app::PICTURE_CHECK);
            }
            Err(_) => {}
        }
    }
    if !painted {
        let fill = palette.avatar(crate::util::hue(id));
        ui.painter().circle_filled(rect.center(), size / 2.0, fill);
        match placeholder(name, id) {
            Placeholder::Icon(icon) => {
                theme::paint_icon(ui, icon, rect, size * 0.5, Color32::WHITE);
            }
            Placeholder::Initials(initials) => {
                ui.painter().bidi_text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    initials,
                    theme::semibold(size * 0.38),
                    Color32::WHITE,
                );
            }
        }
    }
}

/// What an avatar without a picture shows on its coloured circle.
#[derive(Debug, PartialEq)]
enum Placeholder {
    Icon(Icon),
    Initials(String),
}

/// A group gets the people icon. A person known only by their number gets
/// the person icon: a number's first and last digits would read as a country
/// code they are not (#1209). Everyone else gets their initials.
fn placeholder(name: &str, id: &str) -> Placeholder {
    if crate::model::ChatKind::from_id(id) == crate::model::ChatKind::Group {
        Placeholder::Icon(Icon::Users)
    } else if crate::model::is_number_only(name) {
        Placeholder::Icon(Icon::User)
    } else {
        Placeholder::Initials(crate::util::initials(name))
    }
}

pub fn paint_disappearing_badge(ui: &Ui, palette: &Palette, avatar: Rect) {
    let size = (avatar.width() * 0.38).clamp(14.0, 18.0);
    let rect = Rect::from_center_size(
        pos2(avatar.right() - size * 0.15, avatar.bottom() - size * 0.15),
        Vec2::splat(size),
    );
    ui.painter()
        .circle_filled(rect.center(), size * 0.58, palette.surface);
    theme::paint_icon(ui, Icon::Timer, rect, size, palette.accent);
}

/// Outgoing-message status ticks.
pub fn ticks(ui: &Ui, palette: &Palette, rect: Rect, status: Delivery) {
    ticks_in(ui, palette, rect, status, palette.secondary);
}

/// Status ticks with `plain` for the states that are not read or failed,
/// for ticks drawn over a picture.
pub fn ticks_in(ui: &Ui, palette: &Palette, rect: Rect, status: Delivery, plain: Color32) {
    let Some(mark) = tick_status(status) else {
        return;
    };
    let color = match status {
        Delivery::Read | Delivery::Played => palette.read,
        Delivery::Failed => palette.danger,
        _ => plain,
    };
    let square = Rect::from_center_size(rect.center(), Vec2::splat(rect.height()));
    // Ticks are a mark, not a direction: a mirrored row moves them but keeps
    // them facing as they do on a phone.
    super::mirror::unit(ui, || {
        paint::message_status(ui.painter(), square, mark, color)
    });
}

/// The mark for a delivery state, if it has one: a clock while sending,
/// one tick when sent, two as tall as each other, as people know them from
/// their phone, when delivered, read or played, and an alert when sending
/// failed. Drawn as strokes, they stay crisp at fractional scales.
pub fn tick_status(status: Delivery) -> Option<MessageStatus> {
    Some(match status {
        Delivery::None => return None,
        Delivery::Pending => MessageStatus::Sending,
        Delivery::Sent => MessageStatus::Sent,
        Delivery::Delivered => MessageStatus::Delivered,
        Delivery::Read => MessageStatus::Read,
        Delivery::Played => MessageStatus::Played,
        Delivery::Failed => MessageStatus::Failed,
    })
}

/// A badge's count, capped at "99+".
fn badge_label(count: u32) -> String {
    if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

/// Chat-row unread badge, centred at `at`.
pub fn badge(ui: &Ui, palette: &Palette, at: egui::Pos2, count: u32, muted: bool) -> f32 {
    paint_badge(ui, palette, at, egui::Align::Center, count, muted)
}

/// Paints an unread badge with its middle or its right end at `at`.
fn paint_badge(
    ui: &Ui,
    palette: &Palette,
    at: egui::Pos2,
    align: egui::Align,
    count: u32,
    muted: bool,
) -> f32 {
    let galley = ui.painter().bidi_layout_no_wrap(
        badge_label(count),
        theme::semibold(11.0),
        palette.on_accent,
    );
    let width = (galley.size().x + 12.0).max(20.0);
    let rect = egui::Align2([align, egui::Align::Center]).anchor_size(at, vec2(width, 20.0));
    let fill = if muted { palette.dim } else { palette.accent };
    ui.painter().rect_filled(rect, 10.0, fill);
    let top = optical_top(&galley, rect.center().y, 11.0);
    ui.painter().galley(
        pos2(rect.center().x - galley.size().x / 2.0, top),
        galley,
        palette.on_accent,
    );
    width
}

/// Height of [`icon_badge`], without its ring.
pub const ICON_BADGE_HEIGHT: f32 = 14.0;
/// The ring around [`icon_badge`], in the colour behind it.
pub const ICON_BADGE_RING: f32 = 1.5;

/// A count on an icon's top-right corner, as a rail destination carries:
/// smaller than a chat row's badge, so most of the icon shows, and ringed in
/// `ring`, the colour behind it (no ring where that colour cannot be painted
/// twice). A wide count ("99+") moves left rather than past `max_right`.
/// Returns the badge's rectangle, room for the ring included.
pub fn icon_badge(
    ui: &Ui,
    palette: &Palette,
    icon: Rect,
    count: u32,
    ring: Option<Color32>,
    max_right: f32,
) -> Rect {
    let galley = ui.painter().bidi_layout_no_wrap(
        badge_label(count),
        theme::semibold(9.0),
        palette.on_accent,
    );
    let size = vec2(
        (galley.size().x + 8.0).max(ICON_BADGE_HEIGHT),
        ICON_BADGE_HEIGHT,
    );
    let mut center = pos2(icon.right(), icon.top() - 1.0);
    center.x = center.x.min(max_right - ICON_BADGE_RING - size.x / 2.0);
    let rect = Rect::from_center_size(center, size);
    let outer = rect.expand(ICON_BADGE_RING);
    let painter = ui.painter();
    if let Some(ring) = ring {
        painter.rect_filled(outer, outer.height() / 2.0, ring);
    }
    painter.rect_filled(rect, rect.height() / 2.0, palette.accent);
    let top = optical_top(&galley, rect.center().y, 9.0);
    painter.galley(
        pos2(rect.center().x - galley.size().x / 2.0, top),
        galley,
        palette.on_accent,
    );
    outer
}

/// "@" in the round of a count badge: an unread message mentions us.
pub fn mention_badge(ui: &Ui, palette: &Palette, at: egui::Pos2) -> f32 {
    let galley =
        ui.painter()
            .bidi_layout_no_wrap("@".to_owned(), theme::semibold(12.0), palette.on_accent);
    let rect = Rect::from_center_size(at, vec2(20.0, 20.0));
    ui.painter()
        .circle_filled(rect.center(), 10.0, palette.accent);
    ui.painter().galley(
        rect.center() - galley.size() / 2.0,
        galley,
        palette.on_accent,
    );
    20.0
}

/// Empty unread reminder: the same round as a count badge, with no digit.
pub fn unread_dot(ui: &Ui, palette: &Palette, at: egui::Pos2, muted: bool) -> f32 {
    let fill = if muted { palette.dim } else { palette.accent };
    ui.painter().circle_filled(at, 5.0, fill);
    10.0
}

/// The unread mark beside a chat: a numbered badge while messages are pending,
/// an empty dot for a chat marked unread by hand, nothing otherwise.
pub fn unread_indicator(
    ui: &Ui,
    palette: &Palette,
    at: egui::Pos2,
    count: u32,
    marked: bool,
    muted: bool,
) -> f32 {
    if count > 0 {
        badge(ui, palette, at, count, muted)
    } else if marked {
        unread_dot(ui, palette, at, muted)
    } else {
        0.0
    }
}

/// [`unread_indicator`] with its right end at `at`, however wide the count is.
pub fn unread_indicator_right(
    ui: &Ui,
    palette: &Palette,
    at: egui::Pos2,
    count: u32,
    marked: bool,
    muted: bool,
) -> f32 {
    if count > 0 {
        paint_badge(ui, palette, at, egui::Align::Max, count, muted)
    } else if marked {
        unread_dot(ui, palette, at - vec2(5.0, 0.0), muted)
    } else {
        0.0
    }
}

/// Moves the scroll area `id` to `offset` the next time it is shown, where
/// it takes [`take_scroll_offset`]. egui keeps the offset inside
/// `scroll_area::State` and sets it only through the area's builder.
pub fn scroll_offset_later(ctx: &egui::Context, id: egui::Id, offset: Vec2) {
    ctx.data_mut(|data| data.insert_temp(pending_offset_id(id), offset));
}

/// The offset [`scroll_offset_later`] asked the scroll area `id` to move to,
/// once.
pub fn take_scroll_offset(ctx: &egui::Context, id: egui::Id) -> Option<Vec2> {
    ctx.data_mut(|data| data.remove_temp::<Vec2>(pending_offset_id(id)))
}

fn pending_offset_id(id: egui::Id) -> egui::Id {
    id.with("pending-offset")
}

/// The height of a dialog's scrolling body: it grows with the content until
/// the whole dialog takes the window's height less a margin, up to a cap, and
/// then scrolls. Poll results set the measure; give the scroll area this as
/// both its maximum and its minimum scrolled height, so a modal does not
/// shrink it to the space below its first, smaller position.
pub fn dialog_scroll_height(ui: &Ui) -> f32 {
    // What the dialog has laid out above the scroll area: its title, and
    // anything else that stays in place.
    let above = (ui.cursor().top() - ui.min_rect().top()).max(0.0);
    (ui.ctx().content_rect().height() - 158.0 - above)
        .min(592.0 - above)
        .max(100.0)
}

/// Minimum width needed for menu labels.
pub fn menu_width(ui: &Ui, labels: &[&str], icons: bool) -> f32 {
    let widest = labels
        .iter()
        .map(|label| {
            ui.painter()
                .bidi_layout_no_wrap(label.to_string(), theme::regular(13.5), Color32::WHITE)
                .size()
                .x
        })
        .fold(0.0, f32::max);
    // Text padding, then `menu_frame`'s margin and its 1-point stroke on each
    // side: without the stroke the widest label lost its last letters.
    widest + if icons { 26.0 } else { 0.0 } + 20.0 + MENU_FRAME_EXTRA
}

/// What `menu_frame` adds to a menu's width: its 6-point margin and its
/// 1-point stroke, on each side.
const MENU_FRAME_EXTRA: f32 = 2.0 * (6.0 + 1.0);

/// The room a submenu leaves between itself and the window's edges.
const SUBMENU_WINDOW_GAP: f32 = 8.0;

/// The width of a submenu's rows: as wide as the widest of `items`, but
/// never wider than the window, where a long label (a custom sound's file
/// name) ends in an ellipsis instead of running off screen.
fn submenu_width(ui: &Ui, items: &[&str]) -> f32 {
    // `menu_width` counts `menu_frame`'s margin and stroke, and the submenu
    // brings its own frame around the rows.
    let fit = menu_width(ui, items, true) - MENU_FRAME_EXTRA;
    let room = ui.ctx().content_rect().width() - MENU_FRAME_EXTRA - 2.0 * SUBMENU_WINDOW_GAP;
    fit.min(room.max(0.0))
}

/// A context-menu entry that opens a submenu, drawn like the plain entries
/// beside it, with a chevron. The submenu is as wide as the widest of
/// `items`, its rows' labels: otherwise its rows take egui's whole
/// `menu_width` and leave a wide blank strip after their text.
pub fn submenu<R>(
    ui: &mut Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    items: &[&str],
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> Option<egui::InnerResponse<R>> {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click());
    theme::reveal_focus(&response);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    note_menu_row(ui, response.id, label);
    let open = egui::Popup::is_id_open(
        ui.ctx(),
        egui::containers::menu::SubMenu::id_from_widget_id(response.id),
    );
    let rtl = super::mirror::rtl(ui.ctx());
    super::mirror::mirrored(ui, rtl, |ui| {
        if !ui.is_rect_visible(rect) {
            return;
        }
        if response.hovered() || open {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), palette.surface_hover);
        }
        let icon_rect =
            Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), Vec2::splat(16.0));
        icon.image(palette.secondary, 16.0).paint_at(ui, icon_rect);
        let chevron = Rect::from_center_size(
            pos2(rect.right() - 16.0, rect.center().y),
            Vec2::splat(14.0),
        );
        super::mirror::icon(Icon::ChevronRight, rtl)
            .image(palette.secondary, 14.0)
            .paint_at(ui, chevron);
        let x = rect.left() + 36.0;
        let mut job = egui::text::LayoutJob::simple_singleline(
            label.to_string(),
            theme::regular(13.5),
            palette.text,
        );
        job.wrap = egui::text::TextWrapping {
            max_width: (chevron.left() - 6.0 - x).max(0.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        };
        let galley = crate::bidi::layout_job(ui, job);
        ui.painter().galley(
            pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            palette.text,
        );
    });
    let in_menu = ui
        .stack()
        .iter()
        .any(|stack| matches!(stack.kind(), Some(egui::UiKind::Menu | egui::UiKind::Popup)));
    if !in_menu {
        return None;
    }
    let width = submenu_width(ui, items);
    // egui opens a submenu to the right of its row wherever there is room.
    // Mirrored, it belongs to the left, where the chevron points: egui places
    // it by the response's `interact_rect` (and hovers by its `rect`), so that
    // one moves to where opening to the right lands left of the menu.
    let mut anchor = response.clone();
    if rtl {
        let frame = egui::Frame::menu(ui.style()).total_margin().sum().x;
        let gap = frame / 2.0 + egui::containers::menu::MenuConfig::find(ui).submenu_gap;
        let left = rect.left() - gap - (width + frame);
        if left >= ui.ctx().content_rect().left() {
            anchor.interact_rect = Rect::from_x_y_ranges(left - gap..=left - gap, rect.y_range());
        }
    }
    egui::containers::menu::SubMenu::new().show(ui, &anchor, |ui| {
        ui.set_width(width);
        add_contents(ui)
    })
}

pub fn menu_item(ui: &mut Ui, palette: &Palette, icon: Option<Icon>, label: &str) -> bool {
    menu_item_enabled(ui, palette, icon, label, true)
}

pub fn menu_item_enabled(
    ui: &mut Ui,
    palette: &Palette,
    icon: Option<Icon>,
    label: &str,
    enabled: bool,
) -> bool {
    // Drawn either way: a disabled item still shows, greyed out.
    let response = menu_item_response(ui, palette, icon, label, enabled);
    enabled && response.clicked()
}

/// A menu item as [`menu_item_enabled`] draws it, returning its response,
/// for a menu that needs the item's id (to focus it from the keyboard).
pub fn menu_item_response(
    ui: &mut Ui,
    palette: &Palette,
    icon: Option<Icon>,
    label: &str,
    enabled: bool,
) -> egui::Response {
    menu_item_named(ui, palette, icon, label, label, enabled)
}

/// A greyed row that says why at its end, in a word or two.
pub fn menu_item_off(ui: &mut Ui, palette: &Palette, icon: Icon, label: &str, reason: &str) {
    let accessible = format!("{label}, {reason}");
    let rect = menu_item_named(ui, palette, Some(icon), label, &accessible, false).rect;
    let rtl = super::mirror::rtl(ui.ctx());
    super::mirror::mirrored(ui, rtl, |ui| {
        let job = egui::text::LayoutJob::simple_singleline(
            reason.to_owned(),
            theme::regular(MENU_REASON_SIZE),
            palette.dim,
        );
        let galley = crate::bidi::layout_job(ui, job);
        let at = pos2(
            rect.right() - 10.0 - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(at, galley, palette.dim);
    });
}

/// Width a [`menu_item_off`] row needs.
pub fn menu_off_width(ui: &Ui, label: &str, reason: &str) -> f32 {
    let reason = ui.painter().bidi_layout_no_wrap(
        reason.to_owned(),
        theme::regular(MENU_REASON_SIZE),
        Color32::PLACEHOLDER,
    );
    menu_width(ui, &[label], true) + 16.0 + reason.size().x
}

/// Size of the reason at the end of a greyed menu row.
const MENU_REASON_SIZE: f32 = 12.0;

/// As [`menu_item_response`], with a screen reader name that differs from the
/// visible `label`, for a row whose unavailability needs explaining.
pub fn menu_item_named(
    ui: &mut Ui,
    palette: &Palette,
    icon: Option<Icon>,
    label: &str,
    accessible: &str,
    enabled: bool,
) -> egui::Response {
    menu_item_focusable(ui, palette, icon, label, accessible, enabled, enabled)
}

/// [`menu_item_named`] whose row can take focus even when disabled, for a
/// menu opened to read one: the screen reader then says it is unavailable,
/// and why, from its name.
pub fn menu_item_focusable(
    ui: &mut Ui,
    palette: &Palette,
    icon: Option<Icon>,
    label: &str,
    accessible: &str,
    enabled: bool,
    focusable: bool,
) -> egui::Response {
    let width = ui.available_width();
    // A disabled row still takes the click, so it does not reach a widget
    // under the menu; `Sense::CLICK` is not focusable, so Tab skips it.
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, 28.0),
        if focusable {
            Sense::click()
        } else {
            Sense::CLICK
        },
    );
    theme::reveal_focus(&response);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled && ui.is_enabled(), accessible)
    });
    if focusable {
        note_menu_row(ui, response.id, label);
    }
    let rtl = super::mirror::rtl(ui.ctx());
    super::mirror::mirrored(ui, rtl, |ui| {
        if !ui.is_rect_visible(rect) {
            return;
        }
        if response.hovered() && enabled {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), palette.surface_hover);
        }
        let color = if enabled { palette.text } else { palette.dim };
        let mut x = rect.left() + 10.0;
        if let Some(icon) = icon {
            let icon_rect =
                Rect::from_center_size(pos2(x + 8.0, rect.center().y), Vec2::splat(16.0));
            super::mirror::icon(icon, rtl)
                .image(
                    if enabled {
                        palette.secondary
                    } else {
                        palette.dim
                    },
                    16.0,
                )
                .paint_at(ui, icon_rect);
            x += 26.0;
        }
        let mut job = egui::text::LayoutJob::simple_singleline(
            label.to_string(),
            theme::regular(13.5),
            color,
        );
        job.wrap = egui::text::TextWrapping {
            max_width: (rect.right() - 10.0 - x).max(0.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        };
        let galley = crate::bidi::layout_job(ui, job);
        ui.painter().galley(
            pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
    });
    if enabled && response.clicked() {
        ui.close();
    }
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// A menu row that takes focus, as letter navigation knows it.
#[derive(Clone)]
struct MenuRow {
    layer: egui::LayerId,
    id: egui::Id,
    /// The letter its label starts with, folded as [`fold_letter`] folds.
    letter: Option<char>,
}

/// The rows that take focus in the menus drawn so far in this pass, in the
/// order they were drawn, which is the order Tab and the arrows walk them,
/// and those of the pass before.
#[derive(Clone, Default)]
struct MenuRows {
    pass: u64,
    rows: Vec<MenuRow>,
    before: (u64, Vec<MenuRow>),
}

fn menu_rows_id() -> egui::Id {
    egui::Id::unique("menu-rows")
}

/// Notes a menu row that takes focus, for [`menu_letters`].
fn note_menu_row(ui: &Ui, id: egui::Id, label: &str) {
    // A popup's first pass only measures it: nothing in it takes focus yet.
    if ui.is_sizing_pass() || !ui.is_enabled() {
        return;
    }
    let pass = ui.ctx().cumulative_pass_nr();
    let row = MenuRow {
        layer: ui.layer_id(),
        id,
        letter: first_letter(label),
    };
    ui.ctx().data_mut(|data| {
        let rows = data.get_temp_mut_or_default::<MenuRows>(menu_rows_id());
        if rows.pass != pass {
            rows.before = (rows.pass, std::mem::take(&mut rows.rows));
            rows.pass = pass;
        }
        rows.rows.push(row);
    });
}

/// The menu rows drawn in the pass before this one: the menus as they are
/// on screen while this pass reads its input.
fn last_menu_rows(ctx: &egui::Context) -> Vec<MenuRow> {
    let Some(before) = ctx.cumulative_pass_nr().checked_sub(1) else {
        return Vec::new();
    };
    ctx.data(|data| data.get_temp::<MenuRows>(menu_rows_id()))
        .map(|rows| {
            if rows.pass == before {
                rows.rows
            } else if rows.before.0 == before {
                rows.before.1
            } else {
                Vec::new()
            }
        })
        .unwrap_or_default()
}

/// The letter a label is found by: its first letter or digit, past any
/// emoji, quote, symbol or direction mark before it.
fn first_letter(label: &str) -> Option<char> {
    label
        .chars()
        .find(|letter| letter.is_alphanumeric())
        .map(fold_letter)
}

/// A letter as letter navigation compares it: in lower case, and an alef
/// with a hamza or madda as the plain alef, the key most layouts type it
/// with.
fn fold_letter(letter: char) -> char {
    match letter {
        '\u{623}' | '\u{625}' | '\u{622}' | '\u{671}' => '\u{627}',
        _ => letter.to_lowercase().next().unwrap_or(letter),
    }
}

/// Moves through the menu that has keyboard focus by letter, as a desktop
/// menu does: each typed character moves focus to the next row whose label
/// starts with it, from the focused row on, wrapping at the end, so the
/// same letter again goes on to the next such row. The row is not chosen:
/// Enter or Space chooses it. A row Tab and the arrows skip, such as a
/// disabled one, is skipped here too.
///
/// It reads what was typed, not which keys were pressed, so it follows any
/// keyboard layout, Arabic too. While a menu row has focus, what is typed
/// goes to no one else, nor do the keys that typed it, so a letter never
/// reaches a shortcut such as the message list's R or the message field.
/// Space, which presses the focused row, is left alone. Called first thing
/// in a frame, before anything else reads its keys.
pub fn menu_letters(ctx: &egui::Context) {
    if !egui::Popup::is_any_open(ctx) {
        return;
    }
    let Some(focused) = ctx.memory(|memory| memory.focused()) else {
        return;
    };
    let rows = last_menu_rows(ctx);
    let Some(layer) = rows
        .iter()
        .find(|row| row.id == focused)
        .map(|row| row.layer)
    else {
        return;
    };
    let typed = ctx.input_mut(take_typed);
    let rows: Vec<&MenuRow> = rows.iter().filter(|row| row.layer == layer).collect();
    let letters: Vec<Option<char>> = rows.iter().map(|row| row.letter).collect();
    let mut at = rows.iter().position(|row| row.id == focused);
    for letter in typed {
        if let Some(found) = next_with_letter(&letters, at, letter) {
            at = Some(found);
        }
    }
    if let Some(row) = at.and_then(|at| rows.get(at))
        && row.id != focused
    {
        ctx.memory_mut(|memory| memory.request_focus(row.id));
        // Moving by letter is keyboard navigation, as the arrows are.
        ctx.data_mut(|data| data.insert_temp(theme::keyboard_focus_id(), true));
    }
}

/// Takes this frame's typed text, apart from spaces, and with it the
/// presses that typed it: those of a key that types a character, with no
/// Ctrl, Command or Alt held.
fn take_typed(input: &mut egui::InputState) -> Vec<char> {
    let mut typed = Vec::new();
    input.events.retain(|event| match event {
        egui::Event::Text(text) if !text.trim().is_empty() => {
            typed.extend(text.chars().filter(|letter| !letter.is_whitespace()));
            false
        }
        _ => true,
    });
    if !typed.is_empty() {
        input.events.retain(|event| {
            !matches!(
                event,
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if types_a_character(*key)
                    && !(modifiers.ctrl || modifiers.command || modifiers.mac_cmd || modifiers.alt)
            )
        });
    }
    typed
}

/// Whether `key` stands for a character: a letter, a digit or a sign, not
/// an arrow, Space, Enter or a function key.
fn types_a_character(key: egui::Key) -> bool {
    use egui::Key;
    !matches!(
        key,
        Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp
    ) && key.symbol_or_name().chars().count() == 1
}

/// The index of the next of `letters` after `from` (from the start when
/// None) that is `typed`, wrapping; `from` itself when it is the only one.
/// None when no row starts with it.
fn next_with_letter(letters: &[Option<char>], from: Option<usize>, typed: char) -> Option<usize> {
    if !typed.is_alphanumeric() {
        return None;
    }
    let typed = fold_letter(typed);
    let start = from.map_or(0, |from| from + 1);
    (0..letters.len())
        .map(|step| (start + step) % letters.len())
        .find(|&index| letters[index] == Some(typed))
}

pub fn menu_separator(ui: &mut Ui, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().shrink(6.0),
        rect.center().y,
        Stroke::new(1.0, palette.outline),
    );
}

/// Shows `frame` raised like a message bubble: the same soft lift shadow
/// below it and the faint raised edge along its top, for surfaces that sit
/// on the chat (the composer, and the strips above it).
pub fn raised<R>(
    ui: &mut Ui,
    palette: &Palette,
    frame: egui::Frame,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let edge = palette.raised_edge(frame.fill);
    paint::raised(ui, frame.shadow(palette.bubble_shadow()), edge, add)
}

/// Shared popup-menu frame.
pub fn menu_frame(palette: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(egui::Margin::same(6))
        .shadow(palette.float_shadow())
}

pub fn empty_state(ui: &mut Ui, palette: &Palette, icon: Icon, title: &str, body: &str) {
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        theme::icon(ui, icon, 40.0, palette.dim);
        ui.add_space(8.0);
        theme::text(ui, title, theme::semibold(16.0), palette.text);
        ui.add_space(2.0);
        ui.add(
            crate::bidi::label_widget(
                ui,
                egui::RichText::new(body)
                    .font(theme::regular(13.5))
                    .color(palette.secondary),
                egui::TextWrapMode::Wrap,
            )
            .selectable(false),
        );
    });
}

/// Where the ink of `galley`'s first row centres, from its top: halfway
/// between its first glyph's top and its second's bottom. Laid out from "Hy",
/// that is the span from a capital's top to a descender's bottom, which reads
/// as centred whatever mix of letters a line holds. `None` when either glyph
/// has no ink.
pub fn ink_middle(galley: &egui::Galley) -> Option<f32> {
    let row = galley.rows.first()?;
    let [capital, descender] = [row.glyphs.first()?, row.glyphs.get(1)?];
    let top = capital.pos.y + capital.uv_rect.offset.y;
    let bottom = descender.pos.y + descender.uv_rect.offset.y + descender.uv_rect.size.y;
    (!capital.uv_rect.is_nothing() && !descender.uv_rect.is_nothing())
        .then(|| row.pos.y + (top + bottom) / 2.0)
}

/// A one-line text field with its text in the middle of its height. egui's
/// own style starts every field's text at the top, and a field is at least a
/// button tall. A field that aligns its text itself keeps `Align::Center`.
pub fn one_line(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text).align(egui::Align2::LEFT_CENTER)
}

/// Where a search field's text was laid out last frame, for layout tests.
pub fn search_galley_id(field: egui::Id) -> egui::Id {
    field.with("galley")
}

/// Search field with icon and clear button.
pub fn search_field(
    ui: &mut Ui,
    locale: crate::i18n::Locale,
    palette: &Palette,
    id: egui::Id,
    text: &mut String,
    hint: &str,
    width: f32,
) -> egui::Response {
    let height = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let has_focus = ui.memory(|memory| memory.has_focus(id));
    // Over a vibrant window's material, a tint that lets it show through.
    let fill = match (palette.vibrant(), has_focus) {
        (true, false) => palette.tint(theme::TINT_FIELD),
        (true, true) => palette.tint(theme::TINT_FIELD + theme::TINT_HOVER),
        (false, true) => palette.surface_hover,
        (false, false) => palette.surface,
    };
    ui.painter().rect_filled(rect, height / 2.0, fill);
    // Mirrored, the magnifier starts the field on the right and Clear ends it
    // on the left.
    let rtl = locale.rtl();
    let start_x = |inset: f32| {
        if rtl {
            rect.right() - inset
        } else {
            rect.left() + inset
        }
    };
    let end_x = |inset: f32| {
        if rtl {
            rect.left() + inset
        } else {
            rect.right() - inset
        }
    };
    let icon_rect = Rect::from_center_size(pos2(start_x(18.0), rect.center().y), Vec2::splat(16.0));
    Icon::Search
        .image(palette.secondary, 16.0)
        .paint_at(ui, icon_rect);
    let format = egui::TextFormat::simple(theme::regular(14.0), palette.text);
    // A capital, from its top to the baseline, centres on the icons, which
    // is where a word reads as centred. Centring the line box left the
    // platform font's text a point or two below the magnifier, since its box
    // has more room above the capitals than below the descenders; centring
    // capitals and descenders together lifted a word without descenders, the
    // usual case, above it.
    let probe = bidi::layout_field(ui, "H", &format);
    let line_height = probe.size().y;
    let middle = paint::cap_middle(ui.ctx(), &probe);
    let top = fastframe_text::snap_to_pixels(rect.center().y - middle, ui.ctx().pixels_per_point());
    let field_rect = Rect::from_min_max(
        pos2(start_x(34.0).min(end_x(30.0)), top),
        pos2(start_x(34.0).max(end_x(30.0)), top + line_height),
    );
    // The editor is one line tall now; the rest of the pill still focuses
    // it, as it did when the editor filled the pill. Registered first, so
    // the editor and the clear button win their own clicks. Not a tab
    // stop of its own: the editor is.
    let pill = ui
        .interact(rect, id.with("pill"), Sense::CLICK)
        .on_hover_cursor(egui::CursorIcon::Text);
    if pill.clicked() {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(field_rect)
            .layout(Layout::left_to_right(Align::Min)),
    );
    let mut layouter = |ui: &egui::Ui, buffer: &dyn egui::TextBuffer, _: f32| {
        bidi::layout_field(ui, buffer.as_str(), &format)
    };
    // An empty field's hint and caret start where the interface reads from.
    let align = if text.is_empty() && rtl || !text.is_empty() && bidi::base_rtl(text) {
        Align::RIGHT
    } else {
        Align::LEFT
    };
    let output = egui::TextEdit::singleline(text)
        .id(id)
        .bidi_hint_text(
            ui,
            egui::RichText::new(hint)
                .color(palette.dim)
                .font(theme::regular(14.0)),
            theme::regular(14.0),
        )
        .font(theme::regular(14.0))
        .text_color(palette.text)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .desired_width(field_rect.width())
        .align(egui::Align2([align, egui::Align::TOP]))
        .layouter(&mut layouter)
        .show(&mut child);
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            search_galley_id(id),
            Rect::from_min_size(output.galley_pos, output.galley.size()),
        );
    });
    let response = output.response.response.bidi_hint(hint);
    theme::focus_outline(ui, response.id, rect, height / 2.0);
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(hint));
    if !text.is_empty() {
        // The button's own size: a smaller box let it overflow downwards,
        // which put the cross below the field's middle.
        let clear_rect = Rect::from_center_size(
            pos2(end_x(17.0), rect.center().y),
            Vec2::splat(15.0 + theme::ICON_BUTTON_PAD),
        );
        let mut clear = ui.new_child(
            UiBuilder::new()
                .max_rect(clear_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        if theme::icon_button(
            &mut clear,
            Icon::X,
            15.0,
            palette.secondary,
            palette.text,
            crate::i18n::gettext(locale, "Clear").as_ref(),
        )
        .clicked()
        {
            text.clear();
            ui.memory_mut(|memory| memory.request_focus(id));
        }
    }
    response
}

/// Switch control.
/// Switch that shows its state by shape as well as colour: off is an
/// outlined track with a small grey knob, on a filled track with a larger
/// white knob carrying a check (WCAG 1.4.1).
/// fastframe-ui's toggle, which the look draws as ZapFast's switch.
pub fn switch(ui: &mut Ui, on: &mut bool) -> egui::Response {
    super::mirror::in_place(ui, |ui| {
        ui.add(fastframe_ui::Toggle::without_label(on).style(&fastframe_ui::toggle_styles::Switch))
    })
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The author's website, linked from the credit line.
pub const AUTHOR_URL: &str = "https://paolino.me";

/// The author's name in the credit line.
pub const AUTHOR: &str = "Carmine Paolino";

/// "Built with love by Carmine Paolino", with the name linking to
/// [`AUTHOR_URL`]. Returns whether the name was clicked.
///
/// The sentence is one paragraph, so bidi puts a right-to-left translation's
/// words in their order around the name. The name's glyphs are the link.
pub fn credit(ui: &mut Ui, palette: &Palette, locale: crate::i18n::Locale) -> bool {
    // Translators: {name} is replaced by the author's name, shown as a link.
    let sentence = crate::i18n::gettext(locale, "Built with love by {name}");
    let (before, after) = sentence.split_once("{name}").unwrap_or((&sentence, ""));
    let plain = egui::TextFormat::simple(theme::regular(13.0), palette.secondary);
    let mut job = egui::text::LayoutJob::default();
    job.append(
        "\u{2665}  ",
        0.0,
        egui::TextFormat::simple(theme::regular(13.0), palette.danger),
    );
    job.append(before, 0.0, plain.clone());
    let name = job.text.len()..job.text.len() + AUTHOR.len();
    job.append(
        AUTHOR,
        0.0,
        egui::TextFormat::simple(theme::medium(13.0), palette.link),
    );
    job.append(after, 0.0, plain);
    let (pos, galley, mut response) = bidi::label_widget(ui, job, egui::TextWrapMode::Wrap)
        .selectable(false)
        .sense(Sense::click())
        .layout_in_ui(ui);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text())
    });
    // The name's run on each row it wraps onto, where the glyphs were drawn.
    let name_rects: Vec<Rect> = galley
        .rows
        .iter()
        .filter_map(|placed| {
            placed
                .row
                .glyphs
                .iter()
                .filter(|glyph| name.contains(&(glyph.cluster as usize)))
                .map(egui::epaint::text::Glyph::logical_rect)
                .reduce(|a, b| a.union(b))
                .map(|rect| rect.translate(pos.to_vec2() + placed.pos.to_vec2()))
        })
        .collect();
    let on_name = |at: Option<egui::Pos2>| {
        at.is_some_and(|at| name_rects.iter().any(|rect| rect.contains(at)))
    };
    let hovered = on_name(response.hover_pos());
    if ui.is_rect_visible(response.rect) {
        ui.painter().galley(pos, galley.clone(), palette.secondary);
        if hovered {
            for rect in &name_rects {
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom() - 1.0,
                    Stroke::new(1.0, palette.link),
                );
            }
        }
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        response = response.bidi_hover_text(AUTHOR_URL);
    }
    // Enter on the focused line, or a screen reader's click, has no pointer to
    // place: it opens the page, as the name alone did when it was a widget.
    let by_pointer = response.clicked_by(egui::PointerButton::Primary);
    response.clicked() && (!by_pointer || on_name(response.interact_pointer_pos()))
}

/// Labeled settings row.
pub fn setting_row(
    ui: &mut Ui,
    palette: &Palette,
    label: &str,
    description: &str,
    control: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        super::mirror::vertical(ui, |ui| {
            ui.set_width((ui.available_width() - 260.0).max(120.0));
            rich_text(ui, label, theme::medium(14.0), palette.text);
            if !description.is_empty() {
                let description = line(
                    ui,
                    description,
                    theme::regular(12.5),
                    palette.secondary,
                    ui.available_width(),
                    usize::MAX,
                );
                let (rect, _) = ui.allocate_exact_size(description.size(), Sense::hover());
                if ui.is_rect_visible(rect) {
                    description.paint(ui, rect.min, palette.secondary);
                }
            }
        });
        ui.with_layout(super::mirror::from_end(ui, Align::Center), control);
    });
    ui.add_space(10.0);
}

pub fn paint_vertical_gradient(ui: &Ui, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// The hover or selection behind a chat-list row: a rounded card inset from
/// the list's edges rather than a full-width band.
pub fn row_highlight(ui: &Ui, palette: &Palette, rect: Rect, color: Color32) {
    highlight_card(ui, palette, row_card(rect), color);
}

/// Where in a chat-list row [`row_highlight`] paints its card.
pub fn row_card(row: Rect) -> Rect {
    row.shrink2(vec2(8.0, 2.0))
}

/// The card `row_highlight` paints, over `card` itself: the rail's lit and
/// hovered plates look as the selected and hovered chat rows do.
pub fn highlight_card(ui: &Ui, palette: &Palette, card: Rect, color: Color32) {
    let radius = CornerRadius::same(theme::RADIUS + 2);
    // Over a vibrant window's material, a flat tint: the selected row
    // stronger than the one under the pointer.
    if palette.vibrant() {
        let strength = if color == palette.surface_active {
            theme::TINT_SELECTED
        } else {
            theme::TINT_HOVER
        };
        ui.painter()
            .rect_filled(card, radius, palette.tint(strength));
        return;
    }
    // Raised like a message bubble, only more gently: the list sits on a
    // flat panel, and a hovered row should not jump out.
    let mut shadow = palette.bubble_shadow();
    shadow.color = shadow.color.gamma_multiply(0.6);
    let edge = palette.raised_edge(color);
    paint::raised_rect(ui.painter(), card, radius, color, shadow, edge);
}

/// A round check box for a picking list, as WhatsApp draws one: an outlined
/// circle in the secondary text colour, the accent with a white check once
/// picked. It takes no room in the layout, so it can sit on top of its row.
/// Returns whether it was clicked (never while disabled).
pub fn round_check(
    ui: &Ui,
    palette: &Palette,
    rect: Rect,
    key: &str,
    checked: bool,
    enabled: bool,
    label: &str,
) -> bool {
    let id = ui.scope_id().with(("round-check", key));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    theme::reveal_focus(&response);
    theme::focus_outline(ui, id, rect.expand(3.0), rect.width() / 2.0 + 3.0);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, checked, label));
    if ui.is_rect_visible(rect) {
        let radius = rect.width() / 2.0 - 1.0;
        if checked {
            ui.painter()
                .circle_filled(rect.center(), radius, palette.accent);
            theme::paint_icon(ui, Icon::Check, rect, rect.width() * 0.7, Color32::WHITE);
        } else {
            let color = if enabled && response.hovered() {
                palette.text
            } else {
                palette.secondary
            };
            ui.painter()
                .circle_stroke(rect.center(), radius - 0.75, egui::Stroke::new(1.5, color));
        }
    }
    enabled
        && response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
}

/// The hover behind a row in a dialog's list: flat, since the dialog itself
/// already floats, with a bubble's corners. It stops two points short of the
/// row above and below, leaving four between neighbours; at the sides it
/// keeps the row's width, so the avatars sit four points inside it.
pub fn dialog_row_highlight(ui: &Ui, rect: Rect, color: Color32) {
    ui.painter().rect_filled(
        rect.shrink2(vec2(0.0, 2.0)),
        CornerRadius::same(BUBBLE_RADIUS),
        color,
    );
}

/// Fades the end of a chip row where chips scroll on past it: the right,
/// or the left when `rtl` lays the row out from the right.
pub fn fade_hidden_chips<R>(
    ui: &Ui,
    row: &egui::scroll_area::ScrollAreaOutput<R>,
    rtl: bool,
    color: Color32,
) {
    let offset = row.state.clamped_offset().x;
    let after = row.content_size.x - offset - row.inner_rect.width();
    let width = super::chats::CHIP_FADE;
    if rtl {
        if offset > 0.5 {
            fade_left(ui, row.inner_rect, width, color);
        }
    } else if after > 0.5 {
        fade_right(ui, row.inner_rect, width, color);
    }
}

/// Fades the rightmost `width` points of `rect` into `color`, over content
/// that scrolls on past the edge. One gradient quad.
pub fn fade_right(ui: &Ui, rect: Rect, width: f32, color: Color32) {
    let fade = Rect::from_min_max(pos2(rect.right() - width, rect.top()), rect.max);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(fade.left_top(), Color32::TRANSPARENT);
    mesh.colored_vertex(fade.right_top(), color);
    mesh.colored_vertex(fade.right_bottom(), color);
    mesh.colored_vertex(fade.left_bottom(), Color32::TRANSPARENT);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Fades the leftmost `width` points of `rect` into `color`; the mirror of
/// [`fade_right`].
pub fn fade_left(ui: &Ui, rect: Rect, width: f32, color: Color32) {
    let fade = Rect::from_min_max(rect.min, pos2(rect.left() + width, rect.bottom()));
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(fade.left_top(), color);
    mesh.colored_vertex(fade.right_top(), Color32::TRANSPARENT);
    mesh.colored_vertex(fade.right_bottom(), Color32::TRANSPARENT);
    mesh.colored_vertex(fade.left_bottom(), color);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Fades the topmost `height` points of `rect` into `color`, for a column
/// that scrolls on above.
pub fn fade_top(ui: &Ui, rect: Rect, height: f32, color: Color32) {
    let fade = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + height));
    vertical_fade(ui, fade, color, Color32::TRANSPARENT);
}

/// Fades the bottom `height` points of `rect` into `color`; the mirror of
/// [`fade_top`].
pub fn fade_bottom(ui: &Ui, rect: Rect, height: f32, color: Color32) {
    let fade = Rect::from_min_max(pos2(rect.left(), rect.bottom() - height), rect.max);
    vertical_fade(ui, fade, Color32::TRANSPARENT, color);
}

/// Fills `rect` with a gradient from `top` to `bottom`.
fn vertical_fade(ui: &Ui, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// A horizontal row of chips that scrolls when it overflows. It draws no
/// scroll bar, which has no room of its own and would lie over the chips: the
/// clipped chip and the edge's fade say there is more. A plain mouse wheel
/// scrolls the row, since most mice have no sideways wheel.
pub fn chip_scroll_row<R>(
    ui: &mut Ui,
    id_salt: &str,
    rtl: bool,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::scroll_area::ScrollAreaOutput<R> {
    // Mirrored, the caller lays the chips out last to first: a row that fits
    // is pushed against the right edge by the room it left last frame, and a
    // longer one opens scrolled to its right end, on the first chip.
    let natural_id = egui::Id::unique(("chip-row-width", id_salt));
    let natural = ui
        .ctx()
        .data(|data| data.get_temp::<f32>(natural_id))
        .unwrap_or(0.0);
    let pad = if rtl {
        (ui.available_width() - natural).max(0.0)
    } else {
        0.0
    };
    let output = ui
        .scope(|ui| {
            ui.style_mut().always_scroll_the_only_direction = true;
            egui::ScrollArea::horizontal()
                .id_salt(id_salt)
                .stick_to_right(rtl)
                .animated(false)
                .auto_shrink([false, true])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| {
                    if pad > 0.0 {
                        ui.horizontal(|ui| {
                            ui.add_space(pad);
                            add_contents(ui)
                        })
                        .inner
                    } else {
                        add_contents(ui)
                    }
                })
        })
        .inner;
    let width = output.content_size.x - pad;
    ui.ctx()
        .data_mut(|data| data.insert_temp(natural_id, width));
    // Measured with stale padding, or none when the row was too wide for
    // it, the row is padded right on the next pass.
    if rtl && (width - natural).abs() > 0.5 {
        ui.ctx().request_discard("the chips' width changed");
    }
    output
}

/// How far the shadow of a bar or panel reaches over the content beside it.
const SHADOW_REACH: f32 = 9.0;

/// A soft shadow cast downward from `edge`, for a bar that content scrolls
/// under, beneath a hairline in the palette's outline colour. One gradient
/// quad.
pub fn paint_shadow_below(ui: &Ui, palette: &Palette, left: f32, right: f32, edge: f32) {
    ui.painter().rect_filled(
        Rect::from_min_max(pos2(left, edge - 1.0), pos2(right, edge)),
        0.0,
        palette.outline,
    );
    let rect = Rect::from_min_max(pos2(left, edge), pos2(right, edge + SHADOW_REACH));
    ui.painter()
        .add(shadow_mesh(palette, rect, [true, true, false, false]));
}

/// The hairline down the right edge of a panel beside content, in the
/// palette's outline colour and inside the panel, as the one along a bar's
/// bottom is. A stroke centred on the edge would lose the half the content
/// beside it paints over, and all but vanish at some display scales.
pub fn paint_edge_beside(ui: &Ui, palette: &Palette, panel: Rect, rtl: bool) {
    // A mirrored interface has the panel on the right, so its inner edge
    // is its left.
    let x = if rtl {
        panel.left() + 1.0
    } else {
        panel.right()
    };
    ui.painter().rect_filled(
        Rect::from_min_max(pos2(x - 1.0, panel.top()), pos2(x, panel.bottom())),
        0.0,
        palette.outline,
    );
}

/// The same shadow cast to the right of `edge`, from `top` to `bottom`: for
/// a panel beside content on a lower level, as the chat list is beside the
/// conversation. The panel draws its own hairline. `rtl` casts it to the
/// left, from a panel on the right.
pub fn paint_shadow_beside(
    ui: &Ui,
    palette: &Palette,
    edge: f32,
    top: f32,
    bottom: f32,
    rtl: bool,
) {
    let (rect, dark) = if rtl {
        (
            Rect::from_min_max(pos2(edge - SHADOW_REACH, top), pos2(edge, bottom)),
            [false, true, true, false],
        )
    } else {
        (
            Rect::from_min_max(pos2(edge, top), pos2(edge + SHADOW_REACH, bottom)),
            [true, false, false, true],
        )
    };
    ui.painter().add(shadow_mesh(palette, rect, dark));
}

/// One gradient quad over `rect`, dark at the corners marked in `dark`
/// (left top, right top, right bottom, left bottom) and clear at the others.
fn shadow_mesh(palette: &Palette, rect: Rect, dark: [bool; 4]) -> egui::Shape {
    let shade = palette.lift_shadow().gamma_multiply(0.64);
    let mut mesh = egui::Mesh::default();
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    for (corner, dark) in corners.into_iter().zip(dark) {
        mesh.colored_vertex(corner, if dark { shade } else { Color32::TRANSPARENT });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    egui::Shape::mesh(mesh)
}

pub use fastframe_ui::paint::Side;

/// Corner radius of a message bubble.
pub const BUBBLE_RADIUS: u8 = 10;
/// How far a bubble's tail reaches out from its side, and down from its top.
pub const TAIL_WIDTH: f32 = 8.0;
const TAIL_HEIGHT: f32 = 11.0;

/// The corners of a message bubble: the one its tail leaves is square.
pub fn bubble_corners(tail: Option<Side>) -> CornerRadius {
    let mut corners = CornerRadius::same(BUBBLE_RADIUS);
    match tail {
        Some(Side::Left) => corners.nw = 0,
        Some(Side::Right) => corners.ne = 0,
        None => {}
    }
    corners
}

/// A message bubble's backdrop: its soft shadow, its fill, and on the first
/// message of a run a small tail at the top corner toward the sender, as the
/// phone draws it. A handful of vertices; bubbles off screen are culled
/// before tessellation. `pixels_per_point` sets the soft edge the Messages
/// style draws for itself, and `screen` is the span of the view the bubble
/// scrolls in, down which Messages shades your own balloons; WhatsApp's
/// style ignores both.
pub fn bubble_shape(
    palette: &Palette,
    rect: Rect,
    fill: Color32,
    tail: Option<Side>,
    pixels_per_point: f32,
    screen: egui::Rangef,
) -> egui::Shape {
    if palette.bubbles == theme::BubbleStyle::Messages {
        // Your own balloons run from the palette's colour at the top of the
        // view to a deeper one at its bottom, as ChatKit's dynamic gradient
        // does; incoming ones are flat.
        let gradient = palette
            .bubble_out_gradient()
            .filter(|_| fill == palette.bubble_out);
        let color = |point: egui::Pos2| match gradient {
            Some((top, bottom)) if screen.span() > 0.0 => top.lerp_to_gamma(
                bottom,
                ((point.y - screen.min) / screen.span()).clamp(0.0, 1.0),
            ),
            _ => fill,
        };
        let outline = messages_balloon(rect, tail, MESSAGES_SCALE);
        return egui::Shape::mesh(fill_outline(&outline, color, 1.0 / pixels_per_point));
    }
    let corners = bubble_corners(tail);
    let shadow = palette.bubble_shadow();
    let mut shapes = vec![egui::Shape::Rect(shadow.as_shape(rect, corners))];
    // The tail overlaps the bubble by a few points so no seam shows where
    // the two anti-aliased edges meet.
    let tail_points = tail.map(|side| {
        let (edge, out, into): (f32, f32, f32) = match side {
            Side::Left => (rect.left(), -TAIL_WIDTH, 3.0),
            Side::Right => (rect.right(), TAIL_WIDTH, -3.0),
        };
        let top = rect.top();
        let reach = TAIL_HEIGHT * (TAIL_WIDTH + into.abs()) / TAIL_WIDTH;
        let mut points = vec![
            pos2(edge + into, top),
            pos2(edge + into, top + reach),
            pos2(edge + out, top),
        ];
        // Clockwise winding either way.
        if side == Side::Right {
            points.reverse();
        }
        points
    });
    if let Some(points) = &tail_points {
        let offset = vec2(shadow.offset[0].into(), shadow.offset[1].into());
        let points: Vec<_> = points.iter().map(|point| *point + offset).collect();
        shapes.push(soft_triangle(&points, shadow.color, shadow.blur.into()));
    }
    // The raised edge: the same outline a hair higher, under the fill, so
    // only its top shows, thinning out down the rounded corners.
    let edge = palette.raised_edge(fill);
    let lift = vec2(0.0, -theme::RAISED_EDGE);
    shapes.push(egui::Shape::rect_filled(
        rect.translate(lift),
        corners,
        edge,
    ));
    if let Some(points) = &tail_points {
        shapes.push(egui::Shape::convex_polygon(
            points.iter().map(|point| *point + lift).collect(),
            edge,
            Stroke::NONE,
        ));
    }
    shapes.push(egui::Shape::rect_filled(rect, corners, fill));
    if let Some(points) = tail_points {
        shapes.push(egui::Shape::convex_polygon(points, fill, Stroke::NONE));
    }
    egui::Shape::Vec(shapes)
}

pub use fastframe_ui::paint::{MESSAGES_TEXT_SIZE, messages_balloon};

/// The size of a message's text in ZapFast, every theme alike.
pub const MESSAGE_TEXT_SIZE: f32 = 14.5;
/// How much larger than Messages' own a ZapFast balloon is drawn: its
/// geometry keeps Apple's proportions to the text it holds.
pub const MESSAGES_SCALE: f32 = MESSAGE_TEXT_SIZE / MESSAGES_TEXT_SIZE;

/// How round a picture without a bubble is in the Messages style: a single
/// line's corner, [`balloon::PILL_RADIUS`] at [`MESSAGES_SCALE`], rounded.
pub const MESSAGES_BUBBLE_RADIUS: u8 = 15;

/// Apple's measurements of its Messages balloon, at its 13 pt text, that
/// the tests hold fastframe-ui's [`messages_balloon`] to.
pub mod balloon {
    /// A single line's corner radius: half the 27 point line.
    pub const PILL_RADIUS: f32 = 13.5;
    /// A multi-line balloon's continuous corner, this far each way.
    pub const CORNER: f32 = 14.0;
    /// How far above the balloon's bottom edge the tail leaves its side.
    pub const TAIL_RISE: f32 = 7.5;
    /// The tail's tip: how far out past the body's side and how far up from
    /// its bottom edge.
    pub const TIP: [f32; 2] = [4.7935, 0.395_861_1];
}

/// A triangle in `color` that fades out over `blur` points around its
/// edges, like the blurred shadow of the bubble it belongs to: a sharp one
/// showed as a grey wedge beneath the tail's tip. Six vertices.
fn soft_triangle(points: &[egui::Pos2], color: Color32, blur: f32) -> egui::Shape {
    let centre = (points
        .iter()
        .fold(Vec2::ZERO, |sum, point| sum + point.to_vec2())
        / points.len() as f32)
        .to_pos2();
    let mut mesh = egui::Mesh::default();
    for point in points {
        let out = (*point - centre).normalized();
        mesh.colored_vertex(*point - out * blur / 4.0, color);
        mesh.colored_vertex(*point + out * blur / 2.0, Color32::TRANSPARENT);
    }
    let count = points.len() as u32;
    // Inner vertices are even, their faded partners odd.
    mesh.add_triangle(0, 2, 4);
    for index in 0..count {
        let next = (index + 1) % count;
        mesh.add_triangle(2 * index, 2 * index + 1, 2 * next + 1);
        mesh.add_triangle(2 * index, 2 * next + 1, 2 * next);
    }
    egui::Shape::mesh(mesh)
}

/// Small pill label used for date separators and pinned markers.
pub fn chip(ui: &mut Ui, palette: &Palette, label: &str) -> egui::Response {
    let galley =
        ui.painter()
            .bidi_layout_no_wrap(label.to_owned(), theme::medium(12.0), palette.secondary);
    let size = galley.size() + vec2(20.0, 10.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::from(rect.height() / 2.0);
        if palette.vibrant() {
            // Glass over a vibrant conversation, as the header's.
            ui.painter().rect_filled(rect, radius, palette.glass());
            ui.painter()
                .rect_stroke(rect, radius, palette.glass_edge(), egui::StrokeKind::Inside);
            ui.painter().galley(
                rect.center() - galley.size() / 2.0,
                galley,
                palette.secondary,
            );
            return response;
        }
        // A dark panel all but vanished on a dark chat; halfway to the
        // incoming bubble's colour it reads as a chip without shouting.
        let fill = if palette.dark {
            palette.panel.lerp_to_gamma(palette.bubble_in, 0.5)
        } else {
            palette.panel
        };
        let (shadow, edge) = (palette.bubble_shadow(), palette.raised_edge(fill));
        paint::raised_rect(ui.painter(), rect, radius, fill, shadow, edge);
        ui.painter().galley(
            rect.center() - galley.size() / 2.0,
            galley,
            palette.secondary,
        );
    }
    response
}

/// Selectable pill with an optional count: the Calls page's filters and the
/// media tabs use it. A screen reader hears the chip's name and whether it
/// is selected, then its count as a plain number, since these chips count
/// different things. A chip that counts unread chats is an `unread_chip`,
/// which says so.
pub fn filter_chip(
    ui: &mut Ui,
    palette: &Palette,
    label: &str,
    count: usize,
    selected: bool,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let chip = dotted_chip(ui, palette, None, label, count, selected);
    chip.widget_info(|| {
        let label = if count > 0 {
            format!("{label}, {count}")
        } else {
            label.to_owned()
        };
        egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, label)
    });
    chip
}

/// A chip that counts unread chats, as the chat list's filters and its labels
/// do: a screen reader hears its name, then the count.
pub fn unread_chip(
    ui: &mut Ui,
    locale: crate::i18n::Locale,
    palette: &Palette,
    dot: Option<Color32>,
    label: &str,
    count: usize,
    selected: bool,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let chip = dotted_chip(ui, palette, dot, label, count, selected);
    chip.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            enabled,
            selected,
            unread_chats_label(locale, label, count),
        )
    });
    chip
}

/// The pill both chips above are drawn with, led by a coloured dot when a
/// filter has one. It only draws: each chip says what a screen reader reads.
fn dotted_chip(
    ui: &mut Ui,
    palette: &Palette,
    dot: Option<Color32>,
    label: &str,
    count: usize,
    selected: bool,
) -> egui::Response {
    let color = if selected {
        palette.accent
    } else {
        palette.secondary
    };
    let painter = ui.painter();
    let text = painter.bidi_layout_no_wrap(label.to_owned(), theme::medium(12.5), color);
    let number = (count > 0)
        .then(|| painter.bidi_layout_no_wrap(count.to_string(), theme::regular(11.5), color));
    let gap = 5.0;
    let dot_width = if dot.is_some() { 8.0 + gap } else { 0.0 };
    let width =
        dot_width + text.size().x + number.as_ref().map_or(0.0, |number| gap + number.size().x);
    let (rect, response) = ui.allocate_exact_size(vec2(width + 18.0, 28.0), Sense::click());
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, rect.height() / 2.0);
    if ui.is_rect_visible(rect) {
        let radius = rect.height() / 2.0;
        if selected {
            ui.painter()
                .rect_filled(rect, radius, palette.accent.gamma_multiply(0.18));
        } else {
            let (hover, edge) = if palette.vibrant() {
                (
                    palette.tint(theme::TINT_HOVER),
                    palette.tint(theme::TINT_SELECTED + theme::TINT_HOVER),
                )
            } else {
                (palette.surface, palette.surface_active)
            };
            if response.hovered() {
                ui.painter().rect_filled(rect, radius, hover);
            }
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, edge),
                egui::StrokeKind::Inside,
            );
        }
        if let Some(dot) = dot {
            ui.painter()
                .circle_filled(pos2(rect.left() + 13.0, rect.center().y), 4.0, dot);
        }
        let mut pos = pos2(
            rect.left() + 9.0 + dot_width,
            optical_top(&text, rect.center().y, 12.5),
        );
        let advance = text.size().x + gap;
        ui.painter().galley(pos, text, color);
        if let Some(number) = number {
            pos.x += advance;
            pos.y = optical_top(&number, rect.center().y, 11.5);
            ui.painter().galley(pos, number, color);
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Where to put one line of text of `size` points so its letters, not its
/// line box, sit on `center_y`. A font's line box keeps room for descenders
/// and the platform's line gap (Segoe UI's is large), so centring the box
/// left short labels sitting low in their pills; the middle of the capital
/// letters, about 0.35 em above the baseline, is what the eye centres.
pub fn optical_top(galley: &egui::Galley, center_y: f32, size: f32) -> f32 {
    let baseline = galley
        .rows
        .first()
        .and_then(|row| Some(row.pos.y + row.row.glyphs.first()?.pos.y))
        .unwrap_or(galley.size().y * 0.8);
    center_y + 0.35 * size - baseline
}

/// What a screen reader reads for a chip that counts unread chats: its name,
/// then how many chats under it are unread, in this language's own plural
/// form. The number is of chats, not of the messages inside them.
fn unread_chats_label(locale: crate::i18n::Locale, label: &str, count: usize) -> String {
    if count == 0 {
        return label.to_owned();
    }
    let unread = crate::i18n::ngettext(locale, "{} unread chat", "{} unread chats", count as u32)
        .replace("{}", &count.to_string());
    format!("{label}, {unread}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A person known only by their number gets the person icon, never two
    /// of its digits (#1209); names keep their initials and groups their icon.
    #[test]
    fn a_number_only_avatar_shows_the_person_icon() {
        let person = "4915123456789@s.whatsapp.net";
        for number in ["+49 151 23456789", "+1 (555) 010-4477", "+55∙∙∙∙∙∙∙∙12"] {
            assert_eq!(
                placeholder(number, person),
                Placeholder::Icon(Icon::User),
                "{number}"
            );
        }
        assert_eq!(
            placeholder("Ada Lovelace", person),
            Placeholder::Initials("AL".into())
        );
        assert_eq!(
            placeholder("Agent 47", person),
            Placeholder::Initials("A4".into()),
            "a name with digits is still a name"
        );
        assert_eq!(
            placeholder("+49 151 23456789", "120363000000000000@g.us"),
            Placeholder::Icon(Icon::Users)
        );
    }

    /// A profile picture is decoded at the size the avatar is drawn, not at
    /// the 640 pixels a side WhatsApp sends, and still knows its own size.
    #[test]
    fn an_avatar_decodes_its_picture_at_the_size_drawn() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("picture.jpg");
        image::RgbImage::from_pixel(640, 640, image::Rgb([90, 120, 200]))
            .save(&path)
            .unwrap();
        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        let palette = Palette::dark();
        let uri = crate::bounded_image::scaled_uri(&path, Vec2::splat(48.0), 1.0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let texture = loop {
            let mut texture = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let rect = Rect::from_min_size(egui::Pos2::ZERO, Vec2::splat(48.0));
                paint_avatar(ui, &palette, rect, "Ada", "ada@s.whatsapp.net", Some(&path));
                if let Ok(egui::load::TexturePoll::Ready { texture: ready }) =
                    egui::Image::new(uri.clone()).load_for_size(ui.ctx(), Vec2::splat(48.0))
                {
                    texture = Some(ready);
                }
            });
            output.textures_delta.clear();
            if let Some(texture) = texture {
                break texture;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the picture never loaded"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(texture.size, Vec2::splat(640.0), "it keeps its own size");
        let pixels = ctx
            .tex_manager()
            .read()
            .meta(texture.id)
            .expect("an allocated texture")
            .resolution;
        assert_eq!(pixels, [64, 64], "decoded at the drawn size, rounded up");
    }

    /// A square picture of `side` pixels on disk.
    fn picture_file(folder: &Path, name: &str, side: u32) -> PathBuf {
        let path = folder.join(name);
        image::RgbImage::from_pixel(side, side, image::Rgb([90, 120, 200]))
            .save(&path)
            .unwrap();
        path
    }

    /// Draws one frame of an avatar `size` points wide, and says which file
    /// it drew and whether the initials showed.
    fn avatar_frame(
        ctx: &egui::Context,
        size: f32,
        large: Option<&PathBuf>,
        small: &Path,
    ) -> (Option<PathBuf>, bool) {
        let mut drawn = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let rect = Rect::from_min_size(egui::Pos2::ZERO, Vec2::splat(size));
            drawn = ready_picture(ui, size, large.cloned(), Some(small.to_path_buf()));
            let palette = Palette::dark();
            paint_avatar(ui, &palette, rect, "Ada", "ada@example", drawn.as_deref());
        });
        output.textures_delta.clear();
        let initials = output
            .shapes
            .iter()
            .any(|shape| matches!(shape.shape, egui::Shape::Text(_)));
        (drawn, initials)
    }

    /// Repeats `frame` until it answers true, for the decoding thread.
    fn frames_until(mut frame: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !frame() {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// A picture already on screen stays there while the same file decodes
    /// at another size.
    #[test]
    fn a_loaded_picture_stays_while_another_size_decodes() {
        let folder = tempfile::tempdir().unwrap();
        let path = picture_file(folder.path(), "ada.jpg", 640);
        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        frames_until(|| !avatar_frame(&ctx, 48.0, None, &path).1);
        let (_, initials) = avatar_frame(&ctx, 96.0, None, &path);
        assert!(!initials, "the initials flashed");
    }

    /// The large picture replaces the small one without the initials showing
    /// in between, as when a person's details first open.
    #[test]
    fn a_large_picture_replaces_the_small_one_without_initials() {
        let folder = tempfile::tempdir().unwrap();
        let small = picture_file(folder.path(), "ada.jpg", 96);
        let full = picture_file(folder.path(), "ada-full.jpg", 640);
        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        frames_until(|| !avatar_frame(&ctx, 160.0, None, &small).1);
        frames_until(|| {
            let (drawn, initials) = avatar_frame(&ctx, 160.0, Some(&full), &small);
            assert!(!initials, "the initials flashed");
            drawn.as_ref() == Some(&full)
        });
    }

    /// A menu open over a button, with a row for each of `labels` (one
    /// starting with `~` disabled), its first row focused, and the frames
    /// that letter navigation runs in.
    struct LetterMenu {
        ctx: egui::Context,
        labels: Vec<&'static str>,
        rows: Vec<egui::Id>,
        clicked: Vec<usize>,
        /// The events no one took in the last frame.
        left: Vec<egui::Event>,
    }

    impl LetterMenu {
        fn new(labels: &[&'static str]) -> Self {
            let mut menu = Self {
                ctx: egui::Context::default(),
                labels: labels.to_vec(),
                rows: Vec::new(),
                clicked: Vec::new(),
                left: Vec::new(),
            };
            // The popup's first pass only measures it.
            menu.frame(Vec::new());
            menu.frame(Vec::new());
            let first = menu.rows[0];
            menu.ctx.memory_mut(|memory| memory.request_focus(first));
            menu.frame(Vec::new());
            assert_eq!(menu.focused(), Some(0));
            menu
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let palette = Palette::dark();
            let labels = self.labels.clone();
            let mut rows = Vec::new();
            let mut clicked = Vec::new();
            let mut left = Vec::new();
            let mut output = self.ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    menu_letters(ui.ctx());
                    let button = ui.button("Menu");
                    egui::Popup::menu(&button)
                        .open_memory(Some(egui::SetOpenCommand::Bool(true)))
                        .show(|ui| {
                            for (index, label) in labels.iter().enumerate() {
                                let (label, enabled) = match label.strip_prefix('~') {
                                    Some(label) => (label, false),
                                    None => (*label, true),
                                };
                                let response =
                                    menu_item_response(ui, &palette, None, label, enabled);
                                rows.push(response.id);
                                if enabled && response.clicked() {
                                    clicked.push(index);
                                }
                            }
                        });
                    left = ui.input(|input| input.events.clone());
                },
            );
            output.textures_delta.clear();
            if !rows.is_empty() {
                self.rows = rows;
            }
            self.clicked.extend(clicked);
            self.left = left;
        }

        /// Types `text` as a keyboard does: the key's press, then the text.
        fn type_text(&mut self, key: egui::Key, text: &str) -> Option<usize> {
            self.frame(vec![
                egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Text(text.to_owned()),
            ]);
            self.frame(Vec::new());
            self.focused()
        }

        fn focused(&self) -> Option<usize> {
            let focused = self.ctx.memory(|memory| memory.focused())?;
            self.rows.iter().position(|row| *row == focused)
        }
    }

    /// A letter moves to the next row whose label starts with it, in either
    /// case; the same letter again goes on to the next such row and wraps
    /// at the end; a letter no row starts with leaves focus where it is.
    #[test]
    fn a_letter_moves_to_the_next_row_that_starts_with_it_and_wraps() {
        let mut menu = LetterMenu::new(&[
            "Reply",
            "React",
            "Copy text",
            "Forward",
            "Delete for me",
            "Delete for everyone",
        ]);
        assert_eq!(menu.type_text(egui::Key::C, "c"), Some(2));
        assert_eq!(menu.type_text(egui::Key::D, "D"), Some(4), "either case");
        assert_eq!(menu.type_text(egui::Key::D, "d"), Some(5), "the next one");
        assert_eq!(menu.type_text(egui::Key::D, "d"), Some(4), "wraps");
        assert_eq!(menu.type_text(egui::Key::R, "r"), Some(0), "past the end");
        assert_eq!(menu.type_text(egui::Key::R, "r"), Some(1));
        assert_eq!(menu.type_text(egui::Key::R, "r"), Some(0));
        assert_eq!(menu.type_text(egui::Key::Z, "z"), Some(0), "no Z row");
        assert_eq!(menu.type_text(egui::Key::F, "f"), Some(3));
        assert_eq!(menu.type_text(egui::Key::F, "f"), Some(3), "the only F row");
    }

    /// A row Tab and the arrows skip, a disabled one, letters skip too.
    #[test]
    fn letters_skip_the_rows_the_arrows_skip() {
        let mut menu = LetterMenu::new(&["Reply", "~Retry", "React"]);
        assert_eq!(menu.type_text(egui::Key::R, "r"), Some(2));
        assert_eq!(menu.type_text(egui::Key::R, "r"), Some(0));
    }

    /// Letters follow what was typed, not the key: an Arabic layout's letters
    /// find Arabic rows, and an alef with a hamza is found by the plain alef.
    #[test]
    fn arabic_letters_find_arabic_rows() {
        // Reply, Forward (starting with an alef with a hamza below), Delete
        // (starting with a plain alef), Copy.
        let mut menu = LetterMenu::new(&[
            "\u{631}\u{62f}",
            "\u{625}\u{639}\u{627}\u{62f}\u{629} \u{62a}\u{648}\u{62c}\u{64a}\u{647}",
            "\u{627}\u{62d}\u{630}\u{641}",
            "\u{646}\u{633}\u{62e}",
        ]);
        // The keys an Arabic layout types these letters with.
        assert_eq!(menu.type_text(egui::Key::K, "\u{646}"), Some(3));
        assert_eq!(menu.type_text(egui::Key::H, "\u{627}"), Some(1), "hamza");
        assert_eq!(menu.type_text(egui::Key::H, "\u{627}"), Some(2));
        assert_eq!(menu.type_text(egui::Key::V, "\u{631}"), Some(0));
    }

    /// A letter only moves focus: no row is chosen, the menu stays open, and
    /// neither the text nor the key that typed it is left for anyone else.
    /// Space, which presses the focused row, and Ctrl with a letter are left.
    #[test]
    fn a_letter_chooses_nothing_and_goes_to_no_one_else() {
        let mut menu = LetterMenu::new(&["Reply", "Copy text"]);
        menu.frame(vec![
            egui::Event::Key {
                key: egui::Key::C,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::Text("c".into()),
            egui::Event::Key {
                key: egui::Key::C,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
        ]);
        assert_eq!(menu.focused(), Some(1));
        assert!(menu.clicked.is_empty(), "{:?}", menu.clicked);
        assert!(egui::Popup::is_any_open(&menu.ctx));
        assert!(
            matches!(
                menu.left.as_slice(),
                [egui::Event::Key { key: egui::Key::C, modifiers, .. }] if modifiers.command
            ),
            "{:?}",
            menu.left
        );
        menu.frame(vec![egui::Event::Text(" ".into())]);
        assert!(
            matches!(menu.left.as_slice(), [egui::Event::Text(text)] if text == " "),
            "{:?}",
            menu.left
        );
        assert_eq!(menu.focused(), Some(1));
    }

    /// With focus outside the menu, what is typed is left for that control.
    #[test]
    fn letters_are_left_alone_without_a_focused_menu_row() {
        let mut menu = LetterMenu::new(&["Reply", "Copy text"]);
        menu.ctx
            .memory_mut(|memory| memory.surrender_focus(menu.rows[0]));
        menu.frame(vec![egui::Event::Text("c".into())]);
        assert!(
            matches!(menu.left.as_slice(), [egui::Event::Text(text)] if text == "c"),
            "{:?}",
            menu.left
        );
    }

    /// A name too wide for its room rests three seconds at its start, eases
    /// to its end at 40 points a second on average, rests there as long, and
    /// comes back the same way. One that fits never moves or repaints.
    #[test]
    fn scrolling_text_steps_its_crossing_while_a_screen_reader_is_attached() {
        use std::time::Duration;
        // Wide text in a narrow room, drawn in the middle of its first
        // crossing (after the 3 s rest), when it asks for every frame.
        let delay = |reader: bool| {
            let ctx = crate::motion::tests::reading(reader);
            let draw = |ctx: &egui::Context, time: f64| {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        time: Some(time),
                        ..Default::default()
                    },
                    |ui| {
                        ui.set_max_width(60.0);
                        scrolling_text(
                            ui,
                            "A picture with a very long name indeed.jpg",
                            egui::FontId::proportional(14.0),
                            Color32::WHITE,
                            Color32::BLACK,
                        );
                    },
                );
                output.textures_delta.clear();
                output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
            };
            draw(&ctx, 0.0);
            draw(&ctx, 3.5)
        };
        assert_eq!(delay(false), Duration::ZERO);
        let stepped = delay(true);
        assert!(
            stepped > Duration::from_millis(75) && stepped <= crate::motion::STEP,
            "{stepped:?}"
        );
    }

    #[test]
    fn scrolling_text_rests_at_each_end_and_crosses_in_between() {
        use std::time::Duration;
        assert_eq!(scroll_offset(10.0, 0.0), (0.0, None));
        // 80 points over: two seconds each way, a ten-second round trip.
        let at = |seconds| scroll_offset(seconds, 80.0);
        assert_eq!(at(0.0), (0.0, Some(Duration::from_secs(3))));
        assert_eq!(at(2.0).0, 0.0);
        assert_eq!(
            at(4.0),
            (40.0, Some(Duration::ZERO)),
            "halfway at the midpoint"
        );
        assert!(at(3.2).0 < 80.0 * 0.1 / 2.0, "starts gently");
        assert_eq!(at(5.0), (80.0, Some(Duration::from_secs(3))));
        assert_eq!(at(7.5).0, 80.0);
        assert_eq!(at(9.0).0, 40.0, "halfway back");
        assert_eq!(at(10.0).0, 0.0, "a new round trip begins at the start");
        assert_eq!(at(14.0).0, 40.0);
    }

    /// Opens a submenu of `items` in a window `window` points wide, and
    /// returns its rows' rect with what `menu_width` asks for them.
    fn shown_submenu(items: &[&str], window: f32) -> (Rect, f32) {
        submenu_beside(items, window, pos2(60.0, 60.0), false)
    }

    /// [`shown_submenu`] for a menu whose row under the pointer is at `row`,
    /// in a mirrored interface when `rtl`.
    fn submenu_beside(items: &[&str], window: f32, row: egui::Pos2, rtl: bool) -> (Rect, f32) {
        let palette = Palette::dark();
        let ctx = egui::Context::default();
        super::super::mirror::set_rtl(&ctx, rtl);
        let frame = |events| {
            let mut shown = None;
            let mut expected = 0.0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(window, 800.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    expected = menu_width(ui, items, true);
                    let button = ui.button("Menu");
                    egui::Popup::menu(&button)
                        .open_memory(Some(egui::SetOpenCommand::Bool(true)))
                        .at_position(row - vec2(40.0, 20.0))
                        .width(200.0)
                        .frame(menu_frame(&palette))
                        .show(|ui| {
                            shown = submenu(ui, &palette, Icon::Volume2, "Sound", items, |ui| {
                                for item in items {
                                    menu_item(ui, &palette, None, item);
                                }
                            })
                            .map(|inner| inner.response.rect);
                        });
                },
            );
            output.textures_delta.clear();
            shown.map(|rect| (rect, expected))
        };
        frame(vec![]);
        let mut shown = None;
        for _ in 0..4 {
            shown = frame(vec![egui::Event::PointerMoved(row)]);
        }
        shown.expect("the submenu opens on hover")
    }

    /// A submenu is as wide as its labels, not egui's whole `menu_width`,
    /// which left a wide blank strip after "Notification sound" and
    /// "Labels" rows.
    #[test]
    fn a_submenu_is_as_wide_as_its_labels() {
        let items = ["Default", "Choose a file…"];
        let (rect, expected) = shown_submenu(&items, 1600.0);
        assert!(
            (rect.width() - expected).abs() <= 4.0,
            "a submenu for {items:?} is {} points wide, not about {expected}",
            rect.width()
        );
    }

    /// A submenu opens on the side its row's chevron points to: to the right
    /// of its menu, or to the left when mirrored, and just as far off. Where
    /// the left has no room for it, it opens to the right after all.
    #[test]
    fn a_submenu_opens_where_the_interface_reads_to() {
        let items = ["24 hours", "7 days", "Always"];
        let row = pos2(600.0, 60.0);
        // The menu starts 40 points left of that point and is 200 wide.
        let menu = row.x - 40.0..=row.x + 160.0;
        let (right, _) = submenu_beside(&items, 1600.0, row, false);
        let (left, _) = submenu_beside(&items, 1600.0, row, true);
        let gaps = (right.left() - menu.end(), menu.start() - left.right());
        assert!((0.0..8.0).contains(&gaps.0), "{right:?} beside {menu:?}");
        assert!((gaps.0 - gaps.1).abs() < 1.0, "{left:?} and {right:?}");
        assert_eq!(left.top(), right.top());

        let (rect, _) = submenu_beside(&items, 1600.0, pos2(60.0, 60.0), true);
        assert!(rect.left() > 60.0, "{rect:?} has no room on the left");
    }

    /// The chevron of a submenu's row points to where the submenu opens.
    #[test]
    fn a_submenus_chevron_points_where_the_interface_reads_to() {
        for (rtl, expected) in [(false, Icon::ChevronRight), (true, Icon::ChevronLeft)] {
            let palette = Palette::dark();
            let ctx = egui::Context::default();
            theme::install(&ctx);
            super::super::mirror::set_rtl(&ctx, rtl);
            let mut pictures = Vec::new();
            for _ in 0..2 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    submenu(ui, &palette, Icon::Pin, "Pin", &[], |_| ());
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    expected.image(palette.secondary, 14.0).paint_at(ui, rect);
                });
                output.textures_delta.clear();
                pictures = output
                    .shapes
                    .iter()
                    .filter_map(|clipped| match &clipped.shape {
                        egui::Shape::Rect(rect) => rect.brush.as_ref(),
                        _ => None,
                    })
                    .map(|brush| brush.fill_texture_id)
                    .collect();
            }
            let [pin, chevron, wanted] = pictures[..] else {
                panic!("the row's two icons and the one to compare: {pictures:?}");
            };
            assert_ne!(pin, chevron);
            assert_eq!(chevron, wanted, "mirrored: {rtl}");
        }
    }

    /// A label wider than the window, such as a custom sound's long file
    /// name, leaves the submenu inside the window.
    #[test]
    fn a_submenu_never_outgrows_the_window() {
        let long = "a very long notification sound file name ".repeat(12) + ".ogg";
        let items = ["Default", long.as_str()];
        let window = 500.0;
        let (rect, expected) = shown_submenu(&items, window);
        assert!(expected > window, "the label is wider than the window");
        assert!(
            rect.left() >= 0.0 && rect.right() <= window,
            "a submenu at {rect:?} runs off a {window}-point window"
        );
        assert!(
            rect.width() + 2.0 * SUBMENU_WINDOW_GAP <= window + 0.5,
            "a submenu {} points wide leaves no gap in a {window}-point window",
            rect.width()
        );
    }

    /// The header's shadow and the chat list's are one shadow turned a
    /// quarter: as dark at the edge casting it, clear as far into the content.
    #[test]
    fn a_panel_casts_beside_it_the_shadow_a_bar_casts_below() {
        let palette = Palette::dark();
        let mesh = |shape: egui::Shape| match shape {
            egui::Shape::Mesh(mesh) => mesh,
            other => panic!("not a mesh: {other:?}"),
        };
        let below = mesh(shadow_mesh(
            &palette,
            Rect::from_min_max(pos2(100.0, 50.0), pos2(400.0, 50.0 + SHADOW_REACH)),
            [true, true, false, false],
        ));
        let beside = mesh(shadow_mesh(
            &palette,
            Rect::from_min_max(pos2(100.0, 50.0), pos2(100.0 + SHADOW_REACH, 300.0)),
            [true, false, false, true],
        ));
        let shade = palette.lift_shadow().gamma_multiply(0.64);
        assert_ne!(shade, Color32::TRANSPARENT);
        for vertex in &below.vertices {
            let at_edge = vertex.pos.y == 50.0;
            assert_eq!(vertex.color == shade, at_edge, "{:?}", vertex.pos);
            assert!(at_edge || vertex.color == Color32::TRANSPARENT);
        }
        for vertex in &beside.vertices {
            let at_edge = vertex.pos.x == 100.0;
            assert_eq!(vertex.color == shade, at_edge, "{:?}", vertex.pos);
            assert!(at_edge || vertex.color == Color32::TRANSPARENT);
        }
        // Both reach equally far from their edge.
        let reach = |mesh: &egui::Mesh, along: fn(&egui::epaint::Vertex) -> f32| {
            let values: Vec<f32> = mesh.vertices.iter().map(along).collect();
            values.iter().cloned().fold(f32::MIN, f32::max)
                - values.iter().cloned().fold(f32::MAX, f32::min)
        };
        assert_eq!(reach(&below, |v| v.pos.y), reach(&beside, |v| v.pos.x));
    }

    /// Sent shows one tick and delivered, read or played two, where the
    /// second tick reaches as high as the first (#249); sending shows a
    /// clock and failure an alert.
    #[test]
    fn delivery_ticks_are_equal_height_strokes() {
        assert_eq!(tick_status(Delivery::None), None);
        assert_eq!(tick_status(Delivery::Pending), Some(MessageStatus::Sending));
        assert_eq!(tick_status(Delivery::Failed), Some(MessageStatus::Failed));
        let rect = Rect::from_min_size(pos2(10.0, 10.0), Vec2::splat(16.0));
        // The left and top of each stroke a status paints.
        let strokes = |status: Delivery| {
            let mark = tick_status(status).expect("a mark");
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint::message_status(ui.painter(), rect, mark, Color32::WHITE);
            });
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Mesh(mesh) => Some(
                        mesh.vertices
                            .iter()
                            .fold((f32::MAX, f32::MAX), |(left, top), vertex| {
                                (left.min(vertex.pos.x), top.min(vertex.pos.y))
                            }),
                    ),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(strokes(Delivery::Sent).len(), 1, "one tick");
        for status in [Delivery::Delivered, Delivery::Read, Delivery::Played] {
            let ticks = strokes(status);
            assert_eq!(ticks.len(), 2, "{status:?}: two ticks");
            assert!(
                (ticks[0].1 - ticks[1].1).abs() < 0.01,
                "{status:?}: both ticks are as tall: {ticks:?}"
            );
            assert!(ticks[1].0 > ticks[0].0, "the second tick sits to the right");
        }
    }

    /// A line painted in a mirrored row is registered where the row shows
    /// it, so hovering and a screen reader find it there, not where it was
    /// painted before the flip.
    #[test]
    fn a_line_in_a_mirrored_row_is_registered_where_it_is_seen() {
        for rtl in [true, false] {
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                super::super::mirror::set_rtl(ui.ctx(), rtl);
                let column = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 40.0));
                let mut row = ui.new_child(egui::UiBuilder::new().max_rect(column));
                super::super::mirror::row(&mut row, |ui| {
                    let text = line(
                        ui,
                        "Ada",
                        egui::FontId::proportional(13.0),
                        Color32::WHITE,
                        20.0,
                        1,
                    );
                    let pos = egui::pos2(10.0, 0.0);
                    text.paint(ui, pos, Color32::WHITE);
                    let id = ui
                        .scope_id()
                        .with(("painted-text", pos.x.to_bits(), pos.y.to_bits()));
                    let rect = ui.ctx().read_response(id).unwrap().rect;
                    // Painted 10 points from the left of a 200-point row:
                    // mirrored, it ends 10 points from the right.
                    let expected = if rtl { 190.0 - text.size().x } else { 10.0 };
                    assert!((rect.left() - expected).abs() < 0.01, "rtl {rtl}: {rect:?}");
                });
            });
            output.textures_delta.clear();
        }
    }

    /// A raised frame lies on its edge: one point higher, under its fill, in
    /// the palette's raised-edge colour, with the bubble's lift shadow.
    /// A line of Arabic cut to its width ends with the ellipsis where the
    /// text ends (its left, in a right-to-left line), inside the width, with
    /// whole words before it (#72).
    #[test]
    fn a_cut_right_to_left_line_stays_in_its_width_and_ends_in_an_ellipsis() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for text in [
                "المنصب بتاعك مش هو اللي بيحدد قيمتك في الحياة يا صاحبي",
                "39: المنصب بتاعك مش هو اللي بيحدد قيمتك في الحياة",
            ] {
                let line = line(
                    ui,
                    text,
                    egui::FontId::proportional(13.0),
                    Color32::WHITE,
                    150.0,
                    1,
                );
                let galley = &line.galley;
                assert_eq!(galley.rows.len(), 1, "{text}");
                assert!(galley.size().x <= 150.0, "{text}: {}", galley.size().x);
                let shown = galley.text();
                assert!(shown.ends_with('…'), "{shown}");
                let kept = shown.trim_end_matches('…');
                assert!(text.starts_with(kept), "the start is kept: {shown}");
                // The ellipsis is drawn leftmost: the text ends on the left.
                let row = &galley.rows[0];
                let mark = row.glyphs.iter().find(|glyph| glyph.chr == '…').unwrap();
                assert!(
                    row.glyphs
                        .iter()
                        .filter(|glyph| bidi::is_strong_rtl(glyph.chr))
                        .all(|glyph| glyph.pos.x > mark.pos.x),
                    "{shown}"
                );
                assert_eq!(line.accessible_text, text);
            }
            // A line that fits is left alone.
            let short = line(
                ui,
                "مرحبا",
                egui::FontId::proportional(13.0),
                Color32::WHITE,
                150.0,
                1,
            );
            assert_eq!(short.galley.text(), "مرحبا");
        });
        output.textures_delta.clear();
    }

    #[test]
    fn a_raised_frame_draws_its_edge_under_its_fill() {
        let palette = Palette::dark();
        let ctx = egui::Context::default();
        let mut rect = Rect::NOTHING;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            rect = raised(
                ui,
                &palette,
                egui::Frame::new().fill(palette.surface).inner_margin(8),
                |ui| crate::bidi::label(ui, "x"),
            )
            .response
            .rect;
        });
        output.textures_delta.clear();
        // In paint order, looking inside grouped shapes (a frame groups its
        // shadow with its fill).
        let mut fills: Vec<(Rect, Color32)> = Vec::new();
        let mut pending: Vec<&egui::Shape> = output
            .shapes
            .iter()
            .rev()
            .map(|clipped| &clipped.shape)
            .collect();
        while let Some(shape) = pending.pop() {
            match shape {
                egui::Shape::Vec(shapes) => pending.extend(shapes.iter().rev()),
                egui::Shape::Rect(shape) => fills.push((shape.rect, shape.fill)),
                _ => {}
            }
        }
        let edge = fills
            .iter()
            .position(|(at, fill)| {
                *at == rect.translate(vec2(0.0, -theme::RAISED_EDGE))
                    && *fill == palette.raised_edge(palette.surface)
            })
            .expect("the edge is drawn");
        let body = fills
            .iter()
            .position(|(at, fill)| *at == rect && *fill == palette.surface)
            .expect("the frame is drawn");
        assert!(edge < body, "the edge lies under the fill");
    }

    #[test]
    fn a_tail_squares_its_corner_and_points_toward_the_sender() {
        assert_eq!(bubble_corners(None), CornerRadius::same(BUBBLE_RADIUS));
        let left = bubble_corners(Some(Side::Left));
        assert_eq!((left.nw, left.ne), (0, BUBBLE_RADIUS));
        let right = bubble_corners(Some(Side::Right));
        assert_eq!((right.nw, right.ne), (BUBBLE_RADIUS, 0));

        let rect = Rect::from_min_size(pos2(100.0, 50.0), vec2(200.0, 40.0));
        let palette = Palette::light();
        for (side, outside) in [(Side::Left, 92.0), (Side::Right, 308.0)] {
            let egui::Shape::Vec(shapes) =
                bubble_shape(&palette, rect, palette.bubble_out, Some(side), 2.0, SCREEN)
            else {
                panic!("a bubble is a list of shapes");
            };
            // The tail's tip reaches out of the bubble at its top edge. The
            // tail is the last filled triangle, over its shadow and edge.
            let tip = shapes
                .iter()
                .rev()
                .find_map(|shape| match shape {
                    egui::Shape::Path(path) if path.fill == palette.bubble_out => Some(path),
                    _ => None,
                })
                .into_iter()
                .flat_map(|path| path.points.iter())
                .find(|point| !rect.contains(**point));
            assert_eq!(tip.copied(), Some(pos2(outside, rect.top())));
        }
        // Later messages of a run draw no tail.
        let egui::Shape::Vec(shapes) =
            bubble_shape(&palette, rect, palette.bubble_in, None, 2.0, SCREEN)
        else {
            panic!("a bubble is a list of shapes");
        };
        assert!(
            !shapes
                .iter()
                .any(|shape| matches!(shape, egui::Shape::Path(_)))
        );
    }

    /// WhatsApp's bubbles are drawn exactly as before the Messages balloon
    /// was rebuilt: every shape, point and colour of a tailed and a tailless
    /// bubble, in both palettes, hashes to the value recorded then.
    #[test]
    fn whatsapp_bubbles_are_unchanged() {
        let rect = Rect::from_min_size(pos2(100.5, 50.25), vec2(213.75, 41.5));
        // FNV-1a, stable across toolchains, over every shape's debug text.
        let mut fingerprint: u64 = 0xcbf2_9ce4_8422_2325;
        for palette in [Palette::dark(), Palette::light()] {
            for tail in [None, Some(Side::Left), Some(Side::Right)] {
                for (fill, ppp) in [(palette.bubble_out, 1.0), (palette.bubble_in, 1.5)] {
                    let shape = bubble_shape(&palette, rect, fill, tail, ppp, SCREEN);
                    for byte in format!("{shape:?}").bytes() {
                        fingerprint = (fingerprint ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
                    }
                }
            }
        }
        println!("whatsapp bubble fingerprint {fingerprint:#x}");
        assert_eq!(fingerprint, WHATSAPP_BUBBLES);
    }

    /// The fingerprint [`whatsapp_bubbles_are_unchanged`] recorded.
    const WHATSAPP_BUBBLES: u64 = 0x179b_3424_7615_2b9a;

    /// Every shape-checking test below draws into this view.
    const SCREEN: egui::Rangef = egui::Rangef {
        min: 0.0,
        max: 800.0,
    };

    /// Twice the signed area of `outline`: positive when it runs clockwise
    /// on screen, where y grows down.
    fn twice_area(outline: &[egui::Pos2]) -> f32 {
        (0..outline.len())
            .map(|i| {
                let (a, b) = (outline[i], outline[(i + 1) % outline.len()]);
                a.x * b.y - b.x * a.y
            })
            .sum()
    }

    /// The balloon mirrored back from the left, in the same order, so its
    /// tail is checked as a right one.
    fn as_right(rect: Rect, side: Side, scale: f32) -> Vec<egui::Pos2> {
        let mut outline = messages_balloon(rect, Some(side), scale);
        if side == Side::Left {
            for point in &mut outline {
                point.x = rect.left() + rect.right() - point.x;
            }
            outline.reverse();
        }
        outline
    }

    /// One line of Messages' text and two, at a scale: 29.3 and 44.6 points
    /// high at its own size.
    fn balloons(scale: f32) -> [Rect; 2] {
        [29.3, 44.6]
            .map(|height| Rect::from_min_size(pos2(100.0, 100.0), vec2(180.0, height) * scale))
    }

    /// The tail curls out of the bottom corner exactly as far as Apple's:
    /// its tip 4.7935 points past the body's side and 0.3959 above its
    /// bottom, nothing below the bottom edge or past the other side, and
    /// the side straight down to 7.5 points above the bottom.
    #[test]
    fn messages_tail_reaches_as_far_as_apples() {
        for scale in [1.0, MESSAGES_SCALE, 2.0] {
            for rect in balloons(scale) {
                for side in [Side::Right, Side::Left] {
                    let outline = as_right(rect, side, scale);
                    let tip = outline
                        .iter()
                        .copied()
                        .max_by(|a, b| a.x.total_cmp(&b.x))
                        .unwrap();
                    let expected = pos2(
                        rect.right() + balloon::TIP[0] * scale,
                        rect.bottom() - balloon::TIP[1] * scale,
                    );
                    assert!(
                        tip.distance(expected) < 1e-3,
                        "{side:?} at {scale}: the tip is at {tip:?}, not {expected:?}"
                    );
                    assert!(
                        outline.iter().all(|point| point.y <= rect.bottom() + 1e-3
                            && point.y >= rect.top() - 1e-3
                            && point.x >= rect.left() - 1e-3),
                        "{side:?} at {scale}: the balloon leaves its body's bounds"
                    );
                    // The side: points on the body's edge reach down to the
                    // tail's start and no further.
                    let lowest_on_side = outline
                        .iter()
                        .filter(|point| (point.x - rect.right()).abs() < 1e-3)
                        .map(|point| point.y)
                        .fold(f32::MIN, f32::max);
                    assert!(
                        (lowest_on_side - (rect.bottom() - balloon::TAIL_RISE * scale)).abs()
                            < 1e-3,
                        "{side:?} at {scale}: the side leaves for the tail at {lowest_on_side}"
                    );
                }
                // Without a tail the body is all there is.
                let tailless = messages_balloon(rect, None, scale);
                let right = tailless.iter().map(|p| p.x).fold(f32::MIN, f32::max);
                assert!((right - rect.right()).abs() < 1e-3);
            }
        }
    }

    /// A single line has circular corners of 13.5 points; several lines
    /// Apple's continuous corner, which meets its edges 14 points from the
    /// corner and passes through the joins of its three curves.
    #[test]
    fn messages_corners_are_apples() {
        for scale in [1.0, MESSAGES_SCALE, 2.0] {
            let [single, multiple] = balloons(scale);
            let radius = balloon::PILL_RADIUS * scale;
            let centre = single.left_top() + vec2(radius, radius);
            let corner: Vec<_> = messages_balloon(single, None, scale)
                .into_iter()
                .filter(|point| point.x <= centre.x && point.y <= centre.y)
                .collect();
            assert!(corner.len() > 4, "the corner is a curve");
            for point in &corner {
                // Apple's arc is a cubic, a few thousandths off the circle.
                assert!(
                    (point.distance(centre) - radius).abs() < 0.01 * scale,
                    "{point:?} is off the {radius} point corner"
                );
            }
            let outline = messages_balloon(multiple, None, scale);
            let reach = balloon::CORNER * scale;
            for expected in [
                multiple.left_top() + vec2(0.0, reach),
                multiple.left_top() + vec2(reach, 0.0),
                multiple.right_top() + vec2(-6.767_773, 1.828_331) * scale,
                multiple.right_top() + vec2(-1.828_331, 6.767_773) * scale,
                multiple.left_bottom() + vec2(6.767_773, -1.828_331) * scale,
            ] {
                assert!(
                    outline.iter().any(|point| point.distance(expected) < 1e-3),
                    "the continuous corner misses {expected:?} at {scale}"
                );
            }
            // A taller balloon of several lines keeps the same corners.
            let tall = Rect::from_min_size(multiple.min, vec2(multiple.width(), 300.0));
            assert!(
                messages_balloon(tall, Some(Side::Right), scale)
                    .iter()
                    .any(|point| point.distance(tall.right_top() + vec2(-reach, 0.0)) < 1e-3)
            );
        }
    }

    /// Every balloon, any size, tail or none, is one closed outline that
    /// never crosses itself, runs clockwise, and repeats no point.
    #[test]
    fn messages_balloons_are_simple_closed_outlines() {
        let crosses = |a: egui::Pos2, b: egui::Pos2, c: egui::Pos2, d: egui::Pos2| {
            let turn = |p: egui::Pos2, q: egui::Pos2, r: egui::Pos2| {
                (q - p).x * (r - p).y - (q - p).y * (r - p).x
            };
            let (d1, d2) = (turn(a, b, c), turn(a, b, d));
            let (d3, d4) = (turn(c, d, a), turn(c, d, b));
            d1 * d2 < 0.0 && d3 * d4 < 0.0
        };
        let sizes = [
            vec2(10.0, 10.0),
            vec2(30.0, 20.0),
            vec2(36.0, 32.7),
            vec2(400.0, 32.7),
            vec2(60.0, 49.8),
            vec2(420.0, 240.0),
        ];
        for scale in [1.0, MESSAGES_SCALE, 2.0] {
            for size in sizes {
                let rect = Rect::from_min_size(pos2(12.5, 40.25), size);
                for tail in [None, Some(Side::Left), Some(Side::Right)] {
                    let outline = messages_balloon(rect, tail, scale);
                    let n = outline.len();
                    assert!(n >= 8, "{size:?} {tail:?}: {n} points");
                    assert!(
                        twice_area(&outline) > 0.0,
                        "{size:?} {tail:?}: not clockwise"
                    );
                    for i in 0..n {
                        assert!(
                            outline[i].distance(outline[(i + 1) % n]) > 1e-5,
                            "{size:?} {tail:?}: a point repeats at {i}"
                        );
                        for j in i + 2..n {
                            if (j + 1) % n == i {
                                continue;
                            }
                            assert!(
                                !crosses(
                                    outline[i],
                                    outline[(i + 1) % n],
                                    outline[j],
                                    outline[(j + 1) % n]
                                ),
                                "{size:?} {tail:?} at {scale}: edges {i} and {j} cross"
                            );
                        }
                    }
                }
            }
        }
    }

    /// The balloon grows with the text it holds: at twice the scale, a body
    /// twice the size has a tail reaching twice as far and four times the
    /// area. ZapFast's scale is its text size over Messages' 13 points.
    #[test]
    fn messages_balloons_scale_with_text_size() {
        assert_eq!(MESSAGES_SCALE, MESSAGE_TEXT_SIZE / MESSAGES_TEXT_SIZE);
        assert_eq!(
            MESSAGES_BUBBLE_RADIUS,
            (balloon::PILL_RADIUS * MESSAGES_SCALE).round() as u8
        );
        for (rect, tail) in balloons(1.0).into_iter().zip([Some(Side::Right), None]) {
            let small = messages_balloon(rect, tail, 1.0);
            let big = messages_balloon(Rect::from_min_size(rect.min, rect.size() * 2.0), tail, 2.0);
            let ratio = twice_area(&big) / twice_area(&small);
            assert!((ratio - 4.0).abs() < 0.02, "{ratio}");
            let reach = |outline: &[egui::Pos2]| {
                outline.iter().map(|p| p.x).fold(f32::MIN, f32::max) - rect.left()
            };
            assert!((reach(&big) - 2.0 * reach(&small)).abs() < 1e-3);
        }
    }

    /// The outline is filled exactly, concave notch and all: its triangles
    /// cover its area and no more, every point has a filled vertex and a
    /// clear one just outside, a feather one pixel wide at every scale, all
    /// in one mesh so nothing can open between tail and body. Tailless
    /// balloons are meshes too.
    #[test]
    fn messages_balloons_are_filled_as_their_outline() {
        let palette = Palette::messages();
        let rect = Rect::from_min_size(pos2(100.0, 100.0), vec2(200.0, 34.0));
        for tail in [Some(Side::Right), Some(Side::Left), None] {
            let outline = messages_balloon(rect, tail, MESSAGES_SCALE);
            let area = |a: egui::Pos2, b: egui::Pos2, c: egui::Pos2| {
                ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs() / 2.0
            };
            // The fill's triangles: those among the inner vertices, which
            // are even, apart from the feathered edge strip's.
            let fill = fill_outline(&outline, |_| Color32::WHITE, 1.0);
            let triangles: Vec<[u32; 3]> = fill
                .indices
                .chunks(3)
                .filter(|t| t.iter().all(|i| i % 2 == 0))
                .map(|t| [t[0] / 2, t[1] / 2, t[2] / 2])
                .collect();
            assert_eq!(triangles.len(), outline.len() - 2);
            let covered: f32 = triangles
                .iter()
                .map(|t| {
                    area(
                        outline[t[0] as usize],
                        outline[t[1] as usize],
                        outline[t[2] as usize],
                    )
                })
                .sum();
            let polygon = twice_area(&outline) / 2.0;
            assert!(
                (covered - polygon).abs() < 0.5,
                "{tail:?}: {covered} for {polygon}"
            );
            for ppp in [1.0, 1.25, 1.5, 2.0] {
                let egui::Shape::Mesh(mesh) =
                    bubble_shape(&palette, rect, palette.bubble_in, tail, ppp, SCREEN)
                else {
                    panic!("a Messages balloon is one mesh");
                };
                assert_eq!(mesh.vertices.len(), outline.len() * 2);
                for (pair, point) in mesh.vertices.chunks(2).zip(&outline) {
                    assert_eq!(pair[0].color, palette.bubble_in);
                    assert_eq!(pair[1].color, Color32::TRANSPARENT);
                    // Half a pixel either side of the outline, wider only
                    // where a sharp corner keeps the strip's width.
                    let inner = pair[0].pos.distance(*point) * ppp;
                    let outer = pair[1].pos.distance(*point) * ppp;
                    assert!((0.499..=1.001).contains(&inner), "{inner} at {ppp}");
                    assert!((inner - outer).abs() < 1e-3, "{inner} and {outer}");
                }
                // The fill uses only filled vertices, so it meets the
                // feather along shared edges.
                let strip = 6 * outline.len();
                assert!(mesh.indices[strip..].iter().all(|index| index % 2 == 0));
            }
        }
    }

    /// Your own balloons shade from the palette's colour at the top of the
    /// view to Messages' deeper one at its bottom; others' stay flat, and
    /// WhatsApp's palettes have no gradient.
    #[test]
    fn messages_own_balloons_shade_down_the_view() {
        for palette in [Palette::messages(), Palette::messages_light()] {
            let (top, bottom) = palette.bubble_out_gradient().expect("a gradient");
            assert_eq!(top, palette.bubble_out);
            let at = |y: f32| Rect::from_min_size(pos2(100.0, y), vec2(200.0, 34.0));
            let colour = |rect: Rect, fill: Color32| {
                let egui::Shape::Mesh(mesh) =
                    bubble_shape(&palette, rect, fill, Some(Side::Right), 2.0, SCREEN)
                else {
                    panic!("a Messages balloon is one mesh");
                };
                mesh.vertices[0].color
            };
            let high = colour(at(0.0), palette.bubble_out);
            let low = colour(at(SCREEN.max - 34.0), palette.bubble_out);
            assert_eq!(colour(at(-200.0), palette.bubble_out), top);
            assert!(high != low && low != top);
            let lum = |c: Color32| u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b());
            assert!(lum(low) < lum(high), "deeper toward the bottom");
            assert_eq!(colour(at(SCREEN.max + 200.0), palette.bubble_out), bottom);
            assert_eq!(colour(at(400.0), palette.bubble_in), palette.bubble_in);
        }
        assert_eq!(Palette::dark().bubble_out_gradient(), None);
        assert_eq!(Palette::light().bubble_out_gradient(), None);
    }

    /// The ink of a count's digits sits in the middle of its badge, not
    /// low, as centring the font's line box left it.
    #[test]
    fn a_badge_count_sits_in_the_middle_of_its_badge() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let palette = Palette::light();
        let at = pos2(60.0, 40.0);
        let icon = Rect::from_min_size(pos2(100.0, 100.0), vec2(24.0, 24.0));
        let mut ring = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            badge(ui, &palette, at, 2, false);
            ring = Some(icon_badge(ui, &palette, icon, 2, None, 400.0));
        });
        output.textures_delta.clear();
        let ink: Vec<f32> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => {
                    let row = text.galley.rows.first()?;
                    let glyph = row.row.glyphs.first()?;
                    let top = text.pos.y + row.pos.y + glyph.pos.y + glyph.uv_rect.offset.y;
                    Some(top + glyph.uv_rect.size.y / 2.0)
                }
                _ => None,
            })
            .collect();
        assert_eq!(ink.len(), 2, "both badges draw their count");
        let icon_middle = ring.expect("drawn").center().y;
        for (middle, centre) in ink.into_iter().zip([at.y, icon_middle]) {
            assert!(
                (middle - centre).abs() <= 1.0,
                "the digits' middle {middle} is off the badge's {centre}"
            );
        }
    }

    /// The knob radius and the track outline a switch paints in one state.
    fn switch_shapes(on: bool) -> (f32, f32) {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        // The look draws ZapFast's switch; `theme::apply` sets it in the app.
        crate::ui::look::install(&ctx, &crate::theme::Palette::light());
        let mut value = on;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            switch(ui, &mut value);
        });
        output.textures_delta.clear();
        let mut knob = 0.0_f32;
        let mut outline = 0.0_f32;
        for clipped in &output.shapes {
            match &clipped.shape {
                egui::Shape::Circle(circle) => knob = knob.max(circle.radius),
                egui::Shape::Rect(rect) => outline = outline.max(rect.stroke.width),
                _ => {}
            }
        }
        (knob, outline)
    }

    /// On and off differ in shape, not only in colour (WCAG 1.4.1).
    #[test]
    fn a_switch_shows_its_state_without_colour() {
        let (off_knob, off_outline) = switch_shapes(false);
        let (on_knob, on_outline) = switch_shapes(true);
        assert!(off_outline > 0.0, "the off track is outlined");
        assert_eq!(on_outline, 0.0, "the on track is filled, not outlined");
        assert!(on_knob > off_knob, "the knob grows when on");
    }

    /// A chip's count is of chats, and a screen reader hears it as such, in
    /// this language's own plural form. No catalog translates these yet, so
    /// the lookup answers English.
    #[test]
    fn a_chip_count_is_read_as_unread_chats_in_the_interface_language() {
        use crate::i18n::Locale;
        assert_eq!(unread_chats_label(Locale::Dutch, "All", 0), "All");
        for count in [1usize, 3] {
            let unread = crate::i18n::ngettext(
                Locale::Dutch,
                "{} unread chat",
                "{} unread chats",
                count as u32,
            )
            .replace("{}", &count.to_string());
            assert_eq!(
                unread_chats_label(Locale::Dutch, "Unread", count),
                format!("Unread, {unread}")
            );
        }
    }

    /// What a screen reader is told about a chip: its name and whether it
    /// is selected, read from the tree of one frame.
    fn chip_said(
        draw: impl Fn(&mut egui::Ui) -> egui::Response,
    ) -> (String, Option<egui::accesskit::Toggled>) {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.enable_accesskit();
        let mut chip = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| chip = Some(draw(ui)));
        output.textures_delta.clear();
        let id = chip.expect("the chip").id.accesskit_id();
        let tree = output
            .platform_output
            .accesskit_update
            .expect("the tree of one frame");
        let node = &tree
            .nodes
            .iter()
            .find(|(node_id, _)| *node_id == id)
            .expect("the chip's node")
            .1;
        (node.label().unwrap_or_default().to_owned(), node.toggled())
    }

    /// Every chip tells a screen reader its name and whether it is selected,
    /// as it did before their counts were translated. A chip that counts
    /// something other than unread chats says its count as a plain number; a
    /// chip that counts unread chats says so. No catalog translates these
    /// yet, so the lookup answers English.
    #[test]
    fn a_chip_tells_a_screen_reader_its_name_and_state() {
        use crate::i18n::Locale;
        use egui::accesskit::Toggled;
        let palette = crate::theme::Palette::light();
        let links = chip_said(|ui| filter_chip(ui, &palette, "Links", 12, true));
        assert_eq!(links, ("Links, 12".to_owned(), Some(Toggled::True)));
        let missed = chip_said(|ui| filter_chip(ui, &palette, "Missed", 0, false));
        assert_eq!(missed, ("Missed".to_owned(), Some(Toggled::False)));
        let unread =
            chip_said(|ui| unread_chip(ui, Locale::English, &palette, None, "Unread", 3, false));
        assert_eq!(
            unread,
            ("Unread, 3 unread chats".to_owned(), Some(Toggled::False))
        );
    }

    /// The unread count, however many digits it has, and the dot of a chat
    /// marked unread end where they are told to.
    #[test]
    fn unread_badges_end_flush_with_the_right_edge() {
        let palette = crate::theme::Palette::dark();
        let right = 240.0;
        let paint = |count: u32| {
            let ctx = egui::Context::default();
            let mut width = 0.0;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let at = pos2(right, 40.0);
                width = unread_indicator_right(ui, &palette, at, count, true, false);
            });
            output.textures_delta.clear();
            let badge = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(pill) if pill.fill == palette.accent => Some(pill.rect),
                    egui::Shape::Circle(dot) if dot.fill == palette.accent => Some(
                        Rect::from_center_size(dot.center, Vec2::splat(dot.radius * 2.0)),
                    ),
                    _ => None,
                })
                .expect("a badge");
            assert!((badge.right() - right).abs() < 0.01, "{count}: {badge:?}");
            assert!((badge.width() - width).abs() < 0.01, "{count}: {badge:?}");
            width
        };
        let widths = [0, 3, 14, 150].map(paint);
        assert!(widths.is_sorted() && widths[3] > widths[1], "{widths:?}");
    }
}
