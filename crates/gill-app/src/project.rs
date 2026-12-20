//! What the user has made: channels, patterns, and clips on the playlist's tracks. The UI edits
//! this, and [`Project::song`] turns it into what the engine plays.

use std::sync::Arc;

use gill_engine::engine::{MAX_BLOCK, MAX_STEPS, STEPS_PER_BAR};
use std::path::PathBuf;

use gill_engine::gill_dsp::convolver::{Convolver, IrSender, PreparedIr};
use gill_engine::gill_dsp::eq::Eq as EqEffect;
use gill_engine::gill_dsp::{Effect, Kind};
use gill_engine::song::{DEFAULT_TRACKS, MAX_TRACKS, TICKS_PER_STEP};
use gill_engine::{
    Clip, ClipSource, Command, Compensation, EFFECT_SLOTS, EffectBox, MASTER, MIXER_TRACKS, Pattern, Routing, SampleData, Song,
};

pub const DEFAULT_GAIN: f32 = 0.8;

pub struct ChannelUi {
    pub name: String,
    pub sample: Arc<SampleData>,
    pub gain: f32,
    pub pan: f32,
    pub muted: bool,
    /// The mixer track it plays through.
    pub route: usize,
    /// What the activity light shows, falling back slowly after each hit.
    pub level: f32,
}

pub struct PatternUi {
    pub name: String,
    /// In steps: 16, 32 or 64.
    pub length: usize,
    /// One row per channel, in rack order.
    pub steps: Vec<[bool; MAX_STEPS]>,
}

impl PatternUi {
    /// Whether any channel plays on this step (for drawing the pattern in a clip).
    pub fn any_on(&self, step: usize) -> bool {
        step < MAX_STEPS && self.steps.iter().any(|row| row[step])
    }
}

#[derive(Clone)]
pub enum ClipKind {
    Pattern(usize),
    Audio(Arc<SampleData>),
    /// A stem imported from FL Studio, with its Wet and Dry versions (its track picks one).
    Stem(StemClip),
}

/// One version of a stem: its file, and its audio once loaded (a version is loaded when it's
/// first played, so a big project needn't hold both in memory).
#[derive(Clone)]
pub struct StemSide {
    pub path: PathBuf,
    pub sample: Option<Arc<SampleData>>,
}

#[derive(Clone)]
pub struct StemClip {
    pub name: String,
    pub wet: Option<StemSide>,
    pub dry: Option<StemSide>,
}

impl StemClip {
    pub fn side(&self, dry: bool) -> Option<&StemSide> {
        if dry { self.dry.as_ref() } else { self.wet.as_ref() }
    }

    pub fn has_both(&self) -> bool {
        self.wet.is_some() && self.dry.is_some()
    }

    /// The loaded audio of both versions.
    pub fn samples(&self) -> impl Iterator<Item = &Arc<SampleData>> {
        self.wet.iter().chain(&self.dry).filter_map(|s| s.sample.as_ref())
    }
}

/// An audio clip's own settings (double-click the clip): its level, pitch and so on. The audio it
/// plays is made from the original with these, on a background thread, when they change.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ClipSettings {
    pub gain_db: f32,
    /// -1 left to 1 right (balance).
    pub pan: f32,
    pub semitones: i32,
    pub cents: i32,
    /// Stretch keeps the length when the pitch changes (and lets it be changed on its own);
    /// otherwise the clip is resampled, pitch and speed together.
    pub stretch_mode: bool,
    /// How long, as a share of its length (stretch mode): 2.0 is twice as long.
    pub stretch: f32,
    pub reverse: bool,
    /// Brings the loudest point up (or down) to just under 0 dB.
    pub normalize: bool,
    pub fade_in_ms: f32,
    pub fade_out_ms: f32,
}

impl Default for ClipSettings {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            pan: 0.0,
            semitones: 0,
            cents: 0,
            stretch_mode: false,
            stretch: 1.0,
            reverse: false,
            normalize: false,
            fade_in_ms: 0.0,
            fade_out_ms: 0.0,
        }
    }
}

impl ClipSettings {
    /// The settings kept to what the clip window offers. A project file can say anything: a pitch
    /// of -1000 semitones would ask for more audio than any Mac has memory for, and crash on open.
    pub fn clamped(&self) -> Self {
        let finite = |v: f32, default: f32| if v.is_finite() { v } else { default };

        Self {
            gain_db: finite(self.gain_db, 0.0).clamp(-24.0, 12.0),
            pan: finite(self.pan, 0.0).clamp(-1.0, 1.0),
            semitones: self.semitones.clamp(-12, 12),
            cents: self.cents.clamp(-100, 100),
            stretch: finite(self.stretch, 1.0).clamp(0.5, 2.0),
            fade_in_ms: finite(self.fade_in_ms, 0.0).clamp(0.0, 2000.0),
            fade_out_ms: finite(self.fade_out_ms, 0.0).clamp(0.0, 2000.0),
            ..self.clone()
        }
    }
}

