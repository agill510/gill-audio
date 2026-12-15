//! Volume, pan and mute for a channel or a mixer track, gliding to new settings so moving them never clicks.

#[derive(Clone)]
pub(crate) struct Fader {
    pub gain: f32,
    /// -1 is hard left, 0 the centre, 1 hard right.
    pub pan: f32,
    pub muted: bool,
    /// Left/right gain now, and the glide toward a new setting: `ramp` per frame for `ramp_left` frames.
    current: [f32; 2],
    ramp: [f32; 2],
    ramp_left: usize,
}

impl Fader {
    pub fn new(gain: f32) -> Self {
        Self { gain, pan: 0.0, muted: false, current: [gain; 2], ramp: [0.0; 2], ramp_left: 0 }
    }

    /// Left and right gain: the pan is a balance control, so the centre leaves both sides at full level.
    pub fn target(&self) -> [f32; 2] {
        if self.muted {
            return [0.0, 0.0];
        }

        let pan = self.pan.clamp(-1.0, 1.0);
        [self.gain * (1.0 - pan).min(1.0), self.gain * (1.0 + pan).min(1.0)]
    }

    /// Gain on frame `i` of the chunk about to be rendered.
    pub fn gain_at(&self, i: usize) -> [f32; 2] {
        let n = if i < self.ramp_left { (i + 1) as f32 } else { self.ramp_left as f32 };
        [self.current[0] + self.ramp[0] * n, self.current[1] + self.ramp[1] * n]
    }

    /// Whether the gain is the same over the whole chunk (so it can be applied without a ramp).
    pub fn is_steady(&self) -> bool {
        self.ramp_left == 0
    }

    /// Starts a glide to the current settings, or jumps there when nothing is sounding.
    pub fn retarget(&mut self, sounding: bool, ramp_frames: usize) {
        let target = self.target();
        let landing = self.gain_at(usize::MAX);

        if landing == target {
            return;
        }

        if !sounding {
            self.current = target;
            self.ramp_left = 0;
            return;
        }

        self.current = landing;
        self.ramp = [0, 1].map(|s| (target[s] - landing[s]) / ramp_frames as f32);
        self.ramp_left = ramp_frames;
    }

    /// Moves the glide on by a rendered chunk.
    pub fn advance(&mut self, frames: usize) {
        let n = frames.min(self.ramp_left);

        if n > 0 {
            self.current = self.gain_at(n - 1);
            self.ramp_left -= n;

            if self.ramp_left == 0 {
                self.current = self.target();
            }
        }
    }
}
