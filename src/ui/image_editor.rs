//! Draws on, crops and turns a staged picture over the whole window, before
//! it is sent.

use egui::emath::GuiRounding as _;
use egui::{Align, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

use super::{mirror, widgets};
use crate::app::{App, Pending};
use crate::bidi::ResponseExt as _;
use crate::model::{
    Action, BlockColours, Brush, CropEdge, GripKind, Ink, Mark, MarkChange, PictureCrop,
    PictureEdit, PictureFile, PictureSource, PictureTool, Placed, Point, Thickness, Typing,
    TypingEnd,
};
use crate::theme::{self, Icon};

/// Room left around the cropper, in points.
const MARGIN: f32 = 28.0;
/// The room left in a narrow window, where every point counts.
const NARROW_MARGIN: f32 = 12.0;
/// Height of the row of controls above and below the picture.
const BAR: f32 = 44.0;
/// The narrowest room that still takes the inks and the bottom row's
/// buttons on one row; narrower, they stack.
const ONE_ROW: f32 = 600.0;
/// Side of a corner or edge handle, in points.
const HANDLE: f32 = 13.0;
/// How far around a handle a drag still counts as gripping it.
const GRIP: f32 = 22.0;
/// The crop's border, in points.
const BORDER: f32 = 2.0;
/// The round button that keeps the edit, like the composer's send button.
const KEEP: f32 = 36.0;
/// Side of a tool, ink or thickness choice.
const CHOICE: f32 = 30.0;
/// The top row's width: the tools, then the close and keep buttons.
const TOP_ROW: f32 = PictureTool::ALL.len() as f32 * (CHOICE + TOOL_GAP) + 2.0 * BAR;
const TOOL_GAP: f32 = 2.0;
/// How far above a placed mark its turning handle stands, in points.
const TURN_ARM: f32 = 26.0;
/// How far outside the picture a placed mark's handles may stand, in points.
const HANDLE_ROOM: f32 = 12.0;
/// New text's size, as a share of the picture's longer side.
const TEXT_SHARE: f32 = 0.06;
/// How far the pointer moves, in points, before a pen takes another point.
const PEN_STEP: f32 = 1.5;

/// A change asked for by the controls under the picture. It is recorded while
/// the window is drawn and applied afterwards, so the edit is not consumed
/// from inside the closure that borrows it.
#[derive(Clone, Copy)]
enum Change {
    Reset,
    Turn { clockwise: bool },
    Undo,
    Redo,
}

/// The cropper's layer.
pub(crate) fn area_id() -> egui::Id {
    egui::Id::unique("picture-editor")
}

/// Where the editor notes its "Keep changes" button, which focus enters on
/// when the keys or a screen reader opened it.
pub(crate) fn keep_note_id() -> egui::Id {
    egui::Id::unique("picture-editor-keep")
}

/// Where the picture is drawn, to carry points between the screen and the
/// source's own pixels.
#[derive(Clone, Copy, Debug)]
struct Placement {
    /// The turned picture on screen.
    picture: Rect,
    /// Points per pixel.
    scale: f32,
    turns: u8,
    /// The source's own size, before any turn.
    width: u32,
    height: u32,
    /// Between the rows of controls, whose presses are never the picture's.
    clear: Rect,
}

impl Placement {
    fn new(picture: Rect, clear: Rect, edit: &PictureEdit) -> Self {
        let (wide, _) = edit.displayed_size();
        Self {
            picture,
            scale: picture.width() / wide.max(1) as f32,
            turns: edit.turns,
            width: edit.width,
            height: edit.height,
            clear,
        }
    }

    /// The source's pixel under a point on screen.
    fn to_source(self, at: Pos2) -> Point {
        let shown = (at - self.picture.min) / self.scale;
        crate::model::unturned_point([shown.x, shown.y], self.turns, self.width, self.height)
    }

    /// Where a pixel of the source is on screen.
    fn to_screen(self, at: Point) -> Pos2 {
        let [x, y] = crate::model::turned_point(at, self.turns, self.width, self.height);
        self.picture.min + vec2(x, y) * self.scale
    }
}

/// Draws the editor over the whole window and records whatever its controls
/// asked for. The staged picture is left alone until the edit is kept.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut edit) = app.picture_edit.take() else {
        app.picture_marks = Default::default();
        return;
    };
    let mut marks_layers = std::mem::take(&mut app.picture_marks);
    let palette = app.palette;
    let locale = app.locale;
    let rtl = locale.rtl();
    let mut brush = app.picture_brush;
    // Captured before the edit is borrowed mutably, so the closure does not
    // need the whole app.
    let source = edit.source.clone();
    let file = edit.file.clone();
    let pasted = pasted_texture(app, ctx, &edit);
    let screen = ctx.content_rect();
    let mut actions = Vec::new();
    let mut change = None;
    // It covers the window, so it keeps the keyboard as the viewer does:
    // Tab walks its own controls, never the chat hidden under it. The
    // pointer already met only the cropper.
    ctx.memory_mut(|memory| {
        memory.set_modal_layer(egui::LayerId::new(egui::Order::Foreground, area_id()));
    });
    egui::Area::new(area_id())
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::hover());
            // The window takes the theme's own colour, so the controls on it
            // read in a light theme as in a dark one.
            ui.painter().rect_filled(rect, 0.0, palette.window);
            let narrow = rect.width() - 2.0 * MARGIN < ONE_ROW;
            let room = rect.shrink(if narrow { NARROW_MARGIN } else { MARGIN });
            let rows = if narrow { 2.0 } else { 1.0 };
            let top = top_row(ui, Rect::from_min_size(room.min, vec2(room.width(), BAR)));
            let bottom = Rect::from_min_max(pos2(room.min.x, room.max.y - BAR * rows), room.max);
            let (wide, tall) = edit.displayed_size();
            let inner =
                Rect::from_min_max(pos2(room.min.x, top.max.y), pos2(room.max.x, bottom.min.y));
            let picture = fitted(vec2(wide as f32, tall as f32), inner);
            let clear = Rect::from_x_y_ranges(rect.x_range(), inner.y_range());
            let place = Placement::new(picture, clear, &edit);
            let scale = place.scale;
            let texture = texture(ui, &source, file.as_ref(), pasted.as_ref(), picture.size());
            if let Some(id) = texture {
                paint_turned(ui, id, picture, edit.turns);
            }
            // Text being typed over shows in its field, not under it too.
            let mut marks = std::borrow::Cow::Borrowed(edit.marks.as_slice());
            if let Some(at) = edit.typing.as_ref().and_then(|typing| typing.replaces) {
                marks.to_mut().remove(at);
            }
            let drawn = [&*marks, edit.drawing.as_slice()];
            for (layer, marks) in marks_layers.iter_mut().zip(drawn) {
                if let Some((id, rect)) =
                    marks_texture(ui.ctx(), layer, marks, &edit, place, palette)
                {
                    let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                    ui.painter().image(id, rect, whole, Color32::WHITE);
                }
            }
            let pointer = match brush.tool {
                PictureTool::Crop => {
                    crop_handles(ui, &mut edit, picture, scale);
                    None
                }
                PictureTool::Text => {
                    place_marks(ui, &mut edit, &mut brush, place);
                    None
                }
                _ => draw(ui, &mut edit, brush, place),
            };
            shade_outside(
                ui,
                palette,
                picture,
                to_screen(edit.crop, picture, scale),
                brush.tool == PictureTool::Crop,
            );
            if edit.typing.is_some() {
                typing_field(ui, &mut edit, brush, place, palette);
                if let Some(ending) = edit.typing.as_ref().and_then(|typing| typing.ending) {
                    settle(ui.ctx(), &mut edit, brush);
                    if ending == TypingEnd::Unselected {
                        edit.selected = None;
                    }
                }
            } else if let Some(placed) = edit.selected_mark() {
                paint_handles(ui, placed, place, palette);
            }
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(top)
                    .layout(mirror::start_to_end(rtl, Align::Center)),
                |ui| {
                    if let Some(tool) = tools(ui, palette, locale, brush.tool) {
                        settle(ui.ctx(), &mut edit, brush);
                        edit.pick_tool(&mut brush, tool);
                    }
                },
            );
            if edit.wants_blocks(brush.tool) {
                actions.push(Action::SamplePicture);
            }
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(top)
                    .layout(mirror::end_to_start(rtl, Align::Center)),
                |ui| {
                    let close = crate::i18n::gettext(locale, "Cancel (Esc)");
                    if theme::icon_button(
                        ui,
                        Icon::X,
                        18.0,
                        palette.secondary,
                        palette.text,
                        &close,
                    )
                    .clicked()
                    {
                        actions.push(Action::CancelPictureEdit);
                    }
                    let keep = crate::i18n::gettext(locale, "Keep changes");
                    let kept = theme::circle_button(
                        ui,
                        Icon::Check,
                        KEEP,
                        palette.accent,
                        palette.accent_hover,
                        palette.on_accent,
                        &keep,
                    );
                    ui.ctx()
                        .data_mut(|data| data.insert_temp(keep_note_id(), kept.id));
                    if kept.clicked() {
                        actions.push(Action::ApplyPictureEdit);
                    }
                },
            );
            let (inks_row, buttons_row) = if narrow {
                bottom.split_top_bottom_at_y(bottom.min.y + BAR)
            } else {
                (bottom, bottom)
            };
            if brush.tool.inked() {
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(inks_row)
                        .layout(mirror::start_to_end(rtl, Align::Center)),
                    |ui| {
                        let before = brush;
                        inks(ui, palette, locale, &mut brush);
                        if brush.tool == PictureTool::Text {
                            text_controls(ui, palette, locale, &mut brush, &mut edit);
                        }
                        if brush != before {
                            restyle(ui.ctx(), &mut edit, brush);
                        }
                    },
                );
            }
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(buttons_row)
                    .layout(mirror::end_to_start(rtl, Align::Center)),
                |ui| {
                    let reset = crate::i18n::gettext(locale, "Reset");
                    if theme::pill_button(ui, &palette, &reset, false).clicked() {
                        change = Some(Change::Reset);
                    }
                    // A turn is a side of the picture, not of the reading
                    // direction: Turn left stays left of Turn right.
                    let mut turns = [
                        (
                            Icon::RotateRight,
                            crate::i18n::gettext(locale, "Turn right"),
                            Change::Turn { clockwise: true },
                        ),
                        (
                            Icon::RotateLeft,
                            crate::i18n::gettext(locale, "Turn left"),
                            Change::Turn { clockwise: false },
                        ),
                    ];
                    if rtl {
                        turns.reverse();
                    }
                    for (icon, label, step) in turns {
                        if theme::icon_button(
                            ui,
                            icon,
                            18.0,
                            palette.secondary,
                            palette.text,
                            &label,
                        )
                        .clicked()
                        {
                            change = Some(step);
                        }
                    }
                    ui.add_space(8.0);
                    for (icon, label, step, possible) in [
                        (
                            Icon::Redo,
                            crate::i18n::gettext(locale, "Redo"),
                            Change::Redo,
                            !edit.undone.is_empty(),
                        ),
                        (
                            Icon::Undo,
                            crate::i18n::gettext(locale, "Undo"),
                            Change::Undo,
                            edit.can_undo(),
                        ),
                    ] {
                        // Dimmed rather than disabled: a disabled button
                        // loses focus, and the next Enter would keep the
                        // edit.
                        let (color, hover) = if possible {
                            (palette.secondary, palette.text)
                        } else {
                            let faded = palette.dim.gamma_multiply(0.5);
                            (faded, faded)
                        };
                        if theme::icon_button(
                            ui,
                            mirror::icon(icon, rtl),
                            18.0,
                            color,
                            hover,
                            &label,
                        )
                        .clicked()
                        {
                            change = Some(step);
                        }
                    }
                },
            );
            // Over everything else, as the system's own cursor is.
            if let Some(at) = pointer {
                paint_cursor(ui, brush, at);
            }
        });
    if change.is_some() {
        settle(ctx, &mut edit, brush);
    }
    match change {
        Some(Change::Reset) => edit = edit.reset(),
        Some(Change::Turn { clockwise }) => edit = edit.turned(clockwise),
        Some(Change::Undo) => edit.undo(),
        Some(Change::Redo) => edit.redo(),
        None => {}
    }
    app.picture_edit = Some(edit);
    app.picture_marks = marks_layers;
    app.picture_brush = brush;
    app.actions.extend(actions);
}

