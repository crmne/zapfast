//! Opens a local file whose opening must be seen to work, such as the log.
//!
//! `open::that_detached` reports success once a launcher starts, so on Linux
//! a `.log` file with no usable handler opened nothing and said nothing:
//! `xdg-open` outside GNOME and KDE runs the default application itself, and
//! runs a terminal program (Neovim is Omarchy's text editor) without a
//! terminal. Here each way of opening is waited for, and a failure moves on to
//! showing the file in its folder, so the reader always ends up somewhere, or
//! learns that nothing worked.

use std::path::Path;

#[derive(Debug, PartialEq)]
pub enum RevealError {
    Missing,
    Other(String),
}

/// Opens the containing folder, selecting the file when the platform supports it.
pub fn show_in_folder(path: &Path) -> Result<(), RevealError> {
    match path.metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(RevealError::Missing);
        }
        Err(error) => return Err(RevealError::Other(error.to_string())),
        Ok(metadata) if !metadata.is_file() => {
            return Err(RevealError::Other("The file is unavailable".into()));
        }
        Ok(_) => {}
    }
    #[cfg(target_os = "windows")]
    let result = explorer_command(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string());
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .status()
        .map_err(|error| error.to_string())
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err(format!("open failed ({status})"))
            }
        });
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    let result = linux::show_items(path);
    #[cfg(target_os = "android")]
    let result = crate::android::show_downloads();
    #[cfg(not(any(unix, target_os = "windows")))]
    let result: Result<(), String> = Err("Unsupported platform".into());
    result
        .or_else(|error| {
            let folder = path.parent().ok_or(error)?;
            #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
            let result = open::that_detached_with_timeout(folder, linux::LAUNCH_GRACE);
            #[cfg(not(all(unix, not(any(target_os = "macos", target_os = "android")))))]
            let result = open::that_detached(folder);
            result.map_err(|error| error.to_string())
        })
        .map_err(RevealError::Other)
}

#[cfg(target_os = "windows")]
fn explorer_command(path: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("explorer.exe");
    command.arg("/select,").arg(path);
    command
}

/// Opens `path` in its default application or, failing that, shows it in its
/// folder. Blocks for up to a few seconds per attempt, so call it off the
/// interface thread. The error names the file, so the reader can go there,
/// and says it in `locale`.
pub fn open_or_reveal(locale: crate::i18n::Locale, path: &Path) -> Result<(), String> {
    first_success(&attempts(path)).map_err(|error| {
        // Filled in one pass: a path is put in as it is, even when a folder
        // of it reads like a placeholder.
        crate::a11y::fill(
            &crate::i18n::gettext(
                locale,
                "Could not open {path}: {error}. Open it from its folder instead.",
            ),
            &[
                ("path", &path.display().to_string()),
                ("error", error.as_str()),
            ],
        )
    })
}

type Attempt<'a> = Box<dyn Fn() -> Result<(), String> + 'a>;

/// Runs the attempts in order and stops at the first that works; if none
/// does, the last error explains why.
fn first_success(attempts: &[Attempt<'_>]) -> Result<(), String> {
    let mut last = String::from("no way to open files was found");
    for attempt in attempts {
        match attempt() {
            Ok(()) => return Ok(()),
            Err(error) => {
                log::warn!("an open attempt failed: {error}");
                last = error;
            }
        }
    }
    Err(last)
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
fn attempts(path: &Path) -> Vec<Attempt<'_>> {
    use std::process::Command;
    let mut attempts: Vec<Attempt<'_>> = vec![
        // GLib launches the default application itself, in a terminal when
        // its desktop entry asks for one, and exits non-zero when it cannot.
        Box::new(move || linux::launch(Command::new("gio").arg("open").arg(path))),
        // The file manager, with the file selected.
        Box::new(move || linux::show_items(path)),
    ];
    if let Some(folder) = path.parent() {
        attempts.push(Box::new(move || {
            linux::launch(Command::new("xdg-open").arg(folder))
        }));
    }
    attempts
}

/// Another app opens the file. Android has no folders to fall back to.
#[cfg(target_os = "android")]
fn attempts(path: &Path) -> Vec<Attempt<'_>> {
    vec![Box::new(move || crate::android::open_file(path))]
}

