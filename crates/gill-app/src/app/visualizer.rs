//! The master waveform in the top bar, and (double-click it) the visualizer: a network of nodes
//! lit by the music's frequency bands, the waveform glowing under it, and the project's numbers
//! (key and scale, tempo, length, what's in it).

use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use std::time::{Instant, SystemTime};

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, pos2, vec2};
use gill_engine::engine::{PlayMode, STEPS_PER_BAR, STEPS_PER_BEAT};

use super::GillApp;
use crate::analysis::{self, Key};
use crate::project::{ClipKind, project_commands};
use crate::render::{self, Format, Job, Progress};
use crate::theme::{self, *};

/// Frequency bands the network listens to.
const BANDS: usize = 16;
/// Samples kept for the spectrum and the window's waveform.
const LATEST: usize = 2048;
/// Columns of history in the top bar's waveform (one per screen frame).
const HISTORY: usize = 600;
/// The network's layers, by how many nodes each has.
const LAYERS: [usize; 6] = [6, 10, 14, 14, 10, 6];

enum KeyState {
    NotYet,
    Working(Receiver<Option<Key>>),
    Done(Option<Key>),
}

pub(super) struct Visualizer {
    read: u64,
    scratch: Vec<f32>,
    latest: VecDeque<f32>,
    /// The top bar's waveform: lowest and highest sample of each screen frame.
    history: VecDeque<(f32, f32)>,
    pub open: bool,
    /// Bring the window in front of the others next time it's drawn.
    raise: bool,
    /// When the waveform was last pressed, to spot a double-click.
    last_press: f64,
    bands: [f32; BANDS],
    peak: f32,
    key: KeyState,
    born: Instant,
}

impl Default for Visualizer {
    fn default() -> Self {
        Self {
            read: 0,
            scratch: Vec::new(),
            latest: VecDeque::with_capacity(LATEST),
            history: VecDeque::with_capacity(HISTORY),
            open: false,
            raise: false,
            last_press: f64::NEG_INFINITY,
            bands: [0.0; BANDS],
            peak: 0.0,
            key: KeyState::NotYet,
            born: Instant::now(),
        }
    }
}

/// How strong `freq` is in `signal` (Goertzel), 0 to about 1.
fn band_level(signal: &[f32], freq: f64, sample_rate: f64) -> f32 {
    let w = std::f64::consts::TAU * freq / sample_rate;
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);

    for (i, &x) in signal.iter().enumerate() {
        // A Hann window keeps neighbouring bands apart.
        let window = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / signal.len() as f64).cos();
        let s = x as f64 * window + coeff * s1 - s2;
        s2 = s1;
        s1 = s;
    }

    let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
    ((power.max(0.0).sqrt() * 4.0 / signal.len().max(1) as f64) as f32).min(1.0)
}

