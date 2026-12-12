#![forbid(unsafe_code)]
mod app;
use eframe::egui;
fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        // Flat, byte-aligned surfaces don't need per-fragment gradient dithering.
        dithering: false,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280., 800.])
            .with_min_inner_size([960., 640.]),
        ..Default::default()
    };
    eframe::run_native(
        "Tidebox",
        options,
        Box::new(|cc| Ok(Box::new(app::Studio::with_recovery(&cc.egui_ctx)))),
    )
}
