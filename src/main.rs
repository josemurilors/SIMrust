// sem console na versão final; em depuração ele ajuda
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod decode;
mod layout;
mod nvr;
mod player;
mod render;
mod rtsp;
mod store;
mod ui;
mod video_window;
mod worker;

use eframe::egui;

fn main() -> eframe::Result {
    // sem isso o eframe põe o ícone dele na barra de título
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../icons/simrust/linux/hicolor/256x256/apps/simrust.png"))
        .expect("ícone embutido");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1100.0, 700.0]).with_icon(icon),
        ..Default::default()
    };
    eframe::run_native("SimRust", options, Box::new(|_| Ok(Box::new(ui::App::new()))))
}
