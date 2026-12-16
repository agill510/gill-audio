//! Gill-Convolver: reverb from an impulse response (a recording of a space), by uniformly partitioned
//! FFT convolution. The output runs one partition (256 frames) behind the input, reported as
//! latency so hosts line it up.
//!
//! Three spaces are built in (Room, Hall, Plate). Your own impulse responses are prepared off the
//! audio thread ([`PreparedIr::new`]) and handed over through an [`IrSender`]; the one they replace
//! comes back to be freed on the sending side, never on the audio thread.

use std::sync::{Arc, Mutex, Weak};

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::Effect;
use crate::biquad::{Biquad, Coefficients, Shape};
use crate::params::{ParamInfo, Unit};
use crate::util::{DelayLine, Smoothed, db_to_gain};

pub static PARAMS: [ParamInfo; 6] = [
    ParamInfo::choice("impulse", "Impulse", &["Room", "Hall", "Plate", "Custom"], 1),
    ParamInfo::new("predelay", "Predelay", 0.0, 200.0, 0.0, Unit::Ms),
    ParamInfo::new("low_cut", "Low Cut", 20.0, 1000.0, 20.0, Unit::Hz).log(),
    ParamInfo::new("high_cut", "High Cut", 1000.0, 20_000.0, 20_000.0, Unit::Hz).log(),
    ParamInfo::new("gain", "Gain", -24.0, 12.0, 0.0, Unit::Db),
    ParamInfo::new("mix", "Mix", 0.0, 100.0, 30.0, Unit::Percent),
];

pub mod p {
    pub const IMPULSE: usize = 0;
    pub const PREDELAY: usize = 1;
    pub const LOW_CUT: usize = 2;
    pub const HIGH_CUT: usize = 3;
    pub const GAIN: usize = 4;
    pub const MIX: usize = 5;
}

pub const CUSTOM: usize = 3;
/// Frames per partition; also the latency.
pub const PARTITION: usize = 256;
const FFT_SIZE: usize = 2 * PARTITION;
const BINS: usize = PARTITION + 1;
/// Longest impulse response accepted.
pub const MAX_SECONDS: f64 = 10.0;

/// An impulse response cut into partitions and transformed, ready to convolve with.
pub struct PreparedIr {
    pub name: String,
    pub frames: usize,
    /// Per side, one spectrum per partition.
    spectra: [Vec<Vec<Complex<f32>>>; 2],
}

impl PreparedIr {
    /// Prepares an impulse response (mono: pass the same samples for both sides). It should already
    /// be at the effect's sample rate. Normalised to unit energy, so every space plays at a similar
    /// level. Allocates: call it off the audio thread.
    pub fn new(name: impl Into<String>, left: &[f32], right: &[f32], sample_rate: f64) -> Self {
        // No audio at all is a moment of silence (rather than a crash in a host).
        let silence = [0.0f32];
        let (left, right) = if left.is_empty() || right.is_empty() { (&silence[..], &silence[..]) } else { (left, right) };
        let max = (MAX_SECONDS * sample_rate) as usize;
        let frames = left.len().min(right.len()).min(max).max(1);
        let energy = left[..frames].iter().chain(&right[..frames]).map(|v| (*v as f64).powi(2)).sum::<f64>() / 2.0;
        let scale = if energy > 0.0 { (1.0 / energy.sqrt()) as f32 } else { 0.0 };
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let partitions = frames.div_ceil(PARTITION);
        let mut input = fft.make_input_vec();
        let mut spectra: [Vec<Vec<Complex<f32>>>; 2] = [Vec::with_capacity(partitions), Vec::with_capacity(partitions)];

        for (side, samples) in [left, right].into_iter().enumerate() {
            for k in 0..partitions {
                input.fill(0.0);
                let start = k * PARTITION;
                let end = (start + PARTITION).min(frames);

                for (slot, v) in input.iter_mut().zip(&samples[start..end]) {
                    *slot = v * scale;
                }

                let mut spectrum = fft.make_output_vec();
                fft.process(&mut input, &mut spectrum).expect("buffer sizes match the plan");
                spectra[side].push(spectrum);
            }
        }

        Self { name: name.into(), frames, spectra }
    }

    pub fn partitions(&self) -> usize {
        self.spectra[0].len()
    }
}

/// The built-in spaces at a sample rate, made once and shared by every convolver at that rate.
type Builtins = [Arc<PreparedIr>];

