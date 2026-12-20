//! File > Import stems…: pick (or drop) a folder of stems exported from FL Studio, choose
//! projects, and get a session for each. Also the Wet/Dry switch, and loading a stem version
//! the first time it's played.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, vec2};
use gill_engine::SampleData;
use gill_engine::engine::{MAX_TEMPO, MIN_TEMPO};
use unicode_normalization::UnicodeNormalization;

use super::{GillApp, Loaded, files::Pending};
use crate::project::StemClip;
use crate::project_file::{self, ProjectFile};
use crate::stems::import::{self, ImportOptions, Progress, ProjectReport, Versions};
use crate::stems::scan::{self, ScanResult, StemProject, StemVersion};
use crate::theme::{self, *};
use crate::widgets::{caption, chip};

/// What the import window is showing.
#[derive(Default)]
pub(super) struct StemImport {
    pub open: bool,
    scanning: Option<(PathBuf, Receiver<ScanResult>)>,
    scan: Option<ScanResult>,
    /// Projects ticked, by id.
    selected: HashSet<String>,
    /// The tempo each project will get (stems.json's, or the user's), by id.
    tempo: HashMap<String, Option<f64>>,
    /// Projects whose doubtful tempo the user has looked at.
    checked: HashSet<String>,
    search: String,
    options: ImportOptions,
    running: Option<(Arc<Progress>, Receiver<Outcome>)>,
    summary: Option<Summary>,
    /// Where the sessions go when importing several (chosen when Import is pressed).
    folder: Option<PathBuf>,
}

/// What an import sends back.
struct Outcome {
    /// The session to open: its file, its loaded stems (and their waveforms), where it's saved,
    /// and its name.
    open: Option<Opened>,
    reports: Vec<ProjectReport>,
    cancelled: bool,
}

struct Opened {
    file: ProjectFile,
    loaded: project_file::Loaded,
    overviews: Vec<(Arc<SampleData>, Arc<Vec<f32>>)>,
    path: Option<PathBuf>,
    name: String,
}

struct Summary {
    reports: Vec<ProjectReport>,
    skipped: Vec<String>,
    cancelled: bool,
}

/// Search matches names in any case and Unicode form.
fn folded(text: &str) -> String {
    text.nfc().collect::<String>().to_lowercase()
}

fn clock(seconds: f64) -> String {
    let s = seconds.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn size_text(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b => format!("{:.0} MB", (b as f64 / (1u64 << 20) as f64).max(1.0)),
    }
}

impl GillApp {
    /// File > Import stems…: choose a folder, then the window lists what's in it.
    pub(super) fn choose_stems_folder(&mut self, ctx: &egui::Context) {
        let mut dialog = rfd::FileDialog::new().set_title("Import stems: choose a folder of stems (or a song, or one project)");

        if let Some(folder) = &self.settings.last_stems_folder {
            dialog = dialog.set_directory(folder);
        }

        if let Some(folder) = dialog.pick_folder() {
            self.scan_stems(folder, ctx);
        }
    }

    /// Reads the folder's stem projects (headers only) on a background thread.
    pub(super) fn scan_stems(&mut self, folder: PathBuf, ctx: &egui::Context) {
        if self.stem_import.running.is_some() {
            self.say("An import is under way.".into());
            return;
        }

        self.settings.last_stems_folder = Some(folder.clone());
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let path = folder.clone();
        std::thread::spawn(move || {
            let _ = tx.send(scan::scan(&path));
            ctx.request_repaint();
        });
        self.stem_import =
            StemImport { open: true, scanning: Some((folder, rx)), options: self.stem_import.options, ..StemImport::default() };
    }

    /// The track's stems (or every stem track's, for `None`) switch to Dry or Wet, in place, while
    /// playing too. A version not loaded yet loads first (it's silent until then).
    pub(super) fn switch_stems(&mut self, track: Option<usize>, dry: bool) {
        let tracks: Vec<usize> = match track {
            Some(t) => vec![t],
            None => (0..self.project.tracks.len()).collect(),
        };
        let mut changed = false;

        for t in tracks {
            changed |= self.project.set_stem_version(t, dry);
        }

        if changed {
            self.song_dirty = true;
        }
    }