/// An audio clip with settings of its own: the original audio, and the settings.
#[derive(Clone)]
pub struct ClipEdit {
    pub original: Arc<SampleData>,
    pub settings: ClipSettings,
}

/// The audio a clip plays: the original, changed by its settings. Keeps the original's name and
/// file (a project saves the file, and the settings).
pub fn process_clip(original: &SampleData, s: &ClipSettings, sample_rate: f64) -> SampleData {
    use gill_engine::gill_dsp::stretch;

    let s = &s.clamped();

    let ratio = 2f64.powf((s.semitones as f64 + s.cents as f64 / 100.0) / 12.0);
    let (mut left, mut right) = if s.stretch_mode {
        let (l, r) = stretch::time_stretch(&original.left, &original.right, ratio * s.stretch.clamp(0.25, 4.0) as f64);
        if (ratio - 1.0).abs() < 1e-9 { (l, r) } else { (stretch::resample(&l, ratio), stretch::resample(&r, ratio)) }
    } else if (ratio - 1.0).abs() < 1e-9 {
        (original.left.clone(), original.right.clone())
    } else {
        (stretch::resample(&original.left, ratio), stretch::resample(&original.right, ratio))
    };

    let frames = left.len().min(right.len());
    left.truncate(frames);
    right.truncate(frames);

    if s.reverse {
        left.reverse();
        right.reverse();
    }

    let mut gain = 10f32.powf(s.gain_db / 20.0);

    if s.normalize {
        let peak = left.iter().chain(&right).fold(0.0f32, |m, v| m.max(v.abs()));

        if peak > 1e-6 {
            gain *= 0.989 / peak; // -0.1 dB
        }
    }

    let pan = s.pan.clamp(-1.0, 1.0);
    let (gl, gr) = (gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0));
    let fade_in = (s.fade_in_ms.max(0.0) as f64 * 0.001 * sample_rate) as usize;
    let fade_out = (s.fade_out_ms.max(0.0) as f64 * 0.001 * sample_rate) as usize;

    for i in 0..frames {
        let mut g = 1.0f32;

        if i < fade_in {
            g *= i as f32 / fade_in as f32;
        }

        if frames - i <= fade_out {
            g *= (frames - i) as f32 / fade_out as f32;
        }

        left[i] *= gl * g;
        right[i] *= gr * g;
    }

    let mut processed = SampleData::from_channels(original.name.clone(), left, right);
    processed.path = original.path.clone();
    processed
}

/// A clip on the playlist; times in ticks ([`TICKS_PER_STEP`] to a sixteenth note).
#[derive(Clone)]
pub struct ClipUi {
    pub track: usize,
    pub start: u64,
    pub length: u64,
    pub offset: u64,
    pub kind: ClipKind,
    /// An audio clip's own settings, if it has been given any.
    pub edit: Option<ClipEdit>,
}

impl ClipUi {
    pub fn end(&self) -> u64 {
        self.start + self.length
    }
}

pub struct TrackUi {
    pub name: String,
    pub muted: bool,
    /// The mixer track its audio clips play through.
    pub route: usize,
    /// Which version its stems play: Dry, or Wet.
    pub dry: bool,
    /// Its stem had no sound when it was exported (shown on the track; not an error).
    pub silent: bool,
}

/// An effect in a mixer slot, as the UI keeps it: its settings (the audio thread has its own copy).
pub struct EffectUi {
    pub kind: Kind,
    pub values: Vec<f32>,
    pub bypassed: bool,
    /// For the convolver: hands the running copy your own impulse responses, and the one loaded.
    pub ir_sender: Option<IrSender>,
    pub custom_ir: Option<CustomIr>,
    /// For the convolver: an impulse response of your own the project names but that couldn't be
    /// found (kept so saving doesn't drop it).
    pub missing_ir: Option<PathBuf>,
    /// For the EQ: a copy that isn't run, only asked for its curve.
    pub curve: Option<Box<EqEffect>>,
    /// The EQ band being edited.
    pub band: usize,
    /// The readouts as shown, falling back smoothly.
    pub meters: [f32; 3],
}

/// An impulse response of your own, loaded into a convolver.
#[derive(Clone)]
pub struct CustomIr {
    pub name: String,
    pub path: Option<PathBuf>,
    pub ir: Arc<PreparedIr>,
}

