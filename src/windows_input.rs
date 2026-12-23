//! Restore Windows input that egui-winit cannot infer from winit events.

use egui::{Event, Key, RawInput};
#[cfg(windows)]
use egui::{Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, TouchPhase, Vec2};
#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
#[cfg(windows)]
use std::collections::{HashMap, HashSet};
#[cfg(windows)]
use std::panic::AssertUnwindSafe;
#[cfg(windows)]
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
#[cfg(windows)]
use windows_sys::Win32::UI::Controls::{POINTER_TYPE_INFO, POINTER_TYPE_INFO_0};
#[cfg(windows)]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW, ToUnicodeEx, VK_CONTROL, VK_LCONTROL,
    VK_LMENU, VK_MENU,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Input::Pointer::{
    POINTER_FLAG_INCONTACT, POINTER_FLAG_UP, POINTER_TOUCH_INFO,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Input::{
    GetCurrentInputMessageSource, IMDT_MOUSE, IMDT_TOUCHPAD, INPUT_MESSAGE_SOURCE,
};
#[cfg(windows)]
use windows_sys::Win32::UI::InteractionContext::{
    CreateInteractionContext, DestroyInteractionContext, HINTERACTIONCONTEXT,
    INTERACTION_CONFIGURATION_FLAG_MANIPULATION,
    INTERACTION_CONFIGURATION_FLAG_MANIPULATION_RAILS_X,
    INTERACTION_CONFIGURATION_FLAG_MANIPULATION_RAILS_Y,
    INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_INERTIA,
    INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X,
    INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_Y, INTERACTION_CONTEXT_CONFIGURATION,
    INTERACTION_CONTEXT_OUTPUT, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS,
    INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS, INTERACTION_FLAG_CANCEL, INTERACTION_FLAG_END,
    INTERACTION_FLAG_INERTIA, INTERACTION_ID_MANIPULATION, ProcessInertiaInteractionContext,
    RegisterOutputCallbackInteractionContext, SetInteractionConfigurationInteractionContext,
    SetPropertyInteractionContext, StopInteractionContext,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SUBCLASSPROC, SetWindowSubclass,
};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    KillTimer, SetTimer, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL,
    WM_POINTERDOWN, WM_POINTERUP, WM_POINTERUPDATE, WM_TIMER,
};
#[cfg(windows)]
use windows_sys::core::BOOL;

#[cfg(windows)]
#[derive(Default)]
struct TouchpadThreadRegistration {
    registered: bool,
}

#[cfg(windows)]
#[derive(Default)]
pub(super) struct ScrollState {
    direct_line_scroll: bool,
    direct_line_scroll_open: bool,
    last_wheel_event: Option<f64>,
    modifiers: Modifiers,
    registered_window: Option<usize>,
    native_touchpad_registered: bool,
    native_touchpad_seen: bool,
    native_touchpad_pointer_ids: HashSet<u64>,
    native_touchpad_positions: HashMap<u64, Pos2>,
    native_touchpad_scroll_active: bool,
    pending_touchpad_scroll_ends: Vec<Event>,
    native: Box<NativeInteractionState>,
    native_touchpad_thread: TouchpadThreadRegistration,
}

#[cfg(windows)]
struct NativeInteractionState {
    hwnd: HWND,
    context: HINTERACTIONCONTEXT,
    frame_touchpad_history: Option<GetPointerFrameTouchpadInfoHistory>,
    process_pointer_frames: Option<ProcessPointerFramesInteractionContext2>,
    report_inertia: Option<ReportWindowContentInertia>,
    subclass_installed: bool,
    interaction_context_ready: bool,
    native_touchpad_seen: bool,
    touchpad_contact_count: Option<usize>,
    output: Arc<Mutex<NativeOutputState>>,
}

#[cfg(windows)]
struct NativeOutputState {
    hwnd: HWND,
    report_inertia: Option<ReportWindowContentInertia>,
    trackpad_active: bool,
    momentum_active: bool,
    inertia_timer: usize,
    inertia_timer_failed: bool,
    cancelled_momentum_end: bool,
    pixels_per_point: f32,
    modifiers: Modifiers,
    events: Vec<Event>,
    repaint_context: Option<egui::Context>,
}

#[cfg(windows)]
impl Default for NativeOutputState {
    fn default() -> Self {
        Self {
            hwnd: std::ptr::null_mut(),
            report_inertia: None,
            trackpad_active: false,
            momentum_active: false,
            inertia_timer: 0,
            inertia_timer_failed: false,
            cancelled_momentum_end: false,
            pixels_per_point: 1.0,
            modifiers: Modifiers::NONE,
            events: Vec::new(),
            repaint_context: None,
        }
    }
}

#[cfg(windows)]
impl Default for NativeInteractionState {
    fn default() -> Self {
        Self {
            hwnd: std::ptr::null_mut(),
            context: std::ptr::null_mut(),
            frame_touchpad_history: None,
            process_pointer_frames: None,
            report_inertia: None,
            subclass_installed: false,
            interaction_context_ready: false,
            native_touchpad_seen: false,
            touchpad_contact_count: None,
            output: Arc::new(Mutex::new(NativeOutputState::default())),
        }
    }
}

#[cfg(windows)]
impl Drop for TouchpadThreadRegistration {
    fn drop(&mut self) {
        if self.registered
            && let Some(register) = touchpad_thread_registration()
        {
            unsafe {
                let _ = register(0);
            }
        }
    }
}

#[cfg(windows)]
type RegisterTouchpadCapableWindow = unsafe extern "system" fn(HWND, i32) -> i32;
#[cfg(windows)]
type RegisterTouchpadCapableThread = unsafe extern "system" fn(i32) -> i32;
#[cfg(windows)]
type GetPointerType = unsafe extern "system" fn(u32, *mut i32) -> i32;
#[cfg(windows)]
type GetPointerFrameTouchpadInfo =
    unsafe extern "system" fn(u32, *mut u32, *mut POINTER_TOUCH_INFO) -> BOOL;
#[cfg(windows)]
type GetPointerFrameTouchpadInfoHistory =
    unsafe extern "system" fn(u32, *mut u32, *mut u32, *mut POINTER_TOUCH_INFO) -> BOOL;
#[cfg(windows)]
type ProcessPointerFramesInteractionContext2 =
    unsafe extern "system" fn(HINTERACTIONCONTEXT, u32, u32, *const POINTER_TYPE_INFO) -> i32;
#[cfg(windows)]
type ReportWindowContentInertia = unsafe extern "system" fn(HWND, BOOL) -> BOOL;

#[cfg(windows)]
const USER32_DLL: [u16; 11] = [
    b'u' as u16,
    b's' as u16,
    b'e' as u16,
    b'r' as u16,
    b'3' as u16,
    b'2' as u16,
    b'.' as u16,
    b'd' as u16,
    b'l' as u16,
    b'l' as u16,
    0,
];
#[cfg(windows)]
const PT_TOUCHPAD: i32 = 5;
#[cfg(windows)]
const NINPUT_DLL: [u16; 11] = [
    b'n' as u16,
    b'i' as u16,
    b'n' as u16,
    b'p' as u16,
    b'u' as u16,
    b't' as u16,
    b'.' as u16,
    b'd' as u16,
    b'l' as u16,
    b'l' as u16,
    0,
];
#[cfg(windows)]
const TOUCHPAD_SUBCLASS_ID: usize = 0x5a_46_53;
#[cfg(windows)]
const TOUCHPAD_INERTIA_TIMER_ID: usize = 0x5a_46_54;
#[cfg(windows)]
const WM_STOPINERTIA: u32 = 0x023b;
#[cfg(windows)]
const WM_ENDINERTIA: u32 = 0x023c;