/// The row of tools, moved clear of the window's own buttons: the traffic
/// lights on macOS, or the caption buttons ZapFast draws. What is left of it
/// drags the window.
fn top_row(ui: &mut egui::Ui, row: Rect) -> Rect {
    let window = ui.ctx().content_rect();
    super::caption_drag(
        ui,
        Rect::from_min_max(window.min, pos2(window.max.x, row.max.y)),
    );
    let room = super::caption_room(ui.ctx(), row, TOP_ROW);
    let lights = if theme::macos_chrome(ui.ctx()) {
        (theme::traffic_light_inset(ui.ctx()) - (row.min.x - window.min.x)).max(0.0)
    } else {
        0.0
    };
    Rect::from_min_max(
        row.min + vec2(room.left.max(lights), room.top),
        row.max + vec2(-room.right, room.top),
    )
}

/// The crop's handles and the region itself, which drag the crop.
fn crop_handles(ui: &mut egui::Ui, edit: &mut PictureEdit, picture: Rect, scale: f32) {
    let (wide, tall) = edit.displayed_size();
    // The region is kept in the picture's pixels, so a drag is turned
    // into pixels before it is applied.
    let moving = ui.interact(
        to_screen(edit.crop, picture, scale),
        ui.scope_id().with("crop-inside"),
        // `Sense::DRAG` is not focusable: a drag needs the pointer,
        // and a focusable area is a nameless Tab stop.
        Sense::DRAG,
    );
    // A crop of the whole picture has nowhere to go.
    let whole = (edit.crop.width, edit.crop.height) == (wide, tall);
    let moving = match (whole, moving.dragged()) {
        (true, _) => moving,
        (false, true) => moving.on_hover_cursor(egui::CursorIcon::Grabbing),
        (false, false) => moving.on_hover_cursor(cursor(CropEdge::Inside)),
    };
    if moving.dragged() {
        let delta = moving.drag_delta() / scale;
        edit.crop = edit.crop.drag(
            CropEdge::Inside,
            delta.x.round() as i64,
            delta.y.round() as i64,
            wide,
            tall,
        );
    }
    for (edge, at) in handles(to_screen(edit.crop, picture, scale)) {
        let grip = Rect::from_center_size(at, Vec2::splat(GRIP));
        let response = ui
            .interact(
                grip,
                ui.scope_id().with(("crop-edge", edge as u8)),
                Sense::DRAG,
            )
            .on_hover_cursor(cursor(edge));
        if response.dragged() {
            let delta = response.drag_delta() / scale;
            edit.crop = edit.crop.drag(
                edge,
                delta.x.round() as i64,
                delta.y.round() as i64,
                wide,
                tall,
            );
        }
    }
}

/// A drag over the picture draws a mark with the brush. Answers where the
/// tool's cursor goes while a mouse is over the picture or still drawing.
fn draw(ui: &mut egui::Ui, edit: &mut PictureEdit, brush: Brush, place: Placement) -> Option<Pos2> {
    // `Sense::DRAG` alone starts the drag on the press, so a click with the
    // pen leaves a dot, and it is no Tab stop.
    let response = ui.interact(place.picture, ui.scope_id().with("draw"), Sense::DRAG);
    if response.drag_started()
        && let Some(at) = ui.input(|input| input.pointer.press_origin())
    {
        edit.begin_mark(brush, place.to_source(at));
    }
    // The frame the button goes up in may carry the pointer's last move.
    if (response.dragged() || response.drag_stopped())
        && let Some(at) = response.interact_pointer_pos()
    {
        edit.extend_mark(place.to_source(at), PEN_STEP / place.scale);
    }
    if response.drag_stopped() {
        edit.finish_mark();
    }
    // A press and its release in one frame are no drag to egui.
    if edit.drawing.is_none()
        && response.contains_pointer()
        && let Some([from, to]) = ui.input(|input| pressed_and_released(&input.events))
        && place.picture.contains(from)
    {
        edit.begin_mark(brush, place.to_source(from));
        edit.extend_mark(place.to_source(to), PEN_STEP / place.scale);
        edit.finish_mark();
    }
    // A finger covers what it draws and has no cursor.
    if !response.hovered() || ui.input(|input| input.any_touches()) {
        return None;
    }
    // Drawn here instead of handed to the system, which shows a picture
    // cursor at one pixel a point and so blurred on a dense screen. Drawn
    // with the frame, it also never runs ahead of the line it draws.
    ui.ctx().set_cursor_icon(egui::CursorIcon::None);
    ui.input(|input| input.pointer.latest_pos())
}

/// The field text is typed in on the picture.
fn typing_id() -> egui::Id {
    egui::Id::unique("picture-editor-text")
}

