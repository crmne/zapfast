//! Desktop screen capture for group video calls.
//!
//! Captures the shared monitor or window after explicit user consent via the
//! desktop ScreenCast portal (`org.freedesktop.portal.ScreenCast` + PipeWire on
//! Linux), keeping a single bounded latest-frame-wins slot so slow encoding or
//! transport congestion drops stale frames instead of queueing a backlog.
//! Non-Linux targets compile cleanly and report desktop capture unsupported.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
mod linux;

/// Benchmark and transmission quality profile for screen capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenProfile {
    pub name: &'static str,
    pub long_side: usize,
    pub short_side: usize,
    pub fps: u32,
    pub bitrate: u32,
    pub max_bitrate: u32,
}

pub const PROFILE_480P10: ScreenProfile = ScreenProfile {
    name: "480p10",
    long_side: 854,
    short_side: 480,
    fps: 10,
    bitrate: 450_000,
    max_bitrate: 650_000,
};

pub const PROFILE_720P15: ScreenProfile = ScreenProfile {
    name: "720p15",
    long_side: 1280,
    short_side: 720,
    fps: 15,
    bitrate: 900_000,
    max_bitrate: 1_500_000,
};

pub const PROFILE_540P15: ScreenProfile = ScreenProfile {
    name: "540p15",
    long_side: 960,
    short_side: 540,
    fps: 15,
    bitrate: 750_000,
    max_bitrate: 1_100_000,
};

pub const PROFILE_720P24: ScreenProfile = ScreenProfile {
    name: "720p24",
    long_side: 1280,
    short_side: 720,
    fps: 24,
    bitrate: 1_200_000,
    max_bitrate: 1_650_000,
};

pub const PROFILE_720P30: ScreenProfile = ScreenProfile {
    name: "720p30",
    long_side: 1280,
    short_side: 720,
    fps: 30,
    bitrate: 1_450_000,
    max_bitrate: 1_900_000,
};

pub const PROFILE_720P45: ScreenProfile = ScreenProfile {
    name: "720p45",
    long_side: 1280,
    short_side: 720,
    fps: 45,
    bitrate: 1_750_000,
    max_bitrate: 2_300_000,
};

pub const PROFILE_1080P15: ScreenProfile = ScreenProfile {
    name: "1080p15",
    long_side: 1920,
    short_side: 1080,
    fps: 15,
    bitrate: 1_800_000,
    max_bitrate: 2_500_000,
};

pub const PROFILE_1080P30: ScreenProfile = ScreenProfile {
    name: "1080p30",
    long_side: 1920,
    short_side: 1080,
    fps: 30,
    bitrate: 1_800_000,
    max_bitrate: 2_500_000,
};

/// Ordered Auto screen-share tiers from emergency floor up to 1080p@15.
/// Default starting index is [`AUTO_START_INDEX`] (`PROFILE_720P15`).
pub const AUTO_LEVELS: [ScreenProfile; 7] = [
    PROFILE_480P10,
    PROFILE_540P15,
    PROFILE_720P15,
    PROFILE_720P24,
    PROFILE_720P30,
    PROFILE_720P45,
    PROFILE_1080P15,
];

pub const AUTO_START_INDEX: usize = 2;
/// Maximum PipeWire stream FPS requested in Auto mode so upward FPS transitions
/// up to 45 fps never require reopening PipeWire streams.
pub const AUTO_MAX_FPS: u32 = 45;

/// Default balanced screen profile within WhatsApp's 720p call budget.
pub const DEFAULT_PROFILE: ScreenProfile = PROFILE_720P15;

/// Active screen-sharing encoded dimensions and target FPS for UI diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenShareStats {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Snapshot fed into [`AdaptiveScreenPolicy::observe`] after each captured/encoded frame.
#[derive(Clone, Copy, Debug)]
pub struct AdaptiveScreenInput {
    pub now: Instant,
    /// Network path bitrate from `video_rate::RateControl` (bps).
    pub network_bitrate: u32,
    /// Recent congestion flag (packet loss, REMB cap, queue delay, or relay drops).
    pub recent_congestion: bool,
    /// Whether the relay send queue rejected or dropped the latest frame.
    pub queue_full: bool,
    /// Latest cumulative capture-slot overwrites (`LatestFrameSlot::dropped_frames()`).
    pub capture_dropped_frames: u64,
    /// Captured desktop source dimensions `(width, height)`.
    pub source_size: (usize, usize),
    /// Measured conversion + H.264 encoding time of this frame in milliseconds.
    pub frame_proc_ms: f64,
}

/// Resource-aware Auto screen-sharing quality controller.
///
/// Starts at `720p15`, drops quickly to `540p15` or `480p10` on network or
/// encoder saturation, and probes conservatively upward (`720p24` -> `720p30` ->
/// `720p45`, or `1080p15` only when captured dimensions >= 1080p and measured
/// conversion + H.264 throughput keeps headroom) with hysteresis and cooldowns.
#[derive(Debug)]
pub struct AdaptiveScreenPolicy {
    fixed: Option<ScreenProfile>,
    level: usize,
    source_size: (usize, usize),
    proc_ewma_ms: f64,
    proc_samples: u32,
    last_capture_dropped: u64,
    saturated_streak: u8,
    clean_since: Option<Instant>,
    last_step_down: Option<Instant>,
    hold_duration: Duration,
    cooldown_until: [Option<Instant>; AUTO_LEVELS.len()],
}

