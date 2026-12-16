//! Small controls shared by the views: chips, slim sliders, captions.

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, vec2};

use crate::theme::{self, *};

/// Where the pointer is, if it is over `rect` in this ui's own window: `None` when another
/// window or panel sits on top of `rect` there. Raw scroll and pinch input must go through
/// this, or a trackpad swipe over one window also moves the one underneath it.
pub fn pointer_over(ui: &egui::Ui, rect: Rect) -> Option<Pos2> {
    ui.rect_contains_pointer(rect).then(|| ui.input(|i| i.pointer.hover_pos())).flatten()
}

/// Takes the vertical scroll for a control under the pointer, so the scroll area around it
/// doesn't also move.
pub fn take_scroll_y(ui: &egui::Ui) -> f32 {
    ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y))
}

/// A slim horizontal slider drawn as a bar: drag to change, double-click to reset.
#[allow(clippy::too_many_arguments)]
pub fn mini_slider(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    rect: Rect,
    id: egui::Id,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    reset: f32,
    bipolar: bool,
    text: impl Fn(f32) -> String,
) -> Option<f32> {
    let response = ui.interact(rect, id, Sense::click_and_drag());
    let (min, max) = (*range.start(), *range.end());
    let span = max - min;
    let mut changed = None;

    if response.dragged() {
        let fine = ui.input(|i| i.modifiers.shift);
        let delta = response.drag_delta().x - response.drag_delta().y;
        let new = (value + delta / rect.width() * span * if fine { 0.2 } else { 1.0 }).clamp(min, max);

        if (new - value).abs() > f32::EPSILON {
            changed = Some(new);
        }
    }

    if response.double_clicked() {
        changed = Some(reset);
    }

    let shown = changed.unwrap_or(value);
    let active = response.hovered() || response.dragged();
    let track = Rect::from_center_size(rect.center(), vec2(rect.width(), 4.0));
    painter.rect_filled(track, CornerRadius::same(2), if active { line_bright() } else { line() });

    let position = |v: f32| track.left() + (v - min) / span * track.width();
    let from = if bipolar { position((min + max) * 0.5) } else { track.left() };
    let to = position(shown);
    painter.rect_filled(
        Rect::from_x_y_ranges(from.min(to)..=from.max(to), track.y_range()),
        CornerRadius::same(2),
        if active { accent_bright() } else { accent() },
    );

    if bipolar {
        painter.vline(position((min + max) * 0.5), track.y_range().expand(3.0), Stroke::new(1.0, text_faint()));
    }

    painter.circle_filled(Pos2::new(to, track.center().y), if active { 5.0 } else { 4.0 }, theme::text());
    response.on_hover_text(format!("{}\nDrag to change · Shift for fine · double-click to reset", text(shown)));
    changed
}

pub fn pan_text(pan: f32) -> String {
    let percent = (pan * 100.0).round() as i32;

    match percent {
        0 => "Pan centre".into(),
        p if p < 0 => format!("Pan {}% left", -p),
        p => format!("Pan {p}% right"),
    }
}

/// A small toggle with mono capitals, lit blue when on.
pub fn chip(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let font = mono_bold(10.5);
    let text = theme::caption(label);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text, font, theme::text()));
    let size = vec2(galley.size().x + 20.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter();
    let hovered = response.hovered();
    painter.rect_filled(
        rect,
        CornerRadius::same(RADIUS),
        if on {
            accent_deep()
        } else if hovered {
            raised()
        } else {
            panel()
        },
    );
    painter.rect_stroke(rect, CornerRadius::same(RADIUS), Stroke::new(1.0, if on { accent() } else { line_bright() }), StrokeKind::Inside);
    painter.galley(rect.center() - galley.size() * 0.5, galley, if on { accent_bright() } else { text_dim() });
    response
}

pub fn caption(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(theme::caption(text)).font(mono(10.5)).color(text_dim()));
}