impl EffectUi {
    /// An effect at its default settings (no running copy yet: see [`EffectUi::instance`]).
    pub fn new(kind: Kind, sample_rate: f64) -> Self {
        let curve = (kind == Kind::Eq).then(|| {
            let mut eq = Box::new(EqEffect::new());
            eq.prepare(sample_rate, MAX_BLOCK);
            eq
        });
        let values = kind.params().iter().map(|p| p.default).collect();
        Self {
            kind,
            values,
            bypassed: false,
            ir_sender: None,
            custom_ir: None,
            missing_ir: None,
            curve,
            band: 2,
            meters: [0.0, -120.0, -120.0],
        }
    }

    /// A new effect at its default settings, and its running copy for the audio thread.
    pub fn create(kind: Kind, sample_rate: f64) -> (Self, EffectBox) {
        let mut ui = Self::new(kind, sample_rate);
        let (effect, sender) = ui.instance(sample_rate);
        ui.ir_sender = sender;
        (ui, effect)
    }

    /// A running copy with these settings (and impulse response), prepared for the audio thread, and
    /// for a convolver the handle for sending it new impulse responses.
    pub fn instance(&self, sample_rate: f64) -> (EffectBox, Option<IrSender>) {
        let mut sender = None;
        let mut effect: Box<dyn Effect> = if self.kind == Kind::Convolver {
            let mut convolver = Convolver::new();
            sender = convolver.sender();
            Box::new(convolver)
        } else {
            self.kind.create()
        };
        effect.prepare(sample_rate, MAX_BLOCK);

        for (index, &value) in self.values.iter().enumerate() {
            effect.set_param(index, value);
        }

        if let (Some(custom), Some(sender)) = (&self.custom_ir, sender.as_mut()) {
            sender.send(custom.ir.clone());
        }

        (EffectBox(effect), sender)
    }

    /// Settings read back from a project file (by parameter id; unknown ones are skipped).
    pub fn set_by_id(&mut self, id: &str, value: f32) {
        if let Some(index) = self.kind.params().iter().position(|p| p.id == id) {
            self.set(index, value);
        }
    }

    /// Changes a setting here (the caller tells the engine).
    pub fn set(&mut self, index: usize, value: f32) {
        if let (Some(slot), Some(info)) = (self.values.get_mut(index), self.kind.params().get(index)) {
            *slot = value.clamp(info.min, info.max);

            if let Some(curve) = self.curve.as_mut() {
                curve.set_param(index, *slot);
            }
        }
    }
}

pub struct MixerTrackUi {
    pub name: String,
    /// Whether the name was given by the user (or a channel); otherwise it follows the number.
    pub named: bool,
    pub gain: f32,
    pub pan: f32,
    pub muted: bool,
    pub solo: bool,
    /// The switch for all its effects at once.
    pub effects_on: bool,
    pub effects: [Option<EffectUi>; EFFECT_SLOTS],
    /// What the meter shows per side, falling back slowly.
    pub level: [f32; 2],
}

impl MixerTrackUi {
    fn new(index: usize) -> Self {
        Self {
            name: default_track_name(index),
            named: false,
            gain: 1.0,
            pan: 0.0,
            muted: false,
            solo: false,
            effects_on: true,
            effects: Default::default(),
            level: [0.0; 2],
        }
    }
}

pub fn default_track_name(index: usize) -> String {
    if index == MASTER { "Master".into() } else { format!("Insert {index}") }
}

pub struct Project {
    pub channels: Vec<ChannelUi>,
    pub patterns: Vec<PatternUi>,
    pub clips: Vec<ClipUi>,
    pub tracks: Vec<TrackUi>,
    pub mixer: Vec<MixerTrackUi>,
    /// The takes recorded in this project (newest last), whether or not they're on the playlist.
    pub takes: Vec<PathBuf>,
    /// Where each mixer track plays to.
    pub routing: Routing,
    /// The pattern the channel rack shows and edits.
    pub current_pattern: usize,
}

impl Default for Project {
    fn default() -> Self {
        Self::new()
    }
}

impl Project {
    pub fn new() -> Self {
        let mut project = Self {
            channels: Vec::new(),
            patterns: Vec::new(),
            clips: Vec::new(),
            tracks: Vec::new(),
            mixer: (0..MIXER_TRACKS).map(MixerTrackUi::new).collect(),
            takes: Vec::new(),
            routing: Routing::default(),
            current_pattern: 0,
        };
        project.add_pattern();

        for _ in 0..DEFAULT_TRACKS {
            project.add_track();
        }

        project
    }

    /// Frames each mixer track's effects hold its sound back (lookahead), as they're set now.
    pub fn latencies(&self, sample_rate: f64) -> [usize; MIXER_TRACKS] {
        std::array::from_fn(|t| {
            self.mixer
                .get(t)
                .filter(|track| track.effects_on)
                .map_or(0, |track| track.effects.iter().flatten().filter(|e| !e.bypassed).map(|e| e.kind.latency(sample_rate)).sum())
        })
    }

