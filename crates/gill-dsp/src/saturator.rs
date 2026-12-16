//! Gill-Saturator: drive into a tape, tube or hard-clip curve, run at four times the sample rate so
//! the new harmonics don't fold back down as aliasing, then a tone tilt and a dry/wet mix.

use crate::Effect;
use crate::biquad::{Biquad, Coefficients, Shape};
use crate::params::{ParamInfo, Unit};
use crate::util::{Smoothed, db_to_gain};

pub static PARAMS: [ParamInfo; 5] = [
    ParamInfo::new("drive", "Drive", 0.0, 36.0, 6.0, Unit::Db),
    ParamInfo::choice("type", "Type", &["Tape", "Tube", "Hard"], 0),
    ParamInfo::new("tone", "Tone", -12.0, 12.0, 0.0, Unit::Db),
    ParamInfo::new("output", "Output", -24.0, 12.0, 0.0, Unit::Db),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
];

pub mod p {
    pub const DRIVE: usize = 0;
    pub const TYPE: usize = 1;
    pub const TONE: usize = 2;
    pub const OUTPUT: usize = 3;
    pub const MIX: usize = 4;
}

const FACTOR: usize = 4;
/// Taps of the oversampling filter. With 8k+1 taps at four times the rate, going up and coming
/// back down delays the sound by a whole number of samples (here 48), so the dry signal can be
/// delayed to match exactly.
const TAPS: usize = 193;
pub const LATENCY: usize = (TAPS - 1) / FACTOR;
/// High-rate history: the filter's length plus the rest of the newest group of four.
const HIGH_LENGTH: usize = TAPS + FACTOR - 1;
/// Where the tilt's two shelves meet.
const TILT_PIVOT: f64 = 1000.0;
/// The tube curve's offset: it makes the curve lopsided, which adds even harmonics.
const TUBE_BIAS: f32 = 0.35;

/// A low-pass for the oversampled rate: windowed sinc (Kaiser, about 90 dB down), cut just under
/// the original rate's Nyquist frequency.
fn design_filter() -> Vec<f32> {
    let cutoff = 0.118; // of the oversampled rate (0.125 is the original Nyquist)
    let beta = 8.6;
    let middle = (TAPS - 1) as f64 / 2.0;
    let bessel = |x: f64| {
        let (mut sum, mut term) = (1.0, 1.0);

        for k in 1..50 {
            term *= (x / (2.0 * k as f64)).powi(2);
            sum += term;
        }

        sum
    };
    let taps: Vec<f64> = (0..TAPS)
        .map(|i| {
            let n = i as f64 - middle;
            let sinc = if n == 0.0 { 2.0 * cutoff } else { (std::f64::consts::TAU * cutoff * n).sin() / (std::f64::consts::PI * n) };
            let window = bessel(beta * (1.0 - (n / middle).powi(2)).max(0.0).sqrt()) / bessel(beta);
            sinc * window
        })
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter().map(|t| (t / sum) as f32).collect()
}

/// Up and down by four with the same linear-phase filter.
struct Oversampler {
    /// The filter split into its four phases, for going up without multiplying by inserted zeros.
    phases: [Vec<f32>; FACTOR],
    filter: Vec<f32>,
    input: Vec<f32>,
    input_position: usize,
    high: Vec<f32>,
    high_position: usize,
}

impl Oversampler {
    fn new(filter: &[f32]) -> Self {
        let phases = std::array::from_fn(|k| filter.iter().skip(k).step_by(FACTOR).map(|t| t * FACTOR as f32).collect());
        let input_length = TAPS.div_ceil(FACTOR);
        Self {
            phases,
            filter: filter.to_vec(),
            input: vec![0.0; input_length * 2],
            input_position: 0,
            high: vec![0.0; HIGH_LENGTH * 2],
            high_position: 0,
        }
    }

    fn reset(&mut self) {
        self.input.fill(0.0);
        self.high.fill(0.0);
    }

    /// One input sample becomes four at the high rate.
    fn up(&mut self, x: f32, out: &mut [f32; FACTOR]) {
        // A doubled ring: the newest sample is written twice so a window is always contiguous.
        let length = self.input.len() / 2;
        self.input_position = (self.input_position + length - 1) % length;
        self.input[self.input_position] = x;
        self.input[self.input_position + length] = x;
        let history = &self.input[self.input_position..self.input_position + length];

        for (k, phase) in self.phases.iter().enumerate() {
            out[k] = phase.iter().zip(history).map(|(h, x)| h * x).sum();
        }
    }