/// Opens the typing field, without the Undo steps of the text before.
fn start_typing(ctx: &egui::Context, edit: &mut PictureEdit, typing: Typing) {
    let id = typing_id();
    if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
        state.clear_undoer();
        egui::TextEdit::store_state(ctx, id, state);
    }
    edit.typing = Some(typing);
    ctx.memory_mut(|memory| memory.request_focus(id));
}

/// Lets go of the mark the pointer holds, drawing a text anew at the size it
/// was given. The step Undo takes back is already kept by then.
fn let_go(ctx: &egui::Context, edit: &mut PictureEdit) {
    if edit.finish_grip()
        && let Some(at) = edit.selected
        && let Some(placed) = edit.selected_mark()
        && let Some(lettering) = placed.lettering.clone()
        && let Some(sharp) = super::lettering::place(ctx, lettering, placed.centre, placed.angle)
    {
        edit.marks[at] = Mark::Placed(sharp);
    }
}

/// Finishes what is under way before anything else changes the picture: lets
/// go of the mark being dragged, and puts the text being typed on the
/// picture, or takes away a text left empty.
pub(crate) fn settle(ctx: &egui::Context, edit: &mut PictureEdit, brush: Brush) {
    let_go(ctx, edit);
    let Some(typing) = edit.typing.take() else {
        return;
    };
    let lettering = crate::model::Lettering {
        text: typing.text,
        ink: brush.ink,
        background: brush.background,
        tall: typing.tall,
    };
    let placed = super::lettering::place(ctx, lettering, typing.centre, typing.angle);
    let end = edit.marks.len();
    let change = match (placed.map(Mark::Placed), typing.replaces) {
        (Some(mark), Some(at)) if edit.marks[at] == mark => None,
        (Some(mark), Some(at)) => Some(MarkChange::Replace(at, mark)),
        (Some(mark), None) => Some(MarkChange::Insert(end, mark)),
        (None, Some(at)) => Some(MarkChange::Remove(at)),
        (None, None) => None,
    };
    edit.selected = match &change {
        Some(MarkChange::Remove(_)) => None,
        Some(MarkChange::Insert(at, _)) => Some(*at),
        _ => typing.replaces,
    };
    if let Some(change) = change {
        edit.change(change);
    }
}

/// Draws the selected text in the brush's ink and background.
fn restyle(ctx: &egui::Context, edit: &mut PictureEdit, brush: Brush) {
    if edit.typing.is_some() {
        return;
    }
    let_go(ctx, edit);
    let Some((at, placed)) = edit.selected.zip(edit.selected_mark()) else {
        return;
    };
    let Some(mut lettering) = placed.lettering.clone() else {
        return;
    };
    lettering.ink = brush.ink;
    lettering.background = brush.background;
    if let Some(placed) = super::lettering::place(ctx, lettering, placed.centre, placed.angle) {
        edit.change(MarkChange::Replace(at, Mark::Placed(placed)));
    }
}

/// Where a placed mark's handles are on screen: its corners, which size it,
/// and the one that turns it. One that would stand far outside the picture
/// is held near its edge, where the pointer still reaches it.
fn placed_handles(placed: &Placed, place: Placement) -> ([Pos2; 4], Pos2) {
    let room = place.picture.expand(HANDLE_ROOM).intersect(place.clear);
    let on_screen = |at: Point| room.clamp(place.to_screen(at));
    let arm = placed.size[1] / 2.0 + TURN_ARM / place.scale;
    (
        placed.corners().map(on_screen),
        on_screen(placed.to_source([0.0, -arm])),
    )
}

fn paint_handles(ui: &egui::Ui, placed: &Placed, place: Placement, palette: theme::Palette) {
    let (corners, turn) = placed_handles(placed, place);
    let line = Stroke::new(BORDER, palette.accent);
    let painter = ui.painter();
    painter.line_segment([corners[0].lerp(corners[1], 0.5), turn], line);
    painter.add(egui::Shape::closed_line(corners.to_vec(), line));
    for at in corners.into_iter().chain([turn]) {
        painter.circle(at, HANDLE / 2.0, palette.on_accent, line);
    }
}

/// The text tool's pointer: a press on a placed mark selects and moves it,
/// its handles size and turn it, a double click types over it, and a press
/// beside them all starts a new text.
fn place_marks(ui: &mut egui::Ui, edit: &mut PictureEdit, brush: &mut Brush, place: Placement) {
    let reach = place
        .picture
        .expand(HANDLE_ROOM + HANDLE)
        .intersect(place.clear);
    let response = ui.interact(reach, ui.scope_id().with("place"), Sense::DRAG);
    if response.drag_started()
        && let Some(at) = ui.input(|input| input.pointer.press_origin())
    {
        press(ui.ctx(), edit, brush, place, at);
    } else if edit.grip.is_none()
        && response.contains_pointer()
        && let Some([from, _]) = ui.input(|input| pressed_and_released(&input.events))
    {
        // A press and its release in one frame are no drag to egui.
        press(ui.ctx(), edit, brush, place, from);
        edit.finish_grip();
    }
    if (response.dragged() || response.drag_stopped())
        && let Some(at) = response.interact_pointer_pos()
    {
        edit.drag_grip(place.to_source(at));
    }
    if edit.grip.is_some() && !response.dragged() {
        let_go(ui.ctx(), edit);
    }
    if response.contains_pointer()
        && ui.input(|input| {
            input
                .pointer
                .button_double_clicked(egui::PointerButton::Primary)
        })
        && edit.typing.is_none()
        && let Some(placed) = edit.selected_mark()
        && let Some(lettering) = placed.lettering.clone()
    {
        let typing = Typing {
            replaces: edit.selected,
            text: lettering.text,
            centre: placed.centre,
            angle: placed.angle,
            tall: lettering.tall,
            ending: None,
        };
        start_typing(ui.ctx(), edit, typing);
    }
    if let Some(at) = response.hover_pos() {
        let gripped = edit
            .selected_mark()
            .and_then(|placed| handle_at(placed, place, at));
        let icon = match gripped {
            Some(GripKind::Size) => egui::CursorIcon::Move,
            Some(_) => egui::CursorIcon::Grab,
            None if edit.placed_at(place.to_source(at)).is_some() => egui::CursorIcon::Grab,
            None if place.picture.contains(at) => egui::CursorIcon::Text,
            None => egui::CursorIcon::Default,
        };
        ui.ctx().set_cursor_icon(icon);
    }
}

/// The handle of a placed mark under a point on screen.
fn handle_at(placed: &Placed, place: Placement, at: Pos2) -> Option<GripKind> {
    let (corners, turn) = placed_handles(placed, place);
    let near = |handle: Pos2| handle.distance(at) <= GRIP / 2.0;
    if near(turn) {
        Some(GripKind::Turn)
    } else {
        corners.into_iter().any(near).then_some(GripKind::Size)
    }
}

fn press(
    ctx: &egui::Context,
    edit: &mut PictureEdit,
    brush: &mut Brush,
    place: Placement,
    at: Pos2,
) {
    let source = place.to_source(at);
    if let Some(typing) = &mut edit.typing {
        typing.ending = Some(TypingEnd::Unselected);
        return;
    }
    if let Some(kind) = edit
        .selected_mark()
        .and_then(|placed| handle_at(placed, place, at))
    {
        edit.begin_grip(kind, source);
        return;
    }
    let before = edit.selected.take();
    if let Some(under) = edit.placed_at(source) {
        edit.selected = Some(under);
        if let Some(lettering) = edit
            .selected_mark()
            .and_then(|placed| placed.lettering.as_ref())
        {
            brush.ink = lettering.ink;
            brush.background = lettering.background;
        }
        edit.begin_grip(GripKind::Move, source);
    } else if before.is_none() && place.picture.contains(at) {
        let typing = Typing {
            replaces: None,
            text: String::new(),
            centre: source,
            // Upright on the picture as it is turned now.
            angle: -f32::from(edit.turns) * std::f32::consts::FRAC_PI_2,
            tall: edit.width.max(edit.height) as f32 * TEXT_SHARE,
            ending: None,
        };
        start_typing(ctx, edit, typing);
    }
}

