//! RNNoise noise suppression with an adjustable intensity.

use dualvoice_core::FRAME_SAMPLES;
use nnnoiseless::DenoiseState;

/// Scale between our `[-1, 1]` samples and the 16-bit range RNNoise expects.
const SCALE: f32 = 32_768.0;

/// Removes background noise from 480-sample frames.
pub struct Denoiser {
    state: Box<DenoiseState<'static>>,
    input: Vec<f32>,
    output: Vec<f32>,
    /// The previous input frame. RNNoise answers one frame (10 ms) late, so
    /// the untouched signal has to be delayed the same way before blending,
    /// otherwise the two copies are heard as an echo.
    delayed: Vec<f32>,
}

impl std::fmt::Debug for Denoiser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Denoiser").finish_non_exhaustive()
    }
}

impl Default for Denoiser {
    fn default() -> Self {
        Self::new()
    }
}

impl Denoiser {
    /// Creates a denoiser.
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            input: vec![0.0; DenoiseState::FRAME_SIZE],
            output: vec![0.0; DenoiseState::FRAME_SIZE],
            delayed: vec![0.0; DenoiseState::FRAME_SIZE],
        }
    }

    /// Cleans `frame` in place, 10 ms late. `intensity` is 0.0 (untouched) to
    /// 1.0 (fully cleaned); in between, the cleaned and original signals are
    /// blended.
    pub fn process(&mut self, frame: &mut [f32], intensity: f32) {
        if frame.len() != FRAME_SAMPLES
            || self.input.len() != FRAME_SAMPLES
            || self.delayed.len() != FRAME_SAMPLES
        {
            return;
        }
        let intensity = intensity.clamp(0.0, 1.0);
        for (target, sample) in self.input.iter_mut().zip(frame.iter()) {
            *target = *sample * SCALE;
        }
        self.state.process_frame(&mut self.output, &self.input);
        for ((sample, cleaned), original) in frame
            .iter_mut()
            .zip(self.output.iter())
            .zip(self.delayed.iter())
        {
            let mixed = original + (cleaned - original) * intensity;
            *sample = (mixed / SCALE).clamp(-1.0, 1.0);
        }
        self.delayed.copy_from_slice(&self.input);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / 8_388_608.0 - 1.0
    }

    fn energy(frame: &[f32]) -> f32 {
        frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32
    }

    #[test]
    fn white_noise_is_reduced_and_zero_intensity_changes_nothing() {
        let mut seed = 7;
        let mut denoiser = Denoiser::new();
        let mut untouched = Denoiser::new();
        let mut before = 0.0;
        let mut after = 0.0;
        let mut previous = vec![0.0; FRAME_SAMPLES];
        for round in 0..100 {
            let original: Vec<f32> = (0..FRAME_SAMPLES)
                .map(|_| noise(&mut seed) * 0.03)
                .collect();
            let mut cleaned = original.clone();
            denoiser.process(&mut cleaned, 1.0);
            let mut same = original.clone();
            untouched.process(&mut same, 0.0);
            // Untouched, but late by exactly one frame.
            for (a, b) in same.iter().zip(&previous) {
                assert!((a - b).abs() < 1e-4);
            }
            previous = original.clone();
            if round >= 50 {
                before += energy(&original);
                after += energy(&cleaned);
            }
        }
        assert!(after < before * 0.5, "noise {before} -> {after}");
    }

    #[test]
    fn a_blend_has_no_echo() {
        // A steady tone: the blended output must stay a single, delayed copy
        // of the input, not the input plus a 10 ms late copy of itself.
        let mut denoiser = Denoiser::new();
        let tone = |t: usize| 0.2 * (t as f32 * 0.07).sin();
        let mut out = Vec::new();
        let mut t = 0;
        for _ in 0..100 {
            let mut frame: Vec<f32> = (0..FRAME_SAMPLES)
                .map(|_| {
                    t += 1;
                    tone(t)
                })
                .collect();
            denoiser.process(&mut frame, 0.5);
            out.extend(frame);
        }
        let correlation =
            |lag: usize| -> f32 { (30_000..40_000).map(|i| out[i] * tone(i - lag + 1)).sum() };
        let delayed = correlation(FRAME_SAMPLES);
        let early = correlation(0);
        assert!(delayed > early * 2.0, "delayed {delayed} early {early}");
    }

    #[test]
    fn wrong_frame_sizes_are_ignored() {
        let mut denoiser = Denoiser::new();
        let mut frame = vec![0.3; 100];
        denoiser.process(&mut frame, 1.0);
        assert!(frame.iter().all(|s| (*s - 0.3).abs() < f32::EPSILON));
    }
}
