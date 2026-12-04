//! Pacing for decorative animations while a screen reader is attached.
//!
//! On Windows a window that redraws every frame keeps its thread busy
//! drawing or blocked in the vsync swap, and that thread is the only one
//! that can answer the `WM_GETOBJECT` messages a screen reader sends to the
//! window. Each one waits for the next frame, a key press needs many, and
//! NVDA freezes for a second or two per key press while, say, a contact is
//! typing. So while a reader is attached, animations that only show that
//! something is happening (typing dots, spinners, the recording light) draw
//! about ten frames a second. Their phase follows the clock, so they move in
//! steps rather than slow down. Without a reader every request is exactly
//! what it was. Video and other content keep their own rate.

use std::time::Duration;

/// The wait between frames of a stepped animation: about ten frames a
/// second, which leaves the window's thread about as free as when idle.
pub const STEP: Duration = Duration::from_millis(100);

/// Leave an idle text cursor visible instead of repainting it indefinitely.
const CURSOR_BLINK_IDLE: f64 = 5.0;

#[derive(Clone, Default)]
struct CursorActivity {
    focus: Option<egui::Id>,
    last_input: Option<f64>,
}

impl CursorActivity {
    fn blinking(&mut self, now: f64, focus: Option<egui::Id>, input: bool) -> bool {
        if focus.is_none() {
            self.focus = None;
            self.last_input = None;
            return false;
        }
        if input || self.focus != focus || self.last_input.is_none() {
            self.focus = focus;
            self.last_input = Some(now);
        }
        now - self.last_input.unwrap_or(now) < CURSOR_BLINK_IDLE
    }
}

/// Restores the context style after the frame, including on early returns.
pub struct CursorStyleGuard(egui::Context);

impl Drop for CursorStyleGuard {
    fn drop(&mut self) {
        self.0
            .global_style_mut(|style| style.visuals.text_cursor.blink = true);
    }
}

/// Stop blinking after inactivity, and restart on input or a focus change.
/// The state belongs to the egui context so a replacement window starts fresh.
/// Keep the returned guard alive while drawing, including top-level modals.
pub fn idle_text_cursor(ui: &mut egui::Ui, user_input: bool) -> Option<CursorStyleGuard> {
    if !ui.visuals().text_cursor.blink {
        return None;
    }
    let ctx = ui.ctx().clone();
    let (now, window_focused) = ctx.input(|input| (input.time, input.focused));
    let focus = if window_focused {
        ctx.memory(|memory| memory.focused())
    } else {
        None
    };
    let id = egui::Id::unique("idle-text-cursor");
    let mut activity = ctx.data_mut(|data| data.get_temp::<CursorActivity>(id).unwrap_or_default());
    let blink = activity.blinking(now, focus, user_input);
    ctx.data_mut(|data| data.insert_temp(id, activity));
    ui.style_mut().visuals.text_cursor.blink = blink;
    if !blink && ctx.global_style().visuals.text_cursor.blink {
        ctx.global_style_mut(|style| style.visuals.text_cursor.blink = false);
        Some(CursorStyleGuard(ctx))
    } else {
        None
    }
}

/// Whether a screen reader, or another assistive client, reads the window.
/// egui has no public flag, but it builds accessibility nodes only while
/// AccessKit is active, and the root's node always exists then, so probing
/// it adds nothing to the tree.
pub fn screen_reader_attached(ctx: &egui::Context) -> bool {
    ctx.accesskit_node_builder(egui::accesskit_root_id(), |_| ())
        .is_some()
}

/// Asks for the next frame of a decorative animation: at the next refresh,
/// or a [`STEP`] later while a screen reader is attached.
#[track_caller]
pub fn request_frame(ctx: &egui::Context) {
    if screen_reader_attached(ctx) {
        ctx.request_repaint_after(STEP);
    } else {
        ctx.request_repaint();
    }
}

