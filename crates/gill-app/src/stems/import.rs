//! Turning a scanned stem project into a session: one playlist track per stem track, each with
//! its Wet and Dry versions, every clip at the start, faders at 0 dB, and the tempo and mutes
//! from stems.json.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gill_engine::engine::{MAX_TEMPO, MIN_TEMPO};
use gill_engine::{MASTER, MIXER_TRACKS, SampleData};

use super::scan::{StemProject, StemTrack, StemVersion};
use super::wav;
use crate::project::{ClipKind, ClipUi, Project, StemClip, StemSide, TrackUi, ticks_for};

/// Quieter than this all through counts as silent.
pub const SILENT_DB: f32 = -80.0;
/// The tempo when there's none to go by (it only sets the grid: stems are never stretched).
pub const DEFAULT_TEMPO: f64 = 140.0;

/// Which versions to bring in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Versions {
    Both,
    Only(StemVersion),
}

#[derive(Clone, Copy, Debug)]
pub struct ImportOptions {
    pub versions: Versions,
    /// The version tracks start on.
    pub start: StemVersion,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self { versions: Versions::Both, start: StemVersion::Wet }
    }
}

impl ImportOptions {
    /// The versions of `track` brought in, and the one it starts on.
    fn plan(&self, track: &StemTrack) -> (Vec<StemVersion>, StemVersion) {
        let present: Vec<StemVersion> = StemVersion::BOTH.into_iter().filter(|&v| track.file(v).is_some()).collect();
        let included = match self.versions {
            Versions::Both => present,
            // The one asked for; a track that only has the other keeps that rather than vanish.
            Versions::Only(v) if present.contains(&v) => vec![v],
            Versions::Only(_) => present,
        };
        let start = if included.contains(&self.start) { self.start } else { included[0] };
        (included, start)
    }
}

/// What importing one project did, for the summary.
#[derive(Clone, Debug, Default)]
pub struct ProjectReport {
    pub id: String,
    pub tracks: usize,
    pub tempo: f64,
    /// The tracks marked silent, by name.
    pub silent: Vec<String>,
    /// Files that couldn't be used, and anything else to know.
    pub warnings: Vec<String>,
    /// Where its session was saved (importing several saves one each).
    pub saved: Option<PathBuf>,
}

/// The audio measured and loaded for an import: by file.
#[derive(Default)]
pub struct Measured {
    pub samples: HashMap<PathBuf, Arc<SampleData>>,
    pub peaks: HashMap<PathBuf, f32>,
    /// Files that couldn't be read (each is a warning; the rest of the project imports).
    pub failed: HashMap<PathBuf, String>,
}