const AUTO_MIN_HOLD: Duration = Duration::from_secs(6);
const AUTO_MAX_HOLD: Duration = Duration::from_secs(60);
const AUTO_UP_HYSTERESIS_BPS: u32 = 120_000;
const AUTO_SATURATION_LOAD: f64 = 0.85;
const AUTO_PROMOTE_HEADROOM: f64 = 0.72;
const AUTO_SATURATED_STREAK: u8 = 4;

impl AdaptiveScreenPolicy {
    /// Creates an adaptive Auto policy starting at `720p15`.
    pub fn auto() -> Self {
        Self {
            fixed: None,
            level: AUTO_START_INDEX,
            source_size: (0, 0),
            proc_ewma_ms: 0.0,
            proc_samples: 0,
            last_capture_dropped: 0,
            saturated_streak: 0,
            clean_since: None,
            last_step_down: None,
            hold_duration: AUTO_MIN_HOLD,
            cooldown_until: [None; AUTO_LEVELS.len()],
        }
    }

    /// Creates a policy locked to a specific fixed profile (for isolated benchmarks/tests).
    pub fn fixed(profile: ScreenProfile) -> Self {
        Self {
            fixed: Some(profile),
            level: AUTO_START_INDEX,
            source_size: (0, 0),
            proc_ewma_ms: 0.0,
            proc_samples: 0,
            last_capture_dropped: 0,
            saturated_streak: 0,
            clean_since: None,
            last_step_down: None,
            hold_duration: AUTO_MIN_HOLD,
            cooldown_until: [None; AUTO_LEVELS.len()],
        }
    }

    pub fn current(&self) -> ScreenProfile {
        self.fixed.unwrap_or(AUTO_LEVELS[self.level])
    }

    pub fn is_auto(&self) -> bool {
        self.fixed.is_none()
    }

    pub fn level_index(&self) -> usize {
        self.level
    }

    pub fn proc_ewma_ms(&self) -> f64 {
        self.proc_ewma_ms
    }

    pub fn observe(
        &mut self,
        input: AdaptiveScreenInput,
    ) -> Option<(ScreenProfile, ScreenProfile)> {
        if self.fixed.is_some() {
            return None;
        }
        if input.source_size.0 > 0 && input.source_size.1 > 0 {
            self.source_size = input.source_size;
        }
        if input.frame_proc_ms.is_finite() && input.frame_proc_ms >= 0.0 {
            if self.proc_samples == 0 {
                self.proc_ewma_ms = input.frame_proc_ms;
            } else {
                self.proc_ewma_ms = self.proc_ewma_ms * 0.8 + input.frame_proc_ms * 0.2;
            }
            self.proc_samples = self.proc_samples.saturating_add(1);
        }
        let new_capture_drops = input
            .capture_dropped_frames
            .saturating_sub(self.last_capture_dropped);
        self.last_capture_dropped = input.capture_dropped_frames;

        let current = AUTO_LEVELS[self.level];
        let frame_budget_ms = 1000.0 / f64::from(current.fps.max(1));
        let encoder_saturated =
            self.proc_samples >= 4 && self.proc_ewma_ms > frame_budget_ms * AUTO_SATURATION_LOAD;
        if encoder_saturated || new_capture_drops > 2 {
            self.saturated_streak = self.saturated_streak.saturating_add(1);
        } else {
            self.saturated_streak = 0;
        }

        let network_starved =
            input.recent_congestion && input.network_bitrate < (current.bitrate * 4 / 5);

        // 1. Fast downward emergency / saturation step-down.
        if (input.queue_full || network_starved || self.saturated_streak >= AUTO_SATURATED_STREAK)
            && self.level > 0
        {
            let target = if input.queue_full && self.level >= 2 {
                self.level.saturating_sub(2)
            } else if self.saturated_streak >= AUTO_SATURATED_STREAK
                && self.level > AUTO_START_INDEX
            {
                // Return directly from higher FPS/1080p probe back to safe 720p base.
                (self.level - 1).min(AUTO_START_INDEX)
            } else {
                self.level - 1
            };
            let prev = current;
            let until = input.now + self.hold_duration;
            self.cooldown_until[self.level] = Some(until);
            self.hold_duration = (self.hold_duration * 2).min(AUTO_MAX_HOLD);
            self.level = target;
            self.clean_since = None;
            self.last_step_down = Some(input.now);
            self.saturated_streak = 0;
            return Some((prev, AUTO_LEVELS[self.level]));
        }

        // Also clamp down if source resolution shrank below 1080p while at 1080p.
        if self.level == AUTO_LEVELS.len() - 1 && !Self::source_allows(current, self.source_size) {
            let prev = current;
            self.level = AUTO_START_INDEX;
            self.clean_since = None;
            return Some((prev, AUTO_LEVELS[self.level]));
        }

        // 2. Conservative upward promotion with hysteresis and encoder headroom.
        let next_idx = self.level + 1;
        if next_idx >= AUTO_LEVELS.len() {
            return None;
        }
        let next = AUTO_LEVELS[next_idx];
        let cooled = self.cooldown_until[next_idx].is_none_or(|until| input.now >= until);
        let settled = self
            .last_step_down
            .is_none_or(|at| input.now.duration_since(at) >= Duration::from_secs(4));
        let headroom_ok = self.proc_samples >= 4 && self.encoder_can_sustain(current, next);
        let clean_for_next = !input.recent_congestion
            && !input.queue_full
            && Self::source_allows(next, self.source_size)
            && input.network_bitrate >= next.bitrate.saturating_add(AUTO_UP_HYSTERESIS_BPS)
            && cooled
            && settled
            && headroom_ok;

        if !clean_for_next {
            self.clean_since = None;
            return None;
        }

        let since = *self.clean_since.get_or_insert(input.now);
        if input.now.duration_since(since) >= self.hold_duration {
            let prev = current;
            self.level = next_idx;
            self.clean_since = None;
            self.saturated_streak = 0;
            // Reset hold backoff smoothly once cleanly advancing inside 720p.
            if next_idx <= AUTO_START_INDEX {
                self.hold_duration = AUTO_MIN_HOLD;
            }
            return Some((prev, AUTO_LEVELS[self.level]));
        }

        None
    }

