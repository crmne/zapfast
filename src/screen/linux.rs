//! Linux desktop capture backend: XDG ScreenCast portal (`org.freedesktop.portal.ScreenCast`)
//! plus PipeWire raw video stream (`pipewire` + `libspa`).
//!
//! No restore token or `persist_mode` is ever requested or saved, so every share requires explicit
//! user approval through the OS dialog and ends cleanly when the share stops or the portal closes.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::spa;
use pw::spa::param::ParamType;
use pw::spa::param::format::{MediaSubtype, MediaType};
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::Pod;
use zbus::blocking::{Connection as BlockingConnection, Proxy as BlockingProxy};
use zbus::export::futures_core::Stream;
use zbus::zvariant::{OwnedFd as ZbusOwnedFd, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, Proxy};

use super::{
    BackendControl, LatestFrameSlot, ScreenError, ScreenFormat, ScreenProfile, ScreenSource,
};

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";
const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";

/// XDG portal source bitmask: monitors (1) and windows (2).
const SOURCE_MONITOR: u32 = 1;
const SOURCE_WINDOW: u32 = 2;
/// XDG portal cursor mode: embed cursor directly into captured frame (2) with hidden (1) fallback.
const CURSOR_HIDDEN: u32 = 1;
const CURSOR_EMBEDDED: u32 = 2;

static TOKEN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_token(prefix: &str) -> String {
    let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{}_{}", std::process::id(), seq)
}

pub(super) async fn open_interactive_async(
    profile: ScreenProfile,
    cancel: Arc<AtomicBool>,
    cancel_notify: Arc<tokio::sync::Notify>,
) -> Result<ScreenSource, ScreenError> {
    let portal = open_portal_session_async(&cancel, &cancel_notify).await?;
    if cancel.load(Ordering::Relaxed) {
        portal.close_now().await;
        return Err(ScreenError::Cancelled);
    }
    let pipewire_fd = portal.pipewire_fd;
    let node_id = portal.node_id;
    let session_path = portal.session_path.clone();

    let slot = LatestFrameSlot::new();
    let cancel_pw = Arc::clone(&cancel);
    let slot_ret = slot.clone();
    let watch_stop = Arc::new(AtomicBool::new(false));
    let watch_notify = Arc::new(tokio::sync::Notify::new());
    let session_watch = session_path.clone();
    let stop_flag = Arc::clone(&watch_stop);
    let mut pw_handle = tokio::task::spawn_blocking(move || {
        start_pipewire_worker(
            pipewire_fd,
            node_id,
            profile,
            slot_ret,
            cancel_pw,
            session_path,
            stop_flag,
        )
    })
    .await
    .map_err(|e| ScreenError::Capture(e.to_string()))??;

    // Async portal closure monitor cancels deterministically on `stop()` with 0 leaked OS threads.
    let quit_watch = pw_handle.quit_tx.clone();
    let slot_watch = slot.clone();
    let stop_flag = Arc::clone(&pw_handle.portal_watch_stop);
    let stop_notify = Arc::clone(&watch_notify);
    let watch_task = tokio::spawn(async move {
        watch_portal_closed_async(
            &session_watch,
            quit_watch,
            &stop_flag,
            &stop_notify,
            &slot_watch,
        )
        .await;
    });
    pw_handle.watch_notify = Some(watch_notify);
    pw_handle.watch_abort = Some(watch_task.abort_handle());

    Ok(ScreenSource {
        slot,
        cancel,
        backend: Some(Box::new(pw_handle)),
        last_size: None,
    })
}

struct OpenedPortal {
    session_path: OwnedObjectPath,
    node_id: u32,
    pipewire_fd: OwnedFd,
}

impl OpenedPortal {
    async fn close_now(self) {
        let _ = close_portal_session_async(&self.session_path).await;
    }
}

fn close_portal_session_blocking(session_path: &OwnedObjectPath) -> Result<(), zbus::Error> {
    let conn = BlockingConnection::session()?;
    let proxy = BlockingProxy::new(&conn, PORTAL_BUS, session_path.as_str(), SESSION_IFACE)?;
    proxy.call_noreply("Close", &())
}

