//! Mixer insert presets: a track's whole effect chain (each slot's effect and settings, and its
//! FX switch), saved under a name and loaded onto any track. Kept as JSON files in
//! `~/Library/Application Support/Gill Audio/Presets/Mixer`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;
use gill_engine::gill_dsp::convolver::PreparedIr;
use gill_engine::{Command, EFFECT_SLOTS};
use serde::{Deserialize, Serialize};

use super::GillApp;
use crate::project_file::EffectFile;
use crate::settings::Settings;
use crate::theme::{self, *};

#[derive(Serialize, Deserialize)]
struct InsertPreset {
    version: u32,
    effects_on: bool,
    effects: Vec<Option<EffectFile>>,
}

fn folder() -> Option<PathBuf> {
    Some(Settings::path()?.parent()?.join("Presets").join("Mixer"))
}

/// The saved presets, by name.
fn list() -> Vec<(String, PathBuf)> {
    let Some(read) = folder().and_then(|f| std::fs::read_dir(f).ok()) else {
        return Vec::new();
    };

    let mut presets: Vec<(String, PathBuf)> = read
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| Some((p.file_stem()?.to_string_lossy().into_owned(), p)))
        .collect();
    presets.sort_by_key(|(name, _)| name.to_lowercase());
    presets
}

/// A name that's safe as a file name.
fn file_name(name: &str) -> String {
    name.chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

impl GillApp {
    /// The PRESETS button at the top right of the mixer's track panel.
    pub(super) fn insert_presets_button(&mut self, ui: &mut egui::Ui, track: usize) {
        let response =
            crate::widgets::chip(ui, "PRESETS \u{25be}", false).on_hover_text("Save this track's effects as a preset, or load one");
        let mut load = None;
        let mut save = false;

        egui::Popup::menu(&response).show(|ui| {
            if ui.button("Save as preset…").clicked() {
                save = true;
            }

            let presets = list();
            ui.separator();

            if presets.is_empty() {
                ui.label(egui::RichText::new("No presets yet").font(sans(12.5)).color(text_faint()));
            } else {
                ui.label(egui::RichText::new(theme::caption("Load")).font(mono(10.5)).color(text_dim()));

                for (name, path) in presets {
                    if ui.button(name).clicked() {
                        load = Some(path);
                    }
                }
            }

            ui.separator();

            if ui.button("Show the presets folder").clicked()
                && let Some(folder) = folder()
            {
                let _ = std::fs::create_dir_all(&folder);
                let _ = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }).arg(&folder).spawn();
            }
        });

        if save {
            self.preset_naming = Some((track, self.project.mixer[track].name.clone()));
        }

        if let Some(path) = load {
            self.load_insert_preset(track, &path);
        }
    }

    /// While a preset is being named: a small window asking for the name.
    pub(super) fn preset_name_dialog(&mut self, ctx: &egui::Context) {
        let Some((track, mut name)) = self.preset_naming.take() else {
            return;
        };

        let mut done = None;

        egui::Modal::new(egui::Id::unique("preset-name")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.label(egui::RichText::new("Save the effects as a preset").font(sans_semibold(15.0)).color(text()));
            ui.add_space(10.0);
            let edit = ui.add(egui::TextEdit::singleline(&mut name).hint_text("Preset name").desired_width(f32::INFINITY));
            edit.request_focus();
            ui.add_space(12.0);

            ui.horizontal(|ui| {
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                if ui.button("Save").clicked() || enter {
                    done = Some(true);
                }

                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    done = Some(false);
                }
            });
        });

        match done {
            Some(true) if !file_name(&name).is_empty() => self.save_insert_preset(track, &name),
            Some(_) => {}
            None => self.preset_naming = Some((track, name)),
        }
    }

    fn save_insert_preset(&mut self, track: usize, name: &str) {
        let t = &self.project.mixer[track];
        let preset = InsertPreset {
            version: 1,
            effects_on: t.effects_on,
            effects: t.effects.iter().map(|e| e.as_ref().map(|e| EffectFile::from_effect(e, Path::new("/")))).collect(),
        };

        let result = folder().ok_or_else(|| "no settings folder".to_owned()).and_then(|folder| {
            std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            let json = serde_json::to_vec_pretty(&preset).map_err(|e| e.to_string())?;
            std::fs::write(folder.join(format!("{}.json", file_name(name))), json).map_err(|e| e.to_string())
        });

        match result {
            Ok(()) => self.say(format!("Saved the preset “{name}”.")),
            Err(e) => self.say(format!("Couldn't save the preset: {e}")),
        }
    }

    /// Replaces the track's effects with the preset's.
    fn load_insert_preset(&mut self, track: usize, path: &Path) {
        let preset: InsertPreset =
            match std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
                Ok(preset) => preset,
                Err(e) => {
                    self.say(format!("Couldn't load the preset: {e}"));
                    return;
                }
            };

        let rate = self.sample_rate();
        let load_ir = |path: &Path| {
            let sample = gill_engine::load_sample(path, rate as u32).ok()?;
            Some(Arc::new(PreparedIr::new(sample.name.clone(), &sample.left, &sample.right, rate)))
        };

        self.open_effects.retain(|(t, _)| *t != track);

        for slot in 0..EFFECT_SLOTS {
            let effect = preset.effects.get(slot).and_then(Option::as_ref).and_then(|e| e.to_effect(rate, Path::new("/"), load_ir));

            match effect {
                Some(mut ui) => {
                    let (instance, sender) = ui.instance(rate);
                    ui.ir_sender = sender;
                    let bypassed = ui.bypassed;
                    self.project.mixer[track].effects[slot] = Some(ui);
                    self.send(Command::SetEffect { track, slot, effect: Some(instance) });
                    self.send(Command::SetEffectBypass { track, slot, bypassed });
                }
                None => {
                    self.project.mixer[track].effects[slot] = None;
                    self.send(Command::SetEffect { track, slot, effect: None });
                }
            }
        }

        self.project.mixer[track].effects_on = preset.effects_on;
        self.send(Command::SetTrackEffectsOn { track, on: preset.effects_on });
        let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.say(format!("Loaded the preset “{name}” onto {}.", self.project.mixer[track].name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_names_make_safe_file_names() {
        assert_eq!(file_name(" Vocal: bright/air "), "Vocal- bright-air");
    }
}
