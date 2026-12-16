//! Gill-Compressor: a stereo-linked feed-forward compressor with a soft knee.
//!
//! The gain computer and the "smooth decoupled" level detector follow Giannoulis, Massberg and
//! Reiss, "Digital Dynamic Range Compressor Design: A Tutorial and Analysis" (JAES, 2012).

use crate::Effect;
use crate::params::{ParamInfo, Unit};
use crate::util::{Smoothed, db_to_gain, gain_to_db, one_pole_coefficient};

pub static PARAMS: [ParamInfo; 8] = [
    ParamInfo::new("threshold", "Threshold", -60.0, 0.0, -18.0, Unit::Db),
    ParamInfo::new("ratio", "Ratio", 1.0, 20.0, 4.0, Unit::Ratio),
    ParamInfo::new("knee", "Knee", 0.0, 24.0, 6.0, Unit::Db),
    ParamInfo::new("attack", "Attack", 0.1, 100.0, 10.0, Unit::Ms).log(),
    ParamInfo::new("release", "Release", 10.0, 2000.0, 120.0, Unit::Ms).log(),
    ParamInfo::new("makeup", "Makeup", -12.0, 24.0, 0.0, Unit::Db),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    ParamInfo::choice("detector", "Detector", &["Peak", "RMS"], 0),
];

pub mod p {
    pub const THRESHOLD: usize = 0;
    pub const RATIO: usize = 1;
    pub const KNEE: usize = 2;
    pub const ATTACK: usize = 3;
    pub const RELEASE: usize = 4;
    pub const MAKEUP: usize = 5;
    pub const MIX: usize = 6;
    pub const DETECTOR: usize = 7;
}

/// Readouts: [`Effect::meter`] index.
pub mod meter {
    /// Gain reduction right now, in dB (positive: how much is taken off).
    pub const GAIN_REDUCTION: usize = 0;
    /// Highest input and output peak since the last block, in dBFS.
    pub const INPUT: usize = 1;
    pub const OUTPUT: usize = 2;
}

/// A ratio at the top of the range means infinity (a limiter-like flat line above the threshold).
const INFINITE_RATIO: f32 = 20.0;
const RMS_WINDOW_MS: f64 = 10.0;

/// The output level (dB) for an input level (dB): the compressor's static curve.
pub fn static_curve(input_db: f32, threshold: f32, ratio: f32, knee: f32) -> f32 {
    let slope = if ratio >= INFINITE_RATIO { 0.0 } else { 1.0 / ratio.max(1.0) };
    let over = input_db - threshold;

    if 2.0 * over < -knee {
        input_db
    } else if knee > 0.0 && 2.0 * over.abs() <= knee {
        input_db + (slope - 1.0) * (over + knee / 2.0).powi(2) / (2.0 * knee)
    } else {
        threshold + over * slope
    }
}

pub struct Compressor {
    values: [f32; 8],
    sample_rate: f64,
    attack: f32,
    release: f32,
    rms_coefficient: f32,
    rms_state: f32,
    /// Detector states (dB of gain reduction).
    release_state: f32,
    envelope: f32,
    makeup: Smoothed,
    mix: Smoothed,
    meters: [f32; 3],
}

impl Default for Compressor {
    fn default() -> Self {
        Self::new()
    }
}

impl Compressor {
    pub fn new() -> Self {
        let mut c = Self {
            values: PARAMS.map(|p| p.default),
            sample_rate: 48_000.0,
            attack: 0.0,
            release: 0.0,
            rms_coefficient: 0.0,
            rms_state: 0.0,
            release_state: 0.0,
            envelope: 0.0,
            makeup: Smoothed::new(1.0),
            mix: Smoothed::new(1.0),
            meters: [0.0, -120.0, -120.0],
        };
        c.update_times();
        c
    }

    fn update_times(&mut self) {
        self.attack = one_pole_coefficient(self.values[p::ATTACK] as f64, self.sample_rate);
        self.release = one_pole_coefficient(self.values[p::RELEASE] as f64, self.sample_rate);
        self.rms_coefficient = one_pole_coefficient(RMS_WINDOW_MS, self.sample_rate);
        self.makeup.set(db_to_gain(self.values[p::MAKEUP]));
        self.mix.set(self.values[p::MIX] / 100.0);
    }
}

