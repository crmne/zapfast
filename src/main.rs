//! Desktop entry point.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use zapfast::{animation, app, backend, paths, settings, single_instance, video};

use clap::Parser;

// Its Windows-only part needs Win32; the event rewrite is tested everywhere.
#[cfg(any(windows, test))]
mod windows_input;

/// A fast, native WhatsApp client.
#[derive(Debug, Parser)]
#[command(name = "zapfast", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Control>,
    /// Log more from the WhatsApp library.
    #[arg(short, long)]
    verbose: bool,
    /// Start in the tray without opening a window, when the tray is available
    /// and ZapFast keeps running in the background. For login autostart.
    #[arg(long)]
    start_hidden: bool,

    /// Start with offline sample chats.
    #[cfg(feature = "demo")]
    #[arg(long)]
    demo: bool,

    /// Prepare an offline, scripted tour. Press Space to play or replay it.
    #[cfg(feature = "demo")]
    #[arg(long, conflicts_with = "demo_page")]
    demo_tour: bool,

    /// Start the tour automatically after this many milliseconds.
    #[cfg(feature = "demo")]
    #[arg(long, requires = "demo_tour", value_name = "MS")]
    demo_tour_delay: Option<u64>,

    /// Save pointer and shortcut timing for video captions (demo tour only).
    #[cfg(feature = "demo")]
    #[arg(long, requires = "demo_tour", value_name = "PATH")]
    demo_tour_events: Option<std::path::PathBuf>,

    /// Which tour to play: `launch` (41 seconds), `whats-new` (what 0.16
    /// added, 86 seconds), `calls` (39 seconds; `ZAPFAST_DEMO_CALL_FEEDS`
    /// puts video clips in its call tiles) or `whats-new-21` (what 0.21
    /// added, 49 seconds). `ZAPFAST_DEMO_FONT=inter` draws any tour in the
    /// bundled Inter.
    #[cfg(feature = "demo")]
    #[arg(
        long,
        requires = "demo_tour",
        value_name = "NAME",
        default_value = "launch",
        value_parser = clap::builder::PossibleValuesParser::new(zapfast::demo::tour::Script::NAMES),
    )]
    demo_tour_script: String,

    /// Play the tour at once on a virtual clock, save every frame as a PNG in
    /// this directory, and quit when it ends.
    #[cfg(feature = "demo")]
    #[arg(
        long,
        requires = "demo_tour",
        conflicts_with = "demo_tour_delay",
        value_name = "DIR"
    )]
    demo_tour_frames: Option<std::path::PathBuf>,

    /// Frames per second for `--demo-tour-frames` (default 30).
    #[cfg(feature = "demo")]
    #[arg(long, requires = "demo_tour_frames", value_name = "FPS", value_parser = clap::value_parser!(u32).range(1..=120))]
    demo_fps: Option<u32>,

    /// Preview macOS content layout on another platform (demo only).
    #[cfg(feature = "demo")]
    #[arg(long, requires = "demo")]
    demo_macos: bool,

    /// Draw ZapFast's own title bar and window buttons, as Settings >
    /// Appearance > Custom title bar does, on Windows and Linux (demo only).
    #[cfg(feature = "demo")]
    #[arg(long, conflicts_with = "demo_macos")]
    demo_titlebar: bool,

    /// Demo view: `chat`, `phone-menu`, `empty`, `settings`, `login`,
    /// `pair`, `shortcuts`, `about`, `info`, `mention`, `voice-presence`, `light`, or a comma-separated
    /// mix such as `chat,light`.
    #[cfg(feature = "demo")]
    #[arg(long)]
    demo_page: Option<String>,

    /// Save the demo window as a PNG and exit. Implies `--demo`.
    #[cfg(feature = "demo")]
    #[arg(long, value_name = "PATH")]
    demo_shot: Option<std::path::PathBuf>,
    /// Screenshot window size as WxH logical points.
    #[arg(long, value_name = "WxH")]
    demo_size: Option<String>,

    /// A number, a `wa.me` link, or a `whatsapp://` URI naming the chat to
    /// open. Brings the running copy's window forward on that chat.
    #[arg(value_name = "TARGET")]
    target: Option<String>,

    /// Delay before taking the screenshot, in milliseconds.
    #[cfg(feature = "demo")]
    #[arg(long, value_name = "MS", default_value_t = 1500)]
    demo_shot_delay: u64,

    /// Hold a synthetic pointer at `X,Y` (logical points) to capture hover
    /// states in demo screenshots without moving the real cursor.
    #[cfg(feature = "demo")]
    #[arg(long, value_name = "X,Y")]
    demo_hover: Option<String>,
}

#[derive(Debug, clap::Subcommand)]
enum Control {
    /// Reload palettes in an already-running ZapFast without showing its window.
    ReloadThemes,
    /// Quit an already-running ZapFast, which closing its window leaves in the tray.
    Quit,
}

impl Control {
    /// The request the running copy is sent.
    fn verb(&self) -> &'static str {
        match self {
            Control::ReloadThemes => "reload-themes",
            Control::Quit => "quit",
        }
    }
}

/// The exit code and the line for stderr after `command` was sent. Quitting
/// when nothing runs is what was asked for, so it succeeds quietly; a copy
/// too old to take the request is left running, with a pointer to its tray.
fn control(command: &Control, sent: single_instance::Sent) -> (i32, Option<String>) {
    use single_instance::Sent;
    match (command, sent) {
        (_, Sent::Taken) | (Control::Quit, Sent::NotRunning) => (0, None),
        (Control::ReloadThemes, Sent::NotRunning) => (
            1,
            Some("ZapFast is not running, so there are no themes to reload.".to_owned()),
        ),
        (Control::ReloadThemes, Sent::Older) => (
            1,
            Some("The running ZapFast is too old to reload themes from the command line.".to_owned()),
        ),
        (Control::Quit, Sent::Older) => (
            1,
            Some(
                "The running ZapFast is too old to quit from the command line; use Quit in its tray menu."
                    .to_owned(),
            ),
        ),
        (_, Sent::Failed(error)) => (1, Some(format!("Could not reach the running ZapFast: {error}"))),
    }
}

/// Default log filter, used when `RUST_LOG` is unset.
///
/// `fastframe_fonts` logs, once at startup, which installed face draws each
/// script Inter lacks, which is what a report of odd Arabic or CJK text
/// needs first.
///
/// `arboard` warns on every clipboard open when a Wayland compositor has no
/// data-control protocol (GNOME, mutter) and it falls back to X11, which works
/// there. Quiet that one target so it does not fill the log file, without
/// hiding real clipboard failures (`arboard=error`) or any other warning.
fn default_log_filter(verbose: bool) -> &'static str {
    if verbose {
        "info,zapfast=debug,whatsapp_rust=debug,wacore=debug"
    } else {
        // env_logger treats '/' as a message-regex separator, so it cannot
        // select the literal target Client/AppState here. Enable Client INFO;
        // the protocol redactor reduces every such line to a fixed category.
        "warn,zapfast=info,fastframe_fonts=info,Client=info,arboard=error"
    }
}