/// Opt the native window into Windows Precision Touchpad input and feed the
/// original WM_POINTER history to Windows Interaction Context.
#[cfg(windows)]
pub(super) fn register_touchpad(window: &impl HasWindowHandle, state: &mut ScrollState) {
    let Ok(window_handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(window_handle) = window_handle.as_raw() else {
        return;
    };
    let hwnd = window_handle.hwnd.get() as HWND;
    let key = hwnd as usize;
    if state.registered_window == Some(key) {
        return;
    }
    state.native.shutdown();
    state.registered_window = Some(key);
    state.native_touchpad_registered = false;
    state.native_touchpad_seen = false;
    state.native_touchpad_pointer_ids.clear();
    state.native_touchpad_positions.clear();
    state.native_touchpad_scroll_active = false;
    state.pending_touchpad_scroll_ends.clear();
    state.direct_line_scroll = false;
    state.direct_line_scroll_open = false;
    state.last_wheel_event = None;

    let Some(register) = touchpad_registration() else {
        state.native_touchpad_registered = false;
        log::info!("Windows Precision Touchpad input is unavailable; using wheel input");
        return;
    };
    state.native_touchpad_registered = unsafe { register(hwnd, 1) } != 0;
    if state.native_touchpad_registered {
        log::info!("registered the ZapFast window for Windows Precision Touchpad input");
        if !state.native_touchpad_thread.registered {
            // GetCurrentInputMessageSource identifies touchpad-generated
            // mouse messages only while the whole UI thread is registered.
            if let Some(register_thread) = touchpad_thread_registration() {
                state.native_touchpad_thread.registered = unsafe { register_thread(1) } != 0;
            }
            if !state.native_touchpad_thread.registered {
                log::info!(
                    "Windows touchpad source identification is unavailable; passing pointer-button compatibility events through"
                );
            }
        }
        if state.native.initialize(hwnd) {
            log::info!("enabled Windows Interaction Context for native touchpad scrolling");
        } else {
            log::info!("Windows Interaction Context is unavailable; using direct touchpad deltas");
        }
    } else {
        log::info!("Windows declined Precision Touchpad input; using wheel input");
    }
}

#[cfg(windows)]
impl NativeInteractionState {
    fn output(&self) -> MutexGuard<'_, NativeOutputState> {
        self.output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn with_output<R>(&self, update: impl FnOnce(&mut NativeOutputState) -> R) -> R {
        let mut output = self.output();
        update(&mut output)
    }

    fn set_ui_context(&self, context: &egui::Context, pixels_per_point: f32, modifiers: Modifiers) {
        self.with_output(|output| {
            output.repaint_context = Some(context.clone());
            output.pixels_per_point = pixels_per_point.max(0.01);
            output.modifiers = modifiers;
        });
    }

    fn set_trackpad_active(&self, active: bool) {
        self.with_output(|output| {
            output.trackpad_active = active;
            if active {
                output.inertia_timer_failed = false;
            }
        });
    }

    fn take_output_events(&self) -> (Vec<Event>, bool) {
        self.with_output(|output| {
            (
                std::mem::take(&mut output.events),
                std::mem::take(&mut output.cancelled_momentum_end),
            )
        })
    }

    fn initialize(&mut self, hwnd: HWND) -> bool {
        self.hwnd = hwnd;
        if !self.subclass_installed {
            let subclass: SUBCLASSPROC = Some(touchpad_window_subclass);
            let installed = unsafe {
                SetWindowSubclass(
                    hwnd,
                    subclass,
                    TOUCHPAD_SUBCLASS_ID,
                    (self as *mut Self) as usize,
                ) != 0
            };
            if !installed {
                self.hwnd = std::ptr::null_mut();
                return false;
            }
            self.subclass_installed = true;
        }

        let Some(frame_touchpad_history) = frame_touchpad_history_lookup() else {
            return false;
        };
        let Some(process_pointer_frames) = process_pointer_frames_lookup() else {
            return false;
        };
        let Some(report_inertia) = report_inertia_lookup() else {
            return false;
        };

        let mut context = std::ptr::null_mut();
        if unsafe { CreateInteractionContext(&mut context) } < 0 || context.is_null() {
            return false;
        }
        self.context = context;
        self.frame_touchpad_history = Some(frame_touchpad_history);
        self.process_pointer_frames = Some(process_pointer_frames);
        self.report_inertia = Some(report_inertia);
        self.with_output(|output| {
            output.hwnd = hwnd;
            output.report_inertia = Some(report_inertia);
        });

        let configuration = INTERACTION_CONTEXT_CONFIGURATION {
            interactionId: INTERACTION_ID_MANIPULATION,
            enable: INTERACTION_CONFIGURATION_FLAG_MANIPULATION
                | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X
                | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_Y
                | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_INERTIA
                | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_RAILS_X
                | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_RAILS_Y,
        };
        let configured = unsafe {
            SetInteractionConfigurationInteractionContext(context, 1, &configuration) >= 0
                && SetPropertyInteractionContext(
                    context,
                    INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS,
                    1, // screen units, converted to egui points below
                ) >= 0
                && SetPropertyInteractionContext(
                    context,
                    INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS,
                    0,
                ) >= 0
                && RegisterOutputCallbackInteractionContext(
                    context,
                    Some(interaction_output_callback),
                    Arc::as_ptr(&self.output).cast(),
                ) >= 0
        };
        if !configured {
            self.discard_interaction_context();
            return false;
        }
        self.interaction_context_ready = true;
        true
    }

    fn discard_interaction_context(&mut self) {
        self.with_output(|output| {
            output.stop_inertia_reporting();
            *output = NativeOutputState::default();
        });
        if !self.context.is_null() {
            unsafe {
                let _ = DestroyInteractionContext(self.context);
            }
        }
        self.context = std::ptr::null_mut();
        self.frame_touchpad_history = None;
        self.process_pointer_frames = None;
        self.report_inertia = None;
        self.native_touchpad_seen = false;
        self.touchpad_contact_count = None;
        self.interaction_context_ready = false;
    }

    fn process_pointer_message(&mut self, message: u32, wparam: WPARAM) {
        let pointer_id = (wparam as u32) & 0xffff;
        if !is_touchpad_pointer(u64::from(pointer_id)) {
            return;
        }
        self.native_touchpad_seen = true;
        self.touchpad_contact_count = current_touchpad_contact_count(pointer_id);
        if message == WM_POINTERDOWN {
            self.cancel_momentum();
        }
        if !self.interaction_context_ready {
            return;
        }

        let Some(get_history) = self.frame_touchpad_history else {
            return;
        };
        let Some(process_frames) = self.process_pointer_frames else {
            return;
        };

        let mut frame_count = 0;
        let mut pointer_count = 0;
        if unsafe {
            get_history(
                pointer_id,
                &mut frame_count,
                &mut pointer_count,
                std::ptr::null_mut(),
            )
        } == 0
            || frame_count == 0
            || pointer_count == 0
        {
            return;
        }

        let Some(info_count) = (frame_count as usize).checked_mul(pointer_count as usize) else {
            return;
        };
        let mut touch_infos = vec![POINTER_TOUCH_INFO::default(); info_count];
        let mut actual_frame_count = frame_count;
        let mut actual_pointer_count = pointer_count;
        if unsafe {
            get_history(
                pointer_id,
                &mut actual_frame_count,
                &mut actual_pointer_count,
                touch_infos.as_mut_ptr(),
            )
        } == 0
        {
            return;
        }
        let Some(actual_info_count) =
            (actual_frame_count as usize).checked_mul(actual_pointer_count as usize)
        else {
            return;
        };
        if actual_info_count != touch_infos.len() {
            return;
        }
        let pointer_infos = touch_infos
            .into_iter()
            .map(|touch_info| POINTER_TYPE_INFO {
                r#type: touch_info.pointerInfo.pointerType,
                Anonymous: POINTER_TYPE_INFO_0 {
                    touchInfo: touch_info,
                },
            })
            .collect::<Vec<_>>();
        let result = unsafe {
            process_frames(
                self.context,
                actual_frame_count,
                actual_pointer_count,
                pointer_infos.as_ptr(),
            )
        };
        if result < 0 {
            log::debug!("Windows Interaction Context rejected a pointer frame: {result:#x}");
        }
    }

    fn handle_window_message(&mut self, message: u32, wparam: WPARAM) {
        match message {
            WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => {
                self.process_pointer_message(message, wparam);
            }
            WM_TIMER
                if self.with_output(|output| {
                    output.inertia_timer != 0 && wparam == output.inertia_timer
                }) =>
            {
                if !self.context.is_null() {
                    let _ = unsafe { ProcessInertiaInteractionContext(self.context) };
                }
            }
            WM_STOPINERTIA | WM_ENDINERTIA => {
                if !self.context.is_null() {
                    let _ = unsafe { StopInteractionContext(self.context) };
                }
                self.with_output(|output| {
                    if output.momentum_active {
                        push_momentum_scroll(
                            &mut output.events,
                            Vec2::ZERO,
                            TouchPhase::End,
                            output.modifiers,
                        );
                        output.momentum_active = false;
                    }
                    output.stop_inertia_reporting();
                    output.request_repaint();
                });
            }
            _ => {}
        }
    }

    fn cancel_momentum(&mut self) {
        let has_pending_momentum = self.with_output(|output| {
            output.momentum_active
                || output.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::MouseWheel {
                            source: MouseWheelSource::Momentum,
                            ..
                        }
                    )
                })
        });
        if !has_pending_momentum {
            return;
        }
        if !self.context.is_null() {
            let _ = unsafe { StopInteractionContext(self.context) };
        }
        self.with_output(|output| {
            output.stop_inertia_reporting();
            cancel_queued_momentum(output);
            output.request_repaint();
        });
    }

    fn shutdown(&mut self) {
        self.with_output(NativeOutputState::stop_inertia_reporting);
        if self.subclass_installed && !self.hwnd.is_null() {
            unsafe {
                let _ = RemoveWindowSubclass(
                    self.hwnd,
                    Some(touchpad_window_subclass),
                    TOUCHPAD_SUBCLASS_ID,
                );
            }
        }
        self.subclass_installed = false;
        self.interaction_context_ready = false;
        if !self.context.is_null() {
            unsafe {
                let _ = DestroyInteractionContext(self.context);
            }
        }
        self.context = std::ptr::null_mut();
        self.hwnd = std::ptr::null_mut();
        self.frame_touchpad_history = None;
        self.process_pointer_frames = None;
        self.report_inertia = None;
        self.native_touchpad_seen = false;
        self.touchpad_contact_count = None;
        self.with_output(|output| *output = NativeOutputState::default());
    }
}

#[cfg(windows)]
impl NativeOutputState {
    fn on_interaction_output(&mut self, output: &INTERACTION_CONTEXT_OUTPUT) {
        if output.interactionId != INTERACTION_ID_MANIPULATION {
            return;
        }
        let flags = output.interactionFlags;
        if flags & INTERACTION_FLAG_CANCEL != 0 {
            if self.momentum_active {
                push_momentum_scroll(
                    &mut self.events,
                    Vec2::ZERO,
                    TouchPhase::Cancel,
                    self.modifiers,
                );
            } else if self.trackpad_active {
                push_trackpad_scroll(
                    &mut self.events,
                    Vec2::ZERO,
                    TouchPhase::Cancel,
                    self.modifiers,
                );
            }
            self.trackpad_active = false;
            self.momentum_active = false;
            self.stop_inertia_reporting();
            self.request_repaint();
            return;
        }

        if flags & INTERACTION_FLAG_INERTIA != 0 && !self.inertia_timer_failed {
            // Keep live finger motion on the direct pointer path. Give egui a
            // separate Momentum phase once the Windows recognizer takes over.
            if !self.momentum_active {
                if self.trackpad_active {
                    push_trackpad_scroll(
                        &mut self.events,
                        Vec2::ZERO,
                        TouchPhase::End,
                        self.modifiers,
                    );
                    self.trackpad_active = false;
                }
                push_momentum_scroll(
                    &mut self.events,
                    Vec2::ZERO,
                    TouchPhase::Start,
                    self.modifiers,
                );
                self.momentum_active = true;
            }

            let manipulation = unsafe { output.arguments.manipulation };
            let points_per_pixel = 1.0 / self.pixels_per_point.max(0.01);
            let delta = Vec2::new(
                manipulation.delta.translationX,
                manipulation.delta.translationY,
            ) * points_per_pixel;
            if delta.is_finite() && delta != Vec2::ZERO {
                push_momentum_scroll(&mut self.events, delta, TouchPhase::Move, self.modifiers);
            }
        }

        if flags & INTERACTION_FLAG_END != 0
            || (self.inertia_timer != 0 && flags & INTERACTION_FLAG_INERTIA == 0)
        {
            if self.momentum_active {
                push_momentum_scroll(
                    &mut self.events,
                    Vec2::ZERO,
                    TouchPhase::End,
                    self.modifiers,
                );
                self.momentum_active = false;
            } else if self.trackpad_active {
                push_trackpad_scroll(
                    &mut self.events,
                    Vec2::ZERO,
                    TouchPhase::End,
                    self.modifiers,
                );
                self.trackpad_active = false;
            }
            self.stop_inertia_reporting();
        }

        // A terminal END can include one final inertia sample. Do not restart the timer after stopping it above.
        if flags & INTERACTION_FLAG_INERTIA != 0
            && flags & INTERACTION_FLAG_END == 0
            && self.inertia_timer == 0
            && !self.inertia_timer_failed
        {
            let timer = unsafe { SetTimer(self.hwnd, TOUCHPAD_INERTIA_TIMER_ID, 15, None) };
            self.on_inertia_timer_started(timer);
        }
        self.request_repaint();
    }

