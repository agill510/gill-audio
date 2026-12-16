//! Gill's effects: the sound processing behind both Gill Audio's built-in effects and the Gill
//! plugins (VST3/AU). No UI and no I/O here.
//!
//! Every effect works the same way:
//! - [`Effect::prepare`] allocates everything it needs (call it off the audio thread, or before playback);
//! - [`Effect::process`] runs in place on a stereo block and never allocates, locks or waits;
//! - parameters are set by index into the effect's [`ParamInfo`] table, in their real units
//!   (Hz, dB, ms...), and glide to new settings so moving a knob never clicks.

pub mod biquad;
pub mod params;
pub mod util;

pub mod chorus;
pub mod compressor;
pub mod convolver;
pub mod delay;
pub mod eq;
pub mod limiter;
pub mod reverb;
pub mod saturator;
pub mod stretch;
pub mod tune;

pub use params::{ParamInfo, Scale, Unit};

pub trait Effect: Send {
    /// The parameters, in index order.
    fn params(&self) -> &'static [ParamInfo];

    /// Gets ready to run at `sample_rate` with blocks of up to `max_block` frames. Allocates.
    fn prepare(&mut self, sample_rate: f64, max_block: usize);

    /// Forgets all sound in flight (delay lines, reverb tails, envelopes).
    fn reset(&mut self);

    fn set_param(&mut self, index: usize, value: f32);

    fn param(&self, index: usize) -> f32;

    /// Processes a block in place. Both sides have the same length.
    fn process(&mut self, left: &mut [f32], right: &mut [f32]);

    /// Frames the output runs behind the input (for the host's delay compensation).
    fn latency(&self) -> usize {
        0
    }

    /// The song's tempo, for effects that sync to it.
    fn set_tempo(&mut self, _bpm: f64) {}

    /// Readouts for the UI, e.g. gain reduction; see each effect for what index means what.
    fn meter(&self, _index: usize) -> f32 {
        0.0
    }

    /// Gain at `freq` with the current settings, in dB, for effects that draw a response curve.
    fn response_db(&self, _freq: f64) -> Option<f64> {
        None
    }

    /// Sets every parameter to its default.
    fn set_defaults(&mut self) {
        for (i, p) in self.params().iter().enumerate() {
            self.set_param(i, p.default);
        }
    }
}

/// The effects, by name, so hosts can make any of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Eq,
    Compressor,
    Limiter,
    Saturator,
    Delay,
    Chorus,
    Reverb,
    Convolver,
    Tune,
}

impl Kind {
    pub const ALL: [Kind; 9] =
        [Kind::Eq, Kind::Compressor, Kind::Limiter, Kind::Saturator, Kind::Delay, Kind::Chorus, Kind::Reverb, Kind::Convolver, Kind::Tune];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Eq => "Gill-EQ",
            Kind::Compressor => "Gill-Compressor",
            Kind::Limiter => "Gill-Limiter",
            Kind::Saturator => "Gill-Saturator",
            Kind::Delay => "Gill-Delay",
            Kind::Chorus => "Gill-PolyChorus",
            Kind::Reverb => "Gill-Reverb",
            Kind::Convolver => "Gill-Convolver",
            Kind::Tune => "Gill-Tune",
        }
    }

    /// The effect's parameter table, without making one.
    pub fn params(self) -> &'static [ParamInfo] {
        match self {
            Kind::Eq => &eq::PARAMS,
            Kind::Compressor => &compressor::PARAMS,
            Kind::Limiter => &limiter::PARAMS,
            Kind::Saturator => &saturator::PARAMS,
            Kind::Delay => &delay::PARAMS,
            Kind::Chorus => &chorus::PARAMS,
            Kind::Reverb => &reverb::PARAMS,
            Kind::Convolver => &convolver::PARAMS,
            Kind::Tune => &tune::PARAMS,
        }
    }

    /// Frames the effect's output runs behind its input at `sample_rate` (what its
    /// [`Effect::latency`] reports once prepared), without making one.
    pub fn latency(self, sample_rate: f64) -> usize {
        match self {
            Kind::Limiter => ((limiter::LOOKAHEAD_MS * 0.001 * sample_rate).round() as usize).max(1),
            Kind::Saturator => saturator::LATENCY,
            Kind::Convolver => convolver::PARTITION,
            Kind::Tune => tune::engine::latency_at(sample_rate),
            _ => 0,
        }
    }

    /// The name without the "Gill-" prefix, for tight spaces.
    pub fn short_name(self) -> &'static str {
        self.name().split_once('-').map_or(self.name(), |(_, short)| short)
    }

    /// The effect a name stands for: "Gill-EQ", or "AG-EQ" as the effects were called before.
    pub fn from_name(name: &str) -> Option<Kind> {
        let short = name.strip_prefix("Gill-").or_else(|| name.strip_prefix("AG-"))?;
        Kind::ALL.into_iter().find(|k| k.short_name() == short)
    }

    pub fn create(self) -> Box<dyn Effect> {
        match self {
            Kind::Eq => Box::new(eq::Eq::new()),
            Kind::Compressor => Box::new(compressor::Compressor::new()),
            Kind::Limiter => Box::new(limiter::Limiter::new()),
            Kind::Saturator => Box::new(saturator::Saturator::new()),
            Kind::Delay => Box::new(delay::Delay::new()),
            Kind::Chorus => Box::new(chorus::Chorus::new()),
            Kind::Reverb => Box::new(reverb::Reverb::new()),
            Kind::Convolver => Box::new(convolver::Convolver::new()),
            Kind::Tune => Box::new(tune::Tune::new()),
        }
    }
}

