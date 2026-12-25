//! A mouse wheel turned quickly scrolls further per notch (#1512).
//!
//! A single notch goes as far as it does in a browser, so a long chat takes
//! many of them. Notches that follow each other closely each go a little
//! further, up to [`MOST`] times; a pause or a turn the other way starts over.
//! macOS speeds its wheel up itself, before the application sees it.

/// Notches further apart than this, in seconds, are slow scrolling.
const PAUSE: f64 = 0.12;
/// How many quick notches in a row still scroll their usual distance.
const PLAIN: u32 = 3;
/// How much further each quick notch after those goes.
const GAIN: f32 = 0.25;
/// The furthest a notch goes, in times its usual distance.
const MOST: f32 = 4.0;

/// The run of quick notches in progress.
#[derive(Debug, Default)]
pub struct WheelSpeed {
    /// When the latest notch came, and whether it went up.
    last: Option<(f64, bool)>,
    /// Quick notches in a row, the latest included.
    run: u32,
    /// Whether the scrolling in progress comes from a fine wheel.
    fine: bool,
}

impl WheelSpeed {
    /// Lengthens this frame's quick notches. Touchpads and fine wheels, which
    /// report points or parts of a line, keep their own speed, and so does a
    /// wheel that zooms.
    pub fn apply(&mut self, input: &mut egui::RawInput) {
        let Some(now) = input.time else {
            return;
        };
        for event in &mut input.events {
            let egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if delta.y == 0.0 || modifiers.ctrl || modifiers.command {
                continue;
            }
            let up = delta.y > 0.0;
            let (close, same_way) = self.last.map_or((false, false), |(at, was_up)| {
                (now - at <= PAUSE, was_up == up)
            });
            self.last = Some((now, up));
            // Parts of a line come from a fine wheel, which has no notches to
            // count: until it pauses, its whole lines are not notches either.
            self.fine = delta.y.fract() != 0.0 || (self.fine && close);
            if self.fine {
                self.run = 0;
                continue;
            }
            self.run = if close && same_way {
                self.run.saturating_add(1)
            } else {
                1
            };
            let extra = self.run.saturating_sub(PLAIN) as f32;
            delta.y *= (1.0 + extra * GAIN).min(MOST);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notch(speed: &mut WheelSpeed, time: f64, y: f32, modifiers: egui::Modifiers) -> f32 {
        let mut input = egui::RawInput {
            time: Some(time),
            events: vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, y),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers,
            }],
            ..Default::default()
        };
        speed.apply(&mut input);
        match input.events[0] {
            egui::Event::MouseWheel { delta, .. } => delta.y,
            _ => unreachable!(),
        }
    }

    #[test]
    fn slow_notches_keep_their_distance() {
        let mut speed = WheelSpeed::default();
        for step in 0..20 {
            let moved = notch(
                &mut speed,
                f64::from(step) * 0.2,
                -1.0,
                egui::Modifiers::NONE,
            );
            assert_eq!(moved, -1.0);
        }
    }

    #[test]
    fn quick_notches_go_further_until_a_pause_or_a_turn() {
        let mut speed = WheelSpeed::default();
        let none = egui::Modifiers::NONE;
        let moved: Vec<f32> = (0..40)
            .map(|step| notch(&mut speed, f64::from(step) * 0.03, -1.0, none))
            .collect();
        assert_eq!(moved[..3], [-1.0, -1.0, -1.0]);
        assert!(moved.windows(2).all(|pair| pair[1] <= pair[0]));
        assert_eq!(moved[39], -MOST);
        assert_eq!(notch(&mut speed, 1.2, 1.0, none), 1.0, "a turn starts over");
        assert_eq!(notch(&mut speed, 9.0, 1.0, none), 1.0, "so does a pause");
    }

    #[test]
    fn fine_wheels_keep_their_speed() {
        let mut speed = WheelSpeed::default();
        for step in 0..40 {
            // Now and then the parts of a line add up to a whole one.
            let moved = [-1.2, -2.5, -1.0, -0.4][step % 4];
            let time = step as f64 * 0.02;
            assert_eq!(notch(&mut speed, time, moved, egui::Modifiers::NONE), moved);
        }
    }

    #[test]
    fn a_fine_wheel_stays_one_until_it_pauses() {
        let mut speed = WheelSpeed::default();
        let none = egui::Modifiers::NONE;
        assert_eq!(notch(&mut speed, 0.0, -0.5, none), -0.5);
        for step in 1..20 {
            // Whole lines, also after a turn the other way.
            let moved = if step < 10 { -1.0 } else { 1.0 };
            assert_eq!(
                notch(&mut speed, f64::from(step) * 0.03, moved, none),
                moved
            );
        }
        // After a pause, quick notches go further as ever.
        for (step, moved) in [1.0, 1.0, 1.0, 1.25, 1.5].into_iter().enumerate() {
            let time = 5.0 + step as f64 * 0.03;
            assert_eq!(notch(&mut speed, time, 1.0, none), moved);
        }
    }

    #[test]
    fn zooming_and_touchpads_keep_their_speed() {
        let mut speed = WheelSpeed::default();
        for step in 0..20 {
            let time = f64::from(step) * 0.02;
            assert_eq!(notch(&mut speed, time, 1.0, egui::Modifiers::CTRL), 1.0);
            assert_eq!(notch(&mut speed, time, 0.2, egui::Modifiers::NONE), 0.2);
        }
    }
}
