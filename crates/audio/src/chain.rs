//! The audio processing chains, free of any device so they can be tested.
//!
//! * capture: device samples -> 48 kHz mono -> 10 ms frames -> mute / noise
//!   suppression -> Opus packets;
//! * playback: packets -> jitter buffer -> Opus decoder (with concealment) ->
//!   device sample rate.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use dualvoice_core::jitter::{JitterBuffer, Playout, Stats};
use dualvoice_core::{FRAME_SAMPLES, SAMPLE_RATE};

use crate::codec::{CodecError, FrameDecoder, FrameEncoder};
use crate::denoise::Denoiser;
use crate::resample::Resampler;

/// Largest output gain, in percent: the remote volume goes up to 200 %.
pub const MAX_VOLUME_PERCENT: u32 = 200;

/// Settings shared between the interface and the audio threads.
#[derive(Debug)]
pub struct Controls {
    muted: AtomicBool,
    volume_percent: AtomicU32,
    denoise: AtomicBool,
    denoise_percent: AtomicU32,
    input_level: AtomicU32,
    output_level: AtomicU32,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            muted: AtomicBool::new(false),
            volume_percent: AtomicU32::new(100),
            denoise: AtomicBool::new(true),
            denoise_percent: AtomicU32::new(100),
            input_level: AtomicU32::new(0),
            output_level: AtomicU32::new(0),
        }
    }
}

impl Controls {
    /// Whether the microphone is muted (silence is sent instead).
    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    /// Mutes or unmutes the microphone.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    /// Volume of the remote voice, 0 to 200 %.
    pub fn volume_percent(&self) -> u32 {
        self.volume_percent.load(Ordering::Relaxed)
    }

    /// Sets the volume of the remote voice (clamped to 0..=200).
    pub fn set_volume_percent(&self, percent: u32) {
        self.volume_percent
            .store(percent.min(MAX_VOLUME_PERCENT), Ordering::Relaxed);
    }

    /// Whether noise suppression is on.
    pub fn denoise(&self) -> bool {
        self.denoise.load(Ordering::Relaxed)
    }

    /// Turns noise suppression on or off.
    pub fn set_denoise(&self, on: bool) {
        self.denoise.store(on, Ordering::Relaxed);
    }

    /// Noise suppression intensity, 0 to 100.
    pub fn denoise_percent(&self) -> u32 {
        self.denoise_percent.load(Ordering::Relaxed)
    }

    /// Sets the noise suppression intensity (clamped to 0..=100).
    pub fn set_denoise_percent(&self, percent: u32) {
        self.denoise_percent
            .store(percent.min(100), Ordering::Relaxed);
    }

    /// Loudest microphone peak (0 to 1) since the last call, then reset.
    pub fn take_input_peak(&self) -> f32 {
        f32::from_bits(self.input_level.swap(0, Ordering::Relaxed))
    }

    /// Loudest speaker peak (0 to 1) since the last call, then reset.
    pub fn take_output_peak(&self) -> f32 {
        f32::from_bits(self.output_level.swap(0, Ordering::Relaxed))
    }

    pub(crate) fn store_input_level(&self, peak: f32) {
        self.input_level
            .fetch_max(peak_bits(peak), Ordering::Relaxed);
    }

    pub(crate) fn store_output_level(&self, peak: f32) {
        self.output_level
            .fetch_max(peak_bits(peak), Ordering::Relaxed);
    }
}

/// A peak as stored: the bits of a non-negative float sort like the floats,
/// so `fetch_max` keeps the loudest peak since the last reading.
fn peak_bits(peak: f32) -> u32 {
    if peak.is_nan() {
        0
    } else {
        peak.clamp(0.0, 1.0).to_bits()
    }
}

/// An encoded frame ready to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    /// Sequence number, increasing by one per frame.
    pub seq: u32,
    /// Opus packet.
    pub data: Vec<u8>,
}

/// Microphone side.
#[derive(Debug)]
pub struct CaptureChain {
    resampler: Resampler,
    scratch: Vec<f32>,
    pending: Vec<f32>,
    denoiser: Denoiser,
    encoder: FrameEncoder,
    seq: u32,
}

impl CaptureChain {
    /// Creates the chain for a device running at `device_rate` Hz.
    pub fn new(device_rate: u32) -> Result<Self, CodecError> {
        Ok(Self {
            resampler: Resampler::new(device_rate, SAMPLE_RATE),
            scratch: Vec::new(),
            pending: Vec::new(),
            denoiser: Denoiser::new(),
            encoder: FrameEncoder::new()?,
            seq: 0,
        })
    }

    /// Follows a change of microphone.
    pub fn set_device_rate(&mut self, device_rate: u32) {
        self.resampler = Resampler::new(device_rate, SAMPLE_RATE);
        self.pending.clear();
    }

