//! The Settings window: Audio, Plugins, Folders, History and Updates.

use std::path::Path;

use eframe::egui;
use gill_engine::Command;
use gill_engine::gill_dsp::Kind;

use super::{GillApp, Loaded};
use crate::audio::{Output, input_devices, output_devices};
use crate::project::project_commands;
use crate::project_file::{self, ProjectFile};
use crate::theme::{self, *};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Audio,
    Plugins,
    Folders,
    History,
    Updates,
}

#[derive(Default)]
pub(super) struct SettingsWindow {
    pub open: Option<Tab>,
    outputs: Vec<String>,
    inputs: Vec<String>,
}

const BUFFER_SIZES: [u32; 6] = [64, 128, 256, 512, 1024, 2048];

/// What each built-in effect is for.
fn describe(kind: Kind) -> &'static str {
    match kind {
        Kind::Eq => "Seven-band parametric EQ with cuts and shelves",
        Kind::Compressor => "Evens out levels; peak or RMS detection",
        Kind::Limiter => "Brickwall limiter with lookahead, for the master",
        Kind::Saturator => "Tape, tube or hard clipping warmth, oversampled",
        Kind::Delay => "Stereo or ping-pong echoes, synced to the tempo",
        Kind::Chorus => "Two to eight voices of chorus width",
        Kind::Reverb => "Algorithmic room and hall reverb",
        Kind::Convolver => "Reverb from impulse responses: built-in spaces or your own",
        Kind::Tune => "Pitch correction, from natural to hard-tuned, in any key and scale",
    }
}

