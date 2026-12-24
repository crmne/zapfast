//! Live Precision Touchpad two-finger pan & contact tracking.
//!
//! On Windows, `winit` receives touchpad scrolling through `WM_MOUSEHWHEEL`,
//! which has startup recognition lag, coarse quantization, no finger-lift
//! notification, and post-lift inertia that races with raw finger-up events.
//! Watching Precision Touchpad HID reports (`UsagePage = 0x0D`, `Usage = 0x05`)
//! via Win32 Raw Input gives a direct, low-latency, chronologically ordered
//! `Start -> Move(dx, dy) -> End` stream from the two touching fingers' X/Y
//! coordinates, making slow holds, pullbacks, and fast flicks all silky smooth.
//!
//! On macOS and Linux, `winit` already reports smooth point-unit `MouseWheel`
//! events with `TouchPhase::Start`/`End`, so `active()` returns `false` and
//! `SwipeBack` uses those native events directly.

/// One chronological step of a hardware two-finger touchpad gesture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchpadEvent {
    /// Exactly two fingers began touching the touchpad.
    Start,
    /// Two fingers moved by `(dx, dy)` in normalized virtual points
    /// (`dx > 0.0` is physical movement to the right; `dy > 0.0` is downward)
    /// over `dt` seconds, recorded at monotonic timestamp `at` (seconds).
    Move { dx: f32, dy: f32, dt: f32, at: f64 },
    /// The two-finger touch ended by lifting to fewer than two contacts.
    End { at: f64 },
    /// The gesture was cancelled (window lost focus or a 3rd+ finger touched).
    Cancel,
}

#[cfg(test)]
use std::cell::RefCell;

#[cfg(test)]
thread_local! {
    static TEST_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_EVENTS: RefCell<Vec<TouchpadEvent>> = const { RefCell::new(Vec::new()) };
}

/// Enables/disables the mock Precision Touchpad HID stream on the current test
/// thread and clears any queued test events.
#[cfg(test)]
pub fn set_test_active(active: bool) {
    TEST_ACTIVE.with(|cell| cell.set(active));
    TEST_EVENTS.with(|events| events.borrow_mut().clear());
}

/// Queues a mock Precision Touchpad HID event on the current test thread.
#[cfg(test)]
pub fn push_test_event(event: TouchpadEvent) {
    TEST_EVENTS.with(|events| events.borrow_mut().push(event));
}

/// Starts the platform touchpad listener (once per process on Windows) and
/// updates the focus flag so background swipes in other apps are ignored.
pub fn sync(ctx: &egui::Context, focused: bool) {
    #[cfg(all(windows, not(test)))]
    imp::sync(ctx, focused);
    #[cfg(not(all(windows, not(test))))]
    {
        let _ = (ctx, focused);
    }
}

/// Whether a live Precision Touchpad HID stream has been detected.
pub fn active() -> bool {
    #[cfg(test)]
    {
        TEST_ACTIVE.with(std::cell::Cell::get)
    }
    #[cfg(all(windows, not(test)))]
    {
        imp::active()
    }
    #[cfg(all(not(windows), not(test)))]
    {
        false
    }
}

/// Drains all two-finger HID events received since the last frame.
pub fn drain_events() -> Vec<TouchpadEvent> {
    #[cfg(test)]
    if TEST_ACTIVE.with(std::cell::Cell::get) {
        return TEST_EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()));
    }
    #[cfg(all(windows, not(test)))]
    {
        imp::drain_events()
    }
    #[cfg(not(all(windows, not(test))))]
    {
        Vec::new()
    }
}

