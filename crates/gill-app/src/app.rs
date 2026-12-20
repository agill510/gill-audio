//! The main window: the transport bar on top, then the playlist or the channel rack.

mod browser;
mod clip_window;
mod effects;
mod files;
mod history;
mod mixer;
mod playlist;
mod plugins;
mod presets;
mod rack;
mod recording;
mod settings_window;
mod stems;
mod updates;
mod visualizer;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use gill_engine::engine::{MAX_CHANNELS, MAX_TEMPO, MIN_TEMPO, PlayMode, STEPS_PER_BAR, STEPS_PER_BEAT};
use gill_engine::gill_dsp::convolver::PreparedIr;
use gill_engine::{Command, MASTER, SampleData};

use crate::audio::Output;
use crate::project::{ChannelUi, ClipKind, ClipUi, DEFAULT_GAIN, Project};
use crate::settings::Settings;
use crate::theme::{self, *};
use crate::widgets::{caption, chip};

const AUDIO_EXTENSIONS: &[&str] = &["wav", "aif", "aiff", "flac", "mp3", "ogg", "m4a", "caf"];

/// The app's windows (modules), which open, minimise and close on their own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    Playlist = 0,
    Rack = 1,
    Mixer = 2,
}

impl View {
    const ALL: [View; 3] = [View::Playlist, View::Rack, View::Mixer];

    fn title(self) -> &'static str {
        match self {
            View::Playlist => "Playlist",
            View::Rack => "Channel rack",
            View::Mixer => "Mixer",
        }
    }

    fn key(self) -> &'static str {
        match self {
            View::Playlist => "F5",
            View::Rack => "F6",
            View::Mixer => "F9",
        }
    }
}

/// Which windows are open, and one to bring to the front.
struct Windows {
    open: [bool; 3],
    front: Option<View>,
    /// Bumped by View > Arrange windows: new ids, so every window starts again where it opens first.
    generation: u64,
    /// Filling the desk (double-click the title bar; again to go back).
    maximized: [bool; 3],
    /// Where each window's title bar was last drawn, to catch double-clicks on it.
    title_bars: [Rect; 3],
}

impl Windows {
    /// The window as it floats (its place and size are kept while it's maximised).
    fn normal_id(&self, view: View) -> egui::Id {
        egui::Id::unique(("module-window", view as usize, self.generation))
    }

    fn layer(&self, view: View) -> egui::LayerId {
        let id = self.normal_id(view);
        egui::LayerId::new(egui::Order::Middle, if self.maximized[view as usize] { id.with("maximized") } else { id })
    }
}

/// Where a file being loaded is going.
#[derive(Clone, Copy)]
enum Destination {
    /// A new channel, or in place of this channel's sample.
    Channel(Option<usize>),
    /// An audio clip on the playlist.
    Clip { track: usize, start: u64 },
}

enum Loaded {
    Sample {
        destination: Destination,
        sample: SampleData,
    },
    /// An audio clip's audio made again with new settings.
    ClipProcessed {
        clip: usize,
        original: Arc<SampleData>,
        settings: crate::project::ClipSettings,
        sample: Arc<SampleData>,
    },
    /// A project file, with its samples loaded.
    Project {
        path: Option<PathBuf>,
        file: Box<crate::project_file::ProjectFile>,
        loaded: Box<crate::project_file::Loaded>,
        /// The project being worked on, loaded again at a new sample rate.
        reopened: bool,
    },
    /// A file from the browser, to hear.
    Preview {
        path: PathBuf,
        sample: Arc<SampleData>,
    },
    /// An impulse response for the convolver in this mixer slot.
    Ir {
        track: usize,
        slot: usize,
        ir: Arc<PreparedIr>,
        path: Option<PathBuf>,
    },
    /// A stem version loaded to be played (and its waveform).
    Stem {
        path: PathBuf,
        result: Result<(Arc<SampleData>, Arc<Vec<f32>>), String>,
    },
    Failed {
        file: String,
        error: String,
    },
}

