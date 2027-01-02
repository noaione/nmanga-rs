//! The view that edits and runs the workflows of `orchestra`.

mod canvas;
mod document;
mod preview;
mod queue;
mod run;
mod wires;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui;
use eframe::egui::containers::menu::{MenuButton, MenuConfig};
use eframe::egui::{
    Align, Align2, Atom, Button, CentralPanel, Checkbox, CollapsingHeader, ComboBox, Context,
    CursorIcon, DragAndDrop, DragValue, Frame, Id, Key, Label, LayerId, Layout, Margin, Modifiers,
    Panel, PopupCloseBehavior, Pos2, Rect, RichText, ScrollArea, Sense, TextEdit, TextStyle, Ui,
    Vec2, vec2,
};
use egui_snarl::NodeId;
use egui_snarl::ui::get_selected_nodes;
use nmanga_core::config::default_threads;
use nmanga_orchestra::{DefaultValue, NodeType, Param, ParamKind, read};
use rfd::FileDialog;
use serde_json::{Map, Number, Value};

use canvas::{ByNode, Fit, View, Viewer, by_group, draw_dragged, label};
pub use document::on_one_line;
use document::{Document, INPUT_KINDS, Input, add, free_name, to_text};
use preview::{Choice, PreviewPanel};
pub use queue::Request;
use queue::{Entry, Queue, Stage, nodes};
use run::{Board, Checker, Findings, Order, clock};

use crate::drops::dropped_on;
use crate::files::{Next, Now, OpenFile, SAVE, Step};
use crate::history::{History, typed_into};
use crate::look::{self, palette};
use crate::parts::{Level, field, file_name, say_in, show_folder, steady};
use crate::state::WorkflowState;

const EXAMPLE: &str = include_str!("workflow/example.json");

const NO_NODES: &str = "Drag a node or right-click";

pub struct WorkflowView {
    document: Document,
    history: History<Document>,
    pub file: OpenFile,

    selected: Option<NodeId>,
    fit: Fit,
    view: View,
    /// The middle of what is shown, where new nodes go.
    middle: Pos2,
    /// What is typed as a name, which may not be one yet.
    draft: Option<(Id, String)>,

    /// Of the inputs, by their names. They are not part of the file.
    values: BTreeMap<String, String>,
    book: String,
    volumes: String,
    is_recursive: bool,
    threads: u32,
    force: bool,

    checker: Checker,
    had_focus: bool,
    pub queue: Queue,
    /// The run that was seen last, to see when another one starts.
    last_run: Option<u64>,
    /// The run of this workflow that is shown.
    shown: Option<u64>,
    /// The workflow was changed since it ended, so its numbers and errors do not count any more.
    is_outdated: bool,
    messages: Vec<(Level, String)>,
    preview: PreviewPanel,
}

impl Default for WorkflowView {
    fn default() -> Self {
        let example = serde_json::from_str(EXAMPLE).ok();
        let example = example.and_then(|file| Document::from_json(&file));
        let document = example.unwrap_or_default();
        let history = History::new(&document);
        Self {
            file: OpenFile::new("workflow", history.key.clone()),
            document,
            history,
            selected: None,
            fit: Fit::In(3),
            view: View::default(),
            middle: Pos2::ZERO,
            draft: None,
            values: BTreeMap::new(),
            book: String::new(),
            volumes: String::new(),
            is_recursive: false,
            threads: default_threads(),
            force: false,
            checker: Checker::default(),
            had_focus: false,
            queue: Queue::default(),
            last_run: None,
            shown: None,
            is_outdated: false,
            messages: Vec::new(),
            preview: PreviewPanel::default(),
        }
    }
}

/// A path that was typed.
fn typed_path(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.into())
}

/// What is typed for a parameter, as the file has it. A text that does not fit stays one, and is a
/// mistake of the workflow then.
fn value_of(text: &str, kind: ParamKind) -> Value {
    let value = match kind {
        ParamKind::Int(..)
        | ParamKind::IntOr(..)
        | ParamKind::Float(..)
        | ParamKind::Positive
        | ParamKind::PositiveOr(_) => serde_json::from_str::<Number>(text).ok().map(Value::Number),
        ParamKind::Bool => text.parse().ok().map(Value::Bool),
        ParamKind::Options => serde_json::from_str(text).ok().map(Value::Object),
        _ => None,
    };
    value.unwrap_or_else(|| text.into())
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => on_one_line(other),
    }
}

/// What a parameter is without a value, for its empty field.
fn default_text(default: DefaultValue) -> String {
    match default {
        DefaultValue::Required => "needed".to_owned(),
        DefaultValue::Unset => "not set".to_owned(),
        DefaultValue::Book(what) => format!("needed, or {what}"),
        DefaultValue::Bool(on) => if on { "on" } else { "off" }.to_owned(),
        DefaultValue::Int(number) => number.to_string(),
        DefaultValue::Float(number) => number.to_string(),
        DefaultValue::Word(word) => word.to_owned(),
    }
}

impl WorkflowView {
    /// For when the config was changed.
    pub fn check_again(&mut self) {
        self.checker.check_again();
    }

    pub fn is_running(&self) -> bool {
        self.queue.is_running()
    }

    pub fn is_changed(&self) -> bool {
        self.history.key != self.file.saved
    }

    /// What to remember when the window closes.
    pub fn state(&self) -> WorkflowState {
        let mut inputs = self.values.clone();
        inputs.retain(|_, value| !value.is_empty());
        WorkflowState {
            file: self.file.path.clone(),
            recent: self.file.recent.clone(),
            inputs,
            book: self.book.clone(),
            volumes: self.volumes.clone(),
            is_recursive: self.is_recursive,
            threads: Some(self.threads),
            queue: self.queue.left(),
        }
    }

    pub fn restore_state(&mut self, state: WorkflowState) {
        (self.values, self.book, self.volumes) = (state.inputs, state.book, state.volumes);
        self.is_recursive = state.is_recursive;
        self.file.recent = state.recent;
        self.queue.restore(state.queue);
        self.threads = state.threads.unwrap_or(self.threads).clamp(1, 1024);
        if let Some(path) = state.file {
            self.open(path);
        }
    }

    fn say(&mut self, level: Level, text: impl Into<String>) {
        self.messages.push((level, text.into()));
    }

    fn show_document(&mut self, document: Document, file: Option<(PathBuf, Vec<u8>)>) {
        self.history = History::new(&document);
        self.file.show(self.history.key.clone(), file);
        self.document = document;
        (self.selected, self.draft) = (None, None);
        self.messages.clear();
        self.shown = self.last_run.filter(|id| self.is_of_file(*id));
        self.is_outdated = false;
        self.checker = Checker::default();
        self.preview.forget();
        self.view.wires.selected = None;
        self.fit = Fit::In(3);
    }

    fn read(&mut self, path: PathBuf) {
        let on_disk = fs::read(&path).unwrap_or_default();
        let file = match read(&path) {
            Ok(file) => file,
            Err(error) => return self.say(Level::Error, error.to_string()),
        };
        match Document::from_json(&file) {
            Some(document) => self.show_document(document, Some((path, on_disk))),
            None => {
                let text = format!(
                    "{} has something that would be lost here, so it was not opened.\n\
                     `nmanga orchestra validate` tells what is wrong with it.",
                    path.display()
                );
                self.say(Level::Error, text);
            }
        }
    }

    /// Opens a file, or asks first if that would lose changes.
    pub fn open(&mut self, path: PathBuf) {
        self.leave(Next::Open(Some(path)));
    }

    /// Asks what to do with changes, and then goes on.
    pub fn close(&mut self) {
        self.leave(Next::Close);
    }

    fn leave(&mut self, next: Next) {
        let step = self.file.leave(&self.document.to_json(), next);
        self.follow_file(step);
    }

    fn follow_file(&mut self, step: Step) {
        match step {
            Step::Stay => {}
            Step::New => self.show_document(Document::default(), None),
            Step::Read(path) => self.read(path),
            Step::Failed(text) => self.say(Level::Error, text),
        }
    }