fn shared_builtins(sample_rate: f64) -> Arc<Builtins> {
    // By sample rate (its bits): the spaces made at that rate, kept while some convolver uses them.
    static CACHE: Mutex<Vec<(u64, Weak<Builtins>)>> = Mutex::new(Vec::new());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(_, weak)| weak.strong_count() > 0);

    if let Some(irs) = cache.iter().find(|(rate, _)| *rate == sample_rate.to_bits()).and_then(|(_, weak)| weak.upgrade()) {
        return irs;
    }

    let irs: Arc<Builtins> = (0..3).map(|i| Arc::new(builtin_ir(i, sample_rate))).collect();
    cache.push((sample_rate.to_bits(), Arc::downgrade(&irs)));
    irs
}

/// One input history per side: a spectrum per partition of the longest impulse response in use.
type History = [Vec<Vec<Complex<f32>>>; 2];

fn new_history(partitions: usize) -> Box<History> {
    Box::new(std::array::from_fn(|_| (0..partitions.max(1)).map(|_| vec![Complex::new(0.0, 0.0); BINS]).collect()))
}

/// What travels to the audio thread: an impulse response, with room for its history in case it is
/// longer than any the convolver has room for.
struct Incoming {
    ir: Arc<PreparedIr>,
    history: Box<History>,
}

/// What comes back to be freed.
#[allow(dead_code)] // held only to be dropped on the sending side
enum Retired {
    Ir(Arc<PreparedIr>),
    History(Box<History>),
}

/// The three built-in spaces, made from shaped noise. Same result every time.
pub fn builtin_ir(index: usize, sample_rate: f64) -> PreparedIr {
    let (name, left, right) = builtin_ir_samples(index, sample_rate);
    PreparedIr::new(name, &left, &right, sample_rate)
}

/// The built-in space's raw impulse response (name, left, right), e.g. to draw it.
pub fn builtin_ir_samples(index: usize, sample_rate: f64) -> (&'static str, Vec<f32>, Vec<f32>) {
    // (name, length, decay time, brightness: low-pass in Hz, early reflections)
    let (name, seconds, rt60, brightness, early) = match index {
        0 => ("Room", 0.9, 0.55, 7000.0, true),
        2 => ("Plate", 2.2, 1.6, 12_000.0, false),
        _ => ("Hall", 3.5, 2.4, 6000.0, true),
    };
    let frames = (seconds * sample_rate) as usize;
    let mut sides = [vec![0.0f32; frames], vec![0.0f32; frames]];

    for (side, samples) in sides.iter_mut().enumerate() {
        let mut state = 0x9e37_79b9u32 ^ (side as u32).wrapping_mul(0x85eb_ca6b) ^ (index as u32).wrapping_mul(0xc2b2_ae35);
        let mut noise = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        let lowpass = (-std::f64::consts::TAU * brightness / sample_rate).exp() as f32;
        let mut smoothed = 0.0f32;

        for (i, sample) in samples.iter_mut().enumerate() {
            let t = i as f64 / sample_rate;
            // 60 dB down after rt60, with a short swell at the start.
            let envelope = (10f64.powf(-3.0 * t / rt60) * (1.0 - (-t / 0.004).exp())) as f32;
            // Noise through a one-pole low-pass: how bright the space sounds.
            let n = noise();
            smoothed = n + lowpass * (smoothed - n);
            *sample = smoothed * envelope;
        }

        // A few discrete early reflections give rooms and halls their shape.
        if early {
            for (k, ms) in [7.0, 11.0, 17.0, 23.0, 31.0].iter().enumerate() {
                let at = ((ms + side as f64 * 1.7) * 0.001 * sample_rate) as usize;

                if at < frames {
                    samples[at] += 0.5 / (k + 1) as f32 * if k % 2 == 0 { 1.0 } else { -1.0 };
                }
            }
        }
    }

    let [left, right] = sides;
    (name, left, right)
}

/// Hands impulse responses to a running convolver. Use it from one thread (the UI's).
pub struct IrSender {
    to_audio: rtrb::Producer<Incoming>,
    from_audio: rtrb::Consumer<Retired>,
}

impl IrSender {
    /// Queues an impulse response for the convolver (shown as Custom). False if the queue is full.
    pub fn send(&mut self, ir: Arc<PreparedIr>) -> bool {
        self.collect_garbage();
        let history = new_history(ir.partitions());
        self.to_audio.push(Incoming { ir, history }).is_ok()
    }

