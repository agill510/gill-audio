//! The real-time engine: transport, step sequencer, sampler voices and metronome.
//!
//! The UI owns an [`EngineHandle`] and the audio callback owns the [`Engine`]. They talk through a
//! lock-free queue of [`Command`]s one way and atomics the other, so the audio thread never
//! locks, waits or allocates. Samples are shared as `Arc`s; when the audio thread lets go of one it
//! hands it back to the UI side to be freed there (see [`EngineHandle::collect_garbage`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use gill_dsp::Effect;

use crate::compensation::Compensation;
use crate::fader::Fader;
use crate::mixer::{EFFECT_SLOTS, EffectBox, MASTER, METERS_PER_EFFECT, MIXER_TRACKS, MixerTrack, Routing};
use crate::sample::SampleData;
use crate::song::{ClipSource, Song, TICKS_PER_STEP};

/// Channels in the channel rack.
pub const MAX_CHANNELS: usize = 128;
/// Steps in a pattern (16 per bar, so up to 4 bars).
pub const MAX_STEPS: usize = 64;
/// Sixteenth notes: four steps to a beat.
pub const STEPS_PER_BEAT: usize = 4;
pub const STEPS_PER_BAR: usize = 16;
/// Sample voices playing at once across all channels; the oldest gives way when a new one needs room.
pub const MAX_VOICES: usize = 128;
/// Extra places for voices fading out after giving way, so the one taking over needn't cut them.
const STEAL_ROOM: usize = 32;

const COMMAND_CAPACITY: usize = 4096;
const GARBAGE_CAPACITY: usize = 4096;
/// Frames rendered at a time between events, so the scratch buffers have a fixed size.
const MAX_CHUNK: usize = 256;
/// Frames of the master output kept for drawing (see [`Shared::read_scope`]).
pub const SCOPE_FRAMES: usize = 8192;
/// The longest block effects are given: prepare them for this.
pub const MAX_BLOCK: usize = MAX_CHUNK;
/// Voices that are cut (stolen, stopped) fade out over this long instead of clicking.
const FADE_SECONDS: f64 = 0.004;
/// A channel's volume or pan glides to a new setting over this long while it is sounding.
const RAMP_SECONDS: f64 = 0.002;
/// Switching a stem between Wet and Dry (or muting its track) crossfades over this long.
pub const STEM_CROSSFADE_SECONDS: f64 = 0.010;

pub const MIN_TEMPO: f64 = 20.0;
pub const MAX_TEMPO: f64 = 999.0;

/// The voice's "channel" for audio clips on the playlist: they don't go through the channel rack.
const PLAYLIST: usize = usize::MAX;
/// The voice's "channel" for a sample previewed from the browser: plays straight to the master.
const PREVIEW: usize = usize::MAX - 1;
/// How loud a preview plays.
const PREVIEW_GAIN: f32 = 0.8;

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
    Effect(Box<dyn Effect>),
    Routing(Arc<Routing>),
    Compensation(Box<Compensation>),
}

#[derive(Debug)]
pub enum Command {
    Play,
    Stop,
    SetTempo(f64),
    SetMetronome(bool),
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
    /// A stretch of the song to play (in steps, start to end) instead of all of it: song playback
    /// starts at its start and loops at its end (or stops there, without looping). `None`: the whole song.
    SetRange(Option<(u64, u64)>),
    /// Whether playback loops at the end of the song (or pattern). Off for exporting: at the end the
    /// transport stops, and what's still sounding rings out.
    SetLooping(bool),
    /// Back to an empty project: stops, and clears every channel and mixer track (their samples and
    /// effects go back to be freed). The song, routing and tempo stay until sent anew.
    Reset,
    /// Plays any sample once through the master (the browser's preview), stopping the last preview.
    PreviewSample {
        sample: Arc<SampleData>,
        /// Round and round until stopped.
        looped: bool,
        /// Stop after this many frames (a long sample needn't play to its end).
        limit: Option<usize>,
    },
    StopPreview,
    /// Holds the preview where it is (true), or lets it go on (false).
    PausePreview(bool),
    /// Removes a channel: the ones after it move up a place, and its sounds stop.
    RemoveChannel {
        channel: usize,
    },
    /// The mixer track the channel plays through ([`MASTER`] or an insert).
    SetChannelRoute {
        channel: usize,
        track: usize,
    },
    SetTrackGain {
        track: usize,
        gain: f32,
    },
    SetTrackPan {
        track: usize,
        pan: f32,
    },
    SetTrackMute {
        track: usize,
        muted: bool,
    },
    /// While any insert is soloed, the other inserts are silent.
    SetTrackSolo {
        track: usize,
        solo: bool,
    },
    /// Puts an effect in a slot of a mixer track (`None` empties it). Prepare it first, at the
    /// engine's sample rate and [`MAX_BLOCK`].
    SetEffect {
        track: usize,
        slot: usize,
        effect: Option<EffectBox>,
    },
    SetEffectParam {
        track: usize,
        slot: usize,
        index: usize,
        value: f32,
    },
    SetEffectBypass {
        track: usize,
        slot: usize,
        bypassed: bool,
    },
    /// Switches all of a mixer track's effects on or off at once.
    SetTrackEffectsOn {
        track: usize,
        on: bool,
    },
    /// Where every mixer track plays to.
    SetRouting(Arc<Routing>),
    /// The delays that keep tracks with lookahead effects in time (see [`Compensation`]).
    SetCompensation(Box<Compensation>),
    /// Swaps two slots of a mixer track (to reorder its effects).
    SwapEffects {
        track: usize,
        a: usize,
        b: usize,
    },
}

