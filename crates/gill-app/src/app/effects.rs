//! The effects' windows, in the Gill plugins' style: a wordmark, a display where the effect has one
//! (the EQ's curve, the compressor's and limiter's meters), then its controls.

use std::sync::Arc;

use eframe::egui::{self, Align2, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use gill_engine::Command;
use gill_engine::gill_dsp::convolver::{self, PreparedIr};
use gill_engine::gill_dsp::{Kind, ParamInfo, Unit, compressor, delay, eq, tune};

use super::{GillApp, Loaded};
use crate::project::EffectUi;
use crate::theme::{self, *};
use crate::widgets::{chip, knob, level_bar, meter_position};

/// Something done in an effect window, applied once drawing is done.
enum Action {
    Param(usize, f32),
    /// Shows another EQ band's controls.
    PickBand(usize),
    Bypass,
    Reset,
    LoadIr,
}

/// The EQ's bands: name, and the indices of its switch, frequency, gain, Q and slope.
struct Band {
    name: &'static str,
    on: usize,
    freq: usize,
    gain: Option<usize>,
    q: Option<usize>,
    slope: Option<usize>,
}

const fn gain_band(name: &'static str, first: usize) -> Band {
    Band { name, on: first, freq: first + 1, gain: Some(first + 2), q: Some(first + 3), slope: None }
}

const BANDS: [Band; 7] = [
    Band { name: "Low cut", on: eq::p::LOWCUT_ON, freq: eq::p::LOWCUT_FREQ, gain: None, q: None, slope: Some(eq::p::LOWCUT_SLOPE) },
    gain_band("Low", eq::p::LOW_SHELF),
    gain_band("Bell 1", eq::p::BELL1),
    gain_band("Bell 2", eq::p::BELL2),
    gain_band("Bell 3", eq::p::BELL3),
    gain_band("High", eq::p::HIGH_SHELF),
    Band { name: "High cut", on: eq::p::HIGHCUT_ON, freq: eq::p::HIGHCUT_FREQ, gain: None, q: None, slope: Some(eq::p::HIGHCUT_SLOPE) },
];

const EQ_RANGE_DB: f32 = 20.0;
const MIN_FREQ: f32 = 20.0;
const MAX_FREQ: f32 = 20_000.0;

impl GillApp {
    /// Draws every open effect window (they float over whichever view is showing).
    pub(super) fn effect_windows(&mut self, ctx: &egui::Context) {
        let open = self.open_effects.clone();
        let tempo = self.tempo;
        let focus = self.focus_effect.take();
        let mut closed = Vec::new();

        for (track, slot) in open {
            let track_name = self.project.mixer[track].name.clone();
            let Some(effect) = self.project.mixer[track].effects[slot].as_mut() else {
                closed.push((track, slot));
                continue;
            };

            // The readouts jump up and fall back smoothly, so short hits show: gain reduction
            // (meter 0, in dB) falls by a share, levels (meters 1 and 2, in dBFS) by dB per frame.
            for (k, shown) in effect.meters.iter_mut().enumerate() {
                let latest = self.output.handle.shared.effect_meter(track, slot, k);
                let latest = if latest.is_finite() { latest.max(-120.0) } else { -120.0 };
                let fallen = if k == 0 { *shown * 0.88 } else { (*shown - 1.0).max(-120.0) };
                *shown = if self.playing || k == 0 { latest.max(fallen) } else { fallen };
            }

            // Gill-Tune's tuner reads the pitch as it is, unsmoothed.
            let tuner: [f32; 4] = std::array::from_fn(|k| self.output.handle.shared.effect_meter(track, slot, k));
            let id = egui::Id::unique(("effect-window", track, slot));
            let title = format!("{}  ·  {track_name}", effect.kind.name());
            let mut is_open = true;
            let mut actions = Vec::new();

            egui::Window::new(egui::RichText::new(title).font(mono(11.0)).color(text_dim()))
                .id(id)
                .open(&mut is_open)
                .collapsible(false)
                .resizable(false)
                .default_pos(pos2(160.0 + 28.0 * slot as f32, 110.0 + 22.0 * (track % 6) as f32))
                .frame(
                    egui::Frame::new()
                        .fill(background())
                        .stroke(Stroke::new(1.0, line_bright()))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(22, 16)),
                )
                .show(ctx, |ui| effect_contents(ui, effect, tempo, tuner, &mut actions));

            if focus == Some((track, slot)) {
                ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, id));
            }

            if !is_open {
                closed.push((track, slot));
            }

            for action in actions {
                self.apply_effect(track, slot, action, ctx);
            }
        }

        self.open_effects.retain(|open| !closed.contains(open));
    }

    fn apply_effect(&mut self, track: usize, slot: usize, action: Action, ctx: &egui::Context) {
        let Some(effect) = self.project.mixer[track].effects[slot].as_mut() else {
            return;
        };

        match action {
            Action::Param(index, value) => {
                effect.set(index, value);
                let value = effect.values[index];
                self.send(Command::SetEffectParam { track, slot, index, value });
            }
            Action::PickBand(band) => effect.band = band,
            Action::Bypass => {
                effect.bypassed = !effect.bypassed;
                let bypassed = effect.bypassed;
                self.send(Command::SetEffectBypass { track, slot, bypassed });
            }
            Action::Reset => {
                let defaults: Vec<f32> = effect.kind.params().iter().map(|p| p.default).collect();

                for (index, value) in defaults.into_iter().enumerate() {
                    self.apply_effect(track, slot, Action::Param(index, value), ctx);
                }
            }
            Action::LoadIr => self.pick_impulse_response(track, slot, ctx),
        }
    }

    /// Asks for an audio file and prepares it as the convolver's space, on a background thread.
    fn pick_impulse_response(&mut self, track: usize, slot: usize, ctx: &egui::Context) {
        let Some(path) =
            rfd::FileDialog::new().add_filter("Audio", super::AUDIO_EXTENSIONS).set_title("Load an impulse response").pick_file()
        else {
            return;
        };

        let rate = self.output.handle.shared.sample_rate;
        let tx = self.loaded_tx.clone();
        let ctx = ctx.clone();
        self.loading += 1;

        std::thread::spawn(move || {
            let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let loaded = match gill_engine::load_sample(&path, rate) {
                Ok(sample) => {
                    let ir = PreparedIr::new(sample.name.clone(), &sample.left, &sample.right, rate as f64);
                    Loaded::Ir { track, slot, ir: Arc::new(ir), path: Some(path) }
                }
                Err(e) => Loaded::Failed { file, error: e.to_string() },
            };
            let _ = tx.send(loaded);
            ctx.request_repaint();
        });
    }

    /// A prepared impulse response arrived: hand it to the convolver and switch it to Custom.
    pub(super) fn receive_ir(&mut self, track: usize, slot: usize, ir: Arc<PreparedIr>, path: Option<std::path::PathBuf>) {
        let Some(effect) = self.project.mixer.get_mut(track).and_then(|t| t.effects.get_mut(slot)).and_then(|e| e.as_mut()) else {
            return;
        };

        if effect.kind != Kind::Convolver {
            return;
        }

        let name = ir.name.clone();

        if let Some(sender) = effect.ir_sender.as_mut()
            && sender.send(ir.clone())
        {
            effect.custom_ir = Some(crate::project::CustomIr { name, path, ir });
            effect.missing_ir = None;
            effect.set(convolver::p::IMPULSE, convolver::CUSTOM as f32);
            self.send(Command::SetEffectParam { track, slot, index: convolver::p::IMPULSE, value: convolver::CUSTOM as f32 });
        }
    }

    /// Frees impulse responses the convolvers are done with.
    pub(super) fn collect_effect_garbage(&mut self) {
        for track in &mut self.project.mixer {
            for effect in track.effects.iter_mut().flatten() {
                if let Some(sender) = effect.ir_sender.as_mut() {
                    sender.collect_garbage();
                }
            }
        }
    }
}

