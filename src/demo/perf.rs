//! Performance measurements on demo and synthetic data, run by hand:
//!
//! ```sh
//! cargo test --release --locked --features demo --lib demo::perf -- \
//!     --ignored --nocapture --test-threads=1
//! ```
//!
//! Everything runs headless on `App::headless` with sample data only. Frames
//! are timed with the thread's CPU clock and split into the app's background
//! work, the interface pass, and egui's tessellation. The idle measurements
//! let each frame's own `repaint_delay` drive the clock, as an integration
//! that sleeps until the requested repaint would, so they count the frames a
//! window would draw while nobody touches it. Timers the app keeps on the
//! wall clock (`Instant`) do not advance with the simulated time.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use super::tests::app;
use super::*;

const SIZE: egui::Vec2 = egui::vec2(1180.0, 780.0);
/// One refresh at 60 Hz, the shortest wait between two frames.
const VSYNC: f64 = 1.0 / 60.0;
/// The longest wait the idle simulation lets one frame ask for.
const CAP: f64 = 30.0;

pub(super) fn thread_cpu() -> Duration {
    #[cfg(target_os = "linux")]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_gettime writes one timespec we own.
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Duration::ZERO
    }
}

/// The process's resident memory, in KiB (Linux only).
pub(super) fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("VmRSS:"))
                .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse().ok())
        })
        .unwrap_or(0)
}

/// glibc's heap: bytes in use, and bytes held from the system but free
/// (what an arena keeps after its thread frees). Zero elsewhere.
pub(super) fn heap_kib() -> (u64, u64) {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: mallinfo2 only reads the allocator's counters.
        let info = unsafe { libc::mallinfo2() };
        ((info.uordblks / 1024) as u64, (info.fordblks / 1024) as u64)
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        (0, 0)
    }
}

/// Prints RSS and the heap's use, and with `ZAPFAST_PERF_TRIM` set, the same
/// again after glibc returns its free memory to the system.
/// A real second and a half without pictures, the time the app's picture
/// decoders wait before handing freed memory back (simulated idle passes
/// none of it).
const QUIET_WALL: Duration = Duration::from_millis(1500);