/// Builds the session for `stem`. `tempo` is the one chosen (stems.json's or the user's).
pub fn build_project(
    stem: &StemProject,
    options: &ImportOptions,
    tempo: Option<f64>,
    sample_rate: f64,
    measured: &Measured,
) -> (Project, f64, ProjectReport) {
    let tempo = tempo.filter(|t| t.is_finite()).unwrap_or(DEFAULT_TEMPO).clamp(MIN_TEMPO, MAX_TEMPO);
    let mut report = ProjectReport { id: stem.id.clone(), tempo, warnings: stem.warnings.clone(), ..ProjectReport::default() };
    let mut project = Project::new();
    project.tracks.clear();

    for track in &stem.tracks {
        let (included, start) = options.plan(track);
        let usable: Vec<StemVersion> = included
            .into_iter()
            .filter(|&v| {
                let file = track.file(v).expect("planned versions exist");
                match measured.failed.get(&file.path) {
                    Some(why) => {
                        report.warnings.push(format!("{} {}: {why}", track.name, v.name()));
                        false
                    }
                    None => true,
                }
            })
            .collect();

        let Some(&first) = usable.first() else {
            report.warnings.push(format!("{}: left out (no version could be read)", track.name));
            continue;
        };

        let start = if usable.contains(&start) { start } else { first };
        let side = |v: StemVersion| {
            usable.contains(&v).then(|| {
                let path = track.file(v).expect("usable versions exist").path.clone();
                StemSide { sample: measured.samples.get(&path).cloned(), path }
            })
        };
        // Each file at its own length, as the engine plays it: the clip covers the longest.
        let frames = usable
            .iter()
            .map(|&v| {
                let header = &track.file(v).expect("usable versions exist").header;
                (header.frames as f64 * sample_rate / header.sample_rate as f64).ceil() as usize
            })
            .max()
            .unwrap_or(1);
        let measured_silent = usable
            .iter()
            .filter_map(|&v| measured.peaks.get(&track.file(v).expect("usable versions exist").path))
            .any(|&peak| peak < SILENT_DB);
        let silent = track.silent == Some(true) || measured_silent;

        if silent {
            report.silent.push(track.name.clone());
        }

        let index = project.tracks.len();
        // A mixer insert of its own for each track, at 0 dB and centred, while there are inserts.
        let route = if index + 1 < MIXER_TRACKS { index + 1 } else { MASTER };

        if route != MASTER {
            let insert = &mut project.mixer[route];
            insert.name = track.name.clone();
            insert.named = true;
            insert.gain = 1.0;
            insert.pan = 0.0;
        }

        project.tracks.push(TrackUi { name: track.name.clone(), muted: track.muted, route, dry: start == StemVersion::Dry, silent });
        project.clips.push(ClipUi {
            track: index,
            start: 0,
            length: ticks_for(frames, tempo, sample_rate),
            offset: 0,
            kind: ClipKind::Stem(StemClip { name: track.name.clone(), wet: side(StemVersion::Wet), dry: side(StemVersion::Dry) }),
            edit: None,
        });
    }

    // Muted in FL Studio stays muted, unless nothing would be heard at all.
    if !project.tracks.is_empty() && project.tracks.iter().all(|t| t.muted || t.silent) && project.tracks.iter().any(|t| t.muted) {
        for track in &mut project.tracks {
            track.muted = false;
        }

        report.warnings.push("Every track was muted in FL Studio, so they all start unmuted".into());
    }

    report.tracks = project.tracks.len();
    (project, tempo, report)
}

