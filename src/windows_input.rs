//! Restore the Windows layout's text for Ctrl+Alt+Q, and the keyboard focus a
//! window loses while it opens.

use egui::{Event, Key, RawInput};
#[cfg(windows)]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetActiveWindow, GetFocus, GetKeyboardLayout, MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW, SetFocus,
    ToUnicodeEx, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_MENU,
};

#[cfg(windows)]
pub(super) fn restore_at(input: &mut RawInput) {
    restore_at_if(input, layout_types_at);
}

/// Gives the keyboard focus to `window` when it is this thread's active window
/// and nothing has the focus.
///
/// Opening maximized shows and hides the window before its first frame. The
/// hide takes the focus but leaves the window active, so showing it again
/// activates nothing and the focus stays empty. Windows then sends each key as
/// a system key, which types its character and also plays the error sound.
#[cfg(windows)]
pub(super) fn restore_focus(window: isize) {
    let window = window as windows_sys::Win32::Foundation::HWND;
    // SAFETY: these read and set this thread's own focus. A handle that is not
    // its active window is left alone.
    unsafe {
        if !window.is_null() && GetActiveWindow() == window && GetFocus().is_null() {
            SetFocus(window);
        }
    }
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
    use egui::Modifiers;

    /// An active window with no keyboard focus, as opening hidden and maximized
    /// leaves it, gets the focus back.
    #[cfg(windows)]
    #[test]
    fn an_active_window_without_the_keyboard_focus_gets_it_back() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SW_SHOW, ShowWindow, WS_EX_LAYERED, WS_OVERLAPPEDWINDOW,
        };
        use windows::core::w;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetActiveWindow;

        // SAFETY: the window is created, used and destroyed on this thread. A
        // layered window without attributes is never drawn.
        unsafe {
            let window = CreateWindowExW(
                WS_EX_LAYERED,
                w!("STATIC"),
                w!("focus test"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(window, SW_SHOW);
            SetActiveWindow(window.0);
            // Whether hiding a window takes its focus depends on the desktop:
            // CI's keeps it. Dropping it here gives the same state everywhere.
            SetFocus(std::ptr::null_mut());
            assert_eq!(GetActiveWindow(), window.0, "the window is active");
            assert!(GetFocus().is_null(), "and nothing has the focus");

            restore_focus(window.0 as isize);
            assert_eq!(GetFocus(), window.0);

            DestroyWindow(window).unwrap();
        }
    }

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
}