impl Effect for Compressor {
    fn params(&self) -> &'static [ParamInfo] {
        &PARAMS
    }

    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.makeup.prepare(sample_rate, 20.0);
        self.mix.prepare(sample_rate, 20.0);
        self.update_times();
        self.makeup.snap();
        self.mix.snap();
        self.reset();
    }

    fn reset(&mut self) {
        self.rms_state = 0.0;
        self.release_state = 0.0;
        self.envelope = 0.0;
        self.meters = [0.0, -120.0, -120.0];
    }

    fn set_param(&mut self, index: usize, value: f32) {
        if let Some(info) = PARAMS.get(index) {
            self.values[index] = value.clamp(info.min, info.max);
            self.update_times();
        }
    }

    fn param(&self, index: usize) -> f32 {
        self.values.get(index).copied().unwrap_or(0.0)
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let threshold = self.values[p::THRESHOLD];
        let ratio = self.values[p::RATIO];
        let knee = self.values[p::KNEE];
        let rms = self.values[p::DETECTOR] >= 0.5;
        let (mut input_peak, mut output_peak) = (0.0f32, 0.0f32);

        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let level = l.abs().max(r.abs());
            input_peak = input_peak.max(level);

            let level_db = if rms {
                self.rms_state = self.rms_coefficient * self.rms_state + (1.0 - self.rms_coefficient) * level * level;
                // The RMS of a sine is 3 dB under its peak: put that back so a threshold means the same in both modes.
                gain_to_db(self.rms_state.sqrt() * std::f32::consts::SQRT_2)
            } else {
                gain_to_db(level)
            };

            // Gain computer, then the smooth decoupled detector on the gain reduction.
            let reduction = level_db - static_curve(level_db, threshold, ratio, knee);
            self.release_state = reduction.max(self.release * self.release_state + (1.0 - self.release) * reduction);
            self.envelope = self.attack * self.envelope + (1.0 - self.attack) * self.release_state;

            let gain = db_to_gain(-self.envelope) * self.makeup.tick();
            let mix = self.mix.tick();
            let wet = 1.0 - mix + mix * gain;
            *l *= wet;
            *r *= wet;
            output_peak = output_peak.max(l.abs()).max(r.abs());
        }

        self.meters = [self.envelope, gain_to_db(input_peak), gain_to_db(output_peak)];
    }

    fn meter(&self, index: usize) -> f32 {
        self.meters.get(index).copied().unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    const SR: f64 = 48_000.0;

    fn compressor(settings: &[(usize, f32)]) -> Compressor {
        let mut c = Compressor::new();
        c.prepare(SR, 512);

        for &(i, v) in settings {
            c.set_param(i, v);
        }

        c.makeup.snap();
        c.mix.snap();
        c
    }

    fn settled_peak_db(c: &mut Compressor, amplitude: f32) -> f32 {
        let input = sine(1000.0, amplitude, SR, 96_000);
        let (mut l, mut r) = (input.clone(), input);
        run(c, &mut l, &mut r, 512);
        db(peak(&l[72_000..]))
    }

    #[test]
    fn static_curve_is_continuous_and_right() {
        assert_eq!(static_curve(-30.0, -20.0, 4.0, 0.0), -30.0);
        assert_eq!(static_curve(-8.0, -20.0, 4.0, 0.0), -17.0);
        assert_eq!(static_curve(0.0, -20.0, 20.0, 0.0), -20.0, "the top of the ratio range is infinity");

        // The soft knee joins both lines with no jump.
        for knee in [0.0, 6.0, 12.0] {
            let mut last = static_curve(-60.0, -20.0, 4.0, knee);

            for i in 1..=600 {
                let x = -60.0 + i as f32 * 0.1;
                let y = static_curve(x, -20.0, 4.0, knee);
                assert!((y - last).abs() <= 0.1001, "knee {knee}: jump at {x} dB");
                last = y;
            }
        }
    }

    #[test]
    fn compresses_by_the_ratio() {
        // -6 dBFS into threshold -18, 4:1, hard knee: 12 dB over becomes 3 dB over, so -15 dBFS.
        let mut c = compressor(&[(p::KNEE, 0.0)]);
        let out = settled_peak_db(&mut c, 0.5);
        assert!((out + 15.0).abs() < 0.3, "output peak {out:.2} dBFS");
        assert!((c.meter(meter::GAIN_REDUCTION) - 9.0).abs() < 0.3);

        let mut limiter = compressor(&[(p::KNEE, 0.0), (p::RATIO, 20.0)]);
        let out = settled_peak_db(&mut limiter, 0.5);
        assert!((out + 18.0).abs() < 0.3, "infinite ratio holds the threshold: {out:.2} dBFS");
    }

    #[test]
    fn quiet_signals_pass_and_makeup_applies() {
        let mut c = compressor(&[(p::MAKEUP, 6.0)]);
        let out = settled_peak_db(&mut c, 0.01); // -40 dBFS, far below the knee
        assert!((out - (-40.0 + 6.0)).abs() < 0.05, "{out:.2}");
        assert!(c.meter(meter::GAIN_REDUCTION) < 0.01);
    }

    #[test]
    fn rms_detector_matches_peak_on_a_sine() {
        let mut peak_mode = compressor(&[(p::KNEE, 0.0)]);
        let mut rms_mode = compressor(&[(p::KNEE, 0.0), (p::DETECTOR, 1.0)]);
        let a = settled_peak_db(&mut peak_mode, 0.5);
        let b = settled_peak_db(&mut rms_mode, 0.5);
        assert!((a - b).abs() < 0.5, "peak {a:.2} vs RMS {b:.2}");
    }

    #[test]
    fn attack_takes_its_time() {
        // A loud step after silence: gain reduction reaches 63 % of its final value after about `attack`.
        let mut c = compressor(&[(p::KNEE, 0.0), (p::ATTACK, 20.0), (p::RELEASE, 2000.0)]);
        let input = vec![0.5f32; 48_000];
        let (mut l, mut r) = (input.clone(), input);
        let mut reductions = Vec::new();

        for (lb, rb) in l.chunks_mut(48).zip(r.chunks_mut(48)) {
            c.process(lb, rb);
            reductions.push(c.meter(meter::GAIN_REDUCTION));
        }

        let target = 9.0 * 0.632;
        let reached = reductions.iter().position(|&g| g >= target).unwrap() as f64 * 1.0; // 48 frames = 1 ms
        assert!((reached - 20.0).abs() <= 2.0, "63 % after {reached} ms, attack is 20 ms");
    }

    #[test]
    fn mix_blends_in_the_dry_signal() {
        let mut c = compressor(&[(p::KNEE, 0.0), (p::MIX, 0.0)]);
        let out = settled_peak_db(&mut c, 0.5);
        assert!((out - db(0.5)).abs() < 1e-3, "0 % mix is the dry signal");
    }

    #[test]
    fn block_size_independent() {
        let input = sine(150.0, 0.8, SR, 20_000);
        check_block_size_independence(
            || {
                let mut c = Box::new(Compressor::new());
                c.set_param(p::THRESHOLD, -30.0);
                c.set_param(p::DETECTOR, 1.0);
                c
            },
            &input,
        );
    }
}
