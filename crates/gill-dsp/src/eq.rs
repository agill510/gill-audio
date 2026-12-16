//! Gill-EQ: a seven-band parametric equaliser. Low cut, low shelf, three bells, high shelf, high cut.

use crate::Effect;
use crate::biquad::{Biquad, Coefficients, Shape, butterworth_q};
use crate::params::{ParamInfo, Unit};
use crate::util::{Smoothed, db_to_gain};

const SLOPES: &[&str] = &["12 dB/oct", "24 dB/oct", "48 dB/oct"];
/// Coefficients are recomputed this often (in frames) while a setting glides.
const UPDATE_INTERVAL: u32 = 16;
const GLIDE_MS: f64 = 20.0;
const MAX_CUT_SECTIONS: usize = 4;

pub static PARAMS: [ParamInfo; 27] = [
    ParamInfo::toggle("lowcut_on", "Low Cut", false),
    ParamInfo::new("lowcut_freq", "Low Cut Freq", 20.0, 2000.0, 80.0, Unit::Hz).log(),
    ParamInfo::choice("lowcut_slope", "Low Cut Slope", SLOPES, 1),
    ParamInfo::toggle("low_on", "Low Shelf", true),
    ParamInfo::new("low_freq", "Low Shelf Freq", 20.0, 1000.0, 100.0, Unit::Hz).log(),
    ParamInfo::new("low_gain", "Low Shelf Gain", -18.0, 18.0, 0.0, Unit::Db),
    ParamInfo::new("low_q", "Low Shelf Q", 0.3, 4.0, 0.71, Unit::None).log(),
    ParamInfo::toggle("bell1_on", "Bell 1", true),
    ParamInfo::new("bell1_freq", "Bell 1 Freq", 20.0, 20_000.0, 400.0, Unit::Hz).log(),
    ParamInfo::new("bell1_gain", "Bell 1 Gain", -18.0, 18.0, 0.0, Unit::Db),
    ParamInfo::new("bell1_q", "Bell 1 Q", 0.1, 18.0, 1.0, Unit::None).log(),
    ParamInfo::toggle("bell2_on", "Bell 2", true),
    ParamInfo::new("bell2_freq", "Bell 2 Freq", 20.0, 20_000.0, 1200.0, Unit::Hz).log(),
    ParamInfo::new("bell2_gain", "Bell 2 Gain", -18.0, 18.0, 0.0, Unit::Db),
    ParamInfo::new("bell2_q", "Bell 2 Q", 0.1, 18.0, 1.0, Unit::None).log(),
    ParamInfo::toggle("bell3_on", "Bell 3", true),
    ParamInfo::new("bell3_freq", "Bell 3 Freq", 20.0, 20_000.0, 3500.0, Unit::Hz).log(),
    ParamInfo::new("bell3_gain", "Bell 3 Gain", -18.0, 18.0, 0.0, Unit::Db),
    ParamInfo::new("bell3_q", "Bell 3 Q", 0.1, 18.0, 1.0, Unit::None).log(),
    ParamInfo::toggle("high_on", "High Shelf", true),
    ParamInfo::new("high_freq", "High Shelf Freq", 1000.0, 20_000.0, 8000.0, Unit::Hz).log(),
    ParamInfo::new("high_gain", "High Shelf Gain", -18.0, 18.0, 0.0, Unit::Db),
    ParamInfo::new("high_q", "High Shelf Q", 0.3, 4.0, 0.71, Unit::None).log(),
    ParamInfo::toggle("highcut_on", "High Cut", false),
    ParamInfo::new("highcut_freq", "High Cut Freq", 1000.0, 22_000.0, 16_000.0, Unit::Hz).log(),
    ParamInfo::choice("highcut_slope", "High Cut Slope", SLOPES, 1),
    ParamInfo::new("output", "Output", -18.0, 18.0, 0.0, Unit::Db),
];

