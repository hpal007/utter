//! The diarizer's log-mel features, matching transformers' `NemotronAsrStreamingFeatureExtractor`:
//! pre-emphasis 0.97, a centred 512-point STFT of a symmetric 400-sample Hann window every 160
//! samples, power, the export's Slaney mel filterbank, `ln(x + 2^-24)`, no normalisation.

use std::sync::Arc;

use utter_core::meetings::slicing::Sample;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

/// Samples between frames: 10 ms at 16 kHz.
pub const HOP: usize = 160;
pub const MELS: usize = 128;
const FFT: usize = 512;
const WINDOW: usize = 400;
const BINS: usize = FFT / 2 + 1;
const PREEMPHASIS: f32 = 0.97;
/// 2^-24, added before the log so silence stays finite.
const LOG_GUARD: f64 = 5.960_464_477_539_063e-8;

/// The front end, with its filterbank and FFT plan.
pub struct Mel {
    /// `[MELS * BINS]`, row-major.
    filters: Vec<f32>,
    /// Each band's first and one-past-last nonzero bin.
    bands: Vec<(usize, usize)>,
    window: Vec<f64>,
    fft: Arc<dyn RealToComplex<f64>>,
}

impl Mel {
    /// The front end over `filters`, `[MELS * BINS]` little-endian f32 as the export ships them;
    /// `None` when it is not that size.
    pub fn new(filters: Vec<f32>) -> Option<Self> {
        if filters.len() != MELS * BINS {
            return None;
        }
        let bands = (0..MELS)
            .map(|m| {
                let row = &filters[m * BINS..(m + 1) * BINS];
                let first = row.iter().position(|&w| w != 0.0).unwrap_or(BINS);
                let last = row.iter().rposition(|&w| w != 0.0).map_or(0, |i| i + 1);
                (first, last.max(first))
            })
            .collect();
        // A symmetric Hann window of 400, centred in 512, as torch.stft pads it.
        let offset = (FFT - WINDOW) / 2;
        let mut window = vec![0.0; FFT];
        for i in 0..WINDOW {
            window[offset + i] =
                0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (WINDOW - 1) as f64).cos();
        }
        let fft = RealFftPlanner::<f64>::new().plan_fft_forward(FFT);
        Some(Self {
            filters,
            bands,
            window,
            fft,
        })
    }

    /// Frames in `samples`: one per whole hop.
    pub fn frame_count(samples: usize) -> usize {
        samples / HOP
    }

    /// Features of frames `first..end` of `samples`, `[(end - first) * MELS]`.
    pub fn features<S: Sample>(&self, samples: &[S], first: usize, end: usize) -> Vec<f32> {
        let len = samples.len();
        // The pre-emphasised sample `j`, zero outside the audio.
        let emphasised = |j: isize| -> f32 {
            if j < 0 || j as usize >= len {
                0.0
            } else if j == 0 {
                samples[0].value()
            } else {
                samples[j as usize].value() - PREEMPHASIS * samples[j as usize - 1].value()
            }
        };
        let mut input = self.fft.make_input_vec();
        let mut spectrum: Vec<Complex<f64>> = self.fft.make_output_vec();
        let mut scratch = self.fft.make_scratch_vec();
        let mut power = [0.0f64; BINS];
        let mut out = Vec::with_capacity(end.saturating_sub(first) * MELS);
        for frame in first..end {
            let start = (frame * HOP) as isize - (FFT / 2) as isize;
            for (i, slot) in input.iter_mut().enumerate() {
                *slot = f64::from(emphasised(start + i as isize)) * self.window[i];
            }
            // The plan was made for these buffers' lengths, so it cannot fail.
            let _ = self
                .fft
                .process_with_scratch(&mut input, &mut spectrum, &mut scratch);
            for (p, c) in power.iter_mut().zip(&spectrum) {
                *p = c.re * c.re + c.im * c.im;
            }
            for (m, &(lo, hi)) in self.bands.iter().enumerate() {
                let row = &self.filters[m * BINS..(m + 1) * BINS];
                let energy: f64 = (lo..hi).map(|k| f64::from(row[k]) * power[k]).sum();
                out.push((energy + LOG_GUARD).ln() as f32);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One band per bin pair, so each band reads two bins' power.
    fn filters() -> Vec<f32> {
        let mut f = vec![0.0; MELS * BINS];
        for m in 0..MELS {
            f[m * BINS + 2 * m] = 1.0;
            f[m * BINS + 2 * m + 1] = 1.0;
        }
        f
    }

    #[test]
    fn a_filterbank_of_the_wrong_size_is_refused() {
        assert!(Mel::new(vec![0.0; 10]).is_none());
    }

    #[test]
    fn frames_are_whole_hops() {
        assert_eq!(Mel::frame_count(0), 0);
        assert_eq!(Mel::frame_count(159), 0);
        assert_eq!(Mel::frame_count(16_000), 100);
    }

    #[test]
    fn silence_is_the_log_guard() {
        let mel = Mel::new(filters()).expect("filters");
        let out = mel.features(&[0.0; 1600], 0, 10);
        assert_eq!(out.len(), 10 * MELS);
        assert!(
            out.iter()
                .all(|&v| (v - LOG_GUARD.ln() as f32).abs() < 1e-4)
        );
    }

    #[test]
    fn a_tone_lands_in_its_band() {
        // 1 kHz is bin 32 of 512 at 16 kHz: band 16 reads bins 32 and 33.
        let samples: Vec<f32> = (0..16_000)
            .map(|n| (2.0 * std::f32::consts::PI * 1000.0 * n as f32 / 16_000.0).sin())
            .collect();
        let mel = Mel::new(filters()).expect("filters");
        let out = mel.features(&samples, 50, 51);
        let loudest = (0..MELS)
            .max_by(|&a, &b| out[a].total_cmp(&out[b]))
            .expect("bands");
        assert_eq!(loudest, 16);
    }

    #[test]
    fn a_range_matches_the_same_frames_computed_whole() {
        let samples: Vec<f32> = (0..8_000)
            .map(|n| ((n * 7919) % 200) as f32 / 200.0 - 0.5)
            .collect();
        let mel = Mel::new(filters()).expect("filters");
        let whole = mel.features(&samples, 0, 50);
        let part = mel.features(&samples, 20, 30);
        assert_eq!(part, whole[20 * MELS..30 * MELS]);
    }
}
