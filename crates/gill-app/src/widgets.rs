//! Small controls shared by the views: chips, slim sliders, captions.

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, vec2};

use crate::theme::{self, *};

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
    painter.rect_filled(track, CornerRadius::same(2), if active { LINE_BRIGHT } else { LINE });

    let position = |v: f32| track.left() + (v - min) / span * track.width();
    let from = if bipolar { position((min + max) * 0.5) } else { track.left() };
    let to = position(shown);
    painter.rect_filled(
        Rect::from_x_y_ranges(from.min(to)..=from.max(to), track.y_range()),
        CornerRadius::same(2),
        if active { ACCENT_BRIGHT } else { ACCENT },
    );

    if bipolar {
        painter.vline(position((min + max) * 0.5), track.y_range().expand(3.0), Stroke::new(1.0, TEXT_FAINT));
    }

    painter.circle_filled(Pos2::new(to, track.center().y), if active { 5.0 } else { 4.0 }, TEXT);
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
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text, font, TEXT));
    let size = vec2(galley.size().x + 20.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter();
    let hovered = response.hovered();
    painter.rect_filled(
        rect,
        CornerRadius::same(RADIUS),
        if on {
            ACCENT_DEEP
        } else if hovered {
            RAISED
        } else {
            PANEL
        },
    );
    painter.rect_stroke(rect, CornerRadius::same(RADIUS), Stroke::new(1.0, if on { ACCENT } else { LINE_BRIGHT }), StrokeKind::Inside);
    painter.galley(rect.center() - galley.size() * 0.5, galley, if on { ACCENT_BRIGHT } else { TEXT_DIM });
    response
}

pub fn caption(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(theme::caption(text)).font(mono(10.5)).color(TEXT_DIM));
}

pub fn elide(text: &str, max: usize) -> String {
    if text.chars().count() <= max { text.to_owned() } else { text.chars().take(max - 1).collect::<String>() + "…" }
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}