    /// The audio a stem clip plays now (its track's version), if loaded.
    pub(super) fn playing_stem<'a>(&self, track: usize, stem: &'a StemClip) -> Option<&'a Arc<SampleData>> {
        let dry = self.project.tracks.get(track).is_some_and(|t| t.dry);
        stem.side(dry).and_then(|s| s.sample.as_ref())
    }

    /// Every frame: stem versions played but not loaded (just switched to, or after going back
    /// in the History) are loaded on a background thread.
    pub(super) fn keep_stems_loaded(&mut self, ctx: &egui::Context) {
        let wanted: Vec<PathBuf> = self
            .project
            .stems_to_load()
            .into_iter()
            .filter(|p| !self.stem_loads.contains(p))
            .filter(|p| match self.sample_cache.get(p) {
                // Loaded before: back in at once.
                Some(sample) => {
                    let sample = sample.clone();
                    self.song_dirty |= self.project.fill_stem(p, &sample);
                    false
                }
                None => true,
            })
            .collect();

        if wanted.is_empty() {
            return;
        }

        self.loading += wanted.len();
        self.stem_loads.extend(wanted.iter().cloned());
        let rate = self.output.handle.shared.sample_rate;
        let tx = self.loaded_tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            for path in wanted {
                let result = match import::load_stem(&path, rate, &|| true) {
                    Ok(Some((sample, _))) => {
                        let sample = Arc::new(sample);
                        let overview = Arc::new(super::make_overview(&sample));
                        Ok((sample, overview))
                    }
                    Ok(None) => Err("cancelled".to_owned()),
                    Err(e) => Err(e),
                };

                if tx.send(Loaded::Stem { path, result }).is_err() {
                    return;
                }

                ctx.request_repaint();
            }
        });
    }

    pub(super) fn receive_stem(&mut self, path: PathBuf, result: Result<(Arc<SampleData>, Arc<Vec<f32>>), String>) {
        self.stem_loads.remove(&path);

        match result {
            Ok((sample, overview)) => {
                self.insert_overview(&sample, overview);
                self.sample_cache.insert(path.clone(), sample.clone());
                self.song_dirty |= self.project.fill_stem(&path, &sample);
            }
            Err(e) => {
                // Not tried again until the project is opened again.
                self.stem_loads.insert(path.clone());
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let version = path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.say(format!("Couldn't load {version}/{name}: {e}"));
            }
        }
    }

    /// The projects ticked, in list order, with the tempo each gets.
    fn chosen_stems(&self) -> Vec<(StemProject, Option<f64>)> {
        let state = &self.stem_import;
        let Some(scan) = &state.scan else {
            return Vec::new();
        };

        scan.projects
            .iter()
            .filter(|p| state.selected.contains(&p.id))
            .map(|p| (p.clone(), state.tempo.get(&p.id).copied().flatten()))
            .collect()
    }

    /// Import pressed: several projects need a folder for their sessions; then, after asking
    /// about unsaved changes, the import runs.
    fn press_import(&mut self, ctx: &egui::Context) {
        let chosen = self.chosen_stems().len();

        if chosen == 0 {
            return;
        }

        if chosen > 1 {
            let mut dialog = rfd::FileDialog::new().set_title(format!("Choose a folder for the {chosen} new sessions"));

            if let Some(folder) = self.settings.projects_folder.as_ref().or(self.settings.last_folder.as_ref()) {
                dialog = dialog.set_directory(folder);
            }

            match dialog.pick_folder() {
                Some(folder) => self.stem_import.folder = Some(folder),
                None => return,
            }
        }

        self.file_action(Pending::ImportStems, ctx);
    }

    /// Runs the import on a background thread: loads the stems the first session plays (and,
    /// importing several, saves a session for each), never touching the stem files themselves.
    pub(super) fn start_stem_import(&mut self, ctx: &egui::Context) {
        let chosen = self.chosen_stems();

        if chosen.is_empty() {
            return;
        }

        let options = self.stem_import.options;
        let folder = if chosen.len() > 1 { self.stem_import.folder.clone() } else { None };
        let progress = Arc::new(Progress::default());
        let total: u64 = chosen.iter().enumerate().map(|(k, (p, _))| import::bytes_to_measure(p, &options, k == 0)).sum();
        progress.total.store(total.max(1), std::sync::atomic::Ordering::Relaxed);
        let rate = self.output.handle.shared.sample_rate;
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let worker_progress = progress.clone();

        std::thread::spawn(move || {
            let outcome = run_import(chosen, options, folder, rate, &worker_progress);
            let _ = tx.send(outcome);
            ctx.request_repaint();
        });

        self.stem_import.running = Some((progress, rx));
    }

    fn receive_stem_import(&mut self, outcome: Outcome) {
        if let Some(opened) = outcome.open {
            let dir = opened.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| "/".into());
            let tempo = opened.file.tempo.clamp(MIN_TEMPO, MAX_TEMPO);
            let project = opened.file.into_project(&opened.loaded, &dir, self.sample_rate());
            self.load_project(project, tempo, opened.path);
            self.files.name_hint = Some(opened.name);
            self.update_title();

            for (sample, overview) in opened.overviews {
                self.insert_overview(&sample, overview);
            }

            // Playing the song, from the top, is what stems are for.
            self.set_mode(gill_engine::PlayMode::Song);
            self.show_window(super::View::Playlist);
        }

        let skipped = self.stem_import.scan.as_ref().map(|s| s.skipped.clone()).unwrap_or_default();
        self.stem_import.summary = Some(Summary { reports: outcome.reports, skipped, cancelled: outcome.cancelled });
    }

    pub(super) fn stem_import_window(&mut self, ctx: &egui::Context) {
        if !self.stem_import.open {
            return;
        }

        // The scan or the import finishing.
        if let Some((_, rx)) = &self.stem_import.scanning
            && let Ok(result) = rx.try_recv()
        {
            self.stem_import.scanning = None;

            // One project found: ticked already.
            if result.projects.len() == 1 {
                self.stem_import.selected.insert(result.projects[0].id.clone());
            }

            for p in &result.projects {
                self.stem_import.tempo.insert(p.id.clone(), p.bpm.map(|b| b.clamp(MIN_TEMPO, MAX_TEMPO)));
            }

            self.stem_import.scan = Some(result);
        }

        if let Some((_, rx)) = &self.stem_import.running
            && let Ok(outcome) = rx.try_recv()
        {
            self.stem_import.running = None;
            self.receive_stem_import(outcome);
        }

        if self.stem_import.scanning.is_some() || self.stem_import.running.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }

        let mut open = true;
        let mut action = None;

        egui::Window::new(egui::RichText::new(theme::caption("Import stems")).font(mono_bold(11.0)).color(text_dim()))
            .id(egui::Id::unique("stem-import-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.content_rect().center() - vec2(310.0, 280.0))
            .frame(
                egui::Frame::new()
                    .fill(background())
                    .stroke(egui::Stroke::new(1.0, line_bright()))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ctx, |ui| {
                ui.set_width(580.0);

                if let Some(summary) = &self.stem_import.summary {
                    action = summary_ui(ui, summary);
                } else if let Some((progress, _)) = &self.stem_import.running {
                    progress_ui(ui, progress);
                } else if let Some((folder, _)) = &self.stem_import.scanning {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.label(egui::RichText::new(format!("Reading {}…", folder.display())).font(sans(13.0)).color(text_dim()));
                    });
                } else {
                    action = self.stem_list_ui(ui);
                }
            });

        match action {
            Some(Action::Choose) => self.choose_stems_folder(ctx),
            Some(Action::Import) => self.press_import(ctx),
            Some(Action::Back) => self.stem_import.summary = None,
            Some(Action::Close) => open = false,
            None => {}
        }

        if !open {
            // Closing cancels an import under way (what's saved stays saved).
            if let Some((progress, _)) = &self.stem_import.running {
                progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                open = true;
            } else {
                self.stem_import.open = false;
                self.stem_import.summary = None;
            }
        }

        self.stem_import.open &= open;
    }

    /// The projects found, by song: search, tick, check tempos, choose versions, import.
    fn stem_list_ui(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let Some(scan) = self.stem_import.scan.take() else {
            ui.label(egui::RichText::new("Choose a folder of stems exported from FL Studio.").font(sans(13.0)).color(text_dim()));
            ui.add_space(10.0);
            return ui.button("Choose folder…").clicked().then_some(Action::Choose);
        };

        let action = stem_list(ui, &scan, &mut self.stem_import);
        self.stem_import.scan = Some(scan);
        action
    }
}