/// Parameter indices.
pub mod p {
    pub const LOWCUT_ON: usize = 0;
    pub const LOWCUT_FREQ: usize = 1;
    pub const LOWCUT_SLOPE: usize = 2;
    /// First parameter of the five gain bands (on, freq, gain, q each).
    pub const LOW_SHELF: usize = 3;
    pub const BELL1: usize = 7;
    pub const BELL2: usize = 11;
    pub const BELL3: usize = 15;
    pub const HIGH_SHELF: usize = 19;
    pub const HIGHCUT_ON: usize = 23;
    pub const HIGHCUT_FREQ: usize = 24;
    pub const HIGHCUT_SLOPE: usize = 25;
    pub const OUTPUT: usize = 26;
}

/// A shelf or bell: its settings glide, and when switched off its gain glides to 0 dB.
struct GainBand {
    shape: Shape,
    first_param: usize,
    log_freq: Smoothed,
    gain_db: Smoothed,
    log_q: Smoothed,
    filter: Biquad,
}

/// A low or high cut: up to four sections. When switched off its corner glides out of the way
/// (to 5 Hz, or near Nyquist) and the filter is bypassed once there.
struct Cut {
    shape: Shape,
    log_freq: Smoothed,
    sections: [Biquad; MAX_CUT_SECTIONS],
    count: usize,
    active: bool,
}

pub struct Eq {
    values: [f32; 27],
    sample_rate: f64,
    bands: [GainBand; 5],
    low_cut: Cut,
    high_cut: Cut,
    output: Smoothed,
    /// Frames until coefficients are next recomputed (counted across blocks).
    until_update: u32,
}

impl Default for Eq {
    fn default() -> Self {
        Self::new()
    }
}

impl Eq {
    pub fn new() -> Self {
        let band = |shape, first_param| GainBand {
            shape,
            first_param,
            log_freq: Smoothed::new(0.0),
            gain_db: Smoothed::new(0.0),
            log_q: Smoothed::new(0.0),
            filter: Biquad::default(),
        };
        let cut =
            |shape| Cut { shape, log_freq: Smoothed::new(0.0), sections: [Biquad::default(); MAX_CUT_SECTIONS], count: 2, active: false };
        let mut eq = Self {
            values: PARAMS.map(|p| p.default),
            sample_rate: 48_000.0,
            bands: [
                band(Shape::LowShelf, p::LOW_SHELF),
                band(Shape::Peak, p::BELL1),
                band(Shape::Peak, p::BELL2),
                band(Shape::Peak, p::BELL3),
                band(Shape::HighShelf, p::HIGH_SHELF),
            ],
            low_cut: cut(Shape::HighPass),
            high_cut: cut(Shape::LowPass),
            output: Smoothed::new(1.0),
            until_update: 0,
        };
        eq.retarget();
        eq.snap();
        eq
    }

    fn off_frequency(&self, shape: Shape) -> f32 {
        if shape == Shape::HighPass { 5.0 } else { (self.sample_rate * 0.49) as f32 }
    }

    /// Points every glide at the current settings.
    fn retarget(&mut self) {
        let v = self.values;

        for band in &mut self.bands {
            let on = v[band.first_param] >= 0.5;
            band.log_freq.set(v[band.first_param + 1].ln());
            band.gain_db.set(if on { v[band.first_param + 2] } else { 0.0 });
            band.log_q.set(v[band.first_param + 3].ln());
        }

        let low_off = self.off_frequency(Shape::HighPass);
        let high_off = self.off_frequency(Shape::LowPass);
        let slope = |i: f32| [1, 2, 4][(i.round() as usize).min(2)];

        self.low_cut.log_freq.set(if v[p::LOWCUT_ON] >= 0.5 { v[p::LOWCUT_FREQ] } else { low_off }.ln());
        self.high_cut.log_freq.set(if v[p::HIGHCUT_ON] >= 0.5 { v[p::HIGHCUT_FREQ].min(high_off) } else { high_off }.ln());

        for (cut, on, count) in [
            (&mut self.low_cut, v[p::LOWCUT_ON] >= 0.5, slope(v[p::LOWCUT_SLOPE])),
            (&mut self.high_cut, v[p::HIGHCUT_ON] >= 0.5, slope(v[p::HIGHCUT_SLOPE])),
        ] {
            if on && !cut.active {
                cut.active = true;
            }

            if count != cut.count {
                cut.count = count;

                for section in &mut cut.sections {
                    section.reset();
                }
            }
        }

        self.output.set(db_to_gain(v[p::OUTPUT]));
    }

