//! Linux: the desktop's ScreenCast portal and PipeWire.

use std::os::fd::OwnedFd;
use std::sync::Arc;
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

use super::{Order, PickError, Shared};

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
        ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => PickError::Cancelled,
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
    match choose(&proxy, &session).await {
        Ok((fd, node)) => Ok(Selection {
            fd,
            node,
            session: Some(session),
            runtime: tokio::runtime::Handle::current(),
        }),
        Err(error) => {
            // The session is the portal's; nothing else would close it.
            if let Err(close) = session.close().await {
                log::debug!("[CALL] the screen capture session did not close: {close}");
            }
            Err(error)
        }
    }
}

/// Shows the portal's dialog in `session` and connects to what was chosen: the PipeWire remote
/// and the node that carries it.
async fn choose(
    proxy: &Screencast,
    session: &ashpd::desktop::Session<Screencast>,
) -> Result<(OwnedFd, u32), PickError> {
    // The pointer is drawn into the picture when the desktop can, so the viewer follows it.
    let cursor = match proxy.available_cursor_modes().await {
        Ok(modes) if modes.contains(CursorMode::Embedded) => CursorMode::Embedded,
        _ => CursorMode::Hidden,
    };
    proxy
        .select_sources(
            session,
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
        .start(session, None, Default::default())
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
        .open_pipe_wire_remote(session, Default::default())
        .await
        .map_err(failed)?;
    Ok((fd, node))
}

/// A running capture: PipeWire's loop on a thread of its own.
pub(super) struct Capture {
    thread: Option<std::thread::JoinHandle<()>>,
    quit: Option<pw::channel::Sender<()>>,
    selection: Selection,
}

impl Capture {
    /// Connects to the node the portal named and starts taking its pictures into `shared`.
    pub(super) fn start(selection: Selection, shared: Arc<Shared>) -> Result<Self, String> {
        let (quit, quit_rx) = pw::channel::channel::<()>();
        let fd = selection
            .fd
            .try_clone()
            .map_err(|error| format!("the screen connection could not be kept: {error}"))?;
        let node = selection.node;
        let thread = std::thread::Builder::new()
            .name("zapfast-screen".to_owned())
            .spawn(move || match run(fd, node, &shared, quit_rx) {
                Err(error) => shared.end(error),
                Ok(()) => shared.end("the screen is not shared any more"),
            })
            .map_err(|error| format!("the screen capture thread failed: {error}"))?;
        Ok(Self {
            thread: Some(thread),
            quit: Some(quit),
            selection,
        })
    }

    /// Ends the loop and the portal's session. A compositor that hangs is not waited on forever.
    pub(super) fn stop(&mut self) {
        if let Some(quit) = self.quit.take() {
            let _ = quit.send(());
        }
        if let Some(thread) = self.thread.take() {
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

impl Drop for Capture {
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
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(error("the screen loop failed"))?;
    let context =
        pw::context::ContextRc::new(&mainloop, None).map_err(error("the screen context failed"))?;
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
/// 30 a second. Every picture is kept (see [`Shared`]), so a lower ceiling is less copying.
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
            Fraction { num: 30, denom: 1 }
        ),
    );
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map(|(bytes, _)| bytes.into_inner())
    .map_err(|error| format!("the screen format could not be built: {error:?}"))
}

/// Hands the picture a buffer holds to the reader.
fn keep_picture(stream: &pw::stream::Stream, listener: &mut Listener) {
    let Some(order) = listener.order else {
        return;
    };
    let Some(mut buffer) = stream.dequeue_buffer() else {
        return;
    };
    let Some(data) = buffer.datas_mut().first_mut() else {
        return;
    };
    let chunk = data.chunk();
    let (offset, size, stride) = (
        chunk.offset() as usize,
        chunk.size() as usize,
        chunk.stride(),
    );
    // An empty chunk is a buffer with no new picture in it.
    if size == 0 {
        return;
    }
    let Some(bytes) = data.data() else {
        return;
    };
    // The picture is the chunk's range of the buffer, which need not start at its first byte:
    // SPA gives the offset modulo the buffer's size, and the size within what is left of it.
    if bytes.is_empty() {
        return;
    }
    let offset = offset % bytes.len();
    let size = size.min(bytes.len() - offset);
    let bytes = &bytes[offset..offset + size];
    let video = listener.info.size();
    let (width, height) = (video.width as usize, video.height as usize);
    let stride = usize::try_from(stride).unwrap_or(0);
    listener.shared.offer(width, height, stride, order, bytes);
}