/// Deletes a directory tree when dropped.
struct RemoveOnDrop(std::path::PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn main() -> eframe::Result<()> {
    let result = run();
    // A Windows release has no console, so an error that ends the start
    // would otherwise leave the reader nothing to see (#349). `run` has
    // already released the single-instance lock.
    #[cfg(windows)]
    if let Err(error) = &result {
        startup_failure_dialog(error);
    }
    result
}

/// Panics unwind so the PDF worker and the animation and video decoders can
/// turn a malformed input into a failed result. Every other panic must still
/// end the process: a panic in the backend or an audio thread would otherwise
/// leave the window showing controls whose worker is gone.
fn install_panic_policy() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        if panic_policy_aborts(std::thread::current().name()) {
            std::process::abort();
        }
    }));
}

fn panic_policy_aborts(thread: Option<&str>) -> bool {
    let Some(thread) = thread else {
        return true;
    };
    thread != zapfast::pdf::WORKER_THREAD_NAME
        && thread != animation::DECODE_THREAD_NAME
        && thread != video::DECODE_THREAD_NAME
}

#[cfg(test)]
mod panic_policy_tests {
    use super::*;

    #[test]
    fn only_guarded_workers_may_unwind() {
        assert!(!panic_policy_aborts(Some(zapfast::pdf::WORKER_THREAD_NAME)));
        assert!(!panic_policy_aborts(Some(animation::DECODE_THREAD_NAME)));
        assert!(!panic_policy_aborts(Some(video::DECODE_THREAD_NAME)));
        assert!(panic_policy_aborts(Some("voice-record")));
        assert!(panic_policy_aborts(Some("backend")));
        assert!(panic_policy_aborts(None));
    }
}

