//! Gill-Tune: real-time pitch correction. Picks the note the voice is nearest in the key and scale
//! and moves it there at the retune speed (instantly for the hard-tuned effect), keeping the
//! formants and the singer's vibrato. Runs about 60 ms behind its input (reported as latency).
//!
//! The engine is SnapTune's (by Nico Fernandez, AGPLv3), ported from C++; see `engine`.

pub mod detector;
pub mod engine;
pub mod scales;
pub mod vibrato;

use crate::Effect;
use crate::params::{ParamInfo, Unit};
use engine::{Settings, TuneEngine};
pub use scales::{NOTE_NAMES, SCALE_NAMES, note_name};

pub const VOICES: &[&str] = &["Soprano", "Alto / Tenor", "Low Male", "Instrument"];

/// The ids are AG-Tune's, so its saved settings carry over.
pub static PARAMS: [ParamInfo; 12] = [
    ParamInfo::choice("key", "Key", &NOTE_NAMES, 0),
    ParamInfo::choice("scale", "Scale", &SCALE_NAMES, 0),
    ParamInfo::choice("voice", "Voice", VOICES, 1),
    ParamInfo::new("retune", "Retune Speed", 1.0, 400.0, 20.0, Unit::Ms).log(),
    ParamInfo::new("transition", "Note Transition", 0.0, 500.0, 0.0, Unit::Ms),
    ParamInfo::new("humanize", "Humanize", 0.0, 100.0, 0.0, Unit::Percent),
    ParamInfo::new("vibratoDepth", "Vibrato", 0.0, 200.0, 100.0, Unit::Percent),
    ParamInfo::new("formant", "Formant", -5.0, 5.0, 0.0, Unit::Semitones),
    ParamInfo::new("tracking", "Tracking", 0.0, 100.0, 50.0, Unit::Percent),
    ParamInfo::new("amount", "Amount", 0.0, 100.0, 100.0, Unit::Percent),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    ParamInfo::new("tuning", "A4 Tuning", 400.0, 480.0, 440.0, Unit::Hz),
];

pub mod p {
    pub const KEY: usize = 0;
    pub const SCALE: usize = 1;
    pub const VOICE: usize = 2;
    pub const RETUNE: usize = 3;
    pub const TRANSITION: usize = 4;
    pub const HUMANIZE: usize = 5;
    pub const VIBRATO: usize = 6;
    pub const FORMANT: usize = 7;
    pub const TRACKING: usize = 8;
    pub const AMOUNT: usize = 9;
    pub const MIX: usize = 10;
    pub const TUNING: usize = 11;
}

/// Meters: what the tuner shows.
pub mod m {
    /// The sung pitch, as a fractional MIDI note (69 = A4).
    pub const INPUT_NOTE: usize = 0;
    /// The pitch after correction.
    pub const OUTPUT_NOTE: usize = 1;
    /// The note it's tuned to (-1: none).
    pub const TARGET_NOTE: usize = 2;
    /// 1 while a pitched voice is heard.
    pub const VOICED: usize = 3;
}

/// Retune speeds at or under this are hard tune.
pub const HARD_TUNE_MS: f32 = 1.05;

pub struct Tune {
    values: [f32; 12],
    engine: TuneEngine,
}

impl Default for Tune {
    fn default() -> Self {
        Self::new()
    }
}

impl Tune {
    pub fn new() -> Self {
        let values = PARAMS.map(|p| p.default);
        Self { engine: TuneEngine::new(48_000.0, settings(&values)), values }
    }
}

fn settings(v: &[f32; 12]) -> Settings {
    let retune = v[p::RETUNE];

    Settings {
        key: v[p::KEY].round() as i32,
        scale: v[p::SCALE].round() as usize,
        voice: v[p::VOICE].round() as usize,
        retune_ms: if retune <= HARD_TUNE_MS { 0.0 } else { retune },
        transition_ms: v[p::TRANSITION],
        humanize: v[p::HUMANIZE] / 100.0,
        vibrato_depth: v[p::VIBRATO] / 100.0,
        formant_semitones: v[p::FORMANT],
        tracking: v[p::TRACKING] / 100.0,
        amount: v[p::AMOUNT] / 100.0,
        mix: v[p::MIX] / 100.0,
        reference_hz: v[p::TUNING],
    }
}