/// The wait between frames of a decorative animation that loops for as long
/// as its state lasts, such as the typing dots: about 30 frames a second
/// whatever the display's refresh rate. Every frame relays out the whole
/// window, and at 144 Hz a contact typing kept half a core busy (#1149).
pub const LOOP_FRAME: Duration = Duration::from_micros(33_333);

/// Asks for the next frame of a looping decorative animation a
/// [`LOOP_FRAME`] after this one, or a [`STEP`] while a screen reader is
/// attached.
#[track_caller]
pub fn request_loop_frame(ctx: &egui::Context) {
    request_frame_after(ctx, LOOP_FRAME);
}

/// Like [`request_frame`], for an animation that already waits `delay`
/// between frames: at least a [`STEP`] while a screen reader is attached.
#[track_caller]
pub fn request_frame_after(ctx: &egui::Context, delay: Duration) {
    ctx.request_repaint_after(frame_delay(ctx, delay));
}

/// `delay`, or at least a [`STEP`] while a screen reader is attached.
pub fn frame_delay(ctx: &egui::Context, delay: Duration) -> Duration {
    if screen_reader_attached(ctx) {
        delay.max(STEP)
    } else {
        delay
    }
}

/// A value on its way somewhere: where it started, where it is going, and
/// when it set off.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Transition {
    from: f32,
    target: f32,
    start: f64,
}

impl Transition {
    fn at(&self, elapsed: f64, duration: f32) -> f32 {
        let time = (elapsed / f64::from(duration)).clamp(0.0, 1.0) as f32;
        self.from + (self.target - self.from) * egui::emath::easing::cubic_out(time)
    }
}

/// A sixtieth of a second: a gliding value sets off that far back, so the
/// frame that changes its target already shows it moving.
const AHEAD: f64 = 1.0 / 60.0;

/// `target`, or the value on its way there: it sets off from where it was
/// when the target changed, quickly at first, and arrives `duration` seconds
/// later. A target that changes on the way turns it from wherever it has got
/// to. With `animate` false it is the target at once, as for a window nobody
/// is looking at. Tests lay everything out at once too, so that what they
/// measure does not depend on the clock, unless a test asks to see it move.
/// Call once a frame for each `id`.
pub fn glide(ctx: &egui::Context, id: egui::Id, target: f32, duration: f32, animate: bool) -> f32 {
    if !animate || !motion_shown(ctx) {
        ctx.data_mut(|data| data.remove::<Transition>(id));
        return target;
    }
    let now = ctx.input(|input| input.time);
    let mut transition = ctx
        .data_mut(|data| data.get_temp::<Transition>(id))
        .unwrap_or(Transition {
            from: target,
            target,
            start: now - f64::from(duration),
        });
    if transition.target != target {
        transition.from = transition.at(now - transition.start, duration);
        transition.target = target;
        transition.start = now - AHEAD.min(f64::from(duration));
    }
    ctx.data_mut(|data| data.insert_temp(id, transition));
    let elapsed = now - transition.start;
    if elapsed < f64::from(duration) {
        request_frame(ctx);
    }
    transition.at(elapsed, duration)
}

/// Where a value on its way somewhere is this frame, if it is on its way at
/// all: `None` once it has arrived, when it is not shown moving, or before
/// [`glide`] has first been called for `id`. It only asks: the move is left
/// as it was, and [`glide`] is still to be called for `id` in that frame.
/// For what must make room for the value before the frame lays out what it
/// moves, as the composer's panel does for its field.
pub fn gliding_at(ctx: &egui::Context, id: egui::Id, duration: f32) -> Option<f32> {
    if !motion_shown(ctx) {
        return None;
    }
    let transition = ctx.data(|data| data.get_temp::<Transition>(id))?;
    let elapsed = ctx.input(|input| input.time) - transition.start;
    (elapsed < f64::from(duration)).then(|| transition.at(elapsed, duration))
}

