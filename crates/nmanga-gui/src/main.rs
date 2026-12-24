//! The window of nmanga, for workflows, their book files, and for splitting a volume into chapters by hand.

#![forbid(unsafe_code)]
// Without this, Windows opens a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod book;
mod drops;
mod files;
mod history;
mod look;
mod pages;
mod parts;
mod plan;
mod split;
mod state;
mod thumbnails;
mod workflow;

use std::env;
use std::path::absolute;
use std::process::ExitCode;

use eframe::egui::ViewportBuilder;
use eframe::{Frame, NativeOptions, egui};

use app::App;
use state::Keeper;

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self) {
        self.keep();
    }

    fn raw_input_hook(&mut self, context: &egui::Context, input: &mut egui::RawInput) {
        drops::follow_pointer(context, input);
    }
}

fn main() -> ExitCode {
    let source = env::args_os().nth(1);
    // It is remembered for a window that is opened from another folder.
    let source = source.map(|source| absolute(&source).unwrap_or_else(|_| source.into()));
    let keeper = Keeper::open(Keeper::path());
    let window = &keeper.state().window;
    let options = NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size(window.size.unwrap_or([1440.0, 900.0]))
            .with_maximized(window.is_maximized)
            .with_min_inner_size([900.0, 560.0]),
        ..NativeOptions::default()
    };
    let start = eframe::run_native(
        "nmanga",
        options,
        Box::new(|context| {
            look::apply(&context.egui_ctx);
            let app = App::restored(keeper, source, &context.egui_ctx);
            Ok(Box::new(app))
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