    fn on_inertia_timer_started(&mut self, timer: usize) {
        if timer == 0 {
            self.inertia_timer_failed = true;
            if self.momentum_active {
                push_momentum_scroll(
                    &mut self.events,
                    Vec2::ZERO,
                    TouchPhase::End,
                    self.modifiers,
                );
                self.momentum_active = false;
            }
            return;
        }

        self.inertia_timer = timer;
        self.inertia_timer_failed = false;
        if let Some(report_inertia) = self.report_inertia {
            let _ = unsafe { report_inertia(self.hwnd, 1) };
        }
    }

    fn request_repaint(&self) {
        if let Some(context) = &self.repaint_context {
            context.request_repaint();
        }
    }

    fn stop_inertia_reporting(&mut self) {
        if self.inertia_timer == 0 {
            self.inertia_timer_failed = false;
            return;
        }
        unsafe {
            let _ = KillTimer(self.hwnd, self.inertia_timer);
            if let Some(report_inertia) = self.report_inertia {
                let _ = report_inertia(self.hwnd, 0);
            }
        }
        self.inertia_timer = 0;
        self.inertia_timer_failed = false;
    }
}

#[cfg(windows)]
impl Drop for NativeInteractionState {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(windows)]
unsafe extern "system" fn touchpad_window_subclass(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    reference_data: usize,
) -> LRESULT {
    if matches!(message, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) && reference_data != 0 {
        let native = unsafe { &*(reference_data as *const NativeInteractionState) };
        if should_suppress_touchpad_primary_press(
            message,
            current_input_device_type(),
            native.touchpad_contact_count,
        ) {
            return 0;
        }
    }
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
        if reference_data != 0 {
            let native = unsafe { &mut *(reference_data as *mut NativeInteractionState) };
            if should_cancel_native_momentum(message, current_input_device_type()) {
                native.cancel_momentum();
            }
            native.handle_window_message(message, wparam);
        }
    }));
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

#[cfg(windows)]
fn current_input_device_type() -> Option<i32> {
    let mut source = INPUT_MESSAGE_SOURCE::default();
    (unsafe { GetCurrentInputMessageSource(&mut source) } != 0).then_some(source.deviceType)
}

#[cfg(windows)]
fn should_cancel_native_momentum(message: u32, device_type: Option<i32>) -> bool {
    matches!(message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) && device_type == Some(IMDT_MOUSE)
}

#[cfg(windows)]
fn active_touchpad_contact_count(touchpad_infos: &[POINTER_TOUCH_INFO]) -> usize {
    touchpad_infos
        .iter()
        .filter(|touch_info| {
            let flags = touch_info.pointerInfo.pointerFlags;
            flags & POINTER_FLAG_INCONTACT != 0 && flags & POINTER_FLAG_UP == 0
        })
        .count()
}

#[cfg(windows)]
fn current_touchpad_contact_count(pointer_id: u32) -> Option<usize> {
    let get_frame = frame_touchpad_info_lookup()?;
    let mut pointer_count = 0;
    if unsafe { get_frame(pointer_id, &mut pointer_count, std::ptr::null_mut()) } == 0 {
        return None;
    }
    if pointer_count == 0 {
        return Some(0);
    }

    let mut touchpad_infos = vec![POINTER_TOUCH_INFO::default(); pointer_count as usize];
    let mut actual_pointer_count = pointer_count;
    if unsafe {
        get_frame(
            pointer_id,
            &mut actual_pointer_count,
            touchpad_infos.as_mut_ptr(),
        )
    } == 0
        || actual_pointer_count as usize != touchpad_infos.len()
    {
        return None;
    }

    Some(active_touchpad_contact_count(&touchpad_infos))
}

#[cfg(windows)]
fn should_suppress_touchpad_primary_press(
    message: u32,
    device_type: Option<i32>,
    touchpad_contact_count: Option<usize>,
) -> bool {
    matches!(message, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK)
        && device_type == Some(IMDT_TOUCHPAD)
        && touchpad_contact_count.is_some_and(|count| count >= 2)
}

#[cfg(windows)]
unsafe extern "system" fn interaction_output_callback(
    client_data: *const std::ffi::c_void,
    output: *const INTERACTION_CONTEXT_OUTPUT,
) {
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
        if client_data.is_null() || output.is_null() {
            return;
        }
        // Interaction Context calls this synchronously from inside the
        // subclass while it is already mutably borrowing NativeInteractionState.
        // The callback owns a separate mutex-backed output queue so it never
        // creates a second mutable reference to that state.
        let output_state = unsafe { &*(client_data as *const Mutex<NativeOutputState>) };
        let mut output_state = output_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        output_state.on_interaction_output(unsafe { &*output });
    }));
}

#[cfg(windows)]
fn frame_touchpad_history_lookup() -> Option<GetPointerFrameTouchpadInfoHistory> {
    static GET_HISTORY: OnceLock<Option<GetPointerFrameTouchpadInfoHistory>> = OnceLock::new();
    *GET_HISTORY.get_or_init(|| {
        let module = unsafe { GetModuleHandleW(USER32_DLL.as_ptr()) };
        if module.is_null() {
            return None;
        }
        // GetPointerFrameTouchpadInfoHistory is exported by user32 ordinal 2694.
        let address = unsafe { GetProcAddress(module, 2694usize as *const u8) }?;
        Some(unsafe {
            std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                GetPointerFrameTouchpadInfoHistory,
            >(address)
        })
    })
}

#[cfg(windows)]
fn frame_touchpad_info_lookup() -> Option<GetPointerFrameTouchpadInfo> {
    static GET_FRAME: OnceLock<Option<GetPointerFrameTouchpadInfo>> = OnceLock::new();
    *GET_FRAME.get_or_init(|| {
        let module = unsafe { GetModuleHandleW(USER32_DLL.as_ptr()) };
        if module.is_null() {
            return None;
        }
        // GetPointerFrameTouchpadInfo is exported by user32 ordinal 2693.
        let address = unsafe { GetProcAddress(module, 2693usize as *const u8) }?;
        Some(unsafe {
            std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                GetPointerFrameTouchpadInfo,
            >(address)
        })
    })
}

#[cfg(windows)]
fn process_pointer_frames_lookup() -> Option<ProcessPointerFramesInteractionContext2> {
    static PROCESS: OnceLock<Option<ProcessPointerFramesInteractionContext2>> = OnceLock::new();
    *PROCESS.get_or_init(|| {
        let module = unsafe { GetModuleHandleW(NINPUT_DLL.as_ptr()) };
        if module.is_null() {
            return None;
        }
        // Windows exports this Precision Touchpad entry point by ordinal 2507.
        let address = unsafe { GetProcAddress(module, 2507usize as *const u8) }?;
        Some(unsafe {
            std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                ProcessPointerFramesInteractionContext2,
            >(address)
        })
    })
}

#[cfg(windows)]
fn report_inertia_lookup() -> Option<ReportWindowContentInertia> {
    static REPORT: OnceLock<Option<ReportWindowContentInertia>> = OnceLock::new();
    *REPORT.get_or_init(|| {
        let module = unsafe { GetModuleHandleW(USER32_DLL.as_ptr()) };
        if module.is_null() {
            return None;
        }
        let address = unsafe { GetProcAddress(module, b"ReportWindowContentInertia\0".as_ptr()) }?;
        Some(unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, ReportWindowContentInertia>(
                address,
            )
        })
    })
}

#[cfg(windows)]
fn touchpad_registration() -> Option<RegisterTouchpadCapableWindow> {
    static REGISTER: OnceLock<Option<RegisterTouchpadCapableWindow>> = OnceLock::new();
    *REGISTER.get_or_init(|| {
        // This API is not present in all Windows SDKs. Resolve its documented
        // name at runtime so older Windows builds retain the wheel fallback.
        let module = unsafe { GetModuleHandleW(USER32_DLL.as_ptr()) };
        if module.is_null() {
            return None;
        }
        let address = unsafe { GetProcAddress(module, b"RegisterTouchpadCapableWindow\0".as_ptr()) }?;
        // GetProcAddress returns an untyped function pointer. The signature
        // matches Microsoft's documented BOOL(HWND, BOOL) declaration.
        Some(unsafe {
            std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                RegisterTouchpadCapableWindow,
            >(address)
        })
    })
}

#[cfg(windows)]
fn touchpad_thread_registration() -> Option<RegisterTouchpadCapableThread> {
    static REGISTER: OnceLock<Option<RegisterTouchpadCapableThread>> = OnceLock::new();
    *REGISTER.get_or_init(|| {
        let module = unsafe { GetModuleHandleW(USER32_DLL.as_ptr()) };
        if module.is_null() {
            return None;
        }
        // This user32 entry point is exported by ordinal 2688.
        let address = unsafe { GetProcAddress(module, 2688usize as *const u8) }?;
        Some(unsafe {
            std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                RegisterTouchpadCapableThread,
            >(address)
        })
    })
}

