//! The activity's window, and the app while it has none.
//!
//! Android takes the window away whenever another app is in front. eframe
//! waits for it to come back and runs nothing meanwhile, so messages would
//! arrive and tell nobody. [`Loop`] sits between winit and eframe: without a
//! window it runs the app's own background tick, as `fastframe_shell::Shell`
//! does for a desktop window closed to the tray. It cannot be that shell,
//! which leaves the event loop to do it: Android waits for this thread each
//! time the activity changes, and calls the app hung when it does not answer.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use fastframe_shell::Resident;
use winit::application::ApplicationHandler;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::platform::android::EventLoopBuilderExtAndroid as _;
use winit::platform::android::activity::{AndroidApp, AndroidAppWaker};

use super::keyboard::Keyboard;
use crate::app::App;
#[cfg(not(feature = "demo"))]
use crate::app::AppOptions;
use crate::backend::Waker;

/// How long Java waits for everything to be saved before it ends the process.
/// Android gives the activity about ten seconds in all.
const SAVE_WAIT: Duration = Duration::from_secs(4);

static SAVED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

pub(super) fn wait_until_saved() {
    let saved = SAVED.0.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = SAVED
        .1
        .wait_timeout_while(saved, SAVE_WAIT, |saved| !*saved);
}

/// Where android-activity starts ZapFast, on a thread of its own.
#[unsafe(no_mangle)]
fn android_main(android: AndroidApp) {
    let _ = super::ACTIVITY.set(super::Activity(android.activity_as_ptr()));
    if let Err(error) = run(android) {
        log::error!("ZapFast could not start: {error:#}");
        eprintln!("ZapFast could not start: {error:#}");
    }
    // Ends the activity and, with it, the process: winit makes one event
    // loop per process, so a second activity could not reuse this one.
    super::tell("quit");
}

/// The library's log lines can quote protocol payloads; only their category
/// is kept, as on the desktops.
fn redact(record: &log::Record<'_>, message: &str) -> Option<std::borrow::Cow<'static, str>> {
    use crate::diagnostics::{is_protocol_target, protocol_summary};
    (is_protocol_target(record.target())
        || is_protocol_target(record.module_path().unwrap_or_default()))
    .then(|| protocol_summary(message))
}

fn run(android: AndroidApp) -> anyhow::Result<()> {
    // Java has set HOME, the XDG folders and TMPDIR to the app's own.
    let dirs = crate::paths::AppDirs::discover();
    dirs.ensure()?;
    fastframe_log::Logging::new("zapfast", env!("CARGO_PKG_VERSION"))
        .filter("warn,zapfast=info,fastframe_fonts=info,Client=info")
        .panic_log(dirs.panic_log())
        .redact(redact)
        .file(dirs.log_file())
        .init()
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let (settings, _) = crate::settings::Settings::load_checked(&dirs.settings_file());
    crate::util::prepare_phone_formats();

    let waker = Waker::default();
    let _ = super::WAKER.set(waker.clone());
    #[cfg(not(feature = "demo"))]
    let app = App::new(&waker, dirs, settings, AppOptions { tray: false })?;
    // A demo build shows the sample chats and never connects.
    #[cfg(feature = "demo")]
    let app = {
        let mut app = App::demo(&waker, dirs, settings);
        crate::demo::populate(&mut app);
        app
    };
    let app = Rc::new(RefCell::new(app));

    let event_loop = EventLoop::<eframe::UserEvent>::with_user_event()
        .with_android_app(android.clone())
        .build()?;
    let context = Rc::new(OnceCell::new());
    let creator = {
        let app = Rc::clone(&app);
        let context = Rc::clone(&context);
        let waker = waker.clone();
        move |cc: &eframe::CreationContext<'_>| {
            waker.attach(&cc.egui_ctx);
            app.borrow_mut().attach(&cc.egui_ctx);
            cc.egui_ctx.add_plugin(Handover);
            let _ = context.set(cc.egui_ctx.clone());
            Ok(Box::new(Window {
                app,
                keyboard: Keyboard::default(),
                dark_bars: None,
                resident: None,
                asked: false,
                calling: false,
            }) as Box<dyn eframe::App>)
        }
    };
    let window = eframe::create_native(
        "ZapFast",
        eframe::NativeOptions::default(),
        Box::new(creator),
        &event_loop,
    );
    let mut handler = Loop {
        window,
        app: Rc::clone(&app),
        waker,
        looper: android.create_waker(),
        context,
        background: None,
        finished: false,
    };
    event_loop.run_app(&mut handler)?;
    handler.finish();
    Ok(())
}

