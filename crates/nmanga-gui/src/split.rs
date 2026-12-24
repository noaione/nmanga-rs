//! The view that splits a volume into chapters, by the pages that are picked in it.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;

use eframe::egui::emath::GuiRounding;
use eframe::egui::{
    self, Align, Align2, Button, Context, CornerRadius, FontId, Frame, Grid, Id, Image, Key, Label,
    Layout, Margin, Modal, Modifiers, Panel, Popup, ProgressBar, Rect, Response, RichText, Role,
    ScrollArea, Sense, Spinner, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, vec2,
};
use nmanga_core::archive::{ARCHIVE_EXTENSIONS, is_archive};
use nmanga_core::cancel::CancelToken;
use nmanga_core::chapters::{
    ChapterError, ChapterObserver, PageRules, SourcePage, SplitOptions, SplitReport,
    collect_source_pages, split_chapters,
};
use nmanga_core::number::Volume;
use rfd::FileDialog;

use crate::history::{History, Version, typed_into};
use crate::look::{self, chapter_color, palette};
use crate::parts::{Level, field, file_name, name_field, say_in, show_folder};
use crate::plan::{Column, Plan, Row, Selection, count, custom_pages, page_label};
use crate::thumbnails::{Thumbnail, Thumbnails};

/// Pages in the grid are at least this wide, and wider to fill the line.
const NARROWEST: f32 = 140.0;
/// Of a page. About that of most manga.
const HEIGHT_TO_WIDTH: f32 = 1.44;
/// The strip under a page, with its number.
const STRIP: f32 = 20.0;
/// Between a page and its strip.
const NEAR: f32 = 5.0;

/// The columns of the chapters. The title gets what they leave.
const MARK: Vec2 = vec2(5.0, 20.0);
const SHORT: f32 = 56.0;
const PAGES: f32 = 128.0;
const MENU: f32 = 34.0;

/// How many page numbers the line at the bottom has.
const FEW: usize = 6;

struct Loaded {
    pages: Vec<SourcePage>,
    /// How the numbers of these pages were read. The split has to do the same.
    rules: PageRules,
    thumbnails: Thumbnails,
}

enum Told {
    Created(PathBuf),
    Done(Result<SplitReport, ChapterError>),
}

/// What runs in the background, one at a time.
enum Job {
    Reading(Receiver<Result<Loaded, String>>),
    Splitting {
        told: Receiver<Told>,
        cancel: CancelToken,
        created: usize,
        total: usize,
    },
}

#[derive(Default)]
pub struct SplitView {
    source: Option<PathBuf>,
    output: String,
    /// Without a change by hand, the output follows the source.
    output_is_own: bool,
    volume: String,
    overwrite: bool,
    pattern: String,
    custom: String,
    /// Shows the fields for `pattern` and `custom`.
    has_rules: bool,
    loaded: Option<Loaded>,
    plan: Plan,
    history: History<Vec<Row>>,
    selection: Selection,
    /// The page that is shown instead of the grid.
    large: Option<usize>,
    /// The page that the grid scrolls to.
    reveal: Option<usize>,
    /// The pointer is held down since it was on a page.
    is_picking: bool,
    /// For the chapters of the same length.
    even: Option<usize>,
    job: Option<Job>,
    messages: Vec<(Level, String)>,
    /// Asks whether to split although something does not fit.
    is_asking: bool,
    /// The folder that has chapters since the last split.
    finished: Option<PathBuf>,
}

/// Tells the window about each chapter.
struct Teller {
    sender: Sender<Told>,
    context: Context,
}

impl Teller {
    fn tell(&self, what: Told) {
        // Without a window there is nobody to tell.
        let _ = self.sender.send(what);
        self.context.request_repaint();
    }
}

impl ChapterObserver for Teller {
    fn chapter_finished(&mut self, _: &str, path: &Path) {
        self.tell(Told::Created(path.to_path_buf()));
    }
}

impl SplitView {
    fn say(&mut self, level: Level, text: impl Into<String>) {
        self.messages.push((level, text.into()));
    }

    /// For any change by hand, as an error is about how it was before.
    fn forget_errors(&mut self) {
        self.messages.retain(|(level, _)| *level != Level::Error);
    }

    fn rules(&self) -> Result<PageRules, String> {
        let pattern = Some(self.pattern.trim()).filter(|pattern| !pattern.is_empty());
        PageRules::new(custom_pages(&self.custom)?, pattern).map_err(|error| error.to_string())
    }

    /// Reads a folder or an archive. The chapters stay if it is the one that is open.
    pub fn open(&mut self, path: PathBuf, context: &Context) {
        if self.job.is_some() {
            return;
        }
        self.messages.clear();
        if !path.is_dir() && !is_archive(&path) {
            let text = format!("{} is not a folder or an archive", path.display());
            return self.say(Level::Error, text);
        }
        if self.source.as_ref() != Some(&path) {
            self.plan.rows.clear();
            self.history = History::default();
        }
        if !self.output_is_own {
            let folder = path.parent().unwrap_or(&path);
            self.output = folder.display().to_string();
        }
        self.loaded = None;
        self.finished = None;
        self.selection = Selection::default();
        (self.large, self.reveal) = (None, None);
        self.source = Some(path.clone());
        self.plan.update(&[]);
        let rules = match self.rules() {
            Ok(rules) => rules,
            Err(error) => return self.say(Level::Error, error),
        };

        let (sender, receiver) = channel();
        let context = context.clone();
        thread::spawn(move || {
            let read = || {
                let pages = collect_source_pages(&path, &rules).map_err(|e| e.to_string())?;
                let thumbnails = Thumbnails::start(&path, &context).map_err(|e| e.to_string())?;
                Ok(Loaded {
                    pages,
                    rules,
                    thumbnails,
                })
            };
            let _ = sender.send(read());
            context.request_repaint();
        });
        self.job = Some(Job::Reading(receiver));
    }

