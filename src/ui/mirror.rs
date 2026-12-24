//! Mirroring hand-painted parts of the interface for a right-to-left
//! language.
//!
//! Rows such as the chat list's are painted at coordinates measured from
//! their left edge, and answer clicks as one area. [`mirrored`] lets such a
//! row paint as it always has, then flips what it painted about the middle of
//! its column: the avatar moves to the right, the time to the left. Text and
//! pictures move but are not flipped themselves, so words still read, and a
//! line that began at the left edge now ends at the right one, right-aligned.
//!
//! Only parts that answer the pointer as a whole may be mirrored this way: a
//! button inside would still be hit at its unmirrored place.

use egui::epaint::{ClippedShape, Shape};
use egui::layers::ShapeIdx;
use egui::{Pos2, Rect, pos2};

/// Records for this frame whether the interface is mirrored, so code that
/// is handed only a `Ui` can ask [`rtl`].
pub fn set_rtl(ctx: &egui::Context, rtl: bool) {
    ctx.data_mut(|data| data.insert_temp(rtl_id(), rtl));
}

/// Whether the interface is mirrored this frame, as [`set_rtl`] recorded.
pub fn rtl(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(rtl_id()))
        .unwrap_or(false)
}

fn rtl_id() -> egui::Id {
    egui::Id::unique("mirror-rtl")
}

/// [`mirrored`] when the interface is mirrored this frame.
pub fn row<R>(ui: &mut egui::Ui, paint: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let on = rtl(ui.ctx());
    mirrored(ui, on, paint)
}

/// A row laid out from its start to its end: left to right, or right to
/// left when `rtl` mirrors the interface.
pub fn start_to_end(rtl: bool, align: egui::Align) -> egui::Layout {
    if rtl {
        egui::Layout::right_to_left(align)
    } else {
        egui::Layout::left_to_right(align)
    }
}

/// A row laid out from its end back to its start, such as the buttons at
/// the end of a header.
pub fn end_to_start(rtl: bool, align: egui::Align) -> egui::Layout {
    start_to_end(!rtl, align)
}

/// [`egui::Ui::horizontal`] in the reading direction: from the right when
/// `rtl` mirrors the interface.
pub fn horizontal<R>(
    ui: &mut egui::Ui,
    rtl: bool,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, start_to_end(rtl, egui::Align::Center), add)
}

/// Runs `add` in a column aligned to the reading start: the right when the
/// interface is mirrored. egui starts a [`egui::Ui::horizontal`] row from
/// the side its parent aligns to, so the rows inside follow.
pub fn column<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    if rtl(ui.ctx()) {
        ui.with_layout(egui::Layout::top_down(egui::Align::Max), add)
            .inner
    } else {
        add(ui)
    }
}

/// A row laid out from its end, in the direction `ui` reads: the buttons
/// at the end of a header. From the right, unless `ui` reads right to left.
pub fn from_end(ui: &egui::Ui, align: egui::Align) -> egui::Layout {
    end_to_start(ui.layout().prefer_right_to_left(), align)
}

/// A row laid out from its start, in the interface's reading direction:
/// what fills the rest of a row after [`from_end`] laid out its end.
pub fn from_start(ui: &egui::Ui, align: egui::Align) -> egui::Layout {
    start_to_end(rtl(ui.ctx()), align)
}

/// A top-down layout aligned to the side `ui` reads from.
pub fn down(ui: &egui::Ui) -> egui::Layout {
    egui::Layout::top_down(if ui.layout().prefer_right_to_left() {
        egui::Align::Max
    } else {
        egui::Align::Min
    })
}

/// A top-down layout aligned to the reading end: a control column at the
/// end of a settings row.
pub fn down_to_end(ui: &egui::Ui) -> egui::Layout {
    egui::Layout::top_down(if rtl(ui.ctx()) {
        egui::Align::Min
    } else {
        egui::Align::Max
    })
}

/// [`egui::Ui::vertical`] that keeps the reading direction of its parent:
/// inside a row or column laid out from the right, it aligns to the right
/// too, so the rows inside it do.
pub fn vertical<R>(
    ui: &mut egui::Ui,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let layout = down(ui);
    ui.scope_builder(egui::UiBuilder::new().layout(layout), add)
}

/// `icon` pointing the other way in a mirrored interface, when it points
/// along the reading direction: Back points right in Arabic.
pub fn icon(icon: crate::theme::Icon, rtl: bool) -> crate::theme::Icon {
    use crate::theme::Icon;
    if !rtl {
        return icon;
    }
    match icon {
        Icon::ArrowLeft => Icon::ArrowRight,
        Icon::ArrowRight => Icon::ArrowLeft,
        Icon::ChevronLeft => Icon::ChevronRight,
        Icon::ChevronRight => Icon::ChevronLeft,
        Icon::Undo => Icon::Redo,
        Icon::Redo => Icon::Undo,
        other => other,
    }
}