fn memory_line(label: &str, h: &Harness) {
    let (used, free) = heap_kib();
    println!(
        "MEM\t{label}\trss_kib={}\theap_used_kib={used}\theap_free_kib={free}\ttextures_kib={}\ttextures={}\tarena_max={}",
        rss_kib(),
        h.texture_bytes() / 1024,
        h.textures.len(),
        std::env::var("MALLOC_ARENA_MAX").unwrap_or_default(),
    );
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("ZAPFAST_PERF_TRIM").is_some() {
        // SAFETY: malloc_trim only returns free heap memory to the system.
        unsafe { libc::malloc_trim(0) };
        let (used, free) = heap_kib();
        println!(
            "MEM\t{label}_trimmed\trss_kib={}\theap_used_kib={used}\theap_free_kib={free}",
            rss_kib()
        );
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

type CauseKey = (String, u32, String);

#[derive(Default)]
pub(super) struct Frame {
    pub cpu: f64,
    pub wall: f64,
    pub background: f64,
    pub ui: f64,
    pub tessellate: f64,
    pub passes: usize,
    pub delay: Duration,
}

pub(super) struct Harness {
    pub app: App,
    pub ctx: egui::Context,
    pub time: f64,
    pub focused: bool,
    /// Bytes of every texture egui holds, by id.
    pub textures: HashMap<egui::TextureId, usize>,
    pub peak_texture_bytes: usize,
    /// Why the previous frame asked for the next one, read at the start of
    /// the next frame (egui keeps the last pass's causes until then).
    pub last_causes: Vec<egui::RepaintCause>,
}

impl Harness {
    pub fn new(flags: &str, focused: bool) -> Self {
        let mut app = app();
        apply_flags(&mut app, Some(flags));
        Self::with_app(app, focused)
    }

    pub fn with_app(mut app: App, focused: bool) -> Self {
        let ctx = egui::Context::default();
        app.attach(&ctx);
        Self {
            app,
            ctx,
            time: 10.0,
            focused,
            textures: HashMap::new(),
            peak_texture_bytes: 0,
            last_causes: Vec::new(),
        }
    }

    pub fn texture_bytes(&self) -> usize {
        self.textures.values().sum()
    }

    pub fn frame(&mut self, events: Vec<egui::Event>) -> Frame {
        let mut viewports = egui::ViewportIdMap::default();
        let info = egui::ViewportInfo {
            focused: Some(self.focused),
            ..Default::default()
        };
        viewports.insert(egui::ViewportId::ROOT, info);
        let input = egui::RawInput {
            time: Some(self.time),
            predicted_dt: VSYNC as f32,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
            focused: self.focused,
            viewports,
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let mut background = Duration::ZERO;
        let mut interface = Duration::ZERO;
        let mut causes = None;
        let cpu0 = thread_cpu();
        let wall0 = Instant::now();
        let output = self.ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            if causes.is_none() {
                causes = Some(ctx.repaint_causes());
            }
            let t0 = thread_cpu();
            app.background_frame(&ctx);
            let t1 = thread_cpu();
            app.frame_ui(ui);
            background += t1 - t0;
            interface += thread_cpu() - t1;
        });
        let t2 = thread_cpu();
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        std::hint::black_box(&primitives);
        let tessellate = thread_cpu() - t2;
        let cpu = thread_cpu() - cpu0;
        let wall = wall0.elapsed();
        for (id, deltas) in &output.textures_delta.set {
            for delta in deltas {
                if delta.pos.is_none() {
                    let [w, h] = delta.image.resolution();
                    self.textures.insert(*id, w * h * 4);
                }
            }
        }
        for id in &output.textures_delta.free {
            self.textures.remove(id);
        }
        self.peak_texture_bytes = self.peak_texture_bytes.max(self.texture_bytes());
        self.last_causes = causes.unwrap_or_default();
        Frame {
            cpu: ms(cpu),
            wall: ms(wall),
            background: ms(background),
            ui: ms(interface),
            tessellate: ms(tessellate),
            passes: output.platform_output.num_completed_passes,
            delay: output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        }
    }

    /// Draws until pictures have loaded and four frames in a row ask for no
    /// immediate repaint, stepping the clock 0.1 s a frame.
    pub fn settle(&mut self) -> (usize, bool) {
        let mut settled = 0;
        for frame in 0..600usize {
            let pending = self.ctx.has_pending_images();
            if pending {
                settled = 0;
                std::thread::sleep(Duration::from_millis(10));
            }
            let out = self.frame(Vec::new());
            self.time += 0.1;
            if !pending && out.delay > Duration::ZERO {
                settled += 1;
            } else {
                settled = 0;
            }
            if frame >= 8 && settled > 3 {
                return (frame, true);
            }
        }
        (600, false)
    }

    /// Lets the window sit for `seconds` of simulated time, after one
    /// pointer movement at `nudge` (the person's last touch), each frame
    /// waiting for exactly the repaint it asked for.
    pub fn idle(&mut self, label: &str, seconds: f64, nudge: Option<egui::Pos2>) -> IdleReport {
        let start = self.time;
        let mut report = IdleReport::default();
        let mut events: Vec<egui::Event> = nudge
            .map(|pos| vec![egui::Event::PointerMoved(pos)])
            .unwrap_or_default();
        let mut previous_delay: Option<f64> = None;
        let mut after_five = 0usize;
        while self.time < start + seconds {
            let pending = self.ctx.has_pending_images();
            if pending {
                std::thread::sleep(Duration::from_millis(10));
            }
            let out = self.frame(std::mem::take(&mut events));
            // The causes read now belong to the previous frame's request.
            if let Some(delay) = previous_delay {
                for cause in &self.last_causes {
                    let entry = report
                        .causes
                        .entry((cause.file.to_owned(), cause.line, cause.reason.to_string()))
                        .or_insert((0, f64::MAX));
                    entry.0 += 1;
                    entry.1 = entry.1.min(delay);
                }
            }
            report.frames += 1;
            if self.time - start >= 5.5 {
                after_five += 1;
            }
            report.cpu_ms += out.cpu;
            report.passes += out.passes;
            let delay = out.delay.as_secs_f64();
            previous_delay = Some(delay * 1000.0);
            let step = if pending {
                VSYNC
            } else {
                delay.clamp(VSYNC, CAP)
            };
            self.time += step;
        }
        report.after_five = after_five;
        report.seconds = seconds;
        report.print(label);
        report
    }
}

#[derive(Default)]
pub(super) struct IdleReport {
    pub frames: usize,
    pub after_five: usize,
    pub passes: usize,
    pub cpu_ms: f64,
    pub seconds: f64,
    pub causes: BTreeMap<CauseKey, (usize, f64)>,
}

impl IdleReport {
    fn print(&self, label: &str) {
        let per_minute = self.frames as f64 * 60.0 / self.seconds;
        let after = self.after_five as f64 * 60.0 / (self.seconds - 5.5).max(1.0);
        println!(
            "IDLE\t{label}\tsim_s={:.0}\tframes={}\tframes_per_min={per_minute:.1}\tframes_per_min_after_5s={after:.1}\tpasses={}\tcpu_ms_total={:.2}\tcpu_ms_per_min={:.2}",
            self.seconds,
            self.frames,
            self.passes,
            self.cpu_ms,
            self.cpu_ms * 60.0 / self.seconds
        );
        for ((file, line, reason), (count, min_ms)) in &self.causes {
            println!(
                "CAUSE\t{label}\t{file}:{line}\tframes={count}\tmin_delay_ms={min_ms:.1}\treason={reason:?}"
            );
        }
    }
}

pub(super) fn stats(label: &str, frames: &[Frame]) {
    let pick = |f: fn(&Frame) -> f64| {
        let mut v: Vec<f64> = frames.iter().map(f).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        let n = v.len();
        (v[n / 2], v[(n * 95 / 100).min(n - 1)], v[n - 1])
    };
    let (cm, cp, cx) = pick(|f| f.cpu);
    let (bm, _, _) = pick(|f| f.background);
    let (um, up, _) = pick(|f| f.ui);
    let (tm, _, _) = pick(|f| f.tessellate);
    let (wm, _, _) = pick(|f| f.wall);
    let passes: usize = frames.iter().map(|f| f.passes).sum();
    println!(
        "PERF\t{label}\tn={}\tcpu_median_ms={cm:.3}\tcpu_p95_ms={cp:.3}\tcpu_max_ms={cx:.3}\tbackground_median_ms={bm:.3}\tui_median_ms={um:.3}\tui_p95_ms={up:.3}\ttessellate_median_ms={tm:.3}\twall_median_ms={wm:.3}\tpasses_per_frame={:.2}",
        frames.len(),
        passes as f64 / frames.len() as f64
    );
}

fn wheel(at: egui::Pos2, dy: f32) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(at),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, dy),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        },
    ]
}

