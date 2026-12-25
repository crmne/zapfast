//! Recording through fastframe-audio: an input whose captured samples a reading thread drains.
//!
//! The input hands each block to a ring buffer on the audio thread, which never waits or
//! allocates; the thread that opened the microphone reads it without blocking and keeps the input
//! working (`maintain`) as it reads. Open and read on that one thread, never the UI thread:
//! opening the default input on PipeWire can wait for its server.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use fastframe_audio::{Capture, Device, Input, InputOptions, Maintained};

/// Seconds of sound the ring holds for a reader that fell behind.
const RING_SECONDS: usize = 2;
/// The ring's size before the input says its format: two seconds of 48 kHz stereo.
const RING_SAMPLES: usize = RING_SECONDS * 48_000 * 2;
/// How often reading keeps the input working.
const MAINTAIN_EVERY: Duration = Duration::from_millis(250);

/// How many of a device's channels a recording keeps: a mono or stereo microphone's own, and only
/// the first of a device with more. An audio interface's further channels are other inputs, or a
/// loopback of what the computer plays: mixed in, they made the voice quieter and sent a call's
/// other side its own sound back.
fn kept_channels(channels: u16) -> u16 {
    if channels > 2 { 1 } else { channels }
}

/// Takes what the input captures, on the audio thread.
struct Tap {
    ring: rtrb::Producer<f32>,
    /// Every how many samples one is kept: the device's channel count when only its first channel
    /// is, else 1.
    step: usize,
    /// The stream's rate and how many channels are kept, as the input last configured it.
    rate: Arc<AtomicU32>,
    channels: Arc<AtomicU32>,
}

impl Capture for Tap {
    fn configure(&mut self, sample_rate: u32, channels: u16) {
        self.rate.store(sample_rate, Ordering::Release);
        let kept = kept_channels(channels);
        self.step = usize::from(channels / kept.max(1)).max(1);
        self.channels.store(u32::from(kept), Ordering::Release);
    }

    fn capture(&mut self, input: &[f32]) {
        // A reader that fell two seconds behind loses what does not fit, not the audio thread.
        let kept = input.iter().copied().step_by(self.step);
        let room = self.ring.slots().min(kept.len());
        if let Ok(chunk) = self.ring.write_chunk_uninit(room) {
            chunk.fill_from_iter(kept);
        }
    }
}

/// An open microphone. Its samples come interleaved in the channel count it says, which is not
/// the device's when that has more than two, and at the rate it opened with; an iterator that
/// answers `None` while nothing new has arrived.
pub struct Microphone {
    input: Input<Tap>,
    ring: rtrb::Consumer<f32>,
    rate: Arc<AtomicU32>,
    channels: Arc<AtomicU32>,
    /// The format the reader was told, which a reopen in another format no longer matches.
    opened: (u32, u16),
    label: &'static str,
    lost: bool,
    maintained: Instant,
}

impl Microphone {
    /// Opens `device` at its own rate and channel count; `call` names it as a call's microphone in
    /// the system's volume mixer. Blocks while the device opens, and may make the system ask the
    /// person for the microphone.
    pub fn open(device: Device, label: &'static str, call: bool) -> Result<Self, String> {
        let follow_default = matches!(device, Device::Default);
        let (producer, ring) = rtrb::RingBuffer::new(RING_SAMPLES);
        let rate = Arc::new(AtomicU32::new(0));
        let channels = Arc::new(AtomicU32::new(0));
        let tap = Tap {
            ring: producer,
            step: 1,
            rate: Arc::clone(&rate),
            channels: Arc::clone(&channels),
        };
        let options = InputOptions {
            device,
            follow_default,
            media_name: call.then(|| super::CALL_STREAM.to_owned()),
            role: call.then_some(fastframe_audio::StreamRole::Communication),
            ..InputOptions::default()
        };
        let input = Input::open(options, tap).map_err(|error| match error {
            fastframe_audio::OpenError::NoDevice => "No microphone available".to_owned(),
            error => format!("Could not open the microphone: {error}"),
        })?;
        let opened = (input.sample_rate(), kept_channels(input.channels()));
        log::info!(
            "{label}: recording from {} at {} Hz, {} channels, keeping {}",
            input.device_id(),
            opened.0,
            input.channels(),
            opened.1
        );
        Ok(Self {
            input,
            ring,
            rate,
            channels,
            opened,
            label,
            lost: false,
            maintained: Instant::now(),
        })
    }

