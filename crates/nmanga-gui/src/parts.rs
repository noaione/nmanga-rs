//! What the views share.

use std::io;
use std::path::Path;
use std::process::Command;
use std::thread;

use eframe::egui::{
    Color32, Id, Label, Response, RichText, Role, Sense, TextEdit, Ui, UiBuilder, WidgetInfo,
};

use crate::look::palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

pub fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

pub fn show_folder(folder: &Path) -> io::Result<()> {
    let program = match std::env::consts::OS {
        "macos" => "open",
        "windows" => "explorer",
        _ => "xdg-open",
    };
    let mut child = Command::new(program).arg(folder).spawn()?;
    // Or it stays as a zombie.
    thread::spawn(move || child.wait());
    Ok(())
}

pub fn level_color(ui: &Ui, level: Level) -> Color32 {
    match level {
        Level::Info => ui.visuals().text_color(),
        Level::Warning => palette(ui).warning,
        Level::Error => palette(ui).error,
    }
}

/// A message, which can be copied with a right-click. A drag that starts near one selects no text that way.
pub fn say_in(ui: &mut Ui, level: Level, text: &str) {
    let label = Label::new(RichText::new(text).color(level_color(ui, level)));
    let response = ui.add(label.wrap().sense(Sense::click()));
    response.context_menu(|ui| {
        if ui.button("Copy").clicked() {
            ui.ctx().copy_text(text.to_owned());
            ui.close();
        }
    });
}

/// egui tells fields apart by how many things are before them, so a message that comes or goes takes the
/// focus from the one that is typed into. The fields in here only depend on `id`.
pub fn steady<R>(ui: &mut Ui, id: Id, fields: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(UiBuilder::new().scope_id(id), fields)
        .inner
}

/// A text field that is red and says why, if there is a mistake in it.
pub fn field(ui: &mut Ui, edit: TextEdit<'_>, mistake: Option<&str>) -> Response {
    match mistake {
        Some(mistake) => ui
            .add(edit.text_color(level_color(ui, Level::Error)))
            .on_hover_text(mistake),
        None => ui.add(edit),
    }
}

/// For screen readers, as the heading of a column is not next to its fields.
pub fn name_field(ui: &Ui, response: &Response, name: &str, text: &str) {
    response.widget_info(|| WidgetInfo {
        current_text_value: Some(text.to_owned()),
        ..WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), name)
    });
}