/// What the audio thread reports back, read by the UI without locking.
pub struct Shared {
    pub sample_rate: u32,
    playing: AtomicBool,
    step: AtomicUsize,
    /// How far into the current step playback is, 0..1 (f32 bits).
    step_fraction: AtomicU32,
    /// Where the preview is, in frames of its sample (`u64::MAX`: nothing previewing).
    preview_position: AtomicU64,
    /// The master output's last [`SCOPE_FRAMES`] frames, as mono (f32 bits), round and round, and
    /// how many frames have been written in all: for drawing the master waveform.
    scope: Vec<AtomicU32>,
    scope_written: AtomicU64,
    /// Highest share of the time budget used by one audio callback since the UI last looked (f32 bits).
    load: AtomicU32,
    /// Highest level each channel produced since the UI last looked (f32 bits).
    channel_peak: Vec<AtomicU32>,
    /// Highest output level of each mixer track since the UI last looked, per side (f32 bits).
    track_peak: Vec<[AtomicU32; 2]>,
    /// Each effect's latest readouts (f32 bits), by track, slot and meter.
    effect_meter: Vec<AtomicU32>,
    /// How late everything is heard for delay compensation, in frames.
    compensation: AtomicUsize,
}

impl Shared {
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    /// The step playing now: within the pattern in pattern mode, from the song's start in song mode.
    pub fn step(&self) -> usize {
        self.step.load(Ordering::Relaxed)
    }

    /// Where playback is, in steps with their fraction: for a clock that moves smoothly.
    pub fn position(&self) -> f64 {
        self.step() as f64 + f32::from_bits(self.step_fraction.load(Ordering::Relaxed)) as f64
    }

    /// The master output's frames written since `since` (a count from an earlier call), as mono,
    /// oldest first, at most the last [`SCOPE_FRAMES`], into `out`; returns the count now.
    pub fn read_scope(&self, since: u64, out: &mut Vec<f32>) -> u64 {
        let written = self.scope_written.load(Ordering::Acquire);
        let from = since.max(written.saturating_sub(SCOPE_FRAMES as u64));

        for n in from..written {
            out.push(f32::from_bits(self.scope[(n % SCOPE_FRAMES as u64) as usize].load(Ordering::Relaxed)));
        }

        written
    }

    /// Where the browser's preview is, in frames of its sample; `None` when nothing is previewing.
    pub fn preview_position(&self) -> Option<u64> {
        Some(self.preview_position.load(Ordering::Relaxed)).filter(|&p| p != u64::MAX)
    }

    /// Peak audio-thread load since the last call: 1.0 means a callback took all of its time.
    pub fn take_load(&self) -> f32 {
        f32::from_bits(self.load.swap(0, Ordering::Relaxed))
    }

    pub fn take_master_peak(&self) -> [f32; 2] {
        self.take_track_peak(MASTER)
    }

    pub fn take_track_peak(&self, track: usize) -> [f32; 2] {
        self.track_peak.get(track).map_or([0.0; 2], |p| [0, 1].map(|i| f32::from_bits(p[i].swap(0, Ordering::Relaxed))))
    }

    /// An effect's readout (see its [`Effect::meter`]), as of the last block it ran.
    pub fn effect_meter(&self, track: usize, slot: usize, meter: usize) -> f32 {
        if slot >= EFFECT_SLOTS || meter >= METERS_PER_EFFECT {
            return 0.0;
        }

        let index = (track * EFFECT_SLOTS + slot) * METERS_PER_EFFECT + meter;
        self.effect_meter.get(index).map_or(0.0, |m| f32::from_bits(m.load(Ordering::Relaxed)))
    }