fn effect_contents(ui: &mut egui::Ui, effect: &EffectUi, tempo: f64, tuner: [f32; 4], actions: &mut Vec<Action>) {
    header(ui, effect, actions);
    ui.add_space(14.0);

    match effect.kind {
        Kind::Eq => eq_contents(ui, effect, actions),
        Kind::Compressor => {
            dynamics_display(ui, effect, true);
            ui.add_space(14.0);
            controls(ui, effect, &(0..compressor::PARAMS.len()).collect::<Vec<_>>(), actions);
        }
        Kind::Limiter => {
            dynamics_display(ui, effect, false);
            ui.add_space(14.0);
            controls(ui, effect, &[0, 1, 2], actions);
        }
        Kind::Convolver => {
            controls(ui, effect, &[convolver::p::IMPULSE], actions);
            ui.horizontal(|ui| {
                if ui.button("Load impulse response…").on_hover_text("A recording of a space: WAV, AIFF, FLAC… up to 10 s").clicked() {
                    actions.push(Action::LoadIr);
                }

                let text = match (&effect.custom_ir, &effect.missing_ir) {
                    (Some(c), _) => format!("Custom: {}", c.name),
                    (None, Some(missing)) => {
                        format!("Missing: {}", missing.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()))
                    }
                    (None, None) => "No custom space loaded".to_owned(),
                };
                ui.label(egui::RichText::new(text).font(mono(10.5)).color(text_faint()));
            });
            ui.add_space(8.0);
            controls(ui, effect, &(1..convolver::PARAMS.len()).collect::<Vec<_>>(), actions);
        }
        Kind::Delay => {
            controls(ui, effect, &(0..delay::PARAMS.len()).collect::<Vec<_>>(), actions);
            let synced = effect.values[delay::p::SYNC] >= 0.5;
            let time = if synced { delay::note_ms(effect.values[delay::p::NOTE], tempo) } else { effect.values[delay::p::TIME] as f64 };
            let text = format!(
                "{}  {:.0} ms{}",
                theme::caption("Delay time"),
                time,
                if synced { format!(" at {tempo:.0} BPM") } else { String::new() }
            );
            ui.label(egui::RichText::new(text).font(mono(10.5)).color(text_faint()));
        }
        Kind::Tune => tune_contents(ui, effect, tuner, actions),
        kind => controls(ui, effect, &(0..kind.params().len()).collect::<Vec<_>>(), actions),
    }
}

