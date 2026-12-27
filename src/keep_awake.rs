//! Keeps the computer from falling asleep during a call (#1677).
//!
//! A call needs no key press and no mouse for as long as it lasts, which is
//! just what a desktop's idle timer waits for. While one is up, the platform
//! is asked not to suspend, and in a video call not to turn the screen off
//! either. Closing the lid or choosing to suspend still works.
//!
//! - Linux: the desktop's `org.freedesktop.ScreenSaver` (GNOME, KDE, Xfce,
//!   hypridle), or the portal where that is out of reach, as in Flatpak. It
//!   makes no difference between the computer and the screen. logind's idle
//!   lock comes on top, for systems that suspend by themselves.
//! - Windows: `SetThreadExecutionState`.
//! - macOS: an `NSProcessInfo` activity.
//!
//! Every one of these ends with the thread or the connection that asked, so
//! a crash cannot leave the computer awake. The request lives on a thread of
//! its own: D-Bus may take its time, and Windows ties it to the thread.

use std::sync::mpsc::{Receiver, Sender, channel};

/// What stays awake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awake {
    /// The computer; the screen may turn off.
    Computer,
    /// The computer and its screen.
    Screen,
}

/// What the desktop shows as the reason, where it shows one.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const REASON: &str = "Call in progress";

/// What is kept awake now, if anything.
pub struct KeepAwake {
    /// Whether the platform is really asked. Off in tests and demos.
    real: bool,
    current: Option<Awake>,
    /// Dropping it ends the request.
    request: Option<Sender<()>>,
}

impl Default for KeepAwake {
    /// Asks nothing of the platform: what tests and demos get.
    fn default() -> Self {
        Self::new(false)
    }
}

impl KeepAwake {
    /// `real` is ignored in tests, which leave the desktop alone.
    pub fn new(real: bool) -> Self {
        Self {
            real: real && !cfg!(test),
            current: None,
            request: None,
        }
    }

    /// What is kept awake, or would be in a test or a demo.
    pub fn current(&self) -> Option<Awake> {
        self.current
    }

    /// Keeps `awake` awake, or lets the computer sleep again when `None`.
    /// Asking for what already holds does nothing, so this can be called
    /// every frame.
    pub fn set(&mut self, awake: Option<Awake>) {
        if self.current == awake {
            return;
        }
        self.current = awake;
        // The new request starts before the old one ends.
        let request = awake.filter(|_| self.real).and_then(start);
        self.request = request;
    }
}

fn start(awake: Awake) -> Option<Sender<()>> {
    let (request, ended) = channel();
    std::thread::Builder::new()
        .name("keep-awake".into())
        .spawn(move || hold(awake, &ended))
        .inspect_err(|error| log::warn!("could not keep the computer awake: {error}"))
        .ok()?;
    Some(request)
}

/// Returns once the request is dropped.
fn wait(ended: &Receiver<()>) {
    let _ = ended.recv();
}

#[cfg(target_os = "linux")]
fn hold(awake: Awake, ended: &Receiver<()>) {
    // Held by an open file: dropping it lets go.
    let idle = linux::logind();
    let desktop = linux::ScreenSaver::inhibit()
        .map(linux::Desktop::ScreenSaver)
        .or_else(|error| {
            log::debug!("no screen saver service to keep awake: {error}");
            linux::portal(awake).map(linux::Desktop::Portal)
        });
    if let (Err(logind), Err(desktop)) = (&idle, &desktop) {
        log::warn!("could not keep the computer awake: {desktop}; {logind}");
    }
    wait(ended);
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;

    use zbus::blocking::Connection;
    use zbus::zvariant::{OwnedFd, OwnedObjectPath, Value};

    use super::{Awake, REASON};

    /// The desktop's request. Each ends with its connection.
    pub enum Desktop {
        ScreenSaver(#[allow(dead_code)] ScreenSaver),
        Portal(#[allow(dead_code)] Connection),
    }

    pub struct ScreenSaver {
        connection: Connection,
        cookie: u32,
    }

    impl ScreenSaver {
        const NAME: &str = "org.freedesktop.ScreenSaver";
        const PATH: &str = "/org/freedesktop/ScreenSaver";

        pub fn inhibit() -> zbus::Result<Self> {
            let connection = Connection::session()?;
            let cookie = connection
                .call_method(
                    Some(Self::NAME),
                    Self::PATH,
                    Some(Self::NAME),
                    "Inhibit",
                    &("ZapFast", REASON),
                )?
                .body()
                .deserialize()?;
            Ok(Self { connection, cookie })
        }
    }

    impl Drop for ScreenSaver {
        fn drop(&mut self) {
            // A service that does not watch its callers needs to be told.
            let _ = self.connection.call_method(
                Some(Self::NAME),
                Self::PATH,
                Some(Self::NAME),
                "UnInhibit",
                &self.cookie,
            );
        }
    }

    /// The desktop portal, which a sandbox always reaches.
    pub fn portal(awake: Awake) -> zbus::Result<Connection> {
        const SUSPEND: u32 = 4;
        const IDLE: u32 = 8;
        let flags = match awake {
            Awake::Computer => SUSPEND,
            Awake::Screen => SUSPEND | IDLE,
        };
        let connection = Connection::session()?;
        let _request: OwnedObjectPath = connection
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.Inhibit"),
                "Inhibit",
                &("", flags, HashMap::from([("reason", Value::from(REASON))])),
            )?
            .body()
            .deserialize()?;
        Ok(connection)
    }

    /// logind's idle lock, which holds while the returned file is open.
    pub fn logind() -> zbus::Result<OwnedFd> {
        Connection::system()?
            .call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                "Inhibit",
                &("idle", "ZapFast", REASON, "block"),
            )?
            .body()
            .deserialize()
    }
}

#[cfg(windows)]
fn hold(awake: Awake, ended: &Receiver<()>) {
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };
    let state = match awake {
        Awake::Computer => ES_SYSTEM_REQUIRED,
        Awake::Screen => ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
    };
    // SAFETY: takes flags and touches no memory of ours.
    if unsafe { SetThreadExecutionState(ES_CONTINUOUS | state) } == 0 {
        log::warn!("could not keep the computer awake");
    }
    wait(ended);
    // SAFETY: as above; this clears what the thread asked for.
    unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
}

#[cfg(target_os = "macos")]
fn hold(awake: Awake, ended: &Receiver<()>) {
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
    let options = match awake {
        Awake::Computer => NSActivityOptions::UserInitiated,
        Awake::Screen => {
            NSActivityOptions::UserInitiated | NSActivityOptions::IdleDisplaySleepDisabled
        }
    };
    objc2::rc::autoreleasepool(|_| {
        let process = NSProcessInfo::processInfo();
        let activity =
            process.beginActivityWithOptions_reason(options, &NSString::from_str(REASON));
        wait(ended);
        // SAFETY: the activity this same call began, ended once.
        unsafe { process.endActivity(&activity) };
    });
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn hold(_awake: Awake, ended: &Receiver<()>) {
    wait(ended);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_never_ask_the_desktop() {
        let mut awake = KeepAwake::new(true);
        awake.set(Some(Awake::Screen));
        assert_eq!(awake.current(), Some(Awake::Screen));
        assert!(awake.request.is_none());
        awake.set(None);
        assert_eq!(awake.current(), None);
    }

    #[test]
    fn dropping_the_request_ends_its_thread() {
        let (request, ended) = channel();
        let waiting = std::thread::spawn(move || wait(&ended));
        drop(request);
        waiting.join().expect("the thread ends");
    }
}
