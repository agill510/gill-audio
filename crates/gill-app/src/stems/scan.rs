//! Finding stem projects in a folder exported from FL Studio, reading headers only:
//!
//! ```text
//! <Song>/<Project>/Wet/Track 01.wav   every mixer effect on
//! <Song>/<Project>/Dry/Track 01.wav   every mixer effect off
//! <Song>/<Project>/stems.json         tempo, mutes (optional)
//! ```
//!
//! A project is any folder that directly holds a Wet or Dry folder, however deep, and projects
//! can hold other projects. Its id is its path from the folder chosen.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

use super::wav::{self, Header};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StemVersion {
    Wet,
    Dry,
}

impl StemVersion {
    pub const BOTH: [StemVersion; 2] = [StemVersion::Wet, StemVersion::Dry];

    pub fn name(self) -> &'static str {
        match self {
            StemVersion::Wet => "Wet",
            StemVersion::Dry => "Dry",
        }
    }
}

/// One stem file, as its header describes it.
#[derive(Clone, Debug)]
pub struct StemFile {
    pub path: PathBuf,
    pub header: Header,
}

#[derive(Clone, Debug)]
pub struct StemTrack {
    /// From "Track NN": the playlist track it was in FL Studio.
    pub number: u32,
    pub name: String,
    pub wet: Option<StemFile>,
    pub dry: Option<StemFile>,
    /// Muted in FL Studio (from stems.json).
    pub muted: bool,
    /// Whether stems.json says it was silent when exported (`None`: it doesn't say).
    pub silent: Option<bool>,
}

impl StemTrack {
    pub fn file(&self, version: StemVersion) -> Option<&StemFile> {
        match version {
            StemVersion::Wet => self.wet.as_ref(),
            StemVersion::Dry => self.dry.as_ref(),
        }
    }

    pub fn seconds(&self) -> f64 {
        self.wet.iter().chain(&self.dry).map(|f| f.header.seconds()).fold(0.0, f64::max)
    }
}

#[derive(Clone, Debug)]
pub struct StemProject {
    /// Its path from the folder chosen ("ALIEN/ALIEN 150 BPM"): names repeat, paths don't.
    pub id: String,
    pub song: String,
    /// The project folder's own name (or the name stems.json gives).
    pub name: String,
    pub bpm: Option<f64>,
    /// stems.json says the tempo needs checking (or it's one the app can't play).
    pub bpm_uncertain: bool,
    pub tracks: Vec<StemTrack>,
    pub warnings: Vec<String>,
}

impl StemProject {
    /// As long as its longest stem.
    pub fn seconds(&self) -> f64 {
        self.tracks.iter().map(StemTrack::seconds).fold(0.0, f64::max)
    }

    pub fn has(&self, version: StemVersion) -> bool {
        self.tracks.iter().any(|t| t.file(version).is_some())
    }

    /// Bytes of audio in its files of these versions.
    pub fn bytes(&self, versions: &[StemVersion]) -> u64 {
        self.tracks.iter().flat_map(|t| versions.iter().filter_map(|&v| t.file(v))).map(|f| f.header.frames * 8).sum()
    }
}

/// What a scan found.
#[derive(Debug, Default)]
pub struct ScanResult {
    /// The folder scanned (a Wet or Dry folder chosen stands for its project).
    pub root: PathBuf,
    pub projects: Vec<StemProject>,
    /// Projects left out, and why ("WOLF/Wolf Beat/Wolf Beat: no stems in Wet or Dry").
    pub skipped: Vec<String>,
}

impl ScanResult {
    pub fn stem_files(&self) -> usize {
        self.projects.iter().flat_map(|p| &p.tracks).map(|t| t.wet.is_some() as usize + t.dry.is_some() as usize).sum()
    }
}

/// Names compared as macOS may store them: NFC, and Wet/Dry in any case.
fn normal(name: &str) -> String {
    name.nfc().collect()
}

fn version_folder(name: &str) -> Option<StemVersion> {
    match normal(name).to_lowercase().as_str() {
        "wet" => Some(StemVersion::Wet),
        "dry" => Some(StemVersion::Dry),
        _ => None,
    }
}

fn hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// The track number of "Track NN.wav" (any case, any number of digits).
pub fn track_number(file_name: &str) -> Option<u32> {
    let name = normal(file_name);
    let lower = name.to_lowercase();
    let digits = lower.strip_prefix("track ")?.strip_suffix(".wav")?;

    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    digits.parse().ok()
}