    /// The delays that keep every track in time with the ones whose effects look ahead.
    pub fn compensation(&self, sample_rate: f64) -> Compensation {
        Compensation::plan(&self.latencies(sample_rate), &self.routing)
    }

    pub fn add_track(&mut self) -> bool {
        if self.tracks.len() >= MAX_TRACKS {
            return false;
        }

        self.tracks.push(TrackUi {
            name: format!("Track {}", self.tracks.len() + 1),
            muted: false,
            route: MASTER,
            dry: false,
            silent: false,
        });
        true
    }

    /// Adds a track below the last when the last has a clip on it (so there's always an empty one
    /// to paint on). Returns whether it did.
    pub fn keep_a_spare_track(&mut self) -> bool {
        let last = self.tracks.len().checked_sub(1);
        last.is_some_and(|last| self.clips.iter().any(|c| c.track == last)) && self.add_track()
    }

    /// Adds an empty one-bar pattern and returns its index.
    pub fn add_pattern(&mut self) -> usize {
        let number = self.patterns.len() + 1;
        self.patterns.push(PatternUi {
            name: format!("Pattern {number}"),
            length: STEPS_PER_BAR,
            steps: vec![[false; MAX_STEPS]; self.channels.len()],
        });
        self.patterns.len() - 1
    }

    pub fn pattern(&self) -> &PatternUi {
        &self.patterns[self.current_pattern.min(self.patterns.len() - 1)]
    }

    pub fn pattern_mut(&mut self) -> &mut PatternUi {
        let index = self.current_pattern.min(self.patterns.len() - 1);
        &mut self.patterns[index]
    }

    /// The first insert no channel plays through (and nobody has named), for a new channel.
    pub fn free_insert(&self) -> Option<usize> {
        (1..self.mixer.len()).find(|&i| !self.mixer[i].named && self.channels.iter().all(|c| c.route != i))
    }

    pub fn add_channel(&mut self, channel: ChannelUi) {
        self.channels.push(channel);

        for pattern in &mut self.patterns {
            pattern.steps.push([false; MAX_STEPS]);
        }
    }

    pub fn remove_channel(&mut self, index: usize) {
        if index < self.channels.len() {
            self.channels.remove(index);

            for pattern in &mut self.patterns {
                if index < pattern.steps.len() {
                    pattern.steps.remove(index);
                }
            }
        }
    }

    /// The step on the current pattern.
    pub fn set_step(&mut self, channel: usize, step: usize, on: bool) {
        if let Some(row) = self.pattern_mut().steps.get_mut(channel)
            && step < MAX_STEPS
        {
            row[step] = on;
        }
    }

    /// Where the song ends, in steps: the last clip's end, rounded up to a bar.
    pub fn end(&self) -> u64 {
        let last = self.clips.iter().map(ClipUi::end).max().unwrap_or(0).div_ceil(TICKS_PER_STEP);
        last.div_ceil(STEPS_PER_BAR as u64).max(1) * STEPS_PER_BAR as u64
    }

    /// What the engine plays.
    pub fn song(&self) -> Song {
        Song {
            patterns: self.patterns.iter().map(|p| Pattern { length: p.length, steps: p.steps.clone() }).collect(),
            clips: self
                .clips
                .iter()
                .map(|c| Clip {
                    track: c.track,
                    start: c.start,
                    length: c.length,
                    offset: c.offset,
                    source: match &c.kind {
                        ClipKind::Pattern(i) => ClipSource::Pattern(*i),
                        ClipKind::Audio(sample) => ClipSource::Audio(sample.clone()),
                        ClipKind::Stem(stem) => ClipSource::Stem {
                            wet: stem.wet.as_ref().and_then(|s| s.sample.clone()),
                            dry: stem.dry.as_ref().and_then(|s| s.sample.clone()),
                        },
                    },
                })
                .collect(),
            muted_tracks: self.tracks.iter().map(|t| t.muted).collect(),
            track_routes: self.tracks.iter().map(|t| t.route).collect(),
            dry_tracks: self.tracks.iter().map(|t| t.dry).collect(),
        }
    }

    /// Whether any clip on the track is a stem, and whether every one there has both versions.
    pub fn track_stems(&self, track: usize) -> Option<bool> {
        let mut stems = self.clips.iter().filter(|c| c.track == track).filter_map(|c| match &c.kind {
            ClipKind::Stem(stem) => Some(stem.has_both()),
            _ => None,
        });
        let first = stems.next()?;
        Some(stems.fold(first, |all, both| all && both))
    }

    pub fn has_stems(&self) -> bool {
        self.clips.iter().any(|c| matches!(c.kind, ClipKind::Stem(_)))
    }

