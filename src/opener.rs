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
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = linux::show_items(path);
    #[cfg(not(any(unix, target_os = "windows")))]
    let result: Result<(), String> = Err("Unsupported platform".into());
    result
        .or_else(|error| {
            let folder = path.parent().ok_or(error)?;
            #[cfg(all(unix, not(target_os = "macos")))]
            let result = linux::open_with_timeout(folder);
            #[cfg(not(all(unix, not(target_os = "macos"))))]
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

/// Opens `path` in the desktop's default application without blocking the
/// caller, restoring the host XDG environment when running inside an isolated
/// test profile.
pub fn open_detached(path: &Path) -> Result<(), String> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux::open_detached(path)
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        open::that_detached(path).map_err(|error| error.to_string())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn attempts(path: &Path) -> Vec<Attempt<'_>> {
    use std::process::Command;
    let mut attempts: Vec<Attempt<'_>> = vec![
        // GLib launches the default application itself, in a terminal when
        // its desktop entry asks for one, and exits non-zero when it cannot.
        Box::new(move || {
            let mut command = Command::new("gio");
            command.arg("open").arg(path);
            linux::configure_external_command(&mut command);
            linux::launch(&mut command)
        }),
        // The file manager, with the file selected.
        Box::new(move || linux::show_items(path)),
    ];
    if let Some(folder) = path.parent() {
        attempts.push(Box::new(move || {
            let mut command = Command::new("xdg-open");
            command.arg(folder);
            linux::configure_external_command(&mut command);
            linux::launch(&mut command)
        }));
    }
    attempts
}

/// macOS's `open` and Windows' `start` report a file nothing can open.
#[cfg(not(all(unix, not(target_os = "macos"))))]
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
/// through it. macOS and Windows open links through the system without a
/// child process, so they keep eframe's own handling.
#[cfg(all(unix, not(target_os = "macos")))]
pub struct DetachedLinks {
    waiting: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

#[cfg(all(unix, not(target_os = "macos")))]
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
#[cfg(all(unix, not(target_os = "macos")))]
pub struct Links {
    waiting: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    asked: Option<std::time::Instant>,
    open: fn(Vec<String>, Option<String>),
}

#[cfg(all(unix, not(target_os = "macos")))]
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
#[cfg(all(unix, not(target_os = "macos")))]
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

#[cfg(all(unix, not(target_os = "macos")))]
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
#[cfg(all(unix, not(target_os = "macos")))]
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
            linux::configure_external_command(&mut command);
            let command = std::cell::RefCell::new(command);
            Box::new(move || linux::launch(&mut command.borrow_mut()))
        })
        .collect();
    // The address may come from a message, so it is not logged.
    if let Err(error) = first_success(&attempts) {
        log::warn!("could not open a link: {error}");
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod linux {
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// How long a launcher gets to fail. One still running by then is taken
    /// to have started the program: some launchers run it in the foreground.
    pub(super) const LAUNCH_GRACE: Duration = Duration::from_secs(3);

    const HOST_XDG_VARS: [(&str, &str); 5] = [
        ("WHATSAPPRUST_HOST_XDG_CONFIG_HOME", "XDG_CONFIG_HOME"),
        ("WHATSAPPRUST_HOST_XDG_DATA_HOME", "XDG_DATA_HOME"),
        ("WHATSAPPRUST_HOST_XDG_STATE_HOME", "XDG_STATE_HOME"),
        ("WHATSAPPRUST_HOST_XDG_CACHE_HOME", "XDG_CACHE_HOME"),
        ("WHATSAPPRUST_HOST_XDG_RUNTIME_DIR", "XDG_RUNTIME_DIR"),
    ];

    /// Restores the host desktop's XDG variables on an external application
    /// command when running inside `scripts/run-test-profile.sh`, so launched
    /// apps (Dolphin, browsers) inherit the user's desktop theme and profile
    /// instead of the isolated test profile's empty directories.
    pub(super) fn configure_external_command(command: &mut Command) {
        configure_external_command_with(command, |key| std::env::var_os(key));
    }

    pub(super) fn configure_external_command_with(
        command: &mut Command,
        env: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) {
        if env("WHATSAPPRUST_HOST_XDG_ACTIVE").as_deref() != Some(std::ffi::OsStr::new("1")) {
            return;
        }
        command.env_remove("WHATSAPPRUST_HOST_XDG_ACTIVE");
        for (host_key, xdg_key) in HOST_XDG_VARS {
            command.env_remove(host_key);
            match env(host_key) {
                Some(value) if !value.is_empty() => {
                    command.env(xdg_key, value);
                }
                _ => {
                    command.env_remove(xdg_key);
                }
            }
        }
    }

    /// Spawns the first working desktop launcher without blocking the caller.
    pub(super) fn open_detached(path: &Path) -> Result<(), String> {
        let mut last = String::from("no desktop launcher was found");
        for mut command in open::commands(path) {
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            configure_external_command(&mut command);
            let program = command.get_program().to_string_lossy().into_owned();
            match command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok(());
                }
                Err(error) => last = format!("{program}: {error}"),
            }
        }
        Err(last)
    }

    /// Runs the desktop's folder launchers with [`LAUNCH_GRACE`] fallback.
    pub(super) fn open_with_timeout(path: &Path) -> Result<(), String> {
        let attempts: Vec<super::Attempt<'_>> = open::commands(path)
            .into_iter()
            .map(|mut command| -> super::Attempt<'_> {
                std::os::unix::process::CommandExt::process_group(&mut command, 0);
                configure_external_command(&mut command);
                let command = std::cell::RefCell::new(command);
                Box::new(move || launch(&mut command.borrow_mut()))
            })
            .collect();
        super::first_success(&attempts)
    }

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

    #[cfg(all(unix, not(target_os = "macos")))]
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

    #[cfg(all(unix, not(target_os = "macos")))]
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
    #[cfg(all(unix, not(target_os = "macos")))]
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
    #[cfg(all(unix, not(target_os = "macos")))]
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

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn external_commands_restore_host_xdg_only_when_test_profile_is_active() {
        use std::collections::HashMap;
        use std::ffi::{OsStr, OsString};
        use std::process::Command;

        let mut normal = Command::new("dolphin");
        linux::configure_external_command_with(&mut normal, |_| None);
        assert_eq!(normal.get_envs().count(), 0);

        let vars = HashMap::from([
            ("WHATSAPPRUST_HOST_XDG_ACTIVE", OsString::from("1")),
            ("WHATSAPPRUST_HOST_XDG_CONFIG_HOME", OsString::from("")),
            (
                "WHATSAPPRUST_HOST_XDG_RUNTIME_DIR",
                OsString::from("/run/user/1000"),
            ),
        ]);
        let mut isolated = Command::new("dolphin");
        linux::configure_external_command_with(&mut isolated, |key| vars.get(key).cloned());
        let envs: HashMap<&OsStr, Option<&OsStr>> = isolated.get_envs().collect();
        assert_eq!(envs.get(OsStr::new("XDG_CONFIG_HOME")), Some(&None));
        assert_eq!(envs.get(OsStr::new("XDG_DATA_HOME")), Some(&None));
        assert_eq!(
            envs.get(OsStr::new("XDG_RUNTIME_DIR")),
            Some(&Some(OsStr::new("/run/user/1000")))
        );
        assert_eq!(
            envs.get(OsStr::new("WHATSAPPRUST_HOST_XDG_ACTIVE")),
            Some(&None)
        );
    }
}