async fn close_portal_session_async(session_path: &OwnedObjectPath) -> Result<(), zbus::Error> {
    let conn = Connection::session().await?;
    let proxy = Proxy::new(&conn, PORTAL_BUS, session_path.as_str(), SESSION_IFACE).await?;
    proxy.call_noreply("Close", &()).await
}

async fn open_portal_session_async(
    cancel: &Arc<AtomicBool>,
    cancel_notify: &Arc<tokio::sync::Notify>,
) -> Result<OpenedPortal, ScreenError> {
    let conn = Connection::session()
        .await
        .map_err(|e| ScreenError::Portal(e.to_string()))?;
    let sender = unique_sender(&conn)?;
    let screencast = Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, SCREENCAST_IFACE)
        .await
        .map_err(|e| ScreenError::Portal(e.to_string()))?;

    let version: u32 = screencast.get_property("version").await.unwrap_or(1);
    let available_sources: u32 = screencast
        .get_property("AvailableSourceTypes")
        .await
        .unwrap_or(SOURCE_MONITOR);
    let available_cursor: u32 = screencast
        .get_property("AvailableCursorModes")
        .await
        .unwrap_or(CURSOR_HIDDEN);

    // Step 1: CreateSession (never request restore tokens or persist_mode).
    let req_token = next_token("whatsapprust_req");
    let sess_token = next_token("whatsapprust_sess");
    let mut create_opts = HashMap::new();
    create_opts.insert("handle_token", Value::from(req_token.as_str()));
    create_opts.insert("session_handle_token", Value::from(sess_token.as_str()));

    let (code, results) = call_portal_request_async(
        &conn,
        &screencast,
        &sender,
        &req_token,
        "CreateSession",
        &(&create_opts,),
        cancel,
        cancel_notify,
    )
    .await?;
    if code != 0 {
        return Err(classify_portal_code(code, "CreateSession failed"));
    }
    let session_path = extract_session_path(&results)?;

    if cancel.load(Ordering::Relaxed) {
        let _ = close_portal_session_async(&session_path).await;
        return Err(ScreenError::Cancelled);
    }

    // Step 2: SelectSources (Monitor | Window supported; cursor embedded when advertised).
    let req_token = next_token("whatsapprust_sel");
    let select_opts =
        build_select_sources_options(&req_token, version, available_sources, available_cursor);
    let select_res = call_portal_request_async(
        &conn,
        &screencast,
        &sender,
        &req_token,
        "SelectSources",
        &(session_path.as_ref(), &select_opts),
        cancel,
        cancel_notify,
    )
    .await;
    let (code, _) = match select_res {
        Ok(res) => res,
        Err(err) => {
            let _ = close_portal_session_async(&session_path).await;
            return Err(err);
        }
    };
    if code != 0 {
        let _ = close_portal_session_async(&session_path).await;
        return Err(classify_portal_code(code, "SelectSources rejected"));
    }

    if cancel.load(Ordering::Relaxed) {
        let _ = close_portal_session_async(&session_path).await;
        return Err(ScreenError::Cancelled);
    }

    // Step 3: Start (explicit user OS dialog — cancellable while dialog is open).
    let req_token = next_token("whatsapprust_start");
    let mut start_opts = HashMap::new();
    start_opts.insert("handle_token", Value::from(req_token.as_str()));
    let start_res = call_portal_request_async(
        &conn,
        &screencast,
        &sender,
        &req_token,
        "Start",
        &(session_path.as_ref(), "", &start_opts),
        cancel,
        cancel_notify,
    )
    .await;
    let (code, start_results) = match start_res {
        Ok(res) => res,
        Err(err) => {
            let _ = close_portal_session_async(&session_path).await;
            return Err(err);
        }
    };
    if code != 0 {
        let _ = close_portal_session_async(&session_path).await;
        return Err(classify_portal_code(code, "ScreenCast Start failed"));
    }
    let node_id = match extract_first_stream_node(&start_results) {
        Ok(id) => id,
        Err(err) => {
            let _ = close_portal_session_async(&session_path).await;
            return Err(err);
        }
    };

    if cancel.load(Ordering::Relaxed) {
        let _ = close_portal_session_async(&session_path).await;
        return Err(ScreenError::Cancelled);
    }

    // Step 4: OpenPipeWireRemote.
    let empty: HashMap<&str, Value<'_>> = HashMap::new();
    let remote: Result<ZbusOwnedFd, ScreenError> = screencast
        .call("OpenPipeWireRemote", &(session_path.as_ref(), &empty))
        .await
        .map_err(|e| ScreenError::Portal(e.to_string()));
    let remote = match remote {
        Ok(fd) => fd,
        Err(err) => {
            let _ = close_portal_session_async(&session_path).await;
            return Err(err);
        }
    };
    let pipewire_fd = OwnedFd::from(remote);

    Ok(OpenedPortal {
        session_path,
        node_id,
        pipewire_fd,
    })
}

