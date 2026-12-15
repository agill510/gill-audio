//! The mixer: slim strips (the master first, then the inserts) with just a volume fader and a
//! meter, and a panel on the right for the track picked: its eight effect slots, pan, mute and solo.

use std::f32::consts::FRAC_PI_2;

use eframe::egui::{self, Align2, Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use gill_engine::gill_dsp::Kind;
use std::sync::Arc;

use gill_engine::{Command, EFFECT_SLOTS, MASTER};

use super::GillApp;
use crate::project::default_track_name;
use crate::theme::{self, *};
use crate::widgets::{chip, elide, gain_text, gain_to_db, inline_name, level_bar, meter_position, mini_slider, pan_text};

const STRIP_WIDTH: f32 = 62.0;
const STRIP_GAP: f32 = 4.0;
const MASTER_GAP: f32 = 14.0;
const NUMBER_HEIGHT: f32 = 26.0;
const NAME_HEIGHT: f32 = 118.0;
/// The panel on the right, for the track picked.
const PANEL_WIDTH: f32 = 300.0;
const SLOT_HEIGHT: f32 = 30.0;
const SLOT_GAP: f32 = 3.0;
/// Strips fill the height they're given, but no shorter than this.
const MIN_STRIP_HEIGHT: f32 = 400.0;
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
    Select(usize),
    /// Switches the send from the first track into the second on or off.
    ToggleSend(usize, usize),
    ToggleEffects(usize),
    Gain(usize, f32),
    Pan(usize, f32),
    Mute(usize),
    Solo(usize),
    /// Right-click: solo only this insert, or (when it already is) un-solo and unmute everything.
    SoloOnly(usize),
    Rename(usize, String),
    AddEffect(usize, usize, Kind),
    OpenEffect(usize, usize),
    Bypass(usize, usize),
    MoveEffect(usize, usize, isize),
    /// Picked up an effect to drag it to another slot.
    DragEffect(usize, usize),
    /// Dropped the effect being dragged on a slot (or nowhere: `None`).
    DropEffect(Option<usize>),
    RemoveEffect(usize, usize),
}

