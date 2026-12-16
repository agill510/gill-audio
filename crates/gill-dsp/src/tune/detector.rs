//! YIN fundamental-frequency estimator (de Cheveigné & Kawahara, 2002).
//!
//! The squared-difference function d(tau) = sum (x[j] - x[j + tau])^2 is expanded into energy terms
//! (prefix sums) and a cross-correlation computed with real FFTs, so one analysis costs three FFTs
//! instead of W * maxLag multiply-adds.

use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

#[derive(Clone, Copy, Debug)]
pub struct Estimate {
    /// Samples, sub-sample accurate; 0 when nothing was measured.
    pub period: f32,
    /// Cumulative-mean-normalised difference at that lag (0 = perfectly periodic).
    pub aperiodicity: f32,
    /// Level of the integration window.
    pub rms: f32,
    /// The deepest dip within +-6 % of the period being tracked, picked or not (0 / 1 when none).
    pub tracked_period: f32,
    pub tracked_aperiodicity: f32,
}

impl Default for Estimate {
    fn default() -> Self {
        Self { period: 0.0, aperiodicity: 1.0, rms: 0.0, tracked_period: 0.0, tracked_aperiodicity: 1.0 }
    }
}

pub struct PitchDetector {
    window_size: usize,
    max_lag: usize,
    fft_size: usize,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    newest_first: Vec<f32>,
    time_a: Vec<f32>,
    time_b: Vec<f32>,
    spectrum_a: Vec<Complex<f32>>,
    spectrum_b: Vec<Complex<f32>>,
    scratch_forward: Vec<Complex<f32>>,
    scratch_inverse: Vec<Complex<f32>>,
    cmnd: Vec<f32>,
    energy_prefix: Vec<f64>,
    difference: Vec<f64>,
}

impl PitchDetector {
    /// `window_size` is YIN's integration window W; `max_lag` the longest measurable period.
    pub fn new(window_size: usize, max_lag: usize) -> Self {
        let frame_size = window_size + max_lag;
        let fft_size = frame_size.next_power_of_two();
        let mut planner = RealFftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(fft_size);
        let inverse = planner.plan_fft_inverse(fft_size);
        let scratch_forward = forward.make_scratch_vec();
        let scratch_inverse = inverse.make_scratch_vec();

        Self {
            window_size,
            max_lag,
            fft_size,
            spectrum_a: forward.make_output_vec(),
            spectrum_b: forward.make_output_vec(),
            forward,
            inverse,
            newest_first: vec![0.0; frame_size],
            time_a: vec![0.0; fft_size],
            time_b: vec![0.0; fft_size],
            scratch_forward,
            scratch_inverse,
            cmnd: vec![1.0; max_lag + 1],
            energy_prefix: vec![0.0; frame_size + 1],
            difference: vec![0.0; max_lag + 1],
        }
    }

    /// Samples `analyse` reads: W + max lag.
    pub fn frame_size(&self) -> usize {
        self.window_size + self.max_lag
    }

