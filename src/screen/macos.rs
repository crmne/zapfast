//! macOS: ScreenCaptureKit.
//!
//! On macOS 14 and later the system's content-sharing picker asks for a display or a window, the
//! same picker other apps show, and macOS marks the menu bar while the capture runs. macOS 12.3
//! to 13 have no picker: the main display is shared once the person has allowed screen recording
//! for ZapFast, which macOS asks for the first time. Older versions have no ScreenCaptureKit at
//! all (it is weak-linked, see `build.rs`), and sharing says so.
//!
//! Frames arrive from an `SCStream` on a dispatch queue of their own as `32BGRA` pixel buffers,
//! already scaled to the call's budget by the system.

use std::sync::{Arc, Mutex, PoisonError};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, Message, define_class, msg_send};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCContentFilter, SCContentSharingPicker, SCContentSharingPickerConfiguration,
    SCContentSharingPickerMode, SCContentSharingPickerObserver, SCShareableContent, SCStream,
    SCStreamConfiguration, SCStreamDelegate, SCStreamOutput, SCStreamOutputType,
};

use super::{Order, PickError, Shared};

/// The largest picture asked of the system, either way round: the call's largest step. The
/// system scales on the GPU, so the copy each frame is never larger than what is sent.
const BUDGET: (usize, usize) = (1920, 1080);

/// The answer the picker or the display lookup sends back.
type Answer = tokio::sync::oneshot::Sender<Result<Selection, PickError>>;

/// What the person chose: the system's filter for it, and its size in pixels.
pub struct Selection {
    filter: Retained<SCContentFilter>,
    size: (usize, usize),
}

// A content filter is an immutable description of what to capture; ScreenCaptureKit hands it
// between its own queues, and so does ZapFast.
unsafe impl Send for Selection {}

impl std::fmt::Debug for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Selection")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

fn has_class(name: &std::ffi::CStr) -> bool {
    AnyClass::get(name).is_some()
}

fn describe(error: &NSError) -> String {
    error.localizedDescription().to_string()
}

/// Asks macOS what to share. Waits as long as the picker is open.
pub async fn pick() -> Result<Selection, PickError> {
    if !has_class(c"SCShareableContent") {
        return Err(PickError::Failed(
            "sharing the screen needs macOS 12.3 or later".to_owned(),
        ));
    }
    let (answer, answered) = tokio::sync::oneshot::channel();
    if has_class(c"SCContentSharingPicker") {
        // The picker is system interface, shown from the main thread.
        DispatchQueue::main().exec_async(move || present_picker(answer));
    } else {
        main_display(answer);
    }
    answered
        .await
        .unwrap_or_else(|_| Err(PickError::Failed("the picker went away".to_owned())))
}

/// What the picker's observer holds: where its one answer goes.
struct PickerState {
    answer: Mutex<Option<Answer>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the observer does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "ZapFastScreenPickerObserver"]
    #[ivars = PickerState]
    struct PickerObserver;

    unsafe impl NSObjectProtocol for PickerObserver {}

    unsafe impl SCContentSharingPickerObserver for PickerObserver {
        #[unsafe(method(contentSharingPicker:didCancelForStream:))]
        fn did_cancel(&self, picker: &SCContentSharingPicker, _stream: Option<&SCStream>) {
            self.answer(picker, Err(PickError::Cancelled));
        }

        #[unsafe(method(contentSharingPicker:didUpdateWithFilter:forStream:))]
        fn did_update(
            &self,
            picker: &SCContentSharingPicker,
            filter: &SCContentFilter,
            _stream: Option<&SCStream>,
        ) {
            // The filter knows its own size from macOS 14, which is where the picker is.
            let (rect, scale) = unsafe { (filter.contentRect(), filter.pointPixelScale()) };
            let scale = f64::from(scale).max(1.0);
            let size = (
                (rect.size.width * scale).round().max(2.0) as usize,
                (rect.size.height * scale).round().max(2.0) as usize,
            );
            self.answer(
                picker,
                Ok(Selection {
                    filter: filter.retain(),
                    size,
                }),
            );
        }

        #[unsafe(method(contentSharingPickerStartDidFailWithError:))]
        fn did_fail(&self, error: &NSError) {
            let picker = unsafe { SCContentSharingPicker::sharedPicker() };
            self.answer(&picker, Err(PickError::Failed(describe(error))));
        }
    }
);

