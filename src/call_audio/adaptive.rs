//! Receive-side playout for the encoded direct-call endpoint. The caller
//! supplies the MLow decoder. Packet parsing stays in whatsapp-rust.
use std::time::Duration;

pub use super::uplink::Encoder;
use async_channel::{Receiver, Sender};
use neteq::api::{AudioFrame, Config, NetEq, RtpHeader, RtpPacketInfo, SdpAudioFormat};
use tokio::time::{Instant, MissedTickBehavior};
use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::voip::{AudioCodec, EncodedAudioFrame, audio::WaOpusDecoder};
#[cfg(test)]
use whatsapp_rust::wacore::voip::MlowEncoder;

pub(crate) struct Codecs {
    pub decoder: Box<dyn Decoder>,
    pub encoder: Option<Box<dyn Encoder>>,
}

use super::{AudioOutput, FarEnd, RATE};

const OUTPUT: u32 = 32_000;
const BLOCK: usize = OUTPUT as usize / 100;
const START: Duration = Duration::from_millis(60);
const STALL: Duration = Duration::from_millis(200);
const IDLE: Duration = Duration::from_millis(600);

/// One mono frame from the application's MLow decoder. The start timestamp
/// always counts 16 kHz ticks, even when the samples are at 32 kHz.
pub struct Frame {
    pub timestamp: u32,
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

/// One decoder per call. Return the decoded sub-frames in playout order,
/// or an empty vector for a rejected packet. Treat all input as untrusted.
pub trait Decoder: Send + 'static {
    fn decode(&mut self, packet: &EncodedAudioFrame) -> Vec<Frame>;
    fn reset(&mut self);
}

/// The encoded endpoint bypasses the PCM mute feed. Invalidate work in
/// flight and discard both queues before acknowledging a mute transition.
/// Weak handles let teardown close the channels even if capture never starts.
pub(crate) struct MicGate {
    state: std::sync::Arc<std::sync::Mutex<MicState>>,
    capture: async_channel::WeakReceiver<Vec<i16>>,
    encoded: async_channel::WeakReceiver<Bytes>,
}

#[derive(Default, Clone, Copy)]
struct MicState {
    muted: bool,
    generation: u64,
}

/// Every encoded reader owns one generation. Discard a stale reader
/// on unmute, including its device backlog and partially assembled PCM.
/// A send racing mute either commits before the queue drain or is rejected.
#[derive(Clone, Default)]
pub(super) struct CaptureFence(std::sync::Arc<std::sync::Mutex<MicState>>);

pub(super) enum Forward {
    Continue,
    Reopen,
    Closed,
}

impl CaptureFence {
    pub(super) fn generation(&self) -> u64 {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).generation
    }

    pub(super) fn forward(
        &self,
        generation: u64,
        frame: Vec<i16>,
        out: &Sender<Vec<i16>>,
    ) -> Forward {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if out.is_closed() {
            return Forward::Closed;
        }
        if state.muted {
            return Forward::Continue;
        }
        if state.generation != generation {
            return Forward::Reopen;
        }
        match out.try_send(frame) {
            Ok(()) | Err(async_channel::TrySendError::Full(_)) => Forward::Continue,
            Err(async_channel::TrySendError::Closed(_)) => Forward::Closed,
        }
    }
}

impl MicGate {
    pub(crate) fn confirm_unmute(&self, still_muted: bool) {
        if !still_muted {
            self.set_muted(false);
        }
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.muted == muted {
            return;
        }
        state.muted = muted;
        state.generation = state.generation.wrapping_add(1);
        if let Some(queue) = self.capture.upgrade() {
            while queue.try_recv().is_ok() {}
        }
        if let Some(queue) = self.encoded.upgrade() {
            while queue.try_recv().is_ok() {}
        }
    }
}

impl Drop for MicGate {
    fn drop(&mut self) {
        self.set_muted(true);
    }
}

