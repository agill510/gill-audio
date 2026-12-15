//! Gill Audio's look: black and blue, IBM Plex Sans for what you read, Plex Mono for captions.
//! The same palette as AG-Tune.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke};

pub const BACKGROUND: Color32 = Color32::from_rgb(0x07, 0x09, 0x0c);
pub const PANEL: Color32 = Color32::from_rgb(0x0c, 0x10, 0x16);
pub const RAISED: Color32 = Color32::from_rgb(0x11, 0x17, 0x20);
pub const LINE: Color32 = Color32::from_rgb(0x19, 0x21, 0x2c);
pub const LINE_BRIGHT: Color32 = Color32::from_rgb(0x26, 0x32, 0x43);
pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xed, 0xf6);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x85, 0x93, 0xa7);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x4a, 0x56, 0x68);
pub const ACCENT: Color32 = Color32::from_rgb(0x4c, 0x8d, 0xff);
pub const ACCENT_BRIGHT: Color32 = Color32::from_rgb(0x8c, 0xb8, 0xff);
/// The mixer's volume faders: a quiet silver, set apart from the blue meters beside them.
pub const VOLUME: Color32 = Color32::from_rgb(0x8e, 0x9a, 0xaa);
pub const VOLUME_BRIGHT: Color32 = Color32::from_rgb(0xc4, 0xcd, 0xd8);
pub const ACCENT_DEEP: Color32 = Color32::from_rgb(0x17, 0x30, 0x5c);
/// Errors and warnings: still in the blue family, lighter so they stand out.
pub const WARNING: Color32 = Color32::from_rgb(0xb8, 0xd0, 0xff);

pub const RADIUS: u8 = 6;

fn medium() -> FontFamily {
    FontFamily::Name("medium".into())
}

fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

fn mono_medium() -> FontFamily {
    FontFamily::Name("mono-medium".into())
}

pub fn sans(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn sans_medium(size: f32) -> FontId {
    FontId::new(size, medium())
}

pub fn sans_semibold(size: f32) -> FontId {
    FontId::new(size, semibold())
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn mono_bold(size: f32) -> FontId {
    FontId::new(size, mono_medium())
}

/// Captions are small mono capitals ("CHANNEL RACK").
pub fn caption(text: &str) -> String {
    text.to_uppercase()
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, bytes: &'static [u8], family: FontFamily| {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
        fonts.families.entry(family).or_default().insert(0, name.into());
    };

    add("plex-sans", include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"), FontFamily::Proportional);
    add("plex-sans-medium", include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf"), medium());
    add("plex-sans-semibold", include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"), semibold());
    add("plex-mono", include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"), FontFamily::Monospace);
    add("plex-mono-medium", include_bytes!("../assets/fonts/IBMPlexMono-Medium.ttf"), mono_medium());
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        use egui::TextStyle;

        style.text_styles = [
            (TextStyle::Small, mono(10.5)),
            (TextStyle::Body, sans(14.0)),
            (TextStyle::Button, sans_medium(13.5)),
            (TextStyle::Heading, sans_semibold(18.0)),
            (TextStyle::Monospace, mono(13.0)),
        ]
        .into();

        let v = &mut style.visuals;
        v.dark_mode = true;
        v.panel_fill = BACKGROUND;
        v.window_fill = RAISED;
        v.window_stroke = Stroke::new(1.0, LINE_BRIGHT);
        v.extreme_bg_color = PANEL;
        v.faint_bg_color = PANEL;
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = ACCENT_DEEP;
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.hyperlink_color = ACCENT_BRIGHT;
        v.window_corner_radius = CornerRadius::same(RADIUS);
        v.menu_corner_radius = CornerRadius::same(RADIUS);

        let radius = CornerRadius::same(RADIUS);
        v.widgets.noninteractive.bg_fill = PANEL;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_DIM);
        v.widgets.inactive.bg_fill = PANEL;
        v.widgets.inactive.weak_bg_fill = PANEL;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE_BRIGHT);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.hovered.bg_fill = RAISED;
        v.widgets.hovered.weak_bg_fill = RAISED;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.7));
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.active.bg_fill = ACCENT_DEEP;
        v.widgets.active.weak_bg_fill = ACCENT_DEEP;
        v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.open = v.widgets.active;
        // Also the title bar of the window in front: a lift, not a blue band.
        v.widgets.open.weak_bg_fill = RAISED;

        for w in
            [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open]
        {
            w.corner_radius = radius;
            w.expansion = 0.0;
        }

        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.interact_size.y = 30.0;
    });
}