/// The app without a window.
struct Background {
    /// A context no window draws, for what the tick asks of egui.
    ctx: egui::Context,
    /// Something happened: tick now.
    woken: std::sync::Arc<std::sync::atomic::AtomicBool>,
    due: Instant,
}

impl Background {
    fn new(looper: &AndroidAppWaker) -> Self {
        let ctx = egui::Context::default();
        let woken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        ctx.set_request_repaint_callback({
            let looper = looper.clone();
            let woken = std::sync::Arc::clone(&woken);
            move |request| {
                // A later repaint is read from the pass's own output.
                if request.delay.is_zero() {
                    woken.store(true, std::sync::atomic::Ordering::Release);
                    looper.wake();
                }
            }
        });
        Self {
            ctx,
            woken,
            due: Instant::now(),
        }
    }

    /// Runs the app's background tick if one is due. The tick is an egui
    /// pass, which is what makes egui let go of what it asked for.
    fn tick(&mut self, app: &mut App) {
        let now = Instant::now();
        if !self.woken.swap(false, std::sync::atomic::Ordering::AcqRel) && now < self.due {
            return;
        }
        self.ctx.begin_pass(egui::RawInput {
            focused: false,
            ..Default::default()
        });
        // Whether to show the window is not the app's to say here: only the
        // person brings an activity back.
        let _ = app.headless_frame(&self.ctx);
        let mut output = self.ctx.end_pass();
        output.textures_delta.clear();
        // Another thread may have asked for a tick while this one ran. The
        // tick's own requests look the same, so both get one soon, not now:
        // at once, a tick that always asks for another would never rest.
        let again = self.woken.swap(false, std::sync::atomic::Ordering::AcqRel);
        let asked = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
        let wait = if again {
            fastframe_shell::HEADLESS_TICK
        } else {
            asked.clamp(
                fastframe_shell::HEADLESS_TICK,
                fastframe_shell::HEADLESS_SLEEP,
            )
        };
        self.due = now + wait;
    }
}

struct Loop<'a> {
    window: eframe::EframeWinitApplication<'a>,
    app: Rc<RefCell<App>>,
    waker: Waker,
    looper: AndroidAppWaker,
    /// The window's context, which outlives the window's absences.
    context: Rc<OnceCell<egui::Context>>,
    background: Option<Background>,
    finished: bool,
}

impl Loop<'_> {
    /// Saves, disconnects and tells Java the process may end.
    fn finish(&mut self) {
        if std::mem::replace(&mut self.finished, true) {
            return;
        }
        Resident::shutdown(&mut *self.app.borrow_mut());
        *SAVED.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
        SAVED.1.notify_all();
    }
}

impl ApplicationHandler<eframe::UserEvent> for Loop<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.background.take().is_some()
            && let Some(ctx) = self.context.get()
        {
            self.waker.attach(ctx);
            self.app.borrow_mut().window_back();
        }
        self.window.resumed(event_loop);
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.window.suspended(event_loop);
        if self.background.is_none() {
            let background = Background::new(&self.looper);
            self.waker.attach(&background.ctx);
            self.background = Some(background);
            let mut app = self.app.borrow_mut();
            app.window_gone();
            // Android may end the process from here on without a word.
            app.save_state();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.window.about_to_wait(event_loop);
        if self.finished {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        if super::inbox(|inbox| inbox.quit) {
            self.finish();
            return;
        }
        let opened = super::inbox(|inbox| std::mem::take(&mut inbox.opened));
        if !opened.is_empty() {
            self.app.borrow().open_notifications(opened);
            self.waker.wake();
        }
        if let Some(background) = &mut self.background {
            background.tick(&mut self.app.borrow_mut());
            event_loop.set_control_flow(ControlFlow::WaitUntil(background.due));
        }
        if self.background.is_some() && self.app.borrow().quit_requested {
            event_loop.exit();
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: winit::event::StartCause) {
        self.window.new_events(event_loop, cause);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: winit::window::WindowId,
        event: winit::event::WindowEvent,
    ) {
        if !self.finished {
            self.window.window_event(event_loop, id, event);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
        self.window.user_event(event_loop, event);
    }

    fn device_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: winit::event::DeviceId,
        event: winit::event::DeviceEvent,
    ) {
        self.window.device_event(event_loop, id, event);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        // eframe closes its window here and expects to have one.
        if self.background.is_none() && !self.finished {
            self.window.exiting(event_loop);
        }
    }
}

/// Sends what egui asks of a desktop to Android instead: links to open and
/// text to copy, which egui's own clipboard keeps to itself here.
struct Handover;

impl egui::plugin::Plugin for Handover {
    fn debug_name(&self) -> &'static str {
        "zapfast-android"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        output
            .platform_output
            .commands
            .retain(|command| match command {
                egui::OutputCommand::OpenUrl(link) => {
                    if let Err(error) = super::open_link(&link.url) {
                        log::warn!("a link did not open: {error}");
                    }
                    false
                }
                egui::OutputCommand::CopyText(text) => {
                    super::set_clipboard_text(text);
                    false
                }
                _ => true,
            });
    }
}