/// macOS's `open` and Windows' `start` report a file nothing can open.
#[cfg(any(target_os = "macos", windows))]
fn attempts(path: &Path) -> Vec<Attempt<'_>> {
    let mut attempts: Vec<Attempt<'_>> = vec![Box::new(move || {
        open::that(path).map_err(|error| error.to_string())
    })];
    if let Some(folder) = path.parent() {
        attempts.push(Box::new(move || {
            open::that(folder).map_err(|error| error.to_string())
        }));
    }
    attempts
}

/// Opens the window's web links the way attachments and folders are opened.
///
/// eframe hands `ctx.open_url` to the `webbrowser` crate, which on Linux and
/// the BSDs starts the browser as a child of ZapFast and never waits for it,
/// so each clicked link left a defunct process behind until the app quit
/// (#446). This takes every `OpenUrl` out of the frame's output before eframe
/// sees it and queues it for [`Links`], which opens it with a launcher that is
/// reaped. Every link, from message bodies to egui's own `Hyperlink`, goes
/// through it. Windows has `SystemLinks` instead; macOS opens links through
/// the system, so it keeps eframe's own handling.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
pub struct DetachedLinks {
    waiting: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
impl egui::plugin::Plugin for DetachedLinks {
    fn debug_name(&self) -> &'static str {
        "zapfast-links"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        let mut waiting = self
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = waiting.len();
        output.platform_output.commands.retain(|command| {
            let egui::OutputCommand::OpenUrl(link) = command else {
                return true;
            };
            waiting.push(link.url.clone());
            false
        });
        if waiting.len() > before
            && let Some(root) = output.viewport_output.get_mut(&egui::ViewportId::ROOT)
        {
            // The next pass asks for the activation token.
            root.repaint_delay = std::time::Duration::ZERO;
        }
    }
}

/// Opens the links [`DetachedLinks`] queued, each with a fresh activation
/// token, so the compositor lets the browser take the focus (#1205).
///
/// On Wayland a browser that is already running is only brought forward by a
/// token from the window the click happened in, passed to the launcher in
/// `XDG_ACTIVATION_TOKEN` (and `DESKTOP_STARTUP_ID`, X11's name for it).
/// eframe asks for one and hands the answer back a frame or more later; a
/// link whose token does not come within [`Links::TOKEN_WAIT`] opens without.
/// The variables ZapFast itself was started with are never passed on: that
/// token was used up by its own window.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
pub struct Links {
    waiting: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    asked: Option<std::time::Instant>,
    open: fn(Vec<String>, Option<String>),
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
impl Default for Links {
    fn default() -> Self {
        Self {
            waiting: Default::default(),
            asked: None,
            open: |links, token| {
                // A launcher can take a moment to say whether it worked.
                std::thread::spawn(move || {
                    for link in links {
                        open_link(&link, token.as_deref());
                    }
                });
            },
        }
    }
}

/// What [`Links::step`] wants done this pass.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
#[derive(Debug, PartialEq)]
enum LinkStep {
    Idle,
    /// Ask the window for an activation token.
    Ask,
    /// Wait for the token this long at most.
    Wait(std::time::Duration),
    /// Open these links, with the token if one came.
    Open(Vec<String>, Option<String>),
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
impl Links {
    /// How long a link waits for its activation token. Compositors answer
    /// within a frame; one without the protocol never does.
    pub const TOKEN_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

    /// The plugin that queues this window's links for these.
    pub fn plugin(&self) -> DetachedLinks {
        DetachedLinks {
            waiting: std::sync::Arc::clone(&self.waiting),
        }
    }

    /// Asks for a token for waiting links, and opens them once it came or
    /// the wait is over. Call it from `eframe::App::logic` every pass.
    pub fn drive(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let token = frame.take_activation_token();
        match self.step(token, std::time::Instant::now()) {
            LinkStep::Idle => {}
            LinkStep::Ask => {
                frame.request_activation_token();
                ctx.request_repaint_after(Self::TOKEN_WAIT);
            }
            LinkStep::Wait(wait) => ctx.request_repaint_after(wait),
            LinkStep::Open(links, token) => (self.open)(links, token),
        }
    }