/// Ends the moves of `ids` when what they move was not drawn in the frame
/// before this one, so that the next [`glide`] for each starts from its
/// target, settled. Call it where the thing is drawn, before anything asks
/// [`gliding_at`] about its moves, and [`drawn`] once in every frame that
/// draws it: a frame that shows something else in its place, as a composer
/// showing a selection bar, leaves it undrawn. For what is off screen for a
/// while, as a chat's composer while another chat is open. By the time it is
/// back its moves are over, and what it measures anew there, as a draft in a
/// window resized meanwhile, is shown where it ends up rather than moving
/// into place from where it was. Drawn frame after frame, its moves go on as
/// they were.
pub fn settle_when_undrawn(
    ctx: &egui::Context,
    watched: egui::Id,
    ids: impl IntoIterator<Item = egui::Id>,
) {
    let frame = ctx.cumulative_frame_nr();
    let last = ctx.data(|data| data.get_temp::<u64>(watched));
    if last.is_some_and(|last| frame - last > 1) {
        ctx.data_mut(|data| ids.into_iter().for_each(|id| data.remove::<Transition>(id)));
    }
}

/// Marks what [`settle_when_undrawn`] watches as drawn in this frame.
pub fn drawn(ctx: &egui::Context, watched: egui::Id) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|data| data.insert_temp(watched, frame));
}

/// Whether a change may move smoothly in this frame.
fn motion_shown(ctx: &egui::Context) -> bool {
    cfg!(not(test))
        || ctx.data(|data| {
            data.get_temp::<bool>(egui::Id::unique("motion-shown"))
                .unwrap_or(false)
        })
}