/// The eframe side: the app drawn in the activity's window.
struct Window {
    app: Rc<RefCell<App>>,
    keyboard: Keyboard,
    /// Whether the system bars were last told to suit a dark window.
    dark_bars: Option<bool>,
    /// Whether the service that keeps ZapFast running is on.
    resident: Option<bool>,
    /// Whether this start already offered to exempt ZapFast from battery
    /// saving; Java offers it once ever.
    asked: bool,
    /// Whether the screen is kept on and the microphone open for a call.
    calling: bool,
}

impl Window {
    /// Tells Android what changed about the app since the last frame.
    fn report(&mut self) {
        let app = self.app.borrow();
        let dark = app.palette.dark;
        if self.dark_bars.replace(dark) != Some(dark) {
            super::tell_whether("suitBars", dark);
        }
        // Linking waits for a code to be typed into WhatsApp, which puts
        // ZapFast in the background while it must stay connected.
        let linking = matches!(
            &app.link,
            crate::backend::LinkStatus::Unlinked { pair_code, pairing_phone, .. }
                if pair_code.is_some() || pairing_phone.is_some()
        );
        let linked = app.is_linked();
        let resident = linking || (linked && app.settings.keep_running_in_background);
        if self.resident.replace(resident) != Some(resident) {
            super::tell_whether("keepRunning", resident);
        }
        if linked && resident && !std::mem::replace(&mut self.asked, true) {
            super::tell("askUnrestricted");
        }
        let calling = app.call.as_ref().is_some_and(|call| call.phase.is_live());
        if std::mem::replace(&mut self.calling, calling) != calling {
            super::tell_whether("setCalling", calling);
        }
    }
}

impl eframe::App for Window {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // What shows behind the status bar, above the headers.
        let app = self.app.borrow();
        let color = if app.is_linked() {
            app.palette.panel
        } else {
            app.palette.window
        };
        color.to_normalized_gamma_f32()
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let (edits, insets, dark) =
            super::inbox(|inbox| (std::mem::take(&mut inbox.edits), inbox.insets, inbox.dark));
        let scale = ctx.pixels_per_point();
        let [left, top, right, bottom] = insets.map(|side| side as f32 / scale);
        input.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 {
            left,
            right,
            top,
            bottom,
        }));
        input.system_theme = dark.map(|dark| {
            if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            }
        });
        // The Back gesture does what Escape does on a desktop, one step at a
        // time; `ui::keys` leaves the app when there is no step left.
        for event in &mut input.events {
            if let egui::Event::Key { key, .. } = event
                && *key == egui::Key::BrowserBack
            {
                *key = egui::Key::Escape;
            }
        }
        self.keyboard.feed(edits, input);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut app = self.app.borrow_mut();
        app.background_frame(ctx);
        app.window_logic(ctx);
        drop(app);
        self.report();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut app = self.app.borrow_mut();
        // egui's root covers the whole screen; ZapFast keeps clear of the
        // system bars and the keyboard.
        let screen = ui.max_rect();
        let content = ui.ctx().content_rect();
        ui.painter().rect_filled(
            egui::Rect::from_min_max(egui::pos2(screen.left(), content.bottom()), screen.max),
            0.0,
            crate::ui::bottom_background(&app, ui.ctx()),
        );
        ui.scope_builder(
            egui::UiBuilder::new().id_salt("content").max_rect(content),
            |ui| app.frame_ui(ui),
        );
        // The accounts connect once there is a first frame to show.
        for account in &mut app.accounts {
            if let Some(startup) = account.backend.take_startup() {
                let _ = startup.send(());
            }
        }
        #[cfg(feature = "demo")]
        crate::demo::tour::respond(&mut app);
        let digits = app.dialog == Some(crate::model::Dialog::PairWithPhone);
        self.keyboard.follow(ui.ctx(), &app.composer, digits);
    }
}