    fn source_allows(profile: ScreenProfile, source: (usize, usize)) -> bool {
        if profile.long_side <= 1280 {
            return true;
        }
        let (long, short) = if source.0 >= source.1 {
            (source.0, source.1)
        } else {
            (source.1, source.0)
        };
        long >= profile.long_side && short >= profile.short_side
    }

    fn encoder_can_sustain(&self, current: ScreenProfile, next: ScreenProfile) -> bool {
        let cur_px = (current.long_side * current.short_side).max(1) as f64;
        let next_px = (next.long_side * next.short_side).max(1) as f64;
        let projected_ms = if next_px > cur_px {
            self.proc_ewma_ms * (next_px / cur_px)
        } else {
            self.proc_ewma_ms
        };
        let next_budget_ms = 1000.0 / f64::from(next.fps.max(1));
        projected_ms <= next_budget_ms * AUTO_PROMOTE_HEADROOM
    }
}

/// Whether native desktop capture is implemented on the current platform.
pub const fn platform_supported() -> bool {
    cfg!(target_os = "linux")
}

/// Reason desktop capture could not start or continue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenError {
    Unsupported,
    Cancelled,
    PermissionDenied,
    Portal(String),
    Capture(String),
}

impl std::fmt::Display for ScreenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => {
                f.write_str("Screen sharing is not supported on this platform yet")
            }
            Self::Cancelled => f.write_str("Screen sharing was cancelled"),
            Self::PermissionDenied => f.write_str("Screen sharing permission was denied"),
            Self::Portal(detail) => write!(f, "Screen sharing portal failed: {detail}"),
            Self::Capture(detail) => write!(f, "Screen capture stopped: {detail}"),
        }
    }
}

impl std::error::Error for ScreenError {}

/// Pixel layouts accepted from PipeWire or synthetic frame sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenFormat {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
    Rgb,
    Bgr,
    Nv12,
    I420,
}

impl ScreenFormat {
    fn bytes_per_pixel(self) -> Option<usize> {
        match self {
            Self::Bgrx | Self::Bgra | Self::Rgbx | Self::Rgba => Some(4),
            Self::Rgb | Self::Bgr => Some(3),
            Self::Nv12 | Self::I420 => None,
        }
    }
}

/// One raw captured frame held in a reusable staging buffer.
#[derive(Clone, Debug)]
pub struct RawScreenFrame {
    pub format: ScreenFormat,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub captured_at: Instant,
    pub data: Vec<u8>,
}

impl RawScreenFrame {
    fn empty() -> Self {
        Self {
            format: ScreenFormat::Bgrx,
            width: 0,
            height: 0,
            stride: 0,
            captured_at: Instant::now(),
            data: Vec::new(),
        }
    }
}

/// One captured screen read returned to the encoding thread.
#[derive(Debug)]
pub enum ScreenRead {
    Frame {
        captured: Instant,
        size: (usize, usize),
        converted_size: (usize, usize),
    },
    Idle,
    Ended(Option<String>),
}

/// Reusable column-lookup scratch for zero-allocation steady-state scaling and conversion.
#[derive(Default, Debug)]
pub struct ScreenConversionScratch {
    src_x: Vec<usize>,
    chroma_src_x: Vec<usize>,
}

/// Single-entry latest-frame-wins slot shared between capture producer and encoder consumer.
///
/// At most one unread frame is pending at a time; a spare buffer is recycled so PipeWire's
/// realtime thread avoids heap allocation once warmed up.
#[derive(Clone)]
pub struct LatestFrameSlot {
    inner: Arc<SlotInner>,
}

struct SlotInner {
    state: Mutex<SlotState>,
    wake: Condvar,
    dropped: AtomicU64,
    delivered: AtomicU64,
}

struct SlotState {
    pending: Option<RawScreenFrame>,
    spare: Option<RawScreenFrame>,
    closed: bool,
    error: Option<String>,
}

impl Default for LatestFrameSlot {
    fn default() -> Self {
        Self::new()
    }
}