#[cfg(windows)]
fn pointer_type_lookup() -> Option<GetPointerType> {
    static GET_POINTER_TYPE: OnceLock<Option<GetPointerType>> = OnceLock::new();
    *GET_POINTER_TYPE.get_or_init(|| {
        let module = unsafe { GetModuleHandleW(USER32_DLL.as_ptr()) };
        if module.is_null() {
            return None;
        }
        let address = unsafe { GetProcAddress(module, b"GetPointerType\0".as_ptr()) }?;
        Some(unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, GetPointerType>(address)
        })
    })
}

#[cfg(windows)]
fn is_touchpad_pointer(pointer_id: u64) -> bool {
    let Some(get_pointer_type) = pointer_type_lookup() else {
        return false;
    };
    let Ok(pointer_id) = u32::try_from(pointer_id) else {
        return false;
    };
    let mut pointer_type = 0;
    unsafe { get_pointer_type(pointer_id, &mut pointer_type) != 0 && pointer_type == PT_TOUCHPAD }
}

#[cfg(windows)]
pub(super) fn restore_at(
    input: &mut RawInput,
    scroll_state: &mut ScrollState,
    line_scroll_speed: f32,
    context: &egui::Context,
) {
    restore_at_if(input, layout_types_at);
    let pending_ends = std::mem::take(&mut scroll_state.pending_touchpad_scroll_ends);
    scroll_state
        .native
        .set_ui_context(context, context.pixels_per_point(), scroll_state.modifiers);
    scroll_state.native_touchpad_seen |= scroll_state.native.native_touchpad_seen;
    if scroll_state.native_touchpad_registered {
        route_touchpad_scroll(input, scroll_state);
    }
    if !scroll_state.native_touchpad_seen {
        normalize_windows_line_scroll(input, scroll_state, line_scroll_speed);
    } else if !scroll_state.native_touchpad_registered {
        for event in &input.events {
            update_modifiers(event, scroll_state);
        }
    }
    if !pending_ends.is_empty() {
        let had_trackpad_end = pending_ends.iter().any(is_trackpad_terminal);
        let pending_end_count = pending_ends.len();
        let has_trackpad_start = input.events.iter().any(is_trackpad_start);
        let _ = input.events.splice(0..0, pending_ends);
        if had_trackpad_end && scroll_state.native_touchpad_scroll_active && !has_trackpad_start {
            input.events.insert(
                pending_end_count,
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Trackpad,
                    modifiers: scroll_state.modifiers,
                },
            );
        }
    }
    scroll_state
        .native
        .set_ui_context(context, context.pixels_per_point(), scroll_state.modifiers);
    if !scroll_state.pending_touchpad_scroll_ends.is_empty() {
        context.request_repaint();
    }
}

#[cfg(windows)]
fn update_modifiers(event: &Event, state: &mut ScrollState) {
    match event {
        Event::ModifiersChanged(modifiers)
        | Event::Key { modifiers, .. }
        | Event::PointerButton { modifiers, .. }
        | Event::MouseWheel { modifiers, .. } => state.modifiers = *modifiers,
        Event::WindowFocused(false) => state.modifiers = Modifiers::NONE,
        _ => {}
    }
}

#[cfg(windows)]
fn route_touchpad_scroll(input: &mut RawInput, state: &mut ScrollState) {
    route_touchpad_scroll_with(input, state, is_touchpad_pointer);
}

#[cfg(windows)]
fn route_touchpad_scroll_with(
    input: &mut RawInput,
    state: &mut ScrollState,
    mut is_touchpad_pointer: impl FnMut(u64) -> bool,
) {
    let mut initial_positions = state.native_touchpad_positions.clone();
    let mut frame_positions = state.native_touchpad_positions.clone();
    let mut cancelled = false;
    let mut touchpad_start_modifiers = None;
    let mut touchpad_move_modifiers = None;
    let mut events = Vec::with_capacity(input.events.len() + 4);
    let mut touchpad_events = Vec::with_capacity(input.events.len() + 4);

    for event in input.events.drain(..) {
        update_modifiers(&event, state);
        if let Event::Touch { id, phase, pos, .. } = &event {
            let pointer_id = id.0;
            let is_touchpad = state.native_touchpad_pointer_ids.contains(&pointer_id)
                || (matches!(phase, TouchPhase::Start | TouchPhase::Move)
                    && is_touchpad_pointer(pointer_id));

            if is_touchpad {
                if !state.native_touchpad_seen {
                    log::info!("received native Windows Precision Touchpad input");
                }
                state.native_touchpad_seen = true;
                state.native.native_touchpad_seen = true;
                match phase {
                    TouchPhase::Start | TouchPhase::Move => {
                        let transition = update_touchpad_contact_ids(
                            &mut state.native_touchpad_pointer_ids,
                            pointer_id,
                            *phase,
                        );
                        if transition.started {
                            initial_positions.clear();
                            frame_positions.clear();
                            touchpad_start_modifiers = Some(state.modifiers);
                            touchpad_move_modifiers = None;
                            cancelled = false;
                            push_trackpad_scroll(
                                &mut touchpad_events,
                                Vec2::ZERO,
                                TouchPhase::Start,
                                state.modifiers,
                            );
                            state.native.set_trackpad_active(true);
                        }
                        let previous_position = state.native_touchpad_positions.get(&pointer_id);
                        if *phase == TouchPhase::Start {
                            touchpad_start_modifiers.get_or_insert(state.modifiers);
                        } else if previous_position.is_some_and(|previous| previous != pos) {
                            // The synthesized frame delta belongs to the last
                            // contact movement, not to a later key event.
                            touchpad_move_modifiers = Some(state.modifiers);
                        }
                        initial_positions.entry(pointer_id).or_insert(*pos);
                        frame_positions.insert(pointer_id, *pos);
                        state.native_touchpad_positions.insert(pointer_id, *pos);
                    }
                    TouchPhase::End | TouchPhase::Cancel => {
                        if state
                            .native_touchpad_positions
                            .get(&pointer_id)
                            .is_some_and(|previous| previous != pos)
                        {
                            touchpad_move_modifiers = Some(state.modifiers);
                        }
                        cancelled |= *phase == TouchPhase::Cancel;
                        if !initial_positions.contains_key(&pointer_id) {
                            initial_positions.insert(
                                pointer_id,
                                state
                                    .native_touchpad_positions
                                    .get(&pointer_id)
                                    .copied()
                                    .unwrap_or(*pos),
                            );
                        }
                        if *phase == TouchPhase::End {
                            frame_positions.insert(pointer_id, *pos);
                        } else {
                            frame_positions.remove(&pointer_id);
                        }
                        let transition = update_touchpad_contact_ids(
                            &mut state.native_touchpad_pointer_ids,
                            pointer_id,
                            *phase,
                        );
                        if transition.ended {
                            push_touchpad_movement(
                                &mut touchpad_events,
                                &initial_positions,
                                &frame_positions,
                                touchpad_move_modifiers
                                    .or(touchpad_start_modifiers)
                                    .unwrap_or(state.modifiers),
                            );
                            push_trackpad_scroll(
                                &mut touchpad_events,
                                Vec2::ZERO,
                                if cancelled {
                                    TouchPhase::Cancel
                                } else {
                                    TouchPhase::End
                                },
                                state.modifiers,
                            );
                            initial_positions.clear();
                            frame_positions.clear();
                            touchpad_start_modifiers = None;
                            touchpad_move_modifiers = None;
                            cancelled = false;
                            state.native.set_trackpad_active(false);
                        }
                        state.native_touchpad_positions.remove(&pointer_id);
                    }
                }
                continue;
            }
        }

        events.push(event);
    }

    let is_active = !state.native_touchpad_pointer_ids.is_empty();
    push_touchpad_movement(
        &mut touchpad_events,
        &initial_positions,
        &frame_positions,
        touchpad_move_modifiers
            .or(touchpad_start_modifiers)
            .unwrap_or(state.modifiers),
    );
    let (mut native_events, cancelled_momentum) = state.native.take_output_events();
    merge_native_trackpad_terminals(
        &mut touchpad_events,
        &mut native_events,
        is_active,
        state.modifiers,
    );
    coalesce_replaced_touchpad_contacts(&mut touchpad_events);
    events.extend(touchpad_events);
    prepend_cancelled_momentum_end(&mut events, &mut native_events, cancelled_momentum);
    events.extend(native_events);
    state
        .pending_touchpad_scroll_ends
        .extend(defer_touchpad_scroll_ends(&mut events));
    state.native_touchpad_scroll_active = is_active;
    input.events = events;
}

#[cfg(windows)]
fn touchpad_delta(
    initial_positions: &HashMap<u64, Pos2>,
    frame_positions: &HashMap<u64, Pos2>,
) -> Vec2 {
    let (delta, pointer_count) = initial_positions.iter().fold(
        (Vec2::ZERO, 0usize),
        |(delta, pointer_count), (pointer_id, old_position)| {
            frame_positions
                .get(pointer_id)
                .map_or((delta, pointer_count), |new_position| {
                    (delta + (*new_position - *old_position), pointer_count + 1)
                })
        },
    );
    if pointer_count == 0 {
        Vec2::ZERO
    } else {
        delta / pointer_count as f32
    }
}

#[cfg(windows)]
fn push_touchpad_movement(
    events: &mut Vec<Event>,
    initial_positions: &HashMap<u64, Pos2>,
    frame_positions: &HashMap<u64, Pos2>,
    modifiers: Modifiers,
) {
    let delta = touchpad_delta(initial_positions, frame_positions);
    if delta != Vec2::ZERO {
        // Keep active panning on the direct pointer path so the interaction
        // recognizer cannot add latency or smoothing.
        push_trackpad_scroll(events, -delta, TouchPhase::Move, modifiers);
    }
}

#[cfg(windows)]
fn is_trackpad_terminal(event: &Event) -> bool {
    matches!(
        event,
        Event::MouseWheel {
            phase: TouchPhase::End | TouchPhase::Cancel,
            source: MouseWheelSource::Trackpad,
            ..
        }
    )
}

