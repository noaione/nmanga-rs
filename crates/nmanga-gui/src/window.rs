//! The window that splits a volume into chapters, by the pages that are picked in it.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;

use eframe::egui::{
    self, Align, Align2, Button, CollapsingHeader, Color32, Context, FontId, Grid, Id, Image, Key,
    Layout, Modal, Modifiers, Panel, ProgressBar, Rect, Response, RichText, Role, ScrollArea,
    Sense, Spinner, StrokeKind, TextEdit, Ui, Vec2, ViewportCommand, WidgetInfo, pos2, vec2,
};
use nmanga_core::archive::{ARCHIVE_EXTENSIONS, is_archive};
use nmanga_core::cancel::CancelToken;
use nmanga_core::chapters::{
    ChapterError, ChapterObserver, PageRules, SourcePage, SplitOptions, SplitReport,
    collect_source_pages, split_chapters,
};
use nmanga_core::number::Volume;
use rfd::FileDialog;

use crate::plan::{Column, Plan, Selection, count, custom_pages, page_label};
use crate::thumbnails::{Thumbnail, Thumbnails};

/// The part of a page in the grid that has its image, and all of it.
const PICTURE: Vec2 = vec2(132.0, 190.0);
const CELL: Vec2 = vec2(144.0, 222.0);

/// The columns of the chapters. The title gets what they leave.
const MARK: Vec2 = vec2(10.0, 14.0);
const SHORT: f32 = 58.0;
const PAGES: f32 = 130.0;
const MENU: f32 = 30.0;

/// White text can be read on all of them.
const CHAPTER_COLORS: [Color32; 8] = [
    Color32::from_rgb(0x1d, 0x5f, 0xa8),
    Color32::from_rgb(0xa8, 0x4a, 0x12),
    Color32::from_rgb(0x2b, 0x75, 0x38),
    Color32::from_rgb(0x8c, 0x2f, 0x7d),
    Color32::from_rgb(0x8a, 0x62, 0x00),
    Color32::from_rgb(0x00, 0x70, 0x7a),
    Color32::from_rgb(0xa3, 0x2a, 0x3a),
    Color32::from_rgb(0x5a, 0x4a, 0xa8),
];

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Info,
    Warning,
    Error,
}