    /// How late everything is heard, in frames, to keep tracks with lookahead effects in time.
    pub fn compensation(&self) -> usize {
        self.compensation.load(Ordering::Relaxed)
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

    /// Queues a command, or hands it back if the queue is full.
    pub fn try_send(&mut self, command: Command) -> Result<(), Command> {
        self.commands.push(command).map_err(|rtrb::PushError::Full(command)| command)
    }

    /// Frees the samples and songs the audio thread has finished with. Call it regularly (every UI frame).
    pub fn collect_garbage(&mut self) {
        while self.garbage.pop().is_ok() {}
    }
}

#[derive(Clone)]
struct Channel {
    sample: Option<Arc<SampleData>>,
    fader: Fader,
    /// The mixer track it plays through.
    route: usize,
    /// Whether it was sounding at the end of the last chunk: a setting changed while it was silent
    /// jumps there (even if a voice starts at the same moment).
    was_sounding: bool,
}

impl Default for Channel {
    fn default() -> Self {
        Self { sample: None, fader: Fader::new(0.8), route: MASTER, was_sounding: false }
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
    /// The playlist track an audio clip is on.
    track: usize,
    /// Frames of silence before it starts (it begins between two steps).
    delay: usize,
    /// Starts again from the top at its end (previews on loop).
    looped: bool,
    /// A stem: `sample` is its Wet version and `alt` its Dry (either can be missing), and it
    /// follows its track's version and mute (see [`ClipSource::Stem`]).
    stem: bool,
    alt: Option<Arc<SampleData>>,
    /// How far a stem is between Wet (0) and Dry (1), gliding to its track's version.
    mix: f32,
    /// A stem's level: 1, or 0 while its track is muted, gliding between.
    level: f32,
}

impl Voice {
    fn is_active(&self) -> bool {
        self.sample.is_some() || self.alt.is_some()
    }

    /// Lets go of its samples, handing them back to be freed off the audio thread.
    fn release(&mut self, garbage: &mut rtrb::Producer<Garbage>) {
        retire(garbage, self.sample.take());
        retire(garbage, self.alt.take());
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
    looping: bool,
    preview_paused: bool,
    range: Option<(u64, u64)>,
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
    mixer: Vec<MixerTrack>,
    routing: Arc<Routing>,
    voices: Vec<Voice>,
    voices_started: u64,
    fade_step: f32,
    ramp_frames: usize,
    crossfade_step: f32,

    click_accent: Vec<f32>,
    click_normal: Vec<f32>,
    /// The tick playing: accent or not, and how far into it (negative: still waiting for the
    /// delay compensation).
    click: Option<(bool, i64)>,
    compensation: Box<Compensation>,
}

/// Creates the two halves of an engine running at `sample_rate`.
pub fn new(sample_rate: u32) -> (EngineHandle, Engine) {
    let (command_tx, command_rx) = rtrb::RingBuffer::new(COMMAND_CAPACITY);
    let (garbage_tx, garbage_rx) = rtrb::RingBuffer::new(GARBAGE_CAPACITY);
    let shared = Arc::new(Shared {
        sample_rate,
        playing: AtomicBool::new(false),
        step: AtomicUsize::new(0),
        step_fraction: AtomicU32::new(0),
        preview_position: AtomicU64::new(u64::MAX),
        scope: (0..SCOPE_FRAMES).map(|_| AtomicU32::new(0)).collect(),
        scope_written: AtomicU64::new(0),
        load: AtomicU32::new(0),
        channel_peak: (0..MAX_CHANNELS).map(|_| AtomicU32::new(0)).collect(),
        track_peak: (0..MIXER_TRACKS).map(|_| [AtomicU32::new(0), AtomicU32::new(0)]).collect(),
        effect_meter: (0..MIXER_TRACKS * EFFECT_SLOTS * METERS_PER_EFFECT).map(|_| AtomicU32::new(0)).collect(),
        compensation: AtomicUsize::new(0),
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
        looping: true,
        preview_paused: false,
        range: None,
        song: Arc::new(Song { patterns: vec![crate::song::Pattern::new(STEPS_PER_BAR)], ..Song::default() }),
        mode: PlayMode::Pattern(0),
        start_position: 0,
        step: 0,
        into_step: 0.0,
        trigger_pending: false,
        channels: vec![Channel::default(); MAX_CHANNELS],
        mixer: (0..MIXER_TRACKS).map(|_| MixerTrack::new(MAX_CHUNK)).collect(),
        routing: Arc::new(Routing::default()),
        voices: (0..MAX_VOICES + STEAL_ROOM).map(|_| Voice::default()).collect(),
        voices_started: 0,
        fade_step: (1.0 / (FADE_SECONDS * rate).max(1.0)) as f32,
        ramp_frames: ((RAMP_SECONDS * rate) as usize).max(1),
        crossfade_step: (1.0 / (STEM_CROSSFADE_SECONDS * rate).max(1.0)) as f32,
        click_accent: make_click(rate, 1760.0, 0.5),
        click_normal: make_click(rate, 1320.0, 0.32),
        click: None,
        compensation: Box::new(Compensation::default()),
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

                    // (Not when the end stopped playback: exporting.)
                    if self.playing {
                        self.trigger_step();
                    }
                }
            }
        }

        self.shared.step.store(self.step as usize, Ordering::Relaxed);
        let fraction = if self.playing { (self.into_step / self.step_frames()).clamp(0.0, 0.999_999) as f32 } else { 0.0 };
        self.shared.step_fraction.store(fraction.to_bits(), Ordering::Relaxed);
        self.shared.playing.store(self.playing, Ordering::Relaxed);

