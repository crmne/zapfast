//! Audio playback and voice-message recording.
//!
//! Input and output devices are opened on demand and released when idle.

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rodio::Source;
use rodio::buffer::SamplesBuffer;

use crate::backend::Waker;
use crate::voice;

/// Maximum recording length. The phone uses a shorter limit.
const LONGEST_RECORDING: Duration = Duration::from_secs(15 * 60);

fn mono() -> NonZero<u16> {
    NonZero::<u16>::MIN
}

fn rate() -> NonZero<u32> {
    NonZero::new(voice::RATE).expect("48 kHz is not zero")
}

mod microphone;
mod output;
mod preferred;

/// What a call's speaker and microphone are called in the system's volume mixer.
const CALL_STREAM: &str = "Call";

pub use microphone::{Microphone, microphones};
pub(crate) use output::{MixOutput, Monitor};
pub use output::{Output, open_output};
pub use preferred::{Preferred, preferred, set_preferred};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Loading,
    Playing,
    Paused,
}

/// Playback state for one message.
#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub state: State,
    pub position: Duration,
    pub total: Duration,
}

impl Status {
    const IDLE: Self = Self {
        state: State::Idle,
        position: Duration::ZERO,
        total: Duration::ZERO,
    };
}

/// Playback speeds, in ascending order, matching the phone.
pub const SPEEDS: [f32; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

/// Speeds the speed chip cycles through, as on the phone. The others are
/// chosen from the message menu.
pub const CYCLED_SPEEDS: [f32; 3] = [1.0, 1.5, 2.0];

/// The speed after `speed` when the chip is clicked: the next faster cycled
/// speed, wrapping from 2x back to 1x.
pub fn next_cycled_speed(speed: f32) -> f32 {
    CYCLED_SPEEDS
        .into_iter()
        .find(|&candidate| candidate > speed)
        .unwrap_or(CYCLED_SPEEDS[0])
}

/// The supported speed nearest to `speed`; non-finite speeds give 1x.
pub fn supported_speed(speed: f32) -> f32 {
    if !speed.is_finite() {
        return SPEEDS[0];
    }
    SPEEDS
        .into_iter()
        .min_by(|a, b| (a - speed).abs().total_cmp(&(b - speed).abs()))
        .unwrap_or(SPEEDS[0])
}

/// Label for a playback speed, like `1x`, `1.25x`, or `1.5x`.
pub fn speed_label(speed: f32) -> String {
    if speed.fract() == 0.0 {
        format!("{}x", speed as i32)
    } else {
        // Keep both decimals for 1.25 and 1.75; drop the trailing zero on 1.5.
        let text = format!("{speed:.2}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        format!("{text}x")
    }
}

type Decoded = Arc<Mutex<Option<Result<DecodedClip, String>>>>;

struct DecodedClip {
    samples: Vec<f32>,
    channels: NonZero<u16>,
}

/// Plays one clip at a time through the default output device.
pub struct Player {
    waker: Waker,
    output: Option<(Output, rodio::Player)>,
    /// When the output stream last failed, so a second failure soon after
    /// pauses instead of reopening the device again and again.
    output_failed: Option<Instant>,
    loaded: Option<Loaded>,
    decoding: Option<Decoding>,
    /// Playback speed applied to the current clip and to later ones.
    speed: f32,
    /// Time-compressed copies of the loaded clip, one per speed already
    /// built, dropped when the clip changes.
    stretches: Vec<(f32, Arc<Vec<f32>>)>,
    /// Compression being built for the loaded message.
    stretching: Option<Stretching>,
    /// Generated waveforms for clips that did not include one.
    bars: HashMap<String, Vec<u8>>,
    /// Message whose clip just played to its end, waiting to be taken.
    finished: Option<String>,
    /// The last message that played to its end and its length, which its
    /// bubble still shows once the samples are gone.
    ended: Option<(String, Duration)>,
}

struct Loaded {
    message: String,
    channels: NonZero<u16>,
    samples: Arc<Vec<f32>>,
    /// Samples queued in the sink: the clip itself or its compression.
    buffer: Arc<Vec<f32>>,
    /// Speed the queued buffer represents; 1 plays the clip as recorded.
    factor: f32,
    /// Restart position in the clip's own timeline.
    base: Duration,
    paused: bool,
}

impl Loaded {
    fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.get())
    }
}

struct Stretching {
    factor: f32,
    slot: StretchedSlot,
    /// Set when this job is replaced or the clip changes, so the worker
    /// stops instead of piling up behind the next one.
    cancelled: Arc<AtomicBool>,
}

impl Drop for Stretching {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

type StretchedSlot = Arc<Mutex<Option<Arc<Vec<f32>>>>>;

struct Decoding {
    message: String,
    /// Requested start position after decoding, from 0 to 1.
    start: f32,
    slot: Decoded,
}

impl Player {
    pub fn new(waker: Waker) -> Self {
        Self {
            waker,
            output: None,
            output_failed: None,
            loaded: None,
            decoding: None,
            speed: SPEEDS[0],
            stretches: Vec::new(),
            stretching: None,
            bars: HashMap::new(),
            finished: None,
            ended: None,
        }
    }

    /// Current playback speed multiplier.
    pub fn speed(&self) -> f32 {
        self.speed
    }

    /// Sets the playback speed for the clip playing now and for later ones.
    ///
    /// Speeds above 1x play a time-compressed copy of the clip, once it has
    /// been built, so the voice keeps its pitch. Until then playback
    /// continues at the speed already queued. Any other speed, such as a
    /// hand-edited setting, snaps to the nearest one in [`SPEEDS`], so a speed
    /// control always shows it. Returns the speed that applies.
    pub fn set_speed(&mut self, speed: f32) -> f32 {
        self.speed = supported_speed(speed);
        self.apply_speed();
        self.ensure_stretch();
        self.speed
    }

    /// Whether `message` is still playing at an earlier speed while the
    /// compression for the chosen one builds.
    pub fn preparing_speed(&self, message: &str) -> bool {
        self.loaded
            .as_ref()
            .is_some_and(|loaded| loaded.message == message && loaded.factor != self.speed)
    }

    /// The samples that play at `speed` and the speed they represent: the
    /// clip itself at 1x, its compression once built, and otherwise whatever
    /// is queued, so a speed still building does not drop playback to 1x.
    fn buffer_for(
        loaded: &Loaded,
        stretches: &[(f32, Arc<Vec<f32>>)],
        speed: f32,
    ) -> (Arc<Vec<f32>>, f32) {
        if speed <= 1.0 {
            return (Arc::clone(&loaded.samples), 1.0);
        }
        match stretches.iter().find(|(factor, _)| *factor == speed) {
            Some((factor, compressed)) => (Arc::clone(compressed), *factor),
            None => (Arc::clone(&loaded.buffer), loaded.factor),
        }
    }

    /// Restarts playback on the buffer for the current speed, keeping the
    /// position, when it differs from what is queued.
    fn apply_speed(&mut self) {
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let (wanted, factor) = Self::buffer_for(loaded, &self.stretches, self.speed);
        if self.output.is_none() {
            // A paused clip can change speed without reopening the device.
            if let Some(loaded) = self.loaded.as_mut() {
                loaded.buffer = wanted;
                loaded.factor = factor;
            }
            return;
        }
        if Arc::ptr_eq(&wanted, &loaded.buffer) {
            return;
        }
        let total = clip_length(loaded.frames());
        let fraction = if total > Duration::ZERO {
            (self.status(&loaded.message).position.as_secs_f64() / total.as_secs_f64()) as f32
        } else {
            0.0
        }
        .clamp(0.0, 1.0);
        let paused = loaded.paused;
        if self.restart(fraction).is_ok() && paused {
            if let Some((_, sink)) = &self.output {
                sink.pause();
            }
            if let Some(loaded) = self.loaded.as_mut() {
                loaded.paused = true;
            }
        }
    }

    /// Builds the compression for the current speed in the background, if it
    /// is still missing. Replacing an outstanding job cancels it, and so does
    /// going back to 1x, which needs none.
    fn ensure_stretch(&mut self) {
        let factor = self.speed;
        if factor <= 1.0 {
            self.stretching = None;
            return;
        }
        if self.stretches.iter().any(|(built, _)| *built == factor)
            || self
                .stretching
                .as_ref()
                .is_some_and(|job| job.factor == factor)
        {
            return;
        }
        let Some(loaded) = &self.loaded else {
            return;
        };
        let samples = Arc::clone(&loaded.samples);
        let channels = usize::from(loaded.channels.get());
        let waker = self.waker.clone();
        let slot: StretchedSlot = Default::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let thread_slot = Arc::clone(&slot);
        let thread_cancelled = Arc::clone(&cancelled);
        let spawned = std::thread::Builder::new()
            .name("voice-stretch".to_owned())
            .spawn(move || {
                let Some(compressed) = compress_clip(&samples, channels, factor, &thread_cancelled)
                else {
                    return;
                };
                *thread_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(compressed));
                waker.wake();
            });
        if spawned.is_ok() {
            self.stretching = Some(Stretching {
                factor,
                slot,
                cancelled,
            });
        }
    }

    /// Plays or pauses a message. New and finished clips decode first.
    pub fn toggle(&mut self, message: &str, path: &Path) -> Result<(), String> {
        match self.loaded.as_mut() {
            Some(loaded) if loaded.message == message => {
                if self.output.is_none() {
                    // Paused clips release their player so the shared device
                    // can sleep. Reopen it at the remembered position.
                    let fraction = fraction_of(loaded.base, loaded.frames());
                    return self.restart(fraction);
                }
                if let Some((_, sink)) = &self.output {
                    sink.pause();
                    loaded.base = (loaded.base + sink.get_pos().mul_f32(loaded.factor))
                        .min(clip_length(loaded.frames()));
                    loaded.paused = true;
                }
                // A paused rodio player still produces silence forever and
                // keeps the mixer busy, preventing the device from idling.
                self.output = None;
                Ok(())
            }
            _ => self.load(message, path, 0.0),
        }
    }

