//! Windows: the system's capture picker and Windows Graphics Capture.
//!
//! The picker (`GraphicsCapturePicker`) is the same one other Windows apps show for screen
//! sharing; it lists monitors and windows, and Windows draws a border around what is captured
//! while it is. Frames arrive as Direct3D 11 textures on a free-threaded frame pool, are copied to
//! a texture the CPU can read, and are handed to the reader as `B8G8R8A8` rows.

use std::sync::{Arc, Mutex, PoisonError};

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCapturePicker, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::Shell::IInitializeWithWindow;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::Interface;

use super::{Order, PickError, Shared};

/// The pixel format asked of the frame pool: four bytes a pixel, blue first.
const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
/// How many frames the pool holds: one being read, one being drawn.
const BUFFERS: i32 = 2;

/// What the person chose in the system's picker.
pub struct Selection {
    item: GraphicsCaptureItem,
}

impl std::fmt::Debug for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self
            .item
            .DisplayName()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        f.debug_struct("Selection")
            .field("chars", &name.chars().count())
            .finish_non_exhaustive()
    }
}

/// Asks Windows what to share, in its own picker over ZapFast's window. Waits as long as the
/// picker is open.
pub async fn pick() -> Result<Selection, PickError> {
    let (answer, answered) = tokio::sync::oneshot::channel();
    // The picker is a WinRT call that blocks until the person chooses, on a thread of its own
    // in the multithreaded apartment, so neither the runtime nor the window waits on it.
    std::thread::Builder::new()
        .name("zapfast-screen-pick".to_owned())
        .spawn(move || {
            let _ = answer.send(pick_blocking());
        })
        .map_err(|error| PickError::Failed(format!("the picker thread failed: {error}")))?;
    answered
        .await
        .unwrap_or_else(|_| Err(PickError::Failed("the picker went away".to_owned())))
}

fn failed(what: &str, error: &windows::core::Error) -> PickError {
    PickError::Failed(format!("{what}: {error}"))
}

fn pick_blocking() -> Result<Selection, PickError> {
    // An apartment this thread already has is fine; the picker only needs one.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        return Err(PickError::Failed(
            "this version of Windows cannot share the screen".to_owned(),
        ));
    }
    let window = unsafe { GetForegroundWindow() };
    let picker = GraphicsCapturePicker::new().map_err(|e| failed("the picker failed", &e))?;
    let shown = picker
        .cast::<IInitializeWithWindow>()
        .and_then(|init| unsafe { init.Initialize(window) });
    if let Err(error) = shown {
        // Nothing is ever captured that the person did not choose in the picker, so without it
        // there is no share.
        return Err(failed("the screen picker could not be shown", &error));
    }
    let picked = picker
        .PickSingleItemAsync()
        .and_then(|operation| operation.join());
    match picked {
        Ok(item) => Ok(Selection { item }),
        // Closing the picker without choosing answers with no item at all.
        Err(error) if error.code().is_ok() => Err(PickError::Cancelled),
        Err(error) => Err(failed("the screen could not be chosen", &error)),
    }
}

/// The Direct3D objects the frame handler copies with. A device context is used from one thread
/// at a time: the free-threaded pool calls its handler once per frame, and the lock keeps it so.
struct Reader {
    device: ID3D11Device,
    direct3d: IDirect3DDevice,
    context: ID3D11DeviceContext,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    pool_size: SizeInt32,
}

// The Direct3D 11 device and its WinRT wrapper are free-threaded, and the immediate context is
// only reached under the `Mutex` that holds this.
unsafe impl Send for Reader {}

/// A running capture: the session, its frame pool, and the handlers on them.
pub(super) struct Capture {
    session: Option<GraphicsCaptureSession>,
    pool: Option<Direct3D11CaptureFramePool>,
    item: GraphicsCaptureItem,
    closed_token: Option<i64>,
}

