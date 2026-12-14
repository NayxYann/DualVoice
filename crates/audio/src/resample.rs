//! Streaming sample-rate conversion for mono audio (windowed sinc).

use std::f64::consts::PI;

/// Input samples used on each side of an output sample.
const HALF_TAPS: usize = 16;

/// Converts a mono stream from one sample rate to another, chunk by chunk.
///
/// Uses a Hann-windowed sinc kernel whose cutoff follows the lower of the two
/// rates, so downsampling does not alias. The delay is `HALF_TAPS` input samples
/// (under a millisecond). Equal rates are passed through untouched.
#[derive(Debug)]
pub struct Resampler {
    /// Input samples consumed per output sample.
    step: f64,
    /// Kernel cutoff relative to the input Nyquist frequency.
    cutoff: f64,
    passthrough: bool,
    buffer: Vec<f32>,
    /// Position of the next output sample inside `buffer`.
    position: f64,
}

impl Resampler {
    /// Creates a converter from `from` Hz to `to` Hz.
    pub fn new(from: u32, to: u32) -> Self {
        let from = f64::from(from.max(1));
        let to = f64::from(to.max(1));
        Self {
            step: from / to,
            cutoff: (to / from).min(1.0) * 0.97,
            passthrough: (from - to).abs() < f64::EPSILON,
            buffer: vec![0.0; HALF_TAPS],
            position: HALF_TAPS as f64,
        }
    }

    /// Converts `input` and appends the result to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        self.buffer.extend_from_slice(input);
        loop {
            let base = self.position.floor() as usize;
            // The kernel needs input samples up to `base + HALF_TAPS`.
            let first = (base + 1).saturating_sub(HALF_TAPS);
            let Some(window) = self.buffer.get(first..=base + HALF_TAPS) else {
                break;
            };
            let mut sum = 0.0f64;
            let mut weights = 0.0f64;
            for (offset, sample) in window.iter().enumerate() {
                let t = (first + offset) as f64 - self.position;
                let weight = self.kernel(t);
                sum += f64::from(*sample) * weight;
                weights += weight;
            }
            let value = if weights.abs() > 1e-9 {
                sum / weights
            } else {
                0.0
            };
            out.push(value as f32);
            self.position += self.step;
        }
        let drop = (self.position.floor() as usize).saturating_sub(HALF_TAPS);
        if drop > 0 {
            self.buffer.drain(..drop.min(self.buffer.len()));
            self.position -= drop as f64;
        }
    }

    fn kernel(&self, t: f64) -> f64 {
        let u = t / HALF_TAPS as f64;
        if u.abs() >= 1.0 {
            return 0.0;
        }
        let arg = PI * t * self.cutoff;
        let sinc = if arg.abs() < 1e-9 {
            1.0
        } else {
            arg.sin() / arg
        };
        let window = 0.5 + 0.5 * (PI * u).cos();
        sinc * window * self.cutoff
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f64, samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|n| (2.0 * PI * hz * n as f64 / f64::from(rate)).sin() as f32 * 0.5)
            .collect()
    }

    fn rms(samples: &[f32]) -> f64 {
        let sum: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
        (sum / samples.len().max(1) as f64).sqrt()
    }

    fn run(from: u32, to: u32, hz: f64) -> Vec<f32> {
        let mut resampler = Resampler::new(from, to);
        let input = sine(from, hz, from as usize);
        let mut out = Vec::new();
        // Feed it in odd-sized chunks, like a real device would.
        for chunk in input.chunks(441) {
            resampler.process(chunk, &mut out);
        }
        out
    }

    #[test]
    fn equal_rates_pass_through() {
        let mut resampler = Resampler::new(48_000, 48_000);
        let mut out = Vec::new();
        resampler.process(&[0.1, 0.2, 0.3], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3]);
    }

    #[test]
    fn output_length_follows_the_ratio() {
        for (from, to) in [
            (44_100, 48_000),
            (48_000, 44_100),
            (16_000, 48_000),
            (96_000, 48_000),
        ] {
            let out = run(from, to, 440.0);
            let expected = f64::from(to);
            assert!(
                (out.len() as f64 - expected).abs() < 100.0,
                "{from}->{to}: {}",
                out.len()
            );
        }
    }

    #[test]
    fn a_voice_frequency_keeps_its_level() {
        for (from, to) in [
            (44_100, 48_000),
            (48_000, 44_100),
            (16_000, 48_000),
            (96_000, 48_000),
        ] {
            let out = run(from, to, 1_000.0);
            let settled = out.get(out.len() / 4..).unwrap_or_default();
            let level = rms(settled);
            let expected = 0.5 / 2f64.sqrt();
            assert!((level - expected).abs() < 0.01, "{from}->{to}: {level}");
        }
    }

    #[test]
    fn frequencies_above_the_target_band_are_removed() {
        // 30 kHz tone sampled at 96 kHz cannot exist at 48 kHz: it must vanish.
        let out = run(96_000, 48_000, 30_000.0);
        let settled = out.get(out.len() / 4..).unwrap_or_default();
        assert!(rms(settled) < 0.02, "alias level {}", rms(settled));
    }

    #[test]
    fn chunking_does_not_change_the_result() {
        let input = sine(44_100, 700.0, 10_000);
        let mut whole = Vec::new();
        Resampler::new(44_100, 48_000).process(&input, &mut whole);
        let mut pieces = Vec::new();
        let mut resampler = Resampler::new(44_100, 48_000);
        for chunk in input.chunks(97) {
            resampler.process(chunk, &mut pieces);
        }
        let common = whole.len().min(pieces.len());
        for (a, b) in whole.iter().zip(&pieces).take(common) {
            assert!((a - b).abs() < 1e-5);
        }
    }
}
