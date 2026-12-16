//! The pitch corrector: Gill-Tune's engine (Studio mode of SnapTune's, by Nico Fernandez, AGPLv3,
//! ported to Rust).
//!
//! Per sample:
//! 1. A YIN detector runs every hop on a high-passed mono sum and gives period and voicing.
//! 2. The note is snapped to the nearest allowed note; the correction (in semitones) follows it
//!    at the retune speed. A vibrato tracker finds the note's centre under a sung vibrato, so the
//!    target is chosen from that centre (and the vibrato kept). Note changes and onsets glide along
//!    an S-curve (critically damped, as in the Fujisaki model of pitch contours).
//! 3. Pitch marks are placed one period apart on the input, each where its cycle best matches the
//!    last, pulled toward the waveform peaks.
//! 4. TD-PSOLA: two-period Hann grains centred on the marks are overlap-added at the corrected
//!    spacing. The grains aren't resampled, so the formants stay put (unless Formant moves them).
//!
//! The engine runs a fixed 3 periods of the lowest detectable pitch (plus a few hops of look-ahead)
//! behind the input: that's its latency, reported for delay compensation.

use super::detector::PitchDetector;
use super::scales::{choose_target_note, pitch_class_mask};
use super::vibrato::VibratoTracker;

const LOWEST_HZ: f64 = 65.0;
const TRACK_CAPACITY: i64 = 512; // power of two
const MARK_CAPACITY: i64 = 4096; // power of two
const WINDOW_TABLE: usize = 2048;
const MAX_FORMANT: f32 = 5.0;

// Per-hop limits of the pitch tracking (a hop is 2.7 ms at every sample rate).
const MAX_BRIDGED_HOPS: i32 = 15;
const MAX_GUARDED_HOPS: i32 = 12;
const MAX_HELD_HOPS: i32 = 15;
const STEADY_HOPS_NEEDED: i32 = 8;
const SETTLE_MS: f64 = 20.0;
const WIDEST_GLIDED_JUMP: f32 = 9.5;
const LOOKAHEAD_HOPS: i64 = 6;
const NOTE_HYSTERESIS: f32 = 0.12;

// Grain offsets (see emit_grain).
const QUIET_LEVEL: f64 = 1.0e-4;
const VOICE_RELEASE: f64 = 0.3;
const MAX_REALIGN: f64 = 0.08;
const OFFSET_HOLD_SECONDS: f64 = 0.02;

/// Lowest and highest pitch of each voice type: Soprano, Alto / Tenor, Low Male, Instrument.
const VOICE_RANGES: [(f32, f32); 4] = [(110.0, 1400.0), (75.0, 1000.0), (65.0, 600.0), (65.0, 1600.0)];

// 12-point Kaiser-windowed sinc (beta 5) for reading between samples, linearly interpolated
// between 256 phases.
const SINC_TAPS: usize = 12;
const SINC_PHASES: usize = 256;
const SINC_REACH_AHEAD: i64 = (SINC_TAPS / 2) as i64;

/// What the engine does, in real units.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub key: i32,
    /// Index into [`super::scales::SCALE_NAMES`].
    pub scale: usize,
    /// Time to reach the target note; 0 = instant ("hard tune").
    pub retune_ms: f32,
    /// Time to move to the next note; never shorter than the retune time (0 = follow it).
    pub transition_ms: f32,
    /// 0..1: relaxes the correction on held notes.
    pub humanize: f32,
    /// 0..1: how much of the pitch error is corrected.
    pub amount: f32,
    pub formant_semitones: f32,
    /// 0..1 dry/wet.
    pub mix: f32,
    /// 0..1: higher accepts breathier, noisier input as pitched.
    pub tracking: f32,
    /// Index into the voice ranges: Soprano, Alto / Tenor, Low Male, Instrument.
    pub voice: usize,
    pub reference_hz: f32,
    /// 0..2: how much of the singer's own vibrato is kept on the tuned note.
    pub vibrato_depth: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            key: 0,
            scale: 0,
            retune_ms: 20.0,
            transition_ms: 0.0,
            humanize: 0.0,
            amount: 1.0,
            formant_semitones: 0.0,
            mix: 1.0,
            tracking: 0.5,
            voice: 1,
            reference_hz: 440.0,
            vibrato_depth: 1.0,
        }
    }
}

/// One hop's pitch, for the tuner display.
#[derive(Clone, Copy, Debug, Default)]
pub struct PitchFrame {
    /// Detected pitch, fractional MIDI note.
    pub input_note: f32,
    /// Pitch after correction.
    pub output_note: f32,
    pub target_note: i32,
    pub voiced: bool,
}

#[derive(Clone, Copy, Default)]
struct TrackEntry {
    time: f64,
    period: f32,
    correction: f32,
    voiced: bool,
}

#[derive(Clone, Copy, Default)]
struct TrackSample {
    period: f32,
    correction: f32,
    voiced: bool,
}

#[derive(Clone, Copy, Default)]
struct Mark {
    position: f64,
    period: f32,
    voiced: bool,
}

#[derive(Clone, Copy, Default)]
struct Glide {
    offset: f32,   // semitones
    velocity: f32, // semitones per second
}

/// A linear ramp to each new target (as JUCE's SmoothedValue).
struct Ramp {
    current: f32,
    target: f32,
    step: f32,
    steps: i32,
    left: i32,
}

impl Ramp {
    fn new(steps: i32, value: f32) -> Self {
        Self { current: value, target: value, step: 0.0, steps: steps.max(1), left: 0 }
    }

    fn set_target(&mut self, target: f32) {
        if target == self.target {
            return;
        }

        self.target = target;
        self.left = self.steps;
        self.step = (target - self.current) / self.steps as f32;
    }

    fn next(&mut self) -> f32 {
        if self.left <= 0 {
            return self.target;
        }

        self.left -= 1;
        self.current = if self.left > 0 { self.current + self.step } else { self.target };
        self.current
    }
}

pub struct TuneEngine {
    pub settings: Settings,
    sample_rate: f64,
    max_period: i64,
    hop: i64,
    latency: i64,
    unvoiced_period: i64,
    schedule_ahead: i64,

    ring_size: i64,
    ring_mask: i64,
    input_ring: [Vec<f32>; 2],
    output_ring: [Vec<f32>; 2],
    detection_ring: Vec<f32>,
    peak_ring: Vec<f32>,
    write_pos: i64,

    hp_coeff: f32,
    hp_last_in: f32,
    hp_last_out: f32,
    lp_coeff: f32,
    lp_state: f32,

    detector: PitchDetector,
    frame: Vec<f32>,
    recent_periods: [f32; 3],
    recent_count: i32,
    estimate_delay: f64,
    steady_hops: i32,
    guarded_hops: i32,
    bridged_hops: i32,
    detected_voiced: bool,
    detected_unvoiced_hops: i32,
    corrected_count: i64,
    anchor_period: f32,
    typical_aperiodicity: f32,

