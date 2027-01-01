//! The download that is asked for in the settings: a new version of nmanga.
//!
//! The program that the window is part of does them, as it already can for the command line.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;
use std::time::Duration;

use eframe::egui::{Context, ProgressBar, Ui};
use nmanga_core::cancel::CancelToken;

use crate::crash::{GONE, caught};
use crate::parts::{Level, say_in};

/// Something new to download.
pub struct Offer {
    /// With its version.
    pub name: String,
    /// The address of what is new in it, or nothing.
    pub notes: String,
    /// In bytes.
    pub size: u64,
    pub install: Install,
}

/// Gets how many bytes there are so far to the function that it is given.
pub type Install = Box<dyn FnOnce(&CancelToken, &mut dyn FnMut(u64)) -> Result<(), String> + Send>;

/// Looks for something new. This takes as long as the network does.
pub type Look = fn() -> Result<Option<Offer>, String>;

/// Downloads the PP-OCRv6 reader model to this file, telling how many bytes are there so far.
pub type ReaderDownload = fn(&Path, &CancelToken, &mut dyn FnMut(u64)) -> Result<(), String>;

/// What the program can download, which its features decide.
#[derive(Clone, Copy, Default)]
pub struct Host {
    pub update: Option<Look>,
    pub reader: Option<ReaderDownload>,
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Looking(Receiver<Result<Option<Offer>, String>>),
    /// There is nothing new.
    Newest,
    Found(Offer),
    Installing {
        name: String,
        size: u64,
        done: Arc<AtomicU64>,
        cancel: CancelToken,
        told: Receiver<Result<(), String>>,
    },
    Installed(String),
    Failed(String),
}

/// `None` until there is one.
fn answer<T>(told: &Receiver<Result<T, String>>) -> Option<Result<T, String>> {
    match told.try_recv() {
        Ok(answer) => Some(answer),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err(GONE.to_owned())),
    }
}

#[derive(Default)]
pub struct Fetch {
    stage: Stage,
    /// Nobody asked for it, so nobody has to know that it failed.
    is_quiet: bool,
}

impl Fetch {
    pub fn look(&mut self, look: Look, is_quiet: bool, context: &Context) {
        let (sender, receiver) = channel();
        let context = context.clone();
        thread::spawn(move || {
            let _ = sender.send(caught(look));
            context.request_repaint();
        });
        (self.stage, self.is_quiet) = (Stage::Looking(receiver), is_quiet);
    }

    /// Belongs into every frame. Returns whether something was installed just now.
    pub fn update(&mut self, context: &Context) -> bool {
        let new = match &self.stage {
            Stage::Looking(told) => match answer(told) {
                None => return false,
                Some(Ok(Some(offer))) => Stage::Found(offer),
                Some(Ok(None)) => Stage::Newest,
                Some(Err(_)) if self.is_quiet => Stage::Idle,
                Some(Err(error)) => Stage::Failed(error),
            },
            Stage::Installing {
                name, cancel, told, ..
            } => match answer(told) {
                None => {
                    context.request_repaint_after(Duration::from_millis(100));
                    return false;
                }
                Some(Ok(())) => Stage::Installed(name.clone()),
                Some(Err(_)) if cancel.is_cancelled() => Stage::Idle,
                Some(Err(error)) => Stage::Failed(error),
            },
            _ => return false,
        };
        self.stage = new;
        matches!(self.stage, Stage::Installed(_))
    }

    /// What can be installed, if that is known.
    pub fn found(&self) -> Option<&str> {
        match &self.stage {
            Stage::Found(offer) => Some(&offer.name),
            _ => None,
        }
    }

    pub fn is_installing(&self) -> bool {
        matches!(self.stage, Stage::Installing { .. })
    }

    pub fn is_installed(&self) -> bool {
        matches!(self.stage, Stage::Installed(_))
    }

    pub fn stop(&self) {
        if let Stage::Installing { cancel, .. } = &self.stage {
            cancel.cancel();
        }
    }

    fn install(&mut self, context: &Context) {
        let Stage::Found(offer) = std::mem::take(&mut self.stage) else {
            return;
        };
        let (sender, told) = channel();
        let (done, cancel) = (Arc::new(AtomicU64::new(0)), CancelToken::default());
        let (context, count, stop) = (context.clone(), done.clone(), cancel.clone());
        thread::spawn(move || {
            let mut progress = |now| count.store(now, Ordering::Relaxed);
            let _ = sender.send(caught(|| (offer.install)(&stop, &mut progress)));
            context.request_repaint();
        });
        self.stage = Stage::Installing {
            name: offer.name,
            size: offer.size,
            done,
            cancel,
            told,
        };
    }

    /// `ask` is what the button to look for it says.
    pub fn show(&mut self, ui: &mut Ui, look: Look, ask: &str) {
        let (mut looks, mut installs) = (false, false);
        ui.horizontal_wrapped(|ui| match &self.stage {
            Stage::Idle => looks = ui.button(ask).clicked(),
            Stage::Looking(_) => {
                ui.spinner();
                ui.label("Looking…");
            }
            Stage::Newest => {
                ui.label("This is the newest one.");
                looks = ui.button("Look again").clicked();
            }
            Stage::Found(Offer {
                name, notes, size, ..
            }) => {
                ui.label(format!("{name} is out."));
                if notes.starts_with("https://") {
                    ui.hyperlink_to("What is new", notes);
                }
                let size = size.div_ceil(1_000_000);
                let install = format!("Download and install ({size} MB)");
                installs = ui.button(install).clicked();
            }
            Stage::Installing {
                size, done, cancel, ..
            } => {
                let done = done.load(Ordering::Relaxed) as f32 / (*size).max(1) as f32;
                // Checking and unpacking comes after the last byte.
                ui.add(
                    ProgressBar::new(done)
                        .desired_width(240.0)
                        .show_percentage(),
                );
                if ui.button("Stop").clicked() {
                    cancel.cancel();
                }
            }
            Stage::Installed(name) => {
                ui.label(format!("{name} is installed."));
            }
            Stage::Failed(_) => looks = ui.button("Try again").clicked(),
        });
        if let Stage::Failed(error) = &self.stage {
            say_in(ui, Level::Error, error);
        }
        if looks {
            self.look(look, false, ui.ctx());
        }
        if installs {
            self.install(ui.ctx());
        }
    }
}