fn run() -> eframe::Result<()> {
    // First, before parsing the command line or touching any state: run the
    // update helper when asked (`--apply-update <job>`, then exit), and take
    // `--update-receipt` and `--update-error` off the command line.
    let launch = fastframe_update::intercept(&zapfast::updates::CONFIG);
    let cli = Cli::parse_from(&launch.arguments);
    let discovered = paths::AppDirs::discover();
    // A control command only talks to the running copy: whatever the answer,
    // it never starts ZapFast and never stops a process itself.
    if let Some(command) = &cli.command {
        let (code, message) = control(
            command,
            single_instance::send(&discovered.runtime, command.verb()),
        );
        if let Some(message) = message {
            eprintln!("{message}");
        }
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(());
    }
    // A number, a `wa.me` link, or the `whatsapp://` URI the desktop entry
    // passes. Read before the single-instance guard, because it changes the
    // verb: a running copy is asked to open the chat instead of to show.
    let target = cli.target.as_deref().and_then(zapfast::target::parse);
    // A group invite link names a group, not a number: it opens the invite
    // dialog instead of a chat.
    let invite = cli
        .target
        .as_deref()
        .and_then(zapfast::safety::group_invite_code);
    if let Some(argument) = cli.target.as_deref()
        && target.is_none()
        && invite.is_none()
    {
        eprintln!("ZapFast cannot read a phone number or group invite link from {argument}");
        std::process::exit(2);
    }
    let waker = backend::Waker::default();
    #[cfg(feature = "demo")]
    let demo = cli.demo || cli.demo_shot.is_some() || cli.demo_tour;
    #[cfg(not(feature = "demo"))]
    let demo = false;
    // Keep one linked instance. Demo runs do not participate.
    let instance = if demo {
        None
    } else {
        // A hidden start must not surface a copy that is already running.
        let verb = match (&target, &invite) {
            (Some(request), _) => request.verb(),
            (None, Some(code)) => format!("invite {code}"),
            (None, None) if cli.start_hidden => "ping".to_owned(),
            (None, None) => "show".to_owned(),
        };
        match single_instance::acquire(&discovered.runtime, &waker, &verb) {
            single_instance::Outcome::Only(guard) => Some(guard),
            single_instance::Outcome::Surfaced
                if cli.start_hidden && target.is_none() && invite.is_none() =>
            {
                eprintln!("ZapFast is already running");
                return Ok(());
            }
            single_instance::Outcome::Surfaced => {
                eprintln!(
                    "ZapFast or FastsApp is already running; asked it to {}",
                    if target.is_some() {
                        "open the chat"
                    } else if invite.is_some() {
                        "show the group invite"
                    } else {
                        "show its window"
                    }
                );
                return Ok(());
            }
            single_instance::Outcome::Outdated => {
                eprintln!(
                    "ZapFast is already running, but that copy is too old to open the link; \
                     asked it to show its window instead. Quit it and try again to open the link."
                );
                return Ok(());
            }
            single_instance::Outcome::Unanswered => {
                eprintln!("ZapFast is already running but did not answer");
                return Ok(());
            }
        }
    };
    let default_filter = default_log_filter(cli.verbose);
    // A demo must not create empty ZapFast directories that would prevent a
    // later real launch from adopting the existing FastsApp session.
    let demo_root = demo.then(|| {
        std::env::temp_dir().join(format!(
            "zapfast-demo-{}-{}",
            std::process::id(),
            jiff::Timestamp::now().as_millisecond(),
        ))
    });
    let dirs = match &demo_root {
        Some(root) => paths::AppDirs::under(root),
        None => discovered,
    };
    // A demo's folders are throwaway; remove them when the run returns.
    let _demo_root = demo_root.map(RemoveOnDrop);
    if !demo {
        dirs.adopt_previous_names()
            .map_err(|error| eframe::Error::AppCreation(error.into()))?;
    }
    // Do not open logs, settings, or either database unless their parent
    // directories have been created and secured successfully.
    dirs.ensure()
        .map_err(|error| eframe::Error::AppCreation(error.into()))?;
    let logging = fastframe_log::Logging::new("zapfast", env!("CARGO_PKG_VERSION"))
        .filter(default_filter)
        .panic_log(dirs.panic_log())
        .redact(redact_protocol);
    // Write desktop-session logs to disk. Demo runs use stderr so they do not
    // replace a live session's log.
    let logging = if demo {
        logging
    } else {
        logging.file(dirs.log_file())
    };
    logging
        .init()
        .map_err(|error| eframe::Error::AppCreation(error.into()))?;
    // The logger installs its own panic hook. Wrap it only after it exists;
    // workers that can panic start below this point.
    install_panic_policy();
    // Moving a single-account setup into its account folder needs the
    // keyring; when it cannot finish, the log says why.
    if !demo && let Err(error) = dirs.adopt_single_account() {
        log::error!("could not move the linked account into its folder: {error}");
        return Err(eframe::Error::AppCreation(error.into()));
    }
    // The name and icon volume mixers show for every sound ZapFast plays or records; set before
    // anything opens or lists a device.
    let _ = fastframe_audio::set_app_info(fastframe_audio::AppInfo {
        name: "ZapFast".into(),
        icon: Some("zapfast".into()),
    });
    let settings = settings::Settings::load(&dirs.settings_file());
    zapfast::util::prepare_phone_formats();
    // The drawn title bar (Windows and Linux): GNOME's button layout and
    // icons, read once, and the choice every window is made with.
    fastframe_titlebar::init();
    #[cfg(feature = "demo")]
    let custom_titlebar = settings.custom_titlebar || cli.demo_titlebar;
    #[cfg(not(feature = "demo"))]
    let custom_titlebar = settings.custom_titlebar;
    fastframe_titlebar::set_enabled(custom_titlebar);
    // A Cargo build has no application bundle to supply its Dock icon.
    #[cfg(target_os = "macos")]
    if let Err(error) = fastframe_dock::set_icon(include_bytes!("../packaging/macos/icon-1024.png"))
    {
        log::warn!("could not set the Dock icon: {error}");
    }
    let demo_persistence = demo.then(|| dirs.state.join("window.ron"));

    #[allow(unused_mut)]
    let mut app = if demo {
        app::App::headless(dirs, settings).0
    } else {
        app::App::new(&waker, dirs, settings, app::AppOptions { tray: true })
            .map_err(|error| eframe::Error::AppCreation(error.into()))?
    };
    if cli.verbose {
        app.update_arguments.push("--verbose".into());
    }
    if let Some(error) = launch.error {
        app.toast_error(error);
    }
    if let Some(guard) = &instance {
        if let Some(error) = guard.legacy_unavailable() {
            log::info!("not answering launches from 0.15 and earlier: {error}");
        }
        app.set_remote_control(guard);
    }
    // The first launch owns the slot, so no verb reached a running copy and
    // the chat is opened here. The app drains its queue after the frame.
    if let Some(request) = &target {
        app.actions.push(zapfast::model::Action::StartChat {
            name: request.display_name(),
            id: request.chat.clone(),
            dismiss_dialog: true,
        });
        if let Some(text) = &request.text {
            app.actions.push(zapfast::model::Action::PrefillComposer {
                chat: request.chat.clone(),
                text: text.clone(),
            });
        }
    }
    if let Some(code) = &invite {
        app.actions.push(zapfast::model::Action::OpenUrl(format!(
            "https://chat.whatsapp.com/{code}"
        )));
    }
    #[cfg(feature = "demo")]
    if demo {
        zapfast::demo::populate(&mut app);
        zapfast::demo::apply_flags(&mut app, cli.demo_page.as_deref());
        if cli.demo_tour {
            tour_script(&cli.demo_tour_script).prepare(&mut app);
        }
    }
    #[cfg(feature = "demo")]
    let shot_error: std::sync::Arc<std::sync::Mutex<Option<String>>> = Default::default();
    #[cfg(feature = "demo")]
    let shot = cli.demo_shot.clone().map(|path| Shot {
        path,
        due: std::time::Instant::now() + std::time::Duration::from_millis(cli.demo_shot_delay),
        wait_for_pdf_selection: pdf_selection_demo(cli.demo_page.as_deref()),
        asked: false,
        image: Default::default(),
        error: std::sync::Arc::clone(&shot_error),
    });
    #[cfg(feature = "demo")]
    let demo_hover = cli.demo_hover.as_deref().and_then(|value| {
        let (x, y) = value.split_once(',')?;
        Some(egui::pos2(x.trim().parse().ok()?, y.trim().parse().ok()?))
    });
    #[cfg(feature = "demo")]
    let demo_popup = cli.demo_page.as_deref().and_then(zapfast::demo::page_popup);
    let mut update_receipt = launch.receipt;
    // The link, archive, and tray outlive windows. The shell recreates a
    // window when the tray, a notification, or another launch requests one;
    // without a tray a hidden start shows the window (App::start_hidden).
    // A link asked to be seen, so it overrides a hidden start: the chat it
    // named would otherwise open behind a tray nobody is looking at.
    let start_hidden = start_hidden(
        cli.start_hidden,
        target.is_some() || invite.is_some(),
        demo,
        update_receipt.is_some(),
    );
    let run_result = fastframe_shell::Shell::new(app, &waker)
        .start_hidden(start_hidden)
        .run(|lease| {
            let receipt = update_receipt.take();
            // The latest geometry lives in the app waiting in the shell, so
            // a reopened window (tray, notification, Wayland reopen) uses
            // what the last one remembered, not what the process started
            // with. Demo runs keep their fixed screenshot size.
            // Decided as each window is made: it cannot become transparent
            // later.
            let transparent = lease.peek(|app: &app::App| {
                zapfast::backdrop::transparent_window(
                    app.palette.vibrant(),
                    app.palette.window.a() < 255,
                )
            });
            zapfast::backdrop::set_window_transparent(transparent);
            let geometry = if demo_persistence.is_some() {
                fastframe_shell::window::Geometry::default()
            } else {
                lease.peek(|app: &app::App| app.settings.window_geometry())
            };
            #[cfg(feature = "demo")]
            let shot = shot.clone();
            #[cfg(feature = "demo")]
            let tour = cli.demo_tour.then(|| {
                zapfast::demo::tour::Tour::scripted(
                    tour_script(&cli.demo_tour_script),
                    cli.demo_tour_delay.map(std::time::Duration::from_millis),
                    cli.demo_tour_events.clone(),
                    cli.demo_tour_frames
                        .clone()
                        .map(|dir| zapfast::demo::tour::Capture {
                            dir,
                            fps: cli.demo_fps.unwrap_or(30),
                        }),
                )
            });
            // A window made for a clicked notification activates itself with
            // the token the click brought, which ends GNOME's busy cursor
            // (#1072). Taken everywhere, so a token never waits for a later
            // window; only Linux has any.
            let activation = lease.peek(app::App::take_window_activation);
            #[cfg(target_os = "linux")]
            if let Some(token) = activation {
                zapfast::notify::hand_to_next_window(token);
            }
            #[cfg(not(target_os = "linux"))]
            drop(activation);
            eframe::run_native(
                "ZapFast",
                native_options(demo_persistence.clone(), geometry, transparent),
                Box::new(move |cc| {
                    let mut app = lease.take(&cc.egui_ctx);
                    app.attach(&cc.egui_ctx);
                    #[cfg(target_os = "linux")]
                    app.attach_clipboard(
                        raw_window_handle::HasDisplayHandle::display_handle(cc)
                            .ok()
                            .map(|display| display.as_raw()),
                    );
                    // Registered here rather than in `attach`, which headless
                    // tests call too: they must never start a browser.
                    #[cfg(all(unix, not(target_os = "macos")))]
                    let links = zapfast::opener::Links::default();
                    #[cfg(all(unix, not(target_os = "macos")))]
                    cc.egui_ctx.add_plugin(links.plugin());
                    #[cfg(feature = "demo")]
                    if cli.demo_macos {
                        zapfast::theme::preview_macos(&cc.egui_ctx);
                    }
                    Ok(Box::new(Shell {
                        app,
                        window_recovery_checked: false,
                        #[cfg(all(unix, not(target_os = "macos")))]
                        links,
                        stalls: Default::default(),
                        transparent,
                        update_receipt: receipt,
                        #[cfg(target_os = "windows")]
                        taskbar: Default::default(),
                        #[cfg(feature = "demo")]
                        shot,
                        #[cfg(feature = "demo")]
                        hover: demo_hover,
                        #[cfg(feature = "demo")]
                        open_popup: demo_popup,
                        #[cfg(feature = "demo")]
                        tour,
                    }))
                }),
            )
        });
    drop(instance);
    run_result?;
    #[cfg(feature = "demo")]
    if let Some(message) = shot_error.lock().unwrap_or_else(|p| p.into_inner()).take() {
        return Err(eframe::Error::AppCreation(message.into()));
    }
    Ok(())
}