/// Runs `paint`, then mirrors what it painted about the middle of `ui`'s
/// width when `on` is set. Inside another mirrored row on the same layer it
/// just paints, since that row flips everything once it is done.
pub fn mirrored<R>(ui: &mut egui::Ui, on: bool, paint: impl FnOnce(&mut egui::Ui) -> R) -> R {
    match Flip::of(ui, on) {
        Some(flip) => flip.after(|| paint(ui)),
        None => paint(ui),
    }
}

/// A [`mirrored`] row taken apart, for a row that something other than a
/// [`egui::Ui`] paints, such as a menu: where to flip, then
/// [`Flip::after`] painting.
pub struct Flip {
    ctx: egui::Context,
    layer: egui::LayerId,
    axis: f32,
}

impl Flip {
    /// The flip of what is painted next in `ui`, about the middle of its
    /// width; `None` unless `on`, or inside a mirrored row already.
    pub fn of(ui: &egui::Ui, on: bool) -> Option<Self> {
        let layer = ui.layer_id();
        if !on || in_frame(ui.ctx(), layer) {
            return None;
        }
        let column = ui.max_rect();
        Some(Self {
            ctx: ui.ctx().clone(),
            layer,
            axis: column.left() + column.right(),
        })
    }

    /// Runs `paint`, then mirrors what it painted.
    pub fn after<R>(self, paint: impl FnOnce() -> R) -> R {
        let Self { ctx, layer, axis } = self;
        flip(&ctx, layer, axis, paint)
    }
}

fn flip<R>(ctx: &egui::Context, layer: egui::LayerId, axis: f32, paint: impl FnOnce() -> R) -> R {
    let start = next_index(ctx, layer);
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Frames>(frames_id())
            .0
            .push(Frame {
                layer,
                axis,
                units: Vec::new(),
                kept: Vec::new(),
            });
    });
    let result = paint();
    let frame = ctx
        .data_mut(|data| data.get_temp_mut_or_default::<Frames>(frames_id()).0.pop())
        .expect("the frame pushed above");
    ctx.graphics_mut(|graphics| {
        let list = graphics.entry(layer);
        let end = list.next_idx().0;
        let mut index = start;
        while index < end {
            if let Some(kept) = frame.kept.iter().find(|kept| kept.start == index) {
                index = kept.end.max(index + 1);
            } else if let Some(unit) = frame.units.iter().find(|unit| unit.start == index) {
                // A unit moves as one block, keeping its own layout.
                let mut bounds = Rect::NOTHING;
                for at in unit.clone() {
                    list.mutate_shape(ShapeIdx(at), |clipped| {
                        bounds = bounds.union(layout_bounds(&clipped.shape));
                    });
                }
                let shift = if bounds.is_positive() {
                    mirror_x(bounds.right(), axis) - bounds.left()
                } else {
                    0.0
                };
                for at in unit.clone() {
                    list.mutate_shape(ShapeIdx(at), |clipped| {
                        clipped.clip_rect = mirror_rect(clipped.clip_rect, axis);
                        clipped.shape.translate(egui::vec2(shift, 0.0));
                    });
                }
                index = unit.end.max(index + 1);
            } else {
                list.mutate_shape(ShapeIdx(index), |clipped| mirror_clipped(clipped, axis));
                index += 1;
            }
        }
    });
    result
}

/// Adds a self-contained widget, then mirrors it within its own rect when
/// the interface is mirrored: a switch is on with its knob at the left.
pub fn in_place(
    ui: &mut egui::Ui,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let layer = ui.layer_id();
    if !rtl(ui.ctx()) || in_frame(ui.ctx(), layer) {
        return add(ui);
    }
    let start = next_index(ui.ctx(), layer);
    let response = add(ui);
    let axis = response.rect.left() + response.rect.right();
    ui.ctx().graphics_mut(|graphics| {
        let list = graphics.entry(layer);
        for index in start..list.next_idx().0 {
            list.mutate_shape(ShapeIdx(index), |clipped| match &mut clipped.shape {
                // A check mark is an open line, which moves but still reads
                // as a check.
                Shape::Path(path) if !path.closed => {
                    let bounds = Rect::from_points(&path.points);
                    let shift = mirror_x(bounds.right(), axis) - bounds.left();
                    for point in &mut path.points {
                        point.x += shift;
                    }
                }
                shape => mirror_shape(shape, axis),
            });
        }
    });
    response
}