impl GillApp {
    pub(super) fn open_settings(&mut self, tab: Tab) {
        self.settings_window.outputs = output_devices();
        self.settings_window.inputs = input_devices();
        self.settings_window.open = Some(tab);
    }

    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut tab) = self.settings_window.open else {
            return;
        };

        let mut open = true;
        let mut reopen = false;

        egui::Window::new(egui::RichText::new(theme::caption("Settings")).font(mono_bold(11.0)).color(text_dim()))
            .id(egui::Id::unique("settings-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.content_rect().center() - egui::vec2(240.0, 200.0))
            .frame(
                egui::Frame::new()
                    .fill(background())
                    .stroke(egui::Stroke::new(1.0, line_bright()))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.horizontal(|ui| {
                    if crate::widgets::chip(ui, "AUDIO", tab == Tab::Audio).clicked() {
                        tab = Tab::Audio;
                    }

                    if crate::widgets::chip(ui, "PLUGINS", tab == Tab::Plugins).clicked() {
                        tab = Tab::Plugins;
                    }

                    if crate::widgets::chip(ui, "FOLDERS", tab == Tab::Folders).clicked() {
                        tab = Tab::Folders;
                    }

                    if crate::widgets::chip(ui, "HISTORY", tab == Tab::History).clicked() {
                        tab = Tab::History;
                    }

                    if crate::widgets::chip(ui, "UPDATES", tab == Tab::Updates).clicked() {
                        tab = Tab::Updates;
                    }
                });
                ui.add_space(16.0);

                match tab {
                    Tab::Audio => reopen = self.audio_settings(ui),
                    Tab::Plugins => self.plugin_settings(ui),
                    Tab::Folders => self.folder_settings(ui),
                    Tab::History => self.history_settings(ui),
                    Tab::Updates => self.update_settings(ui),
                }
            });

        self.settings_window.open = open.then_some(tab);

        if reopen {
            self.reopen_output(ctx, false);
        }
    }

    /// Returns true when the output should be opened again with new settings.
    fn audio_settings(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let label = |ui: &mut egui::Ui, text: &str| ui.label(egui::RichText::new(theme::caption(text)).font(mono(10.5)).color(text_dim()));

        label(ui, "Output");
        let current = self.settings.output_device.clone().unwrap_or_else(|| "System default".into());
        egui::ComboBox::from_id_salt("output-device").width(320.0).selected_text(&current).show_ui(ui, |ui| {
            changed |= ui.selectable_value(&mut self.settings.output_device, None, "System default").changed();

            for name in &self.settings_window.outputs {
                changed |= ui.selectable_value(&mut self.settings.output_device, Some(name.clone()), name).changed();
            }
        });
        ui.add_space(10.0);

        label(ui, "Buffer size");
        let buffer_text = |b: Option<u32>| b.map_or_else(|| "The device's choice".to_owned(), |n| format!("{n} frames"));
        egui::ComboBox::from_id_salt("buffer-size").width(200.0).selected_text(buffer_text(self.settings.buffer_size)).show_ui(ui, |ui| {
            changed |= ui.selectable_value(&mut self.settings.buffer_size, None, buffer_text(None)).changed();

            for size in BUFFER_SIZES {
                changed |= ui.selectable_value(&mut self.settings.buffer_size, Some(size), buffer_text(Some(size))).changed();
            }
        });

        let rate = self.output.handle.shared.sample_rate;
        let latency =
            self.settings.buffer_size.map(|b| format!(" · about {:.1} ms a block", b as f64 * 1000.0 / rate as f64)).unwrap_or_default();
        ui.label(egui::RichText::new(format!("{}{latency}", self.output.description)).font(mono(10.5)).color(text_faint()));
        ui.label(
            egui::RichText::new("Smaller buffers respond faster; raise it if you hear crackles.").font(sans(12.5)).color(text_faint()),
        );
        ui.add_space(14.0);

        label(ui, "Recording input");
        let current = self.settings.input_device.clone().unwrap_or_else(|| "System default".into());
        egui::ComboBox::from_id_salt("input-device").width(320.0).selected_text(&current).show_ui(ui, |ui| {
            ui.selectable_value(&mut self.settings.input_device, None, "System default");

            for name in &self.settings_window.inputs {
                ui.selectable_value(&mut self.settings.input_device, Some(name.clone()), name);
            }
        });
        ui.label(
            egui::RichText::new("You won't hear the input while recording; takes are lined up with the beat afterwards.")
                .font(sans(12.5))
                .color(text_faint()),
        );

        if let Some(problem) = &self.output.problem {
            ui.add_space(10.0);
            ui.label(egui::RichText::new(format!("No sound: {problem}")).font(sans(12.5)).color(warning()));
        }

        changed
    }

    fn plugin_settings(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.settings.open_effect_windows, "Open an effect's window when it's added to the mixer");
        ui.add_space(14.0);
        ui.label(egui::RichText::new(theme::caption("Built-in effects")).font(mono(10.5)).color(text_dim()));
        ui.add_space(4.0);

        for kind in Kind::ALL {
            ui.horizontal(|ui| {
                ui.add_sized(
                    egui::vec2(130.0, 20.0),
                    egui::Label::new(egui::RichText::new(kind.name()).font(sans_medium(13.0)).color(text())),
                );
                ui.label(egui::RichText::new(describe(kind)).font(sans(12.5)).color(text_dim()));
            });
        }

        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(
                "The same nine are Gill plugins (VST3, AU) for other DAWs: build them with scripts/install-mac.sh --plugins.",
            )
            .font(sans(12.5))
            .color(text_faint()),
        );
    }

    fn folder_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new(theme::caption("Projects")).font(mono(10.5)).color(text_dim()));
        let shown = self
            .settings
            .projects_folder
            .as_ref()
            .map_or_else(|| "Where you saved or opened a project last".to_owned(), |f| f.display().to_string());
        ui.label(egui::RichText::new(shown).font(mono(11.0)).color(text()));
        ui.horizontal(|ui| {
            if ui.button("Choose…").clicked()
                && let Some(folder) = rfd::FileDialog::new().set_title("Where your projects go").pick_folder()
            {
                self.settings.projects_folder = Some(folder);
            }

            if self.settings.projects_folder.is_some() && ui.button("Clear").clicked() {
                self.settings.projects_folder = None;
            }
        });
        ui.label(egui::RichText::new("Save (Cmd+S) for a new project starts in this folder.").font(sans(12.5)).color(text_faint()));
        ui.add_space(14.0);

        ui.label(egui::RichText::new(theme::caption("Sample folders")).font(mono(10.5)).color(text_dim()));

        if self.settings.sample_folders.is_empty() {
            ui.label(egui::RichText::new("None yet: + Folder in the browser adds one.").font(sans(12.5)).color(text_faint()));
        }

        for folder in self.settings.sample_folders.clone() {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(folder.display().to_string()).font(mono(11.0)).color(text()));

                if ui.small_button("Remove").clicked() {
                    self.settings.sample_folders.retain(|f| *f != folder);
                }
            });
        }
    }

    fn history_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new(theme::caption("Keep in the History")).font(mono(10.5)).color(text_dim()));
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut self.settings.history_playbacks).range(5..=1000));
            ui.label("recent playbacks");
        });
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut self.settings.history_edits).range(5..=1000));
            ui.label("edits to go back to (undo)");
        });
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("More edits use more memory while you work; they aren't saved with the project.")
                .font(sans(12.5))
                .color(text_faint()),
        );

        if ui.button("Clear recent playbacks").clicked() {
            self.settings.recent_playbacks.clear();
        }

        self.settings.recent_playbacks.truncate(self.settings.history_playbacks);
    }

    /// Opens the output again with the chosen device and buffer, and has the new engine play the
    /// project. A new sample rate means loading the samples again at that rate.
    /// Quiet: when reconnecting by itself, where a failed try isn't news.
    pub(crate) fn reopen_output(&mut self, ctx: &egui::Context, quiet: bool) {
        let old_rate = self.output.handle.shared.sample_rate;

        if self.recording.is_some() {
            self.stop_recording();
        }

        self.playing = false;
        self.output = Output::open(self.settings.output_device.as_deref(), self.settings.buffer_size);
        let rate = self.output.handle.shared.sample_rate;

        if self.output.problem.is_none() {
            self.reconnect = None;
        }

        if let Some(problem) = self.output.problem.clone().filter(|_| !quiet) {
            self.say(format!("No sound: {problem}"));
        }

        if rate == old_rate {
            let commands = project_commands(&mut self.project, rate as f64, true);

            for command in commands {
                self.send(command);
            }

            self.send(Command::SetTempo(self.tempo));
            self.send(Command::SetMetronome(self.metronome));
            self.send(Command::SetMode(self.mode));
            self.send(Command::SetRange(self.playlist.selection));
            self.send(Command::SetPosition(self.position));
        } else {
            // Through the project's own loading, at the new rate (unsaved changes are kept).
            let dir = self.files.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| "/".into());
            let file = ProjectFile::from_project(&self.project, self.tempo, &dir);
            let (samples, impulses) = file.files(&dir);
            let stems = file.stem_files(&dir);
            let path = self.files.path.clone();
            let tx = self.loaded_tx.clone();
            let ctx = ctx.clone();
            self.loading += 1;

            std::thread::spawn(move || {
                let loaded = project_file::load_files(&samples, &stems, &impulses, rate);
                let _ = tx.send(Loaded::Project { path, file: Box::new(file), loaded: Box::new(loaded), reopened: true });
                ctx.request_repaint();
            });
        }
    }
}