/// A folder's entries (not following links, not hidden), sorted by name.
fn entries(dir: &Path) -> Vec<(String, PathBuf, bool)> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut list: Vec<(String, PathBuf, bool)> = read
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let kind = e.file_type().ok()?;
            (!hidden(&name) && !kind.is_symlink()).then(|| (normal(&name), e.path(), kind.is_dir()))
        })
        .collect();
    list.sort_by(|a, b| a.0.cmp(&b.0));
    list
}

/// Finds every stem project under `chosen` (a folder of songs, a song, a project, or a project's
/// Wet or Dry folder). Reads file headers and stems.json, no audio.
pub fn scan(chosen: &Path) -> ScanResult {
    let chosen_name = chosen.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // A Wet or Dry folder: its project, the folder above.
    let root = match (version_folder(&chosen_name), chosen.parent()) {
        (Some(_), Some(parent)) => parent.to_path_buf(),
        _ => chosen.to_path_buf(),
    };
    let mut result = ScanResult { root: root.clone(), ..ScanResult::default() };
    let root_name = normal(&root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Stems".into()));
    visit(&root, &[], &root_name, &mut result);
    result
}

fn visit(dir: &Path, path: &[String], root_name: &str, result: &mut ScanResult) {
    let children = entries(dir);
    let folders: Vec<&(String, PathBuf, bool)> = children.iter().filter(|e| e.2).collect();
    let versions: Vec<(StemVersion, &PathBuf)> = folders.iter().filter_map(|(name, p, _)| Some((version_folder(name)?, p))).collect();

    if !versions.is_empty() {
        let id = if path.is_empty() { root_name.to_owned() } else { path.join("/") };
        // The song is the first folder in the path; a project chosen on its own (or straight under
        // the folder chosen) belongs to the folder chosen.
        let song = if path.len() >= 2 { path[0].clone() } else { root_name.to_owned() };
        let name = path.last().cloned().unwrap_or_else(|| root_name.to_owned());

        match read_project(dir, &id, &song, &name, &versions) {
            Ok(project) => result.projects.push(project),
            Err(why) => result.skipped.push(format!("{id}: {why}")),
        }
    }

    // Projects can hold projects: look on inside, but never inside Wet or Dry.
    for (name, child, _) in folders {
        if version_folder(name).is_none() {
            let mut deeper = path.to_vec();
            deeper.push(name.clone());
            visit(child, &deeper, root_name, result);
        }
    }
}

fn read_project(dir: &Path, id: &str, song: &str, name: &str, versions: &[(StemVersion, &PathBuf)]) -> Result<StemProject, String> {
    let mut warnings = Vec::new();
    let mut tracks: BTreeMap<u32, StemTrack> = BTreeMap::new();

    for &(version, folder) in versions {
        for (file_name, path, is_dir) in entries(folder) {
            let Some(number) = track_number(&file_name).filter(|_| !is_dir) else {
                continue;
            };

            let header = match wav::read_header(&path) {
                Ok(header) => header,
                Err(e) => {
                    warnings.push(format!("{}/{file_name}: {e}", version.name()));
                    continue;
                }
            };

            if header.truncated {
                warnings.push(format!("{}/{file_name}: cut short; only what's there is imported", version.name()));
            }

            let track = tracks.entry(number).or_insert_with(|| StemTrack {
                number,
                name: format!("Track {number:02}"),
                wet: None,
                dry: None,
                muted: false,
                silent: None,
            });
            let slot = match version {
                StemVersion::Wet => &mut track.wet,
                StemVersion::Dry => &mut track.dry,
            };

            if slot.is_some() {
                warnings.push(format!("{}/{file_name}: a second file for track {number}; the first is used", version.name()));
            } else {
                *slot = Some(StemFile { path, header });
            }
        }
    }

    if tracks.is_empty() {
        return Err(if warnings.is_empty() {
            "no stems in Wet or Dry".into()
        } else {
            format!("no stem could be read ({})", warnings.join("; "))
        });
    }

    let mut project = StemProject {
        id: id.to_owned(),
        song: song.to_owned(),
        name: name.to_owned(),
        bpm: None,
        bpm_uncertain: false,
        tracks: tracks.into_values().collect(),
        warnings,
    };
    apply_manifest(&mut project, &dir.join("stems.json"));

    if project.bpm.is_some_and(|bpm| !(gill_engine::engine::MIN_TEMPO..=gill_engine::engine::MAX_TEMPO).contains(&bpm)) {
        project.bpm_uncertain = true;
    }

    Ok(project)
}

/// The current stems.json format.
const MANIFEST_VERSION: u64 = 1;

/// Reads stems.json, if there is one, into `project`. Every field is optional; anything that
/// can't be read is a warning, and the import goes on without it.
fn apply_manifest(project: &mut StemProject, path: &Path) {
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };

    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(serde_json::Value::Object(map)) => serde_json::Value::Object(map),
        Ok(_) => return project.warnings.push("stems.json isn't an object; imported without it".into()),
        Err(e) => return project.warnings.push(format!("stems.json can't be read ({e}); imported without it")),
    };

    if let Some(version) = value.get("version").and_then(|v| v.as_u64())
        && version > MANIFEST_VERSION
    {
        project.warnings.push(format!("stems.json is version {version} (this reads version {MANIFEST_VERSION}); read what's known"));
    }

    if let Some(name) = value.get("project").and_then(|v| v.as_str()).map(str::trim).filter(|n| !n.is_empty()) {
        project.name = normal(name);
    }

    if let Some(bpm) = value.get("bpm") {
        match bpm.as_f64().filter(|b| b.is_finite() && *b > 0.0) {
            Some(bpm) => project.bpm = Some(bpm),
            None => project.warnings.push("stems.json has a tempo that isn't a number".into()),
        }
    }

    project.bpm_uncertain = value.get("bpmUncertain").and_then(|v| v.as_bool()).unwrap_or(false);

    let Some(tracks) = value.get("tracks").and_then(|v| v.as_array()) else {
        return;
    };

    for entry in tracks {
        // The files decide which tracks there are: an entry for a track with no file is ignored.
        let Some(track) =
            entry.get("number").and_then(|n| n.as_u64()).and_then(|n| project.tracks.iter_mut().find(|t| t.number as u64 == n))
        else {
            continue;
        };

        if let Some(name) = entry.get("name").and_then(|v| v.as_str()).map(str::trim).filter(|n| !n.is_empty()) {
            track.name = normal(name);
        }

        if let Some(muted) = entry.get("muted").and_then(|v| v.as_bool()) {
            track.muted = muted;
        }

        if let Some(silent) = entry.get("silent").and_then(|v| v.as_bool()) {
            track.silent = Some(silent);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::super::wav::testing::fl_wav;
    use super::*;

    /// A folder of made-up stems in FL Studio's layout, for tests: `tree` lists projects by path
    /// with their track numbers (in both Wet and Dry).
    pub fn make_stems(name: &str, tree: &[(&str, &[u32])]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("gill-stems-{name}-{}", std::process::id())).join("_STEMS");
        let _ = std::fs::remove_dir_all(&root);

        for (project, numbers) in tree {
            for version in ["Wet", "Dry"] {
                let folder = root.join(project).join(version);
                std::fs::create_dir_all(&folder).unwrap();

                for n in *numbers {
                    let level = if version == "Wet" { 0.5 } else { 0.25 };
                    let frames = 4800 + *n as usize * 480; // each a different length
                    std::fs::write(folder.join(format!("Track {n:02}.wav")), fl_wav(&vec![level; frames], &vec![level; frames], 48_000))
                        .unwrap();
                }
            }
        }

        root
    }

    fn ids(result: &ScanResult) -> Vec<&str> {
        result.projects.iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn projects_are_found_at_any_depth_and_inside_each_other() {
        let root = make_stems(
            "depth",
            &[
                ("ALIEN/ALIEN 150 BPM", &[1, 2, 3]),
                ("ALIEN/ALIEN 150 BPM/ALIEN 150 BPM", &[1, 2, 3]),
                ("RAGS TO RICHES/Remaster/R2R Remaster Beat", &[1, 2, 3, 4]),
                ("SPACEY/SPACEY", &[1]),
                ("W PJ APRIL 28/SPACEY", &[1]),
                ("I LOVE U I HATE U/Heartbreak", &[1, 2, 4]),
            ],
        );
        // An empty project (its folders are there, with nothing in them), and clutter.
        std::fs::create_dir_all(root.join("WOLF/Wolf Beat/Wolf Beat/Wet")).unwrap();
        std::fs::create_dir_all(root.join("WOLF/Wolf Beat/Wolf Beat/Dry")).unwrap();
        std::fs::write(root.join("SPACEY/SPACEY/Wet/.DS_Store"), b"x").unwrap();
        std::fs::write(root.join("SPACEY/SPACEY/Wet/._Track 01.wav"), b"x").unwrap();
        std::fs::write(root.join("SPACEY/SPACEY/Wet/Notes.txt"), b"x").unwrap();

        let result = scan(&root);
        assert_eq!(
            ids(&result),
            vec![
                "ALIEN/ALIEN 150 BPM",
                "ALIEN/ALIEN 150 BPM/ALIEN 150 BPM",
                "I LOVE U I HATE U/Heartbreak",
                "RAGS TO RICHES/Remaster/R2R Remaster Beat",
                "SPACEY/SPACEY",
                "W PJ APRIL 28/SPACEY",
            ]
        );
        assert_eq!(result.stem_files(), 2 * (3 + 3 + 3 + 4 + 1 + 1));
        assert_eq!(result.skipped, vec!["WOLF/Wolf Beat/Wolf Beat: no stems in Wet or Dry"]);

        let remaster = &result.projects[3];
        assert_eq!((remaster.song.as_str(), remaster.name.as_str(), remaster.tracks.len()), ("RAGS TO RICHES", "R2R Remaster Beat", 4));
        let heartbreak = &result.projects[2];
        assert_eq!(heartbreak.tracks.iter().map(|t| t.number).collect::<Vec<_>>(), vec![1, 2, 4], "gaps are kept, not errors");
        assert!(heartbreak.warnings.is_empty(), "{:?}", heartbreak.warnings);
        assert_eq!(heartbreak.tracks[2].name, "Track 04");
        assert_eq!(result.projects[4].tracks.len(), 1, "hidden files and other files are ignored");
    }

    #[test]
    fn any_starting_folder_works() {
        let root = make_stems("start", &[("MIRRORS/Mirrors", &[1, 2]), ("EXIT/EXIT", &[1]), ("EXIT/New Beat", &[1, 2])]);

        let song = scan(&root.join("EXIT"));
        assert_eq!(ids(&song), vec!["EXIT", "New Beat"]);
        assert_eq!(song.projects[1].song, "EXIT");

        let project = scan(&root.join("MIRRORS/Mirrors"));
        assert_eq!(ids(&project), vec!["Mirrors"]);
        assert_eq!(project.projects[0].tracks.len(), 2);

        for folder in ["Wet", "Dry"] {
            let version = scan(&root.join("MIRRORS/Mirrors").join(folder));
            assert_eq!(ids(&version), vec!["Mirrors"], "a {folder} folder stands for its project");
            assert!(version.projects[0].tracks.iter().all(|t| t.wet.is_some() && t.dry.is_some()));
        }
    }

    #[test]
    fn track_names_match_any_case_and_number_of_digits() {
        assert_eq!(track_number("Track 01.wav"), Some(1));
        assert_eq!(track_number("track 7.WAV"), Some(7));
        assert_eq!(track_number("TRACK 123.wav"), Some(123));
        for name in ["Track .wav", "Track 01.wav.bak", "Track 1a.wav", "Track01.wav", "Master.wav", "Track -1.wav"] {
            assert_eq!(track_number(name), None, "{name}");
        }
    }

    #[test]
    fn a_track_in_only_one_version_is_kept() {
        let root = make_stems("one-side", &[("S/P", &[1, 2])]);
        std::fs::remove_file(root.join("S/P/Dry/Track 02.wav")).unwrap();
        let result = scan(&root);
        let tracks = &result.projects[0].tracks;
        assert!(tracks[1].wet.is_some() && tracks[1].dry.is_none());
    }

    #[test]
    fn stems_json_gives_tempo_names_and_mutes() {
        let root = make_stems("manifest", &[("MIRRORS/Mirrors", &[1, 2, 4])]);
        std::fs::write(
            root.join("MIRRORS/Mirrors/stems.json"),
            r#"{ "version": 1, "project": "Mirrors", "bpm": 95.5,
                 "tracks": [ {"number": 1, "muted": true, "silent": false, "name": "Keys"},
                             {"number": 4, "muted": false, "silent": true},
                             {"number": 9, "muted": true} ] }"#,
        )
        .unwrap();
        let project = &scan(&root).projects[0];
        assert_eq!(project.bpm, Some(95.5));
        assert!(!project.bpm_uncertain);
        let t = &project.tracks;
        assert_eq!((t[0].name.as_str(), t[0].muted, t[0].silent), ("Keys", true, Some(false)));
        assert_eq!((t[1].name.as_str(), t[1].muted, t[1].silent), ("Track 02", false, None), "not in the manifest: the defaults");
        assert_eq!(t[2].silent, Some(true));
        assert_eq!(t.len(), 3, "an entry with no file is ignored");
        assert!(project.warnings.is_empty(), "{:?}", project.warnings);
    }

    #[test]
    fn odd_manifests_never_block_the_import() {
        let root = make_stems("odd", &[("A/Bad", &[1]), ("A/Newer", &[1]), ("A/Partial", &[1]), ("A/Slow", &[1]), ("A/Unsure", &[1])]);
        std::fs::write(root.join("A/Bad/stems.json"), "{ not json").unwrap();
        std::fs::write(root.join("A/Newer/stems.json"), r#"{"version": 2, "bpm": 120, "future": [1, 2]}"#).unwrap();
        std::fs::write(root.join("A/Partial/stems.json"), r#"{"tracks": [{"number": 1}]}"#).unwrap();
        std::fs::write(root.join("A/Slow/stems.json"), r#"{"version": 1, "bpm": 10}"#).unwrap();
        std::fs::write(root.join("A/Unsure/stems.json"), r#"{"bpm": 133, "bpmUncertain": true}"#).unwrap();

        let result = scan(&root);
        let [bad, newer, partial, slow, unsure] = &result.projects[..] else { panic!("five projects: {:?}", ids(&result)) };
        assert!(bad.warnings[0].contains("stems.json can't be read") && bad.bpm.is_none() && bad.tracks.len() == 1);
        assert!(newer.warnings[0].contains("version 2") && newer.bpm == Some(120.0));
        assert!(partial.warnings.is_empty() && partial.bpm.is_none() && !partial.tracks[0].muted);
        assert!(slow.bpm == Some(10.0) && slow.bpm_uncertain, "10 BPM is below what the app plays: it asks");
        assert!(unsure.bpm_uncertain);
    }

    #[test]
    fn a_damaged_file_is_one_warning_and_the_rest_are_found() {
        let root = make_stems("damaged", &[("S/P", &[1, 2, 3])]);
        std::fs::write(root.join("S/P/Wet/Track 02.wav"), b"RIFF....WAVEjunk").unwrap();
        let project = &scan(&root).projects[0];
        assert_eq!(project.warnings.len(), 1, "{:?}", project.warnings);
        assert!(project.warnings[0].starts_with("Wet/Track 02.wav: damaged WAV"));
        assert!(project.tracks[1].wet.is_none() && project.tracks[1].dry.is_some());
        assert_eq!(project.tracks.len(), 3);
    }

    #[test]
    fn names_are_compared_in_one_unicode_form() {
        // "é" written as e + combining accent (as older Macs store names) reads as one character.
        let root = make_stems("unicode", &[("Cafe\u{301}/Beat [v2]", &[1])]);
        let result = scan(&root);
        assert_eq!(result.projects[0].id, "Caf\u{e9}/Beat [v2]");
    }

    /// The checks from the spec, against the real export: `GILL_STEMS=/path/to/_STEMS cargo test
    /// -p gill-audio real_stems -- --ignored`.
    #[test]
    #[ignore = "needs the real _STEMS folder (set GILL_STEMS)"]
    fn real_stems_folder() {
        let Some(root) = std::env::var_os("GILL_STEMS").map(PathBuf::from) else {
            return;
        };
        let result = scan(&root);
        let find = |id: &str| result.projects.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("{id} not found"));
        assert_eq!(result.projects.len(), 67, "{:?}", ids(&result));
        assert_eq!(result.stem_files(), 696);
        assert!(result.skipped.iter().any(|s| s.starts_with("WOLF/Wolf Beat/Wolf Beat")), "{:?}", result.skipped);
        find("ALIEN/ALIEN 150 BPM");
        find("ALIEN/ALIEN 150 BPM/ALIEN 150 BPM");
        assert_eq!(find("RAGS TO RICHES/Remaster/R2R Remaster Beat").tracks.len(), 4);
        find("SPACEY/SPACEY");
        find("W PJ APRIL 28/SPACEY");
        let heartbreak = find("I LOVE U I HATE U/Heartbreak");
        assert_eq!(heartbreak.tracks.iter().map(|t| t.number).collect::<Vec<_>>(), vec![1, 2, 4]);
        let asla = find("ASLA/ASLA");
        assert!(asla.tracks.iter().filter(|t| t.number <= 10).all(|t| t.silent == Some(true)));
        assert!(find("GANI/GANI").bpm_uncertain);
        assert_eq!(find("I LOVE U I HATE U/New 133BPM").bpm, Some(132.0));
        assert!(result.projects.iter().all(|p| p.bpm.is_some()), "every project has its tempo from stems.json");
        assert!(
            result.projects.iter().all(|p| p.warnings.is_empty()),
            "{:?}",
            result.projects.iter().map(|p| &p.warnings).collect::<Vec<_>>()
        );
    }
}
