//! Settings > Updates, and the Update button in the menu bar.

use eframe::egui;

use super::GillApp;
use super::files::Pending;
use crate::theme::{self, *};
use crate::update::{self, State, Updater};

impl GillApp {
    /// Takes in what the updater finished in the background.
    pub(super) fn keep_updater(&mut self) {
        if let Some(message) = self.updater.poll() {
            self.say(message);
        }
    }

    /// At the right of the menu bar, while a newer build is out or downloaded.
    pub(super) fn update_button(&mut self, ui: &mut egui::Ui) {
        let label = match &self.updater.state {
            State::Available(_) => "Update available",
            State::Downloading(_) => "Downloading update…",
            State::Ready(..) => "Restart to update",
            _ => return,
        };

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            let button = egui::Button::new(egui::RichText::new(format!("\u{2191} {label}")).font(sans_semibold(11.5)).color(background()))
                .fill(accent())
                .small()
                .corner_radius(egui::CornerRadius::same(4));

            if ui.add(button).clicked() {
                match self.updater.state {
                    State::Available(_) => self.updater.download(ui.ctx()),
                    State::Ready(..) => self.file_action(Pending::Update, &ui.ctx().clone()),
                    _ => {}
                }
            }
        });
    }

    pub(super) fn update_settings(&mut self, ui: &mut egui::Ui) {
        let label = |ui: &mut egui::Ui, text: &str| ui.label(egui::RichText::new(theme::caption(text)).font(mono(10.5)).color(text_dim()));
        let faint = |ui: &mut egui::Ui, text: &str| ui.label(egui::RichText::new(text).font(sans(12.5)).color(text_faint()));
        let ctx = ui.ctx().clone();

        label(ui, "This app");
        let this = match update::this_build() {
            Some(build) => format!("Build {build}"),
            None => "Built on this computer (no build number)".into(),
        };
        ui.label(egui::RichText::new(this).font(mono(11.0)).color(text()));
        ui.add_space(14.0);

        label(ui, "Latest build");
        let supported = Updater::supported().is_some();

        match self.updater.state.clone() {
            State::Idle => {
                faint(ui, "Not checked yet.");
            }
            State::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    faint(ui, "Asking GitHub…");
                });
            }
            State::UpToDate(build) => {
                ui.label(egui::RichText::new(format!("Build {build}: you have it.")).font(sans(13.0)).color(text()));
            }
            State::Available(release) | State::Downloading(release) | State::Ready(release, _) => {
                ui.label(egui::RichText::new(format!("Build {} is out.", release.build)).font(sans_semibold(13.0)).color(accent()));

                if !release.notes.is_empty() {
                    let notes = crate::widgets::elide(&release.notes, 300);
                    ui.label(egui::RichText::new(notes).font(sans(12.5)).color(text_dim()));
                }
            }
            State::Failed(e) => {
                ui.label(egui::RichText::new(e).font(sans(12.5)).color(warning()));
            }
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.updater.busy(), egui::Button::new("Check now")).clicked() {
                self.updater.check(&ctx, false);
            }

            match &self.updater.state {
                State::Available(_) if supported && ui.button("Download and install").clicked() => self.updater.download(&ctx),
                State::Downloading(_) => {
                    ui.spinner();
                    ui.label("Downloading…");
                }
                State::Ready(..) if ui.button("Restart now").clicked() => self.file_action(Pending::Update, &ctx),
                _ => {}
            }
        });

        if !supported {
            faint(ui, "Installing updates works in the Mac app (Gill Audio.app).");
        }

        faint(ui, "Restarting asks to save your project first, then opens the new version.");
        ui.add_space(14.0);

        // Only needed if the repository is private: out of the way otherwise.
        egui::CollapsingHeader::new(
            egui::RichText::new(theme::caption("GitHub token (private repository only)")).font(mono(10.5)).color(text_dim()),
        )
        .default_open(self.updater.has_token)
        .show(ui, |ui| {
            if self.updater.has_token {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Saved in the Keychain").font(sans(13.0)).color(text()));

                    if ui.small_button("Remove").clicked() {
                        update::forget_token();
                        self.updater.has_token = false;
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.updater.token_field)
                            .password(true)
                            .hint_text("github_pat_…")
                            .desired_width(300.0),
                    );

                    if ui.add_enabled(!self.updater.token_field.trim().is_empty(), egui::Button::new("Save")).clicked() {
                        match update::save_token(&self.updater.token_field) {
                            Ok(()) => {
                                self.updater.has_token = true;
                                self.updater.token_field.clear();
                                self.updater.check(&ctx, false);
                            }
                            Err(e) => self.say(format!("Couldn't save the token: {e}")),
                        }
                    }
                });
            }

            faint(ui, "A fine-grained token with read access to the repository's Contents. Kept in the macOS Keychain only.");
        });
    }
}