/// Whether eframe stopped because the graphics driver gave it no usable
/// OpenGL: no pixel format, no context of any version it asks for, or a
/// context the renderer cannot use.
#[cfg(windows)]
fn is_graphics_failure(error: &eframe::Error) -> bool {
    matches!(
        error,
        eframe::Error::Glutin(_) | eframe::Error::NoGlutinConfigs(..) | eframe::Error::OpenGL(_)
    )
}

// Only the two functions below read the interface's catalogs, and only
// where they are compiled: elsewhere the import would be unused.
#[cfg(any(windows, test))]
use zapfast::i18n;

/// The language the startup dialog speaks: the interface language saved in
/// the settings, else the system's.
#[cfg(any(windows, test))]
fn startup_failure_locale(settings_file: &std::path::Path) -> i18n::Locale {
    i18n::resolve(settings::Settings::load(settings_file).interface_language)
}

/// The text of the dialog shown when ZapFast cannot start, kept apart from
/// the dialog so it is tested on every platform. It is said in `locale`.
#[cfg(any(windows, test))]
fn startup_failure_text(
    locale: i18n::Locale,
    graphics: bool,
    details: &str,
    log: &std::path::Path,
) -> String {
    let summary = if graphics {
        i18n::gettext(
            locale,
            "ZapFast could not start because the graphics driver does not offer OpenGL 2.1 or newer, which ZapFast needs to draw its window.\n\nInstall the current driver from the maker of the graphics chip (Intel, AMD or NVIDIA). The Microsoft Basic Display Adapter, some virtual machines and some remote desktop sessions offer no usable OpenGL.",
        )
        .into_owned()
    } else {
        i18n::gettext(locale, "ZapFast could not start.").into_owned()
    };
    // Filled in one pass: the error's own words and the log's path go in as
    // they are, even when they read like a placeholder of the text.
    zapfast::a11y::fill(
        &i18n::gettext(
            locale,
            "{summary}\n\nDetails: {details}\n\nThe log may say more: {log}",
        ),
        &[
            ("summary", &summary),
            ("log", &log.display().to_string()),
            ("details", details),
        ],
    )
}

/// Explains a failed start in a message box, the only thing a release
/// without a console can show before its window exists.
#[cfg(windows)]
fn startup_failure_dialog(error: &eframe::Error) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
    };
    use windows::core::PCWSTR;

    let dirs = paths::AppDirs::discover();
    let text = startup_failure_text(
        startup_failure_locale(&dirs.settings_file()),
        is_graphics_failure(error),
        &error.to_string(),
        &dirs.log_file(),
    );
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, caption) = (wide(&text), wide("ZapFast"));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

/// Summarises the WhatsApp library's lines, which can quote protocol
/// payloads, into fixed categories.
fn redact_protocol(
    record: &log::Record<'_>,
    message: &str,
) -> Option<std::borrow::Cow<'static, str>> {
    use zapfast::diagnostics::{is_protocol_target, protocol_summary};
    (is_protocol_target(record.target())
        || is_protocol_target(record.module_path().unwrap_or_default()))
    .then(|| protocol_summary(message))
}

/// Whether the first window starts in the tray.
///
/// A link overrides a hidden start: the chat it named would otherwise open
/// behind a tray nobody is looking at. A demo and an update receipt have
/// their own reasons to keep it hidden.
fn start_hidden(requested: bool, has_target: bool, demo: bool, receipt: bool) -> bool {
    requested && !has_target && !demo && !receipt
}

/// Parses `--demo-size WxH`.
fn demo_size_arg() -> Option<[f32; 2]> {
    let value = std::env::args()
        .skip_while(|arg| arg != "--demo-size")
        .nth(1)?;
    let (w, h) = value.split_once('x')?;
    Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])
}

/// The tour `--demo-tour-script` names; clap has already checked the name.
#[cfg(feature = "demo")]
fn tour_script(name: &str) -> zapfast::demo::tour::Script {
    zapfast::demo::tour::Script::from_name(name).unwrap_or_default()
}

fn native_options(
    demo_persistence: Option<std::path::PathBuf>,
    geometry: fastframe_shell::window::Geometry,
    transparent: bool,
) -> eframe::NativeOptions {
    let default_size = demo_size_arg().unwrap_or([1180.0, 780.0]);
    let demo = demo_persistence.is_some();
    let viewport = egui::ViewportBuilder::default()
        .with_title(if demo { "ZapFast Demo" } else { "ZapFast" })
        .with_app_id(if demo {
            "zapfast-demo".to_owned()
        } else {
            fastframe_desktop::desktop_entry("zapfast")
        });
    // The remembered size and position, from the settings, over the default
    // size. Demo runs keep their fixed screenshot size.
    let viewport = viewport.with_inner_size(default_size);
    let viewport = if demo {
        viewport
    } else {
        geometry.apply(viewport)
    };
    let viewport = viewport
        // Keep the floor small enough that Windows can still snap the window
        // into narrow Aero Snap and LG Screen Split zones (a 2560 px ultrawide
        // split four ways is about 640 px wide, which a 720 px minimum blocks).
        .with_min_inner_size([400.0, 300.0])
        .with_icon(app_icon())
        // macOS uses a full-size content view under the traffic lights.
        .with_fullsize_content_view(true)
        // Transparent where the Messages theme can show the desktop through
        // its sidebar; every other theme paints the window opaque.
        .with_transparent(transparent)
        .with_titlebar_shown(false)
        .with_title_shown(false)
        // Windows and Linux: no frame when ZapFast draws its own title bar.
        // Fixed for the window's life; a new choice replaces the window.
        .with_decorations(!fastframe_titlebar::enabled());
    eframe::NativeOptions {
        viewport,
        persistence_path: demo_persistence,
        // The settings remember the window (fastframe_shell::window::Geometry),
        // in logical pixels. eframe's own copy is in points at the zoom of the
        // time, and opened smaller at every launch with the interface zoomed,
        // since its zoom comes back only once the window exists.
        persist_window: false,
        ..Default::default()
    }
}