pub fn elide(text: &str, max: usize) -> String {
    if text.chars().count() <= max { text.to_owned() } else { text.chars().take(max - 1).collect::<String>() + "…" }
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// The plugins' knob: a ring with the value in blue (from the centre for settings that go both
/// ways), a dark cap with a pointer, the name above and the value below. Drag up or down (Shift
/// for fine), scroll, or double-click to reset. Returns the new value when it changes.
pub fn knob(ui: &mut egui::Ui, id: egui::Id, info: &gill_engine::gill_dsp::ParamInfo, value: f32, enabled: bool) -> Option<f32> {
    const WIDTH: f32 = 84.0;
    const DIAL: f32 = 52.0;
    let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, 104.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let dial = Rect::from_center_size(egui::pos2(rect.center().x, rect.top() + 26.0 + DIAL * 0.5), vec2(DIAL, DIAL));
    let response = ui.interact(dial.expand(6.0), id, if enabled { Sense::click_and_drag() } else { Sense::hover() });
    let mut position = info.to_normalized(value);
    let mut changed = None;

    if response.dragged() {
        let fine = ui.input(|i| i.modifiers.shift);
        position = (position - response.drag_delta().y / if fine { 600.0 } else { 160.0 }).clamp(0.0, 1.0);
        changed = Some(info.from_normalized(position));
    }

    if response.hovered() && enabled {
        let scroll = take_scroll_y(ui);

        if scroll != 0.0 {
            position = (position + scroll / 600.0).clamp(0.0, 1.0);
            changed = Some(info.from_normalized(position));
        }
    }

    if response.double_clicked() {
        changed = Some(info.default);
    }

    // A choice moves in whole steps: only report actual changes.
    let changed = changed.filter(|v| (v - value).abs() > f32::EPSILON);
    let shown = changed.unwrap_or(value);
    let position = info.to_normalized(shown);
    let active = enabled && (response.hovered() || response.dragged());
    let center = dial.center();
    let radius = DIAL * 0.5;

    // The ring runs 270°, from bottom-left round to bottom-right.
    let angle = |p: f32| std::f32::consts::PI * (0.75 + 1.5 * p);
    let arc = |from: f32, to: f32, r: f32| -> Vec<egui::Pos2> {
        let steps = ((to - from).abs() * 48.0).ceil().max(2.0) as usize;
        (0..=steps).map(|k| from + (to - from) * k as f32 / steps as f32).map(|a| center + r * vec2(a.cos(), a.sin())).collect()
    };
    painter.add(egui::Shape::line(arc(angle(0.0), angle(1.0), radius), Stroke::new(3.0, line_bright())));
    let bipolar = info.min < 0.0 && info.max > 0.0 && !info.is_discrete();
    let from = if bipolar { info.to_normalized(0.0) } else { 0.0 };

    if (position - from).abs() > 1e-3 {
        let color = if !enabled {
            text_faint()
        } else if active {
            accent_bright()
        } else {
            accent()
        };
        painter.add(egui::Shape::line(arc(angle(from.min(position)), angle(from.max(position)), radius), Stroke::new(3.0, color)));
    }

    painter.circle_filled(center, radius - 7.0, if active { raised() } else { panel() });
    painter.circle_stroke(center, radius - 7.0, Stroke::new(1.0, line_bright()));
    let a = angle(position);
    let pointer = vec2(a.cos(), a.sin());
    painter.line_segment(
        [center + pointer * (radius - 19.0), center + pointer * (radius - 10.0)],
        Stroke::new(2.5, if enabled { text() } else { text_faint() }),
    );

    painter.text(
        egui::pos2(rect.center().x, rect.top() + 8.0),
        egui::Align2::CENTER_CENTER,
        theme::caption(info.name),
        mono(10.0),
        if enabled { text_dim() } else { text_faint() },
    );
    painter.text(
        egui::pos2(rect.center().x, rect.bottom() - 9.0),
        egui::Align2::CENTER_CENTER,
        info.format(shown),
        sans_medium(13.0),
        if enabled { text() } else { text_faint() },
    );

    if enabled {
        response.on_hover_text("Drag up or down · Shift for fine · double-click to reset");
    }

    changed
}

/// A vertical level bar: `fill` is 0..1 from the bottom (or from the top when `from_top`).
pub fn level_bar(painter: &egui::Painter, rect: Rect, fill: f32, color: Color32, from_top: bool) {
    painter.rect_filled(rect, CornerRadius::same(3), line());
    let height = rect.height() * fill.clamp(0.0, 1.0);

    if height > 0.5 {
        let bar = if from_top {
            Rect::from_min_size(rect.min, vec2(rect.width(), height))
        } else {
            Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - height), rect.max)
        };
        painter.rect_filled(bar, CornerRadius::same(3), color);
    }
}

