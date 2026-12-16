//! Gill-PolyChorus: two to eight chorus voices, each a delay swept by its own LFO (spread in phase
//! and slightly in rate, so they never line up), placed across the stereo field.

use crate::Effect;
use crate::biquad::{Biquad, Coefficients, Shape};
use crate::params::{ParamInfo, Unit};
use crate::util::{DelayLine, Smoothed, flush};

const VOICES: &[&str] = &["2 voices", "3 voices", "4 voices", "5 voices", "6 voices", "7 voices", "8 voices"];
const MAX_VOICES: usize = 8;

pub static PARAMS: [ParamInfo; 8] = [
    ParamInfo::choice("voices", "Voices", VOICES, 2),
    ParamInfo::new("rate", "Rate", 0.05, 5.0, 0.6, Unit::Hz).log(),
    ParamInfo::new("depth", "Depth", 0.0, 10.0, 3.0, Unit::Ms),
    ParamInfo::new("delay", "Delay", 5.0, 30.0, 12.0, Unit::Ms),
    ParamInfo::new("spread", "Spread", 0.0, 100.0, 80.0, Unit::Percent),
    ParamInfo::new("feedback", "Feedback", 0.0, 90.0, 0.0, Unit::Percent),
    ParamInfo::new("tone", "Tone", 1000.0, 20_000.0, 12_000.0, Unit::Hz).log(),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 50.0, Unit::Percent),
];

pub mod p {
    pub const VOICES: usize = 0;
    pub const RATE: usize = 1;
    pub const DEPTH: usize = 2;
    pub const DELAY: usize = 3;
    pub const SPREAD: usize = 4;
    pub const FEEDBACK: usize = 5;
    pub const TONE: usize = 6;
    pub const MIX: usize = 7;
}

pub struct Chorus {
    values: [f32; 8],
    sample_rate: f64,
    line: DelayLine,
    /// Each voice's LFO position (0..1).
    phases: [f64; MAX_VOICES],
    depth: Smoothed,
    base: Smoothed,
    spread: Smoothed,
    feedback: Smoothed,
    dry: Smoothed,
    wet: Smoothed,
    tone: Biquad,
    last_wet: f32,
}

impl Default for Chorus {
    fn default() -> Self {
        Self::new()
    }
}

impl Chorus {
    pub fn new() -> Self {
        let mut c = Self {
            values: PARAMS.map(|p| p.default),
            sample_rate: 48_000.0,
            line: DelayLine::new(1),
            phases: [0.0; MAX_VOICES],
            depth: Smoothed::new(0.0),
            base: Smoothed::new(0.0),
            spread: Smoothed::new(0.0),
            feedback: Smoothed::new(0.0),
            dry: Smoothed::new(1.0),
            wet: Smoothed::new(0.0),
            tone: Biquad::default(),
            last_wet: 0.0,
        };
        c.prepare(48_000.0, 512);
        c
    }

    fn voices(&self) -> usize {
        self.values[p::VOICES].round() as usize + 2
    }

    fn update(&mut self) {
        let ms = |v: f32| v * 0.001 * self.sample_rate as f32;
        self.depth.set(ms(self.values[p::DEPTH]));
        self.base.set(ms(self.values[p::DELAY]));
        self.spread.set(self.values[p::SPREAD] / 100.0);
        self.feedback.set(self.values[p::FEEDBACK] / 100.0);
        let mix = self.values[p::MIX] / 100.0;
        self.dry.set((2.0 * (1.0 - mix)).min(1.0));
        self.wet.set((2.0 * mix).min(1.0));
        self.tone.coefficients =
            Coefficients::design(Shape::LowPass, self.sample_rate, self.values[p::TONE] as f64, std::f64::consts::FRAC_1_SQRT_2, 0.0);
    }

    fn start_phases(&mut self) {
        for (i, phase) in self.phases.iter_mut().enumerate() {
            *phase = i as f64 / MAX_VOICES as f64;
        }
    }
}