    fn step(&mut self, token: Option<String>, now: std::time::Instant) -> LinkStep {
        let mut waiting = self
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if waiting.is_empty() {
            // A token that came for nothing (or too late) is dropped.
            self.asked = None;
            return LinkStep::Idle;
        }
        let Some(asked) = self.asked else {
            self.asked = Some(now);
            return LinkStep::Ask;
        };
        let waited = now.saturating_duration_since(asked);
        if token.is_none() && waited < Self::TOKEN_WAIT {
            return LinkStep::Wait(Self::TOKEN_WAIT - waited);
        }
        if token.is_none() {
            log::debug!("no activation token came for a link; opening it without one");
        }
        self.asked = None;
        LinkStep::Open(std::mem::take(&mut *waiting), token)
    }
}

/// Opens a web link with the first launcher that works, handing it the
/// activation token, or none at all.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
fn open_link(link: &str, token: Option<&str>) {
    let attempts: Vec<Attempt<'_>> = open::commands(link)
        .into_iter()
        .map(|mut command| -> Attempt<'_> {
            // Its own process group, as a detached launcher has, so a Ctrl+C
            // in the terminal ZapFast was started from leaves the browser.
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            for name in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
                match token {
                    Some(token) => command.env(name, token),
                    None => command.env_remove(name),
                };
            }
            let command = std::cell::RefCell::new(command);
            Box::new(move || linux::launch(&mut command.borrow_mut()))
        })
        .collect();
    // The address may come from a message, so it is not logged.
    if let Err(error) = first_success(&attempts) {
        log::warn!("could not open a link: {error}");
    }
}

/// Opens the window's web links through the Windows shell.
///
/// eframe hands `ctx.open_url` to the `webbrowser` crate, which on Windows
/// starts the default browser's registered command itself and puts the address
/// where that command says `%1`. The command of a packaged browser such as
/// DuckDuckGo has no such place, because Windows passes it the address another
/// way, so the browser opened on its start page (#1497). This takes every
/// `OpenUrl` out of the frame's output before eframe sees it and asks the
/// shell to open the address, which works for both kinds.
#[cfg(target_os = "windows")]
pub struct SystemLinks {
    open: fn(Vec<String>),
}

#[cfg(target_os = "windows")]
impl Default for SystemLinks {
    fn default() -> Self {
        Self {
            open: |links| {
                // The shell can take a moment to start a browser.
                std::thread::spawn(move || windows_links::open(&links));
            },
        }
    }
}

