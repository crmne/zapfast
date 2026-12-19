//! Screen capture for sharing your screen in a call.
//!
//! The person picks what to share through the system's own dialog, never ZapFast's: on Linux the
//! desktop's ScreenCast portal asks for a monitor or a window and PipeWire delivers its frames. A
//! capture never starts without that dialog, and the compositor shows its own indicator while one
//! runs. Other platforms have no capture yet ([`SUPPORTED`]), so the call screen offers no button.
//!
//! [`Source`] mirrors a camera: it hands over frames as YUV 4:2:0 at a size within the call's
//! budget, so the encoder and the corner preview read a screen the way they read a camera
//! ([`crate::camera::Input`]). Unlike a camera it is paced: a compositor sends a frame only when
//! the screen changes, so a still screen would send the call nothing, and the peer's decoder
//! would never see a keyframe it asked for. The newest picture is handed over again at the
//! source's own rate instead, which costs the encoder a few bytes a frame.

/// Whether this platform can capture a screen to share.
pub const SUPPORTED: bool = cfg!(target_os = "linux");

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
pub use linux::{Selection, Source, pick};
#[cfg(not(target_os = "linux"))]
pub use other::{Selection, Source, pick};

/// The byte order of a four-byte pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Blue, green, red, then an unused or alpha byte: PipeWire's `BGRx` and `BGRA`.
    Bgr,
    /// Red, green, blue, then an unused or alpha byte: `RGBx` and `RGBA`.
    Rgb,
}

