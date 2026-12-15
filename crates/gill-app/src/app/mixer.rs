//! The mixer: a strip per track (the master first, then the inserts), each with eight effect slots,
//! pan, a fader with its meter, and mute and solo.

use eframe::egui::{self, Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use gill_engine::gill_dsp::Kind;
use gill_engine::{Command, EFFECT_SLOTS, MASTER};

use super::GillApp;
use crate::project::default_track_name;
use crate::theme::{self, *};
use crate::widgets::{elide, gain_text, gain_to_db, level_bar, meter_position, mini_slider, pan_text};

const STRIP_WIDTH: f32 = 96.0;
const STRIP_GAP: f32 = 6.0;
const MASTER_GAP: f32 = 18.0;
const NAME_HEIGHT: f32 = 40.0;
const SLOT_HEIGHT: f32 = 24.0;
const SLOT_GAP: f32 = 3.0;
/// Strips fill the height they're given, but no shorter than this.
const MIN_STRIP_HEIGHT: f32 = 480.0;
/// The fader's top: about +3 dB.
const MAX_GAIN: f32 = 1.4125;

/// The fader's travel (0..1) for a gain, and back: a cube law, so most of the travel is where the
/// ear notices it.
fn fader_position(gain: f32) -> f32 {
    (gain / MAX_GAIN).max(0.0).cbrt().min(1.0)
}

fn fader_gain(position: f32) -> f32 {
    MAX_GAIN * position.clamp(0.0, 1.0).powi(3)
}

/// Something the user did in the mixer, applied once drawing is done.
pub(super) enum MixerAction {
    Gain(usize, f32),
    Pan(usize, f32),
    Mute(usize),
    Solo(usize),
    Rename(usize, String),
    AddEffect(usize, usize, Kind),
    OpenEffect(usize, usize),
    Bypass(usize, usize),
    MoveEffect(usize, usize, isize),
    RemoveEffect(usize, usize),
}

impl GillApp {
    pub(super) fn mixer_view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(theme::caption("Mixer")).font(mono(11.0)).color(TEXT_DIM));
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new("Channels play through their insert; every insert plays into the master.")
                    .font(sans(13.0))
                    .color(TEXT_FAINT),
            );
        });
        ui.add_space(12.0);

        let mut actions = Vec::new();
        // Room left for the horizontal scroll bar under the strips.
        let height = (ui.available_height() - 16.0).max(MIN_STRIP_HEIGHT);
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = STRIP_GAP;

                for track in 0..self.project.mixer.len() {
                    self.mixer_strip(ui, track, height, &mut actions);

                    if track == MASTER {
                        ui.add_space(MASTER_GAP - STRIP_GAP);
                        let (line, _) = ui.allocate_exact_size(vec2(1.0, height), Sense::hover());
                        ui.painter().vline(line.center().x, line.y_range(), Stroke::new(1.0, LINE));
                        ui.add_space(MASTER_GAP - STRIP_GAP);
                    }
                }
            });
        });

        for action in actions {
            self.apply_mixer(action);
        }
    }

    pub(super) fn apply_mixer(&mut self, action: MixerAction) {
        match action {
            MixerAction::Gain(track, gain) => {
                self.project.mixer[track].gain = gain;
                self.send(Command::SetTrackGain { track, gain });
            }
            MixerAction::Pan(track, pan) => {
                self.project.mixer[track].pan = pan;
                self.send(Command::SetTrackPan { track, pan });
            }
            MixerAction::Mute(track) => {
                let muted = !self.project.mixer[track].muted;
                self.project.mixer[track].muted = muted;
                self.send(Command::SetTrackMute { track, muted });
            }
            MixerAction::Solo(track) => {
                let solo = !self.project.mixer[track].solo;
                self.project.mixer[track].solo = solo;
                self.send(Command::SetTrackSolo { track, solo });
            }
            MixerAction::Rename(track, name) => {
                let t = &mut self.project.mixer[track];
                t.named = !name.trim().is_empty();
                t.name = if t.named { name } else { default_track_name(track) };
            }
            MixerAction::AddEffect(track, slot, kind) => self.set_effect(track, slot, Some(kind)),
            MixerAction::OpenEffect(track, slot) => self.open_effect(track, slot),
            MixerAction::Bypass(track, slot) => {
                if let Some(effect) = self.project.mixer[track].effects[slot].as_mut() {
                    effect.bypassed = !effect.bypassed;
                    let bypassed = effect.bypassed;
                    self.send(Command::SetEffectBypass { track, slot, bypassed });
                }
            }
            MixerAction::MoveEffect(track, slot, by) => {
                let other = slot as isize + by;

                if (0..EFFECT_SLOTS as isize).contains(&other) {
                    let other = other as usize;
                    self.project.mixer[track].effects.swap(slot, other);
                    self.send(Command::SwapEffects { track, a: slot, b: other });

                    // Open windows follow their effect.
                    for open in &mut self.open_effects {
                        if *open == (track, slot) {
                            *open = (track, other);
                        } else if *open == (track, other) {
                            *open = (track, slot);
                        }
                    }
                }
            }
            MixerAction::RemoveEffect(track, slot) => self.set_effect(track, slot, None),
        }
    }

    /// Puts a new effect in a slot (or empties it), and opens its window.
    pub(super) fn set_effect(&mut self, track: usize, slot: usize, kind: Option<Kind>) {
        self.open_effects.retain(|open| *open != (track, slot));

        match kind {
            Some(kind) => {
                let (ui, effect) = crate::project::EffectUi::create(kind, self.sample_rate());
                self.project.mixer[track].effects[slot] = Some(ui);
                self.send(Command::SetEffect { track, slot, effect: Some(effect) });
                self.open_effect(track, slot);
            }
            None => {
                self.project.mixer[track].effects[slot] = None;
                self.send(Command::SetEffect { track, slot, effect: None });
            }
        }
    }

    pub(super) fn open_effect(&mut self, track: usize, slot: usize) {
        // Brought to the front if it's open already.
        self.open_effects.retain(|open| *open != (track, slot));
        self.open_effects.push((track, slot));
        self.focus_effect = Some((track, slot));
    }

    fn mixer_strip(&mut self, ui: &mut egui::Ui, index: usize, height: f32, actions: &mut Vec<MixerAction>) {
        let (strip, _) = ui.allocate_exact_size(vec2(STRIP_WIDTH, height), Sense::hover());
        let painter = ui.painter_at(strip.expand(2.0));
        let id = ui.scope_id().with(("strip", index));
        let track = &self.project.mixer[index];
        let master = index == MASTER;
        let used = master || self.project.channels.iter().any(|c| c.route == index) || self.project.tracks.iter().any(|t| t.route == index);
        painter.rect_filled(strip, CornerRadius::same(RADIUS), PANEL);
        painter.rect_stroke(
            strip,
            CornerRadius::same(RADIUS),
            Stroke::new(1.0, if master { LINE_BRIGHT } else { LINE }),
            StrokeKind::Inside,
        );
        let inner = strip.shrink(8.0);
        let mut y = inner.top();

        // Name and number; right-click to rename.
        let name_rect = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), NAME_HEIGHT));
        let response = ui.interact(name_rect, id.with("name"), Sense::click());
        painter.text(
            pos2(name_rect.left(), name_rect.top() + 8.0),
            Align2::LEFT_CENTER,
            if master { "M".into() } else { format!("{index}") },
            mono_bold(10.5),
            if master { ACCENT } else { TEXT_FAINT },
        );
        painter.text(
            pos2(name_rect.left(), name_rect.top() + 27.0),
            Align2::LEFT_CENTER,
            elide(&track.name, 11),
            sans_medium(13.0),
            if used { TEXT } else { TEXT_DIM },
        );
        let full_name = track.name.clone();
        response.on_hover_text(format!("{full_name}\nRight-click to rename")).context_menu(|ui| {
            let mut name = full_name.clone();
            ui.label(egui::RichText::new(theme::caption("Name")).font(mono(10.5)).color(TEXT_DIM));

            if ui.add(egui::TextEdit::singleline(&mut name).desired_width(160.0)).changed() {
                actions.push(MixerAction::Rename(index, name));
            }
        });
        y += NAME_HEIGHT + 6.0;

        // Effect slots.
        for slot in 0..EFFECT_SLOTS {
            let rect = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), SLOT_HEIGHT));
            self.effect_slot(ui, &painter, rect, id.with(("slot", slot)), index, slot, actions);
            y += SLOT_HEIGHT + SLOT_GAP;
        }

        y += 10.0;
        let track = &self.project.mixer[index];

        // Pan.
        let pan_rect = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 20.0));

        if let Some(pan) = mini_slider(ui, &painter, pan_rect, id.with("pan"), track.pan, -1.0..=1.0, 0.0, true, pan_text) {
            actions.push(MixerAction::Pan(index, pan));
        }

        y += 30.0;

        // Fader and meter.
        let bottom_space = 26.0 + 10.0 + 18.0 + 8.0;
        let fader_area = Rect::from_min_max(pos2(inner.left(), y), pos2(inner.right(), inner.bottom() - bottom_space));
        let fader_track =
            Rect::from_center_size(pos2(fader_area.left() + 22.0, fader_area.center().y), vec2(4.0, fader_area.height() - 16.0));
        let response = ui.interact(
            Rect::from_center_size(fader_track.center(), vec2(36.0, fader_area.height())),
            id.with("fader"),
            Sense::click_and_drag(),
        );
        let mut position = fader_position(track.gain);

        if response.dragged() {
            let fine = ui.input(|i| i.modifiers.shift);
            position = (position - response.drag_delta().y / fader_track.height() * if fine { 0.2 } else { 1.0 }).clamp(0.0, 1.0);
            actions.push(MixerAction::Gain(index, fader_gain(position)));
        }

        if response.double_clicked() {
            position = fader_position(1.0);
            actions.push(MixerAction::Gain(index, 1.0));
        }

        let gain = fader_gain(position);
        let active = response.hovered() || response.dragged();
        painter.rect_filled(fader_track, CornerRadius::same(2), LINE_BRIGHT);
        let unity = fader_track.bottom() - fader_track.height() * fader_position(1.0);
        painter.hline(fader_track.x_range().expand(7.0), unity, Stroke::new(1.0, TEXT_FAINT));
        let handle_y = fader_track.bottom() - fader_track.height() * position;
        painter.rect_filled(
            Rect::from_min_max(pos2(fader_track.left(), handle_y), fader_track.max),
            CornerRadius::same(2),
            if active { ACCENT_BRIGHT } else { ACCENT },
        );
        let handle = Rect::from_center_size(pos2(fader_track.center().x, handle_y), vec2(30.0, 12.0));
        painter.rect_filled(handle, CornerRadius::same(3), if active { TEXT } else { theme::TEXT_DIM.gamma_multiply(1.3) });
        painter.hline(handle.x_range().shrink(6.0), handle.center().y, Stroke::new(1.0, PANEL));
        response.on_hover_text(format!("{}\nDrag · Shift for fine · double-click for 0 dB", gain_text(gain)));

        // The meter: both sides, after the fader.
        let meter =
            Rect::from_min_max(pos2(fader_area.right() - 26.0, fader_track.top()), pos2(fader_area.right() - 4.0, fader_track.bottom()));
        let half = (meter.width() - 4.0) * 0.5;

        for side in 0..2 {
            let bar = Rect::from_min_size(pos2(meter.left() + side as f32 * (half + 4.0), meter.top()), vec2(half, meter.height()));
            let level = track.level[side];
            let db = gain_to_db(level);
            level_bar(&painter, bar, meter_position(db), if db > 0.0 { WARNING } else { ACCENT }, false);
        }

        // 0 dB on the meter.
        let zero = meter.bottom() - meter.height() * meter_position(0.0);
        painter.hline(meter.x_range().expand(2.0), zero, Stroke::new(1.0, TEXT_FAINT));
        y = fader_area.bottom() + 8.0;

        painter.text(pos2(inner.center().x, y + 9.0), Align2::CENTER_CENTER, gain_text(gain), mono(10.5), TEXT_DIM);
        y += 28.0;

        // Mute and solo.
        let half = (inner.width() - 6.0) * 0.5;
        let mute = Rect::from_min_size(pos2(inner.left(), y), vec2(half, 26.0));
        let solo = Rect::from_min_size(pos2(inner.left() + half + 6.0, y), vec2(half, 26.0));

        if small_toggle(ui, &painter, mute, id.with("mute"), "M", track.muted).on_hover_text("Mute").clicked() {
            actions.push(MixerAction::Mute(index));
        }

        if !master
            && small_toggle(ui, &painter, solo, id.with("solo"), "S", track.solo).on_hover_text("Solo: hear only this insert").clicked()
        {
            actions.push(MixerAction::Solo(index));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn effect_slot(
        &self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        rect: Rect,
        id: egui::Id,
        track: usize,
        slot: usize,
        actions: &mut Vec<MixerAction>,
    ) {
        let response = ui.interact(rect, id, Sense::click());
        let hovered = response.hovered();

        let Some(effect) = &self.project.mixer[track].effects[slot] else {
            painter.rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.0, if hovered { LINE_BRIGHT } else { LINE }),
                StrokeKind::Inside,
            );

            if hovered {
                painter.text(rect.center(), Align2::CENTER_CENTER, "+", sans_medium(14.0), TEXT_DIM);
            }

            egui::Popup::menu(&response).show(|ui| {
                ui.label(egui::RichText::new(theme::caption("Add effect")).font(mono(10.5)).color(TEXT_DIM));

                for kind in Kind::ALL {
                    if ui.button(kind.name()).clicked() {
                        actions.push(MixerAction::AddEffect(track, slot, kind));
                    }
                }
            });
            response.on_hover_text("Add an effect");
            return;
        };

        let open = self.open_effects.contains(&(track, slot));
        painter.rect_filled(
            rect,
            CornerRadius::same(4),
            if open {
                ACCENT_DEEP
            } else if hovered {
                RAISED
            } else {
                BACKGROUND
            },
        );
        painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, if open { ACCENT } else { LINE_BRIGHT }), StrokeKind::Inside);

        // The light switches the effect on and off.
        let light = Rect::from_min_size(rect.min, vec2(20.0, rect.height()));
        let light_response = ui.interact(light, id.with("light"), Sense::click());
        painter.circle_filled(light.center(), 3.5, if effect.bypassed { TEXT_FAINT } else { ACCENT_BRIGHT });

        if light_response.on_hover_text(if effect.bypassed { "Off: click to switch on" } else { "On: click to bypass" }).clicked() {
            actions.push(MixerAction::Bypass(track, slot));
        }

        painter.text(
            pos2(rect.left() + 20.0, rect.center().y),
            Align2::LEFT_CENTER,
            effect.kind.short_name(),
            sans_medium(12.0),
            if effect.bypassed { TEXT_FAINT } else { TEXT },
        );

        if response.clicked() {
            actions.push(MixerAction::OpenEffect(track, slot));
        }

        let bypassed = effect.bypassed;
        response.on_hover_text("Click to open · right-click for more").context_menu(|ui| {
            if ui.button(if bypassed { "Switch on" } else { "Bypass" }).clicked() {
                actions.push(MixerAction::Bypass(track, slot));
            }

            if slot > 0 && ui.button("Move up").clicked() {
                actions.push(MixerAction::MoveEffect(track, slot, -1));
            }

            if slot + 1 < EFFECT_SLOTS && ui.button("Move down").clicked() {
                actions.push(MixerAction::MoveEffect(track, slot, 1));
            }

            ui.menu_button("Replace with", |ui| {
                for kind in Kind::ALL {
                    if ui.button(kind.name()).clicked() {
                        actions.push(MixerAction::AddEffect(track, slot, kind));
                    }
                }
            });

            if ui.button("Remove").clicked() {
                actions.push(MixerAction::RemoveEffect(track, slot));
            }
        });
    }
}

/// A small square toggle with a letter (mute, solo).
fn small_toggle(ui: &mut egui::Ui, painter: &egui::Painter, rect: Rect, id: egui::Id, label: &str, on: bool) -> egui::Response {
    let response = ui.interact(rect, id, Sense::click());
    let hovered = response.hovered();
    painter.rect_filled(
        rect,
        CornerRadius::same(4),
        if on {
            ACCENT_DEEP
        } else if hovered {
            RAISED
        } else {
            BACKGROUND
        },
    );
    painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, if on { ACCENT } else { LINE_BRIGHT }), StrokeKind::Inside);
    painter.text(rect.center(), Align2::CENTER_CENTER, label, mono_bold(11.0), if on { ACCENT_BRIGHT } else { TEXT_DIM });
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fader_law_round_trips_and_puts_unity_high() {
        for gain in [0.0, 0.1, 0.5, 1.0, MAX_GAIN] {
            assert!((fader_gain(fader_position(gain)) - gain).abs() < 1e-5);
        }

        assert!((0.85..0.95).contains(&fader_position(1.0)));
    }
}
