//! The File menu's work: new, open, save, save as, and the export window. Asks before throwing away
//! unsaved changes (new, open, quit).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use eframe::egui::{self, vec2};
use gill_engine::Command;
use gill_engine::engine::{PlayMode, STEPS_PER_BAR, STEPS_PER_BEAT};

use super::{GillApp, Loaded};
use crate::project::{Project, project_commands};
use crate::project_file::{self, ProjectFile};
use crate::render::{self, Format, Job, Progress, Report};
use crate::theme::{self, *};

/// Something waiting on the answer to "save changes?".
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pending {
    New,
    Open,
    Quit,
    /// Restart into the downloaded update.
    Update,
    /// Import the stem projects chosen in the Import stems window.
    ImportStems,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Range {
    Song,
    Pattern,
    /// The stretch selected on the playlist's ruler.
    Selection,
}

pub(super) struct Files {
    /// The project's file, once saved or opened.
    pub path: Option<PathBuf>,
    /// The project as last saved (or opened), to tell whether there are unsaved changes.
    saved: String,
    pending: Option<Pending>,
    /// Allowed to close the window (the question has been answered).
    pub quitting: bool,
    /// The name of a project not saved yet (stems imported: their project's), for the title and Save.
    pub name_hint: Option<String>,
}

pub(super) struct ExportState {
    pub open: bool,
    format: Format,
    range: Range,
    /// A file per playlist track instead of one mix.
    stems: bool,
    /// Stems with every effect on (as heard), or all off.
    wet: bool,
    running: Option<Running>,
    last: Option<Result<Report, String>>,
}

/// An export under way: its progress, and where its result arrives.
type Running = (Arc<Progress>, Receiver<Result<Report, String>>);

impl Default for ExportState {
    fn default() -> Self {
        Self { open: false, format: Format::Wav24, range: Range::Song, stems: false, wet: true, running: None, last: None }
    }
}

impl Files {
    pub fn new(project: &Project, tempo: f64) -> Self {
        Self { path: None, saved: snapshot(project, tempo, None), pending: None, quitting: false, name_hint: None }
    }
}

/// The project as it would be saved, for comparing.
fn snapshot(project: &Project, tempo: f64, path: Option<&Path>) -> String {
    let dir = path.and_then(Path::parent).unwrap_or(Path::new("/"));
    serde_json::to_string(&ProjectFile::from_project(project, tempo, dir)).unwrap_or_default()
}

fn project_name(path: Option<&Path>) -> String {
    path.and_then(Path::file_stem).map_or_else(|| "Untitled".to_owned(), |s| s.to_string_lossy().into_owned())
}

impl GillApp {
    /// The project's name: its file's, or for one not saved yet, the name it came with.
    pub(super) fn project_title(&self) -> String {
        match (&self.files.path, &self.files.name_hint) {
            (None, Some(name)) => name.clone(),
            (path, _) => project_name(path.as_deref()),
        }
    }

    fn has_unsaved_changes(&self) -> bool {
        snapshot(&self.project, self.tempo, self.files.path.as_deref()) != self.files.saved
    }

    /// Does `action` now, or first asks about unsaved changes.
    pub(super) fn file_action(&mut self, action: Pending, ctx: &egui::Context) {
        if self.has_unsaved_changes() {
            self.files.pending = Some(action);
        } else {
            self.run_pending(action, ctx);
        }
    }

    fn run_pending(&mut self, action: Pending, ctx: &egui::Context) {
        match action {
            Pending::New => {
                self.load_project(Project::new(), 140.0, None);
                self.say("New project.".into());
            }
            Pending::Open => self.choose_project(ctx),
            Pending::Quit => {
                self.files.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Pending::Update => match self.updater.launch_swap() {
                Ok(()) => {
                    self.files.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(e) => self.say(format!("Couldn't update: {e}")),
            },
            Pending::ImportStems => self.start_stem_import(ctx),
        }
    }

    fn choose_project(&mut self, ctx: &egui::Context) {
        let mut dialog = rfd::FileDialog::new().add_filter("Gill Audio project", &[project_file::EXTENSION]).set_title("Open a project");

        if let Some(folder) = &self.settings.last_folder {
            dialog = dialog.set_directory(folder);
        }

        if let Some(path) = dialog.pick_file() {
            self.open_project(path, ctx);
        }
    }

    /// Reads a project file, then loads its samples on a background thread.
    pub(super) fn open_project(&mut self, path: PathBuf, ctx: &egui::Context) {
        let file: ProjectFile =
            match std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
                Ok(file) => file,
                Err(e) => {
                    self.say(format!("Couldn't open {}: {e}", path.display()));
                    return;
                }
            };

        self.settings.last_folder = path.parent().map(Path::to_path_buf);
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let (samples, impulses) = file.files(&dir);
        let stems = file.stem_files(&dir);
        let rate = self.output.handle.shared.sample_rate;
        let tx = self.loaded_tx.clone();
        let ctx = ctx.clone();
        self.loading += 1;

        std::thread::spawn(move || {
            let loaded = project_file::load_files(&samples, &stems, &impulses, rate);
            let _ = tx.send(Loaded::Project { path: Some(path), file: Box::new(file), loaded: Box::new(loaded), reopened: false });
            ctx.request_repaint();
        });
    }

    /// A project's samples have loaded. `reopened`: it's the project being worked on, loaded again
    /// at a new sample rate, so its unsaved changes stay unsaved.
    pub(super) fn receive_project(&mut self, path: Option<PathBuf>, file: ProjectFile, loaded: project_file::Loaded, reopened: bool) {
        let dir = path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| "/".into());
        // A file can say any tempo; the engine plays 20 to 999 BPM.
        let tempo =
            if file.tempo.is_finite() { file.tempo.clamp(gill_engine::engine::MIN_TEMPO, gill_engine::engine::MAX_TEMPO) } else { 140.0 };
        let project = file.into_project(&loaded, &dir, self.sample_rate());
        let saved = std::mem::take(&mut self.files.saved);
        self.load_project(project, tempo, path);

        if reopened {
            self.files.saved = saved;
            return;
        }

        if !loaded.missing.is_empty() {
            let names: Vec<String> =
                loaded.missing.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
            self.say(format!("Couldn't find {} file(s): {}", names.len(), names.join(", ")));
        } else {
            self.say(format!("Opened {}.", self.project_title()));
        }
    }

    /// Makes `project` the one being worked on, and has the engine play it from scratch.
    pub(super) fn load_project(&mut self, project: Project, tempo: f64, path: Option<PathBuf>) {
        self.install_project(project, tempo);
        self.project.keep_a_spare_track();
        self.files.saved = snapshot(&self.project, tempo, path.as_deref());
        self.files.path = path;
        self.files.name_hint = None;
        self.update_title();
        self.start_history(if self.files.path.is_some() { "Opened the project" } else { "New project" });
    }

    /// Puts `project` in place and has the engine play it from scratch (a project opened or new).
    pub(super) fn install_project(&mut self, project: Project, tempo: f64) {
        self.playing = false;
        self.send(Command::Stop);
        self.send(Command::Reset);
        self.project = project;
        self.tempo = tempo;
        self.remember_samples();

        self.mode = PlayMode::Pattern(self.project.current_pattern);
        self.position = 0;
        self.open_effects.clear();
        self.overviews.clear();
        self.selected_track = gill_engine::MASTER;
        self.playlist = super::playlist::PlaylistState::default();
        self.playlist.track_height = self.settings.track_height;

        let rate = self.sample_rate();

        for command in project_commands(&mut self.project, rate, true) {
            self.send(command);
        }

        self.send(Command::SetTempo(tempo));
        self.send(Command::SetMode(self.mode));
        self.send(Command::SetRange(self.playlist.selection));
        self.send(Command::SetPosition(self.position));
        self.song_dirty = false;
    }

    /// Puts `project` in place of the one playing without stopping (going back in the History):
    /// only what differs reaches the engine, and effects that stay keep running.
    pub(super) fn restore_project(&mut self, mut project: Project, tempo: f64) {
        let rate = self.sample_rate();
        let commands = crate::project::update_commands(&mut self.project, &mut project, rate);
        self.project = project;
        self.remember_samples();
        self.playlist.selected_clip = None;
        self.project.current_pattern = self.project.current_pattern.min(self.project.patterns.len() - 1);
        self.open_effects.retain(|&(t, s)| self.project.mixer[t].effects[s].is_some());

        for command in commands {
            self.send(command);
        }

        self.compensation_sent = Some((self.project.latencies(rate), self.project.routing.clone()));

        if (tempo - self.tempo).abs() > 1e-9 {
            self.tempo = tempo;
            self.send(Command::SetTempo(tempo));
        }

        if let PlayMode::Pattern(_) = self.mode {
            self.set_mode(PlayMode::Pattern(self.project.current_pattern));
        }

        self.song_dirty = false;
    }

    pub(super) fn save(&mut self, ctx: &egui::Context) -> bool {
        match self.files.path.clone() {
            Some(path) => self.write_project(path),
            None => self.save_as(ctx),
        }
    }

    pub(super) fn save_as(&mut self, _ctx: &egui::Context) -> bool {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Gill Audio project", &[project_file::EXTENSION])
            .set_title("Save the project")
            .set_file_name(format!("{}.{}", self.project_title(), project_file::EXTENSION));

        // Settings > Folders sets where projects go; else where one was last saved or opened.
        if let Some(folder) = self.settings.projects_folder.as_ref().or(self.settings.last_folder.as_ref()) {
            dialog = dialog.set_directory(folder);
        }

        match dialog.save_file() {
            Some(mut path) => {
                if path.extension().is_none() {
                    path.set_extension(project_file::EXTENSION);
                }

                self.write_project(path)
            }
            None => false,
        }
    }

    /// Writes the project (to a temporary file first, so a failure never leaves half a project).
    fn write_project(&mut self, path: PathBuf) -> bool {
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let file = ProjectFile::from_project(&self.project, self.tempo, &dir);
        let result = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string()).and_then(|json| {
            let temporary = path.with_extension("gill.saving");
            std::fs::write(&temporary, json).and_then(|_| std::fs::rename(&temporary, &path)).map_err(|e| e.to_string())
        });

        match result {
            Ok(()) => {
                self.files.saved = snapshot(&self.project, self.tempo, Some(&path));
                self.settings.last_folder = Some(dir);
                self.files.path = Some(path);
                self.update_title();
                self.say(format!("Saved {}.", self.project_title()));
                true
            }
            Err(e) => {
                self.say(format!("Couldn't save: {e}"));
                false
            }
        }
    }

    pub(super) fn update_title(&mut self) {
        self.title = Some(format!("{} — Gill Audio", self.project_title()));
    }

    /// Cmd (Ctrl) + N, O, S, Shift+S and E.
    pub(super) fn file_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};

        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(modifiers, key)));

        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::S) {
            self.save_as(ctx);
        } else if pressed(Modifiers::COMMAND, Key::S) {
            self.save(ctx);
        }

        if pressed(Modifiers::COMMAND, Key::N) {
            self.file_action(Pending::New, ctx);
        }

        if pressed(Modifiers::COMMAND, Key::O) {
            self.file_action(Pending::Open, ctx);
        }

        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) {
            self.redo();
        } else if pressed(Modifiers::COMMAND, Key::Z) {
            self.undo();
        }

        if pressed(Modifiers::COMMAND, Key::E) {
            self.open_export();
        }

        // Closing the window: ask first if there's unsaved work.
        if ctx.input(|i| i.viewport().close_requested()) && !self.files.quitting && self.has_unsaved_changes() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.files.pending = Some(Pending::Quit);
        }
    }

    /// The "save changes?" question, while something waits on it.
    pub(super) fn unsaved_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.files.pending else {
            return;
        };

        let name = self.project_title();
        let mut answer = None;

        egui::Modal::new(egui::Id::unique("unsaved-changes")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(egui::RichText::new(format!("Save the changes to “{name}”?")).font(sans_semibold(16.0)).color(text()));
            ui.add_space(6.0);
            ui.label(egui::RichText::new("They'll be lost if you don't.").font(sans(13.0)).color(text_dim()));
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    answer = Some(true);
                }

                if ui.button("Don't save").clicked() {
                    answer = Some(false);
                }

                if ui.button("Cancel").clicked() {
                    self.files.pending = None;
                }
            });
        });

        match answer {
            Some(true) => {
                self.files.pending = None;

                if self.save(ctx) {
                    self.run_pending(pending, ctx);
                }
            }
            Some(false) => {
                self.files.pending = None;
                self.run_pending(pending, ctx);
            }
            None => {}
        }
    }

    /// Opens the export window; with a selection on the playlist, set to export just it.
    pub(super) fn open_export(&mut self) {
        if !self.export.open && self.playlist.selection.is_some() {
            self.export.range = Range::Selection;
        }

        self.export.open = true;
    }

    /// The export window: what to export and how, then a progress bar while it renders.
    pub(super) fn export_window(&mut self, ctx: &egui::Context) {
        // A finished export.
        if let Some((_, rx)) = &self.export.running
            && let Ok(result) = rx.try_recv()
        {
            self.export.running = None;
            self.export.last = Some(result);
        }

        if !self.export.open {
            return;
        }

        let mut open = true;
        let mut start = false;
        let mut cancel = false;

        egui::Window::new(egui::RichText::new(theme::caption("Export")).font(mono_bold(11.0)).color(text_dim()))
            .id(egui::Id::unique("export-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.content_rect().center() - vec2(200.0, 160.0))
            .frame(
                egui::Frame::new()
                    .fill(background())
                    .stroke(egui::Stroke::new(1.0, line_bright()))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(egui::RichText::new(format!("Export “{}”", self.project_title())).font(sans_semibold(17.0)).color(text()));
                ui.add_space(14.0);

                ui.label(egui::RichText::new(theme::caption("What")).font(mono(10.5)).color(text_dim()));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.export.range, Range::Song, "The song");

                    if let Some((a, b)) = self.playlist.selection {
                        let bar = |s: u64| s as f64 / STEPS_PER_BAR as f64 + 1.0;
                        ui.radio_value(
                            &mut self.export.range,
                            Range::Selection,
                            format!("The selection (bar {:.4} to {:.4})", bar(a), bar(b)).replace(".0000", ""),
                        );
                    }

                    ui.add_enabled_ui(!self.export.stems, |ui| {
                        ui.radio_value(&mut self.export.range, Range::Pattern, format!("{} only", self.project.pattern().name));
                    });
                });

                if self.export.range == Range::Selection && self.playlist.selection.is_none() {
                    self.export.range = Range::Song;
                }

                ui.add_space(10.0);
                ui.label(egui::RichText::new(theme::caption("As")).font(mono(10.5)).color(text_dim()));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.export.stems, false, "One mix");
                    ui.radio_value(&mut self.export.stems, true, "Stems: a file for each playlist track");
                });

                if self.export.stems {
                    if self.export.range == Range::Pattern {
                        self.export.range = Range::Song;
                    }

                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.export.wet, true, "Wet (effects on, as you hear it)");
                        ui.radio_value(&mut self.export.wet, false, "Dry (all effects off)");
                    });
                    ui.label(
                        egui::RichText::new(
                            "Every stem lasts as long as the whole export, silence included, so they all line up from the start.",
                        )
                        .font(sans(12.5))
                        .color(text_faint()),
                    );
                }

                ui.add_space(10.0);

                ui.label(egui::RichText::new(theme::caption("Format")).font(mono(10.5)).color(text_dim()));
                egui::ComboBox::from_id_salt("export-format").width(200.0).selected_text(self.export.format.label()).show_ui(ui, |ui| {
                    for format in Format::ALL {
                        ui.selectable_value(&mut self.export.format, format, format.label());
                    }
                });
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(format!("{} Hz · effect tails ring out at the end", self.output.handle.shared.sample_rate))
                        .font(mono(10.5))
                        .color(text_faint()),
                );
                ui.add_space(16.0);

                if let Some((progress, _)) = &self.export.running {
                    ui.add(egui::ProgressBar::new(progress.fraction()).show_percentage());
                    ui.add_space(6.0);

                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }

                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                } else {
                    if ui.button(egui::RichText::new("  Export…  ").font(sans_semibold(14.0))).clicked() {
                        start = true;
                    }

                    match &self.export.last {
                        Some(Ok(report)) => {
                            ui.add_space(10.0);
                            let name = report.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let what =
                                if report.files > 1 { format!("Saved {} stems in {name}", report.files) } else { format!("Saved {name}") };
                            ui.label(egui::RichText::new(format!("{what} ({:.1} s)", report.seconds)).font(sans(13.0)).color(text()));

                            if report.peak_db > 0.0 {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "It peaks at +{:.1} dB and clips: turn the master down, or add a limiter.",
                                        report.peak_db
                                    ))
                                    .font(sans(12.5))
                                    .color(warning()),
                                );
                            }

                            if ui.small_button("Show in Finder").clicked() {
                                reveal(&report.path);
                            }
                        }
                        Some(Err(e)) if e != "cancelled" => {
                            ui.add_space(10.0);
                            ui.label(egui::RichText::new(format!("Couldn't export: {e}")).font(sans(13.0)).color(warning()));
                        }
                        _ => {}
                    }
                }
            });

        if !open {
            self.export.open = false;
        }

        if cancel && let Some((progress, _)) = &self.export.running {
            progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }

        if start {
            self.start_export();
        }
    }

    fn start_export(&mut self) {
        // Stems still loading would export as silence.
        if !self.project.stems_to_load().is_empty() {
            self.export.last = Some(Err("some stems are still loading; try again in a moment".into()));
            return;
        }

        let format = self.export.format;
        let name = self.project_title();
        let start_folder =
            self.files.path.as_ref().and_then(|p| p.parent()).or(self.settings.last_folder.as_deref()).map(Path::to_path_buf);

        let rate = self.output.handle.shared.sample_rate;
        let step_frames = rate as f64 * 60.0 / self.tempo / STEPS_PER_BEAT as f64;
        let (mode, start_step, range, steps) = match (self.export.range, self.playlist.selection) {
            (Range::Pattern, _) => (PlayMode::Pattern(self.project.current_pattern), 0, None, self.project.pattern().length as u64),
            (Range::Selection, Some((a, b))) => (PlayMode::Song, a, Some((a, b)), b - a),
            _ => (PlayMode::Song, 0, None, self.project.end()),
        };
        let length_frames = (steps as f64 * step_frames).ceil() as u64;
        let tempo = self.tempo;
        let dry = self.export.stems && !self.export.wet;
        let job = |project: &mut Project, song: Option<gill_engine::Song>, path: PathBuf| {
            let mut commands = project_commands(project, rate as f64, false);

            if let Some(song) = song {
                commands.push(Command::SetSong(Arc::new(song)));
            }

            if dry {
                commands.extend((0..gill_engine::MIXER_TRACKS).map(|track| Command::SetTrackEffectsOn { track, on: false }));
            }

            Job { commands, mode, start_step, range, exact_frames: None, tempo, sample_rate: rate, length_frames, format, path }
        };

        let progress = Arc::new(Progress::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = progress.clone();

        if self.export.stems {
            let mut dialog = rfd::FileDialog::new().set_title("Choose where the stems folder goes");

            if let Some(folder) = &start_folder {
                dialog = dialog.set_directory(folder);
            }

            let Some(parent) = dialog.pick_folder() else {
                return;
            };

            let folder = parent.join(format!("{name} Stems"));

            if let Err(e) = std::fs::create_dir_all(&folder) {
                self.export.last = Some(Err(format!("can't make the folder: {e}")));
                return;
            }

            // A stem for each playlist track with something on it (and not muted).
            let tracks: Vec<usize> = (0..self.project.tracks.len())
                .filter(|&t| !self.project.tracks[t].muted && self.project.clips.iter().any(|c| c.track == t))
                .collect();

            if tracks.is_empty() {
                self.export.last = Some(Err("there's nothing on the playlist to export".into()));
                return;
            }

            let mix = job(&mut self.project, None, PathBuf::new());
            let stems: Vec<Job> = tracks
                .iter()
                .enumerate()
                .map(|(k, &track)| {
                    let mut song = self.project.song();
                    song.muted_tracks = (0..self.project.tracks.len()).map(|t| t != track).collect();
                    let file = format!("{:02} {}.{}", k + 1, safe_file_name(&self.project.tracks[track].name), format.extension());
                    job(&mut self.project, Some(song), folder.join(file))
                })
                .collect();

            std::thread::spawn(move || {
                let _ = tx.send(render::export_stems(mix, stems, folder, shared));
            });
        } else {
            let mut dialog = rfd::FileDialog::new()
                .add_filter(format.extension().to_uppercase(), &[format.extension()])
                .set_title("Export")
                .set_file_name(format!("{name}.{}", format.extension()));

            if let Some(folder) = &start_folder {
                dialog = dialog.set_directory(folder);
            }

            let Some(mut path) = dialog.save_file() else {
                return;
            };

            if path.extension().is_none() {
                path.set_extension(format.extension());
            }

            let job = job(&mut self.project, None, path);

            std::thread::spawn(move || {
                let _ = tx.send(render::export(job, shared));
            });
        }

        self.export.last = None;
        self.export.running = Some((progress, rx));
    }
}

/// A track name that's safe as a file name.
fn safe_file_name(name: &str) -> String {
    name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c }).collect()
}

/// Shows a file in Finder (or the file manager).
fn reveal(path: &Path) {
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg("-R").arg(path).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn()
    };

    let _ = result;
}