        if frames > 0 {
            let budget = frames as f64 / self.sample_rate;
            store_max(&self.shared.load, (started.elapsed().as_secs_f64() / budget) as f32);
        }
    }

    fn apply_commands(&mut self) {
        while let Ok(command) = self.commands.pop() {
            match command {
                Command::Reset => self.reset(),
                Command::SetLooping(on) => self.looping = on,
                Command::SetRange(range) => {
                    self.range = range.filter(|(start, end)| end > start);

                    // Playing outside the new range: go to its start.
                    if let (Some((start, end)), PlayMode::Song) = (self.range, self.mode)
                        && (self.step < start || self.step >= end)
                    {
                        self.jump(start);
                    }
                }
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
                    self.follow_stems();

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

                    for effect in self.mixer.iter_mut().flat_map(|t| t.effects.iter_mut().flatten()) {
                        effect.set_tempo(self.tempo);
                    }
                }
                Command::SetMetronome(on) => self.metronome = on,
                Command::SetSample { channel, sample } => {
                    let old = match self.channels.get_mut(channel) {
                        Some(c) => std::mem::replace(&mut c.sample, sample),
                        None => sample,
                    };
                    retire(&mut self.garbage, old);
                }
                Command::SetChannelGain { channel, gain } => {
                    if let Some(c) = self.channels.get_mut(channel) {
                        c.fader.gain = gain.max(0.0);
                    }
                }
                Command::SetChannelPan { channel, pan } => {
                    if let Some(c) = self.channels.get_mut(channel) {
                        c.fader.pan = pan.clamp(-1.0, 1.0);
                    }
                }
                Command::SetChannelMute { channel, muted } => {
                    if let Some(c) = self.channels.get_mut(channel) {
                        c.fader.muted = muted;
                    }
                }
                Command::Preview { channel } => self.start_voice(channel, 1.0, 0),
                Command::PreviewSample { sample, looped, limit } => {
                    self.stop_preview();
                    self.preview_paused = false;
                    self.claim_voice(Voice {
                        sample: Some(sample),
                        channel: PREVIEW,
                        position: 0.0,
                        rate: 1.0,
                        fade: 1.0,
                        fading: false,
                        started: 0,
                        remaining: limit.map(|frames| frames as f64),
                        track: usize::MAX,
                        delay: 0,
                        looped,
                        ..Voice::default()
                    });
                }
                Command::StopPreview => self.stop_preview(),
                Command::PausePreview(paused) => self.preview_paused = paused,
                Command::RemoveChannel { channel } => self.remove_channel(channel),
                Command::SetChannelRoute { channel, track } => {
                    if let Some(c) = self.channels.get_mut(channel) {
                        c.route = track.min(MIXER_TRACKS - 1);
                    }
                }
                Command::SetTrackGain { track, gain } => {
                    if let Some(t) = self.mixer.get_mut(track) {
                        t.fader.gain = gain.max(0.0);
                    }
                }
                Command::SetTrackPan { track, pan } => {
                    if let Some(t) = self.mixer.get_mut(track) {
                        t.fader.pan = pan.clamp(-1.0, 1.0);
                    }
                }
                Command::SetTrackMute { track, muted } => {
                    if let Some(t) = self.mixer.get_mut(track) {
                        t.muted = muted;
                    }
                    self.update_mutes();
                }
                Command::SetTrackSolo { track, solo } => {
                    if let Some(t) = self.mixer.get_mut(track) {
                        t.solo = solo && track != MASTER;
                    }
                    self.update_mutes();
                }
                Command::SetEffect { track, slot, effect } => {
                    let mut effect = effect.map(|e| e.0);

                    if let Some(effect) = effect.as_mut() {
                        effect.set_tempo(self.tempo);
                    }

                    let old = match self.mixer.get_mut(track).and_then(|t| t.effects.get_mut(slot)) {
                        Some(place) => std::mem::replace(place, effect),
                        None => effect,
                    };

                    if let Some(old) = old {
                        retire_any(&mut self.garbage, Garbage::Effect(old));
                    }
                }
                Command::SetEffectParam { track, slot, index, value } => {
                    if let Some(Some(effect)) = self.mixer.get_mut(track).and_then(|t| t.effects.get_mut(slot)) {
                        effect.set_param(index, value);
                    }
                }
                Command::SetEffectBypass { track, slot, bypassed } => {
                    if let Some(place) = self.mixer.get_mut(track).and_then(|t| t.bypassed.get_mut(slot)) {
                        *place = bypassed;
                    }
                }
                Command::SetTrackEffectsOn { track, on } => {
                    if let Some(t) = self.mixer.get_mut(track) {
                        t.effects_on = on;
                    }
                }
                Command::SetCompensation(compensation) => {
                    self.shared.compensation.store(compensation.total, Ordering::Relaxed);
                    let old = std::mem::replace(&mut self.compensation, compensation);
                    retire_any(&mut self.garbage, Garbage::Compensation(old));
                }
                Command::SetRouting(routing) => {
                    let old = std::mem::replace(&mut self.routing, routing);
                    retire_any(&mut self.garbage, Garbage::Routing(old));
                    self.update_mutes();
                }
                Command::SwapEffects { track, a, b } => {
                    if let Some(t) = self.mixer.get_mut(track)
                        && a < EFFECT_SLOTS
                        && b < EFFECT_SLOTS
                    {
                        t.effects.swap(a, b);
                        t.bypassed.swap(a, b);
                    }
                }
            }
        }
    }

