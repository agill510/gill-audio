//! Gill-Delay: a stereo or ping-pong echo, free or synced to the song's tempo, with filters in the
//! feedback so the repeats darken or thin out like a tape echo.

use crate::Effect;
use crate::biquad::{Biquad, Coefficients, Shape};
use crate::params::{ParamInfo, Unit};
use crate::util::{DelayLine, Smoothed, flush};

const NOTES: &[&str] = &["1/32", "1/16T", "1/16", "1/16D", "1/8T", "1/8", "1/8D", "1/4T", "1/4", "1/4D", "1/2", "1/2D", "1/1"];
/// Each note's length in beats (quarter notes).
const NOTE_BEATS: [f64; 13] = [0.125, 1.0 / 6.0, 0.25, 0.375, 1.0 / 3.0, 0.5, 0.75, 2.0 / 3.0, 1.0, 1.5, 2.0, 3.0, 4.0];

pub static PARAMS: [ParamInfo; 9] = [
    ParamInfo::toggle("sync", "Sync", true),
    ParamInfo::new("time", "Time", 1.0, 2000.0, 375.0, Unit::Ms).log(),
    ParamInfo::choice("note", "Note", NOTES, 8),
    ParamInfo::new("feedback", "Feedback", 0.0, 100.0, 35.0, Unit::Percent),
    ParamInfo::choice("mode", "Mode", &["Stereo", "Ping-pong"], 0),
    ParamInfo::new("offset", "Offset", -50.0, 50.0, 0.0, Unit::Ms),
    ParamInfo::new("low_cut", "Low Cut", 20.0, 2000.0, 100.0, Unit::Hz).log(),
    ParamInfo::new("high_cut", "High Cut", 1000.0, 20_000.0, 8000.0, Unit::Hz).log(),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 30.0, Unit::Percent),
];

pub mod p {
    pub const SYNC: usize = 0;
    pub const TIME: usize = 1;
    pub const NOTE: usize = 2;
    pub const FEEDBACK: usize = 3;
    pub const MODE: usize = 4;
    pub const OFFSET: usize = 5;
    pub const LOW_CUT: usize = 6;
    pub const HIGH_CUT: usize = 7;
    pub const MIX: usize = 8;
}

const MAX_SECONDS: f64 = 4.0;
/// A new time is reached over this long: the repeats bend in pitch on the way, like tape.
const TIME_GLIDE_MS: f64 = 120.0;
/// 100 % feedback keeps repeating for a long time, but never builds up.
const MAX_FEEDBACK: f32 = 0.98;

/// A note's length (by its index in the Note choice) in milliseconds at `bpm`.
pub fn note_ms(note: f32, bpm: f64) -> f64 {
    let note = (note.round().max(0.0) as usize).min(NOTE_BEATS.len() - 1);
    NOTE_BEATS[note] * 60_000.0 / bpm.max(1.0)
}

pub struct Delay {
    values: [f32; 9],
    sample_rate: f64,
    tempo: f64,
    lines: [DelayLine; 2],
    times: [Smoothed; 2],
    feedback: Smoothed,
    dry: Smoothed,
    wet: Smoothed,
    low_cut: Biquad,
    high_cut: Biquad,
}

impl Default for Delay {
    fn default() -> Self {
        Self::new()
    }
}

impl Delay {
    pub fn new() -> Self {
        let mut d = Self {
            values: PARAMS.map(|p| p.default),
            sample_rate: 48_000.0,
            tempo: 120.0,
            lines: [DelayLine::new(1), DelayLine::new(1)],
            times: [Smoothed::new(1.0), Smoothed::new(1.0)],
            feedback: Smoothed::new(0.0),
            dry: Smoothed::new(1.0),
            wet: Smoothed::new(0.0),
            low_cut: Biquad::default(),
            high_cut: Biquad::default(),
        };
        d.prepare(48_000.0, 512);
        d
    }

    /// The delay time in milliseconds: the note at the current tempo when synced.
    pub fn time_ms(&self) -> f64 {
        if self.values[p::SYNC] >= 0.5 { note_ms(self.values[p::NOTE], self.tempo) } else { self.values[p::TIME] as f64 }
    }