    /// Feeds mono samples from the device and appends the finished packets.
    pub fn push(&mut self, samples: &[f32], controls: &Controls, out: &mut Vec<EncodedFrame>) {
        self.scratch.clear();
        self.resampler.process(samples, &mut self.scratch);
        self.pending.extend_from_slice(&self.scratch);
        while self.pending.len() >= FRAME_SAMPLES {
            let mut frame: Vec<f32> = self.pending.drain(..FRAME_SAMPLES).collect();
            let peak = frame.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
            if controls.muted() {
                frame.fill(0.0);
                controls.store_input_level(0.0);
            } else {
                controls.store_input_level(peak);
                if controls.denoise() {
                    let intensity = controls.denoise_percent() as f32 / 100.0;
                    self.denoiser.process(&mut frame, intensity);
                }
            }
            if let Ok(data) = self.encoder.encode(&frame) {
                out.push(EncodedFrame {
                    seq: self.seq,
                    data,
                });
            }
            self.seq = self.seq.wrapping_add(1);
        }
    }
}

/// Speaker side.
#[derive(Debug)]
pub struct PlaybackChain {
    jitter: JitterBuffer<Vec<u8>>,
    decoder: FrameDecoder,
    resampler: Resampler,
    frame: Vec<f32>,
}

impl PlaybackChain {
    /// Creates the chain for a device running at `device_rate` Hz.
    pub fn new(device_rate: u32) -> Result<Self, CodecError> {
        Ok(Self {
            jitter: JitterBuffer::new(),
            decoder: FrameDecoder::new()?,
            resampler: Resampler::new(SAMPLE_RATE, device_rate),
            frame: Vec::new(),
        })
    }

    /// Follows a change of speakers.
    pub fn set_device_rate(&mut self, device_rate: u32) {
        self.resampler = Resampler::new(SAMPLE_RATE, device_rate);
    }

    /// Hands a received packet to the jitter buffer.
    pub fn push_packet(&mut self, seq: u32, data: Vec<u8>, now: Duration) {
        self.jitter.push(seq, data, now);
    }

    /// Produces the next 10 ms of audio at the device rate and appends it to `out`.
    pub fn tick(&mut self, now: Duration, out: &mut Vec<f32>) {
        match self.jitter.pop(now) {
            Playout::Frame { item, .. } => {
                if self.decoder.decode(&item, &mut self.frame).is_err() {
                    self.frame.clear();
                    self.frame.resize(FRAME_SAMPLES, 0.0);
                }
            }
            Playout::Lost => {
                if self.decoder.conceal(&mut self.frame).is_err() {
                    self.frame.clear();
                    self.frame.resize(FRAME_SAMPLES, 0.0);
                }
            }
            Playout::Buffering => {
                self.frame.clear();
                self.frame.resize(FRAME_SAMPLES, 0.0);
            }
        }
        self.resampler.process(&self.frame, out);
    }

    /// Counters about what happened to the incoming stream.
    pub fn stats(&self) -> Stats {
        self.jitter.stats()
    }

    /// Current jitter reserve in milliseconds.
    pub fn reserve_ms(&self) -> u64 {
        self.jitter.reserve_ms()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, from: usize, count: usize) -> Vec<f32> {
        (0..count)
            .map(|n| {
                let t = (from + n) as f32 / rate as f32;
                0.3 * (2.0 * std::f32::consts::PI * 300.0 * t).sin()
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    /// Microphone at 44.1 kHz -> network -> speakers at 48 kHz.
    fn run(muted: bool, drop_every: Option<usize>) -> Vec<f32> {
        let controls = Controls::default();
        controls.set_muted(muted);
        controls.set_denoise(false);
        let mut capture = CaptureChain::new(44_100).unwrap();
        let mut playback = PlaybackChain::new(48_000).unwrap();
        let mut now = Duration::from_secs(1);
        let mut produced = Vec::new();
        let mut sent = 0usize;
        for step in 0..300usize {
            let mic = tone(44_100, step * 441, 441);
            let mut frames = Vec::new();
            capture.push(&mic, &controls, &mut frames);
            for frame in frames {
                sent += 1;
                if drop_every.is_some_and(|n| sent.is_multiple_of(n)) {
                    continue;
                }
                playback.push_packet(frame.seq, frame.data, now);
            }
            playback.tick(now, &mut produced);
            now += Duration::from_millis(10);
        }
        produced
    }

    #[test]
    fn voice_goes_through_the_whole_chain() {
        let out = run(false, None);
        let tail = out.get(out.len() / 2..).unwrap_or_default();
        let level = rms(tail);
        assert!((level - 0.3 / 2f32.sqrt()).abs() < 0.04, "level {level}");
    }

    #[test]
    fn muting_sends_silence() {
        let out = run(true, None);
        assert!(rms(&out) < 0.001);
    }

    #[test]
    fn lost_packets_are_concealed_without_gaps_of_silence() {
        let out = run(false, Some(20));
        let tail = out.get(out.len() / 2..).unwrap_or_default();
        assert!(rms(tail) > 0.15, "level {}", rms(tail));
    }

    #[test]
    fn controls_are_clamped() {
        let controls = Controls::default();
        controls.set_volume_percent(999);
        controls.set_denoise_percent(999);
        assert_eq!(controls.volume_percent(), 200);
        assert_eq!(controls.denoise_percent(), 100);
    }

    #[test]
    fn capture_numbers_frames_in_order() {
        let controls = Controls::default();
        let mut capture = CaptureChain::new(48_000).unwrap();
        let mut frames = Vec::new();
        capture.push(&tone(48_000, 0, 4_800), &controls, &mut frames);
        let numbers: Vec<u32> = frames.iter().map(|f| f.seq).collect();
        assert_eq!(numbers, (0..10).collect::<Vec<u32>>());
    }
}
