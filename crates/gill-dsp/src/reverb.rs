//! Gill-Reverb: an eight-line feedback delay network.
//!
//! The input passes a predelay and a chain of allpass diffusers, then circulates through eight
//! delay lines mixed by an orthogonal (Hadamard) matrix, which loses no energy by itself. Each
//! line's gain sets the decay: a line of length d loses 60 dB in the decay time T when its gain is
//! 10^(-3 d / T). A low-pass in each line makes the highs die sooner (damping), and slow, slight
//! modulation of the lines keeps long tails from ringing metallic.

use crate::Effect;
use crate::biquad::{Biquad, Coefficients, Shape};
use crate::params::{ParamInfo, Unit};
use crate::util::{DelayLine, Smoothed, flush};

pub static PARAMS: [ParamInfo; 9] = [
    ParamInfo::new("predelay", "Predelay", 0.0, 200.0, 10.0, Unit::Ms),
    ParamInfo::new("size", "Size", 0.0, 100.0, 60.0, Unit::Percent),
    ParamInfo::new("decay", "Decay", 0.2, 20.0, 2.0, Unit::Seconds).log(),
    ParamInfo::new("damping", "Damping", 0.0, 100.0, 50.0, Unit::Percent),
    ParamInfo::new("diffusion", "Diffusion", 0.0, 100.0, 70.0, Unit::Percent),
    ParamInfo::new("low_cut", "Low Cut", 20.0, 1000.0, 80.0, Unit::Hz).log(),
    ParamInfo::new("width", "Width", 0.0, 100.0, 100.0, Unit::Percent),
    ParamInfo::new("modulation", "Modulation", 0.0, 100.0, 30.0, Unit::Percent),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 25.0, Unit::Percent),
];

pub mod p {
    pub const PREDELAY: usize = 0;
    pub const SIZE: usize = 1;
    pub const DECAY: usize = 2;
    pub const DAMPING: usize = 3;
    pub const DIFFUSION: usize = 4;
    pub const LOW_CUT: usize = 5;
    pub const WIDTH: usize = 6;
    pub const MODULATION: usize = 7;
    pub const MIX: usize = 8;
}

const LINES: usize = 8;
/// Line lengths at full size, in ms: spread out and sharing no common pattern, so their echoes don't line up.
const LINE_MS: [f32; LINES] = [37.1, 41.3, 47.9, 53.3, 59.9, 67.1, 73.7, 79.3];
const DIFFUSER_MS: [f32; 4] = [4.7, 3.6, 12.7, 9.3];
/// Size 0 % to 100 % scales the lines from a quarter to 1.25 times the lengths above.
const SIZE_MIN: f32 = 0.25;
const SIZE_RANGE: f32 = 1.0;
const MAX_MODULATION_MS: f32 = 0.8;
/// Signs for reading the lines out to each side: two different patterns make the sides differ.
const OUT_LEFT: [f32; LINES] = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
const OUT_RIGHT: [f32; LINES] = [1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0];

/// In-place Hadamard transform of eight values, scaled to keep their energy.
fn hadamard(x: &mut [f32; LINES]) {
    let mut h = 1;

    while h < LINES {
        for i in (0..LINES).step_by(h * 2) {
            for j in i..i + h {
                let (a, b) = (x[j], x[j + h]);
                x[j] = a + b;
                x[j + h] = a - b;
            }
        }

        h *= 2;
    }

    let scale = 1.0 / (LINES as f32).sqrt();

    for v in x.iter_mut() {
        *v *= scale;
    }
}

struct Allpass {
    line: DelayLine,
    length: usize,
}

impl Allpass {
    #[inline]
    fn process(&mut self, x: f32, gain: f32) -> f32 {
        let delayed = self.line.read(self.length - 1);
        let v = x + gain * delayed;
        self.line.push(flush(v));
        delayed - gain * v
    }
}