    /// `frame` holds `frame_size()` samples, oldest first; the window is anchored at its newest end.
    /// A shorter `window` (0 = the full one) reacts faster. `previous_period` (0 = none) is the
    /// period being tracked: the estimate also reports the dip next to it.
    pub fn analyse(
        &mut self,
        frame: &[f32],
        min_period: f32,
        max_period: f32,
        threshold: f32,
        window: usize,
        previous_period: f32,
    ) -> Estimate {
        let mut result = Estimate::default();
        let frame_size = self.frame_size();
        let w = if window > 0 { window.min(self.window_size) } else { self.window_size };

        // Reversed, so the textbook formulation measures the most recent audio.
        for i in 0..frame_size {
            self.newest_first[i] = frame[frame_size - 1 - i];
        }

        self.energy_prefix[0] = 0.0;

        for i in 0..frame_size {
            let x = self.newest_first[i] as f64;
            self.energy_prefix[i + 1] = self.energy_prefix[i] + x * x;
        }

        let window_energy = self.energy_prefix[w];
        result.rms = (window_energy / w as f64).sqrt() as f32;

        if window_energy < 1.0e-10 {
            return result;
        }

        // r(tau) = sum_{j < W} z[j] z[j + tau], via conj(FFT(window)) * FFT(frame).
        self.time_a.fill(0.0);
        self.time_b.fill(0.0);
        self.time_a[..w].copy_from_slice(&self.newest_first[..w]);
        self.time_b[..frame_size].copy_from_slice(&self.newest_first);
        let _ = self.forward.process_with_scratch(&mut self.time_a, &mut self.spectrum_a, &mut self.scratch_forward);
        let _ = self.forward.process_with_scratch(&mut self.time_b, &mut self.spectrum_b, &mut self.scratch_forward);

        for (b, a) in self.spectrum_b.iter_mut().zip(&self.spectrum_a) {
            *b = a.conj() * *b;
        }

        let last = self.spectrum_b.len() - 1;
        self.spectrum_b[0].im = 0.0;
        self.spectrum_b[last].im = 0.0;
        let _ = self.inverse.process_with_scratch(&mut self.spectrum_b, &mut self.time_b, &mut self.scratch_inverse);
        let inverse_scale = 1.0 / self.fft_size as f64;

        let last_lag = self.max_lag.min(max_period.ceil() as usize + 1);
        let mut running_sum = 0.0f64;
        self.difference[0] = 0.0;
        self.cmnd[0] = 1.0;

        for tau in 1..=last_lag {
            let lag_energy = self.energy_prefix[tau + w] - self.energy_prefix[tau];
            let d = (window_energy + lag_energy - 2.0 * self.time_b[tau] as f64 * inverse_scale).max(0.0);
            self.difference[tau] = d;
            running_sum += d;
            self.cmnd[tau] = if running_sum > 0.0 { (d * tau as f64 / running_sum) as f32 } else { 1.0 };
        }

        let tau_min = (min_period.floor() as i64).max(2);
        let tau_max = (last_lag as i64 - 1).min(max_period.ceil() as i64);

        if tau_max <= tau_min {
            return result;
        }

        let cmnd = &self.cmnd;
        let at = |tau: i64| cmnd[tau as usize];

        // The first dip under the threshold wins (that keeps YIN off sub-harmonics), at its bottom.
        let mut best = -1i64;
        let mut tau = tau_min;

        while tau <= tau_max {
            if at(tau) < threshold {
                while tau < tau_max && at(tau + 1) < at(tau) {
                    tau += 1;
                }

                best = tau;
                break;
            }

            tau += 1;
        }

        if best < 0 {
            best = tau_min;

            for tau in tau_min + 1..=tau_max {
                if at(tau) < at(best) {
                    best = tau;
                }
            }
        }

        // Breath, room sound or other sources often push the pick to 2x-4x the period; if a whole
        // fraction of the pick still has a clear dip, the shortest such period is the voice.
        let dip_near = |period: f32, best: i64| -> i64 {
            let from = ((0.94 * period).floor() as i64).max(tau_min);
            let to = ((1.06 * period).ceil() as i64).min(tau_max);
            let mut dip = -1i64;

            for tau in from..=to {
                if dip < 0 || at(tau) < at(dip) {
                    dip = tau;
                }
            }

            if dip < 0 {
                return -1;
            }

            let tracked = previous_period > 0.0 && (dip as f32 - previous_period).abs() < 0.06 * previous_period;
            let limit = at(best) + if tracked { 0.2 } else { 0.2f32.min(at(best) + 0.05) };
            let clear = dip > tau_min && dip < tau_max && at(dip) < limit && at(dip) <= at(dip - 1) && at(dip) <= at(dip + 1);
            if clear { dip } else { -1 }
        };

        let picked = best;

        for k in (2..=4).rev() {
            let dip = dip_near(picked as f32 / k as f32, picked);

            if dip > 0 {
                best = dip;
                break;
            }
        }

        // Parabolic interpolation on the raw difference function.
        let difference = &self.difference;
        let refine = |tau: i64| -> f32 {
            let (a, b, c) = (difference[tau as usize - 1], difference[tau as usize], difference[tau as usize + 1]);
            let curvature = a - 2.0 * b + c;
            tau as f32 + if curvature > 0.0 { (0.5 * (a - c) / curvature).clamp(-0.5, 0.5) as f32 } else { 0.0 }
        };

        result.period = refine(best);
        result.aperiodicity = at(best);

        if previous_period > 0.0 {
            let from = ((0.94 * previous_period).floor() as i64).max(tau_min + 1);
            let to = ((1.06 * previous_period).ceil() as i64).min(tau_max - 1);
            let mut dip = -1i64;

            for tau in from..=to {
                if at(tau) <= at(tau - 1) && at(tau) <= at(tau + 1) && (dip < 0 || at(tau) < at(dip)) {
                    dip = tau;
                }
            }

            if dip > 0 {
                result.tracked_period = refine(dip);
                result.tracked_aperiodicity = at(dip);
            }
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_period_of_a_voice_like_tone() {
        let rate = 48_000.0;
        let max_period = (rate / 65.0f64).ceil() as usize;
        let mut detector = PitchDetector::new(max_period, max_period + 2);
        let freq = 220.0;
        let frame: Vec<f32> = (0..detector.frame_size())
            .map(|i| {
                let t = std::f64::consts::TAU * freq * i as f64 / rate;
                (0.5 * t.sin() + 0.3 * (2.0 * t).sin() + 0.2 * (3.0 * t).sin()) as f32
            })
            .collect();
        let estimate = detector.analyse(&frame, 30.0, 700.0, 0.15, 0, 0.0);
        assert!((estimate.period - (rate / freq) as f32).abs() < 0.05, "{estimate:?}");
        assert!(estimate.aperiodicity < 0.01);
    }
}
