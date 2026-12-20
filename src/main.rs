// Release builds open without a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod channels;
mod db;
mod parser;
mod session;

use std::path::PathBuf;

use eframe::egui;

/// Usage: `serial-port-reader [--demo] [DATABASE]`
fn main() -> eframe::Result {
    let mut demo = false;
    let mut database = PathBuf::from("serial_log.db");
    for arg in std::env::args_os().skip(1) {
        if arg == "--demo" {
            demo = true;
        } else {
            database = arg.into();
        }
    }
    let database = std::path::absolute(&database).unwrap_or(database);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Serial Monitor",
        options,
        Box::new(move |cc| Ok(Box::new(app::MonitorApp::new(&cc.egui_ctx, database, demo)))),
    )
}