/// eframe adapter holding the long-lived [`app::App`] for one window; it goes
/// back to the shell when the window closes.
struct Shell {
    /// Whether this window's first frame checked that a monitor shows it.
    window_recovery_checked: bool,
    /// Opens this window's links with an activation token.
    #[cfg(all(unix, not(target_os = "macos")))]
    links: zapfast::opener::Links,
    /// Logs an update that froze the window for a moment.
    stalls: fastframe_shell::StallWatch,
    /// Whether this window was made transparent, for the Messages theme.
    transparent: bool,
    update_receipt: Option<fastframe_update::Receipt>,
    app: fastframe_shell::Held<app::App>,
    /// This window's unread overlay on its taskbar button.
    #[cfg(target_os = "windows")]
    taskbar: zapfast::notify::Taskbar,
    #[cfg(feature = "demo")]
    shot: Option<Shot>,
    #[cfg(feature = "demo")]
    tour: Option<zapfast::demo::tour::Tour>,
    #[cfg(feature = "demo")]
    hover: Option<egui::Pos2>,
    #[cfg(feature = "demo")]
    open_popup: Option<egui::Id>,
}

/// Pending screenshot request.
#[cfg(feature = "demo")]
#[derive(Clone)]
struct Shot {
    path: std::path::PathBuf,
    due: std::time::Instant,
    /// PDF selection lands only after the worker's final text batch and the
    /// page has a size, so a fixed delay cannot guarantee the capture sees it.
    wait_for_pdf_selection: bool,
    asked: bool,
    /// The picture, once the window has drawn it.
    image: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<egui::ColorImage>>>>,
    /// Populated when a gated screenshot aborts so `run` exits non-zero.
    error: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

#[cfg(feature = "demo")]
fn pdf_selection_demo(page: Option<&str>) -> bool {
    page.is_some_and(|page| page.split(',').any(|part| part.trim() == "pdf-selection"))
}

#[cfg(feature = "demo")]
fn pdf_selection_abort_reason(
    wait_for_pdf_selection: bool,
    asked: bool,
    selection_seeded: bool,
    preview: Option<(
        zapfast::pdf_preview::Status,
        bool,
        Option<&'static str>,
        bool,
    )>,
) -> Option<&'static str> {
    if !wait_for_pdf_selection || asked {
        return None;
    }
    let Some((status, has_page_zero_texture, page_zero_error, selection_visible)) = preview else {
        return Some("PDF preview closed before screenshot");
    };
    match status {
        zapfast::pdf_preview::Status::Failed(message) => Some(message),
        zapfast::pdf_preview::Status::Loading | zapfast::pdf_preview::Status::Ready => {
            if !has_page_zero_texture && page_zero_error.is_some() {
                page_zero_error
            } else if !selection_seeded && !selection_visible {
                Some("PDF text selection missing or offscreen before screenshot")
            } else {
                None
            }
        }
    }
}

#[cfg(feature = "demo")]
fn pdf_selection_capture_pending(
    wait_for_pdf_selection: bool,
    demo_pdf_selection: Option<(egui::Pos2, egui::Pos2)>,
    preview_ready: Option<bool>,
) -> bool {
    wait_for_pdf_selection && (demo_pdf_selection.is_some() || !preview_ready.unwrap_or(false))
}

#[cfg(feature = "demo")]
impl Shell {
    fn demo_input(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if let Some(tour) = &mut self.tour {
            tour.input(&mut self.app, ctx, input);
        }
        // Moves the pointer only while it is elsewhere: each move restarts
        // egui's tooltip delay, so a fake pointer that kept moving in place
        // would never show one.
        if let Some(pos) = self.hover
            && ctx.input(|input| input.pointer.latest_pos()) != Some(pos)
        {
            input.events.push(egui::Event::PointerMoved(pos));
        }
    }

    fn drive_shot(&mut self, ctx: &egui::Context) {
        let Some(shot) = self.shot.as_mut() else {
            return;
        };
        let preview_snapshot = self.app.pdf_preview.as_ref().map(|preview| {
            (
                preview.status(),
                preview.texture(0).is_some(),
                preview.page_error(0),
                preview.has_selection() && preview.selection_visible(),
            )
        });
        if let Some(reason) = pdf_selection_abort_reason(
            shot.wait_for_pdf_selection,
            shot.asked,
            self.app.demo_pdf_selection.is_some(),
            preview_snapshot,
        ) {
            let message = format!("cannot capture pdf-selection demo: {reason}");
            log::error!("{message}");
            *shot.error.lock().unwrap_or_else(|p| p.into_inner()) = Some(message);
            self.app.demo_pdf_selection = None;
            self.shot = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ctx.request_repaint();
        let selection_pending = pdf_selection_capture_pending(
            shot.wait_for_pdf_selection,
            self.app.demo_pdf_selection,
            self.app.pdf_preview.as_ref().map(|preview| {
                preview.texture(0).is_some()
                    && preview.has_selection()
                    && preview.selection_visible()
            }),
        );
        if !shot.asked && std::time::Instant::now() >= shot.due && !selection_pending {
            let taken = std::sync::Arc::clone(&shot.image);
            ctx.request_screenshot(move |image| {
                *taken.lock().unwrap_or_else(|p| p.into_inner()) = Some(image);
            });
            shot.asked = true;
        }
        let image = shot.image.lock().unwrap_or_else(|p| p.into_inner()).take();
        let Some(image) = image else {
            return;
        };
        let [width, height] = image.resolution().map(|side| side as u32);
        let pixels: Vec<u8> = image
            .pixels()
            .iter()
            .flat_map(|pixel| pixel.to_srgba_unmultiplied())
            .collect();
        match image::RgbaImage::from_raw(width, height, pixels) {
            Some(buffer) => match buffer.save(&shot.path) {
                Ok(()) => log::info!("wrote {}x{} to {}", width, height, shot.path.display()),
                Err(error) => log::error!("could not write {}: {error}", shot.path.display()),
            },
            None => log::error!("the frame buffer did not match {width}x{height}"),
        }
        self.shot = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

impl eframe::App for Shell {
    /// What shows where the interface paints nothing: the window colour, or
    /// nothing while the window has a material, so it shows.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if zapfast::backdrop::active() {
            [0.0; 4]
        } else {
            zapfast::backdrop::clear_color(self.app.palette.window).to_normalized_gamma_f32()
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, _input: &mut egui::RawInput) {
        #[cfg(windows)]
        windows_input::restore_at(_input);

        #[cfg(feature = "demo")]
        self.demo_input(_ctx, _input);
    }

    /// Does not persist egui interaction state across windows. The zoom and
    /// the window's geometry live in the settings: egui's memory would bring
    /// back a zoom that scales the remembered geometry a second time.
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let mut stalls = std::mem::take(&mut self.stalls);
        stalls.logic(|| self.window_logic(ctx, frame));
        self.stalls = stalls;
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut stalls = std::mem::take(&mut self.stalls);
        stalls.ui(|| self.window_ui(ui));
        self.stalls = stalls;
    }

    /// Saves essential state before the window closes.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.app.save_state();
    }
}