pub struct GillApp {
    output: Output,
    project: Project,
    tempo: f64,
    metronome: bool,
    playing: bool,
    mode: PlayMode,
    /// The window used last (for the status bar's hints).
    view: View,
    windows: Windows,
    /// Where song playback starts (the marker on the playlist's ruler), in steps.
    position: u64,
    loaded_tx: Sender<Loaded>,
    loaded_rx: Receiver<Loaded>,
    loading: usize,
    message: Option<(String, Instant)>,
    /// When the audio output stopped: when to try opening it again.
    reconnect: Option<Instant>,
    cpu: f32,
    /// While the mouse is held on the step grid: whether steps it passes over are switched on or off.
    painting: Option<bool>,
    playlist: playlist::PlaylistState,
    /// The project changed: send the engine the new song at the end of the frame.
    song_dirty: bool,
    /// Waveform outlines of the samples on the playlist, by sample (its address, checked against the
    /// sample itself: a freed sample's address can be reused by another).
    overviews: HashMap<usize, (std::sync::Weak<SampleData>, Arc<Vec<f32>>)>,
    /// Effect windows open, by mixer track and slot (the last drawn on top).
    open_effects: Vec<(usize, usize)>,
    /// An effect window to bring to the front.
    focus_effect: Option<(usize, usize)>,
    /// The mixer track whose effects, pan, mute and solo the mixer's panel shows.
    selected_track: usize,
    /// An effect being dragged to another slot: its track and slot.
    fx_drag: Option<(usize, usize)>,
    /// A mixer track's effects being saved as a preset: the track, and the name so far.
    preset_naming: Option<(usize, String)>,
    plugin_picker: plugins::PluginPicker,
    clip_window: Option<clip_window::ClipWindow>,
    visualizer: visualizer::Visualizer,
    /// The latencies and routing the engine's delay compensation was last planned for.
    compensation_sent: Option<([usize; gill_engine::MIXER_TRACKS], gill_engine::Routing)>,
    history: history::History,
    /// Every sample and impulse response the project has used, by file, for going back in the History.
    sample_cache: HashMap<PathBuf, Arc<SampleData>>,
    ir_cache: HashMap<PathBuf, Arc<PreparedIr>>,
    /// Edited audio clips' audio, kept so going back in the History needn't make it again.
    clip_cache: Vec<crate::project_file::ProcessedClip>,
    settings: Settings,
    /// The settings as last saved: when they differ, they're saved again.
    saved_settings: String,
    browser: browser::BrowserState,
    files: files::Files,
    export: files::ExportState,
    /// A new window title to set.
    title: Option<String>,
    recording: Option<recording::Recording>,
    settings_window: settings_window::SettingsWindow,
    updater: crate::update::Updater,
    stem_import: stems::StemImport,
    /// Stem files being loaded (or that failed to), so they're asked for once.
    stem_loads: std::collections::HashSet<PathBuf>,
    ctx: egui::Context,
}

