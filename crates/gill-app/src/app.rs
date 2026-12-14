//! The main window: transport bar on top, the channel rack (step sequencer) below.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use gill_engine::engine::{MAX_CHANNELS, MAX_STEPS, MAX_TEMPO, MIN_TEMPO, STEPS_PER_BAR, STEPS_PER_BEAT};
use gill_engine::{Command, SampleData};

use crate::audio::Output;
use crate::theme::{self, *};

const DEFAULT_GAIN: f32 = 0.8;
const AUDIO_EXTENSIONS: &[&str] = &["wav", "aif", "aiff", "flac", "mp3", "ogg", "m4a", "caf"];

struct ChannelUi {
    name: String,
    sample: Arc<SampleData>,
    steps: [bool; MAX_STEPS],
    gain: f32,
    pan: f32,
    muted: bool,
    /// What the activity light shows, falling back slowly after each hit.
    level: f32,
}

enum Loaded {
    Sample { replace: Option<usize>, sample: SampleData },
    Failed { file: String, error: String },
}

/// Something the user did in the rack, applied once drawing is done.
enum Action {
    Preview(usize),
    ToggleMute(usize),
    SetStep(usize, usize, bool),
    SetGain(usize, f32),
    SetPan(usize, f32),
    Replace(usize),
    Remove(usize),
}

pub struct GillApp {
    output: Output,
    channels: Vec<ChannelUi>,
    tempo: f64,
    metronome: bool,
    pattern_length: usize,
    playing: bool,
    loaded_tx: Sender<Loaded>,
    loaded_rx: Receiver<Loaded>,
    loading: usize,
    message: Option<(String, Instant)>,
    cpu: f32,
    /// While the mouse is held on the step grid: whether steps it passes over are switched on or off.
    painting: Option<bool>,
}

impl GillApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let (loaded_tx, loaded_rx) = channel();
        let mut app = Self {
            output: Output::open(),
            channels: Vec::new(),
            tempo: 140.0,
            metronome: false,
            pattern_length: STEPS_PER_BAR,
            playing: false,
            loaded_tx,
            loaded_rx,
            loading: 0,
            message: None,
            cpu: 0.0,
            painting: None,
        };

        app.send(Command::SetTempo(app.tempo));

        if let Some(problem) = app.output.problem.clone() {
            app.say(format!("No sound: {problem}"));
        }

        // Audio files given when starting (e.g. `gill-audio kick.wav snare.wav`) open as channels.
        let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_file()).collect();

        if !files.is_empty() {
            app.load_files(files, None, &cc.egui_ctx);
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

    /// Decodes files on a background thread; the results arrive through `loaded_rx`.
    fn load_files(&mut self, files: Vec<PathBuf>, replace: Option<usize>, ctx: &egui::Context) {
        let free = MAX_CHANNELS.saturating_sub(self.channels.len() + self.loading);
        let files: Vec<PathBuf> =
            if replace.is_some() { files.into_iter().take(1).collect() } else { files.into_iter().take(free).collect() };

        if files.is_empty() {
            if replace.is_none() {
                self.say(format!("The rack is full ({MAX_CHANNELS} channels)."));
            }
            return;
        }

        self.loading += files.len();
        let rate = self.output.handle.shared.sample_rate;
        let tx = self.loaded_tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            for path in files {
                let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let result = match gill_engine::load_sample(&path, rate) {
                    Ok(sample) => Loaded::Sample { replace, sample },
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
            self.load_files(files, replace, ctx);
        }
    }

    fn receive_loaded(&mut self) {
        while let Ok(loaded) = self.loaded_rx.try_recv() {
            self.loading = self.loading.saturating_sub(1);

            match loaded {
                Loaded::Sample { replace, sample } => {
                    let sample = Arc::new(sample);

                    match replace {
                        Some(index) if index < self.channels.len() => {
                            self.channels[index].name = sample.name.clone();
                            self.channels[index].sample = sample.clone();
                            self.send(Command::SetSample { channel: index, sample: Some(sample) });
                        }
                        _ if self.channels.len() < MAX_CHANNELS => {
                            let index = self.channels.len();
                            self.channels.push(ChannelUi {
                                name: sample.name.clone(),
                                sample: sample.clone(),
                                steps: [false; MAX_STEPS],
                                gain: DEFAULT_GAIN,
                                pan: 0.0,
                                muted: false,
                                level: 0.0,
                            });
                            self.send(Command::SetSample { channel: index, sample: Some(sample) });
                            self.send(Command::SetChannelGain { channel: index, gain: DEFAULT_GAIN });
                            self.send(Command::SetChannelPan { channel: index, pan: 0.0 });
                            self.send(Command::SetChannelMute { channel: index, muted: false });
                        }
                        _ => {}
                    }
                }
                Loaded::Failed { file, error } => self.say(format!("Couldn't load {file}: {error}")),
            }
        }
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Preview(i) => self.send(Command::Preview { channel: i }),
            Action::ToggleMute(i) => {
                let muted = !self.channels[i].muted;
                self.channels[i].muted = muted;
                self.send(Command::SetChannelMute { channel: i, muted });
            }
            Action::SetStep(i, step, on) => {
                self.channels[i].steps[step] = on;
                self.send(Command::SetStep { channel: i, step, on });
            }
            Action::SetGain(i, gain) => {
                self.channels[i].gain = gain;
                self.send(Command::SetChannelGain { channel: i, gain });
            }
            Action::SetPan(i, pan) => {
                self.channels[i].pan = pan;
                self.send(Command::SetChannelPan { channel: i, pan });
            }
            Action::Replace(i) => self.pick_files(Some(i), ctx),
            Action::Remove(i) => {
                self.channels.remove(i);
                self.send(Command::RemoveChannel { channel: i });
            }
        }
    }
}