/// The list itself (the scan is lent out of `state` meanwhile).
fn stem_list(ui: &mut egui::Ui, scan: &ScanResult, state: &mut StemImport) -> Option<Action> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(crate::widgets::elide(&scan.root.display().to_string(), 60)).font(sans_medium(13.0)).color(text()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Other folder…").clicked() {
                action = Some(Action::Choose);
            }
        });
    });
    let skipped = if scan.skipped.is_empty() { String::new() } else { format!(" · {} skipped", scan.skipped.len()) };
    ui.label(
        egui::RichText::new(format!("{} projects, {} stem files{skipped}", scan.projects.len(), scan.stem_files()))
            .font(sans(12.5))
            .color(text_dim()),
    );

    if scan.projects.is_empty() {
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new("No stem projects here: a project is a folder with a Wet or Dry folder in it, holding Track NN.wav files.")
                .font(sans(13.0))
                .color(warning()),
        );
        for skipped in &scan.skipped {
            ui.label(egui::RichText::new(format!("Skipped {skipped}")).font(sans(12.0)).color(text_faint()));
        }
        return action;
    }

    ui.add_space(10.0);
    let query = folded(state.search.trim());
    let shown: Vec<&StemProject> =
        scan.projects.iter().filter(|p| query.is_empty() || folded(&p.id).contains(&query) || folded(&p.name).contains(&query)).collect();

    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut state.search).hint_text("Search songs and projects").desired_width(260.0));

        if ui.button("Select shown").clicked() {
            state.selected.extend(shown.iter().map(|p| p.id.clone()));
        }

        if ui.button("Select none").clicked() {
            state.selected.clear();
        }
    });
    ui.add_space(8.0);

    let mut songs: BTreeMap<String, Vec<&StemProject>> = BTreeMap::new();
    for project in &shown {
        songs.entry(project.song.clone()).or_default().push(project);
    }

    egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
        for (song, projects) in &songs {
            let all = projects.iter().all(|p| state.selected.contains(&p.id));
            let mut tick = all;
            ui.add_space(4.0);

            if ui.checkbox(&mut tick, egui::RichText::new(song).font(sans_semibold(13.5)).color(text())).changed() {
                for p in projects {
                    if tick {
                        state.selected.insert(p.id.clone());
                    } else {
                        state.selected.remove(&p.id);
                    }
                }
            }

            for project in projects {
                project_row(ui, project, state);
            }
        }
    });

    ui.add_space(12.0);
    ui.separator();
    ui.add_space(8.0);

    ui.horizontal(|ui| {
        caption(ui, "Load");
        for (versions, label) in
            [(Versions::Both, "Wet + Dry"), (Versions::Only(StemVersion::Wet), "Wet only"), (Versions::Only(StemVersion::Dry), "Dry only")]
        {
            if chip(ui, label, state.options.versions == versions).clicked() {
                state.options.versions = versions;
            }
        }

        ui.add_space(16.0);
        caption(ui, "Start on");
        for version in StemVersion::BOTH {
            if chip(ui, version.name(), state.options.start == version).clicked() {
                state.options.start = version;
            }
        }
    });
    ui.add_space(8.0);

    let chosen: Vec<&StemProject> = scan.projects.iter().filter(|p| state.selected.contains(&p.id)).collect();
    let unchecked = chosen.iter().filter(|p| p.bpm_uncertain && !state.checked.contains(&p.id)).count();
    let now = chosen.first().map_or(0, |p| p.bytes(&[state.options.start]));
    let note = match chosen.len() {
        0 => "Tick the projects to import.".to_owned(),
        1 => format!(
            "Opens as a new session, reading {} now (the version each track starts on). The other version loads when you switch. The stem files are only read, never changed.",
            size_text(now)
        ),
        n => format!(
            "Saves {n} sessions (.gill) in a folder you choose, then opens the first. The stem files stay where they are and are only read, never changed."
        ),
    };
    ui.label(egui::RichText::new(note).font(sans(12.5)).color(text_dim()));

    if unchecked > 0 {
        ui.label(
            egui::RichText::new(format!("Check the tempo of {unchecked} project(s) marked “check” first."))
                .font(sans_medium(12.5))
                .color(warning()),
        );
    }

    ui.add_space(10.0);
    let label = match chosen.len() {
        1 => "Import 1 project".to_owned(),
        n => format!("Import {n} projects"),
    };

    if ui.add_enabled(!chosen.is_empty() && unchecked == 0, egui::Button::new(label)).clicked() {
        action = Some(Action::Import);
    }

    action
}

