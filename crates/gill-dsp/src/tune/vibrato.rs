//! Separates a sung vibrato from the note it swings around, one pitch estimate (hop) at a time.
//!
//! The pitch is smoothed a little and its turning points found with a hysteresis that grows with
//! the swing. After a cycle and a half of regular swings (3.5-9 Hz, 10-100 cents peak to peak,
//! steady, centred on a note rather than trilling between two) the tracker locks: the note's centre
//! is then the mean pitch over the last full vibrato period, and the vibrato is the pitch minus it.
//! The lock lets go when the pitch leaves the band it swings in, a swing comes late or irregular,
//! or the note ends; the caller is told the vibrato at that moment, to keep the output continuous.

use super::scales::nearest_allowed_note;

#[derive(Clone, Copy, Debug, Default)]
pub struct Split {
    /// Pitch without the vibrato (the pitch itself when not locked).
    pub centre: f32,
    /// Pitch minus centre: 0 when not locked.
    pub vibrato: f32,
    pub locked: bool,
    /// The lock was released on this hop.
    pub released: bool,
    /// The vibrato this hop would have had if the lock had held.
    pub released_vibrato: f32,
}

#[derive(Clone, Copy, Default)]
struct Extremum {
    hop: i64,
    value: f32,
    peak: bool,
}

const MAX_EXTREMA: i64 = 8;
const HISTORY: usize = 512; // hops (~1.4 s): longer than any vibrato period
const HISTORY_MASK: i64 = HISTORY as i64 - 1;
const MAX_OUTLIER_HOPS: i32 = 12; // ~32 ms: an octave drop lasting longer is a real leap

pub struct VibratoTracker {
    hop_seconds: f64,
    smoothing: f32,
    fade_step: f32,
    history: [f32; HISTORY],
    history_hops: [i64; HISTORY],
    count: i64,
    smoothed: f32,
    direction: i32,
    candidate_high: f32,
    candidate_low: f32,
    candidate_high_hop: i64,
    candidate_low_hop: i64,
    extrema: [Extremum; MAX_EXTREMA as usize],
    extrema_count: i64,
    locked: bool,
    fade: f32,
    scatter: f32,
    outlier_hops: i32,
}

impl VibratoTracker {
    pub fn new(hop_seconds: f64) -> Self {
        let mut tracker = Self {
            hop_seconds,
            smoothing: (1.0 - (-hop_seconds / 0.005).exp()) as f32,
            fade_step: (hop_seconds / 0.08) as f32,
            history: [0.0; HISTORY],
            history_hops: [-1; HISTORY],
            count: 0,
            smoothed: 0.0,
            direction: 0,
            candidate_high: 0.0,
            candidate_low: 0.0,
            candidate_high_hop: 0,
            candidate_low_hop: 0,
            extrema: [Extremum::default(); MAX_EXTREMA as usize],
            extrema_count: 0,
            locked: false,
            fade: 0.0,
            scatter: 0.0,
            outlier_hops: 0,
        };
        tracker.reset();
        tracker
    }

    /// A new note (or a long gap): forget everything.
    pub fn reset(&mut self) {
        self.count = 0;
        self.smoothed = 0.0;
        self.direction = 0;
        self.extrema_count = 0;
        self.locked = false;
        self.fade = 0.0;
        self.scatter = 0.0;
        self.outlier_hops = 0;
        self.history_hops.fill(-1);
    }

    fn ext(&self, back: i64) -> Extremum {
        self.extrema[((self.extrema_count - back).rem_euclid(MAX_EXTREMA)) as usize]
    }

    fn slot(hop: i64) -> usize {
        (hop & HISTORY_MASK) as usize
    }

