//! The JSON file that a view edits: opening and saving it without losing anything.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use eframe::egui::containers::menu::MenuButton;
use eframe::egui::{
    Button, Context, Frame, Id, Key, KeyboardShortcut, Label, Modal, Modifiers, RichText,
    TextStyle, Ui, WidgetText, vec2,
};
use nmanga_core::export::write_bytes;
use rfd::FileDialog;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::look;
use crate::parts::file_name;

pub const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);

/// What comes once the file may be left.
#[derive(Clone)]
pub enum Next {
    New,
    /// This file, or one that is asked for.
    Open(Option<PathBuf>),
    Close,
}

enum Question {
    Unsaved(Next),
    /// The file is not as it was read. Holds what comes after it is saved.
    Changed(PathBuf, Option<Next>),
}

/// What the view has to do now.
pub enum Step {
    Stay,
    New,
    Read(PathBuf),
    /// Say this.
    Failed(String),
}

/// The file as the view has it now.
pub struct Now<'a> {
    pub value: &'a Value,
    /// What a new file is called, without its extension.
    pub name: &'a str,
    pub text: fn(&Value) -> String,
    /// The file for the second folder. It was in the first one, if in any.
    pub moved: fn(&Value, Option<&Path>, &Path) -> Value,
}

/// How many a [`Recent`] has.
const MOST: usize = 10;

/// What was opened last, the newest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Recent(Vec<PathBuf>);

impl Recent {
    pub fn add(&mut self, path: &Path) {
        self.0.retain(|other| other != path);
        self.0.insert(0, path.to_path_buf());
        self.0.truncate(MOST);
    }

    /// A menu with all but the one that is open `now`. Returns the one that is picked.
    pub fn menu(&self, ui: &mut Ui, now: Option<&Path>) -> Option<PathBuf> {
        let mut others = self.0.iter().filter(|path| Some(path.as_path()) != now);
        let mut picked = None;
        ui.add_enabled_ui(others.clone().next().is_some(), |ui| {
            MenuButton::new("Recent").ui(ui, |ui| {
                for path in &mut others {
                    let folder = path.parent().map(file_name).unwrap_or_default();
                    let row = Button::new((file_name(path), RichText::new(folder).weak()));
                    let row = ui.add(row).on_hover_text(path.display().to_string());
                    if row.clicked() {
                        picked = Some(path.clone());
                    }
                }
            });
        });
        picked
    }
}

/// The path as a file in `base` has it.
pub fn relative(path: &Path, base: Option<&Path>) -> String {
    let inside = base.and_then(|base| path.strip_prefix(base).ok());
    match inside.filter(|inside| !inside.as_os_str().is_empty()) {
        // The same on every system.
        Some(inside) => {
            let parts = inside.iter().map(|part| part.to_string_lossy());
            parts.collect::<Vec<_>>().join("/")
        }
        None => path.display().to_string(),
    }
}

pub struct OpenFile {
    /// Such as `workflow`.
    what: &'static str,
    pub path: Option<PathBuf>,
    pub recent: Recent,
    /// The file as it was read or written.
    on_disk: Option<Vec<u8>>,
    /// What it holds.
    pub saved: Value,
    question: Option<Question>,
    /// The window can close without losing anything.
    pub may_close: bool,
}

impl OpenFile {
    pub fn new(what: &'static str, saved: Value) -> Self {
        Self {
            what,
            path: None,
            recent: Recent::default(),
            on_disk: None,
            saved,
            question: None,
            may_close: false,
        }
    }

    /// Takes over a file that was opened, or none for a new one.
    pub fn show(&mut self, saved: Value, file: Option<(PathBuf, Vec<u8>)>) {
        self.saved = saved;
        (self.path, self.on_disk) = file.unzip();
        if let Some(path) = &self.path {
            self.recent.add(path);
        }
    }

    pub fn folder(&self) -> Option<&Path> {
        self.path.as_deref().and_then(Path::parent)
    }

    pub fn is_asking(&self) -> bool {
        self.question.is_some()
    }

    /// Goes on if that loses no changes, and asks otherwise.
    pub fn leave(&mut self, now: &Value, next: Next) -> Step {
        if *now != self.saved {
            self.question = Some(Question::Unsaved(next));
            return Step::Stay;
        }
        self.go_on(next)
    }

    fn go_on(&mut self, next: Next) -> Step {
        match next {
            Next::New => Step::New,
            Next::Open(Some(path)) => Step::Read(path),
            Next::Open(None) => self.dialog().pick_file().map_or(Step::Stay, Step::Read),
            Next::Close => {
                self.may_close = true;
                Step::Stay
            }
        }
    }

