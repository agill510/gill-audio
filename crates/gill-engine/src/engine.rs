//! The real-time engine: transport, step sequencer, sampler voices and metronome.
//!
//! The UI owns an [`EngineHandle`] and the audio callback owns the [`Engine`]. They talk through a
//! lock-free queue of [`Command`]s one way and atomics the other, so the audio thread never
//! locks, waits or allocates. Samples are shared as `Arc`s; when the audio thread lets go of one it
//! hands it back to the UI side to be freed there (see [`EngineHandle::collect_garbage`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::Instant;

use crate::sample::SampleData;
use crate::song::{ClipSource, Song};

/// Channels in the channel rack.
pub const MAX_CHANNELS: usize = 128;
/// Steps in a pattern (16 per bar, so up to 4 bars).
pub const MAX_STEPS: usize = 64;
/// Sixteenth notes: four steps to a beat.
pub const STEPS_PER_BEAT: usize = 4;
pub const STEPS_PER_BAR: usize = 16;
/// Sample voices playing at once across all channels; the oldest gives way when a new one needs room.
pub const MAX_VOICES: usize = 128;

const COMMAND_CAPACITY: usize = 4096;
const GARBAGE_CAPACITY: usize = 4096;
/// Frames rendered at a time between events, so the scratch buffers have a fixed size.
const MAX_CHUNK: usize = 256;
/// Voices that are cut (stolen, stopped) fade out over this long instead of clicking.
const FADE_SECONDS: f64 = 0.004;
/// A channel's volume or pan glides to a new setting over this long while it is sounding.
const RAMP_SECONDS: f64 = 0.002;

pub const MIN_TEMPO: f64 = 20.0;
pub const MAX_TEMPO: f64 = 999.0;

/// The voice's "channel" for audio clips on the playlist: they don't go through the channel rack.
const PLAYLIST: usize = usize::MAX;

/// What the transport plays: one pattern on repeat, or the whole arrangement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayMode {
    Pattern(usize),
    Song,
}

/// What the audio thread hands back to be freed on the UI side.
pub enum Garbage {
    Sample(Arc<SampleData>),
    Song(Arc<Song>),
}

#[derive(Debug)]
pub enum Command {
    Play,
    Stop,
    SetTempo(f64),
    SetMetronome(bool),
    SetMasterGain(f32),
    /// The patterns and the arrangement, replacing the last ones.
    SetSong(Arc<Song>),
    SetMode(PlayMode),
    /// Where song playback starts (and returns to on Stop), in steps. Jumps there when playing.
    SetPosition(u64),
    /// Replaces the channel's sample (`None` empties the channel).
    SetSample {
        channel: usize,
        sample: Option<Arc<SampleData>>,
    },
    SetChannelGain {
        channel: usize,
        gain: f32,
    },
    /// -1 is hard left, 0 the centre, 1 hard right.
    SetChannelPan {
        channel: usize,
        pan: f32,
    },
    SetChannelMute {
        channel: usize,
        muted: bool,
    },
    /// Plays the channel's sample once, whether or not the transport is running.
    Preview {
        channel: usize,
    },
    /// Removes a channel: the ones after it move up a place, and its sounds stop.
    RemoveChannel {
        channel: usize,
    },
}

/// What the audio thread reports back, read by the UI without locking.
pub struct Shared {
    pub sample_rate: u32,
    playing: AtomicBool,
    step: AtomicUsize,
    /// Highest share of the time budget used by one audio callback since the UI last looked (f32 bits).
    load: AtomicU32,
    /// Highest output level since the UI last looked, per side (f32 bits).
    master_peak: [AtomicU32; 2],
    /// Highest level each channel produced since the UI last looked (f32 bits).
    channel_peak: Vec<AtomicU32>,
}

impl Shared {
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    /// The step playing now: within the pattern in pattern mode, from the song's start in song mode.
    pub fn step(&self) -> usize {
        self.step.load(Ordering::Relaxed)
    }

    /// Peak audio-thread load since the last call: 1.0 means a callback took all of its time.
    pub fn take_load(&self) -> f32 {
        f32::from_bits(self.load.swap(0, Ordering::Relaxed))
    }