impl GillApp {
    pub(super) fn mixer_view(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        let area = ui.available_rect_before_wrap();
        let strips_rect = Rect::from_min_max(area.min, pos2(area.right() - PANEL_WIDTH - 16.0, area.bottom()));
        let panel_rect = Rect::from_min_max(pos2(area.right() - PANEL_WIDTH, area.top()), area.max);
        let mut actions = Vec::new();

        // The strips, scrolling sideways (room left under them for the scroll bar).
        let height = (strips_rect.height() - 16.0).max(MIN_STRIP_HEIGHT);
        ui.scope_builder(egui::UiBuilder::new().max_rect(strips_rect), |ui| {
            egui::ScrollArea::both().id_salt("mixer-strips").auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = STRIP_GAP;

                    for track in 0..self.project.mixer.len() {
                        self.mixer_strip(ui, track, height, &mut actions);

                        if track == MASTER {
                            ui.add_space(MASTER_GAP - STRIP_GAP);
                            let (line, _) = ui.allocate_exact_size(vec2(1.0, height), Sense::hover());
                            ui.painter().vline(line.center().x, line.y_range(), Stroke::new(1.0, theme::line()));
                            ui.add_space(MASTER_GAP - STRIP_GAP);
                        }
                    }
                });
            });
        });

        ui.scope_builder(egui::UiBuilder::new().max_rect(panel_rect), |ui| self.track_panel(ui, panel_rect, &mut actions));
        ui.allocate_rect(area, Sense::hover());

        for action in actions {
            self.apply_mixer(action);
        }
    }

    pub(super) fn apply_mixer(&mut self, action: MixerAction) {
        match action {
            MixerAction::Select(track) => self.selected_track = track,
            MixerAction::ToggleSend(from, to) => {
                let on = !self.project.routing.sends_to(from, to);

                match self.project.routing.with_send(from, to, on) {
                    Some(routing) => {
                        self.project.routing = routing.clone();
                        self.send(Command::SetRouting(Arc::new(routing)));
                    }
                    None => {
                        let (a, b) = (&self.project.mixer[to].name, &self.project.mixer[from].name);
                        self.say(format!("{a} already plays into {b}: sending {b} to {a} would loop back round."));
                    }
                }
            }
            MixerAction::ToggleEffects(track) => {
                let on = !self.project.mixer[track].effects_on;
                self.project.mixer[track].effects_on = on;
                self.send(Command::SetTrackEffectsOn { track, on });
            }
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
            MixerAction::SoloOnly(track) => {
                let only = self.project.mixer.iter().enumerate().all(|(i, t)| t.solo == (i == track));

                for i in 0..self.project.mixer.len() {
                    let (solo, muted) =
                        if only { (false, false) } else { (i == track, if i == track { false } else { self.project.mixer[i].muted }) };

                    if self.project.mixer[i].solo != solo {
                        self.project.mixer[i].solo = solo;
                        self.send(Command::SetTrackSolo { track: i, solo });
                    }

                    if self.project.mixer[i].muted != muted {
                        self.project.mixer[i].muted = muted;
                        self.send(Command::SetTrackMute { track: i, muted });
                    }
                }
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
            MixerAction::DragEffect(track, slot) => self.fx_drag = Some((track, slot)),
            MixerAction::DropEffect(target) => {
                if let (Some((track, from)), Some(to)) = (self.fx_drag.take(), target) {
                    // Moved one place at a time: the effects in between shift over, keeping their order.
                    let mut at = from;

                    while at != to {
                        let by = if to > at { 1 } else { -1 };
                        self.apply_mixer(MixerAction::MoveEffect(track, at, by));
                        at = (at as isize + by) as usize;
                    }
                }
            }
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

                if self.settings.open_effect_windows {
                    self.open_effect(track, slot);
                }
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

    /// One track's strip: number, name (sideways, as in FL Studio), the volume fader and the meter.
    /// Click it to show the track in the panel.
    fn mixer_strip(&mut self, ui: &mut egui::Ui, index: usize, height: f32, actions: &mut Vec<MixerAction>) {
        let (strip, strip_response) = ui.allocate_exact_size(vec2(STRIP_WIDTH, height), Sense::click());
        let painter = ui.painter_at(strip.expand(2.0));
        let id = ui.scope_id().with(("strip", index));
        let track = &self.project.mixer[index];
        let master = index == MASTER;
        let selected = self.selected_track == index;
        let used = master || self.project.channels.iter().any(|c| c.route == index) || self.project.tracks.iter().any(|t| t.route == index);
        let silent = track.muted || (!master && !track.solo && self.project.mixer.iter().any(|t| t.solo));

        painter.rect_filled(strip, CornerRadius::same(RADIUS), if selected { raised() } else { panel() });
        painter.rect_stroke(
            strip,
            CornerRadius::same(RADIUS),
            Stroke::new(if selected { 1.5 } else { 1.0 }, if selected { accent() } else { line() }),
            StrokeKind::Inside,
        );

        if strip_response.clicked() {
            actions.push(MixerAction::Select(index));
        }

        if strip_response.secondary_clicked() && !master {
            actions.push(MixerAction::SoloOnly(index));
        }

        strip_response.on_hover_text(format!("{}\nClick to see its effects · right-click to solo (again to hear all)", track.name));

        // Number, and whether it's muted or soloed.
        let number_rect = Rect::from_min_size(strip.min, vec2(strip.width(), NUMBER_HEIGHT));
        painter.text(
            number_rect.center(),
            Align2::CENTER_CENTER,
            if master { "M".into() } else { format!("{index}") },
            mono_bold(11.0),
            if selected || master { accent_bright() } else { text_dim() },
        );

        if track.solo || track.muted {
            let badge = Rect::from_center_size(pos2(strip.right() - 9.0, number_rect.center().y), vec2(12.0, 12.0));
            painter.rect_filled(badge, CornerRadius::same(3), if track.solo { accent() } else { line_bright() });
            painter.text(badge.center(), Align2::CENTER_CENTER, if track.solo { "S" } else { "M" }, mono_bold(8.5), background());
        }

        // The name, reading upward.
        let name_rect = Rect::from_min_size(pos2(strip.left(), number_rect.bottom()), vec2(strip.width(), NAME_HEIGHT));
        let galley = ui.fonts_mut(|f| {
            f.layout_no_wrap(
                elide(&track.name, 14),
                sans_medium(13.0),
                if silent {
                    text_faint()
                } else if used {
                    text()
                } else {
                    text_dim()
                },
            )
        });
        let anchor = pos2(name_rect.center().x - galley.size().y * 0.5, name_rect.bottom() - 6.0);
        painter.add(egui::epaint::TextShape::new(anchor, galley, text()).with_angle(-FRAC_PI_2));
        painter.hline(strip.x_range().shrink(8.0), name_rect.bottom() + 4.0, Stroke::new(1.0, line()));

        // Volume fader and meter.
        let fader_area =
            Rect::from_min_max(pos2(strip.left() + 6.0, name_rect.bottom() + 16.0), pos2(strip.right() - 6.0, strip.bottom() - 62.0));
        let fader_track =
            Rect::from_center_size(pos2(fader_area.left() + 14.0, fader_area.center().y), vec2(4.0, fader_area.height() - 12.0));
        let response = ui.interact(
            Rect::from_center_size(fader_track.center(), vec2(28.0, fader_area.height())),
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

        if response.drag_started() || response.clicked() {
            actions.push(MixerAction::Select(index));
        }

        let gain = fader_gain(position);
        let active = response.hovered() || response.dragged();
        painter.rect_filled(fader_track, CornerRadius::same(2), line_bright());
        let unity = fader_track.bottom() - fader_track.height() * fader_position(1.0);
        painter.hline(fader_track.x_range().expand(6.0), unity, Stroke::new(1.0, text_faint()));
        let handle_y = fader_track.bottom() - fader_track.height() * position;
        painter.rect_filled(
            Rect::from_min_max(pos2(fader_track.left(), handle_y), fader_track.max),
            CornerRadius::same(2),
            if silent {
                text_faint()
            } else if active {
                volume_bright()
            } else {
                volume()
            },
        );
        let handle = Rect::from_center_size(pos2(fader_track.center().x, handle_y), vec2(22.0, 11.0));
        painter.rect_filled(handle, CornerRadius::same(3), if active { text() } else { text_dim().gamma_multiply(1.3) });
        painter.hline(handle.x_range().shrink(5.0), handle.center().y, Stroke::new(1.0, panel()));
        response.on_hover_text(format!("Volume {}\nDrag · Shift for fine · double-click for 0 dB", gain_text(gain)));

        // The meter: both sides, after the fader.
        let meter = Rect::from_min_max(pos2(fader_area.right() - 16.0, fader_track.top()), pos2(fader_area.right(), fader_track.bottom()));
        let half = (meter.width() - 3.0) * 0.5;

        for (side, &level) in track.level.iter().enumerate() {
            let bar = Rect::from_min_size(pos2(meter.left() + side as f32 * (half + 3.0), meter.top()), vec2(half, meter.height()));
            let db = gain_to_db(level);
            level_bar(&painter, bar, meter_position(db), if db > 0.0 { warning() } else { accent() }, false);
        }

        painter.hline(meter.x_range().expand(2.0), meter.bottom() - meter.height() * meter_position(0.0), Stroke::new(1.0, text_faint()));
        let db = gain_to_db(gain);
        let short = if gain < 1e-4 { "\u{2212}\u{221e}".into() } else { format!("{db:+.1}").replace('-', "\u{2212}") };
        painter.text(pos2(strip.center().x, fader_area.bottom() + 12.0), Align2::CENTER_CENTER, short, mono(10.0), text_dim());

        // The send arrow, as in FL Studio: lit when the track picked plays into this one; click to
        // switch. The track picked shows where it starts from instead.
        let from = self.selected_track;
        let arrow_rect = Rect::from_center_size(pos2(strip.center().x, strip.bottom() - 20.0), vec2(34.0, 26.0));
        let c = arrow_rect.center();

        if from == index {
            if !master {
                let down = vec![pos2(c.x - 6.0, c.y - 4.0), pos2(c.x + 6.0, c.y - 4.0), pos2(c.x, c.y + 5.0)];
                painter.add(egui::Shape::convex_polygon(down, accent_bright(), Stroke::NONE));
            }
        } else if from != MASTER {
            let on = self.project.routing.sends_to(from, index);
            let response = ui.interact(arrow_rect, id.with("send"), Sense::click());
            let hovered = response.hovered();

            if hovered {
                painter.rect_filled(arrow_rect, CornerRadius::same(4), raised());
            }

            let up = vec![pos2(c.x - 7.0, c.y + 5.0), pos2(c.x + 7.0, c.y + 5.0), pos2(c.x, c.y - 6.0)];
            let (fill, stroke) = if on {
                (accent(), Stroke::NONE)
            } else {
                (Color32::TRANSPARENT, Stroke::new(1.2, if hovered { text_dim() } else { line_bright() }))
            };
            painter.add(egui::Shape::convex_polygon(up, fill, stroke));
            let from_name = &self.project.mixer[from].name;
            let text = if on {
                format!("{from_name} plays into {}: click to stop", track.name)
            } else {
                format!("Click to send {from_name} into {}", track.name)
            };

            if response.on_hover_text(text).clicked() {
                actions.push(MixerAction::ToggleSend(from, index));
            }
        }
    }

    /// The track picked: its name, effect slots, pan, mute and solo, and what plays through it.
    fn track_panel(&mut self, ui: &mut egui::Ui, rect: Rect, actions: &mut Vec<MixerAction>) {
        let index = self.selected_track.min(self.project.mixer.len() - 1);
        let painter = ui.painter_at(rect.expand(1.0));
        painter.rect_filled(rect, CornerRadius::same(10), panel());
        painter.rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, line_bright()), StrokeKind::Inside);
        let inner = rect.shrink(16.0);
        let master = index == MASTER;
        let mut y = inner.top();

        // Which track, the presets, and its name (hover and click to rename).
        let place = if master { "MIXER · MASTER".to_owned() } else { format!("MIXER · INSERT {index}") };
        painter.text(pos2(inner.left(), y + 9.0), Align2::LEFT_CENTER, place, mono(10.5), text_dim());
        let presets_row = Rect::from_min_max(pos2(inner.left() + 120.0, y - 4.0), pos2(inner.right(), y + 24.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(presets_row).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            self.insert_presets_button(ui, index);
        });
        y += 24.0;
        let name_rect = Rect::from_min_size(pos2(inner.left() - 6.0, y), vec2(inner.width() + 6.0, 30.0));
        let full_name = self.project.mixer[index].name.clone();

        if let Some(name) = inline_name(ui, name_rect, ui.scope_id().with(("panel-name", index)), &full_name, sans_semibold(18.0), text()) {
            actions.push(MixerAction::Rename(index, name));
        }

        y += 40.0;

        // Effect slots, with the switch for all of them.
        let effects_on = self.project.mixer[index].effects_on;
        painter.text(pos2(inner.left(), y + 12.0), Align2::LEFT_CENTER, theme::caption("Effects"), mono(10.5), text_dim());
        let switch_row = Rect::from_min_max(pos2(inner.left() + 80.0, y), pos2(inner.right(), y + 26.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(switch_row).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            let label = if effects_on { "FX ON" } else { "FX OFF" };

            if chip(ui, label, effects_on).on_hover_text("Switch all this track's effects on or off").clicked() {
                actions.push(MixerAction::ToggleEffects(index));
            }
        });
        y += 34.0;

        let mut slot_rects = [Rect::NOTHING; EFFECT_SLOTS];

        for (slot, slot_rect) in slot_rects.iter_mut().enumerate() {
            *slot_rect = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), SLOT_HEIGHT));
            self.effect_slot(ui, &painter, *slot_rect, ui.scope_id().with(("slot", index, slot)), index, slot, actions);
            y += SLOT_HEIGHT + SLOT_GAP;
        }

        // Dragging an effect: show where it lands, and move it there on release.
        if let Some((track, from)) = self.fx_drag
            && track == index
        {
            let pointer = ui.input(|i| i.pointer.interact_pos());
            let target = pointer.and_then(|p| slot_rects.iter().position(|r| r.expand2(vec2(8.0, SLOT_GAP)).contains(p)));

            if let Some(to) = target.filter(|&to| to != from) {
                painter.rect_stroke(
                    slot_rects[to].expand(1.0),
                    CornerRadius::same(6),
                    Stroke::new(2.0, accent_bright()),
                    StrokeKind::Outside,
                );
            }

            if let (Some(p), Some(effect)) = (pointer, &self.project.mixer[track].effects[from]) {
                let ghost = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("fx-ghost")));
                let rect = Rect::from_min_size(p + vec2(12.0, -14.0), vec2(170.0, 28.0));
                ghost.rect_filled(rect, CornerRadius::same(5), accent_deep());
                ghost.rect_stroke(rect, CornerRadius::same(5), Stroke::new(1.0, accent()), StrokeKind::Inside);
                ghost.text(rect.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, effect.kind.name(), sans_medium(13.0), text());
            }

            if !ui.input(|i| i.pointer.primary_down()) {
                actions.push(MixerAction::DropEffect(target));
            }
        }

        y += 12.0;
        painter.hline(inner.x_range(), y, Stroke::new(1.0, line()));
        y += 14.0;

        // Pan.
        let track = &self.project.mixer[index];
        painter.text(pos2(inner.left(), y + 10.0), Align2::LEFT_CENTER, theme::caption("Pan"), mono(10.5), text_dim());
        let pan_rect = Rect::from_min_size(pos2(inner.left() + 44.0, y), vec2(inner.width() - 44.0, 20.0));

        if let Some(pan) =
            mini_slider(ui, &painter, pan_rect, ui.scope_id().with(("pan", index)), track.pan, -1.0..=1.0, 0.0, true, pan_text)
        {
            actions.push(MixerAction::Pan(index, pan));
        }

        y += 34.0;

        // Mute and solo.
        let (muted, solo) = (track.muted, track.solo);
        let row = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 28.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            if chip(ui, "MUTE", muted).on_hover_text("Silence this track").clicked() {
                actions.push(MixerAction::Mute(index));
            }

            if !master && chip(ui, "SOLO", solo).on_hover_text("Hear only this insert").clicked() {
                actions.push(MixerAction::Solo(index));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(gain_text(track.gain)).font(mono(10.5)).color(text_dim()));
            });
        });
        y += 44.0;

        // Where it plays to.
        let output = if master {
            "Output: your speakers".to_owned()
        } else {
            let names: Vec<&str> = self.project.routing.sends(index).iter().map(|&t| self.project.mixer[t].name.as_str()).collect();

            if names.is_empty() { "Output: nowhere (silent)".to_owned() } else { format!("Output: {}", names.join(", ")) }
        };

        if y + 14.0 < inner.bottom() {
            painter.text(pos2(inner.left(), y + 7.0), Align2::LEFT_CENTER, elide(&output, 40), mono(10.5), text_dim());
        }

        y += 20.0;

        // What plays through it.
        let sources: Vec<&str> = if master {
            vec!["every insert"]
        } else {
            self.project
                .channels
                .iter()
                .filter(|c| c.route == index)
                .map(|c| c.name.as_str())
                .chain(self.project.tracks.iter().filter(|t| t.route == index).map(|t| t.name.as_str()))
                .chain(
                    self.project
                        .mixer
                        .iter()
                        .enumerate()
                        .filter(|(t, _)| self.project.routing.sends_to(*t, index))
                        .map(|(_, t)| t.name.as_str()),
                )
                .collect()
        };
        let text = if sources.is_empty() { "Nothing plays through it yet".to_owned() } else { format!("From: {}", sources.join(", ")) };

        if y + 14.0 < inner.bottom() {
            painter.text(pos2(inner.left(), y + 7.0), Align2::LEFT_CENTER, elide(&text, 40), mono(10.5), text_faint());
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
            painter.rect_filled(rect, CornerRadius::same(5), if hovered { raised() } else { background() });
            painter.rect_stroke(
                rect,
                CornerRadius::same(5),
                Stroke::new(1.0, if hovered { line_bright() } else { line() }),
                StrokeKind::Inside,
            );
            painter.text(pos2(rect.left() + 12.0, rect.center().y), Align2::LEFT_CENTER, format!("{}", slot + 1), mono(10.5), text_faint());
            painter.text(
                pos2(rect.left() + 32.0, rect.center().y),
                Align2::LEFT_CENTER,
                if hovered { "+ Add effect" } else { "Empty" },
                sans(13.0),
                if hovered { text_dim() } else { text_faint() },
            );

            egui::Popup::menu(&response).show(|ui| {
                ui.label(egui::RichText::new(theme::caption("Add effect")).font(mono(10.5)).color(text_dim()));

                for kind in Kind::ALL {
                    if ui.button(kind.name()).clicked() {
                        actions.push(MixerAction::AddEffect(track, slot, kind));
                    }
                }
            });
            return;
        };

        let open = self.open_effects.contains(&(track, slot));
        let response = ui.interact(rect, id.with("drag"), Sense::click_and_drag());
        let hovered = response.hovered();

        if response.drag_started() {
            actions.push(MixerAction::DragEffect(track, slot));
        }

        // Off when bypassed, or when the track's effects are all switched off.
        let off = effect.bypassed || !self.project.mixer[track].effects_on;
        painter.rect_filled(
            rect,
            CornerRadius::same(5),
            if open {
                accent_deep()
            } else if hovered {
                raised()
            } else {
                background()
            },
        );
        painter.rect_stroke(rect, CornerRadius::same(5), Stroke::new(1.0, if open { accent() } else { line_bright() }), StrokeKind::Inside);
        painter.text(pos2(rect.left() + 12.0, rect.center().y), Align2::LEFT_CENTER, format!("{}", slot + 1), mono(10.5), text_dim());
        painter.text(
            pos2(rect.left() + 32.0, rect.center().y),
            Align2::LEFT_CENTER,
            effect.kind.name(),
            sans_medium(13.5),
            if off { text_faint() } else { text() },
        );

        // The light on the right switches the effect on and off.
        let light = Rect::from_min_max(pos2(rect.right() - 30.0, rect.top()), rect.max);
        let light_response = ui.interact(light, id.with("light"), Sense::click());
        let lit = !effect.bypassed;
        let lit_shown = !off;
        painter.circle_filled(
            light.center(),
            5.0,
            if lit_shown {
                accent_bright()
            } else if lit {
                text_faint()
            } else {
                line_bright()
            },
        );

        if lit_shown {
            painter.circle_filled(light.center(), 9.0, accent().gamma_multiply(0.18));
        }

        if light_response.on_hover_text(if lit { "On: click to bypass" } else { "Bypassed: click to switch on" }).clicked() {
            actions.push(MixerAction::Bypass(track, slot));
        }

        if response.clicked() {
            actions.push(MixerAction::OpenEffect(track, slot));
        }

        let bypassed = effect.bypassed;
        response.on_hover_text("Click to open · drag to reorder · right-click for more").context_menu(|ui| {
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
