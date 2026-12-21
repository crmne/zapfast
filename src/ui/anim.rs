//! Short entrance animations: dialogs, pickers, pages, chats, side panes
//! and hover cards fade in and settle instead of appearing at once.
//!
//! Each animation is keyed by an id and starts the first frame it is drawn,
//! or again after a frame without it, so it plays every time the thing
//! opens. Under a screen reader, and in tests, everything is already in
//! place: the reader gains nothing from motion (see [`crate::motion`]), and
//! a test's clock does not move.

use std::hash::Hash;

use egui::{Context, Frame, Id, Margin};

/// How long a dialog or picker takes to open, in seconds.
pub const OPEN: f32 = 0.18;
/// How long a page or chat takes to fade in.
pub const SWITCH: f32 = 0.16;
/// How far a dialog rises as it opens, in points.
const RISE: f32 = 10.0;

#[derive(Clone, Copy)]
struct Start {
    time: f64,
    frame: u64,
    key: u64,
}

fn still(ctx: &Context) -> bool {
    cfg!(test) || crate::motion::screen_reader_attached(ctx)
}

fn progress(ctx: &Context, id: Id, key: u64, seconds: f32) -> f32 {
    if still(ctx) {
        return 1.0;
    }
    let now = ctx.input(|input| input.time);
    let frame = ctx.cumulative_frame_nr();
    let id = id.with("ui-anim");
    let start = ctx.data_mut(|data| data.get_temp::<Start>(id));
    let start = match start {
        // Drawn last frame as the same thing: carry on.
        Some(start) if start.frame + 1 >= frame && start.key == key => start.time,
        _ => now,
    };
    ctx.data_mut(|data| {
        data.insert_temp(
            id,
            Start {
                time: start,
                frame,
                key,
            },
        );
    });
    let linear = ((now - start) as f32 / seconds).clamp(0.0, 1.0);
    if linear < 1.0 {
        ctx.request_repaint();
    }
    ease_out(linear)
}

/// A cubic ease-out: quick at first, settling gently.
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// From 0 to 1 over `seconds` since `id` was first drawn, eased.
pub fn appear(ctx: &Context, id: Id, seconds: f32) -> f32 {
    progress(ctx, id, 0, seconds)
}

/// As [`appear`], starting over whenever `value` changes, such as the chat
/// on screen.
pub fn on_change(ctx: &Context, id: Id, value: &impl Hash, seconds: f32) -> f32 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    progress(ctx, id, std::hash::Hasher::finish(&hasher), seconds)
}

/// Grows the floating `layer` from 94% of its size at `pivot` as `t` goes
/// to 1. Paired with `ui.multiply_opacity(t)` inside it, a picker pops in.
pub fn grow_layer(ctx: &Context, layer: egui::LayerId, pivot: egui::Pos2, t: f32) {
    let scale = 0.94 + 0.06 * t;
    let shift = pivot.to_vec2() * (1.0 - scale);
    ctx.set_transform_layer(layer, egui::emath::TSTransform::new(shift, scale));
}

/// `frame` faded to `t`, and lowered by what it has left to rise.
pub fn rising_frame(frame: Frame, t: f32) -> Frame {
    let mut frame = faded_frame(frame, t);
    let rise = ((1.0 - t) * RISE).round() as i8;
    frame.outer_margin = Margin {
        top: frame.outer_margin.top + rise,
        bottom: frame.outer_margin.bottom - rise.min(frame.outer_margin.bottom),
        ..frame.outer_margin
    };
    frame
}

/// `frame`'s fill, edge and shadow faded to `t`.
pub fn faded_frame(mut frame: Frame, t: f32) -> Frame {
    frame.fill = frame.fill.gamma_multiply(t);
    frame.stroke.color = frame.stroke.color.gamma_multiply(t);
    frame.shadow.color = frame.shadow.color.gamma_multiply(t);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_see_everything_in_place() {
        let ctx = Context::default();
        assert_eq!(appear(&ctx, Id::unique("x"), OPEN), 1.0);
    }

    #[test]
    fn the_ease_starts_and_ends_where_it_should() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(ease_out(0.5) > 0.5);
    }

    #[test]
    fn a_fully_open_frame_is_the_frame() {
        let frame = Frame::new()
            .fill(egui::Color32::RED)
            .inner_margin(Margin::same(4));
        assert_eq!(rising_frame(frame, 1.0), frame);
    }
}
