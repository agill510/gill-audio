//! Gill-Limiter: a look-ahead brickwall limiter. No sample ever leaves above the ceiling.
//!
//! The gain each sample needs is held at its minimum over the look-ahead window, released slowly,
//! then smoothed with a moving average as long as the window. The audio is delayed by the same
//! window, so the gain has finished coming down by the time the peak arrives (every value the
//! average sees is at or below what that peak needs), and nothing overshoots.

use crate::Effect;
use crate::params::{ParamInfo, Unit};
use crate::util::{Smoothed, db_to_gain, gain_to_db, one_pole_coefficient};

pub static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("gain", "Gain", 0.0, 24.0, 0.0, Unit::Db),
    ParamInfo::new("ceiling", "Ceiling", -12.0, 0.0, -0.3, Unit::Db),
    ParamInfo::new("release", "Release", 1.0, 1000.0, 60.0, Unit::Ms).log(),
];

pub mod p {
    pub const GAIN: usize = 0;
    pub const CEILING: usize = 1;
    pub const RELEASE: usize = 2;
}

pub mod meter {
    pub const GAIN_REDUCTION: usize = 0;
    pub const INPUT: usize = 1;
    pub const OUTPUT: usize = 2;
}

pub const LOOKAHEAD_MS: f64 = 1.5;

/// The smallest of the last `window` values, in constant time per sample (a monotonic queue).
struct SlidingMinimum {
    values: Vec<f32>,
    times: Vec<u64>,
    mask: usize,
    head: usize,
    len: usize,
    window: u64,
    now: u64,
}

impl SlidingMinimum {
    fn new(window: usize) -> Self {
        let size = (window + 2).next_power_of_two();
        Self { values: vec![0.0; size], times: vec![0; size], mask: size - 1, head: 0, len: 0, window: window as u64, now: 0 }
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.now = 0;
    }

    fn push(&mut self, value: f32) -> f32 {
        self.now += 1;

        // Drop values that have left the window, from the front.
        while self.len > 0 && self.times[self.head] + self.window <= self.now {
            self.head = (self.head + 1) & self.mask;
            self.len -= 1;
        }

        // Drop values no smaller than the new one, from the back: they can never be the minimum again.
        while self.len > 0 && self.values[(self.head + self.len - 1) & self.mask] >= value {
            self.len -= 1;
        }

        let slot = (self.head + self.len) & self.mask;
        self.values[slot] = value;
        self.times[slot] = self.now;
        self.len += 1;
        self.values[self.head]
    }
}

pub struct Limiter {
    values: [f32; 3],
    sample_rate: f64,
    lookahead: usize,
    drive: Smoothed,
    ceiling: Smoothed,
    release: f32,
    hold: SlidingMinimum,
    envelope: f32,
    /// The moving average: the last `lookahead` envelope values and their sum.
    average: Vec<f64>,
    average_position: usize,
    average_sum: f64,
    delay: [Vec<f32>; 2],
    delay_position: usize,
    meters: [f32; 3],
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

impl Limiter {
    pub fn new() -> Self {
        let mut limiter = Self {
            values: PARAMS.map(|p| p.default),
            sample_rate: 48_000.0,
            lookahead: 1,
            drive: Smoothed::new(1.0),
            ceiling: Smoothed::new(1.0),
            release: 0.0,
            hold: SlidingMinimum::new(1),
            envelope: 1.0,
            average: vec![1.0],
            average_position: 0,
            average_sum: 1.0,
            delay: [vec![0.0], vec![0.0]],
            delay_position: 0,
            meters: [0.0, -120.0, -120.0],
        };
        limiter.prepare(48_000.0, 512);
        limiter
    }