impl eframe::App for GillApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.output.handle.collect_garbage();
        self.receive_loaded();

        if self.output.has_failed() && self.output.problem.is_none() {
            self.output.problem = Some("the audio output stopped".into());
            self.say("The audio output stopped. Restart Gill Audio to reconnect.".into());
        }

        // Keyboard: Space plays and stops (unless typing in a field). Taken before any control sees
        // it, so a step or button that was clicked last doesn't also react to it.
        if !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space)) {
            self.toggle_play();
        }

        // Files dropped anywhere on the window become new channels.
        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());

        if !dropped.is_empty() {
            self.load_files(dropped, None, &ctx);
        }

        let load = self.output.handle.shared.take_load();
        self.cpu = load.max(self.cpu * 0.93);

        for (i, channel) in self.channels.iter_mut().enumerate() {
            let peak = self.output.handle.shared.take_channel_peak(i);
            channel.level = peak.min(1.0).max(channel.level * 0.85);
        }

        egui::Panel::top("transport")
            .exact_size(64.0)
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(egui::Margin::symmetric(20, 0)))
            .show(ui, |ui| self.transport_bar(ui));

        egui::Panel::bottom("status")
            .exact_size(28.0)
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(egui::Margin::symmetric(20, 0)))
            .show(ui, |ui| self.status_bar(ui));

        let mut actions = Vec::new();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(egui::Margin::symmetric(20, 16)))
            .show(ui, |ui| self.channel_rack(ui, &mut actions));

        for action in actions {
            self.apply(action, &ctx);
        }

        // Full frame rate only while something moves (the playhead, the lights, loading); otherwise
        // once a second, enough for the CPU meter and messages, so an idle window costs next to nothing.
        // (Mouse and keyboard input still redraw at once.)
        let lights_on = self.channels.iter().any(|c| c.level > 0.01);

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
                job.append(
                    "GILL",
                    0.0,
                    egui::TextFormat { font_id: sans_semibold(17.0), color: ACCENT, extra_letter_spacing: 2.0, ..Default::default() },
                );
                job.append(
                    " AUDIO",
                    0.0,
                    egui::TextFormat { font_id: sans_semibold(17.0), color: TEXT, extra_letter_spacing: 2.0, ..Default::default() },
                );
                ui.fonts_mut(|f| f.layout_job(job))
            };
            let (wordmark, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            painter.galley(wordmark.min, galley, TEXT);
            ui.add_space(28.0);

            // Play / stop.
            let (button, response) = ui.allocate_exact_size(vec2(44.0, 34.0), Sense::click());
            let hovered = response.hovered();
            painter.rect_filled(
                button,
                CornerRadius::same(RADIUS),
                if self.playing {
                    ACCENT_DEEP
                } else if hovered {
                    RAISED
                } else {
                    PANEL
                },
            );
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

            ui.add_space(16.0);

            // Tempo.
            caption(ui, "BPM");
            let mut tempo = self.tempo;
            let drag =
                ui.add_sized(vec2(78.0, 34.0), egui::DragValue::new(&mut tempo).range(MIN_TEMPO..=MAX_TEMPO).speed(0.25).fixed_decimals(1));

            if drag.double_clicked() {
                tempo = 140.0;
            }

            if (tempo - self.tempo).abs() > 1e-9 {
                self.tempo = tempo;
                self.send(Command::SetTempo(tempo));
            }

            drag.on_hover_text("Drag up or down, or double-click to type. Double-click resets to 140.");
            ui.add_space(12.0);

            // Metronome.
            if chip(ui, "CLICK", self.metronome).on_hover_text("Metronome").clicked() {
                self.metronome = !self.metronome;
                self.send(Command::SetMetronome(self.metronome));
            }

            ui.add_space(16.0);

            // Position: bar and beat of the step playing.
            let step = if self.playing { self.output.handle.shared.step() } else { 0 };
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
            ui.add_space(16.0);

            // Pattern length.
            caption(ui, "PATTERN");

            for (bars, label) in [(1, "1 BAR"), (2, "2 BARS"), (4, "4 BARS")] {
                let steps = bars * STEPS_PER_BAR;

                if chip(ui, label, self.pattern_length == steps).clicked() && self.pattern_length != steps {
                    self.pattern_length = steps;
                    self.send(Command::SetPatternLength(steps));
                }
            }

            // Right side: load and output.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (meter, _) = ui.allocate_exact_size(vec2(120.0, 34.0), Sense::hover());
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

        let text = if self.loading > 0 {
            format!("Loading {} sample{}…", self.loading, if self.loading == 1 { "" } else { "s" })
        } else if let Some((message, _)) = &self.message {
            message.clone()
        } else {
            "Drop audio files anywhere to add them · click a name to hear it · right-click for more".into()
        };

        let color = if self.message.is_some() && self.loading == 0 { WARNING } else { TEXT_FAINT };
        ui.painter().text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, text, mono(10.5), color);
        let output_color = if self.output.problem.is_some() { WARNING } else { TEXT_FAINT };
        ui.painter().text(
            pos2(rect.right(), rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{} / {MAX_CHANNELS} channels · {}", self.channels.len(), self.output.description),
            mono(10.5),
            output_color,
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Channel rack

const ROW_HEIGHT: f32 = 34.0;
const ROW_GAP: f32 = 6.0;
const LIGHT_WIDTH: f32 = 18.0;
const NAME_WIDTH: f32 = 168.0;
const FADER_WIDTH: f32 = 64.0;
const PAN_WIDTH: f32 = 44.0;
const STEP_WIDTH: f32 = 24.0;
const STEP_GAP: f32 = 3.0;
const GROUP_GAP: f32 = 9.0;

impl GillApp {
    fn channel_rack(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(theme::caption("Channel rack")).font(mono(11.0)).color(TEXT_DIM));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("+ Add samples").on_hover_text("Choose audio files (WAV, AIFF, FLAC, MP3…)").clicked() {
                    let ctx = ui.ctx().clone();
                    self.pick_files(None, &ctx);
                }
            });
        });
        ui.add_space(10.0);

        if self.channels.is_empty() {
            let rect = ui.available_rect_before_wrap();
            let painter = ui.painter();
            painter.rect_stroke(rect.shrink(1.0), CornerRadius::same(10), Stroke::new(1.0, LINE), StrokeKind::Inside);
            painter.text(rect.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, "Drop your samples here", sans_medium(18.0), TEXT_DIM);
            painter.text(
                rect.center() + vec2(0.0, 16.0),
                Align2::CENTER_CENTER,
                "kicks, snares, hats, 808s… or click + Add samples",
                sans(13.5),
                TEXT_FAINT,
            );
            return;
        }

        let playhead = if self.playing { Some(self.output.handle.shared.step()) } else { None };
        let pointer_down = ui.input(|i| i.pointer.primary_down());

        if !pointer_down {
            self.painting = None;
        }

        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            for index in 0..self.channels.len() {
                self.channel_row(ui, index, playhead, actions);
                ui.add_space(ROW_GAP);
            }
        });
    }

    fn channel_row(&mut self, ui: &mut egui::Ui, index: usize, playhead: Option<usize>, actions: &mut Vec<Action>) {
        let steps = self.pattern_length;
        let groups = steps.div_ceil(STEPS_PER_BEAT);
        let grid_width = steps as f32 * (STEP_WIDTH + STEP_GAP) + (groups - 1) as f32 * (GROUP_GAP - STEP_GAP);
        let width = LIGHT_WIDTH + 8.0 + NAME_WIDTH + 12.0 + FADER_WIDTH + 10.0 + PAN_WIDTH + 18.0 + grid_width;
        let (row, _) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
        let painter = ui.painter_at(row.expand(2.0));
        let channel = &self.channels[index];
        let mut x = row.left();

        // Activity light: lights with each hit; click to mute.
        let light = Rect::from_min_size(pos2(x, row.top()), vec2(LIGHT_WIDTH, ROW_HEIGHT));
        let response = ui.interact(light, ui.scope_id().with(("light", index)), Sense::click());
        let dot = Rect::from_center_size(light.center(), vec2(10.0, 10.0));
        let lit = if channel.muted { TEXT_FAINT.gamma_multiply(0.5) } else { lerp_color(LINE_BRIGHT, ACCENT_BRIGHT, channel.level.sqrt()) };
        painter.circle_filled(dot.center(), 5.0, lit);

        if channel.muted {
            painter.circle_stroke(dot.center(), 5.0, Stroke::new(1.0, TEXT_FAINT));
        }

        if response.on_hover_text(if channel.muted { "Muted: click to unmute" } else { "Click to mute" }).clicked() {
            actions.push(Action::ToggleMute(index));
        }

        x += LIGHT_WIDTH + 8.0;

        // Name: click to hear it; right-click for more.
        let name_rect = Rect::from_min_size(pos2(x, row.top()), vec2(NAME_WIDTH, ROW_HEIGHT));
        let response = ui.interact(name_rect, ui.scope_id().with(("name", index)), Sense::click());
        let hovered = response.hovered();
        painter.rect_filled(name_rect, CornerRadius::same(RADIUS), if hovered { RAISED } else { PANEL });
        painter.rect_stroke(
            name_rect,
            CornerRadius::same(RADIUS),
            Stroke::new(1.0, if hovered { LINE_BRIGHT.gamma_multiply(1.4) } else { LINE }),
            StrokeKind::Inside,
        );
        let name = elide(&channel.name, 21);
        painter.text(
            pos2(name_rect.left() + 12.0, name_rect.center().y),
            Align2::LEFT_CENTER,
            name,
            sans_medium(13.5),
            if channel.muted { TEXT_DIM } else { TEXT },
        );
        painter.text(
            pos2(name_rect.right() - 10.0, name_rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{}", index + 1),
            mono(10.0),
            TEXT_FAINT,
        );

        if response.clicked() {
            actions.push(Action::Preview(index));
        }

        let full_name = channel.name.clone();
        response.on_hover_text(format!("{full_name}\nClick to hear it · right-click for more")).context_menu(|ui| {
            if ui.button("Replace sample…").clicked() {
                actions.push(Action::Replace(index));
                ui.close();
            }

            if ui.button("Remove channel").clicked() {
                actions.push(Action::Remove(index));
                ui.close();
            }
        });

        x += NAME_WIDTH + 12.0;

        // Volume and pan.
        let channel = &self.channels[index];
        let fader = Rect::from_min_size(pos2(x, row.top()), vec2(FADER_WIDTH, ROW_HEIGHT));

        if let Some(gain) =
            mini_slider(ui, &painter, fader, ui.scope_id().with(("gain", index)), channel.gain, 0.0..=1.0, DEFAULT_GAIN, false, |v| {
                format!("Volume {:.0}%", v * 100.0)
            })
        {
            actions.push(Action::SetGain(index, gain));
        }

        x += FADER_WIDTH + 10.0;
        let pan = Rect::from_min_size(pos2(x, row.top()), vec2(PAN_WIDTH, ROW_HEIGHT));

        if let Some(value) =
            mini_slider(ui, &painter, pan, ui.scope_id().with(("pan", index)), channel.pan, -1.0..=1.0, 0.0, true, pan_text)
        {
            actions.push(Action::SetPan(index, value));
        }

        x += PAN_WIDTH + 18.0;

        // Steps, in groups of four (a beat), the first of each bar a shade lighter.
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let pressed = ui.input(|i| i.pointer.primary_pressed());

        for step in 0..steps {
            if step > 0 && step % STEPS_PER_BEAT == 0 {
                x += GROUP_GAP - STEP_GAP;
            }

            let rect = Rect::from_min_size(pos2(x, row.top()), vec2(STEP_WIDTH, ROW_HEIGHT));
            let response = ui.interact(rect, ui.scope_id().with(("step", index, step)), Sense::click_and_drag());
            let on = self.channels[index].steps[step];
            let beat = (step / STEPS_PER_BEAT).is_multiple_of(2);
            let current = playhead == Some(step);

            let fill = if on {
                if current { ACCENT_BRIGHT } else { ACCENT }
            } else if response.hovered() {
                RAISED
            } else if beat {
                PANEL
            } else {
                Color32::from_rgb(0x0f, 0x14, 0x1c)
            };

            painter.rect_filled(rect, CornerRadius::same(4), fill);

            if current {
                painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.5, ACCENT_BRIGHT), StrokeKind::Inside);
            } else if !on {
                painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, LINE), StrokeKind::Inside);
            }

            // Click a step to flip it; keep the button down and sweep to paint the same state.
            if pressed && pointer.is_some_and(|p| rect.contains(p)) {
                self.painting = Some(!on);
                actions.push(Action::SetStep(index, step, !on));
            } else if let (Some(state), Some(p)) = (self.painting, pointer)
                && rect.contains(p)
                && on != state
            {
                actions.push(Action::SetStep(index, step, state));
            }

            x += STEP_WIDTH + STEP_GAP;
        }
    }
}

