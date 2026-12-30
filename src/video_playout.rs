//! Pace decoded pictures from a one-to-one call without blocking audio or decoding.
use std::time::{Duration, Instant};

const MAX_WAIT: Duration = Duration::from_millis(120);
const RTP_HZ: u32 = 90_000;

/// Four frames cover a 120 ms burst at 25 fps, including the picture due now.
pub(crate) struct RenderQueue<T> {
    frames: std::collections::VecDeque<(Instant, T)>,
    clock: Option<(u64, u32, Instant)>,
    stopped: bool,
    resumed: Option<Instant>,
    last_ready: Option<Instant>,
    delay: Duration,
}

impl<T> Default for RenderQueue<T> {
    fn default() -> Self {
        Self {
            frames: Default::default(),
            clock: None,
            stopped: false,
            resumed: None,
            last_ready: None,
            delay: Duration::ZERO,
        }
    }
}

impl<T> RenderQueue<T> {
    /// A camera-off event can overtake pictures in either worker channel.
    pub(crate) fn stop(&mut self) {
        *self = Self {
            stopped: true,
            ..Self::default()
        };
    }

    pub(crate) fn resume(&mut self, now: Instant) {
        if self.stopped {
            self.stopped = false;
            self.resumed = Some(now);
        }
    }

    pub(crate) fn push(
        &mut self,
        generation: u64,
        timestamp: u32,
        ready: Instant,
        picture: T,
    ) -> usize {
        if self.stopped || self.resumed.is_some_and(|resume| ready < resume) {
            return 1;
        }
        // The first picture renders immediately. Subsequent early pictures wait
        // only for their timestamp. Never add that wait to audio or decoding.
        let next = self.clock.and_then(|(epoch, prev, at)| {
            let ticks = timestamp.wrapping_sub(prev);
            if epoch != generation || ticks > RTP_HZ {
                return None;
            }
            let step = Duration::from_nanos(u64::from(ticks) * 1_000_000_000 / u64::from(RTP_HZ));
            let due = at + step;
            // Keep a backlog on its original timeline while frames arrive
            // together. Once a new arrival is spaced out again, recover even
            // if the previous burst ended just past its last deadline. A
            // fresh outage is not evidence that the sender resumed cadence.
            if self.last_ready.is_some_and(|prev_ready| {
                prev_ready > at
                    && !step.is_zero()
                    && ready.saturating_duration_since(due) >= step.min(Duration::from_millis(40))
                    && (step..Duration::from_secs(1))
                        .contains(&ready.saturating_duration_since(prev_ready))
            }) {
                return None;
            }
            Some((due, step))
        });
        let mut dropped = 0;
        // At higher frame rates the queue fills in less than 120 ms.
        // Keep the lead within the three intervals that fit alongside the next picture.
        let horizon = ready + next.map_or(MAX_WAIT, |(_, step)| MAX_WAIT.min(step * 3));
        let base = if let Some((due, step)) = next {
            // Smooth small variations in decoder readiness. Keep this offset
            // separate from the media clock so it cannot accumulate each frame.
            // A genuine outage must not inflate the next frames' render delay.
            let late = ready.saturating_duration_since(due);
            let limit = step.min(Duration::from_millis(40));
            // A short gap followed by a burst needs a fresh anchor, even if
            // the call started with evenly spaced pictures. Only the first
            // arrival after the gap qualifies. Never pace a long backlog.
            if !step.is_zero()
                && (limit..=MAX_WAIT).contains(&late)
                && self
                    .last_ready
                    .is_some_and(|last| ready.saturating_duration_since(last) >= step + limit)
            {
                self.delay = Duration::ZERO;
                ready
            } else {
                self.delay = if late < limit {
                    (self.delay * 3 + late) / 4
                } else {
                    Duration::ZERO
                };
                due.min(horizon)
            }
        } else {
            dropped = self.frames.len();
            self.frames.clear();
            self.delay = Duration::ZERO;
            ready
        };
        self.clock = Some((generation, timestamp, base));
        self.last_ready = Some(ready);
        if self.frames.len() == 4 {
            // Keep the next wake unless a newer picture is also due.
            let discard = usize::from(self.frames[1].0 > ready);
            self.frames.remove(discard);
            dropped += 1;
        }
        let mut due = (base + self.delay).min(horizon);
        // When the sender speeds up, the previous deadline can be beyond
        // the new horizon. Fit the retained pictures backwards into the
        // shorter window, leaving any earlier deadlines alone.
        if horizon > ready && self.frames.back().is_some_and(|(last, _)| *last >= horizon) {
            let spacing = (horizon - ready) / (self.frames.len() as u32 + 1);
            let mut end = horizon;
            for (deadline, _) in self.frames.iter_mut().rev() {
                end -= spacing;
                *deadline = (*deadline).min(end.max(ready));
            }
        }
        if let Some((previous, _)) = self.frames.back() {
            due = due.max(*previous);
        }
        self.frames.push_back((due, picture));
        dropped
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.frames.front().map(|f| f.0)
    }

