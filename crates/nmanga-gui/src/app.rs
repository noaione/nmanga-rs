//! The window, with a tab for each view.

use std::path::{Path, PathBuf};
use std::time::Duration;

use eframe::egui::{
    CentralPanel, Context, Frame, Margin, Panel, Rect, Response, Role, Sense, TextStyle, Ui,
    ViewportCommand, WidgetInfo, WidgetText, vec2,
};

use crate::drops;
use crate::look::{self, palette};
use crate::split::SplitView;
use crate::workflow::WorkflowView;

/// How many seconds to wait for the place of a drop.
const LONGEST: f64 = 1.0;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Workflow,
    Split,
}

#[derive(Default)]
pub struct App {
    tab: Tab,
    workflow: WorkflowView,
    pub split: SplitView,
    /// Files that were dropped at this time, until it is known where.
    dropped: Option<(Vec<PathBuf>, f64)>,
    /// The window closes as soon as nothing is being written.
    is_closing: bool,
}

impl App {
    /// Shows a workflow, a folder or an archive in the view that is for it.
    pub fn open(&mut self, path: PathBuf, context: &Context) {
        if is_workflow(&path) {
            self.tab = Tab::Workflow;
            return self.workflow.open(path);
        }
        self.tab = Tab::Split;
        self.split.open(path, context);
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let context = ui.ctx().clone();
        self.split.update(&context);
        self.workflow.update(&context);
        self.close_safely(&context);
        let dropped: Vec<PathBuf> = context.input(|input| {
            let files = input.raw.dropped_files.iter();
            files.map(|file| file.path().to_path_buf()).collect()
        });
        if !dropped.is_empty() {
            self.dropped = Some((dropped, context.input(|input| input.time)));
        }
        self.pass_on_dropped(&context);

        let frame = Frame::new().fill(palette(ui).canvas);
        Panel::top("tabs")
            .frame(frame.inner_margin(Margin::symmetric(8, 0)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (tab, name) in [(Tab::Workflow, "Workflow"), (Tab::Split, "Manual split")] {
                        if tab_button(ui, name, self.tab == tab).clicked() {
                            self.tab = tab;
                        }
                    }
                });
            });
        // Each view has its own panels, which must not share their state.
        CentralPanel::default()
            .frame(Frame::NONE)
            .show(ui, |ui| match self.tab {
                Tab::Workflow => self.workflow.show(ui),
                Tab::Split => self.split.show(ui),
            });
        if let Some(files) = drops::left(&context) {
            match files.iter().find(|path| is_workflow(path)) {
                Some(path) => self.workflow.open(path.clone()),
                None => self.workflow.fill_input(&files),
            }
            context.request_repaint();
        }
    }

    fn pass_on_dropped(&mut self, context: &Context) {
        let Some((files, since)) = &self.dropped else {
            return;
        };
        if self.tab == Tab::Split {
            match files.iter().find(|path| is_workflow(path)) {
                Some(path) => self.open(path.clone(), context),
                None => self.split.drop_files(files, context),
            }
            self.dropped = None;
            return;
        }
        // Some systems tell where the pointer is only after the drop.
        let (is_known, now) =
            context.input(|input| (input.pointer.latest_pos().is_some(), input.time));
        if !is_known && now - since < LONGEST {
            return context.request_repaint_after(Duration::from_millis(50));
        }
        if let Some((files, _)) = self.dropped.take() {
            drops::offer(context, files);
        }
    }

    fn close_safely(&mut self, context: &Context) {
        let is_busy = self.split.is_splitting() || self.workflow.is_running();
        if context.input(|input| input.viewport().close_requested()) {
            if self.workflow.file.may_close {
                return;
            }
            self.split.stop();
            self.workflow.stop();
            self.is_closing = true;
            context.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        if self.is_closing && !is_busy {
            self.is_closing = false;
            if self.workflow.is_changed() {
                self.tab = Tab::Workflow;
            }
            self.workflow.close();
        }
        if self.workflow.file.may_close {
            context.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

fn is_workflow(path: &Path) -> bool {
    let extension = path.extension();
    extension.is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
}

fn tab_button(ui: &mut Ui, name: &str, is_open: bool) -> Response {
    let palette = palette(ui);
    let text = WidgetText::from(look::bold(name));
    let text = text.into_galley(ui, None, f32::INFINITY, TextStyle::Button);
    let size = vec2(text.size().x + 28.0, 38.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, ui.is_enabled(), is_open, name));
    let is_hovered = response.hovered() || response.has_focus();
    let color = match is_open || is_hovered {
        true => ui.visuals().text_color(),
        false => palette.weak,
    };
    if is_open {
        // The open tab goes over into the view below it.
        ui.painter().rect_filled(rect, 0.0, ui.visuals().panel_fill);
        let line = Rect::from_min_size(rect.min, vec2(rect.width(), 2.0));
        ui.painter().rect_filled(line, 0.0, palette.accent);
    }
    let at = rect.center() - text.size() / 2.0;
    ui.painter().galley(at, text, color);
    response
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use eframe::egui::DroppedFile;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use tempfile::TempDir;

    use super::*;

    #[derive(Debug)]
    struct File(PathBuf);

    impl DroppedFile for File {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("nobody reads it here".to_owned())
        }
    }

    #[test]
    fn a_folder_is_dropped_on_an_input() {
        let dir = TempDir::new().unwrap();
        let path = |name: &str| {
            let path = dir.path().join(name);
            fs::create_dir(&path).unwrap();
            path
        };
        let [first, second, third] = ["first", "second", "third"].map(path);
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_step_dt(1.0 / 60.0)
            .with_context_setup(look::apply)
            .build_ui_state(|ui, app: &mut App| app.show(ui), App::default());
        harness.run_steps(3);
        type Window<'a> = Harness<'a, App>;
        let drop = |harness: &mut Window<'_>, path: &Path| {
            let file = Arc::new(File(path.to_path_buf()));
            harness.input_mut().dropped_files.push(file);
            harness.step();
        };
        let value = |harness: &Window<'_>, name: &str| {
            let field = harness.get_by_role_and_label(Role::TextInput, name);
            field.value().unwrap_or_default()
        };

        // The place is only known after the drop.
        drop(&mut harness, &first);
        assert_eq!(value(&harness, "output"), "");
        let output = harness.get_by_role_and_label(Role::TextInput, "output");
        harness.hover_at(output.rect().center());
        harness.run_steps(3);
        assert_eq!(value(&harness, "output"), first.display().to_string());
        assert_eq!(value(&harness, "folder"), "");

        // Next to the fields, the one that is empty gets it.
        harness.hover_at([600.0, 600.0].into());
        harness.step();
        drop(&mut harness, &second);
        harness.run_steps(3);
        assert_eq!(value(&harness, "folder"), second.display().to_string());
        assert_eq!(value(&harness, "output"), first.display().to_string());
        drop(&mut harness, &third);
        harness.run_steps(3);
        harness.get_by_label_contains("no input is waiting for the folder third");

        // One that has a value takes another.
        let folder = harness.get_by_role_and_label(Role::TextInput, "folder");
        harness.hover_at(folder.rect().center());
        harness.step();
        drop(&mut harness, &third);
        harness.run_steps(3);
        assert_eq!(value(&harness, "folder"), third.display().to_string());

        // In the other tab it is the book to split.
        harness.get_by_label("Manual split").click();
        harness.run_steps(3);
        drop(&mut harness, &second);
        harness.run_steps(3);
        harness.get_by_label("second");
    }

    #[test]
    fn tabs_keep_what_they_have() {
        let dir = TempDir::new().unwrap();
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_context_setup(look::apply)
            .build_ui_state(|ui, app: &mut App| app.show(ui), App::default());
        // Workflows come first.
        harness.get_by_label("Run");
        assert!(harness.query_by_label("Split into chapters").is_none());

        // A folder is for the other one.
        let context = harness.ctx.clone();
        let folder = dir.path().to_path_buf();
        harness.state_mut().open(folder, &context);
        harness.step();
        harness.get_by_label("Split into chapters");
        let output = dir.path().parent().unwrap().display().to_string();
        for (tab, has_output) in [("Workflow", false), ("Manual split", true)] {
            harness.get_by_label(tab).click();
            harness.run_steps(3);
            assert_eq!(
                harness.query_all_by_value(&output).next().is_some(),
                has_output
            );
        }
    }
}