/// A slim horizontal slider drawn as a bar: drag to change, double-click to reset.
#[allow(clippy::too_many_arguments)]
fn mini_slider(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    rect: Rect,
    id: egui::Id,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    reset: f32,
    bipolar: bool,
    text: impl Fn(f32) -> String,
) -> Option<f32> {
    let response = ui.interact(rect, id, Sense::click_and_drag());
    let (min, max) = (*range.start(), *range.end());
    let span = max - min;
    let mut changed = None;

    if response.dragged() {
        let fine = ui.input(|i| i.modifiers.shift);
        let delta = response.drag_delta().x - response.drag_delta().y;
        let new = (value + delta / rect.width() * span * if fine { 0.2 } else { 1.0 }).clamp(min, max);

        if (new - value).abs() > f32::EPSILON {
            changed = Some(new);
        }
    }

    if response.double_clicked() {
        changed = Some(reset);
    }

    let shown = changed.unwrap_or(value);
    let active = response.hovered() || response.dragged();
    let track = Rect::from_center_size(rect.center(), vec2(rect.width(), 4.0));
    painter.rect_filled(track, CornerRadius::same(2), if active { LINE_BRIGHT } else { LINE });

    let position = |v: f32| track.left() + (v - min) / span * track.width();
    let from = if bipolar { position((min + max) * 0.5) } else { track.left() };
    let to = position(shown);
    painter.rect_filled(
        Rect::from_x_y_ranges(from.min(to)..=from.max(to), track.y_range()),
        CornerRadius::same(2),
        if active { ACCENT_BRIGHT } else { ACCENT },
    );

    if bipolar {
        painter.vline(position((min + max) * 0.5), track.y_range().expand(3.0), Stroke::new(1.0, TEXT_FAINT));
    }

    painter.circle_filled(Pos2::new(to, track.center().y), if active { 5.0 } else { 4.0 }, TEXT);
    response.on_hover_text(format!("{}\nDrag to change · Shift for fine · double-click to reset", text(shown)));
    changed
}