/// Frames at rest, 60 a second.
pub(super) fn rest(h: &mut Harness, label: &str, n: usize) {
    let mut frames = Vec::with_capacity(n);
    for _ in 0..n {
        frames.push(h.frame(Vec::new()));
        h.time += VSYNC;
    }
    stats(&format!("{label}/rest"), &frames);
}

/// Scrolls up for `n` frames and back down for `n`, 40 points a frame.
pub(super) fn scroll(h: &mut Harness, label: &str, at: egui::Pos2, n: usize) {
    let mut frames = Vec::with_capacity(2 * n);
    for i in 0..2 * n {
        let dy = if i < n { 40.0 } else { -40.0 };
        frames.push(h.frame(wheel(at, dy)));
        h.time += VSYNC;
    }
    stats(&format!("{label}/scroll"), &frames);
}

/// Over the open chat's messages.
const OVER_CHAT: egui::Pos2 = egui::pos2(800.0, 400.0);
/// Over the chat list.
const OVER_LIST: egui::Pos2 = egui::pos2(200.0, 400.0);
/// Over the info panel.
const OVER_INFO: egui::Pos2 = egui::pos2(1050.0, 400.0);
/// Over the chat header, away from any text field.
const OVER_HEADER: egui::Pos2 = egui::pos2(800.0, 30.0);

type Setup = fn(&mut App);

