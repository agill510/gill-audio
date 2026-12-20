//! The playlist: patterns and audio clips arranged on tracks, FL Studio style.
//!
//! Click an empty spot to paint the brush (the last pattern or clip picked), drag a clip to move
//! it, drag its right end to resize it, right-click to delete it, double-click a pattern clip to
//! edit it. The ruler sets where song playback starts.

use eframe::egui::{self, Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use gill_engine::Command;
use gill_engine::engine::{PlayMode, STEPS_PER_BAR, STEPS_PER_BEAT};
use gill_engine::song::TICKS_PER_STEP;

use super::{GillApp, View};
use crate::project::{ClipKind, ClipUi};
use crate::theme::{self, *};
use crate::widgets::elide;

/// How tall tracks are at first, and how short and tall the handle beside the snap lets them get.
pub const TRACK_HEIGHT: f32 = 46.0;
pub const TRACK_HEIGHTS: std::ops::RangeInclusive<f32> = 24.0..=120.0;
const HEADER_WIDTH: f32 = 150.0;
/// Room for the Wet/Dry switches when the project has stems.
const STEM_SWITCH_WIDTH: f32 = 28.0;
const RULER_HEIGHT: f32 = 26.0;
const EDGE: f32 = 7.0;

/// Ticks in a step, for converting between the playlist's steps (what's drawn) and clip times.
const T: f64 = TICKS_PER_STEP as f64;

/// What clips snap to, in ticks: none (a tick), fractions of a bar, or a bar.
pub(super) const SNAPS: [(u64, &str); 6] = [
    (1, "None"),
    (TICKS_PER_STEP, "1/16 bar"),
    (2 * TICKS_PER_STEP, "1/8 bar"),
    (4 * TICKS_PER_STEP, "1/4 bar (beat)"),
    (8 * TICKS_PER_STEP, "1/2 bar"),
    (16 * TICKS_PER_STEP, "Bar"),
];

enum Drag {
    /// Moving a clip: where the pointer holds it (ticks from its start, tracks from its track).
    Move {
        clip: usize,
        grab: f64,
        track_grab: i64,
    },
    Resize {
        clip: usize,
    },
    Position,
    /// Making a selection on the ruler, from where the drag began (in steps).
    Select {
        anchor: u64,
    },
}

pub(super) struct PlaylistState {
    /// What a click on an empty spot paints (None: the current pattern).
    pub brush: Option<ClipKind>,
    scroll: Vec2,
    /// Pixels per step.
    zoom: f32,
    /// Ticks clips snap to (see [`SNAPS`]).
    snap: u64,
    drag: Option<Drag>,
    /// Where the grid was drawn last, so drops can find their track and time.
    grid: Rect,
    /// The stretch selected on the ruler (start and end, in steps): playback loops it, and
    /// export takes just it.
    pub selection: Option<(u64, u64)>,
    /// When the ruler was last pressed, to tell a double-click (and drag) from a click.
    last_ruler_press: f64,
    /// The clip clicked last: Delete (or Backspace) removes it.
    pub selected_clip: Option<usize>,
    /// How tall every track is (the handle beside the snap changes it).
    pub track_height: f32,
    /// The track height when the handle was grabbed.
    height_grab: Option<f32>,
}

impl Default for PlaylistState {
    fn default() -> Self {
        Self {
            brush: None,
            scroll: Vec2::ZERO,
            zoom: 6.0,
            snap: 4 * TICKS_PER_STEP,
            drag: None,
            grid: Rect::NOTHING,
            selection: None,
            last_ruler_press: f64::NEG_INFINITY,
            selected_clip: None,
            track_height: TRACK_HEIGHT,
            height_grab: None,
        }
    }
}

impl PlaylistState {
    fn step_at(&self, x: f32) -> f64 {
        ((x - self.grid.left() + self.scroll.x) / self.zoom).max(0.0) as f64
    }

    fn x_of(&self, step: f64) -> f32 {
        self.grid.left() + step as f32 * self.zoom - self.scroll.x
    }

    fn track_at(&self, y: f32) -> i64 {
        ((y - self.grid.top() + self.scroll.y) / self.track_height).floor() as i64
    }

    fn y_of(&self, track: usize) -> f32 {
        self.grid.top() + track as f32 * self.track_height - self.scroll.y
    }

    /// How many rows the grid shows: every track, and empty rows on down to its bottom.
    fn rows_shown(&self, tracks: usize) -> usize {
        let fit = ((self.grid.height() + self.scroll.y) / self.track_height).ceil().max(0.0) as usize;
        tracks.max(fit).min(gill_engine::song::MAX_TRACKS)
    }

    /// The playlist isn't showing: drops can't land on it.
    pub fn forget_grid(&mut self) {
        self.grid = Rect::NOTHING;
    }

    /// The track and tick under a point on the grid.
    pub fn cell_at(&self, point: Pos2) -> Option<(usize, u64)> {
        if !self.grid.contains(point) {
            return None;
        }

        let track = self.track_at(point.y);
        (track >= 0).then(|| (track as usize, (self.step_at(point.x) * T) as u64))
    }

    pub fn snap_down(&self, tick: u64) -> u64 {
        tick / self.snap * self.snap
    }

    /// A position in steps, as the nearest tick on the snap grid (any tick when `free`).
    fn snap_round(&self, step: f64, free: bool) -> u64 {
        let tick = (step * T).max(0.0);
        let snap = if free { 1 } else { self.snap };
        ((tick / snap as f64).round() as u64) * snap
    }
}

impl GillApp {
    pub(super) fn playlist_view(&mut self, ui: &mut egui::Ui) {
        self.playlist_toolbar(ui);
        ui.add_space(10.0);

        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, Sense::hover());
        let header_width = HEADER_WIDTH + if self.project.has_stems() { STEM_SWITCH_WIDTH } else { 0.0 };
        let ruler = Rect::from_min_max(pos2(area.left() + header_width, area.top()), pos2(area.right(), area.top() + RULER_HEIGHT));
        let headers = Rect::from_min_max(pos2(area.left(), ruler.bottom()), pos2(ruler.left(), area.bottom()));
        let grid = Rect::from_min_max(ruler.left_bottom(), area.right_bottom());
        self.playlist.grid = grid;

        self.playlist_scroll(ui, area);
        self.playlist_grid_input(ui, grid);

        // A clip on the last track brings a fresh one below it, so there's always room to paint.
        if self.project.keep_a_spare_track() {
            self.song_dirty = true;
        }
        self.playlist_ruler_input(ui, ruler);

        // Waveform outlines for the audio clips, worked out before drawing.
        let samples: Vec<_> = self
            .project
            .clips
            .iter()
            .filter_map(|c| match &c.kind {
                ClipKind::Audio(s) => Some(s.clone()),
                ClipKind::Stem(stem) => self.playing_stem(c.track, stem).cloned(),
                ClipKind::Pattern(_) => None,
            })
            .collect();

        for sample in samples {
            self.overview(&sample);
        }

        let painter = ui.painter_at(area);
        self.draw_grid(&painter, grid);
        self.draw_clips(&ui.painter_at(grid));
        self.draw_recording(&ui.painter_at(grid));
        self.draw_ruler(&painter, ruler);
        self.draw_headers(ui, &painter, headers);

        // The playhead, over everything.
        if self.playing && self.mode == PlayMode::Song {
            let x = self.playlist.x_of(self.output.handle.shared.position());

            if x >= grid.left() && x <= grid.right() {
                painter.vline(x, ruler.top()..=grid.bottom(), Stroke::new(1.5, accent_bright()));
            }
        }

        if self.project.clips.is_empty() {
            let brush = self.project.clip_name(&self.brush());
            painter.text(
                grid.center() - vec2(0.0, 10.0),
                Align2::CENTER_CENTER,
                format!("Click to paint {brush}"),
                sans_medium(16.0),
                text_dim(),
            );
            painter.text(grid.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, "or drop audio files here", sans(13.5), text_faint());
        }
    }

    /// Deletes the selected clip (Delete or Backspace).
    pub(super) fn delete_selected_clip(&mut self) -> bool {
        match self.playlist.selected_clip.take() {
            Some(i) if i < self.project.clips.len() => {
                self.project.clips.remove(i);
                self.song_dirty = true;
                true
            }
            _ => false,
        }
    }

    /// What a click on an empty spot paints.
    fn brush(&self) -> ClipKind {
        match &self.playlist.brush {
            Some(ClipKind::Pattern(i)) if *i < self.project.patterns.len() => ClipKind::Pattern(*i),
            Some(audio @ ClipKind::Audio(_)) => audio.clone(),
            _ => ClipKind::Pattern(self.project.current_pattern),
        }
    }

    fn playlist_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(theme::caption("Painting")).font(mono(10.5)).color(text_faint()));
            ui.label(egui::RichText::new(elide(&self.project.clip_name(&self.brush()), 28)).font(sans_medium(14.0)).color(text()));
            ui.add_space(14.0);
            ui.label(egui::RichText::new(theme::caption("Snap")).font(mono(10.5)).color(text_faint()));
            let current = SNAPS.iter().find(|(t, _)| *t == self.playlist.snap).map_or("Bar", |(_, name)| name);
            egui::ComboBox::from_id_salt("playlist-snap")
                .width(120.0)
                .selected_text(egui::RichText::new(current).font(sans_medium(13.0)))
                .show_ui(ui, |ui| {
                    for (ticks, name) in SNAPS {
                        ui.selectable_value(&mut self.playlist.snap, ticks, name);
                    }
                })
                .response
                .on_hover_text("What clips snap to when you place, move or resize them (hold Alt to place freely)");

            // Every stem track at once: Wet or Dry.
            if self.project.has_stems() {
                ui.add_space(14.0);
                ui.label(egui::RichText::new(theme::caption("Stems")).font(mono(10.5)).color(text_faint()));
                let stem_tracks: Vec<bool> = (0..self.project.tracks.len())
                    .filter(|&t| self.project.track_stems(t).is_some())
                    .map(|t| self.project.tracks[t].dry)
                    .collect();

                for (dry, label, tip) in
                    [(false, "Wet", "Every stem track plays its Wet version"), (true, "Dry", "Every stem track plays its Dry version")]
                {
                    let on = stem_tracks.iter().all(|&d| d == dry);

                    if crate::widgets::chip(ui, label, on).on_hover_text(tip).clicked() {
                        self.switch_stems(None, dry);
                    }
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.track_height_handle(ui));
        });
    }

    /// The small arrows beside the snap: drag up or down to make every track shorter or taller,
    /// double-click to put them back as they were.
    fn track_height_handle(&mut self, ui: &mut egui::Ui) {
        let (rect, response) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click_and_drag());
        let state = &mut self.playlist;
        let active = response.hovered() || response.dragged();
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(RADIUS), if active { raised() } else { well() });
        painter.rect_stroke(
            rect,
            CornerRadius::same(RADIUS),
            Stroke::new(1.0, if active { line_bright() } else { line() }),
            StrokeKind::Inside,
        );

        // Two arrows, up and down, with a bar between.
        let c = rect.center();
        let color = if response.dragged() {
            accent_bright()
        } else if active {
            text()
        } else {
            text_dim()
        };
        painter.add(egui::Shape::convex_polygon(vec![c + vec2(0.0, -9.0), c + vec2(4.5, -4.0), c + vec2(-4.5, -4.0)], color, Stroke::NONE));
        painter.add(egui::Shape::convex_polygon(vec![c + vec2(0.0, 9.0), c + vec2(-4.5, 4.0), c + vec2(4.5, 4.0)], color, Stroke::NONE));
        painter.hline((c.x - 5.0)..=(c.x + 5.0), c.y, Stroke::new(1.5, color));

        if response.drag_started() {
            state.height_grab = Some(state.track_height);
        }

        if let (Some(grab), Some(origin), Some(now)) =
            (state.height_grab, ui.input(|i| i.pointer.press_origin()), response.interact_pointer_pos().filter(|_| response.dragged()))
        {
            // Dragging up makes them taller; the top track stays where it is on screen.
            let first = state.scroll.y / state.track_height;
            state.track_height = (grab + (origin.y - now.y) * 0.5).round().clamp(*TRACK_HEIGHTS.start(), *TRACK_HEIGHTS.end());
            state.scroll.y = (first * state.track_height).max(0.0);
        }

        if response.drag_stopped() {
            state.height_grab = None;
            self.settings.track_height = state.track_height;
        }

        if response.double_clicked() {
            state.track_height = TRACK_HEIGHT;
            self.settings.track_height = TRACK_HEIGHT;
        }

        if active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }

        response.on_hover_text(format!(
            "Track height {:.0} · drag up or down to resize every track · double-click to reset",
            self.playlist.track_height
        ));
    }

    /// Wheel scrolls up and down, Shift+wheel sideways, Ctrl+wheel (or a pinch) zooms on the pointer.
    /// Only while the pointer is on the playlist itself, not on a window lying over it.
    fn playlist_scroll(&mut self, ui: &mut egui::Ui, area: Rect) {
        let Some(pointer) = crate::widgets::pointer_over(ui, area) else {
            return;
        };

        let (delta, zoom, shift) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers.shift));
        let state = &mut self.playlist;

        if (zoom - 1.0).abs() > 1e-4 {
            let anchor = state.step_at(pointer.x.max(state.grid.left()));
            state.zoom = (state.zoom * zoom).clamp(1.0, 48.0);
            state.scroll.x = (anchor as f32 * state.zoom - (pointer.x - state.grid.left())).max(0.0);
        } else if shift {
            state.scroll.x = (state.scroll.x - delta.y - delta.x).max(0.0);
        } else {
            state.scroll.x = (state.scroll.x - delta.x).max(0.0);
            state.scroll.y -= delta.y;
        }

        let content = self.project.tracks.len() as f32 * state.track_height + 40.0;
        state.scroll.y = state.scroll.y.clamp(0.0, (content - state.grid.height()).max(0.0));
    }

    fn clip_at(&self, point: Pos2) -> Option<usize> {
        // The last drawn is on top.
        self.project.clips.iter().enumerate().rev().find(|(_, c)| self.clip_rect(c).contains(point)).map(|(i, _)| i)
    }

    fn clip_rect(&self, clip: &ClipUi) -> Rect {
        let top = self.playlist.y_of(clip.track);
        Rect::from_min_max(
            pos2(self.playlist.x_of(clip.start as f64 / T), top + 3.0),
            pos2(self.playlist.x_of(clip.end() as f64 / T), top + self.playlist.track_height - 3.0),
        )
    }

    fn playlist_grid_input(&mut self, ui: &mut egui::Ui, grid: Rect) {
        let response = ui.interact(grid, ui.scope_id().with("playlist-grid"), Sense::click_and_drag());
        let free = ui.input(|i| i.modifiers.alt);
        let pointer = response.interact_pointer_pos().or(response.hover_pos());

        // The cursor says what a press would do.
        if let Some(p) = response.hover_pos() {
            let cursor = match self.clip_at(p) {
                Some(i) if (self.clip_rect(&self.project.clips[i]).right() - p.x) < EDGE => egui::CursorIcon::ResizeHorizontal,
                Some(_) => egui::CursorIcon::Grab,
                None => egui::CursorIcon::Default,
            };
            ui.ctx().set_cursor_icon(cursor);
        }

        let Some(p) = pointer else {
            return;
        };

        let step = self.playlist.step_at(p.x);
        let tick = step * T;
        let track = self.playlist.track_at(p.y);

        if response.secondary_clicked() {
            if let Some(i) = self.clip_at(p) {
                self.project.clips.remove(i);
                self.playlist.selected_clip = None;
                self.song_dirty = true;
            }

            return;
        }

        if response.double_clicked() {
            match self.clip_at(p).map(|i| (i, self.project.clips[i].kind.clone())) {
                Some((_, ClipKind::Pattern(pattern))) => {
                    self.select_pattern(pattern);
                    self.show_window(View::Rack);
                }
                Some((i, ClipKind::Audio(_))) => self.open_clip_window(i),
                // A stem: double-click switches its track between Wet and Dry.
                Some((i, ClipKind::Stem(_))) => {
                    let track = self.project.clips[i].track;
                    let dry = self.project.tracks.get(track).is_some_and(|t| t.dry);
                    self.switch_stems(Some(track), !dry);
                }
                None => {}
            }

            return;
        }

        if ui.input(|i| i.pointer.primary_pressed()) && grid.contains(p) {
            match self.clip_at(p) {
                Some(i) if (self.clip_rect(&self.project.clips[i]).right() - p.x) < EDGE => {
                    self.playlist.selected_clip = Some(i);
                    self.playlist.drag = Some(Drag::Resize { clip: i })
                }
                Some(i) => {
                    self.playlist.selected_clip = Some(i);
                    let clip = &self.project.clips[i];
                    self.playlist.drag =
                        Some(Drag::Move { clip: i, grab: tick - clip.start as f64, track_grab: track - clip.track as i64 });
                    let kind = clip.kind.clone();

                    // Picking a clip makes it the brush; a pattern also opens in the rack. (Stems
                    // belong to their track: they aren't painted elsewhere.)
                    match kind {
                        ClipKind::Pattern(pattern) => self.select_pattern(pattern),
                        ClipKind::Audio(_) => self.playlist.brush = Some(kind),
                        ClipKind::Stem(_) => {}
                    }
                }
                None if track >= 0 && (track as usize) < self.playlist.rows_shown(self.project.tracks.len()) => {
                    while track as usize >= self.project.tracks.len() && self.project.add_track() {}
                    let track = track.min(self.project.tracks.len() as i64 - 1);
                    let kind = self.brush();
                    let start = if free { tick as u64 } else { self.playlist.snap_down(tick as u64) };
                    let length = self.project.natural_length(&kind, self.tempo, self.sample_rate());
                    self.project.clips.push(ClipUi { track: track as usize, start, length, offset: 0, kind, edit: None });
                    self.playlist.selected_clip = Some(self.project.clips.len() - 1);
                    self.playlist.drag = Some(Drag::Move { clip: self.project.clips.len() - 1, grab: tick - start as f64, track_grab: 0 });
                    self.song_dirty = true;
                }
                None => {}
            }
        }

        if response.dragged() || ui.input(|i| i.pointer.primary_down()) {
            let mut last_track = self.project.tracks.len().saturating_sub(1) as i64;

            match self.playlist.drag {
                Some(Drag::Move { clip, grab, track_grab }) if clip < self.project.clips.len() => {
                    let start = self.playlist.snap_round((tick - grab) / T, free);
                    let wanted = (track - track_grab).clamp(0, gill_engine::song::MAX_TRACKS as i64 - 1);

                    while wanted > last_track && self.project.add_track() {
                        last_track += 1;
                    }

                    let new_track = wanted.min(last_track) as usize;
                    let c = &mut self.project.clips[clip];

                    if c.start != start || c.track != new_track {
                        c.start = start;
                        c.track = new_track;
                        self.song_dirty = true;
                    }
                }
                Some(Drag::Resize { clip }) if clip < self.project.clips.len() => {
                    let c = &self.project.clips[clip];
                    let end = self.playlist.snap_round(step, free).max(c.start + 1);
                    let length = end - c.start;

                    if length != c.length {
                        self.project.clips[clip].length = length;
                        self.song_dirty = true;
                    }
                }
                _ => {}
            }
        }

        if !ui.input(|i| i.pointer.primary_down()) && matches!(self.playlist.drag, Some(Drag::Move { .. } | Drag::Resize { .. })) {
            self.playlist.drag = None;
        }
    }

    /// The ruler: click or drag to set where the song plays from; double-click and drag to select a
    /// stretch (playback loops it, export takes just it). A click outside the selection, or a
    /// right-click, clears it.
    fn playlist_ruler_input(&mut self, ui: &mut egui::Ui, ruler: Rect) {
        let response = ui.interact(ruler, ui.scope_id().with("playlist-ruler"), Sense::click_and_drag());
        let free = ui.input(|i| i.modifiers.alt);
        // Selections and the start point fall on steps: the snap grid, or the nearest step when it's finer.
        let step_at = |state: &PlaylistState, x: f32| {
            let grid = if free { TICKS_PER_STEP } else { state.snap.max(TICKS_PER_STEP) };
            ((state.step_at(x) * T / grid as f64).round() as u64 * grid) / TICKS_PER_STEP
        };

        if response.secondary_clicked() {
            self.set_selection(None);
        }

        // A press that began on the ruler (counted even when the button is already up again).
        let pressed = ui
            .input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. } => Some(*pos),
                    _ => None,
                })
            })
            .filter(|p| ruler.contains(*p) && ui.ctx().layer_id_at(*p) == Some(ui.layer_id()));

        if let Some(p) = pressed {
            let step = step_at(&self.playlist, p.x);
            let now = ui.input(|i| i.time);
            let double = now - self.playlist.last_ruler_press < 0.4;
            self.playlist.last_ruler_press = now;

            if double {
                self.playlist.drag = Some(Drag::Select { anchor: step });
            } else {
                // A click outside the selection clears it.
                if self.playlist.selection.is_some_and(|(a, b)| step < a || step >= b) {
                    self.set_selection(None);
                }

                self.playlist.drag = Some(Drag::Position);
            }
        }

        if response.is_pointer_button_down_on()
            && let Some(p) = response.interact_pointer_pos()
        {
            let step = step_at(&self.playlist, p.x);

            match self.playlist.drag {
                Some(Drag::Select { anchor }) => {
                    let selection = (anchor.min(step), anchor.max(step));

                    if self.playlist.selection != Some(selection) {
                        self.playlist.selection = Some(selection);
                    }
                }
                Some(Drag::Position) if self.playlist.selection.is_none() && step != self.position => self.set_position(step),
                _ => {}
            }
        } else if let Some(Drag::Select { .. }) = self.playlist.drag {
            // Released: an empty selection is none.
            let selection = self.playlist.selection.filter(|(a, b)| b > a);
            self.playlist.drag = None;
            self.set_selection(selection);
        } else if matches!(self.playlist.drag, Some(Drag::Position)) {
            self.playlist.drag = None;
        }

        response.on_hover_text(
            "Click or drag: where the song plays from · double-click and drag: select a stretch to loop and export · right-click: clear",
        );
    }

    /// Sets (or clears) the selection, and has the engine loop it in song mode.
    pub(super) fn set_selection(&mut self, selection: Option<(u64, u64)>) {
        self.playlist.selection = selection;
        self.send(Command::SetRange(selection));

        if let Some((start, _)) = selection {
            self.set_mode(PlayMode::Song);
            self.position = start;
            self.send(Command::SetPosition(start));
        }
    }

    fn draw_grid(&self, painter: &egui::Painter, grid: Rect) {
        let state = &self.playlist;
        let tracks = self.project.tracks.len();
        // Empty rows go on down to the bottom: painting on one adds the tracks it needs.
        let rows = state.rows_shown(tracks);

        // Rows: every other track a shade lighter.
        for track in 0..rows {
            let top = state.y_of(track);

            if top > grid.bottom() || top + state.track_height < grid.top() {
                continue;
            }

            let row = Rect::from_min_size(pos2(grid.left(), top), vec2(grid.width(), state.track_height));

            if track % 2 == 1 {
                painter.rect_filled(row, CornerRadius::ZERO, panel().gamma_multiply(0.6));
            }

            painter.hline(grid.x_range(), top + state.track_height, Stroke::new(1.0, line().gamma_multiply(0.7)));
        }

        // Beat and bar lines (beats only when there's room for them).
        let first = (state.scroll.x / state.zoom).floor() as u64;
        let last = ((state.scroll.x + grid.width()) / state.zoom).ceil() as u64;
        let show_beats = state.zoom * STEPS_PER_BEAT as f32 >= 10.0;
        let bottom = state.y_of(rows).min(grid.bottom());

        for step in first..=last {
            if step.is_multiple_of(STEPS_PER_BAR as u64) {
                painter.vline(state.x_of(step as f64), grid.top()..=bottom, Stroke::new(1.0, line_bright().gamma_multiply(0.8)));
            } else if show_beats && step.is_multiple_of(STEPS_PER_BEAT as u64) {
                painter.vline(state.x_of(step as f64), grid.top()..=bottom, Stroke::new(1.0, line().gamma_multiply(0.7)));
            }
        }

        // The selection, over the tracks.
        if let Some((a, b)) = state.selection {
            let band = Rect::from_x_y_ranges(state.x_of(a as f64)..=state.x_of(b as f64), grid.top()..=bottom);
            painter.rect_filled(band, CornerRadius::ZERO, accent().gamma_multiply(0.06));
        }

        // The end of the song, where it loops.
        if !self.project.clips.is_empty() {
            let x = state.x_of(self.project.end() as f64);
            painter.vline(x, grid.top()..=bottom, Stroke::new(1.0, accent().gamma_multiply(0.35)));
        }
    }

    /// While recording: the take so far, growing on its track, drawn as it comes in.
    fn draw_recording(&self, painter: &egui::Painter) {
        let Some(recording) = &self.recording else {
            return;
        };

        let state = &self.playlist;
        let grid = painter.clip_rect();
        let step_seconds = 60.0 / self.tempo / STEPS_PER_BEAT as f64;
        let seconds = recording.peaks.len() as f64 / super::recording::PEAKS_PER_SECOND;
        let top = state.y_of(recording.track);
        let rect = Rect::from_min_max(
            pos2(state.x_of(recording.start as f64), top + 3.0),
            pos2(
                state.x_of(recording.start as f64 + seconds / step_seconds).max(state.x_of(recording.start as f64) + 4.0),
                top + state.track_height - 3.0,
            ),
        );

        if !rect.intersects(grid) {
            return;
        }

        painter.rect_filled(rect, CornerRadius::same(4), warning().gamma_multiply(0.12));
        let body = Rect::from_min_max(pos2(rect.left(), rect.top() + 15.0), pos2(rect.right(), rect.bottom() - 3.0));
        let (middle, half) = (body.center().y, body.height() * 0.5);

        for x in rect.left().max(grid.left()) as i32..rect.right().min(grid.right()) as i32 {
            let at = (state.step_at(x as f32) - recording.start as f64) * step_seconds * super::recording::PEAKS_PER_SECOND;

            if let Some(&level) = recording.peaks.get(at.max(0.0) as usize) {
                let h = level.sqrt() * half;
                painter.vline(x as f32 + 0.5, (middle - h)..=(middle + h), Stroke::new(1.0, warning()));
            }
        }

        painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.5, warning()), StrokeKind::Inside);
        painter.text(
            pos2(rect.left().max(grid.left()) + 6.0, rect.top() + 8.0),
            Align2::LEFT_CENTER,
            "\u{25cf} REC",
            mono_bold(10.0),
            warning(),
        );
    }

    fn draw_clips(&self, painter: &egui::Painter) {
        let state = &self.playlist;
        let step_frames = self.sample_rate() * 60.0 / self.tempo / STEPS_PER_BEAT as f64;
        let grid = painter.clip_rect();

        for clip in &self.project.clips {
            let rect = self.clip_rect(clip);

            if !rect.intersects(grid) {
                continue;
            }

            let muted = self.project.tracks.get(clip.track).is_some_and(|t| t.muted);
            let fade = |c: Color32| if muted { c.gamma_multiply(0.35) } else { c };
            let audio = matches!(clip.kind, ClipKind::Audio(_) | ClipKind::Stem(_));
            painter.rect_filled(rect, CornerRadius::same(4), fade(if audio { audio_fill() } else { pattern_fill() }));
            let body = Rect::from_min_max(pos2(rect.left(), rect.top() + 15.0), pos2(rect.right(), rect.bottom() - 3.0));

            match &clip.kind {
                ClipKind::Pattern(index) => {
                    // The pattern's hits, repeating along the clip.
                    if let Some(pattern) = self.project.patterns.get(*index)
                        && state.zoom >= 2.0
                    {
                        let width = (state.zoom * 0.55).clamp(1.0, 6.0);

                        // Its steps fall every step's worth of ticks from where its first would be.
                        let t = TICKS_PER_STEP as i64;
                        let base = clip.start as i64 - clip.offset as i64;
                        let mut k = (clip.start as i64 - base + t - 1).div_euclid(t);

                        loop {
                            let tick = base + k * t;
                            let step = k.rem_euclid(pattern.length.max(1) as i64) as usize;
                            let x = state.x_of(tick as f64 / T);
                            k += 1;

                            if tick >= clip.end() as i64 || x > grid.right() {
                                break;
                            }

                            if x + state.zoom >= grid.left() && pattern.any_on(step) {
                                painter.rect_filled(
                                    Rect::from_min_size(pos2(x + 1.0, body.top() + 2.0), vec2(width, body.height() - 4.0)),
                                    CornerRadius::same(1),
                                    fade(accent().gamma_multiply(0.85)),
                                );
                            }
                        }
                    }
                }
                ClipKind::Audio(_) | ClipKind::Stem(_) => {
                    let sample = match &clip.kind {
                        ClipKind::Audio(sample) => Some(sample),
                        ClipKind::Stem(stem) => self.playing_stem(clip.track, stem),
                        ClipKind::Pattern(_) => None,
                    };

                    // A stem with no sound in it says so (it's not an error: the source was silent).
                    let silent = matches!(clip.kind, ClipKind::Stem(_)) && self.project.tracks.get(clip.track).is_some_and(|t| t.silent);
                    let note = if sample.is_none() {
                        Some("Loading…")
                    } else if silent {
                        Some("Silent stem")
                    } else {
                        None
                    };

                    if let Some(note) = note {
                        painter.text(
                            pos2(rect.left().max(grid.left()) + 8.0, body.center().y),
                            Align2::LEFT_CENTER,
                            note,
                            sans(11.5),
                            text_faint(),
                        );
                    }

                    // The waveform, one line per pixel.
                    if let Some(sample) = sample
                        && let Some(overview) = self.overview_of(sample)
                    {
                        let frames = sample.frames().max(1) as f64;
                        let middle = body.center().y;
                        let half = body.height() * 0.5;
                        let from = rect.left().max(grid.left()) as i32;
                        let to = rect.right().min(grid.right()) as i32;

                        for x in from..to {
                            let step = state.step_at(x as f32) - (clip.start as f64 - clip.offset as f64) / T;
                            let frame = step * step_frames;

                            if frame < 0.0 || frame >= frames {
                                continue;
                            }

                            let level = overview[((frame / frames) * overview.len() as f64) as usize % overview.len()];
                            let h = level.sqrt() * half;
                            painter.vline(x as f32 + 0.5, (middle - h)..=(middle + h), Stroke::new(1.0, fade(wave())));
                        }
                    }
                }
            }

            let selected =
                state.selected_clip.is_some_and(|i| std::ptr::eq(&self.project.clips[i.min(self.project.clips.len() - 1)], clip));
            let stroke = if selected {
                Stroke::new(2.0, text())
            } else {
                Stroke::new(1.0, fade(if audio { wave().gamma_multiply(0.7) } else { accent() }))
            };
            painter.rect_stroke(rect, CornerRadius::same(4), stroke, StrokeKind::Inside);

            if rect.width() > 34.0 {
                let mut name = self.project.clip_name(&clip.kind);

                // A stem says which version is playing.
                if let ClipKind::Stem(_) = &clip.kind {
                    let dry = self.project.tracks.get(clip.track).is_some_and(|t| t.dry);
                    name = format!("{name} · {}", if dry { "Dry" } else { "Wet" });
                }

                let name = elide(&name, ((rect.width() - 12.0) / 6.5).max(3.0) as usize);
                painter.text(
                    pos2(rect.left().max(grid.left()) + 6.0, rect.top() + 8.0),
                    Align2::LEFT_CENTER,
                    name,
                    mono_bold(10.0),
                    fade(if audio { text_dim() } else { accent_bright() }),
                );
            }
        }
    }

    fn draw_ruler(&self, painter: &egui::Painter, ruler: Rect) {
        let state = &self.playlist;
        painter.rect_filled(ruler, CornerRadius::ZERO, background());

        // The selection, as a band on the ruler.
        if let Some((a, b)) = state.selection {
            let band = Rect::from_x_y_ranges(state.x_of(a as f64)..=state.x_of(b as f64), ruler.y_range());
            painter.rect_filled(band, CornerRadius::ZERO, accent().gamma_multiply(0.35));
            painter.vline(band.left(), ruler.y_range(), Stroke::new(1.5, accent_bright()));
            painter.vline(band.right(), ruler.y_range(), Stroke::new(1.5, accent_bright()));
        }

        painter.hline(ruler.x_range(), ruler.bottom() - 0.5, Stroke::new(1.0, line_bright()));

        // Bar numbers, thinned out when zoomed out.
        let bar_width = state.zoom * STEPS_PER_BAR as f32;
        let every = [1u64, 2, 4, 8, 16, 32].into_iter().find(|&n| bar_width * n as f32 >= 36.0).unwrap_or(64);
        let first_bar = (state.scroll.x / bar_width).floor() as u64;
        let last_bar = ((state.scroll.x + ruler.width()) / bar_width).ceil() as u64;

        for bar in first_bar..=last_bar {
            if !bar.is_multiple_of(every) {
                continue;
            }

            let x = state.x_of((bar * STEPS_PER_BAR as u64) as f64);

            if x >= ruler.left() - 1.0 && x <= ruler.right() {
                painter.vline(x, (ruler.bottom() - 7.0)..=ruler.bottom(), Stroke::new(1.0, text_faint()));
                painter.text(pos2(x + 8.0, ruler.center().y - 2.0), Align2::LEFT_CENTER, format!("{}", bar + 1), mono(10.5), text_dim());
            }
        }

        // Where the song plays from.
        let x = state.x_of(self.position as f64);

        if x >= ruler.left() - 6.0 && x <= ruler.right() {
            let tip = pos2(x, ruler.bottom() - 2.0);
            let marker = vec![pos2(x - 5.0, ruler.top() + 8.0), pos2(x + 5.0, ruler.top() + 8.0), tip];
            painter.add(egui::Shape::convex_polygon(
                marker,
                if self.mode == PlayMode::Song { accent() } else { text_faint() },
                Stroke::NONE,
            ));
        }
    }

    fn draw_headers(&mut self, ui: &mut egui::Ui, painter: &egui::Painter, headers: Rect) {
        let painter = painter.with_clip_rect(headers);

        let height = self.playlist.track_height;

        for track in 0..self.project.tracks.len() {
            let top = self.playlist.y_of(track);

            if top > headers.bottom() || top + height < headers.top() {
                continue;
            }

            let row = Rect::from_min_size(pos2(headers.left(), top), vec2(headers.width() - 10.0, height)).shrink2(vec2(0.0, 3.0));
            let inner = (row.height() - 6.0).min(26.0);
            let t = &self.project.tracks[track];
            painter.rect_filled(row, CornerRadius::same(RADIUS), panel());
            painter.rect_stroke(row, CornerRadius::same(RADIUS), Stroke::new(1.0, line()), StrokeKind::Inside);

            // The light: click to mute, right-click to hear only this track (again for all).
            let light = Rect::from_center_size(pos2(row.left() + 16.0, row.center().y), vec2(22.0, 22.0));
            let lit = if t.muted { text_faint().gamma_multiply(0.5) } else { accent() };
            painter.circle_filled(light.center(), 4.5, lit);
            let visible = light.intersect(headers);

            if visible.is_positive() {
                let response = ui.interact(visible, ui.scope_id().with(("track-light", track)), Sense::click());

                if response.clicked() {
                    self.project.tracks[track].muted = !self.project.tracks[track].muted;
                    self.song_dirty = true;
                }

                if response.secondary_clicked() {
                    let muted: Vec<bool> = self.project.tracks.iter().map(|t| t.muted).collect();

                    for (t, m) in self.project.tracks.iter_mut().zip(crate::project::solo_flags(&muted, track)) {
                        t.muted = m;
                    }

                    self.song_dirty = true;
                }

                let t = &self.project.tracks[track];
                response.on_hover_text(if t.muted {
                    "Muted: click to unmute · right-click to solo"
                } else {
                    "Click to mute · right-click to hear only this track"
                });
            }

            // A track of stems: its Wet/Dry switch, left of the mixer track.
            let stems = self.project.track_stems(track);
            let switch_width = if stems.is_some() { 26.0 } else { 0.0 };

            if let Some(both) = stems {
                let dry = self.project.tracks[track].dry;
                let switch = Rect::from_min_max(
                    pos2(row.right() - 36.0 - switch_width, row.center().y - inner.min(22.0) / 2.0),
                    pos2(row.right() - 38.0, row.center().y + inner.min(22.0) / 2.0),
                )
                .intersect(headers);

                if switch.is_positive() {
                    let response = ui.interact(switch, ui.scope_id().with(("track-version", track)), Sense::click());
                    let fill = if dry { raised() } else { accent_deep() };
                    painter.rect_filled(switch, CornerRadius::same(4), if response.hovered() && both { line() } else { fill });
                    painter.text(
                        switch.center(),
                        Align2::CENTER_CENTER,
                        if dry { "D" } else { "W" },
                        mono_bold(10.5),
                        if dry { text() } else { accent_bright() },
                    );

                    if response.clicked() && both {
                        self.switch_stems(Some(track), !dry);
                    }

                    response.on_hover_text(match (both, dry) {
                        (true, false) => "Wet: with every FL Studio mixer effect · click for Dry",
                        (true, true) => "Dry: with the mixer effects off · click for Wet",
                        (false, false) => "Wet (this stem has no Dry version)",
                        (false, true) => "Dry (this stem has no Wet version)",
                    });
                }
            }

            // The name: hover and click to rename (where the whole row shows).
            let t = &self.project.tracks[track];
            let name_rect = Rect::from_min_max(
                pos2(light.right() + 2.0, row.center().y - inner / 2.0),
                pos2(row.right() - 36.0 - switch_width, row.center().y + inner / 2.0),
            );

            let color = if t.muted { text_dim() } else { text() };

            if headers.contains_rect(row) {
                let name = t.name.clone();

                if let Some(renamed) =
                    crate::widgets::inline_name(ui, name_rect, ui.scope_id().with(("track-name", track)), &name, sans_medium(13.0), color)
                {
                    self.project.tracks[track].name = renamed;
                }
            } else {
                painter.text(pos2(name_rect.left() + 6.0, row.center().y), Align2::LEFT_CENTER, &t.name, sans_medium(13.0), color);
            }

            // Where its audio clips play: click to choose a mixer track.
            let t = &self.project.tracks[track];
            let route_rect = Rect::from_min_max(
                pos2(row.right() - 34.0, row.center().y - inner.min(22.0) / 2.0),
                pos2(row.right() - 6.0, row.center().y + inner.min(22.0) / 2.0),
            )
            .intersect(headers);

            if route_rect.is_positive() {
                let response = ui.interact(route_rect, ui.scope_id().with(("track-route", track)), Sense::click());
                let route = t.route;
                let mut chosen = None;

                if response.hovered() {
                    painter.rect_filled(route_rect, CornerRadius::same(4), raised());
                }

                let label = if route == gill_engine::MASTER { "M".to_owned() } else { format!("\u{2192}{route}") };
                painter.text(
                    route_rect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    mono(10.0),
                    if route == gill_engine::MASTER { text_faint() } else { accent_bright() },
                );
                super::rack::route_menu(&response, &self.project.mixer, route, |track| chosen = Some(track));
                response.on_hover_text(format!(
                    "Audio clips here play through: {}\nClick to choose a mixer track",
                    self.project.mixer[route].name
                ));

                if let Some(track_route) = chosen {
                    self.project.tracks[track].route = track_route;
                    self.song_dirty = true;
                }
            }
        }
    }
}