/// One picture of the screen as the compositor gave it.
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
    /// layout the encoder reads. A picture of that very size is copied exactly, which keeps small
    /// text sharp; any other is reduced by averaging the pixels around each sample, so thin
    /// strokes thin out rather than vanish. Returns `false` when the frame is not a whole
    /// picture or `out` is too small, and writes nothing.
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
        let exact = (self.width, self.height) == size;
        // The source column and row each output one reads, worked out once rather than per pixel.
        let columns: Vec<usize> = (0..width).map(|x| x * self.width / width).collect();
        let rows: Vec<usize> = (0..height).map(|y| y * self.height / height).collect();
        let pixel = |x: usize, y: usize| -> (i32, i32, i32) {
            let at = y * self.stride + x * 4;
            (
                i32::from(self.data[at + red]),
                i32::from(self.data[at + 1]),
                i32::from(self.data[at + blue]),
            )
        };
        let sample = |x: usize, y: usize| -> (i32, i32, i32) {
            if exact {
                return pixel(x, y);
            }
            let (x2, y2) = ((x + 1).min(self.width - 1), (y + 1).min(self.height - 1));
            let (a, b) = (pixel(x, y), pixel(x2, y));
            let (c, d) = (pixel(x, y2), pixel(x2, y2));
            (
                (a.0 + b.0 + c.0 + d.0) / 4,
                (a.1 + b.1 + c.1 + d.1) / 4,
                (a.2 + b.2 + c.2 + d.2) / 4,
            )
        };
        let (luma_out, rest) = out.split_at_mut(width * height);
        let (u_out, v_out) = rest.split_at_mut((width / 2) * (height / 2));
        // Sums of the two rows' pixels over each pair of columns, which are the chroma samples.
        let mut sums = vec![(0i32, 0i32, 0i32); width / 2];
        for y in 0..height {
            for x in 0..width {
                let (r, g, b) = sample(columns[x], rows[y]);
                luma_out[y * width + x] =
                    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(0, 255) as u8;
                let sum = &mut sums[x / 2];
                *sum = (sum.0 + r, sum.1 + g, sum.2 + b);
            }
            if y % 2 == 1 {
                let row = (y / 2) * (width / 2);
                for (cx, sum) in sums.iter_mut().enumerate() {
                    let (r, g, b) = (sum.0 / 4, sum.1 / 4, sum.2 / 4);
                    u_out[row + cx] =
                        (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                    v_out[row + cx] =
                        (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                    *sum = (0, 0, 0);
                }
            }
        }
        true
    }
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

#[cfg(target_os = "linux")]
mod linux {
    use std::os::fd::OwnedFd;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use ashpd::desktop::PersistMode;
    use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
    use pipewire as pw;
    use pw::properties::properties;
    use pw::spa;
    use pw::spa::param::ParamType;
    use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
    use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
    use pw::spa::pod::Pod;
    use pw::spa::utils::{Fraction, Rectangle, SpaTypes};

    use super::{Frame, Order, Pacer, PickError};
    use crate::camera::Read;

    /// How long the first picture is waited for once the system has allowed the capture.
    const FIRST_FRAME: Duration = Duration::from_secs(10);
    /// The least time between two pictures the capture keeps. The source hands over at most
    /// [`super::FPS`] a second, so the rest only cost a copy of the whole screen.
    const KEEP_EVERY: Duration = Duration::from_millis(30);

    /// What the person chose in the system's dialog, and the connection that carries it.
    pub struct Selection {
        fd: OwnedFd,
        node: u32,
        session: Option<ashpd::desktop::Session<Screencast>>,
        runtime: tokio::runtime::Handle,
    }

    impl std::fmt::Debug for Selection {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Selection")
                .field("node", &self.node)
                .finish_non_exhaustive()
        }
    }

    impl Selection {
        /// Ends the system's capture session, which takes its on-screen indicator away.
        fn close(&mut self) {
            if let Some(session) = self.session.take() {
                self.runtime.spawn(async move {
                    if let Err(error) = session.close().await {
                        log::debug!("[CALL] the screen capture session did not close: {error}");
                    }
                });
            }
        }
    }

    impl Drop for Selection {
        fn drop(&mut self) {
            self.close();
        }
    }

    fn failed(error: ashpd::Error) -> PickError {
        match error {
            ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => {
                PickError::Cancelled
            }
            ashpd::Error::PortalNotFound(_) => {
                PickError::Failed("this desktop has no screen sharing portal installed".to_owned())
            }
            other => PickError::Failed(other.to_string()),
        }
    }

    /// Asks the system what to share: a monitor or a window, in its own dialog. Waits as long as
    /// the dialog is open. Must run inside the tokio runtime.
    pub async fn pick() -> Result<Selection, PickError> {
        let proxy = Screencast::new().await.map_err(failed)?;
        let session = proxy
            .create_session(Default::default())
            .await
            .map_err(failed)?;
        // The pointer is drawn into the picture when the desktop can, so the viewer follows it.
        let cursor = match proxy.available_cursor_modes().await {
            Ok(modes) if modes.contains(CursorMode::Embedded) => CursorMode::Embedded,
            _ => CursorMode::Hidden,
        };
        proxy
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_sources(SourceType::Monitor | SourceType::Window)
                    .set_cursor_mode(cursor)
                    .set_multiple(false)
                    .set_persist_mode(PersistMode::DoNot),
            )
            .await
            .map_err(failed)?
            .response()
            .map_err(failed)?;
        let streams = proxy
            .start(&session, None, Default::default())
            .await
            .map_err(failed)?
            .response()
            .map_err(failed)?;
        let node = streams
            .streams()
            .first()
            .map(|stream| stream.pipe_wire_node_id())
            .ok_or_else(|| PickError::Failed("nothing was chosen to share".to_owned()))?;
        let fd = proxy
            .open_pipe_wire_remote(&session, Default::default())
            .await
            .map_err(failed)?;
        Ok(Selection {
            fd,
            node,
            session: Some(session),
            runtime: tokio::runtime::Handle::current(),
        })
    }

    /// What the PipeWire thread and the reader share.
    struct Shared {
        state: Mutex<State>,
        arrived: Condvar,
        /// Set to stop the PipeWire thread's loop.
        quit: Mutex<Option<pw::channel::Sender<()>>>,
        stopped: AtomicBool,
    }

    #[derive(Default)]
    struct State {
        frame: Frame,
        /// Whether a picture has arrived at all.
        any: bool,
        /// Why the capture ended, when it has.
        ended: Option<String>,
        kept_at: Option<Instant>,
    }

    impl Shared {
        fn lock(&self) -> std::sync::MutexGuard<'_, State> {
            self.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        fn end(&self, reason: impl Into<String>) {
            let mut state = self.lock();
            if state.ended.is_none() {
                state.ended = Some(reason.into());
            }
            drop(state);
            self.arrived.notify_all();
        }
    }

    /// One screen being captured, handing over YUV 4:2:0 frames.
    pub struct Source {
        shared: Arc<Shared>,
        thread: Option<std::thread::JoinHandle<()>>,
        pacer: Pacer,
        size: (usize, usize),
        selection: Selection,
    }

    impl Source {
        /// Starts capturing `selection` and waits for its first picture, so a call never signals
        /// a screen it cannot send. `budget` is the largest picture the call sends, either way
        /// round; the source's own size is the screen's shape within it. Blocking.
        pub fn open(
            selection: Selection,
            budget: (usize, usize),
            fps: u32,
        ) -> Result<Self, String> {
            let shared = Arc::new(Shared {
                state: Mutex::new(State::default()),
                arrived: Condvar::new(),
                quit: Mutex::new(None),
                stopped: AtomicBool::new(false),
            });
            let (quit_tx, quit_rx) = pw::channel::channel::<()>();
            *shared
                .quit
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(quit_tx);
            let fd = selection
                .fd
                .try_clone()
                .map_err(|error| format!("the screen connection could not be kept: {error}"))?;
            let node = selection.node;
            let thread = {
                let shared = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name("zapfast-screen".to_owned())
                    .spawn(move || {
                        if let Err(error) = run(fd, node, &shared, quit_rx) {
                            shared.end(error);
                        } else {
                            shared.end("the screen is not shared any more");
                        }
                    })
                    .map_err(|error| format!("the screen capture thread failed: {error}"))?
            };
            let mut source = Self {
                shared,
                thread: Some(thread),
                pacer: Pacer::new(fps),
                size: (2, 2),
                selection,
            };
            let first = {
                let guard = source.shared.lock();
                let (guard, _) = source
                    .shared
                    .arrived
                    .wait_timeout_while(guard, FIRST_FRAME, |state| {
                        !state.any && state.ended.is_none()
                    })
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match (&guard.ended, guard.any) {
                    (Some(reason), false) => Err(reason.clone()),
                    (_, false) => Err("the screen sent no picture".to_owned()),
                    _ => Ok((guard.frame.width, guard.frame.height)),
                }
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
            super::FPS
        }

        /// Whether a frame is due: `None` once the capture has ended, `Some(false)` after
        /// waiting (at most a quarter of a second, so the caller sees its stop flag often), and
        /// `Some(true)` when one is due now, which is taken.
        fn due(&mut self) -> Option<bool> {
            if self.shared.lock().ended.is_some() {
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

        /// Writes the newest picture at `size` into `out` as YUV 4:2:0. The frame hands over at
        /// the source's rate, repeating the last picture while the screen does not change.
        pub fn read(&mut self, out: &mut [u8], size: (usize, usize)) -> Read {
            match self.due() {
                None => Read::Ended,
                Some(false) => Read::Idle,
                Some(true) => {
                    let state = self.shared.lock();
                    let taken = Instant::now();
                    if state.any && state.frame.to_i420(size, out) {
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

        /// Ends the capture, and with it the system's session.
        pub fn stop(&mut self) {
            if self.shared.stopped.swap(true, Ordering::Relaxed) {
                return;
            }
            if let Some(quit) = self
                .shared
                .quit
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                let _ = quit.send(());
            }
            if let Some(thread) = self.thread.take() {
                // The loop leaves at once; a compositor that hangs is not waited on forever.
                let deadline = Instant::now() + Duration::from_secs(2);
                while !thread.is_finished() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
                if thread.is_finished() {
                    let _ = thread.join();
                }
            }
            self.selection.close();
        }
    }

    impl Drop for Source {
        fn drop(&mut self) {
            self.stop();
        }
    }

    struct Listener {
        info: VideoInfoRaw,
        shared: Arc<Shared>,
        order: Option<Order>,
    }

    /// The PipeWire loop: connects to the portal's remote, takes the node's pictures into
    /// `shared`, and returns when told to quit or when the stream ends.
    fn run(
        fd: OwnedFd,
        node: u32,
        shared: &Arc<Shared>,
        quit: pw::channel::Receiver<()>,
    ) -> Result<(), String> {
        let error = |what: &str| {
            let what = what.to_owned();
            move |source: pw::Error| format!("{what}: {source}")
        };
        pw::init();
        let mainloop =
            pw::main_loop::MainLoopRc::new(None).map_err(error("the screen loop failed"))?;
        let context = pw::context::ContextRc::new(&mainloop, None)
            .map_err(error("the screen context failed"))?;
        let core = context
            .connect_fd_rc(fd, None)
            .map_err(error("the screen could not be reached"))?;
        let stream = pw::stream::StreamRc::new(
            core.clone(),
            "zapfast-screen",
            properties! {
                *pw::keys::MEDIA_TYPE => "Video",
                *pw::keys::MEDIA_CATEGORY => "Capture",
                *pw::keys::MEDIA_ROLE => "Screen",
            },
        )
        .map_err(error("the screen stream failed"))?;

        let stop_loop = mainloop.clone();
        let _stopper = quit.attach(mainloop.loop_(), move |()| stop_loop.quit());
        let _core_listener = {
            let mainloop = mainloop.clone();
            let shared = Arc::clone(shared);
            core.add_listener_local()
                .error(move |_, _, _, message| {
                    shared.end(format!("the screen connection failed: {message}"));
                    mainloop.quit();
                })
                .register()
        };
        let listener = Listener {
            info: VideoInfoRaw::default(),
            shared: Arc::clone(shared),
            order: None,
        };
        let _listener = stream
            .add_local_listener_with_user_data(listener)
            .state_changed({
                let mainloop = mainloop.clone();
                move |_, listener, _, new| {
                    use pw::stream::StreamState;
                    match new {
                        StreamState::Error(message) => {
                            listener
                                .shared
                                .end(format!("the screen stream failed: {message}"));
                            mainloop.quit();
                        }
                        // The compositor's own stop-sharing control ends the node.
                        StreamState::Unconnected if listener.shared.lock().any => {
                            listener.shared.end("the screen is not shared any more");
                            mainloop.quit();
                        }
                        _ => {}
                    }
                }
            })
            .param_changed(|_, listener, id, param| {
                let Some(param) = param else {
                    return;
                };
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let Ok((MediaType::Video, MediaSubtype::Raw)) =
                    spa::param::format_utils::parse_format(param)
                else {
                    return;
                };
                if listener.info.parse(param).is_err() {
                    return;
                }
                listener.order = match listener.info.format() {
                    VideoFormat::BGRx | VideoFormat::BGRA => Some(Order::Bgr),
                    VideoFormat::RGBx | VideoFormat::RGBA => Some(Order::Rgb),
                    _ => None,
                };
                let size = listener.info.size();
                log::info!(
                    "[CALL] screen format {:?} {}x{}",
                    listener.info.format(),
                    size.width,
                    size.height
                );
            })
            .process(keep_picture)
            .register()
            .map_err(error("the screen stream could not listen"))?;

        let format = format_pod()?;
        let mut params = [Pod::from_bytes(&format).ok_or("the screen format was not valid")?];
        stream
            .connect(
                spa::utils::Direction::Input,
                Some(node),
                pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
                &mut params,
            )
            .map_err(error("the screen could not be connected"))?;
        mainloop.run();
        Ok(())
    }

    /// What the stream is asked for: raw 32-bit pictures the CPU can map (no modifier is
    /// offered, so the compositor shares memory rather than a GPU buffer), of any size, at up to
    /// 60 a second.
    fn format_pod() -> Result<Vec<u8>, String> {
        let object = spa::pod::object!(
            SpaTypes::ObjectParamFormat,
            ParamType::EnumFormat,
            spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
            spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
            spa::pod::property!(
                FormatProperties::VideoFormat,
                Choice,
                Enum,
                Id,
                VideoFormat::BGRx,
                VideoFormat::BGRx,
                VideoFormat::BGRA,
                VideoFormat::RGBx,
                VideoFormat::RGBA
            ),
            spa::pod::property!(
                FormatProperties::VideoSize,
                Choice,
                Range,
                Rectangle,
                Rectangle {
                    width: 1920,
                    height: 1080
                },
                Rectangle {
                    width: 2,
                    height: 2
                },
                Rectangle {
                    width: 8192,
                    height: 8192
                }
            ),
            spa::pod::property!(
                FormatProperties::VideoFramerate,
                Choice,
                Range,
                Fraction,
                Fraction { num: 30, denom: 1 },
                Fraction { num: 0, denom: 1 },
                Fraction { num: 60, denom: 1 }
            ),
        );
        spa::pod::serialize::PodSerializer::serialize(
            std::io::Cursor::new(Vec::new()),
            &spa::pod::Value::Object(object),
        )
        .map(|(bytes, _)| bytes.into_inner())
        .map_err(|error| format!("the screen format could not be built: {error:?}"))
    }

    /// Copies the picture a buffer holds into the shared state, at most every [`KEEP_EVERY`].
    fn keep_picture(stream: &pw::stream::Stream, listener: &mut Listener) {
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        let Some(data) = buffer.datas_mut().first_mut() else {
            return;
        };
        let (size, stride) = (data.chunk().size(), data.chunk().stride());
        let Some(order) = listener.order else {
            return;
        };
        // An empty chunk is a buffer with no new picture in it.
        if size == 0 {
            return;
        }
        let Some(bytes) = data.data() else {
            return;
        };
        let video = listener.info.size();
        let (width, height) = (video.width as usize, video.height as usize);
        if width == 0 || height == 0 {
            return;
        }
        let stride = usize::try_from(stride)
            .ok()
            .filter(|stride| *stride >= width * 4)
            .unwrap_or(width * 4);
        let used = (stride * height).min(bytes.len());
        let Ok(mut state) = listener.shared.state.try_lock() else {
            // The reader is converting the last picture; this one is let go.
            return;
        };
        let now = Instant::now();
        if state
            .kept_at
            .is_some_and(|at| now.duration_since(at) < KEEP_EVERY)
        {
            return;
        }
        state.kept_at = Some(now);
        let frame = &mut state.frame;
        frame.width = width;
        frame.height = height;
        frame.stride = stride;
        frame.order = Some(order);
        frame.data.clear();
        frame.data.extend_from_slice(&bytes[..used]);
        if frame.is_whole() {
            state.any = true;
            drop(state);
            listener.shared.arrived.notify_all();
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod other {
    use super::PickError;
    use crate::camera::Read;

    /// Nothing can be chosen here, so there is nothing to hold.
    #[derive(Debug)]
    pub struct Selection(());

    pub async fn pick() -> Result<Selection, PickError> {
        Err(PickError::Failed(
            "sharing the screen is not available on this system yet".to_owned(),
        ))
    }

    /// No capture exists here: [`pick`] never gives a [`Selection`] to open.
    pub struct Source(());

    impl Source {
        pub fn open(
            _selection: Selection,
            _budget: (usize, usize),
            _fps: u32,
        ) -> Result<Self, String> {
            Err("sharing the screen is not available on this system yet".to_owned())
        }

        pub fn size(&self) -> (usize, usize) {
            (2, 2)
        }

        pub fn fps(&self) -> u32 {
            super::FPS
        }

        pub fn read(&mut self, _out: &mut [u8], _size: (usize, usize)) -> Read {
            Read::Ended
        }

        pub fn skip(&mut self) -> Read {
            Read::Ended
        }

        pub fn stop(&mut self) {}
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
