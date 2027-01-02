//! Screen capture for sharing your screen in a call.
//!
//! The person picks what to share through the system's own picker, never ZapFast's, and a capture
//! never starts without it:
//!
//! - Linux: the desktop's ScreenCast portal asks for a monitor or a window, and PipeWire delivers
//!   its frames (`screen/linux.rs`).
//! - Windows: the system's capture picker (`GraphicsCapturePicker`) asks for a monitor or a
//!   window, and Windows Graphics Capture delivers its frames through Direct3D 11
//!   (`screen/windows.rs`).
//! - macOS: ScreenCaptureKit's content-sharing picker asks for a display or a window on macOS 14
//!   and later; earlier versions share the main display once the person has allowed screen
//!   recording. An `SCStream` delivers the frames (`screen/macos.rs`).
//!
//! Each system shows its own indicator while a capture runs.
//!
//! [`Source`] mirrors a camera: it hands over frames as YUV 4:2:0 at a size within the call's
//! budget, so the encoder and the corner preview read a screen the way they read a camera
//! ([`crate::camera::Input`]). Unlike a camera it is paced: a system sends a frame only when the
//! screen changes, so a still screen would send the call nothing, and the peer's decoder would
//! never see a keyframe it asked for. The newest picture is handed over again at the source's own
//! rate instead, which costs the encoder a few bytes a frame.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::camera::Read;

/// Whether this platform can capture a screen to share.
pub const SUPPORTED: bool = cfg!(any(target_os = "linux", windows, target_os = "macos"));

/// The rate a screen is sent at, in frames a second. A screen is mostly still, so a lower rate
/// than a camera's loses nothing but smoothness of motion, and spends its bits on a sharper
/// picture.
pub const FPS: u32 = 15;

/// Why choosing what to share did not give a screen.
#[derive(Debug)]
pub enum PickError {
    /// The person closed the system's dialog without choosing.
    Cancelled,
    /// There is no way to share a screen here, or it failed; the text says why.
    Failed(String),
}

impl std::fmt::Display for PickError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("sharing was cancelled"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod other;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
use other as platform;

pub use platform::{Selection, pick};

/// The byte order of a four-byte pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Blue, green, red, then an unused or alpha byte: PipeWire's `BGRx` and `BGRA`, Windows'
    /// `B8G8R8A8` and Core Video's `32BGRA`.
    Bgr,
    /// Red, green, blue, then an unused or alpha byte: `RGBx` and `RGBA`.
    Rgb,
}

/// One picture of the screen as the system gave it.
#[derive(Debug, Default)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// Bytes from the start of one row to the start of the next.
    pub stride: usize,
    pub order: Option<Order>,
    pub data: Vec<u8>,
}

impl Frame {
    /// Whether the bytes hold the whole picture the sizes describe.
    pub fn is_whole(&self) -> bool {
        self.order.is_some()
            && self.width >= 2
            && self.height >= 2
            && self.stride >= self.width * 4
            && self.data.len() >= self.stride * (self.height - 1) + self.width * 4
    }