// ---------------------------------------------------------------------------------------------
// Gill-Tune

/// Voice, key and scale; the tuner; then the knobs.
fn tune_contents(ui: &mut egui::Ui, effect: &EffectUi, tuner: [f32; 4], actions: &mut Vec<Action>) {
    use tune::p;

    controls(ui, effect, &[p::VOICE, p::KEY, p::SCALE], actions);
    tuner_gauge(ui, effect, tuner);
    ui.add_space(12.0);
    controls(ui, effect, &[p::RETUNE, p::TRANSITION, p::HUMANIZE, p::VIBRATO, p::FORMANT], actions);
    ui.add_space(6.0);
    controls(ui, effect, &[p::TRACKING, p::AMOUNT, p::MIX, p::TUNING], actions);
    ui.add_space(10.0);
    // Gill-Tune's engine is SnapTune's: its author is credited wherever it shows.
    ui.label(
        egui::RichText::new(theme::caption("Pitch engine: SnapTune by Nico Fernandez, AGPL-3.0")).font(mono(10.0)).color(text_faint()),
    );
}

/// The note being tuned to, and how far the voice was from it (the needle) and is after tuning
/// (the marker on the arc), from -50 to +50 cents.
fn tuner_gauge(ui: &mut egui::Ui, effect: &EffectUi, tuner: [f32; 4]) {
    let [input, output, target, voiced] = tuner;
    let voiced = voiced >= 0.5 && target >= 0.0 && !effect.bypassed;
    let (frame, _) = ui.allocate_exact_size(vec2(ui.available_width().max(560.0), 250.0), Sense::hover());
    let painter = ui.painter_at(frame);
    painter.rect_filled(frame, CornerRadius::same(10), well());
    painter.rect_stroke(frame, CornerRadius::same(10), Stroke::new(1.0, line()), StrokeKind::Inside);

    // The needles glide a little, as a tuner's does.
    let ctx = ui.ctx().clone();
    let id = ui.scope_id().with(("tuner", effect.kind.name()));
    let sung = if voiced { ((input - target) * 100.0).clamp(-50.0, 50.0) } else { 0.0 };
    let tuned = if voiced { ((output - target) * 100.0).clamp(-50.0, 50.0) } else { 0.0 };
    let sung = ctx.animate_value_with_time(id.with("sung"), sung, 0.08);
    let tuned = ctx.animate_value_with_time(id.with("tuned"), tuned, 0.08);
    let presence = ctx.animate_value_with_time(id.with("voiced"), if voiced { 1.0 } else { 0.0 }, 0.15);

    // The arc: -50 at the lower left, 0 at the top, +50 at the lower right.
    let centre = pos2(frame.center().x, frame.top() + 196.0);
    let radius = 150.0;
    let angle = |cents: f32| std::f32::consts::PI * (1.5 + 0.38 * cents / 50.0);
    let at = |cents: f32, r: f32| centre + vec2(angle(cents).cos(), angle(cents).sin()) * r;
    let arc: Vec<Pos2> = (0..=60).map(|k| at(-50.0 + 100.0 * k as f32 / 60.0, radius)).collect();
    painter.add(egui::Shape::line(arc, Stroke::new(2.0, line_bright())));

    for k in -10..=10 {
        let cents = 5.0 * k as f32;
        let long = k % 5 == 0;
        painter.line_segment([at(cents, radius + 4.0), at(cents, radius + if long { 14.0 } else { 9.0 })], Stroke::new(1.0, text_faint()));
    }

    for (cents, label) in [(-50.0, "\u{2212}50"), (0.0, "0"), (50.0, "+50")] {
        painter.text(at(cents, radius + 26.0), Align2::CENTER_CENTER, label, mono(10.0), text_faint());
    }

    // In tune: the top of the arc lights up.
    let in_tune = voiced && tuned.abs() < 5.0;
    let lit: Vec<Pos2> = (0..=10).map(|k| at(-5.0 + k as f32, radius)).collect();
    painter.add(egui::Shape::line(lit, Stroke::new(4.0, accent().gamma_multiply(if in_tune { 1.0 } else { 0.25 }))));

    // The sung pitch: a needle from the centre; the tuned pitch: a dot on the arc.
    let fade = |c: egui::Color32| c.gamma_multiply(0.15 + 0.85 * presence);
    painter.line_segment([at(sung, radius - 44.0), at(sung, radius - 8.0)], Stroke::new(2.0, fade(text_dim())));
    painter.circle_filled(at(tuned, radius), 7.0, fade(accent_bright()));
    painter.circle_stroke(at(sung, radius - 8.0), 5.0, Stroke::new(1.5, fade(text())));

    // The note, big, with its octave.
    let note = if voiced { tune::note_name(target.round() as i32) } else { "\u{2014}".into() };
    let split = note.find(|c: char| c.is_ascii_digit() || c == '-').unwrap_or(note.len());
    let (name, octave) = note.split_at(split);
    let big = painter.layout_no_wrap(name.to_owned(), sans(64.0), if voiced { text() } else { text_faint() });
    let small = painter.layout_no_wrap(octave.to_owned(), sans(26.0), text_dim());
    let width = big.size().x + small.size().x;
    let top_left = pos2(centre.x - width / 2.0, centre.y - 118.0);
    painter.galley(top_left, big.clone(), text());
    painter.galley(top_left + vec2(big.size().x + 2.0, big.size().y - small.size().y - 10.0), small, text());

    let status = if !voiced {
        "LISTENING".to_owned()
    } else if in_tune {
        "IN TUNE".to_owned()
    } else {
        format!("{} {:.0}\u{00a2}", if tuned > 0.0 { "SHARP" } else { "FLAT" }, tuned.abs())
    };
    painter.text(
        pos2(centre.x, centre.y - 22.0),
        Align2::CENTER_CENTER,
        status,
        mono_bold(10.5),
        if in_tune { accent() } else { text_faint() },
    );

    // What was sung and what comes out, in cents from the note.
    let cents = |v: f32| {
        if voiced { format!("{}{:.0}\u{00a2}", if v > 0.5 { "+" } else { "" }, v).replace('-', "\u{2212}") } else { "\u{2014}".into() }
    };
    painter.text(frame.left_bottom() + vec2(18.0, -44.0), Align2::LEFT_CENTER, theme::caption("Sung"), mono(10.0), text_faint());
    painter.text(frame.left_bottom() + vec2(18.0, -22.0), Align2::LEFT_CENTER, cents(sung), sans(20.0), text());
    painter.text(frame.right_bottom() + vec2(-18.0, -44.0), Align2::RIGHT_CENTER, theme::caption("Output"), mono(10.0), text_faint());
    painter.text(frame.right_bottom() + vec2(-18.0, -22.0), Align2::RIGHT_CENTER, cents(tuned), sans(20.0), accent_bright());

    if voiced {
        ctx.request_repaint();
    }
}

