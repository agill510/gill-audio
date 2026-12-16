//! Gill Audio's look: black and blue, Manrope for what you read, JetBrains Mono for captions and numbers.
//! The same palette as Gill-Tune.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke};

/// A skin: every colour the app draws with. Switch with [`set_skin`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Skin {
    pub name: &'static str,
    pub background: Color32,
    pub panel: Color32,
    pub raised: Color32,
    /// The step grid's every other beat, and the displays' wells.
    pub well: Color32,
    pub line: Color32,
    pub line_bright: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_bright: Color32,
    pub accent_deep: Color32,
    /// Errors, warnings and levels over 0 dB: in the accent's family, lighter so they stand out.
    pub warning: Color32,
    /// The mixer's volume faders: quiet, set apart from the meters beside them.
    pub volume: Color32,
    pub volume_bright: Color32,
    /// Audio clips' waveforms and input meters.
    pub wave: Color32,
    pub pattern_fill: Color32,
    pub audio_fill: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The skins, the first being the default. Each keeps the black-and-one-colour look.
pub const SKINS: [Skin; 6] = [
    Skin {
        name: "Midnight",
        background: rgb(0x07090c),
        panel: rgb(0x0c1016),
        raised: rgb(0x111720),
        well: rgb(0x0f141c),
        line: rgb(0x19212c),
        line_bright: rgb(0x263243),
        text: rgb(0xe6edf6),
        text_dim: rgb(0x8593a7),
        text_faint: rgb(0x4a5668),
        accent: rgb(0x4c8dff),
        accent_bright: rgb(0x8cb8ff),
        accent_deep: rgb(0x17305c),
        warning: rgb(0xb8d0ff),
        volume: rgb(0x8e9aaa),
        volume_bright: rgb(0xc4cdd8),
        wave: rgb(0x9fb0c8),
        pattern_fill: rgb(0x122240),
        audio_fill: rgb(0x101721),
    },
    Skin {
        name: "Graphite",
        background: rgb(0x0a0a0b),
        panel: rgb(0x121314),
        raised: rgb(0x191a1c),
        well: rgb(0x161719),
        line: rgb(0x222326),
        line_bright: rgb(0x34363a),
        text: rgb(0xeeeeee),
        text_dim: rgb(0x9a9ca1),
        text_faint: rgb(0x55575c),
        accent: rgb(0xc9ced6),
        accent_bright: rgb(0xf2f4f7),
        accent_deep: rgb(0x3a3d43),
        warning: rgb(0xffffff),
        volume: rgb(0x8a8d93),
        volume_bright: rgb(0xc8cbd0),
        wave: rgb(0xb0b3b8),
        pattern_fill: rgb(0x2a2c30),
        audio_fill: rgb(0x17181a),
    },
    Skin {
        name: "Emerald",
        background: rgb(0x060a08),
        panel: rgb(0x0b110e),
        raised: rgb(0x111a15),
        well: rgb(0x0e1612),
        line: rgb(0x18231d),
        line_bright: rgb(0x25362c),
        text: rgb(0xe6f3ec),
        text_dim: rgb(0x86a294),
        text_faint: rgb(0x4a5f54),
        accent: rgb(0x46c37b),
        accent_bright: rgb(0x8fe3b2),
        accent_deep: rgb(0x16402a),
        warning: rgb(0xc2f0d5),
        volume: rgb(0x8fa39a),
        volume_bright: rgb(0xc6d4cd),
        wave: rgb(0xa3c2b2),
        pattern_fill: rgb(0x123522),
        audio_fill: rgb(0x0f1813),
    },
    Skin {
        name: "Amber",
        background: rgb(0x0b0907),
        panel: rgb(0x13100c),
        raised: rgb(0x1b1610),
        well: rgb(0x17130e),
        line: rgb(0x261f17),
        line_bright: rgb(0x3a2f22),
        text: rgb(0xf6efe6),
        text_dim: rgb(0xa89a87),
        text_faint: rgb(0x64584a),
        accent: rgb(0xf0a53a),
        accent_bright: rgb(0xf8cd8c),
        accent_deep: rgb(0x4d3312),
        warning: rgb(0xffe0b0),
        volume: rgb(0xa39a8e),
        volume_bright: rgb(0xd6cfc4),
        wave: rgb(0xc8b69f),
        pattern_fill: rgb(0x3d2a10),
        audio_fill: rgb(0x1a150f),
    },
    Skin {
        name: "Crimson",
        background: rgb(0x0b0708),
        panel: rgb(0x130c0e),
        raised: rgb(0x1b1114),
        well: rgb(0x170e11),
        line: rgb(0x27181c),
        line_bright: rgb(0x3b242a),
        text: rgb(0xf6e8eb),
        text_dim: rgb(0xa78a91),
        text_faint: rgb(0x644c52),
        accent: rgb(0xe5484d),
        accent_bright: rgb(0xf49497),
        accent_deep: rgb(0x4d1619),
        warning: rgb(0xffc4c6),
        volume: rgb(0xa39094),
        volume_bright: rgb(0xd6c8cb),
        wave: rgb(0xc8a2a9),
        pattern_fill: rgb(0x3d1216),
        audio_fill: rgb(0x1a1012),
    },
    Skin {
        name: "Violet",
        background: rgb(0x09070c),
        panel: rgb(0x0f0c16),
        raised: rgb(0x161120),
        well: rgb(0x130f1c),
        line: rgb(0x1f192c),
        line_bright: rgb(0x302643),
        text: rgb(0xeee8f6),
        text_dim: rgb(0x9488a7),
        text_faint: rgb(0x544a68),
        accent: rgb(0x9b7bff),
        accent_bright: rgb(0xc5b4ff),
        accent_deep: rgb(0x2e2160),
        warning: rgb(0xdcd0ff),
        volume: rgb(0x9a92aa),
        volume_bright: rgb(0xcdc7d8),
        wave: rgb(0xb3a7c8),
        pattern_fill: rgb(0x261a45),
        audio_fill: rgb(0x14101b),
    },
];