/// The field a text is typed in, upright where the text will stand.
fn typing_field(
    ui: &mut egui::Ui,
    edit: &mut PictureEdit,
    brush: Brush,
    place: Placement,
    palette: theme::Palette,
) {
    let Some(typing) = &mut edit.typing else {
        return;
    };
    let id = typing_id();
    // Picking an ink takes the focus from the field but not the typing, and
    // so does Escape until the letters typed just before it are in.
    if ui.memory(|memory| memory.focused().is_none()) {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    let size = (typing.tall * place.scale).clamp(10.0, 160.0);
    let colour = super::lettering::colour(brush.ink, brush.background);
    let format = egui::TextFormat::simple(theme::bold(size), colour);
    let mut clusters = Vec::new();
    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _: f32| {
        let (mut job, found) = crate::emoji::editor_job(text.as_str(), &format);
        job.halign = Align::Center;
        clusters = found;
        crate::bidi::layout_editor_job(ui, job, &format, f32::INFINITY, true)
    };
    let galley = layouter(ui, &typing.text, f32::INFINITY);
    let room = size * 0.25;
    let inner = vec2(
        galley.rect.width().max(size) + 4.0,
        galley.rect.height().max(size),
    );
    let frame = Rect::from_center_size(
        place.to_screen(typing.centre),
        inner + Vec2::splat(room * 2.0),
    );
    if brush.background {
        let [r, g, b] = brush.ink.rgb();
        ui.painter()
            .rect_filled(frame, room, Color32::from_rgb(r, g, b));
    }
    ui.painter()
        .rect_stroke(frame, room, (BORDER, palette.accent), StrokeKind::Outside);
    let output = ui
        .scope_builder(egui::UiBuilder::new().max_rect(frame.shrink(room)), |ui| {
            egui::TextEdit::multiline(&mut typing.text)
                .char_limit(super::lettering::MOST_CHARACTERS)
                .id(id)
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::ZERO)
                .font(format.font_id.clone())
                .text_color(colour)
                .desired_rows(1)
                .desired_width(inner.x)
                .align(egui::Align2::CENTER_TOP)
                .layouter(&mut layouter)
                .show(ui)
        })
        .inner;
    // The field answers where the galley's left edge is, and a centred
    // galley measures from its middle.
    let origin = output.galley_pos.to_vec2() - vec2(output.galley.rect.left(), 0.0);
    for (cluster, rect) in super::lettering::emoji_rects(&output.galley, &clusters) {
        let rect = rect.translate(origin);
        crate::emoji::paint_cluster(ui, cluster, rect);
    }
}

/// The text's background, and taking the selected text away.
fn text_controls(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    locale: crate::i18n::Locale,
    brush: &mut Brush,
    edit: &mut PictureEdit,
) {
    let label = crate::i18n::gettext(locale, "Background");
    if tool_button(ui, palette, Icon::Square, &label, brush.background).clicked() {
        brush.background = !brush.background;
    }
    if edit.selected.is_some() && edit.typing.is_none() {
        let label = crate::i18n::gettext(locale, "Delete");
        if tool_button(ui, palette, Icon::Trash, &label, false).clicked() {
            let_go(ui.ctx(), edit);
            edit.remove_selected();
        }
    }
}

/// Side of a pointer picture, in points as in the files.
const POINTER: f32 = 44.0;
/// What the pointer pictures hold where the ink goes, and the edge around ink
/// that stands alone.
const POINTER_INK: &str = "#ff00ff";
const POINTER_EDGE: &str = "#00ffff";

/// A drawing tool's pointer, and the point in it that draws: the pen and the
/// highlighter by their tip, and for the tools that drag out a shape a cross
/// with the shape beside it.
fn pointer_picture(tool: PictureTool) -> Option<(&'static str, &'static str, Vec2)> {
    macro_rules! picture {
        ($name:literal) => {
            (
                $name,
                include_str!(concat!("../../assets/pointers/", $name, ".svg")),
            )
        };
    }
    let (tip, cross) = (vec2(8.0, 36.0), vec2(14.0, 14.0));
    let ((name, svg), at) = match tool {
        PictureTool::Pen => (picture!("pen"), tip),
        PictureTool::Highlighter => (picture!("highlighter"), tip),
        PictureTool::Arrow => (picture!("arrow"), cross),
        PictureTool::Rectangle => (picture!("rectangle"), cross),
        PictureTool::Pixelate => (picture!("pixelate"), cross),
        // The system's own cursors show what these take hold of.
        PictureTool::Crop | PictureTool::Text => return None,
    };
    Some((name, svg, at))
}

/// The cursor of a drawing tool, in the ink, with the point it draws at on
/// `at`.
fn paint_cursor(ui: &egui::Ui, brush: Brush, at: Pos2) {
    let Some((name, svg, tip)) = pointer_picture(brush.tool) else {
        return;
    };
    let [r, g, b] = brush.ink.rgb();
    // White needs a dark edge to be told from its surroundings.
    let edge = match brush.ink {
        Ink::White => "#2b3238",
        _ => "#ffffff",
    };
    let svg = svg
        .replace(POINTER_INK, &format!("#{r:02x}{g:02x}{b:02x}"))
        .replace(POINTER_EDGE, edge);
    // On whole pixels, where the picture is as sharp as it was drawn.
    let corner = (at - tip).round_to_pixels(ui.pixels_per_point());
    egui::Image::from_bytes(
        format!("bytes://zapfast-pointer-{name}-{:?}.svg", brush.ink),
        svg.into_bytes(),
    )
    .paint_at(ui, Rect::from_min_size(corner, Vec2::splat(POINTER)));
}

/// Where the main button went down and up again within these events.
fn pressed_and_released(events: &[egui::Event]) -> Option<[Pos2; 2]> {
    let mut from = None;
    for event in events {
        if let egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            ..
        } = event
        {
            match (pressed, from) {
                (true, _) => from = Some(*pos),
                (false, Some(from)) => return Some([from, *pos]),
                (false, None) => {}
            }
        }
    }
    None
}

/// The finished marks, and the one being drawn. They are kept apart so a
/// drag draws one mark anew at each step and not all of them.
pub(crate) type MarksLayers = [Option<MarksLayer>; 2];

/// Marks as a texture, with what they were drawn from, so a frame that
/// changes none of it draws nothing anew.
pub(crate) struct MarksLayer {
    marks: Vec<Mark>,
    /// The source's size, its turn, and the picture's size on screen in
    /// pixels.
    shape: (u32, u32, u8, [u32; 2]),
    blocks: BlockColours,
    behind: [Color32; 2],
    texture: egui::TextureHandle,
    /// Where it goes, in shares of the picture on screen.
    part: Rect,
}

/// The texture these marks are drawn on, and where it goes: rasterised by the
/// code that writes them into the file, at the picture's size on screen, so
/// the preview cannot drift from what is sent.
fn marks_texture(
    ctx: &egui::Context,
    cache: &mut Option<MarksLayer>,
    marks: &[Mark],
    edit: &PictureEdit,
    place: Placement,
    palette: theme::Palette,
) -> Option<(egui::TextureId, Rect)> {
    // Never past what the GPU takes as one texture; the quad stretches it.
    let pixels = place.picture.size() * ctx.pixels_per_point();
    let most = ctx.input(|input| input.max_texture_side) as f32;
    let pixels = (pixels * (most / pixels.max_elem()).min(1.0)).round();
    let size = [pixels.x.max(1.0) as u32, pixels.y.max(1.0) as u32];
    let shape = (edit.width, edit.height, edit.turns, size);
    let behind = [palette.window, palette.surface];
    let on_screen = |part: Rect| {
        let at = |corner: Pos2| place.picture.min + corner.to_vec2() * place.picture.size();
        Rect::from_min_max(at(part.min), at(part.max))
    };
    if let Some(layer) = cache.as_ref()
        && layer.shape == shape
        && layer.behind == behind
        && layer.marks == marks
        && layer.blocks == edit.blocks
    {
        return Some((layer.texture.id(), on_screen(layer.part)));
    }
    let source = (edit.width, edit.height);
    let area = crate::backend::picture_edit::marked_area(marks, source, edit.turns, size)?;
    let blocks = edit.blocks.read();
    let drawn = crate::backend::picture_edit::preview_layer(
        marks,
        source,
        edit.turns,
        size,
        area,
        |cell| {
            let [r, g, b, _] = block_colour(blocks, cell, palette).to_array();
            [r, g, b]
        },
    )?;
    let image = egui::ColorImage::from_rgba_premultiplied(
        [drawn.width() as usize, drawn.height() as usize],
        drawn.data(),
    );
    // Nearest, not linear: filtering would blend a pixelated block's edge
    // with the see-through texel beside it and let the sharp picture show.
    let texture = match cache.take() {
        Some(mut layer) => {
            layer.texture.set(image, egui::TextureOptions::NEAREST);
            layer.texture
        }
        None => ctx.load_texture("picture-marks", image, egui::TextureOptions::NEAREST),
    };
    let [left, top, right, bottom] = area.map(|edge| edge as f32);
    let part = Rect::from_min_max(
        pos2(left / size[0] as f32, top / size[1] as f32),
        pos2(right / size[0] as f32, bottom / size[1] as f32),
    );
    let id = texture.id();
    *cache = Some(MarksLayer {
        marks: marks.to_vec(),
        shape,
        blocks: edit.blocks.clone(),
        behind,
        texture,
        part,
    });
    Some((id, on_screen(part)))
}