fn idle_scenarios() -> Vec<(&'static str, &'static str, Option<Setup>)> {
    vec![
        ("chat", "chat", None),
        (
            "composer-focused",
            "chat",
            Some(|app: &mut App| app.focus_composer = true),
        ),
        ("composer-with-text", "typing", None),
        (
            "search-focused",
            "chat",
            Some(|app: &mut App| app.focus_search = true),
        ),
        ("search-results", "search", None),
        ("settings", "settings", None),
        (
            "calls",
            "chat",
            Some(|app: &mut App| app.page = Page::Calls),
        ),
        ("contact-typing-open-chat", "typers", None),
        // The sample has a member of another group typing, shown in the list.
        ("contact-typing-other-chat", "chat", None),
        ("voice-loaded", "voice", None),
        ("video-paused", "video", None),
        ("emoji-picker", "picker", None),
        ("stickers", "stickers", None),
        // Open menus, with icon rows and a header, must settle too.
        ("chat-menu", "chat-menu", None),
        ("phone-menu", "phone-menu", None),
    ]
}

#[test]
#[ignore = "performance measurement, run by hand"]
fn perf_idle() {
    println!("PERF-BEGIN idle");
    for focused in [true, false] {
        for (name, flags, setup) in idle_scenarios() {
            let label = format!("{name}/{}", if focused { "focused" } else { "unfocused" });
            let mut app = app();
            apply_flags(&mut app, Some(flags));
            // Nobody types, unless the scenario is about typing.
            if !name.starts_with("contact-typing") {
                app.typing.clear();
            }
            if let Some(setup) = setup {
                setup(&mut app);
            }
            let mut h = Harness::with_app(app, focused);
            let (frames, ok) = h.settle();
            let has_focus = h.ctx.memory(|memory| memory.focused().is_some());
            println!(
                "SETTLE\t{label}\tframes={frames}\tsettled={ok}\twidget_focus={has_focus}\ttyping={}",
                !h.app.typing.is_empty(),
            );
            h.idle(&label, 60.0, Some(OVER_HEADER));
            let blink = h.ctx.global_style().visuals.text_cursor.blink;
            println!("AFTER\t{label}\tglobal_blink={blink}");
        }
    }
    println!("PERF-END idle");
}

#[test]
#[ignore = "performance measurement, run by hand"]
fn perf_startup() {
    println!("PERF-BEGIN startup");
    for run in 0..3 {
        let cpu0 = thread_cpu();
        let wall0 = Instant::now();
        let rss0 = rss_kib();
        let root = tempfile::Builder::new()
            .prefix("zapfast-perf-")
            .tempdir()
            .unwrap();
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        let headless = wall0.elapsed();
        populate(&mut app);
        let populated = wall0.elapsed();
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let attached = wall0.elapsed();
        let mut h = Harness {
            app,
            ctx,
            time: 1.0,
            focused: true,
            textures: HashMap::new(),
            peak_texture_bytes: 0,
            last_causes: Vec::new(),
        };
        let mut frames = Vec::new();
        for _ in 0..5 {
            let f = h.frame(Vec::new());
            frames.push(f);
            h.time += VSYNC;
        }
        let total = wall0.elapsed();
        println!(
            "STARTUP\trun={run}\theadless_ms={:.2}\tpopulate_ms={:.2}\tattach_ms={:.2}\tframe1_wall_ms={:.2}\tframe1_cpu_ms={:.2}\tframe1_passes={}\tframe2_wall_ms={:.2}\tframe3_wall_ms={:.2}\tframes_1_to_5_total_ms={:.2}\tthread_cpu_ms={:.2}\trss_growth_kib={}\ttextures_kib={}",
            ms(headless),
            ms(populated - headless),
            ms(attached - populated),
            frames[0].wall,
            frames[0].cpu,
            frames[0].passes,
            frames[1].wall,
            frames[2].wall,
            ms(total - attached),
            ms(thread_cpu() - cpu0),
            rss_kib().saturating_sub(rss0),
            h.texture_bytes() / 1024,
        );
        drop(h);
        drop(root);
    }
    // Pieces, each on its own.
    for run in 0..2 {
        let t = Instant::now();
        crate::emoji::warm_up();
        let emoji = t.elapsed();
        let ctx = egui::Context::default();
        let t = Instant::now();
        crate::theme::set_font(&ctx, crate::settings::Settings::default().font);
        crate::theme::install(&ctx);
        let theme = t.elapsed();
        let t = Instant::now();
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
                ..Default::default()
            },
            |ui| {
                crate::bidi::label(ui, "Hello");
            },
        )
        .textures_delta
        .clear();
        let fonts_first_pass = t.elapsed();
        println!(
            "STARTUP-PIECES\trun={run}\temoji_warm_up_ms={:.2}\tset_font_and_theme_install_ms={:.2}\tfirst_pass_with_fonts_ms={:.2}",
            ms(emoji),
            ms(theme),
            ms(fonts_first_pass)
        );
    }
    println!("PERF-END startup");
}