#[derive(Default)]
pub struct SplitWindow {
    source: Option<PathBuf>,
    output: String,
    /// Without a change by hand, the output follows the source.
    output_is_own: bool,
    volume: String,
    overwrite: bool,
    pattern: String,
    custom: String,
    loaded: Option<Loaded>,
    plan: Plan,
    selection: Selection,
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
    /// The window closes as soon as the split has stopped.
    is_closing: bool,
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

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

fn show_folder(folder: &Path) -> io::Result<()> {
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

/// Fields cannot be told from the window around them in the light theme of egui.
pub fn set_style(context: &Context) {
    context.all_styles_mut(|style| {
        let widgets = &mut style.visuals.widgets;
        widgets.inactive.bg_stroke = widgets.noninteractive.bg_stroke;
    });
}

impl SplitWindow {
    fn say(&mut self, level: Level, text: impl Into<String>) {
        self.messages.push((level, text.into()));
    }

    fn pages(&self) -> &[SourcePage] {
        self.loaded.as_ref().map_or(&[], |loaded| &loaded.pages)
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
        if !path.is_dir() && !is_archive(&path) {
            let text = format!("{} is not a folder or an archive", path.display());
            return self.say(Level::Error, text);
        }
        if self.source.as_ref() != Some(&path) {
            self.plan.rows.clear();
        }
        if !self.output_is_own {
            let folder = path.parent().unwrap_or(&path);
            self.output = folder.display().to_string();
        }
        self.loaded = None;
        self.finished = None;
        self.selection = Selection::default();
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
    fn follow_job(&mut self, context: &Context) {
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
        if self.is_closing {
            context.send_viewport_cmd(ViewportCommand::Close);
        }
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

    pub fn show(&mut self, ui: &mut Ui) {
        let context = ui.ctx().clone();
        self.follow_job(&context);
        if let Some(loaded) = &mut self.loaded {
            loaded.thumbnails.update(&context);
        }
        self.close_safely(&context);
        let dropped: Vec<PathBuf> = context.input(|input| {
            let files = input.raw.dropped_files.iter();
            files.map(|file| file.path().to_path_buf()).collect()
        });
        match &dropped[..] {
            [] => {}
            [path] => self.open(path.clone(), &context),
            _ => self.say(Level::Error, "drop one folder or archive at a time"),
        }

        let is_free = self.job.is_none();
        Panel::top("source").show(ui, |ui| {
            ui.add_space(6.0);
            ui.add_enabled_ui(is_free, |ui| self.source(ui));
            ui.add_space(6.0);
        });
        Panel::bottom("run").show(ui, |ui| {
            ui.add_space(6.0);
            self.run(ui);
            ui.add_space(4.0);
        });
        Panel::right("chapters")
            .resizable(true)
            .default_size(440.0)
            .size_range(340.0..=700.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.add_enabled_ui(is_free && self.loaded.is_some(), |ui| self.chapters(ui));
            });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_enabled_ui(is_free, |ui| self.grid(ui));
        });
        if self.is_asking {
            self.ask(&context);
        }
    }

    /// A chapter that is being written is taken back before the window closes.
    fn close_safely(&mut self, context: &Context) {
        if !context.input(|input| input.viewport().close_requested()) {
            return;
        }
        if let Some(Job::Splitting { cancel, .. }) = &self.job {
            cancel.cancel();
            self.is_closing = true;
            context.send_viewport_cmd(ViewportCommand::CancelClose);
        }
    }

    fn source(&mut self, ui: &mut Ui) {
        let mut open = None;
        let start = |dialog: FileDialog, folder: Option<&Path>| match folder {
            Some(folder) => dialog.set_directory(folder),
            None => dialog,
        };
        Grid::new("source")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label("Source");
                ui.horizontal(|ui| {
                    let near = self.source.as_deref().and_then(Path::parent);
                    if ui.button("Folder…").clicked() {
                        open = start(FileDialog::new(), near).pick_folder();
                    }
                    if ui.button("Archive…").clicked() {
                        let dialog = FileDialog::new().add_filter("Archives", &ARCHIVE_EXTENSIONS);
                        open = start(dialog.add_filter("All files", &["*"]), near).pick_file();
                    }
                    match &self.source {
                        Some(source) => ui.label(source.display().to_string()),
                        None => ui.weak("A folder of images or an archive. It can be dropped here"),
                    };
                });
                ui.end_row();

                let label = ui.label("Output folder");
                ui.horizontal(|ui| {
                    if ui.button("Choose…").clicked() {
                        let dialog = start(FileDialog::new(), self.output_folder().as_deref());
                        if let Some(folder) = dialog.pick_folder() {
                            self.output = folder.display().to_string();
                            self.output_is_own = true;
                        }
                    }
                    let edit = TextEdit::singleline(&mut self.output).desired_width(f32::INFINITY);
                    if ui.add(edit).labelled_by(label.id).changed() {
                        self.output_is_own = !self.output.trim().is_empty();
                    }
                });
                ui.end_row();

                let label = ui.label("Volume");
                ui.horizontal(|ui| {
                    let mistake = self.default_volume().err();
                    let edit = TextEdit::singleline(&mut self.volume)
                        .desired_width(80.0)
                        .hint_text("1 or 1-2");
                    field(ui, edit, mistake.as_deref())
                        .labelled_by(label.id)
                        .on_hover_text("For the chapters that have none of their own");
                    ui.add_space(12.0);
                    ui.checkbox(&mut self.overwrite, "Replace chapters that exist");
                });
                ui.end_row();
            });
        CollapsingHeader::new("Page numbers").show(ui, |ui| {
            ui.label("Only for pages that are not named like `001`, `p001` or `p001-002`.");
            Grid::new("numbers").num_columns(2).show(ui, |ui| {
                let label = ui.label("Regex");
                ui.add(
                    TextEdit::singleline(&mut self.pattern)
                        .desired_width(420.0)
                        .hint_text(r"page(\d+)(?:-(\d+))?"),
                )
                .labelled_by(label.id)
                .on_hover_text("A group for the page, and a second one for the other of a spread");
                ui.end_row();
                let label = ui.label("Pages by name");
                ui.add(
                    TextEdit::multiline(&mut self.custom)
                        .desired_rows(2)
                        .desired_width(420.0)
                        .hint_text("cover=1"),
                )
                .labelled_by(label.id)
                .on_hover_text("A part of the name and the page that it is, one for each line");
                ui.end_row();
            });
            let again = ui.add_enabled(self.source.is_some(), Button::new("Read again"));
            if again.clicked() {
                open = self.source.clone();
            }
        });
        if let Some(path) = open {
            self.open(path, ui.ctx());
        }
    }

    fn chapters(&mut self, ui: &mut Ui) {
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
        ui.separator();

        let mut change = None;
        let bottom = ui.spacing().interact_size.y * 3.5;
        ScrollArea::vertical()
            .max_height((ui.available_height() - bottom).max(80.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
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
                        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                        ui.put(rect, egui::Label::new(RichText::new(heading).strong()));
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
                        ui.painter().rect_filled(rect, 2.0, chapter_color(at));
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

        ui.separator();
        let mistakes = plan.mistakes.iter().enumerate();
        let first = mistakes
            .filter_map(|(at, mistake)| Some((at, mistake.as_ref()?)))
            .next();
        if let Some((at, (_, text))) = first {
            ui.colored_label(
                level_color(ui, Level::Error),
                format!("Row {}: {text}", at + 1),
            );
        } else {
            ui.weak("Pages are `1-20`, `1,5-20`, or `21` for all from there to the end.");
        }
    }

    fn grid(&mut self, ui: &mut Ui) {
        let Some(loaded) = &self.loaded else {
            ui.centered_and_justified(|ui| match (&self.job, &self.source) {
                (Some(_), _) => ui.add(Spinner::new()),
                (None, Some(_)) => ui.label("This source could not be read, see below."),
                (None, None) => ui.label("Drop a folder of images or an archive here."),
            });
            return;
        };
        let pages = &loaded.pages;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let picked = self.selection.picked.len();
            match picked {
                0 => ui.weak("Drag over pages to select them, or click with Shift for a range"),
                _ => ui.label(format!("{} selected", count(picked, "page"))),
            };
        });
        let has_focus = ui.memory(|memory| memory.focused().is_some());
        if !has_focus && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::A)) {
            self.selection.picked = (0..pages.len()).collect();
        }
        if !ui.input(|input| input.pointer.primary_down()) {
            self.is_picking = false;
        }

        let gap = ui.spacing().item_spacing;
        let columns = ((ui.available_width() + gap.x) / (CELL.x + gap.x)).max(1.0) as usize;
        let lines = pages.len().div_ceil(columns);
        ScrollArea::vertical()
            .auto_shrink(false)
            .show_rows(ui, CELL.y, lines, |ui, shown| {
                let shown = shown.start * columns..(shown.end * columns).min(pages.len());
                loaded.thumbnails.show_first(shown.clone());
                for line in shown.clone().step_by(columns) {
                    ui.horizontal(|ui| {
                        let end = (line + columns).min(shown.end);
                        for (at, page) in (line..).zip(&pages[line..end]) {
                            let owner = self.plan.owners.get(at).copied().flatten();
                            let chapter = owner.map(|row| (row, &*self.plan.rows[row].number));
                            let response = cell(
                                ui,
                                page,
                                loaded.thumbnails.get(at),
                                chapter,
                                self.selection.picked.contains(&at),
                            );
                            let modifiers = ui.input(|input| input.modifiers);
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

    fn run(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(Job::Splitting {
                    cancel,
                    created,
                    total,
                    ..
                }) = &self.job
                {
                    let stop = Button::new("Stop");
                    if ui.add_enabled(!cancel.is_cancelled(), stop).clicked() {
                        cancel.cancel();
                    }
                    let bar = ProgressBar::new(*created as f32 / (*total).max(1) as f32)
                        .text(format!("{created} of {}", count(*total, "chapter")))
                        .animate(true);
                    ui.add(bar);
                    return;
                }
                let split = Button::new(RichText::new("Split into chapters").strong());
                if ui.add_enabled(self.can_split(), split).clicked() {
                    match self.plan.coverage.ok() {
                        true => self.split(&ui.ctx().clone()),
                        false => self.is_asking = true,
                    }
                }
                if let Some(folder) = &self.finished
                    && ui.button("Show the chapters").clicked()
                    && let Err(error) = show_folder(folder)
                {
                    let text = format!("cannot show {}: {error}", folder.display());
                    self.say(Level::Error, text);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| self.state(ui));
            });
        });
        if self.messages.is_empty() {
            return;
        }
        ui.separator();
        ScrollArea::vertical()
            .max_height(96.0)
            .auto_shrink([false, true])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for (level, text) in &self.messages {
                    ui.colored_label(level_color(ui, *level), text);
                }
            });
    }

    /// Whether the chapters fit the pages, in one line.
    fn state(&self, ui: &mut Ui) {
        if self.loaded.is_none() {
            return;
        }
        let mut text = format!(
            "{}, {}",
            count(self.pages().len(), "page"),
            count(self.plan.rows.len(), "chapter")
        );
        let problems = match self.plan.rows.is_empty() {
            true => Vec::new(),
            false => self.plan.problems(Some(FEW)),
        };
        if problems.is_empty() {
            ui.label(text);
            return;
        }
        text = format!("{text}. {}", problems.join(". "));
        let color = level_color(ui, Level::Warning);
        ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
    }

    fn ask(&mut self, context: &Context) {
        let modal = Modal::new(Id::unique("split anyway")).show(context, |ui| {
            ui.set_width(460.0);
            ui.heading("Some pages do not fit");
            ui.add_space(6.0);
            for problem in self.plan.problems(Some(40)) {
                ui.label(problem);
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let split = ui.button("Split anyway").clicked();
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

enum Change {
    Pages,
    Up,
    Remove,
}

fn chapter_color(row: usize) -> Color32 {
    CHAPTER_COLORS[row % CHAPTER_COLORS.len()]
}

fn level_color(ui: &Ui, level: Level) -> Color32 {
    let is_dark = ui.visuals().dark_mode;
    match (level, is_dark) {
        (Level::Info, _) => ui.visuals().text_color(),
        (Level::Warning, true) => Color32::from_rgb(0xff, 0xb8, 0x4d),
        (Level::Warning, false) => Color32::from_rgb(0x8f, 0x4e, 0x00),
        (Level::Error, true) => Color32::from_rgb(0xff, 0x8a, 0x80),
        (Level::Error, false) => Color32::from_rgb(0xb3, 0x26, 0x1e),
    }
}

/// A text field that is red and says why, if there is a mistake in it.
fn field(ui: &mut Ui, edit: TextEdit<'_>, mistake: Option<&str>) -> Response {
    match mistake {
        Some(mistake) => ui
            .add(edit.text_color(level_color(ui, Level::Error)))
            .on_hover_text(mistake),
        None => ui.add(edit),
    }
}

/// For screen readers, as the heading of a column is not next to its fields.
fn name_field(ui: &Ui, response: &Response, name: &str, text: &str) {
    response.widget_info(|| WidgetInfo {
        current_text_value: Some(text.to_owned()),
        ..WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), name)
    });
}

/// A page with its number, and with its chapter if it has one.
fn cell(
    ui: &mut Ui,
    page: &SourcePage,
    thumbnail: &Thumbnail,
    chapter: Option<(usize, &str)>,
    is_picked: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(CELL, Sense::click_and_drag());
    let label = page_label(page);
    response.widget_info(|| {
        let chapter = match chapter {
            Some((_, number)) => format!("chapter {number}"),
            None => "no chapter".to_owned(),
        };
        let text = format!("page {label}, {chapter}");
        WidgetInfo::selected(Role::ListBoxOption, ui.is_enabled(), is_picked, text)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let visuals = ui.visuals();
    let painter = ui.painter();
    let (fill, text) = match is_picked {
        true => (visuals.selection.bg_fill, visuals.selection.stroke.color),
        false => (visuals.faint_bg_color, visuals.text_color()),
    };
    painter.rect_filled(rect, 4.0, fill);
    if response.has_focus() || response.hovered() {
        let stroke = visuals.widgets.hovered.fg_stroke;
        painter.rect_stroke(rect, 4.0, stroke, StrokeKind::Inside);
    }
    let top = pos2(rect.center().x, rect.top() + 6.0 + PICTURE.y / 2.0);
    let picture = Rect::from_center_size(top, PICTURE);
    match thumbnail {
        Thumbnail::Ready(texture) => {
            let size = texture.resolution_vec2();
            let size = size * (PICTURE / size).min_elem();
            Image::new(texture).paint_at(ui, Rect::from_center_size(top, size));
        }
        Thumbnail::Waiting | Thumbnail::Failed => {
            painter.rect_filled(picture, 2.0, visuals.extreme_bg_color);
            if matches!(thumbnail, Thumbnail::Failed) {
                let font = FontId::proportional(12.0);
                let text = "cannot be shown";
                painter.text(top, Align2::CENTER_CENTER, text, font, visuals.text_color());
            }
        }
    }
    let middle = pos2(rect.center().x, (picture.bottom() + rect.bottom()) / 2.0);
    let font = FontId::proportional(13.0);
    painter.text(middle, Align2::CENTER_CENTER, label, font.clone(), text);
    if let Some((row, number)) = chapter {
        let text = painter.layout_no_wrap(format!("c{number}"), font, Color32::WHITE);
        let tag = Rect::from_min_size(picture.min, text.size() + vec2(10.0, 4.0));
        painter.rect_filled(tag, 3.0, chapter_color(row));
        painter.galley(tag.min + vec2(5.0, 2.0), text, Color32::WHITE);
    }
    response.on_hover_text(&page.file_name)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use eframe::egui::{ViewportEvent, ViewportId};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use nmanga_core::archive::Source;
    use nmanga_core::cancel::Cancelled;
    use nmanga_core::chapters::Stop;
    use nmanga_image::codec::white_png;
    use tempfile::TempDir;

    use super::*;

    /// The window with a folder of these pages, once it has read them.
    fn open(dir: &TempDir, pages: &[&str]) -> Harness<'static, SplitWindow> {
        let source = dir.path().join("book");
        fs::create_dir(&source).unwrap();
        for page in pages {
            fs::write(source.join(page), white_png((20, 30)).unwrap()).unwrap();
        }
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .build_ui_state(
                |ui, window: &mut SplitWindow| window.show(ui),
                SplitWindow::default(),
            );
        let context = harness.ctx.clone();
        harness.state_mut().open(source, &context);
        wait(&mut harness);
        harness
    }

    /// Until nothing runs in the background.
    #[track_caller]
    fn wait(harness: &mut Harness<'static, SplitWindow>) {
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

    fn click(harness: &mut Harness<'static, SplitWindow>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    fn rows(harness: &Harness<'static, SplitWindow>) -> Vec<String> {
        let rows = harness.state().plan.rows.iter();
        rows.map(|row| format!("{}: {}", row.number, row.pages))
            .collect()
    }

    fn messages(harness: &Harness<'static, SplitWindow>) -> String {
        let messages = harness.state().messages.iter();
        messages.map(|(_, text)| format!("{text}\n")).collect()
    }

    #[test]
    fn picked_pages_become_chapters() {
        let dir = TempDir::new().unwrap();
        let pages = ["p001.png", "p002-003.png", "p004.png", "p005.png"];
        let mut harness = open(&dir, &pages);
        let split = |harness: &Harness<'static, SplitWindow>| {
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
        harness.get_by_label("1 page in no chapter, left out: 004");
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
    fn a_drag_picks_all_pages_on_its_way() {
        let dir = TempDir::new().unwrap();
        let mut harness = open(&dir, &["1.png", "2.png", "3.png", "4.png"]);
        let place = |harness: &Harness<'static, SplitWindow>, page: u32| {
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
        let mut harness = Harness::new_ui_state(
            |ui, window: &mut SplitWindow| window.show(ui),
            SplitWindow::default(),
        );
        let (teller, told) = channel();
        let cancel = CancelToken::default();
        harness.state_mut().job = Some(Job::Splitting {
            told,
            cancel: cancel.clone(),
            created: 0,
            total: 2,
        });
        let commands = |harness: &Harness<'static, SplitWindow>| {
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