    /// Seeks to a fraction from 0 to 1 and starts playback.
    pub fn seek(&mut self, message: &str, path: &Path, fraction: f32) -> Result<(), String> {
        match &self.loaded {
            Some(loaded) if loaded.message == message => self.restart(fraction),
            _ => self.load(message, path, fraction),
        }
    }

    /// Clears the loaded clip and releases the output device.
    pub fn stop(&mut self) {
        self.output = None;
        self.loaded = None;
        self.decoding = None;
        self.stretches.clear();
        self.stretching = None;
        // A clip the reader stopped is not one that played to its end.
        self.finished = None;
        self.ended = None;
    }

    /// Lets go of a clip that played to its end: the output device, the
    /// samples (11.5 MB a minute) and their faster copies. Played again, it
    /// decodes again.
    fn finish(&mut self) {
        let Some(loaded) = self.loaded.take() else {
            return;
        };
        self.output = None;
        self.stretches.clear();
        self.stretching = None;
        self.finished = Some(loaded.message.clone());
        let total = clip_length(loaded.frames());
        self.ended = Some((loaded.message, total));
    }

    /// The message of the clip in the player, until it ends.
    pub fn current(&self) -> Option<&str> {
        self.loaded.as_ref().map(|loaded| loaded.message.as_str())
    }

    /// Plays or pauses the clip in the player, whichever chat is on screen.
    pub fn toggle_current(&mut self) -> Result<(), String> {
        match self.current().map(str::to_owned) {
            // Holding the clip, `toggle` never reads the path.
            Some(message) => self.toggle(&message, Path::new("")),
            None => Ok(()),
        }
    }

    /// Plays `samples`, mono 48 kHz, as the clip of `message`, from a
    /// fraction from 0 to 1, without decoding a file.
    pub fn play_samples(
        &mut self,
        message: &str,
        samples: Arc<Vec<f32>>,
        start: f32,
    ) -> Result<(), String> {
        self.stop();
        if samples.is_empty() {
            return Err("The clip is empty".to_owned());
        }
        self.loaded = Some(Loaded {
            message: message.to_owned(),
            channels: mono(),
            buffer: Arc::clone(&samples),
            samples,
            factor: 1.0,
            base: Duration::ZERO,
            // Playing only once `restart` has a sound device: a device that
            // fails to open leaves the clip paused, to try again on Play.
            paused: true,
        });
        self.restart(start)?;
        self.ensure_stretch();
        Ok(())
    }

    /// Pauses the clip that is playing, and drops one still decoding, which
    /// would otherwise start playing once it is ready.
    pub fn hold(&mut self) -> Result<(), String> {
        self.decoding = None;
        if self.is_playing() {
            self.toggle_current()
        } else {
            Ok(())
        }
    }

    /// Whether the clip of `message` is in the player, playing or paused. One
    /// that played to its end is let go.
    pub fn holds(&self, message: &str) -> bool {
        self.loaded
            .as_ref()
            .is_some_and(|loaded| loaded.message == message)
    }

    /// Holds a paused clip of `message`, without a sound device.
    #[cfg(any(test, feature = "demo"))]
    pub fn hold_paused(&mut self, message: &str) {
        let samples = Arc::new(vec![0.0; 48_000 * 4]);
        self.loaded = Some(Loaded {
            message: message.to_owned(),
            channels: mono(),
            buffer: samples.clone(),
            samples,
            factor: 1.0,
            base: Duration::from_secs(1),
            paused: true,
        });
    }

    /// Holds a playing clip of `message`, without a sound device.
    #[cfg(test)]
    pub(crate) fn hold_playing(&mut self, message: &str) {
        self.hold_paused(message);
        if let Some(loaded) = &mut self.loaded {
            loaded.paused = false;
        }
    }

    /// Where the clip being decoded will start, as a fraction from 0 to 1.
    #[cfg(test)]
    pub fn decoding_start(&self) -> Option<f32> {
        self.decoding.as_ref().map(|decoding| decoding.start)
    }

    /// Takes the message whose clip just played to its end, once. The app uses
    /// it to carry on with the next unplayed voice message.
    pub fn take_finished(&mut self) -> Option<String> {
        self.finished.take()
    }

    /// Whether audio is currently playing.
    pub fn is_playing(&self) -> bool {
        self.decoding.is_some() || self.loaded.as_ref().is_some_and(|loaded| !loaded.paused)
    }

    pub fn status(&self, message: &str) -> Status {
        if let Some(decoding) = &self.decoding
            && decoding.message == message
        {
            return Status {
                state: State::Loading,
                ..Status::IDLE
            };
        }
        match &self.loaded {
            Some(loaded) if loaded.message == message => {
                let total = clip_length(loaded.frames());
                let position = self
                    .output
                    .as_ref()
                    .map(|(_, sink)| loaded.base + sink.get_pos().mul_f32(loaded.factor))
                    .unwrap_or(loaded.base)
                    .min(total);
                Status {
                    state: if loaded.paused {
                        State::Paused
                    } else {
                        State::Playing
                    },
                    position,
                    total,
                }
            }
            _ => match &self.ended {
                Some((ended, total)) if ended == message => Status {
                    total: *total,
                    ..Status::IDLE
                },
                _ => Status::IDLE,
            },
        }
    }

    /// Generated waveform for a decoded clip.
    pub fn bars(&self, message: &str) -> Option<&[u8]> {
        self.bars.get(message).map(Vec::as_slice)
    }

    /// Takes a decoded clip, paused at `start` until the output opens: if it
    /// cannot, play tries again, with the faster copy on its way.
    fn take_decoded(&mut self, message: String, clip: DecodedClip, start: f32) {
        let samples = Arc::new(clip.samples);
        let frames = samples.len() / usize::from(clip.channels.get());
        self.bars
            .entry(message.clone())
            .or_insert_with(|| voice::waveform(&samples));
        self.loaded = Some(Loaded {
            message,
            channels: clip.channels,
            buffer: Arc::clone(&samples),
            factor: 1.0,
            base: clip_length(frames).mul_f32(start.clamp(0.0, 1.0)),
            samples,
            paused: true,
        });
        self.ensure_stretch();
    }

    /// Handles completed decodes and finished playback once per frame.
    pub fn poll(&mut self) -> Result<(), String> {
        let decoded = self.decoding.as_ref().and_then(|decoding| {
            decoding
                .slot
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take()
        });
        if let Some(result) = decoded {
            let Decoding { message, start, .. } = self.decoding.take().expect("just seen");
            let samples = result?;
            if samples.samples.is_empty() {
                return Err("The clip is empty".to_owned());
            }
            self.take_decoded(message, samples, start);
            self.restart(start)?;
        }
        let compressed = self
            .stretching
            .as_ref()
            .and_then(|job| job.slot.lock().unwrap_or_else(|p| p.into_inner()).take());
        if let Some(samples) = compressed {
            let factor = self.stretching.take().expect("just seen").factor;
            self.stretches.push((factor, samples));
            self.apply_speed();
            // The speed may have moved on while this compression built.
            self.ensure_stretch();
        }
        self.recover_output()?;
        if let (Some(loaded), Some((_, sink))) = (&self.loaded, &self.output)
            && !loaded.paused
            && sink.empty()
        {
            self.finish();
        }
        Ok(())
    }

    /// Drops an output whose stream keeps failing (#507). A clip that was
    /// playing carries on from where it was on a newly opened device, once;
    /// if that fails again soon after, it pauses there until played again.
    fn recover_output(&mut self) -> Result<(), String> {
        if !self
            .output
            .as_ref()
            .is_some_and(|(output, _)| output.failed())
        {
            return Ok(());
        }
        let Some(message) = self.loaded.as_ref().map(|loaded| loaded.message.clone()) else {
            self.output = None;
            return Ok(());
        };
        let position = self.status(&message).position;
        self.output = None;
        let Some(loaded) = self.loaded.as_mut() else {
            return Ok(());
        };
        loaded.base = position;
        let paused = loaded.paused;
        let fraction = fraction_of(position, loaded.frames());
        let recent = self
            .output_failed
            .is_some_and(|at| at.elapsed() < OUTPUT_RETRY);
        self.output_failed = Some(Instant::now());
        if paused {
            return Ok(());
        }
        if recent {
            loaded.paused = true;
            return Err("The sound output stopped working. Press play to try again".to_owned());
        }
        self.restart(fraction)
    }

    fn load(&mut self, message: &str, path: &Path, start: f32) -> Result<(), String> {
        self.stop();
        let slot: Decoded = Default::default();
        let path = path.to_owned();
        let waker = self.waker.clone();
        let thread_slot = Arc::clone(&slot);
        let spawned = std::thread::Builder::new()
            .name("voice-decode".to_owned())
            .spawn(move || {
                let result = decode_file(&path);
                *thread_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(result);
                waker.wake();
            });
        if let Err(error) = spawned {
            return Err(format!("Could not decode audio: {error}"));
        }
        self.decoding = Some(Decoding {
            message: message.to_owned(),
            start,
            slot,
        });
        Ok(())
    }

    /// Plays the loaded clip from a fraction from 0 to 1.
    fn restart(&mut self, fraction: f32) -> Result<(), String> {
        let Some(loaded) = self.loaded.as_mut() else {
            return Ok(());
        };
        // The sink always plays at 1x: running it faster sharpens the voice,
        // so speeds above 1x queue a time-compressed copy of the clip.
        let (buffer, factor) = Self::buffer_for(loaded, &self.stretches, self.speed);
        let total = clip_length(loaded.frames());
        if self.output.is_none() {
            let waker = self.waker.clone();
            let device = open_output(Some(Arc::new(move || waker.wake())))?;
            let sink = rodio::Player::connect_new(device.mixer());
            self.output = Some((device, sink));
        }
        let (_, sink) = self.output.as_ref().expect("just opened");
        sink.clear();
        sink.append(playback_buffer(&buffer, loaded.channels, fraction));
        sink.play();
        loaded.buffer = buffer;
        loaded.factor = factor;
        loaded.base =
            Duration::from_secs_f64(fraction.clamp(0.0, 1.0) as f64 * total.as_secs_f64());
        loaded.paused = false;
        Ok(())
    }
}