/// Adds `chats` synthetic one-to-one chats to the list, and loads `loaded`
/// of them with `messages` messages each, one in three a distinct photo
/// when `photos` is set.
pub(super) fn grow(app: &mut App, chats: usize, loaded: usize, messages: usize, photos: bool) {
    let template_chat = app
        .chats
        .iter()
        .find(|chat| !chat.is_group() && !chat.locked && !chat.archived)
        .cloned()
        .expect("a one-to-one sample chat");
    let source = SAMPLES[0].id;
    let source_messages = app.conversations[source].messages.clone();
    let text = source_messages
        .iter()
        .find(|m| matches!(m.content, Content::Text { .. }))
        .cloned()
        .expect("a text message");
    let photo = source_messages
        .iter()
        .find(|m| m.id == "ada-photo")
        .cloned()
        .expect("the sample photo");
    let media_dir = app.dirs.media_cache_dir();
    let stocks = [
        stock::ENGINE,
        stock::LAUNCH,
        stock::VENUE,
        stock::DUSK,
        stock::SPACEWALK,
    ];
    let base = template_chat.last_activity;
    for n in 0..chats {
        let id = format!("4915{n:08}@s.whatsapp.net");
        let mut chat = template_chat.clone();
        chat.id = id.clone();
        chat.name = format!("Synthetic contact {n}");
        chat.last_activity = base - 600 - n as i64 * 97;
        chat.unread = (n % 7 == 0) as u32 * 3;
        chat.pinned = false;
        chat.favorite = false;
        chat.marked_unread = false;
        if let Some(last) = &mut chat.last {
            last.summary = format!("Synthetic message {n} with a few more words to wrap");
            last.full = last.summary.clone();
        }
        if n < loaded {
            let mut conversation = Conversation {
                complete: true,
                requested: true,
                phone_exhausted: true,
                ..Default::default()
            };
            for m in 0..messages {
                let picture = photos && m % 3 == 1;
                let mut row = if picture { photo.clone() } else { text.clone() };
                row.id = format!("syn-{n}-{m}");
                row.chat = id.clone();
                row.from_me = m % 2 == 0;
                row.timestamp = chat.last_activity - (messages - m) as i64 * 600;
                if picture {
                    let stock = stocks[m % stocks.len()];
                    let name = format!("syn-{n}-{m}.jpg");
                    let path = media_dir.join(&name);
                    if !path.exists() {
                        let _ = std::fs::create_dir_all(&media_dir);
                        let _ = std::fs::write(&path, stock.bytes);
                    }
                    if let Content::Image { media, .. } = &mut row.content {
                        media.path = Some(path);
                        media.width = Some(stock.width);
                        media.height = Some(stock.height);
                    }
                } else {
                    let words = 2 + (m * 7_919 % 50);
                    let body: Vec<&str> = std::iter::repeat_n("lorem", words).collect();
                    row.content = Content::text(format!("Row {m} {}", body.join(" ")));
                }
                conversation.messages.push(row);
            }
            app.conversations.insert(id, conversation);
        }
        app.chats.push(chat);
    }
    for chat in &mut app.chats {
        chat.unread = chat.unread.min(3);
    }
}