pub struct Reverb {
    values: [f32; 9],
    sample_rate: f64,
    predelay_line: DelayLine,
    predelay: Smoothed,
    diffusers: Vec<Allpass>,
    lines: Vec<DelayLine>,
    lengths: [Smoothed; LINES],
    gains: [f32; LINES],
    damping: [f32; LINES],
    damping_coefficient: f32,
    lfo_phase: [f64; LINES],
    modulation: Smoothed,
    width: Smoothed,
    dry: Smoothed,
    wet: Smoothed,
    low_cut: Biquad,
}

impl Default for Reverb {
    fn default() -> Self {
        Self::new()
    }
}

impl Reverb {
    pub fn new() -> Self {
        let mut r = Self {
            values: PARAMS.map(|p| p.default),
            sample_rate: 48_000.0,
            predelay_line: DelayLine::new(1),
            predelay: Smoothed::new(0.0),
            diffusers: Vec::new(),
            lines: Vec::new(),
            lengths: std::array::from_fn(|_| Smoothed::new(1.0)),
            gains: [0.0; LINES],
            damping: [0.0; LINES],
            damping_coefficient: 0.0,
            lfo_phase: [0.0; LINES],
            modulation: Smoothed::new(0.0),
            width: Smoothed::new(1.0),
            dry: Smoothed::new(1.0),
            wet: Smoothed::new(0.0),
            low_cut: Biquad::default(),
        };
        r.prepare(48_000.0, 512);
        r
    }

    fn size_scale(&self) -> f32 {
        SIZE_MIN + SIZE_RANGE * self.values[p::SIZE] / 100.0
    }

    fn update(&mut self) {
        let sr = self.sample_rate as f32;
        let scale = self.size_scale();
        let decay = self.values[p::DECAY];

        for ((ms, smoothed), gain) in LINE_MS.iter().zip(self.lengths.iter_mut()).zip(self.gains.iter_mut()) {
            let length = ms * scale * 0.001 * sr;
            smoothed.set(length);
            // Each pass through the line costs this much, so 60 dB is gone after `decay` seconds.
            *gain = 10f32.powf(-3.0 * length / (decay * sr));
        }

        // Damping 0 % leaves the tail bright (20 kHz); 100 % rolls it off from 1.5 kHz.
        let cutoff = 20_000.0 * (1500.0f32 / 20_000.0).powf(self.values[p::DAMPING] / 100.0);
        self.damping_coefficient = (-std::f32::consts::TAU * cutoff / sr).exp();
        self.predelay.set(self.values[p::PREDELAY] * 0.001 * sr);
        self.modulation.set(self.values[p::MODULATION] / 100.0 * MAX_MODULATION_MS * 0.001 * sr);
        self.width.set(self.values[p::WIDTH] / 100.0);
        let mix = self.values[p::MIX] / 100.0;
        self.dry.set((2.0 * (1.0 - mix)).min(1.0));
        self.wet.set((2.0 * mix).min(1.0));
        self.low_cut.coefficients =
            Coefficients::design(Shape::HighPass, self.sample_rate, self.values[p::LOW_CUT] as f64, std::f64::consts::FRAC_1_SQRT_2, 0.0);
    }
}