enum Action {
    Choose,
    Import,
    Back,
    Close,
}

/// A project in the list: its tick, name, size, and tempo (to fill in or check).
fn project_row(ui: &mut egui::Ui, project: &StemProject, state: &mut StemImport) {
    ui.horizontal(|ui| {
        ui.add_space(22.0);
        let mut tick = state.selected.contains(&project.id);
        // Below the song, the rest of its path (nested projects show where they are).
        let shown = project.id.strip_prefix(&format!("{}/", project.song)).unwrap_or(&project.name).to_owned();

        if ui.checkbox(&mut tick, egui::RichText::new(&shown).font(sans_medium(13.0)).color(text())).changed() {
            if tick {
                state.selected.insert(project.id.clone());
            } else {
                state.selected.remove(&project.id);
            }
        }

        let tracks = project.tracks.len();
        let versions = match (project.has(StemVersion::Wet), project.has(StemVersion::Dry)) {
            (true, true) => "",
            (true, false) => " · Wet only",
            _ => " · Dry only",
        };
        ui.label(
            egui::RichText::new(format!("{tracks} track{} · {}{versions}", if tracks == 1 { "" } else { "s" }, clock(project.seconds())))
                .font(mono(11.0))
                .color(text_dim()),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let tempo = state.tempo.entry(project.id.clone()).or_insert(None);

            match tempo {
                Some(bpm) => {
                    if project.bpm.is_none() && ui.small_button("×").on_hover_text("No tempo: the grid uses 140 BPM").clicked() {
                        *tempo = None;
                    } else {
                        let color = if project.bpm_uncertain { warning() } else { text() };
                        ui.add(egui::DragValue::new(bpm).range(MIN_TEMPO..=MAX_TEMPO).speed(0.1).max_decimals(2).suffix(" BPM"))
                            .on_hover_text("The session's tempo (stems are never stretched to it)");

                        if project.bpm_uncertain {
                            let mut checked = state.checked.contains(&project.id);
                            let saved = project.bpm.map_or_else(String::new, |b| format!("saved as {b} BPM · "));
                            if ui
                                .checkbox(&mut checked, egui::RichText::new("check").font(sans_medium(12.0)).color(color))
                                .on_hover_text(format!("{saved}tick once the tempo is right"))
                                .changed()
                            {
                                if checked {
                                    state.checked.insert(project.id.clone());
                                } else {
                                    state.checked.remove(&project.id);
                                }
                            }
                        }
                    }
                }
                None => {
                    if ui
                        .small_button("Set BPM")
                        .on_hover_text("No tempo in stems.json: set one, or leave it (the grid uses 140)")
                        .clicked()
                    {
                        *tempo = Some(120.0);
                    }
                    ui.label(egui::RichText::new("no tempo").font(sans(12.0)).color(text_faint()));
                }
            }
        });
    });
}