#[test]
#[ignore = "performance measurement, run by hand"]
fn perf_memory() {
    println!("PERF-BEGIN memory");
    let rss_start = rss_kib();
    let mut h = Harness::new("chat", true);
    h.settle();
    let rss_demo = rss_kib();
    println!(
        "MEM\tdemo_settled\trss_kib={rss_demo}\tgrowth_kib={}\ttextures_kib={}",
        rss_demo.saturating_sub(rss_start),
        h.texture_bytes() / 1024
    );
    let before = rss_kib();
    grow(&mut h.app, 5000, 50, 400, true);
    let grown = rss_kib();
    println!(
        "MEM\tsynthetic_5000_chats_50x400_messages\trss_kib={grown}\tgrowth_kib={}",
        grown.saturating_sub(before)
    );
    h.settle();
    scroll(&mut h, "memory/chat-list-5000", OVER_LIST, 150);
    println!(
        "MEM\tafter_list_scroll\trss_kib={}\ttextures_kib={}\tpeak_textures_kib={}",
        rss_kib(),
        h.texture_bytes() / 1024,
        h.peak_texture_bytes / 1024
    );
    // Open a loaded synthetic chat full of photos and scroll through it.
    h.app.actions.push(crate::model::Action::OpenChat(
        "491500000000@s.whatsapp.net".into(),
    ));
    h.settle();
    let mut frames = Vec::new();
    for i in 0..600 {
        if h.ctx.has_pending_images() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let dy = if i < 300 { 120.0 } else { -120.0 };
        frames.push(h.frame(wheel(OVER_CHAT, dy)));
        h.time += VSYNC;
    }
    stats("memory/photo-chat-scroll", &frames);
    println!(
        "MEM\tafter_photo_chat_scroll\trss_kib={}\ttextures_kib={}\tpeak_textures_kib={}\ttextures={}",
        rss_kib(),
        h.texture_bytes() / 1024,
        h.peak_texture_bytes / 1024,
        h.textures.len()
    );
    h.settle();
    h.idle("memory/after-scroll", 10.0, None);
    println!(
        "MEM\tafter_idle\trss_kib={}\ttextures_kib={}\ttextures={}",
        rss_kib(),
        h.texture_bytes() / 1024,
        h.textures.len()
    );
    std::thread::sleep(QUIET_WALL);
    println!(
        "MEM\tafter_quiet\trss_kib={}\ttextures_kib={}\ttextures={}",
        rss_kib(),
        h.texture_bytes() / 1024,
        h.textures.len()
    );
    println!("PERF-END memory");
}

#[test]
#[ignore = "performance measurement, run by hand"]
fn perf_heavy_screens() {
    println!("PERF-BEGIN heavy");
    // A long chat of text, as `long_chat_tests` builds it.
    {
        let mut app = app();
        grow(&mut app, 1, 1, 1500, false);
        app.actions.push(crate::model::Action::OpenChat(
            "491500000000@s.whatsapp.net".into(),
        ));
        let mut h = Harness::with_app(app, true);
        h.settle();
        rest(&mut h, "long-text-chat", 300);
        scroll(&mut h, "long-text-chat", OVER_CHAT, 150);
    }
    // A chat with a photo in every third message.
    {
        let mut app = app();
        grow(&mut app, 1, 1, 600, true);
        app.actions.push(crate::model::Action::OpenChat(
            "491500000000@s.whatsapp.net".into(),
        ));
        let mut h = Harness::with_app(app, true);
        h.settle();
        rest(&mut h, "media-chat", 300);
        scroll(&mut h, "media-chat", OVER_CHAT, 150);
    }
    // A long chat list.
    {
        let mut app = app();
        grow(&mut app, 5000, 0, 0, false);
        let mut h = Harness::with_app(app, true);
        h.settle();
        rest(&mut h, "chat-list-5000", 300);
        scroll(&mut h, "chat-list-5000", OVER_LIST, 150);
    }
    // Every message of a chat starred, and listed in the info panel.
    {
        let mut app = app();
        grow(&mut app, 1, 1, 5000, false);
        let chat = "491500000000@s.whatsapp.net";
        let messages = &app.conversations[chat].messages;
        let stars = messages.iter().map(|message| message.id.clone()).collect();
        app.stars.insert(chat.to_owned(), stars);
        info_sample(&mut app, chat, InfoView::Starred);
        let mut h = Harness::with_app(app, true);
        h.settle();
        rest(&mut h, "info-starred-5000", 300);
        scroll(&mut h, "info-starred-5000", OVER_INFO, 150);
    }
    for (label, flags) in [
        ("demo-chat", "chat"),
        ("search-results", "search"),
        ("chat-search", "chat-search"),
        ("emoji-picker", "picker"),
        ("stickers", "stickers"),
        ("settings", "settings"),
    ] {
        let mut h = Harness::new(flags, true);
        h.settle();
        rest(&mut h, label, 300);
        let at = if flags == "search" {
            OVER_LIST
        } else {
            OVER_CHAT
        };
        scroll(&mut h, label, at, 150);
    }
    println!("PERF-END heavy");
}