/// Shows a combo box with its arrow at the reading end and what is picked at
/// the start, as [`in_place`] mirrors any other widget. The list it opens is
/// on a layer of its own and mirrors its rows itself.
pub fn combo<R>(
    ui: &mut egui::Ui,
    combo: egui::ComboBox,
    list: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::Response {
    in_place(ui, |ui| combo.show_ui(ui, list).response)
}

/// Paints `paint` as one unit: inside [`mirrored`], what it paints moves as a
/// block instead of piece by piece, so a line's colour emoji stay over the
/// words they belong to. Outside, it just paints.
pub fn unit<R>(ui: &egui::Ui, paint: impl FnOnce() -> R) -> R {
    let layer = ui.layer_id();
    let active = ui.ctx().data_mut(|data| {
        data.get_temp_mut_or_default::<Frames>(frames_id())
            .0
            .last()
            .is_some_and(|frame| frame.layer == layer)
    });
    if !active {
        return paint();
    }
    let start = next_index(ui.ctx(), layer);
    let result = paint();
    let end = next_index(ui.ctx(), layer);
    ui.ctx().data_mut(|data| {
        if let Some(frame) = data
            .get_temp_mut_or_default::<Frames>(frames_id())
            .0
            .last_mut()
        {
            // A unit inside another is already part of it.
            if !frame
                .units
                .iter()
                .any(|unit| unit.start <= start && end <= unit.end)
            {
                frame
                    .units
                    .retain(|unit| !(start <= unit.start && unit.end <= end));
                frame.units.push(start..end);
            }
        }
    });
    result
}

/// Where `rect` ends up once the [`mirrored`] row around it is flipped: for
/// a widget of its own inside such a row, which must be placed, and hit,
/// where it is seen. Paint it in [`kept`] so the flip leaves it there.
/// Outside a mirrored row, `rect` itself.
pub fn place(ui: &egui::Ui, rect: Rect) -> Rect {
    let layer = ui.layer_id();
    ui.ctx()
        .data_mut(|data| {
            data.get_temp_mut_or_default::<Frames>(frames_id())
                .0
                .last()
                .filter(|frame| frame.layer == layer)
                .map(|frame| frame.axis)
        })
        .map_or(rect, |axis| mirror_rect(rect, axis))
}

/// Paints `paint` where it is, untouched by the [`mirrored`] row around it:
/// a widget placed with [`place`].
pub fn kept<R>(ui: &egui::Ui, paint: impl FnOnce() -> R) -> R {
    let layer = ui.layer_id();
    let start = next_index(ui.ctx(), layer);
    let result = paint();
    let end = next_index(ui.ctx(), layer);
    ui.ctx().data_mut(|data| {
        if let Some(frame) = data
            .get_temp_mut_or_default::<Frames>(frames_id())
            .0
            .last_mut()
            .filter(|frame| frame.layer == layer)
        {
            frame.kept.push(start..end);
        }
    });
    result
}

/// The mirroring in progress, innermost last.
#[derive(Clone, Default)]
struct Frames(Vec<Frame>);

#[derive(Clone)]
struct Frame {
    layer: egui::LayerId,
    /// Twice the x of the line the frame mirrors about.
    axis: f32,
    /// Ranges of shape indices that move as one block.
    units: Vec<std::ops::Range<usize>>,
    /// Ranges of shape indices already painted where they belong.
    kept: Vec<std::ops::Range<usize>>,
}

/// Whether a [`mirrored`] row on `layer` is being painted.
fn in_frame(ctx: &egui::Context, layer: egui::LayerId) -> bool {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Frames>(frames_id())
            .0
            .last()
            .is_some_and(|frame| frame.layer == layer)
    })
}

fn frames_id() -> egui::Id {
    egui::Id::unique("mirror-frames")
}

fn next_index(ctx: &egui::Context, layer: egui::LayerId) -> usize {
    ctx.graphics(|graphics| graphics.get(layer).map_or(0, |list| list.next_idx().0))
}

/// Where `shape` takes room: a text's laid-out box, spaces included, so a
/// label's trailing space still parts it from what follows; anything else's
/// ink.
fn layout_bounds(shape: &Shape) -> Rect {
    match shape {
        Shape::Text(text) => text.galley.rect.translate(text.pos.to_vec2()),
        Shape::Vec(shapes) => shapes
            .iter()
            .map(layout_bounds)
            .fold(Rect::NOTHING, Rect::union),
        other => other.visual_bounding_rect(),
    }
}