async fn next_signal_msg(stream: &mut zbus::proxy::SignalStream<'_>) -> Option<zbus::Message> {
    std::future::poll_fn(|cx| std::pin::Pin::new(&mut *stream).poll_next(cx)).await
}

#[allow(clippy::too_many_arguments)]
async fn call_portal_request_async<B: serde::Serialize + zbus::zvariant::DynamicType>(
    conn: &Connection,
    screencast: &Proxy<'_>,
    sender: &str,
    token: &str,
    method: &str,
    body: &B,
    cancel: &Arc<AtomicBool>,
    cancel_notify: &Arc<tokio::sync::Notify>,
) -> Result<(u32, HashMap<String, OwnedValue>), ScreenError> {
    let expected_path = format!("{PORTAL_PATH}/request/{sender}/{token}");
    let request = Proxy::new(conn, PORTAL_BUS, expected_path.as_str(), REQUEST_IFACE)
        .await
        .map_err(|e| ScreenError::Portal(e.to_string()))?;
    let mut responses = request
        .receive_signal("Response")
        .await
        .map_err(|e| ScreenError::Portal(e.to_string()))?;

    let returned_path: OwnedObjectPath = screencast
        .call(method, body)
        .await
        .map_err(|e| ScreenError::Portal(e.to_string()))?;

    let active_request = if returned_path.as_str() != expected_path {
        let alt = Proxy::new(conn, PORTAL_BUS, returned_path.as_str(), REQUEST_IFACE)
            .await
            .map_err(|e| ScreenError::Portal(e.to_string()))?;
        responses = alt
            .receive_signal("Response")
            .await
            .map_err(|e| ScreenError::Portal(e.to_string()))?;
        alt
    } else {
        request
    };

    if cancel.load(Ordering::Relaxed) {
        let _ = active_request.call_noreply("Close", &()).await;
        return Err(ScreenError::Cancelled);
    }

    let msg = tokio::select! {
        maybe_msg = next_signal_msg(&mut responses) => {
            maybe_msg.ok_or_else(|| ScreenError::Portal("ScreenCast portal did not respond".to_owned()))?
        }
        () = wait_for_cancel(cancel, cancel_notify) => {
            // Immediately ask xdg-desktop-portal to close the OS permission prompt.
            let _ = active_request.call_noreply("Close", &()).await;
            return Err(ScreenError::Cancelled);
        }
    };
    msg.body()
        .deserialize()
        .map_err(|e| ScreenError::Portal(e.to_string()))
}

async fn wait_for_cancel(cancel: &AtomicBool, notify: &tokio::sync::Notify) {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        tokio::select! {
            () = notify.notified() => {}
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
}

fn unique_sender(conn: &Connection) -> Result<String, ScreenError> {
    let unique = conn
        .unique_name()
        .ok_or_else(|| ScreenError::Portal("D-Bus connection has no unique name".to_owned()))?;
    Ok(unique.as_str().trim_start_matches(':').replace('.', "_"))
}

pub(crate) fn classify_portal_code(code: u32, detail: &str) -> ScreenError {
    match code {
        1 => ScreenError::Cancelled,
        2 => ScreenError::PermissionDenied,
        _ => ScreenError::Portal(format!("{detail} (code {code})")),
    }
}

pub(crate) fn build_select_sources_options<'a>(
    token: &'a str,
    version: u32,
    available_sources: u32,
    available_cursor: u32,
) -> HashMap<&'a str, Value<'a>> {
    let mut opts = HashMap::new();
    opts.insert("handle_token", Value::from(token));
    let requested_sources = available_sources & (SOURCE_MONITOR | SOURCE_WINDOW);
    let types = if requested_sources != 0 {
        requested_sources
    } else {
        SOURCE_MONITOR
    };
    opts.insert("types", Value::from(types));
    opts.insert("multiple", Value::from(false));
    if version >= 2 {
        let cursor = if (available_cursor & CURSOR_EMBEDDED) != 0 {
            CURSOR_EMBEDDED
        } else {
            CURSOR_HIDDEN
        };
        opts.insert("cursor_mode", Value::from(cursor));
    }
    // Never request `persist_mode` or `restore_token`: consent is per-share only.
    opts
}

