//! Keeps what a crash says. It is a bug in nmanga then, and few see the terminal that it goes to.

use std::any::Any;
use std::backtrace::Backtrace;
use std::env::consts::{ARCH, OS};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::panic::{self, AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use eframe::egui::{Button, Frame, Label, Margin, Panel, RichText, ScrollArea, Ui};
use nmanga_core::config::local_folder;

use crate::look::palette;
use crate::parts::{Level, say_in, show_folder};

pub const GONE: &str = "it stopped by itself, which is a bug in nmanga";
/// What the thread that waits for others says when one of them crashed, which has told why before.
const SECOND: &str = "a scoped thread panicked";

/// The reports of crashes that were not closed yet.
pub fn path() -> Option<PathBuf> {
    Some(local_folder()?.join("crash.txt"))
}

fn said(panic: &dyn Any) -> String {
    let text = panic.downcast_ref::<&str>().map(|text| (*text).to_owned());
    let text = text.or_else(|| panic.downcast_ref::<String>().cloned());
    text.unwrap_or_else(|| "it does not say why".to_owned())
}

/// Does `work`. A crash in it becomes an error that says why.
pub fn caught<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let done = catch_unwind(AssertUnwindSafe(work));
    done.unwrap_or_else(|panic| Err(format!("{GONE}: {}", said(&*panic))))
}

#[derive(Default)]
struct Kept {
    /// What the last crash of this window said. Without one, the reports are from an earlier window.
    last: Option<String>,
    reports: String,
}

fn lock(kept: &Mutex<Kept>) -> MutexGuard<'_, Kept> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The crashes to tell about.
#[derive(Default)]
pub struct Crashes {
    /// Without one, they are only kept until the window closes.
    path: Option<PathBuf>,
    kept: Arc<Mutex<Kept>>,
    is_open: bool,
    /// Why the file cannot be shown.
    error: Option<String>,
}

fn report(said: &str, info: &PanicHookInfo<'_>) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let thread = thread::current();
    let thread = thread.name().unwrap_or("without a name");
    let place = info.location().map(ToString::to_string);
    let place = place.unwrap_or_default();
    let trace = Backtrace::force_capture();
    format!("nmanga {version} on {OS} {ARCH}\n{said}\nat {place}, thread {thread}\n\n{trace}\n\n")
}

fn append(path: &Path, report: &str) -> io::Result<()> {
    path.parent().map_or(Ok(()), fs::create_dir_all)?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(report.as_bytes())
}

impl Crashes {
    /// Keeps every crash from now on, and adds it to the file at `path`. Those that are in there already
    /// were not closed in an earlier window.
    pub fn watch(path: Option<PathBuf>) -> Self {
        let text = path.as_ref().and_then(|path| fs::read(path).ok());
        let text = text.unwrap_or_default();
        let kept = Arc::new(Mutex::new(Kept {
            last: None,
            reports: String::from_utf8_lossy(&text).into_owned(),
        }));
        let (file, keeps, before) = (path.clone(), kept.clone(), panic::take_hook());
        panic::set_hook(Box::new(move |info| {
            let said = said(info.payload());
            if said != SECOND {
                let report = report(&said, info);
                if let Some(file) = &file {
                    // The window still has it then.
                    let _ = append(file, &report);
                }
                let mut kept = lock(&keeps);
                kept.reports.push_str(&report);
                kept.last = Some(said);
            }
            before(info);
        }));
        Self {
            path,
            kept,
            ..Self::default()
        }
    }

    /// The last reports stay next to the file, in case they are still needed.
    fn close(&mut self) {
        *lock(&self.kept) = Kept::default();
        if let Some(path) = &self.path {
            // If that fails, the next window tells about them again.
            let _ = fs::rename(path, path.with_file_name("crash-old.txt"));
        }
        (self.is_open, self.error) = (false, None);
    }

