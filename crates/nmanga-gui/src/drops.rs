//! Folders and files that are dragged over the window and dropped on a field.

use std::path::{Path, PathBuf};

use eframe::egui::{Context, Id, RawInput, Rect, Stroke, StrokeKind, Ui};

use crate::look::palette;

fn id() -> Id {
    Id::unique("dropped files")
}

/// Shows these to the fields of this frame.
pub fn offer(context: &Context, files: Vec<PathBuf>) {
    context.data_mut(|data| data.insert_temp(id(), files));
}

/// Those that no field took.
pub fn left(context: &Context) -> Option<Vec<PathBuf>> {
    context.data_mut(|data| data.remove_temp(id()))
}

/// Shows that what is dragged over the window can be dropped here.
pub fn outline_drop(ui: &Ui, all: Rect) {
    if ui.input(|input| !input.raw.hovered_files.is_empty()) {
        let stroke = Stroke::new(3.0, palette(ui).accent);
        let painter = ui.painter().with_clip_rect(all);
        painter.rect_stroke(all, 0.0, stroke, StrokeKind::Inside);
    }
}

/// Belongs to a field, and gives what is dropped on it. Takes no more than one, and only if it `fits`.
pub fn dropped_on(ui: &Ui, field: Rect, fits: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if !ui.is_enabled() || !ui.rect_contains_pointer(field) {
        return None;
    }
    let hovered = ui.input(|input| match &input.raw.hovered_files[..] {
        [file] => file.path.clone(),
        _ => None,
    });
    if hovered.is_some_and(|path| fits(&path)) {
        let stroke = Stroke::new(2.0, palette(ui).accent);
        ui.painter()
            .rect_stroke(field, 3.0, stroke, StrokeKind::Outside);
    }
    ui.data_mut(|data| {
        let files: Vec<PathBuf> = data.get_temp(id())?;
        let [path] = &files[..] else { return None };
        if !fits(path) {
            return None;
        }
        data.remove_temp::<Vec<PathBuf>>(id());
        Some(path.clone())
    })
}

/// Tells egui where the pointer is while files are over the window.
///
/// macOS sends no moves of the pointer meanwhile, nor after the drop as long as the window of the other
/// program is the active one. Windows and X11 send one right after the drop.
#[cfg(target_os = "macos")]
pub fn follow_pointer(context: &Context, input: &mut RawInput) {
    use std::time::Duration;

    use eframe::egui::{Event, pos2};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSEvent, NSScreen};

    if input.hovered_files.is_empty() && input.dropped_files.is_empty() {
        return;
    }
    context.request_repaint_after(Duration::from_millis(30));
    let window = input.viewport().inner_rect;
    let first = MainThreadMarker::new().and_then(|main| NSScreen::screens(main).firstObject());
    let (Some(window), Some(first)) = (window, first) else {
        return;
    };
    // This counts up from the bottom of the first screen, and the window counts down from its top.
    let (at, height) = (NSEvent::mouseLocation(), first.frame().size.height);
    let at = pos2(at.x as f32, (height - at.y) as f32) / context.zoom_factor();
    let moved = Event::PointerMoved(at - window.min.to_vec2());
    input.events.push(moved);
}

#[cfg(not(target_os = "macos"))]
pub fn follow_pointer(_: &Context, _: &mut RawInput) {}