thread_local! {
    /// The skin in use (the UI runs on one thread).
    static CURRENT: std::cell::Cell<Skin> = const { std::cell::Cell::new(SKINS[0]) };
}

pub fn skin() -> Skin {
    CURRENT.with(|c| c.get())
}

/// Switches the skin and restyles egui's own widgets to match.
pub fn set_skin(ctx: &egui::Context, index: usize) {
    CURRENT.with(|c| c.set(SKINS[index.min(SKINS.len() - 1)]));
    apply_style(ctx);
}

// The colours of the skin in use.
pub fn background() -> Color32 {
    skin().background
}

pub fn panel() -> Color32 {
    skin().panel
}

pub fn raised() -> Color32 {
    skin().raised
}

pub fn well() -> Color32 {
    skin().well
}

pub fn line() -> Color32 {
    skin().line
}

pub fn line_bright() -> Color32 {
    skin().line_bright
}

pub fn text() -> Color32 {
    skin().text
}

pub fn text_dim() -> Color32 {
    skin().text_dim
}

pub fn text_faint() -> Color32 {
    skin().text_faint
}

pub fn accent() -> Color32 {
    skin().accent
}

pub fn accent_bright() -> Color32 {
    skin().accent_bright
}

pub fn accent_deep() -> Color32 {
    skin().accent_deep
}

pub fn warning() -> Color32 {
    skin().warning
}

pub fn volume() -> Color32 {
    skin().volume
}

pub fn volume_bright() -> Color32 {
    skin().volume_bright
}

pub fn wave() -> Color32 {
    skin().wave
}

pub fn pattern_fill() -> Color32 {
    skin().pattern_fill
}

pub fn audio_fill() -> Color32 {
    skin().audio_fill
}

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

    add("manrope", include_bytes!("../assets/fonts/Manrope-Regular.ttf"), FontFamily::Proportional);
    add("manrope-medium", include_bytes!("../assets/fonts/Manrope-Medium.ttf"), medium());
    add("manrope-semibold", include_bytes!("../assets/fonts/Manrope-SemiBold.ttf"), semibold());
    add("jetbrains-mono", include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"), FontFamily::Monospace);
    add("jetbrains-mono-medium", include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"), mono_medium());
    ctx.set_fonts(fonts);

    apply_style(ctx);
}

/// egui's own widgets in the skin's colours, and the app's spacing.
fn apply_style(ctx: &egui::Context) {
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
        v.panel_fill = background();
        v.window_fill = raised();
        v.window_stroke = Stroke::new(1.0, line_bright());
        v.extreme_bg_color = panel();
        v.faint_bg_color = panel();
        v.override_text_color = Some(text());
        v.selection.bg_fill = accent_deep();
        v.selection.stroke = Stroke::new(1.0, accent());
        v.hyperlink_color = accent_bright();
        v.window_corner_radius = CornerRadius::same(RADIUS);
        // Sliders: filled up to the handle, which is round.
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Circle;
        v.menu_corner_radius = CornerRadius::same(RADIUS);

        let radius = CornerRadius::same(RADIUS);
        v.widgets.noninteractive.bg_fill = panel();
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, line());
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, text_dim());
        v.widgets.inactive.bg_fill = panel();
        v.widgets.inactive.weak_bg_fill = panel();
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, line_bright());
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, text());
        v.widgets.hovered.bg_fill = raised();
        v.widgets.hovered.weak_bg_fill = raised();
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, accent().gamma_multiply(0.7));
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, text());
        v.widgets.active.bg_fill = accent_deep();
        v.widgets.active.weak_bg_fill = accent_deep();
        v.widgets.active.bg_stroke = Stroke::new(1.0, accent());
        v.widgets.active.fg_stroke = Stroke::new(1.0, text());
        v.widgets.open = v.widgets.active;
        // Also the title bar of the window in front: a lift, not a blue band.
        v.widgets.open.weak_bg_fill = raised();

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
