//! Gill Audio: a minimal DAW for recording and making beats.

mod app;
mod audio;
mod project;
mod settings;
mod theme;
mod widgets;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Gill Audio")
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size([820.0, 480.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native("Gill Audio", options, Box::new(|cc| Ok(Box::new(app::GillApp::new(cc)))))
}