    /// Frees impulse responses the convolver has finished with.
    pub fn collect_garbage(&mut self) {
        while self.from_audio.pop().is_ok() {}
    }
}

/// One side's running convolution.
struct Channel {
    input: Vec<f32>,
    /// The last two partitions of input, as the FFT sees them.
    window: Vec<f32>,
    output: Vec<f32>,
    head: usize,
}

pub struct Convolver {
    values: [f32; 6],
    sample_rate: f64,
    builtin: Arc<Builtins>,
    custom: Option<Arc<PreparedIr>>,
    incoming: rtrb::Consumer<Incoming>,
    outgoing: rtrb::Producer<Retired>,
    /// The input's past spectra per side, newest first (a ring; each channel's `head` is the newest).
    /// As long as the longest impulse response in use, so a short one costs little memory.
    history: Box<History>,
    /// Kept until [`Convolver::sender`] hands it out.
    sender: Option<IrSender>,
    fft: Arc<dyn RealToComplex<f32>>,
    ifft: Arc<dyn ComplexToReal<f32>>,
    fft_scratch: Vec<Complex<f32>>,
    ifft_scratch: Vec<Complex<f32>>,
    spectrum: Vec<Complex<f32>>,
    accumulator: Vec<Complex<f32>>,
    time: Vec<f32>,
    channels: [Channel; 2],
    position: usize,
    /// The IR in use when the history was filled: a change clears the history.
    active: usize,
    predelay_lines: [DelayLine; 2],
    dry_lines: [DelayLine; 2],
    predelay: Smoothed,
    wet_gain: Smoothed,
    dry: Smoothed,
    wet: Smoothed,
    fade_in: Smoothed,
    low_cut: Biquad,
    high_cut: Biquad,
}

impl Default for Convolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Convolver {
    pub fn new() -> Self {
        let (to_audio, incoming) = rtrb::RingBuffer::new(4);
        let (outgoing, from_audio) = rtrb::RingBuffer::new(16);
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let ifft = planner.plan_fft_inverse(FFT_SIZE);
        let channel = || Channel { input: vec![0.0; PARTITION], window: vec![0.0; FFT_SIZE], output: vec![0.0; PARTITION], head: 0 };
        let mut c = Self {
            values: PARAMS.map(|p| p.default),
            sample_rate: 0.0,
            builtin: Arc::new([]),
            custom: None,
            incoming,
            outgoing,
            history: new_history(1),
            sender: Some(IrSender { to_audio, from_audio }),
            fft_scratch: fft.make_scratch_vec(),
            ifft_scratch: ifft.make_scratch_vec(),
            spectrum: fft.make_output_vec(),
            accumulator: fft.make_output_vec(),
            time: fft.make_input_vec(),
            fft,
            ifft,
            channels: [channel(), channel()],
            position: 0,
            active: usize::MAX,
            predelay_lines: [DelayLine::new(1), DelayLine::new(1)],
            dry_lines: [DelayLine::new(PARTITION + 2), DelayLine::new(PARTITION + 2)],
            predelay: Smoothed::new(0.0),
            wet_gain: Smoothed::new(1.0),
            dry: Smoothed::new(1.0),
            wet: Smoothed::new(0.0),
            fade_in: Smoothed::new(1.0),
            low_cut: Biquad::default(),
            high_cut: Biquad::default(),
        };
        c.prepare(48_000.0, 512);
        c
    }

    /// The handle for loading your own impulse responses. Only one exists: later calls return `None`.
    pub fn sender(&mut self) -> Option<IrSender> {
        self.sender.take()
    }

    /// The impulse response in use (None: Custom chosen but nothing loaded).
    pub fn current_ir(&self) -> Option<&Arc<PreparedIr>> {
        let choice = self.values[p::IMPULSE].round() as usize;

        if choice == CUSTOM { self.custom.as_ref() } else { self.builtin.get(choice) }
    }