    /// Switches the track's stems to Dry or Wet, where they have that version. Returns whether it changed.
    pub fn set_stem_version(&mut self, track: usize, dry: bool) -> bool {
        let has = |stem: &StemClip| stem.side(dry).is_some();
        let possible = self.clips.iter().filter(|c| c.track == track).any(|c| matches!(&c.kind, ClipKind::Stem(s) if has(s)));

        match self.tracks.get_mut(track) {
            Some(t) if possible && t.dry != dry => {
                t.dry = dry;
                true
            }
            _ => false,
        }
    }

    /// The stem files the project plays but hasn't loaded yet (each track's version).
    pub fn stems_to_load(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self
            .clips
            .iter()
            .filter_map(|c| match &c.kind {
                ClipKind::Stem(stem) => {
                    let dry = self.tracks.get(c.track).is_some_and(|t| t.dry);
                    stem.side(dry).filter(|s| s.sample.is_none()).map(|s| s.path.clone())
                }
                _ => None,
            })
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }

    /// Puts a loaded stem in every clip that uses its file. Returns whether any did.
    pub fn fill_stem(&mut self, path: &std::path::Path, sample: &Arc<SampleData>) -> bool {
        let mut filled = false;

        for clip in &mut self.clips {
            if let ClipKind::Stem(stem) = &mut clip.kind {
                for side in [stem.wet.as_mut(), stem.dry.as_mut()].into_iter().flatten() {
                    if side.path == path && side.sample.is_none() {
                        side.sample = Some(sample.clone());
                        filled = true;
                    }
                }
            }
        }

        filled
    }

    /// The samples the project's audio comes from, as loaded from their files: the channels', and
    /// the clips' (for an edited clip, its original: the audio made from it carries the same path
    /// and must never stand in for the file).
    pub fn source_samples(&self) -> Vec<Arc<SampleData>> {
        let clips = self.clips.iter().flat_map(|c| match (&c.kind, &c.edit) {
            (_, Some(edit)) => vec![edit.original.clone()],
            (ClipKind::Audio(s), None) => vec![s.clone()],
            (ClipKind::Stem(stem), None) => stem.samples().cloned().collect(),
            (ClipKind::Pattern(_), None) => vec![],
        });
        self.channels.iter().map(|c| c.sample.clone()).chain(clips).collect()
    }

    /// Whether a sample file is used anywhere: by a channel or a clip.
    pub fn uses(&self, path: &std::path::Path) -> bool {
        let is = |s: &SampleData| s.path.as_deref() == Some(path);
        let stem_uses = |stem: &StemClip| stem.wet.iter().chain(&stem.dry).any(|s| s.path == path);
        self.channels.iter().any(|c| is(&c.sample))
            || self.clips.iter().any(|c| match &c.kind {
                ClipKind::Audio(s) => is(s),
                ClipKind::Stem(stem) => stem_uses(stem),
                ClipKind::Pattern(_) => false,
            })
    }

    /// A clip's natural length in ticks: its pattern's, or as long as the sample lasts at `tempo`.
    pub fn natural_length(&self, kind: &ClipKind, tempo: f64, sample_rate: f64) -> u64 {
        match kind {
            ClipKind::Pattern(i) => self.patterns.get(*i).map_or(STEPS_PER_BAR, |p| p.length) as u64 * TICKS_PER_STEP,
            ClipKind::Audio(sample) => ticks_for(sample.frames(), tempo, sample_rate),
            ClipKind::Stem(stem) => ticks_for(stem.samples().map(|s| s.frames()).max().unwrap_or(1), tempo, sample_rate),
        }
    }

    pub fn clip_name(&self, kind: &ClipKind) -> String {
        match kind {
            ClipKind::Pattern(i) => self.patterns.get(*i).map_or_else(|| "Pattern".into(), |p| p.name.clone()),
            ClipKind::Audio(sample) => sample.name.clone(),
            ClipKind::Stem(stem) => stem.name.clone(),
        }
    }
}

/// How many ticks `frames` last at `tempo` (rounded up: a clip holds all of them).
pub fn ticks_for(frames: usize, tempo: f64, sample_rate: f64) -> u64 {
    let tick_frames = sample_rate * 60.0 / tempo / 4.0 / TICKS_PER_STEP as f64;
    ((frames as f64 / tick_frames).ceil() as u64).max(1)
}