/// The standard encoded path keeps its 16 kHz microphone.
#[cfg(test)]
pub(crate) fn transmit(microphone: Receiver<Vec<i16>>) -> (MicGate, Receiver<Bytes>) {
    transmit_with(microphone, None)
}

#[cfg(test)]
pub(super) fn transmit_with(
    microphone: Receiver<Vec<i16>>,
    native: Option<Box<dyn Encoder>>,
) -> (MicGate, Receiver<Bytes>) {
    transmit_gated(microphone, native, CaptureFence::default())
}

pub(super) fn transmit_gated(
    microphone: Receiver<Vec<i16>>,
    native: Option<Box<dyn Encoder>>,
    fence: CaptureFence,
) -> (MicGate, Receiver<Bytes>) {
    let (tx, rx) = async_channel::bounded(2);
    let gate = MicGate {
        state: fence.0,
        capture: microphone.downgrade(),
        encoded: rx.downgrade(),
    };
    let state = gate.state.clone();
    tokio::spawn(async move {
        let mut encoder = super::uplink::SendCodec::new(native);
        let mut generation = 0;
        loop {
            // A receive can stay pending across mute and unmute. Snapshot
            // the generation when removing a frame, under the same lock as
            // the queue drain. Never hold the lock while waiting for PCM.
            let mut receive = std::pin::pin!(microphone.recv());
            let next = std::future::poll_fn(|cx| {
                let current = state.lock().unwrap_or_else(|e| e.into_inner());
                receive.as_mut().poll(cx).map(|frame| (frame, *current))
            });
            let (Ok(pcm), before) = tokio::select!(
                _ = tx.closed() => break,
                frame = next => frame,
            ) else {
                break;
            };
            if before.muted || tx.is_full() {
                continue;
            }
            if before.generation != generation {
                encoder.reset();
                generation = before.generation;
            }
            let Some(bytes) = encoder.encode(&pcm) else {
                continue;
            };
            // Serialize only the final nonblocking send with mute. Encoding
            // runs outside the lock and may have straddled either transition.
            let current = state.lock().unwrap_or_else(|e| e.into_inner());
            if current.generation == before.generation && !current.muted {
                let _ = tx.try_send(bytes);
            }
        }
    });
    (gate, rx)
}

pub(crate) fn open(
    target: Option<String>,
    far_end: &FarEnd,
    decoder: Box<dyn Decoder>,
) -> Option<(AudioOutput, Sender<EncodedAudioFrame>)> {
    let mut receiver = Playout::new(decoder)?;
    let (output, speaker) = AudioOutput::at_rate(target, far_end, OUTPUT);
    let (tx, packets) = async_channel::bounded(12);
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_millis(20));
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                packet = packets.recv() => match packet {
                    Ok(packet) => receiver.insert(&packet, Instant::now()),
                    Err(_) => break,
                },
                _ = ticks.tick() => {
                    if speaker.is_closed() {
                        break;
                    }
                    if let Some(block) = receiver.pull(Instant::now()) {
                        // A stalled device must never stall the media engine.
                        let _ = speaker.try_send(block);
                    }
                }
            }
        }
    });
    Some((output, tx))
}

struct Playout {
    decoder: Box<dyn Decoder>,
    opus: WaOpusDecoder,
    buffer: NetEq,
    frame: AudioFrame,
    first: Option<Instant>,
    last_packet: Option<Instant>,
    last_pull: Option<Instant>,
    last_sequence: Option<u16>,
    local_sequence: u16,
    previous: Option<i16>,
}

impl Playout {
    fn new(decoder: Box<dyn Decoder>) -> Option<Self> {
        let mut buffer = NetEq::builder(Config {
            sample_rate_hz: OUTPUT as i32,
            max_delay_ms: 300,
            max_packets_in_buffer: 30,
            ..Config::default()
        })
        .build();
        // L16 exists only between this adapter and NetEq.
        if !buffer.register_payload_type(96, &SdpAudioFormat::new("L16", OUTPUT as i32, 1)) {
            return None;
        }
        Some(Self {
            decoder,
            opus: WaOpusDecoder::new().ok()?,
            buffer,
            frame: AudioFrame::new(),
            first: None,
            last_packet: None,
            last_pull: None,
            last_sequence: None,
            local_sequence: 0,
            previous: None,
        })
    }