    /// Does this with the file and what is in it now.
    fn with_file(&mut self, what: impl FnOnce(&mut OpenFile, &Now<'_>) -> Step) {
        let value = self.document.to_json();
        let now = Now {
            value: &value,
            name: &self.document.name,
            text: to_text,
            moved: |file, old, new| match (Document::from_json(file), old) {
                (Some(mut document), Some(old)) => {
                    document.move_paths(old, new);
                    document.to_json()
                }
                // What was typed without a file counts from the first one.
                _ => file.clone(),
            },
        };
        let was_saved = value == self.file.saved;
        let old = self.file.folder().map(Path::to_path_buf);
        let step = what(&mut self.file, &now);
        let new = self.file.folder().map(Path::to_path_buf);
        if let (Some(old), Some(new)) = (old, new)
            && old != new
        {
            // Also after an undo.
            let change = |document: &mut Document| document.move_paths(&old, &new);
            self.history.follow(&self.document, None);
            self.history.change_all(change);
            change(&mut self.document);
            self.draft = None;
        }
        if !was_saved && self.document.to_json() == self.file.saved {
            self.messages.retain(|(level, _)| *level != Level::Error);
            self.history.follow(&self.document, None);
        }
        self.follow_file(step);
    }

    fn save(&mut self, as_other: bool) {
        self.with_file(|file, now| file.save(now, as_other, None));
    }

    fn restore(&mut self, document: Document) {
        self.document = document;
        self.draft = None;
        self.forget_run();
    }

    fn order(&self) -> Order {
        let mut file = self.document.to_json();
        if let Some(file) = file.as_object_mut() {
            // Moving a node changes nothing.
            file.remove("layout");
        }
        let inputs = self.document.inputs.iter();
        let values = inputs.filter_map(|input| {
            let value = self.values.get(&input.name)?.trim();
            (!value.is_empty()).then(|| (input.name.clone(), value.to_owned()))
        });
        Order {
            file,
            path: self.file.path.clone(),
            values: values.collect(),
            book: typed_path(&self.book),
            volumes: self.volumes.clone(),
            is_recursive: self.is_recursive,
        }
    }

    /// Whether a run is of the workflow that is open. One without a file is told by what is in it.
    fn is_of_file(&self, run: u64) -> bool {
        let entry = self.queue.entry(run);
        entry.is_some_and(|Entry { request, .. }| {
            let path = &self.file.path;
            request.order.path == *path
                && (path.is_some() || request.order.file == self.order().file)
        })
    }

    fn is_fine(&self) -> bool {
        let findings = self.checker.findings.as_ref();
        findings.is_some_and(|findings| findings.mistakes.is_empty())
    }

    fn can_run(&self) -> bool {
        !self.is_running() && self.is_fine()
    }

    fn request(&self) -> Request {
        let file = self.file.path.as_deref().map(file_name);
        let name = Some(self.document.name.trim()).filter(|name| !name.is_empty());
        Request {
            name: name.map_or_else(|| file.unwrap_or("Workflow".into()), str::to_owned),
            order: self.order(),
            threads: self.threads,
            force: self.force,
        }
    }

    fn run(&mut self, context: &Context) {
        self.queue.run(self.request(), context);
        self.follow_queue();
    }

    fn add_to_queue(&mut self) {
        self.messages.clear();
        match self.queue.add(self.request()) {
            true => self.say(Level::Info, "Added to the queue"),
            false => self.say(Level::Warning, "The queue has this already"),
        }
    }

    /// Asks a run to stop, and the queue with it.
    pub fn stop(&mut self) {
        self.queue.stop();
    }

    /// Shows the run that started, if it is one of this workflow.
    fn follow_queue(&mut self) {
        let run = self.queue.running().map(|(entry, _)| entry.id);
        if run == self.last_run {
            return;
        }
        self.last_run = run;
        // The one before may have written what this workflow reads.
        self.checker.check_again();
        let Some(run) = run else {
            return;
        };
        // The run needs the memory of the GPU.
        self.preview.rest();
        if self.is_of_file(run) {
            (self.shown, self.is_outdated) = (Some(run), false);
            self.messages.clear();
        }
    }

    /// The run of this workflow that is shown.
    fn shown_run(&self) -> Option<&Entry> {
        self.queue.entry(self.shown?)
    }

    /// The numbers and errors of a run are about the workflow as it was.
    fn forget_run(&mut self) {
        self.messages.retain(|(level, _)| *level != Level::Error);
        let run = self.shown_run();
        self.is_outdated |= run.is_some_and(|run| run.stage != Stage::Running);
    }

    fn board(&self) -> Option<&Board> {
        let run = self.shown_run().filter(|_| !self.is_outdated);
        run?.board.as_ref()
    }

    /// Those of the run, and then those about the file.
    fn all_messages(&self) -> Vec<(Level, String)> {
        let of_run = self.shown_run().map_or(&[][..], |run| &run.messages);
        let of_run = of_run
            .iter()
            .filter(|(level, _)| !self.is_outdated || *level != Level::Error);
        of_run.chain(&self.messages).cloned().collect()
    }

    /// Lets the queue go on, also while the window cannot be seen.
    pub fn follow(&mut self, context: &Context) {
        self.queue.follow(context);
        self.follow_queue();
    }

    /// Belongs into every frame, also while another view is shown.
    pub fn update(&mut self, context: &Context) {
        self.follow(context);
        self.queue.ask(context);
        // Something else may have changed the files meanwhile.
        let has_focus = context.input(|input| input.focused);
        if has_focus && !self.had_focus {
            self.checker.check_again();
        }
        self.had_focus = has_focus;
        self.checker.follow(self.order(), context);
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.shortcuts(ui);
        let order = self.order();
        let side = Frame::new().fill(ui.visuals().panel_fill);
        Panel::top("workflow")
            .frame(side.inner_margin(Margin::symmetric(16, 12)))
            .show(ui, |ui| self.toolbar(ui));
        // A page needs all the room there is, so it takes the place of the graph.
        let is_preview = self.preview.is_open;
        if !is_preview {
            Panel::left("nodes")
                .resizable(false)
                .exact_size(214.0)
                .frame(side.inner_margin(Margin::same(16)))
                .show(ui, |ui| self.list(ui));
        }
        Panel::right("settings")
            .resizable(true)
            .default_size(340.0)
            .size_range(280.0..=560.0)
            .frame(side.inner_margin(Margin::same(16)))
            .show(ui, |ui| {
                Panel::bottom("workflow run")
                    .frame(Frame::new().inner_margin(Margin {
                        top: 14,
                        ..Margin::ZERO
                    }))
                    .show(ui, |ui| self.runner(ui));
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    // The bar would be over the fields.
                    ui.set_width(ui.available_width() - 10.0);
                    match self
                        .selected
                        .filter(|id| self.document.graph.get_node(*id).is_some())
                    {
                        Some(node) => self.node(ui, node),
                        None => self.settings(ui),
                    }
                });
            });

        let (by_node, mut others) = self.mistakes();
        if is_preview {
            // It does not need the inputs that only a run does.
            others.retain(|(level, _)| *level != Level::Info);
        }
        others.extend(self.all_messages());
        if !others.is_empty() {
            Panel::bottom("workflow messages")
                .frame(side.inner_margin(Margin::symmetric(16, 10)))
                .show(ui, |ui| Self::messages(ui, &others));
        }
        let is_running = |run: &&Entry| run.stage == Stage::Running;
        if let Some(run) = self.shown_run().filter(is_running)
            && let Some(board) = &run.board
        {
            Panel::bottom("workflow nodes")
                .frame(side.inner_margin(Margin::symmetric(16, 8)))
                .show(ui, |ui| {
                    let header = CollapsingHeader::new("Progress").default_open(true);
                    header.show(ui, |ui| {
                        /// Nine nodes.
                        const HEIGHT: f32 = 180.0;
                        ScrollArea::vertical()
                            .max_height(HEIGHT)
                            // Or it stays as low as the panel was before.
                            .min_scrolled_height(HEIGHT)
                            .auto_shrink([false, true])
                            .show(ui, |ui| nodes(ui, board));
                    });
                });
        }
        CentralPanel::default()
            .frame(Frame::new().fill(palette(ui).canvas))
            .show(ui, |ui| match is_preview {
                true => self.show_preview(ui, order.clone()),
                false => self.canvas(ui, &by_node),
            });
        if self.file.is_asking() {
            self.with_file(|file, now| file.ask(ui.ctx(), now));
        }