    fn output_folder(&self) -> Option<PathBuf> {
        let output = self.output.trim();
        (!output.is_empty()).then(|| output.into())
    }

    fn default_volume(&self) -> Result<Option<Volume>, String> {
        match self.volume.trim() {
            "" => Ok(None),
            volume => volume.parse().map(Some).map_err(|error| format!("{error}")),
        }
    }

    fn can_split(&self) -> bool {
        self.job.is_none()
            && self.loaded.is_some()
            && self.plan.is_ready()
            && self.output_folder().is_some()
            && self.default_volume().is_ok()
    }

    fn split(&mut self, context: &Context) {
        let (Some(source), Some(loaded), Some(output), Ok(volume)) = (
            self.source.clone(),
            &self.loaded,
            self.output_folder(),
            self.default_volume(),
        ) else {
            return;
        };
        let (rules, chapters) = (loaded.rules.clone(), self.plan.chapters.clone());
        let total = chapters.len();
        let cancel = CancelToken::default();
        let options = SplitOptions {
            overwrite: self.overwrite,
            cancel: cancel.clone(),
        };
        let (sender, told) = channel();
        let mut teller = Teller {
            sender,
            context: context.clone(),
        };
        self.finished = None;
        self.messages.clear();
        self.say(
            Level::Info,
            format!(
                "Splitting {} into {}",
                file_name(&source),
                count(total, "chapter")
            ),
        );
        thread::spawn(move || {
            let done = split_chapters(
                &source,
                &output,
                &chapters,
                volume,
                &rules,
                &options,
                &mut teller,
            );
            teller.tell(Told::Done(done));
        });
        self.job = Some(Job::Splitting {
            told,
            cancel,
            created: 0,
            total,
        });
    }

    /// Takes over what the job has done since the last frame.
    fn follow_job(&mut self) {
        let gone = "it stopped by itself, which is a bug in nmanga";
        while let Some(job) = &mut self.job {
            match job {
                Job::Reading(read) => match read.try_recv() {
                    Err(TryRecvError::Empty) => return,
                    read => {
                        self.job = None;
                        self.take_pages(read.unwrap_or_else(|_| Err(gone.to_owned())));
                    }
                },
                Job::Splitting { told, created, .. } => match told.try_recv() {
                    Err(TryRecvError::Empty) => return,
                    Ok(Told::Created(path)) => {
                        *created += 1;
                        self.finished = path.parent().map(Path::to_path_buf);
                        self.say(Level::Info, format!("Created {}", file_name(&path)));
                    }
                    Ok(Told::Done(done)) => {
                        self.job = None;
                        self.tell_split(done);
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.job = None;
                        self.say(Level::Error, gone);
                    }
                },
            }
        }
    }

    /// Asks a split to stop. A chapter that is being written is taken back.
    pub fn stop(&self) {
        if let Some(Job::Splitting { cancel, .. }) = &self.job {
            cancel.cancel();
        }
    }

    pub fn is_splitting(&self) -> bool {
        matches!(self.job, Some(Job::Splitting { .. }))
    }

    fn take_pages(&mut self, read: Result<Loaded, String>) {
        match read {
            Ok(loaded) => {
                let text = format!("Read {}", count(loaded.pages.len(), "page"));
                let level = match loaded.pages.is_empty() {
                    true => Level::Warning,
                    false => Level::Info,
                };
                self.say(level, text);
                self.plan.update(&loaded.pages);
                self.loaded = Some(loaded);
            }
            Err(error) => self.say(Level::Error, error),
        }
    }

    fn tell_split(&mut self, done: Result<SplitReport, ChapterError>) {
        let report = match done {
            Ok(report) => report,
            Err(error) => return self.say(Level::Error, error.to_string()),
        };
        self.say(
            Level::Info,
            format!(
                "Done: {} with {} of {}",
                count(report.created.len(), "chapter"),
                report.pages_assigned,
                count(report.pages_total, "page")
            ),
        );
        if !report.skipped.is_empty() {
            self.say(
                Level::Warning,
                format!("Skipped as they exist: {}", report.skipped.join(", ")),
            );
        }
        if !report.numbered.is_empty() {
            self.say(
                Level::Warning,
                format!(
                    "The names of the pages would sort in another order without their folders, so \
                     every page has a number in front in {}",
                    report.numbered.join(", ")
                ),
            );
        }
    }

    /// Has to be called for every frame, also if the view is not shown.
    pub fn update(&mut self, context: &Context) {
        self.follow_job();
        if let Some(loaded) = &mut self.loaded {
            loaded.thumbnails.update(context);
        }
    }