    fn snap(&mut self) {
        for band in &mut self.bands {
            band.log_freq.snap();
            band.gain_db.snap();
            band.log_q.snap();
        }

        self.low_cut.log_freq.snap();
        self.high_cut.log_freq.snap();
        self.output.snap();
        self.low_cut.active = self.values[p::LOWCUT_ON] >= 0.5;
        self.high_cut.active = self.values[p::HIGHCUT_ON] >= 0.5;
        self.update_coefficients(0);
    }

    /// Moves the glides on by `frames` and redesigns the filters for where they are.
    fn update_coefficients(&mut self, frames: u32) {
        let sr = self.sample_rate;

        for band in &mut self.bands {
            let freq = band.log_freq.advance(frames).exp() as f64;
            let gain = band.gain_db.advance(frames) as f64;
            let q = band.log_q.advance(frames).exp() as f64;
            band.filter.coefficients = Coefficients::design(band.shape, sr, freq, q, gain);
        }

        for (cut, on) in [(&mut self.low_cut, self.values[p::LOWCUT_ON] >= 0.5), (&mut self.high_cut, self.values[p::HIGHCUT_ON] >= 0.5)] {
            let freq = cut.log_freq.advance(frames).exp() as f64;

            for (i, section) in cut.sections.iter_mut().take(cut.count).enumerate() {
                section.coefficients = Coefficients::design(cut.shape, sr, freq, butterworth_q(cut.count, i), 0.0);
            }

            // Switched off and glided all the way out: stop running it.
            if !on && !cut.log_freq.is_gliding() && cut.active {
                cut.active = false;

                for section in &mut cut.sections {
                    section.reset();
                }
            }
        }
    }

    fn gliding(&self) -> bool {
        self.bands.iter().any(|b| b.log_freq.is_gliding() || b.gain_db.is_gliding() || b.log_q.is_gliding())
            || self.low_cut.log_freq.is_gliding()
            || self.high_cut.log_freq.is_gliding()
            || (self.low_cut.active && self.values[p::LOWCUT_ON] < 0.5)
            || (self.high_cut.active && self.values[p::HIGHCUT_ON] < 0.5)
    }

    /// The EQ's gain at `freq` with the current settings (not the glide), in dB: the curve to draw.
    pub fn response_db(&self, freq: f64) -> f64 {
        let v = &self.values;
        let sr = self.sample_rate;
        let mut magnitude = 1.0;

        for band in &self.bands {
            if v[band.first_param] >= 0.5 {
                let c = Coefficients::design(
                    band.shape,
                    sr,
                    v[band.first_param + 1] as f64,
                    v[band.first_param + 3] as f64,
                    v[band.first_param + 2] as f64,
                );
                magnitude *= c.magnitude(freq, sr);
            }
        }

        for (on, f, slope, shape) in [
            (p::LOWCUT_ON, p::LOWCUT_FREQ, p::LOWCUT_SLOPE, Shape::HighPass),
            (p::HIGHCUT_ON, p::HIGHCUT_FREQ, p::HIGHCUT_SLOPE, Shape::LowPass),
        ] {
            if v[on] >= 0.5 {
                let count = [1, 2, 4][(v[slope].round() as usize).min(2)];

                for i in 0..count {
                    magnitude *= Coefficients::design(shape, sr, v[f] as f64, butterworth_q(count, i), 0.0).magnitude(freq, sr);
                }
            }
        }

        20.0 * magnitude.max(1e-12).log10() + v[p::OUTPUT] as f64
    }
}