impl GillApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let settings = Settings::load();

        if let Some(index) = theme::SKINS.iter().position(|s| s.name == settings.skin) {
            theme::set_skin(&cc.egui_ctx, index);
        }

        let (loaded_tx, loaded_rx) = channel();
        let mut app = Self {
            output: Output::open(settings.output_device.as_deref(), settings.buffer_size),
            project: Project::new(),
            tempo: 140.0,
            metronome: false,
            playing: false,
            mode: PlayMode::Pattern(0),
            view: View::Rack,
            windows: Windows {
                open: settings.windows_open,
                front: None,
                generation: 0,
                maximized: [false; 3],
                title_bars: [Rect::NOTHING; 3],
            },
            position: 0,
            loaded_tx,
            loaded_rx,
            loading: 0,
            message: None,
            reconnect: None,
            cpu: 0.0,
            painting: None,
            playlist: playlist::PlaylistState::default(),
            song_dirty: true,
            overviews: HashMap::new(),
            open_effects: Vec::new(),
            focus_effect: None,
            selected_track: MASTER,
            fx_drag: None,
            preset_naming: None,
            plugin_picker: plugins::PluginPicker::default(),
            clip_window: None,
            visualizer: visualizer::Visualizer::default(),
            compensation_sent: None,
            history: history::History::new("New project", String::new()),
            sample_cache: HashMap::new(),
            ir_cache: HashMap::new(),
            clip_cache: Vec::new(),
            saved_settings: serde_json::to_string(&settings).unwrap_or_default(),
            browser: browser::BrowserState::default(),
            files: files::Files::new(&Project::new(), 140.0),
            export: files::ExportState::default(),
            title: None,
            recording: None,
            settings_window: settings_window::SettingsWindow::default(),
            updater: crate::update::Updater::new(),
            stem_import: stems::StemImport::default(),
            stem_loads: std::collections::HashSet::new(),
            ctx: cc.egui_ctx.clone(),
            settings,
        };

        app.send(Command::SetTempo(app.tempo));

        if let Some(problem) = app.output.problem.clone() {
            app.say(format!("No sound: {problem}"));
        }

        // Files given when starting: a project opens; audio files (`gill-audio kick.wav snare.wav`)
        // become channels.
        let (projects, files): (Vec<PathBuf>, Vec<PathBuf>) = std::env::args_os()
            .skip(1)
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .partition(|p| p.extension().is_some_and(|e| e == crate::project_file::EXTENSION));

        // A folder given: stems to import (`gill-audio ~/Desktop/_STEMS`).
        if let Some(folder) = std::env::args_os().skip(1).map(PathBuf::from).find(|p| p.is_dir()) {
            app.scan_stems(folder, &cc.egui_ctx);
        }

        if let Some(project) = projects.into_iter().next() {
            app.open_project(project, &cc.egui_ctx);
        } else if !files.is_empty() {
            app.load_files(files, Destination::Channel(None), &cc.egui_ctx);
        }

        app.playlist.track_height = app.settings.track_height.clamp(*playlist::TRACK_HEIGHTS.start(), *playlist::TRACK_HEIGHTS.end());
        app.start_history("New project");

        // Looks for a newer build at launch (quietly: offline is no news).
        if crate::update::Updater::supported().is_some() {
            app.updater.check(&cc.egui_ctx, true);
        }

        app
    }

    fn send(&mut self, command: Command) {
        if !self.output.handle.send(command) {
            self.say("The audio engine isn't responding.".into());
        }
    }

    fn say(&mut self, text: String) {
        self.message = Some((text, Instant::now()));
    }

    fn toggle_play(&mut self) {
        if self.recording.is_some() {
            self.stop_recording();
            return;
        }

        self.playing = !self.playing;
        self.send(if self.playing { Command::Play } else { Command::Stop });
    }

    fn set_mode(&mut self, mode: PlayMode) {
        if mode != self.mode {
            self.mode = mode;
            self.send(Command::SetMode(mode));
        }
    }

    /// Shows a pattern in the rack (and plays it, in pattern mode).
    fn select_pattern(&mut self, index: usize) {
        self.project.current_pattern = index.min(self.project.patterns.len() - 1);

        if let PlayMode::Pattern(_) = self.mode {
            self.set_mode(PlayMode::Pattern(self.project.current_pattern));
        }

        self.playlist.brush = Some(ClipKind::Pattern(self.project.current_pattern));
    }

    fn set_position(&mut self, step: u64) {
        self.position = step;
        self.send(Command::SetPosition(step));
    }

    fn sample_rate(&self) -> f64 {
        self.output.handle.shared.sample_rate as f64
    }

    /// Decodes files on a background thread; the results arrive through `loaded_rx`.
    fn load_files(&mut self, files: Vec<PathBuf>, destination: Destination, ctx: &egui::Context) {
        let files: Vec<PathBuf> = match destination {
            Destination::Channel(Some(_)) => files.into_iter().take(1).collect(),
            Destination::Channel(None) => {
                files.into_iter().take(MAX_CHANNELS.saturating_sub(self.project.channels.len() + self.loading)).collect()
            }
            Destination::Clip { .. } => files,
        };

        if files.is_empty() {
            if let Destination::Channel(None) = destination {
                self.say(format!("The rack is full ({MAX_CHANNELS} channels)."));
            }
            return;
        }

        self.loading += files.len();
        let rate = self.output.handle.shared.sample_rate;
        let tx = self.loaded_tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            for (k, path) in files.into_iter().enumerate() {
                let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                // Several files dropped on the playlist go on the tracks below one another.
                let destination = match destination {
                    Destination::Clip { track, start } => Destination::Clip { track: track + k, start },
                    other => other,
                };
                let loaded =
                    browser::download_if_in_icloud(&path).and_then(|_| gill_engine::load_sample(&path, rate).map_err(|e| e.to_string()));
                let result = match loaded {
                    Ok(sample) => Loaded::Sample { destination, sample },
                    Err(error) => Loaded::Failed { file, error },
                };

                if tx.send(result).is_err() {
                    return;
                }

                ctx.request_repaint();
            }
        });
    }

    fn pick_files(&mut self, replace: Option<usize>, ctx: &egui::Context) {
        let dialog = rfd::FileDialog::new().add_filter("Audio", AUDIO_EXTENSIONS).set_title("Add samples");
        let files = if replace.is_some() { dialog.pick_file().map(|f| vec![f]) } else { dialog.pick_files() };

        if let Some(files) = files {
            self.load_files(files, Destination::Channel(replace), ctx);
        }
    }

    fn receive_loaded(&mut self) {
        while let Ok(loaded) = self.loaded_rx.try_recv() {
            self.loading = self.loading.saturating_sub(1);

            match loaded {
                Loaded::Sample { destination, sample } => {
                    let sample = Arc::new(sample);

                    match destination {
                        Destination::Channel(Some(index)) if index < self.project.channels.len() => {
                            self.project.channels[index].name = sample.name.clone();
                            self.project.channels[index].sample = sample.clone();
                            self.send(Command::SetSample { channel: index, sample: Some(sample) });
                        }
                        Destination::Channel(_) if self.project.channels.len() < MAX_CHANNELS => {
                            let index = self.project.channels.len();
                            // Each new channel gets an insert of its own, named after it, while there are free ones.
                            let route = self.project.free_insert().unwrap_or(MASTER);

                            if route != MASTER {
                                self.project.mixer[route].name = sample.name.clone();
                            }

                            self.project.add_channel(ChannelUi {
                                name: sample.name.clone(),
                                sample: sample.clone(),
                                gain: DEFAULT_GAIN,
                                pan: 0.0,
                                muted: false,
                                route,
                                level: 0.0,
                            });
                            self.send(Command::SetChannelRoute { channel: index, track: route });
                            self.send(Command::SetSample { channel: index, sample: Some(sample) });
                            self.send(Command::SetChannelGain { channel: index, gain: DEFAULT_GAIN });
                            self.send(Command::SetChannelPan { channel: index, pan: 0.0 });
                            self.send(Command::SetChannelMute { channel: index, muted: false });
                            self.song_dirty = true;
                        }
                        Destination::Clip { track, start } => {
                            while track >= self.project.tracks.len() && self.project.add_track() {}
                            let kind = ClipKind::Audio(sample);
                            let length = self.project.natural_length(&kind, self.tempo, self.sample_rate());
                            let track = track.min(self.project.tracks.len() - 1);
                            self.playlist.brush = Some(kind.clone());
                            self.project.clips.push(ClipUi { track, start, length, offset: 0, kind, edit: None });
                            self.song_dirty = true;
                        }
                        Destination::Channel(_) => {}
                    }
                }
                Loaded::Ir { track, slot, ir, path } => self.receive_ir(track, slot, ir, path),
                Loaded::Project { path, file, loaded, reopened } => self.receive_project(path, *file, *loaded, reopened),
                Loaded::Preview { path, sample } => self.receive_preview(path, sample),
                Loaded::ClipProcessed { clip, original, settings, sample } => {
                    // (Not counted in `loading`: undo it.)
                    self.loading += 1;
                    self.receive_clip(clip, original, settings, sample);
                }
                Loaded::Stem { path, result } => self.receive_stem(path, result),
                Loaded::Failed { file, error } => self.say(format!("Couldn't load {file}: {error}")),
            }
        }
    }

    /// The outline of a sample's waveform (peaks, 0..1), worked out once per sample.
    fn overview(&mut self, sample: &Arc<SampleData>) -> Arc<Vec<f32>> {
        if let Some(known) = self.overview_of(sample) {
            return known;
        }

        let outline = Arc::new(make_overview(sample));
        self.insert_overview(sample, outline.clone());
        outline
    }

    /// Keeps a sample's outline (one made on a background thread, say).
    fn insert_overview(&mut self, sample: &Arc<SampleData>, outline: Arc<Vec<f32>>) {
        // Outlines of samples no longer held anywhere go.
        self.overviews.retain(|_, (weak, _)| weak.strong_count() > 0);
        self.overviews.insert(Arc::as_ptr(sample) as usize, (Arc::downgrade(sample), outline));
    }

    /// The outline already worked out for this very sample, if any.
    fn overview_of(&self, sample: &Arc<SampleData>) -> Option<Arc<Vec<f32>>> {
        let (weak, outline) = self.overviews.get(&(Arc::as_ptr(sample) as usize))?;
        weak.upgrade().is_some_and(|s| Arc::ptr_eq(&s, sample)).then(|| outline.clone())
    }
}