#[cfg(target_os = "windows")]
impl egui::plugin::Plugin for SystemLinks {
    fn debug_name(&self) -> &'static str {
        "zapfast-links"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        let mut links = Vec::new();
        output.platform_output.commands.retain(|command| {
            let egui::OutputCommand::OpenUrl(link) = command else {
                return true;
            };
            // The shell would start a program or open a file just as well, so
            // it is only ever given a web or mail address.
            match crate::safety::external_url(&link.url) {
                Some(url) => links.push(url),
                None => log::warn!("a link that is no web or mail address was not opened"),
            }
            false
        });
        if !links.is_empty() {
            (self.open)(links);
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_links {
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR, w};

    /// Opens each address in the program Windows has for it. Call it on a
    /// thread of its own: it sets COM up for the shell there.
    pub(super) fn open(links: &[String]) {
        // SAFETY: balanced below when it succeeded.
        let com =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        for link in links {
            let file = HSTRING::from(link.as_str());
            let mut request = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                // The thread ends right after, so the shell must be done by
                // the time it returns.
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpVerb: w!("open"),
                lpFile: PCWSTR(file.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            // SAFETY: `request` and the strings it points to outlive the call.
            if let Err(error) = unsafe { ShellExecuteExW(&raw mut request) } {
                // The address may come from a message, so it is not logged.
                log::warn!("could not open a link: {error}");
            }
        }
        if com.is_ok() {
            // SAFETY: matches the successful call above, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
mod linux {
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// How long a launcher gets to fail. One still running by then is taken
    /// to have started the program: some launchers run it in the foreground.
    pub(super) const LAUNCH_GRACE: Duration = Duration::from_secs(3);

    /// Starts a launcher and waits up to [`LAUNCH_GRACE`] for its verdict.
    pub(super) fn launch(command: &mut Command) -> Result<(), String> {
        let program = command.get_program().to_string_lossy().into_owned();
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("{program}: {error}"))?;
        let deadline = Instant::now() + LAUNCH_GRACE;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => return Err(format!("{program} failed ({status})")),
                Ok(None) if Instant::now() >= deadline => {
                    // Still running: reap it whenever it ends so it leaves no
                    // zombie behind.
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok(());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(error) => return Err(format!("{program}: {error}")),
            }
        }
    }

    /// Asks the file manager to show the file selected in its folder.
    pub(super) fn show_items(path: &Path) -> Result<(), String> {
        let uri = file_uri(path);
        let connection = zbus::blocking::connection::Builder::session()
            .map_err(|error| error.to_string())?
            .method_timeout(LAUNCH_GRACE)
            .build()
            .map_err(|error| error.to_string())?;
        connection
            .call_method(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                Some("org.freedesktop.FileManager1"),
                "ShowItems",
                &(vec![uri.as_str()], ""),
            )
            .map(|_| ())
            .map_err(|error| format!("the file manager: {error}"))
    }

    /// A `file://` URI for an absolute path, percent-encoding every byte
    /// outside the characters a path segment may carry as they are.
    pub(super) fn file_uri(path: &Path) -> String {
        use std::fmt::Write;
        let mut uri = String::from("file://");
        for byte in path.as_os_str().as_encoded_bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                    uri.push(char::from(*byte));
                }
                _ => {
                    let _ = write!(uri, "%{byte:02X}");
                }
            }
        }
        uri
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[cfg(target_os = "windows")]
    #[test]
    fn explorer_selects_the_full_file_path() {
        let path = Path::new(r"C:\Users\Example User\Documents\lesson, 1.pptx");
        let command = explorer_command(path);
        assert_eq!(command.get_program(), "explorer.exe");
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, [std::ffi::OsStr::new("/select,"), path.as_os_str()]);
    }