impl Shell {
    fn window_logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !std::mem::replace(&mut self.window_recovery_checked, true) {
            fastframe_shell::window::recover_offscreen(ctx, frame);
        }
        let app = &mut *self.app;
        #[cfg(feature = "demo")]
        if let Some(tour) = self.tour.as_mut() {
            tour.drive(app, ctx);
        }
        app.background_frame(ctx);
        app.window_logic(ctx);
        #[cfg(all(unix, not(target_os = "macos")))]
        self.links.drive(ctx, frame);
        #[cfg(target_os = "windows")]
        if let (Some(window), Some(count)) = (frame.winit_window(), app.taskbar_badge_count())
            && let Some(at) = self.taskbar.show(
                window,
                count,
                &zapfast::notify::badge_description(count, app.locale),
            )
        {
            ctx.request_repaint_after(at.saturating_duration_since(std::time::Instant::now()));
        }
        // The chat header is 60 points and zooms; the linking screen keeps
        // AppKit's own 28-point strip.
        // Over the rail alone the lights have a 32-point strip of their own.
        let title_bar = if zapfast::ui::macos_title_strip(app, ctx) {
            zapfast::ui::title_strip_height(ctx)
        } else if app.is_linked() && !app.app_lock.is_locked() {
            zapfast::ui::appkit_bar_height(zapfast::theme::TOP_BAR_HEIGHT, ctx.zoom_factor())
        } else {
            28.0 / ctx.zoom_factor()
        };
        fastframe_titlebar::align_traffic_lights(frame, ctx, title_bar);
        zapfast::backdrop::apply(frame, &app.palette, self.transparent);
        #[cfg(feature = "demo")]
        {
            // Keep requesting the configured screenshot size until it is applied.
            if self.shot.is_some()
                && let Some([w, h]) = demo_size_arg()
            {
                let now = ctx.input(|input| input.raw.screen_rect.map(|rect| rect.size()));
                if now.is_none_or(|now| (now.x - w).abs() > 1.0 || (now.y - h).abs() > 1.0) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
                }
            }
            self.drive_shot(ctx);
        }
    }

    fn window_ui(&mut self, ui: &mut egui::Ui) {
        let app = &mut *self.app;
        #[cfg(feature = "demo")]
        if let Some(popup) = self.open_popup.take() {
            egui::Popup::open_id(ui.ctx(), popup);
        }
        app.frame_ui(ui);
        #[cfg(target_os = "macos")]
        app.match_window_transparency(ui.ctx(), self.transparent);
        let startups: Vec<_> = app
            .accounts
            .iter_mut()
            .filter_map(|account| account.backend.take_startup())
            .collect();
        if let Some(receipt) = self.update_receipt.take() {
            std::thread::spawn(move || {
                if let Err(error) = receipt.acknowledge() {
                    log::warn!("could not acknowledge the update: {error:#}");
                    return;
                }
                for startup in startups {
                    let _ = startup.send(());
                }
            });
        } else {
            for startup in startups {
                let _ = startup.send(());
            }
        }
        #[cfg(feature = "demo")]
        match self.tour.as_mut() {
            Some(tour) => tour.observe(app, ui.ctx()),
            // A demo without a tour still answers the interface's commands
            // itself, since there is no backend to answer them.
            None => zapfast::demo::tour::respond(app),
        }
    }
}

fn app_icon() -> egui::IconData {
    #[cfg(target_os = "macos")]
    {
        // Fastframe sets an unbundled process's Dock icon once. A viewport
        // icon would overwrite the packaged bundle's image on every reopen.
        egui::IconData::default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        const SIZE: usize = 128;
        egui::IconData {
            rgba: zapfast::util::app_icon_rgba(SIZE),
            width: SIZE as u32,
            height: SIZE as u32,
        }
    }
}

#[cfg(test)]
mod target_cli_tests {
    use super::*;

    /// The argument the desktop entry's `%U` passes, and the shapes a reader
    /// types or pastes, all reach the same chat.
    #[test]
    fn a_target_argument_names_a_chat() {
        for argument in [
            "whatsapp://send?phone=20123456789",
            "https://wa.me/20123456789",
            "+20123456789",
        ] {
            let cli = Cli::try_parse_from(["zapfast", argument]).unwrap();
            let request = zapfast::target::parse(cli.target.as_deref().unwrap()).unwrap();
            assert_eq!(request.chat, "20123456789@s.whatsapp.net", "{argument}");
            assert_eq!(request.text, None, "{argument}");
        }
    }

    #[test]
    fn an_invite_argument_is_recognised() {
        for argument in [
            "https://chat.whatsapp.com/KqTP1zA4tFJLolS2usUzpA",
            "chat.whatsapp.com/KqTP1zA4tFJLolS2usUzpA",
            "whatsapp://chat/?code=KqTP1zA4tFJLolS2usUzpA",
            "whatsapp://chat?code=KqTP1zA4tFJLolS2usUzpA",
        ] {
            let cli = Cli::try_parse_from(["zapfast", argument]).unwrap();
            assert_eq!(
                cli.target
                    .as_deref()
                    .and_then(zapfast::safety::group_invite_code),
                Some("KqTP1zA4tFJLolS2usUzpA".into()),
                "{argument}"
            );
        }
    }

    /// A share link's template reaches the app decoded, both through the
    /// first launch's own queue and over the socket to a running copy.
    #[test]
    fn a_target_argument_carries_its_template() {
        let cli = Cli::try_parse_from([
            "zapfast",
            "whatsapp://send?phone=20123456789&text=Hi%20there",
        ])
        .unwrap();
        let request = zapfast::target::parse(cli.target.as_deref().unwrap()).unwrap();
        assert_eq!(request.text.as_deref(), Some("Hi there"));
        // What the second launch sends is what the running copy reads back.
        let verb = request.verb();
        assert!(verb.starts_with("open 20123456789@s.whatsapp.net\t"));
        assert_eq!(
            zapfast::target::Request::from_verb(verb.strip_prefix("open ").unwrap()),
            Some(request)
        );
    }