    fn update(&mut self) {
        self.drive.set(db_to_gain(self.values[p::GAIN]));
        self.ceiling.set(db_to_gain(self.values[p::CEILING]));
        self.release = one_pole_coefficient(self.values[p::RELEASE] as f64, self.sample_rate);
    }
}

impl Effect for Limiter {
    fn params(&self) -> &'static [ParamInfo] {
        &PARAMS
    }

    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.lookahead = ((LOOKAHEAD_MS * 0.001 * sample_rate).round() as usize).max(1);
        // The hold covers the window plus the sample itself; the average covers the window.
        self.hold = SlidingMinimum::new(self.lookahead + 1);
        self.average = vec![1.0; self.lookahead];
        self.delay = [vec![0.0; self.lookahead], vec![0.0; self.lookahead]];
        self.drive.prepare(sample_rate, 20.0);
        self.ceiling.prepare(sample_rate, 20.0);
        self.update();
        self.drive.snap();
        self.ceiling.snap();
        self.reset();
    }

    fn reset(&mut self) {
        self.hold.clear();
        self.envelope = 1.0;
        self.average.fill(1.0);
        self.average_sum = self.lookahead as f64;
        self.average_position = 0;
        self.delay[0].fill(0.0);
        self.delay[1].fill(0.0);
        self.delay_position = 0;
        self.meters = [0.0, -120.0, -120.0];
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
        self.lookahead
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = self.lookahead as f64;
        let (mut input_peak, mut output_peak, mut lowest_gain) = (0.0f32, 0.0f32, 1.0f32);

        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let drive = self.drive.tick();
            let ceiling = self.ceiling.tick();
            let (xl, xr) = (*l * drive, *r * drive);
            let level = xl.abs().max(xr.abs());
            input_peak = input_peak.max(level);

            // The gain this sample needs, held at the window's minimum, then released slowly.
            let needed = if level > ceiling { ceiling / level } else { 1.0 };
            let held = self.hold.push(needed);
            self.envelope = if held < self.envelope { held } else { held + self.release * (self.envelope - held) };

            // Moving average over the window.
            self.average_sum += self.envelope as f64 - self.average[self.average_position];
            self.average[self.average_position] = self.envelope as f64;
            self.average_position = (self.average_position + 1) % self.lookahead;
            let gain = (self.average_sum / n).min(1.0) as f32;
            lowest_gain = lowest_gain.min(gain);

            // The delayed audio, with the gain that was ready for it. The clamp only ever catches
            // rounding at the last bit.
            let position = self.delay_position;
            let (dl, dr) = (self.delay[0][position], self.delay[1][position]);
            self.delay[0][position] = xl;
            self.delay[1][position] = xr;
            self.delay_position = (position + 1) % self.lookahead;

            *l = (dl * gain).clamp(-ceiling, ceiling);
            *r = (dr * gain).clamp(-ceiling, ceiling);
            output_peak = output_peak.max(l.abs()).max(r.abs());
        }

        self.meters = [-gain_to_db(lowest_gain), gain_to_db(input_peak), gain_to_db(output_peak)];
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

    fn noise(frames: usize, amplitude: f32, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..frames)
            .map(|i| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // Bursts: loud for a while, then quiet, to exercise attack and release.
                let burst = if (i / 3000) % 3 == 0 { 1.0 } else { 0.15 };
                amplitude * burst * ((state >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 2.0
            })
            .collect()
    }

    #[test]
    fn never_exceeds_the_ceiling() {
        for (gain, ceiling) in [(0.0, -0.3), (12.0, -1.0), (24.0, -6.0)] {
            let mut limiter = Limiter::new();
            limiter.set_param(p::GAIN, gain);
            limiter.set_param(p::CEILING, ceiling);
            limiter.prepare(SR, 512);
            let (mut l, mut r) = (noise(96_000, 1.0, 7), noise(96_000, 1.3, 99));
            run(&mut limiter, &mut l, &mut r, 333);
            let worst = peak(&l).max(peak(&r));
            assert!(worst <= db_to_gain(ceiling) + 1e-7, "gain {gain} dB: peak {:.4} dBFS over the {ceiling} dB ceiling", db(worst));
        }
    }

    #[test]
    fn transparent_below_the_ceiling() {
        let mut limiter = Limiter::new();
        limiter.prepare(SR, 512);
        let input = sine(440.0, 0.5, SR, 4800);
        let (mut l, mut r) = (input.clone(), input.clone());
        run(&mut limiter, &mut l, &mut r, 128);
        let latency = limiter.latency();
        assert_eq!(latency, 72, "1.5 ms at 48 kHz");
        assert_eq!(&l[latency..], &input[..input.len() - latency], "exactly the input, delayed by the look-ahead");
    }

    #[test]
    fn a_single_peak_is_caught_cleanly() {
        // One spike of +6 dB over silence: the gain dips around it and comes back, nothing over.
        let mut limiter = Limiter::new();
        limiter.set_param(p::CEILING, 0.0);
        limiter.set_param(p::RELEASE, 5.0); // recovers well within the 117 ms after the spike
        limiter.prepare(SR, 512);
        let mut l = sine(1000.0, 0.5, SR, 9600);
        l[4000] = 2.0;
        let mut r = l.clone();
        run(&mut limiter, &mut l, &mut r, 64);
        assert!(peak(&l) <= 1.0 + 1e-7);
        assert!((l[4000 + 72] - 1.0).abs() < 1e-5, "the spike comes out at the ceiling, {}", l[4072]);
        assert!(limiter.meter(meter::GAIN_REDUCTION) < 0.01, "and the gain has recovered by the end");
    }

    #[test]
    fn block_size_independent() {
        let input = noise(20_000, 1.5, 3);
        check_block_size_independence(
            || {
                let mut limiter = Box::new(Limiter::new());
                limiter.set_param(p::GAIN, 6.0);
                limiter
            },
            &input,
        );
    }
}