    pub fn take_master_peak(&self) -> [f32; 2] {
        [0, 1].map(|i| f32::from_bits(self.master_peak[i].swap(0, Ordering::Relaxed)))
    }

    pub fn take_channel_peak(&self, channel: usize) -> f32 {
        self.channel_peak.get(channel).map_or(0.0, |p| f32::from_bits(p.swap(0, Ordering::Relaxed)))
    }
}

/// Keeps the highest of the values stored (non-negative floats order like their bits).
fn store_max(atomic: &AtomicU32, value: f32) {
    if value > 0.0 && value.is_finite() {
        atomic.fetch_max(value.to_bits(), Ordering::Relaxed);
    }
}

/// The UI's side of the engine.
pub struct EngineHandle {
    commands: rtrb::Producer<Command>,
    garbage: rtrb::Consumer<Garbage>,
    pub shared: Arc<Shared>,
}

impl EngineHandle {
    /// Queues a command for the audio thread. Returns false if the queue is full (the audio thread
    /// has stopped running), in which case the command is dropped.
    pub fn send(&mut self, command: Command) -> bool {
        self.commands.push(command).is_ok()
    }

    /// Frees the samples and songs the audio thread has finished with. Call it regularly (every UI frame).
    pub fn collect_garbage(&mut self) {
        while self.garbage.pop().is_ok() {}
    }
}

#[derive(Clone)]
struct Channel {
    sample: Option<Arc<SampleData>>,
    gain: f32,
    pan: f32,
    muted: bool,
    /// Left/right gain now, and the glide toward a new setting: `ramp` per frame for `ramp_left` frames.
    current: [f32; 2],
    ramp: [f32; 2],
    ramp_left: usize,
}

impl Default for Channel {
    fn default() -> Self {
        Self { sample: None, gain: 0.8, pan: 0.0, muted: false, current: [0.8; 2], ramp: [0.0; 2], ramp_left: 0 }
    }
}

impl Channel {
    /// Left and right gain: the pan is a balance control, so the centre leaves both sides at full level.
    fn target(&self) -> [f32; 2] {
        if self.muted {
            return [0.0, 0.0];
        }

        let pan = self.pan.clamp(-1.0, 1.0);
        [self.gain * (1.0 - pan).min(1.0), self.gain * (1.0 + pan).min(1.0)]
    }

    /// Gain on frame `i` of the chunk about to be rendered.
    fn gain_at(&self, i: usize) -> [f32; 2] {
        if i < self.ramp_left {
            let n = (i + 1) as f32;
            [self.current[0] + self.ramp[0] * n, self.current[1] + self.ramp[1] * n]
        } else if self.ramp_left > 0 {
            let n = self.ramp_left as f32;
            [self.current[0] + self.ramp[0] * n, self.current[1] + self.ramp[1] * n]
        } else {
            self.current
        }
    }