#[cfg(all(windows, not(test)))]
mod imp {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, Once, OnceLock};
    use std::time::Instant;

    use windows::Win32::Devices::HumanInterfaceDevice::{
        HID_USAGE_DIGITIZER_TOUCH_PAD, HID_USAGE_GENERIC_X, HID_USAGE_GENERIC_Y,
        HID_USAGE_PAGE_DIGITIZER, HID_USAGE_PAGE_GENERIC, HIDP_CAPS, HIDP_STATUS_SUCCESS,
        HIDP_VALUE_CAPS, HidP_GetCaps, HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps,
        HidP_Input, PHIDP_PREPARSED_DATA,
    };
    use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::{
        GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
        RAWINPUTHEADER, RID_INPUT, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDI_PREPARSEDDATA,
        RIM_TYPEHID, RegisterRawInputDevices,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GIDC_REMOVAL, GetMessageW, HWND_MESSAGE,
        MSG, RegisterClassExW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT, WM_INPUT_DEVICE_CHANGE,
        WNDCLASSEXW,
    };
    use windows::core::PCWSTR;

    use super::TouchpadEvent;

    /// HID Digitizer Usage: Tip Switch (1 while finger touches pad, 0 on lift).
    const HID_USAGE_DIGITIZER_TIP_SWITCH: u16 = 0x42;
    /// HID Digitizer Usage: Confidence (1 for a finger, 0 for a palm).
    const HID_USAGE_DIGITIZER_CONFIDENCE: u16 = 0x47;
    /// HID Digitizer Usage: Contact Count (contacts described in this frame).
    const HID_USAGE_DIGITIZER_CONTACT_COUNT: u16 = 0x54;
    /// HID Digitizer Usage: Scan Time (100 us hardware ticks per frame).
    const HID_USAGE_DIGITIZER_SCAN_TIME: u16 = 0x56;
    /// Normalized virtual points across the full physical width of a touchpad
    /// (~100-120 mm, so ~14 mm travel is ~135 pt).
    const PAD_WIDTH_POINTS: f32 = 1000.0;
    /// Normalized virtual points across the full physical height of a touchpad.
    const PAD_HEIGHT_POINTS: f32 = 650.0;
    /// Cap queued HID events if the UI thread is momentarily paused.
    const MAX_QUEUED_EVENTS: usize = 512;

    static START: Once = Once::new();
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    static SEEN: AtomicBool = AtomicBool::new(false);
    static FOCUSED: AtomicBool = AtomicBool::new(false);
    static EVENTS: Mutex<Vec<TouchpadEvent>> = Mutex::new(Vec::new());
    static REPAINT_CTX: Mutex<Option<egui::Context>> = Mutex::new(None);

    fn now_secs() -> f64 {
        EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64()
    }

    struct DeviceState {
        preparsed: Vec<u8>,
        link_collections: u16,
        x_span: f32,
        y_span: f32,
        expected: u32,
        seen_slots: u32,
        frame_points: Vec<(f32, f32)>,
        frame_rejected: bool,
        frame_scan_time: Option<u32>,
        scan_time_mod: u64,
        prev_scan_time: Option<u32>,
        prev_wall_time: Option<f64>,
        hw_time: f64,
        tracking_two: bool,
        prev_centroid: Option<(f32, f32)>,
        prev_time: Option<f64>,
    }

    thread_local! {
        static RAW_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        static DEVICES: RefCell<HashMap<isize, DeviceState>> = RefCell::new(HashMap::new());
    }

    pub(super) fn sync(ctx: &egui::Context, focused: bool) {
        FOCUSED.store(focused, Ordering::Release);
        if let Ok(mut guard) = REPAINT_CTX.lock() {
            *guard = Some(ctx.clone());
        }
        START.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("zapfast-touchpad".into())
                .spawn(run_listener);
        });
    }

    pub(super) fn active() -> bool {
        SEEN.load(Ordering::Acquire)
    }

    pub(super) fn drain_events() -> Vec<TouchpadEvent> {
        EVENTS
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }

    fn push_event(event: TouchpadEvent) {
        if let Ok(mut queue) = EVENTS.lock() {
            if queue.len() >= MAX_QUEUED_EVENTS {
                // Never drop a terminal End/Cancel on overflow and leave the UI
                // stuck armed: discard the incomplete batch and cancel instead.
                queue.clear();
                queue.push(TouchpadEvent::Cancel);
            } else {
                queue.push(event);
            }
        }
        if let Ok(guard) = REPAINT_CTX.lock()
            && let Some(ctx) = guard.as_ref()
        {
            ctx.request_repaint();
        }
    }

    fn run_listener() {
        let class_name: Vec<u16> = "ZapFastTouchpadWatcher\0".encode_utf16().collect();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: HINSTANCE::default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: `wc` is a valid WNDCLASSEXW whose class name stays alive
        // for the duration of this thread.
        unsafe {
            if RegisterClassExW(&wc) == 0 {
                return;
            }
            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            ) else {
                return;
            };
            let device = RAWINPUTDEVICE {
                usUsagePage: HID_USAGE_PAGE_DIGITIZER,
                usUsage: HID_USAGE_DIGITIZER_TOUCH_PAD,
                dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
                hwndTarget: hwnd,
            };
            if RegisterRawInputDevices(&[device], std::mem::size_of::<RAWINPUTDEVICE>() as u32)
                .is_err()
            {
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = DispatchMessageW(&msg);
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_INPUT {
            handle_raw_input(HRAWINPUT(lparam.0 as *mut core::ffi::c_void));
        } else if msg == WM_INPUT_DEVICE_CHANGE {
            if wparam.0 as u32 == GIDC_REMOVAL {
                let key = lparam.0 as isize;
                DEVICES.with(|devices_cell| {
                    if let Some(state) = devices_cell.borrow_mut().remove(&key)
                        && state.tracking_two
                    {
                        push_event(TouchpadEvent::Cancel);
                    }
                });
            }
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn handle_raw_input(handle: HRAWINPUT) {
        let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
        let mut size = 0u32;
        // SAFETY: Querying required buffer size with `pdata = None`.
        let status = unsafe { GetRawInputData(handle, RID_INPUT, None, &mut size, header_size) };
        if status == u32::MAX || size < header_size {
            return;
        }
        RAW_BUF.with(|buf_cell| {
            let mut buf = buf_cell.borrow_mut();
            if buf.len() < size as usize {
                buf.resize(size as usize, 0);
            }
            let mut written = size;
            // SAFETY: `buf` has at least `size` bytes.
            let copied = unsafe {
                GetRawInputData(
                    handle,
                    RID_INPUT,
                    Some(buf.as_mut_ptr().cast()),
                    &mut written,
                    header_size,
                )
            };
            if copied == u32::MAX || (copied as usize) < std::mem::size_of::<RAWINPUTHEADER>() {
                return;
            }
            // SAFETY: `RAWINPUTHEADER` is at the start of `buf`.
            let header = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<RAWINPUTHEADER>()) };
            if header.dwType != RIM_TYPEHID.0 {
                return;
            }
            let hid_offset = std::mem::offset_of!(RAWINPUT, data);
            let raw_data_offset = hid_offset + 8; // dwSizeHid (4) + dwCount (4)
            if (copied as usize) < raw_data_offset {
                return;
            }
            let dw_size_hid = u32::from_ne_bytes([
                buf[hid_offset],
                buf[hid_offset + 1],
                buf[hid_offset + 2],
                buf[hid_offset + 3],
            ]) as usize;
            let dw_count = u32::from_ne_bytes([
                buf[hid_offset + 4],
                buf[hid_offset + 5],
                buf[hid_offset + 6],
                buf[hid_offset + 7],
            ]) as usize;
            if dw_size_hid == 0 || dw_count == 0 {
                return;
            }
            let total_hid = dw_size_hid.saturating_mul(dw_count);
            if raw_data_offset.saturating_add(total_hid) > copied as usize {
                return;
            }
            let mut report_buf = vec![0u8; dw_size_hid];
            DEVICES.with(|devices_cell| {
                let mut devices = devices_cell.borrow_mut();
                let key = header.hDevice.0 as isize;
                let state = match devices.entry(key) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let Some(loaded) = load_device(header.hDevice) else {
                            return;
                        };
                        entry.insert(loaded)
                    }
                };
                for idx in 0..dw_count {
                    let start = raw_data_offset + idx * dw_size_hid;
                    report_buf.copy_from_slice(&buf[start..start + dw_size_hid]);
                    process_report(state, &mut report_buf);
                }
            });
        });
    }

    fn load_device(device: HANDLE) -> Option<DeviceState> {
        let mut size = 0u32;
        // SAFETY: Querying preparsed data byte length for `device`.
        let status =
            unsafe { GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, None, &mut size) };
        if status == u32::MAX || size == 0 {
            return None;
        }
        let mut preparsed = vec![0u8; size as usize];
        let copied = unsafe {
            GetRawInputDeviceInfoW(
                Some(device),
                RIDI_PREPARSEDDATA,
                Some(preparsed.as_mut_ptr().cast()),
                &mut size,
            )
        };
        if copied == u32::MAX {
            return None;
        }
        let mut caps = HIDP_CAPS::default();
        let pp = PHIDP_PREPARSED_DATA(preparsed.as_mut_ptr() as isize);
        let caps_status = unsafe { HidP_GetCaps(pp, &mut caps) };
        if caps_status != HIDP_STATUS_SUCCESS {
            return None;
        }

        let mut x_span = 1000.0_f32;
        let mut y_span = 650.0_f32;
        let mut scan_time_mod = 65_536_u64;
        let mut cap_len = caps.NumberInputValueCaps;
        if cap_len > 0 {
            let mut value_caps = vec![HIDP_VALUE_CAPS::default(); cap_len as usize];
            let vc_status =
                unsafe { HidP_GetValueCaps(HidP_Input, value_caps.as_mut_ptr(), &mut cap_len, pp) };
            if vc_status == HIDP_STATUS_SUCCESS {
                for vc in &value_caps[..cap_len as usize] {
                    if vc.IsRange {
                        continue;
                    }
                    // SAFETY: `!vc.IsRange` guarantees the `NotRange` variant is active.
                    let usage = unsafe { vc.Anonymous.NotRange.Usage };
                    if vc.UsagePage == HID_USAGE_PAGE_GENERIC {
                        let span = (vc.LogicalMax - vc.LogicalMin) as f32;
                        if span > 10.0 {
                            if usage == HID_USAGE_GENERIC_X {
                                x_span = span;
                            } else if usage == HID_USAGE_GENERIC_Y {
                                y_span = span;
                            }
                        }
                    } else if vc.UsagePage == HID_USAGE_PAGE_DIGITIZER
                        && usage == HID_USAGE_DIGITIZER_SCAN_TIME
                        && vc.LogicalMax > 0
                    {
                        scan_time_mod = (vc.LogicalMax as u64).saturating_add(1);
                    }
                }
            }
        }

        Some(DeviceState {
            preparsed,
            link_collections: caps.NumberLinkCollectionNodes,
            x_span,
            y_span,
            expected: 0,
            seen_slots: 0,
            frame_points: Vec::with_capacity(5),
            frame_rejected: false,
            frame_scan_time: None,
            scan_time_mod,
            prev_scan_time: None,
            prev_wall_time: None,
            hw_time: now_secs(),
            tracking_two: false,
            prev_centroid: None,
            prev_time: None,
        })
    }

    fn process_report(state: &mut DeviceState, report: &mut [u8]) {
        SEEN.store(true, Ordering::Release);
        if !FOCUSED.load(Ordering::Acquire) {
            if state.tracking_two {
                state.tracking_two = false;
                state.prev_centroid = None;
                state.prev_time = None;
                push_event(TouchpadEvent::Cancel);
            }
            state.expected = 0;
            state.seen_slots = 0;
            state.frame_points.clear();
            return;
        }

        let pp = PHIDP_PREPARSED_DATA(state.preparsed.as_mut_ptr() as isize);
        let mut scan_time = 0u32;
        if unsafe {
            HidP_GetUsageValue(
                HidP_Input,
                HID_USAGE_PAGE_DIGITIZER,
                None,
                HID_USAGE_DIGITIZER_SCAN_TIME,
                &mut scan_time,
                pp,
                report,
            ) == HIDP_STATUS_SUCCESS
        } {
            state.frame_scan_time = Some(scan_time);
        }
        let mut contact_count = 0u32;
        let has_contact_count = unsafe {
            HidP_GetUsageValue(
                HidP_Input,
                HID_USAGE_PAGE_DIGITIZER,
                None,
                HID_USAGE_DIGITIZER_CONTACT_COUNT,
                &mut contact_count,
                pp,
                report,
            ) == HIDP_STATUS_SUCCESS
        };

        let remaining_contacts = if !has_contact_count {
            None
        } else if contact_count > 0 {
            Some(contact_count)
        } else if state.expected > state.seen_slots {
            Some(state.expected - state.seen_slots)
        } else {
            Some(0)
        };

        let mut packet_points = [(0.0_f32, 0.0_f32); 8];
        let mut packet_point_count = 0usize;
        let mut packet_rejected = false;
        let mut valid_collections = 0u32;
        let mut usages = [0u16; 16];
        for lc in 1..state.link_collections {
            let mut len = usages.len() as u32;
            let status = unsafe {
                HidP_GetUsages(
                    HidP_Input,
                    HID_USAGE_PAGE_DIGITIZER,
                    Some(lc),
                    usages.as_mut_ptr(),
                    &mut len,
                    pp,
                    report,
                )
            };
            if status == HIDP_STATUS_SUCCESS {
                valid_collections += 1;
                if remaining_contacts.is_some_and(|limit| valid_collections > limit) {
                    continue;
                }
                let active_usages = &usages[..len as usize];
                if active_usages.contains(&HID_USAGE_DIGITIZER_TIP_SWITCH) {
                    if !active_usages.contains(&HID_USAGE_DIGITIZER_CONFIDENCE) {
                        packet_rejected = true;
                    } else if packet_point_count < packet_points.len() {
                        let mut x = 0u32;
                        let mut y = 0u32;
                        let got_x = unsafe {
                            HidP_GetUsageValue(
                                HidP_Input,
                                HID_USAGE_PAGE_GENERIC,
                                Some(lc),
                                HID_USAGE_GENERIC_X,
                                &mut x,
                                pp,
                                report,
                            ) == HIDP_STATUS_SUCCESS
                        };
                        let got_y = unsafe {
                            HidP_GetUsageValue(
                                HidP_Input,
                                HID_USAGE_PAGE_GENERIC,
                                Some(lc),
                                HID_USAGE_GENERIC_Y,
                                &mut y,
                                pp,
                                report,
                            ) == HIDP_STATUS_SUCCESS
                        };
                        if got_x && got_y {
                            packet_points[packet_point_count] = (x as f32, y as f32);
                            packet_point_count += 1;
                        }
                    }
                }
            }
        }

        let slots = valid_collections.max(1);
        if !has_contact_count {
            state.frame_points.clear();
            state
                .frame_points
                .extend_from_slice(&packet_points[..packet_point_count]);
            state.frame_rejected = packet_rejected;
            complete_frame(state);
            return;
        }

        if contact_count > 0 {
            state.frame_points.clear();
            state
                .frame_points
                .extend_from_slice(&packet_points[..packet_point_count]);
            state.frame_rejected = packet_rejected;
            if contact_count <= slots {
                state.expected = 0;
                state.seen_slots = 0;
                complete_frame(state);
            } else {
                state.expected = contact_count;
                state.seen_slots = slots;
            }
        } else if state.expected > 0 {
            state
                .frame_points
                .extend_from_slice(&packet_points[..packet_point_count]);
            state.frame_rejected |= packet_rejected;
            state.seen_slots += slots;
            if state.seen_slots >= state.expected {
                state.expected = 0;
                state.seen_slots = 0;
                complete_frame(state);
            }
        } else {
            state.frame_points.clear();
            state
                .frame_points
                .extend_from_slice(&packet_points[..packet_point_count]);
            state.frame_rejected = packet_rejected;
            complete_frame(state);
        }
    }

    fn complete_frame(state: &mut DeviceState) {
        let wall_now = now_secs();
        let scan_time = state.frame_scan_time.take();
        if let (Some(curr), Some(prev)) = (scan_time, state.prev_scan_time)
            && state
                .prev_wall_time
                .is_some_and(|prev_wall| wall_now - prev_wall < 2.0)
        {
            let modulus = state.scan_time_mod.max(1);
            let delta_ticks = if curr >= prev {
                u64::from(curr - prev)
            } else {
                modulus
                    .saturating_sub(u64::from(prev))
                    .saturating_add(u64::from(curr))
            };
            let hw_dt = (delta_ticks as f64) * 0.0001;
            if hw_dt > 0.0 && hw_dt <= 2.0 {
                state.hw_time += hw_dt;
            } else if hw_dt > 2.0 {
                state.hw_time = wall_now;
            }
        } else {
            state.hw_time = wall_now;
        }
        state.prev_scan_time = scan_time;
        state.prev_wall_time = Some(wall_now);
        let now = state.hw_time;
        let rejected = std::mem::take(&mut state.frame_rejected);
        if state.frame_points.len() == 2 && !rejected {
            let (x0, y0) = state.frame_points[0];
            let (x1, y1) = state.frame_points[1];
            let centroid = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
            if state.tracking_two {
                if let Some((px, py)) = state.prev_centroid {
                    let dx = ((centroid.0 - px) / state.x_span) * PAD_WIDTH_POINTS;
                    let dy = ((centroid.1 - py) / state.y_span) * PAD_HEIGHT_POINTS;
                    let dt = state
                        .prev_time
                        .map(|prev| (now - prev).clamp(0.0, 0.5) as f32)
                        .unwrap_or(0.0);
                    if (dx != 0.0 || dy != 0.0) && dx.abs() < 250.0 && dy.abs() < 250.0 {
                        push_event(TouchpadEvent::Move {
                            dx,
                            dy,
                            dt,
                            at: now,
                        });
                    }
                }
                state.prev_centroid = Some(centroid);
                state.prev_time = Some(now);
            } else {
                state.tracking_two = true;
                state.prev_centroid = Some(centroid);
                state.prev_time = Some(now);
                push_event(TouchpadEvent::Start);
            }
        } else if state.tracking_two {
            state.tracking_two = false;
            state.prev_centroid = None;
            state.prev_time = None;
            if state.frame_points.len() > 2 || rejected {
                push_event(TouchpadEvent::Cancel);
            } else {
                push_event(TouchpadEvent::End { at: now });
            }
        }
    }
}