/// Signals and measurements for the tests.
#[cfg(test)]
pub(crate) mod testing {
    pub fn sine(freq: f64, amplitude: f32, sample_rate: f64, frames: usize) -> Vec<f32> {
        (0..frames).map(|i| amplitude * (std::f64::consts::TAU * freq * i as f64 / sample_rate).sin() as f32).collect()
    }

    pub fn rms(signal: &[f32]) -> f32 {
        (signal.iter().map(|v| (v * v) as f64).sum::<f64>() / signal.len().max(1) as f64).sqrt() as f32
    }

    pub fn peak(signal: &[f32]) -> f32 {
        signal.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    pub fn db(x: f32) -> f32 {
        20.0 * x.max(1e-12).log10()
    }

    /// Amplitude of the `freq` component (a single-bin DFT over a whole number of cycles is best).
    pub fn amplitude_at(signal: &[f32], freq: f64, sample_rate: f64) -> f32 {
        let (mut re, mut im) = (0.0f64, 0.0f64);

        for (i, &x) in signal.iter().enumerate() {
            let phase = std::f64::consts::TAU * freq * i as f64 / sample_rate;
            re += x as f64 * phase.cos();
            im += x as f64 * phase.sin();
        }

        (2.0 * (re * re + im * im).sqrt() / signal.len() as f64) as f32
    }

    /// Runs `effect` over a stereo signal in blocks of `block` frames.
    pub fn run(effect: &mut dyn super::Effect, left: &mut [f32], right: &mut [f32], block: usize) {
        let mut start = 0;

        while start < left.len() {
            let end = (start + block).min(left.len());
            effect.process(&mut left[start..end], &mut right[start..end]);
            start = end;
        }
    }

    /// Checks the effect's processing doesn't depend on the block size and runs without allocating.
    pub fn check_block_size_independence(make: impl Fn() -> Box<dyn super::Effect>, input: &[f32]) {
        let render = |block: usize| {
            let mut effect = make();
            effect.prepare(48_000.0, 4096);
            let (mut l, mut r) = (input.to_vec(), input.iter().map(|v| -0.5 * v).collect::<Vec<_>>());
            run(effect.as_mut(), &mut l, &mut r, block);
            (l, r)
        };

        let reference = render(512);

        for block in [1, 13, 64, 4096] {
            let other = render(block);
            let worst =
                reference.0.iter().zip(&other.0).chain(reference.1.iter().zip(&other.1)).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(worst < 1e-5, "block size {block} changes the output by {worst}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Kind;

    #[test]
    fn names_old_and_new_find_their_effect() {
        for kind in Kind::ALL {
            assert_eq!(Kind::from_name(kind.name()), Some(kind));
            assert_eq!(Kind::from_name(&format!("AG-{}", kind.short_name())), Some(kind));
        }

        assert_eq!(Kind::Limiter.name(), "Gill-Limiter");
        assert_eq!(Kind::Limiter.short_name(), "Limiter");
        assert_eq!(Kind::from_name("Limiter"), None);
    }

    #[test]
    fn latency_is_known_without_making_the_effect() {
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            for kind in Kind::ALL {
                let mut effect = kind.create();
                effect.prepare(rate, 512);
                assert_eq!(kind.latency(rate), effect.latency(), "{} at {rate}", kind.name());
            }
        }

        assert_eq!(Kind::Tune.latency(48_000.0), 2985, "about 62 ms");
    }
}