    /// Mute and solo decide which tracks are silent: while any insert is soloed, the others are.
    fn update_mutes(&mut self) {
        let solo: [bool; MIXER_TRACKS] = std::array::from_fn(|t| self.mixer[t].solo);
        let any_solo = solo.iter().any(|&s| s);
        let audible = self.routing.audible(&solo);

        for (i, track) in self.mixer.iter_mut().enumerate() {
            track.fader.muted = track.muted || (any_solo && !audible[i]);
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
            // Playlist audio and previews aren't on a channel.
            if !voice.is_active() || voice.channel == PLAYLIST || voice.channel == PREVIEW {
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
            PlayMode::Song => self.range.map_or(self.start_position, |(start, _)| start),
        }
    }

    fn reset(&mut self) {
        self.playing = false;
        self.trigger_pending = false;
        self.step = 0;
        self.into_step = 0.0;
        self.click = None;

        for voice in &mut self.voices {
            voice.release(&mut self.garbage);
        }

        for channel in &mut self.channels {
            retire(&mut self.garbage, channel.sample.take());
            *channel = Channel::default();
        }

        for track in &mut self.mixer {
            for effect in track.effects.iter_mut().filter_map(Option::take) {
                retire_any(&mut self.garbage, Garbage::Effect(effect));
            }

            track.reset();
        }
    }

    fn stop_preview(&mut self) {
        for voice in self.voices.iter_mut().filter(|v| v.channel == PREVIEW) {
            voice.fading = true;
        }
    }

    fn fade_all(&mut self) {
        for voice in &mut self.voices {
            voice.fading = true;

            // One that hasn't started yet just goes.
            if voice.delay > 0 {
                voice.release(&mut self.garbage);
            }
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
            PlayMode::Pattern(index) => {
                self.step = (self.step + 1) % self.song.pattern_length(index).max(1) as u64;

                if self.step == 0 && !self.looping {
                    self.playing = false;
                }
            }
            PlayMode::Song => {
                self.step += 1;
                let (start, end) = self.range.unwrap_or((0, self.song.end()));

                if self.step >= end && !self.looping {
                    self.playing = false;
                    return;
                }

                // The end of the song (or range): back to the start, cutting audio clips still
                // ringing, and picking up those already under way there.
                if self.step >= end {
                    self.step = start;

                    for voice in self.voices.iter_mut().filter(|v| v.channel == PLAYLIST) {
                        voice.fading = true;

                        if voice.delay > 0 {
                            voice.release(&mut self.garbage);
                        }
                    }

                    self.resume_audio_clips();
                }
            }
        }
    }

    fn trigger_step(&mut self) {
        if self.metronome && self.step.is_multiple_of(STEPS_PER_BEAT as u64) {
            self.click = Some((self.step.is_multiple_of(STEPS_PER_BAR as u64), -(self.compensation.total as i64)));
        }

        // A clone of the Arc (no allocation), so the song can be read while voices start.
        let song = self.song.clone();

        match self.mode {
            PlayMode::Pattern(index) => self.trigger_pattern(&song, index, self.step as usize, 0),
            PlayMode::Song => {
                // The step covers ticks [from, to). Things placed between steps start that many
                // ticks in, as a delay counted in frames from this one: the first frame at or after
                // their exact time (this frame is `into_step` frames past the step's exact time).
                let t = TICKS_PER_STEP as i64;
                let from = self.step as i64 * t;
                let to = from + t;
                let tick_frames = self.step_frames() / TICKS_PER_STEP as f64;
                let late = self.into_step;
                let delay_for = |tick: i64| ((tick - from) as f64 * tick_frames - late - 1e-9).ceil().max(0.0) as usize;

                let step = self.step;

                for clip in song.clips.iter().filter(|c| c.overlaps_step(step)) {
                    let (start, end) = (clip.start as i64, clip.end() as i64);
                    let stem = matches!(clip.source, ClipSource::Stem { .. });

                    if song.is_track_muted(clip.track) && !stem {
                        continue;
                    }

                    match &clip.source {
                        ClipSource::Pattern(index) => {
                            // The pattern's steps fall every `t` ticks from where its first step would be.
                            let base = start - clip.offset as i64;
                            let low = from.max(start);
                            let k = (low - base + t - 1).div_euclid(t);
                            let tick = base + k * t;

                            if tick < to.min(end) {
                                let length = song.pattern_length(*index).max(1) as i64;
                                self.trigger_pattern(&song, *index, k.rem_euclid(length) as usize, delay_for(tick));
                            }
                        }
                        ClipSource::Audio(sample) if start >= from && start < to => {
                            let delay = delay_for(start);
                            self.start_audio(sample, clip.track, clip.offset as f64 * tick_frames, clip.length as f64 * tick_frames, delay);
                        }
                        ClipSource::Stem { wet, dry } if start >= from && start < to => {
                            let delay = delay_for(start);
                            self.start_stem(
                                &song,
                                wet,
                                dry,
                                clip.track,
                                clip.offset as f64 * tick_frames,
                                clip.length as f64 * tick_frames,
                                delay,
                            );
                        }
                        ClipSource::Audio(_) | ClipSource::Stem { .. } => {}
                    }
                }
            }
        }
    }

    fn trigger_pattern(&mut self, song: &Song, index: usize, step: usize, delay: usize) {
        let Some(pattern) = song.patterns.get(index) else {
            return;
        };

        for channel in 0..pattern.steps.len().min(MAX_CHANNELS) {
            let c = &self.channels[channel];

            if pattern.is_on(channel, step) && !c.fader.muted && c.sample.is_some() {
                self.start_voice(channel, 1.0, delay);
            }
        }
    }

    /// After Play or a jump in song mode: audio clips that began earlier start from their middle.
    fn resume_audio_clips(&mut self) {
        if self.mode != PlayMode::Song {
            return;
        }

        let song = self.song.clone();
        let tick_frames = self.step_frames() / TICKS_PER_STEP as f64;
        let now = self.step * TICKS_PER_STEP;

        for clip in song.clips.iter().filter(|c| c.start < now && c.end() > now) {
            let into = (now - clip.start) as f64;
            let (from, frames) = ((clip.offset as f64 + into) * tick_frames, (clip.length as f64 - into) * tick_frames);

            match &clip.source {
                ClipSource::Audio(sample) if !song.is_track_muted(clip.track) => self.start_audio(sample, clip.track, from, frames, 0),
                ClipSource::Stem { wet, dry } => self.start_stem(&song, wet, dry, clip.track, from, frames, 0),
                _ => {}
            }
        }
    }

    /// Starts a stem from `from_frame`, at its track's version and mute as they are now.
    #[allow(clippy::too_many_arguments)]
    fn start_stem(
        &mut self,
        song: &Song,
        wet: &Option<Arc<SampleData>>,
        dry: &Option<Arc<SampleData>>,
        track: usize,
        from_frame: f64,
        frames: f64,
        delay: usize,
    ) {
        let length = wet.iter().chain(dry).map(|s| s.frames()).max().unwrap_or(0);
        // Whole frames, so both versions read the very same frame and stay sample-aligned.
        let from = from_frame.round().max(0.0);

        if (wet.is_some() || dry.is_some()) && from < length as f64 {
            self.claim_voice(Voice {
                sample: wet.clone(),
                alt: dry.clone(),
                stem: true,
                mix: if song.is_track_dry(track) { 1.0 } else { 0.0 },
                level: if song.is_track_muted(track) { 0.0 } else { 1.0 },
                channel: PLAYLIST,
                position: from,
                rate: 1.0,
                fade: 1.0,
                remaining: Some(frames),
                track,
                delay,
                ..Voice::default()
            });
        }
    }

    /// A new song came: stems playing pick up their clip's versions from it (one loaded since
    /// they started, say), found by the version they already play.
    fn follow_stems(&mut self) {
        let Engine { voices, song, garbage, .. } = self;
        let same = |a: &Option<Arc<SampleData>>, b: &Option<Arc<SampleData>>| matches!((a, b), (Some(a), Some(b)) if Arc::ptr_eq(a, b));

        for voice in voices.iter_mut().filter(|v| v.stem && v.is_active()) {
            let found = song.clips.iter().find_map(|c| match &c.source {
                ClipSource::Stem { wet, dry } if same(wet, &voice.sample) || same(dry, &voice.alt) => Some((c.track, wet, dry)),
                _ => None,
            });

            if let Some((track, wet, dry)) = found {
                if !same(wet, &voice.sample) {
                    retire(garbage, std::mem::replace(&mut voice.sample, wet.clone()));
                }

                if !same(dry, &voice.alt) {
                    retire(garbage, std::mem::replace(&mut voice.alt, dry.clone()));
                }

                voice.track = track;
            }
        }
    }

    fn start_audio(&mut self, sample: &Arc<SampleData>, track: usize, from_frame: f64, frames: f64, delay: usize) {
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
                track,
                delay,
                looped: false,
                ..Voice::default()
            });
        }
    }

    fn start_voice(&mut self, channel: usize, rate: f64, delay: usize) {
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
            track: 0,
            delay,
            looped: false,
            ..Voice::default()
        });
    }

    /// Puts `voice` in a free slot. When [`MAX_VOICES`] are already sounding, the oldest gives way:
    /// it fades out quickly (in a place of its own) instead of being cut mid-wave, which clicks.
    fn claim_voice(&mut self, mut voice: Voice) {
        let sounding = self.voices.iter().filter(|v| v.is_active() && !v.fading).count();

        if sounding >= MAX_VOICES
            && let Some(oldest) = self.voices.iter_mut().filter(|v| v.is_active() && !v.fading).min_by_key(|v| v.started)
        {
            oldest.fading = true;
        }

        // A free place; failing that (every place fading too), the quietest of those fading.
        let index = self.voices.iter().position(|v| !v.is_active()).unwrap_or_else(|| {
            let quietest = self.voices.iter().enumerate().filter(|(_, v)| v.fading).min_by(|(_, a), (_, b)| a.fade.total_cmp(&b.fade));
            quietest.or_else(|| self.voices.iter().enumerate().min_by_key(|(_, v)| v.started)).map_or(0, |(i, _)| i)
        });

        self.voices_started += 1;
        voice.started = self.voices_started;
        let mut old = std::mem::replace(&mut self.voices[index], voice);
        old.release(&mut self.garbage);
    }

    fn render(&mut self, output: &mut [f32], channels: usize, frames: usize) {
        let Engine {
            voices,
            channels: rack,
            mixer,
            routing,
            song,
            garbage,
            shared,
            fade_step,
            ramp_frames,
            crossfade_step,
            sample_rate,
            preview_paused,
            compensation,
            ..
        } = self;

        for track in mixer.iter_mut() {
            track.has_input = false;
        }

        // A moved volume or pan glides to its new setting (a fixed number of frames, so the result
        // doesn't depend on the host's buffer size), or jumps there when the channel was silent.
        for channel in rack.iter_mut() {
            channel.fader.retarget(channel.was_sounding, *ramp_frames);
            channel.was_sounding = false;
        }

        // Voices, each into its mixer track.
        let mut preview_at = u64::MAX;

        for voice in voices.iter_mut() {
            if voice.stem {
                if voice.is_active() && render_stem(voice, song, mixer, frames, *fade_step, *crossfade_step) {
                    voice.release(garbage);
                }

                continue;
            }

            let Some(sample) = voice.sample.as_ref() else {
                continue;
            };

            // A paused preview holds its place.
            if voice.channel == PREVIEW && !voice.fading {
                preview_at = voice.position as u64;

                if *preview_paused {
                    continue;
                }
            }

            // Audio clips play at their own level, through their playlist track's mixer track;
            // channels through their rack settings and routing.
            let channel = rack.get(voice.channel);
            let route = channel.map_or_else(|| song.track_route(voice.track), |c| c.route);
            let (left, right) = mixer[route.min(MIXER_TRACKS - 1)].input(frames);
            let length = sample.frames();
            let mut finished = false;
            let mut peak = 0.0f32;

            // A voice placed between steps waits its turn.
            let wait = voice.delay.min(frames);
            voice.delay -= wait;

            for i in wait..frames {
                if voice.looped && voice.position as usize >= length {
                    voice.position -= length as f64;
                }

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

                let gain = match channel {
                    Some(c) => c.fader.gain_at(i),
                    None if voice.channel == PREVIEW => [PREVIEW_GAIN; 2],
                    None => [1.0, 1.0],
                };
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
                voice.release(garbage);
            }
        }

        for channel in rack.iter_mut() {
            channel.fader.advance(frames);
        }

        shared.preview_position.store(preview_at, Ordering::Relaxed);

        for voice in voices.iter().filter(|v| v.is_active()) {
            if let Some(channel) = rack.get_mut(voice.channel) {
                channel.was_sounding = true;
            }
        }

        // Delay compensation: each track's own sources wait to line up with what other tracks
        // play into it (only where something lookahead runs: see Compensation).
        for (track, delay) in mixer.iter_mut().zip(compensation.input.iter_mut()) {
            if let Some(delay) = delay
                && (track.has_input || delay.busy())
            {
                let (l, r) = track.input(frames);
                delay.process(l, r);
            }
        }

        // The inserts, each through its effects and fader into the tracks it plays to, in an
        // order where every track has all its input before it runs.
        for &index in routing.order() {
            let playing =
                mixer[index].process(frames, *sample_rate, *ramp_frames, |slot, effect| publish_meters(shared, index, slot, effect));
            let delay = &mut compensation.output[index];

            if playing {
                let [l, r] = &mixer[index].buffer;
                store_peaks(&shared.track_peak[index], &l[..frames], &r[..frames]);
            } else if delay.as_ref().is_some_and(|d| d.busy()) {
                // Silent now, but what went into its delay still has to come out.
                let [l, r] = &mut mixer[index].buffer;
                l[..frames].fill(0.0);
                r[..frames].fill(0.0);
            } else {
                continue;
            }

            if let Some(delay) = delay {
                let [l, r] = &mut mixer[index].buffer;
                delay.process(&mut l[..frames], &mut r[..frames]);
            }

            for &destination in routing.sends(index) {
                if let Ok([source, target]) = mixer.get_disjoint_mut([index, destination]) {
                    let [l, r] = &source.buffer;
                    let (tl, tr) = target.input(frames);

                    for i in 0..frames {
                        tl[i] += l[i];
                        tr[i] += r[i];
                    }
                }
            }
        }

        let master = &mut mixer[MASTER];

        // The master, then the metronome (it doesn't go through the master's effects).
        let playing = master.process(frames, *sample_rate, *ramp_frames, |slot, effect| publish_meters(shared, MASTER, slot, effect));

        if !playing {
            master.buffer[0][..frames].fill(0.0);
            master.buffer[1][..frames].fill(0.0);
        }

        let [left, right] = &mut master.buffer;

        // Sanitise (an effect gone wrong mustn't reach the speakers) and meter.
        for v in left[..frames].iter_mut().chain(right[..frames].iter_mut()) {
            if !v.is_finite() {
                *v = 0.0;
            }
        }

        store_peaks(&shared.track_peak[MASTER], &left[..frames], &right[..frames]);

        // The tick waits as long as the compensation holds everything else back.
        if let Some((accent, position)) = self.click {
            let click = if accent { &self.click_accent } else { &self.click_normal };

            for i in 0..frames {
                let at = position + i as i64;

                if at >= 0 && (at as usize) < click.len() {
                    left[i] += click[at as usize];
                    right[i] += click[at as usize];
                }
            }

            let next = position + frames as i64;
            self.click = (next < click.len() as i64).then_some((accent, next));
        }

        // For the master waveform.
        let written = shared.scope_written.load(Ordering::Relaxed);

        for i in 0..frames {
            let at = ((written + i as u64) % SCOPE_FRAMES as u64) as usize;
            shared.scope[at].store((0.5 * (left[i] + right[i])).to_bits(), Ordering::Relaxed);
        }

        shared.scope_written.store(written + frames as u64, Ordering::Release);

        // Write out interleaved.
        for i in 0..frames {
            let (l, r) = (left[i], right[i]);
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
    }
}

