//! The desktop's colour scheme and accent on Linux.
//!
//! winit reports no system theme on X11 and none on most Wayland desktops,
//! so "Follow system" always stayed dark (#483). The desktop portal publishes
//! the preference as `org.freedesktop.appearance color-scheme` on GNOME, KDE
//! and inside Flatpak. A thread of its own reads it and follows its change
//! signal, waking the window only when the answer changes, so a slow or
//! absent session bus never holds up the window and nothing polls.
//! Spotifast reads it the same way.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use zbus::zvariant::{OwnedValue, Value};

const UNKNOWN: u8 = 0;
const DARK: u8 = 1;
const LIGHT: u8 = 2;

const NAMESPACE: &str = "org.freedesktop.appearance";
const ACCENT: &str = "accent-color";
const KEY: &str = "color-scheme";

/// The latest preference the portal reported.
#[derive(Clone, Default)]
pub struct SystemAppearance {
    // Opaque RGBA, with zero reserved for no accent.
    accent: Arc<AtomicU32>,
    scheme: Arc<AtomicU8>,
}

impl SystemAppearance {
    /// Starts following the portal; `wake` runs whenever the answer changes.
    pub fn spawn(wake: impl Fn() + Send + 'static) -> Self {
        let appearance = Self::default();
        let shared = appearance.clone();
        let spawned = std::thread::Builder::new()
            .name("zapfast-appearance".to_owned())
            .spawn(move || {
                if let Err(error) = watch(&shared, &wake) {
                    log::debug!("the desktop's colour scheme is unavailable: {error}");
                }
            });
        if let Err(error) = spawned {
            log::warn!("unable to watch the desktop's colour scheme: {error}");
        }
        appearance
    }

    /// A desktop that always prefers `dark`, for tests elsewhere.
    #[cfg(test)]
    pub fn fixed(dark: bool) -> Self {
        Self {
            scheme: Arc::new(AtomicU8::new(if dark { DARK } else { LIGHT })),
            ..Self::default()
        }
    }

    pub fn accent(&self) -> Option<egui::Color32> {
        let [r, g, b, a] = self.accent.load(Ordering::Relaxed).to_be_bytes();
        (a != 0).then(|| egui::Color32::from_rgb(r, g, b))
    }

    fn update(&self, key: &str, value: &Value<'_>, wake: &dyn Fn()) {
        match key {
            KEY => {
                if let Some(value) = color_scheme(value) {
                    publish(&self.scheme, value, wake);
                }
            }
            ACCENT => {
                let next = accent_rgb(value).unwrap_or_default();
                if self.accent.swap(next, Ordering::Relaxed) != next {
                    wake();
                }
            }
            _ => {}
        }
    }

    #[cfg(test)]
    pub fn with_accent(self) -> Self {
        self.update(ACCENT, &Value::from((1.0_f64, 0.0_f64, 0.0_f64)), &|| {});
        self
    }

    /// Whether the desktop prefers dark, once the portal has answered.
    pub fn dark(&self) -> Option<bool> {
        match self.scheme.load(Ordering::Relaxed) {
            DARK => Some(true),
            LIGHT => Some(false),
            _ => None,
        }
    }
}

// The portal uses an out-of-range triple when no accent is set.
fn accent_rgb(value: &Value<'_>) -> Option<u32> {
    let fields = match value {
        Value::Value(inner) => return accent_rgb(inner),
        Value::Structure(rgb) => rgb.fields(),
        _ => return None,
    };
    let [Value::F64(r), Value::F64(g), Value::F64(b)] = fields else {
        return None;
    };
    let channel = |v: f64| (0.0..=1.0).contains(&v).then(|| (v * 255.0).round() as u8);
    Some(u32::from_be_bytes([
        channel(*r)?,
        channel(*g)?,
        channel(*b)?,
        255,
    ]))
}