    /// One voiced estimate: `note` the detected pitch (fractional MIDI note), `mask` the allowed
    /// notes, `hop` the hops since the engine started (so gaps are timed right).
    pub fn push(&mut self, note: f32, hop: i64, mask: u16) -> Split {
        let mut out = Split { centre: note, ..Split::default() };

        // An octave error of the detector (a breathy voice read an octave low for a few hops): leave
        // it out, so it can't release the lock or pass for a swing; if it lasts it's a real leap.
        if self.count > 0 && (note - self.smoothed + 12.0).abs() < 1.0 {
            self.outlier_hops += 1;

            if self.outlier_hops <= MAX_OUTLIER_HOPS {
                if self.locked {
                    out.centre = self.mean_over_period(hop - 1);
                    out.locked = true;
                }

                return out;
            }

            if self.locked {
                self.release(&mut out, note, hop);
            }

            let (released, released_vibrato) = (out.released, out.released_vibrato);
            self.reset();
            let mut out = self.push(note, hop, mask);
            out.released = released;
            out.released_vibrato = released_vibrato;
            return out;
        }

        self.outlier_hops = 0;

        if self.count == 0 {
            self.smoothed = note;
        } else {
            self.smoothed += self.smoothing * (note - self.smoothed);
        }

        // The estimates' own scatter, from their second difference.
        if self.count >= 2 && self.history_hops[Self::slot(hop - 1)] == hop - 1 && self.history_hops[Self::slot(hop - 2)] == hop - 2 {
            let bend = (note - 2.0 * self.history[Self::slot(hop - 1)] + self.history[Self::slot(hop - 2)]).abs();
            self.scatter += 0.05 * (0.5 * bend.min(0.5) - self.scatter);
        }

        self.history[Self::slot(hop)] = note;
        self.history_hops[Self::slot(hop)] = hop;
        self.count += 1;

        // While locked: leaving the band (by more than a third of its width) starts a move to another
        // note, and a swing that doesn't turn around in time means the vibrato has stopped.
        if self.locked {
            let peak = self.last_of_type(true);
            let trough = self.last_of_type(false);
            let width = peak.value - trough.value;
            let margin = 0.15f32.max(0.35 * width);
            let half_period = (self.ext(1).hop - self.ext(2).hop).max(self.ext(2).hop - self.ext(3).hop) as f32;
            let outside = self.smoothed > peak.value + margin || self.smoothed < trough.value - margin;
            let late = (hop - self.ext(1).hop) as f32 > 2.0 * half_period + 6.0;

            if outside || late {
                self.release(&mut out, note, hop);
            }
        }

        self.detect_turn(hop, mask, &mut out, note);

        if self.locked {
            self.fade = (self.fade + self.fade_step).min(1.0);
            out.centre = note - self.fade * (note - self.mean_over_period(hop));
            out.vibrato = note - out.centre;
            out.locked = true;
        }

        out
    }

    fn last_of_type(&self, peak: bool) -> Extremum {
        let mut i = self.extrema_count - 1;

        while i >= (self.extrema_count - MAX_EXTREMA).max(0) {
            let e = self.extrema[(i % MAX_EXTREMA) as usize];

            if e.peak == peak {
                return e;
            }

            i -= 1;
        }

        self.ext(1)
    }

    fn period_hops(&self) -> i64 {
        if self.locked && self.extrema_count >= 3 { self.ext(1).hop - self.ext(3).hop } else { 0 }
    }

    fn mean_over_period(&self, hop: i64) -> f32 {
        // Two periods when there are: one spurious turn then shortens the span only a little.
        let span = if self.locked && self.extrema_count >= 5 { self.ext(1).hop - self.ext(5).hop } else { self.period_hops() }.max(1);
        let (mut sum, mut n) = (0.0f64, 0);

        for h in hop - span + 1..=hop {
            if self.history_hops[Self::slot(h)] == h {
                sum += self.history[Self::slot(h)] as f64;
                n += 1;
            }
        }

        if n > 0 { (sum / n as f64) as f32 } else { self.history[Self::slot(hop)] }
    }

    fn release(&mut self, out: &mut Split, note: f32, hop: i64) {
        out.released = true;
        out.released_vibrato = self.fade * (note - self.mean_over_period(hop));
        self.locked = false;
        self.fade = 0.0;

        // Start over: what follows is another note, or a vibrato that has to prove itself again.
        self.extrema_count = 0;
        self.direction = 0;
        self.candidate_high = self.smoothed;
        self.candidate_low = self.smoothed;
        self.candidate_high_hop = hop;
        self.candidate_low_hop = hop;
    }