/// Stems keep their place in time when the tempo changes (they're audio recorded at the old
/// one): their clips' start, length and trim move with it, so nothing is cut or stretched.
pub fn keep_stems_in_time(clips: &mut [ClipUi], old_tempo: f64, new_tempo: f64) {
    let ratio = new_tempo / old_tempo;

    if !ratio.is_finite() || ratio <= 0.0 || (ratio - 1.0).abs() < 1e-12 {
        return;
    }

    let scale = |ticks: u64| (ticks as f64 * ratio).round() as u64;

    for clip in clips.iter_mut().filter(|c| matches!(c.kind, ClipKind::Stem(_))) {
        clip.start = scale(clip.start);
        clip.offset = scale(clip.offset);
        // Rounded up, so the end of the audio isn't cut by a tick.
        clip.length = ((clip.length as f64 * ratio).ceil() as u64).max(1);
    }
}

/// Solo by right-click: everything but `index` muted; or, when `index` is already the only one on,
/// everything on again.
pub fn solo_flags(muted: &[bool], index: usize) -> Vec<bool> {
    let only_this = muted.iter().enumerate().all(|(i, &m)| m == (i != index));

    if only_this { vec![false; muted.len()] } else { (0..muted.len()).map(|i| i != index).collect() }
}

/// Everything the engine needs to play `project` from scratch, after a [`Command::Reset`]: the
/// channels, the mixer (with new running copies of the effects), the routing and the song. The
/// convolvers' senders are kept in the project when `keep_senders` (the live engine), so new
/// impulse responses can reach them.
pub fn project_commands(project: &mut Project, sample_rate: f64, keep_senders: bool) -> Vec<Command> {
    let mut commands = Vec::new();

    for (channel, c) in project.channels.iter().enumerate() {
        commands.push(Command::SetSample { channel, sample: Some(c.sample.clone()) });
        commands.push(Command::SetChannelGain { channel, gain: c.gain });
        commands.push(Command::SetChannelPan { channel, pan: c.pan });
        commands.push(Command::SetChannelMute { channel, muted: c.muted });
        commands.push(Command::SetChannelRoute { channel, track: c.route });
    }

    for (track, t) in project.mixer.iter_mut().enumerate() {
        commands.push(Command::SetTrackGain { track, gain: t.gain });
        commands.push(Command::SetTrackPan { track, pan: t.pan });
        commands.push(Command::SetTrackMute { track, muted: t.muted });
        commands.push(Command::SetTrackSolo { track, solo: t.solo });
        commands.push(Command::SetTrackEffectsOn { track, on: t.effects_on });

        for (slot, effect) in t.effects.iter_mut().enumerate() {
            if let Some(effect) = effect {
                let (instance, sender) = effect.instance(sample_rate);

                if keep_senders {
                    effect.ir_sender = sender;
                }

                commands.push(Command::SetEffect { track, slot, effect: Some(instance) });
                commands.push(Command::SetEffectBypass { track, slot, bypassed: effect.bypassed });
            }
        }
    }

    commands.push(Command::SetRouting(Arc::new(project.routing.clone())));
    commands.push(Command::SetCompensation(Box::new(project.compensation(sample_rate))));
    commands.push(Command::SetSong(Arc::new(project.song())));
    commands
}

/// What the engine needs to go from playing `old` to playing `new` without stopping: settings that
/// changed are sent, and effects of the same kind (with the same impulse response) are kept running
/// and moved into `new`, so their sound carries on. Effects that came or went are made or removed.
/// Nothing is reset, so playback goes on through it (going back in the History).
pub fn update_commands(old: &mut Project, new: &mut Project, sample_rate: f64) -> Vec<Command> {
    let mut commands = Vec::new();

    for channel in 0..old.channels.len().max(new.channels.len()) {
        let before = old.channels.get(channel);

        match new.channels.get(channel) {
            Some(c) => {
                if before.is_none_or(|b| !Arc::ptr_eq(&b.sample, &c.sample)) {
                    commands.push(Command::SetSample { channel, sample: Some(c.sample.clone()) });
                }

                commands.push(Command::SetChannelGain { channel, gain: c.gain });
                commands.push(Command::SetChannelPan { channel, pan: c.pan });
                commands.push(Command::SetChannelMute { channel, muted: c.muted });
                commands.push(Command::SetChannelRoute { channel, track: c.route });
            }
            None => commands.push(Command::SetSample { channel, sample: None }),
        }
    }

    for (track, (before, after)) in old.mixer.iter_mut().zip(new.mixer.iter_mut()).enumerate() {
        if before.gain != after.gain {
            commands.push(Command::SetTrackGain { track, gain: after.gain });
        }

        if before.pan != after.pan {
            commands.push(Command::SetTrackPan { track, pan: after.pan });
        }

        if before.muted != after.muted {
            commands.push(Command::SetTrackMute { track, muted: after.muted });
        }

        if before.solo != after.solo {
            commands.push(Command::SetTrackSolo { track, solo: after.solo });
        }

        if before.effects_on != after.effects_on {
            commands.push(Command::SetTrackEffectsOn { track, on: after.effects_on });
        }

        for (slot, (was, will)) in before.effects.iter_mut().zip(after.effects.iter_mut()).enumerate() {
            match (was.take(), will.as_mut()) {
                (Some(mut running), Some(wanted)) if same_running_effect(&running, wanted) => {
                    for (index, &value) in wanted.values.iter().enumerate() {
                        if running.values.get(index) != Some(&value) {
                            running.set(index, value);
                            commands.push(Command::SetEffectParam { track, slot, index, value });
                        }
                    }

                    if running.bypassed != wanted.bypassed {
                        running.bypassed = wanted.bypassed;
                        commands.push(Command::SetEffectBypass { track, slot, bypassed: wanted.bypassed });
                    }

                    running.missing_ir = wanted.missing_ir.take();
                    *will = Some(running);
                }
                (_, Some(wanted)) => {
                    let (instance, sender) = wanted.instance(sample_rate);
                    wanted.ir_sender = sender;
                    commands.push(Command::SetEffect { track, slot, effect: Some(instance) });
                    commands.push(Command::SetEffectBypass { track, slot, bypassed: wanted.bypassed });
                }
                (Some(_), None) => commands.push(Command::SetEffect { track, slot, effect: None }),
                (None, None) => {}
            }
        }
    }

    if old.routing != new.routing {
        commands.push(Command::SetRouting(Arc::new(new.routing.clone())));
    }

    if old.latencies(sample_rate) != new.latencies(sample_rate) || old.routing != new.routing {
        commands.push(Command::SetCompensation(Box::new(new.compensation(sample_rate))));
    }

    commands.push(Command::SetSong(Arc::new(new.song())));
    commands
}