/// Where a level in dBFS sits on a meter that shows -60..+6 dB.
pub fn meter_position(db: f32) -> f32 {
    ((db + 60.0) / 66.0).clamp(0.0, 1.0)
}

pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1e-6).log10()
}

/// A fader's gain as people read it: "+1.2 dB", "-6.0 dB", "-inf".
pub fn gain_text(gain: f32) -> String {
    if gain < 1e-4 {
        return "\u{2212}\u{221e} dB".into();
    }

    let db = gain_to_db(gain);
    let db = if db.abs() < 0.05 { 0.0 } else { db };
    format!("{}{db:.1} dB", if db > 0.0 { "+" } else { "" }).replace('-', "\u{2212}")
}

/// A name you can rename where it stands: hovering outlines it, clicking edits it, Enter (or
/// clicking away) keeps the change. Returns the new name when it changes (never empty).
pub fn inline_name(ui: &mut egui::Ui, rect: Rect, id: egui::Id, current: &str, font: egui::FontId, color: Color32) -> Option<String> {
    let editing = ui.memory(|m| m.has_focus(id));
    let hovered = ui.rect_contains_pointer(rect);

    if editing {
        ui.painter().rect_filled(rect, CornerRadius::same(4), raised());
        ui.painter().rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, accent()), StrokeKind::Inside);
    } else if hovered {
        ui.painter().rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, line_bright()), StrokeKind::Inside);
    }

    // While editing, the text lives here, so the name only changes once the edit is done.
    let mut text = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| current.to_owned());
    // Centred in the box: the margin takes what the line doesn't.
    let line = ui.fonts_mut(|f| f.row_height(&font));
    let margin = vec2(6.0, ((rect.height() - line) * 0.5).max(0.0));
    let edit = egui::TextEdit::singleline(&mut text).id(id).frame(egui::Frame::NONE).font(font).text_color(color).margin(margin);
    let response = ui.put(rect, edit);
    let mut renamed = None;

    if response.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text.clone()));
    } else {
        ui.data_mut(|d| d.remove::<String>(id));

        if response.lost_focus() && !text.trim().is_empty() && text.trim() != current {
            renamed = Some(text.trim().to_owned());
        }
    }

    response.on_hover_text("Click to rename");
    renamed
}

#[cfg(test)]
mod scroll_tests {
    use super::*;
    use eframe::egui::{Context, Event, Id, Order, RawInput, pos2};

    /// One frame: a big "playlist" area with a smaller "mixer" window on top of part of it.
    /// Returns what `pointer_over` said in each.
    fn frame(ctx: &Context, pointer: Pos2) -> (Option<Pos2>, Option<Pos2>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            events: vec![Event::PointerMoved(pointer)],
            ..Default::default()
        };
        let mut seen = (None, None);
        let mut output = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            let below = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 400.0));
            let above = Rect::from_min_size(pos2(100.0, 200.0), vec2(300.0, 300.0));
            egui::Area::new(Id::unique("playlist")).order(Order::Middle).fixed_pos(below.min).show(&ctx, |ui| {
                ui.allocate_rect(Rect::from_min_size(below.min, below.size()), Sense::hover());
                seen.0 = pointer_over(ui, below);
            });
            egui::Area::new(Id::unique("mixer")).order(Order::Foreground).fixed_pos(above.min).show(&ctx, |ui| {
                ui.allocate_rect(Rect::from_min_size(above.min, above.size()), Sense::hover());
                seen.1 = pointer_over(ui, above);
            });
        });
        output.textures_delta.clear();
        seen
    }

    #[test]
    fn scroll_over_a_window_does_not_reach_the_one_under_it() {
        let ctx = Context::default();
        // New areas are sized invisibly first, and layers are hit-tested against the previous
        // frame, so let them settle.
        for _ in 0..3 {
            frame(&ctx, pos2(200.0, 300.0));
        }
        let (playlist, mixer) = frame(&ctx, pos2(200.0, 300.0));
        assert!(mixer.is_some(), "the mixer is under the pointer");
        assert!(playlist.is_none(), "the playlist is covered by the mixer there");

        let (playlist, mixer) = frame(&ctx, pos2(50.0, 50.0));
        assert!(playlist.is_some(), "uncovered playlist still scrolls");
        assert!(mixer.is_none());
    }
}
