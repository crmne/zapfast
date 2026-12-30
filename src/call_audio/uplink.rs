//! The capture clock is independent of the 16 kHz MLow RTP clock.
use super::{FRAME_SAMPLES, RATE, echo};
use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::wacore::voip::MlowEncoder;

pub(super) const RATE_HZ: u32 = 32_000;
const CHUNK: usize = RATE_HZ as usize / 100;
const FRAME: usize = CHUNK * 6;

/// Per-call native MLow encoder. Supply one complete 60 ms mono payload,
/// including its TOC. Return None on failure. Reset discards all predictive
/// history after a mute or capture-rate transition.
pub trait Encoder: Send + 'static {
    fn encode(&mut self, mono: &[i16; FRAME]) -> Option<Bytes>;
    fn reset(&mut self) -> bool;
}

/// Use the full-band pipeline here. The standard call's custom mono AEC3
/// block processor is a single 16 kHz band.
pub(super) struct Processor {
    audio: sonora::AudioProcessing,
    scratch: [f32; CHUNK],
}

impl Processor {
    pub(super) fn new() -> Self {
        let stream = sonora::StreamConfig::new(RATE_HZ, 1);
        Self {
            audio: sonora::AudioProcessing::builder()
                .config(echo::stock_pipeline_config())
                .capture_config(stream)
                .render_config(stream)
                .build(),
            scratch: [0.0; CHUNK],
        }
    }

    pub(super) fn render(&mut self, chunk: &[f32]) {
        let _ = self
            .audio
            .process_render_f32(&[chunk], &mut [&mut self.scratch]);
    }

    pub(super) fn capture(&mut self, chunk: &mut [f32], delay: i32) {
        let _ = self.audio.set_stream_delay_ms(delay.clamp(0, 500));
        if self
            .audio
            .process_capture_f32(&[chunk], &mut [&mut self.scratch])
            .is_ok()
        {
            chunk.copy_from_slice(&self.scratch);
        } else {
            chunk.fill(0.0);
        }
    }

    pub(super) fn metrics(&self) -> (f64, f64, i32) {
        let stats = self.audio.statistics();
        (
            stats.echo_return_loss_enhancement.unwrap_or_default(),
            stats.echo_return_loss.unwrap_or_default(),
            stats.delay_ms.unwrap_or_default(),
        )
    }
}

pub(super) struct SendCodec {
    wide: MlowEncoder,
    native: Option<Box<dyn Encoder>>,
    down: Option<VoiceResampler>,
    last_len: Option<usize>,
}