/// The outline of a sample's waveform: 2048 peaks, 0..1.
fn make_overview(sample: &SampleData) -> Vec<f32> {
    const POINTS: usize = 2048;
    let frames = sample.frames().max(1);

    if sample.frames() == 0 {
        return vec![0.0; POINTS];
    }

    (0..POINTS)
        .map(|k| {
            let (start, end) = (k * frames / POINTS, ((k + 1) * frames / POINTS).max(k * frames / POINTS + 1).min(frames));
            (start..end).map(|i| sample.left[i].abs().max(sample.right[i].abs())).fold(0.0f32, f32::max).min(1.0)
        })
        .collect()
}

/// How often to try opening the audio output again after it stopped (a device unplugged).
const RECONNECT_EVERY: Duration = Duration::from_secs(2);

/// Whether an output is really playing: opened without a problem and not failed since.
fn output_works(output: &Output) -> bool {
    output.problem.is_none() && !output.has_failed()
}

impl eframe::App for GillApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.output.handle.collect_garbage();
        self.collect_effect_garbage();
        self.receive_loaded();

        if self.output.has_failed() && self.reconnect.is_none() {
            self.output.problem = Some("the audio output stopped".into());
            self.reconnect = Some(Instant::now() + RECONNECT_EVERY);
            self.say("The audio output stopped. Reconnecting…".into());
        }

        if let Some(at) = self.reconnect {
            let now = Instant::now();

            if now >= at {
                self.reopen_output(&ctx, true);

                if output_works(&self.output) {
                    self.reconnect = None;
                    self.say(format!("Audio output back: {}", self.output.description));
                } else {
                    self.reconnect = Some(now + RECONNECT_EVERY);
                }
            }

            ctx.request_repaint_after(at.saturating_duration_since(now).max(Duration::from_millis(100)));
        }

        // Keyboard, as in FL Studio: Space plays and stops, L switches pattern/song, F5 the
        // playlist, F6 the channel rack. Taken before any control sees them (unless typing).
        if !ctx.egui_wants_keyboard_input() {
            let key = |key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));

            if key(egui::Key::Space) {
                self.toggle_play();
            }

            if key(egui::Key::L) {
                let mode = if self.mode == PlayMode::Song { PlayMode::Pattern(self.project.current_pattern) } else { PlayMode::Song };
                self.set_mode(mode);
            }

            if key(egui::Key::F5) {
                self.toggle_window(View::Playlist);
            }

            if key(egui::Key::F6) {
                self.toggle_window(View::Rack);
            }

            if key(egui::Key::F9) {
                self.toggle_window(View::Mixer);
            }

            if key(egui::Key::F8) {
                self.settings.browser_open = !self.settings.browser_open;
            }

            // Delete (or Backspace) removes the clip selected on the playlist.
            if self.windows.open[View::Playlist as usize]
                && self.playlist.selected_clip.is_some()
                && (key(egui::Key::Delete) || key(egui::Key::Backspace))
            {
                self.delete_selected_clip();
            }

            // Escape closes the effect window opened last.
            if !self.open_effects.is_empty() && key(egui::Key::Escape) {
                self.open_effects.pop();
            }
        }

        // Files dropped on the playlist become audio clips there; anywhere else, new channels.
        let (dropped, drop_point) = ctx.input(|i| {
            (
                i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>(),
                i.pointer.hover_pos(),
            )
        });

        // A folder dropped anywhere: stems to import.
        let (folders, dropped): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| p.is_dir());

        if let Some(folder) = folders.into_iter().next() {
            self.scan_stems(folder, &ctx);
        }

        if !dropped.is_empty() {
            // Onto the playlist only where it's the window on top.
            let on_playlist = drop_point
                .filter(|&p| self.windows.open[View::Playlist as usize] && ctx.layer_id_at(p) == Some(self.windows.layer(View::Playlist)));
            let destination = match on_playlist.and_then(|p| self.playlist.cell_at(p)) {
                Some((track, step)) => Destination::Clip { track, start: self.playlist.snap_down(step) },
                None => Destination::Channel(None),
            };
            self.load_files(dropped, destination, &ctx);
        }

        self.update_visualizer();
        self.keep_compensation();
        let load = self.output.handle.shared.take_load();
        self.cpu = load.max(self.cpu * 0.93);

        for (i, channel) in self.project.channels.iter_mut().enumerate() {
            let peak = self.output.handle.shared.take_channel_peak(i);
            channel.level = peak.min(1.0).max(channel.level * 0.85);
        }

        for (i, track) in self.project.mixer.iter_mut().enumerate() {
            let peak = self.output.handle.shared.take_track_peak(i);

            for (level, peak) in track.level.iter_mut().zip(peak) {
                *level = peak.min(2.0).max(*level * 0.88);
            }
        }

        egui::Panel::top("menu")
            .exact_size(28.0)
            .frame(egui::Frame::new().fill(panel()).inner_margin(egui::Margin::symmetric(12, 0)))
            .show(ui, |ui| self.menu_bar(ui));

        egui::Panel::top("transport")
            .exact_size(64.0)
            .frame(egui::Frame::new().fill(background()).inner_margin(egui::Margin::symmetric(20, 0)))
            .show(ui, |ui| self.transport_bar(ui));

        egui::Panel::bottom("status")
            .exact_size(28.0)
            .frame(egui::Frame::new().fill(background()).inner_margin(egui::Margin::symmetric(20, 0)))
            .show(ui, |ui| self.status_bar(ui));

        if self.settings.browser_open {
            egui::Panel::left("browser")
                .resizable(true)
                .default_size(250.0)
                .size_range(180.0..=520.0)
                .frame(egui::Frame::new().fill(panel()).inner_margin(egui::Margin::symmetric(12, 12)))
                .show(ui, |ui| self.browser_panel(ui));
        }

        // The desk the windows sit on.
        let desk = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(well()))
            .show(ui, |ui| {
                let rect = ui.max_rect();

                if !self.windows.open.iter().any(|&o| o) {
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "Open a window from View, or press F5, F6 or F9",
                        sans(14.0),
                        text_faint(),
                    );
                }

                rect
            })
            .inner;

        self.module_windows(&ctx, desk);
        self.browser_drag(&ctx);
        self.export_window(&ctx);
        self.stem_import_window(&ctx);
        self.keep_stems_loaded(&ctx);
        self.settings_window(&ctx);
        self.keep_updater();
        self.keep_recording();
        self.unsaved_dialog(&ctx);
        self.preset_name_dialog(&ctx);
        self.delete_takes_dialog(&ctx);
        self.clip_window(&ctx);
        self.visualizer_window(&ctx);
        self.playback_bar(&ctx);
        self.plugin_picker_window(&ctx);
        self.file_shortcuts(&ctx);

        if let Some(title) = self.title.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
        self.track_history(&ctx);
        self.keep_settings();
        self.effect_windows(&ctx);

        if self.song_dirty {
            self.song_dirty = false;
            let song = Arc::new(self.project.song());
            self.send(Command::SetSong(song));
        }

        // Full frame rate only while something moves (the playhead, the lights, loading, a drag);
        // otherwise once a second, enough for the CPU meter and messages, so an idle window costs
        // next to nothing. (Mouse and keyboard input still redraw at once.)
        let lights_on = self.project.channels.iter().any(|c| c.level > 0.01)
            || self.project.mixer.iter().any(|t| t.level[0].max(t.level[1]) > 0.001)
            || !self.open_effects.is_empty() && self.project.mixer.iter().any(|t| t.level[0] > 0.0);

        if self.playing || lights_on || self.loading > 0 || self.recording.is_some() {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Transport bar

impl GillApp {
    fn transport_bar(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        let painter = ui.painter().clone();
        painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, line()));

        ui.horizontal_centered(|ui| {
            // Wordmark.
            let galley = {
                let mut job = egui::text::LayoutJob::default();
                let format =
                    |color| egui::TextFormat { font_id: sans_semibold(17.0), color, extra_letter_spacing: 2.0, ..Default::default() };
                job.append("GILL", 0.0, format(accent()));
                job.append(" AUDIO", 0.0, format(text()));
                ui.fonts_mut(|f| f.layout_job(job))
            };
            let (wordmark, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            painter.galley(wordmark.min, galley, text());
            ui.add_space(18.0);

            // Pattern or song.
            let song = self.mode == PlayMode::Song;

            if chip(ui, "PAT", !song).on_hover_text("Play the pattern on repeat (L)").clicked() {
                self.set_mode(PlayMode::Pattern(self.project.current_pattern));
            }

            if chip(ui, "SONG", song).on_hover_text("Play the playlist (L)").clicked() {
                self.set_mode(PlayMode::Song);
            }

            ui.add_space(8.0);

            // Play / stop.
            let (button, response) = ui.allocate_exact_size(vec2(44.0, 34.0), Sense::click());
            let hovered = response.hovered();
            let fill = if self.playing {
                accent_deep()
            } else if hovered {
                raised()
            } else {
                panel()
            };
            painter.rect_filled(button, CornerRadius::same(RADIUS), fill);
            painter.rect_stroke(
                button,
                CornerRadius::same(RADIUS),
                Stroke::new(1.0, if self.playing || hovered { accent() } else { line_bright() }),
                StrokeKind::Inside,
            );
            let c = button.center();

            if self.playing {
                painter.rect_filled(Rect::from_center_size(c, vec2(11.0, 11.0)), CornerRadius::same(2), accent_bright());
            } else {
                let triangle = vec![pos2(c.x - 5.0, c.y - 7.0), pos2(c.x + 7.0, c.y), pos2(c.x - 5.0, c.y + 7.0)];
                painter.add(egui::Shape::convex_polygon(triangle, text(), Stroke::NONE));
            }

            if response.on_hover_text(if self.playing { "Stop (Space)" } else { "Play (Space)" }).clicked() {
                self.toggle_play();
            }

            ui.add_space(4.0);
            self.record_button(ui);

            ui.add_space(10.0);

            // Tempo.
            caption(ui, "BPM");
            let mut tempo = self.tempo;
            let drag =
                ui.add_sized(vec2(72.0, 34.0), egui::DragValue::new(&mut tempo).range(MIN_TEMPO..=MAX_TEMPO).speed(0.25).fixed_decimals(1));

            if drag.double_clicked() {
                tempo = 140.0;
            }

            if (tempo - self.tempo).abs() > 1e-9 {
                // Stems stay where they are in time: a new tempo never cuts or stretches them.
                if self.project.has_stems() {
                    crate::project::keep_stems_in_time(&mut self.project.clips, self.tempo, tempo);
                    self.song_dirty = true;
                }

                self.tempo = tempo;
                self.send(Command::SetTempo(tempo));
            }

            drag.on_hover_text("Drag up or down, or double-click to type. Double-click resets to 140.");
            ui.add_space(8.0);

            if chip(ui, "CLICK", self.metronome).on_hover_text("Metronome").clicked() {
                self.metronome = !self.metronome;
                self.send(Command::SetMetronome(self.metronome));
            }

            ui.add_space(10.0);

            // The time: minutes, seconds and hundredths, from the song's start (or the pattern's).
            let steps = if self.playing {
                self.output.handle.shared.position()
            } else if song {
                self.position as f64
            } else {
                0.0
            };
            let position = clock_text(steps * 60.0 / self.tempo / STEPS_PER_BEAT as f64);
            let (pos_rect, pos_response) = ui.allocate_exact_size(vec2(96.0, 34.0), Sense::hover());
            let step = steps as usize;
            pos_response.on_hover_text(format!(
                "Bar {}, beat {}, step {}",
                step / STEPS_PER_BAR + 1,
                (step % STEPS_PER_BAR) / STEPS_PER_BEAT + 1,
                step % STEPS_PER_BEAT + 1
            ));
            painter.rect_filled(pos_rect, CornerRadius::same(RADIUS), panel());
            painter.text(
                pos_rect.center(),
                Align2::CENTER_CENTER,
                position,
                mono_bold(15.0),
                if self.playing { accent_bright() } else { text_dim() },
            );
            ui.add_space(10.0);

            // The pattern being edited.
            let mut selected = self.project.current_pattern;
            let mut add = false;
            egui::ComboBox::from_id_salt("pattern")
                .width(130.0)
                .selected_text(egui::RichText::new(&self.project.pattern().name).font(sans_medium(13.5)))
                .show_ui(ui, |ui| {
                    for (i, pattern) in self.project.patterns.iter().enumerate() {
                        ui.selectable_value(&mut selected, i, &pattern.name);
                    }

                    ui.separator();
                    add = ui.button("+ New pattern").clicked();
                })
                .response
                .on_hover_text("The pattern the channel rack shows, and the one painted on the playlist");

            if add {
                let index = self.project.add_pattern();
                self.song_dirty = true;
                self.select_pattern(index);
            } else if selected != self.project.current_pattern {
                self.select_pattern(selected);
            }

            ui.add_space(10.0);

            // Views.
            for (view, label) in [(View::Playlist, "PLAYLIST"), (View::Rack, "RACK"), (View::Mixer, "MIXER")] {
                let open = self.windows.open[view as usize];

                if chip(ui, label, open)
                    .on_hover_text(format!("Show or hide the {} ({})", view.title().to_lowercase(), view.key()))
                    .clicked()
                {
                    self.toggle_window(view);
                }
            }

            // Right side: load.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if chip(ui, "EXPORT", self.export.open).on_hover_text("Export the song as WAV or MP3").clicked() {
                    self.open_export();
                }

                ui.add_space(10.0);
                let (meter, _) = ui.allocate_exact_size(vec2(80.0, 34.0), Sense::hover());
                let bar = Rect::from_min_size(pos2(meter.left(), meter.center().y + 7.0), vec2(meter.width(), 3.0));
                painter.rect_filled(bar, CornerRadius::same(1), line());
                let used = self.cpu.clamp(0.0, 1.0);
                painter.rect_filled(
                    Rect::from_min_size(bar.min, vec2(bar.width() * used, bar.height())),
                    CornerRadius::same(1),
                    if used > 0.7 { warning() } else { accent() },
                );
                painter.text(
                    pos2(meter.left(), meter.center().y - 5.0),
                    Align2::LEFT_CENTER,
                    theme::caption("CPU"),
                    mono(10.5),
                    text_dim(),
                );
                painter.text(
                    pos2(meter.right(), meter.center().y - 5.0),
                    Align2::RIGHT_CENTER,
                    format!("{:.0}%", used * 100.0),
                    mono_bold(11.0),
                    text(),
                );

                // The master waveform takes the room between the windows' chips and the CPU meter.
                ui.add_space(14.0);
                let width = (ui.available_width() - 14.0).min(420.0);

                if width > 60.0 {
                    self.master_waveform(ui, width);
                }
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, line()));

        if let Some((_, since)) = &self.message
            && since.elapsed() > Duration::from_secs(6)
        {
            self.message = None;
        }

        let hint = match self.view {
            View::Rack => "Drop audio files to add channels · click a name to hear it · right-click for more",
            View::Playlist => {
                "Click to paint · drag to move · drag the end to resize · right-click to delete · drop audio files to add clips"
            }
            View::Mixer => "Pick a track · click its empty slots to add effects · the arrows choose where it plays · Esc closes an effect",
        };
        let text = if self.loading > 0 {
            format!("Loading {} sample{}…", self.loading, if self.loading == 1 { "" } else { "s" })
        } else if let Some((message, _)) = &self.message {
            message.clone()
        } else {
            hint.into()
        };

        let color = if self.message.is_some() && self.loading == 0 { warning() } else { text_faint() };
        ui.painter().text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, text, mono(10.5), color);
        let output_color = if self.output.problem.is_some() { warning() } else { text_faint() };
        ui.painter().text(
            pos2(rect.right(), rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{} channels · {} clips · {}", self.project.channels.len(), self.project.clips.len(), self.output.description),
            mono(10.5),
            output_color,
        );
    }
}