fn watch(appearance: &SystemAppearance, wake: &dyn Fn()) -> zbus::Result<()> {
    let connection = zbus::blocking::Connection::session()?;
    let proxy = zbus::blocking::Proxy::new(
        &connection,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )?;
    // Subscribe before reading, so a change in between is not missed.
    let changes = proxy.receive_signal_with_args("SettingChanged", &[(0, NAMESPACE)])?;
    // `ReadOne` arrived in version 2 of the interface; `Read` wraps the
    // same answer in one more variant.
    for key in [KEY, ACCENT] {
        let current: zbus::Result<OwnedValue> = proxy
            .call("ReadOne", &(NAMESPACE, key))
            .or_else(|_| proxy.call("Read", &(NAMESPACE, key)));
        if let Ok(value) = current {
            appearance.update(key, &value, wake);
        }
    }
    for message in changes {
        let Ok((namespace, key, value)) =
            message.body().deserialize::<(String, String, OwnedValue)>()
        else {
            continue;
        };
        if namespace == NAMESPACE {
            appearance.update(&key, &value, wake);
        }
    }
    Ok(())
}

fn publish(scheme: &AtomicU8, value: u32, wake: &dyn Fn()) {
    let next = stored(value);
    if scheme.swap(next, Ordering::Relaxed) != next {
        wake();
    }
}

/// The portal's value: 1 prefers dark, 2 prefers light, 0 states no
/// preference, which desktops draw light.
fn stored(value: u32) -> u8 {
    if value == 1 { DARK } else { LIGHT }
}

/// Unwraps the number from the one or two variants it arrives in.
fn color_scheme(value: &Value<'_>) -> Option<u32> {
    match value {
        Value::U32(value) => Some(*value),
        Value::Value(inner) => color_scheme(inner),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_changes_and_resets_wake_only_once() {
        let appearance = SystemAppearance::default();
        let count = std::cell::Cell::new(0);
        let wake = || count.set(count.get() + 1);
        let rgb = Value::from((0.0_f64, 0.5_f64, 1.0_f64));
        appearance.update(ACCENT, &rgb, &wake);
        appearance.update(ACCENT, &Value::Value(Box::new(rgb)), &wake);
        assert_eq!(
            appearance.accent(),
            Some(egui::Color32::from_rgb(0, 128, 255))
        );
        for bad in [-1.0, 1.1, f64::NAN] {
            appearance.update(ACCENT, &Value::from((bad, 0.0_f64, 0.0_f64)), &wake);
            assert_eq!(appearance.accent(), None);
        }
        assert_eq!(count.get(), 2);
    }

    #[test]
    fn the_portals_answer_is_read_through_either_wrapping() {
        assert_eq!(color_scheme(&Value::U32(1)), Some(1));
        assert_eq!(
            color_scheme(&Value::Value(Box::new(Value::U32(2)))),
            Some(2)
        );
        assert_eq!(color_scheme(&Value::Str("dark".into())), None);
    }

    #[test]
    fn no_preference_is_drawn_light() {
        assert_eq!(stored(1), DARK);
        assert_eq!(stored(2), LIGHT);
        assert_eq!(stored(0), LIGHT);
    }

    #[test]
    fn a_change_wakes_the_window_once() {
        let scheme = AtomicU8::new(UNKNOWN);
        let woken = std::cell::Cell::new(0);
        let wake = || woken.set(woken.get() + 1);
        publish(&scheme, 1, &wake);
        publish(&scheme, 1, &wake);
        publish(&scheme, 2, &wake);
        assert_eq!(woken.get(), 2);
        let appearance = SystemAppearance {
            scheme: Arc::new(AtomicU8::new(scheme.load(Ordering::Relaxed))),
            ..SystemAppearance::default()
        };
        assert_eq!(appearance.dark(), Some(false));
    }

    /// Reads the running desktop's portal. Needs a session bus with
    /// xdg-desktop-portal, so it only runs when asked for.
    #[test]
    #[ignore]
    fn the_desktop_portal_answers() {
        let appearance = SystemAppearance::spawn(|| {});
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while appearance.dark().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            appearance.dark().is_some(),
            "the portal gave no colour scheme"
        );
    }
}