    /// Four high-rate samples become one: filter, and keep the first of each four (the one that
    /// lines up with the original sample), so the delay is exactly `LATENCY`.
    fn down(&mut self, samples: &[f32; FACTOR]) -> f32 {
        let length = HIGH_LENGTH;

        for &s in samples {
            self.high_position = (self.high_position + length - 1) % length;
            self.high[self.high_position] = s;
            self.high[self.high_position + length] = s;
        }

        // The newest three are the rest of this group: start the filter at the group's first.
        let start = self.high_position + FACTOR - 1;
        let history = &self.high[start..start + TAPS];
        self.filter.iter().zip(history).map(|(h, x)| h * x).sum()
    }
}

pub struct Saturator {
    values: [f32; 5],
    sample_rate: f64,
    oversamplers: [Oversampler; 2],
    drive: Smoothed,
    output: Smoothed,
    mix: Smoothed,
    low_tilt: Biquad,
    high_tilt: Biquad,
    /// Takes away the DC the lopsided tube curve leaves.
    dc_blocker: Biquad,
    dry: [Vec<f32>; 2],
    dry_position: usize,
}

impl Default for Saturator {
    fn default() -> Self {
        Self::new()
    }
}

impl Saturator {
    pub fn new() -> Self {
        let filter = design_filter();
        let mut s = Self {
            values: PARAMS.map(|p| p.default),
            sample_rate: 48_000.0,
            oversamplers: [Oversampler::new(&filter), Oversampler::new(&filter)],
            drive: Smoothed::new(1.0),
            output: Smoothed::new(1.0),
            mix: Smoothed::new(1.0),
            low_tilt: Biquad::default(),
            high_tilt: Biquad::default(),
            dc_blocker: Biquad::default(),
            dry: [vec![0.0; LATENCY], vec![0.0; LATENCY]],
            dry_position: 0,
        };
        s.prepare(48_000.0, 512);
        s
    }

    fn update(&mut self) {
        let drive = db_to_gain(self.values[p::DRIVE]);
        self.drive.set(drive);
        // Keeps the loudness roughly level as the drive goes up, so the knob changes the colour
        // more than the volume; Output trims the rest.
        self.output.set(db_to_gain(self.values[p::OUTPUT]) / drive.sqrt());
        self.mix.set(self.values[p::MIX] / 100.0);
        let tone = self.values[p::TONE] as f64;
        self.low_tilt.coefficients = Coefficients::design(Shape::LowShelf, self.sample_rate, TILT_PIVOT, 0.5, -tone / 2.0);
        self.high_tilt.coefficients = Coefficients::design(Shape::HighShelf, self.sample_rate, TILT_PIVOT, 0.5, tone / 2.0);
    }

    /// The curve each type bends the signal through (input and output in full-scale units).
    #[inline]
    pub fn shape(kind: usize, x: f32) -> f32 {
        match kind {
            0 => x.tanh(),
            1 => (x + TUBE_BIAS).tanh() - TUBE_BIAS.tanh(),
            _ => x.clamp(-1.0, 1.0),
        }
    }
}