/// The app in the tray: each tick's CPU and the wait it asks the shell for,
/// summed over a simulated minute.
#[test]
#[ignore = "performance measurement, run by hand"]
fn perf_hidden() {
    use fastframe_shell::{HEADLESS_SLEEP, HEADLESS_TICK, Headless, Resident};
    println!("PERF-BEGIN hidden");
    for (label, typing) in [("hidden", false), ("hidden-contact-typing", true)] {
        let mut app = app();
        if typing {
            apply_flags(&mut app, Some("typers"));
        } else {
            app.typing.clear();
        }
        app.window_hidden = true;
        let ctx = egui::Context::default();
        let mut simulated = Duration::ZERO;
        let mut ticks = 0usize;
        let mut cpu = Duration::ZERO;
        let mut waits = BTreeMap::<u128, usize>::new();
        while simulated < Duration::from_secs(60) {
            ctx.begin_pass(egui::RawInput::default());
            let t = thread_cpu();
            let answer = app.headless_frame(&ctx);
            cpu += thread_cpu() - t;
            let mut output = ctx.end_pass();
            output.textures_delta.clear();
            // As fastframe-shell sleeps: until the soonest repaint the tick
            // asked for, never sooner than a tick, at most HEADLESS_SLEEP.
            let repaint = output
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
            let most = match answer {
                Headless::WaitFor(wait) => wait,
                _ => HEADLESS_SLEEP,
            };
            let wait = most.min(repaint.max(HEADLESS_TICK));
            *waits.entry(wait.as_millis()).or_default() += 1;
            simulated += wait;
            ticks += 1;
        }
        println!(
            "HIDDEN\t{label}\tticks_per_min={ticks}\tcpu_ms_per_min={:.3}\tcpu_us_per_tick={:.1}\twaits_ms={waits:?}",
            ms(cpu),
            cpu.as_secs_f64() * 1e6 / ticks as f64
        );
    }
    println!("PERF-END hidden");
}

/// The archive queries the worker's 5 s tick runs, on an encrypted archive
/// of 5000 chats and 20000 settled poll votes.
#[test]
#[ignore = "performance measurement, run by hand"]
fn perf_worker_tick_queries() {
    use crate::archive::Archive;
    use crate::archive::PollVote;
    let root = tempfile::Builder::new()
        .prefix("zapfast-perf-archive-")
        .tempdir()
        .unwrap();
    let archive =
        Archive::open_encrypted_for_test(&root.path().join("archive.db"), &[7u8; 32]).unwrap();
    archive.begin_batch().unwrap();
    for n in 0..5000 {
        let chat = crate::model::Chat::new(
            format!("4915{n:08}@s.whatsapp.net"),
            format!("Synthetic contact {n}"),
        );
        archive.upsert_chat(&chat).unwrap();
    }
    for n in 0..20000i64 {
        archive
            .save_poll_vote(&PollVote {
                chat: format!("4915{:08}@s.whatsapp.net", n % 5000),
                poll: format!("poll-{}", n % 300),
                voter: format!("voter-{n}"),
                sender: format!("voter-{n}"),
                update_id: format!("update-{n}"),
                at: n,
                from_me: false,
                choices: Some(vec![0]),
                encrypted: Some(vec![1, 2, 3]),
            })
            .unwrap();
    }
    archive.end_batch().unwrap();
    for run in 0..3 {
        let t = Instant::now();
        let mut rows = 0;
        for _ in 0..100 {
            rows += archive.pending_reads().unwrap().len();
            rows += archive.pending_unreads().unwrap().len();
            rows += archive.pending_poll_votes(8).unwrap().len();
            let _ = archive.favorites_synced_at().unwrap();
            let _ = archive.pending_favorites().unwrap();
        }
        println!(
            "WORKER-TICK\trun={run}\tqueries_per_tick_us={:.1}\trows={rows}",
            t.elapsed().as_secs_f64() * 1e6 / 100.0
        );
    }
}