/// "GILL-NAME" in the plugins' wordmark, the bypass switch and Reset.
fn header(ui: &mut egui::Ui, effect: &EffectUi, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        // Smaller for the long names, so the wordmark always clears BYPASS and Reset.
        let wordmark = |ui: &mut egui::Ui, size: f32| {
            let mut job = egui::text::LayoutJob::default();
            let format =
                |color| egui::TextFormat { font_id: sans_semibold(size), color, extra_letter_spacing: size * 0.14, ..Default::default() };
            job.append("GILL", 0.0, format(accent()));
            job.append(&format!("-{}", effect.kind.short_name()).to_uppercase(), 0.0, format(text()));
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let room = (ui.available_width() - 150.0).max(80.0);
        let mut galley = wordmark(ui, 22.0);

        if galley.size().x > room {
            galley = wordmark(ui, (22.0 * room / galley.size().x).max(13.0));
        }

        let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
        ui.painter().galley(rect.min, galley, text());

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Reset").on_hover_text("Every setting back to its default").clicked() {
                actions.push(Action::Reset);
            }

            if chip(ui, "BYPASS", effect.bypassed).on_hover_text("Hear the track without this effect").clicked() {
                actions.push(Action::Bypass);
            }
        });
    });

    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width().max(1.0), 9.0), Sense::hover());
    ui.painter().hline(line.x_range(), line.bottom(), Stroke::new(1.0, theme::line()));
}