impl Effect for Saturator {
    fn params(&self) -> &'static [ParamInfo] {
        &PARAMS
    }

    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.drive.prepare(sample_rate, 20.0);
        self.output.prepare(sample_rate, 20.0);
        self.mix.prepare(sample_rate, 20.0);
        self.dc_blocker.coefficients = Coefficients::design(Shape::HighPass, sample_rate, 8.0, std::f64::consts::FRAC_1_SQRT_2, 0.0);
        self.update();
        self.drive.snap();
        self.output.snap();
        self.mix.snap();
        self.reset();
    }

    fn reset(&mut self) {
        for o in &mut self.oversamplers {
            o.reset();
        }

        self.low_tilt.reset();
        self.high_tilt.reset();
        self.dc_blocker.reset();
        self.dry[0].fill(0.0);
        self.dry[1].fill(0.0);
        self.dry_position = 0;
    }

    fn set_param(&mut self, index: usize, value: f32) {
        if let Some(info) = PARAMS.get(index) {
            self.values[index] = value.clamp(info.min, info.max);
            self.update();
        }
    }

    fn param(&self, index: usize) -> f32 {
        self.values.get(index).copied().unwrap_or(0.0)
    }

    fn latency(&self) -> usize {
        LATENCY
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let kind = self.values[p::TYPE].round() as usize;
        let mut high = [0.0f32; FACTOR];

        for i in 0..left.len() {
            let drive = self.drive.tick();
            let output = self.output.tick();
            let mix = self.mix.tick();

            for (channel, sample) in [&mut left[i], &mut right[i]].into_iter().enumerate() {
                let x = *sample;
                let oversampler = &mut self.oversamplers[channel];
                oversampler.up(x * drive, &mut high);

                for h in &mut high {
                    *h = Self::shape(kind, *h);
                }

                let mut wet = oversampler.down(&high);

                // Only the lopsided tube curve leaves DC to take away; the others stay phase-exact.
                if kind == 1 {
                    wet = self.dc_blocker.process(channel, wet);
                }

                wet = self.low_tilt.process(channel, wet);
                wet = self.high_tilt.process(channel, wet);

                // The dry signal waits as long as the oversampling takes.
                let dry = std::mem::replace(&mut self.dry[channel][self.dry_position], x);
                *sample = dry + mix * (wet * output - dry);
            }

            self.dry_position = (self.dry_position + 1) % LATENCY;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    const SR: f64 = 48_000.0;

    fn saturate(settings: &[(usize, f32)], input: &[f32]) -> Vec<f32> {
        let mut s = Saturator::new();

        for &(i, v) in settings {
            s.set_param(i, v);
        }

        s.prepare(SR, 512);
        let (mut l, mut r) = (input.to_vec(), input.to_vec());
        run(&mut s, &mut l, &mut r, 256);
        l
    }

    /// Level of the `n`th harmonic of `freq` relative to the fundamental, in dB.
    fn harmonic_db(signal: &[f32], freq: f64, n: f64) -> f32 {
        let tail = &signal[signal.len() / 2..];
        db(amplitude_at(tail, freq * n, SR) / amplitude_at(tail, freq, SR))
    }

    #[test]
    fn tape_adds_odd_harmonics_tube_adds_even() {
        let input = sine(1000.0, 0.5, SR, 48_000);
        let tape = saturate(&[(p::DRIVE, 12.0), (p::TYPE, 0.0)], &input);
        let tube = saturate(&[(p::DRIVE, 12.0), (p::TYPE, 1.0)], &input);
        assert!(harmonic_db(&tape, 1000.0, 3.0) > -30.0, "tape: 3rd harmonic {:.1} dB", harmonic_db(&tape, 1000.0, 3.0));
        assert!(harmonic_db(&tape, 1000.0, 2.0) < -80.0, "tape is symmetric: 2nd harmonic {:.1} dB", harmonic_db(&tape, 1000.0, 2.0));
        assert!(harmonic_db(&tube, 1000.0, 2.0) > -30.0, "tube: 2nd harmonic {:.1} dB", harmonic_db(&tube, 1000.0, 2.0));
    }

    #[test]
    fn oversampling_keeps_aliasing_down() {
        // A 15 kHz sine through the tape curve: its 3rd harmonic (45 kHz) folds back to 3 kHz when the
        // curve runs at the plain sample rate. Oversampled, that alias all but disappears.
        let input = sine(15_000.0, 0.5, SR, 48_000);
        let out = saturate(&[(p::DRIVE, 12.0), (p::TYPE, 0.0)], &input);
        let tail = &out[24_000..];
        let alias = db(amplitude_at(tail, 3000.0, SR) / amplitude_at(tail, 15_000.0, SR));

        let naive: Vec<f32> = input.iter().map(|x| (x * db_to_gain(12.0)).tanh()).collect();
        let naive_alias = db(amplitude_at(&naive[24_000..], 3000.0, SR) / amplitude_at(&naive[24_000..], 15_000.0, SR));

        assert!(alias < -75.0, "the 3 kHz alias is {alias:.1} dB under the tone");
        assert!(alias < naive_alias - 30.0, "oversampled {alias:.1} dB vs {naive_alias:.1} dB without");
    }

    #[test]
    fn dry_mix_is_the_input_delayed() {
        let input = sine(500.0, 0.5, SR, 4800);
        let out = saturate(&[(p::MIX, 0.0), (p::DRIVE, 30.0)], &input);
        assert_eq!(&out[LATENCY..], &input[..input.len() - LATENCY]);
        assert_eq!(LATENCY, 48);
    }

    #[test]
    fn wet_lines_up_with_dry() {
        // At low drive the curve is nearly straight: the wet signal should match the delayed input.
        let input = sine(500.0, 0.01, SR, 9600);
        let out = saturate(&[(p::DRIVE, 0.0)], &input);
        let worst = out[4800..].iter().zip(&input[4800 - LATENCY..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(worst < 0.01 * 0.01, "wet differs from the delayed dry by {worst}");
    }

    #[test]
    fn block_size_independent() {
        let input = sine(3000.0, 0.7, SR, 10_000);
        check_block_size_independence(
            || {
                let mut s = Box::new(Saturator::new());
                s.set_param(p::DRIVE, 18.0);
                s.set_param(p::TONE, 4.0);
                s.set_param(p::MIX, 70.0);
                s
            },
            &input,
        );
    }
}
