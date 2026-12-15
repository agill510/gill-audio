//! The channel rack: a row per channel, with the current pattern's steps.

use eframe::egui::{self, Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use gill_engine::engine::{PlayMode, STEPS_PER_BAR, STEPS_PER_BEAT};
use gill_engine::{Command, MASTER};

use super::GillApp;
use crate::project::{DEFAULT_GAIN, MixerTrackUi, default_track_name};
use crate::theme::{self, *};
use crate::widgets::{chip, elide, lerp_color, mini_slider, pan_text};

const ROW_HEIGHT: f32 = 34.0;
const ROW_GAP: f32 = 6.0;
const LIGHT_WIDTH: f32 = 18.0;
const NAME_WIDTH: f32 = 168.0;
const FADER_WIDTH: f32 = 64.0;
const PAN_WIDTH: f32 = 44.0;
const ROUTE_WIDTH: f32 = 38.0;
const STEP_WIDTH: f32 = 24.0;
const STEP_GAP: f32 = 3.0;
const GROUP_GAP: f32 = 9.0;

/// Something the user did in the rack, applied once drawing is done.
enum Action {
    Preview(usize),
    ToggleMute(usize),
    SetStep(usize, usize, bool),
    SetGain(usize, f32),
    SetPan(usize, f32),
    Replace(usize),
    Remove(usize),
    ToPlaylist(usize),
    Route(usize, usize),
    /// Hear only this channel (or, when it's already the only one, all of them again).
    Solo(usize),
}

impl GillApp {
    pub(super) fn channel_rack(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            // The pattern's name: hover and click to rename.
            let (name_rect, _) = ui.allocate_exact_size(vec2(170.0, 28.0), Sense::hover());
            let name = self.project.pattern().name.clone();

            if let Some(renamed) =
                crate::widgets::inline_name(ui, name_rect, ui.scope_id().with("pattern-name"), &name, sans_medium(14.0), text())
            {
                self.project.pattern_mut().name = renamed;
            }
            ui.add_space(14.0);

            // This pattern's length.
            for (bars, label) in [(1, "1 BAR"), (2, "2 BARS"), (4, "4 BARS")] {
                let steps = bars * STEPS_PER_BAR;

                if chip(ui, label, self.project.pattern().length == steps).clicked() && self.project.pattern().length != steps {
                    self.project.pattern_mut().length = steps;
                    self.song_dirty = true;
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("+ VSTs").on_hover_text("Add a VST instrument or effect").clicked() {
                    self.open_plugin_picker();
                }
            });
        });
        ui.add_space(10.0);

        if self.project.channels.is_empty() {
            // Takes the window's room (at least enough for the message), so it stays inside it.
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ui.available_height().max(110.0)), Sense::hover());
            let painter = ui.painter();
            painter.rect_stroke(rect.shrink(1.0), CornerRadius::same(10), Stroke::new(1.0, line()), StrokeKind::Inside);
            painter.text(rect.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, "Drop your samples here", sans_medium(18.0), text_dim());
            painter.text(
                rect.center() + vec2(0.0, 16.0),
                Align2::CENTER_CENTER,
                "kicks, snares, hats, 808s… from the browser on the left, or from Finder",
                sans(13.5),
                text_faint(),
            );
            return;
        }

        // The playhead shows while this pattern is what's playing.
        let playhead = match self.mode {
            PlayMode::Pattern(p) if self.playing && p == self.project.current_pattern => Some(self.output.handle.shared.step()),
            _ => None,
        };

        if !ui.input(|i| i.pointer.primary_down()) {
            self.painting = None;
        }

        let mut actions = Vec::new();
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            for index in 0..self.project.channels.len() {
                self.channel_row(ui, index, playhead, &mut actions);
                ui.add_space(ROW_GAP);
            }
        });

        let ctx = ui.ctx().clone();

        for action in actions {
            self.apply_rack(action, &ctx);
        }
    }

    fn apply_rack(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Preview(i) => self.send(Command::Preview { channel: i }),
            Action::ToggleMute(i) => {
                let muted = !self.project.channels[i].muted;
                self.project.channels[i].muted = muted;
                self.send(Command::SetChannelMute { channel: i, muted });
            }
            Action::SetStep(i, step, on) => {
                self.project.set_step(i, step, on);
                self.song_dirty = true;
            }
            Action::SetGain(i, gain) => {
                self.project.channels[i].gain = gain;
                self.send(Command::SetChannelGain { channel: i, gain });
            }
            Action::SetPan(i, pan) => {
                self.project.channels[i].pan = pan;
                self.send(Command::SetChannelPan { channel: i, pan });
            }
            Action::Replace(i) => self.pick_files(Some(i), ctx),
            Action::ToPlaylist(i) => {
                // The channel's sample becomes the playlist's brush: click to place it as audio clips.
                let sample = self.project.channels[i].sample.clone();
                self.playlist.brush = Some(crate::project::ClipKind::Audio(sample));
                self.show_window(super::View::Playlist);
            }
            Action::Solo(i) => {
                let muted: Vec<bool> = self.project.channels.iter().map(|c| c.muted).collect();

                for (channel, m) in crate::project::solo_flags(&muted, i).into_iter().enumerate() {
                    if self.project.channels[channel].muted != m {
                        self.project.channels[channel].muted = m;
                        self.send(Command::SetChannelMute { channel, muted: m });
                    }
                }
            }
            Action::Route(i, track) => {
                self.project.channels[i].route = track;
                self.send(Command::SetChannelRoute { channel: i, track });
            }
            Action::Remove(i) => {
                let route = self.project.channels[i].route;
                self.project.remove_channel(i);

                // An insert named after the channel goes back to its number once nothing plays through it.
                if route != MASTER && !self.project.mixer[route].named && self.project.channels.iter().all(|c| c.route != route) {
                    self.project.mixer[route].name = default_track_name(route);
                }

                self.send(Command::RemoveChannel { channel: i });
                self.song_dirty = true;
            }
        }
    }

    fn channel_row(&mut self, ui: &mut egui::Ui, index: usize, playhead: Option<usize>, actions: &mut Vec<Action>) {
        let steps = self.project.pattern().length;
        let groups = steps.div_ceil(STEPS_PER_BEAT);
        let grid_width = steps as f32 * (STEP_WIDTH + STEP_GAP) + (groups - 1) as f32 * (GROUP_GAP - STEP_GAP);
        let width = LIGHT_WIDTH + 8.0 + NAME_WIDTH + 12.0 + FADER_WIDTH + 10.0 + PAN_WIDTH + 10.0 + ROUTE_WIDTH + 18.0 + grid_width;
        let (row, _) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
        let painter = ui.painter_at(row.expand(2.0));
        let channel = &self.project.channels[index];
        let mut x = row.left();

        // Activity light: lights with each hit; click to mute.
        let light = Rect::from_min_size(pos2(x, row.top()), vec2(LIGHT_WIDTH, ROW_HEIGHT));
        let response = ui.interact(light, ui.scope_id().with(("light", index)), Sense::click());
        let lit =
            if channel.muted { text_faint().gamma_multiply(0.5) } else { lerp_color(line_bright(), accent_bright(), channel.level.sqrt()) };
        painter.circle_filled(light.center(), 5.0, lit);

        if channel.muted {
            painter.circle_stroke(light.center(), 5.0, Stroke::new(1.0, text_faint()));
        }

        if response.secondary_clicked() {
            actions.push(Action::Solo(index));
        }

        if response
            .on_hover_text(if channel.muted {
                "Muted: click to unmute · right-click to solo"
            } else {
                "Click to mute · right-click to hear only this one"
            })
            .clicked()
        {
            actions.push(Action::ToggleMute(index));
        }

        x += LIGHT_WIDTH + 8.0;

        // Name: click to hear it; right-click for more.
        let name_rect = Rect::from_min_size(pos2(x, row.top()), vec2(NAME_WIDTH, ROW_HEIGHT));
        let response = ui.interact(name_rect, ui.scope_id().with(("name", index)), Sense::click());
        let hovered = response.hovered();
        painter.rect_filled(name_rect, CornerRadius::same(RADIUS), if hovered { raised() } else { panel() });
        painter.rect_stroke(
            name_rect,
            CornerRadius::same(RADIUS),
            Stroke::new(1.0, if hovered { line_bright().gamma_multiply(1.4) } else { line() }),
            StrokeKind::Inside,
        );
        painter.text(
            pos2(name_rect.left() + 12.0, name_rect.center().y),
            Align2::LEFT_CENTER,
            elide(&channel.name, 21),
            sans_medium(13.5),
            if channel.muted { text_dim() } else { text() },
        );
        painter.text(
            pos2(name_rect.right() - 10.0, name_rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{}", index + 1),
            mono(10.0),
            text_faint(),
        );

        if response.clicked() {
            actions.push(Action::Preview(index));
        }

        let full_name = channel.name.clone();
        response.on_hover_text(format!("{full_name}\nClick to hear it · right-click for more")).context_menu(|ui| {
            if ui.button("Paint on the playlist").clicked() {
                actions.push(Action::ToPlaylist(index));
                ui.close();
            }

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
        let channel = &self.project.channels[index];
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

        x += PAN_WIDTH + 10.0;

        // The mixer track it plays through: click to choose.
        let route_rect = Rect::from_min_size(pos2(x, row.top() + 4.0), vec2(ROUTE_WIDTH, ROW_HEIGHT - 8.0));
        let route = self.project.channels[index].route;
        let response = ui.interact(route_rect, ui.scope_id().with(("route", index)), Sense::click());
        painter.rect_filled(route_rect, CornerRadius::same(4), if response.hovered() { raised() } else { background() });
        painter.rect_stroke(route_rect, CornerRadius::same(4), Stroke::new(1.0, line_bright()), StrokeKind::Inside);
        painter.text(
            route_rect.center(),
            Align2::CENTER_CENTER,
            if route == MASTER { "M".into() } else { format!("{route}") },
            mono_bold(11.0),
            if route == MASTER { text_dim() } else { accent_bright() },
        );
        route_menu(&response, &self.project.mixer, route, |track| actions.push(Action::Route(index, track)));
        response.on_hover_text(format!("Plays through: {}\nClick to choose a mixer track", self.project.mixer[route].name));
        x += ROUTE_WIDTH + 18.0;

        // Steps, in groups of four (a beat), alternate beats a shade apart.
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let pressed = ui.input(|i| i.pointer.primary_pressed());

        for step in 0..steps {
            if step > 0 && step.is_multiple_of(STEPS_PER_BEAT) {
                x += GROUP_GAP - STEP_GAP;
            }

            let rect = Rect::from_min_size(pos2(x, row.top()), vec2(STEP_WIDTH, ROW_HEIGHT));
            let response = ui.interact(rect, ui.scope_id().with(("step", index, step)), Sense::click_and_drag());
            let on = self.project.pattern().steps.get(index).is_some_and(|row| row[step]);
            let beat = (step / STEPS_PER_BEAT).is_multiple_of(2);
            let current = playhead == Some(step);

            let fill = if on {
                if current { accent_bright() } else { accent() }
            } else if response.hovered() {
                raised()
            } else if beat {
                panel()
            } else {
                well()
            };

            painter.rect_filled(rect, CornerRadius::same(4), fill);

            if current {
                painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.5, accent_bright()), StrokeKind::Inside);
            } else if !on {
                painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, line()), StrokeKind::Inside);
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

/// A menu of the mixer's tracks, opened by clicking `response`; `choose` gets the one picked.
pub(super) fn route_menu(response: &egui::Response, mixer: &[MixerTrackUi], current: usize, mut choose: impl FnMut(usize)) {
    egui::Popup::menu(response).show(|ui| {
        ui.label(egui::RichText::new(theme::caption("Play through")).font(mono(10.5)).color(text_dim()));
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for (i, track) in mixer.iter().enumerate() {
                let label = if i == MASTER { track.name.clone() } else { format!("{i:>2}  {}", track.name) };

                if ui.selectable_label(i == current, label).clicked() {
                    choose(i);
                    ui.close();
                }
            }
        });
    });
}