impl Effect for Reverb {
    fn params(&self) -> &'static [ParamInfo] {
        &PARAMS
    }

    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.sample_rate = sample_rate;
        let ms = |v: f32| (v * 0.001 * sample_rate as f32).ceil() as usize;
        self.predelay_line = DelayLine::new(ms(200.0) + 4);
        self.diffusers = DIFFUSER_MS.iter().map(|&d| Allpass { line: DelayLine::new(ms(d) + 2), length: ms(d).max(1) }).collect();
        let longest = LINE_MS.iter().fold(0.0f32, |a, &b| a.max(b)) * (SIZE_MIN + SIZE_RANGE) + MAX_MODULATION_MS + 2.0;
        self.lines = (0..LINES).map(|_| DelayLine::new(ms(longest))).collect();

        for s in self.lengths.iter_mut() {
            s.prepare(sample_rate, 150.0);
        }

        for s in [&mut self.predelay, &mut self.modulation, &mut self.width, &mut self.dry, &mut self.wet] {
            s.prepare(sample_rate, 30.0);
        }

        self.update();

        for s in self.lengths.iter_mut() {
            s.snap();
        }

        for s in [&mut self.predelay, &mut self.modulation, &mut self.width, &mut self.dry, &mut self.wet] {
            s.snap();
        }

        self.reset();
    }

    fn reset(&mut self) {
        self.predelay_line.clear();

        for d in &mut self.diffusers {
            d.line.clear();
        }

        for line in &mut self.lines {
            line.clear();
        }

        self.damping = [0.0; LINES];
        self.low_cut.reset();

        // Each line's modulation starts at its own place in the cycle.
        for (i, phase) in self.lfo_phase.iter_mut().enumerate() {
            *phase = i as f64 / LINES as f64;
        }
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

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let diffusion = 0.7 * self.values[p::DIFFUSION] / 100.0;
        let damping = self.damping_coefficient;
        let sr = self.sample_rate;

        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let predelay = self.predelay.tick();
            let modulation = self.modulation.tick();
            let width = self.width.tick();
            let (dry, wet) = (self.dry.tick(), self.wet.tick());

            // Predelay, then diffusion: a click becomes a dense wash before it reaches the tank.
            self.predelay_line.push(0.5 * (*l + *r));
            let mut x = self.predelay_line.read_cubic(predelay.max(1.0));

            for d in &mut self.diffusers {
                x = d.process(x, diffusion);
            }

            // Read every line (slowly swept), damp it, and set its decay.
            let mut taps = [0.0f32; LINES];

            // Six arrays per line: an index reads more plainly than zipping them all.
            #[allow(clippy::needless_range_loop)]
            for i in 0..LINES {
                let rate = 0.13 + 0.07 * i as f64; // each line at its own slow rate
                self.lfo_phase[i] = (self.lfo_phase[i] + rate / sr).fract();
                let sweep = (std::f64::consts::TAU * self.lfo_phase[i]).sin() as f32;
                let length = self.lengths[i].tick() + modulation * (1.0 + sweep);
                let raw = self.lines[i].read_cubic(length - 1.0);
                self.damping[i] = flush(raw + damping * (self.damping[i] - raw));
                taps[i] = self.damping[i] * self.gains[i];
            }

            let out_l: f32 = taps.iter().zip(OUT_LEFT).map(|(t, s)| t * s).sum();
            let out_r: f32 = taps.iter().zip(OUT_RIGHT).map(|(t, s)| t * s).sum();

            // Mix the lines into each other and feed the input in with alternating signs.
            hadamard(&mut taps);

            for (i, (line, tap)) in self.lines.iter_mut().zip(taps).enumerate() {
                let input = if i % 2 == 0 { x } else { -x };
                line.push(flush(tap + input));
            }

            let scale = 1.0 / (LINES as f32).sqrt();
            let (out_l, out_r) = (self.low_cut.process(0, out_l * scale), self.low_cut.process(1, out_r * scale));

            // Width: from mono (0 %) to the full difference between the sides (100 %).
            let mid = 0.5 * (out_l + out_r);
            let side = 0.5 * (out_l - out_r) * width;
            *l = *l * dry + (mid + side) * wet;
            *r = *r * dry + (mid - side) * wet;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    const SR: f64 = 48_000.0;

    fn reverb(settings: &[(usize, f32)]) -> Reverb {
        let mut r = Reverb::new();

        for &(i, v) in settings {
            r.set_param(i, v);
        }

        r.prepare(SR, 512);
        r
    }

    fn impulse_response(r: &mut Reverb, seconds: f64) -> (Vec<f32>, Vec<f32>) {
        let frames = (seconds * SR) as usize;
        let mut l = vec![0.0; frames];
        l[0] = 1.0;
        let mut rr = l.clone();
        run(r, &mut l, &mut rr, 512);
        (l, rr)
    }

    /// Decay time measured from the impulse response: the slope of the Schroeder curve between
    /// -5 and -25 dB, extended to 60 dB.
    fn measured_rt60(signal: &[f32]) -> f64 {
        let mut energy: Vec<f64> = signal.iter().map(|v| (*v as f64).powi(2)).collect();

        for i in (0..energy.len() - 1).rev() {
            energy[i] += energy[i + 1];
        }

        let total = energy[0];
        let level = |i: usize| 10.0 * (energy[i] / total).log10();
        let at = |db: f64| (0..energy.len()).find(|&i| level(i) <= db).unwrap();
        let (a, b) = (at(-5.0), at(-25.0));
        (b - a) as f64 / SR * 3.0
    }

    #[test]
    fn decays_in_the_time_set() {
        for decay in [1.0f32, 3.0] {
            let mut r = reverb(&[(p::MIX, 100.0), (p::DECAY, decay), (p::DAMPING, 0.0), (p::LOW_CUT, 20.0), (p::PREDELAY, 0.0)]);
            let (l, _) = impulse_response(&mut r, decay as f64 * 1.5);
            let rt60 = measured_rt60(&l);
            assert!((rt60 / decay as f64 - 1.0).abs() < 0.2, "set {decay} s, measured {rt60:.2} s");
        }
    }

    #[test]
    fn damping_shortens_the_highs() {
        let bright = impulse_response(&mut reverb(&[(p::MIX, 100.0), (p::DAMPING, 0.0)]), 2.0).0;
        let dark = impulse_response(&mut reverb(&[(p::MIX, 100.0), (p::DAMPING, 100.0)]), 2.0).0;
        let late_highs = |s: &[f32]| {
            // High-frequency content late in the tail: the difference between neighbouring samples.
            let tail = &s[48_000..];
            rms(&tail.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>())
        };
        assert!(late_highs(&dark) < 0.3 * late_highs(&bright));
    }

    #[test]
    fn sides_are_different() {
        let (l, r) = impulse_response(&mut reverb(&[(p::MIX, 100.0)]), 1.0);
        let dot: f64 = l.iter().zip(&r).map(|(a, b)| (*a as f64) * (*b as f64)).sum();
        let norm = (l.iter().map(|a| (*a as f64).powi(2)).sum::<f64>() * r.iter().map(|b| (*b as f64).powi(2)).sum::<f64>()).sqrt();
        assert!((dot / norm).abs() < 0.3, "correlation {:.2}", dot / norm);

        let (l, r) = impulse_response(&mut reverb(&[(p::MIX, 100.0), (p::WIDTH, 0.0)]), 0.5);
        assert_eq!(l, r, "no width is mono");
    }

    #[test]
    fn longest_decay_stays_bounded() {
        let mut r = reverb(&[(p::MIX, 100.0), (p::DECAY, 20.0), (p::DAMPING, 0.0), (p::SIZE, 100.0)]);
        let input = sine(220.0, 0.5, SR, 48_000 * 8);
        let (mut l, mut rr) = (input.clone(), input);
        run(&mut r, &mut l, &mut rr, 512);
        assert!(l.iter().all(|v| v.is_finite()) && peak(&l) < 50.0, "peak {}", peak(&l));
    }

    #[test]
    fn predelay_delays_the_tail() {
        let (l, _) = impulse_response(&mut reverb(&[(p::MIX, 100.0), (p::PREDELAY, 100.0)]), 0.3);
        let first = l.iter().position(|v| v.abs() > 1e-6).unwrap();
        assert!(first >= 4800, "nothing before the 100 ms predelay: first sound at {first}");
    }

    #[test]
    fn zero_mix_is_dry() {
        let input = sine(500.0, 0.5, SR, 9600);
        let mut r = reverb(&[(p::MIX, 0.0)]);
        let (mut l, mut rr) = (input.clone(), input.clone());
        run(&mut r, &mut l, &mut rr, 256);
        assert_eq!(l, input);
    }

    #[test]
    fn block_size_independent() {
        let input = sine(400.0, 0.5, SR, 20_000);
        check_block_size_independence(|| Box::new(Reverb::new()), &input);
    }
}