/// Plays a stem into its track's mixer track: its Wet and Dry versions read in step, mixed by its
/// crossfade (only one is heard but for the moment of a switch), at its track's mute level.
/// Returns whether it has finished.
fn render_stem(voice: &mut Voice, song: &Song, mixer: &mut [MixerTrack], frames: usize, fade_step: f32, crossfade_step: f32) -> bool {
    let (left, right) = mixer[song.track_route(voice.track).min(MIXER_TRACKS - 1)].input(frames);
    let target_mix = if song.is_track_dry(voice.track) { 1.0 } else { 0.0 };
    let target_level = if song.is_track_muted(voice.track) { 0.0 } else { 1.0 };
    let glide = |value: &mut f32, target: f32| {
        *value = if *value < target { (*value + crossfade_step).min(target) } else { (*value - crossfade_step).max(target) };
    };
    let wet = voice.sample.as_deref();
    let dry = voice.alt.as_deref();
    let length = wet.iter().chain(dry.iter()).map(|s| s.frames()).max().unwrap_or(0);
    let read = |sample: Option<&SampleData>, i: usize| sample.filter(|s| i < s.frames()).map_or((0.0, 0.0), |s| (s.left[i], s.right[i]));

    let wait = voice.delay.min(frames);
    voice.delay -= wait;

    for i in wait..frames {
        let index = voice.position as usize;

        if index >= length || voice.fade <= 0.0 {
            return true;
        }

        glide(&mut voice.mix, target_mix);
        glide(&mut voice.level, target_level);
        let gain = voice.fade * voice.level;

        if gain > 0.0 {
            let (wl, wr) = if voice.mix < 1.0 { read(wet, index) } else { (0.0, 0.0) };
            let (dl, dr) = if voice.mix > 0.0 { read(dry, index) } else { (0.0, 0.0) };
            left[i] += (wl + (dl - wl) * voice.mix) * gain;
            right[i] += (wr + (dr - wr) * voice.mix) * gain;
        }

        voice.position += 1.0;

        if let Some(remaining) = voice.remaining.as_mut() {
            *remaining -= 1.0;

            if *remaining <= 0.0 {
                voice.fading = true;
            }
        }

        if voice.fading {
            voice.fade -= fade_step;
        }
    }

    false
}

fn store_peaks(meter: &[AtomicU32; 2], left: &[f32], right: &[f32]) {
    store_max(&meter[0], left.iter().fold(0.0f32, |m, v| m.max(v.abs())));
    store_max(&meter[1], right.iter().fold(0.0f32, |m, v| m.max(v.abs())));
}

fn publish_meters(shared: &Shared, track: usize, slot: usize, effect: &dyn Effect) {
    let base = (track * EFFECT_SLOTS + slot) * METERS_PER_EFFECT;

    for k in 0..METERS_PER_EFFECT {
        shared.effect_meter[base + k].store(effect.meter(k).to_bits(), Ordering::Relaxed);
    }
}
