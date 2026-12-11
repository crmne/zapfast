//! ZapFast's own notification sounds, synthesised when played rather than
//! shipped as recordings: a few partials each, shaped by an envelope, and
//! handed to the player as a 16-bit WAV.

use std::f32::consts::TAU;

use serde::{Deserialize, Serialize};

const RATE: u32 = 44_100;
/// The loudest sample, a little under full scale, so a sound never clips
/// and sits level with Pidgin's.
const PEAK: f32 = 0.55;

/// The sounds, in the order the menus list them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    /// Two bright glass partials ringing out.
    Glass,
    /// Two marimba notes, a fifth apart.
    Marimba,
    /// Two plucked thumb-piano notes, falling.
    Kalimba,
    /// A quick rising arpeggio of plucked strings.
    Harp,
    /// A high, shimmering pair of detuned partials.
    Crystal,
    /// Two vibraphone notes with a slow tremolo.
    Vibraphone,
    /// A steel drum's two notes.
    SteelDrum,
    /// One mallet note answered twice, each time softer.
    Echo,
}

impl Tone {
    pub const ALL: [Tone; 8] = [
        Self::Glass,
        Self::Marimba,
        Self::Kalimba,
        Self::Harp,
        Self::Crystal,
        Self::Vibraphone,
        Self::SteelDrum,
        Self::Echo,
    ];

    /// The sound's name in the interface's language.
    pub fn said(self, locale: crate::i18n::Locale) -> std::borrow::Cow<'static, str> {
        use crate::i18n::pgettext;
        match self {
            Self::Glass => pgettext(locale, "notification sound", "Glass"),
            Self::Marimba => pgettext(locale, "notification sound", "Marimba"),
            Self::Kalimba => pgettext(locale, "notification sound", "Kalimba"),
            Self::Harp => pgettext(locale, "notification sound", "Harp"),
            Self::Crystal => pgettext(locale, "notification sound", "Crystal"),
            Self::Vibraphone => pgettext(locale, "notification sound", "Vibraphone"),
            Self::SteelDrum => pgettext(locale, "notification sound", "Steel drum"),
            Self::Echo => pgettext(locale, "notification sound", "Echo"),
        }
    }

    /// The sound as mono samples at 44.1 kHz, peaking just under full scale.
    pub fn samples(self) -> Vec<f32> {
        let mut out = Vec::new();
        match self {
            Self::Glass => {
                note(&mut out, 0.0, 1.1, 1567.98, &GLASS, 0.002, 1.0);
                note(&mut out, 0.09, 1.0, 2349.32, &GLASS, 0.002, 1.0);
            }
            Self::Marimba => {
                note(&mut out, 0.0, 0.45, 1046.50, &MARIMBA, 0.002, 1.0);
                note(&mut out, 0.13, 0.55, 1567.98, &MARIMBA, 0.002, 1.0);
            }
            Self::Kalimba => {
                note(&mut out, 0.0, 0.7, 1567.98, &KALIMBA, 0.001, 1.0);
                note(&mut out, 0.12, 0.8, 1174.66, &KALIMBA, 0.001, 0.9);
            }
            Self::Harp => {
                let notes = [523.25, 659.25, 783.99, 1046.50, 1318.51];
                for (index, freq) in notes.into_iter().enumerate() {
                    note(
                        &mut out,
                        index as f32 * 0.045,
                        0.75,
                        freq,
                        &HARP,
                        0.002,
                        0.8,
                    );
                }
            }
            Self::Crystal => {
                note(&mut out, 0.0, 1.2, 2093.0, &CRYSTAL, 0.003, 1.0);
                note(&mut out, 0.0, 1.2, 2099.0, &CRYSTAL, 0.003, 0.7);
                note(&mut out, 0.07, 1.1, 3135.96, &CRYSTAL, 0.003, 0.5);
            }
            Self::Vibraphone => {
                note(&mut out, 0.0, 1.2, 880.0, &VIBRAPHONE, 0.002, 1.0);
                note(&mut out, 0.16, 1.1, 1318.51, &VIBRAPHONE, 0.002, 0.9);
                // The motor's tremolo, about six times a second.
                for (index, sample) in out.iter_mut().enumerate() {
                    let t = index as f32 / RATE as f32;
                    *sample *= 0.78 + 0.22 * (TAU * 5.8 * t).cos();
                }
            }
            Self::SteelDrum => {
                note(&mut out, 0.0, 0.5, 1174.66, &STEEL, 0.002, 1.0);
                note(&mut out, 0.14, 0.6, 1396.91, &STEEL, 0.002, 1.0);
            }
            Self::Echo => {
                for (index, gain) in [1.0, 0.45, 0.2].into_iter().enumerate() {
                    note(
                        &mut out,
                        index as f32 * 0.17,
                        0.4,
                        1318.51,
                        &MARIMBA,
                        0.002,
                        gain,
                    );
                }
            }
        }
        let loudest = out
            .iter()
            .fold(0.0_f32, |max, sample| max.max(sample.abs()));
        if loudest > 0.0 {
            for sample in &mut out {
                *sample *= PEAK / loudest;
            }
        }
        out
    }

    /// The sound as a 16-bit mono WAV file, for the notification player.
    pub fn wav(self) -> Vec<u8> {
        wav(&self.samples())
    }
}