/// The opaque colour a pixelated block shows, or a plain one until the
/// averages are read. Never the picture itself.
fn block_colour(
    blocks: Option<&crate::model::PictureBlocks>,
    cell: [u32; 4],
    palette: theme::Palette,
) -> Color32 {
    let Some([r, g, b, a]) = blocks.and_then(|blocks| blocks.colour(cell)) else {
        return palette.surface.to_opaque();
    };
    let behind = palette.window.to_opaque();
    let over = |colour: u8, under: u8| {
        ((u32::from(colour) * u32::from(a) + u32::from(under) * u32::from(255 - a) + 127) / 255)
            as u8
    };
    Color32::from_rgb(
        over(r, behind.r()),
        over(g, behind.g()),
        over(b, behind.b()),
    )
}

/// A tool to pick: pressed in while it is the one in use.
fn tool_button(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    icon: Icon,
    label: &str,
    picked: bool,
) -> egui::Response {
    let color = if picked {
        palette.text
    } else {
        palette.secondary
    };
    let response = ui.add(
        fastframe_ui::Button::icon_only(icon.image(color, TOOL_ICON))
            .style(&fastframe_ui::button_styles::Ghost)
            .selected(picked)
            .height(CHOICE)
            .icon_size(TOOL_ICON)
            .accessibility_label(label),
    );
    theme::reveal_focus(&response);
    // fastframe's button leaves unsaid that a tool is not the one in use.
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), picked, label)
    });
    theme::focus_outline(ui, response.id, response.rect, response.rect.height() / 2.0);
    #[cfg(any(test, feature = "demo"))]
    crate::ui::focus::name_button(ui.ctx(), label, response.id);
    response.bidi_hover_text(label)
}

const TOOL_ICON: f32 = 18.0;

/// An ink or thickness to pick: ringed while it is the one in use.
fn choice(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    label: &str,
    picked: bool,
    paint: impl FnOnce(&egui::Ui, Rect, Color32),
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(CHOICE), Sense::click());
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, CHOICE / 2.0);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), picked, label)
    });
    if ui.is_rect_visible(rect) {
        if picked {
            ui.painter()
                .circle_stroke(rect.center(), CHOICE / 2.0 - 2.0, (2.0, palette.accent));
        } else if response.hovered() {
            ui.painter()
                .circle_filled(rect.center(), CHOICE / 2.0, palette.surface_hover);
        }
        let tint = if picked || response.hovered() || response.has_focus() {
            palette.text
        } else {
            palette.secondary
        };
        paint(ui, rect, tint);
    }
    #[cfg(any(test, feature = "demo"))]
    crate::ui::focus::name_button(ui.ctx(), label, response.id);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .bidi_hover_text(label)
}

/// The tools along the top. Answers the one picked this frame.
fn tools(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    locale: crate::i18n::Locale,
    current: PictureTool,
) -> Option<PictureTool> {
    let mut picked = None;
    ui.spacing_mut().item_spacing.x = TOOL_GAP;
    for tool in PictureTool::ALL {
        let (icon, label) = match tool {
            PictureTool::Crop => (Icon::Crop, crate::i18n::gettext(locale, "Crop")),
            PictureTool::Pen => (Icon::Pencil, crate::i18n::gettext(locale, "Pen")),
            PictureTool::Highlighter => (
                Icon::Highlighter,
                crate::i18n::gettext(locale, "Highlighter"),
            ),
            PictureTool::Arrow => (Icon::ArrowUpRight, crate::i18n::gettext(locale, "Arrow")),
            PictureTool::Rectangle => (Icon::Square, crate::i18n::gettext(locale, "Rectangle")),
            PictureTool::Pixelate => (Icon::Grid, crate::i18n::gettext(locale, "Pixelate")),
            PictureTool::Text => (Icon::Type, crate::i18n::gettext(locale, "Text")),
        };
        if tool_button(ui, palette, icon, &label, current == tool).clicked() {
            picked = Some(tool);
        }
    }
    picked
}

/// The inks, and the three thicknesses for the tools that draw lines.
fn inks(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    locale: crate::i18n::Locale,
    brush: &mut Brush,
) {
    ui.spacing_mut().item_spacing.x = 0.0;
    for ink in Ink::ALL {
        let label = match ink {
            Ink::Red => crate::i18n::gettext(locale, "Red"),
            Ink::Yellow => crate::i18n::gettext(locale, "Yellow"),
            Ink::Green => crate::i18n::gettext(locale, "Green"),
            Ink::Blue => crate::i18n::gettext(locale, "Blue"),
            Ink::Purple => crate::i18n::gettext(locale, "Purple"),
            Ink::White => crate::i18n::gettext(locale, "White"),
            Ink::Black => crate::i18n::gettext(locale, "Black"),
        };
        let [r, g, b] = ink.rgb();
        let response = choice(ui, palette, &label, brush.ink == ink, |ui, rect, _| {
            // A faint ring keeps white on a light theme, and black on a
            // dark one, from melting into the window.
            ui.painter().circle(
                rect.center(),
                8.0,
                Color32::from_rgb(r, g, b),
                Stroke::new(1.0, palette.secondary.gamma_multiply(0.6)),
            );
        });
        if response.clicked() {
            brush.ink = ink;
        }
    }
    ui.add_space(10.0);
    if brush.tool == PictureTool::Text {
        return;
    }
    let [r, g, b] = brush.ink.rgb();
    for (thickness, label, radius) in [
        (
            Thickness::Thin,
            crate::i18n::gettext(locale, "Thin line"),
            2.5,
        ),
        (
            Thickness::Medium,
            crate::i18n::gettext(locale, "Medium line"),
            4.0,
        ),
        (
            Thickness::Thick,
            crate::i18n::gettext(locale, "Thick line"),
            6.0,
        ),
    ] {
        let picked = brush.thickness == thickness;
        let response = choice(ui, palette, &label, picked, |ui, rect, tint| {
            let fill = if picked {
                Color32::from_rgb(r, g, b)
            } else {
                tint
            };
            ui.painter().circle(
                rect.center(),
                radius,
                fill,
                Stroke::new(1.0, palette.outline),
            );
        });
        if response.clicked() {
            brush.thickness = thickness;
        }
    }
}

/// The largest rectangle of `shape`'s proportions centred in `room`.
fn fitted(shape: Vec2, room: Rect) -> Rect {
    let scale = (room.width() / shape.x.max(1.0)).min(room.height() / shape.y.max(1.0));
    Rect::from_center_size(room.center(), shape * scale)
}

/// The texture to draw a pasted picture with, built from its buffer when the
/// strip no longer has it. Cropping a pasted picture leaves a file on disk and
/// takes the strip's copy of the pixels with it, so on the second visit the
/// pixels have to come from the buffer the crop was taken from.
fn pasted_texture(
    app: &mut App,
    ctx: &egui::Context,
    edit: &crate::model::PictureEdit,
) -> Option<egui::TextureHandle> {
    if let Some(at) = app.staged_at(edit.target)
        && let Some(Pending::Picture {
            texture: Some(handle),
            ..
        }) = app.pending.get(at).map(|staged| &staged.item)
    {
        return Some(handle.clone());
    }
    let PictureSource::Pasted(rgba) = &edit.source else {
        return None;
    };
    let key = std::sync::Arc::as_ptr(rgba) as usize;
    if let Some((cached, handle)) = &app.picture_texture
        && *cached == key
    {
        return Some(handle.clone());
    }
    let image = pasted_image(rgba, edit.width, edit.height)?;
    let handle = ctx.load_texture(
        format!("edited-picture-{key}"),
        image,
        egui::TextureOptions::LINEAR,
    );
    app.picture_texture = Some((key, handle.clone()));
    Some(handle)
}