    was_voiced: bool,
    current_target: i32,
    correction: f32,
    note_correction: f32,
    last_wanted: f32,
    glide: Glide,
    settle: Glide,
    glide_ms: f64,
    kept_vibrato: f32,
    note_age: f32,
    vibrato: VibratoTracker,
    hop_count: i64,
    onset_candidate: f32,
    last_input_note: f32,
    unvoiced_hops: i32,
    track: Vec<TrackEntry>,
    track_count: i64,
    last_track_time: f64,
    stamp_period: f32,

    marks: Vec<Mark>,
    mark_count: i64,
    mark_polarity: f32,
    checked_mark: i64,
    checked_period: f64,
    checked_spacing: f64,
    longer_since: f64,
    cycle_scratch: Vec<f32>,
    cycle_energy: Vec<f64>,

    synthesis_time: f64,
    last_centre: f64,
    last_source: f64,
    last_step: f64,
    last_source_mark: i64,
    last_grain_voiced: bool,
    last_voiced_centre: f64,
    last_voiced_period: f64,
    voice_level: f64,
    formant_stretch: f64,
    window_table: Vec<f32>,
    sinc_table: Vec<f32>,
    mix: Ramp,

    /// The latest hop's pitch, for the tuner display.
    pub last_frame: PitchFrame,
}

fn make_sinc_table() -> Vec<f32> {
    let mut table = vec![0.0f32; (SINC_PHASES + 1) * SINC_TAPS];
    let beta = 5.0f64;
    let bessel = |x: f64| {
        let (mut sum, mut term) = (1.0f64, 1.0f64);

        for k in 1..32 {
            let h = x / (2.0 * k as f64);
            term *= h * h;
            sum += term;
        }

        sum
    };

    for phase in 0..=SINC_PHASES {
        let frac = phase as f64 / SINC_PHASES as f64;
        let mut weights = [0.0f64; SINC_TAPS];
        let mut total = 0.0;

        for (i, weight) in weights.iter_mut().enumerate() {
            let t = (i as f64 - (SINC_TAPS / 2 - 1) as f64) - frac;
            let edge = t / (SINC_TAPS / 2) as f64;
            let window = bessel(beta * (1.0 - edge * edge).max(0.0).sqrt()) / bessel(beta);
            let pi_t = std::f64::consts::PI * t;
            *weight = if t.abs() < 1.0e-12 { 1.0 } else { pi_t.sin() / pi_t } * window;
            total += *weight;
        }

        for (i, weight) in weights.iter().enumerate() {
            table[phase * SINC_TAPS + i] = (weight / total) as f32;
        }
    }

    table
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sums = [0.0f32; 8];
    let chunks = a.len() / 8;

    for c in 0..chunks {
        for j in 0..8 {
            sums[j] += a[c * 8 + j] * b[c * 8 + j];
        }
    }

    for i in chunks * 8..a.len() {
        sums[0] += a[i] * b[i];
    }

    ((sums[0] + sums[1]) + (sums[2] + sums[3])) + ((sums[4] + sums[5]) + (sums[6] + sums[7]))
}

/// The engine's latency at `sample_rate`: 3 periods of the lowest pitch, plus the look-ahead.
pub fn latency_at(sample_rate: f64) -> usize {
    let max_period = (sample_rate / LOWEST_HZ).ceil() as i64;
    let hop = ((sample_rate / 375.0).round() as i64).max(32);
    (3 * max_period + LOOKAHEAD_HOPS * hop) as usize
}

impl TuneEngine {
    /// Allocates everything for `sample_rate`.
    pub fn new(sample_rate: f64, settings: Settings) -> Self {
        let max_period = (sample_rate / LOWEST_HZ).ceil() as i64;
        let hop = ((sample_rate / 375.0).round() as i64).max(32);
        let unvoiced_period = (sample_rate / 200.0).round() as i64;
        // The correction runs LOOKAHEAD_HOPS behind the detector; the latency grows by as much so
        // the grains read corrections that have been computed.
        let latency = 3 * max_period + LOOKAHEAD_HOPS * hop;
        let detector = PitchDetector::new(max_period as usize, max_period as usize + 2);
        let frame_size = detector.frame_size() as i64;
        let ring_size = ((latency + 4 * max_period + frame_size + 1024).max(1) as u64).next_power_of_two() as i64;
        let cycle = (3 * max_period + 8) as usize;
        let window_table = (0..WINDOW_TABLE + 2)
            .map(|i| (0.5 * (1.0 + (std::f64::consts::PI * (i as f64 / WINDOW_TABLE as f64).min(1.0)).cos())) as f32)
            .collect();

        let mut engine = Self {
            settings,
            sample_rate,
            max_period,
            hop,
            latency,
            unvoiced_period,
            schedule_ahead: (1.4 * max_period as f64).ceil() as i64,
            ring_size,
            ring_mask: ring_size - 1,
            input_ring: [vec![0.0; ring_size as usize], vec![0.0; ring_size as usize]],
            output_ring: [vec![0.0; ring_size as usize], vec![0.0; ring_size as usize]],
            detection_ring: vec![0.0; ring_size as usize],
            peak_ring: vec![0.0; ring_size as usize],
            write_pos: 0,
            hp_coeff: (-std::f64::consts::TAU * 50.0 / sample_rate).exp() as f32,
            hp_last_in: 0.0,
            hp_last_out: 0.0,
            lp_coeff: (-std::f64::consts::TAU * 1500.0 / sample_rate).exp() as f32,
            lp_state: 0.0,
            frame: vec![0.0; frame_size as usize],
            detector,
            recent_periods: [0.0; 3],
            recent_count: 0,
            estimate_delay: 0.0,
            steady_hops: 0,
            guarded_hops: 0,
            bridged_hops: 0,
            detected_voiced: false,
            detected_unvoiced_hops: 0,
            corrected_count: 0,
            anchor_period: 0.0,
            typical_aperiodicity: 0.0,
            was_voiced: false,
            current_target: -1,
            correction: 0.0,
            note_correction: 0.0,
            last_wanted: 0.0,
            glide: Glide::default(),
            settle: Glide::default(),
            glide_ms: 0.0,
            kept_vibrato: 0.0,
            note_age: 0.0,
            vibrato: VibratoTracker::new(hop as f64 / sample_rate),
            hop_count: 0,
            onset_candidate: 0.0,
            last_input_note: 0.0,
            unvoiced_hops: 0,
            track: vec![TrackEntry::default(); TRACK_CAPACITY as usize],
            track_count: 0,
            last_track_time: 0.0,
            stamp_period: 0.0,
            marks: vec![Mark::default(); MARK_CAPACITY as usize],
            mark_count: 0,
            mark_polarity: 1.0,
            checked_mark: -1,
            checked_period: 0.0,
            checked_spacing: 0.0,
            longer_since: -1.0,
            cycle_scratch: vec![0.0; cycle],
            cycle_energy: vec![0.0; cycle + 1],
            synthesis_time: 0.0,
            last_centre: 0.0,
            last_source: 0.0,
            last_step: 0.0,
            last_source_mark: -1,
            last_grain_voiced: false,
            last_voiced_centre: 0.0,
            last_voiced_period: 240.0,
            voice_level: 0.0,
            formant_stretch: 1.0,
            window_table,
            sinc_table: make_sinc_table(),
            mix: Ramp::new((sample_rate * 0.03).floor() as i32, settings.mix),
            last_frame: PitchFrame::default(),
        };
        engine.reset();
        engine
    }