impl Effect for Chorus {
    fn params(&self) -> &'static [ParamInfo] {
        &PARAMS
    }

    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.sample_rate = sample_rate;
        // The longest delay plus the deepest sweep, with room to spare.
        self.line = DelayLine::new((0.05 * sample_rate) as usize);

        for s in [&mut self.depth, &mut self.base, &mut self.spread, &mut self.feedback, &mut self.dry, &mut self.wet] {
            s.prepare(sample_rate, 30.0);
        }

        self.update();

        for s in [&mut self.depth, &mut self.base, &mut self.spread, &mut self.feedback, &mut self.dry, &mut self.wet] {
            s.snap();
        }

        self.reset();
    }

    fn reset(&mut self) {
        self.line.clear();
        self.tone.reset();
        self.last_wet = 0.0;
        self.start_phases();
    }

    fn set_param(&mut self, index: usize, value: f32) {
        if let Some(info) = PARAMS.get(index) {
            let value = value.clamp(info.min, info.max);
            let voices_changed = index == p::VOICES && value != self.values[index];
            self.values[index] = value;
            self.update();

            if voices_changed {
                // Spread the active voices evenly around the cycle again.
                let n = self.voices();
                let start = self.phases[0];

                for (i, phase) in self.phases.iter_mut().enumerate().take(n) {
                    *phase = (start + i as f64 / n as f64).fract();
                }
            }
        }
    }

    fn param(&self, index: usize) -> f32 {
        self.values.get(index).copied().unwrap_or(0.0)
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let voices = self.voices();
        let rate = self.values[p::RATE] as f64;
        let level = 1.0 / (voices as f32).sqrt();

        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (depth, base, spread) = (self.depth.tick(), self.base.tick(), self.spread.tick());
            let (feedback, dry, wet) = (self.feedback.tick(), self.dry.tick(), self.wet.tick());
            self.line.push(flush(0.5 * (*l + *r) + feedback * self.last_wet));

            let (mut out_l, mut out_r, mut mono) = (0.0f32, 0.0f32, 0.0f32);

            for v in 0..voices {
                // Each voice runs a little faster or slower than the rate: up to ±6 % across them.
                let detune = 1.0 + 0.06 * (v as f64 / (voices - 1) as f64 - 0.5) * 2.0;
                let phase = &mut self.phases[v];
                *phase = (*phase + rate * detune / self.sample_rate).fract();
                let sweep = (std::f64::consts::TAU * *phase).sin() as f32;
                let sample = self.line.read_cubic(base + depth * sweep);

                // Voices sit from left to right across the spread.
                let position = (v as f32 / (voices - 1) as f32 * 2.0 - 1.0) * spread;
                out_l += sample * (1.0 - position).min(1.0);
                out_r += sample * (1.0 + position).min(1.0);
                mono += sample;
            }

            // The voices' average goes back in: at most the feedback's share, so it can't build up.
            self.last_wet = mono / voices as f32;
            let out_l = self.tone.process(0, out_l * level);
            let out_r = self.tone.process(1, out_r * level);
            *l = *l * dry + out_l * wet;
            *r = *r * dry + out_r * wet;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    const SR: f64 = 48_000.0;

    fn chorus(settings: &[(usize, f32)], input: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut c = Chorus::new();

        for &(i, v) in settings {
            c.set_param(i, v);
        }

        c.prepare(SR, 512);
        let (mut l, mut r) = (input.to_vec(), input.to_vec());
        run(&mut c, &mut l, &mut r, 256);
        (l, r)
    }

    #[test]
    fn zero_mix_is_dry() {
        let input = sine(440.0, 0.5, SR, 9600);
        assert_eq!(chorus(&[(p::MIX, 0.0)], &input).0, input);
    }

    #[test]
    fn spread_makes_it_wide_and_zero_spread_is_mono() {
        let input = sine(440.0, 0.5, SR, 48_000);
        let (l, r) = chorus(&[(p::MIX, 100.0)], &input);
        let difference: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a - b).collect();
        assert!(rms(&difference) > 0.05, "left and right differ: {}", rms(&difference));

        let (l, r) = chorus(&[(p::MIX, 100.0), (p::SPREAD, 0.0)], &input);
        assert_eq!(l, r);
    }

    #[test]
    fn voices_move_in_pitch() {
        // One voice's delay sweeps, so a steady tone comes out slightly sharp, then flat: its
        // zero-crossing intervals vary. (With depth 0 they don't.)
        let input = sine(1000.0, 0.5, SR, 96_000);
        let crossings = |signal: &[f32]| -> Vec<usize> {
            signal.windows(2).enumerate().filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0).map(|(i, _)| i).collect()
        };
        let spread_of = |c: Vec<usize>| {
            let gaps: Vec<usize> = c.windows(2).map(|w| w[1] - w[0]).collect();
            gaps.iter().max().unwrap() - gaps.iter().min().unwrap()
        };
        let swept = chorus(&[(p::MIX, 100.0), (p::VOICES, 0.0), (p::SPREAD, 0.0), (p::DEPTH, 5.0), (p::RATE, 2.0)], &input).0;
        let still = chorus(&[(p::MIX, 100.0), (p::VOICES, 0.0), (p::SPREAD, 0.0), (p::DEPTH, 0.0)], &input).0;
        assert!(spread_of(crossings(&swept[4800..])) >= 2, "the sweep changes the period");
        assert!(spread_of(crossings(&still[4800..])) <= 1, "without depth it doesn't");
    }

    #[test]
    fn feedback_stays_bounded() {
        let input = sine(200.0, 0.8, SR, 48_000 * 5);
        let (l, _) = chorus(&[(p::FEEDBACK, 90.0), (p::VOICES, 6.0), (p::MIX, 100.0)], &input);
        assert!(peak(&l) < 20.0 && l.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn block_size_independent() {
        let input = sine(330.0, 0.5, SR, 20_000);
        check_block_size_independence(
            || {
                let mut c = Box::new(Chorus::new());
                c.set_param(p::VOICES, 4.0);
                c.set_param(p::FEEDBACK, 40.0);
                c
            },
            &input,
        );
    }
}