/// A time in seconds as minutes, seconds and hundredths: "1:05:42".
fn clock_text(seconds: f64) -> String {
    let hundredths = (seconds.max(0.0) * 100.0).floor() as u64;
    format!("{}:{:02}:{:02}", hundredths / 6000, hundredths / 100 % 60, hundredths % 100)
}

impl GillApp {
    /// Opens a window (bringing it to the front) or closes it.
    fn toggle_window(&mut self, view: View) {
        if self.windows.open[view as usize] {
            self.windows.open[view as usize] = false;
        } else {
            self.show_window(view);
        }
    }

    fn show_window(&mut self, view: View) {
        self.windows.open[view as usize] = true;
        self.windows.front = Some(view);
        self.view = view;
    }

    /// Where each window opens first, on the desk.
    fn default_rect(view: View, desk: Rect) -> Rect {
        let (w, h) = (desk.width(), desk.height());

        match view {
            View::Rack => Rect::from_min_size(desk.min + vec2(12.0, 12.0), vec2((w * 0.8).clamp(560.0, 920.0), (h * 0.42).max(240.0))),
            View::Playlist => Rect::from_min_max(desk.min + vec2(12.0, h * 0.42 + 24.0), desk.max - vec2(12.0, 12.0)),
            View::Mixer => Rect::from_min_max(desk.min + vec2(12.0, h * 0.06), desk.max - vec2(12.0, 12.0)),
        }
    }

