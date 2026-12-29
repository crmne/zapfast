//! Playback-only controls. The decoder measures once, and the mixer processes
//! only the next 10 ms, even when seeking through an hour-long file.
use super::{Arc, Ordering, Source, clip_length, mono, rate, voice};
use sonora::{AudioProcessing, Config, StreamConfig};
use std::sync::atomic::AtomicU32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Enhancements {
    pub db: i32,
    pub auto_boost: bool,
    pub suppress_noise: bool,
    pub high_pass: bool,
}

impl Enhancements {
    pub const MUTE: i32 = -60;
    pub const MAX: i32 = 30;

    pub(super) fn gain(self, boost: f32) -> f32 {
        if self.db <= Self::MUTE {
            return 0.0;
        }
        let auto = if self.auto_boost { boost } else { 1.0 };
        10.0_f32.powf(self.db.min(Self::MAX) as f32 / 20.0) * auto
    }

    fn processor(self) -> Option<AudioProcessing> {
        if !self.suppress_noise && !self.high_pass {
            return None;
        }
        let stream = StreamConfig::new(voice::RATE, 1);
        Some(
            AudioProcessing::builder()
                .config(Config {
                    high_pass_filter: self.high_pass.then(Default::default),
                    noise_suppression: self.suppress_noise.then(Default::default),
                    ..Default::default()
                })
                .capture_config(stream)
                .render_config(stream)
                .build(),
        )
    }
}

// Aim for -18 dBFS RMS in the loudest 100 ms, ignoring silence between
// words. A fixed boost avoids pumping in pauses. Limit automatic gain to 20 dB.
pub(super) fn auto_gain(samples: &[f32]) -> f32 {
    const WINDOW: usize = voice::RATE as usize / 10;
    let (first, rest) = samples.split_at(WINDOW.min(samples.len()));
    let square = |&x: &f32| f64::from(x).powi(2);
    let mut energy: f64 = first.iter().map(square).sum();
    let mut loudest = energy;
    // Slide by one sample so a burst straddling two blocks counts in full.
    // Accumulate in double precision to limit drift on long recordings.
    for (outgoing, incoming) in samples.iter().zip(rest) {
        energy += square(incoming) - square(outgoing);
        loudest = loudest.max(energy);
    }
    if loudest > 0.0 {
        let rms = (loudest / first.len() as f64).sqrt();
        (0.126 / rms).clamp(1.0, 10.0) as f32
    } else {
        1.0
    }
}

const FRAME: usize = voice::RATE as usize / 100;

pub(super) struct Playback {
    samples: Arc<Vec<f32>>,
    start: usize,
    pos: usize,
    processor: Option<Box<AudioProcessing>>,
    frame: [f32; FRAME],
    gain: Arc<AtomicU32>,
    level: f32,
}

impl Playback {
    pub(super) fn new(
        samples: Arc<Vec<f32>>,
        start: usize,
        controls: Enhancements,
        gain: Arc<AtomicU32>,
    ) -> Self {
        Self {
            samples,
            start,
            pos: start,
            processor: controls.processor().map(Box::new),
            frame: [0.0; FRAME],
            level: f32::from_bits(gain.load(Ordering::Relaxed)),
            gain,
        }
    }

    fn fill(&mut self) {
        let remaining = &self.samples[self.pos..];
        let count = remaining.len().min(FRAME);
        self.frame[..count].copy_from_slice(&remaining[..count]);
        self.frame[count..].fill(0.0);
        if let Some(processor) = &mut self.processor {
            let input = self.frame;
            if processor
                .process_capture_f32(&[&input], &mut [&mut self.frame])
                .is_err()
            {
                self.frame = input;
            }
        }
        let target = f32::from_bits(self.gain.load(Ordering::Relaxed));
        if target == 1.0 && self.level == 1.0 {
            return;
        }
        // Ramp slider changes over one frame. Soft-limit boosted peaks
        // above 90% without changing the original file or the waveform.
        let step = (target - self.level) / FRAME as f32;
        for sample in &mut self.frame[..count] {
            self.level += step;
            *sample *= self.level;
            if self.level > 1.0 && sample.abs() > 0.9 {
                *sample = sample.signum() * (0.9 + 0.1 * ((sample.abs() - 0.9) * 10.0).tanh());
            }
        }
        self.level = target;
    }
}