    /// `reload-themes` is a subcommand and a number is not: clap must not
    /// read one as the other. The subcommand takes no chat, so asking for
    /// both is refused rather than half-honoured.
    #[test]
    fn the_subcommand_and_the_target_stay_apart() {
        assert!(matches!(
            Cli::try_parse_from(["zapfast", "reload-themes"])
                .unwrap()
                .command,
            Some(Control::ReloadThemes)
        ));
        assert!(Cli::try_parse_from(["zapfast", "reload-themes", "20123456789"]).is_err());
        let cli = Cli::try_parse_from(["zapfast", "wa.me/20123456789"]).unwrap();
        assert!(cli.command.is_none());
        assert_eq!(cli.target.as_deref(), Some("wa.me/20123456789"));
    }

    /// `quit` is the subcommand, not a chat to open, and takes no chat.
    #[test]
    fn quit_is_a_subcommand() {
        let cli = Cli::try_parse_from(["zapfast", "quit"]).unwrap();
        assert!(matches!(cli.command, Some(Control::Quit)));
        assert!(cli.target.is_none());
        assert_eq!(Control::Quit.verb(), "quit");
        assert!(Cli::try_parse_from(["zapfast", "quit", "20123456789"]).is_err());
    }

    /// Quitting succeeds when the running copy takes it and, quietly, when
    /// nothing runs. A copy too old to take it is left running and the
    /// command fails, pointing at the tray.
    #[test]
    fn quit_reports_what_the_running_copy_did() {
        use single_instance::Sent;
        assert_eq!(control(&Control::Quit, Sent::Taken), (0, None));
        assert_eq!(control(&Control::Quit, Sent::NotRunning), (0, None));
        let (code, message) = control(&Control::Quit, Sent::Older);
        assert_eq!(code, 1);
        assert!(message.unwrap().contains("tray menu"));
        let failed = Sent::Failed(std::io::ErrorKind::TimedOut.into());
        assert_eq!(control(&Control::Quit, failed).0, 1);
        assert_eq!(control(&Control::ReloadThemes, Sent::NotRunning).0, 1);
        assert_eq!(control(&Control::ReloadThemes, Sent::Taken), (0, None));
    }

    /// A launch with nothing to open still works: the target is optional.
    #[test]
    fn a_launch_without_a_target_still_parses() {
        let cli = Cli::try_parse_from(["zapfast"]).unwrap();
        assert!(cli.target.is_none());
        let cli = Cli::try_parse_from(["zapfast", "--start-hidden"]).unwrap();
        assert!(cli.start_hidden);
        assert!(cli.target.is_none());
    }

    /// A link asked to be seen: `--start-hidden` with a chat to open must not
    /// leave the chat behind a tray nobody is looking at.
    #[test]
    fn a_link_overrides_a_hidden_start() {
        assert!(!start_hidden(true, true, false, false), "a link is shown");
        assert!(
            start_hidden(true, false, false, false),
            "autostart stays hidden"
        );
        assert!(!start_hidden(false, false, false, false));
        assert!(
            !start_hidden(true, false, true, false),
            "a demo is its own run"
        );
        assert!(
            !start_hidden(true, false, false, true),
            "an update is not seen"
        );
    }
}

#[cfg(all(test, feature = "demo"))]
mod tests {
    use super::*;

    #[test]
    fn demo_shot_waits_for_pdf_selection_only_on_that_page() {
        assert!(pdf_selection_demo(Some("pdf-preview,pdf-selection")));
        assert!(!pdf_selection_demo(Some("pdf-preview")));
        assert!(!pdf_selection_demo(None));
    }

    #[test]
    fn demo_shot_aborts_pdf_selection_wait_on_preview_failure() {
        use zapfast::pdf_preview::Status;

        let loading = zapfast::pdf_preview::PreviewState::new(
            std::path::PathBuf::from("demo.pdf"),
            "chat".into(),
        );
        assert_eq!(
            pdf_selection_abort_reason(
                true,
                false,
                true,
                Some((
                    loading.status(),
                    loading.texture(0).is_some(),
                    loading.page_error(0),
                    loading.has_selection() && loading.selection_visible(),
                )),
            ),
            None
        );
        assert!(
            pdf_selection_abort_reason(true, false, false, None).is_some(),
            "missing preview before screenshot request must abort even after seed consumption"
        );
        assert_eq!(
            pdf_selection_abort_reason(true, true, false, None),
            None,
            "closing the preview after the screenshot was requested keeps the pending image"
        );
        assert!(
            pdf_selection_capture_pending(true, None, None),
            "consumed selection without a preview must not capture the chat"
        );

        assert_eq!(
            pdf_selection_abort_reason(true, false, false, Some((Status::Ready, true, None, true)),),
            None
        );
        assert!(!pdf_selection_capture_pending(true, None, Some(true)));

        assert!(
            pdf_selection_abort_reason(
                true,
                false,
                false,
                Some((Status::Ready, true, None, false)),
            )
            .is_some(),
            "clearing the selection after seed consumption aborts instead of waiting"
        );
        assert_eq!(
            pdf_selection_abort_reason(true, true, false, Some((Status::Ready, true, None, false)),),
            None,
            "clearing the selection after requesting the screenshot preserves it"
        );

        assert_eq!(
            pdf_selection_abort_reason(
                true,
                false,
                false,
                Some((
                    Status::Ready,
                    false,
                    Some("This PDF page could not be rendered."),
                    false,
                )),
            ),
            Some("This PDF page could not be rendered.")
        );
        assert!(
            pdf_selection_capture_pending(true, None, Some(false)),
            "a page 0 raster error without a texture must block capture"
        );
        assert!(!pdf_selection_capture_pending(false, None, Some(false)));
    }

    #[test]
    fn tour_cli_accepts_manual_and_delayed_starts() {
        let cli = Cli::try_parse_from(["zapfast", "--demo-tour"]).unwrap();
        assert!(cli.demo_tour);
        assert!(cli.demo_tour_delay.is_none());
        let cli =
            Cli::try_parse_from(["zapfast", "--demo-tour", "--demo-tour-delay", "5000"]).unwrap();
        assert_eq!(cli.demo_tour_delay, Some(5000));
        assert!(Cli::try_parse_from(["zapfast", "--demo-tour-delay", "5000"]).is_err());
        assert!(Cli::try_parse_from(["zapfast", "--demo-tour", "--demo-page", "login",]).is_err());
    }