    fn update(&mut self) {
        let max = (MAX_SECONDS * self.sample_rate - 4.0) as f32;
        let base = self.time_ms();
        let offset = if self.values[p::MODE] < 0.5 { self.values[p::OFFSET] as f64 } else { 0.0 };
        // The offset spreads the sides: half later on the right, half earlier on the left.
        for (side, time) in [(0, base - offset / 2.0), (1, base + offset / 2.0)] {
            self.times[side].set(((time * 0.001 * self.sample_rate) as f32).clamp(1.0, max));
        }

        self.feedback.set(self.values[p::FEEDBACK] / 100.0 * MAX_FEEDBACK);
        let mix = self.values[p::MIX] / 100.0;
        // The dry signal stays full up to half way, then fades; the echoes come up to full by half way.
        self.dry.set((2.0 * (1.0 - mix)).min(1.0));
        self.wet.set((2.0 * mix).min(1.0));
        let q = std::f64::consts::FRAC_1_SQRT_2;
        self.low_cut.coefficients = Coefficients::design(Shape::HighPass, self.sample_rate, self.values[p::LOW_CUT] as f64, q, 0.0);
        self.high_cut.coefficients = Coefficients::design(Shape::LowPass, self.sample_rate, self.values[p::HIGH_CUT] as f64, q, 0.0);
    }
}