/// Whether a running effect can carry on as `wanted`: the same kind, and for a convolver the same
/// impulse response of your own.
fn same_running_effect(running: &EffectUi, wanted: &EffectUi) -> bool {
    let same_ir = match (&running.custom_ir, &wanted.custom_ir) {
        (Some(a), Some(b)) => Arc::ptr_eq(&a.ir, &b.ir),
        (None, None) => true,
        _ => false,
    };

    running.kind == wanted.kind && same_ir
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(name: &str) -> ChannelUi {
        let sample = Arc::new(SampleData::from_channels(name, vec![0.0; 10], vec![0.0; 10]));
        ChannelUi { name: name.into(), sample, gain: DEFAULT_GAIN, pan: 0.0, muted: false, route: MASTER, level: 0.0 }
    }

    #[test]
    fn patterns_keep_one_row_per_channel() {
        let mut project = Project::new();
        project.add_channel(channel("kick"));
        project.add_channel(channel("snare"));
        let second = project.add_pattern();
        assert_eq!(project.patterns[second].steps.len(), 2, "a new pattern has a row for every channel");

        project.set_step(1, 4, true);
        project.remove_channel(0);
        assert!(project.patterns[0].steps[0][4], "the snare's row moved up with it");
        assert!(project.patterns.iter().all(|p| p.steps.len() == 1));
    }

    #[test]
    fn a_clip_on_the_last_track_brings_a_spare() {
        let mut project = Project::new();
        assert!(!project.keep_a_spare_track());
        let last = project.tracks.len() - 1;
        project.clips.push(ClipUi { track: last, start: 0, length: TICKS_PER_STEP, offset: 0, kind: ClipKind::Pattern(0), edit: None });
        assert!(project.keep_a_spare_track());
        assert_eq!(project.tracks.len(), DEFAULT_TRACKS + 1);
        assert!(!project.keep_a_spare_track());
    }

    #[test]
    fn song_carries_the_arrangement() {
        let mut project = Project::new();
        project.add_channel(channel("kick"));
        project.clips.push(ClipUi {
            track: 2,
            start: 16 * TICKS_PER_STEP,
            length: 16 * TICKS_PER_STEP,
            offset: 0,
            kind: ClipKind::Pattern(0),
            edit: None,
        });
        project.tracks[2].muted = true;
        let song = project.song();
        assert_eq!(song.patterns.len(), 1);
        assert_eq!(song.clips.len(), 1);
        assert!(song.is_track_muted(2) && !song.is_track_muted(1));
        assert_eq!(project.end(), 32);
        assert_eq!(project.tracks.len(), DEFAULT_TRACKS);
    }

    #[test]
    fn clip_settings_shape_the_audio() {
        let original = SampleData::from_channels("tone", vec![0.5; 4800], vec![0.5; 4800]);
        let plain = process_clip(&original, &ClipSettings::default(), 48_000.0);
        assert_eq!(plain.left, original.left);

        let octave_up = ClipSettings { semitones: 12, ..ClipSettings::default() };
        assert_eq!(process_clip(&original, &octave_up, 48_000.0).frames(), 2400, "resampled: half as long");

        let kept = ClipSettings { semitones: 12, stretch_mode: true, ..ClipSettings::default() };
        assert!((process_clip(&original, &kept, 48_000.0).frames() as i64 - 4800).abs() < 4, "stretched: as long");

        let shaped = ClipSettings { normalize: true, pan: 1.0, fade_in_ms: 50.0, reverse: true, ..ClipSettings::default() };
        let out = process_clip(&original, &shaped, 48_000.0);
        assert!(out.left.iter().all(|v| v.abs() < 1e-6), "panned hard right");
        assert!(out.right[0].abs() < 1e-6 && (out.right[3000] - 0.989).abs() < 1e-3, "faded in, then normalised");
    }

    #[test]
    fn right_click_solo_then_unmute_all() {
        assert_eq!(solo_flags(&[false, false, true], 1), vec![true, false, true]);
        assert_eq!(solo_flags(&[true, false, true], 1), vec![false, false, false]);
        assert_eq!(solo_flags(&[true, false, true], 0), vec![false, true, true]);
    }

    #[test]
    fn new_channels_find_a_free_insert() {
        let mut project = Project::new();
        assert_eq!(project.free_insert(), Some(1));
        let mut kick = channel("kick");
        kick.route = 1;
        project.add_channel(kick);
        project.mixer[2].named = true; // named by the user: taken
        assert_eq!(project.free_insert(), Some(3));
        project.tracks[4].route = 3;
        assert_eq!(project.song().track_route(4), 3);
    }

    #[test]
    fn effect_settings_reach_the_curve() {
        let (mut eq, _) = EffectUi::create(Kind::Eq, 48_000.0);
        let flat = eq.curve.as_ref().unwrap().response_db(400.0);
        eq.set(gill_engine::gill_dsp::eq::p::BELL1 + 2, 6.0);
        let boosted = eq.curve.as_ref().unwrap().response_db(400.0);
        assert!(flat.abs() < 0.01 && (boosted - 6.0).abs() < 0.1, "{flat} {boosted}");
    }

    #[test]
    fn audio_clips_last_as_long_as_their_sample() {
        let project = Project::new();
        // One second at 120 BPM is 8 sixteenths.
        let second = Arc::new(SampleData::from_channels("hit", vec![0.0; 48_000], vec![0.0; 48_000]));
        assert_eq!(project.natural_length(&ClipKind::Audio(second), 120.0, 48_000.0), 8 * TICKS_PER_STEP);
    }

    /// Going back in the History doesn't stop or rebuild what plays: effects that stay keep
    /// running (only their changed settings are sent), and nothing is reset.
    #[test]
    fn going_back_keeps_running_effects_and_playback() {
        let mut old = Project::new();
        old.add_channel(channel("kick"));
        let (mut eq, _) = EffectUi::create(Kind::Eq, 48_000.0);
        eq.band = 4; // something only the running one knows
        old.mixer[1].effects[0] = Some(eq);
        let (reverb, _) = EffectUi::create(Kind::Reverb, 48_000.0);
        old.mixer[1].effects[1] = Some(reverb);

        let mut new = Project::new();
        new.add_channel(ChannelUi { gain: 0.5, ..channel("kick") });
        new.channels[0].sample = old.channels[0].sample.clone();
        let mut eq = EffectUi::new(Kind::Eq, 48_000.0);
        eq.set(gill_engine::gill_dsp::eq::p::BELL1 + 2, 3.0);
        new.mixer[1].effects[0] = Some(eq);
        new.mixer[1].effects[2] = Some(EffectUi::new(Kind::Delay, 48_000.0));

        let commands = update_commands(&mut old, &mut new, 48_000.0);
        let text: Vec<String> = commands.iter().map(|c| format!("{c:?}")).collect();

        assert!(!text.iter().any(|c| c.starts_with("Stop") || c.starts_with("Reset")), "{text:?}");
        assert!(!text.iter().any(|c| c.starts_with("SetSample")), "the same sample isn't sent again");
        assert!(text.iter().any(|c| c.starts_with("SetChannelGain")));
        // The EQ carries on, with its one changed setting.
        assert_eq!(new.mixer[1].effects[0].as_ref().unwrap().band, 4);
        assert!(text.iter().any(|c| c == "SetEffectParam { track: 1, slot: 0, index: 9, value: 3.0 }"), "{text:?}");
        assert!(!text.iter().any(|c| c.starts_with("SetEffect { track: 1, slot: 0")));
        // The reverb went, the delay came.
        assert!(text.iter().any(|c| c.starts_with("SetEffect { track: 1, slot: 1, effect: None")));
        assert!(text.iter().any(|c| c.starts_with("SetEffect { track: 1, slot: 2, effect: Some")));
    }
}
