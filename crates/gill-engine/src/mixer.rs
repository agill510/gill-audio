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

/// Where each mixer track plays to, and the order they run in so every track has all its input
/// before it plays. Inserts play into the master, other inserts, or both; the master plays out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Routing {
    sends: Vec<Vec<usize>>,
    order: Vec<usize>,
}

impl Default for Routing {
    /// Every insert into the master.
    fn default() -> Self {
        let sends = (0..MIXER_TRACKS).map(|t| if t == MASTER { Vec::new() } else { vec![MASTER] }).collect();
        Self::new(sends).expect("inserts into the master can't loop")
    }
}

impl Routing {
    /// `sends[t]` lists the tracks track `t` plays into. `None` if a track would play into itself,
    /// directly or round a loop, or the master would play into anything.
    pub fn new(mut sends: Vec<Vec<usize>>) -> Option<Self> {
        sends.resize(MIXER_TRACKS, Vec::new());
        sends.truncate(MIXER_TRACKS);

        for (track, destinations) in sends.iter_mut().enumerate() {
            destinations.sort_unstable();
            destinations.dedup();

            if destinations.iter().any(|&d| d >= MIXER_TRACKS || d == track) || (track == MASTER && !destinations.is_empty()) {
                return None;
            }
        }

        // Inserts in an order where each comes after everything that plays into it (Kahn's).
        let mut waiting = vec![0usize; MIXER_TRACKS];

        for destinations in &sends {
            for &d in destinations {
                waiting[d] += 1;
            }
        }

        let mut order = Vec::with_capacity(MIXER_TRACKS - 1);
        let mut ready: Vec<usize> = (1..MIXER_TRACKS).filter(|&t| waiting[t] == 0).collect();

        while let Some(track) = ready.pop() {
            order.push(track);

            for &d in &sends[track] {
                waiting[d] -= 1;

                if waiting[d] == 0 && d != MASTER {
                    ready.push(d);
                }
            }
        }

        (order.len() == MIXER_TRACKS - 1).then_some(Self { sends, order })
    }

    /// The tracks `track` plays into.
    pub fn sends(&self, track: usize) -> &[usize] {
        self.sends.get(track).map_or(&[], |s| s.as_slice())
    }

    pub fn sends_to(&self, from: usize, to: usize) -> bool {
        self.sends(from).contains(&to)
    }

    /// The inserts in the order they run.
    pub fn order(&self) -> &[usize] {
        &self.order
    }

    /// The same routing with the send from `from` to `to` switched on or off; `None` if that would
    /// make a loop.
    pub fn with_send(&self, from: usize, to: usize, on: bool) -> Option<Self> {
        let mut sends = self.sends.clone();
        sends[from].retain(|&d| d != to);

        if on {
            sends[from].push(to);
        }

        Self::new(sends)
    }

    /// Which tracks you hear while some are soloed: the soloed ones, every track that plays into
    /// them (directly or not) and every track they play into. No allocation (the audio thread uses it).
    pub fn audible(&self, solo: &[bool; MIXER_TRACKS]) -> [bool; MIXER_TRACKS] {
        let mut up = *solo;
        let mut down = *solo;

        for _ in 0..MIXER_TRACKS {
            let mut changed = false;

            for (track, destinations) in self.sends.iter().enumerate() {
                for &d in destinations {
                    if up[d] && !up[track] {
                        up[track] = true;
                        changed = true;
                    }

                    if down[track] && !down[d] {
                        down[d] = true;
                        changed = true;
                    }
                }
            }

            if !changed {
                break;
            }
        }

        std::array::from_fn(|t| up[t] || down[t])
    }
}

pub(crate) struct MixerTrack {
    pub fader: Fader,
    pub muted: bool,
    pub solo: bool,
    pub effects: [Option<Box<dyn Effect>>; EFFECT_SLOTS],
    pub bypassed: [bool; EFFECT_SLOTS],
    /// The track's switch for all its effects at once.
    pub effects_on: bool,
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
            effects_on: true,
            buffer: [vec![0.0; max_frames], vec![0.0; max_frames]],
            has_input: false,
            awake: 0,
            was_running: false,
        }
    }

    /// Back to a fresh track's settings (its effects already taken out).
    pub fn reset(&mut self) {
        self.fader = Fader::new(1.0);
        self.muted = false;
        self.solo = false;
        self.bypassed = [false; EFFECT_SLOTS];
        self.effects_on = true;
        self.awake = 0;
        self.was_running = false;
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
        self.effects_on && self.effects.iter().zip(&self.bypassed).any(|(e, bypassed)| e.is_some() && !bypassed)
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
                && self.effects_on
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_runs_sources_first_and_refuses_loops() {
        let routing = Routing::default();
        assert!((1..MIXER_TRACKS).all(|t| routing.sends_to(t, MASTER)));

        // 1 -> 5 -> 9 -> master, and 1 also straight to the master.
        let routing = routing.with_send(1, 5, true).unwrap().with_send(5, 9, true).unwrap().with_send(5, MASTER, false).unwrap();
        let at = |t: usize| routing.order().iter().position(|&x| x == t).unwrap();
        assert!(at(1) < at(5) && at(5) < at(9));
        assert_eq!(routing.sends(5), &[9]);
        assert!(routing.with_send(9, 1, true).is_none(), "9 -> 1 would loop back round");
        assert!(routing.with_send(3, 3, true).is_none());
        assert!(routing.with_send(MASTER, 2, true).is_none());

        // Soloing 5 keeps what feeds it (1) and what it feeds (9), not the rest.
        let mut solo = [false; MIXER_TRACKS];
        solo[5] = true;
        let audible = routing.audible(&solo);
        assert!(audible[1] && audible[5] && audible[9] && audible[MASTER]);
        assert!(!audible[2]);
    }
}