fn playback_buffer(buffer: &[f32], channels: NonZero<u16>, fraction: f32) -> SamplesBuffer {
    let width = usize::from(channels.get());
    let frames = buffer.len() / width;
    let offset = ((fraction.clamp(0.0, 1.0) * frames as f32) as usize).min(frames) * width;
    SamplesBuffer::new(channels, rate(), buffer[offset..].to_vec())
}

fn compress_clip(
    samples: &[f32],
    channels: usize,
    factor: f32,
    cancelled: &AtomicBool,
) -> Option<Vec<f32>> {
    if channels == 1 {
        return crate::timestretch::speed_up_unless(samples, factor, cancelled);
    }
    // The video player already stretches interleaved channels in sync.
    let compressed = crate::timestretch::Stream::new(samples.iter().copied(), channels, factor)
        .take_while(|_| !cancelled.load(Ordering::Relaxed))
        .collect();
    (!cancelled.load(Ordering::Relaxed)).then_some(compressed)
}

/// How soon after a failed output another failure pauses playback rather
/// than reopening the device.
const OUTPUT_RETRY: Duration = Duration::from_secs(10);

/// Where `position` falls in a clip of `frames`, from 0 to 1.
fn fraction_of(position: Duration, frames: usize) -> f32 {
    let total = clip_length(frames);
    if total.is_zero() {
        return 0.0;
    }
    (position.as_secs_f64() / total.as_secs_f64()).clamp(0.0, 1.0) as f32
}

fn clip_length(frames: usize) -> Duration {
    Duration::from_secs_f64(frames as f64 / f64::from(voice::RATE))
}

/// Decodes a file for playback, keeping stereo when present.
fn decode_file(path: &Path) -> Result<DecodedClip, String> {
    let read_error = |error| format!("Could not read the audio: {error}");
    let mut file = std::fs::File::open(path).map_err(read_error)?;
    let mut head = [0; 4];
    match file.read_exact(&mut head) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {}
        Err(error) => return Err(read_error(error)),
    }
    file.rewind().map_err(read_error)?;
    if &head == b"OggS" {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(read_error)?;
        let frame_limit = voice::RATE as usize * voice::LONGEST_CLIP_SECONDS as usize;
        if let Ok((samples, channels)) = voice::decode_for_playback(&bytes, frame_limit) {
            return Ok(DecodedClip {
                samples,
                channels: NonZero::new(channels).expect("Opus channel count is positive"),
            });
        }
        file.rewind().map_err(read_error)?;
    }
    // The decoder needs length and seeking for M4A files whose index
    // follows the audio.
    let decoder = rodio::Decoder::try_from(file)
        .map_err(|error| format!("Could not decode the audio: {error}"))?;
    let channels = decoder.channels().get();
    let rate = decoder.sample_rate().get();
    // As for OGG/Opus, the decoded length is bounded, not the file's. The
    // budget is fixed, an hour of 48 kHz stereo, whatever rate and channels
    // the file claims: a file at a higher rate or with more channels gets a
    // shorter time, never more memory.
    let limit = (voice::RATE as usize * 2).min(rate as usize * usize::from(channels))
        * voice::LONGEST_CLIP_SECONDS as usize;
    let interleaved: Vec<f32> = decoder.take(limit + 1).collect();
    if interleaved.len() > limit || too_long(interleaved.len(), channels, rate) {
        return Err("Could not decode the audio: it is too long to play".to_owned());
    }
    if channels == 2 {
        Ok(DecodedClip {
            samples: voice::resample_at_rate(interleaved, 2, rate),
            channels: NonZero::new(2).unwrap(),
        })
    } else {
        Ok(DecodedClip {
            samples: voice::mono_at_rate(&interleaved, channels, rate),
            channels: mono(),
        })
    }
}

/// Whether `samples` interleaved over `channels` at `rate` last longer than
/// `voice::LONGEST_CLIP_SECONDS`. The sample budget alone lets a low-rate
/// file through, and resampling it to 48 kHz would multiply it.
fn too_long(samples: usize, channels: u16, rate: u32) -> bool {
    let frames = samples as u64 / u64::from(channels.max(1));
    frames > u64::from(rate) * voice::LONGEST_CLIP_SECONDS
}

type Outcome = Arc<Mutex<Option<Result<Vec<f32>, String>>>>;

/// Records until told to stop, pushing a level per 50 ms and calling the
/// wake function after each, and returns the mono 48 kHz samples.
type Take = fn(&AtomicBool, &Live, &dyn Fn()) -> Result<Vec<f32>, String>;

/// What a take shows while it records: a loudness per 50 ms, and when the
/// microphone first delivered sound.
#[derive(Default)]
struct Live {
    levels: Mutex<Vec<f32>>,
    /// Unset while the device wakes: a USB microphone the system suspended
    /// takes a few hundred milliseconds to deliver its first samples, and
    /// anything said before then is not recorded, so the take's time and its
    /// light wait for them.
    began: std::sync::OnceLock<Instant>,
    /// Even while recording and odd while paused, moving on at every pause
    /// and resume, so audio and the take so far tell which pause they belong
    /// to. Shared with the thread that reads the microphone, which tags each
    /// block with it as it is read.
    phase: Arc<AtomicU64>,
    /// When the current pause began and how long earlier pauses lasted, so
    /// the take's time counts only what was recorded.
    pauses: Mutex<Pauses>,
    /// The take so far as mono 48 kHz samples, published once a pause takes
    /// effect so it can be listened to; cleared on resume, under this lock
    /// with [`Live::phase`] moving on.
    so_far: Mutex<Option<Arc<Vec<f32>>>>,
    /// The microphone's channel count and sample rate, once it is open.
    format: std::sync::OnceLock<(u16, u32)>,
}

#[derive(Default)]
struct Pauses {
    since: Option<Instant>,
    total: Duration,
}

impl Pauses {
    /// How long the take has been paused in all.
    fn paused_for(&self) -> Duration {
        self.total + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }
}

impl Live {
    fn push(&self, level: f32) {
        self.levels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(level);
    }

    fn begin(&self) {
        let _ = self.began.set(Instant::now());
    }

    fn phase(&self) -> u64 {
        self.phase.load(Ordering::Relaxed)
    }

    fn is_paused(&self) -> bool {
        paused(self.phase())
    }

    /// Publishes `heard`, interleaved in the microphone's format, as the
    /// take so far of the pause `phase`, unless that pause has already
    /// ended: converting a long take takes a while, and a resume meanwhile
    /// makes this copy out of date.
    fn publish(&self, heard: &[f32], phase: u64) {
        let (channels, rate) = self.format.get().copied().unwrap_or((1, voice::RATE));
        let mono = voice::mono_at_rate(heard, channels, rate);
        let mut so_far = self.so_far.lock().unwrap_or_else(|p| p.into_inner());
        if self.phase() == phase {
            *so_far = Some(Arc::new(mono));
        }
    }

    /// Ends the pause: forgets the take so far and moves the phase on under
    /// one lock, so a copy still being made for this pause is not published.
    fn resume(&self) {
        let mut so_far = self.so_far.lock().unwrap_or_else(|p| p.into_inner());
        *so_far = None;
        self.phase.fetch_add(1, Ordering::Relaxed);
    }
}

/// Whether a [`Live::phase`] is a pause.
fn paused(phase: u64) -> bool {
    phase % 2 == 1
}

/// What [`Player`] calls the paused take it plays back.
const TAKE_SO_FAR: &str = "voice-take-so-far";

/// Records from the default microphone until told to stop.
pub struct Recorder {
    stop: Arc<AtomicBool>,
    /// Loudness for each recorded 50 ms segment, and when sound first came.
    live: Arc<Live>,
    /// While set, a new level waits for the window's next frame instead of
    /// asking for one, so the waveform steps with a screen reader attached.
    stepped: Arc<AtomicBool>,
    outcome: Outcome,
    thread: Option<std::thread::JoinHandle<()>>,
    waker: Waker,
    /// Plays the take so far back while paused.
    playback: Option<Player>,
}

impl Recorder {
    pub fn start(waker: Waker) -> Self {
        Self::spawn(waker, record)
    }

    /// Records a synthetic voice instead of the microphone, at the pace a
    /// real take would, for offline demos: the waveform grows while it runs
    /// and sending it yields that many seconds of a speech-like tone.
    #[cfg(any(test, feature = "demo"))]
    pub fn simulated(waker: Waker) -> Self {
        Self::spawn(waker, rehearse)
    }

