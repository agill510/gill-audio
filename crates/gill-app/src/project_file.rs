//! Gill Audio's project files (`.gill`): JSON, readable and stable. Samples aren't copied in; each
//! is referred to by its path, and also relative to the project's folder when it's inside it, so a
//! project folder moved elsewhere still finds its samples.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gill_engine::engine::MAX_STEPS;
use gill_engine::gill_dsp::Kind;
use gill_engine::gill_dsp::convolver::PreparedIr;
use gill_engine::{EFFECT_SLOTS, MIXER_TRACKS, Routing, SampleData};
use serde::{Deserialize, Serialize};

use crate::project::{
    ChannelUi, ClipKind, ClipUi, CustomIr, EffectUi, PatternUi, Project, StemClip, StemSide, TrackUi, default_track_name,
};

pub const EXTENSION: &str = "gill";
const VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SampleRef {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative: Option<PathBuf>,
}

impl SampleRef {
    fn new(path: &Path, project_dir: &Path) -> Self {
        Self { path: path.to_path_buf(), relative: path.strip_prefix(project_dir).ok().map(Path::to_path_buf) }
    }

    /// Where the file is now: its path if it's there, else the same place relative to the project.
    pub fn resolve(&self, project_dir: &Path) -> PathBuf {
        match &self.relative {
            Some(relative) if !self.path.exists() && project_dir.join(relative).exists() => project_dir.join(relative),
            _ => self.path.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct ProjectFile {
    pub version: u32,
    pub tempo: f64,
    #[serde(default)]
    pub current_pattern: usize,
    pub channels: Vec<ChannelFile>,
    pub patterns: Vec<PatternFile>,
    pub clips: Vec<ClipFile>,
    pub tracks: Vec<TrackFile>,
    pub mixer: Vec<MixerTrackFile>,
    /// Per mixer track, the tracks it plays into.
    pub sends: Vec<Vec<usize>>,
    /// The takes recorded in the project.
    #[serde(default)]
    pub takes: Vec<SampleRef>,
}

#[derive(Serialize, Deserialize)]
pub struct ChannelFile {
    pub name: String,
    pub sample: SampleRef,
    pub gain: f32,
    pub pan: f32,
    pub muted: bool,
    pub route: usize,
}

#[derive(Serialize, Deserialize)]
pub struct PatternFile {
    pub name: String,
    pub length: usize,
    /// Per channel, the steps that are on.
    pub steps: Vec<Vec<usize>>,
}

#[derive(Serialize, Deserialize)]
pub struct ClipFile {
    pub track: usize,
    /// In ticks.
    pub start: u64,
    pub length: u64,
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<SampleRef>,
    /// An audio clip's own settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<crate::project::ClipSettings>,
    /// A stem's two versions (its track says which plays).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stem: Option<StemClipFile>,
}

#[derive(Serialize, Deserialize)]
pub struct StemClipFile {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wet: Option<SampleRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry: Option<SampleRef>,
}

#[derive(Serialize, Deserialize)]
pub struct TrackFile {
    pub name: String,
    pub muted: bool,
    pub route: usize,
    /// Its stems play their Dry version.
    #[serde(default, skip_serializing_if = "is_false")]
    pub dry: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub silent: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Serialize, Deserialize)]
pub struct MixerTrackFile {
    pub name: String,
    pub named: bool,
    pub gain: f32,
    pub pan: f32,
    pub muted: bool,
    pub solo: bool,
    pub effects_on: bool,
    pub effects: Vec<Option<EffectFile>>,
}

#[derive(Serialize, Deserialize)]
pub struct EffectFile {
    /// The effect's name ("Gill-EQ"...; older projects say "AG-EQ").
    pub kind: String,
    pub bypassed: bool,
    /// By parameter id, so effects can gain parameters without breaking old projects.
    pub params: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impulse: Option<SampleRef>,
}

impl EffectFile {
    pub fn from_effect(effect: &EffectUi, project_dir: &Path) -> Self {
        Self {
            kind: effect.kind.name().to_owned(),
            bypassed: effect.bypassed,
            params: effect.kind.params().iter().zip(&effect.values).map(|(p, v)| (p.id.to_owned(), *v)).collect(),
            // A file that couldn't be found when the project was opened is still the one it uses.
            impulse: effect
                .custom_ir
                .as_ref()
                .and_then(|c| c.path.as_ref())
                .or(effect.missing_ir.as_ref())
                .map(|p| SampleRef::new(p, project_dir)),
        }
    }

    /// The effect, with its impulse response from `impulse` (by path) if it uses one of your own.
    /// `None` for an effect this version doesn't know.
    pub fn to_effect(&self, sample_rate: f64, project_dir: &Path, impulse: impl Fn(&Path) -> Option<Arc<PreparedIr>>) -> Option<EffectUi> {
        let kind = Kind::from_name(&self.kind)?;
        let mut ui = EffectUi::new(kind, sample_rate);
        ui.bypassed = self.bypassed;

        for (id, value) in &self.params {
            ui.set_by_id(id, *value);
        }

        if let Some(reference) = &self.impulse {
            let path = reference.resolve(project_dir);

            match impulse(&path) {
                Some(ir) => ui.custom_ir = Some(CustomIr { name: ir.name.clone(), path: Some(path), ir }),
                // Kept, so saving again doesn't forget which file it was.
                None => ui.missing_ir = Some(reference.path.clone()),
            }
        }

        Some(ui)
    }
}

/// The samples and impulse responses a project needs, loaded (by the path they were found at).
#[derive(Default)]
pub struct Loaded {
    pub samples: HashMap<PathBuf, Arc<SampleData>>,
    pub impulses: HashMap<PathBuf, Arc<PreparedIr>>,
    /// Files that couldn't be found or read.
    pub missing: Vec<PathBuf>,
    /// Audio clips already made with their settings (going back in the History): so they needn't
    /// be made again.
    pub clips: Vec<ProcessedClip>,
}

/// An audio clip's audio made from its original with its settings.
#[derive(Clone)]
pub struct ProcessedClip {
    pub original: Arc<SampleData>,
    pub settings: crate::project::ClipSettings,
    pub sample: Arc<SampleData>,
}

impl ProjectFile {
    pub fn from_project(project: &Project, tempo: f64, project_dir: &Path) -> Self {
        let sample_ref = |sample: &SampleData| {
            let path = sample.path.clone().unwrap_or_else(|| PathBuf::from(&sample.name));
            SampleRef::new(&path, project_dir)
        };

        Self {
            version: VERSION,
            tempo,
            current_pattern: project.current_pattern,
            channels: project
                .channels
                .iter()
                .map(|c| ChannelFile {
                    name: c.name.clone(),
                    sample: sample_ref(&c.sample),
                    gain: c.gain,
                    pan: c.pan,
                    muted: c.muted,
                    route: c.route,
                })
                .collect(),
            patterns: project
                .patterns
                .iter()
                .map(|p| PatternFile {
                    name: p.name.clone(),
                    length: p.length,
                    steps: p.steps.iter().map(|row| (0..MAX_STEPS).filter(|&s| row[s]).collect()).collect(),
                })
                .collect(),
            clips: project
                .clips
                .iter()
                .map(|c| ClipFile {
                    track: c.track,
                    start: c.start,
                    length: c.length,
                    offset: c.offset,
                    pattern: match c.kind {
                        ClipKind::Pattern(i) => Some(i),
                        _ => None,
                    },
                    audio: match &c.kind {
                        ClipKind::Audio(sample) => Some(sample_ref(sample)),
                        _ => None,
                    },
                    edit: c.edit.as_ref().map(|e| e.settings.clone()),
                    stem: match &c.kind {
                        ClipKind::Stem(stem) => Some(StemClipFile {
                            name: stem.name.clone(),
                            wet: stem.wet.as_ref().map(|s| SampleRef::new(&s.path, project_dir)),
                            dry: stem.dry.as_ref().map(|s| SampleRef::new(&s.path, project_dir)),
                        }),
                        _ => None,
                    },
                })
                .collect(),
            tracks: project
                .tracks
                .iter()
                .map(|t| TrackFile { name: t.name.clone(), muted: t.muted, route: t.route, dry: t.dry, silent: t.silent })
                .collect(),
            mixer: project
                .mixer
                .iter()
                .map(|t| MixerTrackFile {
                    name: t.name.clone(),
                    named: t.named,
                    gain: t.gain,
                    pan: t.pan,
                    muted: t.muted,
                    solo: t.solo,
                    effects_on: t.effects_on,
                    effects: t.effects.iter().map(|e| e.as_ref().map(|e| EffectFile::from_effect(e, project_dir))).collect(),
                })
                .collect(),
            sends: (0..MIXER_TRACKS).map(|t| project.routing.sends(t).to_vec()).collect(),
            takes: project.takes.iter().map(|t| SampleRef::new(t, project_dir)).collect(),
        }
    }

    /// Every audio file the project uses (samples and impulse responses), where they are now.
    pub fn files(&self, project_dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut samples: Vec<PathBuf> = self
            .channels
            .iter()
            .map(|c| c.sample.resolve(project_dir))
            .chain(self.clips.iter().filter_map(|c| c.audio.as_ref()).map(|a| a.resolve(project_dir)))
            .collect();
        samples.sort();
        samples.dedup();
        let mut impulses: Vec<PathBuf> = self
            .mixer
            .iter()
            .flat_map(|t| t.effects.iter().flatten())
            .filter_map(|e| e.impulse.as_ref())
            .map(|i| i.resolve(project_dir))
            .collect();
        impulses.sort();
        impulses.dedup();
        (samples, impulses)
    }

    /// The stem files the project plays (each track's version), where they are now: the ones to
    /// load on opening. The other versions are loaded when they're switched to.
    pub fn stem_files(&self, project_dir: &Path) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = self
            .clips
            .iter()
            .filter_map(|c| {
                let stem = c.stem.as_ref()?;
                let dry = self.tracks.get(c.track).is_some_and(|t| t.dry);
                if dry { stem.dry.as_ref().or(stem.wet.as_ref()) } else { stem.wet.as_ref().or(stem.dry.as_ref()) }
            })
            .map(|r| r.resolve(project_dir))
            .collect();
        files.sort();
        files.dedup();
        files
    }

    /// The project, with its loaded samples. A missing sample becomes a moment of silence that
    /// keeps its name and path (so saving again doesn't lose it).
    pub fn into_project(self, loaded: &Loaded, project_dir: &Path, sample_rate: f64) -> Project {
        let sample = |r: &SampleRef| {
            let path = r.resolve(project_dir);
            loaded.samples.get(&path).cloned().unwrap_or_else(|| {
                let name = path.file_stem().map_or_else(|| "missing".to_owned(), |s| s.to_string_lossy().into_owned());
                let mut silent = SampleData::from_channels(format!("{name} (missing)"), vec![0.0], vec![0.0]);
                silent.path = Some(r.path.clone());
                Arc::new(silent)
            })
        };

        let mut project = Project::new();
        project.channels = self
            .channels
            .iter()
            .map(|c| ChannelUi {
                name: c.name.clone(),
                sample: sample(&c.sample),
                gain: c.gain,
                pan: c.pan,
                muted: c.muted,
                route: c.route.min(MIXER_TRACKS - 1),
                level: 0.0,
            })
            .collect();

        let channels = project.channels.len();
        project.patterns = self
            .patterns
            .iter()
            .map(|p| {
                let mut steps = vec![[false; MAX_STEPS]; channels];

                for (row, on) in steps.iter_mut().zip(&p.steps) {
                    for &s in on.iter().filter(|&&s| s < MAX_STEPS) {
                        row[s] = true;
                    }
                }

                PatternUi { name: p.name.clone(), length: p.length.clamp(1, MAX_STEPS), steps }
            })
            .collect();

        if project.patterns.is_empty() {
            project.add_pattern();
        }

        project.current_pattern = self.current_pattern.min(project.patterns.len() - 1);

        if !self.tracks.is_empty() {
            project.tracks = self
                .tracks
                .iter()
                .map(|t| TrackUi {
                    name: t.name.clone(),
                    muted: t.muted,
                    route: t.route.min(MIXER_TRACKS - 1),
                    dry: t.dry,
                    silent: t.silent,
                })
                .collect();
        }

        let patterns = project.patterns.len();
        let tracks = project.tracks.len();
        project.clips = self
            .clips
            .iter()
            .filter(|c| c.track < tracks)
            .filter_map(|c| {
                let (kind, edit) = match (c.pattern, &c.audio) {
                    (Some(i), _) if i < patterns => (ClipKind::Pattern(i), None),
                    (_, _) if c.stem.is_some() => {
                        let stem = c.stem.as_ref()?;
                        // Loaded, or not yet (a version is loaded when it's played).
                        let side = |r: &SampleRef| {
                            let path = r.resolve(project_dir);
                            StemSide { sample: loaded.samples.get(&path).cloned(), path }
                        };
                        let clip = StemClip { name: stem.name.clone(), wet: stem.wet.as_ref().map(side), dry: stem.dry.as_ref().map(side) };

                        if clip.wet.is_none() && clip.dry.is_none() {
                            return None;
                        }

                        (ClipKind::Stem(clip), None)
                    }
                    (_, Some(audio)) => {
                        let original = sample(audio);

                        match c.edit.as_ref().map(crate::project::ClipSettings::clamped) {
                            // The clip's settings make its audio again (here: projects are opened off
                            // the UI thread, and going back in the History is rare enough).
                            Some(settings) if settings != crate::project::ClipSettings::default() => {
                                let made = loaded.clips.iter().find(|p| Arc::ptr_eq(&p.original, &original) && p.settings == settings);
                                let processed = match made {
                                    Some(made) => made.sample.clone(),
                                    None => Arc::new(crate::project::process_clip(&original, &settings, sample_rate)),
                                };
                                (ClipKind::Audio(processed), Some(crate::project::ClipEdit { original, settings }))
                            }
                            _ => (ClipKind::Audio(original), None),
                        }
                    }
                    _ => return None,
                };
                Some(ClipUi { track: c.track, start: c.start, length: c.length.max(1), offset: c.offset, kind, edit })
            })
            .collect();

        for (index, (track, file)) in project.mixer.iter_mut().zip(&self.mixer).enumerate() {
            track.name = if file.named || index != 0 && !file.name.is_empty() { file.name.clone() } else { default_track_name(index) };
            track.named = file.named;
            track.gain = file.gain;
            track.pan = file.pan;
            track.muted = file.muted;
            track.solo = file.solo;
            track.effects_on = file.effects_on;

            for (slot, effect) in file.effects.iter().take(EFFECT_SLOTS).enumerate() {
                track.effects[slot] =
                    effect.as_ref().and_then(|e| e.to_effect(sample_rate, project_dir, |path| loaded.impulses.get(path).cloned()));
            }
        }

        project.routing = Routing::new(self.sends.clone()).unwrap_or_default();
        project.takes = self.takes.iter().map(|t| t.resolve(project_dir)).collect();
        project
    }
}

/// Loads the project's samples, stems and impulse responses at `sample_rate` (on a background thread).
pub fn load_files(samples: &[PathBuf], stems: &[PathBuf], impulses: &[PathBuf], sample_rate: u32) -> Loaded {
    let mut loaded = Loaded::default();

    for path in stems {
        match crate::stems::import::load_stem(path, sample_rate, &|| true) {
            Ok(Some((sample, _))) => {
                loaded.samples.insert(path.clone(), Arc::new(sample));
            }
            _ => loaded.missing.push(path.clone()),
        }
    }

    for path in samples {
        match gill_engine::load_sample(path, sample_rate) {
            Ok(sample) => {
                loaded.samples.insert(path.clone(), Arc::new(sample));
            }
            Err(_) => loaded.missing.push(path.clone()),
        }
    }

    for path in impulses {
        match gill_engine::load_sample(path, sample_rate) {
            Ok(sample) => {
                let ir = PreparedIr::new(sample.name.clone(), &sample.left, &sample.right, sample_rate as f64);
                loaded.impulses.insert(path.clone(), Arc::new(ir));
            }
            Err(_) => loaded.missing.push(path.clone()),
        }
    }

    loaded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::DEFAULT_GAIN;
    use gill_engine::song::TICKS_PER_STEP;

    #[test]
    fn a_project_survives_saving_and_opening() {
        let dir = Path::new("/music/My Beat");
        let mut kick = SampleData::from_channels("Kick", vec![0.5; 10], vec![0.5; 10]);
        kick.path = Some(dir.join("Samples/Kick.wav"));
        let kick = Arc::new(kick);

        let mut project = Project::new();
        project.add_channel(ChannelUi {
            name: "Kick".into(),
            sample: kick.clone(),
            gain: DEFAULT_GAIN,
            pan: -0.2,
            muted: false,
            route: 1,
            level: 0.0,
        });
        project.set_step(0, 4, true);
        project.clips.push(ClipUi { track: 3, start: 5, length: 16 * TICKS_PER_STEP, offset: 0, kind: ClipKind::Pattern(0), edit: None });
        project.clips.push(ClipUi { track: 4, start: 96, length: 40, offset: 7, kind: ClipKind::Audio(kick.clone()), edit: None });
        project.mixer[1].name = "Kick".into();
        project.mixer[1].gain = 0.5;
        let mut eq = EffectUi::new(Kind::Eq, 48_000.0);
        eq.set(gill_engine::gill_dsp::eq::p::BELL1 + 2, 4.5);
        project.mixer[1].effects[2] = Some(eq);
        project.routing = project.routing.with_send(1, 9, true).unwrap();

        let json = serde_json::to_string_pretty(&ProjectFile::from_project(&project, 128.0, dir)).unwrap();
        let file: ProjectFile = serde_json::from_str(&json).unwrap();
        assert_eq!(file.tempo, 128.0);
        assert_eq!(file.channels[0].sample.relative.as_deref(), Some(Path::new("Samples/Kick.wav")));

        let (samples, _) = file.files(dir);
        assert_eq!(samples, vec![dir.join("Samples/Kick.wav")]);
        let mut loaded = Loaded::default();
        loaded.samples.insert(dir.join("Samples/Kick.wav"), kick);
        let back = file.into_project(&loaded, dir, 48_000.0);

        assert_eq!(back.channels[0].pan, -0.2);
        assert_eq!(back.channels[0].route, 1);
        assert!(back.patterns[0].steps[0][4] && !back.patterns[0].steps[0][5]);
        assert_eq!(back.clips.len(), 2);
        assert_eq!((back.clips[1].start, back.clips[1].offset), (96, 7));
        assert_eq!(back.mixer[1].name, "Kick");
        assert_eq!(back.mixer[1].gain, 0.5);
        let eq = back.mixer[1].effects[2].as_ref().unwrap();
        assert_eq!(eq.values[gill_engine::gill_dsp::eq::p::BELL1 + 2], 4.5);
        assert!(back.routing.sends_to(1, 9) && back.routing.sends_to(1, gill_engine::MASTER));
    }

    #[test]
    fn effects_saved_under_their_old_names_still_load() {
        let effect = EffectUi::new(Kind::Limiter, 48_000.0);
        let mut file = EffectFile::from_effect(&effect, Path::new("/"));
        assert_eq!(file.kind, "Gill-Limiter");
        file.kind = "AG-Limiter".into();
        let back = file.to_effect(48_000.0, Path::new("/"), |_| None).unwrap();
        assert_eq!(back.kind, Kind::Limiter);
    }

    #[test]
    fn missing_samples_stay_in_the_project_as_silence() {
        let file: ProjectFile = serde_json::from_str(
            r#"{ "version": 1, "tempo": 140, "channels": [{ "name": "Gone", "sample": { "path": "/nowhere/Gone.wav" },
                 "gain": 0.8, "pan": 0, "muted": false, "route": 0 }], "patterns": [], "clips": [], "tracks": [], "mixer": [], "sends": [] }"#,
        )
        .unwrap();
        let project = file.into_project(&Loaded::default(), Path::new("/x"), 48_000.0);
        assert_eq!(project.channels[0].sample.name, "Gone (missing)");
        assert_eq!(project.channels[0].sample.path.as_deref(), Some(Path::new("/nowhere/Gone.wav")));
        assert_eq!(project.patterns.len(), 1, "an empty project still has a pattern");
    }

    /// Going back in the History rebuilds the project from its file form and the samples already
    /// loaded. An edited clip's audio must be made from its original once, not from the edited
    /// audio again (which applied every edit twice).
    #[test]
    fn going_back_keeps_an_edited_clip_edited_once() {
        use crate::project::{ClipEdit, ClipSettings, process_clip};

        let mut original = SampleData::from_channels("vox", vec![0.1, 0.2, 0.3, 0.4], vec![0.1, 0.2, 0.3, 0.4]);
        original.path = Some(PathBuf::from("/music/vox.wav"));
        let original = Arc::new(original);
        let settings = ClipSettings { gain_db: 6.0, reverse: true, ..ClipSettings::default() };
        let processed = Arc::new(process_clip(&original, &settings, 48_000.0));
        let mut project = Project::new();
        project.clips.push(ClipUi {
            track: 0,
            start: 0,
            length: 96,
            offset: 0,
            kind: ClipKind::Audio(processed.clone()),
            edit: Some(ClipEdit { original: original.clone(), settings: settings.clone() }),
        });

        // What the History keeps by file is the original, never the edited audio.
        let sources = project.source_samples();
        assert!(sources.len() == 1 && Arc::ptr_eq(&sources[0], &original));

        let json = serde_json::to_string(&ProjectFile::from_project(&project, 140.0, Path::new("/"))).unwrap();
        let mut loaded = Loaded::default();
        loaded.samples.insert(original.path.clone().unwrap(), original.clone());

        // Made again from the original: the same audio as before.
        let file: ProjectFile = serde_json::from_str(&json).unwrap();
        let back = file.into_project(&loaded, Path::new("/"), 48_000.0);
        let ClipKind::Audio(again) = &back.clips[0].kind else { panic!("an audio clip") };
        assert_eq!(again.left, processed.left);

        // With the made audio kept, it's used as it is, not made again.
        loaded.clips.push(ProcessedClip { original: original.clone(), settings, sample: processed.clone() });
        let file: ProjectFile = serde_json::from_str(&json).unwrap();
        let back = file.into_project(&loaded, Path::new("/"), 48_000.0);
        let ClipKind::Audio(reused) = &back.clips[0].kind else { panic!("an audio clip") };
        assert!(Arc::ptr_eq(reused, &processed));
    }

    /// A .gill file from someone else can hold any numbers. A clip pitched down 1000 semitones
    /// asked for more audio than fits in memory and crashed the app on open.
    #[test]
    fn a_project_with_impossible_clip_settings_still_opens() {
        let file: ProjectFile = serde_json::from_str(
            r#"{ "version": 1, "tempo": 140, "channels": [], "patterns": [], "tracks": [], "mixer": [], "sends": [],
                 "clips": [{ "track": 0, "start": 0, "length": 96, "offset": 0, "audio": { "path": "/music/vox.wav" },
                   "edit": { "gain_db": 1e30, "pan": 0, "semitones": -1000, "cents": 5, "stretch_mode": true,
                             "stretch": 1e9, "reverse": false, "normalize": false, "fade_in_ms": -5, "fade_out_ms": 1e12 } }] }"#,
        )
        .unwrap();
        let original = Arc::new(SampleData::from_channels("vox", vec![0.1; 480], vec![0.1; 480]));
        let mut loaded = Loaded::default();
        loaded.samples.insert(PathBuf::from("/music/vox.wav"), original);

        let project = file.into_project(&loaded, Path::new("/"), 48_000.0);
        let ClipKind::Audio(audio) = &project.clips[0].kind else { panic!("an audio clip") };
        assert!(audio.frames() < 480 * 8, "kept to the clip window's ranges");
        assert!(audio.left.iter().chain(&audio.right).all(|v| v.is_finite()));
        let settings = &project.clips[0].edit.as_ref().unwrap().settings;
        assert_eq!((settings.semitones, settings.cents, settings.gain_db), (-12, 5, 12.0));
    }

    #[test]
    fn a_missing_impulse_response_is_still_saved() {
        let mut convolver = EffectUi::new(Kind::Convolver, 48_000.0);
        convolver.set(gill_engine::gill_dsp::convolver::p::IMPULSE, gill_engine::gill_dsp::convolver::CUSTOM as f32);
        let mut file = EffectFile::from_effect(&convolver, Path::new("/"));
        file.impulse = Some(SampleRef { path: PathBuf::from("/irs/Church.wav"), relative: None });

        // Opened where the file can't be found: the effect still names it...
        let opened = file.to_effect(48_000.0, Path::new("/"), |_| None).unwrap();
        assert!(opened.custom_ir.is_none());
        assert_eq!(opened.missing_ir.as_deref(), Some(Path::new("/irs/Church.wav")));

        // ...and saving again keeps it.
        let saved = EffectFile::from_effect(&opened, Path::new("/"));
        assert_eq!(saved.impulse.map(|r| r.path), Some(PathBuf::from("/irs/Church.wav")));
    }
}