/// A pasted buffer as an image to upload, capped the way the strip caps its own
/// copy so a large paste does not meet the GPU's texture limit here.
fn pasted_image(rgba: &[u8], width: u32, height: u32) -> Option<egui::ColorImage> {
    let full = image::RgbaImage::from_raw(width.max(1), height.max(1), rgba.to_vec())?;
    let small = if width > 1024 || height > 1024 {
        let scale = 1024.0 / width.max(height) as f32;
        let (wide, tall) = (
            ((width as f32 * scale) as u32).max(1),
            ((height as f32 * scale) as u32).max(1),
        );
        image::imageops::resize(&full, wide, tall, image::imageops::FilterType::Triangle)
    } else {
        full
    };
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [small.width() as usize, small.height() as usize],
        &small,
    ))
}

/// The picture's texture, once it is ready to draw. A file's comes from the
/// bytes that will be written, not from whatever is at its path now.
fn texture(
    ui: &mut egui::Ui,
    source: &PictureSource,
    file: Option<&PictureFile>,
    pasted: Option<&egui::TextureHandle>,
    size: Vec2,
) -> Option<egui::TextureId> {
    match source {
        PictureSource::File(path) => {
            let image = match file {
                Some(file) => {
                    let uri = crate::bounded_image::staged_uri(path, &file.hash);
                    crate::image_cache::include(ui.ctx(), &uri, &file.bytes);
                    egui::Image::new(uri)
                }
                None => widgets::file_image(ui, path),
            };
            match image.load_for_size(ui.ctx(), size) {
                Ok(egui::load::TexturePoll::Ready { texture }) => Some(texture.id),
                _ => None,
            }
        }
        PictureSource::Pasted(_) => pasted.map(egui::TextureHandle::id),
    }
}

/// Which corner of the texture each corner of the picture takes, turned by
/// whole quarter turns clockwise. Read as the picture's own corners, going
/// clockwise from the top left.
fn turned_corners(turns: u8) -> [Pos2; 4] {
    let quarter = usize::from(turns % 4);
    let corners = [
        Pos2::new(0.0, 0.0),
        Pos2::new(1.0, 0.0),
        Pos2::new(1.0, 1.0),
        Pos2::new(0.0, 1.0),
    ];
    [
        corners[(4 - quarter) % 4],
        corners[(5 - quarter) % 4],
        corners[(6 - quarter) % 4],
        corners[(7 - quarter) % 4],
    ]
}