fn extract_session_path(
    results: &HashMap<String, OwnedValue>,
) -> Result<OwnedObjectPath, ScreenError> {
    let value = results
        .get("session_handle")
        .ok_or_else(|| ScreenError::Portal("missing session_handle in CreateSession".to_owned()))?;
    let path_str = String::try_from(value.clone())
        .or_else(|_| OwnedObjectPath::try_from(value.clone()).map(|p| p.to_string()))
        .map_err(|e| ScreenError::Portal(format!("invalid session_handle: {e}")))?;
    OwnedObjectPath::try_from(path_str)
        .map_err(|e| ScreenError::Portal(format!("invalid session object path: {e}")))
}

pub(crate) fn extract_first_stream_node(
    results: &HashMap<String, OwnedValue>,
) -> Result<u32, ScreenError> {
    let streams_val = results
        .get("streams")
        .ok_or_else(|| ScreenError::Portal("no screen cast stream was returned".to_owned()))?;
    let streams: Vec<(u32, HashMap<String, OwnedValue>)> = streams_val
        .clone()
        .try_into()
        .map_err(|e| ScreenError::Portal(format!("could not decode portal streams: {e}")))?;
    streams
        .first()
        .map(|(node_id, _)| *node_id)
        .ok_or(ScreenError::Cancelled)
}

struct PipeWireHandle {
    quit_tx: Option<pw::channel::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
    session_path: OwnedObjectPath,
    portal_watch_stop: Arc<AtomicBool>,
    watch_notify: Option<Arc<tokio::sync::Notify>>,
    watch_abort: Option<tokio::task::AbortHandle>,
}

impl BackendControl for PipeWireHandle {
    fn stop(&mut self) {
        self.portal_watch_stop.store(true, Ordering::Relaxed);
        if let Some(notify) = &self.watch_notify {
            notify.notify_waiters();
        }
        if let Some(abort) = self.watch_abort.take() {
            abort.abort();
        }
        let _ = close_portal_session_blocking(&self.session_path);
        if let Some(tx) = self.quit_tx.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn start_pipewire_worker(
    pipewire_fd: OwnedFd,
    node_id: u32,
    profile: ScreenProfile,
    slot: LatestFrameSlot,
    cancel: Arc<AtomicBool>,
    session_path: OwnedObjectPath,
    portal_watch_stop: Arc<AtomicBool>,
) -> Result<PipeWireHandle, ScreenError> {
    let (quit_tx, quit_rx) = pw::channel::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

    let slot_pw = slot.clone();
    let cancel_pw = Arc::clone(&cancel);
    let join = std::thread::Builder::new()
        .name("whatsapprust-screen-pw".to_owned())
        .spawn(move || {
            let res = run_pipewire_loop(
                pipewire_fd,
                node_id,
                profile,
                slot_pw.clone(),
                cancel_pw,
                quit_rx,
                ready_tx,
            );
            if let Err(err) = res {
                log::warn!("[SCREEN] PipeWire capture ended with error: {err}");
                slot_pw.close(Some(err));
            } else {
                slot_pw.close(None);
            }
        })
        .map_err(|e| ScreenError::Capture(e.to_string()))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(PipeWireHandle {
            quit_tx: Some(quit_tx),
            join: Some(join),
            session_path,
            portal_watch_stop,
            watch_notify: None,
            watch_abort: None,
        }),
        Ok(Err(err)) => {
            let _ = quit_tx.send(());
            let _ = join.join();
            portal_watch_stop.store(true, Ordering::Relaxed);
            let _ = close_portal_session_blocking(&session_path);
            Err(ScreenError::Capture(err))
        }
        Err(_) => {
            portal_watch_stop.store(true, Ordering::Relaxed);
            let _ = quit_tx.send(());
            let _ = join.join();
            let _ = close_portal_session_blocking(&session_path);
            Err(ScreenError::Capture(
                "PipeWire screen stream did not connect in time".to_owned(),
            ))
        }
    }
}

async fn watch_portal_closed_async(
    session_path: &OwnedObjectPath,
    quit_tx: Option<pw::channel::Sender<()>>,
    stop: &AtomicBool,
    stop_notify: &tokio::sync::Notify,
    slot: &LatestFrameSlot,
) {
    let Ok(conn) = Connection::session().await else {
        return;
    };
    let Ok(proxy) = Proxy::new(&conn, PORTAL_BUS, session_path.as_str(), SESSION_IFACE).await
    else {
        return;
    };
    let Ok(mut closed_sig) = proxy.receive_signal("Closed").await else {
        return;
    };
    tokio::select! {
        maybe_msg = next_signal_msg(&mut closed_sig) => {
            if maybe_msg.is_some() && !stop.load(Ordering::Relaxed) {
                log::info!("[SCREEN] portal session closed externally");
                slot.close(Some("Screen sharing was ended by the system".to_owned()));
                if let Some(tx) = &quit_tx {
                    let _ = tx.send(());
                }
            }
        }
        () = wait_for_cancel(stop, stop_notify) => {}
    }
}

struct StreamState {
    format: Option<VideoInfoRaw>,
    screen_format: Option<ScreenFormat>,
    slot: LatestFrameSlot,
    cancel: Arc<AtomicBool>,
    mainloop: pw::main_loop::MainLoopRc,
}

fn run_pipewire_loop(
    pipewire_fd: OwnedFd,
    node_id: u32,
    profile: ScreenProfile,
    slot: LatestFrameSlot,
    cancel: Arc<AtomicBool>,
    quit_rx: pw::channel::Receiver<()>,
    ready_tx: std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|e| e.to_string())?;
    let context = pw::context::ContextRc::new(&mainloop, None).map_err(|e| e.to_string())?;
    let core = context
        .connect_fd_rc(pipewire_fd, None)
        .map_err(|e| e.to_string())?;

