//! The channel rack's + VSTs window: the VST3 plugins installed on this computer. Loading them into
//! Gill Audio is still to come; for now the window lists what's there.

use std::path::{Path, PathBuf};

use eframe::egui;

use super::GillApp;
use crate::theme::{self, *};

/// Where macOS keeps VST3 plugins: for this user, and for everyone.
fn plugin_folders() -> Vec<PathBuf> {
    let mut folders = Vec::new();

    if let Some(home) = std::env::var_os("HOME") {
        folders.push(PathBuf::from(home).join("Library/Audio/Plug-Ins/VST3"));
    }

    folders.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
    folders
}

/// The `.vst3` bundles in a folder (and its subfolders, where some makers put theirs), by name.
fn find_plugins(folder: &Path, depth: usize, found: &mut Vec<String>) {
    let Ok(read) = std::fs::read_dir(folder) else {
        return;
    };

    for entry in read.flatten() {
        let path = entry.path();

        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("vst3")) {
            if let Some(name) = path.file_stem() {
                found.push(name.to_string_lossy().into_owned());
            }
        } else if path.is_dir() && depth < 3 {
            find_plugins(&path, depth + 1, found);
        }
    }
}

#[derive(Default)]
pub(super) struct PluginPicker {
    pub open: bool,
    /// What the last scan found.
    plugins: Vec<String>,
}

impl GillApp {
    pub(super) fn open_plugin_picker(&mut self) {
        let mut plugins = Vec::new();

        for folder in plugin_folders() {
            find_plugins(&folder, 0, &mut plugins);
        }

        plugins.sort_by_key(|p| p.to_lowercase());
        plugins.dedup();
        self.plugin_picker = PluginPicker { open: true, plugins };
    }

    pub(super) fn plugin_picker_window(&mut self, ctx: &egui::Context) {
        if !self.plugin_picker.open {
            return;
        }

        let mut open = true;

        egui::Window::new(egui::RichText::new(theme::caption("VSTs")).font(mono_bold(11.0)).color(text_dim()))
            .id(egui::Id::unique("plugin-picker"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.content_rect().center() - egui::vec2(200.0, 180.0))
            .frame(
                egui::Frame::new()
                    .fill(background())
                    .stroke(egui::Stroke::new(1.0, line_bright()))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(egui::RichText::new("Add a VST").font(sans_semibold(17.0)).color(text()));
                ui.add_space(10.0);

                if self.plugin_picker.plugins.is_empty() {
                    ui.label(egui::RichText::new("No VST3 plugins found on this Mac.").font(sans(13.5)).color(text_dim()));
                } else {
                    ui.label(egui::RichText::new(theme::caption("Installed (VST3)")).font(mono(10.5)).color(text_dim()));
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        for name in &self.plugin_picker.plugins {
                            ui.add_enabled(false, egui::Button::new(name).min_size(egui::vec2(360.0, 26.0)));
                        }
                    });
                }

                ui.add_space(12.0);
                ui.label(
                    egui::RichText::new("Loading VSTs into Gill Audio is coming. Plugins are looked for in Library/Audio/Plug-Ins/VST3.")
                        .font(sans(12.5))
                        .color(text_faint()),
                );
            });

        if !open {
            self.plugin_picker.open = false;
        }
    }
}