    fn detect_turn(&mut self, hop: i64, mask: u16, out: &mut Split, note: f32) {
        if self.direction == 0 && self.extrema_count == 0 && self.count == 1 {
            self.candidate_high = self.smoothed;
            self.candidate_low = self.smoothed;
            self.candidate_high_hop = hop;
            self.candidate_low_hop = hop;
            return;
        }

        if self.smoothed > self.candidate_high {
            self.candidate_high = self.smoothed;
            self.candidate_high_hop = hop;
        }

        if self.smoothed < self.candidate_low {
            self.candidate_low = self.smoothed;
            self.candidate_low_hop = hop;
        }

        // A turn has to beat the estimates' scatter, and a quarter of the last swing.
        let last_width = if self.extrema_count >= 2 { (self.ext(1).value - self.ext(2).value).abs() } else { 0.0 };
        let hysteresis = 0.04f32.max(1.5 * self.scatter).max(0.25 * last_width.min(1.0));

        if self.direction >= 0 && self.candidate_high - self.smoothed > hysteresis && self.candidate_high_hop < hop {
            let e = Extremum { hop: self.candidate_high_hop, value: self.candidate_high, peak: true };

            if self.add_extremum(e, mask, out, note, hop) {
                self.direction = -1;
                self.candidate_low = self.smoothed;
                self.candidate_low_hop = hop;
            }
        } else if self.direction <= 0 && self.smoothed - self.candidate_low > hysteresis && self.candidate_low_hop < hop {
            let e = Extremum { hop: self.candidate_low_hop, value: self.candidate_low, peak: false };

            if self.add_extremum(e, mask, out, note, hop) {
                self.direction = 1;
                self.candidate_high = self.smoothed;
                self.candidate_high_hop = hop;
            }
        }
    }

    /// False when the turn was taken for noise and forgotten (the swing before it carries on).
    fn add_extremum(&mut self, e: Extremum, mask: u16, out: &mut Split, note: f32, hop: i64) -> bool {
        self.extrema[(self.extrema_count % MAX_EXTREMA) as usize] = e;
        self.extrema_count += 1;

        if self.extrema_count < 3 {
            return true;
        }

        let (c, b, a) = (self.ext(1), self.ext(2), self.ext(3));
        let half_a = (b.hop - a.hop) as f64 * self.hop_seconds;
        let half_b = (c.hop - b.hop) as f64 * self.hop_seconds;
        let width_a = (b.value - a.value).abs();
        let width_b = (c.value - b.value).abs();

        if self.locked {
            // Looser while locked: a real vibrato drifts in rate and width.
            let keeps =
                half_b > 0.045 && half_b < 0.18 && width_b > 0.05 && width_b < 1.3 && width_b < 3.0 * width_a && width_b > width_a / 3.0;

            if keeps {
                return true;
            }

            // A swing too quick or small for a vibrato, inside one, is a wobble of breath noise:
            // forget it and the turn it started from, and carry on with the swing they interrupted.
            let wobble = half_b < 0.045 || width_b < 0.05 || width_b < width_a / 3.0;

            if wobble && self.extrema_count >= 5 {
                let start = b;
                self.extrema_count -= 2;

                if start.peak {
                    self.direction = 1;
                    self.candidate_high = start.value.max(self.smoothed);
                    self.candidate_high_hop = if start.value >= self.smoothed { start.hop } else { hop };
                } else {
                    self.direction = -1;
                    self.candidate_low = start.value.min(self.smoothed);
                    self.candidate_low_hop = if start.value <= self.smoothed { start.hop } else { hop };
                }

                return false;
            }

            self.release(out, note, hop);
            return true;
        }

        // 3.5-9 Hz (half periods of 55-143 ms), 10 to 100 cents peak to peak, steady. A trill's
        // centre sits between two notes, so the centre has to be about as close to a note as the
        // extremes are.
        let rate = half_a > 0.055 && half_a < 0.143 && half_b > 0.055 && half_b < 0.143 && half_b < 1.67 * half_a && half_b > 0.6 * half_a;
        let width = width_a > 0.1 && width_a < 1.0 && width_b > 0.1 && width_b < 1.0 && width_b < 2.0 * width_a && width_b > 0.5 * width_a;

        if !(rate && width) {
            return true;
        }

        let centre = 0.25 * (a.value + 2.0 * b.value + c.value);
        let distance = |n: f32| {
            let nearest = nearest_allowed_note(n, mask);
            if nearest < 0 { 0.0 } else { (n - nearest as f32).abs() }
        };

        if distance(centre) > 0.5 * (distance(b.value) + distance(c.value)) + 0.25 {
            return true;
        }

        self.locked = true;
        self.fade = 0.0;
        true
    }
}
