//! What the window had when it was closed, for the next time.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use eframe::egui::Context;
use nmanga_core::config::local_folder;
use nmanga_core::export::write_bytes;
use serde::{Deserialize, Serialize};

use crate::app::Tab;
use crate::files::Recent;
use crate::plan::Row;
use crate::workflow::Request;

/// How many seconds something has to be changed before it is written, as typing changes it often.
pub const REST: f64 = 1.0;

/// Only what loses nothing if it is gone. That files may be replaced is asked for each time, so it is
/// not in here.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub window: WindowState,
    pub tab: Tab,
    pub workflow: WorkflowState,
    pub book: BookState,
    pub split: SplitState,
    pub settings: SettingsState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsState {
    pub theme: Theme,
    /// Also changed by Ctrl and +.
    pub zoom: f32,
    pub looks_for_updates: bool,
    /// The PP-OCRv6 reader ONNX file, if the user chose one.
    pub reader: Option<PathBuf>,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            zoom: 1.0,
            looks_for_updates: true,
            reader: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    /// Without the frame, and as it is when it is not maximized. The zoom does not count, as the window is
    /// made before that is set.
    pub size: Option<[f32; 2]>,
    pub is_maximized: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkflowState {
    pub file: Option<PathBuf>,
    pub recent: Recent,
    pub inputs: BTreeMap<String, String>,
    pub book: String,
    pub volumes: String,
    pub is_recursive: bool,
    pub threads: Option<u32>,
    /// The runs that wait. Each has its own answer to whether files may be replaced, which is seen there.
    pub queue: Vec<Request>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BookState {
    pub file: Option<PathBuf>,
    pub recent: Recent,
    /// The place of the volume that was shown.
    pub volume: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitState {
    pub source: Option<PathBuf>,
    pub recent: Recent,
    /// `None` if it follows the source.
    pub output: Option<String>,
    pub volume: String,
    pub pattern: String,
    pub custom: String,
    pub chapters: Vec<Row>,
}

/// Writes the state when it changes, so that it is also there after a crash.
#[derive(Default)]
pub struct Keeper {
    /// Without one, nothing is kept.
    path: Option<PathBuf>,
    written: State,
    changed_since: Option<f64>,
}

impl Keeper {
    pub fn path() -> Option<PathBuf> {
        Some(local_folder()?.join("gui.json"))
    }

    /// With what was kept, or nothing if that cannot be read.
    pub fn open(path: Option<PathBuf>) -> Self {
        let text = path.as_ref().and_then(|path| fs::read(path).ok());
        let written = text.and_then(|text| serde_json::from_slice(&text).ok());
        Self {
            path,
            written: written.unwrap_or_default(),
            changed_since: None,
        }
    }

    pub fn state(&self) -> &State {
        &self.written
    }

    pub fn follow(&mut self, now: State, context: &Context) {
        if self.path.is_none() || now == self.written {
            self.changed_since = None;
            return;
        }
        let time = context.input(|input| input.time);
        if time - *self.changed_since.get_or_insert(time) >= REST {
            return self.write(now);
        }
        context.request_repaint_after(Duration::from_secs_f64(REST));
    }

    pub fn write(&mut self, now: State) {
        if let Some(path) = &self.path
            && now != self.written
        {
            // Without it the window only starts empty, which is not worth a message.
            let _ = path.parent().map(fs::create_dir_all);
            let _ = serde_json::to_vec_pretty(&now).map(|text| write_bytes(path, &text));
        }
        (self.written, self.changed_since) = (now, None);
    }
}

impl WindowState {
    /// As the window is now. What cannot be told stays as it was.
    pub fn follow(&mut self, context: &Context) {
        let zoom = context.zoom_factor();
        context.input(|input| {
            let window = input.viewport();
            if window.minimized == Some(true) || window.fullscreen == Some(true) {
                return;
            }
            self.is_maximized = window.maximized.unwrap_or(self.is_maximized);
            if let Some(inner) = window.inner_rect.filter(|_| !self.is_maximized) {
                self.size = Some((inner.size() * zoom).round().into());
            }
        });
    }
}
