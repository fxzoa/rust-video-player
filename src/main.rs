#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod playlist;
mod video_player;

use app::VideoPlayerApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([960.0, 640.0])
            .with_min_inner_size([640.0, 440.0])
            .with_title("VLC風 動画プレイヤー (Rust)"),
        ..Default::default()
    };

    eframe::run_native(
        "rust-video-player",
        options,
        Box::new(|cc| Ok(Box::new(VideoPlayerApp::new(cc)))),
    )
}