impl Iterator for Playback {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.pos >= self.samples.len() {
            return None;
        }
        let index = (self.pos - self.start) % FRAME;
        if index == 0 {
            self.fill();
        }
        self.pos += 1;
        Some(self.frame[index])
    }
}

impl Source for Playback {
    fn current_span_len(&self) -> Option<usize> {
        Some(self.samples.len() - self.pos)
    }

    fn channels(&self) -> std::num::NonZero<u16> {
        mono()
    }
    fn sample_rate(&self) -> std::num::NonZero<u32> {
        rate()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        Some(clip_length(self.samples.len() - self.start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playback(samples: &[f32], start: usize, controls: Enhancements) -> Playback {
        let gain = controls.gain(auto_gain(samples));
        Playback::new(
            Arc::new(samples.to_vec()),
            start,
            controls,
            Arc::new(AtomicU32::new(gain.to_bits())),
        )
    }

    #[test]
    fn default_is_exact_and_live_gain_changes_preserve_the_timeline() {
        let samples = vec![0.2; FRAME * 5 + 9];
        let mut source = playback(&samples, 3, Enhancements::default());
        assert_eq!(
            source.by_ref().take(FRAME).collect::<Vec<_>>(),
            &samples[3..3 + FRAME]
        );
        source.gain.store(3.0_f32.to_bits(), Ordering::Relaxed);
        assert!((source.nth(FRAME).unwrap() - 0.6).abs() < 0.001);
        source.gain.store(0, Ordering::Relaxed);
        let tail = source.collect::<Vec<_>>();
        assert_eq!(tail.len(), samples.len() - 3 - 2 * FRAME - 1);
        assert_eq!(tail.last(), Some(&0.0));
    }

    #[test]
    fn auto_boost_is_independent_of_where_a_burst_starts() {
        let window = voice::RATE as usize / 10;
        for start in [0, 1, window / 2, window - 1, window] {
            let mut samples = vec![0.0; 2 * window];
            samples[start..start + window].fill(0.05);
            let gain = auto_gain(&samples);
            assert!((gain - 2.52).abs() < 0.001, "offset {start} gave {gain}");
        }
    }

    #[test]
    fn auto_boost_is_constant_across_pauses_and_manual_boost_limits_peaks() {
        let mut samples = vec![0.02; 4800];
        let gain = auto_gain(&samples);
        assert!((gain - 6.3).abs() < 0.01);
        samples.extend([0.0; 4800]);
        assert_eq!(auto_gain(&samples), gain);
        assert_eq!(auto_gain(&[0.0; 30]), 1.0);
        assert_eq!(auto_gain(&[0.8; 30]), 1.0);
        let mut controls = Enhancements {
            auto_boost: true,
            ..Default::default()
        };
        assert!((playback(&samples, 0, controls).next().unwrap() - 0.126).abs() < 0.001);
        controls.db = Enhancements::MAX;
        for value in playback(&[-0.8, 0.8], 0, controls) {
            assert!((0.9..=1.0).contains(&value.abs()));
        }
        controls.db = Enhancements::MUTE;
        assert_eq!(controls.gain(gain), 0.0);
    }

    #[test]
    fn speech_filters_process_a_partial_last_frame_without_padding_playback() {
        let input = vec![0.2; FRAME * 40 + 13];
        for (high_pass, suppress_noise) in [(true, false), (false, true), (true, true)] {
            let controls = Enhancements {
                high_pass,
                suppress_noise,
                ..Default::default()
            };
            let result = playback(&input, 0, controls).collect::<Vec<_>>();
            assert_eq!(result.len(), input.len());
            assert!(result.iter().all(|x| x.is_finite()));
            assert_ne!(result, input);
            if high_pass {
                assert!(
                    result[FRAME * 39..FRAME * 40]
                        .iter()
                        .all(|x| x.abs() < 0.01)
                );
            }
        }
    }
}