/// The given parameters: switches and short choices as chips first, then knobs in rows.
fn controls(ui: &mut egui::Ui, effect: &EffectUi, indices: &[usize], actions: &mut Vec<Action>) {
    let params = effect.kind.params();
    let synced = effect.kind == Kind::Delay && effect.values[0] >= 0.5;

    // Switches and choices.
    let discrete: Vec<usize> = indices.iter().copied().filter(|&i| params[i].is_discrete()).collect();

    if !discrete.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for &i in &discrete {
                let info = &params[i];
                let value = effect.values[i];
                // The delay's note only matters when synced.
                let enabled = !(effect.kind == Kind::Delay && i == 2 && !synced);
                choice(ui, egui::Id::unique(("choice", effect.kind.name(), i)), info, value, enabled, |v| {
                    actions.push(Action::Param(i, v))
                });
                ui.add_space(14.0);
            }
        });
        ui.add_space(10.0);
    }

    // Knobs, up to seven to a row.
    let continuous: Vec<usize> = indices.iter().copied().filter(|&i| !params[i].is_discrete()).collect();

    for row in continuous.chunks(7) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            for &i in row {
                // The delay's time knob rests while the note sets the time.
                let enabled = !(effect.kind == Kind::Delay && i == 1 && synced);
                let id = ui.scope_id().with(("knob", i));

                if let Some(value) = knob(ui, id, &params[i], effect.values[i], enabled) {
                    actions.push(Action::Param(i, value));
                }
            }
        });
    }
}

/// A switch as one chip, a short choice as a row of chips, a long one as a drop-down.
fn choice(ui: &mut egui::Ui, id: egui::Id, info: &ParamInfo, value: f32, enabled: bool, mut set: impl FnMut(f32)) {
    ui.horizontal(|ui| {
        ui.add_enabled_ui(enabled, |ui| {
            if info.unit == Unit::Toggle {
                if chip(ui, info.name, value >= 0.5).clicked() {
                    set(if value >= 0.5 { 0.0 } else { 1.0 });
                }
                return;
            }

            ui.label(egui::RichText::new(theme::caption(info.name)).font(mono(10.0)).color(text_dim()));
            let selected = value.round().max(0.0) as usize;

            if info.choices.len() <= 6 {
                for (k, name) in info.choices.iter().enumerate() {
                    if chip(ui, name, k == selected).clicked() && k != selected {
                        set(k as f32);
                    }
                }
            } else {
                let mut chosen = selected;
                egui::ComboBox::from_id_salt(id).width(90.0).selected_text(info.choices.get(selected).copied().unwrap_or("")).show_ui(
                    ui,
                    |ui| {
                        for (k, name) in info.choices.iter().enumerate() {
                            ui.selectable_value(&mut chosen, k, *name);
                        }
                    },
                );

                if chosen != selected {
                    set(chosen as f32);
                }
            }
        })
    });
}