    fn update(&mut self) {
        let sr = self.sample_rate;
        self.predelay.set((self.values[p::PREDELAY] as f64 * 0.001 * sr) as f32);
        self.wet_gain.set(db_to_gain(self.values[p::GAIN]));
        let mix = self.values[p::MIX] / 100.0;
        self.dry.set((2.0 * (1.0 - mix)).min(1.0));
        self.wet.set((2.0 * mix).min(1.0));
        let q = std::f64::consts::FRAC_1_SQRT_2;
        self.low_cut.coefficients = Coefficients::design(Shape::HighPass, sr, self.values[p::LOW_CUT] as f64, q, 0.0);
        self.high_cut.coefficients = Coefficients::design(Shape::LowPass, sr, self.values[p::HIGH_CUT] as f64, q, 0.0);
    }

    /// Takes in a newly sent impulse response, handing back the one it replaces.
    fn receive(&mut self) {
        while let Ok(Incoming { ir, history }) = self.incoming.pop() {
            // Use the room that came with it if the history is too short for it.
            let history = if history[0].len() > self.history[0].len() {
                for channel in &mut self.channels {
                    channel.head = 0;
                }

                self.active = usize::MAX;
                std::mem::replace(&mut self.history, history)
            } else {
                history
            };
            self.retire(Retired::History(history));

            if let Some(old) = self.custom.replace(ir) {
                self.retire(Retired::Ir(old));
            }

            if self.values[p::IMPULSE].round() as usize == CUSTOM {
                self.active = usize::MAX; // start the new space from silence
            }
        }
    }

    fn retire(&mut self, item: Retired) {
        if let Err(rtrb::PushError::Full(item)) = self.outgoing.push(item) {
            std::mem::forget(item); // never free on the audio thread
        }
    }

    /// Runs one partition: transforms the newest input, multiplies through the history and the
    /// IR's spectra, and transforms back into the next partition of output.
    fn convolve_partition(&mut self) {
        let choice = self.values[p::IMPULSE].round() as usize;
        let key = if choice == CUSTOM { CUSTOM + self.custom.as_ref().map_or(0, |ir| Arc::as_ptr(ir) as usize) } else { choice };
        let ir = if choice == CUSTOM { self.custom.as_ref() } else { self.builtin.get(choice) };

        // A different space: forget the old input history and fade the new one in.
        if key != self.active {
            self.active = key;

            for spectrum in self.history.iter_mut().flatten() {
                spectrum.fill(Complex::new(0.0, 0.0));
            }

            for channel in &mut self.channels {
                channel.window.fill(0.0);
            }

            self.fade_in.set_now(0.0);
            self.fade_in.set(1.0);
        }

        let Some(ir) = ir else {
            for channel in &mut self.channels {
                channel.output.fill(0.0);
            }
            return;
        };

        let partitions = ir.partitions().min(self.history[0].len());
        let scale = 1.0 / FFT_SIZE as f32;

        for (side, channel) in self.channels.iter_mut().enumerate() {
            // Slide the window: the previous partition, then the new one.
            channel.window.copy_within(PARTITION.., 0);
            channel.window[PARTITION..].copy_from_slice(&channel.input);
            self.time.copy_from_slice(&channel.window);
            self.fft.process_with_scratch(&mut self.time, &mut self.spectrum, &mut self.fft_scratch).expect("sizes match");

            let history = &mut self.history[side];
            let slots = history.len();
            channel.head = (channel.head + slots - 1) % slots;
            history[channel.head].copy_from_slice(&self.spectrum);

            self.accumulator.fill(Complex::new(0.0, 0.0));

            for (k, h) in ir.spectra[side].iter().take(partitions).enumerate() {
                let x = &history[(channel.head + k) % slots];

                for ((acc, a), b) in self.accumulator.iter_mut().zip(x).zip(h) {
                    *acc += a * b;
                }
            }

            // A real signal's spectrum has no imaginary part at its ends.
            self.accumulator[0].im = 0.0;
            self.accumulator[BINS - 1].im = 0.0;
            self.ifft.process_with_scratch(&mut self.accumulator, &mut self.time, &mut self.ifft_scratch).expect("sizes match");

            // Overlap-save: the second half is this partition's output.
            for (out, v) in channel.output.iter_mut().zip(&self.time[PARTITION..]) {
                *out = v * scale;
            }
        }
    }
}

