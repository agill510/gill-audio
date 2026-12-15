//! The mixer: a master track and inserts, each with a chain of effects, a volume, pan, mute and solo.
//!
//! Channels and playlist tracks are routed to a mixer track; every insert feeds the master. A track
//! only does work while it has something to play: with no input, it keeps running its effects until
//! their tails have died away (a few seconds of silence), then rests.

use gill_dsp::Effect;

use crate::fader::Fader;

/// Tracks in the mixer: the master (0) and the inserts after it.
pub const MIXER_TRACKS: usize = 33;
pub const MASTER: usize = 0;
/// Effects on one mixer track.
pub const EFFECT_SLOTS: usize = 8;
/// Readouts kept per effect (see [`Effect::meter`]).
pub const METERS_PER_EFFECT: usize = 3;
/// How long a track keeps running its effects after its input stops and its output goes quiet: long
/// enough that a delay's next repeat (up to 4 s away) isn't lost.
const TAIL_SECONDS: f64 = 5.0;
/// Below this (about -120 dB) the output counts as quiet.
const QUIET: f32 = 1e-6;

/// An effect on its way to the audio thread. (A wrapper, so commands can still be printed.)
pub struct EffectBox(pub Box<dyn Effect>);

impl std::fmt::Debug for EffectBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EffectBox")
    }
}

pub(crate) struct MixerTrack {
    pub fader: Fader,
    pub muted: bool,
    pub solo: bool,
    pub effects: [Option<Box<dyn Effect>>; EFFECT_SLOTS],
    pub bypassed: [bool; EFFECT_SLOTS],
    pub buffer: [Vec<f32>; 2],
    /// Something was mixed into the buffer this chunk (it is cleared on the first input).
    pub has_input: bool,
    /// Frames left to keep running the effects once the input has stopped.
    awake: usize,
    /// Whether the last chunk played: a fader moved while the track was silent jumps to its setting.
    was_running: bool,
}

impl MixerTrack {
    pub fn new(max_frames: usize) -> Self {
        Self {
            fader: Fader::new(1.0),
            muted: false,
            solo: false,
            effects: Default::default(),
            bypassed: [false; EFFECT_SLOTS],
            buffer: [vec![0.0; max_frames], vec![0.0; max_frames]],
            has_input: false,
            awake: 0,
            was_running: false,
        }
    }

    /// Adds a frame to the buffer, clearing it first if this is the chunk's first input.
    #[inline]
    pub fn input(&mut self, frames: usize) -> (&mut [f32], &mut [f32]) {
        if !self.has_input {
            self.has_input = true;
            self.buffer[0][..frames].fill(0.0);
            self.buffer[1][..frames].fill(0.0);
        }

        let [l, r] = &mut self.buffer;
        (&mut l[..frames], &mut r[..frames])
    }

    fn has_effects(&self) -> bool {
        self.effects.iter().zip(&self.bypassed).any(|(e, bypassed)| e.is_some() && !bypassed)
    }

    /// Runs the effects and the fader over the chunk's input. Returns false when the track has nothing
    /// to play (its buffer is then not to be used). `meters` receives each effect's readouts.
    pub fn process(&mut self, frames: usize, sample_rate: f64, ramp_frames: usize, mut meters: impl FnMut(usize, &dyn Effect)) -> bool {
        let running = self.has_input || (self.awake > 0 && self.has_effects());
        self.fader.retarget(running && self.was_running, ramp_frames);
        self.was_running = running;

        if !running {
            self.fader.advance(frames);
            return false;
        }

        let input = self.has_input;
        self.input(frames);
        let [l, r] = &mut self.buffer;
        let (l, r) = (&mut l[..frames], &mut r[..frames]);

        for (slot, (effect, bypassed)) in self.effects.iter_mut().zip(&self.bypassed).enumerate() {
            if let Some(effect) = effect
                && !bypassed
            {
                effect.process(l, r);
                meters(slot, effect.as_ref());
            }
        }

        let loud = l.iter().chain(r.iter()).any(|v| v.abs() > QUIET);

        if input || loud {
            self.awake = (TAIL_SECONDS * sample_rate) as usize;
        } else {
            self.awake = self.awake.saturating_sub(frames);
        }

        if self.fader.is_steady() {
            let [gl, gr] = self.fader.gain_at(0);

            for v in l.iter_mut() {
                *v *= gl;
            }

            for v in r.iter_mut() {
                *v *= gr;
            }
        } else {
            for i in 0..frames {
                let [gl, gr] = self.fader.gain_at(i);
                l[i] *= gl;
                r[i] *= gr;
            }
        }

        self.fader.advance(frames);
        true
    }
}