/// Lets a test see a change move: by default a test gets the end of every
/// move at once.
#[cfg(test)]
pub(crate) fn show_motion(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("motion-shown"), true));
}
/// egui's own spinner, which asks for every frame, stepped while a screen
/// reader is attached. Without one this is exactly `ui.spinner()`.
pub fn egui_spinner(ui: &mut egui::Ui) -> egui::Response {
    if !screen_reader_attached(ui.ctx()) {
        return ui.spinner();
    }
    // The same size, node and stroke as `egui::Spinner`, but stepped.
    let size = ui.style().spacing.interact_size.y;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::new(egui::Role::ProgressIndicator));
    if ui.is_rect_visible(rect) {
        request_frame(ui.ctx());
        let color = ui.visuals().strong_text_color();
        let radius = (rect.height().min(rect.width()) / 2.0) - 2.0;
        let n_points = (radius.round() as u32).clamp(8, 128);
        let time = ui.input(|input| input.time);
        let start_angle = time * std::f64::consts::TAU;
        let end_angle = start_angle + 240_f64.to_radians() * time.sin();
        let points = (0..n_points)
            .map(|index| {
                let angle = egui::emath::lerp(
                    start_angle..=end_angle,
                    f64::from(index) / f64::from(n_points),
                );
                let (sin, cos) = angle.sin_cos();
                rect.center() + radius * egui::vec2(cos as f32, sin as f32)
            })
            .collect();
        ui.painter()
            .add(egui::Shape::line(points, egui::Stroke::new(3.0, color)));
    }
    response
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn idle_cursor_stays_visible_and_resumes_on_input_or_focus_change() {
        let first = egui::Id::unique("first");
        let second = egui::Id::unique("second");
        let mut activity = CursorActivity::default();
        assert!(!activity.blinking(0.0, None, false));
        assert!(activity.blinking(1.0, Some(first), false));
        assert!(activity.blinking(5.9, Some(first), false));
        assert!(!activity.blinking(6.0, Some(first), false));
        assert!(activity.blinking(7.0, Some(first), true));
        assert!(!activity.blinking(12.0, Some(first), false));
        assert!(activity.blinking(12.0, Some(second), false));
        assert!(!activity.blinking(13.0, None, false));
        assert!(activity.blinking(30.0, Some(second), false));
    }

    #[test]
    fn idle_text_field_does_not_keep_requesting_cursor_repaints() {
        let ctx = reading(false);
        let field = egui::Id::unique("idle-field");
        ctx.memory_mut(|memory| memory.request_focus(field));
        let mut text = String::new();
        let mut draw = |ui: &mut egui::Ui| {
            let _cursor_style = idle_text_cursor(ui, false);
            ui.add(egui::TextEdit::singleline(&mut text).id(field));
        };
        // egui styles a widget it has not seen before by its default state
        // and asks for another pass to style it right.
        let _ = delay_after(&ctx, 1.0, &mut draw);
        let _ = delay_after(&ctx, 1.1, &mut draw);
        let (idle, _) = delay_after(&ctx, 7.0, &mut draw);
        assert!(idle > Duration::from_secs(1), "idle redraw in {idle:?}");

        let (active, _) = delay_after(&ctx, 8.0, |ui| {
            let _cursor_style = idle_text_cursor(ui, true);
            ui.add(egui::TextEdit::singleline(&mut text).id(field));
        });
        assert!(active < Duration::from_secs(1), "cursor did not resume");
    }

    #[test]
    fn idle_modal_field_stops_blinking_and_restores_the_context_style() {
        let ctx = reading(false);
        let field = egui::Id::unique("modal-field");
        let mut text = String::new();
        let mut draw = |ui: &mut egui::Ui| {
            let _cursor_style = idle_text_cursor(ui, false);
            egui::Modal::new(egui::Id::unique("modal")).show(ui.ctx(), |ui| {
                ui.add(egui::TextEdit::singleline(&mut text).id(field));
            });
        };
        ctx.memory_mut(|memory| memory.request_focus(field));
        let _ = delay_after(&ctx, 1.0, &mut draw);
        let _ = delay_after(&ctx, 2.0, &mut draw);
        let (idle, _) = delay_after(&ctx, 7.0, &mut draw);
        assert!(idle > Duration::from_secs(1), "modal redraw in {idle:?}");
        assert!(ctx.global_style().visuals.text_cursor.blink);
    }

    /// Runs one pass at `time` and returns how long egui asks the window to
    /// wait before the next one.
    fn delay_after(
        ctx: &egui::Context,
        time: f64,
        draw: impl FnMut(&mut egui::Ui),
    ) -> (Duration, Vec<egui::epaint::ClippedShape>) {
        let mut output = ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                ..Default::default()
            },
            draw,
        );
        output.textures_delta.clear();
        (
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            output.shapes,
        )
    }

    /// A context with AccessKit on or off, past the passes egui asks for
    /// by itself after starting.
    pub(crate) fn reading(reader: bool) -> egui::Context {
        let ctx = egui::Context::default();
        if reader {
            ctx.enable_accesskit();
        }
        settle(&ctx);
        ctx
    }

    /// Runs empty passes until egui asks for no further frame.
    pub(crate) fn settle(ctx: &egui::Context) {
        for _ in 0..10 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| ());
            output.textures_delta.clear();
            if output.viewport_output[&egui::ViewportId::ROOT].repaint_delay == Duration::MAX {
                return;
            }
        }
        panic!("egui kept asking for frames");
    }

    /// A delay of one step: egui waits as long as it is asked to.
    fn is_a_step(delay: Duration) -> bool {
        delay == STEP
    }

    #[test]
    fn the_probe_follows_accesskit_and_adds_no_node() {
        let nodes = |reader: bool, probe: bool| {
            let ctx = reading(reader);
            let mut attached = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label("text");
                if probe {
                    attached = Some(screen_reader_attached(ui.ctx()));
                }
            });
            output.textures_delta.clear();
            let count = output
                .platform_output
                .accesskit_update
                .map(|update| update.nodes.len());
            (attached, count)
        };
        assert_eq!(nodes(false, true), (Some(false), None));
        let (attached, probed) = nodes(true, true);
        assert_eq!(attached, Some(true));
        assert_eq!(probed, nodes(true, false).1);
        assert!(probed.is_some());
    }

    #[test]
    fn decorative_frames_are_immediate_without_a_reader_and_stepped_with_one() {
        let (plain, _) = delay_after(&reading(false), 0.0, |ui| request_frame(ui.ctx()));
        assert_eq!(plain, Duration::ZERO);
        let (stepped, _) = delay_after(&reading(true), 0.0, |ui| request_frame(ui.ctx()));
        assert!(is_a_step(stepped), "{stepped:?}");
    }

    #[test]
    fn timed_animations_wait_at_least_a_step_with_a_reader() {
        let timed = |reader: bool, delay: u64| {
            delay_after(&reading(reader), 0.0, |ui| {
                request_frame_after(ui.ctx(), Duration::from_millis(delay));
            })
            .0
        };
        // Without a reader every delay is what was asked for.
        assert_eq!(timed(false, 33), Duration::from_millis(33));
        assert_eq!(timed(false, 150), Duration::from_millis(150));
        assert!(is_a_step(timed(true, 33)), "{:?}", timed(true, 33));
        // A slower animation keeps its own pace.
        assert_eq!(timed(true, 150), Duration::from_millis(150));
    }

    /// Schedules passes the way eframe does, the next one `repaint_delay`
    /// after the previous ended, and counts them over two seconds.
    fn frames_in_two_seconds(reader: bool) -> usize {
        let ctx = reading(reader);
        // A frame of a maximised 4K window costs about this much.
        let cost = 0.010;
        let mut time = 0.0;
        let mut frames = 0;
        while time < 2.0 {
            let (delay, _) = delay_after(&ctx, time, |ui| request_frame(ui.ctx()));
            frames += 1;
            // An immediate repaint waits for the next refresh at most.
            time += cost + delay.as_secs_f64().max(1.0 / 60.0 - cost);
        }
        frames
    }

    #[test]
    fn looping_animations_wait_a_loop_frame_whatever_the_refresh_rate() {
        for predicted_dt in [1.0 / 60.0, 1.0 / 144.0] {
            let ctx = reading(false);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    predicted_dt,
                    ..Default::default()
                },
                |ui| request_loop_frame(ui.ctx()),
            );
            output.textures_delta.clear();
            let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert!(
                delay.abs_diff(LOOP_FRAME) < Duration::from_millis(1),
                "{delay:?} at {predicted_dt}"
            );
        }
        let (stepped, _) = delay_after(&reading(true), 0.0, |ui| request_loop_frame(ui.ctx()));
        assert!(is_a_step(stepped), "{stepped:?}");
    }

    #[test]
    fn stepped_animations_draw_about_ten_frames_a_second() {
        let stepped = frames_in_two_seconds(true);
        assert!((18..=24).contains(&stepped), "{stepped} frames in 2 s");
        let plain = frames_in_two_seconds(false);
        assert!(plain >= 118, "{plain} frames in 2 s");
    }

    #[test]
    fn a_gliding_value_leaves_quickly_arrives_and_turns_back_from_where_it_is() {
        let ctx = reading(false);
        let id = egui::Id::unique("gliding");
        let glide_at = |time: f64, target: f32, animate: bool| {
            let mut value = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ui| value = Some(glide(ui.ctx(), id, target, 0.2, animate)),
            );
            output.textures_delta.clear();
            value.expect("the value is asked for")
        };
        // A test gets the end of a move at once, as a window nobody looks at does.
        assert_eq!(glide_at(10.0, 0.0, true), 0.0);
        assert_eq!(glide_at(10.01, 1.0, true), 1.0, "in a test");
        show_motion(&ctx);
        assert_eq!(glide_at(10.1, 0.0, true), 0.0, "it starts where it is");
        // It sets off a frame back: a twelfth of the way in time, nearly a
        // quarter of the way there.
        let soon = 1.0 - (11.0_f32 / 12.0).powi(3);
        assert!((glide_at(10.2, 1.0, true) - soon).abs() < 1e-5);
        let past = 1.0 - (5.0_f32 / 12.0).powi(3);
        assert!((glide_at(10.3, 1.0, true) - past).abs() < 1e-5);
        assert_eq!(glide_at(10.4, 1.0, true), 1.0, "it arrives on time");
        // Turned back at 10.4, it is a frame into the way down.
        assert!((glide_at(10.4, 0.0, true) - (1.0 - soon)).abs() < 1e-5);
        // Sent forward again from where it has got to, most of the way down,
        // it is a frame into the way up from there.
        let turned = glide_at(10.5, 1.0, true);
        assert!(
            (turned - (1.0 - past) - past * soon).abs() < 1e-5,
            "{turned}"
        );
        assert_eq!(glide_at(10.8, 1.0, true), 1.0);
        assert_eq!(
            glide_at(10.9, 0.0, false),
            0.0,
            "not animating, it is the target"
        );
    }

    /// Asked where a gliding value is, `gliding_at` tells without moving it:
    /// the same as `glide` then gives, nothing before the first call, once
    /// it has arrived, or when moves are not shown.
    #[test]
    fn a_gliding_value_can_be_asked_where_it_is_without_moving_it() {
        let ctx = reading(false);
        let id = egui::Id::unique("gliding");
        let ask = |time: f64, target: f32, animate: bool| {
            let (mut asked, mut given) = (None, None);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    asked = gliding_at(ui.ctx(), id, 0.2);
                    given = Some(glide(ui.ctx(), id, target, 0.2, animate));
                },
            );
            output.textures_delta.clear();
            (asked, given.expect("the value is asked for"))
        };
        assert_eq!(
            ask(10.0, 0.0, true),
            (None, 0.0),
            "before the first call: nothing"
        );
        show_motion(&ctx);
        assert_eq!(ask(10.1, 0.0, true), (None, 0.0), "at its target: nothing");
        // Asked first in the frame that turns it, it has not turned yet: it
        // is where it was, at the old target, which it has reached.
        let (asked, given) = ask(10.2, 1.0, true);
        assert_eq!(asked, None, "still at the old target, arrived");
        let soon = 1.0 - (11.0_f32 / 12.0).powi(3);
        assert!((given - soon).abs() < 1e-5);
        // The frame after, it is where `glide` gives it.
        let past = 1.0 - (5.0_f32 / 12.0).powi(3);
        let (asked, given) = ask(10.3, 1.0, true);
        assert!((asked.expect("on its way") - given).abs() < 1e-5);
        assert!((given - past).abs() < 1e-5);
        assert_eq!(ask(10.4, 1.0, true), (None, 1.0), "arrived");
        assert_eq!(ask(10.5, 0.0, false), (None, 0.0), "not animating");
        // Turned back on the way, it is asked before it turns: still on its
        // way to the old target, which it has not reached.
        ask(10.6, 0.0, true);
        ask(10.65, 1.0, true);
        let (asked, given) = ask(10.7, 0.0, true);
        let part = 1.0 - (2.0_f32 / 3.0).powi(3);
        assert!((asked.expect("on its way") - part).abs() < 1e-5);
        assert!(
            given < part,
            "turned back from where it has got to: {given}"
        );
    }

    #[test]
    fn the_stepped_egui_spinner_draws_egui_s_own_at_the_same_time() {
        let draw = |reader: bool, time: f64| {
            let ctx = reading(reader);
            let mut node = None;
            let (delay, shapes) = delay_after(&ctx, time, |ui| {
                let response = egui_spinner(ui);
                node = Some(response.rect);
            });
            let shapes: Vec<_> = shapes.into_iter().map(|clipped| clipped.shape).collect();
            (delay, shapes, node)
        };
        for time in [0.25, 1.7, 3.3] {
            let (plain_delay, plain, plain_rect) = draw(false, time);
            let (stepped_delay, stepped, stepped_rect) = draw(true, time);
            assert_eq!(plain_delay, Duration::ZERO);
            assert!(is_a_step(stepped_delay), "{stepped_delay:?}");
            assert_eq!(plain_rect, stepped_rect);
            assert_eq!(format!("{plain:?}"), format!("{stepped:?}"));
        }
        // And it still turns between steps.
        assert_ne!(
            format!("{:?}", draw(true, 1.0).1),
            format!("{:?}", draw(true, 1.1).1)
        );
    }
}
