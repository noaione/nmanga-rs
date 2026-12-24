//! The windows of nmanga. For now that is one, which splits a volume into chapters by hand.

#![forbid(unsafe_code)]
// Without this, Windows opens a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod look;
mod plan;
mod thumbnails;
mod window;

use std::env;
use std::process::ExitCode;

use eframe::egui::ViewportBuilder;
use eframe::{App, Frame, NativeOptions, egui};

use window::SplitWindow;

impl App for SplitWindow {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut Frame) {
        self.show(ui);
    }
}

fn main() -> ExitCode {
    let source = env::args_os().nth(1);
    let options = NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([900.0, 560.0]),
        ..NativeOptions::default()
    };
    let start = eframe::run_native(
        "nmanga",
        options,
        Box::new(|context| {
            look::apply(&context.egui_ctx);
            let mut window = SplitWindow::default();
            if let Some(source) = source {
                window.open(source.into(), &context.egui_ctx);
            }
            Ok(Box::new(window))
        }),
    );
    let Err(error) = start else {
        return ExitCode::SUCCESS;
    };
    // There may be no terminal to read this in.
    eprintln!("cannot open the window: {error}");
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("nmanga")
        .set_description(format!("Cannot open the window: {error}"))
        .show();
    ExitCode::FAILURE
}