impl LatestFrameSlot {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(SlotInner {
                state: Mutex::new(SlotState {
                    pending: None,
                    spare: Some(RawScreenFrame::empty()),
                    closed: false,
                    error: None,
                }),
                wake: Condvar::new(),
                dropped: AtomicU64::new(0),
                delivered: AtomicU64::new(0),
            }),
        }
    }

    /// Publishes a newly captured frame, overwriting any unconsumed older frame.
    ///
    /// Copies `src` into a recycled buffer inside the lock while holding at most two raw buffers
    /// total across producer and consumer. Returns `true` if an unconsumed frame was overwritten.
    pub fn push_copy(
        &self,
        format: ScreenFormat,
        width: usize,
        height: usize,
        stride: usize,
        captured_at: Instant,
        src: &[u8],
    ) -> bool {
        let mut frame = {
            let mut guard = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.closed {
                return false;
            }
            guard.spare.take().unwrap_or_else(RawScreenFrame::empty)
        };
        frame.format = format;
        frame.width = width;
        frame.height = height;
        frame.stride = stride;
        frame.captured_at = captured_at;
        frame.data.clear();
        frame.data.extend_from_slice(src);

        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closed {
            return false;
        }
        let replaced = guard.pending.replace(frame);
        let overwritten = replaced.is_some();
        if let Some(old) = replaced {
            self.inner.dropped.fetch_add(1, Ordering::Relaxed);
            guard.spare = Some(old);
        }
        self.inner.wake.notify_one();
        overwritten
    }

    /// Signals that the producer stream ended (with an optional fatal reason).
    pub fn close(&self, error: Option<String>) {
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.closed = true;
        if error.is_some() && guard.error.is_none() {
            guard.error = error;
        }
        self.inner.wake.notify_all();
    }

    /// Waits up to `timeout` for a pending frame, yielding it via `consume` and recycling its buffer.
    pub fn take_wait<R>(
        &self,
        timeout: Duration,
        consume: impl FnOnce(&RawScreenFrame) -> R,
    ) -> std::result::Result<Option<R>, Option<String>> {
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.pending.is_none() && !guard.closed {
            let (new_guard, _) = self
                .inner
                .wake
                .wait_timeout(guard, timeout)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = new_guard;
        }
        if let Some(frame) = guard.pending.take() {
            drop(guard);
            let result = consume(&frame);
            self.inner.delivered.fetch_add(1, Ordering::Relaxed);
            let mut guard = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.spare.is_none() {
                guard.spare = Some(frame);
            }
            return Ok(Some(result));
        }
        if guard.closed {
            return Err(guard.error.clone());
        }
        Ok(None)
    }

    pub fn queue_depth(&self) -> usize {
        let guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        usize::from(guard.pending.is_some())
    }

    pub fn dropped_frames(&self) -> u64 {
        self.inner.dropped.load(Ordering::Relaxed)
    }

    pub fn delivered_frames(&self) -> u64 {
        self.inner.delivered.load(Ordering::Relaxed)
    }
}

/// Active desktop capture source feeding the call's `VideoPipeline`.
pub struct ScreenSource {
    slot: LatestFrameSlot,
    cancel: Arc<AtomicBool>,
    backend: Option<Box<dyn BackendControl>>,
    last_size: Option<(usize, usize)>,
}

trait BackendControl: Send {
    fn stop(&mut self);
}

impl ScreenSource {
    /// Requests OS permission and starts native desktop capture asynchronously.
    ///
    /// Cancellable while the portal dialog is open (`cancel` + `cancel_notify`).
    /// Never persists restore tokens or starts silently without user approval.
    pub async fn open_interactive_async(
        profile: ScreenProfile,
        cancel: Arc<AtomicBool>,
        cancel_notify: Arc<tokio::sync::Notify>,
    ) -> std::result::Result<Self, ScreenError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScreenError::Cancelled);
        }
        #[cfg(target_os = "linux")]
        {
            linux::open_interactive_async(profile, cancel, cancel_notify).await
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (profile, cancel_notify);
            Err(ScreenError::Unsupported)
        }
    }

    /// Blocking wrapper around [`ScreenSource::open_interactive_async`] when called synchronously.
    pub fn open_interactive(
        profile: ScreenProfile,
        cancel: Arc<AtomicBool>,
    ) -> std::result::Result<Self, ScreenError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScreenError::Cancelled);
        }
        #[cfg(target_os = "linux")]
        {
            let notify = Arc::new(tokio::sync::Notify::new());
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| ScreenError::Portal(e.to_string()))?;
            rt.block_on(linux::open_interactive_async(profile, cancel, notify))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = profile;
            Err(ScreenError::Unsupported)
        }
    }

    /// Creates a `ScreenSource` backed by a synthetic/mock [`LatestFrameSlot`].
    pub fn from_slot(slot: LatestFrameSlot, cancel: Arc<AtomicBool>) -> Self {
        Self {
            slot,
            cancel,
            backend: None,
            last_size: None,
        }
    }

    pub fn slot(&self) -> &LatestFrameSlot {
        &self.slot
    }

    pub fn dropped_frames(&self) -> u64 {
        self.slot.dropped_frames()
    }

    /// Waits briefly for the next captured frame and scales/converts it into tightly packed I420.
    ///
    /// Wrapper without pacing (`min_interval = Duration::ZERO`).
    pub fn read_into(
        &mut self,
        budget: (usize, usize),
        out: &mut Vec<u8>,
        scratch: &mut ScreenConversionScratch,
    ) -> ScreenRead {
        let mut due = None;
        self.read_due_into(budget, Duration::ZERO, &mut due, out, scratch)
    }

    /// Waits for a frame and only converts pixels once `next_due` has arrived (with 2 ms phase
    /// slack so 60 Hz compositors hit 10/15 fps cleanly without slipping a whole compositor period).
    pub fn read_due_into(
        &mut self,
        budget: (usize, usize),
        min_interval: Duration,
        next_due: &mut Option<Instant>,
        out: &mut Vec<u8>,
        scratch: &mut ScreenConversionScratch,
    ) -> ScreenRead {
        if self.cancel.load(Ordering::Relaxed) {
            return ScreenRead::Ended(None);
        }
        enum PacedOutcome {
            Frame {
                captured: Instant,
                size: (usize, usize),
                converted_size: (usize, usize),
            },
            SkippedNotDue,
            Malformed(String),
        }
        let slack = Duration::from_millis(2);
        let mut outcome_kind = PacedOutcome::SkippedNotDue;
        let wait = self.slot.take_wait(Duration::from_millis(50), |frame| {
            if let Some(due) = *next_due
                && !min_interval.is_zero()
                && frame.captured_at + slack < due
            {
                outcome_kind = PacedOutcome::SkippedNotDue;
                return;
            }
            let target = crate::camera::fit_even((frame.width, frame.height), budget);
            let needed = i420_byte_len(target);
            if needed == 0 {
                outcome_kind = PacedOutcome::Malformed(
                    "screen capture reported zero-sized dimensions".to_owned(),
                );
                return;
            }
            if out.len() != needed {
                out.resize(needed, 0);
            }
            match convert_screen_to_i420(frame, target, out, scratch) {
                Ok(()) => {
                    if !min_interval.is_zero() {
                        let advanced = next_due
                            .map_or(frame.captured_at + min_interval, |due| due + min_interval);
                        *next_due = Some(if advanced + min_interval < frame.captured_at {
                            frame.captured_at + min_interval
                        } else {
                            advanced
                        });
                    }
                    outcome_kind = PacedOutcome::Frame {
                        captured: frame.captured_at,
                        size: (frame.width, frame.height),
                        converted_size: target,
                    };
                }
                Err(error) => {
                    outcome_kind = PacedOutcome::Malformed(error);
                }
            }
        });
        match wait {
            Ok(Some(())) => match outcome_kind {
                PacedOutcome::Frame {
                    captured,
                    size,
                    converted_size,
                } => {
                    self.last_size = Some(converted_size);
                    ScreenRead::Frame {
                        captured,
                        size,
                        converted_size,
                    }
                }
                PacedOutcome::SkippedNotDue => ScreenRead::Idle,
                PacedOutcome::Malformed(error) => {
                    log::warn!("[SCREEN] skipping malformed captured frame: {error}");
                    ScreenRead::Idle
                }
            },
            Ok(None) => ScreenRead::Idle,
            Err(error) => ScreenRead::Ended(error),
        }
    }

    /// Last output dimensions observed from captured frames, if any.
    pub fn last_size(&self) -> Option<(usize, usize)> {
        self.last_size
    }

    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.slot.close(None);
        if let Some(mut backend) = self.backend.take() {
            backend.stop();
        }
    }
}