    /// Writes the picture at `size` into `out` as YUV 4:2:0: the Y plane, then U, then V, the
    /// layout the encoder reads.
    ///
    /// The picture keeps its own shape: one of another shape than `size` (a shared window the
    /// person resized) is fitted inside it, centred on black, never stretched. A picture of that
    /// very size is copied exactly, which keeps small text sharp; a reduced one averages every
    /// source pixel each output pixel covers, so a one-pixel stroke dims rather than vanishes at
    /// any reduction. Returns `false` when the frame is not a whole picture or `out` is too
    /// small, and writes nothing.
    pub fn to_i420(&self, size: (usize, usize), out: &mut [u8]) -> bool {
        let (width, height) = size;
        if !self.is_whole()
            || width < 2
            || height < 2
            || width % 2 != 0
            || height % 2 != 0
            || out.len() < width * height + 2 * (width / 2) * (height / 2)
        {
            return false;
        }
        let Some(order) = self.order else {
            return false;
        };
        let (red, blue) = match order {
            Order::Bgr => (2, 0),
            Order::Rgb => (0, 2),
        };
        let (inner_w, inner_h) = fit_shape((self.width, self.height), size);
        // Even offsets, so each chroma sample covers four pixels of the picture or none.
        let (left, top) = (((width - inner_w) / 2) & !1, ((height - inner_h) / 2) & !1);
        let (luma_out, rest) = out.split_at_mut(width * height);
        let (u_out, v_out) = rest.split_at_mut((width / 2) * (height / 2));
        if (inner_w, inner_h) != size {
            luma_out.fill(16);
            u_out.fill(128);
            v_out.fill(128);
        }
        // The source columns and rows each output pixel covers, worked out once.
        let span = |source: usize, inner: usize| -> Vec<(usize, usize)> {
            (0..inner)
                .map(|i| {
                    let start = i * source / inner;
                    let end = ((i + 1) * source / inner).clamp(start + 1, source);
                    (start, end)
                })
                .collect()
        };
        let columns = span(self.width, inner_w);
        let rows = span(self.height, inner_h);
        // One source row's channels, summed down the rows an output row covers.
        let mut down = vec![(0u32, 0u32, 0u32); self.width];
        // The output row's colours, and the chroma sums of each pair of rows.
        let mut line = vec![(0i32, 0i32, 0i32); inner_w];
        let mut chroma = vec![(0i32, 0i32, 0i32); inner_w / 2];
        for (y, &(row_start, row_end)) in rows.iter().enumerate() {
            down.fill((0, 0, 0));
            for source_row in row_start..row_end {
                let start = source_row * self.stride;
                let pixels = &self.data[start..start + self.width * 4];
                for (sum, pixel) in down.iter_mut().zip(pixels.as_chunks::<4>().0) {
                    sum.0 += u32::from(pixel[red]);
                    sum.1 += u32::from(pixel[1]);
                    sum.2 += u32::from(pixel[blue]);
                }
            }
            let tall = (row_end - row_start) as u32;
            for (colour, &(column_start, column_end)) in line.iter_mut().zip(&columns) {
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for sum in &down[column_start..column_end] {
                    r += sum.0;
                    g += sum.1;
                    b += sum.2;
                }
                let count = tall * (column_end - column_start) as u32;
                let half = count / 2;
                *colour = (
                    ((r + half) / count) as i32,
                    ((g + half) / count) as i32,
                    ((b + half) / count) as i32,
                );
            }
            let luma_row = (top + y) * width + left;
            for (x, &(r, g, b)) in line.iter().enumerate() {
                luma_out[luma_row + x] =
                    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(0, 255) as u8;
                let sum = &mut chroma[x / 2];
                *sum = (sum.0 + r, sum.1 + g, sum.2 + b);
            }
            if y % 2 == 1 {
                let chroma_row = ((top + y) / 2) * (width / 2) + left / 2;
                for (cx, sum) in chroma.iter_mut().enumerate() {
                    let (r, g, b) = (sum.0 / 4, sum.1 / 4, sum.2 / 4);
                    u_out[chroma_row + cx] =
                        (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                    v_out[chroma_row + cx] =
                        (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                    *sum = (0, 0, 0);
                }
            }
        }
        true
    }
}

/// The largest even size of `shape`'s proportions that fits in `bounds`, which are even. A shape
/// within a pixel or two of `bounds`' proportions takes all of it, so rounding never leaves a
/// thin black edge.
fn fit_shape(shape: (usize, usize), bounds: (usize, usize)) -> (usize, usize) {
    let (sw, sh) = (shape.0.max(1) as u128, shape.1.max(1) as u128);
    let (bw, bh) = (bounds.0 as u128, bounds.1 as u128);
    let (w, h) = if sw * bh >= sh * bw {
        (bw, (sh * bw + sw / 2) / sw)
    } else {
        ((sw * bh + sh / 2) / sh, bh)
    };
    let even = |value: u128, bound: u128| -> usize {
        let value = if bound.abs_diff(value) <= 2 {
            bound
        } else {
            value & !1
        };
        value.clamp(2, bound) as usize
    };
    (even(w, bw), even(h, bh))
}

/// When the next frame of a paced source is due, so the frames leave at an even rate whatever
/// the compositor sends.
#[derive(Debug)]
pub struct Pacer {
    period: std::time::Duration,
    next: std::time::Instant,
}

impl Pacer {
    pub fn new(fps: u32) -> Self {
        Self {
            period: std::time::Duration::from_secs_f64(1.0 / f64::from(fps.max(1))),
            next: std::time::Instant::now(),
        }
    }

    /// How long until the next frame is due, from `now`; zero when it already is.
    pub fn wait(&self, now: std::time::Instant) -> std::time::Duration {
        self.next.saturating_duration_since(now)
    }

    /// Takes the frame due now and schedules the one after. A reader that fell behind by more
    /// than a period starts over from `now`, so it never sends a burst to catch up.
    pub fn take(&mut self, now: std::time::Instant) {
        self.next += self.period;
        if self.next + self.period < now {
            self.next = now + self.period;
        }
    }
}

/// How long the first picture is waited for once the system has allowed the capture.
const FIRST_FRAME: Duration = Duration::from_secs(10);

/// What a platform's capture and the reader share: the newest picture, and why the capture ended.
///
/// No picture is ever dropped in favour of an older one. A system sends a picture only when the
/// screen changes, so the last change before the screen goes still may never be followed by
/// another: it must be the one the call keeps sending. Each picture replaces the one waiting,
/// and the reader swaps the waiting one out under the lock, then converts it outside it, so the
/// capture never waits on a conversion.
pub(crate) struct Shared {
    state: Mutex<State>,
    arrived: Condvar,
}

#[derive(Default)]
struct State {
    /// The newest picture, waiting for the reader.
    waiting: Frame,
    /// Whether `waiting` holds a picture the reader has not taken.
    fresh: bool,
    /// Whether a picture has arrived at all.
    any: bool,
    /// Why the capture ended, when it has.
    ended: Option<String>,
}

impl State {
    /// What the wait for the first picture found: its shape, or why there is none. A capture
    /// that ended, even after a picture (a window closed at once), has nothing to send, so the
    /// share fails rather than starting with no picture behind it.
    fn first_picture(&self) -> Result<(usize, usize), String> {
        match (&self.ended, self.any) {
            (Some(reason), _) => Err(reason.clone()),
            (None, false) => Err("the screen sent no picture".to_owned()),
            (None, true) => Ok((self.waiting.width, self.waiting.height)),
        }
    }
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            arrived: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that the capture ended, and why; the first reason given is the one kept.
    pub(crate) fn end(&self, reason: impl Into<String>) {
        let mut state = self.lock();
        if state.ended.is_none() {
            state.ended = Some(reason.into());
        }
        drop(state);
        self.arrived.notify_all();
    }

    /// Whether the capture has ended.
    pub(crate) fn ended(&self) -> bool {
        self.lock().ended.is_some()
    }

    /// Keeps a picture of `width` by `height` four-byte pixels, `stride` bytes a row, in `bytes`,
    /// in place of any the reader has not taken yet. A torn picture is not kept.
    pub(crate) fn offer(
        &self,
        width: usize,
        height: usize,
        stride: usize,
        order: Order,
        bytes: &[u8],
    ) {
        if width == 0 || height == 0 {
            return;
        }
        let stride = if stride >= width * 4 {
            stride
        } else {
            width * 4
        };
        let used = (stride * height).min(bytes.len());
        if used < stride * (height - 1) + width * 4 {
            return;
        }
        let mut state = self.lock();
        let frame = &mut state.waiting;
        frame.width = width;
        frame.height = height;
        frame.stride = stride;
        frame.order = Some(order);
        frame.data.clear();
        frame.data.extend_from_slice(&bytes[..used]);
        state.fresh = true;
        state.any = true;
        drop(state);
        self.arrived.notify_all();
    }

    /// Swaps the waiting picture into `into` when there is a new one; `into`'s old buffer becomes
    /// the next one to fill. Returns whether `into` changed.
    fn take(&self, into: &mut Frame) -> bool {
        let mut state = self.lock();
        if !state.fresh {
            return false;
        }
        std::mem::swap(&mut state.waiting, into);
        state.fresh = false;
        true
    }
}

/// One screen being captured, handing over YUV 4:2:0 frames.
pub struct Source {
    shared: Arc<Shared>,
    /// The picture being sent, repeated until a newer one is taken.
    current: Frame,
    capture: Option<platform::Capture>,
    pacer: Pacer,
    size: (usize, usize),
}

impl Source {
    /// Starts capturing `selection` and waits for its first picture, so a call never signals a
    /// screen it cannot send. `budget` is the largest picture the call sends, either way round;
    /// the source's own size is the screen's shape within it. Blocking.
    pub fn open(selection: Selection, budget: (usize, usize), fps: u32) -> Result<Self, String> {
        let shared = Shared::new();
        let capture = platform::Capture::start(selection, Arc::clone(&shared))?;
        let mut source = Self {
            shared,
            current: Frame::default(),
            capture: Some(capture),
            pacer: Pacer::new(fps),
            size: (2, 2),
        };
        let first = {
            let guard = source.shared.lock();
            let (guard, _) = source
                .shared
                .arrived
                .wait_timeout_while(guard, FIRST_FRAME, |state| {
                    !state.any && state.ended.is_none()
                })
                .unwrap_or_else(PoisonError::into_inner);
            guard.first_picture()
        };
        match first {
            Ok(shape) => {
                source.size = crate::camera::fit_even(shape, budget);
                log::info!(
                    "[CALL] screen capture opened {}x{}, delivering up to {}x{}",
                    shape.0,
                    shape.1,
                    source.size.0,
                    source.size.1
                );
                Ok(source)
            }
            Err(reason) => {
                source.stop();
                Err(reason)
            }
        }
    }

    /// The largest size frames are delivered at, both sides even.
    pub fn size(&self) -> (usize, usize) {
        self.size
    }

    pub fn fps(&self) -> u32 {
        FPS
    }

    /// Whether a frame is due: `None` once the capture has ended, `Some(false)` after waiting (at
    /// most a quarter of a second, so the caller sees its stop flag often), and `Some(true)` when
    /// one is due now, which is taken.
    fn due(&mut self) -> Option<bool> {
        if self.shared.ended() {
            return None;
        }
        let now = Instant::now();
        let wait = self.pacer.wait(now);
        if !wait.is_zero() {
            std::thread::sleep(wait.min(Duration::from_millis(250)));
            return Some(false);
        }
        self.pacer.take(now);
        Some(true)
    }

    /// Writes the newest picture at `size` into `out` as YUV 4:2:0. The frame hands over at the
    /// source's rate, repeating the last picture while the screen does not change.
    pub fn read(&mut self, out: &mut [u8], size: (usize, usize)) -> Read {
        match self.due() {
            None => Read::Ended,
            Some(false) => Read::Idle,
            Some(true) => {
                self.shared.take(&mut self.current);
                let taken = Instant::now();
                if self.current.to_i420(size, out) {
                    Read::Frame(taken)
                } else {
                    Read::Idle
                }
            }
        }
    }

    /// Lets a frame go by without converting it.
    pub fn skip(&mut self) -> Read {
        match self.due() {
            None => Read::Ended,
            Some(false) => Read::Idle,
            Some(true) => Read::Frame(Instant::now()),
        }
    }

    /// Ends the capture, and with it the system's session and its indicator.
    pub fn stop(&mut self) {
        if let Some(mut capture) = self.capture.take() {
            capture.stop();
        }
        self.shared.end("the screen is not shared any more");
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        width: usize,
        height: usize,
        order: Order,
        pixel: impl Fn(usize, usize) -> [u8; 3],
    ) -> Frame {
        let stride = width * 4 + 8;
        let mut data = vec![0u8; stride * height];
        for y in 0..height {
            for x in 0..width {
                let [r, g, b] = pixel(x, y);
                let at = y * stride + x * 4;
                match order {
                    Order::Bgr => data[at..at + 3].copy_from_slice(&[b, g, r]),
                    Order::Rgb => data[at..at + 3].copy_from_slice(&[r, g, b]),
                }
                data[at + 3] = 255;
            }
        }
        Frame {
            width,
            height,
            stride,
            order: Some(order),
            data,
        }
    }

    fn planes(size: (usize, usize)) -> Vec<u8> {
        vec![0; size.0 * size.1 + 2 * (size.0 / 2) * (size.1 / 2)]
    }

    /// Both byte orders give the same picture, and a size that already fits is copied exactly:
    /// white is full luma and neutral chroma, black is the lowest.
    #[test]
    fn a_frame_converts_exactly_at_its_own_size() {
        for order in [Order::Bgr, Order::Rgb] {
            let white = frame(4, 4, order, |_, _| [255, 255, 255]);
            let mut out = planes((4, 4));
            assert!(white.to_i420((4, 4), &mut out));
            assert!(out[..16].iter().all(|y| *y == 235), "{order:?} luma");
            assert!(out[16..].iter().all(|c| *c == 128), "{order:?} chroma");
            let black = frame(4, 4, order, |_, _| [0, 0, 0]);
            assert!(black.to_i420((4, 4), &mut out));
            assert!(out[..16].iter().all(|y| *y == 16));
        }
    }

    /// Red reads as red in either order: it is the byte order that differs, not the picture.
    #[test]
    fn red_is_red_whatever_the_byte_order() {
        let mut luma = Vec::new();
        for order in [Order::Bgr, Order::Rgb] {
            let red = frame(2, 2, order, |_, _| [255, 0, 0]);
            let mut out = planes((2, 2));
            assert!(red.to_i420((2, 2), &mut out));
            luma.push(out.clone());
            assert!(out[5] > 200, "V of red is high");
            assert!(out[4] < 128, "U of red is low");
        }
        assert_eq!(luma[0], luma[1]);
    }

    /// A smaller picture averages what it reads: a one-pixel line between two sizes keeps some
    /// of its brightness instead of vanishing under a nearest sample.
    #[test]
    fn a_reduced_frame_keeps_thin_lines() {
        let lines = frame(8, 8, Order::Bgr, |x, _| {
            if x == 3 { [255, 255, 255] } else { [0, 0, 0] }
        });
        let mut out = planes((4, 4));
        assert!(lines.to_i420((4, 4), &mut out));
        let brightest = out[..16].iter().max().copied().unwrap();
        assert!(brightest > 16, "the line still shows after the reduction");
    }

    /// Row padding is skipped, and a frame that is not whole or an output that is too small
    /// writes nothing.
    #[test]
    fn a_bad_frame_or_buffer_writes_nothing() {
        let good = frame(4, 4, Order::Bgr, |_, _| [255, 255, 255]);
        assert_eq!(good.stride, 24, "the sample has padded rows");
        let mut out = planes((4, 4));
        assert!(good.to_i420((4, 4), &mut out));

        let mut short = good.data.clone();
        short.truncate(good.stride * 2);
        let torn = Frame {
            data: short,
            ..frame(4, 4, Order::Bgr, |_, _| [0, 0, 0])
        };
        assert!(!torn.is_whole());
        let mut untouched = planes((4, 4));
        assert!(!torn.to_i420((4, 4), &mut untouched));
        assert!(untouched.iter().all(|byte| *byte == 0));

        let mut small = vec![0u8; 5];
        assert!(!good.to_i420((4, 4), &mut small));
        assert!(!Frame::default().to_i420((4, 4), &mut out));
        assert!(!good.to_i420((3, 4), &mut out), "odd sizes are not 4:2:0");
    }

    /// Every picture replaces the one waiting, so the last change before the screen goes still
    /// is the one sent; the reader takes each new picture once, and its old buffer is reused. A
    /// torn picture is never kept, and the end of a capture keeps its first reason.
    #[test]
    fn shared_keeps_the_newest_picture_and_the_first_reason_to_end() {
        let shared = Shared::new();
        let mut current = Frame::default();
        assert!(!shared.take(&mut current), "nothing has arrived");

        shared.offer(4, 4, 24, Order::Bgr, &[255u8; 24 * 4]);
        // A second change right after the first, then nothing more.
        shared.offer(6, 2, 24, Order::Rgb, &[0u8; 24 * 2]);
        assert!(shared.take(&mut current));
        assert_eq!(
            (current.width, current.height),
            (6, 2),
            "the last change is kept"
        );
        assert_eq!(current.order, Some(Order::Rgb));
        assert!(!shared.take(&mut current), "taken once");
        assert_eq!(current.width, 6, "the picture stays for the next frames");

        let torn = Shared::new();
        torn.offer(4, 4, 16, Order::Bgr, &[0; 8]);
        assert!(!torn.lock().any);
        assert!(!torn.take(&mut Frame::default()));

        assert!(!shared.ended());
        shared.end("the window closed");
        shared.end("later");
        assert!(shared.ended());
        assert_eq!(shared.lock().ended.as_deref(), Some("the window closed"));
    }

    /// A capture that ends right after its first picture (a window closed at once) does not open:
    /// there is nothing to send behind the share.
    #[test]
    fn a_capture_that_ended_does_not_open() {
        let shared = Shared::new();
        assert!(shared.lock().first_picture().is_err(), "nothing yet");
        shared.offer(4, 4, 16, Order::Bgr, &[255u8; 64]);
        assert_eq!(shared.lock().first_picture(), Ok((4, 4)));
        shared.end("the window closed");
        assert_eq!(
            shared.lock().first_picture(),
            Err("the window closed".to_owned())
        );
    }

    /// A threefold reduction, as a 4K monitor gets at the smallest step, keeps a one-pixel line
    /// wherever it falls: each output pixel averages all the source pixels it covers.
    #[test]
    fn a_threefold_reduction_keeps_a_line_in_any_column() {
        for line in 0..6 {
            let lines = frame(12, 6, Order::Bgr, |x, _| {
                if x == line {
                    [255, 255, 255]
                } else {
                    [0, 0, 0]
                }
            });
            let mut out = planes((4, 2));
            assert!(lines.to_i420((4, 2), &mut out));
            let lit = out[..4][line / 3];
            assert!(lit > 50, "a line in column {line} shows ({lit})");
        }
    }

    /// A picture of another shape than the frame, a window the person resized, is fitted inside
    /// it on black rather than stretched to fill it.
    #[test]
    fn a_resized_picture_is_fitted_not_stretched() {
        // A square picture into a frame twice as wide: white in the middle half, black beside.
        let square = frame(4, 4, Order::Bgr, |_, _| [255, 255, 255]);
        let mut out = planes((8, 4));
        assert!(square.to_i420((8, 4), &mut out));
        for row in out[..32].chunks(8) {
            assert_eq!(row, [16, 16, 235, 235, 235, 235, 16, 16]);
        }
        assert!(
            out[32..].iter().all(|c| *c == 128),
            "black and white both carry no colour"
        );

        assert_eq!(fit_shape((1920, 1080), (1280, 720)), (1280, 720));
        assert_eq!(
            fit_shape((1921, 1080), (1280, 720)),
            (1280, 720),
            "near enough fills"
        );
        assert_eq!(fit_shape((1080, 1080), (1280, 720)), (720, 720));
        assert_eq!(fit_shape((3000, 100), (1280, 720)), (1280, 42));
    }

    /// The pacer hands out an even rate, and a reader that fell far behind starts again rather
    /// than sending a burst.
    #[test]
    fn the_pacer_keeps_an_even_rate_without_bursts() {
        let start = std::time::Instant::now();
        let mut pacer = Pacer::new(10);
        pacer.next = start;
        assert!(pacer.wait(start).is_zero());
        pacer.take(start);
        assert_eq!(pacer.wait(start), std::time::Duration::from_millis(100));
        assert!(
            pacer
                .wait(start + std::time::Duration::from_millis(150))
                .is_zero()
        );

        let late = start + std::time::Duration::from_secs(5);
        pacer.take(late);
        assert_eq!(
            pacer.wait(late),
            std::time::Duration::from_millis(100),
            "one period from now, not five seconds of frames at once"
        );
    }
}