/// How an import is getting on, shared with the window showing it.
#[derive(Default)]
pub struct Progress {
    /// Bytes of audio read so far, and in all.
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    pub current: std::sync::Mutex<String>,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        let total = self.total.load(Ordering::Relaxed).max(1);
        (self.done.load(Ordering::Relaxed) as f64 / total as f64).min(1.0) as f32
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Reads a stem at `sample_rate` (resampled when its own rate differs, so it never plays at the
/// wrong speed). Returns the audio and its peak in dBFS (before resampling); `None` if cancelled.
pub fn load_stem(path: &Path, sample_rate: u32, keep_going: &dyn Fn() -> bool) -> Result<Option<(SampleData, f32)>, String> {
    let header = wav::read_header(path).map_err(|e| e.to_string())?;
    let Some((left, right)) = wav::decode(path, &header, keep_going).map_err(|e| e.to_string())? else {
        return Ok(None);
    };

    if left.is_empty() {
        return Err("the file has no audio in it".into());
    }

    let peak = wav::peak_db(&left, &right);
    let (left, right) = if header.sample_rate == sample_rate {
        (left, right)
    } else {
        gill_engine::sample::resample(left, right, header.sample_rate, sample_rate).map_err(|e| e.to_string())?
    };
    let name = path.file_stem().map_or_else(|| "Stem".into(), |s| s.to_string_lossy().into_owned());
    let mut sample = SampleData::from_channels(name, left, right);
    sample.path = Some(path.to_path_buf());
    Ok(Some((sample, peak)))
}

/// Loads what importing `stem` needs: with `keep_audio`, the version each track starts on (and
/// its peak); without, only the peaks stems.json doesn't answer (whether a track is silent).
/// Returns `None` if cancelled.
pub fn measure(stem: &StemProject, options: &ImportOptions, sample_rate: u32, keep_audio: bool, progress: &Progress) -> Option<Measured> {
    let mut measured = Measured::default();
    let keep_going = || !progress.cancelled();

    for track in &stem.tracks {
        let (_, start) = options.plan(track);

        if !keep_audio && track.silent.is_some() {
            continue;
        }

        let file = track.file(start).expect("planned versions exist");
        *progress.current.lock().unwrap_or_else(|e| e.into_inner()) = format!("{} · {} {}", stem.id, track.name, start.name());

        match load_stem(&file.path, sample_rate, &keep_going) {
            Ok(Some((sample, peak))) => {
                measured.peaks.insert(file.path.clone(), peak);

                if keep_audio {
                    measured.samples.insert(file.path.clone(), Arc::new(sample));
                }
            }
            Ok(None) => return None,
            Err(why) => {
                measured.failed.insert(file.path.clone(), why);
            }
        }

        progress.done.fetch_add(file.header.frames * 8, Ordering::Relaxed);
    }

    Some(measured)
}

/// Bytes `measure` will read for `stem`.
pub fn bytes_to_measure(stem: &StemProject, options: &ImportOptions, keep_audio: bool) -> u64 {
    stem.tracks
        .iter()
        .filter(|t| keep_audio || t.silent.is_none())
        .filter_map(|t| t.file(options.plan(t).1))
        .map(|f| f.header.frames * 8)
        .sum()
}

/// A file name for a project's session that isn't taken in `folder` (never overwriting one).
pub fn session_path(folder: &Path, stem: &StemProject, taken: &HashSet<PathBuf>) -> PathBuf {
    let base: String = stem.id.replace('/', " - ").chars().map(|c| if matches!(c, ':' | '\\' | '\0') { '-' } else { c }).collect();
    let base = base.trim().trim_start_matches('.').to_owned();
    let base = if base.is_empty() { "Stems".to_owned() } else { base };

    (1..)
        .map(|n| folder.join(if n == 1 { format!("{base}.gill") } else { format!("{base} {n}.gill") }))
        .find(|p| !p.exists() && !taken.contains(p))
        .expect("some name is free")
}

#[cfg(test)]
mod tests {
    use super::super::scan::scan;
    use super::super::scan::tests::make_stems;
    use super::*;
    use gill_engine::song::TICKS_PER_STEP;

    fn project_with(name: &str, numbers: &[u32], manifest: Option<&str>) -> StemProject {
        let root = make_stems(name, &[("SONG/Project", numbers)]);

        if let Some(json) = manifest {
            std::fs::write(root.join("SONG/Project/stems.json"), json).unwrap();
        }

        scan(&root).projects.remove(0)
    }

    fn import(stem: &StemProject, options: ImportOptions, rate: u32) -> (Project, f64, ProjectReport) {
        let progress = Progress::default();
        let measured = measure(stem, &options, rate, true, &progress).unwrap();
        build_project(stem, &options, stem.bpm, rate as f64, &measured)
    }

    #[test]
    fn one_track_per_stem_with_both_versions_starting_wet() {
        let stem = project_with("build", &[1, 2, 4], Some(r#"{"bpm": 88}"#));
        let (project, tempo, report) = import(&stem, ImportOptions::default(), 48_000);
        assert_eq!(tempo, 88.0);
        assert_eq!(project.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["Track 01", "Track 02", "Track 04"]);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);

        for (i, clip) in project.clips.iter().enumerate() {
            assert_eq!((clip.track, clip.start, clip.offset), (i, 0, 0), "every clip at the start, untrimmed");
            let ClipKind::Stem(s) = &clip.kind else { panic!("a stem") };
            assert!(s.has_both());
            assert!(s.wet.as_ref().unwrap().sample.is_some(), "Wet, the version it starts on, is loaded");
            assert!(s.dry.as_ref().unwrap().sample.is_none(), "Dry waits until it's switched to");
            assert!(!project.tracks[i].dry);
            let insert = &project.mixer[project.tracks[i].route];
            assert_eq!((insert.gain, insert.pan, insert.name.as_str()), (1.0, 0.0, project.tracks[i].name.as_str()));
        }

        assert!(project.mixer.iter().all(|t| t.effects.iter().all(Option::is_none)), "no effects, the master's included");
        // Each clip lasts as long as its own file: 4800 + 480 n frames at 48 kHz, 88 BPM.
        let tick_seconds = 60.0 / 88.0 / 4.0 / TICKS_PER_STEP as f64;
        for (clip, n) in project.clips.iter().zip([1.0, 2.0, 4.0]) {
            assert_eq!(clip.length, ((4800.0 + 480.0 * n) / 48_000.0 / tick_seconds).ceil() as u64);
        }
        let song = project.song();
        assert!(song.clips.iter().all(|c| matches!(&c.source, gill_engine::ClipSource::Stem { wet: Some(_), dry: None })));
    }

    #[test]
    fn a_48k_stem_is_resampled_for_a_44k_session() {
        let stem = project_with("rate", &[1], None);
        let (project, tempo, _) = import(&stem, ImportOptions::default(), 44_100);
        assert_eq!(tempo, DEFAULT_TEMPO, "no stems.json: the default tempo");
        let ClipKind::Stem(s) = &project.clips[0].kind else { panic!() };
        let sample = s.wet.as_ref().unwrap().sample.as_ref().unwrap();
        // 5280 frames at 48 kHz last 0.11 s: 4851 frames at 44.1 kHz.
        assert!((sample.frames() as i64 - 4851).abs() <= 1, "{}", sample.frames());
    }

    #[test]
    fn muted_tracks_start_muted_unless_that_silences_everything() {
        let stem = project_with(
            "mutes",
            &[1, 2, 3],
            Some(r#"{"bpm": 72, "tracks": [{"number": 1, "muted": true}, {"number": 3, "muted": false, "silent": true}]}"#),
        );
        let (project, _, report) = import(&stem, ImportOptions::default(), 48_000);
        assert_eq!(
            project.tracks.iter().map(|t| (t.muted, t.silent)).collect::<Vec<_>>(),
            vec![(true, false), (false, false), (false, true)]
        );
        assert_eq!(report.silent, vec!["Track 03"]);

        // GANI: every track muted. They start unmuted instead.
        let gani =
            project_with("gani", &[1, 2], Some(r#"{"bpm": 10, "tracks": [{"number": 1, "muted": true}, {"number": 2, "muted": true}]}"#));
        assert!(gani.bpm_uncertain, "10 BPM asks to be checked");
        let (project, tempo, report) = import(&gani, ImportOptions::default(), 48_000);
        assert!(project.tracks.iter().all(|t| !t.muted));
        assert!(report.warnings.iter().any(|w| w.contains("start unmuted")));
        assert_eq!(tempo, MIN_TEMPO, "kept to what the app plays");
    }

    #[test]
    fn a_silent_stem_is_marked_not_failed() {
        let root = make_stems("silent", &[("ASLA/ASLA", &[1, 2])]);
        let quiet = vec![1e-5f32; 4800]; // -100 dBFS
        std::fs::write(root.join("ASLA/ASLA/Wet/Track 01.wav"), super::super::wav::testing::fl_wav(&quiet, &quiet, 48_000)).unwrap();
        let stem = scan(&root).projects.remove(0);
        let (project, _, report) = import(&stem, ImportOptions::default(), 48_000);
        assert_eq!(project.tracks.len(), 2);
        assert!(project.tracks[0].silent && !project.tracks[1].silent);
        assert_eq!(report.silent, vec!["Track 01"]);
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn a_damaged_wav_is_one_warning_and_the_rest_import() {
        let root = make_stems("broken", &[("S/P", &[1, 2, 3])]);
        // Found by the scan, then damaged before the import reads it.
        let stem = scan(&root).projects.remove(0);
        std::fs::write(root.join("S/P/Wet/Track 02.wav"), b"RIFF\x10\0\0\0WAVEnothing here").unwrap();
        let (project, _, report) = import(&stem, ImportOptions::default(), 48_000);
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert!(report.warnings[0].starts_with("Track 02 Wet"));
        assert_eq!(project.tracks.len(), 3, "Track 02 keeps its Dry version");
        assert!(project.tracks[1].dry, "and plays it");
    }

    #[test]
    fn wet_or_dry_only() {
        let stem = project_with("only", &[1, 2], None);
        let options = ImportOptions { versions: Versions::Only(StemVersion::Dry), start: StemVersion::Wet };
        let (project, _, _) = import(&stem, options, 48_000);
        for (clip, track) in project.clips.iter().zip(&project.tracks) {
            let ClipKind::Stem(s) = &clip.kind else { panic!() };
            assert!(s.wet.is_none() && s.dry.as_ref().unwrap().sample.is_some() && track.dry);
        }
    }

    #[test]
    fn source_files_are_never_changed() {
        let root = make_stems("untouched", &[("S/P", &[1, 2])]);
        let files: Vec<PathBuf> =
            ["Wet", "Dry"].iter().flat_map(|v| [1, 2].map(|n| root.join(format!("S/P/{v}/Track 0{n}.wav")))).collect();
        let before: Vec<(Vec<u8>, std::time::SystemTime)> =
            files.iter().map(|f| (std::fs::read(f).unwrap(), std::fs::metadata(f).unwrap().modified().unwrap())).collect();
        let stem = scan(&root).projects.remove(0);
        let (mut project, _, _) = import(&stem, ImportOptions::default(), 44_100);
        project.set_stem_version(0, true);
        let after: Vec<(Vec<u8>, std::time::SystemTime)> =
            files.iter().map(|f| (std::fs::read(f).unwrap(), std::fs::metadata(f).unwrap().modified().unwrap())).collect();
        assert!(before == after);
        assert_eq!(std::fs::read_dir(root.join("S/P")).unwrap().count(), 2, "nothing written beside them");
    }

    #[test]
    fn imported_sessions_save_and_open_with_their_versions() {
        use crate::project_file::{Loaded, ProjectFile};

        let stem = project_with("save", &[1, 2], Some(r#"{"bpm": 95.5, "tracks": [{"number": 2, "muted": true}]}"#));
        let (mut project, tempo, _) = import(&stem, ImportOptions::default(), 48_000);
        assert!(project.set_stem_version(1, true));
        let json = serde_json::to_string(&ProjectFile::from_project(&project, tempo, Path::new("/sessions"))).unwrap();
        let file: ProjectFile = serde_json::from_str(&json).unwrap();
        assert_eq!(file.tempo, 95.5);

        // Opening loads only the versions played: Track 01 Wet and Track 02 Dry.
        let samples = file.stem_files(Path::new("/sessions"));
        let want = |n: u32, v: StemVersion| stem.tracks[n as usize].file(v).unwrap().path.clone();
        let mut expected = vec![want(0, StemVersion::Wet), want(1, StemVersion::Dry)];
        expected.sort();
        assert_eq!(samples, expected);

        let back = file.into_project(&Loaded::default(), Path::new("/sessions"), 48_000.0);
        assert_eq!(back.tracks.iter().map(|t| (t.dry, t.muted)).collect::<Vec<_>>(), vec![(false, false), (true, true)]);
        assert_eq!(back.stems_to_load().len(), 2, "not loaded yet: the app loads them");
        assert!(back.clips.iter().all(|c| c.start == 0 && matches!(&c.kind, ClipKind::Stem(s) if s.has_both())));
    }

    #[test]
    fn session_names_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("gill-sessions-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut stem = project_with("names", &[1], None);
        stem.id = "SPACEY/SPACEY".into();
        std::fs::write(dir.join("SPACEY - SPACEY.gill"), "{}").unwrap();
        let mut taken = HashSet::new();
        let first = session_path(&dir, &stem, &taken);
        assert_eq!(first, dir.join("SPACEY - SPACEY 2.gill"));
        taken.insert(first);
        assert_eq!(session_path(&dir, &stem, &taken), dir.join("SPACEY - SPACEY 3.gill"));
    }

    #[test]
    fn stems_keep_their_place_when_the_tempo_changes() {
        let stem = project_with("tempo", &[1], Some(r#"{"bpm": 100}"#));
        let (mut project, _, _) = import(&stem, ImportOptions::default(), 48_000);
        let seconds = |clip: &ClipUi, tempo: f64| clip.length as f64 * 60.0 / tempo / 4.0 / TICKS_PER_STEP as f64;
        let before = seconds(&project.clips[0], 100.0);
        crate::project::keep_stems_in_time(&mut project.clips, 100.0, 150.0);
        let after = seconds(&project.clips[0], 150.0);
        assert_eq!(project.clips[0].start, 0);
        assert!(after >= before && after - before < 0.01, "{before} {after}: not cut, not stretched");
    }
}