    pub fn drop_files(&mut self, files: &[PathBuf], context: &Context) {
        match files {
            [] => {}
            [path] => self.open(path.clone(), context),
            _ => self.say(Level::Error, "drop one folder or archive at a time"),
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let context = ui.ctx().clone();
        let is_free = self.job.is_none();
        if is_free
            && !self.is_asking
            && let Some(rows) = self.history.keys(ui)
        {
            self.restore(rows);
        }
        let frame = Frame::new().fill(ui.visuals().panel_fill);
        Panel::top("source")
            .frame(frame.inner_margin(Margin::symmetric(16, 12)))
            .show(ui, |ui| {
                ui.add_enabled_ui(is_free, |ui| self.source(ui));
            });
        if !self.messages.is_empty() {
            Panel::bottom("messages")
                .frame(frame.inner_margin(Margin::symmetric(16, 8)))
                .show(ui, |ui| self.messages(ui));
        }
        Panel::right("chapters")
            .resizable(true)
            .default_size(460.0)
            .size_range(400.0..=720.0)
            .frame(frame.inner_margin(Margin::same(16)))
            .show(ui, |ui| {
                Panel::bottom("result")
                    .frame(Frame::new().inner_margin(Margin {
                        top: 14,
                        ..Margin::ZERO
                    }))
                    .show(ui, |ui| self.result(ui));
                ui.add_enabled_ui(is_free && self.loaded.is_some(), |ui| self.chapters(ui));
            });
        let canvas = Frame::new().fill(palette(ui).canvas);
        egui::CentralPanel::default()
            .frame(canvas.inner_margin(Margin::symmetric(16, 0)))
            .show(ui, |ui| {
                let all = ui.max_rect().expand2(vec2(16.0, 0.0));
                ui.add_enabled_ui(is_free, |ui| match self.large {
                    Some(at) => self.large(ui, at),
                    None => self.grid(ui),
                });
                if is_free && context.input(|input| !input.raw.hovered_files.is_empty()) {
                    let stroke = Stroke::new(3.0, palette(ui).accent);
                    let painter = ui.painter().with_clip_rect(all);
                    painter.rect_stroke(all, 0.0, stroke, StrokeKind::Inside);
                }
            });
        if self.is_asking {
            self.ask(&context);
        }
        self.history.follow(&self.plan.rows, typed_into(ui));
    }

    /// Goes back to these chapters.
    fn restore(&mut self, rows: Vec<Row>) {
        self.plan.rows = rows;
        let pages = self.loaded.as_ref().map_or(&[][..], |loaded| &loaded.pages);
        self.plan.update(pages);
        self.forget_errors();
    }

    fn source(&mut self, ui: &mut Ui) {
        let mut open = None;
        let start = |dialog: FileDialog, folder: Option<&Path>| match folder {
            Some(folder) => dialog.set_directory(folder),
            None => dialog,
        };
        ui.horizontal(|ui| {
            let near = self.source.as_deref().and_then(Path::parent);
            if ui.button("Open folder…").clicked() {
                open = start(FileDialog::new(), near).pick_folder();
            }
            if ui.button("Open archive…").clicked() {
                let dialog = FileDialog::new().add_filter("Archives", &ARCHIVE_EXTENSIONS);
                open = start(dialog.add_filter("All files", &["*"]), near).pick_file();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let rules = Button::new("Page numbers").selected(self.has_rules);
                let hint = "For pages that are not named like 001, p001 or p001-002";
                if ui.add(rules).on_hover_text(hint).clicked() {
                    self.has_rules = !self.has_rules;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let Some(source) = &self.source else { return };
                    ui.add_space(6.0);
                    ui.add(Label::new(look::bold(file_name(source))).truncate())
                        .on_hover_text(source.display().to_string());
                    if let Some(loaded) = &self.loaded {
                        ui.weak(count(loaded.pages.len(), "page"));
                    }
                });
            });
        });
        if self.has_rules {
            ui.add_space(4.0);
            Grid::new("numbers")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    let label = ui.label("Regex");
                    let edit = TextEdit::singleline(&mut self.pattern).desired_width(420.0);
                    let pattern = ui
                        .add(edit.hint_text(r"page(\d+)(?:-(\d+))?"))
                        .labelled_by(label.id)
                        .on_hover_text(
                            "A group for the page, and a second one for the other of a spread",
                        );
                    ui.end_row();
                    let label = ui.label("Pages by name");
                    let edit = TextEdit::multiline(&mut self.custom).desired_width(420.0);
                    let custom = ui
                        .add(edit.desired_rows(2).hint_text("cover=1"))
                        .labelled_by(label.id)
                        .on_hover_text(
                            "A part of the name and the page that it is, one for each line",
                        );
                    if pattern.changed() || custom.changed() {
                        self.forget_errors();
                    }
                    ui.end_row();
                    ui.label("");
                    let again = Button::new("Read again");
                    if ui.add_enabled(self.source.is_some(), again).clicked() {
                        open = self.source.clone();
                    }
                    ui.end_row();
                });
        }
        if let Some(path) = open {
            self.open(path, ui.ctx());
        }
    }

    /// Where the chapters go, and the button that writes them.
    fn result(&mut self, ui: &mut Ui) {
        ui.add_enabled_ui(self.job.is_none(), |ui| {
            let label = ui.weak("Output folder");
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.set_max_height(ui.spacing().interact_size.y);
                if ui.button("Choose…").clicked() {
                    let dialog = match self.output_folder() {
                        Some(folder) => FileDialog::new().set_directory(folder),
                        None => FileDialog::new(),
                    };
                    if let Some(folder) = dialog.pick_folder() {
                        self.output = folder.display().to_string();
                        self.output_is_own = true;
                        self.forget_errors();
                    }
                }
                let edit = TextEdit::singleline(&mut self.output).desired_width(f32::INFINITY);
                if field(ui, edit, None).labelled_by(label.id).changed() {
                    self.output_is_own = !self.output.trim().is_empty();
                    self.forget_errors();
                }
            });
            ui.horizontal(|ui| {
                let label = ui.weak("Volume");
                let mistake = self.default_volume().err();
                let edit = TextEdit::singleline(&mut self.volume)
                    .desired_width(70.0)
                    .hint_text("1 or 1-2");
                let volume = field(ui, edit, mistake.as_deref())
                    .labelled_by(label.id)
                    .on_hover_text("For the chapters that have none of their own");
                ui.add_space(8.0);
                let overwrite = ui.checkbox(&mut self.overwrite, "Replace chapters that exist");
                if volume.changed() || overwrite.changed() {
                    self.forget_errors();
                }
            });
        });
        self.state(ui);
        ui.add_space(2.0);

        let size = vec2(ui.available_width(), 36.0);
        if let Some(Job::Splitting {
            cancel,
            created,
            total,
            ..
        }) = &self.job
        {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let stop = Button::new("Stop").min_size(vec2(70.0, size.y));
                    if ui.add_enabled(!cancel.is_cancelled(), stop).clicked() {
                        cancel.cancel();
                    }
                    let bar = ProgressBar::new(*created as f32 / (*total).max(1) as f32)
                        .fill(ui.visuals().selection.bg_fill)
                        .text(format!("{created} of {}", count(*total, "chapter")));
                    ui.add(bar);
                });
            });
            return;
        }
        if look::primary(ui, self.can_split(), size, "Split into chapters").clicked() {
            match self.plan.coverage.ok() {
                true => self.split(&ui.ctx().clone()),
                false => self.is_asking = true,
            }
        }
        if let Some(folder) = &self.finished {
            let show = Button::new("Show the chapters").min_size(size);
            if ui.add(show).clicked()
                && let Err(error) = show_folder(folder)
            {
                let text = format!("cannot show {}: {error}", folder.display());
                self.say(Level::Error, text);
            }
        }
    }

    fn chapters(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading("Chapters");
            ui.add_space(6.0);
            if let Some(rows) = self.history.buttons(ui) {
                self.restore(rows);
            }
        });
        let Self {
            loaded,
            plan,
            selection,
            ..
        } = self;
        let pages = loaded.as_ref().map_or(&[][..], |loaded| &loaded.pages);
        let picked = || selection.picked.iter().filter_map(|&at| pages.get(at));
        let has_picked = !selection.picked.is_empty();
        let mut changed = false;

        ui.horizontal_wrapped(|ui| {
            let add = Button::new("Add the selected pages");
            if ui.add_enabled(has_picked, add).clicked() {
                plan.add(picked());
                changed = true;
            }
            let next = ui.button("Add the next pages");
            if next
                .on_hover_text("The first pages without a chapter, up to the next one with one")
                .clicked()
            {
                plan.add_next(pages);
                changed = true;
            }
            let clear = Button::new("Clear");
            if ui.add_enabled(!plan.rows.is_empty(), clear).clicked() {
                plan.rows.clear();
                changed = true;
            }
        });
        ui.horizontal(|ui| {
            let even = self.even.get_or_insert(5);
            if ui.button("Split evenly into").clicked() {
                plan.split_evenly(pages, *even);
                changed = true;
            }
            ui.add(
                egui::DragValue::new(even)
                    .range(1..=999)
                    .suffix(" chapters"),
            );
        });
        ui.add_space(4.0);
        if plan.rows.is_empty() {
            ui.weak("None yet. Select the pages of the first chapter, then add them.");
        }

        let mut change = None;
        let hint = ui.spacing().interact_size.y * 1.5;
        ScrollArea::vertical()
            .max_height((ui.available_height() - hint).max(60.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if plan.rows.is_empty() {
                    return;
                }
                ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                let gaps = ui.spacing().item_spacing.x * 5.0;
                let others = MARK.x + 2.0 * SHORT + PAGES + MENU + gaps;
                let title = (ui.available_width() - others).max(SHORT);
                let height = ui.spacing().interact_size.y;
                ui.horizontal(|ui| {
                    ui.allocate_exact_size(MARK, Sense::hover());
                    for (heading, width) in [
                        ("Chapter", SHORT),
                        ("Title", title),
                        ("Pages", PAGES),
                        ("Volume", SHORT),
                    ] {
                        let left = Layout::left_to_right(Align::Center);
                        ui.allocate_ui_with_layout(vec2(width, 16.0), left, |ui| {
                            ui.set_min_width(width);
                            ui.label(RichText::new(heading).small().weak());
                        });
                    }
                });
                for at in 0..plan.rows.len() {
                    let row = &mut plan.rows[at];
                    let mistake = plan.mistakes.get(at).and_then(Option::as_ref);
                    let wrong = |column| {
                        mistake
                            .filter(|(found, _)| *found == column)
                            .map(|(_, text)| &**text)
                    };
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(MARK, Sense::hover());
                        ui.painter().rect_filled(rect, 0.0, chapter_color(at));
                        for (text, width, column, name) in [
                            (&mut row.number, SHORT, Some(Column::Number), "chapter"),
                            (&mut row.title, title, None, "title"),
                            (&mut row.pages, PAGES, Some(Column::Pages), "pages"),
                            (&mut row.volume, SHORT, Some(Column::Volume), "volume"),
                        ] {
                            let edit = TextEdit::singleline(text).desired_width(width);
                            let response = ui
                                .allocate_ui(vec2(width, height), |ui| {
                                    field(ui, edit, column.and_then(wrong))
                                })
                                .inner;
                            name_field(ui, &response, &format!("{name} of row {}", at + 1), text);
                            changed |= response.changed();
                        }
                        ui.menu_button("…", |ui| {
                            let pages = Button::new("Use the selected pages");
                            if ui.add_enabled(has_picked, pages).clicked() {
                                change = Some((at, Change::Pages));
                            }
                            if ui.add_enabled(at > 0, Button::new("Move up")).clicked() {
                                change = Some((at, Change::Up));
                            }
                            if ui.button("Remove").clicked() {
                                change = Some((at, Change::Remove));
                            }
                        });
                    });
                }
            });
        if let Some((at, change)) = change {
            changed = true;
            match change {
                Change::Pages => plan.set_pages(at, picked()),
                Change::Up => plan.rows.swap(at, at - 1),
                Change::Remove => drop(plan.rows.remove(at)),
            }
        }
        if changed {
            plan.update(pages);
        }

        let mistakes = plan.mistakes.iter().enumerate();
        let first = mistakes
            .filter_map(|(at, mistake)| Some((at, mistake.as_ref()?)))
            .next();
        if let Some((at, (_, text))) = first {
            say_in(ui, Level::Error, &format!("Row {}: {text}", at + 1));
        } else if !plan.rows.is_empty() {
            ui.label(
                RichText::new("Pages: 1-20, or 1,5-20, or 21 for all from there to the end")
                    .small()
                    .weak(),
            );
        }
        if changed {
            self.forget_errors();
        }
    }

    fn grid(&mut self, ui: &mut Ui) {
        let Some(loaded) = &self.loaded else {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.42);
                match (&self.job, &self.source) {
                    (Some(_), _) => drop(ui.add(Spinner::new().size(28.0))),
                    (None, Some(_)) => {
                        ui.heading("This source could not be read");
                        ui.weak(match self.messages.is_empty() {
                            true => "Choose \"Read again\" to try it with the change",
                            false => "The reason is at the bottom",
                        });
                    }
                    (None, None) => {
                        ui.heading("Drop a volume here");
                        ui.weak("A folder of images, or a zip, rar, 7z or tar archive");
                    }
                }
            });
            return;
        };
        let pages = &loaded.pages;
        ui.add_space(12.0);
        match self.selection.picked.len() {
            0 => ui.weak("Drag over pages to select them, or double-click one to see it large"),
            picked => ui.label(look::bold(format!("{} selected", count(picked, "page")))),
        };
        let has_focus = ui.memory(|memory| memory.focused().is_some());
        if !has_focus && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::A)) {
            self.selection.picked = (0..pages.len()).collect();
        }
        if !ui.input(|input| input.pointer.primary_down()) {
            self.is_picking = false;
        }

        let gap = vec2(10.0, 14.0);
        ui.spacing_mut().item_spacing = gap;
        let room = ui.available_width();
        let columns = ((room + gap.x) / (NARROWEST + gap.x)).max(1.0) as usize;
        let width = ((room + gap.x) / columns as f32 - gap.x).floor();
        let size = vec2(width, (width * HEIGHT_TO_WIDTH).round() + NEAR + STRIP);
        let lines = pages.len().div_ceil(columns);
        let owners = &self.plan.owners;
        let mut scroll = ScrollArea::vertical();
        if let Some(at) = self.reveal.take() {
            let top = (at / columns) as f32 * (size.y + gap.y);
            let above = (ui.available_height() - size.y) / 2.0;
            scroll = scroll.vertical_scroll_offset((top - above).max(0.0));
        }
        scroll
            .auto_shrink(false)
            .show_rows(ui, size.y, lines, |ui, shown| {
                let shown = shown.start * columns..(shown.end * columns).min(pages.len());
                loaded.thumbnails.show_first(shown.clone());
                for line in shown.clone().step_by(columns) {
                    ui.horizontal(|ui| {
                        let end = (line + columns).min(shown.end);
                        for (at, page) in (line..).zip(&pages[line..end]) {
                            let owner = owners.get(at).copied().flatten();
                            let next = owners.get(at + 1).copied().flatten();
                            let cell = Cell {
                                page,
                                thumbnail: loaded.thumbnails.get(at),
                                chapter: owner.map(|row| (row, &*self.plan.rows[row].number)),
                                is_first: at == 0 || owners[at - 1] != owner,
                                is_last: next != owner,
                                starts_line: at == line,
                                ends_line: at + 1 == end,
                                is_picked: self.selection.picked.contains(&at),
                            };
                            let response = cell.show(ui, size);
                            let modifiers = ui.input(|input| input.modifiers);
                            // A click elsewhere right before counts as the first of three.
                            let is_double = response.double_clicked() || response.triple_clicked();
                            if is_double && modifiers.is_none() {
                                self.large = Some(at);
                            }
                            if response.drag_started() {
                                self.is_picking = true;
                                if !modifiers.shift {
                                    self.selection.only(at);
                                }
                            } else if self.is_picking && ui.rect_contains_pointer(response.rect) {
                                self.selection.extend_to(at);
                            } else if response.clicked() {
                                if modifiers.shift {
                                    self.selection.extend_to(at);
                                } else if modifiers.command {
                                    self.selection.toggle(at);
                                } else {
                                    self.selection.only(at);
                                }
                            }
                        }
                    });
                }
            });
    }

    /// One page as large as it fits, with the keys to go on.
    fn large(&mut self, ui: &mut Ui, at: usize) {
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        let page = &loaded.pages[at];
        let last = loaded.pages.len() - 1;
        let (mut to, mut close) = (at, false);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            close = ui.button("Back to all pages").clicked();
            if ui.add_enabled(at > 0, Button::new("Previous")).clicked() {
                to = at - 1;
            }
            if ui.add_enabled(at < last, Button::new("Next")).clicked() {
                to = at + 1;
            }
            ui.add_space(6.0);
            ui.label(look::bold(format!("Page {}", page_label(page))));
            match self.plan.owners.get(at).copied().flatten() {
                Some(row) => {
                    let (rect, _) = ui.allocate_exact_size(MARK, Sense::hover());
                    ui.painter().rect_filled(rect, 0.0, chapter_color(row));
                    ui.label(format!("Chapter {}", self.plan.rows[row].number));
                }
                None => drop(ui.weak("In no chapter")),
            }
            let picked = self.selection.picked.len();
            if picked > 1 {
                ui.label(format!("{} selected", count(picked, "page")));
            }
            ui.add(Label::new(RichText::new(&page.file_name).weak()).truncate());
        });

        let pixels = ui.pixels_per_point();
        let room = ui.available_size() - vec2(0.0, 12.0);
        let (rect, response) = ui.allocate_exact_size(room.max(Vec2::ZERO), Sense::click());
        response.widget_info(|| {
            let text = format!("large page {}", page_label(page));
            WidgetInfo::labeled(Role::Image, ui.is_enabled(), text)
        });
        let room = (rect.size() * pixels).floor().max(Vec2::splat(1.0));
        loaded.thumbnails.show_first(at..last.min(at + 8) + 1);
        let context = ui.ctx().clone();
        let picture = [room.x as u32, room.y as u32];
        match loaded.thumbnails.large(at, picture, &context) {
            Thumbnail::Ready(texture) => {
                let size = texture.resolution_vec2();
                let size = size * (room / size).min_elem() / pixels;
                // On whole pixels, as it is blurred between them.
                let from = (rect.center() - size / 2.0).round_to_pixels(pixels);
                Image::new(texture).paint_at(ui, Rect::from_min_size(from, size));
            }
            Thumbnail::Waiting => {
                let place = Rect::from_center_size(rect.center(), Vec2::splat(28.0));
                ui.put(place, Spinner::new().size(28.0));
            }
            Thumbnail::Failed => {
                let place = Rect::from_center_size(rect.center(), vec2(rect.width(), 28.0));
                ui.put(place, Label::new("This page cannot be shown"));
            }
        }

        // A field, a menu or a question takes the same keys.
        let is_taken = typed_into(ui).is_some() || Popup::is_any_open(&context) || self.is_asking;
        let mut extend = false;
        if ui.is_enabled() && !is_taken {
            let pressed = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
            extend = ui.input(|input| input.modifiers.shift);
            if pressed(Key::ArrowRight) || pressed(Key::ArrowDown) {
                to = last.min(at + 1);
            }
            if pressed(Key::ArrowLeft) || pressed(Key::ArrowUp) {
                to = at.saturating_sub(1);
            }
            close |= pressed(Key::Escape) || response.double_clicked();
        }
        if to != at {
            self.large = Some(to);
            match extend {
                true => self.selection.extend_to(to),
                false => self.selection.only(to),
            }
        }
        if close {
            (self.large, self.reveal) = (None, Some(to));
        }
    }

    fn messages(&self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 3.0;
        ScrollArea::vertical()
            .max_height(84.0)
            .auto_shrink([false, true])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for (level, text) in &self.messages {
                    say_in(ui, *level, text);
                }
            });
    }

    /// Whether the chapters fit the pages.
    fn state(&self, ui: &mut Ui) {
        if self.plan.rows.is_empty() {
            return;
        }
        let problems = self.plan.problems(Some(FEW));
        if problems.is_empty() {
            ui.label("Every page is in a chapter");
        }
        for problem in problems {
            say_in(ui, Level::Warning, &problem);
        }
    }

    fn ask(&mut self, context: &Context) {
        let frame = Frame::window(&context.global_style()).inner_margin(20);
        let modal = Modal::new(Id::unique("split anyway")).frame(frame);
        let modal = modal.show(context, |ui| {
            ui.set_width(460.0);
            ui.heading("Some pages do not fit");
            ui.add_space(4.0);
            for problem in self.plan.problems(Some(40)) {
                ui.label(problem);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let size = vec2(0.0, ui.spacing().interact_size.y);
                let split = look::primary(ui, true, size, "Split anyway").clicked();
                (split, ui.button("Go back").clicked())
            })
            .inner
        });
        let (split, back) = modal.inner;
        if split || back || modal.should_close() {
            self.is_asking = false;
        }
        if split {
            self.split(context);
        }
    }
}