/// Draws the picture into `rect`, turned by whole quarter turns clockwise.
/// The turn is taken out of the texture's own corners, so the pixels are
/// never copied and turning a picture costs nothing.
fn paint_turned(ui: &egui::Ui, texture: egui::TextureId, rect: Rect, turns: u8) {
    let places = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    let mut mesh = egui::epaint::Mesh {
        texture_id: texture,
        ..Default::default()
    };
    for (place, uv) in places.into_iter().zip(turned_corners(turns)) {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: place,
            uv,
            color: Color32::WHITE,
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Where a crop's edges and corners are on screen.
fn handles(crop: Rect) -> [(CropEdge, Pos2); 8] {
    [
        (CropEdge::TopLeft, crop.left_top()),
        (CropEdge::Top, crop.center_top()),
        (CropEdge::TopRight, crop.right_top()),
        (CropEdge::Right, crop.right_center()),
        (CropEdge::BottomRight, crop.right_bottom()),
        (CropEdge::Bottom, crop.center_bottom()),
        (CropEdge::BottomLeft, crop.left_bottom()),
        (CropEdge::Left, crop.left_center()),
    ]
}

/// The crop's place on screen, given where the picture is drawn.
fn to_screen(crop: PictureCrop, picture: Rect, scale: f32) -> Rect {
    Rect::from_min_size(
        picture.min + vec2(crop.x as f32 * scale, crop.y as f32 * scale),
        vec2(crop.width as f32 * scale, crop.height as f32 * scale),
    )
}

/// The cursor that fits the edge being dragged.
fn cursor(edge: CropEdge) -> egui::CursorIcon {
    match edge {
        CropEdge::Left | CropEdge::Right => egui::CursorIcon::ResizeHorizontal,
        CropEdge::Top | CropEdge::Bottom => egui::CursorIcon::ResizeVertical,
        CropEdge::TopLeft | CropEdge::BottomRight => egui::CursorIcon::ResizeNwSe,
        CropEdge::TopRight | CropEdge::BottomLeft => egui::CursorIcon::ResizeNeSw,
        CropEdge::Inside => egui::CursorIcon::Grab,
    }
}

/// Fades what the crop leaves out toward the window, and, while the crop
/// tool is in use, marks the crop's border and handles in the theme's accent.
fn shade_outside(
    ui: &egui::Ui,
    palette: theme::Palette,
    picture: Rect,
    crop: Rect,
    cropping: bool,
) {
    let shade = palette.window.gamma_multiply(0.7);
    for outside in [
        Rect::from_min_max(picture.min, pos2(picture.max.x, crop.min.y)),
        Rect::from_min_max(pos2(picture.min.x, crop.max.y), picture.max),
        Rect::from_min_max(
            pos2(picture.min.x, crop.min.y),
            pos2(crop.min.x, crop.max.y),
        ),
        Rect::from_min_max(
            pos2(crop.max.x, crop.min.y),
            pos2(picture.max.x, crop.max.y),
        ),
    ] {
        if outside.is_positive() {
            ui.painter().rect_filled(outside, 0.0, shade);
        }
    }
    if !cropping {
        return;
    }
    ui.painter().rect_stroke(
        crop,
        0.0,
        Stroke::new(BORDER, palette.accent),
        StrokeKind::Inside,
    );
    for (_, at) in handles(crop) {
        let handle = Rect::from_center_size(at, Vec2::splat(HANDLE));
        ui.painter().rect_filled(handle, 2.0, palette.accent);
        ui.painter().rect_stroke(
            handle,
            2.0,
            Stroke::new(1.0, palette.on_accent),
            StrokeKind::Inside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_fills_the_room_in_one_direction() {
        let room = Rect::from_min_size(egui::pos2(10.0, 10.0), vec2(1000.0, 500.0));
        let wide = fitted(vec2(1920.0, 1080.0), room);
        assert!((wide.height() - 500.0).abs() < 0.01);
        assert!((wide.width() - 500.0 * 16.0 / 9.0).abs() < 0.01);
        assert_eq!(wide.center(), room.center());
        let tall = fitted(vec2(100.0, 1000.0), room);
        assert!((tall.height() - 500.0).abs() < 0.01 && tall.width() < 60.0);
    }

    #[test]
    fn a_quarter_turn_clockwise_puts_the_top_left_at_the_top_right() {
        assert_eq!(
            turned_corners(1),
            [
                Pos2::new(0.0, 1.0),
                Pos2::new(0.0, 0.0),
                Pos2::new(1.0, 0.0),
                Pos2::new(1.0, 1.0),
            ]
        );
    }

    #[test]
    fn turning_takes_whole_quarters_and_comes_back_round() {
        assert_eq!(
            turned_corners(0),
            [
                Pos2::new(0.0, 0.0),
                Pos2::new(1.0, 0.0),
                Pos2::new(1.0, 1.0),
                Pos2::new(0.0, 1.0),
            ]
        );
        assert_eq!(turned_corners(4), turned_corners(0));
        assert_eq!(turned_corners(7), turned_corners(3));
        // Half a turn puts each corner where the one across from it was.
        assert_eq!(turned_corners(2)[0], Pos2::new(1.0, 1.0));
        assert_eq!(turned_corners(2)[1], Pos2::new(0.0, 1.0));
    }

    /// A picture 400 by 200, drawn at half size from (10, 20).
    fn placed(turns: u8) -> Placement {
        let mut edit = PictureEdit::new(
            0,
            PictureSource::File(std::path::PathBuf::from("photo.png")),
            400,
            200,
        );
        for _ in 0..turns {
            edit = edit.turned(true);
        }
        let (wide, tall) = edit.displayed_size();
        let picture = Rect::from_min_size(pos2(10.0, 20.0), vec2(wide as f32, tall as f32) * 0.5);
        Placement::new(picture, Rect::EVERYTHING, &edit)
    }

    /// Runs the editor for one frame of a 1180 by 780 window with these
    /// pointer events, answering where the picture sits.
    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> Rect {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1180.0, 780.0))),
                events,
                ..Default::default()
            },
            |ui| show(app, ui.ctx()),
        );
        output.textures_delta.clear();
        // The picture is the one place that only senses a drag.
        ctx.viewport(|viewport| {
            viewport
                .prev_pass
                .widgets
                .layers()
                .flat_map(|(_, widgets)| widgets.iter())
                .find(|widget| widget.sense == Sense::DRAG)
                .map(|widget| widget.interact_rect)
        })
        .expect("the picture takes drags")
    }

    fn button(at: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Clicking an ink or the background while typing leaves the letters
    /// that follow going to the text.
    #[test]
    fn styling_a_text_does_not_interrupt_typing_it() {
        // A wide picture leaves room above the inks; a 16:9 one reaches them.
        for size in [(400, 200), (1600, 900)] {
            style_while_typing(size);
        }
    }

    fn style_while_typing((width, height): (u32, u32)) {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.picture_edit = Some(PictureEdit::new(
            0,
            PictureSource::File(std::path::PathBuf::from("photo.png")),
            width,
            height,
        ));
        app.picture_brush.tool = PictureTool::Text;
        let click = |app: &mut App, at: Pos2| {
            frame(app, &ctx, vec![egui::Event::PointerMoved(at)]);
            frame(app, &ctx, vec![button(at, true)]);
            frame(app, &ctx, vec![button(at, false)]);
            frame(app, &ctx, vec![]);
        };
        let at = frame(&mut app, &ctx, vec![]).center();
        click(&mut app, at);
        frame(&mut app, &ctx, vec![egui::Event::Text("a".into())]);
        for (name, letter) in [("Blue", "b"), ("Blue", "c"), ("Background", "d")] {
            let id = crate::ui::focus::named_button(&ctx, name).expect(name);
            let at = ctx.read_response(id).expect(name).rect.center();
            click(&mut app, at);
            frame(&mut app, &ctx, vec![egui::Event::Text(letter.into())]);
        }
        let typing = app.picture_edit.as_ref().unwrap().typing.as_ref();
        assert_eq!(
            typing.expect("still typing").text,
            "abcd",
            "{width}x{height}"
        );
        assert_eq!(app.picture_brush.ink, Ink::Blue);
        assert!(app.picture_brush.background);
    }

    /// A letter that arrives in the same frame as the Escape or the click
    /// that ends the typing is still in the text.
    #[test]
    fn the_last_letter_is_kept_however_typing_ends() {
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for by_click in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut app = App::headless(
                crate::paths::AppDirs::under(root.path()),
                crate::settings::Settings::default(),
            )
            .0;
            let ctx = egui::Context::default();
            app.attach(&ctx);
            app.picture_edit = Some(PictureEdit::new(
                0,
                PictureSource::File(std::path::PathBuf::from("photo.png")),
                400,
                200,
            ));
            app.picture_brush.tool = PictureTool::Text;
            let run = |app: &mut App, events: Vec<egui::Event>| {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1180.0, 780.0))),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        crate::ui::keys::handle(app, ui.ctx());
                        show(app, ui.ctx());
                    },
                );
                output.textures_delta.clear();
            };
            let at = pos2(590.0, 390.0);
            let beside = at + vec2(250.0, 150.0);
            run(&mut app, vec![]);
            run(&mut app, vec![egui::Event::PointerMoved(at)]);
            run(&mut app, vec![button(at, true)]);
            run(&mut app, vec![button(at, false)]);
            run(&mut app, vec![egui::Event::Text("A".into())]);
            let last = egui::Event::Text("B".into());
            if by_click {
                run(&mut app, vec![egui::Event::PointerMoved(beside)]);
                run(&mut app, vec![last, button(beside, true)]);
                run(&mut app, vec![button(beside, false)]);
            } else {
                run(&mut app, vec![last, escape.clone()]);
            }
            let edit = app.picture_edit.as_ref().expect("the editor stays open");
            assert!(edit.typing.is_none());
            assert_eq!(edit.selected.is_none(), by_click);
            let [Mark::Placed(placed)] = edit.marks.as_slice() else {
                panic!("not one text: {:?}", edit.marks);
            };
            assert_eq!(placed.lettering.as_ref().unwrap().text, "AB", "{by_click}");
        }
    }

    /// Undo pressed from the keyboard while the pointer still sizes a text
    /// takes the sizing back, and Redo brings it back as sharp as if the
    /// pointer had let go.
    #[test]
    fn sizing_cut_short_by_undo_comes_back_sharp() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.picture_brush.tool = PictureTool::Text;
        let mut edit = PictureEdit::new(
            0,
            PictureSource::File(std::path::PathBuf::from("photo.png")),
            400,
            200,
        );
        edit.typing = Some(Typing {
            replaces: None,
            text: "Hi".into(),
            centre: [200.0, 100.0],
            angle: 0.0,
            tall: 20.0,
            ending: None,
        });
        app.picture_edit = Some(edit);
        let middle = frame(&mut app, &ctx, vec![]).center();
        settle(&ctx, app.picture_edit.as_mut().unwrap(), Brush::default());
        frame(&mut app, &ctx, vec![]);
        let text = |app: &App| match app.picture_edit.as_ref().unwrap().marks.as_slice() {
            [Mark::Placed(placed)] => placed.clone(),
            other => panic!("not one text: {other:?}"),
        };
        let before = text(&app);

        let picture = Rect::from_center_size(middle, vec2(1124.0, 562.0));
        let edit = app.picture_edit.as_ref().unwrap();
        let place = Placement::new(picture, Rect::EVERYTHING, edit);
        let corner = place.to_screen(before.corners()[2]);
        let to = middle + (corner - middle) * 3.0;
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(corner)]);
        frame(&mut app, &ctx, vec![button(corner, true)]);
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(to)]);
        assert!(
            text(&app).size[0] > before.size[0] * 2.5,
            "it is being sized"
        );

        let undo = crate::ui::focus::named_button(&ctx, "Undo").expect("Undo");
        ctx.memory_mut(|memory| memory.request_focus(undo));
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![enter]);
        assert_eq!(text(&app), before, "Undo takes the sizing back");
        app.picture_edit.as_mut().unwrap().redo();
        let after = text(&app);
        assert!(after.size[0] > before.size[0] * 2.5);
        assert!(
            after.picture.height > before.picture.height * 2,
            "drawn anew at its size, not stretched"
        );
    }

    /// Undo in a new text never brings back the words of another one.
    #[test]
    fn a_new_text_starts_without_the_last_one_s_undo() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.picture_edit = Some(PictureEdit::new(
            0,
            PictureSource::File(std::path::PathBuf::from("photo.png")),
            400,
            200,
        ));
        app.picture_brush.tool = PictureTool::Text;
        let picture = frame(&mut app, &ctx, vec![]);
        let click = |app: &mut App, at: Pos2| {
            frame(app, &ctx, vec![egui::Event::PointerMoved(at)]);
            frame(app, &ctx, vec![button(at, true)]);
            frame(app, &ctx, vec![button(at, false)]);
        };
        click(&mut app, picture.center());
        frame(&mut app, &ctx, vec![egui::Event::Text("first".into())]);
        // The field keeps a step for Undo once the text rests for a second.
        for _ in 0..90 {
            frame(&mut app, &ctx, vec![]);
        }
        let corner = picture.min + vec2(60.0, 60.0);
        // The first click puts the text down, the second starts another.
        click(&mut app, corner);
        for _ in 0..60 {
            frame(&mut app, &ctx, vec![]);
        }
        click(&mut app, corner);
        frame(&mut app, &ctx, vec![]);
        let undo = egui::Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        frame(&mut app, &ctx, vec![undo]);
        let edit = app.picture_edit.as_ref().unwrap();
        assert_eq!(edit.marks.len(), 1);
        assert_eq!(edit.typing.as_ref().expect("a new text").text, "");
    }

    /// Text typed on a turned picture stands upright where it was clicked,
    /// can be dragged, and is taken back step by step.
    #[test]
    fn text_is_typed_moved_and_undone() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let edit = PictureEdit::new(
            0,
            PictureSource::File(std::path::PathBuf::from("photo.png")),
            400,
            200,
        );
        app.picture_edit = Some(edit.turned(true));
        app.picture_brush.tool = PictureTool::Text;
        let picture = frame(&mut app, &ctx, vec![]);
        let at = picture.center();
        let moved = |to| egui::Event::PointerMoved(to);
        frame(&mut app, &ctx, vec![moved(at)]);
        frame(&mut app, &ctx, vec![button(at, true)]);
        frame(&mut app, &ctx, vec![button(at, false)]);
        assert!(app.picture_edit.as_ref().unwrap().typing.is_some());
        frame(&mut app, &ctx, vec![egui::Event::Text("Hi".into())]);
        let brush = app.picture_brush;
        settle(&ctx, app.picture_edit.as_mut().unwrap(), brush);
        let placed = |app: &App| {
            let edit = app.picture_edit.as_ref().unwrap();
            edit.selected_mark().expect("the text is selected").clone()
        };
        let text = placed(&app);
        assert_eq!(text.lettering.as_ref().unwrap().text, "Hi");
        assert!(near(text.centre, [200.0, 100.0]), "{:?}", text.centre);
        assert_eq!(text.angle, -std::f32::consts::FRAC_PI_2);

        // To the right on a picture turned clockwise is up in the source.
        frame(&mut app, &ctx, vec![]);
        let to = at + vec2(30.0, 0.0);
        frame(&mut app, &ctx, vec![button(at, true)]);
        frame(&mut app, &ctx, vec![moved(to)]);
        frame(&mut app, &ctx, vec![button(to, false)]);
        let after = placed(&app);
        assert!((after.centre[0] - 200.0).abs() < 0.01);
        assert!(after.centre[1] < 90.0, "{:?}", after.centre);
        let edit = app.picture_edit.as_mut().unwrap();
        edit.undo();
        assert_eq!(edit.marks, [Mark::Placed(text)]);
        edit.undo();
        assert!(edit.marks.is_empty() && !edit.can_undo());
    }

    fn near(a: Point, b: Point) -> bool {
        (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01
    }

    /// A drag across a picture turned a quarter clockwise lands in the
    /// source's own pixels, where writing it draws, and a click with the pen
    /// leaves a dot.
    #[test]
    fn the_pointer_draws_on_a_turned_picture_in_its_own_pixels() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let edit = PictureEdit::new(
            0,
            PictureSource::File(std::path::PathBuf::from("photo.png")),
            400,
            200,
        )
        .turned(true);
        app.picture_edit = Some(edit.clone());
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let picture = frame(&mut app, &ctx, Vec::new());
        let place = Placement::new(picture, Rect::EVERYTHING, &edit);
        let (from, to) = ([40.0, 30.0], [300.0, 150.0]);
        let (start, end) = (place.to_screen(from), place.to_screen(to));
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(start)]);
        frame(&mut app, &ctx, vec![button(start, true)]);
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(start.lerp(end, 0.5))],
        );
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(end)]);
        frame(&mut app, &ctx, vec![button(end, false)]);
        let marks = app.picture_edit.as_ref().unwrap().marks.clone();
        let [Mark::Pen { points, .. }] = marks.as_slice() else {
            panic!("one pen line, got {marks:?}");
        };
        assert_eq!(points.len(), 3, "{points:?}");
        assert!(near(points[0], from), "{points:?}");
        assert!(near(points[2], to), "{points:?}");
        let dot = [350.0, 20.0];
        let at = place.to_screen(dot);
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
        frame(&mut app, &ctx, vec![button(at, true)]);
        frame(&mut app, &ctx, vec![button(at, false)]);
        let marks = &app.picture_edit.as_ref().unwrap().marks;
        assert!(
            matches!(marks.get(1), Some(Mark::Pen { points, .. }) if points.len() == 1 && near(points[0], dot)),
            "a click leaves a dot, got {marks:?}"
        );
        // A quick click, and a last move that comes with the release.
        frame(&mut app, &ctx, vec![button(at, true), button(at, false)]);
        frame(&mut app, &ctx, Vec::new());
        let marks = &app.picture_edit.as_ref().unwrap().marks;
        assert!(
            matches!(marks.as_slice(), [_, _, Mark::Pen { points, .. }] if near(points[0], dot)),
            "a click within one frame leaves one dot, got {marks:?}"
        );
        app.picture_brush.tool = PictureTool::Arrow;
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(start)]);
        frame(&mut app, &ctx, vec![button(start, true)]);
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(end), button(end, false)],
        );
        let marks = &app.picture_edit.as_ref().unwrap().marks;
        assert!(
            matches!(marks.last(), Some(Mark::Arrow { from: a, to: b, .. }) if near(*a, from) && near(*b, to)),
            "the arrow reaches where the button went up, got {marks:?}"
        );
    }

    /// A screenshot tool may save its next picture under the same name: the
    /// editor keeps showing the one it opened, which is the one written.
    #[test]
    fn the_editor_shows_the_picture_it_opened_after_its_file_is_replaced() {
        let solid = |colour: [u8; 3]| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            // Wider than a thumbnail may be.
            image::RgbImage::from_pixel(5000, 20, image::Rgb(colour))
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let path = root.path().join("screenshot.png");
        let read = crate::backend::picture_edit::inspect(solid([255, 0, 0])).unwrap();
        std::fs::write(&path, solid([0, 0, 255])).unwrap();
        app.picture_edit = Some(PictureEdit::of_file(0, path, read));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let shown = loop {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    max_texture_side: Some(8192),
                    ..Default::default()
                },
                |ui| show(&mut app, ui.ctx()),
            );
            let picture = output
                .textures_delta
                .set
                .values()
                .flatten()
                .find_map(|delta| {
                    let egui::ImageData::Color(image) = &delta.image;
                    (image.width() == 5000).then(|| image.pixels()[0])
                });
            output.textures_delta.clear();
            if let Some(picture) = picture {
                break picture;
            }
            assert!(std::time::Instant::now() < deadline, "no picture shown");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(shown, Color32::RED);
    }

    /// Picking another tool from the keys while the pointer is still down
    /// keeps the line drawn so far, and Undo can take it back.
    #[test]
    fn picking_a_tool_mid_stroke_keeps_the_stroke() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let edit = PictureEdit::new(
            0,
            PictureSource::File(std::path::PathBuf::from("photo.png")),
            400,
            200,
        );
        app.picture_edit = Some(edit.clone());
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let picture = frame(&mut app, &ctx, Vec::new());
        let place = Placement::new(picture, Rect::EVERYTHING, &edit);
        let (start, end) = (
            place.to_screen([40.0, 30.0]),
            place.to_screen([300.0, 150.0]),
        );
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(start)]);
        frame(&mut app, &ctx, vec![button(start, true)]);
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(end)]);
        let key = |key, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Tab, true), key(egui::Key::Tab, false)],
        );
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, true), key(egui::Key::Enter, false)],
        );
        frame(&mut app, &ctx, Vec::new());
        assert_eq!(
            app.picture_brush.tool,
            PictureTool::Crop,
            "Tab and Enter picked the crop"
        );
        let edit = app.picture_edit.as_ref().unwrap();
        assert!(edit.drawing.is_none(), "no line is left half drawn");
        assert!(
            matches!(edit.marks.as_slice(), [Mark::Pen { .. }]),
            "the line drawn so far is kept, got {:?}",
            edit.marks
        );
    }

    /// A picture shown larger than the GPU takes as one texture still gets
    /// its marks, on a texture of the largest size it takes.
    #[test]
    fn the_marks_layer_stays_within_the_largest_texture() {
        let ctx = egui::Context::default();
        let mut edit = PictureEdit::new(
            0,
            PictureSource::File(std::path::PathBuf::from("photo.png")),
            400,
            200,
        );
        edit.begin_mark(Brush::default(), [0.0, 0.0]);
        edit.extend_mark([400.0, 200.0], 1.0);
        edit.finish_mark();
        let most = ctx.input(|input| input.max_texture_side);
        let picture = Rect::from_min_size(Pos2::ZERO, vec2(most as f32 * 2.0, most as f32));
        let mut cache = None;
        let palette = theme::Palette::dark();
        let place = Placement::new(picture, Rect::EVERYTHING, &edit);
        let shown = marks_texture(&ctx, &mut cache, &edit.marks, &edit, place, palette);
        assert_eq!(shown.map(|(_, rect)| rect), Some(picture));
        let size = cache
            .as_ref()
            .map(|layer: &MarksLayer| layer.texture.resolution());
        assert_eq!(size, Some([most, most / 2]));
    }

    #[test]
    fn a_point_on_screen_names_the_sources_pixel_under_it() {
        // Unturned: half size, from the picture's corner.
        assert_eq!(placed(0).to_source(pos2(60.0, 45.0)), [100.0, 50.0]);
        // Turned a quarter clockwise, the source's top-left corner sits at
        // the top right of the picture on screen, which is 100 wide.
        let turned = placed(1);
        assert_eq!(turned.to_screen([0.0, 0.0]), pos2(110.0, 20.0));
        assert_eq!(turned.to_source(pos2(110.0, 20.0)), [0.0, 0.0]);
        assert_eq!(turned.to_source(pos2(10.0, 220.0)), [400.0, 200.0]);
        for turns in 0..4 {
            let place = placed(turns);
            let point = [123.0, 45.0];
            let back = place.to_source(place.to_screen(point));
            assert!(
                (back[0] - point[0]).abs() < 1e-3 && (back[1] - point[1]).abs() < 1e-3,
                "{turns}: {back:?}"
            );
        }
    }
}
