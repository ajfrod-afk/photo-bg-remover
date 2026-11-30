#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod imaging;
mod model;
mod worker;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([860.0, 580.0])
            .with_title(format!(
                "Photo Background Remover v{} (Offline)",
                env!("CARGO_PKG_VERSION")
            )),
        ..Default::default()
    };

    eframe::run_native(
        "Photo Background Remover",
        native_options,
        Box::new(|cc| Ok(Box::new(app::BgRemoverApp::new(cc)))),
    )
}
