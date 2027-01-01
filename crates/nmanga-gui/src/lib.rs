//! The window of nmanga, for workflows, their book files, and for splitting a volume into chapters by hand.

#![forbid(unsafe_code)]

mod app;
mod book;
mod crash;
mod drops;
mod fetch;
mod files;
mod history;
mod look;
mod ocr;
mod pages;
mod parts;
mod plan;
mod render;
mod settings;
mod split;
mod state;
mod thumbnails;
mod workflow;

use std::path::{PathBuf, absolute};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::ViewportBuilder;
use eframe::{Frame, NativeOptions, egui};

use app::App;
use crash::Crashes;
pub use fetch::{Host, Install, Look, Offer, ReaderDownload};
pub use ocr::{READER_MODEL_BYTES, READER_MODEL_NAME};
use state::Keeper;

impl eframe::App for App {
    /// Also called while the window is minimized or covered, which `ui` is not.
    fn logic(&mut self, context: &egui::Context, _: &mut Frame) {
        self.follow(context);
    }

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

/// `scripts/icon.sh` makes the files. The one for macOS has the margin that icons have there.
fn icon() -> egui::IconData {
    let file: &[u8] = match cfg!(target_os = "macos") {
        true => include_bytes!("../icon/macos.png"),
        false => include_bytes!("../icon/icon.png"),
    };
    eframe::icon_data::from_png_bytes(file).expect("the icon is a PNG")
}

/// Opens the window, with `source` in it, and comes back when it is closed. This has to be called from the
/// main thread. Returns whether the program should be started again, for a new version of it.
pub fn run(source: Option<PathBuf>, host: Host) -> Result<bool, String> {
    let crashes = Crashes::watch(crash::path());
    // It is remembered for a window that is opened from another folder.
    let source = source.map(|source| absolute(&source).unwrap_or(source));
    let keeper = Keeper::open(Keeper::path());
    let window = &keeper.state().window;
    let options = NativeOptions {
        viewport: ViewportBuilder::default()
            .with_icon(icon())
            .with_inner_size(window.size.unwrap_or([1440.0, 900.0]))
            .with_maximized(window.is_maximized)
            .with_min_inner_size([900.0, 560.0]),
        ..NativeOptions::default()
    };
    let starts_again = Arc::new(AtomicBool::new(false));
    let asked = starts_again.clone();
    let start = eframe::run_native(
        "nmanga",
        options,
        Box::new(|context| {
            look::apply(&context.egui_ctx);
            let mut app = App::restored(keeper, source, host, &context.egui_ctx);
            (app.starts_again, app.crashes) = (asked, crashes);
            Ok(Box::new(app))
        }),
    );
    let start = start.map(|()| starts_again.load(Ordering::Relaxed));
    start.map_err(|error| {
        // There may be no terminal to read this in.
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("nmanga")
            .set_description(format!("Cannot open the window: {error}"))
            .show();
        format!("cannot open the window: {error}")
    })
}
