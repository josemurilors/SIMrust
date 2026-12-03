// sem console na versão final; em depuração ele ajuda
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod layout;
mod player;
mod sdk;
mod session;
mod store;
mod ui;
mod video_window;
mod worker;

use eframe::egui;
use std::path::Path;
use std::sync::Arc;

struct Missing(String);

impl eframe::App for Missing {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("SDK não encontrado");
            ui.label(&self.0);
            ui.label("O SimRust usa as DLLs do SIM Next instalado.");
        });
    }
}

fn main() -> eframe::Result {
    // sem isso o eframe põe o ícone dele na barra de título
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../icons/simrust/linux/hicolor/256x256/apps/simrust.png"))
        .expect("ícone embutido");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1100.0, 700.0]).with_icon(icon),
        ..Default::default()
    };
    let api = sdk::Api::load(Path::new(sdk::SDK_DIR));
    eframe::run_native(
        "SimRust",
        options,
        Box::new(|_| {
            Ok(match api {
                Ok(api) => Box::new(ui::App::new(Arc::new(api))) as Box<dyn eframe::App>,
                Err(message) => Box::new(Missing(message)),
            })
        }),
    )
}