impl PickerObserver {
    fn new(answer: Answer) -> Retained<Self> {
        let this = Self::alloc().set_ivars(PickerState {
            answer: Mutex::new(Some(answer)),
        });
        unsafe { msg_send![super(this), init] }
    }

    /// Sends the first answer and takes this observer off the picker. The picker is shared by
    /// the whole process, so it is put away only by the request that still owns it, and the
    /// ownership check and the deactivation happen under the same lock a new request takes the
    /// picker under: a request a later one replaced never deactivates the later one's picker.
    fn answer(&self, picker: &SCContentSharingPicker, answer: Result<Selection, PickError>) {
        self.reply(answer);
        unsafe { picker.removeObserver(ProtocolObject::from_ref(self)) };
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        if kept
            .as_ref()
            .is_some_and(|kept| std::ptr::eq(&*kept.0, self))
        {
            unsafe { picker.setActive(false) };
            // Released later on the main queue: this observer is the one running now, and the
            // last reference to it must not go while its own method is still on the stack.
            if let Some(owned) = kept.take() {
                drop(kept);
                DispatchQueue::main().exec_async(move || drop(owned));
            }
        }
    }

    /// Sends the first answer, if none was sent yet.
    fn reply(&self, answer: Result<Selection, PickError>) {
        let sender = self
            .ivars()
            .answer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(sender) = sender {
            let _ = sender.send(answer);
        }
    }
}

/// The observer of the picker that is open. The picker does not keep its observers alive, so it
/// is held here until it has answered.
struct Kept(Retained<PickerObserver>);

// Only ever stored and dropped; its methods run on the picker's own thread.
unsafe impl Send for Kept {}

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

/// Shows the system's picker for one display or one window. Runs on the main thread, as every
/// request does, so requests take the picker one after another. A request still open (from a
/// call that has since ended) is answered as cancelled and gives the picker up to this one.
fn present_picker(answer: Answer) {
    let observer = PickerObserver::new(answer);
    unsafe {
        let picker = SCContentSharingPicker::sharedPicker();
        let configuration = SCContentSharingPickerConfiguration::new();
        configuration.setAllowedPickerModes(
            SCContentSharingPickerMode::SingleDisplay | SCContentSharingPickerMode::SingleWindow,
        );
        picker.setDefaultConfiguration(&configuration);
        // The earlier request gives the picker up and the new one takes it under one lock, so no
        // answer of the earlier one can come between them.
        let earlier = {
            let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
            let earlier = kept.replace(Kept(observer.clone()));
            picker.addObserver(ProtocolObject::from_ref(&*observer));
            picker.setActive(true);
            earlier
        };
        if let Some(Kept(earlier)) = earlier {
            earlier.reply(Err(PickError::Cancelled));
            picker.removeObserver(ProtocolObject::from_ref(&*earlier));
            // Released on a later turn of the main queue, as an answered observer is: one of its
            // callbacks may still be running elsewhere right now.
            let earlier = Kept(earlier);
            DispatchQueue::main().exec_async(move || drop(earlier));
        }
        picker.present();
    }
}

/// Before macOS 14: the main display, the first one macOS lists. Asking for it is what makes
/// macOS ask the person to allow screen recording, the first time.
fn main_display(answer: Answer) {
    let answer = Mutex::new(Some(answer));
    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let Some(answer) = answer.lock().unwrap_or_else(PoisonError::into_inner).take() else {
                return;
            };
            let content = unsafe { content.as_ref() };
            let display = content.and_then(|content| unsafe { content.displays() }.firstObject());
            let picked = match display {
                Some(display) => {
                    let filter = unsafe {
                        SCContentFilter::initWithDisplay_excludingWindows(
                            SCContentFilter::alloc(),
                            &display,
                            &NSArray::new(),
                        )
                    };
                    // Points; a Retina display has twice as many pixels, and the system scales to
                    // the budget either way.
                    let (width, height) = unsafe { (display.width(), display.height()) };
                    Ok(Selection {
                        filter,
                        size: ((width.max(1) as usize) * 2, (height.max(1) as usize) * 2),
                    })
                }
                None => Err(PickError::Failed(match unsafe { error.as_ref() } {
                    Some(error) => describe(error),
                    None => "allow ZapFast to record the screen in System Settings, \
                             Privacy & Security, Screen Recording"
                        .to_owned(),
                })),
            };
            let _ = answer.send(picked);
        },
    );
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
}