    fn expire(&mut self, now: Instant) {
        if self
            .last_packet
            .is_some_and(|t| now.duration_since(t) >= IDLE)
            || self
                .last_pull
                .or(self.first)
                .is_some_and(|t| now.duration_since(t) >= STALL)
        {
            self.buffer.flush_buffers();
            self.decoder.reset();
            self.previous = None;
            self.last_sequence = None;
            self.first = None;
            self.last_pull = None;
            self.last_packet = None;
        }
    }

    fn insert(&mut self, packet: &EncodedAudioFrame, now: Instant) {
        self.expire(now);
        // Decoding a duplicate or late frame would rewind the stateful
        // predictor. Leave the gap to NetEq even when a packet arrives late.
        if packet.sender.is_some()
            || packet.device.is_some()
            || packet.pid.is_some()
            || packet.format.rtp_clock_rate != RATE
            || self
                .last_sequence
                .is_some_and(|last| packet.sequence_number.wrapping_sub(last) as i16 <= 0)
        {
            return;
        }
        let frames = match packet.codec {
            AudioCodec::Mlow => self.decoder.decode(packet),
            AudioCodec::Opus => {
                let decoded = if packet.format.payload_is_mlow_escape(&packet.data) {
                    self.opus.decode_mlow_escape(&packet.data)
                } else {
                    self.opus.decode(&packet.data)
                };
                let Ok(pcm) = decoded else { return };
                vec![Frame {
                    timestamp: packet.timestamp,
                    sample_rate: RATE,
                    samples: pcm.iter().map(|&s| f32::from(s) / 32768.0).collect(),
                }]
            }
            _ => return,
        };
        for frame in frames {
            if self.queue(frame) {
                self.last_sequence = Some(packet.sequence_number);
                self.first.get_or_insert(now);
                self.last_packet = Some(now);
            }
        }
    }

    fn queue(&mut self, frame: Frame) -> bool {
        if !matches!(frame.sample_rate, RATE | OUTPUT)
            || frame.samples.is_empty()
            || frame.samples.len() > frame.sample_rate as usize * 120 / 1000
            || !frame.samples.iter().all(|s| s.is_finite())
        {
            return false;
        }
        let mut bytes =
            Vec::with_capacity(frame.samples.len() * (2 * OUTPUT / frame.sample_rate) as usize);
        for value in frame.samples {
            let sample = (value * 32768.0).round() as i16;
            if frame.sample_rate == RATE {
                let previous = self.previous.unwrap_or(sample);
                let mid = ((i32::from(previous) + i32::from(sample)) / 2) as i16;
                bytes.extend_from_slice(&mid.to_be_bytes());
            }
            bytes.extend_from_slice(&sample.to_be_bytes());
            self.previous = Some(sample);
        }
        // Several sub-frames can share a wire sequence number. Each local
        // packet needs its own number, with loss represented by RTP time.
        let header = RtpHeader {
            marker_bit: self.first.is_none(),
            payload_type: 96,
            sequence_number: self.local_sequence,
            timestamp: frame.timestamp.wrapping_mul(OUTPUT / RATE),
            ssrc: 1,
        };
        let info = RtpPacketInfo::new(&header, None);
        self.local_sequence = self.local_sequence.wrapping_add(1);
        self.buffer.insert_packet(&header, &bytes, info).is_ok()
    }