        // Not in the middle of a drag.
        if !ui.input(|input| input.pointer.any_down()) {
            self.history.follow(&self.document, typed_into(ui));
        }
        if self.order() != order {
            self.forget_run();
        }
    }

    fn shortcuts(&mut self, ui: &Ui) {
        if self.queue.question.is_some() || self.file.is_asking() {
            return;
        }
        let pressed = |shortcut| ui.input_mut(|input| input.consume_shortcut(shortcut));
        if pressed(&SAVE) {
            self.save(false);
        }
        // egui-snarl panics if the node goes whose link is dragged.
        if ui.input(|input| input.pointer.any_down()) {
            return;
        }
        // A field has its own, and takes these keys itself.
        if ui.ctx().text_edit_focused() {
            return;
        }
        if let Some(document) = self.history.keys(ui) {
            self.restore(document);
        }
        // What is not seen is not removed.
        if self.preview.is_open {
            return;
        }
        let delete = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
        if delete(Key::Delete) || delete(Key::Backspace) {
            if let Some((from, to)) = self.view.wires.selected.take() {
                self.document.graph.disconnect(from, to);
            }
            let mut nodes = get_selected_nodes(Self::graph_id(), ui.ctx());
            nodes.extend(self.selected.take());
            for node in nodes {
                if self.document.graph.get_node(node).is_some() {
                    self.document.graph.remove_node(node);
                }
            }
        }
    }

    fn graph_id() -> Id {
        Id::unique("workflow graph")
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.button("New").clicked() {
                self.leave(Next::New);
            }
            if ui.button("Open workflow…").clicked() {
                self.leave(Next::Open(None));
            }
            let picked = self.file.recent.menu(ui, self.file.path.as_deref());
            if let Some(path) = picked {
                self.open(path);
            }
            if ui.button("Save").clicked() {
                self.save(false);
            }
            if ui.button("Save as…").clicked() {
                self.save(true);
            }
            ui.add_space(6.0);
            if let Some(document) = self.history.buttons(ui) {
                self.restore(document);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.preview.is_open
                    && ui
                        .button("Show all")
                        .on_hover_text("Fit every node into the view")
                        .clicked()
                {
                    self.fit = Fit::In(1);
                }
                let is_open = self.preview.is_open;
                if ui
                    .add(Button::new("Preview").selected(is_open))
                    .on_hover_text("See a page before and after, without saving anything")
                    .clicked()
                {
                    self.preview.is_open = !is_open;
                    self.preview.rest();
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add_space(6.0);
                    self.file.title(ui, self.is_changed());
                });
            });
        });
    }

    /// Every node type. A click adds one.
    fn list(&mut self, ui: &mut Ui) {
        ui.heading("Nodes");
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.set_width(ui.available_width() - 10.0);
            // So that all of them fit into the window.
            let spacing = ui.spacing_mut();
            (spacing.item_spacing.y, spacing.interact_size.y) = (3.0, 22.0);
            spacing.button_padding.y = 1.0;
            let size = vec2(ui.available_width(), 0.0);
            by_group(
                ui,
                |_| true,
                |ui, kind| {
                    let plus = RichText::new("+").color(palette(ui).accent);
                    let row = Button::new(kind.title).right_text(plus).min_size(size);
                    let row = ui.add(row.sense(Sense::click_and_drag()));
                    row.dnd_set_drag_payload::<&NodeType>(kind);
                    if row.on_hover_text(kind.help).clicked() {
                        // Not right on top of the one before.
                        let step = (self.document.graph.nodes().count() % 8) as f32 * 24.0;
                        let at = self.middle + Vec2::splat(step);
                        self.selected = Some(add(&mut self.document.graph, kind, at));
                    }
                },
            );
        });
    }

    /// The mistakes by the names of their nodes, and those of no node.
    fn mistakes(&self) -> (ByNode, Vec<(Level, String)>) {
        let (mut by_node, mut others) = (ByNode::new(), Vec::new());
        // Without any node there is no need to say so.
        let is_empty = self.document.graph.nodes().next().is_none();
        let Some(findings) = self.checker.findings.as_ref().filter(|_| !is_empty) else {
            return (by_node, others);
        };
        for mistake in &findings.mistakes {
            let mut nodes = self.document.graph.nodes();
            let of_node = nodes.find_map(|node| {
                let text = mistake.strip_prefix(&format!("`{}`: ", node.name))?;
                Some((node.name.clone(), text.to_owned()))
            });
            match of_node {
                Some((name, text)) => {
                    others.push((Level::Error, mistake.clone()));
                    by_node.entry(name).or_default().push(text);
                }
                None => others.push((Findings::level(mistake), mistake.clone())),
            }
        }
        let warnings = findings.warnings.iter();
        others.extend(warnings.map(|text| (Level::Warning, text.clone())));
        (by_node, others)
    }

    fn messages(ui: &mut Ui, messages: &[(Level, String)]) {
        ui.spacing_mut().item_spacing.y = 3.0;
        ScrollArea::vertical()
            .max_height(132.0)
            .auto_shrink([false, true])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for (level, text) in messages {
                    say_in(ui, *level, text);
                }
            });
    }

    /// Follows a node that is dragged from the list, and adds it where it is dropped.
    fn drop_node(&mut self, ui: &Ui, canvas: Rect) {
        let context = ui.ctx();
        let Some(kind) = DragAndDrop::payload::<&NodeType>(context) else {
            return;
        };
        let Some(pointer) = ui.input(|input| input.pointer.latest_pos()) else {
            return;
        };
        let can_drop = canvas.contains(pointer);
        if !ui.input(|input| input.pointer.any_released()) {
            context.set_cursor_icon(CursorIcon::Grabbing);
            return draw_dragged(ui, kind.title, pointer, can_drop);
        }
        DragAndDrop::clear_payload(context);
        if can_drop {
            let at = self.view.place_at(pointer);
            self.selected = Some(add(&mut self.document.graph, *kind, at));
        }
    }

    /// For files that were dropped next to the fields: the first empty input that fits gets them.
    pub fn fill_input(&mut self, files: &[PathBuf]) {
        let [path] = files else {
            return self.say(Level::Error, "drop one folder or file at a time");
        };
        let kind = if path.is_dir() { "folder" } else { "file" };
        let values = &self.values;
        let is_empty = |name: &str| values.get(name).is_none_or(|value| value.trim().is_empty());
        let found = self
            .document
            .inputs
            .iter()
            .find(|input| input.kind == kind && is_empty(&input.name))
            .or_else(|| {
                self.document
                    .inputs
                    .iter()
                    .find(|input| input.kind == "path" && is_empty(&input.name))
            });
        let Some(input) = found else {
            let text = format!(
                "no input is waiting for the {kind} {}, so drop it on the field that it is for",
                file_name(path)
            );
            return self.say(Level::Error, text);
        };
        let name = input.name.clone();
        self.values.insert(name, path.display().to_string());
        // So that the input can be seen.
        self.selected = None;
    }

    fn canvas(&mut self, ui: &mut Ui, mistakes: &ByNode) {
        let palette = palette(ui);
        let statuses = self.board().map(Board::statuses).unwrap_or_default();
        let canvas = ui.max_rect();
        let before = self.document.graph.nodes().count();
        let mut viewer = Viewer {
            palette,
            canvas,
            layer: ui.layer_id(),
            middle: &mut self.middle,
            selected: self.selected,
            mistakes,
            statuses: &statuses,
            fit: &mut self.fit,
            view: &mut self.view,
            now: ui.input(|input| input.time),
            around: Rect::NOTHING,
            pressed: None,
        };
        let graph = &mut self.document.graph;
        let response = View::show(graph, &mut viewer, Self::graph_id(), ui);
        let (around, pressed) = (viewer.around, viewer.pressed);
        if pressed.is_some() {
            self.selected = pressed;
        } else if response.clicked() || self.view.wires.selected.is_some() {
            self.selected = None;
        }
        self.drop_node(ui, canvas);
        if before == 0 {
            // The graph has a layer above that of the panel, and its grid would go through the text.
            let layer = LayerId::new(egui::Order::Middle, Id::unique("no nodes"));
            ui.ctx().layer_painter(layer).with_clip_rect(canvas).text(
                canvas.center(),
                Align2::CENTER_CENTER,
                NO_NODES,
                TextStyle::Body.resolve(ui.style()),
                ui.visuals().weak_text_color(),
            );
        }
        self.fit = match self.fit {
            Fit::In(0) if around.is_finite() => Fit::To(around),
            Fit::In(0) => Fit::No,
            Fit::In(frames) => Fit::In(frames - 1),
            fit => fit,
        };
        if self.fit != Fit::No {
            ui.ctx().request_repaint();
        }
    }

    fn show_preview(&mut self, ui: &mut Ui, order: Order) {
        // As they stand in the graph, from left to right.
        let mut nodes: Vec<_> = self.document.graph.nodes_pos_ids().collect();
        nodes.sort_by(|(_, one, _), (_, other, _)| {
            one.x.total_cmp(&other.x).then(one.y.total_cmp(&other.y))
        });
        let nodes = nodes.into_iter().map(|(id, _, node)| Choice {
            id,
            name: node.name.clone(),
            title: node.kind.title,
        });
        let nodes: Vec<Choice> = nodes.collect();
        let is_running = self.is_running();
        self.preview
            .show(ui, order, &nodes, &mut self.selected, is_running);
    }

    /// The buttons that run the workflow, or stop it.
    fn runner(&mut self, ui: &mut Ui) {
        let folder = self.shown_run().and_then(|run| run.folder.clone());
        if let Some(folder) = folder
            && ui.button("Show the folder").clicked()
            && let Err(error) = show_folder(&folder)
        {
            self.say(Level::Error, format!("cannot show the folder: {error}"));
        }
        let running = self.queue.running().map(|(run, job)| {
            let is_stopping = job.cancel.is_cancelled();
            let text = match is_stopping {
                true => "Stopping…".to_owned(),
                false => format!("Running for {}", clock(job.start.elapsed())),
            };
            let name = (self.shown != Some(run.id)).then(|| run.request.name.clone());
            (text, name, is_stopping)
        });
        if let Some((text, name, _)) = &running {
            if let Some(name) = name {
                ui.add(Label::new(look::bold(name)).truncate());
            }
            ui.weak(text);
        }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
            let size = vec2(width, 36.0);
            let wide = |text| Button::new((Atom::grow(), text, Atom::grow())).min_size(size);
            match running {
                Some((.., is_stopping)) => {
                    if ui.add_enabled(!is_stopping, wide("Stop")).clicked() {
                        self.stop();
                    }
                }
                None => {
                    if look::primary(ui, self.can_run(), size, "Run").clicked() {
                        self.run(ui.ctx());
                    }
                }
            }
            if ui
                .add_enabled(self.is_fine(), wide("Add to queue"))
                .clicked()
            {
                self.add_to_queue();
            }
        });
    }

    /// A field for a name that has to fit. Gives the new one once it does.
    fn name(
        ui: &mut Ui,
        draft: &mut Option<(Id, String)>,
        (id, label): (Id, &str),
        now: &str,
        check: impl Fn(&str) -> Result<(), &'static str>,
    ) -> Option<String> {
        let mut text = match draft {
            Some((of, text)) if *of == id => text.clone(),
            _ => now.to_owned(),
        };
        let mistake = check(&text).err();
        let label = ui.weak(label);
        let edit = TextEdit::singleline(&mut text)
            .id(id)
            .desired_width(f32::INFINITY);
        let response = field(ui, edit, mistake).labelled_by(label.id);
        if let Some(mistake) = mistake {
            say_in(ui, Level::Error, mistake);
        }
        let mut new = None;
        if response.changed() {
            new = check(&text).is_ok().then(|| text.clone());
            *draft = Some((id, text));
        }
        if response.lost_focus() {
            *draft = None;
        }
        new
    }

    /// The settings of one node.
    fn node(&mut self, ui: &mut Ui, id: NodeId) {
        let kind = self.document.graph[id].kind;
        let mut is_removed = false;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button("Close")
                    .on_hover_text("Back to the settings of the workflow")
                    .clicked()
                {
                    self.selected = None;
                }
                is_removed = ui.button("Remove").clicked();
                // The rest of the row is for the title, which can be long.
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(RichText::new(kind.title).heading()).truncate());
                });
            });
        });
        if is_removed {
            self.document.graph.remove_node(id);
            self.selected = None;
            return;
        }
        ui.add(Label::new(RichText::new(kind.help).weak()).wrap());
        ui.add_space(4.0);

        let graph = &self.document.graph;
        let check = |name: &str| {
            let is_other = |(other, _, node): (NodeId, Pos2, &document::Node)| {
                other != id && node.name == name
            };
            if name.is_empty() || name.contains('.') {
                Err("a name cannot be empty or have a `.`")
            } else if graph.nodes_pos_ids().any(is_other) {
                Err("another node has this name")
            } else {
                Ok(())
            }
        };
        let field = (Id::unique(("node name", id)), "Name");
        let new = Self::name(ui, &mut self.draft, field, &graph[id].name, check);
        if let Some(name) = new {
            self.document.graph[id].name = name;
        }
        let (mistakes, _) = self.mistakes();
        for mistake in mistakes
            .get(&self.document.graph[id].name)
            .into_iter()
            .flatten()
        {
            say_in(ui, Level::Error, mistake);
        }

        let Document { inputs, graph, .. } = &mut self.document;
        let params = &mut graph[id].params;
        for param in kind.params {
            ui.add_space(8.0);
            steady(ui, Id::unique(("param", id, param.name)), |ui| {
                show_param(ui, param, params, inputs, &mut self.values);
            });
        }
        let is_known = |name: &str| kind.params.iter().any(|param| param.name == name);
        let unknown = params.keys().find(|name| !is_known(name)).cloned();
        if let Some(name) = unknown {
            ui.add_space(8.0);
            if ui.button(format!("Remove `{name}`")).clicked() {
                params.remove(&name);
            }
        }
    }

    /// The settings of the workflow, and of the run.
    fn settings(&mut self, ui: &mut Ui) {
        ui.heading("Workflow");
        let label = ui.weak("Name");
        ui.add(TextEdit::singleline(&mut self.document.name).desired_width(f32::INFINITY))
            .labelled_by(label.id);

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.heading("Inputs");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button("Add")
                    .on_hover_text("A value to give for each run")
                    .clicked()
                {
                    let name = free_name("input", |name| self.document.has_input(name));
                    let kind = INPUT_KINDS[0];
                    self.document.inputs.push(Input { name, kind });
                }
            });
        });
        let mut removed = None;
        for at in 0..self.document.inputs.len() {
            if self.input(ui, at) {
                removed = Some(at);
            }
        }
        if let Some(at) = removed {
            self.document.inputs.remove(at);
        }

        ui.add_space(10.0);
        ui.heading("Options");
        ui.weak("Book file");
        path_field(
            ui,
            "Book file",
            "to run once for each volume",
            ParamKind::File,
            &mut self.book,
            false,
        );
        let has_book = typed_path(&self.book).is_some();
        if has_book {
            let label = ui.weak("Volumes");
            let edit = TextEdit::singleline(&mut self.volumes).desired_width(f32::INFINITY);
            ui.add(edit.hint_text("all, or such as 1, 2-3"))
                .labelled_by(label.id);
        }
        ui.add_enabled(
            !has_book,
            Checkbox::new(&mut self.is_recursive, "Once for each volume inside"),
        )
        .on_hover_text("Each folder with images, and each cbz, cbr and cb7");
        ui.checkbox(&mut self.force, "Replace files that exist");
        ui.horizontal(|ui| {
            let label = ui.label("Pages at once");
            ui.add(DragValue::new(&mut self.threads).range(1..=1024))
                .labelled_by(label.id);
        });
    }

    /// One input with its value for the run. `true` if it is to be removed.
    fn input(&mut self, ui: &mut Ui, at: usize) -> bool {
        let mut is_removed = false;
        let Input { name, kind } = self.document.inputs[at].clone();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(look::bold(&name));
            ui.weak(kind);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let config =
                    MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
                let (button, _) = MenuButton::new("Edit").config(config).ui(ui, |ui| {
                    ui.set_width(200.0);
                    let check = |new: &str| {
                        let mut others = self.document.inputs.iter().enumerate();
                        if new.is_empty() || new.contains('=') {
                            Err("a name cannot be empty or have a `=`")
                        } else if others.any(|(other, input)| other != at && input.name == new) {
                            Err("another input has this name")
                        } else {
                            Ok(())
                        }
                    };
                    let field = (Id::unique(("input name", at)), "Name");
                    if let Some(new) = Self::name(ui, &mut self.draft, field, &name, check) {
                        if let Some(value) = self.values.get(&name).cloned() {
                            self.values.insert(new.clone(), value);
                        }
                        self.document.rename_input(at, &new);
                    }
                    ui.horizontal(|ui| {
                        for known in INPUT_KINDS {
                            if ui.add(Button::new(known).selected(known == kind)).clicked() {
                                self.document.inputs[at].kind = known;
                            }
                        }
                    });
                    if ui.button("Remove").clicked() {
                        is_removed = true;
                        ui.close();
                    }
                });
                button.on_hover_text(format!("Change the input {name}"));
            });
        });
        let value = self.values.entry(name.clone()).or_default();
        let kind = match kind {
            "folder" => ParamKind::Folder,
            "file" => ParamKind::File,
            "path" => ParamKind::Path,
            _ => ParamKind::Text,
        };
        path_field(ui, &name, "", kind, value, false);
        is_removed
    }
}