/// What the stream's output holds: where its pictures go.
struct OutputState {
    shared: Arc<Shared>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the output does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "ZapFastScreenStreamOutput"]
    #[ivars = OutputState]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind == SCStreamOutputType::Screen {
                take_frame(sample, &self.ivars().shared);
            }
        }
    }

    unsafe impl SCStreamDelegate for StreamOutput {
        // The display went away, the window closed, or the person stopped it from macOS' own
        // controls.
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            log::info!("[CALL] the screen capture stopped: {}", describe(error));
            self.ivars().shared.end("the screen is not shared any more");
        }
    }
);

impl StreamOutput {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputState { shared });
        unsafe { msg_send![super(this), init] }
    }
}

/// Copies the picture a sample holds and offers it to the reader. A sample for a screen that did
/// not change carries no picture.
fn take_frame(sample: &CMSampleBuffer, shared: &Shared) {
    let Some(image) = (unsafe { sample.image_buffer() }) else {
        return;
    };
    if unsafe { CVPixelBufferLockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return;
    }
    let base = CVPixelBufferGetBaseAddress(&image);
    let (width, height) = (
        CVPixelBufferGetWidth(&image),
        CVPixelBufferGetHeight(&image),
    );
    let stride = CVPixelBufferGetBytesPerRow(&image);
    if !base.is_null() && height > 0 {
        let bytes = unsafe { std::slice::from_raw_parts(base.cast::<u8>(), stride * height) };
        shared.offer(width, height, stride, Order::Bgr, bytes);
    }
    unsafe { CVPixelBufferUnlockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly) };
}

/// A running capture: the stream, its output, and the queue the output runs on.
pub(super) struct Capture {
    stream: Option<Retained<SCStream>>,
    _output: Retained<StreamOutput>,
    _queue: DispatchRetained<DispatchQueue>,
}

impl Capture {
    /// Starts capturing `selection` into `shared`.
    pub(super) fn start(selection: Selection, shared: Arc<Shared>) -> Result<Self, String> {
        let (width, height) = crate::camera::fit_even(selection.size, BUDGET);
        let output = StreamOutput::new(Arc::clone(&shared));
        let queue = DispatchQueue::new("rocks.zapfast.screen", None);
        let stream = unsafe {
            let configuration = SCStreamConfiguration::new();
            configuration.setWidth(width);
            configuration.setHeight(height);
            configuration.setPixelFormat(kCVPixelFormatType_32BGRA);
            // At most 30 a second; the reader keeps what it sends.
            configuration.setMinimumFrameInterval(CMTime {
                value: 1,
                timescale: 30,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });
            configuration.setShowsCursor(true);
            configuration.setQueueDepth(3);
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &selection.filter,
                &configuration,
                Some(ProtocolObject::from_ref(&*output)),
            )
        };
        unsafe {
            stream.addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Screen,
                Some(&queue),
            )
        }
        .map_err(|error| format!("the screen capture could not listen: {}", describe(&error)))?;
        let failed = Arc::clone(&shared);
        let started = RcBlock::new(move |error: *mut NSError| {
            if let Some(error) = unsafe { error.as_ref() } {
                // Most often screen recording is not allowed for ZapFast.
                failed.end(format!(
                    "the screen capture could not start: {}",
                    describe(error)
                ));
            }
        });
        unsafe { stream.startCaptureWithCompletionHandler(Some(&started)) };
        Ok(Self {
            stream: Some(stream),
            _output: output,
            _queue: queue,
        })
    }

    /// Ends the capture, which takes macOS' indicator away.
    pub(super) fn stop(&mut self) {
        if let Some(stream) = self.stream.take() {
            unsafe { stream.stopCaptureWithCompletionHandler(None) };
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}