fn progress_ui(ui: &mut egui::Ui, progress: &Progress) {
    let current = progress.current.lock().map(|c| c.clone()).unwrap_or_default();
    ui.label(egui::RichText::new("Importing…").font(sans_semibold(15.0)).color(text()));
    ui.add_space(8.0);
    ui.add(egui::ProgressBar::new(progress.fraction()).show_percentage());
    ui.label(egui::RichText::new(crate::widgets::elide(&current, 80)).font(sans(12.0)).color(text_dim()));
    ui.add_space(10.0);

    if progress.cancelled() {
        ui.label(egui::RichText::new("Cancelling…").font(sans(12.5)).color(text_faint()));
    } else if ui.button("Cancel").clicked() {
        progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

fn summary_ui(ui: &mut egui::Ui, summary: &Summary) -> Option<Action> {
    let mut action = None;
    let title = if summary.cancelled { "Import cancelled" } else { "Imported" };
    ui.label(egui::RichText::new(title).font(sans_semibold(15.0)).color(text()));
    ui.add_space(8.0);

    egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
        for report in &summary.reports {
            let saved = report.saved.as_ref().and_then(|p| p.file_name()).map(|n| format!(" · saved as {}", n.to_string_lossy()));
            ui.label(egui::RichText::new(format!("✓ {}", report.id)).font(sans_medium(13.0)).color(text()));
            ui.label(
                egui::RichText::new(format!("{} tracks · {} BPM{}", report.tracks, report.tempo, saved.unwrap_or_default()))
                    .font(mono(11.0))
                    .color(text_dim()),
            );

            if !report.silent.is_empty() {
                ui.label(egui::RichText::new(format!("Silent: {}", report.silent.join(", "))).font(sans(12.0)).color(text_faint()));
            }

            for warning in &report.warnings {
                ui.label(egui::RichText::new(warning).font(sans(12.0)).color(theme::warning()));
            }

            ui.add_space(6.0);
        }

        for skipped in &summary.skipped {
            ui.label(egui::RichText::new(format!("Skipped {skipped}")).font(sans(12.0)).color(text_faint()));
        }
    });

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if ui.button("Done").clicked() {
            action = Some(Action::Close);
        }

        if ui.button("Import more").clicked() {
            action = Some(Action::Back);
        }
    });
    action
}