    /// It starts next to the file.
    fn dialog(&self) -> FileDialog {
        let dialog = FileDialog::new().add_filter(format!("A {}", self.what), &["json"]);
        match self.folder() {
            Some(folder) => dialog.set_directory(folder),
            None => dialog,
        }
    }

    /// Saves to the file, or to one that is asked for, and then goes on.
    pub fn save(&mut self, now: &Now<'_>, as_other: bool, next: Option<Next>) -> Step {
        let path = match (&self.path, as_other) {
            (Some(path), false) => path.clone(),
            _ => {
                let name = match now.name.trim() {
                    "" => self.what,
                    name => name,
                };
                let name = format!("{}.json", name.replace(['/', '\\', ':'], " "));
                let Some(path) = self.dialog().set_file_name(name).save_file() else {
                    return Step::Stay;
                };
                // The dialog has asked whether to replace it.
                return self.write(now, path, next);
            }
        };
        let is_same = match fs::read(&path) {
            Ok(there) => self.on_disk.as_ref() == Some(&there),
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        };
        if is_same {
            return self.write(now, path, next);
        }
        self.question = Some(Question::Changed(path, next));
        Step::Stay
    }

    pub fn write(&mut self, now: &Now<'_>, path: PathBuf, next: Option<Next>) -> Step {
        let folder = path.parent().unwrap_or(Path::new(""));
        let value = match self.folder() == Some(folder) {
            true => now.value.clone(),
            false => (now.moved)(now.value, self.folder(), folder),
        };
        let text = (now.text)(&value).into_bytes();
        if let Err(error) = write_bytes(&path, &text) {
            return Step::Failed(format!("cannot write {}: {error}", path.display()));
        }
        self.show(value, Some((path, text)));
        next.map_or(Step::Stay, |next| self.go_on(next))
    }

    /// The name of the file, and whether it is saved.
    pub fn title(&self, ui: &mut Ui, is_changed: bool) {
        let (name, state) = match &self.path {
            Some(path) => (file_name(path), is_changed.then_some("changed")),
            None => (format!("New {}", self.what), Some("not saved")),
        };
        // The state is short, and tells more than the end of a long name.
        let taken = state.map_or(0.0, |state| {
            let state = WidgetText::from(state);
            let state = state.into_galley(ui, None, f32::INFINITY, TextStyle::Body);
            state.size().x + ui.spacing().item_spacing.x
        });
        let name = ui.scope(|ui| {
            ui.set_max_width((ui.available_width() - taken).max(0.0));
            ui.add(Label::new(look::bold(name)).truncate())
        });
        let name = name.inner;
        if let Some(path) = &self.path {
            name.on_hover_text(path.display().to_string());
        }
        if let Some(state) = state {
            ui.weak(state);
        }
    }

    /// Asks what has to be asked.
    pub fn ask(&mut self, context: &Context, now: &Now<'_>) -> Step {
        let Some(question) = &self.question else {
            return Step::Stay;
        };
        let is_unsaved = matches!(question, Question::Unsaved(_));
        let (title, text, yes) = match question {
            Question::Unsaved(_) => (
                format!("Save the changes to the {}?", self.what),
                "They are lost without that.".to_owned(),
                "Save",
            ),
            Question::Changed(path, _) => (
                "Replace the file?".to_owned(),
                format!("{} has been changed by something else.", path.display()),
                "Replace",
            ),
        };
        let frame = Frame::window(&context.global_style()).inner_margin(20);
        let modal = Modal::new(Id::unique((self.what, "question"))).frame(frame);
        let modal = modal.show(context, |ui| {
            ui.set_width(460.0);
            ui.heading(title);
            ui.add_space(4.0);
            ui.label(text);
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let size = vec2(0.0, ui.spacing().interact_size.y);
                let yes = look::primary(ui, true, size, yes).clicked();
                let drop = is_unsaved && ui.button("Do not save").clicked();
                (yes, drop, ui.button("Go back").clicked())
            })
            .inner
        });
        let (yes, drop, no) = modal.inner;
        if !(yes || drop || no || modal.should_close()) {
            return Step::Stay;
        }
        match self.question.take() {
            Some(Question::Unsaved(next)) if yes => self.save(now, false, Some(next)),
            Some(Question::Unsaved(next)) if drop => self.go_on(next),
            Some(Question::Changed(path, next)) if yes => self.write(now, path, next),
            _ => Step::Stay,
        }
    }
}