#[cfg(windows)]
fn is_trackpad_start(event: &Event) -> bool {
    matches!(
        event,
        Event::MouseWheel {
            phase: TouchPhase::Start,
            source: MouseWheelSource::Trackpad,
            ..
        }
    )
}

#[cfg(windows)]
fn merge_native_trackpad_terminals(
    touchpad_events: &mut Vec<Event>,
    native_events: &mut Vec<Event>,
    contact_active: bool,
    modifiers: Modifiers,
) {
    let mut queued_terminals = Vec::new();
    native_events.retain(|event| {
        if is_trackpad_terminal(event) {
            queued_terminals.push(event.clone());
            false
        } else {
            true
        }
    });

    let placeholder_count = touchpad_events
        .iter()
        .filter(|event| is_trackpad_terminal(event))
        .count();
    let excess_count = queued_terminals.len().saturating_sub(placeholder_count);
    let excess = queued_terminals.drain(..excess_count).collect::<Vec<_>>();
    for event in touchpad_events.iter_mut() {
        if is_trackpad_terminal(event)
            && let Some(mut terminal) = queued_terminals.first().cloned()
        {
            if let (
                Event::MouseWheel {
                    modifiers: placeholder_modifiers,
                    ..
                },
                Event::MouseWheel {
                    modifiers: terminal_modifiers,
                    ..
                },
            ) = (&*event, &mut terminal)
            {
                *terminal_modifiers = *placeholder_modifiers;
            }
            *event = terminal;
            queued_terminals.remove(0);
        }
    }

    if !excess.is_empty() {
        let start_index = touchpad_events
            .iter()
            .position(is_trackpad_start)
            .unwrap_or(0);
        touchpad_events.splice(start_index..start_index, excess);
        let has_start = touchpad_events.iter().any(is_trackpad_start);
        if contact_active && !has_start {
            let move_index = touchpad_events
                .iter()
                .position(|event| {
                    matches!(
                        event,
                        Event::MouseWheel {
                            phase: TouchPhase::Move,
                            source: MouseWheelSource::Trackpad,
                            ..
                        }
                    )
                })
                .unwrap_or(touchpad_events.len());
            touchpad_events.insert(
                move_index,
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Trackpad,
                    modifiers,
                },
            );
        }
    }
}

#[cfg(windows)]
fn coalesce_replaced_touchpad_contacts(events: &mut Vec<Event>) {
    let mut index = 0;
    while index + 1 < events.len() {
        let contact_replaced = matches!(
            (&events[index], &events[index + 1]),
            (
                Event::MouseWheel {
                    phase: TouchPhase::End,
                    source: MouseWheelSource::Trackpad,
                    ..
                },
                Event::MouseWheel {
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Trackpad,
                    ..
                }
            )
        );
        if contact_replaced {
            events.drain(index..index + 2);
            index = index.saturating_sub(1);
        } else {
            index += 1;
        }
    }
}

#[cfg(windows)]
fn cancel_queued_momentum(output: &mut NativeOutputState) {
    let needs_terminal = output.momentum_active
        || output.events.iter().any(|event| {
            matches!(
                event,
                Event::MouseWheel {
                    source: MouseWheelSource::Momentum,
                    ..
                }
            )
        });
    output.events.retain(|event| {
        !matches!(
            event,
            Event::MouseWheel {
                source: MouseWheelSource::Momentum,
                ..
            }
        )
    });
    if needs_terminal {
        push_momentum_scroll(
            &mut output.events,
            Vec2::ZERO,
            TouchPhase::End,
            output.modifiers,
        );
        output.cancelled_momentum_end = true;
    }
    output.momentum_active = false;
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TouchpadContactTransition {
    started: bool,
    ended: bool,
}

#[cfg(windows)]
fn update_touchpad_contact_ids(
    active_ids: &mut HashSet<u64>,
    pointer_id: u64,
    phase: TouchPhase,
) -> TouchpadContactTransition {
    let was_active = !active_ids.is_empty();
    match phase {
        TouchPhase::Start | TouchPhase::Move => {
            active_ids.insert(pointer_id);
        }
        TouchPhase::End | TouchPhase::Cancel => {
            active_ids.remove(&pointer_id);
        }
    }
    let is_active = !active_ids.is_empty();
    TouchpadContactTransition {
        started: !was_active && is_active,
        ended: was_active && !is_active,
    }
}

#[cfg(windows)]
fn prepend_cancelled_momentum_end(
    events: &mut Vec<Event>,
    native_events: &mut Vec<Event>,
    cancelled_momentum: bool,
) {
    if !cancelled_momentum {
        return;
    }
    if let Some(index) = native_events.iter().position(|event| {
        matches!(
            event,
            Event::MouseWheel {
                phase: TouchPhase::End | TouchPhase::Cancel,
                source: MouseWheelSource::Momentum,
                ..
            }
        )
    }) {
        events.insert(0, native_events.remove(index));
    }
}

/// Keep egui's wheel consumer from clearing movement that arrived before an
/// `End` in the same frame. A contact `End` followed by momentum is a handoff,
/// so omit that intermediate end and let the momentum end finish the action.
#[cfg(windows)]
fn defer_touchpad_scroll_ends(events: &mut Vec<Event>) -> Vec<Event> {
    let handoff_ends: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| {
            let is_contact_end = matches!(
                event,
                Event::MouseWheel {
                    source: MouseWheelSource::Trackpad,
                    phase: TouchPhase::End,
                    ..
                }
            );
            let same_gesture_tail = events[index + 1..]
                .iter()
                .take_while(|event| !is_trackpad_start(event));
            let momentum_follows = same_gesture_tail.into_iter().any(|event| {
                matches!(
                    event,
                    Event::MouseWheel {
                        source: MouseWheelSource::Momentum,
                        phase: TouchPhase::Start | TouchPhase::Move,
                        ..
                    }
                )
            });
            (is_contact_end && momentum_follows).then_some(index)
        })
        .collect();
    for index in handoff_ends.into_iter().rev() {
        events.remove(index);
    }

    let mut deferred_ends = Vec::new();
    let mut index = 0;
    while index < events.len() {
        let source = match &events[index] {
            Event::MouseWheel {
                phase: TouchPhase::End | TouchPhase::Cancel,
                source: source @ (MouseWheelSource::Trackpad | MouseWheelSource::Momentum),
                ..
            } => Some(*source),
            _ => None,
        };
        let next_gesture_starts = events[index + 1..].iter().any(is_trackpad_start);
        let current_gesture_start = events[..index].iter().rposition(is_trackpad_start);
        let same_gesture_prefix =
            &events[current_gesture_start.map_or(0, |start| start + 1)..index];
        let has_prior_movement = source.is_some()
            && same_gesture_prefix.iter().any(|event| {
                matches!(
                    event,
                    Event::MouseWheel {
                        delta,
                        phase: TouchPhase::Move,
                        source: MouseWheelSource::Trackpad | MouseWheelSource::Momentum,
                        ..
                    } if *delta != Vec2::ZERO
                )
            });
        if has_prior_movement && !next_gesture_starts {
            deferred_ends.push(events.remove(index));
        } else {
            index += 1;
        }
    }

    deferred_ends
}

#[cfg(windows)]
fn push_trackpad_scroll(
    events: &mut Vec<Event>,
    delta: Vec2,
    phase: TouchPhase,
    modifiers: Modifiers,
) {
    events.push(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta,
        phase,
        source: MouseWheelSource::Trackpad,
        modifiers,
    });
}

#[cfg(windows)]
fn push_momentum_scroll(
    events: &mut Vec<Event>,
    delta: Vec2,
    phase: TouchPhase,
    modifiers: Modifiers,
) {
    events.push(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta,
        phase,
        source: MouseWheelSource::Momentum,
        modifiers,
    });
}

/// winit reports Windows scrolling as line deltas with an unknown source. Treat
/// each line update as direct trackpad input: this covers Precision Touchpads
/// whose driver rounds each update to a whole line, which egui would otherwise
/// low-pass smooth as discrete wheel input.
#[cfg(windows)]
fn normalize_windows_line_scroll(
    input: &mut RawInput,
    scroll_state: &mut ScrollState,
    line_scroll_speed: f32,
) {
    const SCROLL_ACTION_TIMEOUT: f64 = 0.150;

    let time = input.time;
    let timed_out = time.is_some_and(|time| {
        scroll_state
            .last_wheel_event
            .is_some_and(|last| SCROLL_ACTION_TIMEOUT < time - last)
    });
    if timed_out {
        scroll_state.direct_line_scroll = false;
        scroll_state.last_wheel_event = None;
    }

    let mut events = Vec::with_capacity(input.events.len());
    if timed_out && scroll_state.direct_line_scroll_open {
        events.push(Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::ZERO,
            phase: TouchPhase::End,
            source: MouseWheelSource::Trackpad,
            modifiers: scroll_state.modifiers,
        });
        scroll_state.direct_line_scroll_open = false;
    }

    for event in input.events.drain(..) {
        update_modifiers(&event, scroll_state);
        match event {
            Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta,
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers,
            } => {
                let fractional_delta = delta.x.fract() != 0.0 || delta.y.fract() != 0.0;
                if !scroll_state.direct_line_scroll && !fractional_delta {
                    // Whole-line input is indistinguishable from a mouse wheel
                    // before a native touchpad has been identified. Keep it on
                    // egui's discrete-wheel path; a fractional delta identifies
                    // a high-resolution action, whose later rounded events stay
                    // direct until its timeout.
                    events.push(Event::MouseWheel {
                        unit: MouseWheelUnit::Line,
                        delta,
                        phase: TouchPhase::Move,
                        source: MouseWheelSource::Unknown,
                        modifiers,
                    });
                    continue;
                }
                if let Some(time) = time {
                    scroll_state.last_wheel_event = Some(time);
                }
                if !scroll_state.direct_line_scroll_open {
                    events.push(Event::MouseWheel {
                        unit: MouseWheelUnit::Point,
                        delta: Vec2::ZERO,
                        phase: TouchPhase::Start,
                        source: MouseWheelSource::Trackpad,
                        modifiers,
                    });
                    scroll_state.direct_line_scroll_open = true;
                }
                scroll_state.direct_line_scroll = true;
                events.push(Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: delta * line_scroll_speed,
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    modifiers,
                });
            }
            event @ Event::MouseWheel {
                phase: TouchPhase::End | TouchPhase::Cancel,
                ..
            } => {
                scroll_state.direct_line_scroll = false;
                scroll_state.direct_line_scroll_open = false;
                scroll_state.last_wheel_event = None;
                events.push(event);
            }
            event @ Event::MouseWheel {
                phase: TouchPhase::Start,
                ..
            } => {
                scroll_state.direct_line_scroll = false;
                scroll_state.last_wheel_event = time;
                events.push(event);
            }
            event => events.push(event),
        }
    }

    scroll_state
        .pending_touchpad_scroll_ends
        .extend(defer_touchpad_scroll_ends(&mut events));
    input.events = events;
}

