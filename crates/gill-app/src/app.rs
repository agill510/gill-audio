//! The main window: the transport bar on top, then the playlist or the channel rack.

mod effects;
mod mixer;
mod playlist;
mod rack;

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
use crate::theme::{self, *};
use crate::widgets::{caption, chip};

const AUDIO_EXTENSIONS: &[&str] = &["wav", "aif", "aiff", "flac", "mp3", "ogg", "m4a", "caf"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Playlist,
    Rack,
    Mixer,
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
    /// An impulse response for the convolver in this mixer slot.
    Ir {
        track: usize,
        slot: usize,
        ir: Arc<PreparedIr>,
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
    view: View,
    /// Where song playback starts (the marker on the playlist's ruler), in steps.
    position: u64,
    loaded_tx: Sender<Loaded>,
    loaded_rx: Receiver<Loaded>,
    loading: usize,
    message: Option<(String, Instant)>,
    cpu: f32,
    /// While the mouse is held on the step grid: whether steps it passes over are switched on or off.
    painting: Option<bool>,
    playlist: playlist::PlaylistState,
    /// The project changed: send the engine the new song at the end of the frame.
    song_dirty: bool,
    /// Waveform outlines of the samples on the playlist, by sample.
    overviews: HashMap<usize, Arc<Vec<f32>>>,
    /// Effect windows open, by mixer track and slot (the last drawn on top).
    open_effects: Vec<(usize, usize)>,
    /// An effect window to bring to the front.
    focus_effect: Option<(usize, usize)>,
    /// The mixer track whose effects, pan, mute and solo the mixer's panel shows.
    selected_track: usize,
}

impl GillApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let (loaded_tx, loaded_rx) = channel();
        let mut app = Self {
            output: Output::open(),
            project: Project::new(),
            tempo: 140.0,
            metronome: false,
            playing: false,
            mode: PlayMode::Pattern(0),
            view: View::Rack,
            position: 0,
            loaded_tx,
            loaded_rx,
            loading: 0,
            message: None,
            cpu: 0.0,
            painting: None,
            playlist: playlist::PlaylistState::default(),
            song_dirty: true,
            overviews: HashMap::new(),
            open_effects: Vec::new(),
            focus_effect: None,
            selected_track: MASTER,
        };

        app.send(Command::SetTempo(app.tempo));

        if let Some(problem) = app.output.problem.clone() {
            app.say(format!("No sound: {problem}"));
        }

        // Audio files given when starting (e.g. `gill-audio kick.wav snare.wav`) open as channels.
        let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_file()).collect();

        if !files.is_empty() {
            app.load_files(files, Destination::Channel(None), &cc.egui_ctx);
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
                let result = match gill_engine::load_sample(&path, rate) {
                    Ok(sample) => Loaded::Sample { destination, sample },
                    Err(e) => Loaded::Failed { file, error: e.to_string() },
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
                            self.project.clips.push(ClipUi { track, start, length, offset: 0, kind });
                            self.song_dirty = true;
                        }
                        Destination::Channel(_) => {}
                    }
                }
                Loaded::Ir { track, slot, ir } => self.receive_ir(track, slot, ir),
                Loaded::Failed { file, error } => self.say(format!("Couldn't load {file}: {error}")),
            }
        }
    }

    /// The outline of a sample's waveform (peaks, 0..1), worked out once per sample.
    fn overview(&mut self, sample: &Arc<SampleData>) -> Arc<Vec<f32>> {
        let key = Arc::as_ptr(sample) as usize;

        self.overviews
            .entry(key)
            .or_insert_with(|| {
                const POINTS: usize = 2048;
                let frames = sample.frames().max(1);
                Arc::new(
                    (0..POINTS)
                        .map(|k| {
                            let (start, end) = (k * frames / POINTS, ((k + 1) * frames / POINTS).max(k * frames / POINTS + 1).min(frames));
                            (start..end).map(|i| sample.left[i].abs().max(sample.right[i].abs())).fold(0.0f32, f32::max).min(1.0)
                        })
                        .collect(),
                )
            })
            .clone()
    }
}