    #[test]
    fn tour_cli_picks_a_script_and_a_frame_capture() {
        let cli = Cli::try_parse_from(["zapfast", "--demo-tour"]).unwrap();
        assert_eq!(
            tour_script(&cli.demo_tour_script),
            zapfast::demo::tour::Script::Launch
        );
        let cli = Cli::try_parse_from([
            "zapfast",
            "--demo-tour",
            "--demo-tour-script",
            "whats-new",
            "--demo-tour-frames",
            "frames",
            "--demo-fps",
            "60",
        ])
        .unwrap();
        assert_eq!(
            tour_script(&cli.demo_tour_script),
            zapfast::demo::tour::Script::WhatsNew
        );
        assert_eq!(
            cli.demo_tour_frames.as_deref(),
            Some(std::path::Path::new("frames"))
        );
        assert_eq!(cli.demo_fps, Some(60));
        assert!(
            Cli::try_parse_from(["zapfast", "--demo-tour", "--demo-tour-script", "other"]).is_err()
        );
        assert!(Cli::try_parse_from(["zapfast", "--demo-tour-script", "whats-new"]).is_err());
        assert!(Cli::try_parse_from(["zapfast", "--demo-tour", "--demo-fps", "30"]).is_err());
        assert!(
            Cli::try_parse_from([
                "zapfast",
                "--demo-tour",
                "--demo-tour-frames",
                "frames",
                "--demo-tour-delay",
                "5000",
            ])
            .is_err()
        );
    }
}

#[cfg(test)]
mod startup_failure_tests {
    use super::*;

    // English whatever the machine's language: no catalog stands between
    // the words and these assertions.
    const ENGLISH: i18n::Locale = i18n::Locale::English;

    #[test]
    fn a_graphics_failure_names_the_driver_requirement_and_the_details() {
        let log = std::path::Path::new("C:/zapfast/zapfast.log");
        let text = startup_failure_text(
            ENGLISH,
            true,
            "glutin error: extension to create ES context with wgl is not present",
            log,
        );
        assert!(text.contains("OpenGL 2.1 or newer"));
        assert!(text.contains("graphics driver"));
        assert!(text.contains("ES context with wgl is not present"));
        assert!(text.contains(&log.display().to_string()));
    }

    #[test]
    fn any_other_failure_shows_its_details_without_blaming_the_driver() {
        let text = startup_failure_text(
            ENGLISH,
            false,
            "The directory is not writable",
            std::path::Path::new("zapfast.log"),
        );
        assert!(text.starts_with("ZapFast could not start."));
        assert!(!text.contains("OpenGL"));
        assert!(text.contains("The directory is not writable"));
    }

    /// The error's own words are shown as they came, even when they read
    /// like a placeholder of the text around them.
    #[test]
    fn the_details_are_not_read_as_placeholders() {
        let text = startup_failure_text(
            ENGLISH,
            false,
            "could not read {log}",
            std::path::Path::new("zapfast.log"),
        );
        assert!(text.contains("Details: could not read {log}"));
        assert_eq!(text.matches("zapfast.log").count(), 1);
    }

    /// The log's path is shown as it came too, even when a folder of it
    /// reads like a placeholder of the text around it.
    #[test]
    fn the_log_path_is_not_read_as_placeholders() {
        let text = startup_failure_text(
            ENGLISH,
            false,
            "The directory is not writable",
            std::path::Path::new("C:/Users/{details}/zapfast.log"),
        );
        assert!(
            text.contains("The log may say more: C:/Users/{details}/zapfast.log"),
            "{text}"
        );
        assert_eq!(text.matches("The directory is not writable").count(), 1);
    }

    /// The dialog speaks the interface language chosen in the settings, and
    /// the system's when none was chosen or the settings cannot be read.
    #[test]
    fn the_dialog_speaks_the_saved_interface_language() {
        let directory = tempfile::tempdir().unwrap();
        let chosen = directory.path().join("chosen.json");
        std::fs::write(&chosen, r#"{"interface_language": "de"}"#).unwrap();
        assert_eq!(startup_failure_locale(&chosen), i18n::Locale::German);
        let missing = directory.path().join("missing.json");
        assert_eq!(startup_failure_locale(&missing), i18n::resolve(None));
    }
}

#[cfg(test)]
mod log_filter_tests {
    use super::*;

    fn matches(filter: &str, level: log::Level, target: &str) -> bool {
        let logger = env_logger::Builder::new().parse_filters(filter).build();
        logger.matches(
            &log::Record::builder()
                .level(level)
                .target(target)
                .args(format_args!("fixture"))
                .build(),
        )
    }

    /// A compositor without data-control makes arboard fall back to X11 and
    /// warn. That is expected, so the default log must not record it, while a
    /// genuine arboard failure still must.
    #[test]
    fn the_default_log_drops_arboards_wayland_fallback_warning() {
        let filter = default_log_filter(false);
        assert!(!matches(
            filter,
            log::Level::Warn,
            "arboard::platform::linux"
        ));
        assert!(matches(
            filter,
            log::Level::Error,
            "arboard::platform::linux"
        ));
        assert!(matches(
            filter,
            log::Level::Warn,
            "zapfast::backend::worker"
        ));
    }

    /// Every log names the face chosen for each fallback script, without
    /// asking a reporter to start with `--verbose`.
    #[test]
    fn the_default_log_records_the_fallback_fonts() {
        assert!(matches(
            default_log_filter(false),
            log::Level::Info,
            "fastframe_fonts::system"
        ));
        assert!(!matches(
            default_log_filter(false),
            log::Level::Debug,
            "fastframe_fonts::system"
        ));
    }

    #[test]
    fn default_log_records_protocol_recovery_lifecycle_and_redacts_other_client_info() {
        let filter = default_log_filter(false);
        assert!(matches(filter, log::Level::Info, "Client/AppState"));
        assert!(!matches(filter, log::Level::Info, "AppState"));
        // env_logger cannot select a literal target containing '/'. The
        // broader Client INFO target must remain inside the redaction boundary.
        assert!(matches(filter, log::Level::Info, "Client/Message"));
        let record = log::Record::builder()
            .level(log::Level::Info)
            .target("Client/Message")
            .module_path(Some("whatsapp_rust::client::message"))
            .args(format_args!("private"))
            .build();
        assert_eq!(
            redact_protocol(&record, "private 12345@s.whatsapp.net"),
            Some(std::borrow::Cow::Borrowed(
                "protocol diagnostic (private details omitted)"
            ))
        );
    }

    #[test]
    fn app_state_info_is_redacted_even_with_a_custom_log_target() {
        let record = log::Record::builder()
            .args(format_args!("private 12345@s.whatsapp.net"))
            .level(log::Level::Info)
            .target("Client/AppState")
            .module_path(Some("whatsapp_rust::client::app_state"))
            .build();
        assert_eq!(
            redact_protocol(
                &record,
                "Recovered the regular_low collection from the primary device: 12345@s.whatsapp.net"
            ),
            Some(std::borrow::Cow::Borrowed(
                "app-state regular_low recovery reply applied by library"
            ))
        );
    }

    #[test]
    fn verbose_keeps_arboard_warnings() {
        assert!(matches(
            default_log_filter(true),
            log::Level::Warn,
            "arboard::platform::linux"
        ));
    }
}