    fn spawn(waker: Waker, body: Take) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let live: Arc<Live> = Default::default();
        let stepped = Arc::new(AtomicBool::new(false));
        let outcome: Outcome = Default::default();
        let playback_waker = waker.clone();
        let spawned = {
            let stop = Arc::clone(&stop);
            let live = Arc::clone(&live);
            let stepped = Arc::clone(&stepped);
            let outcome = Arc::clone(&outcome);
            std::thread::Builder::new()
                .name("voice-record".to_owned())
                .spawn(move || {
                    let wake = || {
                        if !stepped.load(Ordering::Relaxed) {
                            waker.wake();
                        }
                    };
                    let result = body(&stop, &live, &wake);
                    *outcome.lock().unwrap_or_else(|p| p.into_inner()) = Some(result);
                    waker.wake();
                })
        };
        let thread = match spawned {
            Ok(thread) => Some(thread),
            Err(error) => {
                *outcome.lock().unwrap_or_else(|p| p.into_inner()) = Some(Err(error.to_string()));
                None
            }
        };
        Self {
            stop,
            live,
            stepped,
            outcome,
            thread,
            waker: playback_waker,
            playback: None,
        }
    }

    /// Simulated recorder for demos and tests.
    #[cfg(any(test, feature = "demo"))]
    pub fn rehearsal() -> Self {
        let levels: Vec<f32> = (0..90)
            .map(|index| 0.05 + 0.2 * ((index as f32 * 0.6).sin().abs()))
            .collect();
        let live = Live {
            levels: Mutex::new(levels),
            began: Instant::now()
                .checked_sub(Duration::from_millis(4_500))
                .map(std::sync::OnceLock::from)
                .unwrap_or_default(),
            ..Default::default()
        };
        Self {
            stop: Arc::new(AtomicBool::new(true)),
            live: Arc::new(live),
            stepped: Default::default(),
            outcome: Default::default(),
            thread: None,
            waker: Waker::default(),
            playback: None,
        }
    }

    /// A simulated take paused at 4.5 seconds, with that much of a
    /// speech-like tone to listen back to.
    #[cfg(any(test, feature = "demo"))]
    pub fn paused_rehearsal() -> Self {
        let recorder = Self::rehearsal();
        let mut take = Vec::new();
        for segment in 0..90 {
            take.extend(rehearsal_segment(segment * voice::RATE as usize / 20));
        }
        *recorder
            .live
            .so_far
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(take));
        recorder.live.phase.store(1, Ordering::Relaxed);
        *recorder
            .live
            .pauses
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Pauses {
            since: Some(Instant::now()),
            total: Duration::ZERO,
        };
        recorder
    }

    /// [`Recorder::paused_rehearsal`] whose microphone went away meanwhile.
    #[cfg(test)]
    pub(crate) fn ended_rehearsal() -> Self {
        let recorder = Self::paused_rehearsal();
        *recorder.outcome.lock().unwrap() = Some(Ok(vec![0.1; voice::RATE as usize]));
        recorder
    }

    /// Creates a completed synthetic recording without opening an audio device.
    #[cfg(test)]
    pub(crate) fn recorded_fixture(samples: Vec<f32>) -> Self {
        let recorder = Self::rehearsal();
        *recorder.outcome.lock().unwrap_or_else(|p| p.into_inner()) = Some(Ok(samples));
        recorder
    }

    /// How long the take has recorded sound: zero while the microphone
    /// wakes.
    pub fn elapsed(&self) -> Duration {
        let Some(began) = self.live.began.get() else {
            return Duration::ZERO;
        };
        let paused = self
            .live
            .pauses
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .paused_for();
        began.elapsed().saturating_sub(paused)
    }

    /// Pauses the take: what the microphone hears from now on is dropped
    /// until [`Recorder::resume`], and what was recorded can be played back
    /// once [`Recorder::so_far`] has it. A take that is not listening yet
    /// has nothing to pause.
    pub fn pause(&mut self) {
        if !self.listening() || self.is_paused() {
            return;
        }
        self.live
            .pauses
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .since = Some(Instant::now());
        self.live.phase.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether recording ended by itself: the microphone went away, or the
    /// take reached its longest. Nothing more can be recorded into it.
    pub fn ended(&self) -> bool {
        self.outcome
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    /// Records again after a pause, stopping any playback of the take.
    pub fn resume(&mut self) {
        if !self.is_paused() {
            return;
        }
        self.playback = None;
        {
            let mut pauses = self.live.pauses.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(since) = pauses.since.take() {
                pauses.total += since.elapsed();
            }
        }
        self.live.resume();
    }

    pub fn is_paused(&self) -> bool {
        self.live.is_paused()
    }

    /// The take so far as mono 48 kHz samples, once a pause has taken effect.
    pub fn so_far(&self) -> Option<Arc<Vec<f32>>> {
        self.live
            .so_far
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Plays or pauses the paused take. Does nothing until the take so far
    /// is ready, and while recording.
    pub fn toggle_playback(&mut self) -> Result<(), String> {
        let Some(take) = self.so_far().filter(|_| self.is_paused()) else {
            return Ok(());
        };
        let waker = self.waker.clone();
        let player = self.playback.get_or_insert_with(|| Player::new(waker));
        if player.holds(TAKE_SO_FAR) {
            player.toggle(TAKE_SO_FAR, Path::new(""))
        } else {
            player.play_samples(TAKE_SO_FAR, take, 0.0)
        }
    }

    /// Plays the paused take from a fraction from 0 to 1.
    pub fn seek_playback(&mut self, fraction: f32) -> Result<(), String> {
        let Some(take) = self.so_far().filter(|_| self.is_paused()) else {
            return Ok(());
        };
        let waker = self.waker.clone();
        let player = self.playback.get_or_insert_with(|| Player::new(waker));
        if player.holds(TAKE_SO_FAR) {
            player.seek(TAKE_SO_FAR, Path::new(""), fraction)
        } else {
            player.play_samples(TAKE_SO_FAR, take, fraction)
        }
    }

    /// Pauses playback of the take, if it is playing.
    pub fn hold_playback(&mut self) {
        if let Some(player) = self.playback.as_mut()
            && player.status(TAKE_SO_FAR).state == State::Playing
            && let Err(error) = player.toggle(TAKE_SO_FAR, Path::new(""))
        {
            log::debug!("recording: could not pause playback: {error}");
        }
    }

    /// Where playback of the paused take is, and how long the take is.
    pub fn playback(&self) -> Status {
        match &self.playback {
            Some(player) => player.status(TAKE_SO_FAR),
            None => Status {
                total: self
                    .so_far()
                    .map_or(Duration::ZERO, |take| clip_length(take.len())),
                ..Status::IDLE
            },
        }
    }

    /// Whether the paused take is playing.
    pub fn is_playing_back(&self) -> bool {
        self.playback.as_ref().is_some_and(Player::is_playing)
    }

    /// Notices playback reaching the end of the take, once per frame.
    pub fn poll_playback(&mut self) -> Result<(), String> {
        match self.playback.as_mut() {
            Some(player) => {
                let polled = player.poll();
                // The take is not a message: nothing plays after it.
                player.take_finished();
                polled
            }
            None => Ok(()),
        }
    }

    /// Whether sound has started to arrive, so what is said now is recorded.
    pub fn listening(&self) -> bool {
        self.live.began.get().is_some()
    }

    /// Stops new levels from asking for a frame of their own while
    /// `stepped`: the window then draws them on its stepped schedule.
    pub fn set_stepped(&self, stepped: bool) {
        self.stepped.store(stepped, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn is_stepped(&self) -> bool {
        self.stepped.load(Ordering::Relaxed)
    }

    pub fn levels(&self) -> Vec<f32> {
        self.live
            .levels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Error that stopped recording early.
    pub fn failure(&self) -> Option<String> {
        match self
            .outcome
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            Some(Err(error)) => Some(error.clone()),
            _ => None,
        }
    }

    /// Stops and returns mono 48 kHz samples.
    pub fn finish(mut self) -> Result<Vec<f32>, String> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.outcome
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .unwrap_or_else(|| Err("No audio was recorded".to_owned()))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A speech-like tone for [`Recorder::simulated`], one level per 50 ms.
#[cfg(any(test, feature = "demo"))]
fn rehearse(stop: &AtomicBool, live: &Live, wake: &dyn Fn()) -> Result<Vec<f32>, String> {
    live.begin();
    let mut samples = Vec::new();
    let mut published = None;
    while !stop.load(Ordering::Relaxed) {
        let phase = live.phase();
        if paused(phase) {
            if published != Some(phase) {
                live.publish(&samples, phase);
                published = Some(phase);
                wake();
            }
            std::thread::sleep(POLL_MICROPHONE);
            continue;
        }
        let start = samples.len();
        samples.extend(rehearsal_segment(start));
        let peak = samples[start..]
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        live.push(peak * 0.7);
        wake();
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(samples)
}

/// 50 ms of [`rehearse`]'s tone, from sample `start` of the take.
#[cfg(any(test, feature = "demo"))]
fn rehearsal_segment(start: usize) -> impl Iterator<Item = f32> {
    let segment = voice::RATE as usize / 20;
    (start..start + segment).map(|index| {
        let t = index as f32 / voice::RATE as f32;
        (t * 180.0 * std::f32::consts::TAU).sin() * 0.35 * ((t * 2.3).sin() * (t * 0.9).cos()).abs()
    })
}

fn record(stop: &AtomicBool, live: &Live, wake: &dyn Fn()) -> Result<Vec<f32>, String> {
    record_from(open_microphone, STALLED_MICROPHONE, stop, live, wake)
}

/// Opens the microphone picked in Settings, else the default, with its channel count and sample
/// rate.
fn open_microphone() -> Result<(Microphone, u16, u32), String> {
    let choice = preferred().microphone;
    let microphone = Microphone::open(
        preferred::device(choice.as_deref()),
        "voice recording",
        false,
    )?;
    let channels = microphone.channels();
    let rate = microphone.rate();
    Ok((microphone, channels, rate))
}

/// Records from the microphone `open` returns, as mono 48 kHz samples.
///
/// The microphone is opened and read on a thread of its own, which may wait
/// for the device to open, and this one waits for it with a timeout: a
/// device that stalls without reporting an error cannot keep a stop or the
/// stall limit from ending the recording.
fn record_from<M: Iterator<Item = f32>>(
    open: impl FnOnce() -> Result<(M, u16, u32), String> + Send + 'static,
    stalled: Duration,
    stop: &AtomicBool,
    live: &Live,
    wake: &dyn Fn(),
) -> Result<Vec<f32>, String> {
    let done = Arc::new(AtomicBool::new(false));
    let (opened_tx, opened) = mpsc::channel();
    let (samples_tx, samples) = mpsc::channel();
    {
        let done = Arc::clone(&done);
        let phase = Arc::clone(&live.phase);
        std::thread::Builder::new()
            .name("voice-microphone".to_owned())
            .spawn(move || {
                let (mut microphone, channels, rate) = match open() {
                    Ok(opened) => opened,
                    Err(error) => {
                        let _ = opened_tx.send(Err(error));
                        return;
                    }
                };
                let _ = opened_tx.send(Ok((channels, rate)));
                // 10 ms blocks: a stop drops at most the block still being read.
                let block = (chunk_len(channels, rate) / 5).max(1);
                read_microphone(&mut microphone, block, &done, &phase, &samples_tx);
            })
            .map_err(|error| format!("Could not start recording: {error}"))?;
    }
    let outcome = loop {
        match opened.recv_timeout(POLL_MICROPHONE) {
            Ok(Ok((channels, rate))) => {
                let _ = live.format.set((channels, rate));
                let chunk = chunk_len(channels, rate);
                let heard = capture(&samples, chunk, stalled, stop, &done, live, wake);
                break Ok((heard, channels, rate));
            }
            Ok(Err(error)) => break Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) if !stop.load(Ordering::Relaxed) => {}
            // Stopped before the microphone was open.
            Err(mpsc::RecvTimeoutError::Timeout) => break Ok((Vec::new(), 1, voice::RATE)),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err("Could not open the microphone".to_owned());
            }
        }
    };
    done.store(true, Ordering::Relaxed);
    let (heard, channels, rate) = outcome?;
    if heard.is_empty() {
        return Err("The microphone did not record any audio".to_owned());
    }
    Ok(voice::mono_at_rate(&heard, channels, rate))
}

/// Samples in 50 ms of interleaved audio: one loudness for the live bars.
fn chunk_len(channels: u16, rate: u32) -> usize {
    (rate as usize * usize::from(channels) / 20).max(1)
}

/// How long the microphone may go without a sample before the recording ends.
///
/// A read comes back empty whenever the microphone has captured nothing
/// new, so an empty read alone does not mean the device is gone (#382).
const STALLED_MICROPHONE: Duration = Duration::from_secs(1);

/// How often a wait for the microphone looks at the stop and stall limits.
const POLL_MICROPHONE: Duration = Duration::from_millis(10);

/// Samples as the microphone delivered them, with the take's
/// [`Live::phase`] when they were read: a block heard during a pause stays
/// out of the take even if it is collected after the resume.
struct Block {
    samples: Vec<f32>,
    phase: u64,
}

/// Sends the microphone's samples in blocks of up to `block`, tagged with
/// `phase`, until `done` or until nobody is listening. Empty reads are
/// waited out, not taken for the end of the device (see
/// [`STALLED_MICROPHONE`]).
fn read_microphone(
    microphone: &mut impl Iterator<Item = f32>,
    block: usize,
    done: &AtomicBool,
    phase: &AtomicU64,
    samples: &mpsc::Sender<Block>,
) {
    let mut last = phase.load(Ordering::Relaxed);
    while !done.load(Ordering::Relaxed) {
        let read: Vec<f32> = microphone.by_ref().take(block).collect();
        let now = phase.load(Ordering::Relaxed);
        // The block holds what was heard since the read before it, so after
        // a resume it can begin with sound from the pause.
        let resumed = now != last && !paused(now);
        last = now;
        if read.is_empty() {
            std::thread::sleep(POLL_MICROPHONE);
            continue;
        }
        if resumed {
            continue;
        }
        let block = Block {
            samples: read,
            phase: now,
        };
        if samples.send(block).is_err() {
            return;
        }
    }
}

/// Collects `samples` until `stop`, keeping a loudness per `chunk`, or until
/// none has arrived for `stalled` since the first. Waiting for the first is
/// left to `stop`: a device can be slow to start. Sets `done` for the reader
/// and keeps what had already arrived.
fn capture(
    samples: &mpsc::Receiver<Block>,
    chunk: usize,
    stalled: Duration,
    stop: &AtomicBool,
    done: &AtomicBool,
    live: &Live,
    wake: &dyn Fn(),
) -> Vec<f32> {
    let started = Instant::now();
    let mut last_sample: Option<Instant> = None;
    let mut heard = Vec::new();
    // Samples heard since the last loudness.
    let mut pending = 0;
    let mut take = |heard: &mut Vec<f32>, block: Vec<f32>| {
        live.begin();
        pending += block.len();
        heard.extend(block);
        let mut measured = false;
        while pending >= chunk {
            let end = heard.len() - (pending - chunk);
            let samples = &heard[end - chunk..end];
            let loudness = (samples.iter().map(|s| s * s).sum::<f32>() / chunk as f32).sqrt();
            live.push(loudness);
            pending -= chunk;
            measured = true;
        }
        if measured {
            wake();
        }
    };
    // Pauses as this loop saw them: the longest take counts recorded time.
    let mut paused_since: Option<Instant> = None;
    let mut paused_for = Duration::ZERO;
    let recorded = |paused_since: Option<Instant>, paused_for: Duration| {
        started.elapsed().saturating_sub(
            paused_for + paused_since.map_or(Duration::ZERO, |since| since.elapsed()),
        )
    };
    // The pause whose take so far was last published.
    let mut published = None;
    while !stop.load(Ordering::Relaxed) && recorded(paused_since, paused_for) < LONGEST_RECORDING {
        match (live.is_paused(), paused_since) {
            (true, None) => paused_since = Some(Instant::now()),
            (false, Some(since)) => {
                paused_for += since.elapsed();
                paused_since = None;
            }
            _ => {}
        }
        match samples.recv_timeout(POLL_MICROPHONE) {
            Ok(block) => {
                last_sample = Some(Instant::now());
                // While paused the microphone is still read, so it neither
                // backs up nor looks stalled, but what it hears is dropped.
                // The first block of a pause comes after everything heard
                // before it, so the take so far is complete then.
                if !paused(block.phase) {
                    take(&mut heard, block.samples);
                } else if published != Some(block.phase) {
                    live.publish(&heard, block.phase);
                    published = Some(block.phase);
                    wake();
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if last_sample.is_some_and(|last| last.elapsed() >= stalled) {
                    log::warn!("recording: the microphone stopped delivering audio");
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    done.store(true, Ordering::Relaxed);
    for block in samples.try_iter() {
        if !paused(block.phase) {
            take(&mut heard, block.samples);
        }
    }
    heard
}

/// Temporary recording path used before sending and archiving.
#[allow(dead_code)]
pub fn recording_path(dir: &Path) -> PathBuf {
    dir.join(format!("voice-{}.ogg", crate::util::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is left when the sound device cannot open.
    #[test]
    fn a_decoded_clip_waits_paused_with_its_faster_copy_on_the_way() {
        let mut player = Player::new(Waker::default());
        player.set_speed(2.0);
        player.take_decoded(
            "clip".to_owned(),
            DecodedClip {
                samples: vec![0.0; 48_000],
                channels: mono(),
            },
            0.5,
        );
        let status = player.status("clip");
        assert_eq!(status.state, State::Paused);
        assert_eq!(status.position, Duration::from_millis(500));
        assert_eq!(player.stretching.as_ref().map(|job| job.factor), Some(2.0));
    }

    #[test]
    fn stereo_wav_keeps_its_channels_at_seek_and_faster_speed() {
        // Each frame has a positive left and a negative right channel.
        let mut pcm = Vec::new();
        for frame in 0..24_000 {
            let left = 8_000i16 + (frame % 157) as i16 * 20;
            pcm.extend(left.to_le_bytes());
            pcm.extend((-left * 2).to_le_bytes());
        }
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + pcm.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(2u16.to_le_bytes());
        wav.extend(24_000u32.to_le_bytes());
        wav.extend(96_000u32.to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((pcm.len() as u32).to_le_bytes());
        wav.extend(pcm);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        std::fs::write(&path, &wav).unwrap();
        let clip = decode_file(&path).unwrap();
        assert_eq!(clip.channels.get(), 2);
        assert_eq!(clip.samples.len(), 96_000);
        let mut player = Player::new(Waker::default());
        player.take_decoded("clip".to_owned(), clip, 0.5);
        let status = player.status("clip");
        assert_eq!(status.total, Duration::from_secs(1));
        assert_eq!(status.position, Duration::from_millis(500));

        let loaded = player.loaded.as_ref().unwrap();
        let mut source = playback_buffer(&loaded.samples, loaded.channels, 0.53333);
        assert_eq!(source.channels().get(), 2);
        let (left, right) = (source.next().unwrap(), source.next().unwrap());
        assert!(left > 0.0 && right < 0.0);
        assert!((2.0 * left + right).abs() < 0.0001);

        let faster = compress_clip(&loaded.samples, 2, 2.0, &AtomicBool::new(false)).unwrap();
        assert_eq!(faster.len(), 48_000);
        assert!(
            faster[2000..]
                .chunks_exact(2)
                .all(|pair| (2.0 * pair[0] + pair[1]).abs() < 0.0001)
        );
        assert!(faster[2000..].chunks_exact(2).any(|pair| pair[0] > 0.2));
    }

    #[test]
    fn a_low_rate_file_is_bounded_by_its_time_not_its_samples() {
        let hour = voice::LONGEST_CLIP_SECONDS as usize;
        assert!(!too_long(48_000 * 2 * hour, 2, 48_000));
        assert!(too_long(48_000 * 2 * hour + 2, 2, 48_000));
        // Within the sample budget, but four hours at 8 kHz once resampled.
        assert!(too_long(48_000 * 2 * hour, 2, 8_000));
        assert!(too_long(48_000, 1, 1));
        assert!(!too_long(48_000, 1, 48_000));
    }

    /// A stepped recorder keeps recording, but its levels stop asking the
    /// window for frames of their own; unstepped, they ask again.
    #[test]
    fn a_stepped_recorder_records_without_asking_for_frames() {
        let ctx = egui::Context::default();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&asked);
        ctx.set_request_repaint_callback(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        // Once egui asks for no frame, the next request calls back.
        let settle = || crate::motion::tests::settle(&ctx);
        let waker = Waker::default();
        waker.attach(&ctx);
        let recorder = Recorder::simulated(waker);
        recorder.set_stepped(true);
        // Let a level already under way land first.
        std::thread::sleep(Duration::from_millis(80));
        settle();
        asked.store(0, Ordering::SeqCst);
        let before = recorder.levels().len();
        // Busy machines oversleep, so wait for progress instead of a fixed time.
        let waited = |done: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !done() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            done()
        };
        assert!(
            waited(&|| recorder.levels().len() >= before + 4),
            "still recording"
        );
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        recorder.set_stepped(false);
        assert!(waited(&|| asked.load(Ordering::SeqCst) >= 1));
        recorder.finish().expect("recorded");
    }

    /// A microphone that plays back a script; `None` is an empty read.
    struct Script<'a> {
        reads: std::collections::VecDeque<Option<f32>>,
        /// Set once the script runs out, as the reader stopping would.
        stop_at_end: Option<&'a AtomicBool>,
    }

    impl Iterator for Script<'_> {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            match self.reads.pop_front() {
                Some(read) => read,
                None => {
                    if let Some(stop) = self.stop_at_end {
                        stop.store(true, Ordering::Relaxed);
                    }
                    None
                }
            }
        }
    }

    #[test]
    fn a_stream_error_that_recovers_does_not_end_the_recording() {
        // A microphone answers None while nothing new has arrived (#382).
        let done = AtomicBool::new(false);
        let mut microphone = Script {
            reads: [Some(0.1), Some(0.2), None, Some(0.3), Some(0.4)].into(),
            stop_at_end: Some(&done),
        };
        let (samples, read) = mpsc::channel();
        read_microphone(&mut microphone, 2, &done, &AtomicU64::new(0), &samples);
        drop(samples);
        let blocks: Vec<Vec<f32>> = read.iter().map(|block| block.samples).collect();
        assert_eq!(blocks, [vec![0.1, 0.2], vec![0.3, 0.4]]);
    }

    #[test]
    fn a_block_read_across_a_resume_is_dropped() {
        let done = AtomicBool::new(false);
        let phase = AtomicU64::new(0);
        // Each sample, and the phase from the moment it is read.
        let mut script = [
            (0.1, 0),
            (0.2, 0),
            (0.8, 1),
            (0.8, 1),
            (0.9, 1),
            (0.9, 2),
            (0.3, 2),
            (0.4, 2),
        ]
        .into_iter();
        let mut microphone = std::iter::from_fn(|| match script.next() {
            Some((sample, now)) => {
                phase.store(now, Ordering::Relaxed);
                Some(sample)
            }
            None => {
                done.store(true, Ordering::Relaxed);
                None
            }
        });
        let (samples, read) = mpsc::channel();
        read_microphone(&mut microphone, 2, &done, &phase, &samples);
        drop(samples);
        let recorded: Vec<Vec<f32>> = read
            .iter()
            .filter(|block| !paused(block.phase))
            .map(|block| block.samples)
            .collect();
        assert_eq!(recorded, [vec![0.1, 0.2], vec![0.3, 0.4]]);
    }

    #[test]
    fn a_microphone_that_goes_silent_ends_the_recording() {
        let stop = AtomicBool::new(false);
        let (samples, read) = mpsc::channel();
        samples.send(block(vec![0.1, 0.2, 0.3])).unwrap();
        samples.send(block(vec![0.4])).unwrap();
        let levels = Live::default();
        let started = Instant::now();
        let heard = capture(
            &read,
            2,
            Duration::from_millis(30),
            &stop,
            &AtomicBool::new(false),
            &levels,
            &|| {},
        );
        assert!(started.elapsed() >= Duration::from_millis(30));
        assert_eq!(heard, [0.1, 0.2, 0.3, 0.4], "what was heard is kept");
        assert_eq!(
            levels.levels.lock().unwrap().len(),
            2,
            "one level per chunk"
        );
        assert!(!stop.load(Ordering::Relaxed));
        drop(samples);
    }

    #[test]
    fn stopping_keeps_audio_that_has_already_arrived() {
        let stop = AtomicBool::new(true);
        let (samples, read) = mpsc::channel();
        samples.send(block(vec![0.1, 0.2])).unwrap();
        samples.send(block(vec![0.3, 0.4, 0.5])).unwrap();
        let levels = Live::default();
        let heard = capture(
            &read,
            2,
            STALLED_MICROPHONE,
            &stop,
            &AtomicBool::new(false),
            &levels,
            &|| {},
        );
        assert_eq!(heard, [0.1, 0.2, 0.3, 0.4, 0.5]);
        assert_eq!(
            levels.levels.lock().unwrap().len(),
            2,
            "one level per chunk"
        );
    }

    #[test]
    fn a_take_begins_when_the_first_sound_arrives() {
        // A microphone the system suspended takes a few hundred milliseconds
        // to wake: the take's time starts with its first samples, not when
        // the device was asked for them.
        let stop = AtomicBool::new(true);
        let (samples, read) = mpsc::channel::<Block>();
        let live = Live::default();
        capture(
            &read,
            2,
            STALLED_MICROPHONE,
            &stop,
            &AtomicBool::new(false),
            &live,
            &|| {},
        );
        assert!(live.began.get().is_none(), "nothing has arrived yet");
        samples.send(block(vec![0.1, 0.2])).unwrap();
        capture(
            &read,
            2,
            STALLED_MICROPHONE,
            &stop,
            &AtomicBool::new(false),
            &live,
            &|| {},
        );
        assert!(live.began.get().is_some());
    }

    #[test]
    fn holding_the_player_drops_a_clip_still_decoding() {
        // Decoded later, it would start over the sound that asked for quiet.
        let mut player = Player::new(Waker::default());
        let slot: Decoded = Arc::default();
        player.decoding = Some(Decoding {
            message: "voice".into(),
            start: 0.0,
            slot: Arc::clone(&slot),
        });
        assert!(player.is_playing());
        player.hold().unwrap();
        assert!(!player.is_playing());
        *slot.lock().unwrap() = Some(Ok(DecodedClip {
            samples: vec![0.1; 4_800],
            channels: mono(),
        }));
        player.poll().unwrap();
        assert!(!player.is_playing(), "the finished decode does not play");
        assert_eq!(player.status("voice").state, State::Idle);
    }

    #[test]
    fn holding_the_player_leaves_a_paused_clip_paused() {
        let mut player = Player::new(Waker::default());
        player.hold_paused("voice");
        player.hold().unwrap();
        assert_eq!(player.status("voice").state, State::Paused);
    }

    /// Samples the microphone delivered while recording.
    fn block(samples: Vec<f32>) -> Block {
        Block { samples, phase: 0 }
    }

    #[test]
    fn audio_heard_during_a_pause_stays_out_when_collected_after_the_resume() {
        // The capture thread fell behind: the paused block is still queued
        // when the reader resumes.
        let stop = AtomicBool::new(false);
        let live = Live::default();
        live.phase.store(2, Ordering::Relaxed);
        let (samples, read) = mpsc::channel();
        for (samples_heard, phase) in [
            (vec![0.1, 0.2], 0),
            (vec![0.9, 0.9], 1),
            (vec![0.3, 0.4], 2),
        ] {
            samples
                .send(Block {
                    samples: samples_heard,
                    phase,
                })
                .unwrap();
        }
        let heard = capture(
            &read,
            2,
            Duration::from_millis(30),
            &stop,
            &AtomicBool::new(false),
            &live,
            &|| {},
        );
        assert_eq!(heard, [0.1, 0.2, 0.3, 0.4], "the paused audio is not kept");
        assert!(
            live.so_far.lock().unwrap().is_none(),
            "the pause had ended, so its take so far is not published"
        );
        drop(samples);
    }

    #[test]
    fn a_take_so_far_from_an_earlier_pause_is_not_published() {
        let mut recorder = Recorder::rehearsal();
        recorder.pause();
        let earlier = recorder.live.phase();
        recorder.resume();
        recorder.live.publish(&[0.1, 0.2], earlier);
        assert!(recorder.so_far().is_none(), "not after the resume");
        recorder.pause();
        recorder.live.publish(&[0.1, 0.2], earlier);
        assert!(recorder.so_far().is_none(), "nor during the next pause");
        recorder
            .live
            .publish(&[0.1, 0.2, 0.3], recorder.live.phase());
        assert_eq!(recorder.so_far().map(|take| take.len()), Some(3));
    }

    /// Waits up to a second for `ready`.
    fn wait_for(ready: impl Fn() -> bool) -> bool {
        let started = Instant::now();
        while !ready() {
            if started.elapsed() > Duration::from_secs(1) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    #[test]
    fn audio_heard_while_paused_is_dropped_and_the_take_so_far_published() {
        let stop = Arc::new(AtomicBool::new(false));
        let live: Arc<Live> = Arc::default();
        let (samples, read) = mpsc::channel();
        let capturing = {
            let stop = Arc::clone(&stop);
            let live = Arc::clone(&live);
            std::thread::spawn(move || {
                capture(
                    &read,
                    2,
                    Duration::from_secs(60),
                    &stop,
                    &AtomicBool::new(false),
                    &live,
                    &|| {},
                )
            })
        };
        let levels = || live.levels.lock().unwrap().len();
        samples.send(block(vec![0.1, 0.2])).unwrap();
        assert!(wait_for(|| levels() == 1));
        live.phase.store(1, Ordering::Relaxed);
        samples
            .send(Block {
                samples: vec![0.9, 0.9],
                phase: 1,
            })
            .unwrap();
        assert!(wait_for(|| live.so_far.lock().unwrap().is_some()));
        assert_eq!(
            live.so_far.lock().unwrap().as_deref().map(Vec::as_slice),
            Some([0.1, 0.2].as_slice()),
            "the take so far is what was heard before the pause"
        );
        live.resume();
        samples
            .send(Block {
                samples: vec![0.3, 0.4],
                phase: 2,
            })
            .unwrap();
        assert!(wait_for(|| levels() == 2));
        stop.store(true, Ordering::Relaxed);
        let heard = capturing.join().unwrap();
        assert_eq!(heard, [0.1, 0.2, 0.3, 0.4], "the paused audio is not kept");
        assert_eq!(levels(), 2, "no levels while paused");
    }

    #[test]
    fn stopping_while_paused_drops_audio_still_arriving() {
        let stop = AtomicBool::new(true);
        let live = Live::default();
        live.phase.store(1, Ordering::Relaxed);
        let (samples, read) = mpsc::channel();
        samples
            .send(Block {
                samples: vec![0.1, 0.2],
                phase: 1,
            })
            .unwrap();
        let heard = capture(
            &read,
            2,
            STALLED_MICROPHONE,
            &stop,
            &AtomicBool::new(false),
            &live,
            &|| {},
        );
        assert!(heard.is_empty());
    }

    #[test]
    fn a_paused_take_counts_only_recorded_time() {
        let mut recorder = Recorder::rehearsal();
        recorder.pause();
        assert!(recorder.is_paused());
        // Reading the two clocks can only add time, on a machine that stalls
        // between them, so the least of a few readings is the true one.
        let settled = |recorder: &Recorder| (0..20).map(|_| recorder.elapsed()).min().unwrap();
        let paused_at = settled(&recorder);
        std::thread::sleep(Duration::from_millis(80));
        let still = settled(&recorder);
        assert!(
            still.saturating_sub(paused_at) < Duration::from_millis(20),
            "{paused_at:?} became {still:?} while paused"
        );
        let before_resuming = Instant::now();
        recorder.resume();
        assert!(!recorder.is_paused());
        std::thread::sleep(Duration::from_millis(80));
        let resumed = recorder.elapsed();
        let since_resuming = before_resuming.elapsed();
        assert!(resumed >= still + Duration::from_millis(70), "{resumed:?}");
        assert!(
            resumed <= still + since_resuming,
            "the pause is counted: {resumed:?} after {still:?} and {since_resuming:?}"
        );
    }

    #[test]
    fn a_take_that_is_not_listening_yet_cannot_pause() {
        let mut recorder = Recorder::rehearsal();
        recorder.live = Arc::default();
        recorder.pause();
        assert!(!recorder.is_paused());
    }

    #[test]
    fn a_simulated_take_pauses_resumes_and_keeps_both_parts() {
        let mut recorder = Recorder::simulated(Waker::default());
        assert!(wait_for(|| recorder.levels().len() >= 3));
        recorder.pause();
        assert!(wait_for(|| recorder.so_far().is_some()));
        let before = recorder.so_far().unwrap().len();
        assert_eq!(before, recorder.levels().len() * voice::RATE as usize / 20);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            recorder.levels().len() * voice::RATE as usize / 20,
            before,
            "nothing is recorded while paused"
        );
        assert_eq!(
            recorder.playback().total,
            clip_length(before),
            "playback offers the whole take so far"
        );
        recorder.resume();
        assert!(recorder.so_far().is_none());
        assert!(wait_for(|| recorder.levels().len() * voice::RATE as usize
            / 20
            > before));
        let take = recorder.finish().unwrap();
        assert!(take.len() > before);
        assert!(take.len() < before + voice::RATE as usize, "{}", take.len());
    }

    #[test]
    fn a_recorder_shows_no_time_until_it_is_listening() {
        let recorder = Recorder {
            stop: Arc::new(AtomicBool::new(true)),
            live: Arc::default(),
            stepped: Default::default(),
            outcome: Default::default(),
            thread: None,
            waker: Waker::default(),
            playback: None,
        };
        assert!(!recorder.listening());
        assert_eq!(recorder.elapsed(), Duration::ZERO);
        recorder.live.begin();
        assert!(recorder.listening());
    }

    /// Runs `record_from` on a thread, stopping it after `stop_after`, and
    /// hands back what it returns and when, or `None` if it never does.
    fn record_in_thread<M: Iterator<Item = f32>>(
        open: impl FnOnce() -> Result<(M, u16, u32), String> + Send + 'static,
        stalled: Duration,
        stop_after: Option<Duration>,
    ) -> Option<(Result<Vec<f32>, String>, Duration)> {
        let stop = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let (done, result) = mpsc::channel();
        {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let levels = Live::default();
                let recorded = record_from(open, stalled, &stop, &levels, &|| {});
                let _ = done.send((recorded, started.elapsed()));
            });
        }
        if let Some(after) = stop_after {
            std::thread::sleep(after);
            stop.store(true, Ordering::Relaxed);
        }
        result.recv_timeout(Duration::from_secs(3)).ok()
    }

    /// A microphone that sends `left` samples and then blocks without an
    /// error, as rodio's does when a device stalls silently.
    struct Stalling {
        left: usize,
    }

    impl Iterator for Stalling {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            if self.left == 0 {
                loop {
                    std::thread::park();
                }
            }
            self.left -= 1;
            Some(0.25)
        }
    }

    /// Opens a mono 48 kHz [`Stalling`] microphone.
    fn stalling_microphone(
        samples: usize,
    ) -> impl FnOnce() -> Result<(Stalling, u16, u32), String> + Send + 'static {
        move || Ok((Stalling { left: samples }, 1, voice::RATE))
    }

    #[test]
    fn a_stalled_microphone_still_stops_when_asked() {
        let (recorded, _) = record_in_thread(
            stalling_microphone(4_800),
            Duration::from_secs(60),
            Some(Duration::from_millis(200)),
        )
        .expect("stopping returns although the microphone blocks");
        assert_eq!(recorded.expect("what was heard is kept").len(), 4_800);
    }

    #[test]
    fn a_microphone_that_blocks_ends_after_the_stall_limit() {
        let (recorded, _) =
            record_in_thread(stalling_microphone(4_800), Duration::from_millis(300), None)
                .expect("the stall limit ends a read that never returns");
        assert_eq!(recorded.expect("what was heard is kept").len(), 4_800);
    }

    #[test]
    fn a_slow_first_sample_is_waited_for() {
        // A device can take a while to deliver its first callback (a headset
        // switching profiles); the stall limit counts from the first sample.
        let (recorded, after) = record_in_thread(
            stalling_microphone(0),
            Duration::from_millis(50),
            Some(Duration::from_millis(300)),
        )
        .expect("stopping returns");
        assert!(after >= Duration::from_millis(300), "{after:?}");
        assert_eq!(
            recorded.unwrap_err(),
            "The microphone did not record any audio"
        );
    }

    #[test]
    fn a_microphone_that_will_not_open_reports_why() {
        let open = || -> Result<(std::iter::Empty<f32>, u16, u32), String> {
            Err("No microphone available".to_owned())
        };
        let (recorded, _) =
            record_in_thread(open, STALLED_MICROPHONE, None).expect("returns at once");
        assert_eq!(recorded.unwrap_err(), "No microphone available");
        let open = || -> Result<(std::iter::Empty<f32>, u16, u32), String> {
            panic!("the audio backend failed")
        };
        let (recorded, _) =
            record_in_thread(open, STALLED_MICROPHONE, None).expect("returns at once");
        assert_eq!(recorded.unwrap_err(), "Could not open the microphone");
    }

    #[test]
    fn stopping_while_the_microphone_opens_returns() {
        let open = || -> Result<(std::iter::Empty<f32>, u16, u32), String> {
            loop {
                std::thread::park();
            }
        };
        let (recorded, _) =
            record_in_thread(open, STALLED_MICROPHONE, Some(Duration::from_millis(100)))
                .expect("stopping returns although opening never finishes");
        assert!(recorded.is_err());
    }

    #[test]
    fn stopping_ends_a_recording_the_microphone_still_feeds() {
        // About real time: 480 samples every 10 ms.
        let open = || {
            let mut sent = 0;
            let microphone = std::iter::from_fn(move || {
                sent += 1;
                if sent % 480 == 0 {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Some(0.5)
            });
            Ok((microphone, 1, voice::RATE))
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (done, result) = mpsc::channel();
        {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let levels = Live::default();
                let recorded = record_from(open, STALLED_MICROPHONE, &stop, &levels, &|| {});
                let _ = done.send((recorded, levels.levels.into_inner().unwrap().len()));
            });
        }
        std::thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Relaxed);
        let (recorded, levels) = result
            .recv_timeout(Duration::from_secs(3))
            .expect("stopping ends the recording");
        let heard = recorded.expect("something was heard");
        assert!(!heard.is_empty());
        assert_eq!(levels, heard.len() / 2_400, "one level per 50 ms");
    }

    #[test]
    fn a_clip_that_finished_is_handed_back_once() {
        let mut player = Player::new(crate::backend::Waker::default());
        player.finished = Some("clip".into());
        assert_eq!(player.take_finished().as_deref(), Some("clip"));
        assert_eq!(player.take_finished(), None, "the app takes it once");
        player.finished = Some("other".into());
        player.stop();
        assert_eq!(
            player.take_finished(),
            None,
            "a clip the reader stopped is not one that played to its end"
        );
    }

    #[test]
    fn speed_labels_match_the_button() {
        assert_eq!(speed_label(SPEEDS[0]), "1x");
        assert_eq!(speed_label(SPEEDS[1]), "1.25x");
        assert_eq!(speed_label(SPEEDS[2]), "1.5x");
        assert_eq!(speed_label(SPEEDS[3]), "1.75x");
        assert_eq!(speed_label(SPEEDS[4]), "2x");
    }

    #[test]
    fn the_chip_cycles_like_the_phone() {
        assert_eq!(next_cycled_speed(1.0), 1.5);
        assert_eq!(next_cycled_speed(1.5), 2.0);
        assert_eq!(next_cycled_speed(2.0), 1.0);
        // A speed chosen from the menu moves on to the next faster one.
        assert_eq!(next_cycled_speed(1.25), 1.5);
        assert_eq!(next_cycled_speed(1.75), 2.0);
    }

    #[test]
    fn unsupported_speeds_snap_to_the_nearest_supported_one() {
        assert_eq!(supported_speed(1.3), 1.25);
        assert_eq!(supported_speed(1.4), 1.5);
        assert_eq!(supported_speed(1.8), 1.75);
        assert_eq!(supported_speed(0.5), 1.0);
        assert_eq!(supported_speed(4.0), 2.0);
        assert_eq!(supported_speed(f32::INFINITY), 1.0);
        for speed in SPEEDS {
            assert_eq!(supported_speed(speed), speed);
        }
        let mut player = Player::new(Waker::default());
        assert_eq!(player.set_speed(1.3), 1.25);
        assert_eq!(player.speed(), 1.25);
    }

    #[test]
    fn setting_a_speed_clamps_to_the_supported_range() {
        let mut player = Player::new(Waker::default());
        assert_eq!(player.speed(), SPEEDS[0]);
        player.set_speed(1.75);
        assert_eq!(player.speed(), 1.75);
        // Beyond the fastest speed clamps to it.
        player.set_speed(4.0);
        assert_eq!(player.speed(), SPEEDS[SPEEDS.len() - 1]);
        // A non-finite speed plays at 1x.
        player.set_speed(f32::NAN);
        assert_eq!(player.speed(), SPEEDS[0]);
    }

    #[test]
    fn a_speed_still_building_keeps_the_queued_one() {
        let samples = Arc::new(vec![0.0; 12]);
        let one_and_a_half = Arc::new(vec![0.0; 8]);
        let double = Arc::new(vec![0.0; 6]);
        let loaded = Loaded {
            message: "clip".to_owned(),
            channels: mono(),
            samples: Arc::clone(&samples),
            buffer: Arc::clone(&one_and_a_half),
            factor: 1.5,
            base: Duration::ZERO,
            paused: false,
        };
        let mut stretches = vec![(1.5, Arc::clone(&one_and_a_half))];

        let (buffer, factor) = Player::buffer_for(&loaded, &stretches, 2.0);
        assert!(Arc::ptr_eq(&buffer, &one_and_a_half));
        assert_eq!(factor, 1.5);

        stretches.push((2.0, Arc::clone(&double)));
        let (buffer, factor) = Player::buffer_for(&loaded, &stretches, 2.0);
        assert!(Arc::ptr_eq(&buffer, &double));
        assert_eq!(factor, 2.0);
        // Both built speeds stay available when cycling back.
        let (buffer, _) = Player::buffer_for(&loaded, &stretches, 1.5);
        assert!(Arc::ptr_eq(&buffer, &one_and_a_half));
        let (buffer, factor) = Player::buffer_for(&loaded, &stretches, 1.0);
        assert!(Arc::ptr_eq(&buffer, &samples));
        assert_eq!(factor, 1.0);
    }

    #[test]
    fn a_speed_is_preparing_until_the_clip_plays_at_it() {
        let samples = Arc::new(vec![0.0; 12]);
        let mut player = Player::new(Waker::default());
        player.loaded = Some(Loaded {
            message: "clip".to_owned(),
            channels: mono(),
            buffer: Arc::clone(&samples),
            samples,
            factor: 1.0,
            base: Duration::ZERO,
            paused: true,
        });
        assert!(!player.preparing_speed("clip"));
        player.speed = 2.0;
        assert!(player.preparing_speed("clip"));
        assert!(!player.preparing_speed("another clip"));
        if let Some(loaded) = player.loaded.as_mut() {
            loaded.factor = 2.0;
        }
        assert!(!player.preparing_speed("clip"));
    }

    #[test]
    fn unusable_speeds_are_kept_in_range() {
        let mut player = Player::new(Waker::default());
        player.set_speed(f32::NAN);
        assert_eq!(player.speed(), 1.0);
        player.set_speed(f32::INFINITY);
        assert_eq!(player.speed(), 1.0);
        player.set_speed(50.0);
        assert_eq!(player.speed(), 2.0);
        player.set_speed(-3.0);
        assert_eq!(player.speed(), 1.0);
    }

    #[test]
    fn going_back_to_one_x_cancels_the_outstanding_compression() {
        let mut player = Player::new(Waker::default());
        let cancelled = Arc::new(AtomicBool::new(false));
        player.set_speed(2.0);
        player.stretching = Some(Stretching {
            factor: 2.0,
            slot: Default::default(),
            cancelled: Arc::clone(&cancelled),
        });
        player.set_speed(1.0);
        assert!(player.stretching.is_none());
        assert!(cancelled.load(Ordering::Relaxed));
    }

    /// Plays a one-second test tone:
    /// `cargo test audio::tests::plays -- --ignored --nocapture`.
    #[test]
    #[ignore = "makes a sound on this machine"]
    fn plays_a_clip_on_this_machine() {
        let dir = std::env::temp_dir();
        let path = dir.join("zapfast-audio-test.ogg");
        let tone: Vec<f32> = (0..voice::RATE)
            .map(|i| (i as f32 * 330.0 * std::f32::consts::TAU / voice::RATE as f32).sin() * 0.3)
            .collect();
        std::fs::write(&path, voice::encode(&tone).expect("encodes")).expect("written");
        let mut player = Player::new(Waker::default());
        player.toggle("clip", &path).expect("starts decoding");
        assert_eq!(player.status("clip").state, State::Loading);
        let started = Instant::now();
        let mut seen_playing = false;
        while started.elapsed() < Duration::from_secs(3) {
            player.poll().expect("plays");
            let status = player.status("clip");
            if status.state == State::Playing && status.position > Duration::from_millis(300) {
                seen_playing = true;
                eprintln!("playing at {:?} of {:?}", status.position, status.total);
            }
            if seen_playing && status.state == State::Idle {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(seen_playing, "never heard it playing");
        assert_eq!(player.status("clip").state, State::Idle, "ends on its own");
        assert_eq!(player.bars("clip").map(<[u8]>::len), Some(voice::BARS));
        let _ = std::fs::remove_file(path);
    }

    /// Plays a two-second tone at double speed and checks the position
    /// outruns the clock:
    /// `cargo test audio::tests::doubles -- --ignored --nocapture`.
    #[test]
    #[ignore = "makes a sound on this machine"]
    fn doubles_the_position_rate_on_this_machine() {
        let dir = std::env::temp_dir();
        let path = dir.join("zapfast-audio-speed-test.ogg");
        let tone: Vec<f32> = (0..voice::RATE * 2)
            .map(|i| (i as f32 * 330.0 * std::f32::consts::TAU / voice::RATE as f32).sin() * 0.3)
            .collect();
        std::fs::write(&path, voice::encode(&tone).expect("encodes")).expect("written");
        let mut player = Player::new(Waker::default());
        player.set_speed(2.0);
        player.toggle("clip", &path).expect("starts decoding");
        let started = Instant::now();
        let mut seen: Vec<(Duration, Duration)> = Vec::new();
        while started.elapsed() < Duration::from_secs(6) {
            player.poll().expect("plays");
            let status = player.status("clip");
            // The clip starts at 1x while its compression builds; measure
            // only after the compressed buffer has taken over.
            if status.state == State::Playing && status.position > Duration::from_millis(600) {
                seen.push((started.elapsed(), status.position));
            }
            if status.state == State::Idle && !seen.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let (first_wall, first_position) = seen.first().expect("played");
        let (last_wall, last_position) = seen.last().expect("played");
        let wall = *last_wall - *first_wall;
        let advanced = *last_position - *first_position;
        assert!(wall > Duration::from_millis(200), "played for {wall:?}");
        assert!(
            advanced.as_secs_f32() >= 1.5 * wall.as_secs_f32(),
            "position advanced {advanced:?} over {wall:?} of wall time"
        );
        let _ = std::fs::remove_file(path);
    }

    /// Records one second from the default microphone:
    /// `cargo test audio::tests::records -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a microphone"]
    fn records_a_second_on_this_machine() {
        let recorder = Recorder::start(Waker::default());
        // A suspended USB microphone takes a few hundred milliseconds to wake.
        let asked = Instant::now();
        while !recorder.listening() && asked.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!("listening after {:?}", asked.elapsed());
        std::thread::sleep(Duration::from_millis(1_000));
        assert!(recorder.failure().is_none(), "{:?}", recorder.failure());
        let levels = recorder.levels();
        let heard = recorder.finish().expect("something was heard");
        eprintln!("{} samples, {} level readings", heard.len(), levels.len());
        assert!(
            heard.len() > voice::RATE as usize * 8 / 10,
            "{}",
            heard.len()
        );
        assert!(levels.len() >= 15, "{}", levels.len());
    }

    /// An M4A whose index (moov) follows its audio, as many recorders and
    /// ffmpeg write one, decodes: the decoder seeks to the index.
    #[test]
    fn an_m4a_with_its_index_after_the_audio_decodes() {
        let path = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/audio/index-at-end.m4a"
        ));
        let bytes = std::fs::read(path).expect("fixture");
        let at = |atom: &[u8]| bytes.windows(4).position(|window| window == atom);
        assert!(
            at(b"moov") > at(b"mdat"),
            "the fixture keeps its index last"
        );
        let samples = decode_file(path).expect("decodes").samples;
        // Half a second of a 440 Hz tone, give or take the encoder's padding.
        let seconds = samples.len() as f64 / f64::from(voice::RATE);
        assert!((0.4..0.7).contains(&seconds), "{seconds}");
        assert!(samples.iter().any(|sample| sample.abs() > 0.05));
    }
}