impl Effect for Eq {
    fn params(&self) -> &'static [ParamInfo] {
        &PARAMS
    }

    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.sample_rate = sample_rate;

        for band in &mut self.bands {
            band.log_freq.prepare(sample_rate, GLIDE_MS);
            band.gain_db.prepare(sample_rate, GLIDE_MS);
            band.log_q.prepare(sample_rate, GLIDE_MS);
        }

        self.low_cut.log_freq.prepare(sample_rate, GLIDE_MS);
        self.high_cut.log_freq.prepare(sample_rate, GLIDE_MS);
        self.output.prepare(sample_rate, GLIDE_MS);
        self.retarget();
        self.snap();
        self.reset();
    }

    fn reset(&mut self) {
        for band in &mut self.bands {
            band.filter.reset();
        }

        for section in self.low_cut.sections.iter_mut().chain(self.high_cut.sections.iter_mut()) {
            section.reset();
        }

        self.until_update = 0;
    }

    fn set_param(&mut self, index: usize, value: f32) {
        if let Some(info) = PARAMS.get(index) {
            let value = value.clamp(info.min, info.max);

            if self.values[index] != value {
                self.values[index] = value;
                self.retarget();
            }
        }
    }

    fn param(&self, index: usize) -> f32 {
        self.values.get(index).copied().unwrap_or(0.0)
    }

    fn response_db(&self, freq: f64) -> Option<f64> {
        Some(Eq::response_db(self, freq))
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let gliding = self.gliding();

        for i in 0..left.len() {
            if gliding {
                if self.until_update == 0 {
                    self.update_coefficients(UPDATE_INTERVAL);
                    self.until_update = UPDATE_INTERVAL;
                }

                self.until_update -= 1;
            }

            let output = self.output.tick();
            let mut l = left[i];
            let mut r = right[i];

            if self.low_cut.active {
                for section in self.low_cut.sections.iter_mut().take(self.low_cut.count) {
                    l = section.process(0, l);
                    r = section.process(1, r);
                }
            }

            for band in &mut self.bands {
                // A band at 0 dB that isn't moving changes nothing: skip it.
                if band.gain_db.value() != 0.0 || band.gain_db.is_gliding() {
                    l = band.filter.process(0, l);
                    r = band.filter.process(1, r);
                }
            }

            if self.high_cut.active {
                for section in self.high_cut.sections.iter_mut().take(self.high_cut.count) {
                    l = section.process(0, l);
                    r = section.process(1, r);
                }
            }

            left[i] = l * output;
            right[i] = r * output;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    const SR: f64 = 48_000.0;

    /// Gain in dB the EQ applies to a steady sine at `freq` (measured after it settles).
    fn measured_gain_db(eq: &mut Eq, freq: f64) -> f32 {
        eq.reset();
        let input = sine(freq, 0.25, SR, 48_000);
        let (mut l, mut r) = (input.clone(), input.clone());
        run(eq, &mut l, &mut r, 512);
        db(amplitude_at(&l[24_000..], freq, SR) / 0.25)
    }

    fn eq_with(settings: &[(usize, f32)]) -> Eq {
        let mut eq = Eq::new();
        eq.prepare(SR, 512);

        for &(i, v) in settings {
            eq.set_param(i, v);
        }

        // Let the glides finish.
        let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
        run(&mut eq, &mut l, &mut r, 512);
        eq
    }

    #[test]
    fn flat_by_default_and_exactly_transparent() {
        let mut eq = Eq::new();
        eq.prepare(SR, 512);
        let input = sine(997.0, 0.5, SR, 4800);
        let (mut l, mut r) = (input.clone(), input.clone());
        run(&mut eq, &mut l, &mut r, 256);
        assert_eq!(l, input, "with every band at 0 dB the signal passes untouched");
    }

    #[test]
    fn bells_and_shelves_measure_what_they_show() {
        let mut eq = eq_with(&[(p::BELL2 + 2, 6.0), (p::BELL2 + 1, 1000.0), (p::LOW_SHELF + 2, -9.0), (p::HIGH_SHELF + 2, 4.0)]);

        for freq in [30.0, 250.0, 1000.0, 3000.0, 15_000.0] {
            let measured = measured_gain_db(&mut eq, freq);
            let shown = eq.response_db(freq) as f32;
            assert!((measured - shown).abs() < 0.05, "{freq} Hz: measured {measured:.2} dB, curve shows {shown:.2} dB");
        }

        assert!((eq.response_db(1000.0) - 6.0).abs() < 0.3);
        assert!((eq.response_db(30.0) + 9.0).abs() < 0.3);
    }

    #[test]
    fn cuts_are_butterworth_at_each_slope() {
        for (slope, octave_below) in [(0.0, -12.0), (1.0, -24.0), (2.0, -48.0)] {
            let mut eq = eq_with(&[(p::LOWCUT_ON, 1.0), (p::LOWCUT_FREQ, 200.0), (p::LOWCUT_SLOPE, slope)]);
            let at_corner = measured_gain_db(&mut eq, 200.0);
            assert!((at_corner + 3.01).abs() < 0.1, "slope {slope}: {at_corner:.2} dB at the corner");
            // Well below the corner it falls at the slope's rate.
            let fall = measured_gain_db(&mut eq, 25.0) - measured_gain_db(&mut eq, 50.0);
            assert!((fall - octave_below).abs() < 0.6, "slope {slope}: {fall:.1} dB per octave");
        }

        let mut eq = eq_with(&[(p::HIGHCUT_ON, 1.0), (p::HIGHCUT_FREQ, 5000.0)]);
        assert!((measured_gain_db(&mut eq, 5000.0) + 3.01).abs() < 0.1);
        assert!(measured_gain_db(&mut eq, 500.0).abs() < 0.05);
    }

    #[test]
    fn moving_a_band_does_not_click() {
        // Sweep a +12 dB bell across a sine: the output's sample-to-sample change stays small.
        let mut eq = Eq::new();
        eq.prepare(SR, 512);
        eq.set_param(p::BELL1 + 2, 12.0);
        let input = sine(440.0, 0.5, SR, 48_000);
        let (mut l, mut r) = (input.clone(), input.clone());

        for (block, (lb, rb)) in l.chunks_mut(256).zip(r.chunks_mut(256)).enumerate() {
            eq.set_param(p::BELL1 + 1, if block % 20 < 10 { 200.0 } else { 900.0 });
            eq.process(lb, rb);
        }

        let biggest_step = l.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        let sine_step = (std::f64::consts::TAU * 440.0 / SR) as f32 * 0.5 * 4.0; // 4x the input's: +12 dB
        assert!(biggest_step < sine_step * 1.2, "largest step {biggest_step}, a clean +12 dB sine moves at most {sine_step}");
    }

    #[test]
    fn switching_a_cut_off_glides_then_bypasses() {
        let mut eq = eq_with(&[(p::LOWCUT_ON, 1.0), (p::LOWCUT_FREQ, 500.0)]);
        assert!(eq.low_cut.active);
        eq.set_param(p::LOWCUT_ON, 0.0);
        let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
        run(&mut eq, &mut l, &mut r, 100);
        assert!(!eq.low_cut.active, "bypassed once glided out of the way");
        assert!(measured_gain_db(&mut eq, 100.0).abs() < 1e-3);
    }

    #[test]
    fn block_size_independent() {
        let input = sine(220.0, 0.4, SR, 20_000);
        check_block_size_independence(
            || {
                let mut eq = Box::new(Eq::new());
                eq.set_param(p::BELL1 + 2, 5.0);
                eq.set_param(p::LOWCUT_ON, 1.0);
                eq.set_param(p::HIGHCUT_ON, 1.0);
                eq.set_param(p::HIGHCUT_FREQ, 3000.0);
                eq
            },
            &input,
        );
    }
}