impl Effect for Convolver {
    fn params(&self) -> &'static [ParamInfo] {
        &PARAMS
    }

    fn prepare(&mut self, sample_rate: f64, _max_block: usize) {
        if sample_rate != self.sample_rate {
            self.sample_rate = sample_rate;
            self.builtin = shared_builtins(sample_rate);
        }

        let longest = self.builtin.iter().chain(&self.custom).map(|ir| ir.partitions()).max().unwrap_or(1);
        self.history = new_history(longest);

        for channel in &mut self.channels {
            channel.head = 0;
        }

        self.predelay_lines = std::array::from_fn(|_| DelayLine::new((0.2 * sample_rate) as usize + 4));

        for s in [&mut self.predelay, &mut self.wet_gain, &mut self.dry, &mut self.wet, &mut self.fade_in] {
            s.prepare(sample_rate, 20.0);
        }

        self.update();

        for s in [&mut self.predelay, &mut self.wet_gain, &mut self.dry, &mut self.wet] {
            s.snap();
        }

        self.reset();
    }

    fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.input.fill(0.0);
            channel.window.fill(0.0);
            channel.output.fill(0.0);
        }

        for spectrum in self.history.iter_mut().flatten() {
            spectrum.fill(Complex::new(0.0, 0.0));
        }

        for line in self.predelay_lines.iter_mut().chain(self.dry_lines.iter_mut()) {
            line.clear();
        }

        self.position = 0;
        self.low_cut.reset();
        self.high_cut.reset();
        self.fade_in.set_now(1.0);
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
        PARTITION
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.receive();
        // The filters are left out entirely at the ends of their ranges.
        let low_cut_on = self.values[p::LOW_CUT] > PARAMS[p::LOW_CUT].min;
        let high_cut_on = self.values[p::HIGH_CUT] < PARAMS[p::HIGH_CUT].max;

        for i in 0..left.len() {
            let predelay = self.predelay.tick();
            let (wet_gain, dry, wet) = (self.wet_gain.tick(), self.dry.tick(), self.wet.tick());

            for (side, sample) in [&mut left[i], &mut right[i]].into_iter().enumerate() {
                let x = *sample;
                self.predelay_lines[side].push(x);
                let delayed_input = if predelay < 0.5 { x } else { self.predelay_lines[side].read_cubic(predelay) };
                let channel = &mut self.channels[side];
                channel.input[self.position] = delayed_input;
                let mut out = channel.output[self.position];

                if low_cut_on {
                    out = self.low_cut.process(side, out);
                }

                if high_cut_on {
                    out = self.high_cut.process(side, out);
                }

                // The dry signal waits a partition, to line up with the convolution.
                self.dry_lines[side].push(x);
                let dry_sample = self.dry_lines[side].read(PARTITION);
                *sample = dry_sample * dry + out * wet_gain * wet * self.fade_in.value();
            }

            self.fade_in.tick();
            self.position += 1;

            if self.position == PARTITION {
                self.position = 0;
                self.convolve_partition();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    const SR: f64 = 48_000.0;

    fn random(frames: usize, seed: u32) -> Vec<f32> {
        let mut state = seed.max(1);
        (0..frames)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as f32 / u32::MAX as f32 - 0.5
            })
            .collect()
    }

    fn direct_convolution(x: &[f32], h: &[f32]) -> Vec<f32> {
        let mut y = vec![0.0f32; x.len()];

        for (n, out) in y.iter_mut().enumerate() {
            let mut sum = 0.0f64;

            for (k, &hk) in h.iter().enumerate().take(n + 1) {
                sum += hk as f64 * x[n - k] as f64;
            }

            *out = sum as f32;
        }

        y
    }

    #[test]
    fn matches_direct_convolution() {
        let ir_left = random(1500, 7);
        let ir_right = random(900, 11);
        // Both sides are cut to the shorter one's length (900), and the level is set from what's kept.
        let energy = (ir_left[..900].iter().map(|v| (*v as f64).powi(2)).sum::<f64>()
            + ir_right.iter().map(|v| (*v as f64).powi(2)).sum::<f64>())
            / 2.0;
        let mut c = Convolver::new();
        c.set_param(p::IMPULSE, CUSTOM as f32);
        c.set_param(p::MIX, 100.0);
        c.prepare(SR, 512);
        let mut sender = c.sender().unwrap();
        // Both sides are cut to the shorter one's length.
        sender.send(Arc::new(PreparedIr::new("test", &ir_left, &ir_right, SR)));

        let input = random(6000, 3);
        let (mut l, mut r) = (input.clone(), input.clone());
        run(&mut c, &mut l, &mut r, 100);

        let scale = (1.0 / energy.sqrt()) as f32;
        let expected_l: Vec<f32> = direct_convolution(&input, &ir_left[..900]).iter().map(|v| v * scale).collect();
        let expected_r: Vec<f32> = direct_convolution(&input, &ir_right).iter().map(|v| v * scale).collect();
        // The 20 ms fade-in of a newly loaded response: compare after it.
        let skip = 2000;
        let worst = |out: &[f32], expected: &[f32]| {
            out[PARTITION + skip..].iter().zip(&expected[skip..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max)
        };
        assert!(worst(&l, &expected_l) < 1e-4, "left differs by {}", worst(&l, &expected_l));
        assert!(worst(&r, &expected_r) < 1e-4, "right differs by {}", worst(&r, &expected_r));
        sender.collect_garbage();
    }

    #[test]
    fn custom_responses_longer_than_the_builtins_play_to_their_end() {
        // A 6 s response: an impulse at the start and another 5.5 s in (the hall is 3.5 s long).
        let late = (5.5 * SR) as usize;
        let mut ir = vec![0.0f32; (6.0 * SR) as usize];
        ir[0] = 1.0;
        ir[late] = 1.0;
        let mut c = Convolver::new();
        c.prepare(SR, 512);
        c.set_param(p::IMPULSE, CUSTOM as f32);
        c.set_param(p::MIX, 100.0);
        let mut sender = c.sender().unwrap();
        sender.send(Arc::new(PreparedIr::new("long", &ir, &ir, SR)));

        let frames = late + 4 * PARTITION;
        let mut left = vec![0.0f32; frames];
        left[0] = 1.0;
        let mut right = left.clone();
        run(&mut c, &mut left, &mut right, 512);
        let echo = left[late + PARTITION].abs();
        assert!(echo > 0.1, "the late reflection came through ({echo})");
        sender.collect_garbage();
    }

    #[test]
    fn builtin_spaces_ring_and_fade() {
        for impulse in 0..3 {
            let mut c = Convolver::new();
            c.set_param(p::IMPULSE, impulse as f32);
            c.set_param(p::MIX, 100.0);
            c.prepare(SR, 512);
            let frames = c.current_ir().unwrap().frames;
            let mut l = vec![0.0; frames + 4 * PARTITION];
            l[0] = 1.0;
            let mut r = l.clone();
            run(&mut c, &mut l, &mut r, 512);
            let early = rms(&l[PARTITION..PARTITION + 4800]);
            let late = rms(&l[frames - 4800..frames]);
            assert!(early > 1e-3, "{impulse}: the space rings ({early})");
            assert!(late < early * 0.05, "{impulse}: and dies away ({late} vs {early})");
            assert!(l != r, "{impulse}: the sides differ");
        }
    }

    #[test]
    fn dry_mix_is_the_input_delayed() {
        let mut c = Convolver::new();
        c.set_param(p::MIX, 0.0);
        c.prepare(SR, 512);
        let input = sine(500.0, 0.5, SR, 4800);
        let (mut l, mut r) = (input.clone(), input.clone());
        run(&mut c, &mut l, &mut r, 64);
        assert_eq!(&l[PARTITION..], &input[..input.len() - PARTITION]);
    }

    #[test]
    fn custom_without_a_file_is_silent_wet() {
        let mut c = Convolver::new();
        c.set_param(p::IMPULSE, CUSTOM as f32);
        c.set_param(p::MIX, 100.0);
        c.prepare(SR, 512);
        let (mut l, mut r) = (sine(500.0, 0.5, SR, 4800), sine(500.0, 0.5, SR, 4800));
        run(&mut c, &mut l, &mut r, 512);
        assert!(peak(&l) == 0.0);
    }

    #[test]
    fn block_size_independent() {
        let input = sine(250.0, 0.5, SR, 12_000);
        check_block_size_independence(
            || {
                let mut c = Box::new(Convolver::new());
                c.set_param(p::IMPULSE, 0.0);
                c.set_param(p::PREDELAY, 13.0);
                c.set_param(p::LOW_CUT, 120.0);
                c
            },
            &input,
        );
    }

    #[test]
    fn an_empty_impulse_response_is_silence_not_a_crash() {
        let ir = PreparedIr::new("empty", &[], &[], 48_000.0);
        assert_eq!(ir.frames, 1);
        let ir = PreparedIr::new("one side", &[0.5; 10], &[], 48_000.0);
        assert_eq!(ir.partitions(), 1);
    }
}