/// A partial: its multiple of the fundamental, loudness, and how fast it
/// dies away (1/e per this many seconds).
type Partial = (f32, f32, f32);

const GLASS: [Partial; 3] = [(1.0, 1.0, 0.45), (2.76, 0.35, 0.18), (5.4, 0.12, 0.07)];
const MARIMBA: [Partial; 3] = [(1.0, 1.0, 0.16), (4.0, 0.35, 0.03), (9.9, 0.08, 0.01)];
const KALIMBA: [Partial; 3] = [(1.0, 1.0, 0.3), (5.9, 0.3, 0.04), (2.0, 0.1, 0.08)];
const HARP: [Partial; 4] = [
    (1.0, 1.0, 0.4),
    (2.0, 0.5, 0.2),
    (3.0, 0.25, 0.1),
    (4.0, 0.12, 0.05),
];
const CRYSTAL: [Partial; 2] = [(1.0, 1.0, 0.5), (2.0, 0.2, 0.2)];
const VIBRAPHONE: [Partial; 2] = [(1.0, 1.0, 0.7), (4.0, 0.25, 0.08)];
const STEEL: [Partial; 4] = [
    (1.0, 1.0, 0.25),
    (2.0, 0.6, 0.15),
    (3.0, 0.3, 0.08),
    (4.2, 0.2, 0.04),
];

fn ensure(out: &mut Vec<f32>, end: usize) {
    if out.len() < end {
        out.resize(end, 0.0);
    }
}

/// Adds a note of `partials` over `freq`, starting at `start` seconds and
/// lasting `length` at `gain`, faded in over `attack` and out over its
/// last 30 ms.
fn note(
    out: &mut Vec<f32>,
    start: f32,
    length: f32,
    freq: f32,
    partials: &[Partial],
    attack: f32,
    gain: f32,
) {
    let first = (start * RATE as f32) as usize;
    let count = (length * RATE as f32) as usize;
    ensure(out, first + count);
    let tail = 0.03 * RATE as f32;
    for index in 0..count {
        let t = index as f32 / RATE as f32;
        let mut value = 0.0;
        for &(multiple, loudness, decay) in partials {
            value += loudness * (-t / decay).exp() * (TAU * freq * multiple * t).sin();
        }
        let rise = (t / attack).min(1.0);
        let fall = ((count - index) as f32 / tail).min(1.0);
        out[first + index] += value * rise * fall * gain;
    }
}

fn wav(samples: &[f32]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1_u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tone_is_short_loud_enough_and_never_clips() {
        for tone in Tone::ALL {
            let samples = tone.samples();
            let seconds = samples.len() as f32 / RATE as f32;
            assert!((0.1..=1.6).contains(&seconds), "{tone:?}: {seconds} s");
            let loudest = samples.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
            assert!((loudest - PEAK).abs() < 1e-3, "{tone:?}: peak {loudest}");
            assert!(samples.iter().all(|s| s.is_finite()), "{tone:?}");
        }
    }

    #[test]
    fn a_tone_decodes_as_the_wav_it_is() {
        let wav = Tone::Glass.wav();
        let decoder = rodio::Decoder::new(std::io::Cursor::new(wav)).expect("decodes");
        assert_eq!(rodio::Source::channels(&decoder).get(), 1);
        assert_eq!(rodio::Source::sample_rate(&decoder).get(), RATE);
    }

    #[test]
    fn the_tones_are_all_different() {
        let all: std::collections::HashSet<Vec<u32>> = Tone::ALL
            .iter()
            .map(|tone| tone.samples().iter().map(|s| s.to_bits()).collect())
            .collect();
        assert_eq!(all.len(), Tone::ALL.len());
    }
}