    let _quit_watch = quit_rx.attach(mainloop.loop_(), {
        let ml = mainloop.clone();
        move |()| ml.quit()
    });

    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
    };
    let stream = pw::stream::StreamRc::new(core.clone(), "whatsappRust-screen", props)
        .map_err(|e| e.to_string())?;

    let state = StreamState {
        format: None,
        screen_format: None,
        slot: slot.clone(),
        cancel,
        mainloop: mainloop.clone(),
    };

    let mut ready_tx = Some(ready_tx);
    let _listener = stream
        .add_local_listener_with_user_data(state)
        .state_changed(move |_, st, _old, new| {
            use pw::stream::StreamState as PwStreamState;
            match new {
                PwStreamState::Streaming => {
                    if let Some(tx) = ready_tx.take() {
                        let _ = tx.send(Ok(()));
                    }
                }
                PwStreamState::Error(msg) => {
                    if let Some(tx) = ready_tx.take() {
                        let _ = tx.send(Err(msg.clone()));
                    }
                    st.slot.close(Some(msg));
                    st.mainloop.quit();
                }
                PwStreamState::Unconnected if st.cancel.load(Ordering::Relaxed) => {
                    st.mainloop.quit();
                }
                _ => {}
            }
        })
        .param_changed(|_, st, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Ok((media_type, media_subtype)) = spa::param::format_utils::parse_format(param)
            else {
                return;
            };
            if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                return;
            }
            let mut info = VideoInfoRaw::new();
            if info.parse(param).is_ok() {
                st.screen_format = spa_to_screen_format(info.format());
                let size = info.size();
                log::info!(
                    "[SCREEN] PipeWire format {:?} {}x{} @{}/{} fps",
                    info.format(),
                    size.width,
                    size.height,
                    info.framerate().num,
                    info.framerate().denom.max(1)
                );
                st.format = Some(info);
            }
        })
        .process(|stream, st| {
            if st.cancel.load(Ordering::Relaxed) {
                st.mainloop.quit();
                return;
            }
            let (Some(info), Some(fmt)) = (st.format, st.screen_format) else {
                // Drain buffer without holding it.
                drop(stream.dequeue_buffer());
                return;
            };
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }
            let data = &mut datas[0];
            let chunk_size = data.chunk().size() as usize;
            let chunk_offset = data.chunk().offset() as usize;
            let chunk_stride = data.chunk().stride().unsigned_abs() as usize;
            let size = info.size();
            let width = size.width as usize;
            let height = size.height as usize;
            if width == 0 || height == 0 || chunk_size == 0 {
                return;
            }
            let default_stride = fmt.bytes_per_pixel().map_or(width, |bpp| width * bpp);
            let stride = if chunk_stride >= default_stride {
                chunk_stride
            } else {
                default_stride
            };
            let captured_at = Instant::now();
            match data.type_() {
                spa::buffer::DataType::MemPtr => {
                    if let Some(slice) = data.data() {
                        let end = chunk_offset.saturating_add(chunk_size).min(slice.len());
                        if end > chunk_offset {
                            st.slot.push_copy(
                                fmt,
                                width,
                                height,
                                stride,
                                captured_at,
                                &slice[chunk_offset..end],
                            );
                        }
                    }
                }
                spa::buffer::DataType::MemFd => {
                    let fd = data.fd();
                    if let Some(mapped) = map_memfd_slice(fd, chunk_offset, chunk_size) {
                        st.slot.push_copy(
                            fmt,
                            width,
                            height,
                            stride,
                            captured_at,
                            mapped.as_slice(),
                        );
                    }
                }
                spa::buffer::DataType::DmaBuf => {
                    // `EnumFormat` avoids advertising DRM format modifiers so compositors hand MemFd/MemPtr.
                    log::debug!("[SCREEN] ignoring non-CPU DmaBuf screen frame");
                }
                _ => {}
            }
        })
        .register()
        .map_err(|e| e.to_string())?;

    let mut format_pod_bytes = build_format_pod(profile.fps)?;
    let pod = Pod::from_bytes(&format_pod_bytes)
        .ok_or_else(|| "could not construct PipeWire video format pod".to_owned())?;
    let mut params = [pod];
    stream
        .connect(
            spa::utils::Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|e| e.to_string())?;

    // Clear the local buffer after connect (borrowed synchronously by `pw_stream_connect`).
    format_pod_bytes.clear();

    mainloop.run();
    let _ = stream.disconnect();
    Ok(())
}

