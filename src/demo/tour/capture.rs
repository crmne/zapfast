//! Plays a tour on a virtual clock and saves every frame as a PNG, so a video
//! can be assembled from them without recording the screen.

use anyhow::{Context, Result};
use egui::ColorImage;
use image::{
    ExtendedColorType, ImageEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Where and how often to save frames.
#[derive(Clone, Debug)]
pub struct Capture {
    pub dir: PathBuf,
    pub fps: u32,
}

/// Frames drawn before the tour starts, uncaptured, so the window settles at
/// its final size and the first pictures finish loading.
const SETTLE: u64 = 45;
/// PNG encoders working in parallel.
const WRITERS: usize = 8;

type Job = (u64, Arc<ColorImage>);
/// The writers' queue, shared with the screenshot callbacks still pending;
/// emptied once the tour is saved, so the writers finish even if a callback
/// never runs.
type Queue = Arc<Mutex<Option<mpsc::SyncSender<Job>>>>;

pub(super) struct Frames {
    fps: u32,
    /// Frames begun, including the settling ones.
    count: u64,
    started: Option<Instant>,
    /// How far the capture fell behind real time in total.
    slipped: Duration,
    requested: u64,
    received: Arc<AtomicU64>,
    queue: Queue,
    writers: Vec<JoinHandle<Result<()>>>,
    done: bool,
}

impl Frames {
    pub(super) fn new(capture: Capture) -> Result<Self> {
        std::fs::create_dir_all(&capture.dir)
            .with_context(|| format!("creating {}", capture.dir.display()))?;
        let (queue, jobs) = mpsc::sync_channel::<Job>(WRITERS * 3);
        let jobs = Arc::new(Mutex::new(jobs));
        let writers = (0..WRITERS)
            .map(|index| {
                let jobs = Arc::clone(&jobs);
                let dir = capture.dir.clone();
                std::thread::Builder::new()
                    .name(format!("tour-frames-{index}"))
                    .spawn(move || -> Result<()> {
                        loop {
                            let job = jobs.lock().unwrap_or_else(|p| p.into_inner()).recv();
                            let Ok((frame, image)) = job else {
                                return Ok(());
                            };
                            save(&dir.join(format!("frame-{frame:05}.png")), &image)?;
                        }
                    })
                    .context("starting a frame writer")
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            fps: capture.fps.max(1),
            count: 0,
            started: None,
            slipped: Duration::ZERO,
            requested: 0,
            received: Arc::default(),
            queue: Arc::new(Mutex::new(Some(queue))),
            writers,
            done: false,
        })
    }

    /// Holds the frame until its moment in real time and sets the virtual
    /// clock. Returns the tour time of this frame, or `None` while settling.
    ///
    /// Real time is kept in step because video playback, the recorder and
    /// typing indicators run on the wall clock. A frame that takes longer
    /// than its share pushes the rest back rather than hurrying them.
    pub(super) fn begin(&mut self, input: &mut egui::RawInput) -> Option<f32> {
        let interval = Duration::from_secs(1) / self.fps;
        let now = Instant::now();
        let started = *self.started.get_or_insert(now);
        let due = started + self.slipped + interval * self.count as u32;
        if now < due {
            std::thread::sleep(due - now);
        } else if self.count > SETTLE {
            self.slipped += now - due;
        } else {
            self.slipped = now - started - interval * self.count as u32;
        }
        let fps = f64::from(self.fps);
        input.time = Some(self.count as f64 / fps);
        input.predicted_dt = (1.0 / fps) as f32;
        let frame = self.count.checked_sub(SETTLE);
        self.count += 1;
        frame.map(|frame| (frame as f64 / fps) as f32)
    }

    /// Asks for this frame's picture while the tour runs, and returns true
    /// once, when every picture asked for is saved.
    pub(super) fn end(
        &mut self,
        ctx: &egui::Context,
        at: Option<f32>,
        duration: f32,
        failed: bool,
    ) -> bool {
        if self.done {
            return false;
        }
        ctx.request_repaint();
        let Some(at) = at else {
            return false;
        };
        let frame = (f64::from(at) * f64::from(self.fps)).round() as u64;
        let last = (f64::from(duration) * f64::from(self.fps)) as u64;
        if !failed && frame < last {
            // The picture goes straight to the writers.
            let queue = Arc::clone(&self.queue);
            let received = Arc::clone(&self.received);
            ctx.request_screenshot(move |image| {
                if let Some(queue) = &*queue.lock().unwrap_or_else(|p| p.into_inner()) {
                    let _ = queue.send((frame, image));
                }
                received.fetch_add(1, Ordering::Relaxed);
            });
            self.requested += 1;
            return false;
        }
        // A picture comes back with the next frame; stop waiting after a
        // few seconds in case the window stopped drawing.
        let waited = frame.saturating_sub(last) > u64::from(self.fps) * 5;
        let received = self.received.load(Ordering::Relaxed);
        if received < self.requested && !waited {
            return false;
        }
        self.done = true;
        self.queue.lock().unwrap_or_else(|p| p.into_inner()).take();
        for writer in self.writers.drain(..) {
            match writer.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => log::error!("could not save a tour frame: {error:#}"),
                Err(_) => log::error!("a tour frame writer panicked"),
            }
        }
        log::info!(
            "saved {} of {} tour frames at {} fps, {:.1} s behind real time",
            received,
            self.requested,
            self.fps,
            self.slipped.as_secs_f32()
        );
        true
    }
}

fn save(path: &std::path::Path, image: &ColorImage) -> Result<()> {
    let [width, height] = image.resolution();
    let pixels: Vec<u8> = image
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let [r, g, b, _] = pixel.to_srgba_unmultiplied();
            [r, g, b]
        })
        .collect();
    let file = std::io::BufWriter::new(
        std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?,
    );
    PngEncoder::new_with_quality(file, CompressionType::Fast, FilterType::Sub)
        .write_image(
            &pixels,
            width as u32,
            height as u32,
            ExtendedColorType::Rgb8,
        )
        .with_context(|| format!("writing {}", path.display()))
}