    fn pull(&mut self, now: Instant) -> Option<Vec<i16>> {
        self.expire(now);
        if now.duration_since(self.first?) < START {
            return None;
        }
        self.last_pull = Some(now);
        let mut pcm = Vec::with_capacity(2 * BLOCK);
        for _ in 0..2 {
            self.buffer.get_audio(&mut self.frame, None).ok()?;
            if self.frame.data().len() != BLOCK {
                return None;
            }
            pcm.extend_from_slice(self.frame.data());
        }
        Some(pcm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call_audio::{Layout, Playback, chain::VoiceLevel};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use whatsapp_rust::voip::AudioFormat;

    fn packet(seq: u16, timestamp: u32) -> EncodedAudioFrame {
        EncodedAudioFrame::builder()
            .format(AudioFormat::MLOW_16KHZ_60MS)
            .codec(AudioCodec::Mlow)
            .data(Bytes::new())
            .sequence_number(seq)
            .timestamp(timestamp)
            .payload_type(AudioFormat::MLOW_16KHZ_60MS.rtp_payload_type)
            .marker(false)
            .build()
    }

    struct Tone(Arc<AtomicUsize>);
    impl Decoder for Tone {
        fn decode(&mut self, packet: &EncodedAudioFrame) -> Vec<Frame> {
            self.0.fetch_add(1, Ordering::Relaxed);
            // A 12 kHz signal cannot survive an intermediate 16 kHz stream.
            vec![Frame {
                timestamp: packet.timestamp,
                sample_rate: OUTPUT,
                samples: (0..1920)
                    .map(|i| 0.08 * (std::f32::consts::TAU * 0.375 * i as f32).sin())
                    .collect(),
            }]
        }
        fn reset(&mut self) {
            self.0.store(0, Ordering::Relaxed);
        }
    }

    #[test]
    fn high_band_survives_neteq_gain_and_device_conversion() {
        let mut rx = Playout::new(Box::new(Tone(Arc::default()))).unwrap();
        let mut level = VoiceLevel::at_rate(OUTPUT);
        let mut speaker = Playback::at_rate(
            Layout {
                rate: 48_000,
                channels: 1,
            },
            OUTPUT,
        );
        let start = Instant::now();
        let mut rendered = Vec::new();
        for tick in 0..15 {
            let now = start + Duration::from_millis(20 * tick);
            if tick % 3 == 0 {
                rx.insert(&packet((tick / 3) as u16, tick as u32 * 320), now);
            }
            let pcm = rx.pull(now);
            if tick < 3 {
                assert!(pcm.is_none());
                continue;
            }
            let pcm = pcm.unwrap();
            assert_eq!(pcm.len(), 640);
            let voice = level.process(&pcm);
            assert_eq!(voice.len(), 640);
            rendered.extend(speaker.convert(&voice));
        }
        assert_eq!(rendered.len(), 12 * 960);
        // At 48 kHz the 12 kHz bin has four samples per period. Sum
        // coherently within each block so other tones cancel out.
        let peak = rendered
            .as_chunks::<960>()
            .0
            .iter()
            .map(|block| {
                let (re, im) = block
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .fold((0.0, 0.0), |(re, im), s| {
                        (re + s[0] - s[2], im + s[1] - s[3])
                    });
                re.hypot(im) / 480.0
            })
            .fold(0.0_f32, f32::max);
        assert!(peak > 0.005, "12 kHz amplitude {peak}");
    }

    #[test]
    fn burst_arrivals_and_a_missing_packet_keep_the_speaker_clock_running() {
        let mut rx = Playout::new(Box::new(Tone(Arc::default()))).unwrap();
        let start = Instant::now();
        let mut blocks = 0;
        // Deliver pairs of 60 ms packets together. Omit sequence 3.
        for ms in (0..540).step_by(20) {
            let now = start + Duration::from_millis(ms);
            if ms % 120 == 0 {
                let first = (ms / 60) as u16;
                for seq in [first, first + 1] {
                    if seq != 3 {
                        rx.insert(&packet(seq, u32::from(seq) * 960), now);
                    }
                }
            }
            let block = rx.pull(now);
            if ms < 60 {
                assert!(block.is_none());
                continue;
            }
            let block = block.unwrap();
            assert_eq!(block.len(), 640);
            if ms >= 420 {
                assert!(block.iter().any(|&sample| sample != 0));
            }
            blocks += 1;
        }
        assert_eq!(blocks, 24);
    }

    #[test]
    fn duplicates_and_late_packets_do_not_advance_history() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut rx = Playout::new(Box::new(Tone(calls.clone()))).unwrap();
        let now = Instant::now();
        for (seq, ts) in [
            (u16::MAX, u32::MAX - 959),
            (0, 0),
            (0, 0),
            (u16::MAX, u32::MAX - 959),
        ] {
            rx.insert(&packet(seq, ts), now);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert!(rx.pull(now + START).is_some());
        assert!(rx.pull(now + START + STALL).is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        rx.insert(&packet(0, 0), now + IDLE);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(rx.pull(now + IDLE).is_none());
    }

    #[test]
    fn mixed_rate_frames_keep_one_rtp_timeline() {
        let mut rx = Playout::new(Box::new(Tone(Arc::default()))).unwrap();
        for (timestamp, sample_rate, len) in
            [(0, RATE, 160), (160, OUTPUT, 320), (320, OUTPUT, 640)]
        {
            assert!(rx.queue(Frame {
                timestamp,
                sample_rate,
                samples: vec![0.1; len]
            }));
        }
        assert_eq!(rx.local_sequence, 3);
        for (sample_rate, samples) in [
            (RATE, vec![]),
            (48_000, vec![0.1; 480]),
            (OUTPUT, vec![0.0; 3841]),
            (RATE, vec![f32::NAN; 160]),
        ] {
            assert!(!rx.queue(Frame {
                timestamp: 0,
                sample_rate,
                samples
            }));
        }
        assert_eq!(rx.local_sequence, 3);
    }

    #[tokio::test]
    async fn closing_the_engine_releases_an_idle_microphone() {
        let (tx, mic) = async_channel::bounded(1);
        let (_gate, encoded) = transmit(mic);
        drop(encoded);
        tokio::time::timeout(Duration::from_secs(2), tx.closed())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn mute_clears_both_queues_and_blocks_new_audio() {
        let (tx, mic) = async_channel::bounded(2);
        let (gate, encoded) = transmit(mic);
        tx.send(vec![1200; 960]).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while encoded.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tx.send(vec![800; 960]).await.unwrap();
        gate.set_muted(true);
        assert!(encoded.is_empty());
        assert!(tx.is_empty());
        gate.confirm_unmute(true);
        tx.send(vec![600; 960]).await.unwrap();
        drop(tx);
        assert!(encoded.recv().await.is_err());
    }

    #[tokio::test]
    async fn unmute_resumes_with_fresh_audio_only() {
        let (tx, mic) = async_channel::bounded(3);
        let (gate, encoded) = transmit(mic);
        gate.set_muted(true);
        tx.try_send(vec![4000; 960]).unwrap();
        gate.confirm_unmute(false);
        tx.try_send(vec![200; 960]).unwrap();
        drop(tx);
        let mut expected = Vec::new();
        MlowEncoder::new()
            .encode_i16_into(&[200; 960], &mut expected)
            .unwrap();
        assert_eq!(encoded.recv().await.unwrap().as_ref(), &expected);
        assert!(encoded.recv().await.is_err());
    }

    #[tokio::test]
    async fn microphone_frames_use_the_builtin_wideband_encoder() {
        let (tx, mic) = async_channel::bounded(2);
        let (_gate, encoded) = transmit(mic);
        tx.send(vec![1; 320]).await.unwrap();
        let pcm = vec![1200; super::super::FRAME_SAMPLES];
        tx.send(pcm.clone()).await.unwrap();
        drop(tx);
        let mut expected = Vec::new();
        MlowEncoder::new()
            .encode_i16_into(&pcm, &mut expected)
            .unwrap();
        assert_eq!(encoded.recv().await.unwrap().as_ref(), &expected);
        assert!(encoded.recv().await.is_err());
    }
}
