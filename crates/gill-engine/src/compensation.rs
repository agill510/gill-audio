//! Delay compensation: effects that look ahead (Gill-Tune's ~62 ms, a limiter's 1.5 ms...) make
//! their track's sound late. To keep every track on the beat, the other paths are held back to
//! match the slowest, so all of the mix reaches the master together, and the metronome waits as
//! long. Everything you hear is then late by the same `total`, which recording and export allow for.
//!
//! For each mixer track, in routing order: its input lines up at `In` (the latest of what plays into
//! it: its own sources at 0, each insert feeding it at that insert's In plus its effects' latency),
//! so its sources wait `In`, and its output waits until it reaches the latest of its destinations.
//! (A track that plays into two destinations lining up at different times reaches the earlier one
//! late by the difference: only bus chains of different depths with lookahead effects do that.)
//!
//! The plan is made with its delay lines on the UI side and swapped in whole: the audio thread
//! never allocates.

use crate::mixer::{MASTER, MIXER_TRACKS, Routing};

/// A stereo delay of a fixed number of frames.
pub struct Delay {
    frames: usize,
    line: [Vec<f32>; 2],
    position: usize,
    /// Frames since something other than silence went in (the line is silent once it reaches `frames`).
    quiet: usize,
}

impl Delay {
    pub fn new(frames: usize) -> Self {
        Self { frames, line: [vec![0.0; frames], vec![0.0; frames]], position: 0, quiet: frames }
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Still has sound on the way out.
    pub fn busy(&self) -> bool {
        self.quiet < self.frames
    }

    /// Delays the block in place.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let [line_l, line_r] = &mut self.line;

        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (in_l, in_r) = (*l, *r);
            *l = line_l[self.position];
            *r = line_r[self.position];
            line_l[self.position] = in_l;
            line_r[self.position] = in_r;
            self.position += 1;

            if self.position == self.frames {
                self.position = 0;
            }

            self.quiet = if in_l != 0.0 || in_r != 0.0 { 0 } else { (self.quiet + 1).min(self.frames) };
        }
    }
}

/// Every track's delays.
pub struct Compensation {
    /// What a track's own sources (channels, clips, previews) wait, by mixer track.
    pub input: Vec<Option<Delay>>,
    /// What a track's output waits before reaching the tracks it plays into, by mixer track.
    pub output: Vec<Option<Delay>>,
    /// How long the metronome waits, and how late everything is heard: frames.
    pub total: usize,
}

impl std::fmt::Debug for Compensation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Compensation({} frames)", self.total)
    }
}

impl Default for Compensation {
    fn default() -> Self {
        Self::plan(&[0; MIXER_TRACKS], &Routing::default())
    }
}

impl Compensation {
    /// The delays for these latencies (each track's effects' together, in frames). Allocates.
    pub fn plan(latency: &[usize; MIXER_TRACKS], routing: &Routing) -> Self {
        let (input, output, total) = Self::delays(latency, routing);
        let line = |frames: usize| (frames > 0).then(|| Delay::new(frames));

        Self { input: input.iter().map(|&f| line(f)).collect(), output: output.iter().map(|&f| line(f)).collect(), total }
    }

    /// Each track's input and output delays, and the total, in frames.
    pub fn delays(latency: &[usize; MIXER_TRACKS], routing: &Routing) -> ([usize; MIXER_TRACKS], [usize; MIXER_TRACKS], usize) {
        let mut lines_up = [0usize; MIXER_TRACKS];

        // Inserts run after everything that plays into them, so each one's input is settled first.
        for &track in routing.order() {
            let out = lines_up[track] + latency[track];

            for &destination in routing.sends(track) {
                lines_up[destination] = lines_up[destination].max(out);
            }
        }

        let mut output = [0usize; MIXER_TRACKS];

        for &track in routing.order() {
            let out = lines_up[track] + latency[track];
            let latest = routing.sends(track).iter().map(|&d| lines_up[d]).max().unwrap_or(out);
            output[track] = latest.saturating_sub(out);
        }

        (lines_up, output, lines_up[MASTER] + latency[MASTER])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_reaches_the_master_together() {
        // Insert 1 has a 3000-frame effect; 2 doesn't; both play to the master.
        let mut latency = [0; MIXER_TRACKS];
        latency[1] = 3000;
        let (input, output, total) = Compensation::delays(&latency, &Routing::default());
        assert_eq!(total, 3000);
        assert_eq!((input[1], output[1]), (0, 0), "the slow track goes straight through");
        assert_eq!((input[2], output[2]), (0, 3000), "the others wait for it");
        assert_eq!(input[MASTER], 3000, "a preview into the master waits too");

        // 1 -> bus 5 (with a 100-frame effect) -> master; 2 -> master. A limiter of 50 on the master.
        let routing = Routing::default().with_send(1, 5, true).unwrap().with_send(1, MASTER, false).unwrap();
        latency[5] = 100;
        latency[MASTER] = 50;
        let (input, output, total) = Compensation::delays(&latency, &routing);
        assert_eq!(input[5], 3000, "the bus's own sources wait for what comes from 1");
        assert_eq!(output[1], 0);
        assert_eq!(output[5], 0, "the bus is the slowest path to the master");
        assert_eq!(output[2], 3100);
        assert_eq!(total, 3150);

        // No latency anywhere: no delays at all.
        let none = Compensation::plan(&[0; MIXER_TRACKS], &Routing::default());
        assert!(none.input.iter().chain(&none.output).all(Option::is_none) && none.total == 0);
    }

    #[test]
    fn a_delay_delays_and_knows_when_it_has_emptied() {
        let mut delay = Delay::new(3);
        let (mut l, mut r) = ([1.0, 2.0, 0.0, 0.0], [-1.0, -2.0, 0.0, 0.0]);
        delay.process(&mut l, &mut r);
        assert_eq!(l, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(r, [0.0, 0.0, 0.0, -1.0]);
        assert!(delay.busy(), "the 2 is still inside");
        let (mut l, mut r) = ([0.0; 2], [0.0; 2]);
        delay.process(&mut l, &mut r);
        assert_eq!(l, [2.0, 0.0]);
        assert!(!delay.busy(), "three quiet frames went in after it");
    }
}