    /// Frames the output runs behind the input.
    pub fn latency(&self) -> usize {
        self.latency as usize
    }

    /// Forgets all sound and pitch history.
    pub fn reset(&mut self) {
        for ring in self.input_ring.iter_mut().chain(self.output_ring.iter_mut()) {
            ring.fill(0.0);
        }

        self.detection_ring.fill(0.0);
        self.peak_ring.fill(0.0);
        self.write_pos = 0;
        self.hp_last_in = 0.0;
        self.hp_last_out = 0.0;
        self.lp_state = 0.0;
        self.recent_count = 0;
        self.steady_hops = 0;
        self.guarded_hops = 0;
        self.bridged_hops = 0;
        self.detected_voiced = false;
        self.detected_unvoiced_hops = MAX_HELD_HOPS + 1;
        self.corrected_count = 0;
        self.anchor_period = 0.0;
        self.typical_aperiodicity = 0.0;

        self.was_voiced = false;
        self.current_target = -1;
        self.correction = 0.0;
        self.note_correction = 0.0;
        self.last_wanted = 0.0;
        self.glide = Glide::default();
        self.settle = Glide::default();
        self.glide_ms = 0.0;
        self.kept_vibrato = 0.0;
        self.vibrato.reset();
        self.hop_count = 0;
        self.onset_candidate = 0.0;
        self.note_age = 0.0;
        self.last_input_note = 0.0;
        self.unvoiced_hops = MAX_HELD_HOPS + 1;
        self.track_count = 0;
        self.last_track_time = -1.0e12;
        self.stamp_period = 0.5 * self.max_period as f32;

        self.mark_count = 0;
        self.mark_polarity = 1.0;
        self.checked_mark = -1;
        self.longer_since = -1.0;

        self.synthesis_time = 0.0;
        self.last_centre = -(self.unvoiced_period as f64);
        self.last_source = -(self.unvoiced_period as f64);
        self.last_step = self.unvoiced_period as f64;
        self.last_source_mark = -1;
        self.last_grain_voiced = false;
        self.last_voiced_centre = -1.0e12;
        self.voice_level = 0.0;
        self.last_frame = PitchFrame::default();
    }

    fn slot(&self, index: i64) -> usize {
        (index & self.ring_mask) as usize
    }

    /// Processes a stereo block in place.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let s = self.settings;
        self.formant_stretch = 2f64.powf((s.formant_semitones.clamp(-MAX_FORMANT, MAX_FORMANT) / 12.0) as f64);
        self.mix.set_target(s.mix.clamp(0.0, 1.0));