impl Version for Vec<Row> {
    type Key = Self;

    fn key(&self) -> Self {
        self.clone()
    }
}

enum Change {
    Pages,
    Up,
    Remove,
}

/// A page with its number. The strips of a chapter join to one, so that its end can be seen.
struct Cell<'a> {
    page: &'a SourcePage,
    thumbnail: &'a Thumbnail,
    /// Its row, and its number.
    chapter: Option<(usize, &'a str)>,
    /// Whether it is the first or the last page in a row of the same chapter.
    is_first: bool,
    is_last: bool,
    starts_line: bool,
    ends_line: bool,
    is_picked: bool,
}

impl Cell<'_> {
    fn show(self, ui: &mut Ui, size: Vec2) -> Response {
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let label = page_label(self.page);
        response.widget_info(|| {
            let chapter = match self.chapter {
                Some((_, number)) => format!("chapter {number}"),
                None => "no chapter".to_owned(),
            };
            let text = format!("page {label}, {chapter}");
            WidgetInfo::selected(Role::ListBoxOption, ui.is_enabled(), self.is_picked, text)
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }

        let palette = palette(ui);
        let painter = ui.painter();
        let picture = rect.with_max_y(rect.bottom() - STRIP - NEAR);
        // What the image covers, so that the outline is around the page itself.
        let mut covered = picture;
        match self.thumbnail {
            Thumbnail::Ready(texture) => {
                let size = texture.resolution_vec2();
                let size = size * (picture.size() / size).min_elem();
                covered = Rect::from_center_size(picture.center(), size);
                Image::new(texture).paint_at(ui, covered);
            }
            Thumbnail::Waiting => drop(painter.rect_filled(picture, 0.0, palette.field)),
            Thumbnail::Failed => {
                painter.rect_filled(picture, 0.0, palette.field);
                let font = FontId::proportional(12.0);
                let text = "cannot be shown";
                painter.text(
                    picture.center(),
                    Align2::CENTER_CENTER,
                    text,
                    font,
                    palette.weak,
                );
            }
        }
        if self.is_picked {
            painter.rect_filled(covered, 0.0, palette.accent.gamma_multiply(0.18));
            let stroke = Stroke::new(3.0, palette.accent);
            painter.rect_stroke(covered, 0.0, stroke, StrokeKind::Outside);
        } else if response.has_focus() || response.hovered() {
            let stroke = Stroke::new(2.0, palette.weak);
            painter.rect_stroke(covered, 0.0, stroke, StrokeKind::Outside);
        }

        let mut strip = rect.with_min_y(rect.bottom() - STRIP);
        let middle = strip.center();
        let mut color = palette.weak;
        if let Some((row, number)) = self.chapter {
            color = look::ON_CHAPTER;
            let radius = |is_end: bool| if is_end { 3 } else { 0 };
            let (left, right) = (radius(self.is_first), radius(self.is_last));
            let corners = CornerRadius {
                nw: left,
                sw: left,
                ne: right,
                se: right,
            };
            if !self.is_last && !self.ends_line {
                strip.max.x += ui.spacing().item_spacing.x;
            }
            painter.rect_filled(strip, corners, chapter_color(row));
            if self.is_first || self.starts_line {
                let at = strip.left_center() + vec2(7.0, 0.0);
                let text = format!("c{number}");
                painter.text(at, Align2::LEFT_CENTER, text, look::bold_font(12.0), color);
            }
        }
        let font = FontId::proportional(12.0);
        painter.text(middle, Align2::CENTER_CENTER, label, font, color);
        response.on_hover_text(&self.page.file_name)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use eframe::egui::{ViewportCommand, ViewportEvent, ViewportId};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use nmanga_core::archive::Source;
    use nmanga_core::cancel::Cancelled;
    use nmanga_core::chapters::Stop;
    use nmanga_image::codec::white_png;
    use tempfile::TempDir;

    use super::*;
    use crate::app::App;

    /// The window with a folder of these pages, once it has read them.
    fn open(dir: &TempDir, pages: &[&str]) -> Harness<'static, SplitView> {
        let source = dir.path().join("book");
        fs::create_dir(&source).unwrap();
        for page in pages {
            fs::write(source.join(page), white_png((20, 30)).unwrap()).unwrap();
        }
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            // Two clicks have to be close to be a double click.
            .with_step_dt(1.0 / 60.0)
            .with_context_setup(look::apply)
            .build_ui_state(
                |ui, view: &mut SplitView| {
                    view.update(ui.ctx());
                    view.show(ui);
                },
                SplitView::default(),
            );
        let context = harness.ctx.clone();
        harness.state_mut().open(source, &context);
        wait(&mut harness);
        harness
    }

    /// Until nothing runs in the background.
    #[track_caller]
    fn wait(harness: &mut Harness<'static, SplitView>) {
        let start = Instant::now();
        loop {
            harness.step();
            if harness.state().job.is_none() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "it takes too long"
            );
            thread::sleep(Duration::from_millis(5));
        }
        harness.run_steps(3);
    }

    fn click(harness: &mut Harness<'static, SplitView>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    fn rows(harness: &Harness<'static, SplitView>) -> Vec<String> {
        let rows = harness.state().plan.rows.iter();
        rows.map(|row| format!("{}: {}", row.number, row.pages))
            .collect()
    }

    fn messages(harness: &Harness<'static, SplitView>) -> String {
        let messages = harness.state().messages.iter();
        messages.map(|(_, text)| format!("{text}\n")).collect()
    }

    #[test]
    fn picked_pages_become_chapters() {
        let dir = TempDir::new().unwrap();
        let pages = ["p001.png", "p002-003.png", "p004.png", "p005.png"];
        let mut harness = open(&dir, &pages);
        let split = |harness: &Harness<'static, SplitView>| {
            let button = harness.get_by_label("Split into chapters");
            !button.accesskit_node().is_disabled()
        };
        assert!(!split(&harness));

        click(&mut harness, "page 001, no chapter");
        let last = harness.get_by_label("page 002-003, no chapter");
        last.click_modifiers(Modifiers::SHIFT);
        harness.run_steps(3);
        click(&mut harness, "Add the selected pages");
        click(&mut harness, "page 005, no chapter");
        click(&mut harness, "Add the selected pages");
        assert_eq!(rows(&harness), ["1: 001-003", "2: 005-005"]);
        harness.get_by_label("page 002-003, chapter 1");

        // Page 4 is in no chapter, so it asks.
        click(&mut harness, "Split into chapters");
        harness.get_by_label("Some pages do not fit");
        click(&mut harness, "Go back");
        assert!(!dir.path().join("001.cbz").exists());
        click(&mut harness, "Split into chapters");
        click(&mut harness, "Split anyway");
        wait(&mut harness);
        let text = messages(&harness);
        assert!(
            text.contains("Done: 2 chapters with 3 of 4 pages"),
            "{text}"
        );
        let first = Source::open(dir.path().join("001.cbz")).unwrap().images();
        let names: Vec<&str> = first.iter().map(|image| &*image.file_name).collect();
        assert_eq!(names, ["p001.png", "p002-003.png"]);

        // They exist now, and all pages have a chapter.
        click(&mut harness, "Add the next pages");
        assert_eq!(rows(&harness)[2], "3: 004-004");
        click(&mut harness, "Split into chapters");
        wait(&mut harness);
        let text = messages(&harness);
        assert!(text.contains("Skipped as they exist: 001, 002"), "{text}");
        assert!(dir.path().join("003.cbz").exists());
    }

    #[test]
    fn a_large_page_picks_with_the_keys() {
        let dir = TempDir::new().unwrap();
        let mut harness = open(&dir, &["1.png", "2.png", "3.png", "4.png"]);
        // Right before, which must not matter.
        click(&mut harness, "Page numbers");
        click(&mut harness, "Page numbers");
        let place = harness.get_by_label("page 002, no chapter").rect().center();
        for _ in 0..2 {
            harness.drag_at(place);
            harness.drop_at(place);
        }
        harness.run_steps(3);
        harness.get_by_label("large page 002");

        let start = Instant::now();
        let is_made = |harness: &Harness<'static, SplitView>| {
            let loaded = harness.state().loaded.as_ref().unwrap();
            loaded.thumbnails.has_large(1)
        };
        while !is_made(&harness) {
            assert!(start.elapsed() < Duration::from_secs(20), "it is not made");
            thread::sleep(Duration::from_millis(5));
            harness.step();
        }

        harness.key_press(Key::ArrowRight);
        harness.run_steps(2);
        harness.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
        harness.run_steps(2);
        // There is no page after the last one.
        harness.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
        harness.run_steps(2);
        harness.get_by_label("large page 004");
        click(&mut harness, "Add the selected pages");
        assert_eq!(rows(&harness), ["1: 003-004"]);
        harness.get_by_label("Chapter 1");
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        harness.get_by_label("page 004, chapter 1");
    }

    #[test]
    fn chapters_are_taken_back() {
        let dir = TempDir::new().unwrap();
        let mut harness = open(&dir, &["1.png", "2.png", "3.png", "4.png"]);
        let redo = Modifiers::COMMAND | Modifiers::SHIFT;
        click(&mut harness, "Split evenly into");
        let even = rows(&harness);
        fill(&mut harness, "title of row 1", "a");
        fill(&mut harness, "title of row 1", "b");
        click(&mut harness, "Clear");
        assert!(rows(&harness).is_empty());

        harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        harness.run_steps(3);
        assert_eq!(rows(&harness), even);
        assert_eq!(harness.state().plan.rows[0].title.len(), 2);
        // What was typed is one step.
        click(&mut harness, "Undo");
        assert_eq!(rows(&harness), even);
        assert_eq!(harness.state().plan.rows[0].title, "");
        harness.get_by_label("page 001, chapter 1");
        click(&mut harness, "Undo");
        harness.get_by_label("page 001, no chapter");
        harness.key_press_modifiers(redo, Key::Z);
        harness.run_steps(3);
        assert_eq!(rows(&harness), even);

        // Those of another book are gone.
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        let context = harness.ctx.clone();
        harness.state_mut().open(other, &context);
        wait(&mut harness);
        assert!(harness.get_by_label("Undo").accesskit_node().is_disabled());
    }

    #[test]
    fn a_drag_picks_all_pages_on_its_way() {
        let dir = TempDir::new().unwrap();
        let mut harness = open(&dir, &["1.png", "2.png", "3.png", "4.png"]);
        let place = |harness: &Harness<'static, SplitView>, page: u32| {
            let label = format!("page {page:03}, no chapter");
            harness.get_by_label(&label).rect().center()
        };
        let (from, to) = (place(&harness, 2), place(&harness, 4));
        harness.drag_at(from);
        harness.step();
        for part in [0.3, 0.6, 1.0] {
            harness.hover_at(from.lerp(to, part));
            harness.step();
        }
        harness.drop_at(to);
        harness.run_steps(2);
        assert_eq!(harness.state().selection.picked, [1, 2, 3].into());
        // The next move is not part of it.
        harness.hover_at(place(&harness, 1));
        harness.run_steps(2);
        assert_eq!(harness.state().selection.picked, [1, 2, 3].into());
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        harness.run_steps(2);
        assert_eq!(harness.state().selection.picked, [0, 1, 2, 3].into());
    }

    #[test]
    fn closing_waits_for_the_split_to_stop() {
        let mut harness = Harness::builder()
            .with_context_setup(look::apply)
            .build_ui_state(|ui, app: &mut App| app.show(ui), App::default());
        let (teller, told) = channel();
        let cancel = CancelToken::default();
        harness.state_mut().split.job = Some(Job::Splitting {
            told,
            cancel: cancel.clone(),
            created: 0,
            total: 2,
        });
        let commands = |harness: &Harness<'static, App>| {
            harness.output().viewport_output[&ViewportId::ROOT]
                .commands
                .clone()
        };
        let viewport = harness.input_mut().viewports.get_mut(&ViewportId::ROOT);
        viewport.unwrap().events.push(ViewportEvent::Close);
        harness.step();
        assert!(cancel.is_cancelled());
        assert!(commands(&harness).contains(&ViewportCommand::CancelClose));

        teller
            .send(Told::Done(Err(ChapterError::Stopped {
                cause: Stop::Cancelled(Cancelled),
                written: Vec::new(),
            })))
            .unwrap();
        harness.step();
        assert!(commands(&harness).contains(&ViewportCommand::Close));
    }

    /// Types into a field, in front of what it has.
    fn fill(harness: &mut Harness<'static, SplitView>, label: &str, text: &str) {
        harness.get_by_label(label).focus();
        harness.step();
        harness.get_by_label(label).type_text(text);
        harness.run_steps(3);
    }

    #[test]
    fn a_change_takes_errors_back() {
        let dir = TempDir::new().unwrap();
        let mut harness = open(&dir, &["cover.png", "p002.png"]);
        let error = "cannot read a page number";
        assert!(messages(&harness).contains(error));
        click(&mut harness, "Page numbers");
        fill(&mut harness, "Pages by name", "cover=1");
        assert!(!messages(&harness).contains(error));
        click(&mut harness, "Read again");
        wait(&mut harness);
        assert_eq!(messages(&harness), "Read 2 pages\n");

        // The same for a row, and for what only the split finds.
        click(&mut harness, "Add the next pages");
        fill(&mut harness, "volume of row 1", "x");
        assert!(harness.state().plan.mistakes[0].is_some());
        harness.key_press(Key::Backspace);
        harness.run_steps(3);
        assert!(harness.state().plan.mistakes[0].is_none());
        harness.state_mut().say(Level::Error, "of a split");
        fill(&mut harness, "Output folder", "x");
        assert_eq!(messages(&harness), "Read 2 pages\n");
        harness.state_mut().say(Level::Error, "of a split");
        fill(&mut harness, "title of row 1", "x");
        assert_eq!(messages(&harness), "Read 2 pages\n");

        // Another source starts over, also if it cannot be read.
        let context = harness.ctx.clone();
        let missing = dir.path().join("missing");
        harness.state_mut().open(missing, &context);
        harness.run_steps(3);
        assert_eq!(harness.state().messages.len(), 1);
        assert_eq!(harness.state().messages[0].0, Level::Error);
    }

    #[test]
    fn mistakes_stop_the_split() {
        let dir = TempDir::new().unwrap();
        let mut harness = open(&dir, &["cover.png", "p002.png"]);
        assert!(harness.state().loaded.is_none());
        assert!(messages(&harness).contains("\"cover\""));

        harness.state_mut().custom = "cover=1".into();
        let source = harness.state().source.clone().unwrap();
        let context = harness.ctx.clone();
        harness.state_mut().open(source, &context);
        wait(&mut harness);
        click(&mut harness, "Split evenly into");
        assert_eq!(rows(&harness), ["1: 001-001", "2: 002-002"]);
        assert!(harness.state().can_split());

        harness.get_by_label("pages of row 2").focus();
        harness.step();
        harness.get_by_label("pages of row 2").type_text("-1");
        harness.run_steps(3);
        assert!(!harness.state().can_split(), "{:?}", rows(&harness));

        // Another source starts without the chapters of this one.
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        harness.state_mut().open(other, &context);
        wait(&mut harness);
        assert!(rows(&harness).is_empty());
        assert!(messages(&harness).contains("Read 0 pages"));
    }
}