impl eframe::App for GillApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.output.handle.collect_garbage();
        self.collect_effect_garbage();
        self.receive_loaded();

        if self.output.has_failed() && self.output.problem.is_none() {
            self.output.problem = Some("the audio output stopped".into());
            self.say("The audio output stopped. Restart Gill Audio to reconnect.".into());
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
                self.view = View::Playlist;
            }

            if key(egui::Key::F6) {
                self.view = View::Rack;
            }

            if key(egui::Key::F9) {
                self.view = View::Mixer;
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

        if !dropped.is_empty() {
            let destination = match (self.view, drop_point.and_then(|p| self.playlist.cell_at(p))) {
                (View::Playlist, Some((track, step))) => Destination::Clip { track, start: self.playlist.snap_down(step) },
                _ => Destination::Channel(None),
            };
            self.load_files(dropped, destination, &ctx);
        }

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

        egui::Panel::top("transport")
            .exact_size(64.0)
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(egui::Margin::symmetric(20, 0)))
            .show(ui, |ui| self.transport_bar(ui));

        egui::Panel::bottom("status")
            .exact_size(28.0)
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(egui::Margin::symmetric(20, 0)))
            .show(ui, |ui| self.status_bar(ui));

        egui::CentralPanel::default().frame(egui::Frame::new().fill(BACKGROUND).inner_margin(egui::Margin::symmetric(20, 16))).show(
            ui,
            |ui| match self.view {
                View::Rack => self.channel_rack(ui),
                View::Playlist => self.playlist_view(ui),
                View::Mixer => self.mixer_view(ui),
            },
        );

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

        if self.playing || lights_on || self.loading > 0 {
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
        painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, LINE));

        ui.horizontal_centered(|ui| {
            // Wordmark.
            let galley = {
                let mut job = egui::text::LayoutJob::default();
                let format =
                    |color| egui::TextFormat { font_id: sans_semibold(17.0), color, extra_letter_spacing: 2.0, ..Default::default() };
                job.append("GILL", 0.0, format(ACCENT));
                job.append(" AUDIO", 0.0, format(TEXT));
                ui.fonts_mut(|f| f.layout_job(job))
            };
            let (wordmark, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            painter.galley(wordmark.min, galley, TEXT);
            ui.add_space(22.0);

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
                ACCENT_DEEP
            } else if hovered {
                RAISED
            } else {
                PANEL
            };
            painter.rect_filled(button, CornerRadius::same(RADIUS), fill);
            painter.rect_stroke(
                button,
                CornerRadius::same(RADIUS),
                Stroke::new(1.0, if self.playing || hovered { ACCENT } else { LINE_BRIGHT }),
                StrokeKind::Inside,
            );
            let c = button.center();

            if self.playing {
                painter.rect_filled(Rect::from_center_size(c, vec2(11.0, 11.0)), CornerRadius::same(2), ACCENT_BRIGHT);
            } else {
                let triangle = vec![pos2(c.x - 5.0, c.y - 7.0), pos2(c.x + 7.0, c.y), pos2(c.x - 5.0, c.y + 7.0)];
                painter.add(egui::Shape::convex_polygon(triangle, TEXT, Stroke::NONE));
            }

            if response.on_hover_text(if self.playing { "Stop (Space)" } else { "Play (Space)" }).clicked() {
                self.toggle_play();
            }

            ui.add_space(14.0);

            // Tempo.
            caption(ui, "BPM");
            let mut tempo = self.tempo;
            let drag =
                ui.add_sized(vec2(72.0, 34.0), egui::DragValue::new(&mut tempo).range(MIN_TEMPO..=MAX_TEMPO).speed(0.25).fixed_decimals(1));

            if drag.double_clicked() {
                tempo = 140.0;
            }

            if (tempo - self.tempo).abs() > 1e-9 {
                self.tempo = tempo;
                self.send(Command::SetTempo(tempo));
            }

            drag.on_hover_text("Drag up or down, or double-click to type. Double-click resets to 140.");
            ui.add_space(8.0);

            if chip(ui, "CLICK", self.metronome).on_hover_text("Metronome").clicked() {
                self.metronome = !self.metronome;
                self.send(Command::SetMetronome(self.metronome));
            }

            ui.add_space(14.0);

            // Position: bar, beat and step.
            let step = if self.playing {
                self.output.handle.shared.step()
            } else if song {
                self.position as usize
            } else {
                0
            };
            let position =
                format!("{}.{}.{}", step / STEPS_PER_BAR + 1, (step % STEPS_PER_BAR) / STEPS_PER_BEAT + 1, step % STEPS_PER_BEAT + 1);
            let (pos_rect, _) = ui.allocate_exact_size(vec2(84.0, 34.0), Sense::hover());
            painter.rect_filled(pos_rect, CornerRadius::same(RADIUS), PANEL);
            painter.text(
                pos_rect.center(),
                Align2::CENTER_CENTER,
                position,
                mono_bold(15.0),
                if self.playing { ACCENT_BRIGHT } else { TEXT_DIM },
            );
            ui.add_space(14.0);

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

            ui.add_space(14.0);

            // Views.
            if chip(ui, "PLAYLIST", self.view == View::Playlist).on_hover_text("The arrangement (F5)").clicked() {
                self.view = View::Playlist;
            }

            if chip(ui, "RACK", self.view == View::Rack).on_hover_text("The channel rack (F6)").clicked() {
                self.view = View::Rack;
            }

            if chip(ui, "MIXER", self.view == View::Mixer).on_hover_text("The mixer and its effects (F9)").clicked() {
                self.view = View::Mixer;
            }

            // Right side: load.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (meter, _) = ui.allocate_exact_size(vec2(96.0, 34.0), Sense::hover());
                let bar = Rect::from_min_size(pos2(meter.left(), meter.center().y + 7.0), vec2(meter.width(), 3.0));
                painter.rect_filled(bar, CornerRadius::same(1), LINE);
                let used = self.cpu.clamp(0.0, 1.0);
                painter.rect_filled(
                    Rect::from_min_size(bar.min, vec2(bar.width() * used, bar.height())),
                    CornerRadius::same(1),
                    if used > 0.7 { WARNING } else { ACCENT },
                );
                painter.text(pos2(meter.left(), meter.center().y - 5.0), Align2::LEFT_CENTER, theme::caption("CPU"), mono(10.5), TEXT_DIM);
                painter.text(
                    pos2(meter.right(), meter.center().y - 5.0),
                    Align2::RIGHT_CENTER,
                    format!("{:.0}%", used * 100.0),
                    mono_bold(11.0),
                    TEXT,
                );
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, LINE));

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

        let color = if self.message.is_some() && self.loading == 0 { WARNING } else { TEXT_FAINT };
        ui.painter().text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, text, mono(10.5), color);
        let output_color = if self.output.problem.is_some() { WARNING } else { TEXT_FAINT };
        ui.painter().text(
            pos2(rect.right(), rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{} channels · {} clips · {}", self.project.channels.len(), self.project.clips.len(), self.output.description),
            mono(10.5),
            output_color,
        );
    }
}