impl SendCodec {
    pub(super) fn new(native: Option<Box<dyn Encoder>>) -> Self {
        Self {
            wide: MlowEncoder::new(),
            native,
            down: None,
            last_len: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.wide.reset();
        if self.native.as_mut().is_some_and(|encoder| !encoder.reset()) {
            self.native = None;
        }
        if let Some(filter) = &mut self.down {
            filter.reset();
        }
        self.last_len = None;
    }

    pub(super) fn encode(&mut self, pcm: &[i16]) -> Option<Bytes> {
        if !matches!(pcm.len(), FRAME | FRAME_SAMPLES) {
            return None;
        }
        if self.last_len.is_some_and(|len| len != pcm.len()) {
            self.reset();
        }
        self.last_len = Some(pcm.len());
        let converted;
        let wide = if pcm.len() == FRAME {
            if let Some(encoder) = &mut self.native {
                if let Some(payload) = encoder.encode(pcm.try_into().ok()?)
                    && (2..=1275).contains(&payload.len())
                    && payload[0] & 0xb9 == 0x30
                {
                    return Some(payload);
                }
                // Retire the backend and retry this very frame in wideband.
                log::warn!("[CALL] MLow encoder unavailable, reverting to wideband");
                self.native = None;
            }
            converted = self
                .down
                .get_or_insert_with(|| VoiceResampler::new(RATE_HZ, RATE))
                .pcm(pcm);
            &converted[..]
        } else {
            pcm
        };
        let mut bytes = Vec::new();
        self.wide.encode_i16_into(wide, &mut bytes).ok()?;
        Some(Bytes::from(bytes))
    }
}

/// A streaming polyphase low-pass converter. A partial input block never rounds
/// the output clock or restarts the filter. The table is built off the audio callback.
#[derive(Debug)]
pub(super) struct VoiceResampler {
    from: u64,
    to: u64,
    phase: u64,
    taps: Vec<Vec<f32>>,
    history: Vec<f32>,
}

impl VoiceResampler {
    pub(super) fn new(from: u32, to: u32) -> Self {
        assert!(from > 0 && to > 0);
        let (mut a, mut b) = (from, to);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let phases = (to / a).min(512);
        let cutoff = 0.465 * f64::from(to.min(from)) / f64::from(from);
        // About 2.5 ms group delay for 48 -> 16 kHz, less for SWB.
        let half = (40 * from as usize).div_ceil(to as usize).clamp(40, 240);
        let taps = (0..phases)
            .map(|p| {
                let mut row = (0..=2 * half)
                    .map(|i| {
                        let x = i as f64 - half as f64 + f64::from(p) / f64::from(phases);
                        let angle = std::f64::consts::PI * i as f64 / half as f64;
                        let sinc = if x.abs() < 1e-10 {
                            2.0 * cutoff
                        } else {
                            (std::f64::consts::TAU * cutoff * x).sin() / (std::f64::consts::PI * x)
                        };
                        (sinc * (0.42 - 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos())) as f32
                    })
                    .collect::<Vec<_>>();
                let gain = row.iter().sum::<f32>();
                for t in &mut row {
                    *t /= gain;
                }
                row
            })
            .collect();
        Self {
            from: from.into(),
            to: to.into(),
            phase: 0,
            taps,
            history: Vec::new(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.history.clear();
        self.phase = 0;
    }

    pub(super) fn push(&mut self, input: &[f32]) -> Vec<f32> {
        if self.from == self.to || input.is_empty() {
            return input.to_vec();
        }
        let n = self.taps[0].len();
        if self.history.is_empty() {
            self.history.resize(n - 1, input[0]);
        }
        self.history.extend_from_slice(input);
        let mut out =
            Vec::with_capacity(((input.len() as u64 * self.to + self.phase) / self.from) as usize);
        for w in self.history.windows(n) {
            self.phase += self.to;
            while self.phase >= self.from {
                self.phase -= self.from;
                let index = (self.phase * self.taps.len() as u64 / self.to) as usize;
                let row = &self.taps[index];
                out.push(w.iter().zip(row).map(|(x, t)| x * t).sum());
            }
        }
        self.history.drain(..input.len());
        out
    }

    pub(super) fn pcm(&mut self, input: &[i16]) -> Vec<i16> {
        let x: Vec<_> = input.iter().copied().map(f32::from).collect();
        self.push(&x)
            .into_iter()
            .map(|s| s.round() as i16)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call_audio::{AudioInput, CapturePlan, FarEnd, adaptive, fake};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct Probe {
        resets: Arc<AtomicUsize>,
        fail: bool,
    }

    impl Encoder for Probe {
        fn encode(&mut self, _: &[i16; FRAME]) -> Option<Bytes> {
            (!self.fail).then_some(Bytes::from_static(&[0x30, 7]))
        }
        fn reset(&mut self) -> bool {
            self.resets.fetch_add(1, Ordering::Relaxed);
            true
        }
    }

    fn plan() -> CapturePlan {
        CapturePlan {
            far_end: FarEnd::new(),
            superwide: true,
        }
    }

    #[test]
    fn device_rate_and_not_the_rtp_clock_selects_the_capture_size() {
        for rate in [16_000, 32_000, 44_100, 48_000] {
            let mut converter = plan().converter(1, rate, None);
            let mut frames = Vec::new();
            let samples = vec![0.02; rate as usize * 3 / 10];
            for part in samples.chunks(137) {
                converter.push(part, &mut frames);
            }
            let expected = if rate < RATE_HZ { FRAME_SAMPLES } else { FRAME };
            assert_eq!(frames.len(), 5);
            assert!(frames.iter().all(|frame| frame.len() == expected));
        }
    }

    #[test]
    fn capture_filter_preserves_twelve_khz_and_rejects_above_nyquist() {
        let energy = |hz: f32| {
            let input: Vec<_> = (0..4800)
                .map(|i| (i as f32 * std::f32::consts::TAU * hz / 48000.).sin())
                .collect();
            let out = VoiceResampler::new(48000, RATE_HZ).push(&input);
            out[320..].iter().map(|x| x * x).sum::<f32>() / 2880.
        };
        assert!(energy(12000.) > 0.45);
        assert!(energy(20000.) < 1e-5);
    }

    #[test]
    fn encoder_failure_retries_the_same_sixty_ms_in_wideband() {
        let mut codec = SendCodec::new(Some(Box::new(Probe {
            resets: Arc::default(),
            fail: true,
        })));
        let mut reference = MlowEncoder::new();
        assert!(codec.encode(&[0; 320]).is_none());
        for _ in 0..2 {
            let mut expected = Vec::new();
            reference
                .encode_i16_into(&[700; FRAME_SAMPLES], &mut expected)
                .unwrap();
            assert_eq!(codec.encode(&[700; FRAME]).unwrap().as_ref(), &expected);
            assert!(codec.native.is_none());
        }
    }

    #[tokio::test]
    async fn superwideband_mute_purges_payloads_and_resets_the_encoder() {
        let resets = Arc::new(AtomicUsize::new(0));
        let encoder = Probe {
            resets: resets.clone(),
            fail: false,
        };
        let (tx, rx) = async_channel::bounded(2);
        let (gate, packets) = adaptive::transmit_with(rx, Some(Box::new(encoder)));
        tx.send(vec![100; FRAME]).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while packets.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        gate.set_muted(true);
        assert!(packets.is_empty());
        tx.try_send(vec![100; FRAME]).unwrap();
        gate.confirm_unmute(true);
        assert!(packets.is_empty());
        gate.confirm_unmute(false);
        // The encoder was waiting on an empty channel before mute.
        // The only frame after unmute must reach the peer on its own.
        tx.send(vec![50; FRAME]).await.unwrap();
        drop(tx);
        assert_eq!(packets.recv().await.unwrap().as_ref(), &[0x30, 7]);
        assert_eq!(resets.load(Ordering::Relaxed), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn superwideband_reader_produces_whole_frames_across_rebind() {
        let (_devices, _speaker) = fake::install(vec![0.05; 480], 1, 48000, (48000, 1));
        let (mut mic, rx) = AudioInput::spawn_capture(None, plan(), None);
        tokio::time::timeout(Duration::from_secs(5), async {
            assert_eq!(rx.recv().await.unwrap().len(), FRAME);
            mic.bind(Some("second".to_string()));
            while mic.opens.load(Ordering::Relaxed) < 2 {
                rx.recv().await.unwrap();
            }
            assert_eq!(rx.recv().await.unwrap().len(), FRAME);
        })
        .await
        .unwrap();
        mic.stop();
    }
    #[tokio::test]
    async fn queued_audio_from_a_muted_reader_cannot_cross_unmute() {
        use adaptive::{CaptureFence, Forward};
        let fence = CaptureFence::default();
        let (tx, rx) = async_channel::bounded(4);
        let (gate, packets) = adaptive::transmit_gated(rx, None, fence.clone());
        let stale = fence.generation();
        assert!(matches!(
            fence.forward(stale, vec![1000; 960], &tx),
            Forward::Continue
        ));
        // Let the task finish the first packet and park on the next receive.
        packets.recv().await.unwrap();
        gate.set_muted(true);
        let muted = fence.generation();
        assert!(matches!(
            fence.forward(muted, vec![2000; 960], &tx),
            Forward::Continue
        ));
        assert!(tx.is_empty());
        gate.confirm_unmute(false);
        for old in [stale, muted] {
            assert!(matches!(
                fence.forward(old, vec![3000; 960], &tx),
                Forward::Reopen
            ));
        }
        assert!(tx.is_empty());
        let fresh = vec![111; 960];
        let mut expected = Vec::new();
        MlowEncoder::new()
            .encode_i16_into(&fresh, &mut expected)
            .unwrap();
        assert!(matches!(
            fence.forward(fence.generation(), fresh, &tx),
            Forward::Continue
        ));
        drop(tx);
        assert_eq!(packets.recv().await.unwrap().as_ref(), expected);
        assert!(packets.recv().await.is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn encoded_unmute_restarts_the_reader_before_sending_more_audio() {
        let (_devices, _speaker) = fake::install(vec![0.05; 480], 1, 48000, (48000, 1));
        let probe = Probe {
            resets: Arc::default(),
            fail: false,
        };
        let (mut mic, rx) = AudioInput::spawn_encoded(None, &FarEnd::new(), Some(Box::new(probe)));
        tokio::time::timeout(Duration::from_secs(5), async {
            rx.recv().await.unwrap();
            let gate = mic.encoded_gate.as_ref().unwrap();
            gate.set_muted(true);
            assert!(rx.is_empty());
            gate.confirm_unmute(false);
            rx.recv().await.unwrap();
            assert!(mic.opens.load(Ordering::Relaxed) >= 2);
        })
        .await
        .unwrap();
        mic.stop();
    }
}