    /// Starts a glide to the current settings, or jumps there when nothing is sounding.
    fn retarget(&mut self, sounding: bool, ramp_frames: usize) {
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
    fn advance(&mut self, frames: usize) {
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

#[derive(Default)]
struct Voice {
    sample: Option<Arc<SampleData>>,
    channel: usize,
    position: f64,
    rate: f64,
    /// 1 while playing; counts down to 0 once the voice is cut.
    fade: f32,
    fading: bool,
    started: u64,
    /// Frames until the voice is cut (an audio clip's end on the playlist).
    remaining: Option<f64>,
}

impl Voice {
    fn is_active(&self) -> bool {
        self.sample.is_some()
    }
}

/// The audio thread's side of the engine. Everything it needs is allocated in [`new`].
pub struct Engine {
    commands: rtrb::Consumer<Command>,
    garbage: rtrb::Producer<Garbage>,
    shared: Arc<Shared>,

    sample_rate: f64,
    tempo: f64,
    playing: bool,
    metronome: bool,
    master_gain: f32,
    song: Arc<Song>,
    mode: PlayMode,
    /// Where song playback starts, and returns to on Stop.
    start_position: u64,

    /// The step playing now, and how many frames of it have played (whole frames plus the
    /// fraction carried over from the step before, so step lengths that aren't whole frames add up exactly).
    step: u64,
    into_step: f64,
    /// Set on Play or a jump: the step triggers at the start of the next chunk (and audio clips
    /// already under way start from their middle).
    trigger_pending: bool,

    channels: Vec<Channel>,
    voices: Vec<Voice>,
    voices_started: u64,
    fade_step: f32,
    ramp_frames: usize,

    click_accent: Vec<f32>,
    click_normal: Vec<f32>,
    click: Option<(bool, usize)>,

    scratch: [Vec<f32>; 2],
}

/// Creates the two halves of an engine running at `sample_rate`.
pub fn new(sample_rate: u32) -> (EngineHandle, Engine) {
    let (command_tx, command_rx) = rtrb::RingBuffer::new(COMMAND_CAPACITY);
    let (garbage_tx, garbage_rx) = rtrb::RingBuffer::new(GARBAGE_CAPACITY);
    let shared = Arc::new(Shared {
        sample_rate,
        playing: AtomicBool::new(false),
        step: AtomicUsize::new(0),
        load: AtomicU32::new(0),
        master_peak: [AtomicU32::new(0), AtomicU32::new(0)],
        channel_peak: (0..MAX_CHANNELS).map(|_| AtomicU32::new(0)).collect(),
    });

    let rate = sample_rate as f64;
    let engine = Engine {
        commands: command_rx,
        garbage: garbage_tx,
        shared: shared.clone(),
        sample_rate: rate,
        tempo: 140.0,
        playing: false,
        metronome: false,
        master_gain: 1.0,
        song: Arc::new(Song { patterns: vec![crate::song::Pattern::new(STEPS_PER_BAR)], ..Song::default() }),
        mode: PlayMode::Pattern(0),
        start_position: 0,
        step: 0,
        into_step: 0.0,
        trigger_pending: false,
        channels: vec![Channel::default(); MAX_CHANNELS],
        voices: (0..MAX_VOICES).map(|_| Voice::default()).collect(),
        voices_started: 0,
        fade_step: (1.0 / (FADE_SECONDS * rate).max(1.0)) as f32,
        ramp_frames: ((RAMP_SECONDS * rate) as usize).max(1),
        click_accent: make_click(rate, 1760.0, 0.5),
        click_normal: make_click(rate, 1320.0, 0.32),
        click: None,
        scratch: [vec![0.0; MAX_CHUNK], vec![0.0; MAX_CHUNK]],
    };

    (EngineHandle { commands: command_tx, garbage: garbage_rx, shared }, engine)
}

/// Hands a sample back to the UI thread to be freed there, never on the audio thread.
fn retire(garbage: &mut rtrb::Producer<Garbage>, sample: Option<Arc<SampleData>>) {
    if let Some(sample) = sample {
        retire_any(garbage, Garbage::Sample(sample));
    }
}

fn retire_any(garbage: &mut rtrb::Producer<Garbage>, item: Garbage) {
    if let Err(rtrb::PushError::Full(item)) = garbage.push(item) {
        // The UI isn't collecting: leak it rather than free memory here.
        std::mem::forget(item);
    }
}

/// A short sine blip with a fast decay: the metronome's tick.
fn make_click(sample_rate: f64, hz: f64, level: f32) -> Vec<f32> {
    let length = (0.03 * sample_rate) as usize;
    (0..length)
        .map(|i| {
            let t = i as f64 / sample_rate;
            let envelope = (-t / 0.006).exp() * (1.0 - (-t / 0.0005).exp());
            (level as f64 * envelope * (std::f64::consts::TAU * hz * t).sin()) as f32
        })
        .collect()
}

impl Engine {
    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// Frames in one step (a sixteenth note) at the current tempo.
    pub fn step_frames(&self) -> f64 {
        self.sample_rate * 60.0 / self.tempo / STEPS_PER_BEAT as f64
    }

    /// Fills `output` (interleaved, `channels` per frame) with the next block of audio.
    pub fn process(&mut self, output: &mut [f32], channels: usize) {
        let started = Instant::now();
        let channels = channels.max(1);
        let frames = output.len() / channels;
        output.fill(0.0);
        self.apply_commands();

        let mut done = 0;

        while done < frames {
            if self.trigger_pending {
                self.trigger_pending = false;
                self.resume_audio_clips();
                self.trigger_step();
            }

            let mut length = (frames - done).min(MAX_CHUNK);

            if self.playing {
                // Stop the chunk at the next step, so it triggers on its exact frame: the first
                // frame at or after the step's exact time.
                let until_next = (self.step_frames() - self.into_step - 1e-9).ceil().max(1.0) as usize;
                length = length.min(until_next);
            }

            self.render(&mut output[done * channels..(done + length) * channels], channels, length);
            done += length;

            if self.playing {
                self.into_step += length as f64;
                let step_frames = self.step_frames();

                if self.into_step >= step_frames - 1e-9 {
                    self.into_step = (self.into_step - step_frames).max(0.0);
                    self.advance_step();
                    self.trigger_step();
                }
            }
        }

        self.shared.step.store(self.step as usize, Ordering::Relaxed);
        self.shared.playing.store(self.playing, Ordering::Relaxed);

        if frames > 0 {
            let budget = frames as f64 / self.sample_rate;
            store_max(&self.shared.load, (started.elapsed().as_secs_f64() / budget) as f32);
        }
    }

    fn apply_commands(&mut self) {
        while let Ok(command) = self.commands.pop() {
            match command {
                Command::Play => {
                    if !self.playing {
                        self.playing = true;
                        self.step = self.home();
                        self.into_step = 0.0;
                        self.trigger_pending = true;
                    }
                }
                Command::Stop => {
                    self.playing = false;
                    self.trigger_pending = false;
                    self.step = self.home();
                    self.into_step = 0.0;
                    self.click = None;
                    self.fade_all();
                }
                Command::SetSong(song) => {
                    let old = std::mem::replace(&mut self.song, song);
                    retire_any(&mut self.garbage, Garbage::Song(old));

                    if let PlayMode::Pattern(index) = self.mode {
                        self.step %= self.song.pattern_length(index).max(1) as u64;
                    }
                }
                Command::SetMode(mode) => {
                    if mode != self.mode {
                        self.mode = mode;
                        self.jump(self.home());
                    }
                }
                Command::SetPosition(step) => {
                    self.start_position = step;

                    if self.mode == PlayMode::Song {
                        self.jump(step);
                    }
                }
                Command::SetTempo(tempo) => {
                    // Keep the place in the music: the same share of the step stays to play.
                    let old = self.step_frames();
                    self.tempo = tempo.clamp(MIN_TEMPO, MAX_TEMPO);
                    self.into_step *= self.step_frames() / old;
                }
                Command::SetMetronome(on) => self.metronome = on,
                Command::SetMasterGain(gain) => self.master_gain = gain.max(0.0),
                Command::SetSample { channel, sample } => {
                    let old = match self.channels.get_mut(channel) {
                        Some(c) => std::mem::replace(&mut c.sample, sample),
                        None => sample,
                    };
                    retire(&mut self.garbage, old);
                }
                Command::SetChannelGain { channel, gain } => {
                    if let Some(c) = self.channels.get_mut(channel) {
                        c.gain = gain.max(0.0);
                    }
                }
                Command::SetChannelPan { channel, pan } => {
                    if let Some(c) = self.channels.get_mut(channel) {
                        c.pan = pan.clamp(-1.0, 1.0);
                    }
                }
                Command::SetChannelMute { channel, muted } => {
                    if let Some(c) = self.channels.get_mut(channel) {
                        c.muted = muted;
                    }
                }
                Command::Preview { channel } => self.start_voice(channel, 1.0),
                Command::RemoveChannel { channel } => self.remove_channel(channel),
            }
        }
    }

    fn remove_channel(&mut self, channel: usize) {
        if channel >= self.channels.len() {
            return;
        }

        // Remove, then put an empty channel at the end: the Vec never grows past its capacity, so
        // nothing is allocated.
        let removed = self.channels.remove(channel);
        retire(&mut self.garbage, removed.sample);
        self.channels.push(Channel::default());

        for voice in &mut self.voices {
            // Playlist audio isn't on a channel.
            if !voice.is_active() || voice.channel == PLAYLIST {
                continue;
            }

            if voice.channel == channel {
                voice.fading = true;
                voice.channel = MAX_CHANNELS - 1; // the fresh, silent channel at the end
            } else if voice.channel > channel {
                voice.channel -= 1;
            }
        }
    }

    /// Where the transport stands when stopped: the pattern's start, or the song position.
    fn home(&self) -> u64 {
        match self.mode {
            PlayMode::Pattern(_) => 0,
            PlayMode::Song => self.start_position,
        }
    }

    fn fade_all(&mut self) {
        for voice in &mut self.voices {
            voice.fading = true;
        }
    }

    /// Moves the transport; when playing, what was sounding fades and the new place starts.
    fn jump(&mut self, step: u64) {
        self.step = step;
        self.into_step = 0.0;

        if self.playing {
            self.fade_all();
            self.click = None;
            self.trigger_pending = true;
        }
    }

    fn advance_step(&mut self) {
        match self.mode {
            PlayMode::Pattern(index) => self.step = (self.step + 1) % self.song.pattern_length(index).max(1) as u64,
            PlayMode::Song => {
                self.step += 1;

                // The end of the song: back to the start, cutting audio clips still ringing.
                if self.step >= self.song.end() {
                    self.step = 0;

                    for voice in self.voices.iter_mut().filter(|v| v.channel == PLAYLIST) {
                        voice.fading = true;
                    }
                }
            }
        }
    }

    fn trigger_step(&mut self) {
        if self.metronome && self.step.is_multiple_of(STEPS_PER_BEAT as u64) {
            self.click = Some((self.step.is_multiple_of(STEPS_PER_BAR as u64), 0));
        }

        // A clone of the Arc (no allocation), so the song can be read while voices start.
        let song = self.song.clone();

        match self.mode {
            PlayMode::Pattern(index) => self.trigger_pattern(&song, index, self.step as usize),
            PlayMode::Song => {
                let step = self.step;

                for clip in song.clips.iter().filter(|c| c.covers(step) && !song.is_track_muted(c.track)) {
                    match &clip.source {
                        ClipSource::Pattern(index) => {
                            let length = song.pattern_length(*index).max(1) as u64;
                            self.trigger_pattern(&song, *index, ((step - clip.start + clip.offset) % length) as usize);
                        }
                        ClipSource::Audio(sample) if step == clip.start => {
                            let step_frames = self.step_frames();
                            self.start_audio(sample, clip.offset as f64 * step_frames, clip.length as f64 * step_frames);
                        }
                        ClipSource::Audio(_) => {}
                    }
                }
            }
        }
    }

    fn trigger_pattern(&mut self, song: &Song, index: usize, step: usize) {
        let Some(pattern) = song.patterns.get(index) else {
            return;
        };

        for channel in 0..pattern.steps.len().min(MAX_CHANNELS) {
            let c = &self.channels[channel];

            if pattern.is_on(channel, step) && !c.muted && c.sample.is_some() {
                self.start_voice(channel, 1.0);
            }
        }
    }

    /// After Play or a jump in song mode: audio clips that began earlier start from their middle.
    fn resume_audio_clips(&mut self) {
        if self.mode != PlayMode::Song {
            return;
        }

        let song = self.song.clone();
        let step_frames = self.step_frames();
        let step = self.step;

        for clip in song.clips.iter().filter(|c| c.covers(step) && c.start < step && !song.is_track_muted(c.track)) {
            if let ClipSource::Audio(sample) = &clip.source {
                let into = (step - clip.start) as f64;
                self.start_audio(sample, (clip.offset as f64 + into) * step_frames, (clip.length as f64 - into) * step_frames);
            }
        }
    }

    fn start_audio(&mut self, sample: &Arc<SampleData>, from_frame: f64, frames: f64) {
        if from_frame < sample.frames() as f64 {
            self.claim_voice(Voice {
                sample: Some(sample.clone()),
                channel: PLAYLIST,
                position: from_frame.max(0.0),
                rate: 1.0,
                fade: 1.0,
                fading: false,
                started: 0,
                remaining: Some(frames),
            });
        }
    }

    fn start_voice(&mut self, channel: usize, rate: f64) {
        let Some(sample) = self.channels.get(channel).and_then(|c| c.sample.clone()) else {
            return;
        };

        self.claim_voice(Voice {
            sample: Some(sample),
            channel,
            position: 0.0,
            rate,
            fade: 1.0,
            fading: false,
            started: 0,
            remaining: None,
        });
    }

    /// Puts `voice` in a free slot, or else in place of the oldest voice.
    fn claim_voice(&mut self, mut voice: Voice) {
        let index = self
            .voices
            .iter()
            .position(|v| !v.is_active())
            .unwrap_or_else(|| self.voices.iter().enumerate().min_by_key(|(_, v)| v.started).map_or(0, |(i, _)| i));

        self.voices_started += 1;
        voice.started = self.voices_started;
        let old = std::mem::replace(&mut self.voices[index], voice);
        retire(&mut self.garbage, old.sample);
    }

    fn render(&mut self, output: &mut [f32], channels: usize, frames: usize) {
        let Engine { scratch: [left, right], voices, channels: rack, garbage, shared, fade_step, ramp_frames, .. } = self;
        left[..frames].fill(0.0);
        right[..frames].fill(0.0);

        // A moved volume or pan glides to its new setting (a fixed number of frames, so the result
        // doesn't depend on the host's buffer size), or jumps there when the channel is silent.
        let mut sounding = [false; MAX_CHANNELS];

        for voice in voices.iter().filter(|v| v.is_active() && v.channel != PLAYLIST) {
            sounding[voice.channel] = true;
        }

        for (channel, sounding) in rack.iter_mut().zip(sounding) {
            channel.retarget(sounding, *ramp_frames);
        }

        for voice in voices.iter_mut() {
            let Some(sample) = voice.sample.as_ref() else {
                continue;
            };

            // Audio clips play at their own level (the mixer will set it); channels through their rack settings.
            let channel = rack.get(voice.channel);
            let length = sample.frames();
            let mut finished = false;
            let mut peak = 0.0f32;

            for i in 0..frames {
                let index = voice.position as usize;

                if index >= length || voice.fade <= 0.0 {
                    finished = true;
                    break;
                }

                // Exact samples at the original pitch; linear interpolation in between when pitched.
                let fraction = (voice.position - index as f64) as f32;
                let (l, r) = if fraction == 0.0 {
                    (sample.left[index], sample.right[index])
                } else {
                    let next = (index + 1).min(length - 1);
                    (
                        sample.left[index] + (sample.left[next] - sample.left[index]) * fraction,
                        sample.right[index] + (sample.right[next] - sample.right[index]) * fraction,
                    )
                };

                let gain = channel.map_or([1.0, 1.0], |c| c.gain_at(i));
                let out_l = l * gain[0] * voice.fade;
                let out_r = r * gain[1] * voice.fade;
                left[i] += out_l;
                right[i] += out_r;
                peak = peak.max(out_l.abs()).max(out_r.abs());

                voice.position += voice.rate;

                if let Some(remaining) = voice.remaining.as_mut() {
                    *remaining -= 1.0;

                    if *remaining <= 0.0 {
                        voice.fading = true;
                    }
                }

                if voice.fading {
                    voice.fade -= *fade_step;
                }
            }

            if let Some(meter) = shared.channel_peak.get(voice.channel) {
                store_max(meter, peak);
            }

            if finished {
                retire(garbage, voice.sample.take());
            }
        }

        for channel in rack.iter_mut() {
            channel.advance(frames);
        }

        // Metronome.
        if let Some((accent, position)) = self.click {
            let click = if accent { &self.click_accent } else { &self.click_normal };
            let count = frames.min(click.len() - position);

            for i in 0..count {
                left[i] += click[position + i];
                right[i] += click[position + i];
            }

            self.click = (position + count < click.len()).then_some((accent, position + count));
        }

        // Master: gain, sanitise, meter, and write out interleaved.
        let gain = self.master_gain;
        let mut peaks = [0.0f32; 2];

        for i in 0..frames {
            let l = if left[i].is_finite() { left[i] * gain } else { 0.0 };
            let r = if right[i].is_finite() { right[i] * gain } else { 0.0 };
            peaks[0] = peaks[0].max(l.abs());
            peaks[1] = peaks[1].max(r.abs());
            let frame = &mut output[i * channels..(i + 1) * channels];

            match frame {
                [mono] => *mono = 0.5 * (l + r),
                [a, b, ..] => {
                    *a = l;
                    *b = r;
                }
                [] => {}
            }
        }

        store_max(&self.shared.master_peak[0], peaks[0]);
        store_max(&self.shared.master_peak[1], peaks[1]);
    }
}