impl Drop for ScreenSource {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Tightly packed I420 byte length (`Y + U + V`) for an even-dimensioned frame.
pub fn i420_byte_len(size: (usize, usize)) -> usize {
    let even_w = size.0 & !1;
    let even_h = size.1 & !1;
    if even_w == 0 || even_h == 0 {
        return 0;
    }
    even_w * even_h + 2 * (even_w / 2) * (even_h / 2)
}

/// Converts and scales `frame` directly into tightly packed studio-range BT.601 I420 in `out`.
///
/// Performs zero full-frame RGBA intermediate allocations, respects driver row `stride`, floors
/// odd dimensions cleanly, and bounds-checks every plane read.
pub fn convert_screen_to_i420(
    frame: &RawScreenFrame,
    dst_size: (usize, usize),
    out: &mut [u8],
    scratch: &mut ScreenConversionScratch,
) -> std::result::Result<(), String> {
    let dst_w = dst_size.0 & !1;
    let dst_h = dst_size.1 & !1;
    if dst_w == 0 || dst_h == 0 || frame.width < 2 || frame.height < 2 {
        return Err("screen frame dimensions must be at least 2x2".to_owned());
    }
    let expected = i420_byte_len((dst_w, dst_h));
    if out.len() < expected {
        return Err(format!(
            "output buffer too small ({} < {expected})",
            out.len()
        ));
    }
    let src_w = frame.width;
    let src_h = frame.height;
    let (y_out, rest) = out[..expected].split_at_mut(dst_w * dst_h);
    let chroma_len = (dst_w / 2) * (dst_h / 2);
    let (u_out, v_out) = rest.split_at_mut(chroma_len);

    match frame.format {
        ScreenFormat::Bgrx
        | ScreenFormat::Bgra
        | ScreenFormat::Rgbx
        | ScreenFormat::Rgba
        | ScreenFormat::Rgb
        | ScreenFormat::Bgr => {
            let bpp = frame
                .format
                .bytes_per_pixel()
                .ok_or_else(|| "missing bpp".to_owned())?;
            let min_row = src_w
                .checked_mul(bpp)
                .ok_or_else(|| "screen row width overflow".to_owned())?;
            if frame.stride < min_row {
                return Err(format!(
                    "screen stride {} narrower than row {}",
                    frame.stride, min_row
                ));
            }
            let min_bytes = frame
                .stride
                .checked_mul(src_h - 1)
                .and_then(|v| v.checked_add(min_row))
                .ok_or_else(|| "screen buffer size overflow".to_owned())?;
            if frame.data.len() < min_bytes {
                return Err(format!(
                    "truncated screen buffer ({} < {min_bytes})",
                    frame.data.len()
                ));
            }

            scratch.src_x.resize(dst_w, 0);
            for (x, slot) in scratch.src_x.iter_mut().enumerate() {
                *slot = (x * src_w / dst_w) * bpp;
            }
            let bgr = matches!(
                frame.format,
                ScreenFormat::Bgrx | ScreenFormat::Bgra | ScreenFormat::Bgr
            );

            for (dy, y_row) in y_out.chunks_exact_mut(dst_w).enumerate() {
                let sy = dy * src_h / dst_h;
                let row_start = sy * frame.stride;
                let src_row = &frame.data[row_start..row_start + min_row];
                for (dx, y_px) in y_row.iter_mut().enumerate() {
                    let off = scratch.src_x[dx];
                    let (r, g, b) = read_rgb(src_row, off, bgr);
                    *y_px = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(0, 255) as u8;
                }
            }

            let cw = dst_w / 2;
            let ch = dst_h / 2;
            scratch.chroma_src_x.resize(cw, 0);
            for (cx, slot) in scratch.chroma_src_x.iter_mut().enumerate() {
                let sx0 = (cx * 2) * src_w / dst_w;
                *slot = sx0 * bpp;
            }
            for cy in 0..ch {
                let sy0 = (cy * 2) * src_h / dst_h;
                let sy1 = ((cy * 2 + 1) * src_h / dst_h).min(src_h - 1);
                let row0 = &frame.data[sy0 * frame.stride..sy0 * frame.stride + min_row];
                let row1 = &frame.data[sy1 * frame.stride..sy1 * frame.stride + min_row];
                let dst_off = cy * cw;
                for cx in 0..cw {
                    let off0 = scratch.chroma_src_x[cx];
                    let off1 = if off0 + bpp < min_row {
                        off0 + bpp
                    } else {
                        off0
                    };
                    let p00 = read_rgb(row0, off0, bgr);
                    let p01 = read_rgb(row0, off1, bgr);
                    let p10 = read_rgb(row1, off0, bgr);
                    let p11 = read_rgb(row1, off1, bgr);
                    let r = (p00.0 + p01.0 + p10.0 + p11.0) >> 2;
                    let g = (p00.1 + p01.1 + p10.1 + p11.1) >> 2;
                    let b = (p00.2 + p01.2 + p10.2 + p11.2) >> 2;
                    u_out[dst_off + cx] =
                        ((((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255)) as u8;
                    v_out[dst_off + cx] =
                        ((((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255)) as u8;
                }
            }
            Ok(())
        }
        ScreenFormat::Nv12 => {
            let even_src_w = src_w & !1;
            let even_src_h = src_h & !1;
            let stride = frame.stride.max(src_w);
            let y_len = stride
                .checked_mul(src_h)
                .ok_or_else(|| "nv12 y overflow".to_owned())?;
            let chroma_rows = src_h.div_ceil(2);
            let total = y_len
                .checked_add(
                    stride
                        .checked_mul(chroma_rows)
                        .ok_or_else(|| "nv12 chroma overflow".to_owned())?,
                )
                .ok_or_else(|| "nv12 total overflow".to_owned())?;
            if frame.data.len() < total {
                return Err(format!(
                    "truncated nv12 screen buffer ({} < {total})",
                    frame.data.len()
                ));
            }
            scratch.src_x.resize(dst_w, 0);
            for (x, slot) in scratch.src_x.iter_mut().enumerate() {
                *slot = x * even_src_w / dst_w;
            }
            for (dy, y_row) in y_out.chunks_exact_mut(dst_w).enumerate() {
                let sy = dy * even_src_h / dst_h;
                let src_row = &frame.data[sy * stride..sy * stride + even_src_w];
                for (dx, y_px) in y_row.iter_mut().enumerate() {
                    *y_px = src_row[scratch.src_x[dx]];
                }
            }
            let cw = dst_w / 2;
            let ch = dst_h / 2;
            let scw = even_src_w / 2;
            let sch = even_src_h / 2;
            scratch.chroma_src_x.resize(cw, 0);
            for (cx, slot) in scratch.chroma_src_x.iter_mut().enumerate() {
                *slot = (cx * scw / cw) * 2;
            }
            let uv_plane = &frame.data[y_len..];
            for cy in 0..ch {
                let sy = cy * sch / ch;
                let row = &uv_plane[sy * stride..sy * stride + even_src_w];
                let dst_off = cy * cw;
                for cx in 0..cw {
                    let off = scratch.chroma_src_x[cx];
                    u_out[dst_off + cx] = row[off];
                    v_out[dst_off + cx] = row[off + 1];
                }
            }
            Ok(())
        }
        ScreenFormat::I420 => {
            let even_src_w = src_w & !1;
            let even_src_h = src_h & !1;
            let stride = frame.stride.max(src_w);
            let chroma_stride = (stride / 2).max(even_src_w / 2);
            let y_len = stride
                .checked_mul(src_h)
                .ok_or_else(|| "i420 y overflow".to_owned())?;
            let c_len = chroma_stride
                .checked_mul(src_h.div_ceil(2))
                .ok_or_else(|| "i420 chroma overflow".to_owned())?;
            let total = y_len
                .checked_add(c_len * 2)
                .ok_or_else(|| "i420 total overflow".to_owned())?;
            if frame.data.len() < total {
                return Err(format!(
                    "truncated i420 screen buffer ({} < {total})",
                    frame.data.len()
                ));
            }
            if dst_w == even_src_w && dst_h == even_src_h && stride == even_src_w {
                y_out.copy_from_slice(&frame.data[..dst_w * dst_h]);
                u_out.copy_from_slice(&frame.data[y_len..y_len + chroma_len]);
                v_out.copy_from_slice(&frame.data[y_len + c_len..y_len + c_len + chroma_len]);
                return Ok(());
            }
            scratch.src_x.resize(dst_w, 0);
            for (x, slot) in scratch.src_x.iter_mut().enumerate() {
                *slot = x * even_src_w / dst_w;
            }
            for (dy, y_row) in y_out.chunks_exact_mut(dst_w).enumerate() {
                let sy = dy * even_src_h / dst_h;
                let src_row = &frame.data[sy * stride..sy * stride + even_src_w];
                for (dx, y_px) in y_row.iter_mut().enumerate() {
                    *y_px = src_row[scratch.src_x[dx]];
                }
            }
            let cw = dst_w / 2;
            let ch = dst_h / 2;
            let scw = even_src_w / 2;
            let sch = even_src_h / 2;
            scratch.chroma_src_x.resize(cw, 0);
            for (cx, slot) in scratch.chroma_src_x.iter_mut().enumerate() {
                *slot = cx * scw / cw;
            }
            let u_src = &frame.data[y_len..y_len + c_len];
            let v_src = &frame.data[y_len + c_len..y_len + c_len * 2];
            for cy in 0..ch {
                let sy = cy * sch / ch;
                let u_row = &u_src[sy * chroma_stride..sy * chroma_stride + scw];
                let v_row = &v_src[sy * chroma_stride..sy * chroma_stride + scw];
                let dst_off = cy * cw;
                for cx in 0..cw {
                    let sx = scratch.chroma_src_x[cx];
                    u_out[dst_off + cx] = u_row[sx];
                    v_out[dst_off + cx] = v_row[sx];
                }
            }
            Ok(())
        }
    }
}

#[inline]
fn read_rgb(row: &[u8], off: usize, bgr: bool) -> (i32, i32, i32) {
    let a = i32::from(row[off]);
    let g = i32::from(row[off + 1]);
    let c = i32::from(row[off + 2]);
    if bgr { (c, g, a) } else { (a, g, c) }
}

/// Rolling FPS estimator over recent screen capture frames for diagnostics and pacing.
#[derive(Debug, Default)]
pub struct FpsCounter {
    samples: VecDeque<Instant>,
}

impl FpsCounter {
    pub fn record(&mut self, at: Instant) -> Option<f64> {
        self.samples.push_back(at);
        while let Some(front) = self.samples.front() {
            if at.duration_since(*front) > Duration::from_secs(2) && self.samples.len() > 2 {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        let first = self.samples.front()?;
        let elapsed = at.duration_since(*first).as_secs_f64();
        if self.samples.len() >= 2 && elapsed > 0.05 {
            Some((self.samples.len() - 1) as f64 / elapsed)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_frame_slot_drops_unconsumed_and_recycles() {
        let slot = LatestFrameSlot::new();
        let now = Instant::now();
        let frame1 = vec![10u8; 4 * 4 * 4];
        let frame2 = vec![20u8; 4 * 4 * 4];
        let frame3 = vec![30u8; 4 * 4 * 4];

        assert!(!slot.push_copy(ScreenFormat::Bgrx, 4, 4, 16, now, &frame1));
        assert_eq!(slot.queue_depth(), 1);
        assert!(slot.push_copy(ScreenFormat::Bgrx, 4, 4, 16, now, &frame2));
        assert!(slot.push_copy(ScreenFormat::Bgrx, 4, 4, 16, now, &frame3));
        assert_eq!(slot.queue_depth(), 1);
        assert_eq!(slot.dropped_frames(), 2);

        let mut seen = None;
        let took = slot
            .take_wait(Duration::from_millis(1), |frame| {
                seen = Some(frame.data[0]);
            })
            .expect("slot open");
        assert!(took.is_some());
        assert_eq!(seen, Some(30));
        assert_eq!(slot.queue_depth(), 0);
        assert_eq!(slot.delivered_frames(), 1);
    }

    #[test]
    fn converts_bgrx_rgba_nv12_and_i420_with_stride_and_resize() {
        let mut scratch = ScreenConversionScratch::default();
        // 8x6 BGRx with extra row stride (8*4 + 8 = 40). Pure blue in BGRx = [255, 0, 0, 255].
        let mut bgrx = vec![0u8; 40 * 6];
        for row in 0..6 {
            for col in 0..8 {
                let off = row * 40 + col * 4;
                bgrx[off] = 255;
                bgrx[off + 1] = 0;
                bgrx[off + 2] = 0;
                bgrx[off + 3] = 255;
            }
        }
        let raw = RawScreenFrame {
            format: ScreenFormat::Bgrx,
            width: 8,
            height: 6,
            stride: 40,
            captured_at: Instant::now(),
            data: bgrx,
        };
        let mut out = vec![0u8; i420_byte_len((4, 4))];
        convert_screen_to_i420(&raw, (4, 4), &mut out, &mut scratch).expect("bgrx convert");
        // BT.601 studio blue: Y = 41, U = 240, V = 110
        assert!((out[0] as i32 - 41).abs() <= 1);
        assert!((out[16] as i32 - 240).abs() <= 1);
        assert!((out[20] as i32 - 110).abs() <= 1);

        // NV12 with stride=6 on 4x4 image -> resize to 2x2
        let mut nv12 = vec![0u8; 6 * 4 + 6 * 2];
        for r in 0..4 {
            nv12[r * 6..r * 6 + 4].fill(180);
        }
        for r in 0..2 {
            nv12[24 + r * 6..24 + r * 6 + 4].copy_from_slice(&[90, 200, 90, 200]);
        }
        let nv12_raw = RawScreenFrame {
            format: ScreenFormat::Nv12,
            width: 4,
            height: 4,
            stride: 6,
            captured_at: Instant::now(),
            data: nv12,
        };
        let mut small = vec![0u8; i420_byte_len((2, 2))];
        convert_screen_to_i420(&nv12_raw, (2, 2), &mut small, &mut scratch).expect("nv12");
        assert_eq!(small[..4], [180, 180, 180, 180]);
        assert_eq!(small[4], 90);
        assert_eq!(small[5], 200);
    }

    #[test]
    fn screen_source_rejects_malformed_frame_and_recovers_on_resolution_change() {
        let slot = LatestFrameSlot::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut source = ScreenSource::from_slot(slot.clone(), Arc::clone(&cancel));
        let mut out = Vec::new();
        let mut scratch = ScreenConversionScratch::default();

        // Truncated frame must not panic or stop capture.
        slot.push_copy(ScreenFormat::Rgba, 64, 64, 256, Instant::now(), &[1, 2, 3]);
        assert!(matches!(
            source.read_into((64, 64), &mut out, &mut scratch),
            ScreenRead::Idle
        ));

        // Valid 64x64 then dynamic resize to 160x90.
        slot.push_copy(
            ScreenFormat::Rgba,
            64,
            64,
            256,
            Instant::now(),
            &vec![128u8; 64 * 64 * 4],
        );
        match source.read_into((1280, 720), &mut out, &mut scratch) {
            ScreenRead::Frame {
                size,
                converted_size,
                ..
            } => {
                assert_eq!(size, (64, 64));
                assert_eq!(converted_size, (64, 64));
            }
            other => panic!("unexpected: {other:?}"),
        }

        slot.push_copy(
            ScreenFormat::Bgrx,
            1920,
            1080,
            1920 * 4,
            Instant::now(),
            &vec![64u8; 1920 * 1080 * 4],
        );
        match source.read_into((1280, 720), &mut out, &mut scratch) {
            ScreenRead::Frame {
                size,
                converted_size,
                ..
            } => {
                assert_eq!(size, (1920, 1080));
                assert_eq!(converted_size, (1280, 720));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn adaptive_screen_policy_starts_at_720p15_handles_congestion_saturation_and_headroom() {
        let t0 = Instant::now();
        let mut policy = AdaptiveScreenPolicy::auto();
        assert_eq!(policy.current(), PROFILE_720P15);

        // Warm up with 4 healthy frames at 720p15 (`proc_ms = 11ms`, clean 1080p desktop, 1.9 Mbps).
        let mut now = t0;
        for _ in 0..4 {
            now += Duration::from_millis(66);
            assert!(
                policy
                    .observe(AdaptiveScreenInput {
                        now,
                        network_bitrate: 1_900_000,
                        recent_congestion: false,
                        queue_full: false,
                        capture_dropped_frames: 0,
                        source_size: (1920, 1080),
                        frame_proc_ms: 11.0,
                    })
                    .is_none()
            );
        }

        // Hold cleanly for >6s -> promotes conservatively to 720p24 (level 3), not jumping straight to 1080p.
        now += Duration::from_secs(7);
        let step1 = policy
            .observe(AdaptiveScreenInput {
                now,
                network_bitrate: 1_900_000,
                recent_congestion: false,
                queue_full: false,
                capture_dropped_frames: 0,
                source_size: (1920, 1080),
                frame_proc_ms: 11.0,
            })
            .expect("clean hold promotes 720p15 -> 720p24");
        assert_eq!(step1, (PROFILE_720P15, PROFILE_720P24));

        // Relay send queue saturation -> immediate emergency step down 2 tiers (to 540p15).
        now += Duration::from_millis(50);
        let drop = policy
            .observe(AdaptiveScreenInput {
                now,
                network_bitrate: 900_000,
                recent_congestion: true,
                queue_full: true,
                capture_dropped_frames: 0,
                source_size: (1920, 1080),
                frame_proc_ms: 12.0,
            })
            .expect("queue_full steps down immediately");
        assert_eq!(drop, (PROFILE_720P24, PROFILE_540P15));

        // Encoder saturation on 1080p or 720p45 refuses promotion when proc_ms lacks headroom:
        let mut heavy = AdaptiveScreenPolicy::auto();
        let mut t = t0;
        for _ in 0..8 {
            t += Duration::from_secs(2);
            // 29 ms per 720p frame fits 720p15 (66ms), exceeds 720p24 72% headroom (30ms) & 1080p (~65ms).
            heavy.observe(AdaptiveScreenInput {
                now: t,
                network_bitrate: 2_200_000,
                recent_congestion: false,
                queue_full: false,
                capture_dropped_frames: 0,
                source_size: (1920, 1080),
                frame_proc_ms: 32.0,
            });
        }
        assert_eq!(
            heavy.current(),
            PROFILE_720P15,
            "unsaturated network never promotes into unsustainable FPS/resolution"
        );
    }

    #[test]
    fn adaptive_screen_policy_never_upscales_720p_source_to_1080p() {
        let mut policy = AdaptiveScreenPolicy::auto();
        let mut now = Instant::now();
        for _ in 0..20 {
            now += Duration::from_secs(8);
            policy.observe(AdaptiveScreenInput {
                now,
                network_bitrate: 2_500_000,
                recent_congestion: false,
                queue_full: false,
                capture_dropped_frames: 0,
                source_size: (1280, 720),
                frame_proc_ms: 8.0,
            });
        }
        assert_eq!(
            policy.current(),
            PROFILE_720P45,
            "720p capture stops at 720p45 instead of upscaling to 1080p"
        );
    }
}