fn spa_to_screen_format(fmt: VideoFormat) -> Option<ScreenFormat> {
    if fmt == VideoFormat::BGRx {
        Some(ScreenFormat::Bgrx)
    } else if fmt == VideoFormat::BGRA {
        Some(ScreenFormat::Bgra)
    } else if fmt == VideoFormat::RGBx {
        Some(ScreenFormat::Rgbx)
    } else if fmt == VideoFormat::RGBA {
        Some(ScreenFormat::Rgba)
    } else if fmt == VideoFormat::RGB {
        Some(ScreenFormat::Rgb)
    } else if fmt == VideoFormat::BGR {
        Some(ScreenFormat::Bgr)
    } else if fmt == VideoFormat::NV12 {
        Some(ScreenFormat::Nv12)
    } else if fmt == VideoFormat::I420 {
        Some(ScreenFormat::I420)
    } else {
        None
    }
}

fn build_format_pod(target_fps: u32) -> Result<Vec<u8>, String> {
    use spa::pod::{ChoiceValue, Value as PodValue};
    use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes};

    let format_choice = PodValue::Choice(ChoiceValue::Id(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Enum {
            default: Id(VideoFormat::BGRx.as_raw()),
            alternatives: vec![
                Id(VideoFormat::BGRx.as_raw()),
                Id(VideoFormat::BGRA.as_raw()),
                Id(VideoFormat::RGBx.as_raw()),
                Id(VideoFormat::RGBA.as_raw()),
                Id(VideoFormat::NV12.as_raw()),
                Id(VideoFormat::I420.as_raw()),
                Id(VideoFormat::RGB.as_raw()),
                Id(VideoFormat::BGR.as_raw()),
            ],
        },
    )));

    let size_choice = PodValue::Choice(ChoiceValue::Rectangle(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range {
            default: Rectangle {
                width: 1280,
                height: 720,
            },
            min: Rectangle {
                width: 16,
                height: 16,
            },
            max: Rectangle {
                width: 7680,
                height: 4320,
            },
        },
    )));

    let fps_choice = PodValue::Choice(ChoiceValue::Fraction(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range {
            default: Fraction {
                num: target_fps,
                denom: 1,
            },
            min: Fraction { num: 1, denom: 1 },
            max: Fraction { num: 60, denom: 1 },
        },
    )));

    let obj = spa::pod::Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: vec![
            spa::pod::Property::new(
                spa::param::format::FormatProperties::MediaType.as_raw(),
                PodValue::Id(Id(MediaType::Video.as_raw())),
            ),
            spa::pod::Property::new(
                spa::param::format::FormatProperties::MediaSubtype.as_raw(),
                PodValue::Id(Id(MediaSubtype::Raw.as_raw())),
            ),
            spa::pod::Property::new(
                spa::param::format::FormatProperties::VideoFormat.as_raw(),
                format_choice,
            ),
            spa::pod::Property::new(
                spa::param::format::FormatProperties::VideoSize.as_raw(),
                size_choice,
            ),
            spa::pod::Property::new(
                spa::param::format::FormatProperties::VideoFramerate.as_raw(),
                fps_choice,
            ),
        ],
    };
    let serialized = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &PodValue::Object(obj),
    )
    .map_err(|e| format!("failed to serialize SPA video format pod: {e:?}"))?;
    Ok(serialized.0.into_inner())
}