    /// The playlist, channel rack and mixer, each in a window of its own on the desk: drag to
    /// move, drag an edge to resize, the arrow to minimise, the cross to close.
    fn module_windows(&mut self, ctx: &egui::Context, desk: Rect) {
        let pressed = ctx.input(|i| i.pointer.any_pressed());
        let pointer = ctx.input(|i| i.pointer.interact_pos());
        let double_click = ctx.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));

        for view in View::ALL {
            let index = view as usize;

            if !self.windows.open[index] {
                if view == View::Playlist {
                    self.playlist.forget_grid();
                }
                continue;
            }

            // A double-click on the title bar fills the desk with the window, or puts it back, as
            // in FL Studio (instead of egui's minimise: the arrow still does that).
            let on_title =
                pointer.is_some_and(|p| self.windows.title_bars[index].contains(p) && ctx.layer_id_at(p) == Some(self.windows.layer(view)));
            let toggled = double_click && on_title;

            if toggled {
                self.windows.maximized[index] = !self.windows.maximized[index];
                self.windows.front = Some(view);
            }

            let maximized = self.windows.maximized[index];
            let layer = self.windows.layer(view);
            let mut open = true;
            let mut window = egui::Window::new(egui::RichText::new(theme::caption(view.title())).font(mono_bold(11.0)).color(text_dim()))
                .id(layer.id)
                .open(&mut open)
                .collapsible(!maximized)
                .resizable(!maximized)
                .frame(
                    egui::Frame::new()
                        .fill(background())
                        .stroke(Stroke::new(1.0, line_bright()))
                        .corner_radius(CornerRadius::same(if maximized { 0 } else { 10 }))
                        .inner_margin(egui::Margin::symmetric(16, 12)),
                );

            window = if maximized {
                window.fixed_rect(desk)
            } else {
                window.default_rect(Self::default_rect(view, desk)).min_size(vec2(380.0, 160.0)).constrain_to(desk)
            };

            let shown = window.show(ctx, |ui| {
                let content_top = ui.min_rect().top();

                match view {
                    View::Playlist => self.playlist_view(ui),
                    View::Rack => self.channel_rack(ui),
                    View::Mixer => self.mixer_view(ui),
                }

                content_top
            });

            if let Some(shown) = shown {
                let rect = shown.response.rect;
                let bottom = shown.inner.map_or(rect.top() + 48.0, |top| top - 12.0);
                self.windows.title_bars[index] = Rect::from_min_max(rect.min, pos2(rect.right(), bottom.max(rect.top() + 20.0)));
            }

            // egui took that double-click as "minimise" on the floating window: undo it.
            if toggled {
                let normal = self.windows.normal_id(view);
                let mut collapsing = egui::collapsing_header::CollapsingState::load_with_default_open(ctx, normal.with("collapsing"), true);
                collapsing.set_open(true);
                collapsing.store(ctx);
            }

            if pressed && pointer.is_some_and(|p| ctx.layer_id_at(p) == Some(layer)) {
                self.view = view;
            }

            if self.windows.front == Some(view) {
                ctx.move_to_top(layer);
            }

            if !open {
                self.windows.open[index] = false;
            }
        }

        self.windows.front = None;
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                let command = if cfg!(target_os = "macos") { "\u{2318}" } else { "Ctrl+" };

                if ui.add(egui::Button::new("New project").shortcut_text(format!("{command}N"))).clicked() {
                    self.file_action(files::Pending::New, &ctx);
                }

                if ui.add(egui::Button::new("Open…").shortcut_text(format!("{command}O"))).clicked() {
                    self.file_action(files::Pending::Open, &ctx);
                }

                ui.separator();

                if ui.add(egui::Button::new("Save").shortcut_text(format!("{command}S"))).clicked() {
                    self.save(&ctx);
                }

                if ui.add(egui::Button::new("Save as…").shortcut_text(format!("{command}\u{21e7}S"))).clicked() {
                    self.save_as(&ctx);
                }

                ui.separator();

                if ui.add(egui::Button::new("Export…").shortcut_text(format!("{command}E"))).clicked() {
                    self.open_export();
                }

                if ui.button("Import stems…").on_hover_text("Stem folders exported from FL Studio (Wet and Dry)").clicked() {
                    self.choose_stems_folder(&ctx);
                }

                ui.separator();

                if ui.button("Quit").clicked() {
                    self.file_action(files::Pending::Quit, &ctx);
                }
            });

            ui.menu_button("Edit", |ui| {
                let command = if cfg!(target_os = "macos") { "\u{2318}" } else { "Ctrl+" };

                if ui.add(egui::Button::new("Undo").shortcut_text(format!("{command}Z"))).clicked() {
                    self.undo();
                }

                if ui.add(egui::Button::new("Redo").shortcut_text(format!("{command}\u{21e7}Z"))).clicked() {
                    self.redo();
                }

                ui.separator();
                ui.label(egui::RichText::new("Every edit is in the browser's History").font(sans(12.0)).color(text_faint()));
            });

            ui.menu_button("Settings", |ui| {
                if ui.button("Audio…").clicked() {
                    self.open_settings(settings_window::Tab::Audio);
                }

                if ui.button("Plugins…").clicked() {
                    self.open_settings(settings_window::Tab::Plugins);
                }

                if ui.button("Folders…").clicked() {
                    self.open_settings(settings_window::Tab::Folders);
                }

                if ui.button("History…").clicked() {
                    self.open_settings(settings_window::Tab::History);
                }

                ui.separator();

                if ui.button("Updates…").clicked() {
                    self.open_settings(settings_window::Tab::Updates);
                }
            });

            ui.menu_button("View", |ui| {
                for view in View::ALL {
                    let mut open = self.windows.open[view as usize];

                    if ui.checkbox(&mut open, format!("{}  ({})", view.title(), view.key())).clicked() {
                        self.toggle_window(view);
                    }
                }

                ui.checkbox(&mut self.settings.browser_open, "Sample browser  (F8)");
                ui.add_enabled(false, egui::Checkbox::new(&mut false, "Piano roll (coming)"));
                ui.separator();

                ui.menu_button("Skin", |ui| {
                    let current = theme::skin().name;

                    for (i, skin) in theme::SKINS.iter().enumerate() {
                        if ui.radio(current == skin.name, skin.name).clicked() {
                            theme::set_skin(&ctx, i);
                        }
                    }
                });

                if ui.button("Arrange windows").on_hover_text("Put the windows back where they start").clicked() {
                    self.windows.generation += 1;
                }
            });

            self.update_button(ui);
        });
    }
}