    /// Tells about them above the view, until that is closed.
    pub fn show(&mut self, ui: &mut Ui) {
        // A crash while drawing needs the lock too.
        let (title, reports) = {
            let kept = lock(&self.kept);
            if kept.reports.is_empty() {
                return;
            }
            let title = match &kept.last {
                Some(said) => format!("Something in nmanga crashed: {said}"),
                None => "nmanga crashed the last time".to_owned(),
            };
            let reports = self.is_open.then(|| kept.reports.clone());
            (title, reports)
        };
        let frame = Frame::new().fill(palette(ui).field);
        let frame = frame.inner_margin(Margin::symmetric(16, 10));
        let mut closes = false;
        Panel::top("crashes").frame(frame).show(ui, |ui| {
            say_in(ui, Level::Error, &title);
            ui.horizontal(|ui| {
                let details = Button::new("Crash details").selected(self.is_open);
                if ui.add(details).clicked() {
                    self.is_open = !self.is_open;
                }
                if ui.button("Copy the report").clicked() {
                    ui.ctx().copy_text(lock(&self.kept).reports.clone());
                }
                if let Some(folder) = self.path.as_ref().and_then(|path| path.parent())
                    && ui.button("Show the report").clicked()
                {
                    let shown = show_folder(folder);
                    self.error = shown.err().map(|error| error.to_string());
                }
                closes = ui.button("Close the report").clicked();
            });
            if let Some(error) = &self.error {
                say_in(
                    ui,
                    Level::Error,
                    &format!("cannot show the folder: {error}"),
                );
            }
            ui.weak(
                "It can have names of your files and folders in it. Look at it before you post it.",
            );
            if let Some(reports) = reports {
                ScrollArea::both()
                    .max_height(260.0)
                    // Or it stays as low as the panel was before.
                    .min_scrolled_height(260.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let text = RichText::new(reports).monospace().small();
                        ui.add(Label::new(text).extend().selectable(true));
                    });
            }
        });
        if closes {
            self.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::OutputCommand;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use tempfile::TempDir;

    use super::*;
    use crate::look;

    fn window(crashes: Crashes) -> Harness<'static, Crashes> {
        let mut harness = Harness::builder()
            .with_size([900.0, 500.0])
            .with_context_setup(look::apply)
            .build_ui_state(|ui, crashes: &mut Crashes| crashes.show(ui), crashes);
        harness.run_steps(3);
        harness
    }

    /// One test, as there is only one hook for all threads.
    #[test]
    fn a_crash_is_told_now_and_by_the_next_window() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("new/crash.txt");
        let mut harness = window(Crashes::watch(Some(path.clone())));
        assert!(harness.query_by_label("Crash details").is_none());

        // Two jobs at once, each with a worker that crashes.
        let job = |name: &'static str| {
            thread::spawn(move || {
                caught(|| {
                    thread::scope(|scope| {
                        let worker = scope.spawn(move || panic!("{name} broke"));
                        let done: Result<(), _> = worker.join();
                        done.unwrap_or_else(|panic| panic::resume_unwind(panic));
                    });
                    Ok(())
                })
            })
        };
        let jobs = ["the run", "the preview"].map(|name| (name, job(name)));
        for (name, job) in jobs {
            let error = job.join().unwrap().unwrap_err();
            assert_eq!(error, format!("{GONE}: {name} broke"));
        }
        // Without the one that says why, only that is known.
        let alone = caught(|| {
            thread::scope(|scope| {
                scope.spawn(|| panic!("the last one broke"));
            });
            Ok(())
        });
        assert!(alone.unwrap_err().contains(SECOND));
        drop(panic::take_hook());

        harness.run_steps(3);
        harness.get_by_label_contains("crashed: the last one broke");
        harness.get_by_label("Copy the report").click();
        harness.step();
        let commands = &harness.output().platform_output.commands;
        let copied = commands.iter().find_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        });
        let copied = copied.unwrap();
        for text in ["the run broke", "the preview broke", "crash.rs:"] {
            assert!(copied.contains(text), "{text}: {copied}");
        }
        assert!(!copied.contains(SECOND), "{copied}");
        assert_eq!(fs::read_to_string(&path).unwrap(), copied);

        let mut harness = window(Crashes::watch(Some(path.clone())));
        drop(panic::take_hook());
        harness.get_by_label("nmanga crashed the last time");
        harness.get_by_label("Crash details").click();
        harness.run_steps(3);
        harness.get_by_label_contains("the run broke");
        harness.get_by_label("Close the report").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Crash details").is_none());
        assert!(!path.exists());
        let old = fs::read_to_string(path.with_file_name("crash-old.txt")).unwrap();
        assert_eq!(old, copied);
    }
}
