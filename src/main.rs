#![windows_subsystem = "windows"]
mod accounts;
mod appaudio;
mod audio;
mod config;
mod denoise;
mod ffmpeg;
mod health;
mod game;
mod media;
mod music;
mod output;
mod panels;
mod project;
mod theme;
mod tray;
mod ui;
mod update;
mod video;
mod win;

use eframe::egui;

fn main() -> eframe::Result {
    // Only one copy: opening the app again brings the running one back from the tray.
    if !tray::single_instance(std::env::args().any(|a| a == "--updated")) {
        return Ok(());
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // Starts as a small loading window, then grows.
            .with_inner_size([340.0, 420.0])
            .with_title("EmberStream")
            .with_icon(icon)
            .with_decorations(false),
        centered: true,
        ..Default::default()
    };
    eframe::run_native("EmberStream", options, Box::new(|cc| Ok(Box::new(ui::App::new(cc)))))
}