impl Capture {
    /// Starts capturing `selection` into `shared`.
    pub(super) fn start(selection: Selection, shared: Arc<Shared>) -> Result<Self, String> {
        let item = selection.item;
        let error = |what: &'static str| move |e: windows::core::Error| format!("{what}: {e}");
        let (device, context) = d3d_device().map_err(error("Direct3D could not start"))?;
        let direct3d: IDirect3DDevice = device
            .cast::<IDXGIDevice>()
            .and_then(|dxgi| unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) })
            .and_then(|inspectable| inspectable.cast())
            .map_err(error("Direct3D could not be shared with the capture"))?;
        let size = item.Size().map_err(error("the screen's size is unknown"))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&direct3d, FORMAT, BUFFERS, size)
            .map_err(error("the frame pool could not start"))?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(error("the capture could not start"))?;
        let reader = Mutex::new(Reader {
            device,
            direct3d,
            context,
            staging: None,
            pool_size: size,
        });
        let frames = Arc::clone(&shared);
        pool.FrameArrived(&TypedEventHandler::new(
            move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
                if let Some(pool) = pool.as_ref() {
                    let mut reader = reader.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Err(error) = take_frame(pool, &mut reader, &frames) {
                        log::debug!("[CALL] a screen frame was lost: {error}");
                    }
                }
                Ok(())
            },
        ))
        .map_err(error("the capture could not listen"))?;
        let ended = Arc::clone(&shared);
        // The window shared was closed, or the person stopped it from Windows' own controls.
        let closed_token = item
            .Closed(&TypedEventHandler::new(move |_, _| {
                ended.end("the screen is not shared any more");
                Ok(())
            }))
            .ok();
        session
            .StartCapture()
            .map_err(error("the capture could not start"))?;
        Ok(Self {
            session: Some(session),
            pool: Some(pool),
            item,
            closed_token,
        })
    }

    /// Ends the capture, which takes Windows' border away.
    pub(super) fn stop(&mut self) {
        if let Some(token) = self.closed_token.take() {
            let _ = self.item.RemoveClosed(token);
        }
        if let Some(session) = self.session.take() {
            let _ = session.Close();
        }
        if let Some(pool) = self.pool.take() {
            let _ = pool.Close();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A hardware Direct3D 11 device that can hand textures to WinRT.
fn d3d_device() -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    match (device, context) {
        (Some(device), Some(context)) => Ok((device, context)),
        _ => Err(windows::core::Error::empty()),
    }
}

/// Copies the newest frame off the GPU and offers it to the reader.
fn take_frame(
    pool: &Direct3D11CaptureFramePool,
    reader: &mut Reader,
    shared: &Shared,
) -> windows::core::Result<()> {
    let frame = pool.TryGetNextFrame()?;
    let content = frame.ContentSize()?;
    // A window that changed size: the pool follows, and the next frame has the new size.
    if content.Width != reader.pool_size.Width || content.Height != reader.pool_size.Height {
        pool.Recreate(&reader.direct3d, FORMAT, BUFFERS, content)?;
        reader.pool_size = content;
        return Ok(());
    }
    let texture: ID3D11Texture2D = unsafe {
        frame
            .Surface()?
            .cast::<IDirect3DDxgiInterfaceAccess>()?
            .GetInterface()?
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    let staging = match &reader.staging {
        Some((staging, width, height)) if (*width, *height) == (desc.Width, desc.Height) => {
            staging.clone()
        }
        _ => {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                ..desc
            };
            let mut made = None;
            unsafe {
                reader
                    .device
                    .CreateTexture2D(&staging_desc, None, Some(&mut made))?;
            }
            let made = made.ok_or_else(windows::core::Error::empty)?;
            reader.staging = Some((made.clone(), desc.Width, desc.Height));
            made
        }
    };
    unsafe { reader.context.CopyResource(&staging, &texture) };
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        reader
            .context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
    }
    // Only the content's part of the texture is the picture; the rest is the pool's padding.
    let width = (content.Width.max(0) as u32).min(desc.Width) as usize;
    let height = (content.Height.max(0) as u32).min(desc.Height) as usize;
    let stride = mapped.RowPitch as usize;
    if !mapped.pData.is_null() && height > 0 {
        let bytes = unsafe {
            std::slice::from_raw_parts(mapped.pData.cast::<u8>(), stride * desc.Height as usize)
        };
        shared.offer(width, height, stride, Order::Bgr, bytes);
    }
    unsafe { reader.context.Unmap(&staging, 0) };
    Ok(())
}