fn restore_at_if(input: &mut RawInput, layout_types_at: impl Fn() -> bool) {
    for index in (0..input.events.len()).rev() {
        if matches!(
            &input.events[index],
            Event::Key {
                physical_key: Some(Key::Q),
                pressed: true,
                modifiers,
                ..
            } if modifiers.ctrl && modifiers.alt && !modifiers.shift
        ) && !matches!(input.events.get(index + 1), Some(Event::Text(_)))
            && layout_types_at()
        {
            // egui-winit leaves the key event but drops its text when Ctrl is down.
            input.events.insert(index + 1, Event::Text("@".into()));
        }
    }
}

#[cfg(windows)]
fn layout_types_at() -> bool {
    const PHYSICAL_Q: u32 = 0x10;
    // Ask Windows about the same physical key and the event's modifiers without
    // changing the dead-key state or relying on which modifiers are still held.
    let mut state = [0; 256];
    for key in [VK_CONTROL, VK_LCONTROL, VK_MENU, VK_LMENU] {
        state[usize::from(key)] = 0x80;
    }
    let mut text = [0; 8];
    // SAFETY: Both arrays are initialized and valid for the lengths used by Win32.
    let length = unsafe {
        let layout = GetKeyboardLayout(0);
        let key = MapVirtualKeyExW(PHYSICAL_Q, MAPVK_VSC_TO_VK_EX, layout);
        ToUnicodeEx(
            key,
            PHYSICAL_Q,
            state.as_ptr(),
            text.as_mut_ptr(),
            text.len() as i32,
            1 << 2,
            layout,
        )
    };
    length == 1 && text[0] == u16::from(b'@')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn only_two_contact_touchpad_primary_presses_are_suppressed() {
        use windows_sys::Win32::UI::Input::{IMDT_MOUSE, IMDT_UNAVAILABLE};

        for message in [WM_LBUTTONDOWN, WM_LBUTTONDBLCLK] {
            assert!(should_suppress_touchpad_primary_press(
                message,
                Some(IMDT_TOUCHPAD),
                Some(2)
            ));
            assert!(!should_suppress_touchpad_primary_press(
                message,
                Some(IMDT_TOUCHPAD),
                Some(1)
            ));
            assert!(!should_suppress_touchpad_primary_press(
                message,
                Some(IMDT_TOUCHPAD),
                None
            ));
            assert!(!should_suppress_touchpad_primary_press(
                message,
                Some(IMDT_MOUSE),
                Some(2)
            ));
            assert!(!should_suppress_touchpad_primary_press(
                message,
                Some(IMDT_UNAVAILABLE),
                Some(2)
            ));
            assert!(!should_suppress_touchpad_primary_press(
                message,
                None,
                Some(2)
            ));
        }
        assert!(!should_suppress_touchpad_primary_press(
            WM_TIMER,
            Some(IMDT_TOUCHPAD),
            Some(2)
        ));
    }

    #[cfg(windows)]
    #[test]
    fn touchpad_contact_transitions_only_start_and_end_at_zero() {
        let mut active_ids = HashSet::new();

        assert_eq!(
            update_touchpad_contact_ids(&mut active_ids, 7, TouchPhase::Start),
            TouchpadContactTransition {
                started: true,
                ended: false
            }
        );
        assert_eq!(
            update_touchpad_contact_ids(&mut active_ids, 8, TouchPhase::Start),
            TouchpadContactTransition::default(),
            "adding another finger does not start a second gesture"
        );
        assert_eq!(
            update_touchpad_contact_ids(&mut active_ids, 7, TouchPhase::End),
            TouchpadContactTransition::default(),
            "ending one finger does not end the gesture while another remains"
        );
        assert_eq!(
            update_touchpad_contact_ids(&mut active_ids, 8, TouchPhase::End),
            TouchpadContactTransition {
                started: false,
                ended: true
            }
        );
    }

    #[cfg(windows)]
    #[test]
    fn touchpad_contact_restart_in_one_batch_is_a_new_gesture() {
        let mut active_ids = HashSet::from([7]);

        assert_eq!(
            update_touchpad_contact_ids(&mut active_ids, 7, TouchPhase::End),
            TouchpadContactTransition {
                started: false,
                ended: true
            }
        );
        assert_eq!(
            update_touchpad_contact_ids(&mut active_ids, 8, TouchPhase::Start),
            TouchpadContactTransition {
                started: true,
                ended: false
            },
            "a zero-to-active transition remains visible within one batch"
        );
    }

    #[cfg(windows)]
    #[test]
    fn replacement_contact_keeps_both_moves_in_one_scroll_action() {
        let mut state = ScrollState::default();
        state.native_touchpad_pointer_ids.insert(7);
        state
            .native_touchpad_positions
            .insert(7, Pos2::new(0.0, 0.0));
        state.native_touchpad_scroll_active = true;
        state.native.with_output(|output| {
            output.events.extend([
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::End,
                    source: MouseWheelSource::Trackpad,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::End,
                    source: MouseWheelSource::Trackpad,
                    modifiers: Modifiers::NONE,
                },
            ]);
        });
        let mut input = RawInput {
            events: vec![
                Event::Touch {
                    device_id: egui::TouchDeviceId(0),
                    id: egui::TouchId(7),
                    phase: TouchPhase::Move,
                    pos: Pos2::new(0.0, 10.0),
                    force: None,
                },
                Event::Touch {
                    device_id: egui::TouchDeviceId(0),
                    id: egui::TouchId(7),
                    phase: TouchPhase::End,
                    pos: Pos2::new(0.0, 10.0),
                    force: None,
                },
                Event::Touch {
                    device_id: egui::TouchDeviceId(0),
                    id: egui::TouchId(8),
                    phase: TouchPhase::Start,
                    pos: Pos2::new(0.0, 0.0),
                    force: None,
                },
                Event::Touch {
                    device_id: egui::TouchDeviceId(0),
                    id: egui::TouchId(8),
                    phase: TouchPhase::Move,
                    pos: Pos2::new(0.0, 2.0),
                    force: None,
                },
                Event::Touch {
                    device_id: egui::TouchDeviceId(0),
                    id: egui::TouchId(8),
                    phase: TouchPhase::End,
                    pos: Pos2::new(0.0, 2.0),
                    force: None,
                },
            ],
            ..Default::default()
        };

        route_touchpad_scroll_with(&mut input, &mut state, |pointer_id| pointer_id == 8);

        assert!(matches!(
            input.events.as_slice(),
            [
                Event::MouseWheel {
                    delta: Vec2 { x: 0.0, y: -10.0 },
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    ..
                },
                Event::MouseWheel {
                    delta: Vec2 { x: 0.0, y: -2.0 },
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    ..
                }
            ]
        ));
        let context = egui::Context::default();
        let (_, first_zoom) = run_scroll_frame(
            &context,
            RawInput {
                time: Some(1.0),
                events: vec![Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Trackpad,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
        );
        assert_eq!(first_zoom, 1.0);
        let (scroll, zoom) = run_scroll_frame(&context, input);
        assert_eq!(zoom, 1.0);
        assert_eq!(scroll, Vec2::new(0.0, -12.0));
        assert!(matches!(
            state.pending_touchpad_scroll_ends.as_slice(),
            [Event::MouseWheel {
                phase: TouchPhase::End,
                source: MouseWheelSource::Trackpad,
                ..
            }]
        ));
    }

    #[cfg(windows)]
    #[test]
    fn native_terminal_inherits_current_contact_modifiers() {
        let placeholder_modifiers = Modifiers::CTRL | Modifiers::SHIFT;
        let mut touchpad_events = vec![Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::ZERO,
            phase: TouchPhase::End,
            source: MouseWheelSource::Trackpad,
            modifiers: placeholder_modifiers,
        }];
        let mut native_events = vec![Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::ZERO,
            phase: TouchPhase::End,
            source: MouseWheelSource::Trackpad,
            modifiers: Modifiers::NONE,
        }];

        merge_native_trackpad_terminals(
            &mut touchpad_events,
            &mut native_events,
            false,
            Modifiers::NONE,
        );

        assert!(matches!(
            touchpad_events.as_slice(),
            [Event::MouseWheel {
                modifiers,
                phase: TouchPhase::End,
                ..
            }] if *modifiers == placeholder_modifiers
        ));
        assert!(native_events.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn pending_old_contact_end_restarts_active_contact_before_its_next_move() {
        let mut state = ScrollState::default();
        state.native_touchpad_registered = true;
        state.native_touchpad_pointer_ids.insert(8);
        state
            .native_touchpad_positions
            .insert(8, Pos2::new(0.0, 5.0));
        state.native_touchpad_scroll_active = true;
        state.pending_touchpad_scroll_ends.push(Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::ZERO,
            phase: TouchPhase::End,
            source: MouseWheelSource::Trackpad,
            modifiers: Modifiers::NONE,
        });
        let mut input = RawInput {
            events: vec![Event::Touch {
                device_id: egui::TouchDeviceId(0),
                id: egui::TouchId(8),
                phase: TouchPhase::Move,
                pos: Pos2::new(0.0, 10.0),
                force: None,
            }],
            ..Default::default()
        };

        restore_at(&mut input, &mut state, 1.0, &egui::Context::default());

        assert!(matches!(
            input.events.as_slice(),
            [
                Event::MouseWheel {
                    phase: TouchPhase::End,
                    source: MouseWheelSource::Trackpad,
                    ..
                },
                Event::MouseWheel {
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Trackpad,
                    ..
                },
                Event::MouseWheel {
                    delta: Vec2 { x: 0.0, y: -5.0 },
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    ..
                }
            ]
        ));
    }

    #[cfg(windows)]
    #[test]
    fn only_physical_mouse_wheels_cancel_native_inertia() {
        use windows_sys::Win32::UI::Input::{IMDT_MOUSE, IMDT_UNAVAILABLE};

        for message in [WM_MOUSEWHEEL, WM_MOUSEHWHEEL] {
            assert!(should_cancel_native_momentum(message, Some(IMDT_MOUSE)));
            assert!(!should_cancel_native_momentum(message, Some(IMDT_TOUCHPAD)));
            assert!(!should_cancel_native_momentum(
                message,
                Some(IMDT_UNAVAILABLE)
            ));
            assert!(!should_cancel_native_momentum(message, None));
        }
        assert!(!should_cancel_native_momentum(WM_TIMER, Some(IMDT_MOUSE)));
    }

    #[cfg(windows)]
    fn run_scroll_frame(ctx: &egui::Context, input: RawInput) -> (Vec2, f32) {
        let mut result = None;
        let output = ctx.run_ui(input, |ui| {
            if result.is_none() {
                result = Some(ui.input(|input| (input.smooth_scroll_delta(), input.zoom_delta())));
            }
        });
        output.drop_without_applying_deltas();
        result.unwrap_or_default()
    }
    use egui::Modifiers;

    #[test]
    fn ctrl_alt_q_enters_one_at_sign_in_the_focused_field() {
        let mut text = String::new();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.quit_shortcuts.clear());
        let field = egui::Id::unique("alt-q-text");
        ctx.memory_mut(|memory| memory.request_focus(field));

        let modifiers = Modifiers::CTRL | Modifiers::ALT | Modifiers::COMMAND;
        let mut input = RawInput {
            events: vec![
                Event::ModifiersChanged(modifiers),
                Event::Key {
                    key: Key::Q,
                    physical_key: Some(Key::Q),
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            ..Default::default()
        };
        restore_at_if(&mut input, || true);
        // Also covers a backend that supplies the character itself.
        restore_at_if(&mut input, || true);

        let mut output = ctx.run_ui(input, |ui| {
            ui.add(egui::TextEdit::singleline(&mut text).id(field));
        });
        output.textures_delta.clear();
        assert_eq!(text, "@");
    }

    #[test]
    fn plain_ctrl_q_and_layouts_without_at_keep_their_input() {
        for (modifiers, layout_types_at) in [
            (Modifiers::CTRL | Modifiers::COMMAND, true),
            (Modifiers::CTRL | Modifiers::ALT | Modifiers::COMMAND, false),
        ] {
            let event = Event::Key {
                key: Key::Q,
                physical_key: Some(Key::Q),
                pressed: true,
                repeat: false,
                modifiers,
            };
            let mut input = RawInput {
                events: vec![event.clone()],
                ..Default::default()
            };
            restore_at_if(&mut input, || layout_types_at);
            assert_eq!(input.events, [event]);
        }
    }
    #[cfg(windows)]
    #[test]
    fn windows_line_scroll_stays_direct_for_the_whole_action() {
        let mut state = ScrollState::default();
        let mut input = RawInput {
            time: Some(1.0),
            events: vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -0.25),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };

        normalize_windows_line_scroll(&mut input, &mut state, 1.0);

        assert_eq!(
            input.events,
            [
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Trackpad,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -0.25),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    modifiers: Modifiers::NONE,
                },
            ]
        );

        input.time = Some(1.02);
        input.events = vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: Vec2::new(0.0, -1.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }];
        normalize_windows_line_scroll(&mut input, &mut state, 1.0);

        assert_eq!(
            input.events,
            [Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -1.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Trackpad,
                modifiers: Modifiers::NONE,
            }]
        );
        assert!(state.direct_line_scroll);
        assert!(state.direct_line_scroll_open);
    }

    #[cfg(windows)]
    #[test]
    fn a_whole_line_after_timeout_closes_the_synthetic_trackpad_action_first() {
        let mut state = ScrollState::default();
        let mut input = RawInput {
            time: Some(1.0),
            events: vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -0.25),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        normalize_windows_line_scroll(&mut input, &mut state, 1.0);
        assert!(state.direct_line_scroll_open);

        input.time = Some(1.2);
        input.events = vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: Vec2::new(0.0, -1.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }];
        normalize_windows_line_scroll(&mut input, &mut state, 1.0);

        assert!(matches!(
            input.events.as_slice(),
            [
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    phase: TouchPhase::End,
                    source: MouseWheelSource::Trackpad,
                    ..
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Unknown,
                    ..
                }
            ]
        ));
        assert!(!state.direct_line_scroll_open);
        assert!(!state.direct_line_scroll);
    }

    #[cfg(windows)]
    #[test]
    fn line_scroll_is_normalized_when_registration_succeeds_without_a_touchpad() {
        let mut state = ScrollState {
            native_touchpad_registered: true,
            ..Default::default()
        };
        let mut input = RawInput {
            time: Some(1.0),
            events: vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -0.25),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };

        restore_at(&mut input, &mut state, 1.0, &egui::Context::default());

        assert!(
            input.events.iter().any(|event| matches!(
                event,
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    delta,
                    ..
                } if *delta == Vec2::new(0.0, -0.25)
            )),
            "fractional wheel movement still gets direct handling without a PTP"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_whole_line_wheel_stays_discrete_and_keeps_its_direction() {
        let mut state = ScrollState::default();
        let mut input = RawInput {
            time: Some(1.0),
            events: vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -1.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };

        normalize_windows_line_scroll(&mut input, &mut state, 1.0);

        assert_eq!(
            input.events,
            [Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -1.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }]
        );
        assert!(!state.direct_line_scroll);
        assert!(!state.direct_line_scroll_open);
    }

    #[cfg(windows)]
    #[test]
    fn timed_out_line_scroll_ends_before_discrete_wheel_resumes() {
        let mut state = ScrollState {
            direct_line_scroll: true,
            direct_line_scroll_open: true,
            last_wheel_event: Some(1.0),
            ..Default::default()
        };
        let mut input = RawInput {
            time: Some(1.2),
            events: vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -1.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };

        normalize_windows_line_scroll(&mut input, &mut state, 1.0);

        assert_eq!(
            input.events,
            [
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::End,
                    source: MouseWheelSource::Trackpad,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: Vec2::new(0.0, -1.0),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ]
        );
        assert!(!state.direct_line_scroll);
        assert!(!state.direct_line_scroll_open);
    }

    #[cfg(windows)]
    #[test]
    fn line_timeout_end_precedes_a_new_fractional_action_in_the_same_frame() {
        let mut state = ScrollState {
            direct_line_scroll: true,
            direct_line_scroll_open: true,
            last_wheel_event: Some(1.0),
            ..Default::default()
        };
        let mut input = RawInput {
            time: Some(1.2),
            events: vec![
                Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: Vec2::new(0.0, -0.25),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: Vec2::new(0.0, -1.0),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        };

        normalize_windows_line_scroll(&mut input, &mut state, 1.0);

        assert!(matches!(
            input.events.as_slice(),
            [
                Event::MouseWheel {
                    phase: TouchPhase::End,
                    source: MouseWheelSource::Trackpad,
                    ..
                },
                Event::MouseWheel {
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Trackpad,
                    ..
                },
                Event::MouseWheel {
                    delta,
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    ..
                },
                Event::MouseWheel {
                    delta: whole_line_delta,
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    ..
                },
            ] if *delta == Vec2::new(0.0, -0.25)
                && *whole_line_delta == Vec2::new(0.0, -1.0)
        ));
    }

    #[cfg(windows)]
    #[test]
    fn line_timeout_end_clears_old_modifiers_in_pinned_egui_consumer() {
        let ctx = egui::Context::default();
        let mut state = ScrollState::default();
        let mut first = RawInput {
            time: Some(1.0),
            events: vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -0.25),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::CTRL,
            }],
            ..Default::default()
        };

        normalize_windows_line_scroll(&mut first, &mut state, 1.0);
        let (_, first_zoom) = run_scroll_frame(&ctx, first);
        assert_ne!(first_zoom, 1.0, "Ctrl+scroll zooms during the first action");

        let mut second = RawInput {
            time: Some(1.2),
            events: vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -1.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        normalize_windows_line_scroll(&mut second, &mut state, 1.0);
        let (scroll, zoom) = run_scroll_frame(&ctx, second);

        assert_eq!(zoom, 1.0, "the next unmodified wheel event does not zoom");
        assert!(scroll.y < 0.0, "the next wheel event still scrolls");
    }

    #[cfg(windows)]
    #[test]
    fn line_timeout_preserves_fractional_delta_in_the_same_egui_frame() {
        let ctx = egui::Context::default();
        let mut state = ScrollState {
            direct_line_scroll: true,
            direct_line_scroll_open: true,
            last_wheel_event: Some(1.0),
            ..Default::default()
        };
        let mut input = RawInput {
            time: Some(1.2),
            events: vec![
                Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: Vec2::new(0.0, -0.25),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: Vec2::new(0.0, -1.0),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        };

        normalize_windows_line_scroll(&mut input, &mut state, 1.0);
        let (scroll, zoom) = run_scroll_frame(&ctx, input);

        assert_eq!(zoom, 1.0);
        assert_eq!(scroll, Vec2::new(0.0, -1.25));
    }

    #[cfg(windows)]
    #[test]
    fn native_scroll_events_keep_active_modifiers() {
        let modifiers = Modifiers::CTRL | Modifiers::SHIFT;
        let mut events = Vec::new();

        push_trackpad_scroll(&mut events, Vec2::ZERO, TouchPhase::Start, modifiers);
        push_momentum_scroll(
            &mut events,
            Vec2::new(0.0, -2.0),
            TouchPhase::Move,
            modifiers,
        );

        assert!(events.iter().all(|event| matches!(
            event,
            Event::MouseWheel { modifiers: event_modifiers, .. } if *event_modifiers == modifiers
        )));
    }

    #[cfg(windows)]
    #[test]
    fn contact_scroll_uses_modifiers_at_the_contact_event() {
        let cases = [
            (Modifiers::NONE, Modifiers::CTRL),
            (Modifiers::CTRL, Modifiers::NONE),
        ];

        for (contact_modifiers, later_modifiers) in cases {
            let mut state = ScrollState::default();
            state.native_touchpad_pointer_ids.insert(7);
            state
                .native_touchpad_positions
                .insert(7, Pos2::new(0.0, 10.0));
            state.native_touchpad_scroll_active = true;
            let mut events = Vec::new();
            if contact_modifiers != Modifiers::NONE {
                events.push(Event::ModifiersChanged(contact_modifiers));
            }
            events.push(Event::Touch {
                device_id: egui::TouchDeviceId(0),
                id: egui::TouchId(7),
                phase: TouchPhase::Move,
                pos: Pos2::new(0.0, 15.0),
                force: None,
            });
            events.push(Event::ModifiersChanged(later_modifiers));
            let mut input = RawInput {
                events,
                ..Default::default()
            };

            route_touchpad_scroll(&mut input, &mut state);

            assert!(input.events.iter().any(|event| matches!(
                event,
                Event::MouseWheel {
                    delta,
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Trackpad,
                    modifiers,
                    ..
                } if *delta == Vec2::new(0.0, -5.0) && *modifiers == contact_modifiers
            )));
            assert_eq!(state.modifiers, later_modifiers);
            let (_, zoom) = run_scroll_frame(&egui::Context::default(), input);
            if contact_modifiers.ctrl {
                assert_ne!(zoom, 1.0, "Ctrl at contact time zooms the egui consumer");
            } else {
                assert_eq!(
                    zoom, 1.0,
                    "a later Ctrl press does not affect earlier motion"
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn queued_momentum_keeps_callback_modifiers_in_pinned_egui_consumer() {
        for (callback_modifiers, later_modifiers) in [
            (Modifiers::NONE, Modifiers::CTRL),
            (Modifiers::CTRL, Modifiers::NONE),
        ] {
            let ctx = egui::Context::default();
            let mut state = ScrollState::default();
            state.native.with_output(|output| {
                output.events.extend([
                    Event::MouseWheel {
                        unit: MouseWheelUnit::Point,
                        delta: Vec2::ZERO,
                        phase: TouchPhase::Start,
                        source: MouseWheelSource::Momentum,
                        modifiers: callback_modifiers,
                    },
                    Event::MouseWheel {
                        unit: MouseWheelUnit::Point,
                        delta: Vec2::new(0.0, -2.0),
                        phase: TouchPhase::Move,
                        source: MouseWheelSource::Momentum,
                        modifiers: callback_modifiers,
                    },
                ]);
            });
            let mut input = RawInput {
                events: vec![Event::ModifiersChanged(later_modifiers)],
                ..Default::default()
            };

            route_touchpad_scroll(&mut input, &mut state);

            assert!(input.events.iter().any(|event| matches!(
                event,
                Event::MouseWheel {
                    source: MouseWheelSource::Momentum,
                    phase: TouchPhase::Start,
                    modifiers,
                    ..
                } if *modifiers == callback_modifiers
            )));
            let (_, zoom) = run_scroll_frame(&ctx, input);
            assert_eq!(
                zoom != 1.0,
                callback_modifiers.ctrl,
                "the momentum callback's modifier state wins over a later change"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn failed_inertia_timer_ends_the_momentum_action() {
        let mut output = NativeOutputState {
            momentum_active: true,
            ..Default::default()
        };

        output.on_inertia_timer_started(0);

        assert!(!output.momentum_active);
        assert!(output.inertia_timer_failed);
        assert!(matches!(
            output.events.as_slice(),
            [Event::MouseWheel {
                phase: TouchPhase::End,
                source: MouseWheelSource::Momentum,
                ..
            }]
        ));
    }

    #[cfg(windows)]
    #[test]
    fn cancelling_delivered_momentum_keeps_a_terminal_event() {
        let mut output = NativeOutputState {
            momentum_active: true,
            modifiers: Modifiers::CTRL,
            events: vec![
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Momentum,
                    modifiers: Modifiers::CTRL,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -3.0),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Momentum,
                    modifiers: Modifiers::CTRL,
                },
            ],
            ..Default::default()
        };

        cancel_queued_momentum(&mut output);

        assert!(!output.momentum_active);
        assert!(output.cancelled_momentum_end);
        assert!(matches!(
            output.events.as_slice(),
            [Event::MouseWheel {
                delta: Vec2 { x: 0.0, y: 0.0 },
                phase: TouchPhase::End,
                source: MouseWheelSource::Momentum,
                ..
            }]
        ));
    }

    #[cfg(windows)]
    #[test]
    fn cancelling_inactive_but_queued_momentum_replaces_the_queued_terminal() {
        let mut output = NativeOutputState {
            momentum_active: false,
            events: vec![
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Momentum,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -2.0),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Momentum,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::End,
                    source: MouseWheelSource::Momentum,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        };

        cancel_queued_momentum(&mut output);

        assert!(output.cancelled_momentum_end);
        assert!(matches!(
            output.events.as_slice(),
            [Event::MouseWheel {
                delta: Vec2 { x: 0.0, y: 0.0 },
                phase: TouchPhase::End,
                source: MouseWheelSource::Momentum,
                ..
            }]
        ));
    }

    #[cfg(windows)]
    #[test]
    fn cancelled_momentum_end_precedes_replacement_input() {
        let mut events = vec![Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -1.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Trackpad,
            modifiers: Modifiers::NONE,
        }];
        let mut native_events = vec![
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::ZERO,
                phase: TouchPhase::End,
                source: MouseWheelSource::Momentum,
                modifiers: Modifiers::NONE,
            },
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::ZERO,
                phase: TouchPhase::Start,
                source: MouseWheelSource::Momentum,
                modifiers: Modifiers::NONE,
            },
        ];

        prepend_cancelled_momentum_end(&mut events, &mut native_events, true);

        assert!(matches!(
            events.first(),
            Some(Event::MouseWheel {
                phase: TouchPhase::End,
                source: MouseWheelSource::Momentum,
                ..
            })
        ));
        assert!(matches!(
            native_events.as_slice(),
            [Event::MouseWheel {
                phase: TouchPhase::Start,
                source: MouseWheelSource::Momentum,
                ..
            }]
        ));
    }

    #[cfg(windows)]
    #[test]
    fn terminal_trackpad_scroll_end_follows_the_movement_frame() {
        for source in [MouseWheelSource::Trackpad, MouseWheelSource::Momentum] {
            let mut events = vec![
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::Start,
                    source,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -4.0),
                    phase: TouchPhase::Move,
                    source,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::End,
                    source,
                    modifiers: Modifiers::NONE,
                },
            ];

            let deferred = defer_touchpad_scroll_ends(&mut events);

            assert_eq!(events.len(), 2, "the move stays in the current frame");
            assert_eq!(
                deferred.len(),
                1,
                "the terminal event moves to the next frame"
            );
            assert!(matches!(
                &deferred[0],
                Event::MouseWheel {
                    phase: TouchPhase::End,
                    source: event_source,
                    ..
                } if *event_source == source
            ));
        }
    }

    #[cfg(windows)]
    #[test]
    fn momentum_end_does_not_discard_trackpad_movement_from_the_same_frame() {
        let ctx = egui::Context::default();
        let mut events = vec![
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -4.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Trackpad,
                modifiers: Modifiers::NONE,
            },
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::ZERO,
                phase: TouchPhase::Start,
                source: MouseWheelSource::Momentum,
                modifiers: Modifiers::NONE,
            },
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::ZERO,
                phase: TouchPhase::End,
                source: MouseWheelSource::Momentum,
                modifiers: Modifiers::NONE,
            },
        ];

        let deferred = defer_touchpad_scroll_ends(&mut events);
        assert_eq!(deferred.len(), 1, "the momentum end is deferred");
        assert!(matches!(
            deferred.as_slice(),
            [Event::MouseWheel {
                phase: TouchPhase::End,
                source: MouseWheelSource::Momentum,
                ..
            }]
        ));
        let (scroll, _) = run_scroll_frame(
            &ctx,
            RawInput {
                events,
                ..Default::default()
            },
        );
        assert_ne!(scroll, Vec2::ZERO, "the trackpad movement remains visible");
    }

    #[cfg(windows)]
    #[test]
    fn trackpad_end_is_removed_when_momentum_continues() {
        let mut events = vec![
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -2.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Trackpad,
                modifiers: Modifiers::NONE,
            },
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::ZERO,
                phase: TouchPhase::End,
                source: MouseWheelSource::Trackpad,
                modifiers: Modifiers::NONE,
            },
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::ZERO,
                phase: TouchPhase::Start,
                source: MouseWheelSource::Momentum,
                modifiers: Modifiers::NONE,
            },
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -1.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Momentum,
                modifiers: Modifiers::NONE,
            },
        ];

        let deferred = defer_touchpad_scroll_ends(&mut events);

        assert!(!events.iter().any(|event| matches!(
            event,
            Event::MouseWheel {
                phase: TouchPhase::End,
                source: MouseWheelSource::Trackpad,
                ..
            }
        )));
        assert!(deferred.is_empty());
        assert!(events.iter().any(|event| matches!(
            event,
            Event::MouseWheel {
                delta,
                phase: TouchPhase::Move,
                source: MouseWheelSource::Trackpad,
                ..
            } if *delta != Vec2::ZERO
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            Event::MouseWheel {
                delta,
                phase: TouchPhase::Move,
                source: MouseWheelSource::Momentum,
                ..
            } if *delta != Vec2::ZERO
        )));
    }
}