/// A date as people read it, from seconds since 1970 (UTC): "15 December 2026".
fn date_text(seconds: u64) -> String {
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = (seconds / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    const MONTHS: [&str; 12] =
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

impl GillApp {
    /// Every frame: takes in what the master played since last time.
    pub(super) fn update_visualizer(&mut self) {
        let v = &mut self.visualizer;
        v.scratch.clear();
        v.read = self.output.handle.shared.read_scope(v.read, &mut v.scratch);

        if v.scratch.is_empty() {
            // Nothing new: the waveform eases back to silence.
            if v.history.back().is_some_and(|&(lo, hi)| hi - lo > 1e-4) {
                v.history.push_back((0.0, 0.0));
            }
        } else {
            let (lo, hi) = v.scratch.iter().fold((0.0f32, 0.0f32), |(lo, hi), &s| (lo.min(s), hi.max(s)));
            v.history.push_back((lo, hi));
            v.peak = v.peak.max(lo.abs()).max(hi.abs());

            for &s in &v.scratch {
                if v.latest.len() == LATEST {
                    v.latest.pop_front();
                }

                v.latest.push_back(s);
            }
        }

        while v.history.len() > HISTORY {
            v.history.pop_front();
        }

        // The bands, only while the window shows them: rising at once, falling slowly.
        if v.open {
            let rate = self.output.handle.shared.sample_rate as f64;
            let signal: Vec<f32> = v.latest.iter().copied().collect();

            for (k, band) in v.bands.iter_mut().enumerate() {
                let freq = 40.0 * (12_000.0f64 / 40.0).powf(k as f64 / (BANDS - 1) as f64);
                let level = if signal.len() < 256 { 0.0 } else { band_level(&signal, freq, rate).sqrt() };
                *band = level.max(*band * 0.9);
            }
        }

        if let KeyState::Working(rx) = &v.key
            && let Ok(key) = rx.try_recv()
        {
            v.key = KeyState::Done(key);
        }
    }

    /// The master waveform, scrolling as the song plays. Double-click it for the visualizer.
    pub(super) fn master_waveform(&mut self, ui: &mut egui::Ui, width: f32) {
        let (rect, response) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(RADIUS), well());
        let middle = rect.center().y;
        let half = rect.height() * 0.5 - 3.0;
        let history = &self.visualizer.history;
        let columns = (rect.width() as usize).saturating_sub(4);

        for (k, &(lo, hi)) in history.iter().rev().take(columns).enumerate() {
            let x = rect.right() - 2.0 - k as f32;
            let fade = 1.0 - k as f32 / columns.max(1) as f32;
            let color = accent().gamma_multiply(0.35 + 0.65 * fade);
            painter.vline(
                x,
                (middle - hi.min(1.0) * half)..=(middle - lo.max(-1.0) * half).max(middle - hi.min(1.0) * half + 1.0),
                Stroke::new(1.0, color),
            );
        }

        painter.hline(rect.x_range().shrink(2.0), middle, Stroke::new(1.0, line_bright().gamma_multiply(0.5)));

        // A double-click, counted from the presses themselves: egui's own check can miss one
        // whose clicks arrive together (as they can while the app is idle).
        let now = ui.input(|i| i.time);
        let presses: Vec<Pos2> = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. } => Some(*pos),
                    _ => None,
                })
                .collect()
        });

        for p in presses {
            if !rect.contains(p) || ui.ctx().layer_id_at(p) != Some(ui.layer_id()) {
                continue;
            }

            if now - self.visualizer.last_press < 0.45 {
                self.visualizer.open = true;
                self.visualizer.raise = true;
                self.visualizer.last_press = f64::NEG_INFINITY;
            } else {
                self.visualizer.last_press = now;
            }
        }

        response.on_hover_text("The master output · double-click for the visualizer and the project's stats");
    }

    /// The visualizer window.
    pub(super) fn visualizer_window(&mut self, ctx: &egui::Context) {
        if !self.visualizer.open {
            return;
        }

        if matches!(self.visualizer.key, KeyState::NotYet) {
            self.analyse_key();
        }

        let mut open = true;

        egui::Window::new(egui::RichText::new(theme::caption("Visualizer")).font(mono_bold(11.0)).color(text_dim()))
            .id(egui::Id::unique("visualizer"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(vec2(900.0, 520.0))
            .default_pos(ctx.content_rect().center() - vec2(450.0, 280.0))
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(3, 4, 6))
                    .stroke(Stroke::new(1.0, line_bright()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ctx, |ui| {
                let area = ui.available_rect_before_wrap();
                ui.allocate_rect(area, Sense::hover());
                let stats_width = 260.0;
                let canvas = Rect::from_min_max(area.min, pos2(area.right() - stats_width - 16.0, area.bottom()));
                let stats = Rect::from_min_max(pos2(canvas.right() + 16.0, area.top()), area.max);
                self.draw_network(&ui.painter_at(canvas), canvas);
                ui.scope_builder(egui::UiBuilder::new().max_rect(stats), |ui| self.project_stats(ui));
            });

        if std::mem::take(&mut self.visualizer.raise) {
            ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, egui::Id::unique("visualizer")));
        }

        if !open {
            self.visualizer.open = false;
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }

    /// Layers of nodes lit by the frequency bands, links between them glowing with both ends, pulses
    /// running along the busiest, and the waveform underneath.
    fn draw_network(&self, painter: &egui::Painter, rect: Rect) {
        let v = &self.visualizer;
        let t = v.born.elapsed().as_secs_f32();
        let net = Rect::from_min_max(rect.min + vec2(20.0, 20.0), pos2(rect.right() - 20.0, rect.bottom() - 110.0));

        // Each node's place and how lit it is.
        let nodes: Vec<Vec<(Pos2, f32)>> = LAYERS
            .iter()
            .enumerate()
            .map(|(l, &count)| {
                let x = net.left() + net.width() * l as f32 / (LAYERS.len() - 1) as f32;
                (0..count)
                    .map(|j| {
                        let y = net.top() + net.height() * (j as f32 + 0.5) / count as f32;
                        let band = (j * BANDS / count + l * 2) % BANDS;
                        let breathe = 0.08 * (t * 1.3 + (l * 7 + j * 3) as f32 * 0.7).sin();
                        (pos2(x, y), (v.bands[band] + breathe).clamp(0.0, 1.0))
                    })
                    .collect()
            })
            .collect();

        // Links, brighter where both ends are lit, and pulses on some of them.
        for l in 0..nodes.len() - 1 {
            for (a, &(pa, la)) in nodes[l].iter().enumerate() {
                for (b, &(pb, lb)) in nodes[l + 1].iter().enumerate() {
                    let strength = la * lb;
                    painter.line_segment([pa, pb], Stroke::new(0.6 + strength, accent().gamma_multiply(0.04 + 0.5 * strength)));

                    let hash = ((l * 131 + a * 31 + b * 17) % 97) as f32 / 97.0;

                    if hash < 0.18 && strength > 0.05 {
                        let phase = (t * (0.4 + hash) + hash * 7.0).fract();
                        let at = pa + (pb - pa) * phase;
                        painter.circle_filled(at, 1.5 + 2.0 * strength, accent_bright().gamma_multiply(0.3 + 0.7 * strength));
                    }
                }
            }
        }

        for layer in &nodes {
            for &(p, lit) in layer {
                painter.circle_filled(p, 6.0 + 10.0 * lit, accent().gamma_multiply(0.08 + 0.15 * lit));
                painter.circle_filled(
                    p,
                    2.5 + 3.5 * lit,
                    if lit > 0.6 { accent_bright() } else { accent().gamma_multiply(0.4 + 0.6 * lit) },
                );
            }
        }

        // The waveform, glowing.
        let wave = Rect::from_min_max(pos2(rect.left() + 20.0, rect.bottom() - 90.0), pos2(rect.right() - 20.0, rect.bottom() - 10.0));
        let samples: Vec<f32> = v.latest.iter().copied().collect();

        if samples.len() > 2 {
            // Scaled to the loudest moment shown, so quiet passages still move.
            let loudest = samples.iter().fold(0.25f32, |m, s| m.max(s.abs()));
            let points: Vec<Pos2> = (0..wave.width() as usize)
                .map(|k| {
                    let s = samples[k * (samples.len() - 1) / wave.width().max(1.0) as usize];
                    pos2(wave.left() + k as f32, wave.center().y - (s / loudest).clamp(-1.0, 1.0) * wave.height() * 0.45)
                })
                .collect();
            painter.add(egui::Shape::line(points.clone(), Stroke::new(6.0, accent().gamma_multiply(0.08))));
            painter.add(egui::Shape::line(points.clone(), Stroke::new(3.0, accent().gamma_multiply(0.2))));
            painter.add(egui::Shape::line(points, Stroke::new(1.2, accent_bright())));
        } else {
            painter.hline(wave.x_range(), wave.center().y, Stroke::new(1.0, line_bright()));
        }
    }

    /// The project's numbers, beside the network.
    fn project_stats(&mut self, ui: &mut egui::Ui) {
        let p = &self.project;
        let name = self
            .files
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map_or_else(|| "Untitled".to_owned(), |n| n.to_string_lossy().into_owned());
        let saved = self.files.path.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
        let date = saved
            .unwrap_or_else(SystemTime::now)
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| date_text(d.as_secs()))
            .unwrap_or_default();
        let step_seconds = 60.0 / self.tempo / STEPS_PER_BEAT as f64;
        let length = p.end() as f64 * step_seconds;
        let audio_clips = p.clips.iter().filter(|c| matches!(c.kind, ClipKind::Audio(_))).count();
        let tracks_used = (0..p.tracks.len()).filter(|&t| p.clips.iter().any(|c| c.track == t)).count();
        let effects = p.mixer.iter().map(|t| t.effects.iter().flatten().count()).sum::<usize>();
        let inserts =
            (1..p.mixer.len()).filter(|&i| p.channels.iter().any(|c| c.route == i) || p.tracks.iter().any(|t| t.route == i)).count();

        ui.label(egui::RichText::new(&name).font(sans_semibold(22.0)).color(text()));
        ui.label(
            egui::RichText::new(if saved.is_some() { format!("Saved {date}") } else { format!("Not saved yet · {date}") })
                .font(mono(10.5))
                .color(text_faint()),
        );
        ui.add_space(14.0);

        let big = |ui: &mut egui::Ui, caption: &str, value: String| {
            ui.label(egui::RichText::new(theme::caption(caption)).font(mono(10.5)).color(text_dim()));
            ui.label(egui::RichText::new(value).font(sans(26.0)).color(accent_bright()));
            ui.add_space(6.0);
        };

        let key = match &self.visualizer.key {
            KeyState::Done(Some(k)) => format!("{}{}", k.name(), if k.confidence < 0.25 { "?" } else { "" }),
            KeyState::Done(None) => "\u{2014}".into(),
            _ => "Listening\u{2026}".into(),
        };
        big(ui, "Key (estimated)", key);
        big(ui, "Tempo", format!("{:.0} BPM", self.tempo));
        big(ui, "Length", format!("{}:{:02} \u{00b7} {} bars", (length / 60.0) as u64, length as u64 % 60, p.end() / STEPS_PER_BAR as u64));

        let line = |ui: &mut egui::Ui, caption: &str, value: String| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(theme::caption(caption)).font(mono(10.5)).color(text_dim()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(value).font(sans_medium(13.0)).color(text()));
                });
            });
        };

        line(ui, "Channels", p.channels.len().to_string());
        line(ui, "Patterns", p.patterns.len().to_string());
        line(ui, "Clips", format!("{} ({audio_clips} audio)", p.clips.len()));
        line(ui, "Tracks used", tracks_used.to_string());
        line(ui, "Inserts used", inserts.to_string());
        line(ui, "Effects", effects.to_string());
        line(ui, "Recordings", p.takes.len().to_string());
        let peak = 20.0 * self.visualizer.peak.max(1e-6).log10();
        line(
            ui,
            "Peak heard",
            if self.visualizer.peak > 0.0 { format!("{peak:.1} dB").replace('-', "\u{2212}") } else { "\u{2014}".into() },
        );
        line(ui, "Sample rate", format!("{} Hz", self.output.handle.shared.sample_rate));
        ui.add_space(10.0);

        if ui.small_button("Listen for the key again").clicked() {
            self.analyse_key();
        }
    }

    /// Plays the song (or the pattern, with nothing on the playlist) into memory on a background
    /// thread, and works out its key.
    fn analyse_key(&mut self) {
        let rate = self.output.handle.shared.sample_rate;
        let step_frames = rate as f64 * 60.0 / self.tempo / STEPS_PER_BEAT as f64;
        let (mode, steps) = if self.project.clips.is_empty() {
            (PlayMode::Pattern(self.project.current_pattern), self.project.pattern().length as u64)
        } else {
            (PlayMode::Song, self.project.end())
        };
        let mut job = Job {
            commands: project_commands(&mut self.project, rate as f64, false),
            mode,
            start_step: 0,
            range: None,
            exact_frames: None,
            tempo: self.tempo,
            sample_rate: rate,
            length_frames: (steps as f64 * step_frames).ceil() as u64,
            format: Format::Wav16,
            path: Default::default(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.visualizer.key = KeyState::Working(rx);

        std::thread::spawn(move || {
            let key = render::render(&mut job, &Progress::default()).ok().and_then(|(l, r)| {
                let mono: Vec<f32> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
                analysis::key_of(&analysis::chroma(&mono, rate as f64))
            });
            let _ = tx.send(key);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_well() {
        assert_eq!(date_text(0), "1 January 1970");
        assert_eq!(date_text(1_797_292_800), "15 December 2026");
    }

    #[test]
    fn bands_hear_their_frequency() {
        let tone: Vec<f32> = (0..2048).map(|i| (std::f64::consts::TAU * 1000.0 * i as f64 / 48_000.0).sin() as f32).collect();
        assert!(band_level(&tone, 1000.0, 48_000.0) > 0.5);
        assert!(band_level(&tone, 200.0, 48_000.0) < 0.05);
    }
}