    pub fn channels(&self) -> u16 {
        self.opened.1
    }

    pub fn rate(&self) -> u32 {
        self.opened.0
    }

    /// How much the input has captured, and its latency as the device reports it.
    pub fn clock(&self) -> fastframe_audio::Clock {
        self.input.clock()
    }

    /// The id of the device recording, which is the default's when a picked one was missing.
    pub fn device_id(&self) -> &fastframe_audio::DeviceId {
        self.input.device_id()
    }

    /// Whether the microphone stopped recording what its reader expects: it could not be opened
    /// again, reopened in another format, or reported a fatal error. Drop it and open another.
    pub fn failed(&mut self) -> bool {
        if !self.lost && self.maintained.elapsed() >= MAINTAIN_EVERY {
            self.maintained = Instant::now();
            self.keep();
        }
        self.lost
    }

    fn keep(&mut self) {
        let label = self.label;
        match self.input.maintain() {
            Maintained::Unchanged | Maintained::Released => {}
            Maintained::Reopened { device, reason, .. } => {
                log::info!("{label}: the microphone reopened on {device} ({reason:?})");
            }
            Maintained::Failed(error) => {
                log::warn!("{label}: the microphone could not be opened again: {error}");
                self.lost = true;
            }
        }
        let now = (
            self.rate.load(Ordering::Acquire),
            u16::try_from(self.channels.load(Ordering::Acquire)).unwrap_or(0),
        );
        if now != self.opened {
            log::info!("{label}: the microphone reopened in another format");
            self.lost = true;
        }
        for error in self.input.take_errors() {
            if error.is_fatal() {
                log::warn!("{label}: the microphone failed: {error}");
                self.lost = true;
            } else {
                log::debug!("{label}: the microphone reported: {error}");
            }
        }
    }
}

impl Iterator for Microphone {
    type Item = f32;

    /// The next sample captured, or `None` while nothing new has arrived (not the end: wait and
    /// ask again, and look at [`Microphone::failed`]).
    fn next(&mut self) -> Option<f32> {
        match self.ring.pop() {
            Ok(sample) => Some(sample),
            Err(_) => {
                self.failed();
                None
            }
        }
    }
}

/// The microphones this machine offers, as `(id, name)`; nothing is opened.
pub fn microphones() -> Result<Vec<(String, String)>, String> {
    fastframe_audio::input_devices()
        .map(|devices| {
            devices
                .into_iter()
                .map(|device| (device.id.as_str().to_owned(), device.name))
                .collect()
        })
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a reader gets of `input` from a device with `channels`, and the channels it is told.
    fn heard(channels: u16, input: &[f32]) -> (Vec<f32>, u32) {
        let (producer, mut ring) = rtrb::RingBuffer::new(16);
        let told = Arc::new(AtomicU32::new(0));
        let mut tap = Tap {
            ring: producer,
            step: 1,
            rate: Arc::new(AtomicU32::new(0)),
            channels: Arc::clone(&told),
        };
        tap.configure(48_000, channels);
        tap.capture(input);
        let samples = std::iter::from_fn(|| ring.pop().ok()).collect();
        (samples, told.load(Ordering::Acquire))
    }

    #[test]
    fn an_interface_with_more_than_two_channels_records_only_its_first() {
        // A voice on input 1, nothing on input 2, and the computer's own sound on a loopback pair.
        let input = [0.5, 0.0, 0.9, 0.9, -0.25, 0.0, 0.8, 0.8];
        assert_eq!(heard(4, &input), (vec![0.5, -0.25], 1));
    }

    #[test]
    fn mono_and_stereo_microphones_keep_every_channel() {
        let input = [0.5, 0.25, -0.5, -0.25];
        assert_eq!(heard(1, &input), (input.to_vec(), 1));
        assert_eq!(heard(2, &input), (input.to_vec(), 2));
    }
}