fn pan_text(pan: f32) -> String {
    let percent = (pan * 100.0).round() as i32;

    match percent {
        0 => "Pan centre".into(),
        p if p < 0 => format!("Pan {}% left", -p),
        p => format!("Pan {p}% right"),
    }
}

/// A small toggle with mono capitals, lit blue when on.
fn chip(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let font = mono_bold(10.5);
    let text = theme::caption(label);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text, font, TEXT));
    let size = vec2(galley.size().x + 20.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter();
    let hovered = response.hovered();
    painter.rect_filled(
        rect,
        CornerRadius::same(RADIUS),
        if on {
            ACCENT_DEEP
        } else if hovered {
            RAISED
        } else {
            PANEL
        },
    );
    painter.rect_stroke(rect, CornerRadius::same(RADIUS), Stroke::new(1.0, if on { ACCENT } else { LINE_BRIGHT }), StrokeKind::Inside);
    painter.galley(rect.center() - galley.size() * 0.5, galley, if on { ACCENT_BRIGHT } else { TEXT_DIM });
    response
}

fn caption(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(theme::caption(text)).font(mono(10.5)).color(TEXT_DIM));
}

fn elide(text: &str, max: usize) -> String {
    if text.chars().count() <= max { text.to_owned() } else { text.chars().take(max - 1).collect::<String>() + "…" }
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}