        for i in 0..left.len().min(right.len()) {
            let slot = self.slot(self.write_pos);
            let (l, r) = (left[i], right[i]);
            self.input_ring[0][slot] = l;
            self.input_ring[1][slot] = r;
            let mono = 0.5 * (l + r);

            let high_passed = self.hp_coeff * (self.hp_last_out + mono - self.hp_last_in);
            self.hp_last_in = mono;
            self.hp_last_out = high_passed;
            self.lp_state = high_passed + self.lp_coeff * (self.lp_state - high_passed);
            self.detection_ring[slot] = high_passed;
            self.peak_ring[slot] = self.lp_state;
            self.write_pos += 1;

            if self.write_pos % self.hop == 0 && self.write_pos >= self.frame.len() as i64 {
                self.analyse_hop();
            }

            let wet = self.studio_sample();

            // The dry signal is delayed by the latency so Mix stays aligned.
            let dry_index = self.write_pos - 1 - self.latency;
            let mix = self.mix.next();
            let dry = |ring: &Vec<f32>| if dry_index >= 0 { ring[(dry_index & self.ring_mask) as usize] } else { 0.0 };
            let (dry_l, dry_r) = (dry(&self.input_ring[0]), dry(&self.input_ring[1]));
            left[i] = dry_l + mix * (wet[0] - dry_l);
            right[i] = dry_r + mix * (wet[1] - dry_r);
        }
    }

    fn studio_sample(&mut self) -> [f32; 2] {
        // The output sample is the input `latency` samples ago.
        let now = self.write_pos - 1 - self.latency;

        // Place marks only as far ahead as synthesis needs them.
        let recent_period = if self.mark_count > 0 && self.mark_at(self.mark_count - 1).voiced {
            self.mark_at(self.mark_count - 1).period as f64
        } else {
            0.0
        };
        let horizon =
            (self.write_pos - 2).min(now + self.schedule_ahead + self.hop + (3.0 * recent_period.max(self.unvoiced_period as f64)) as i64);
        self.generate_marks(horizon);

        if now < 0 {
            return [0.0; 2];
        }

        while self.synthesis_time - now as f64 <= self.schedule_ahead as f64 {
            self.emit_grain(now);
        }

        let out = self.slot(now);
        let wet = [self.output_ring[0][out], self.output_ring[1][out]];
        self.output_ring[0][out] = 0.0;
        self.output_ring[1][out] = 0.0;
        wet
    }

    // ---------------------------------------------------------------------------------------------
    // Pitch tracking

    fn analyse_hop(&mut self) {
        let frame_size = self.frame.len() as i64;
        let first = self.write_pos - frame_size;

        for i in 0..frame_size {
            self.frame[i as usize] = self.detection_ring[((first + i) & self.ring_mask) as usize];
        }

        let s = self.settings;
        let (low_hz, high_hz) = VOICE_RANGES[s.voice.min(VOICE_RANGES.len() - 1)];
        let min_period = (self.sample_rate / high_hz as f64) as f32;
        let max_period_for_voice = (self.max_period as f32).min((self.sample_rate / low_hz as f64) as f32);
        let tracking = s.tracking.clamp(0.0, 1.0);
        let voiced_threshold = 0.14 + 0.36 * tracking;
        let pick_threshold = 0.15f32.min(voiced_threshold);
        let window = self.max_period;

        let tracked = if self.bridged_hops > 0 { self.anchor_period } else { self.stamp_period };
        let result = self.detector.analyse(
            &self.frame,
            min_period,
            max_period_for_voice,
            pick_threshold,
            window as usize,
            if self.detected_voiced { tracked } else { 0.0 },
        );

        // Hysteresis on the level gate and the periodicity threshold keeps the voicing decision from
        // chattering at the ends of notes. The gate only ignores near-silence (-76 dBFS).
        let gate = if self.detected_voiced { 0.0001 } else { 0.00016 };
        let aperiodicity_limit = if self.detected_voiced { voiced_threshold + 0.1 } else { voiced_threshold };
        let mut voiced = result.period > 0.0 && result.rms > gate && result.aperiodicity < aperiodicity_limit;
        let mut period = result.period;
        let mut period_aperiodicity = result.aperiodicity;
        let mut bridged = false;

        // Pitch continuity: during a note, a frame that still dips at the tracked period is the voice
        // even if breath or room sound push it a little over the limit (for ~40 ms at most).
        if !voiced
            && self.detected_voiced
            && self.bridged_hops < MAX_BRIDGED_HOPS
            && result.rms > gate
            && result.tracked_period > 0.0
            && result.tracked_aperiodicity < aperiodicity_limit + 0.2
        {
            voiced = true;
            bridged = true;
            period = result.tracked_period;
            period_aperiodicity = result.tracked_aperiodicity;
        }

        self.bridged_hops = if bridged { self.bridged_hops + 1 } else { 0 };

        // Octave jumps within a note have to beat the tracked period (held for ~32 ms at most).
        let mut jump_held = false;

        if voiced && self.detected_voiced && result.tracked_period > 0.0 {
            let (at_tracked, picked) = (result.tracked_aperiodicity, result.aperiodicity);
            let steady = self.steady_hops >= STEADY_HOPS_NEEDED;
            let up = steady && period < tracked / 1.5 && at_tracked < 0.4f32.min(picked - 0.05);
            let margin = if steady && picked > 0.06 { 0.4 } else { 0.2 };
            let down = period > 1.5 * tracked && at_tracked < (aperiodicity_limit + 0.2).min(picked + margin);
            jump_held = up || down;

            if jump_held && self.guarded_hops < MAX_GUARDED_HOPS {
                period = result.tracked_period;
                period_aperiodicity = at_tracked;
            }
        }

        self.guarded_hops = if jump_held { self.guarded_hops + 1 } else { 0 };

        // A voiced stretch's first estimate is often wrong: it waits for the next to agree within
        // 1.5 semitones. A note resuming at its pitch after a short dropout needs no proof.
        if voiced && !self.detected_voiced {
            let held = self.detected_unvoiced_hops <= MAX_HELD_HOPS;
            let resumes = held && (period / self.stamp_period).log2().abs() < 0.125;
            let confirms = self.onset_candidate > 0.0 && (period / self.onset_candidate).log2().abs() < 0.125;

            if resumes || confirms {
                self.onset_candidate = 0.0;
            } else {
                self.onset_candidate = period;
                voiced = false;
            }
        } else if !voiced {
            self.onset_candidate = 0.0;
        }

        self.estimate_delay = 0.5 * window as f64;

        if voiced {
            // A 3-point median removes isolated octave errors; it delays the estimate by one hop.
            self.estimate_delay += self.hop as f64;
            self.recent_periods = [self.recent_periods[1], self.recent_periods[2], period];
            self.recent_count = (self.recent_count + 1).min(3);

            if self.recent_count == 3 {
                let [a, b, c] = self.recent_periods;
                period = a.min(b).max(a.max(b).min(c));
            }
        } else {
            self.recent_count = 0;
            self.estimate_delay += self.hop as f64;
        }

        self.steady_hops =
            if voiced && self.detected_voiced && (period / self.stamp_period).log2().abs() < 1.0 / 24.0 { self.steady_hops + 1 } else { 0 };

        // How breathy the voice is shows only where the pitch holds still: learn it at least 10 hops
        // into a note, on a period within 10 cents of the one 8 hops before.
        let mut settled = voiced && !bridged && self.steady_hops >= STEADY_HOPS_NEEDED && self.track_count >= 9;

        for back in 1..=9 {
            if !settled {
                break;
            }

            settled = self.entry_at(self.track_count - back).voiced;
        }

        if settled && (period / self.entry_at(self.track_count - 8).period).log2().abs() < 10.0 / 1200.0 {
            self.typical_aperiodicity += 0.1 * (period_aperiodicity.min(1.0) - self.typical_aperiodicity);
        }

        if voiced && !bridged {
            self.anchor_period = period;
        }

        // YIN's estimate describes the point (W + period) / 2 back from the newest sample (plus a
        // hop for the median).
        if voiced {
            self.stamp_period = period;
        }

        self.detected_voiced = voiced;
        self.detected_unvoiced_hops = if voiced { 0 } else { (self.detected_unvoiced_hops + 1).min(MAX_HELD_HOPS + 1) };

        let time = (self.last_track_time + 1.0).max(self.write_pos as f64 - self.estimate_delay - 0.5 * self.stamp_period as f64);
        let index = (self.track_count & (TRACK_CAPACITY - 1)) as usize;
        self.track[index] = TrackEntry { time, period: if voiced { period } else { 0.0 }, correction: self.correction, voiced };
        self.last_track_time = time;
        self.track_count += 1;

        while self.corrected_count < self.track_count - LOOKAHEAD_HOPS {
            self.update_correction(self.corrected_count);
            self.corrected_count += 1;
        }
    }

    fn entry_at(&self, index: i64) -> TrackEntry {
        self.track[(index & (TRACK_CAPACITY - 1)) as usize]
    }

    fn advance_glide(glide: &mut Glide, seconds: f64, time_ms: f64) {
        if time_ms < 0.5 {
            *glide = Glide::default();
            return;
        }

        // Critically damped decay toward zero: 95 % complete after time_ms, starting and ending at rest.
        let w = 4.744 / (0.001 * time_ms);
        let decay = (-w * seconds).exp();
        let k = glide.velocity as f64 + w * glide.offset as f64;
        glide.offset = ((glide.offset as f64 + k * seconds) * decay) as f32;
        glide.velocity = ((glide.velocity as f64 - w * k * seconds) * decay) as f32;
    }

    fn note_of(&self, period: f32) -> f32 {
        (69.0 + 12.0 * (self.sample_rate / period as f64 / self.settings.reference_hz as f64).log2()) as f32
    }

    /// The correction of track entry `index`, computed a few hops after it was detected so the
    /// note choice can look at the hops that follow it.
    fn update_correction(&mut self, index: i64) {
        let entry = self.entry_at(index);
        let voiced = entry.voiced;
        let s = self.settings;
        let hop_seconds = (self.hop as f64 / self.sample_rate) as f32;
        let previous_target = self.current_target;
        let continuing_note = voiced && self.was_voiced;
        let amount = s.amount.clamp(0.0, 1.0);
        let depth = s.vibrato_depth.clamp(0.0, 2.0);
        let base_retune_ms = s.retune_ms.max(0.0);
        let mut frame = PitchFrame { target_note: -1, ..PitchFrame::default() };
        self.hop_count += 1;

        // A glide and the settling after a vibrato release carry on through dropouts.
        Self::advance_glide(&mut self.glide, hop_seconds as f64, self.glide_ms);
        Self::advance_glide(&mut self.settle, hop_seconds as f64, SETTLE_MS);

        if voiced {
            let input_note = self.note_of(entry.period);
            let mask = pitch_class_mask(s.key, s.scale);

            // A note resuming after a short dropout at the pitch it had keeps its vibrato history.
            if !self.was_voiced && !(self.current_target >= 0 && (input_note - self.last_input_note).abs() <= 0.15) {
                self.vibrato.reset();
            }

            let vibrato = self.vibrato.push(input_note, self.hop_count, mask);

            // Under a vibrato the note is chosen from its centre (else hard tune trills on every cycle).
            let mut target =
                choose_target_note(if vibrato.locked { vibrato.centre } else { input_note }, mask, self.current_target, NOTE_HYSTERESIS);

            // A note change is taken only if the new note lasts ~19 ms (the hops ahead are known);
            // a shorter one plays whichever is nearer of the notes either side, never further than
            // MAX_HOLD semitones from the voice.
            if target >= 0 && !vibrato.locked {
                const MAX_HOLD: f32 = 2.0;
                let end = self.track_count.min(index + 1 + LOOKAHEAD_HOPS);
                let choice_at = |engine: &Self, j: i64, held: i32| {
                    let e = engine.entry_at(j);

                    if !e.voiced || e.period <= 1.0 {
                        return -1;
                    }

                    choose_target_note(engine.note_of(e.period), mask, held, NOTE_HYSTERESIS)
                };

                let mut j = index + 1;
                let mut next = -1;

                while j < end {
                    next = choice_at(self, j, target);

                    if next != target {
                        break;
                    }

                    j += 1;
                }

                if j < index + 1 + LOOKAHEAD_HOPS {
                    let distance = |note: i32| (input_note - note as f32).abs();
                    let mut replacement = -1;

                    if self.current_target >= 0 && target != self.current_target {
                        replacement =
                            if next >= 0 && next != self.current_target && distance(next) + NOTE_HYSTERESIS < distance(self.current_target)
                            {
                                next
                            } else {
                                self.current_target
                            };
                    } else if self.current_target < 0 {
                        replacement = next;
                    }

                    if replacement >= 0 && distance(replacement) <= MAX_HOLD {
                        target = replacement;
                    }
                }
            }

            // After a short dropout the note carries on if it comes back on the same target and
            // pitch; anything else starts a new note. One back on another note is a note change the
            // detector lost for a moment: it starts from where the singer is, with the transition time.
            let new_note =
                !self.was_voiced && (target != self.current_target || target < 0 || (input_note - self.last_input_note).abs() > 0.15);
            let changed_in_dropout = new_note && self.current_target >= 0 && target >= 0 && target != self.current_target;
            let jump = if continuing_note { input_note - self.last_input_note } else { 0.0 };
            self.last_input_note = input_note;

            if new_note || target != self.current_target {
                self.note_age = 0.0;
            } else {
                self.note_age += hop_seconds;
            }

            // Humanize: once a note has been held a moment, slow the retune so the singer's own drift
            // comes through on long notes.
            let sustain = ((self.note_age - 0.12) / 0.3).clamp(0.0, 1.0);
            let retune_ms = base_retune_ms + s.humanize.clamp(0.0, 1.0) * 300.0 * sustain;

            // One-pole whose time constant is a third of the retune time (~95 % there after it).
            let alpha = if retune_ms < 0.5 { 1.0 } else { 1.0 - (-hop_seconds * 3000.0 / retune_ms).exp() };

            // The correction follows the note's centre and the vibrato rides on top; when the tracker
            // lets go the vibrato term drops out, and the output settles over ~20 ms.
            if vibrato.released && !new_note {
                self.settle.offset += (alpha + depth - 1.0) * vibrato.released_vibrato;
            }

            let centre = vibrato.centre;
            let wanted = if target >= 0 { (target as f32 - centre) * amount } else { 0.0 };
            let transition_ms = (base_retune_ms as f64).max(s.transition_ms.max(0.0) as f64);

            if new_note {
                // Notes start uncorrected and glide onto the target at the retune speed.
                self.note_correction = wanted;
                self.glide = Glide { offset: -wanted, velocity: 0.0 };
                self.settle = Glide::default();
                self.glide_ms = if changed_in_dropout { transition_ms } else { base_retune_ms as f64 };
            } else if continuing_note && target != previous_target && target >= 0 && previous_target >= 0 {
                // A note change: the step goes into the glide (the transition time). Past an
                // octave-sized jump in one hop this is the detector slipping: no glide.
                let step = (target - previous_target) as f32 * amount;

                if jump.abs() < WIDEST_GLIDED_JUMP {
                    self.note_correction += wanted - self.last_wanted;
                    self.glide.offset += self.settle.offset - step;
                    self.glide.velocity += self.settle.velocity;
                    self.settle = Glide::default();
                    self.glide_ms = transition_ms;
                }
            }

            self.last_wanted = wanted;

            if self.glide_ms < 0.5 {
                self.glide = Glide::default();
            }

            self.current_target = target;
            self.note_correction += alpha * (wanted - self.note_correction);
            self.kept_vibrato = (depth - 1.0) * vibrato.vibrato;
            self.correction = self.note_correction + self.glide.offset + self.settle.offset + self.kept_vibrato;

            frame = PitchFrame { input_note, output_note: input_note + self.correction, target_note: target, voiced: true };
            self.unvoiced_hops = 0;
        } else {
            // A dropout inside a note keeps its target and correction for up to ~40 ms.
            self.unvoiced_hops = (self.unvoiced_hops + 1).min(MAX_HELD_HOPS + 1);

            if self.unvoiced_hops > MAX_HELD_HOPS {
                self.note_correction = 0.0;
                self.kept_vibrato = 0.0;
                self.glide = Glide::default();
                self.settle = Glide::default();
                self.current_target = -1;
                self.note_age = 0.0;
                self.vibrato.reset();
            }

            self.correction = self.note_correction + self.glide.offset + self.settle.offset + self.kept_vibrato;
        }

        self.was_voiced = voiced;

        // This entry's correction, and the best guess for the ones after it until theirs are computed.
        for j in index..self.track_count {
            self.track[(j & (TRACK_CAPACITY - 1)) as usize].correction = self.correction;
        }

        self.last_frame = frame;
    }

    fn track_at(&self, time: f64) -> TrackSample {
        if self.track_count == 0 {
            return TrackSample::default();
        }

        let sample = |e: TrackEntry| TrackSample { period: e.period, correction: e.correction, voiced: e.voiced };
        let mut lo = (self.track_count - TRACK_CAPACITY + 1).max(0);
        let mut hi = self.track_count - 1;

        if time >= self.entry_at(hi).time {
            return sample(self.entry_at(hi));
        }

        if time <= self.entry_at(lo).time {
            return sample(self.entry_at(lo));
        }

        while hi - lo > 1 {
            let mid = (lo + hi) / 2;

            if self.entry_at(mid).time <= time {
                lo = mid;
            } else {
                hi = mid;
            }
        }

        let (a, b) = (self.entry_at(lo), self.entry_at(hi));
        let frac = ((time - a.time) / (b.time - a.time)) as f32;

        TrackSample {
            voiced: if frac < 0.5 { a.voiced } else { b.voiced },
            correction: a.correction + frac * (b.correction - a.correction),
            period: if a.voiced && b.voiced {
                a.period + frac * (b.period - a.period)
            } else if a.voiced {
                a.period
            } else {
                b.period
            },
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Pitch marks

    fn mark_at(&self, index: i64) -> Mark {
        self.marks[(index & (MARK_CAPACITY - 1)) as usize]
    }

    fn push_mark(&mut self, mark: Mark) {
        self.marks[(self.mark_count & (MARK_CAPACITY - 1)) as usize] = mark;
        self.mark_count += 1;
    }

    fn oldest_mark(&self) -> i64 {
        (self.mark_count - MARK_CAPACITY + 16).max(0)
    }

    fn refine_peak(&self, index: i64) -> f64 {
        let p = self.mark_polarity;
        let ym1 = p * self.peak_ring[self.slot(index - 1)];
        let y0 = p * self.peak_ring[self.slot(index)];
        let yp1 = p * self.peak_ring[self.slot(index + 1)];
        let curvature = ym1 - 2.0 * y0 + yp1;

        if curvature >= 0.0 {
            return index as f64;
        }

        index as f64 + (0.5 * (ym1 - yp1) as f64 / curvature as f64).clamp(-0.5, 0.5)
    }

    /// Extends the pitch marks up to `newest_readable`.
    fn generate_marks(&mut self, newest_readable: i64) {
        for _ in 0..64 {
            if self.mark_count == 0 {
                let position = (self.write_pos - 1 - self.latency - 2 * self.max_period).max(0) as f64;
                self.push_mark(Mark { position, period: self.unvoiced_period as f32, voiced: false });
                continue;
            }

            let last = self.mark_at(self.mark_count - 1);
            let predicted = last.position + if last.voiced { last.period as f64 } else { self.unvoiced_period as f64 };
            let info = self.track_at(predicted);

            if !info.voiced || info.period <= 1.0 {
                if predicted > newest_readable as f64 {
                    return;
                }

                self.push_mark(Mark { position: predicted, period: self.unvoiced_period as f32, voiced: false });
                continue;
            }

            let period = info.period as f64;

            if !last.voiced {
                // Voicing onset: anchor on the strongest excursion within one period, and remember its
                // polarity so later marks land on the same feature of every cycle.
                let from = predicted.ceil() as i64;
                let to = from + period as i64;

                if to + 1 > newest_readable {
                    return;
                }

                let mut best = from;
                let mut best_magnitude = -1.0f32;

                for n in from..=to {
                    let magnitude = self.peak_ring[self.slot(n)].abs();

                    if magnitude > best_magnitude {
                        best_magnitude = magnitude;
                        best = n;
                    }
                }

                self.mark_polarity = if self.peak_ring[self.slot(best)] >= 0.0 { 1.0 } else { -1.0 };
                self.longer_since = -1.0;
                let position = self.refine_peak(best);
                self.push_mark(Mark { position, period: period as f32, voiced: true });
                continue;
            }

            // A detector briefly locked on a harmonic or sub-harmonic changes the period by a whole
            // ratio; so do real octave leaps: the waveform decides which spacing the marks follow.
            let newest_sample = self.write_pos - 1;
            let change = period / last.period as f64;
            let octave = !(1.0 / 1.8..=1.8).contains(&change);
            let mut spacing = period;

            if octave {
                if self.checked_mark != self.mark_count || (period - self.checked_period).abs() > 0.05 * self.checked_period {
                    let shorter = period.min(last.period as f64);
                    let longer = period.max(last.period as f64);
                    let expected = (last.position + longer).floor() as i64;
                    let end = newest_sample.min(expected + longer.round() as i64);

                    if expected + 1 > newest_readable || end < expected + (0.25 * longer).round() as i64 {
                        return;
                    }

                    self.checked_mark = self.mark_count;
                    self.checked_period = period;
                    self.checked_spacing = if self.repeats_at_longer(end, shorter, longer) { longer } else { shorter };
                }

                spacing = self.checked_spacing;
            }

            // Marks still spaced wider than the track after ~30 ms follow the track.
            let longer = octave && self.checked_spacing > period;

            if !longer {
                self.longer_since = -1.0;
            } else if self.longer_since < 0.0 {
                self.longer_since = last.position;
            } else if last.position - self.longer_since > 0.03 * self.sample_rate {
                spacing = period;
            }

            // Look about one period ahead for the lag where this cycle best matches the last. A
            // smaller sudden jump widens the search to cover both periods.
            let widened = !octave && !(1.0 / 1.15..=1.15).contains(&change);
            let shortest = if widened { 0.85 * period.min(last.period as f64) } else { 0.8 * spacing };
            let longest = if widened { 1.15 * period.max(last.period as f64) } else { 1.2 * spacing };

            if (last.position + (1.3 * spacing).max(longest + 0.1 * spacing)).floor() as i64 + 1 > newest_readable {
                return;
            }

            let before = (0.5 * spacing).round() as i64;
            let after = (newest_sample - (last.position + longest).floor() as i64 - 1).clamp(0, before);
            let lag = self.match_cycle(last.position, shortest, longest, spacing, before as usize, after as usize);

            if widened || (longer && spacing > period) {
                spacing = lag.clamp(2.0, self.max_period as f64);
            }

            // A gentle pull onto the nearest peak of the onset's polarity keeps the marks from
            // drifting through the cycle.
            let height = |engine: &Self, n: i64| engine.mark_polarity * engine.peak_ring[engine.slot(n)];
            let mut position = last.position.round() + lag;
            let start = position.round() as i64;
            let reach = (0.25 * spacing).round() as i64;
            let mut peak = start;

            while peak < (start + reach).min(newest_sample - 1) && height(self, peak + 1) > height(self, peak) {
                peak += 1;
            }

            while peak > start - reach && height(self, peak - 1) > height(self, peak) {
                peak -= 1;
            }

            position += 0.2 * (self.refine_peak(peak) - position);
            self.push_mark(Mark { position, period: spacing as f32, voiced: true });
        }
    }

    /// Normalised cross-correlation of the low-passed signal around `from` with the same stretch
    /// `lag` samples later, with a gentle pull toward the expected lag.
    fn match_cycle(&mut self, from: f64, shortest: f64, longest: f64, expected: f64, before: usize, after: usize) -> f64 {
        let origin = from.round() as i64;
        let length = before + after;
        let hi = (longest.floor() as i64).min(self.cycle_scratch.len() as i64 - length as i64);
        let lo = (shortest.ceil() as i64).min(hi);
        let first = origin - before as i64;

        if hi < 0 {
            return expected;
        }

        for i in 0..(hi as usize + length) {
            let x = self.peak_ring[self.slot(first + i as i64)];
            self.cycle_scratch[i] = x;
            self.cycle_energy[i + 1] = self.cycle_energy[i] + x as f64 * x as f64;
        }

        let reference = self.cycle_energy[length];
        let radius = (expected - shortest).max(longest - expected).max(1.0);
        let scratch = &self.cycle_scratch;
        let energy = &self.cycle_energy;
        let similarity = |lag: i64| {
            let lag = lag as usize;
            let e = energy[lag + length] - energy[lag];
            dot(&scratch[..length], &scratch[lag..lag + length]) as f64 / (reference * e + 1.0e-20).sqrt()
        };

        let mut best = lo;
        let (mut best_score, mut best_similarity) = (-1.0e30f64, 0.0f64);
        let mut consider = |lag: i64, best: &mut i64| {
            let s = similarity(lag);
            let d = (lag as f64 - expected) / radius;
            let score = s - 0.2 * d * d;

            if score > best_score {
                best_score = score;
                best_similarity = s;
                *best = lag;
            }
        };

        // A coarse pass, then every lag around the winner.
        let stride = ((self.sample_rate / 12000.0).round() as i64).max(1);
        let mut lag = lo;

        while lag <= hi {
            consider(lag, &mut best);
            lag += stride;
        }

        let coarse = best;

        for lag in (coarse - stride + 1).max(lo)..=(coarse + stride - 1).min(hi) {
            if lag != coarse {
                consider(lag, &mut best);
            }
        }

        // Sub-sample refinement on the similarity alone, so the pull doesn't bias the position.
        if best > lo && best < hi {
            let (a, c) = (similarity(best - 1), similarity(best + 1));
            let curvature = a - 2.0 * best_similarity + c;

            if curvature < 0.0 {
                return best as f64 + (0.5 * (a - c) / curvature).clamp(-0.5, 0.5);
            }
        }

        best as f64
    }

    /// Whether the waveform really repeats at the longer period: harmonics of it that the shorter
    /// one doesn't share hold energy (else those bins are noise). Only the lowest 2k count.
    fn repeats_at_longer(&self, end: i64, shorter: f64, longer: f64) -> bool {
        let k = ((longer / shorter).round() as i64).max(2);
        let length = (2.0 * longer).round() as i64;
        let (mut own, mut shared) = (0.0, 0.0);

        for h in 1..=(2 * k).min(16) {
            let energy = self.tone_energy(end, length, h as f64 / longer);

            if h % k == 0 {
                shared += energy;
            } else {
                own += energy;
            }
        }

        own >= 0.05 * shared
    }

    /// One Hann-windowed DFT bin, at any frequency, over the `length` samples ending at `end`.
    fn tone_energy(&self, end: i64, length: i64, cycles_per_sample: f64) -> f64 {
        let step = std::f64::consts::TAU * cycles_per_sample;
        let (cos_step, sin_step) = (step.cos(), step.sin());
        let first = end - length + 1;
        let (mut re, mut im, mut c, mut s) = (0.0, 0.0, 1.0f64, 0.0f64);

        for i in 0..length {
            let x =
                self.detection_ring[self.slot(first + i)] as f64 * self.window((2.0 * (i as f64 + 0.5) / length as f64 - 1.0).abs()) as f64;
            re += x * c;
            im -= x * s;
            let rotated = c * cos_step - s * sin_step;
            s = s * cos_step + c * sin_step;
            c = rotated;
        }

        re * re + im * im
    }

    fn find_source_mark(&self, time: f64) -> i64 {
        if self.mark_count == 0 {
            return -1;
        }

        let oldest = self.oldest_mark();
        let mut k = (self.last_source_mark + 1).clamp(oldest, self.mark_count - 1);
        let distance = |i: i64| (self.mark_at(i).position - time).abs();
        let margin = |i: i64| {
            let m = self.mark_at(i);
            if m.voiced { 0.1 * m.period as f64 } else { 0.0 }
        };

        // From the successor of the last grain's mark, move to whichever is nearest (with hysteresis).
        while k + 1 < self.mark_count && distance(k + 1) + margin(k) < distance(k) {
            k += 1;
        }

        while k > oldest && distance(k - 1) + margin(k) < distance(k) {
            k -= 1;
        }

        k
    }

    // ---------------------------------------------------------------------------------------------
    // Synthesis

    fn emit_grain(&mut self, now: i64) {
        let mut centre = self.synthesis_time;
        let mut step = self.unvoiced_period as f64;
        let (mut half_left, mut half_right) = (0.0, 0.0);
        let mut ratio = 1.0;
        let mut voiced = false;
        let unvoiced_period = self.unvoiced_period as f64;

        // Voiced grains read whole cycles from the nearest mark, which leaves the output up to half
        // a period from the input; unvoiced grains keep reading at that offset instead of jumping.
        let mut offset = self.last_centre - self.last_source;
        let mut source = centre - offset;

        let anchor = if self.last_grain_voiced { centre } else { source };
        let k = self.find_source_mark(anchor);
        self.voice_level *= (-self.last_step / (VOICE_RELEASE * self.sample_rate)).exp();

        if k >= 0 {
            self.last_source_mark = k;
            let m = self.mark_at(k);
            let mut use_voiced = m.voiced && (m.position - anchor).abs() < 1.5 * m.period as f64;

            if use_voiced && !self.last_grain_voiced {
                // Entering a voiced segment: line the synthesis grid up with the marks.
                let ahead = m.position - source;

                if ahead.abs() <= 0.5 * self.last_step {
                    centre = m.position + offset;
                } else if ahead > 0.0 {
                    use_voiced = false;
                }
            }

            if use_voiced {
                let period = m.period as f64;
                let previous_voiced = k > self.oldest_mark() && self.mark_at(k - 1).voiced;
                let next_voiced = k + 1 < self.mark_count && self.mark_at(k + 1).voiced;

                // Window halves reach the neighbouring grains (complementary when unchanged).
                let left = if self.last_grain_voiced {
                    if previous_voiced { m.position - self.mark_at(k - 1).position } else { period }
                } else {
                    centre - self.last_centre
                }
                .clamp(0.25 * period, 2.0 * period);
                let right = if next_voiced { self.mark_at(k + 1).position - m.position } else { period }.clamp(0.5 * period, 1.5 * period);

                // The correction at the centre of the output period.
                ratio = 2f64.powf(self.track_at(m.position + 0.5 * right).correction as f64 / 12.0).clamp(0.5, 2.0);
                step = right / ratio;
                source = m.position;

                // Once a note has died away far below the voice, walk the grid back onto the marks.
                let level = self.mean_square(source - period, source + period);

                if level < self.voice_level * QUIET_LEVEL {
                    let depth = (self.voice_level * QUIET_LEVEL / level.max(1.0e-30)).log10().clamp(0.0, 1.0);
                    let realign = depth * MAX_REALIGN * right;
                    step -= (centre - source).clamp(-realign, realign);
                    ratio = (right / step).clamp(0.5, 2.0);
                }

                self.voice_level = self.voice_level.max(level);

                // The floor keeps grains overlapping when the pitch is lowered a lot.
                half_left = (left / self.formant_stretch).max(0.6 * step);
                half_right = (right / self.formant_stretch).max(0.6 * step);
                voiced = true;
            }
        }

        if !voiced {
            let left = (centre - self.last_centre).clamp(0.25 * unvoiced_period, 2.0 * unvoiced_period);

            // Overlapping grains read at one offset (copies a few samples apart comb in the highs); it
            // goes in one step once a jump can't be heard, or at once below 100 % Mix.
            if offset.abs() > 1.0e-9 && !self.last_grain_voiced {
                let (from, to) = (source.min(centre) - left, source.max(centre));
                let quiet = self.mean_square(from, to) < self.voice_level * QUIET_LEVEL;
                let noise = centre - self.last_voiced_centre > OFFSET_HOLD_SECONDS * self.sample_rate
                    && self.periodicity_at(source, self.last_voiced_period) < 0.6;

                if self.settings.mix < 0.999 || quiet || noise {
                    offset = 0.0;
                }
            }

            source = centre - offset;

            // Look ahead for the first mark of an upcoming voiced segment and step evenly onto it.
            if k >= 0 {
                let mut j = (k - 1).max(self.oldest_mark());

                while j < self.mark_count {
                    let upcoming = self.mark_at(j);
                    let position = upcoming.position + offset;
                    j += 1;

                    if position <= centre {
                        continue;
                    }

                    if position > centre + 3.0 * unvoiced_period {
                        break;
                    }

                    if upcoming.voiced {
                        let distance = position - centre;
                        let steps = (distance / (1.25 * unvoiced_period)).ceil().max(1.0);
                        step = (distance / steps).max(0.25 * unvoiced_period);
                        break;
                    }
                }
            }

            half_left = (left / self.formant_stretch).max(0.6 * left);
            half_right = (step / self.formant_stretch).max(0.6 * step);
        }

        // Packing grains closer raises the level: keep the loudness steady.
        let gain = (self.formant_stretch / ratio).sqrt().clamp(0.25, 2.0) as f32;
        self.write_grain(now, centre, source, half_left, half_right, gain);

        self.synthesis_time = centre + step;
        self.last_centre = centre;
        self.last_source = source;
        self.last_step = step;
        self.last_grain_voiced = voiced;

        if voiced {
            self.last_voiced_centre = centre;
            self.last_voiced_period = self.mark_at(self.last_source_mark).period as f64;
        }
    }

    /// Best normalised correlation of the audio around `position` with itself a period (+-10 %) earlier.
    fn periodicity_at(&self, position: f64, period: f64) -> f64 {
        let centre = position.round() as i64;
        let window = (period.max(0.005 * self.sample_rate).round() as i64).clamp(64, 256);
        let newest = (centre + window / 2).min(self.write_pos - 1);
        let mut best = -1.0f64;
        let mut lag = (0.9 * period).floor() as i64;

        while lag <= (1.1 * period).ceil() as i64 {
            let (mut cross, mut energy_a, mut energy_b) = (0.0f64, 0.0f64, 0.0f64);

            for i in 0..window {
                let a = self.detection_ring[self.slot(newest - i)] as f64;
                let b = self.detection_ring[self.slot(newest - lag - i)] as f64;
                cross += a * b;
                energy_a += a * a;
                energy_b += b * b;
            }

            best = best.max(cross / (energy_a * energy_b + 1.0e-20).sqrt());
            lag += 2;
        }

        best
    }

    /// Mean square of the analysis signal between two input positions (clamped to what has arrived).
    fn mean_square(&self, from: f64, to: f64) -> f64 {
        let first = from.floor() as i64;
        let last = (to.ceil() as i64).min(self.write_pos - 1);
        let mut sum = 0.0f64;

        for i in first..=last {
            let x = self.detection_ring[self.slot(i)] as f64;
            sum += x * x;
        }

        if last >= first { sum / (last - first + 1) as f64 } else { 0.0 }
    }

    fn window(&self, x: f64) -> f32 {
        if x.is_nan() || x >= 1.0 {
            return 0.0;
        }

        let position = x.max(0.0) * WINDOW_TABLE as f64;
        let index = position as usize;
        let frac = (position - index as f64) as f32;
        self.window_table[index] + frac * (self.window_table[index + 1] - self.window_table[index])
    }

    fn read_interpolated(&self, ring: &[f32], position: f64) -> f32 {
        let index = position.floor() as i64;
        let frac = (position - index as f64) as f32;

        if frac == 0.0 {
            return ring[self.slot(index)];
        }

        let scaled = frac * SINC_PHASES as f32;
        let phase = (scaled as usize).min(SINC_PHASES - 1);
        let t = scaled - phase as f32;
        let a = &self.sinc_table[phase * SINC_TAPS..(phase + 1) * SINC_TAPS];
        let b = &self.sinc_table[(phase + 1) * SINC_TAPS..(phase + 2) * SINC_TAPS];
        let first = index - (SINC_TAPS / 2 - 1) as i64;
        let mut sums = [0.0f32; 4];

        for i in (0..SINC_TAPS).step_by(4) {
            for j in 0..4 {
                sums[j] += (a[i + j] + t * (b[i + j] - a[i + j])) * ring[self.slot(first + (i + j) as i64)];
            }
        }

        (sums[0] + sums[1]) + (sums[2] + sums[3])
    }

    fn write_grain(&mut self, now: i64, centre: f64, source: f64, half_left: f64, half_right: f64, gain: f32) {
        let first = now.max((centre - half_left).ceil() as i64);
        let last = (centre + half_right).floor() as i64;
        let newest_readable = (self.write_pos - 1 - SINC_REACH_AHEAD) as f64;
        let oldest_readable = (self.write_pos - self.ring_size + SINC_TAPS as i64) as f64;

        for u in first..=last {
            let offset = u as f64 - centre;
            let read = source + offset * self.formant_stretch;

            if read > newest_readable {
                break;
            }

            if read < oldest_readable {
                continue;
            }

            let w = if offset < 0.0 { self.window(-offset / half_left) } else { self.window(offset / half_right) };

            if w <= 0.0 {
                continue;
            }

            let g = gain * w;
            let slot = self.slot(u);

            for c in 0..2 {
                let value = self.read_interpolated(&self.input_ring[c], read);
                self.output_ring[c][slot] += g * value;
            }
        }
    }
}