/// A text field, with a button for a path or for a word that it takes. `is_link` is for the name of an
/// input in it. `true` if it was changed.
fn path_field(
    ui: &mut Ui,
    name: &str,
    hint: &str,
    kind: ParamKind,
    text: &mut String,
    is_link: bool,
) -> bool {
    let is_path = matches!(kind, ParamKind::Folder | ParamKind::File | ParamKind::Path);
    let mut is_changed = false;
    let row = ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        ui.set_max_height(ui.spacing().interact_size.y);
        if is_path {
            let near = || {
                let near = typed_path(text);
                let near = near
                    .as_deref()
                    .and_then(|path| path.ancestors().find(|path| path.is_dir()));
                match near {
                    Some(folder) => FileDialog::new().set_directory(folder),
                    None => FileDialog::new(),
                }
            };
            let chosen = match kind {
                ParamKind::Path => {
                    let mut picked = None;
                    if ui
                        .button("File…")
                        .on_hover_text(format!("Choose a file for {name}"))
                        .clicked()
                    {
                        picked = near().pick_file();
                    }
                    if ui
                        .button("Folder…")
                        .on_hover_text(format!("Choose a folder for {name}"))
                        .clicked()
                    {
                        picked = near().pick_folder();
                    }
                    picked
                }
                ParamKind::Folder => ui
                    .button("Choose…")
                    .on_hover_text(format!("Choose {name}"))
                    .clicked()
                    .then(|| near().pick_folder())
                    .flatten(),
                _ => ui
                    .button("Choose…")
                    .on_hover_text(format!("Choose {name}"))
                    .clicked()
                    .then(|| near().pick_file())
                    .flatten(),
            };
            if let Some(path) = chosen {
                *text = path.display().to_string();
                is_changed = true;
            }
        }
        if let ParamKind::IntOr(.., word) | ParamKind::PositiveOr(word) = kind {
            let is_usual = hint == word;
            let is_on = text.eq_ignore_ascii_case(word) || (is_usual && text.is_empty());
            if ui.add(Button::new(word).selected(is_on)).clicked() && !is_on {
                *text = if is_usual { "" } else { word }.to_owned();
                is_changed = true;
            }
        }
        let mut edit = TextEdit::singleline(text)
            .desired_width(f32::INFINITY)
            .hint_text(hint);
        if is_link {
            edit = edit.text_color(palette(ui).accent);
        }
        let response = ui.add(edit);
        crate::parts::name_field(ui, &response, name, text);
        is_changed |= response.changed();
        if is_path && !text.is_empty() {
            // The field is often too short for it.
            response.on_hover_text(text.as_str());
        }
    });
    if is_path {
        let mut field = row.response.rect;
        // With its name, which is above it.
        field.min.y -= ui.spacing().interact_size.y;
        if let Some(path) = dropped_on(ui, field, |path| match kind {
            ParamKind::Folder => path.is_dir(),
            ParamKind::File => !path.is_dir(),
            _ => true,
        }) {
            *text = path.display().to_string();
            is_changed = true;
        }
    }
    is_changed
}

