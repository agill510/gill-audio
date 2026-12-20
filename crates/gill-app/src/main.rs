//! Gill Audio: a minimal DAW for recording and making beats.

mod analysis;
mod app;
mod audio;
mod project;
mod project_file;
mod record;
mod render;
mod settings;
mod stems;
mod theme;
mod update;
mod widgets;

/// The icon while the app runs. On a Mac the app bundle's icon is the one to show, so none is
/// given (eframe would otherwise put its own logo in the Dock); elsewhere, Gill Audio's.
fn app_icon() -> eframe::egui::IconData {
    if cfg!(target_os = "macos") {
        return eframe::egui::IconData::default();
    }

    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/icon-256.png")).unwrap_or_default()
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Gill Audio")
            .with_inner_size([1360.0, 820.0])
            .with_min_inner_size([820.0, 480.0])
            .with_drag_and_drop(true)
            .with_icon(app_icon()),
        ..Default::default()
    };

    eframe::run_native("Gill Audio", options, Box::new(|cc| Ok(Box::new(app::GillApp::new(cc)))))
}