// ---------------------------------------------------------------------------------------------
// The EQ

fn freq_x(rect: Rect, freq: f32) -> f32 {
    rect.left() + rect.width() * (freq / MIN_FREQ).ln() / (MAX_FREQ / MIN_FREQ).ln()
}

fn x_freq(rect: Rect, x: f32) -> f32 {
    MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf(((x - rect.left()) / rect.width()).clamp(0.0, 1.0))
}

fn db_y(rect: Rect, db: f32) -> f32 {
    rect.center().y - db.clamp(-EQ_RANGE_DB * 1.2, EQ_RANGE_DB * 1.2) / EQ_RANGE_DB * rect.height() * 0.5
}

fn eq_contents(ui: &mut egui::Ui, effect: &EffectUi, actions: &mut Vec<Action>) {
    let (frame, _) = ui.allocate_exact_size(vec2(680.0, 250.0), Sense::hover());
    let painter = ui.painter_at(frame);
    painter.rect_filled(frame, CornerRadius::same(10), well());
    painter.rect_stroke(frame, CornerRadius::same(10), Stroke::new(1.0, line()), StrokeKind::Inside);
    let plot = Rect::from_min_max(frame.min + vec2(44.0, 16.0), frame.max - vec2(16.0, 28.0));

    // Grid.
    for freq in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] {
        let x = freq_x(plot, freq);
        painter.vline(x, plot.y_range(), Stroke::new(1.0, line()));
        let label = if freq >= 1000.0 { format!("{}k", freq / 1000.0) } else { format!("{freq}") };
        painter.text(pos2(x, plot.bottom() + 12.0), Align2::CENTER_CENTER, label, mono(10.0), text_faint());
    }

    for db in [-12.0f32, -6.0, 0.0, 6.0, 12.0] {
        let y = db_y(plot, db);
        painter.hline(plot.x_range(), y, Stroke::new(1.0, if db == 0.0 { line_bright() } else { line() }));
        let label = if db > 0.0 { format!("+{db}") } else { format!("{db}").replace('-', "\u{2212}") };
        painter.text(pos2(frame.left() + 14.0, y), Align2::LEFT_CENTER, label, mono(10.0), text_faint());
    }

    // The curve, filled toward 0 dB.
    if let Some(curve) = effect.curve.as_ref() {
        let points: Vec<Pos2> = (0..=240)
            .map(|k| {
                let x = plot.left() + plot.width() * k as f32 / 240.0;
                pos2(x, db_y(plot, curve.response_db(x_freq(plot, x) as f64) as f32))
            })
            .collect();
        let zero = db_y(plot, 0.0);

        for pair in points.windows(2) {
            let quad = vec![pos2(pair[0].x, zero), pair[0], pair[1], pos2(pair[1].x, zero)];
            painter.add(egui::Shape::convex_polygon(quad, accent().gamma_multiply(0.07), Stroke::NONE));
        }

        painter.add(egui::Shape::line(points.clone(), Stroke::new(5.0, accent().gamma_multiply(0.18))));
        painter.add(egui::Shape::line(points, Stroke::new(2.0, accent_bright())));
    }

    // The band handles: drag to move, scroll for Q, click to pick, double-click for 0 dB.
    for (k, band) in BANDS.iter().enumerate() {
        let on = effect.values[band.on] >= 0.5;
        let freq = effect.values[band.freq];
        let db = match band.gain {
            Some(g) => effect.values[g],
            None => effect.curve.as_ref().map_or(0.0, |c| c.response_db(freq as f64) as f32),
        };
        let center = pos2(freq_x(plot, freq).clamp(plot.left(), plot.right()), db_y(plot, db));
        let id = ui.scope_id().with(("band", k));
        let response = ui.interact(Rect::from_center_size(center, vec2(24.0, 24.0)), id, Sense::click_and_drag());
        let selected = effect.band == k;

        if response.clicked() || response.drag_started() {
            actions.push(Action::PickBand(k));
        }

        if response.dragged()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            actions.push(Action::Param(band.freq, x_freq(plot, pointer.x)));

            if let Some(g) = band.gain {
                let db = (plot.center().y - pointer.y) / (plot.height() * 0.5) * EQ_RANGE_DB;
                actions.push(Action::Param(g, db));
            }

            if !on {
                actions.push(Action::Param(band.on, 1.0));
            }
        }

        if response.double_clicked()
            && let Some(g) = band.gain
        {
            actions.push(Action::Param(g, 0.0));
        }

        if response.hovered()
            && let Some(q) = band.q
        {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);

            if scroll != 0.0 {
                let info = &eq::PARAMS[q];
                let position = (info.to_normalized(effect.values[q]) + scroll / 500.0).clamp(0.0, 1.0);
                actions.push(Action::Param(q, info.from_normalized(position)));
            }
        }

        let hot = response.hovered() || response.dragged();

        if selected || hot {
            painter.circle_filled(center, 15.0, accent().gamma_multiply(0.2));
        }

        let fill = if !on {
            panel()
        } else if selected {
            accent_bright()
        } else {
            accent()
        };
        painter.circle_filled(center, if selected { 11.0 } else { 9.5 }, fill);
        painter.circle_stroke(center, if selected { 11.0 } else { 9.5 }, Stroke::new(1.5, if on { background() } else { text_faint() }));
        painter.text(center, Align2::CENTER_CENTER, format!("{}", k + 1), mono_bold(10.0), if on { background() } else { text_dim() });
        response.on_hover_text(format!("{}\nDrag to move · scroll for Q · double-click for 0 dB", band.name));
    }

    ui.add_space(12.0);

    // The bands as chips (the dot shows which are on).
    ui.horizontal(|ui| {
        for (k, band) in BANDS.iter().enumerate() {
            let on = effect.values[band.on] >= 0.5;
            let response = chip(ui, &format!("{} {}", if on { "\u{2022}" } else { " " }, band.name), effect.band == k);

            if response.clicked() {
                actions.push(Action::PickBand(k));
            }
        }
    });
    ui.add_space(12.0);

    // The chosen band's controls, and the output.
    let band = &BANDS[effect.band.min(BANDS.len() - 1)];
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.add_space(38.0);
            let on = effect.values[band.on] >= 0.5;

            if chip(ui, if on { "ON" } else { "OFF" }, on).on_hover_text("Switch this band on or off").clicked() {
                actions.push(Action::Param(band.on, if on { 0.0 } else { 1.0 }));
            }
        });
        ui.add_space(18.0);
        ui.spacing_mut().item_spacing.x = 4.0;

        for index in [Some(band.freq), band.gain, band.q].into_iter().flatten() {
            let mut info = eq::PARAMS[index];
            info.name = ["Frequency", "Gain", "Q"]
                [[band.freq, band.gain.unwrap_or(usize::MAX), band.q.unwrap_or(usize::MAX)].iter().position(|&i| i == index).unwrap_or(0)];

            if let Some(value) = knob(ui, ui.scope_id().with(("eq-knob", index)), &info, effect.values[index], true) {
                actions.push(Action::Param(index, value));
            }
        }

        if let Some(slope) = band.slope {
            ui.vertical(|ui| {
                ui.add_space(8.0);
                choice(ui, ui.scope_id().with(("slope", slope)), &eq::PARAMS[slope], effect.values[slope], true, |v| {
                    actions.push(Action::Param(slope, v))
                });
            });
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            if let Some(value) = knob(ui, ui.scope_id().with("eq-output"), &eq::PARAMS[eq::p::OUTPUT], effect.values[eq::p::OUTPUT], true) {
                actions.push(Action::Param(eq::p::OUTPUT, value));
            }
        });
    });
}