impl Effect for Tune {
    fn params(&self) -> &'static [ParamInfo] {
        &PARAMS
    }

    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        self.engine = TuneEngine::new(sample_rate, settings(&self.values));
    }

    fn reset(&mut self) {
        self.engine.reset();
    }

    fn set_param(&mut self, index: usize, value: f32) {
        if let Some(info) = PARAMS.get(index) {
            self.values[index] = value.clamp(info.min, info.max);
            self.engine.settings = settings(&self.values);
        }
    }

    fn param(&self, index: usize) -> f32 {
        self.values.get(index).copied().unwrap_or(0.0)
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.engine.process(left, right);
    }

    fn latency(&self) -> usize {
        self.engine.latency()
    }

    fn meter(&self, index: usize) -> f32 {
        let f = self.engine.last_frame;

        match index {
            m::INPUT_NOTE => f.input_note,
            m::OUTPUT_NOTE => f.output_note,
            m::TARGET_NOTE => f.target_note as f32,
            m::VOICED => f.voiced as u8 as f32,
            _ => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::detector::PitchDetector;
    use super::*;

    /// A voice-like tone (decaying harmonics) following `hz` over time.
    fn voice(rate: f64, seconds: f64, hz: impl Fn(f64) -> f64) -> Vec<f32> {
        let mut phase = 0.0f64;
        (0..(rate * seconds) as usize)
            .map(|i| {
                phase += std::f64::consts::TAU * hz(i as f64 / rate) / rate;
                (1..=8).map(|h| (h as f64 * phase).sin() / h as f64).sum::<f64>() as f32 * 0.25
            })
            .collect()
    }

    fn cents_off_nearest(signal: &[f32], rate: f64, from: f64, to: f64) -> Vec<f64> {
        let max_period = (rate / 65.0).ceil() as usize;
        let mut detector = PitchDetector::new(max_period, max_period + 2);
        let size = detector.frame_size();
        let mut errors = Vec::new();
        let mut at = (from * rate) as usize;

        while at + size < (to * rate) as usize {
            let e = detector.analyse(&signal[at..at + size], 20.0, max_period as f32, 0.15, 0, 0.0);

            if e.period > 0.0 && e.aperiodicity < 0.2 {
                let note = 69.0 + 12.0 * (rate / e.period as f64 / 440.0).log2();
                errors.push((note - note.round()).abs() * 100.0);
            }

            at += 480;
        }

        errors
    }

    #[test]
    fn hard_tune_lands_on_the_notes_and_reports_its_latency() {
        let rate = 48_000.0;
        // Three notes, each about a third of a semitone off: A3 +35, C4 -30, E4 +40 cents.
        let notes = [57.35, 59.7, 64.4];
        let hz = |t: f64| 440.0 * 2f64.powf((notes[((t / 0.6) as usize).min(2)] - 69.0) / 12.0);
        let input = voice(rate, 1.8, hz);
        let mut tune = Tune::new();
        tune.prepare(rate, 512);
        tune.set_param(p::RETUNE, 1.0);
        let latency = tune.latency();
        assert!(latency > 2000 && latency < 4000, "about 60 ms: {latency}");

        let mut left: Vec<f32> = input.iter().copied().chain(std::iter::repeat_n(0.0, latency)).collect();
        let mut right = left.clone();
        let sung = input.len();
        crate::testing::run(&mut tune, &mut left[..sung], &mut right[..sung], 256);
        assert!((tune.meter(m::TARGET_NOTE) - 64.0).abs() < 0.5, "the tuner shows E4");
        assert_eq!(tune.meter(m::VOICED), 1.0);
        crate::testing::run(&mut tune, &mut left[sung..], &mut right[sung..], 256);
        let output = &left[latency..];

        for (i, _) in notes.iter().enumerate() {
            let (from, to) = (0.6 * i as f64 + 0.2, 0.6 * i as f64 + 0.55);
            let before = cents_off_nearest(&input, rate, from, to);
            let after = cents_off_nearest(output, rate, from, to);
            let median = |mut v: Vec<f64>| {
                v.sort_by(f64::total_cmp);
                v[v.len() / 2]
            };
            assert!(after.len() > 20, "the note is heard");
            let (b, a) = (median(before), median(after));
            assert!(b > 25.0 && a < 3.0, "note {i}: {b:.1} cents off before, {a:.1} after");
        }

        assert!(output.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn block_size_doesnt_change_the_sound() {
        let input = voice(48_000.0, 0.5, |t| 220.0 + 30.0 * t);
        crate::testing::check_block_size_independence(|| Box::new(Tune::new()), &input);
    }
}