impl Effect for Delay {
    fn params(&self) -> &'static [ParamInfo] {
        &PARAMS
    }

    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.sample_rate = sample_rate;
        let capacity = (MAX_SECONDS * sample_rate) as usize + 8;
        self.lines = [DelayLine::new(capacity), DelayLine::new(capacity)];

        for t in &mut self.times {
            t.prepare(sample_rate, TIME_GLIDE_MS);
        }

        for s in [&mut self.feedback, &mut self.dry, &mut self.wet] {
            s.prepare(sample_rate, 20.0);
        }

        self.update();

        let [time_l, time_r] = &mut self.times;

        for s in [time_l, time_r, &mut self.feedback, &mut self.dry, &mut self.wet] {
            s.snap();
        }

        self.reset();
    }

    fn reset(&mut self) {
        for line in &mut self.lines {
            line.clear();
        }

        self.low_cut.reset();
        self.high_cut.reset();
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

    /// Meter 0: the delay time in use, in ms (the note's length at the tempo when synced).
    fn meter(&self, index: usize) -> f32 {
        if index == 0 { self.time_ms() as f32 } else { 0.0 }
    }

    fn set_tempo(&mut self, bpm: f64) {
        let bpm = bpm.clamp(20.0, 999.0);

        if (bpm - self.tempo).abs() > 1e-6 {
            self.tempo = bpm;
            self.update();
        }
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let ping_pong = self.values[p::MODE] >= 0.5;

        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (time_l, time_r) = (self.times[0].tick(), self.times[1].tick());
            let feedback = self.feedback.tick();
            let (dry, wet) = (self.dry.tick(), self.wet.tick());

            // The repeats, through the filters (the same filters shape every pass). This sample
            // isn't in the line yet, so what was pushed `time` samples ago is `time - 1` back.
            let echo_l = self.high_cut.process(0, self.low_cut.process(0, self.lines[0].read_cubic(time_l - 1.0)));
            let echo_r = self.high_cut.process(1, self.low_cut.process(1, self.lines[1].read_cubic(time_r - 1.0)));

            if ping_pong {
                // Into the left line only; each pass crosses to the other side.
                self.lines[0].push(flush(0.5 * (*l + *r) + feedback * echo_r));
                self.lines[1].push(flush(feedback * echo_l));
            } else {
                self.lines[0].push(flush(*l + feedback * echo_l));
                self.lines[1].push(flush(*r + feedback * echo_r));
            }

            *l = *l * dry + echo_l * wet;
            *r = *r * dry + echo_r * wet;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    const SR: f64 = 48_000.0;

    fn delay(settings: &[(usize, f32)]) -> Delay {
        let mut d = Delay::new();

        for &(i, v) in settings {
            d.set_param(i, v);
        }

        d.prepare(SR, 512);
        d
    }

    /// Frame and size of the biggest peak in `signal[from..to]`.
    fn loudest(signal: &[f32], from: usize, to: usize) -> (usize, f32) {
        signal[from..to].iter().enumerate().map(|(i, v)| (from + i, v.abs())).fold((0, 0.0), |a, b| if b.1 > a.1 { b } else { a })
    }

    fn impulse_response(d: &mut Delay, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let mut l = vec![0.0; frames];
        l[0] = 1.0;
        let mut r = l.clone();
        run(d, &mut l, &mut r, 256);
        (l, r)
    }

    // Wide-open filters, so the echoes keep their shape.
    const OPEN: [(usize, f32); 2] = [(p::LOW_CUT, 20.0), (p::HIGH_CUT, 20_000.0)];

    #[test]
    fn echoes_land_on_time_and_fade_by_the_feedback() {
        let mut d = delay(&[OPEN[0], OPEN[1], (p::SYNC, 0.0), (p::TIME, 250.0), (p::FEEDBACK, 50.0), (p::MIX, 50.0)]);
        let (l, _) = impulse_response(&mut d, 60_000);
        let echoes: Vec<(usize, f32)> = (1..=4).map(|k| loudest(&l, k * 12_000 - 200, k * 12_000 + 200)).collect();

        // Even wide open, the 20 kHz high cut holds a click back by a fraction of a sample on each pass.
        for (k, &(frame, _)) in echoes.iter().enumerate() {
            let exact = (k + 1) * 12_000;
            assert!(frame >= exact && frame - exact <= k / 2 + 1, "echo {} at frame {frame}, due at {exact}", k + 1);
        }

        let ratio = echoes[1].1 / echoes[0].1;
        assert!((ratio - 0.49).abs() < 0.03, "each repeat is the feedback's share of the last: {ratio:.3}");
        assert_eq!(l[0], 1.0, "the dry signal is at full level at 50 % mix");
    }

    #[test]
    fn syncs_to_the_tempo() {
        let mut d = delay(&[OPEN[0], OPEN[1], (p::NOTE, 6.0)]); // 1/8 dotted
        d.set_tempo(100.0);
        d.reset();
        assert!((d.time_ms() - 450.0).abs() < 1e-9, "a dotted eighth at 100 BPM is 450 ms");
        let (l, _) = impulse_response(&mut d, 30_000);
        assert!(loudest(&l, 21_000, 22_200).0.abs_diff(21_600) <= 1);
    }

    #[test]
    fn ping_pong_alternates_sides() {
        let mut d = delay(&[OPEN[0], OPEN[1], (p::SYNC, 0.0), (p::TIME, 100.0), (p::MODE, 1.0), (p::FEEDBACK, 60.0), (p::MIX, 100.0)]);
        let (l, r) = impulse_response(&mut d, 20_000);
        let at = |s: &[f32], k: usize| loudest(s, k * 4800 - 100, k * 4800 + 100).1;
        assert!(at(&l, 1) > 0.3 && at(&r, 1) < 1e-3, "first repeat on the left");
        assert!(at(&r, 2) > 0.1 && at(&l, 2) < 1e-3, "second on the right");
        assert!(at(&l, 3) > 0.05 && at(&r, 3) < 1e-3, "third back on the left");
    }

    #[test]
    fn full_feedback_stays_bounded() {
        let mut d = delay(&[(p::SYNC, 0.0), (p::TIME, 20.0), (p::FEEDBACK, 100.0), (p::MIX, 100.0)]);
        let input = sine(500.0, 0.5, SR, 48_000 * 10);
        let (mut l, mut r) = (input.clone(), input);
        run(&mut d, &mut l, &mut r, 512);
        assert!(peak(&l) < 30.0 && l.iter().all(|v| v.is_finite()), "peak {}", peak(&l));
    }

    #[test]
    fn zero_mix_is_dry() {
        let mut d = delay(&[(p::MIX, 0.0)]);
        let input = sine(300.0, 0.5, SR, 20_000);
        let (mut l, mut r) = (input.clone(), input.clone());
        run(&mut d, &mut l, &mut r, 100);
        assert_eq!(l, input);
    }

    #[test]
    fn block_size_independent() {
        let input = sine(700.0, 0.5, SR, 30_000);
        check_block_size_independence(
            || {
                let mut d = Box::new(Delay::new());
                d.set_param(p::SYNC, 0.0);
                d.set_param(p::TIME, 77.0);
                d.set_param(p::MODE, 1.0);
                d
            },
            &input,
        );
    }
}