/// Photos at the size WhatsApp sends them (1600 x 1200), 200 of them in one
/// chat, scrolled down and back: the textures they hold while and after.
#[test]
#[ignore = "performance measurement, run by hand"]
fn perf_phone_photos() {
    println!("PERF-BEGIN phone-photos");
    let mut app = app();
    grow(&mut app, 1, 1, 600, true);
    let mut jpeg = Vec::new();
    image::RgbImage::from_fn(1600, 1200, |x, y| {
        image::Rgb([(x / 7) as u8, (y / 5) as u8, ((x + y) / 11) as u8])
    })
    .write_to(
        &mut std::io::Cursor::new(&mut jpeg),
        image::ImageFormat::Jpeg,
    )
    .expect("a synthetic photo encodes");
    let mut files = 0;
    for message in &mut app
        .conversations
        .get_mut("491500000000@s.whatsapp.net")
        .unwrap()
        .messages
    {
        if let Content::Image { media, .. } = &mut message.content {
            std::fs::write(media.path.as_ref().unwrap(), &jpeg).unwrap();
            media.width = Some(1600);
            media.height = Some(1200);
            files += 1;
        }
    }
    app.actions.push(crate::model::Action::OpenChat(
        "491500000000@s.whatsapp.net".into(),
    ));
    let mut h = Harness::with_app(app, true);
    h.settle();
    memory_line("phone_photos_opened", &h);
    let mut frames = Vec::new();
    for i in 0..600 {
        if h.ctx.has_pending_images() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let dy = if i < 300 { 120.0 } else { -120.0 };
        frames.push(h.frame(wheel(OVER_CHAT, dy)));
        h.time += VSYNC;
    }
    stats("phone-photos/scroll", &frames);
    println!(
        "MEM\tphone_photos_after_scroll\tphotos={files}\trss_kib={}\ttextures_kib={}\tpeak_textures_kib={}\ttextures={}",
        rss_kib(),
        h.texture_bytes() / 1024,
        h.peak_texture_bytes / 1024,
        h.textures.len()
    );
    h.settle();
    h.idle("phone-photos/after-scroll", 10.0, None);
    memory_line("phone_photos_after_idle", &h);
    std::thread::sleep(QUIET_WALL);
    memory_line("phone_photos_after_quiet", &h);
    println!("PERF-END phone-photos");
}

/// A large account whose contacts all have profile pictures at the size
/// WhatsApp sends them (640 x 640): the chat list scrolled down and back,
/// and the textures and memory it holds after the scroll and after an idle.
#[test]
#[ignore = "performance measurement, run by hand"]
fn perf_avatars() {
    println!("PERF-BEGIN avatars");
    let mut app = app();
    grow(&mut app, 2000, 0, 0, false);
    let mut jpeg = Vec::new();
    image::RgbImage::from_fn(640, 640, |x, y| {
        image::Rgb([(x / 3) as u8, (y / 3) as u8, ((x + y) / 5) as u8])
    })
    .write_to(
        &mut std::io::Cursor::new(&mut jpeg),
        image::ImageFormat::Jpeg,
    )
    .expect("a synthetic picture encodes");
    let folder = app.dirs.media_cache_dir().join("perf-avatars");
    std::fs::create_dir_all(&folder).unwrap();
    let ids: Vec<String> = app
        .chats
        .iter()
        .filter(|chat| chat.id.starts_with("4915"))
        .map(|chat| chat.id.clone())
        .collect();
    for id in &ids {
        let path = folder.join(format!("{id}.jpg"));
        std::fs::write(&path, &jpeg).unwrap();
        app.avatars.insert(id.clone(), Some(path));
    }
    let mut h = Harness::with_app(app, true);
    h.settle();
    memory_line("avatars_opened", &h);
    let mut frames = Vec::new();
    for i in 0..1200 {
        if h.ctx.has_pending_images() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let dy = if i < 600 { -120.0 } else { 120.0 };
        frames.push(h.frame(wheel(OVER_LIST, dy)));
        h.time += VSYNC;
    }
    stats("avatars/list-scroll", &frames);
    println!(
        "MEM\tavatars_after_scroll\tpictures={}\trss_kib={}\ttextures_kib={}\tpeak_textures_kib={}\ttextures={}",
        ids.len(),
        rss_kib(),
        h.texture_bytes() / 1024,
        h.peak_texture_bytes / 1024,
        h.textures.len()
    );
    h.settle();
    h.idle("avatars/after-scroll", 10.0, None);
    memory_line("avatars_after_idle", &h);
    std::thread::sleep(QUIET_WALL);
    memory_line("avatars_after_quiet", &h);
    println!("PERF-END avatars");
}