    /// A late wake advances straight to the latest due picture. Keep all
    /// future pictures in order, even if they arrived in the same burst.
    pub(crate) fn due(&mut self, now: Instant) -> Option<(T, usize)> {
        let mut latest = None;
        let mut count = 0;
        while self.deadline().is_some_and(|when| when <= now) {
            latest = self.frames.pop_front();
            count += 1;
        }
        latest.map(|(_, image)| (image, count - 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_wake_coalesces_only_overdue_pictures() {
        let t = Instant::now();
        let mut q = RenderQueue::default();
        let ts = u32::MAX - 1200;
        for i in 0..4 {
            assert_eq!(q.push(1, ts.wrapping_add(i * 3600), t, i), 0);
        }
        assert_eq!(q.due(t), Some((0, 0)));
        assert_eq!(q.due(t + Duration::from_millis(39)), None);
        assert_eq!(q.due(t + Duration::from_millis(85)), Some((2, 1)));
        assert_eq!(q.deadline(), Some(t + Duration::from_millis(120)));
        assert_eq!(q.due(t + Duration::from_millis(120)), Some((3, 0)));
        assert_eq!(q.deadline(), None);
    }

    #[test]
    fn camera_stop_forgets_queued_and_in_flight_pictures() {
        let now = Instant::now();
        let mut q = RenderQueue::default();
        q.push(1, 0, now, 0);
        q.stop();
        assert_eq!(q.push(1, 3600, now, 1), 1);
        assert_eq!(q.deadline(), None);
        let resume = now + Duration::from_millis(10);
        q.resume(resume);
        assert_eq!(q.push(1, 3600, now, 1), 1);
        q.push(1, 7200, resume, 2);
        assert_eq!(q.due(resume), Some((2, 0)));
    }

    #[test]
    fn small_variations_are_smoothed_without_moving_the_media_clock() {
        let mut q = RenderQueue::default();
        let t = Instant::now();
        q.push(1, 0, t, 0);
        q.due(t);
        q.push(1, 3600, t + Duration::from_millis(60), 1);
        assert_eq!(q.delay, Duration::from_millis(5));
        assert_eq!(q.due(t + Duration::from_millis(60)), Some((1, 0)));
        q.push(1, 7200, t + Duration::from_millis(80), 2);
        assert_eq!(q.deadline(), Some(t + Duration::from_micros(83750)));
        for i in 3..100 {
            let ready = t + Duration::from_millis(i * 40);
            q.push(1, i as u32 * 3600, ready, i);
            assert_eq!(q.clock.unwrap().2, ready);
            q.due(ready);
        }
        assert_eq!(q.delay, Duration::ZERO);
    }

    #[test]
    fn a_two_second_backlog_does_not_extend_the_freeze() {
        let mut q = RenderQueue::default();
        let t = Instant::now();
        q.push(1, 0, t, 0);
        assert_eq!(q.due(t), Some((0, 0)));
        let resumed = t + Duration::from_millis(2040);
        for i in 1..=51 {
            q.push(1, i * 3600, resumed, i);
        }
        assert_eq!(q.due(resumed), Some((51, 3)));
        q.push(1, 52 * 3600, resumed, 52);
        assert_eq!(q.deadline(), Some(resumed + Duration::from_millis(40)));
    }

    #[test]
    fn a_paused_sender_clock_reanchors_when_cadence_returns() {
        let mut q = RenderQueue::default();
        let t = Instant::now();
        q.push(1, 0, t, 0);
        q.due(t);
        let resumed = t + Duration::from_secs(3);
        q.push(1, 3600, resumed, 1);
        assert_eq!(q.due(resumed), Some((1, 0)));
        let next = resumed + Duration::from_millis(40);
        q.push(1, 7200, next, 2);
        assert_eq!(q.due(next), Some((2, 0)));
        q.push(1, 10800, next, 3);
        assert_eq!(q.deadline(), Some(next + Duration::from_millis(40)));
    }

    #[test]
    fn regular_video_can_switch_to_repeated_late_bursts() {
        let t = Instant::now();
        let mut q = RenderQueue::default();
        for i in 0..3 {
            let now = t + Duration::from_millis(40 * u64::from(i));
            q.push(1, i * 3600, now, i);
            assert_eq!(q.due(now), Some((i, 0)));
        }
        for burst in 0..5 {
            let at = t + Duration::from_millis(240 + u64::from(burst) * 160);
            let first = 3 + burst * 4;
            for i in first..first + 4 {
                assert_eq!(q.push(1, i * 3600, at, i), 0);
            }
            for i in 0..4 {
                let due = at + Duration::from_millis(u64::from(i) * 40);
                assert_eq!(q.deadline(), Some(due));
                assert_eq!(q.due(due), Some((first + i, 0)));
            }
        }
    }

    #[test]
    fn repeated_bursts_recover_beyond_the_render_window() {
        for offset in [121, 200, 2000] {
            let t = Instant::now();
            let mut q = RenderQueue::default();
            for i in 0..3 {
                let now = t + Duration::from_millis(40 * u64::from(i));
                q.push(1, i * 3600, now, i);
                assert_eq!(q.due(now), Some((i, 0)));
            }
            for burst in 0..20 {
                let at = t + Duration::from_millis(120 + offset + u64::from(burst) * 160);
                let first = 3 + burst * 4;
                for i in first..first + 4 {
                    assert_eq!(q.push(1, i * 3600, at, i), 0);
                }
                if burst == 0 {
                    // The initial backlog is stale. Don't schedule it into the future.
                    assert_eq!(q.due(at), Some((first + 3, 3)));
                    continue;
                }
                for i in 0..4 {
                    let due = at + Duration::from_millis(u64::from(i) * 40);
                    assert_eq!(q.deadline(), Some(due));
                    assert_eq!(q.due(due), Some((first + i, 0)));
                }
            }
        }
    }

    #[test]
    fn a_faster_burst_shortens_the_queue_without_coalescing_wakes() {
        let t = Instant::now();
        let mut q = RenderQueue::default();
        for i in 0..4 {
            q.push(1, i * 3600, t, i);
        }
        assert_eq!(q.due(t), Some((0, 0)));
        let step = Duration::from_nanos(1_000_000_000 / 60);
        for i in 4..=7 {
            let dropped = q.push(1, 10800 + (i - 3) * 1500, t, i);
            assert_eq!(dropped, usize::from(i > 4));
        }
        // Overflow keeps the next wake and the three freshest pictures.
        let mut last = t;
        for picture in [1, 5, 6, 7] {
            let due = q.deadline().unwrap();
            assert!(due > last && due <= t + step * 3);
            assert_eq!(q.due(due), Some((picture, 0)));
            last = due;
        }
    }

    #[test]
    fn a_short_burst_preserves_capture_spacing() {
        let mut q = RenderQueue::default();
        let t = Instant::now();
        for i in 0..4 {
            q.push(1, i * 3600, t, i);
        }
        for i in 0..4 {
            assert_eq!(
                q.due(t + Duration::from_millis(40 * u64::from(i))),
                Some((i, 0))
            );
        }
    }

    #[test]
    fn queue_bounds_and_clock_changes_cannot_replay_old_video() {
        let mut q = RenderQueue::default();
        let t = Instant::now();
        let dropped: usize = (0..25).map(|i| q.push(1, i * 3600, t, i)).sum();
        assert_eq!(dropped, 21);
        assert_eq!(q.due(t + Duration::from_millis(120)), Some((24, 3)));
        let t = t + Duration::from_millis(150);
        q.push(1, 25 * 3600, t, 25);
        assert_eq!(q.push(2, 26 * 3600, t, 26), 1);
        assert_eq!(q.due(t), Some((26, 0)));
        q.push(2, 27 * 3600, t, 27);
        assert_eq!(q.push(2, 2, t, 28), 1);
        assert_eq!(q.due(t), Some((28, 0)));
        let resumed = t + Duration::from_secs(6);
        q.push(2, 3602, resumed, 29);
        assert_eq!(q.due(resumed), Some((29, 0)));
    }

    #[test]
    fn frames_decoded_after_stop_stay_hidden() {
        let mut q = RenderQueue::default();
        let t = Instant::now();
        q.push(1, 0, t, 0);
        q.stop();
        assert_eq!(q.push(1, 3600, t + Duration::from_millis(1), 1), 1);
        assert!(q.deadline().is_none());
    }

    #[test]
    fn a_fast_stream_cannot_keep_postponing_the_next_picture() {
        let mut q = RenderQueue::default();
        let t = Instant::now();
        q.push(1, 0, t, 0);
        q.due(t);
        for i in 1..8 {
            q.push(1, i * 1500, t, i);
        }
        let mut shown = 0;
        for i in 8..68 {
            let now = t + Duration::from_nanos(u64::from(i - 7) * 1_000_000_000 / 60);
            shown += usize::from(q.due(now).is_some());
            q.push(1, i * 1500, now, i);
        }
        assert!(shown > 40, "only {shown} pictures in one second");
    }
}