// ---------------------------------------------------------------------------------------------
// Compressor and limiter

/// The transfer curve (compressor only) and the IN / GR / OUT meters with the gain reduction.
fn dynamics_display(ui: &mut egui::Ui, effect: &EffectUi, curve: bool) {
    ui.horizontal(|ui| {
        if curve {
            let (frame, _) = ui.allocate_exact_size(vec2(230.0, 230.0), Sense::hover());
            let painter = ui.painter_at(frame);
            painter.rect_filled(frame, CornerRadius::same(10), well());
            painter.rect_stroke(frame, CornerRadius::same(10), Stroke::new(1.0, line()), StrokeKind::Inside);
            let plot = frame.shrink(22.0);
            let to_point = |input: f32, output: f32| {
                pos2(plot.left() + (input + 60.0) / 60.0 * plot.width(), plot.bottom() - (output + 60.0) / 60.0 * plot.height())
            };

            for db in [-48.0, -36.0, -24.0, -12.0] {
                let p = to_point(db, db);
                painter.vline(p.x, plot.y_range(), Stroke::new(1.0, line()));
                painter.hline(plot.x_range(), p.y, Stroke::new(1.0, line()));
            }

            painter.line_segment([to_point(-60.0, -60.0), to_point(0.0, 0.0)], Stroke::new(1.0, line_bright()));
            let [threshold, ratio, knee] = [0, 1, 2].map(|i| effect.values[i]);
            let points: Vec<Pos2> = (0..=120)
                .map(|k| {
                    let input = -60.0 + 60.0 * k as f32 / 120.0;
                    to_point(input, compressor::static_curve(input, threshold, ratio, knee))
                })
                .collect();
            painter.add(egui::Shape::line(points, Stroke::new(2.0, accent_bright())));
            let threshold_x = to_point(threshold, threshold).x;
            painter.add(egui::Shape::dashed_line(
                &[pos2(threshold_x, plot.top()), pos2(threshold_x, plot.bottom())],
                Stroke::new(1.0, text_faint()),
                4.0,
                4.0,
            ));

            // Where the signal is now.
            let input = effect.meters[compressor::meter::INPUT];

            if input > -60.0 {
                let p = to_point(input.min(0.0), compressor::static_curve(input.min(0.0), threshold, ratio, knee));
                painter.circle_filled(p, 9.0, accent().gamma_multiply(0.25));
                painter.circle_filled(p, 5.0, text());
            }

            painter.text(frame.left_top() + vec2(10.0, 10.0), Align2::LEFT_TOP, "OUT", mono(10.0), text_faint());
            painter.text(frame.right_bottom() - vec2(10.0, 8.0), Align2::RIGHT_BOTTOM, "IN", mono(10.0), text_faint());
            ui.add_space(24.0);
        }

        // Meters.
        let [reduction, input, output] = effect.meters;
        let (area, _) = ui.allocate_exact_size(vec2(150.0, 230.0), Sense::hover());
        let painter = ui.painter_at(area);

        for (k, (label, fill, color, from_top)) in [
            ("IN", meter_position(input), wave(), false),
            ("GR", (reduction / 24.0).clamp(0.0, 1.0), accent(), true),
            ("OUT", meter_position(output), volume_bright(), false),
        ]
        .into_iter()
        .enumerate()
        {
            let x = area.left() + 16.0 + k as f32 * 46.0;
            let bar = Rect::from_min_max(pos2(x, area.top() + 6.0), pos2(x + 18.0, area.bottom() - 24.0));
            level_bar(&painter, bar, fill, color, from_top);
            painter.text(pos2(bar.center().x, area.bottom() - 9.0), Align2::CENTER_CENTER, label, mono(10.0), text_dim());
        }

        ui.add_space(20.0);
        ui.vertical(|ui| {
            ui.add_space(10.0);
            ui.label(egui::RichText::new(theme::caption("Gain reduction")).font(mono(10.5)).color(text_dim()));
            let text = if reduction > 0.05 { format!("\u{2212}{reduction:.1} dB") } else { "0.0 dB".into() };
            ui.add(egui::Label::new(egui::RichText::new(text).font(sans(36.0)).color(accent_bright())).extend());
            ui.add_space(16.0);
            let (label, index) = if curve { ("Threshold", compressor::p::THRESHOLD) } else { ("Ceiling", 1) };
            let info = effect.kind.params()[index];
            ui.label(egui::RichText::new(theme::caption(label)).font(mono(10.5)).color(text_dim()));
            ui.add(egui::Label::new(egui::RichText::new(info.format(effect.values[index])).font(sans(36.0)).color(theme::text())).extend());
        });
    });
}