fn show_param(
    ui: &mut Ui,
    param: &Param,
    params: &mut Map<String, Value>,
    inputs: &mut Vec<Input>,
    values: &mut BTreeMap<String, String>,
) {
    let kind = match param.kind {
        ParamKind::Folder => "folder",
        ParamKind::File => "file",
        ParamKind::Path => "path",
        _ => "text",
    };
    let name = label(param.name);
    ui.horizontal(|ui| {
        match params.contains_key(param.name) {
            true => ui.label(look::bold(&name)),
            false => ui.label(&name),
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (button, _) = MenuButton::new("Input").ui(ui, |ui| {
                for input in inputs.iter().filter(|input| match param.kind {
                    ParamKind::Path => matches!(input.kind, "path" | "folder" | "file" | "text"),
                    _ => input.kind == kind || input.kind == "text",
                }) {
                    if ui.button(&input.name).clicked() {
                        params.insert(param.name.into(), format!("${}", input.name).into());
                    }
                }
                if ui.button("New input").clicked() {
                    let name = if param.name == "path" {
                        kind
                    } else {
                        param.name
                    };
                    let is_taken = |name: &str| inputs.iter().any(|input| input.name == name);
                    let name = free_name(name, is_taken);
                    let link = format!("${name}").into();
                    if let Some(value) = params.insert(param.name.into(), link) {
                        values.insert(name.clone(), text_of(&value));
                    }
                    inputs.push(Input { name, kind });
                }
            });
            button.on_hover_text("Take this from an input, to give it for each run");
            if params.contains_key(param.name) && ui.button("Reset").clicked() {
                params.remove(param.name);
            }
        });
    });

    let value = params.get(param.name);
    let default = default_text(param.default);
    match (param.kind, param.default, value) {
        (ParamKind::Bool, DefaultValue::Bool(usual), None | Some(Value::Bool(_))) => {
            let mut on = value.and_then(Value::as_bool).unwrap_or(usual);
            let name = if on { "on" } else { "off" };
            if ui.checkbox(&mut on, name).changed() {
                match on == usual {
                    true => params.remove(param.name),
                    false => params.insert(param.name.into(), on.into()),
                };
            }
        }
        (ParamKind::Choice(words), ..) => {
            let now = value.map(text_of);
            let shown = now.clone().unwrap_or_else(|| default.clone());
            let combo = ComboBox::from_id_salt("choice").selected_text(shown);
            combo.width(ui.available_width()).show_ui(ui, |ui| {
                for word in words {
                    if ui
                        .selectable_label(now.as_deref() == Some(*word), *word)
                        .clicked()
                    {
                        params.insert(param.name.into(), (*word).into());
                    }
                }
            });
        }
        _ => {
            let mut text = value.map(text_of).unwrap_or_default();
            let is_link = text.starts_with('$');
            if path_field(ui, &name, &default, param.kind, &mut text, is_link) {
                match text.is_empty() {
                    true => params.remove(param.name),
                    false => params.insert(param.name.into(), value_of(&text, param.kind)),
                };
            }
        }
    }
    ui.add(Label::new(RichText::new(param.help).small().weak()).wrap());
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use eframe::egui::{
        Event, MouseWheelSource, MouseWheelUnit, OutputCommand, PointerButton, Role, Shape,
        TouchPhase, text_selection::LabelSelectionState,
    };
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use nmanga_image::codec::white_png;
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    type Window = Harness<'static, WorkflowView>;

    fn window() -> Window {
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_context_setup(look::apply)
            .build_ui_state(
                |ui, view: &mut WorkflowView| {
                    view.update(ui.ctx());
                    view.show(ui);
                },
                WorkflowView::default(),
            );
        wait(&mut harness, |view| view.checker.findings.is_some());
        harness
    }

    #[track_caller]
    fn wait(harness: &mut Window, is_done: impl Fn(&WorkflowView) -> bool) {
        let start = Instant::now();
        while !is_done(harness.state()) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "it takes too long: {}",
                messages(harness)
            );
            harness.step();
            thread::sleep(Duration::from_millis(5));
        }
        harness.run_steps(3);
    }

    fn click(harness: &mut Window, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    fn text<'a>(harness: &'a Window, label: &'a str) -> egui_kittest::Node<'a> {
        harness.get_by_role_and_label(Role::TextInput, label)
    }

    fn messages(harness: &Window) -> String {
        let messages = harness.state().all_messages();
        let messages: Vec<&str> = messages.iter().map(|(_, text)| text.as_str()).collect();
        messages.join("\n")
    }

    /// Three pages in `in`, and a workflow that saves them to its input `output`.
    fn write_flow(dir: &TempDir, nodes_between: Value) -> PathBuf {
        fs::create_dir(dir.path().join("in")).unwrap();
        for page in ["001.png", "002.png", "003.png"] {
            let page = dir.path().join("in").join(page);
            fs::write(page, white_png((20, 30)).unwrap()).unwrap();
        }
        let mut file = json!({
            "version": 1,
            "inputs": {"output": {"type": "folder"}},
            "nodes": {
                "load": {"type": "load_folder", "params": {"path": "in"}},
                "save": {"type": "save_folder", "from": "last", "params": {"path": "$output"}},
            },
        });
        let nodes = file["nodes"].as_object_mut().unwrap();
        nodes.extend(nodes_between.as_object().unwrap().clone());
        let path = dir.path().join("flow.json");
        fs::write(&path, file.to_string()).unwrap();
        path
    }

    fn encode() -> Value {
        json!({"last": {"type": "encode_jpeg", "from": "load", "params": {"quality": 90}}})
    }

    fn node(harness: &Window, name: &str) -> NodeId {
        let graph = &harness.state().document.graph;
        let mut nodes = graph.nodes_pos_ids();
        nodes.find(|(.., node)| node.name == name).unwrap().0
    }

    fn mistakes(harness: &Window) -> Vec<String> {
        harness
            .state()
            .checker
            .findings
            .as_ref()
            .unwrap()
            .mistakes
            .clone()
    }

    #[test]
    fn a_workflow_is_filled_in_and_runs() {
        let dir = TempDir::new().unwrap();
        let mut harness = window();
        // The example is fine but for its values.
        assert_eq!(mistakes(&harness).len(), 1, "{:?}", mistakes(&harness));
        assert!(!harness.state().can_run());

        harness.state_mut().open(write_flow(&dir, encode()));
        wait(&mut harness, |view| view.checker.findings.is_some());
        let output = dir.path().join("out");
        text(&harness, "output").focus();
        harness.step();
        text(&harness, "output").type_text(&output.display().to_string());
        wait(&mut harness, WorkflowView::can_run);
        // That is not part of the file.
        assert!(!harness.state().is_changed());

        click(&mut harness, "Run");
        wait(&mut harness, |view| !view.is_running());
        assert!(
            messages(&harness).contains("Saved 3 pages to"),
            "{}",
            messages(&harness)
        );
        assert!(output.join("002.jpg").is_file());
        let statuses = harness.state().board().unwrap().statuses();
        assert!(
            statuses["save"].text.starts_with("3 pages · "),
            "{}",
            statuses["save"].text
        );
        harness.get_by_label("Show the folder");

        // The same folder again.
        click(&mut harness, "Run");
        wait(&mut harness, |view| !view.is_running());
        assert!(
            messages(&harness).contains("Replace files that exist"),
            "{}",
            messages(&harness)
        );
        click(&mut harness, "Replace files that exist");
        assert_eq!(messages(&harness).lines().count(), 3);
        click(&mut harness, "Run");
        wait(&mut harness, |view| !view.is_running());
        assert!(
            messages(&harness).contains("Done in"),
            "{}",
            messages(&harness)
        );
    }

    #[test]
    fn recent_files_can_be_opened_again() {
        let dir = TempDir::new().unwrap();
        let first = write_flow(&dir, encode());
        let second = dir.path().join("second.json");
        fs::copy(&first, &second).unwrap();
        let mut harness = window();
        assert!(
            harness
                .get_by_label("Recent")
                .accesskit_node()
                .is_disabled()
        );
        harness.state_mut().open(first.clone());
        harness.run_steps(3);
        // The only one is the one that is open.
        assert!(
            harness
                .get_by_label("Recent")
                .accesskit_node()
                .is_disabled()
        );
        harness.state_mut().open(second);
        harness.run_steps(3);
        click(&mut harness, "Recent");
        harness.get_by_label_contains("flow.json").click();
        harness.run_steps(3);
        assert_eq!(harness.state().file.path.as_ref(), Some(&first));

        // Changes are asked about first.
        let last = node(&harness, "last");
        harness.state_mut().document.graph.remove_node(last);
        harness.run_steps(3);
        click(&mut harness, "Recent");
        harness.get_by_label_contains("second.json").click();
        harness.run_steps(3);
        click(&mut harness, "Go back");
        assert_eq!(harness.state().file.path.as_ref(), Some(&first));
    }

    #[test]
    fn paths_follow_the_file() {
        let dir = TempDir::new().unwrap();
        let more = json!({
            "last": {"type": "encode_png", "from": "load"},
            "model": {"type": "detect_color", "from": "load", "params": {"color_model": "../x.mclrpack"}},
            "whole": {"type": "save_folder", "from": "last", "params": {"path": dir.path().join("whole")}},
        });
        let mut harness = window();
        harness.state_mut().open(write_flow(&dir, more));
        harness.run_steps(3);
        let load = node(&harness, "load");
        harness.state_mut().document.graph[load]
            .params
            .insert("path".into(), "in/two".into());
        harness.run_steps(3);
        let save_to = |harness: &mut Window, path: PathBuf| {
            harness
                .state_mut()
                .with_file(move |file, now| file.write(now, path, None));
            harness.run_steps(3);
        };
        let path_of = |harness: &Window, name: &str, param: &str| {
            let node = node(harness, name);
            text_of(&harness.state().document.graph[node].params[param])
        };

        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        save_to(&mut harness, other.join("flow.json"));
        assert!(!harness.state().is_changed());
        let inside = |path: &str| dir.path().join(path).display().to_string();
        assert_eq!(path_of(&harness, "load", "path"), inside("in/two"));
        assert_eq!(path_of(&harness, "whole", "path"), inside("whole"));
        assert_eq!(path_of(&harness, "save", "path"), "$output");
        let model = path_of(&harness, "model", "color_model");
        assert_eq!(model, inside("../x.mclrpack"));
        let written = read(&other.join("flow.json")).unwrap();
        assert_eq!(
            written["nodes"]["load"]["params"]["path"],
            *inside("in/two")
        );

        // What is undone counts from there too, and is a change of the file.
        click(&mut harness, "Undo");
        assert_eq!(path_of(&harness, "load", "path"), inside("in"));
        assert!(harness.state().is_changed());

        // Within the same folder they stay as they are.
        save_to(&mut harness, other.join("again.json"));
        assert_eq!(path_of(&harness, "load", "path"), inside("in"));
        assert!(!harness.state().is_changed());
    }

    #[test]
    fn a_page_is_seen_before_and_after() {
        let dir = TempDir::new().unwrap();
        let between = json!({
            "small": {"type": "rescale", "from": "load", "params": {"kernel": "area", "mode": "width", "width": 10}},
            "last": {"type": "encode_jpeg", "from": "small"},
        });
        let mut harness = window();
        harness.state_mut().open(write_flow(&dir, between));
        harness.run_steps(3);
        let seen = |view: &WorkflowView| view.preview.sizes();
        // Where to save is not known yet, and does not matter.
        click(&mut harness, "Preview");
        wait(&mut harness, |view| seen(view).is_some());
        assert_eq!(seen(harness.state()), Some([(20, 30), (10, 15)]));
        assert!(harness.query_by_label("Nodes").is_none());
        harness.get_by_label("001.jpg");
        harness.get_by_label("of 3");

        click(&mut harness, "Next");
        harness.get_by_label("preview of page 2");
        harness.get_by_label("Loading page 2");
        wait(&mut harness, |view| view.preview.is_done("002.jpg"));

        // Only one node, and what it is set to now.
        let small = node(&harness, "small");
        harness.get_by_label("What to compare").click();
        harness.run_steps(3);
        click(&mut harness, "Resize (small)");
        assert_eq!(harness.state().selected, Some(small));
        harness.key_press(Key::Delete);
        harness.run_steps(3);
        wait(&mut harness, |view| view.preview.is_done("002.png"));
        let document = &mut harness.state_mut().document;
        document.graph[small]
            .params
            .insert("width".into(), 12.into());
        wait(&mut harness, |view| {
            seen(view) == Some([(20, 30), (12, 18)])
        });

        click(&mut harness, "100%");
        click(&mut harness, "After");
        wait(&mut harness, |view| view.preview.is_done("002.png"));

        // A mistake is told instead, and nothing was saved by any of it.
        let document = &mut harness.state_mut().document;
        document.graph[small]
            .params
            .insert("width".into(), "a".into());
        wait(&mut harness, |view| view.preview.has_failed());
        let names = fs::read_dir(dir.path()).unwrap();
        assert_eq!(names.count(), 2);
        click(&mut harness, "Preview");
        harness.get_by_label("Nodes");
    }

    #[test]
    fn each_volume_can_be_seen() {
        let dir = TempDir::new().unwrap();
        let flow = write_flow(&dir, encode());
        // `made` has pages of another run, and is saved to.
        for (folder, page, size) in [
            ("made", "a.png", (8, 8)),
            ("v2", "b.png", (20, 30)),
            ("v10", "c.png", (30, 20)),
        ] {
            let folder = dir.path().join("in").join(folder);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join(page), white_png(size).unwrap()).unwrap();
        }
        let mut harness = window();
        let view = harness.state_mut();
        view.open(flow);
        view.is_recursive = true;
        let made = dir.path().join("in/made").display().to_string();
        view.values.insert("output".to_owned(), made);
        harness.run_steps(3);
        click(&mut harness, "Preview");
        wait(&mut harness, |view| view.preview.is_done("b.jpg"));
        harness.get_by_label("Volume to show").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("made").is_none());
        click(&mut harness, "v10");
        wait(&mut harness, |view| view.preview.is_done("c.jpg"));

        // One that cannot be shown does not keep the others from it.
        fs::write(dir.path().join("in/v10/c.png"), "no image").unwrap();
        harness.state_mut().preview.forget();
        harness.run_steps(3);
        wait(&mut harness, |view| view.preview.is_done("b.jpg"));
        harness.get_by_label("Volume to show").click();
        harness.run_steps(3);
        click(&mut harness, "v10");
        wait(&mut harness, |view| view.preview.has_failed());
        harness.get_by_label("Volume to show").click();
        harness.run_steps(3);
        click(&mut harness, "v2");
        wait(&mut harness, |view| view.preview.is_done("b.jpg"));

        // Without it there is nothing to pick from.
        harness.state_mut().is_recursive = false;
        wait(&mut harness, |view| view.preview.is_done("001.jpg"));
        assert!(harness.query_by_label("Volume to show").is_none());
    }

    #[test]
    fn the_line_and_the_page_move_on_their_own() {
        let dir = TempDir::new().unwrap();
        let flow = write_flow(&dir, encode());
        let page = dir.path().join("in").join("001.png");
        fs::write(page, white_png((1600, 2400)).unwrap()).unwrap();
        let mut harness = window();
        harness.state_mut().open(flow);
        harness.run_steps(3);
        click(&mut harness, "Preview");
        wait(&mut harness, |view| view.preview.is_done("001.jpg"));
        let view = |harness: &Window| harness.state().preview.view();
        let page = harness.get_by_label("preview of page 1").rect();
        let drag = |harness: &mut Window, from: Pos2, by: Vec2| {
            harness.drag_at(from);
            harness.run_steps(2);
            for part in [0.02, 0.5, 1.0] {
                harness.hover_at(from + by * part);
                harness.run_steps(2);
            }
            harness.drop_at(from + by);
            harness.run_steps(2);
        };

        // All of it is there, so the line comes from anywhere.
        drag(
            &mut harness,
            page.center() + vec2(60.0, 0.0),
            vec2(20.0, 0.0),
        );
        let (fit, middle, line) = view(&harness);
        assert!(line > 0.6 && middle == Pos2::new(0.5, 0.5), "{line}");

        click(&mut harness, "100%");
        click(&mut harness, "Both");
        assert_eq!(view(&harness), (1.0, middle, line));
        let at = page.left() + line * page.width();
        // Taken next to it, it does not jump, and the page stays.
        drag(&mut harness, Pos2::new(at + 6.0, 500.0), vec2(-100.0, 40.0));
        let (_, same, moved) = view(&harness);
        assert_eq!(same, middle);
        let by = (line - moved) * page.width();
        assert!((by - 100.0).abs() < 1.0, "{by}");
        // The page moves without the line, and stays in the hand.
        drag(
            &mut harness,
            Pos2::new(page.left() + 80.0, 500.0),
            vec2(50.0, -40.0),
        );
        let (_, panned, still) = view(&harness);
        assert_eq!(still, moved);
        let by = (middle - panned) * vec2(1600.0, 2400.0);
        assert!((by - vec2(50.0, -40.0)).length() < 1.0, "{by}");

        // A wheel zooms to what is under the pointer.
        let at = page.center() + vec2(150.0, 90.0);
        let under = |harness: &Window| {
            let (zoom, middle, _) = view(harness);
            middle + (at - page.center()) / (vec2(1600.0, 2400.0) * zoom)
        };
        harness.hover_at(at);
        harness.run_steps(2);
        let before = under(&harness);
        let mut wheel = |lines: f32| {
            harness.event(Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: vec2(0.0, lines),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Wheel,
                modifiers: Modifiers::NONE,
            });
            harness.run_steps(30);
            (view(&harness), under(&harness))
        };
        let ((zoom, ..), after) = wheel(4.0);
        assert!(zoom > 1.2, "{zoom}");
        assert!((after - before).length() < 0.002, "{before} {after}");
        // Out again, it ends with all of it.
        let ((zoom, middle, _), _) = wheel(-100.0);
        assert_eq!((zoom, middle), (fit, Pos2::new(0.5, 0.5)));
    }

    #[test]
    fn a_number_can_be_left_to_the_node() {
        let dir = TempDir::new().unwrap();
        let mut harness = window();
        let nodes = json!({
            "level": {"type": "level", "from": "load", "params": {"black": 20, "gamma": 1.5}},
            "last": {"type": "posterize", "from": "level"},
        });
        harness.state_mut().open(write_flow(&dir, nodes));
        let params = |harness: &Window, name: &str| {
            harness.state().document.to_json()["nodes"][name]["params"].clone()
        };

        // It is what `gamma` is without a value, and `bits` is not.
        harness.state_mut().selected = Some(node(&harness, "level"));
        harness.run_steps(2);
        click(&mut harness, "auto");
        assert_eq!(params(&harness, "level"), json!({"black": 20}));
        click(&mut harness, "auto");
        assert_eq!(params(&harness, "level"), json!({"black": 20}));

        harness.state_mut().selected = Some(node(&harness, "last"));
        harness.run_steps(2);
        click(&mut harness, "auto");
        assert_eq!(params(&harness, "last"), json!({"bits": "auto"}));
    }

    #[test]
    fn a_node_is_changed_and_that_is_taken_back() {
        let dir = TempDir::new().unwrap();
        let mut harness = window();
        let path = write_flow(&dir, encode());
        harness.state_mut().open(path.clone());
        wait(&mut harness, |view| view.checker.findings.is_some());
        let last = node(&harness, "last");
        harness.state_mut().selected = Some(last);
        harness.run_steps(2);

        let quality = text(&harness, "Quality");
        assert_eq!(quality.accesskit_node().value().as_deref(), Some("90"));
        quality.focus();
        harness.step();
        text(&harness, "Quality").type_text("0");
        wait(&mut harness, |view| {
            view.checker.findings.as_ref().unwrap().mistakes.len() == 2
        });
        let range = "takes a whole number from";
        assert!(
            mistakes(&harness)[1].contains(range),
            "{:?}",
            mistakes(&harness)
        );

        // A new name does not lose the link, and one that is taken is not used.
        text(&harness, "Name").focus();
        harness.step();
        text(&harness, "Name").type_text("_one");
        harness.run_steps(2);
        let file = harness.state().document.to_json();
        assert_eq!(file["nodes"]["save"]["from"], "last_one");
        assert_eq!(file["nodes"]["last_one"]["params"]["quality"], 900);

        assert!(harness.state().is_changed());
        // Each field is one step.
        click(&mut harness, "Undo");
        click(&mut harness, "Undo");
        assert!(!harness.state().is_changed());
        assert!(!harness.state().history.can_undo());
        click(&mut harness, "Redo");
        click(&mut harness, "Redo");
        assert_eq!(harness.state().document.to_json(), file);

        // Nothing is lost without a question, and the text can be read again.
        click(&mut harness, "New");
        harness.get_by_label("Save the changes to the workflow?");
        click(&mut harness, "Go back");
        harness.get_by_role_and_label(Role::Button, "Save").click();
        harness.run_steps(3);
        assert!(!harness.state().is_changed());
        assert_eq!(read(&path).unwrap(), file);
        fs::write(&path, "{}").unwrap();
        harness.get_by_role_and_label(Role::Button, "Save").click();
        harness.run_steps(3);
        harness.get_by_label("Replace the file?");
        assert_eq!(fs::read(&path).unwrap(), b"{}");
        click(&mut harness, "Replace");
        assert_eq!(read(&path).unwrap(), file);
        click(&mut harness, "New");
        assert_eq!(harness.state().document.graph.nodes().count(), 0);
    }

    /// One key after the other into the field that has the focus, with the mistakes after each.
    fn type_keys(harness: &mut Window, keys: &str) {
        for key in keys.chars() {
            harness.input_mut().events.push(Event::Text(key.into()));
            harness.run_steps(3);
            wait(harness, |view| view.checker.checking.is_none());
        }
    }

    #[test]
    fn a_field_can_be_typed_into_while_it_is_wrong() {
        let dir = TempDir::new().unwrap();
        let mut harness = window();
        let nodes = json!({
            "level": {"type": "level", "from": "load"},
            "last": {"type": "encode_jpeg", "from": "level", "params": {"quality": 9}},
        });
        harness.state_mut().open(write_flow(&dir, nodes));
        harness.run_steps(3);
        let params = |harness: &Window, name: &str| {
            harness.state().document.to_json()["nodes"][name]["params"].clone()
        };

        // It is right, then wrong, and right again.
        harness.state_mut().selected = Some(node(&harness, "last"));
        harness.run_steps(2);
        text(&harness, "Quality").focus();
        harness.step();
        type_keys(&mut harness, "000");
        assert_eq!(params(&harness, "last"), json!({"quality": 9000}));
        assert!(text(&harness, "Quality").is_focused());
        for _ in 0..2 {
            harness.key_press(eframe::egui::Key::Backspace);
            harness.run_steps(3);
            wait(&mut harness, |view| view.checker.checking.is_none());
        }
        assert_eq!(params(&harness, "last"), json!({"quality": 90}));

        harness.state_mut().selected = Some(node(&harness, "level"));
        harness.run_steps(2);
        text(&harness, "Gamma").focus();
        harness.step();
        type_keys(&mut harness, "1.005");
        assert_eq!(params(&harness, "level")["gamma"].to_string(), "1.005");

        // A link is a text like any other.
        let load = node(&harness, "load");
        harness.state_mut().document.graph[load].params.clear();
        harness.state_mut().selected = Some(load);
        harness.run_steps(2);
        text(&harness, "Path").focus();
        harness.step();
        type_keys(&mut harness, "$output");
        assert_eq!(params(&harness, "load"), json!({"path": "$output"}));
        assert!(text(&harness, "Path").is_focused());
    }

    #[test]
    fn names_stay_apart() {
        let dir = TempDir::new().unwrap();
        let mut harness = window();
        harness.state_mut().open(write_flow(&dir, encode()));
        harness.run_steps(3);
        harness.state_mut().selected = Some(node(&harness, "last"));
        harness.run_steps(2);
        let document = harness.state().document.to_json();
        for (typed, mistake) in [
            ("load", "another node has this name"),
            ("a.b", "a name cannot be empty or have a `.`"),
        ] {
            let last = Id::unique(("node name", node(&harness, "last")));
            harness.state_mut().draft = Some((last, typed.to_owned()));
            harness.run_steps(2);
            harness.get_by_label(mistake);
            assert_eq!(harness.state().document.to_json(), document);
        }

        // Two of a kind get other names, and an input takes its parameters with it.
        let graph = &mut harness.state_mut().document.graph;
        for _ in 0..2 {
            add(graph, &nmanga_orchestra::NODES[0], Pos2::ZERO);
        }
        let view = harness.state_mut();
        view.document.rename_input(0, "target");
        let file = view.document.to_json();
        assert!(file["nodes"].get("load_folder_2").is_some());
        assert_eq!(file["nodes"]["save"]["params"]["path"], "$target");
    }

    #[test]
    fn a_run_waits_for_an_answer() {
        let dir = TempDir::new().unwrap();
        let mut harness = window();
        let nodes = json!({"last": {"type": "confirm", "from": "load"}});
        harness.state_mut().open(write_flow(&dir, nodes));
        let output = dir.path().join("out");
        let values = &mut harness.state_mut().values;
        values.insert("output".into(), output.display().to_string());
        wait(&mut harness, WorkflowView::can_run);
        for (button, is_saved) in [("Stop", false), ("Go on", true)] {
            click(&mut harness, "Run");
            wait(&mut harness, |view| view.queue.question.is_some());
            // The one of the question comes last.
            harness.get_all_by_label(button).last().unwrap().click();
            wait(&mut harness, |view| !view.is_running());
            assert_eq!(
                output.join("001.png").is_file(),
                is_saved,
                "{}",
                messages(&harness)
            );
        }

        // Stopping is an answer too.
        harness.state_mut().force = true;
        harness.run_steps(2);
        click(&mut harness, "Run");
        wait(&mut harness, |view| view.queue.question.is_some());
        harness.state_mut().stop();
        wait(&mut harness, |view| !view.is_running());
        assert!(
            messages(&harness).contains("nothing was saved"),
            "{}",
            messages(&harness)
        );
    }

    #[test]
    fn the_queue_goes_on_while_something_else_is_open() {
        let dir = TempDir::new().unwrap();
        let mut harness = window();
        let nodes = json!({"last": {"type": "confirm", "from": "load"}});
        let flow = write_flow(&dir, nodes);
        harness.state_mut().open(flow.clone());
        let outputs = ["one", "two"].map(|name| dir.path().join(name));
        let set_output = |harness: &mut Window, output: &Path| {
            let values = &mut harness.state_mut().values;
            values.insert("output".into(), output.display().to_string());
            wait(harness, WorkflowView::is_fine);
        };
        set_output(&mut harness, &outputs[0]);
        wait(&mut harness, WorkflowView::can_run);
        click(&mut harness, "Run");
        wait(&mut harness, |view| view.queue.question.is_some());
        set_output(&mut harness, &outputs[1]);
        for text in ["Added to the queue", "The queue has this already"] {
            harness.state_mut().add_to_queue();
            harness.run_steps(3);
            assert!(messages(&harness).contains(text), "{}", messages(&harness));
        }
        assert_eq!(harness.state().queue.len(), 2);
        // Only what waits is kept, as the other one was not added.
        let kept = harness.state().state().queue;
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].order.values[0].1, outputs[1].display().to_string());

        // Another file has none of its numbers, and the first one gets them back.
        assert!(harness.state().board().is_some());
        let other = dir.path().join("other.json");
        fs::copy(&flow, &other).unwrap();
        harness.state_mut().open(other);
        harness.run_steps(3);
        assert!(harness.state().board().is_none());
        harness.state_mut().open(flow);
        harness.run_steps(3);
        assert!(harness.state().board().is_some());

        for output in &outputs {
            wait(&mut harness, |view| view.queue.question.is_some());
            click(&mut harness, "Go on");
            wait(&mut harness, |_| output.join("001.png").is_file());
        }
        wait(&mut harness, |view| !view.is_running());
        let stages = harness.state().queue.entries.iter();
        let stages: Vec<Stage> = stages.map(|entry| entry.stage).collect();
        assert_eq!(stages, [Stage::Done, Stage::Done]);
        assert!(harness.state().state().queue.is_empty());
    }

    #[test]
    fn a_file_that_would_lose_something_is_not_opened() {
        let dir = TempDir::new().unwrap();
        let mut harness = window();
        let path = dir.path().join("other.json");
        fs::write(&path, r#"{"version": 1, "nodes": {}, "note": "mine"}"#).unwrap();
        harness.state_mut().open(path);
        harness.run_steps(2);
        assert!(messages(&harness).contains("so it was not opened"));
        assert_eq!(harness.state().document.name, "clean a folder");
    }
    #[test]
    fn the_mouse_selects_and_connects() {
        let mut harness = window();
        click(&mut harness, "New");
        // The one in the list comes first.
        for name in ["Load folder", "Encode PNG"] {
            harness
                .get_all_by_label_contains(name)
                .next()
                .unwrap()
                .click();
            harness.run_steps(3);
        }
        let ids = [node(&harness, "load_folder"), node(&harness, "encode_png")];
        assert_eq!(harness.state().selected, Some(ids[1]));
        let graph = &mut harness.state_mut().document.graph;
        for (id, x) in ids.into_iter().zip([0.0, 300.0]) {
            graph.get_node_info_mut(id).unwrap().pos = Pos2::new(x, 0.0);
        }
        click(&mut harness, "Show all");
        harness.run_steps(5);

        // Rectangles of what is in the graph are those of the graph.
        let context = &harness.ctx;
        let mut layers = context.memory(|memory| memory.layer_ids().collect::<Vec<_>>());
        layers.retain(|&layer| context.layer_transform_to_global(layer).is_some());
        let shown = context.layer_transform_to_global(layers[0]).unwrap();

        let header = harness.get_by_role_and_label(Role::Label, "Load folder");
        let header = shown * header.rect().center();

        // From the pin of the one to that of the other.
        let from = harness.get_all_by_label("files").next().unwrap().rect();
        let to = harness.get_by_label("images").rect();
        let from = shown * (from.right_center() + vec2(14.0, 0.0));
        let to = shown * (to.left_center() - vec2(14.0, 0.0));
        harness.drag_at(from);
        harness.run_steps(2);
        harness.hover_at(from.lerp(to, 0.5));
        harness.run_steps(2);
        harness.hover_at(to);
        harness.run_steps(2);
        harness.drop_at(to);
        harness.run_steps(3);
        let file = harness.state().document.to_json();
        assert_eq!(file["nodes"]["encode_png"]["from"], "load_folder");

        // A click on a node, one next to it, and the key that removes it.
        for (at, selected) in [
            (header, Some(ids[0])),
            (header - vec2(0.0, 100.0), None),
            (header, Some(ids[0])),
        ] {
            harness.hover_at(at);
            harness.run_steps(2);
            harness.drag_at(at);
            harness.step();
            harness.drop_at(at);
            harness.run_steps(3);
            assert_eq!(harness.state().selected, selected);
        }
        harness.key_press(Key::Delete);
        harness.run_steps(3);
        assert_eq!(harness.state().document.graph.nodes().count(), 1);
        harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        harness.run_steps(3);
        assert_eq!(harness.state().document.to_json(), file);
    }

    fn press(harness: &mut Window, from: Pos2, to: Pos2) {
        harness.hover_at(from);
        harness.run_steps(2);
        harness.drag_at(from);
        harness.run_steps(2);
        for part in [0.3, 0.6, 1.0] {
            harness.hover_at(from.lerp(to, part));
            harness.run_steps(2);
        }
        harness.drop_at(to);
        harness.run_steps(5);
    }

    #[test]
    fn links_are_easy_to_make_and_to_remove() {
        let mut harness = window();
        let file = json!({
            "version": 1,
            "nodes": {
                "load": {"type": "load_folder"},
                "one": {"type": "encode_png"},
                "two": {"type": "encode_jpeg"},
            },
            "layout": {"load": [0, 0], "one": [320, 0], "two": [320, 200]},
        });
        let document = Document::from_json(&file).unwrap();
        harness.state_mut().show_document(document, None);
        harness.run_steps(10);
        let to_window = {
            let context = &harness.ctx;
            let layers = context.memory(|memory| memory.layer_ids().collect::<Vec<_>>());
            let mut shown = layers.into_iter();
            shown
                .find_map(|layer| context.layer_transform_to_global(layer))
                .unwrap()
        };
        let title = |harness: &Window, name: &str| {
            to_window
                * harness
                    .get_by_role_and_label(Role::Label, name)
                    .rect()
                    .center()
        };
        let [load, one, two] =
            ["Load folder", "Encode PNG", "Encode JPEG"].map(|name| title(&harness, name));
        let from = |harness: &Window, name: &str| {
            let file = harness.state().document.to_json();
            file["nodes"][name].get("from").cloned()
        };
        let labels = |text| {
            harness
                .get_all_by_label(text)
                .map(|label| to_window * label.rect())
        };
        let by = |place: Pos2| {
            move |a: &Rect, b: &Rect| {
                (a.center().distance(place)).total_cmp(&b.center().distance(place))
            }
        };
        // Next to the dots, not on them.
        let output = labels("files").min_by(by(load)).unwrap().right_center() + vec2(24.0, 5.0);
        let input = labels("images").min_by(by(one)).unwrap().left_center() - vec2(24.0, 5.0);
        let empty = Pos2::new(load.x, two.y + 60.0);

        // Anywhere on a node, but not on the one that it comes from.
        press(&mut harness, output, load);
        press(&mut harness, output, one);
        assert_eq!(from(&harness, "one"), Some(json!("load")));
        assert_eq!(from(&harness, "load"), None);

        // Taken off, it goes to another node, or away.
        press(&mut harness, input, two);
        assert_eq!(from(&harness, "one"), None);
        assert_eq!(from(&harness, "two"), Some(json!("load")));
        // From the input to the node before it.
        press(&mut harness, input, load);
        assert_eq!(from(&harness, "one"), Some(json!("load")));
        press(&mut harness, input, empty);
        assert_eq!(from(&harness, "one"), None);
        assert_eq!(harness.state().document.graph.nodes().count(), 3);
        assert!(harness.query_by_label("Encode WebP").is_none(), "a menu");

        // Near the line, which is straight between two dots of the same height.
        let near = {
            let link = harness
                .state()
                .view
                .wires
                .middle(&harness.state().document.graph);
            link + vec2(0.0, 5.0)
        };
        let click = |harness: &mut Window, at: Pos2, button| {
            harness.hover_at(at);
            harness.run_steps(2);
            for pressed in [true, false] {
                harness.event(Event::PointerButton {
                    pos: at,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
                harness.run_steps(2);
            }
        };
        assert!(harness.query_by_label("Remove link").is_none());
        harness.hover_at(near);
        harness.run_steps(3);
        harness.get_by_label("Remove link").click();
        harness.run_steps(3);
        assert_eq!(from(&harness, "two"), None);

        press(&mut harness, output, two);
        click(&mut harness, two, PointerButton::Primary);
        click(&mut harness, near, PointerButton::Primary);
        assert_eq!(harness.state().selected, None);
        harness.hover_at(empty);
        harness.run_steps(3);
        harness.get_by_label("Remove link");
        harness.key_press(Key::Delete);
        harness.run_steps(3);
        assert_eq!(from(&harness, "two"), None);
        assert_eq!(harness.state().document.graph.nodes().count(), 3);

        // Its node is gone before it is dropped.
        press(&mut harness, output, one);
        harness.hover_at(input);
        harness.run_steps(2);
        harness.drag_at(input);
        harness.run_steps(2);
        let gone = node(&harness, "one");
        harness.state_mut().document.graph.remove_node(gone);
        harness.run_steps(2);
        harness.drop_at(input);
        harness.run_steps(2);

        press(&mut harness, output, two);
        click(&mut harness, near, PointerButton::Secondary);
        assert_eq!(from(&harness, "two"), None);
        harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        harness.run_steps(3);
        assert_eq!(from(&harness, "two"), Some(json!("load")));
    }

    #[test]
    fn nothing_is_removed_while_the_mouse_is_down() {
        let mut harness = window();
        let load = node(&harness, "load");
        harness.state_mut().selected = Some(load);
        harness.run_steps(10);
        let count = harness.state().document.graph.nodes().count();
        let dots = harness.state().view.wires.outputs();
        let (_, from) = dots.into_iter().find(|(id, _)| *id == load).unwrap();
        harness.hover_at(from);
        harness.run_steps(2);
        harness.drag_at(from);
        harness.run_steps(2);
        harness.hover_at(from + vec2(30.0, 90.0));
        harness.run_steps(2);
        harness.key_press(Key::Delete);
        harness.run_steps(3);
        assert_eq!(harness.state().document.graph.nodes().count(), count);
        harness.drop_at(from);
        harness.run_steps(3);
        harness.key_press(Key::Delete);
        harness.run_steps(3);
        assert_eq!(harness.state().document.graph.nodes().count(), count - 1);
    }

    #[test]
    fn messages_are_copied_and_not_selected() {
        let mut harness = window();
        harness.state_mut().say(Level::Error, "a message to copy");
        harness.run_steps(5);
        let message = harness.get_by_label("a message to copy");
        let at = message.rect().center();
        press(&mut harness, at, at + vec2(40.0, -90.0));
        let selection = harness.ctx.plugin::<LabelSelectionState>();
        assert!(!selection.lock().has_selection());
        harness.get_by_label("a message to copy").click_secondary();
        harness.run_steps(3);
        harness.get_by_label("Copy").click();
        harness.step();
        let commands = &harness.output().platform_output.commands;
        let copied = OutputCommand::CopyText("a message to copy".to_owned());
        assert!(commands.contains(&copied), "{commands:?}");
    }

    #[test]
    fn a_node_is_dragged_from_the_list() {
        let mut harness = window();
        harness.run_steps(20);
        harness.state_mut().view.zoom_to(1.7);
        harness.run_steps(20);
        let count = |harness: &Window| harness.state().document.graph.nodes().count();
        let (before, file) = (count(&harness), harness.state().document.to_json());
        let row = harness.get_by_role_and_label(Role::Button, "Encode PNG +");
        let from = row.rect().center();
        let drag = |harness: &mut Window, to: Pos2| {
            harness.drag_at(from);
            harness.step();
            for part in [0.3, 0.6, 1.0] {
                harness.hover_at(from.lerp(to, part));
                harness.step();
            }
            harness.drop_at(to);
            harness.run_steps(5);
        };
        // Back in the list it is not added.
        drag(&mut harness, from + vec2(0.0, 60.0));
        assert_eq!(count(&harness), before);

        let to = Pos2::new(700.0, 500.0);
        drag(&mut harness, to);
        assert_eq!(count(&harness), before + 1);
        let added = harness.state().selected.unwrap();
        let context = &harness.ctx;
        let layers = context.memory(|memory| memory.layer_ids().collect::<Vec<_>>());
        let mut shown = layers
            .into_iter()
            .filter_map(|layer| context.layer_transform_to_global(layer));
        let shown = shown.next().unwrap();
        let titles = harness.get_all_by_role_and_label(Role::Label, "Encode PNG");
        let titles: Vec<Rect> = titles.map(|title| shown * title.rect()).collect();
        assert!(
            titles.iter().any(|title| title.expand(12.0).contains(to)),
            "{titles:?}"
        );
        assert_eq!(
            harness
                .state()
                .document
                .graph
                .get_node(added)
                .unwrap()
                .kind
                .name,
            "encode_png"
        );
        // One step takes it back.
        harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        harness.run_steps(3);
        assert_eq!(harness.state().document.to_json(), file);
    }

    /// The size at which the graph is drawn, how much egui stretches that, and where the first node is.
    fn drawn(harness: &Window) -> (f32, f32, Pos2) {
        let context = &harness.ctx;
        let layers = context.memory(|memory| memory.layer_ids().collect::<Vec<_>>());
        let mut shown = layers
            .into_iter()
            .filter_map(|layer| context.layer_transform_to_global(layer));
        let shown = shown.next().unwrap();
        let title = harness
            .get_by_role_and_label(Role::Label, "Load folder")
            .rect();
        (title.height(), shown.scaling, shown * title.min)
    }

    #[test]
    fn text_is_sharp_after_a_zoom() {
        let mut harness = window();
        harness.run_steps(20);
        let file = harness.state().document.to_json();
        let (height, stretched, _) = drawn(&harness);
        assert!((stretched - 1.0).abs() < 1e-3, "{stretched}");

        for zoom in [2.0, 0.4] {
            let at = Pos2::new(560.0, 400.0);
            harness.hover_at(at);
            harness.event(eframe::egui::Event::Zoom(zoom));
            harness.step();
            let before = drawn(&harness);
            assert!(
                (before.1 - 1.0).abs() > 0.1,
                "it was not zoomed: {}",
                before.1
            );
            harness.run_steps(20);
            let after = drawn(&harness);
            assert!((after.1 - 1.0).abs() < 1e-3, "{}", after.1);
            assert_ne!(after.0, height);
            // Nothing jumps when it gets sharp.
            assert!(
                (after.2 - before.2).length() < 3.0,
                "{:?} {:?}",
                before.2,
                after.2
            );
        }
        // Nor does the zoom move the nodes in the file.
        assert_eq!(harness.state().document.to_json(), file);
        assert!(!harness.state().history.can_undo());
    }

    /// What egui writes next to parts that are not on its grid, in a debug build.
    fn unaligned(harness: &Window) -> Vec<Pos2> {
        fn look(shape: &Shape, found: &mut Vec<Pos2>) {
            match shape {
                Shape::Text(text) if text.galley.text() == "Unaligned" => found.push(text.pos),
                Shape::Vec(shapes) => shapes.iter().for_each(|shape| look(shape, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for shape in &harness.output().shapes {
            look(&shape.shape, &mut found);
        }
        found
    }

    #[test]
    fn the_grid_is_behind_the_hint() {
        let mut harness = window();
        harness.state_mut().document.graph = Default::default();
        harness.run_steps(5);
        let shapes = &harness.output().shapes;
        let hint = shapes.iter().position(
            |shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == NO_NODES),
        );
        let is_line = |shape: &Shape| matches!(shape, Shape::LineSegment { .. });
        let grid = shapes.iter().rposition(|shape| match &shape.shape {
            Shape::Vec(shapes) => shapes.iter().any(is_line),
            shape => is_line(shape),
        });
        assert!(grid.unwrap() < hint.unwrap(), "{grid:?} {hint:?}");
    }

    #[test]
    fn nodes_stay_on_the_grid_at_every_zoom() {
        let mut harness = window();
        harness.run_steps(20);
        for node in harness.state_mut().document.graph.nodes_mut() {
            for name in ["a", "b", "c", "d", "e"] {
                node.params.insert(name.into(), 1.into());
            }
        }
        let mut wrong = Vec::new();
        for step in 0..200 {
            let zoom = 0.2 + step as f32 * 0.0139;
            harness.state_mut().view.zoom_to(zoom);
            harness.run_steps(3);
            let (_, stretched, _) = drawn(&harness);
            assert!((stretched - 1.0).abs() < 1e-3, "{stretched}");
            let found = unaligned(&harness);
            if !found.is_empty() {
                wrong.push((zoom, found));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}
