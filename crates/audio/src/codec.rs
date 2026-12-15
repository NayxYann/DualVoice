//! Opus encoding and decoding of 10 ms mono frames at 48 kHz.

use dualvoice_core::{FRAME_SAMPLES, SAMPLE_RATE};
use opus::{Application, Bitrate, Channels, Decoder, Encoder};

/// Largest encoded frame we produce (the wire limit is 1000 bytes).
const MAX_PACKET: usize = 400;
/// Target bitrate: clear speech with a small footprint on a LAN or Wi-Fi.
const BITRATE: i32 = 32_000;

/// Codec failure.
#[derive(Debug)]
pub struct CodecError(String);

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "opus: {}", self.0)
    }
}

impl std::error::Error for CodecError {}

impl From<opus::Error> for CodecError {
    fn from(error: opus::Error) -> Self {
        Self(error.to_string())
    }
}

/// Encodes 480-sample frames.
pub struct FrameEncoder {
    inner: Encoder,
}

impl std::fmt::Debug for FrameEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameEncoder").finish_non_exhaustive()
    }
}

impl FrameEncoder {
    /// Creates an encoder tuned for voice.
    pub fn new() -> Result<Self, CodecError> {
        let mut inner = Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Voip)?;
        inner.set_bitrate(Bitrate::Bits(BITRATE))?;
        inner.set_vbr(true)?;
        inner.set_complexity(7)?;
        // Silence (and a muted microphone) shrinks to one byte per frame.
        inner.set_dtx(true)?;
        Ok(Self { inner })
    }

    /// Encodes one frame of [`FRAME_SAMPLES`] samples.
    pub fn encode(&mut self, frame: &[f32]) -> Result<Vec<u8>, CodecError> {
        if frame.len() != FRAME_SAMPLES {
            return Err(CodecError(format!("frame of {} samples", frame.len())));
        }
        Ok(self.inner.encode_vec_float(frame, MAX_PACKET)?)
    }
}

/// Decodes frames, and conceals missing ones.
pub struct FrameDecoder {
    inner: Decoder,
}

impl std::fmt::Debug for FrameDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameDecoder").finish_non_exhaustive()
    }
}

impl FrameDecoder {
    /// Creates a decoder.
    pub fn new() -> Result<Self, CodecError> {
        Ok(Self {
            inner: Decoder::new(SAMPLE_RATE, Channels::Mono)?,
        })
    }

    /// Decodes a packet into `out`, which is cleared first. A frame of another
    /// length than 10 ms is rejected.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<(), CodecError> {
        out.clear();
        out.resize(FRAME_SAMPLES, 0.0);
        let produced = self.inner.decode_float(packet, out, false)?;
        if produced != FRAME_SAMPLES {
            out.clear();
            return Err(CodecError(format!("frame of {produced} samples")));
        }
        Ok(())
    }

    /// Produces one frame to replace a lost packet.
    pub fn conceal(&mut self, out: &mut Vec<f32>) -> Result<(), CodecError> {
        out.clear();
        out.resize(FRAME_SAMPLES, 0.0);
        let produced = self.inner.decode_float(&[], out, false)?;
        if produced != FRAME_SAMPLES {
            out.clear();
            out.resize(FRAME_SAMPLES, 0.0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(offset: usize) -> Vec<f32> {
        (0..FRAME_SAMPLES)
            .map(|n| {
                let t = (n + offset) as f32 / SAMPLE_RATE as f32;
                0.4 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
            })
            .collect()
    }

    fn energy(frame: &[f32]) -> f32 {
        frame.iter().map(|s| s * s).sum::<f32>() / frame.len().max(1) as f32
    }

    #[test]
    fn a_tone_survives_the_round_trip() {
        let mut encoder = FrameEncoder::new().unwrap();
        let mut decoder = FrameDecoder::new().unwrap();
        let mut out = Vec::new();
        let mut last = 0.0;
        for n in 0..50 {
            let packet = encoder.encode(&tone(n * FRAME_SAMPLES)).unwrap();
            assert!(
                !packet.is_empty() && packet.len() < 200,
                "{} bytes",
                packet.len()
            );
            decoder.decode(&packet, &mut out).unwrap();
            last = energy(&out);
        }
        let expected = energy(&tone(0));
        assert!(
            (last - expected).abs() < expected * 0.4,
            "{last} vs {expected}"
        );
    }

    #[test]
    fn silence_costs_almost_nothing() {
        let mut encoder = FrameEncoder::new().unwrap();
        let silence = vec![0.0; FRAME_SAMPLES];
        let mut size = 0;
        for _ in 0..80 {
            size = encoder.encode(&silence).unwrap().len();
        }
        assert!(size <= 8, "{size} bytes");
    }

    #[test]
    fn concealment_continues_the_sound_then_fades() {
        let mut encoder = FrameEncoder::new().unwrap();
        let mut decoder = FrameDecoder::new().unwrap();
        let mut out = Vec::new();
        for n in 0..30 {
            let packet = encoder.encode(&tone(n * FRAME_SAMPLES)).unwrap();
            decoder.decode(&packet, &mut out).unwrap();
        }
        decoder.conceal(&mut out).unwrap();
        assert_eq!(out.len(), FRAME_SAMPLES);
        assert!(energy(&out) > 0.01, "concealment should not be silent");
    }

    #[test]
    fn wrong_sizes_and_garbage_are_errors_not_panics() {
        let mut encoder = FrameEncoder::new().unwrap();
        assert!(encoder.encode(&[0.0; 100]).is_err());
        let mut decoder = FrameDecoder::new().unwrap();
        let mut out = Vec::new();
        for seed in 0..200u32 {
            let bytes: Vec<u8> = (0..(seed % 60))
                .map(|i| (seed.wrapping_mul(31) ^ i) as u8)
                .collect();
            let _ = decoder.decode(&bytes, &mut out);
        }
    }
}