struct MappedMemFd {
    ptr: *mut libc::c_void,
    map_len: usize,
    offset: usize,
    size: usize,
}

impl MappedMemFd {
    fn as_slice(&self) -> &[u8] {
        // SAFETY: `mmap` succeeded for `map_len >= offset + size` and `ptr` stays mapped until `Drop`.
        unsafe {
            let base = (self.ptr as *const u8).add(self.offset);
            std::slice::from_raw_parts(base, self.size)
        }
    }
}

impl Drop for MappedMemFd {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` and `self.map_len` came from a successful `libc::mmap`.
        unsafe {
            let _ = libc::munmap(self.ptr, self.map_len);
        }
    }
}

fn map_memfd_slice(raw_fd: i32, offset: usize, size: usize) -> Option<MappedMemFd> {
    if raw_fd < 0 || size == 0 {
        return None;
    }
    let map_len = offset.checked_add(size)?;
    // SAFETY: `raw_fd` is a valid PipeWire-managed MemFd for the duration of `Buffer` borrow;
    // `PROT_READ | MAP_SHARED` maps only up to `offset + size` and unmaps before `Buffer` drops.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            map_len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            raw_fd,
            0,
        )
    };
    if ptr == libc::MAP_FAILED || ptr.is_null() {
        return None;
    }
    let _ = raw_fd.as_raw_fd();
    Some(MappedMemFd {
        ptr,
        map_len,
        offset,
        size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_sources_never_requests_restore_or_persist_mode() {
        let opts =
            build_select_sources_options("tok", 4, SOURCE_MONITOR | SOURCE_WINDOW, CURSOR_EMBEDDED);
        assert!(!opts.contains_key("persist_mode"));
        assert!(!opts.contains_key("restore_token"));
        assert_eq!(opts.get("multiple"), Some(&Value::from(false)));
        assert_eq!(
            opts.get("types"),
            Some(&Value::from(SOURCE_MONITOR | SOURCE_WINDOW))
        );
        assert_eq!(opts.get("cursor_mode"), Some(&Value::from(CURSOR_EMBEDDED)));
    }

    #[test]
    fn portal_codes_map_cancellation_and_denial_accurately() {
        assert_eq!(
            classify_portal_code(1, "user cancelled"),
            ScreenError::Cancelled
        );
        assert_eq!(
            classify_portal_code(2, "denied"),
            ScreenError::PermissionDenied
        );
        assert!(matches!(
            classify_portal_code(3, "err"),
            ScreenError::Portal(_)
        ));
    }

    #[test]
    fn format_pod_serializes_valid_object_param() {
        let bytes = build_format_pod(15).expect("format pod");
        let pod = Pod::from_bytes(&bytes).expect("valid pod bytes");
        let (media_type, media_subtype) =
            spa::param::format_utils::parse_format(pod).expect("parse format");
        assert_eq!(media_type, MediaType::Video);
        assert_eq!(media_subtype, MediaSubtype::Raw);
    }
}