impl GillApp {
    /// Plans the engine's delay compensation again whenever an effect that looks ahead (Gill-Tune,
    /// the limiter...) comes, goes or is bypassed, or the routing changes.
    fn keep_compensation(&mut self) {
        let latencies = self.project.latencies(self.sample_rate());
        let current = self.compensation_sent.as_ref().is_some_and(|(l, r)| *l == latencies && *r == self.project.routing);

        if !current {
            let plan = gill_engine::Compensation::plan(&latencies, &self.project.routing);
            self.send(Command::SetCompensation(Box::new(plan)));
            self.compensation_sent = Some((latencies, self.project.routing.clone()));
        }
    }

    /// Saves the settings when anything in them changed (window states, skin, folders...).
    fn keep_settings(&mut self) {
        self.settings.windows_open = self.windows.open;
        self.settings.skin = theme::skin().name.to_owned();
        let now = serde_json::to_string(&self.settings).unwrap_or_default();

        if now != self.saved_settings {
            self.saved_settings = now;
            self.save_settings();
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save() {
            self.say(format!("Couldn't save the settings: {e}"));
        }
    }
}

#[cfg(test)]
mod clock_tests {
    use super::clock_text;

    #[test]
    fn clock_reads_minutes_seconds_hundredths() {
        assert_eq!(clock_text(0.0), "0:00:00");
        assert_eq!(clock_text(65.427), "1:05:42");
        assert_eq!(clock_text(600.5), "10:00:50");
    }
}
