//! An audio clip's own settings, opened by double-clicking it on the playlist (as in FL Studio):
//! level and pan, pitch (12 semitones each way, and cents), resample or stretch (keep the length),
//! stretch amount, reverse, normalise and fades. The audio is made again from the original, off the
//! UI thread, once a control is let go.

use std::sync::Arc;

use eframe::egui;
use gill_engine::SampleData;

use super::{GillApp, Loaded};
use crate::project::{ClipEdit, ClipKind, ClipSettings, process_clip};
use crate::theme::{self, *};

pub(super) struct ClipWindow {
    clip: usize,
    /// The settings as they're being set.
    settings: ClipSettings,
    /// The settings being processed now (so the same ones aren't started twice).
    processing: Option<ClipSettings>,
}

impl GillApp {
    pub(super) fn open_clip_window(&mut self, clip: usize) {
        let Some(c) = self.project.clips.get(clip).filter(|c| matches!(c.kind, ClipKind::Audio(_))) else {
            return;
        };

        let settings = c.edit.as_ref().map_or_else(ClipSettings::default, |e| e.settings.clone());
        self.clip_window = Some(ClipWindow { clip, settings, processing: None });
    }

    /// The clip's original audio (before its settings), and the settings in use.
    fn clip_original(&self, clip: usize) -> Option<(Arc<SampleData>, ClipSettings)> {
        let c = self.project.clips.get(clip)?;

        match (&c.kind, &c.edit) {
            (_, Some(edit)) => Some((edit.original.clone(), edit.settings.clone())),
            (ClipKind::Audio(sample), None) => Some((sample.clone(), ClipSettings::default())),
            (ClipKind::Pattern(_) | ClipKind::Stem(_), None) => None,
        }
    }

    pub(super) fn clip_window(&mut self, ctx: &egui::Context) {
        let Some(clip) = self.clip_window.as_ref().map(|w| w.clip) else {
            return;
        };

        let Some((original, applied)) = self.clip_original(clip) else {
            self.clip_window = None;
            return;
        };

        let window = self.clip_window.as_mut().expect("checked above");
        let mut open = true;
        let s = &mut window.settings;
        let processing = window.processing.is_some();

        egui::Window::new(egui::RichText::new(theme::caption("Audio clip")).font(mono_bold(11.0)).color(text_dim()))
            .id(egui::Id::unique("clip-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.content_rect().center() - egui::vec2(180.0, 220.0))
            .frame(
                egui::Frame::new()
                    .fill(background())
                    .stroke(egui::Stroke::new(1.0, line_bright()))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(egui::RichText::new(&original.name).font(sans_semibold(16.0)).color(text()));
                ui.add_space(12.0);
                let caption = |ui: &mut egui::Ui, text: &str| {
                    ui.label(egui::RichText::new(theme::caption(text)).font(mono(10.5)).color(text_dim()));
                };

                caption(ui, "Level");
                ui.add(egui::Slider::new(&mut s.gain_db, -24.0..=12.0).suffix(" dB").text("Volume"));
                ui.add(egui::Slider::new(&mut s.pan, -1.0..=1.0).text("Pan").custom_formatter(|v, _| crate::widgets::pan_text(v as f32)));
                ui.add_space(8.0);

                caption(ui, "Pitch");
                ui.add(egui::Slider::new(&mut s.semitones, -12..=12).suffix(" st").text("Semitones"));
                ui.add(egui::Slider::new(&mut s.cents, -100..=100).suffix(" ct").text("Fine"));
                ui.add_space(8.0);

                caption(ui, "Mode");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut s.stretch_mode, false, "Resample").on_hover_text("Pitch and speed change together, like a record");
                    ui.radio_value(&mut s.stretch_mode, true, "Stretch")
                        .on_hover_text("The length stays when the pitch changes; stretch it on its own");
                });
                ui.add_enabled(
                    s.stretch_mode,
                    egui::Slider::new(&mut s.stretch, 0.5..=2.0).text("Length").custom_formatter(|v, _| format!("{:.0} %", v * 100.0)),
                );
                ui.add_space(8.0);

                caption(ui, "Shape");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut s.reverse, "Reverse");
                    ui.checkbox(&mut s.normalize, "Normalize");
                });
                ui.add(egui::Slider::new(&mut s.fade_in_ms, 0.0..=2000.0).suffix(" ms").text("Fade in"));
                ui.add(egui::Slider::new(&mut s.fade_out_ms, 0.0..=2000.0).suffix(" ms").text("Fade out"));
                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    if ui.button("Reset").clicked() {
                        *s = ClipSettings::default();
                    }

                    if processing {
                        ui.add(egui::Spinner::new());
                        ui.label(egui::RichText::new("Working…").font(sans(12.5)).color(text_faint()));
                    }
                });
            });

        let window = self.clip_window.as_mut().expect("still open");

        if !open {
            self.clip_window = None;
            return;
        }

        // Once a control is let go, make the audio with the new settings (once per change).
        let settled = !ctx.input(|i| i.pointer.any_down());

        if settled && window.settings != applied && window.processing.as_ref() != Some(&window.settings) {
            let settings = window.settings.clone();
            window.processing = Some(settings.clone());
            let clip = window.clip;
            let rate = self.sample_rate();
            let tx = self.loaded_tx.clone();
            let ctx = ctx.clone();

            std::thread::spawn(move || {
                let sample = Arc::new(process_clip(&original, &settings, rate));
                let _ = tx.send(Loaded::ClipProcessed { clip, original, settings, sample });
                ctx.request_repaint();
            });
        }
    }

    /// A clip's audio has been made with new settings: put it in place (if the clip is still there).
    pub(super) fn receive_clip(&mut self, clip: usize, original: Arc<SampleData>, settings: ClipSettings, sample: Arc<SampleData>) {
        if let Some(window) = self.clip_window.as_mut()
            && window.processing.as_ref() == Some(&settings)
        {
            window.processing = None;
        }

        let Some((current, _)) = self.clip_original(clip) else {
            return;
        };

        if !Arc::ptr_eq(&current, &original) {
            return;
        }

        let plain = settings == ClipSettings::default();
        let kind = ClipKind::Audio(if plain { original.clone() } else { sample });
        let natural = self.project.natural_length(&kind, self.tempo, self.sample_rate());
        let c = &mut self.project.clips[clip];
        c.length = natural.saturating_sub(c.offset).max(1);
        c.kind = kind;
        c.edit = (!plain).then_some(ClipEdit { original, settings });
        self.song_dirty = true;
    }
}