    #[test]
    fn a_missing_attachment_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            show_in_folder(&dir.path().join("missing.pdf")),
            Err(RevealError::Missing)
        );
    }

    #[test]
    fn the_first_attempt_that_works_ends_the_chain() {
        let tried = Cell::new(0);
        let attempts: Vec<Attempt<'_>> = vec![
            Box::new(|| {
                tried.set(tried.get() + 1);
                Err("no handler".into())
            }),
            Box::new(|| {
                tried.set(tried.get() + 1);
                Ok(())
            }),
            Box::new(|| {
                tried.set(tried.get() + 1);
                Ok(())
            }),
        ];
        assert_eq!(first_success(&attempts), Ok(()));
        assert_eq!(tried.get(), 2, "the fallback ran and nothing after it");
    }

    #[test]
    fn when_nothing_works_the_last_reason_is_reported() {
        let attempts: Vec<Attempt<'_>> = vec![
            Box::new(|| Err("gio failed".into())),
            Box::new(|| Err("no file manager".into())),
        ];
        assert_eq!(first_success(&attempts), Err("no file manager".into()));
        assert!(first_success(&[]).is_err());
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    #[test]
    fn file_uris_escape_what_a_path_segment_cannot_carry() {
        use linux::file_uri;
        assert_eq!(
            file_uri(Path::new("/home/ada/.local/state/zapfast/zapfast.log")),
            "file:///home/ada/.local/state/zapfast/zapfast.log"
        );
        assert_eq!(
            file_uri(Path::new("/home/José Ω/a#b%c.log")),
            "file:///home/Jos%C3%A9%20%CE%A9/a%23b%25c.log"
        );
    }

    /// #1497: eframe never sees a link, and the shell never sees anything but
    /// a web or mail address.
    #[cfg(target_os = "windows")]
    #[test]
    fn links_open_through_the_shell_instead_of_eframe() {
        static OPENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        let ctx = egui::Context::default();
        ctx.add_plugin(SystemLinks {
            open: |links| OPENED.lock().unwrap().extend(links),
        });
        let mut output = ctx.run_ui(Default::default(), |ui| {
            for url in [
                "https://example.invalid/a?b=c&d=%25",
                "file:///C:/Windows/System32/calc.exe",
                r"C:\Windows\System32\calc.exe",
                "ms-settings:",
                "mailto:ada@example.invalid",
            ] {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
            ui.ctx().copy_text("kept".into());
        });
        output.textures_delta.clear();
        assert_eq!(
            *OPENED.lock().unwrap(),
            [
                "https://example.invalid/a?b=c&d=%25",
                "mailto:ada@example.invalid"
            ]
        );
        assert!(matches!(
            output.platform_output.commands.as_slice(),
            [egui::OutputCommand::CopyText(text)] if text == "kept"
        ));
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    #[test]
    fn links_are_queued_for_a_token_instead_of_opened_by_eframe() {
        let links = Links::default();
        let ctx = egui::Context::default();
        ctx.add_plugin(links.plugin());
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.ctx()
                .open_url(egui::OpenUrl::new_tab("https://example.invalid/a"));
            ui.ctx().copy_text("kept".into());
            ui.ctx()
                .open_url(egui::OpenUrl::same_tab("https://example.invalid/b"));
        });
        output.textures_delta.clear();
        assert_eq!(
            *links.waiting.lock().unwrap(),
            ["https://example.invalid/a", "https://example.invalid/b"]
        );
        // eframe sees no link to open itself; other commands pass through.
        assert!(matches!(
            output.platform_output.commands.as_slice(),
            [egui::OutputCommand::CopyText(text)] if text == "kept"
        ));
        assert_eq!(
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            std::time::Duration::ZERO,
            "the next pass asks for the token at once"
        );
    }

    /// #1205: a link waits for a fresh activation token, and opens without
    /// one if none comes in time.
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    #[test]
    fn links_open_with_their_token_or_after_the_wait() {
        use std::time::{Duration, Instant};
        let mut links = Links::default();
        let start = Instant::now();
        assert_eq!(links.step(None, start), LinkStep::Idle);

        links
            .waiting
            .lock()
            .unwrap()
            .push("https://example.invalid/a".into());
        assert_eq!(links.step(None, start), LinkStep::Ask);
        let soon = start + Duration::from_millis(100);
        assert_eq!(
            links.step(None, soon),
            LinkStep::Wait(Duration::from_millis(400))
        );
        assert_eq!(
            links.step(Some("token-1".into()), soon),
            LinkStep::Open(
                vec!["https://example.invalid/a".into()],
                Some("token-1".into())
            )
        );
        assert_eq!(links.step(None, soon), LinkStep::Idle);

        links
            .waiting
            .lock()
            .unwrap()
            .push("https://example.invalid/b".into());
        assert_eq!(links.step(None, soon), LinkStep::Ask);
        assert_eq!(
            links.step(None, soon + Links::TOKEN_WAIT),
            LinkStep::Open(vec!["https://example.invalid/b".into()], None)
        );
        // A token arriving after its links were opened is not kept for
        // the next ones.
        assert_eq!(links.step(Some("late".into()), soon), LinkStep::Idle);
    }

    /// A launcher's exit status decides: a failure is reported, a success
    /// or one still running after the grace period counts as opened.
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    #[test]
    fn a_launcher_is_judged_by_its_exit() {
        use linux::{LAUNCH_GRACE, launch};
        use std::process::Command;
        use std::time::{Duration, Instant};
        assert_eq!(launch(Command::new("sh").args(["-c", "exit 0"])), Ok(()));
        let failed = launch(Command::new("sh").args(["-c", "exit 4"])).unwrap_err();
        assert!(failed.starts_with("sh failed"), "{failed}");
        let missing = launch(&mut Command::new("zapfast-no-such-launcher")).unwrap_err();
        assert!(
            missing.starts_with("zapfast-no-such-launcher: "),
            "{missing}"
        );
        let started = Instant::now();
        assert_eq!(launch(Command::new("sh").args(["-c", "sleep 30"])), Ok(()));
        assert!(started.elapsed() < LAUNCH_GRACE + Duration::from_secs(2));
    }
}