fn mirror_clipped(clipped: &mut ClippedShape, axis: f32) {
    clipped.clip_rect = mirror_rect(clipped.clip_rect, axis);
    mirror_shape(&mut clipped.shape, axis);
}

/// `x` reflected about the vertical line at `axis / 2`.
fn mirror_x(x: f32, axis: f32) -> f32 {
    axis - x
}

fn mirror_pos(pos: Pos2, axis: f32) -> Pos2 {
    pos2(mirror_x(pos.x, axis), pos.y)
}

fn mirror_rect(rect: Rect, axis: f32) -> Rect {
    if !rect.is_finite() {
        return rect;
    }
    Rect::from_x_y_ranges(
        mirror_x(rect.right(), axis)..=mirror_x(rect.left(), axis),
        rect.y_range(),
    )
}

/// Mirrors where `shape` sits. Text and textures keep their own drawing.
pub(crate) fn mirror_shape(shape: &mut Shape, axis: f32) {
    match shape {
        Shape::Noop => {}
        Shape::Vec(shapes) => {
            for shape in shapes {
                mirror_shape(shape, axis);
            }
        }
        Shape::Circle(circle) => circle.center = mirror_pos(circle.center, axis),
        Shape::Ellipse(ellipse) => ellipse.center = mirror_pos(ellipse.center, axis),
        Shape::LineSegment { points, .. } => {
            for point in points {
                *point = mirror_pos(*point, axis);
            }
        }
        Shape::Path(path) => {
            for point in &mut path.points {
                *point = mirror_pos(*point, axis);
            }
        }
        Shape::Band(band) => {
            for point in &mut band.points {
                point.x = mirror_x(point.x, axis);
            }
            // The samples stay sorted by x.
            band.points.reverse();
        }
        Shape::Rect(rect) => {
            rect.rect = mirror_rect(rect.rect, axis);
            let radius = &mut rect.corner_radius;
            std::mem::swap(&mut radius.nw, &mut radius.ne);
            std::mem::swap(&mut radius.sw, &mut radius.se);
        }
        Shape::Text(text) => {
            // The galley keeps its glyphs; only its box moves.
            let bounds = text.galley.rect;
            let left = mirror_x(text.pos.x + bounds.right(), axis);
            text.pos.x = left - bounds.left();
        }
        Shape::Mesh(mesh) => {
            let mesh = std::sync::Arc::make_mut(mesh);
            if mesh.texture_id == egui::TextureId::default() {
                // Untextured: gradients and shapes, mirrored point by point.
                for vertex in &mut mesh.vertices {
                    vertex.pos = mirror_pos(vertex.pos, axis);
                }
            } else {
                // A picture or an icon moves as a whole and is not flipped.
                let bounds = mesh.calc_bounds();
                let shift = mirror_x(bounds.right(), axis) - bounds.left();
                for vertex in &mut mesh.vertices {
                    vertex.pos.x += shift;
                }
            }
        }
        Shape::QuadraticBezier(curve) => {
            for point in &mut curve.points {
                *point = mirror_pos(*point, axis);
            }
        }
        Shape::CubicBezier(curve) => {
            for point in &mut curve.points {
                *point = mirror_pos(*point, axis);
            }
        }
        Shape::Callback(callback) => callback.rect = mirror_rect(callback.rect, axis),
        Shape::Clear(rect) => *rect = mirror_rect(*rect, axis),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rect_moves_to_the_other_side_with_its_corners() {
        let mut shape = Shape::Rect(egui::epaint::RectShape::filled(
            Rect::from_min_max(pos2(10.0, 0.0), pos2(30.0, 10.0)),
            egui::CornerRadius {
                nw: 4,
                ne: 0,
                sw: 2,
                se: 0,
            },
            egui::Color32::RED,
        ));
        mirror_shape(&mut shape, 100.0);
        let Shape::Rect(rect) = shape else {
            unreachable!()
        };
        assert_eq!(
            rect.rect,
            Rect::from_min_max(pos2(70.0, 0.0), pos2(90.0, 10.0))
        );
        assert_eq!((rect.corner_radius.ne, rect.corner_radius.se), (4, 2));
    }

    #[test]
    fn text_keeps_its_glyphs_and_ends_where_it_began() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            use crate::bidi::PainterExt as _;
            let galley = ui.painter().bidi_layout_no_wrap(
                "Ada".to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            );
            let width = galley.rect.width();
            let mut shape = Shape::galley(pos2(10.0, 0.0), galley, egui::Color32::WHITE);
            mirror_shape(&mut shape, 200.0);
            let Shape::Text(text) = shape else {
                unreachable!()
            };
            // It began 10 points from the left; it ends 10 from the right.
            assert!((text.pos.x + width - 190.0).abs() < 0.01);
        });
        output.textures_delta.clear();
    }

    /// Paints a 20-point red rect 10 points from the left of a 200-point
    /// row, through `wrap`, and gives where it ended up.
    fn painted_rect(rtl: bool, wrap: impl FnOnce(&mut egui::Ui, &dyn Fn(&mut egui::Ui))) -> Rect {
        let ctx = egui::Context::default();
        let mut found = Rect::NOTHING;
        let mut wrap = Some(wrap);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            set_rtl(ui.ctx(), rtl);
            let column = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(200.0, 40.0));
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(column));
            let layer = row.layer_id();
            let start = next_index(row.ctx(), layer);
            let paint = |ui: &mut egui::Ui| {
                ui.painter().rect_filled(
                    Rect::from_min_size(pos2(10.0, 0.0), egui::vec2(20.0, 10.0)),
                    0.0,
                    egui::Color32::RED,
                );
            };
            if let Some(wrap) = wrap.take() {
                wrap(&mut row, &paint);
            }
            row.ctx().graphics_mut(|graphics| {
                graphics
                    .entry(layer)
                    .mutate_shape(ShapeIdx(start), |clipped| {
                        found = clipped.shape.visual_bounding_rect();
                    });
            });
        });
        output.textures_delta.clear();
        found
    }

    #[test]
    fn a_mirrored_row_paints_its_start_on_the_right() {
        let flipped = painted_rect(true, |ui, paint| row(ui, |ui| paint(ui)));
        assert_eq!(flipped.x_range(), egui::Rangef::new(170.0, 190.0));
        let kept = painted_rect(false, |ui, paint| row(ui, |ui| paint(ui)));
        assert_eq!(kept.x_range(), egui::Rangef::new(10.0, 30.0));
    }

    #[test]
    fn a_row_inside_a_row_is_mirrored_once() {
        let rect = painted_rect(true, |ui, paint| row(ui, |ui| row(ui, |ui| paint(ui))));
        assert_eq!(rect.x_range(), egui::Rangef::new(170.0, 190.0));
    }

    /// Mirrored, a check box is on the right of its words with its check mark
    /// still a check, and a combo box's arrow is on the left.
    #[test]
    fn check_boxes_and_combo_boxes_are_mirrored_in_place() {
        fn flat<'a>(shape: &'a Shape, out: &mut Vec<&'a Shape>) {
            match shape {
                Shape::Vec(shapes) => shapes.iter().for_each(|shape| flat(shape, out)),
                shape => out.push(shape),
            }
        }
        for rtl in [false, true] {
            let ctx = egui::Context::default();
            for combo_box in [false, true] {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    set_rtl(ui.ctx(), rtl);
                    if combo_box {
                        let widget = egui::ComboBox::from_id_salt("combo")
                            .selected_text("picked")
                            .width(200.0);
                        combo(ui, widget, |_| {});
                    } else {
                        in_place(ui, |ui| ui.checkbox(&mut true, crate::bidi::atom("words")));
                    }
                });
                output.textures_delta.clear();
                let mut shapes = Vec::new();
                for clipped in &output.shapes {
                    flat(&clipped.shape, &mut shapes);
                }
                let text = shapes
                    .iter()
                    .find_map(|shape| match shape {
                        Shape::Text(text) => {
                            Some(text.galley.rect.translate(text.pos.to_vec2()).center().x)
                        }
                        _ => None,
                    })
                    .expect("the words");
                let mark = shapes
                    .iter()
                    .find_map(|shape| match shape {
                        Shape::Path(path) => Some(&path.points),
                        _ => None,
                    })
                    .expect("the check or the arrow");
                let start = if combo_box { !rtl } else { rtl };
                assert_eq!(mark[0].x > text, start, "{rtl} {combo_box}");
                if !combo_box {
                    assert!(mark[0].x < mark[2].x && mark[0].y > mark[2].y);
                }
            }
        }
    }

    #[test]
    fn a_kept_widget_stays_where_it_was_placed() {
        let rect = painted_rect(true, |ui, paint| {
            row(ui, |ui| {
                let at = place(
                    ui,
                    Rect::from_min_size(pos2(170.0, 0.0), egui::vec2(20.0, 10.0)),
                );
                assert_eq!(at.x_range(), egui::Rangef::new(10.0, 30.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
                kept(ui, || paint(&mut child));
            });
        });
        assert_eq!(rect.x_range(), egui::Rangef::new(10.0, 30.0));
    }
}