/// The import's work, off the UI thread. The first project's stems are loaded to be played;
/// importing several, each gets a session saved in `folder` (never over an existing file).
fn run_import(
    chosen: Vec<(StemProject, Option<f64>)>,
    options: ImportOptions,
    folder: Option<PathBuf>,
    rate: u32,
    progress: &Progress,
) -> Outcome {
    let mut outcome = Outcome { open: None, reports: Vec::new(), cancelled: false };
    let mut taken = HashSet::new();

    for (k, (stem, tempo)) in chosen.iter().enumerate() {
        let first = k == 0;
        let Some(measured) = import::measure(stem, &options, rate, first, progress) else {
            outcome.cancelled = true;
            break;
        };

        let (project, tempo, mut report) = import::build_project(stem, &options, *tempo, rate as f64, &measured);
        let mut path = None;

        if let Some(folder) = &folder {
            let target = import::session_path(folder, stem, &taken);
            let file = ProjectFile::from_project(&project, tempo, folder);
            let written = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string()).and_then(|json| {
                let temporary = target.with_extension("gill.saving");
                std::fs::write(&temporary, json).and_then(|_| std::fs::rename(&temporary, &target)).map_err(|e| e.to_string())
            });

            match written {
                Ok(()) => {
                    taken.insert(target.clone());
                    report.saved = Some(target.clone());
                    path = Some(target);
                }
                Err(e) => report.warnings.push(format!("Couldn't save its session: {e}")),
            }
        }

        if first && !project.tracks.is_empty() {
            let dir = path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| "/".into());
            let file = ProjectFile::from_project(&project, tempo, &dir);
            let overviews = measured.samples.values().map(|s| (s.clone(), Arc::new(super::make_overview(s)))).collect();
            let loaded = project_file::Loaded { samples: measured.samples, ..project_file::Loaded::default() };
            outcome.open = Some(Opened { file, loaded, overviews, path, name: stem.name.clone() });
        }

        outcome.reports.push(report);
    }

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stems::scan::tests::make_stems;

    /// Several projects: a session saved for each (never over a file already there), and the
    /// first's stems loaded to open it.
    #[test]
    fn importing_several_saves_a_session_each() {
        let root = make_stems("several", &[("SPACEY/SPACEY", &[1, 2]), ("W PJ APRIL 28/SPACEY", &[1])]);
        let folder = root.parent().unwrap().join("Sessions");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SPACEY - SPACEY.gill"), "mine").unwrap();
        let scanned = scan::scan(&root);
        let chosen = scanned.projects.iter().map(|p| (p.clone(), Some(155.0))).collect();

        let outcome = run_import(chosen, ImportOptions::default(), Some(folder.clone()), 48_000, &Progress::default());
        assert!(!outcome.cancelled);
        let saved: Vec<PathBuf> = outcome.reports.iter().map(|r| r.saved.clone().unwrap()).collect();
        assert_eq!(saved, vec![folder.join("SPACEY - SPACEY 2.gill"), folder.join("W PJ APRIL 28 - SPACEY.gill")]);
        assert_eq!(std::fs::read_to_string(folder.join("SPACEY - SPACEY.gill")).unwrap(), "mine", "never overwritten");

        let opened = outcome.open.unwrap();
        assert_eq!(opened.path.as_deref(), Some(saved[0].as_path()));
        assert_eq!(opened.loaded.samples.len(), 2, "the first session's Wet stems");
        assert_eq!(opened.overviews.len(), 2);

        let second: ProjectFile = serde_json::from_slice(&std::fs::read(&saved[1]).unwrap()).unwrap();
        assert_eq!(second.tempo, 155.0);
        assert_eq!(second.clips.len(), 1);
    }

    #[test]
    fn a_cancelled_import_stops() {
        let root = make_stems("cancelled", &[("A/B", &[1])]);
        let scanned = scan::scan(&root);
        let progress = Progress::default();
        progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let outcome = run_import(vec![(scanned.projects[0].clone(), None)], ImportOptions::default(), None, 48_000, &progress);
        assert!(outcome.cancelled && outcome.open.is_none());
    }
}
