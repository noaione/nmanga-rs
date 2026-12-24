//! What the views share.

use std::io;
use std::path::Path;
use std::process::Command;
use std::thread;

use eframe::egui::{Color32, Label, Response, RichText, Role, TextEdit, Ui, WidgetInfo};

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

/// A message, which can be copied.
pub fn say_in(ui: &mut Ui, level: Level, text: &str) {
    let text = RichText::new(text).color(level_color(ui, level));
    ui.add(Label::new(text).selectable(true).wrap());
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
